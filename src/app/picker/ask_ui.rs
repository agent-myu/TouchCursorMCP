//! F18: 持ち主入力のロングポーリング (`ask`) 用 入力ウィンドウと通知連携。
//!
//! - 独立した小さい最前面窓 (`TouchCursorMCPAskDlg`)。
//! - 相手名と質問文を上部に大きく表示し、待機中の複数相手はコンボボックスで切替
//!   （既定選択は一番長く待っている相手）。
//! - 複数行回答欄は `Enter` で改行、`Ctrl+Enter` で送信、`Esc` で断る。
//! - 既定では `WDA_EXCLUDEFROMCAPTURE` でキャプチャから除外し、`ask_in_capture` 設定で `WDA_NONE` と動的切替可能。
//! - `allowed_own_hwnds()` に含めないため、F15 オン時も自窓ガードで常時拒否される。

use super::*;

use std::time::Instant;

pub(super) static ASK_HWND: Mutex<Hwnd> = Mutex::new(0);
static ASK_SELECTED_ID: Mutex<u64> = Mutex::new(0);
static ASK_COMBO_IDS: Mutex<Vec<u64>> = Mutex::new(Vec::new());
static ASK_CALLER_FONT: Mutex<isize> = Mutex::new(0);
static ASK_EDIT_ORIG_PROC: Mutex<isize> = Mutex::new(0);

const GWLP_WNDPROC: i32 = -4;
const VK_RETURN: i32 = 0x0D;
const VK_CONTROL: i32 = 0x11;
const VK_ESCAPE: i32 = 0x1B;
const SS_NOPREFIX: u32 = 0x0000_0080;
const WM_NCDESTROY: u32 = 0x0082;

/// Win32 EDIT 表示向けに改行を CRLF へ正規化する
fn to_crlf(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n").replace('\n', "\r\n")
}

