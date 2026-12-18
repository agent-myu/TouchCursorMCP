//! F18: 非同期持ち主入力 (`ask` / `ask_result`) 用 入力ウィンドウと通知・期限切れ連携。
//!
//! - 独立した小さい最前面窓 (`TouchCursorMCPAskDlg`)。
//! - プルダウンの下に選択中ジョブのポーリング状態（`相手は待機中` / `最終確認 HH:MM:SS` / `まだ確認なし`）を 1 行表示し、
//!   待機中の複数相手はコンボボックスで切替（既定選択は一番長く待っている相手）。
//! - 複数行回答欄は `Enter` で改行、`Ctrl+Enter` で送信、`Esc` で選択中の 1 件を断る、`×` で窓を閉じるだけ（待機中は全件 `pending` のまま）。
//! - 期限切れ時は、入力途中が空なら自動終了または次の待機中へ切替し、
//!   入力途中がある場合は送信不可の読み取り専用状態に切り替えて文面を保護する。
//! - 既定では `WDA_EXCLUDEFROMCAPTURE` でキャプチャから除外し、`ask_in_capture` 設定で `WDA_NONE` と動的切替可能。
//! - `allowed_own_hwnds()` に含めないため、F15 オン時も自窓ガードで常時拒否される。

use super::*;

use std::time::Instant;

use touchcursor_mcp::ask::{AskJobState, AskStatus, PendingAskSummary};

pub(super) static ASK_HWND: Mutex<Hwnd> = Mutex::new(0);
static ASK_SELECTED_JOB_ID: Mutex<Option<String>> = Mutex::new(None);
static ASK_COMBO_JOB_IDS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static ASK_EXPIRED_READONLY: Mutex<bool> = Mutex::new(false);
static ASK_LAST_POLL_TEXT: Mutex<String> = Mutex::new(String::new());
static ASK_EDIT_ORIG_PROC: Mutex<isize> = Mutex::new(0);

const GWLP_WNDPROC: i32 = -4;
const VK_RETURN: i32 = 0x0D;
const VK_CONTROL: i32 = 0x11;
const VK_ESCAPE: i32 = 0x1B;
const SS_NOPREFIX: u32 = 0x0000_0080;
const SS_ENDELLIPSIS: u32 = 0x0000_4000;
const WM_NCDESTROY: u32 = 0x0082;
const EM_SETREADONLY: u32 = 0x00CF;
const CB_GETDROPPEDSTATE: u32 = 0x0157;

const NORMAL_REPLY_LABEL: &str = "返信（Enter で改行 / Ctrl+Enter で送信 / Esc で断る）";
const PREV_EXPIRED_REPLY_LABEL: &str = "前の問いかけは期限切れになりました（次の待機中へ切替）";
const EXPIRED_READONLY_LABEL: &str = "期限切れのため送信できません（入力途中の文面は送信されません）";
const CANCELLED_READONLY_LABEL: &str = "中断されたため送信できません（入力途中の文面は送信されません）";

fn now_pair() -> (Instant, i64) {
    (Instant::now(), crate::state::now_unix_secs())
}

fn format_acted_at_local(unix_secs: i64) -> String {
    touchcursor_mcp::ask::format_iso8601_with_offset(unix_secs, win32::local_utc_offset_minutes())
}

/// Win32 EDIT 表示向けに改行を CRLF へ正規化する
fn to_crlf(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n").replace('\n', "\r\n")
}

/// 送信テキスト向けに CRLF を LF へ正規化する
fn to_lf(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

/// `ID_ASK_CALLER_TITLE` に選択中ジョブのポーリング状態を表示する（ちらつき防止のため差分があるときだけ更新）。
unsafe fn update_poll_status_label(dlg: Hwnd, job_id: &str) {
    let label = GetDlgItem(dlg, ID_ASK_CALLER_TITLE);
    if label == 0 {
        return;
    }
    let offset = win32::local_utc_offset_minutes();
    let text = match shared().ask_queue.poll_status(job_id) {
        Some((waiting_count, last_polled_at_unix)) => {
            touchcursor_mcp::ask::format_ask_poll_status(waiting_count, last_polled_at_unix, offset)
        }
        None => touchcursor_mcp::ask::format_ask_poll_status(0, None, offset),
    };
    let mut last = ASK_LAST_POLL_TEXT.lock().unwrap();
    if *last != text {
        *last = text.clone();
        SetWindowTextW(label, wide(&text).as_ptr());
    }
}

unsafe fn is_reply_draft_nonempty(dlg: Hwnd) -> bool {
    let edit = GetDlgItem(dlg, ID_ASK_REPLY_EDIT);
    if edit == 0 {
        return false;
    }
    !win32::edit_text(edit).trim().is_empty()
}

/// 複数行回答欄のサブクラスプロシージャ:
/// - `Ctrl+Enter`: 送信 (`ID_ASK_SEND`、読み取り専用期限切れ状態では無視)
/// - `Enter`: 通常の改行 (EDIT へそのまま通す)
/// - `Esc`: 選択中の 1 件を断る／閉じる (`ID_ASK_DECLINE`)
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
                if *ASK_EXPIRED_READONLY.lock().unwrap() {
                    return 0;
                }
                let dlg = *ASK_HWND.lock().unwrap();
                if dlg != 0 {
                    PostMessageW(dlg, WM_COMMAND, ID_ASK_SEND as usize, 0);
                }
                return 0;
            }
            if vk == VK_ESCAPE {
                let dlg = *ASK_HWND.lock().unwrap();
                if dlg != 0 {
                    PostMessageW(dlg, WM_COMMAND, ID_ASK_DECLINE as usize, 0);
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

/// コンボボックスの選択肢だけを更新する (`selected_idx` が None のときは未選択 `-1`)
unsafe fn populate_combo_items(
    dlg: Hwnd,
    pending: &[PendingAskSummary],
    selected_idx: Option<usize>,
    now_unix: i64,
) {
    let combo = GetDlgItem(dlg, ID_ASK_TARGET_COMBO);
    let offset_min = win32::local_utc_offset_minutes();
    // CB_RESETCONTENT = 0x014B, CB_ADDSTRING = 0x0143, CB_SETCURSEL = 0x014E
    SendMessageW(combo, 0x014B, 0, 0);
    let mut ids = Vec::with_capacity(pending.len());
    for (i, item) in pending.iter().enumerate() {
        let row = touchcursor_mcp::ask::format_ask_combo_item(
            i,
            pending.len(),
            &item.caller,
            item.created_at_unix,
            item.expires_at_unix,
            now_unix,
            offset_min,
        );
        SendMessageW(combo, 0x0143, 0, wide(&row).as_ptr() as isize);
        ids.push(item.job_id.clone());
    }
    match selected_idx {
        Some(idx) => {
            SendMessageW(combo, 0x014E, idx, 0);
        }
        None => {
            SendMessageW(combo, 0x014E, usize::MAX, 0);
        }
    }
    *ASK_COMBO_JOB_IDS.lock().unwrap() = ids;
}

/// ダイアログを「期限切れ／中断（読み取り専用）」状態へ切り替える (入力途中の文面は保持する)
unsafe fn enter_terminal_readonly(
    dlg: Hwnd,
    status: AskStatus,
    remaining_pending: &[PendingAskSummary],
    now_unix: i64,
) {
    *ASK_EXPIRED_READONLY.lock().unwrap() = true;
    populate_combo_items(dlg, remaining_pending, None, now_unix);
    EnableWindow(GetDlgItem(dlg, ID_ASK_SEND), 0);
    SendMessageW(GetDlgItem(dlg, ID_ASK_REPLY_EDIT), EM_SETREADONLY, 1, 0);
    SetWindowTextW(GetDlgItem(dlg, ID_ASK_DECLINE), wide("閉じる (Esc)").as_ptr());
    let label = if status == AskStatus::Cancelled {
        CANCELLED_READONLY_LABEL
    } else {
        EXPIRED_READONLY_LABEL
    };
    let sid = ASK_SELECTED_JOB_ID.lock().unwrap().clone();
    if let Some(sid) = sid {
        update_poll_status_label(dlg, &sid);
    }
    SetWindowTextW(GetDlgItem(dlg, ID_ASK_REPLY_LABEL), wide(label).as_ptr());
}

/// 読み取り専用状態から通常の入力可能状態へ戻す
unsafe fn leave_expired_readonly(dlg: Hwnd, note_prev_expired: bool) {
    *ASK_EXPIRED_READONLY.lock().unwrap() = false;
    EnableWindow(GetDlgItem(dlg, ID_ASK_SEND), 1);
    SendMessageW(GetDlgItem(dlg, ID_ASK_REPLY_EDIT), EM_SETREADONLY, 0, 0);
    SetWindowTextW(GetDlgItem(dlg, ID_ASK_DECLINE), wide("断る (Esc)").as_ptr());
    let label = if note_prev_expired {
        PREV_EXPIRED_REPLY_LABEL
    } else {
        NORMAL_REPLY_LABEL
    };
    SetWindowTextW(GetDlgItem(dlg, ID_ASK_REPLY_LABEL), wide(label).as_ptr());
}

/// WM_APP_ASK_SYNC のハンドラ: キューからの到着イベントを処理し、通知と既存入力窓を同期する。
/// 到着時は callout 風表示と Windows トースト通知のみを出し、入力窓は callout / トーストの
/// クリックで開く（既に入力窓が開いている場合のみ一覧を同期更新する）。
pub(super) unsafe fn handle_ask_sync() {
    let events = take_ask_ui_events();
    for ev in events {
        match ev {
            AskUiEvent::Arrived {
                owner_id,
                job_id,
                caller,
                question,
            } => {
                show_ask_callout(&owner_id, &job_id, &caller, &question);
                win32::show_ask_toast(&job_id, &caller, &question);
            }
        }
    }
    let dlg = *ASK_HWND.lock().unwrap();
    if dlg == 0 {
        return;
    }
    let (now, now_unix) = now_pair();
    let pending = shared().ask_queue.ordered_pending(now, now_unix);
    let selected_id = ASK_SELECTED_JOB_ID.lock().unwrap().clone();
    let readonly = *ASK_EXPIRED_READONLY.lock().unwrap();
    if readonly {
        // 読み取り専用状態で入力途中を保護している間は自動切替せず、コンボ一覧とポーリング状態だけ最新化する
        populate_combo_items(dlg, &pending, None, now_unix);
        if let Some(sid) = selected_id {
            update_poll_status_label(dlg, &sid);
        }
        return;
    }
    // 選択中ジョブが期限切れ／キャンセル（再 ask 置き換えや共有停止）で消えていた場合、
    // 入力途中があれば読み取り専用ロックへ移行し、別ジョブへの誤送信や文面消失を防ぐ
    if let Some(sid) = selected_id {
        if !pending.iter().any(|p| p.job_id == sid) {
            if let AskJobState::Terminal {
                caller: _,
                status: status @ (AskStatus::Expired | AskStatus::Cancelled),
            } = shared().ask_queue.inspect_job(&sid, now, now_unix)
            {
                close_ask_callout_for_job(&sid);
                if is_reply_draft_nonempty(dlg) {
                    enter_terminal_readonly(dlg, status, &pending, now_unix);
                    return;
                }
            }
        }
    }
    if pending.is_empty() {
        DestroyWindow(dlg);
    } else {
        sync_ask_dialog(dlg, None, false);
    }
}

/// Timer 1 (1,000 ms) から呼ばれる期限切れ・ポーリング状態更新。
/// 期限切れの callout を閉じ、入力窓が開いていれば状態に応じて自動終了・次件切替・読み取り専用化を行う。
/// 期限切れがなくても、表示中の選択ジョブに対するポーリング状態表示を 1 秒ごとに更新する。
pub(super) unsafe fn poll_ask_expirations(_owner: Hwnd) {
    let (now, now_unix) = now_pair();
    let expired = shared().ask_queue.expire_due(now, now_unix);
    let dlg = *ASK_HWND.lock().unwrap();
    if expired.is_empty() {
        if dlg != 0 {
            let sid = ASK_SELECTED_JOB_ID.lock().unwrap().clone();
            if let Some(sid) = sid {
                update_poll_status_label(dlg, &sid);
            }
        }
        return;
    }
    for exp in &expired {
        let acted_at = format_acted_at_local(exp.acted_at_unix);
        log_line(&format!(
            "ask: expired {} (job_id={}, waited {} ms, acted_at={})",
            exp.caller, exp.job_id, exp.waited_ms, acted_at
        ));
        close_ask_callout_for_job(&exp.job_id);
    }

    if dlg == 0 {
        return;
    }

    let selected_job = ASK_SELECTED_JOB_ID.lock().unwrap().clone();
    let selected_expired = selected_job
        .as_deref()
        .and_then(|sid| expired.iter().find(|e| e.job_id == sid));
    let pending = shared().ask_queue.ordered_pending(now, now_unix);
    let readonly = *ASK_EXPIRED_READONLY.lock().unwrap();

    if selected_expired.is_some() {
        if is_reply_draft_nonempty(dlg) {
            enter_terminal_readonly(dlg, AskStatus::Expired, &pending, now_unix);
        } else if pending.is_empty() {
            DestroyWindow(dlg);
        } else {
            sync_ask_dialog(dlg, None, true);
        }
    } else if readonly {
        populate_combo_items(dlg, &pending, None, now_unix);
        if let Some(sid) = selected_job {
            update_poll_status_label(dlg, &sid);
        }
    } else if pending.is_empty() {
        DestroyWindow(dlg);
    } else {
        sync_ask_dialog(dlg, None, false);
    }
}

/// WM_APP_ASK_OPEN のハンドラ: トーストクリックで積まれた `job_id` を順に処理する
pub(super) unsafe fn handle_ask_open(owner: Hwnd) {
    let jobs = take_ask_open_jobs();
    for job_id in jobs {
        open_ask_dialog_for_job(owner, &job_id);
    }
}

unsafe fn show_terminal_job_info(owner: Hwnd, job_id: &str, state: AskJobState) {
    match state {
        AskJobState::Terminal { status, .. } => {
            close_ask_callout_for_job(job_id);
            let msg = match status {
                AskStatus::Expired => "この問いかけは期限切れです。返信できません。",
                AskStatus::Cancelled => "この問いかけはキャンセルされました。返信できません。",
                AskStatus::Answered => "この問いかけにはすでに返信済みです。",
                AskStatus::Declined => "この問いかけはすでに断られています。",
                AskStatus::Pending => return,
            };
            win32::info_box(owner, msg, "TouchCursorMCP");
        }
        AskJobState::NotFound => {
            close_ask_callout_for_job(job_id);
            win32::info_box(
                owner,
                "この問いかけはすでに期限切れまたは終了しています。返信できません。",
                "TouchCursorMCP",
            );
        }
        AskJobState::Pending(_) => {}
    }
}

/// トースト通知や右下 callout のクリックで `job_id` に対応する入力欄を開く／期限切れ等を案内する
pub(super) unsafe fn open_ask_dialog_for_job(owner: Hwnd, job_id: &str) {
    let (now, now_unix) = now_pair();
    match shared().ask_queue.inspect_job(job_id, now, now_unix) {
        AskJobState::Pending(_) => {
            if !open_ask_dialog(owner, Some(job_id)) {
                let (now2, now_unix2) = now_pair();
                let state = shared().ask_queue.inspect_job(job_id, now2, now_unix2);
                show_terminal_job_info(owner, job_id, state);
            }
        }
        state => show_terminal_job_info(owner, job_id, state),
    }
}

/// 入力欄を開く／前面化する (`focus_job_id` があればその待機を選択; 対象が既に無ければ `false`)
unsafe fn open_ask_dialog(_owner: Hwnd, focus_job_id: Option<&str>) -> bool {
    let (now, now_unix) = now_pair();
    let pending = shared().ask_queue.ordered_pending(now, now_unix);
    if pending.is_empty() {
        return false;
    }
    if let Some(target_id) = focus_job_id {
        if !pending.iter().any(|p| p.job_id == target_id) {
            return false;
        }
    }
    let existing = *ASK_HWND.lock().unwrap();
    if existing != 0 {
        if *ASK_EXPIRED_READONLY.lock().unwrap() {
            let edit = GetDlgItem(existing, ID_ASK_REPLY_EDIT);
            SetWindowTextW(edit, wide("").as_ptr());
            leave_expired_readonly(existing, false);
        }
        sync_ask_dialog(existing, focus_job_id, false);
        win32::bring_to_front(existing);
        let edit = GetDlgItem(existing, ID_ASK_REPLY_EDIT);
        if edit != 0 {
            SetFocus(edit);
        }
        return true;
    }

    let mut want = win32::Rect {
        left: 0,
        top: 0,
        right: px(480),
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
        return false;
    }
    *ASK_HWND.lock().unwrap() = dlg;
    *ASK_EXPIRED_READONLY.lock().unwrap() = false;
    ASK_LAST_POLL_TEXT.lock().unwrap().clear();

    // 既定はキャプチャ除外 (WDA_EXCLUDEFROMCAPTURE)。ask_in_capture=1 のときのみ含める (WDA_NONE)
    let in_capture = *shared().ask_in_capture.lock().unwrap();
    SetWindowDisplayAffinity(dlg, touchcursor_mcp::ask::ask_display_affinity(in_capture));

    child(dlg, "STATIC", "相手:", 0, 16, 12, 42, 20, ID_ASK_TARGET_LABEL);
    let target_combo = child(
        dlg,
        "COMBOBOX",
        "",
        0x0000_0003 | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS | 0x0020_0000 | 0x0001_0000, // CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS | WS_VSCROLL | WS_TABSTOP
        62,
        8,
        402,
        160,
        ID_ASK_TARGET_COMBO,
    );
    SendMessageW(target_combo, CB_SETITEMHEIGHT, 0, px(20) as isize);
    child(
        dlg,
        "STATIC",
        "",
        SS_NOPREFIX | SS_ENDELLIPSIS,
        16,
        42,
        448,
        22,
        ID_ASK_CALLER_TITLE,
    );

    child(
        dlg,
        "EDIT",
        "",
        0x0004 | 0x0040 | 0x0800 | 0x0080_0000 | 0x0020_0000, // ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY | WS_BORDER | WS_VSCROLL
        16,
        72,
        448,
        110,
        ID_ASK_QUESTION_EDIT,
    );
    child(
        dlg,
        "STATIC",
        NORMAL_REPLY_LABEL,
        0,
        16,
        190,
        448,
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
        448,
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

    child(dlg, "BUTTON", "送信 (Ctrl+Enter)", 0x0001_0000, 16, 326, 258, 32, ID_ASK_SEND);
    child(dlg, "BUTTON", "断る (Esc)", 0x0001_0000, 284, 326, 180, 32, ID_ASK_DECLINE);

    picker_apply_theme(dlg);

    sync_ask_dialog(dlg, focus_job_id, false);
    ShowWindow(dlg, 5);
    UpdateWindow(dlg);
    SetForegroundWindow(dlg);
    SetFocus(reply_edit);
    true
}

/// OS テーマ切替時に ask 入力窓へテーマを再適用する
pub(super) unsafe fn reapply_ask_dialog_theme(dlg: Hwnd) {
    picker_apply_theme(dlg);
}

/// `ask_in_capture` の変更を、表示中の問いかけ入力ダイアログへ即時反映する。
pub(super) unsafe fn apply_ask_capture_affinity(in_capture: bool) {
    let dlg = *ASK_HWND.lock().unwrap();
    if dlg != 0 {
        SetWindowDisplayAffinity(dlg, touchcursor_mcp::ask::ask_display_affinity(in_capture));
    }
}

/// メッセージループで ask 入力窓およびその子コントロール宛の `Esc` を捕捉し、
/// 選択中の 1 件を断る (`ID_ASK_DECLINE`)。コンボボックスのドロップダウンが開いている間は
/// ドロップダウンを閉じる操作を優先するため素通しする。
pub(super) unsafe fn try_handle_ask_escape(msg: &Msg) -> bool {
    if msg.message != WM_KEYDOWN || msg.wparam != VK_ESCAPE as usize {
        return false;
    }
    let dlg = *ASK_HWND.lock().unwrap();
    if dlg == 0 {
        return false;
    }
    if msg.hwnd != dlg && IsChild(dlg, msg.hwnd) == 0 {
        return false;
    }
    let combo = GetDlgItem(dlg, ID_ASK_TARGET_COMBO);
    if combo != 0 && SendMessageW(combo, CB_GETDROPPEDSTATE, 0, 0) != 0 {
        return false;
    }
    PostMessageW(dlg, WM_COMMAND, ID_ASK_DECLINE as usize, 0);
    true
}

/// 入力窓が開いていれば閉じる (共有停止・終了時)
pub(super) unsafe fn close_ask_dialog() {
    let dlg = *ASK_HWND.lock().unwrap();
    if dlg != 0 {
        DestroyWindow(dlg);
    }
}

/// 現在の待機一覧に合わせてコンボボックス・相手名・質問文を同期する
unsafe fn sync_ask_dialog(dlg: Hwnd, focus_job_id: Option<&str>, note_prev_expired: bool) {
    let (now, now_unix) = now_pair();
    let pending = shared().ask_queue.ordered_pending(now, now_unix);
    if pending.is_empty() {
        DestroyWindow(dlg);
        return;
    }

    let prev_selected = ASK_SELECTED_JOB_ID.lock().unwrap().clone();
    let prev_gone = prev_selected
        .as_deref()
        .map(|pid| !pending.iter().any(|p| p.job_id == pid))
        .unwrap_or(false);
    let chosen_idx = if let Some(target_id) = focus_job_id {
        pending.iter().position(|p| p.job_id == target_id).unwrap_or(0)
    } else if let Some(ref prev_id) = prev_selected {
        pending.iter().position(|p| p.job_id == *prev_id).unwrap_or(0)
    } else {
        // 既定選択は一番長く待っている相手 (先頭)
        0
    };

    if prev_gone {
        let edit = GetDlgItem(dlg, ID_ASK_REPLY_EDIT);
        if edit != 0 {
            SetWindowTextW(edit, wide("").as_ptr());
        }
    }

    populate_combo_items(dlg, &pending, Some(chosen_idx), now_unix);
    leave_expired_readonly(dlg, note_prev_expired);

    let selected = &pending[chosen_idx];
    *ASK_SELECTED_JOB_ID.lock().unwrap() = Some(selected.job_id.clone());
    render_selected_ask(dlg, selected);
}

unsafe fn render_selected_ask(dlg: Hwnd, item: &PendingAskSummary) {
    update_poll_status_label(dlg, &item.job_id);

    let question = &item.question;
    let q_disp = if question.trim().is_empty() {
        "（質問なし — 入力待ち）".to_string()
    } else {
        to_crlf(question)
    };
    SetWindowTextW(GetDlgItem(dlg, ID_ASK_QUESTION_EDIT), wide(&q_disp).as_ptr());
}

/// 選択中の相手へ回答を送信する
unsafe fn submit_ask_reply(dlg: Hwnd) {
    if *ASK_EXPIRED_READONLY.lock().unwrap() {
        return;
    }
    let selected_job_id = ASK_SELECTED_JOB_ID.lock().unwrap().clone();
    let Some(selected_job_id) = selected_job_id else {
        return;
    };
    let edit = GetDlgItem(dlg, ID_ASK_REPLY_EDIT);
    let raw = win32::edit_text(edit);
    let text = to_lf(&raw);
    let (now, now_unix) = now_pair();
    if let Some(outcome) = shared()
        .ask_queue
        .answer(&selected_job_id, &text, now, now_unix)
    {
        let acted_at = format_acted_at_local(outcome.acted_at_unix);
        log_line(&format!(
            "ask: answered {} (job_id={}, {} chars, waited {} ms, acted_at={})",
            outcome.caller, outcome.job_id, outcome.answer_chars, outcome.waited_ms, acted_at
        ));
        close_ask_callout_for_job(&outcome.job_id);
        SetWindowTextW(edit, wide("").as_ptr());
        sync_ask_dialog(dlg, None, false);
        if *ASK_HWND.lock().unwrap() != 0 {
            SetFocus(edit);
        }
        return;
    }

    // 送信直前に期限切れ・キャンセル済みになっていた場合
    let pending = shared().ask_queue.ordered_pending(now, now_unix);
    match shared().ask_queue.inspect_job(&selected_job_id, now, now_unix) {
        AskJobState::Terminal {
            caller: _,
            status: status @ (AskStatus::Expired | AskStatus::Cancelled),
        } => {
            close_ask_callout_for_job(&selected_job_id);
            if !text.trim().is_empty() {
                enter_terminal_readonly(dlg, status, &pending, now_unix);
            } else if pending.is_empty() {
                DestroyWindow(dlg);
            } else {
                sync_ask_dialog(dlg, None, status == AskStatus::Expired);
            }
        }
        _ => {
            SetWindowTextW(edit, wide("").as_ptr());
            sync_ask_dialog(dlg, None, false);
        }
    }
}

/// 選択中の 1 件だけを断る (60 秒クールダウン)。読み取り専用期限切れ状態では単に閉じる。
unsafe fn decline_selected_ask(dlg: Hwnd) {
    if *ASK_EXPIRED_READONLY.lock().unwrap() {
        DestroyWindow(dlg);
        return;
    }
    let selected_job_id = ASK_SELECTED_JOB_ID.lock().unwrap().clone();
    let Some(selected_job_id) = selected_job_id else {
        DestroyWindow(dlg);
        return;
    };
    let (now, now_unix) = now_pair();
    if let Some(outcome) = shared()
        .ask_queue
        .decline(&selected_job_id, now, now_unix)
    {
        let acted_at = format_acted_at_local(outcome.acted_at_unix);
        log_line(&format!(
            "ask: declined {} (job_id={}, waited {} ms, acted_at={})",
            outcome.caller, outcome.job_id, outcome.waited_ms, acted_at
        ));
        close_ask_callout_for_job(&outcome.job_id);
    }
    sync_ask_dialog(dlg, None, false);
    if *ASK_HWND.lock().unwrap() != 0 {
        let edit = GetDlgItem(dlg, ID_ASK_REPLY_EDIT);
        if edit != 0 {
            SetFocus(edit);
        }
    }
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
        WM_DRAWITEM => {
            if l != 0 {
                let dis = &*(l as *const DrawItemStruct);
                if dis.ctl_id as i32 == ID_ASK_TARGET_COMBO {
                    draw_combobox_item(dis);
                    return 1;
                }
            }
            0
        }
        WM_COMMAND => {
            let id = (w & 0xFFFF) as i32;
            let code = ((w >> 16) & 0xFFFF) as u32;
            match id {
                ID_ASK_TARGET_COMBO if code == 1 /* CBN_SELCHANGE */ => {
                    let combo = GetDlgItem(hwnd, ID_ASK_TARGET_COMBO);
                    let sel = SendMessageW(combo, 0x0147, 0, 0); // CB_GETCURSEL
                    if sel >= 0 {
                        let chosen_id = ASK_COMBO_JOB_IDS
                            .lock()
                            .unwrap()
                            .get(sel as usize)
                            .cloned();
                        if let Some(cid) = chosen_id {
                            let (now, now_unix) = now_pair();
                            let pending = shared().ask_queue.ordered_pending(now, now_unix);
                            if let Some(item) = pending.iter().find(|p| p.job_id == cid) {
                                if *ASK_EXPIRED_READONLY.lock().unwrap() {
                                    let edit = GetDlgItem(hwnd, ID_ASK_REPLY_EDIT);
                                    SetWindowTextW(edit, wide("").as_ptr());
                                    leave_expired_readonly(hwnd, false);
                                }
                                *ASK_SELECTED_JOB_ID.lock().unwrap() = Some(item.job_id.clone());
                                render_selected_ask(hwnd, item);
                            } else {
                                sync_ask_dialog(hwnd, None, false);
                            }
                        }
                    }
                }
                ID_ASK_SEND if code == BN_CLICKED as u32 => submit_ask_reply(hwnd),
                ID_ASK_DECLINE if code == BN_CLICKED as u32 => decline_selected_ask(hwnd),
                _ => {}
            }
            0
        }
        WM_KEYDOWN => {
            if w as i32 == VK_ESCAPE {
                decline_selected_ask(hwnd);
                return 0;
            }
            DefWindowProcW(hwnd, msg, w, l)
        }
        WM_CLOSE => {
            // × は窓を閉じるだけ（待機中の ask は全件 pending のまま残し、callout / トーストから開き直せる。下書きは破棄）
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            *ASK_HWND.lock().unwrap() = 0;
            *ASK_SELECTED_JOB_ID.lock().unwrap() = None;
            ASK_COMBO_JOB_IDS.lock().unwrap().clear();
            *ASK_EXPIRED_READONLY.lock().unwrap() = false;
            ASK_LAST_POLL_TEXT.lock().unwrap().clear();
            // ASK_EDIT_ORIG_PROC は子 EDIT の WM_NCDESTROY 側で解放する
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}