/// 送信テキスト向けに CRLF を LF へ正規化する
fn to_lf(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

/// 相手名表示用の太字フォントを初回だけ作成して返す
unsafe fn ask_caller_font() -> isize {
    let mut g = ASK_CALLER_FONT.lock().unwrap();
    if *g == 0 {
        *g = CreateFontW(
            -px(18),
            0,
            0,
            0,
            700,
            0,
            0,
            0,
            1,
            0,
            0,
            0,
            0,
            wide("Yu Gothic UI").as_ptr(),
        );
    }
    *g
}

/// 複数行回答欄のサブクラスプロシージャ:
/// - `Ctrl+Enter`: 送信 (`ID_ASK_SEND`)
/// - `Enter`: 通常の改行 (EDIT へそのまま通す)
/// - `Esc`: 断る (`ID_ASK_DECLINE_ALL`)
unsafe extern "system" fn ask_reply_edit_proc(
    hwnd: Hwnd,
    msg: u32,
    w: usize,
    l: isize,
) -> isize {
    match msg {
        WM_KEYDOWN => {
            let vk = w as i32;
            if vk == VK_RETURN && (GetKeyState(VK_CONTROL) as u16 & 0x8000) != 0 {
                let dlg = *ASK_HWND.lock().unwrap();
                if dlg != 0 {
                    PostMessageW(dlg, WM_COMMAND, ID_ASK_SEND as usize, 0);
                }
                return 0;
            }
            if vk == VK_ESCAPE {
                let dlg = *ASK_HWND.lock().unwrap();
                if dlg != 0 {
                    PostMessageW(dlg, WM_COMMAND, ID_ASK_DECLINE_ALL as usize, 0);
                }
                return 0;
            }
        }
        WM_CHAR => {
            // Ctrl+Enter の制御文字 (0x0A) や Esc (0x1B) が鳴動・入力されるのを防ぐ
            if w == 0x0A || w == 0x1B {
                return 0;
            }
        }
        WM_NCDESTROY => {
            // 親窓の WM_DESTROY より後に届く子の最終破棄で orig を取り出して
            // 元の EDIT プロシージャへ確実に渡し、内部バッファ解放のスキップを防ぐ
            let orig = std::mem::replace(&mut *ASK_EDIT_ORIG_PROC.lock().unwrap(), 0);
            return if orig != 0 {
                CallWindowProcW(orig, hwnd, msg, w, l)
            } else {
                DefWindowProcW(hwnd, msg, w, l)
            };
        }
        _ => {}
    }
    let orig = *ASK_EDIT_ORIG_PROC.lock().unwrap();
    if orig != 0 {
        CallWindowProcW(orig, hwnd, msg, w, l)
    } else {
        DefWindowProcW(hwnd, msg, w, l)
    }
}

/// WM_APP_ASK_SYNC のハンドラ: キューからのイベントを処理し、通知と既存入力窓を同期する。
/// 到着時は callout 風表示と Windows トースト通知のみを出し、入力窓は callout / トーストの
/// クリックで開く（既に入力窓が開いている場合のみ一覧を同期更新する）。
pub(super) unsafe fn handle_ask_sync() {
    let events = take_ask_ui_events();
    for ev in events {
        match ev {
            AskUiEvent::Arrived { caller, question } => {
                show_ask_callout(&caller, &question);
                win32::show_ask_toast(&caller, &question);
            }
            AskUiEvent::Finished { caller } => {
                close_ask_callout(&caller);
            }
            AskUiEvent::Sync => {}
        }
    }
    let dlg = *ASK_HWND.lock().unwrap();
    if dlg == 0 {
        return;
    }
    let pending = shared().ask_queue.ordered_pending();
    if pending.is_empty() {
        DestroyWindow(dlg);
    } else {
        sync_ask_dialog(dlg, None);
    }
}

/// トースト通知や右下 callout のクリックで入力欄を開く／前面化する
pub(super) unsafe fn open_ask_dialog(_owner: Hwnd, focus_caller: Option<&str>) {
    let pending = shared().ask_queue.ordered_pending();
    if pending.is_empty() {
        return;
    }
    let existing = *ASK_HWND.lock().unwrap();
    if existing != 0 {
        sync_ask_dialog(existing, focus_caller);
        win32::bring_to_front(existing);
        let edit = GetDlgItem(existing, ID_ASK_REPLY_EDIT);
        if edit != 0 {
            SetFocus(edit);
        }
        return;
    }

    let mut want = win32::Rect {
        left: 0,
        top: 0,
        right: px(440),
        bottom: px(370),
    };
    const STYLE: u32 = 0x00C8_0000; // WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU
    const EX_STYLE: u32 = 0x0000_0008; // WS_EX_TOPMOST
    AdjustWindowRectEx(&mut want, STYLE, 0, EX_STYLE);
    let (win_w, win_h) = (want.right - want.left, want.bottom - want.top);

    let (mut pos_x, mut pos_y) = (180, 140);
    let probe = win32::Rect {
        left: pos_x,
        top: pos_y,
        right: pos_x + win_w,
        bottom: pos_y + win_h,
    };
    if let Some(work) = win32::work_area_for_rect(&probe) {
        pos_x = work.left + ((work.width() - win_w) / 2).max(0);
        pos_y = work.top + ((work.height() - win_h) / 2).max(0);
    }

    let dlg = CreateWindowExW(
        EX_STYLE,
        wide("TouchCursorMCPAskDlg").as_ptr(),
        wide("TouchCursorMCP - エージェントからの問いかけ").as_ptr(),
        STYLE,
        pos_x,
        pos_y,
        win_w,
        win_h,
        0,
        0,
        GetModuleHandleW(std::ptr::null()),
        std::ptr::null_mut(),
    );
    if dlg == 0 {
        return;
    }
    *ASK_HWND.lock().unwrap() = dlg;

    // 既定はキャプチャ除外 (WDA_EXCLUDEFROMCAPTURE)。ask_in_capture=1 のときのみ含める (WDA_NONE)
    let in_capture = *shared().ask_in_capture.lock().unwrap();
    SetWindowDisplayAffinity(dlg, touchcursor_mcp::ask::ask_display_affinity(in_capture));

    child(dlg, "STATIC", "宛先（待機中）:", 0, 16, 12, 96, 20, ID_ASK_TARGET_LABEL);
    child(
        dlg,
        "COMBOBOX",
        "",
        0x0000_0003 | 0x0020_0000 | 0x0001_0000, // CBS_DROPDOWNLIST | WS_VSCROLL | WS_TABSTOP
        116,
        8,
        308,
        160,
        ID_ASK_TARGET_COMBO,
    );
    let title_h = child(dlg, "STATIC", "", SS_NOPREFIX, 16, 40, 408, 28, ID_ASK_CALLER_TITLE);
    SendMessageW(title_h, WM_SETFONT, ask_caller_font() as usize, 1);

    child(
        dlg,
        "EDIT",
        "",
        0x0004 | 0x0040 | 0x0800 | 0x0080_0000 | 0x0020_0000, // ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY | WS_BORDER | WS_VSCROLL
        16,
        72,
        408,
        110,
        ID_ASK_QUESTION_EDIT,
    );
    child(
        dlg,
        "STATIC",
        "返信（Enter で改行 / Ctrl+Enter で送信 / Esc で断る）",
        0,
        16,
        190,
        408,
        18,
        ID_ASK_REPLY_LABEL,
    );
    let reply_edit = child(
        dlg,
        "EDIT",
        "",
        0x0004 | 0x0040 | 0x1000 | 0x0080_0000 | 0x0020_0000 | 0x0001_0000, // ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN | WS_BORDER | WS_VSCROLL | WS_TABSTOP
        16,
        212,
        408,
        106,
        ID_ASK_REPLY_EDIT,
    );
    win32::set_edit_text_limit(reply_edit, touchcursor_mcp::ask::MAX_ANSWER_CHARS);
    let orig = SetWindowLongPtrW(
        reply_edit,
        GWLP_WNDPROC,
        ask_reply_edit_proc as *const () as isize,
    );
    *ASK_EDIT_ORIG_PROC.lock().unwrap() = orig;

    child(dlg, "BUTTON", "送信 (Ctrl+Enter)", 0x0001_0000, 16, 326, 230, 32, ID_ASK_SEND);
    child(dlg, "BUTTON", "断る (Esc)", 0x0001_0000, 256, 326, 168, 32, ID_ASK_DECLINE);

    picker_apply_theme(dlg);
    // 相手名の太字フォントを確実に維持
    SendMessageW(title_h, WM_SETFONT, ask_caller_font() as usize, 1);

    sync_ask_dialog(dlg, focus_caller);
    ShowWindow(dlg, 5);
    UpdateWindow(dlg);
    SetForegroundWindow(dlg);
    SetFocus(reply_edit);
}

/// OS テーマ切替時に ask 入力窓へテーマを再適用し、相手名太字フォントを維持する
pub(super) unsafe fn reapply_ask_dialog_theme(dlg: Hwnd) {
    picker_apply_theme(dlg);
    let title_h = GetDlgItem(dlg, ID_ASK_CALLER_TITLE);
    if title_h != 0 {
        SendMessageW(title_h, WM_SETFONT, ask_caller_font() as usize, 1);
    }
}

/// `ask_in_capture` の変更を、表示中の問いかけ入力ダイアログへ即時反映する。
pub(super) unsafe fn apply_ask_capture_affinity(in_capture: bool) {
    let dlg = *ASK_HWND.lock().unwrap();
    if dlg != 0 {
        SetWindowDisplayAffinity(dlg, touchcursor_mcp::ask::ask_display_affinity(in_capture));
    }
}

/// 入力窓が開いていれば閉じる (共有停止・終了時)
pub(super) unsafe fn close_ask_dialog() {
    let dlg = *ASK_HWND.lock().unwrap();
    if dlg != 0 {
        DestroyWindow(dlg);
    }
}

/// 現在の待機一覧に合わせてコンボボックス・相手名・質問文を同期する
unsafe fn sync_ask_dialog(dlg: Hwnd, focus_caller: Option<&str>) {
    let pending = shared().ask_queue.ordered_pending();
    if pending.is_empty() {
        DestroyWindow(dlg);
        return;
    }

    let prev_selected = *ASK_SELECTED_ID.lock().unwrap();
    let chosen_idx = if let Some(target) = focus_caller {
        pending.iter().position(|p| p.caller == target).unwrap_or(0)
    } else if let Some(idx) = pending.iter().position(|p| p.id == prev_selected) {
        idx
    } else {
        // 既定選択は一番長く待っている相手 (先頭)
        0
    };

    let combo = GetDlgItem(dlg, ID_ASK_TARGET_COMBO);
    // CB_RESETCONTENT = 0x014B, CB_ADDSTRING = 0x0143, CB_SETCURSEL = 0x014E
    SendMessageW(combo, 0x014B, 0, 0);
    let mut ids = Vec::with_capacity(pending.len());
    for (i, item) in pending.iter().enumerate() {
        let wait_secs = item.created_at.elapsed().as_secs();
        let row = if pending.len() > 1 {
            format!("#{} {} ({}秒待機)", i + 1, item.caller, wait_secs)
        } else {
            item.caller.clone()
        };
        SendMessageW(combo, 0x0143, 0, wide(&row).as_ptr() as isize);
        ids.push(item.id);
    }
    SendMessageW(combo, 0x014E, chosen_idx, 0);
    *ASK_COMBO_IDS.lock().unwrap() = ids;

    let selected = &pending[chosen_idx];
    *ASK_SELECTED_ID.lock().unwrap() = selected.id;
    render_selected_ask(dlg, &selected.caller, &selected.question, pending.len());
}

unsafe fn render_selected_ask(dlg: Hwnd, caller: &str, question: &str, total_waiting: usize) {
    let title_text = if total_waiting > 1 {
        format!("{} （他 {} 件待機中）", caller, total_waiting - 1)
    } else {
        caller.to_string()
    };
    SetWindowTextW(GetDlgItem(dlg, ID_ASK_CALLER_TITLE), wide(&title_text).as_ptr());

    let q_disp = if question.trim().is_empty() {
        "（質問なし — 入力待ち）".to_string()
    } else {
        to_crlf(question)
    };
    SetWindowTextW(GetDlgItem(dlg, ID_ASK_QUESTION_EDIT), wide(&q_disp).as_ptr());
}

/// 選択中の相手へ回答を送信する
unsafe fn submit_ask_reply(dlg: Hwnd) {
    let selected_id = *ASK_SELECTED_ID.lock().unwrap();
    if selected_id == 0 {
        return;
    }
    let edit = GetDlgItem(dlg, ID_ASK_REPLY_EDIT);
    let raw = win32::edit_text(edit);
    let text = to_lf(&raw);
    if let Some(caller) = shared().ask_queue.answer(selected_id, &text) {
        close_ask_callout(&caller);
    }
    SetWindowTextW(edit, wide("").as_ptr());
    sync_ask_dialog(dlg, None);
    if *ASK_HWND.lock().unwrap() != 0 {
        SetFocus(edit);
    }
}

/// 選択中の 1 件だけを断る (60 秒クールダウン)
unsafe fn decline_selected_ask(dlg: Hwnd) {
    let selected_id = *ASK_SELECTED_ID.lock().unwrap();
    if selected_id == 0 {
        DestroyWindow(dlg);
        return;
    }
    if let Some(caller) = shared().ask_queue.decline(selected_id, Instant::now()) {
        close_ask_callout(&caller);
    }
    sync_ask_dialog(dlg, None);
}

/// 待機中の全件を断って窓を閉じる (× / Esc)
unsafe fn decline_all_asks_and_close(dlg: Hwnd) {
    let callers = shared().ask_queue.decline_all(Instant::now());
    for c in callers {
        close_ask_callout(&c);
    }
    DestroyWindow(dlg);
}

pub(super) unsafe extern "system" fn ask_dialog_proc(
    hwnd: Hwnd,
    msg: u32,
    w: usize,
    l: isize,
) -> isize {
    match msg {
        WM_ERASEBKGND => {
            let brush = *THEME_BRUSH.lock().unwrap();
            if brush != 0 {
                let mut rc = win32::Rect::default();
                GetClientRect(hwnd, &mut rc);
                FillRect(w as isize, &rc, brush);
                1
            } else {
                DefWindowProcW(hwnd, msg, w, l)
            }
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            let (bg, text) = *THEME_COLORS.lock().unwrap();
            SetTextColor(w as isize, text);
            SetBkColor(w as isize, bg);
            *THEME_BRUSH.lock().unwrap()
        }
        WM_COMMAND => {
            let id = (w & 0xFFFF) as i32;
            let code = ((w >> 16) & 0xFFFF) as u32;
            match id {
                ID_ASK_TARGET_COMBO if code == 1 /* CBN_SELCHANGE */ => {
                    let combo = GetDlgItem(hwnd, ID_ASK_TARGET_COMBO);
                    let sel = SendMessageW(combo, 0x0147, 0, 0); // CB_GETCURSEL
                    if sel >= 0 {
                        let chosen_id = ASK_COMBO_IDS
                            .lock()
                            .unwrap()
                            .get(sel as usize)
                            .copied();
                        if let Some(cid) = chosen_id {
                            *ASK_SELECTED_ID.lock().unwrap() = cid;
                            let pending = shared().ask_queue.ordered_pending();
                            if let Some(item) = pending.iter().find(|p| p.id == cid) {
                                render_selected_ask(hwnd, &item.caller, &item.question, pending.len());
                            }
                        }
                    }
                }
                ID_ASK_SEND if code == BN_CLICKED as u32 => submit_ask_reply(hwnd),
                ID_ASK_DECLINE if code == BN_CLICKED as u32 => decline_selected_ask(hwnd),
                ID_ASK_DECLINE_ALL if code == BN_CLICKED as u32 => decline_all_asks_and_close(hwnd),
                _ => {}
            }
            0
        }
        WM_KEYDOWN => {
            if w as i32 == VK_ESCAPE {
                decline_all_asks_and_close(hwnd);
                return 0;
            }
            DefWindowProcW(hwnd, msg, w, l)
        }
        WM_CLOSE => {
            decline_all_asks_and_close(hwnd);
            0
        }
        WM_DESTROY => {
            *ASK_HWND.lock().unwrap() = 0;
            *ASK_SELECTED_ID.lock().unwrap() = 0;
            ASK_COMBO_IDS.lock().unwrap().clear();
            // ASK_EDIT_ORIG_PROC は子 EDIT の WM_NCDESTROY 側で解放する
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}
