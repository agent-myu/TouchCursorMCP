//! コマンド設定の独立ウィンドウ (F15 対象外: エージェント操作常時拒否)。
//!
//! 公開タブ・操作タブ・トレイメニューの「コマンド設定...」から開く。
//! 4 タブ構成:
//! - ローカル: ローカルシェル選択・ローカルテスト・権限注意書き
//! - リモート: SSH 接続先 (`user@host:port`)・鍵生成・登録文面コピー・ホスト鍵固定・接続テスト
//! - トークン: 名前付きトークン一覧と実行先割り当て
//! - ログ: `[ローカル]` / `[リモート]` タグ付き時系列ログ

mod actions;
mod sys;

use std::sync::atomic::AtomicU64;

use touchcursor_mcp::shell::{is_local_target, ShellUserEntry};

use self::actions::{
    apply_local_shell_choice, handle_add_user, handle_bind_save, handle_copy_pubkey,
    handle_del_user, handle_fetch_known_hosts, handle_keygen, handle_local_test,
    handle_remote_test,
};
use self::sys::{command_exists_in_path, read_known_hosts_fingerprint_for_host_cached};
use super::*;
use crate::shell_jobs::resolve_exe_relative;

pub(super) static SHELL_HWND: Mutex<Hwnd> = Mutex::new(0);
static SHELL_OPENED_FROM_PICKER: Mutex<bool> = Mutex::new(false);
static SHELL_LOG_LAST_SEQ: Mutex<u64> = Mutex::new(0);
static SHELL_TOKEN_SNAPSHOT: Mutex<Vec<(String, String, String, Option<String>)>> =
    Mutex::new(Vec::new());
static SHELL_TEST_STATUS: Mutex<String> = Mutex::new(String::new());
static SHELL_TEST_STATUS_LAST: Mutex<String> = Mutex::new(String::new());
static SHELL_TEST_SEQ: AtomicU64 = AtomicU64::new(0);
static SHELL_LOCAL_STATUS: Mutex<String> = Mutex::new(String::new());
static SHELL_LOCAL_STATUS_LAST: Mutex<String> = Mutex::new(String::new());
static SHELL_LOCAL_TEST_SEQ: AtomicU64 = AtomicU64::new(0);

const TAB_SH_LOCAL: usize = 0;
const TAB_SH_REMOTE: usize = 1;
const TAB_SH_TOKEN: usize = 2;
const TAB_SH_LOG: usize = 3;

const ID_SH_F15_NOTE: i32 = 703;
const ID_SH_TAB: i32 = 704;

// Tab 0: ローカル
const ID_SH_LOCAL_SHELL_LABEL: i32 = 738;
const ID_SH_LOCAL_SHELL_COMBO: i32 = 740;
const ID_SH_LOCAL_TEST: i32 = 741;
const ID_SH_LOCAL_STATUS: i32 = 743;
const ID_SH_LOCAL_NOTE: i32 = 742;

// Tab 1: リモート
const ID_SH_REMOTE_HINT: i32 = 718;
const ID_SH_USER_LIST: i32 = 710;
const ID_SH_USER_LABEL: i32 = 709;
const ID_SH_USER_EDIT: i32 = 711;
const ID_SH_REMOTE_SHELL_COMBO: i32 = 708;
const ID_SH_USER_ADD: i32 = 712;
const ID_SH_USER_DEL: i32 = 713;
const ID_SH_KEYGEN: i32 = 714;
const ID_SH_COPY_PUB: i32 = 715;
const ID_SH_COPY_STATUS: i32 = 717;
const ID_SH_KH_FETCH: i32 = 731;
const ID_SH_TEST: i32 = 716;
const ID_SH_TEST_STATUS: i32 = 732;
const ID_SH_KH_STATUS: i32 = 730;

// Tab 2: トークン
const ID_SH_TOKEN_HEADING: i32 = 719;
const ID_SH_TOKEN_LIST: i32 = 720;
const ID_SH_BIND_LABEL: i32 = 723;
const ID_SH_BIND_COMBO: i32 = 721;
const ID_SH_BIND_SAVE: i32 = 722;
const ID_SH_TOKEN_NOTE: i32 = 724;

// Tab 3: ログ
const ID_SH_LOG_LABEL: i32 = 751;
const ID_SH_LOG_EDIT: i32 = 750;

const SH_LOCAL_TAB_IDS: &[i32] = &[
    ID_SH_LOCAL_SHELL_LABEL,
    ID_SH_LOCAL_SHELL_COMBO,
    ID_SH_LOCAL_TEST,
    ID_SH_LOCAL_STATUS,
    ID_SH_LOCAL_NOTE,
];
const SH_REMOTE_TAB_IDS: &[i32] = &[
    ID_SH_REMOTE_HINT,
    ID_SH_USER_LIST,
    ID_SH_USER_LABEL,
    ID_SH_USER_EDIT,
    ID_SH_REMOTE_SHELL_COMBO,
    ID_SH_USER_ADD,
    ID_SH_USER_DEL,
    ID_SH_KEYGEN,
    ID_SH_COPY_PUB,
    ID_SH_COPY_STATUS,
    ID_SH_KH_FETCH,
    ID_SH_TEST,
    ID_SH_TEST_STATUS,
    ID_SH_KH_STATUS,
];
const SH_TOKEN_TAB_IDS: &[i32] = &[
    ID_SH_TOKEN_HEADING,
    ID_SH_TOKEN_LIST,
    ID_SH_BIND_LABEL,
    ID_SH_BIND_COMBO,
    ID_SH_BIND_SAVE,
    ID_SH_TOKEN_NOTE,
];
const SH_LOG_TAB_IDS: &[i32] = &[ID_SH_LOG_LABEL, ID_SH_LOG_EDIT];

const SHELL_TIMER_ID: usize = 101;
pub(super) const REMOTE_SHELL_CHOICES: &[&str] = &["powershell", "pwsh", "cmd", "bash", "sh"];
const LOCAL_SHELL_CHOICES: &[&str] = &["powershell", "pwsh", "cmd"];

const CB_ADDSTRING: u32 = 0x0143;
const CB_RESETCONTENT: u32 = 0x014B;
const CB_GETCURSEL: u32 = 0x0147;
const CB_SETCURSEL: u32 = 0x014E;
const LBN_SELCHANGE: u16 = 1;
const CBN_SELCHANGE: u16 = 1;

pub(super) fn get_edit_text(hwnd: Hwnd, id: i32) -> String {
    unsafe {
        let ctl = GetDlgItem(hwnd, id);
        if ctl == 0 {
            return String::new();
        }
        let mut buf = vec![0u16; 512];
        let n = GetWindowTextW(ctl, buf.as_mut_ptr(), buf.len() as i32);
        if n <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..n as usize]).trim().to_string()
    }
}

pub(super) fn format_bound_target(target: Option<&str>) -> String {
    match target {
        None => "なし".to_string(),
        Some(t) if is_local_target(t) => "ローカル（直起動）".to_string(),
        Some(t) => t.to_string(),
    }
}

/// 開いているコマンド設定窓があれば表示を最新化する (F15 切替時など)
pub(super) unsafe fn refresh_shell_window_if_open() {
    let sh = *SHELL_HWND.lock().unwrap();
    if sh != 0 {
        refresh_shell_window(sh);
    }
}

/// 設定窓（公開タブ／操作盤）経由で開かれていた場合のみコマンド設定窓を閉じる (#9)
pub(super) unsafe fn close_shell_window_if_from_picker() {
    if !*SHELL_OPENED_FROM_PICKER.lock().unwrap() {
        return;
    }
    let sh_dlg = *SHELL_HWND.lock().unwrap();
    if sh_dlg != 0 {
        DestroyWindow(sh_dlg);
    }
}

/// コマンド設定ウィンドウを開く (既に開いていれば経路を変えず前面化のみ)
pub(super) unsafe fn open_shell_settings_window(owner: Hwnd, from_picker: bool) {
    let existing = *SHELL_HWND.lock().unwrap();
    if existing != 0 {
        win32::bring_to_front(existing);
        refresh_shell_window(existing);
        return;
    }
    // クライアント領域 560x474 (全タブ中身は x=24..536 に収め、左右余白を確保)
    let mut want = win32::Rect {
        left: 0,
        top: 0,
        right: px(560),
        bottom: px(474),
    };
    AdjustWindowRectEx(&mut want, 0x00CA0000, 0, 0);
    let win_w = want.right - want.left;
    let win_h = want.bottom - want.top;
    let (mut pos_x, mut pos_y) = (150, 100);
    let rc = win32::Rect {
        left: pos_x,
        top: pos_y,
        right: pos_x + win_w,
        bottom: pos_y + win_h,
    };
    if let Some(work) = win32::work_area_for_rect(&rc) {
        if pos_x + win_w > work.right {
            pos_x = (work.right - win_w).max(work.left);
        }
        if pos_y + win_h > work.bottom {
            pos_y = (work.bottom - win_h).max(work.top);
        }
    }
    let dlg = CreateWindowExW(
        0,
        wide("TouchCursorMCPShellDlg").as_ptr(),
        wide("TouchCursorMCP - コマンド設定").as_ptr(),
        0x00CA0000, // WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX
        pos_x,
        pos_y,
        win_w,
        win_h,
        if from_picker { owner } else { 0 },
        0,
        GetModuleHandleW(std::ptr::null()),
        std::ptr::null_mut(),
    );
    if dlg == 0 {
        win32::error_box(owner, "コマンド設定ウィンドウの作成に失敗しました", "TouchCursorMCP");
        return;
    }
    *SHELL_HWND.lock().unwrap() = dlg;
    *SHELL_OPENED_FROM_PICKER.lock().unwrap() = from_picker;
    *SHELL_LOG_LAST_SEQ.lock().unwrap() = 0;
    *SHELL_TEST_STATUS_LAST.lock().unwrap() = String::new();
    *SHELL_LOCAL_STATUS_LAST.lock().unwrap() = String::new();

    // タブ帯 (メイン窓と同方式: ツマミ帯のみ。ページ枠線は WM_ERASEBKGND で描く)
    let tab = child(dlg, "SysTabControl32", "", 0, 10, 10, 540, 30, ID_SH_TAB);
    for (i, label) in ["ローカル", "リモート", "トークン", "ログ"].iter().enumerate() {
        let mut wlabel = wide(label);
        let item = TcItemW {
            mask: 0x0001,
            state: 0,
            state_mask: 0,
            text: wlabel.as_mut_ptr(),
            text_max: 0,
            image: -1,
            lparam: 0,
        };
        SendMessageW(tab, TCM_INSERTITEMW as u32, i, &item as *const _ as isize);
    }

    // --- タブ 0: ローカル ---
    child(dlg, "STATIC", "ローカルシェル:", 0, 24, 62, 110, 20, ID_SH_LOCAL_SHELL_LABEL);
    let lsh_combo = child(dlg, "COMBOBOX", "", 0x0003 | 0x00200000, 140, 59, 130, 140, ID_SH_LOCAL_SHELL_COMBO);
    for ch in LOCAL_SHELL_CHOICES {
        SendMessageW(lsh_combo, CB_ADDSTRING, 0, wide(ch).as_ptr() as isize);
    }
    child(dlg, "BUTTON", "ローカルテスト (whoami)", 0, 282, 58, 174, 26, ID_SH_LOCAL_TEST);
    child(dlg, "STATIC", "", 0, 24, 98, 512, 22, ID_SH_LOCAL_STATUS);
    child(dlg, "STATIC", "", 0, 24, 132, 512, 40, ID_SH_LOCAL_NOTE);

    // --- タブ 1: リモート ---
    child(
        dlg,
        "STATIC",
        "接続先を追加 → 鍵を生成 → 文面コピー → ホスト鍵を固定 → 接続テスト の順で設定します。",
        0,
        24,
        54,
        512,
        18,
        ID_SH_REMOTE_HINT,
    );
    child(dlg, "LISTBOX", "", 0x0001 | 0x00800000 | 0x00200000, 24, 78, 512, 108, ID_SH_USER_LIST);
    child(dlg, "STATIC", "接続先:", 0, 24, 198, 52, 20, ID_SH_USER_LABEL);
    let user_edit = child(dlg, "EDIT", "", 0x00000080 | 0x00800000, 80, 195, 230, 24, ID_SH_USER_EDIT);
    SendMessageW(
        user_edit,
        0x1501,
        1,
        wide("user@host:port（省略時 127.0.0.1:22）").as_ptr() as isize,
    );
    let rsh_combo = child(dlg, "COMBOBOX", "", 0x0003 | 0x00200000, 318, 195, 96, 160, ID_SH_REMOTE_SHELL_COMBO);
    for ch in REMOTE_SHELL_CHOICES {
        SendMessageW(rsh_combo, CB_ADDSTRING, 0, wide(ch).as_ptr() as isize);
    }
    SendMessageW(rsh_combo, CB_SETCURSEL, 0, 0);
    child(dlg, "BUTTON", "追加", 0, 422, 194, 54, 26, ID_SH_USER_ADD);
    child(dlg, "BUTTON", "削除", 0, 482, 194, 54, 26, ID_SH_USER_DEL);

    // 作業順ボタン 1段目: 鍵生成 → 文面コピー
    child(dlg, "BUTTON", "鍵を生成", 0, 24, 232, 110, 28, ID_SH_KEYGEN);
    child(dlg, "BUTTON", "登録用文面をコピー", 0, 144, 232, 150, 28, ID_SH_COPY_PUB);
    child(dlg, "STATIC", "", 0, 304, 237, 232, 20, ID_SH_COPY_STATUS);

    // 作業順ボタン 2段目: ホスト鍵固定 → 接続テスト
    child(dlg, "BUTTON", "ホスト鍵を取得して固定", 0, 24, 270, 170, 28, ID_SH_KH_FETCH);
    child(dlg, "BUTTON", "接続テスト (whoami)", 0, 204, 270, 156, 28, ID_SH_TEST);
    child(dlg, "STATIC", "", 0, 370, 275, 166, 20, ID_SH_TEST_STATUS);

    // ホスト鍵の固定状態
    child(dlg, "STATIC", "", 0, 24, 312, 512, 44, ID_SH_KH_STATUS);

    // --- タブ 2: トークン ---
    child(
        dlg,
        "STATIC",
        "名前付きトークンと実行先の割り当て:",
        0,
        24,
        54,
        512,
        18,
        ID_SH_TOKEN_HEADING,
    );
    child(dlg, "LISTBOX", "", 0x0001 | 0x00800000 | 0x00200000, 24, 78, 512, 210, ID_SH_TOKEN_LIST);
    child(dlg, "STATIC", "割り当てる実行先:", 0, 24, 302, 120, 20, ID_SH_BIND_LABEL);
    child(dlg, "COMBOBOX", "", 0x0003 | 0x00200000, 150, 299, 296, 180, ID_SH_BIND_COMBO);
    child(dlg, "BUTTON", "保存", 0, 456, 298, 80, 26, ID_SH_BIND_SAVE);
    child(
        dlg,
        "STATIC",
        "※実行先が割り当てられたトークンだけがコマンド実行 (exec) を利用できます。",
        0,
        24,
        340,
        512,
        20,
        ID_SH_TOKEN_NOTE,
    );

    // --- タブ 3: ログ ---
    child(
        dlg,
        "STATIC",
        "実行ログ（[ローカル] / [リモート] の実行結果・失敗 stderr 先頭・テスト結果）:",
        0,
        24,
        54,
        512,
        18,
        ID_SH_LOG_LABEL,
    );
    child(
        dlg,
        "EDIT",
        "",
        0x0004 | 0x0040 | 0x0800 | 0x00200000 | 0x00800000,
        24,
        78,
        512,
        354,
        ID_SH_LOG_EDIT,
    );

    // タブ枠外の下部固定: F15 ガード通知 (通常は空)
    child(dlg, "STATIC", "", 0, 12, 450, 536, 18, ID_SH_F15_NOTE);

    picker_apply_theme(dlg);
    let init_tab = initial_shell_tab();
    SendMessageW(tab, 0x130C, init_tab, 0); // TCM_SETCURSEL
    apply_shell_tab(dlg);
    refresh_shell_window(dlg);
    SetTimer(dlg, SHELL_TIMER_ID, 400, 0);
    ShowWindow(dlg, 5);
    UpdateWindow(dlg);
    win32::bring_to_front(dlg);
}

/// 初期表示タブ: 割り当て済みトークンがあれば「ログ」、未完了なら「トークン」
fn initial_shell_tab() -> usize {
    let sh = shared();
    let tokens = sh.tokens.lock().unwrap();
    if tokens.iter().any(|t| t.shell_user.is_some()) {
        TAB_SH_LOG
    } else {
        TAB_SH_TOKEN
    }
}

unsafe fn current_shell_tab(hwnd: Hwnd) -> usize {
    match SendMessageW(GetDlgItem(hwnd, ID_SH_TAB), TCM_GETCURSEL as u32, 0, 0) {
        0 => TAB_SH_LOCAL,
        1 => TAB_SH_REMOTE,
        2 => TAB_SH_TOKEN,
        3 => TAB_SH_LOG,
        _ => TAB_SH_LOCAL,
    }
}

unsafe fn apply_shell_tab(hwnd: Hwnd) {
    let tab = current_shell_tab(hwnd);
    let groups: [(usize, &[i32]); 4] = [
        (TAB_SH_LOCAL, SH_LOCAL_TAB_IDS),
        (TAB_SH_REMOTE, SH_REMOTE_TAB_IDS),
        (TAB_SH_TOKEN, SH_TOKEN_TAB_IDS),
        (TAB_SH_LOG, SH_LOG_TAB_IDS),
    ];
    for (idx, ids) in groups {
        let cmd = if tab == idx { 5 } else { 0 };
        for &id in ids {
            let ctl = GetDlgItem(hwnd, id);
            if ctl != 0 {
                ShowWindow(ctl, cmd);
            }
        }
    }
    if tab == TAB_SH_LOG {
        refresh_shell_log_if_needed(hwnd, true);
    }
    // 非表示タブのコントロール残像 (特に EDIT のスクロールバー・枠線) を確実に消す (#26)
    InvalidateRect(hwnd, std::ptr::null(), 1);
    UpdateWindow(hwnd);
}

pub(super) unsafe fn selected_remote_target(hwnd: Hwnd) -> Option<ShellUserEntry> {
    let sel = SendMessageW(GetDlgItem(hwnd, ID_SH_USER_LIST), LB_GETCURSEL as u32, 0, 0);
    if sel < 0 {
        return None;
    }
    let cfg = shared().shell_manager.get_config();
    cfg.users.get(sel as usize).cloned()
}

pub(super) unsafe fn refresh_kh_status(hwnd: Hwnd) {
    let cfg = shared().shell_manager.get_config();
    let kh_path = resolve_exe_relative(&cfg.known_hosts_file);
    let kh_text = match selected_remote_target(hwnd) {
        Some(entry) => {
            match read_known_hosts_fingerprint_for_host_cached(&kh_path, &entry.host, entry.port) {
                Some(fp) => format!(
                    "ホスト鍵 ({}:{}): 固定済み\r\n{}",
                    entry.host, entry.port, fp
                ),
                None => format!(
                    "ホスト鍵 ({}:{}): 未固定（上の「ホスト鍵を取得して固定」を実行してください）",
                    entry.host, entry.port
                ),
            }
        }
        None => "ホスト鍵: リモート接続先を追加・選択すると固定状態を表示します".to_string(),
    };
    SetWindowTextW(GetDlgItem(hwnd, ID_SH_KH_STATUS), wide(&kh_text).as_ptr());
}

unsafe fn refresh_bind_combo_selection(hwnd: Hwnd) {
    let sel = SendMessageW(GetDlgItem(hwnd, ID_SH_TOKEN_LIST), LB_GETCURSEL as u32, 0, 0);
    let combo = GetDlgItem(hwnd, ID_SH_BIND_COMBO);
    if sel < 0 {
        SendMessageW(combo, CB_SETCURSEL, 0, 0);
        return;
    }
    let tokens = shared().tokens.lock().unwrap().clone();
    let cfg = shared().shell_manager.get_config();
    let Some(entry) = tokens.get(sel as usize) else {
        SendMessageW(combo, CB_SETCURSEL, 0, 0);
        return;
    };
    let idx = match entry.shell_user.as_deref() {
        None => 0,
        Some(t) if is_local_target(t) => 1,
        Some(t) => cfg
            .users
            .iter()
            .position(|u| u.matches_target(t, &cfg.ssh_host, cfg.ssh_port))
            .map(|i| i + 2)
            .unwrap_or(0),
    };
    SendMessageW(combo, CB_SETCURSEL, idx, 0);
}

unsafe fn refresh_local_note(hwnd: Hwnd, local_shell: &str) {
    let note = if local_shell == "pwsh" && !command_exists_in_path("pwsh.exe") {
        "警告: pwsh.exe が PATH に見つかりません。Windows 標準の powershell へ切り替えてください。"
    } else {
        "鍵・SSH不要。TouchCursorMCP 本体と同じユーザー権限で直接実行されます。"
    };
    SetWindowTextW(GetDlgItem(hwnd, ID_SH_LOCAL_NOTE), wide(note).as_ptr());
}

/// ログタブ表示中のみ EDIT コントロールを更新する。
/// 非表示の EDIT へ EM_SCROLLCARET 等を送ると他タブ上に描画が漏れ出すため (#26)。
unsafe fn refresh_shell_log_if_needed(hwnd: Hwnd, force: bool) {
    if current_shell_tab(hwnd) != TAB_SH_LOG {
        return;
    }
    let mgr = &shared().shell_manager;
    let seq = mgr.shell_log_seq();
    let mut last = SHELL_LOG_LAST_SEQ.lock().unwrap();
    if !force && *last == seq {
        return;
    }
    *last = seq;
    drop(last);
    let text = mgr.shell_log_text();
    let edit = GetDlgItem(hwnd, ID_SH_LOG_EDIT);
    SetWindowTextW(edit, wide(&text).as_ptr());
    let len = text.encode_utf16().count();
    SendMessageW(edit, 0x00B1, len, len as isize); // EM_SETSEL
    SendMessageW(edit, 0x00B7, 0, 0); // EM_SCROLLCARET
}

pub(super) unsafe fn sync_test_status_label(hwnd: Hwnd, force: bool) {
    let cur = SHELL_TEST_STATUS.lock().unwrap().clone();
    let mut last = SHELL_TEST_STATUS_LAST.lock().unwrap();
    if !force && *last == cur {
        return;
    }
    *last = cur.clone();
    drop(last);
    SetWindowTextW(GetDlgItem(hwnd, ID_SH_TEST_STATUS), wide(&cur).as_ptr());
}

pub(super) unsafe fn sync_local_status_label(hwnd: Hwnd, force: bool) {
    let cur = SHELL_LOCAL_STATUS.lock().unwrap().clone();
    let mut last = SHELL_LOCAL_STATUS_LAST.lock().unwrap();
    if !force && *last == cur {
        return;
    }
    *last = cur.clone();
    drop(last);
    SetWindowTextW(GetDlgItem(hwnd, ID_SH_LOCAL_STATUS), wide(&cur).as_ptr());
}

pub(super) unsafe fn refresh_shell_window(hwnd: Hwnd) {
    let s = shared();
    let f15 = *s.allow_settings_operation.lock().unwrap();
    let cfg = s.shell_manager.get_config();
    let tokens = s.tokens.lock().unwrap().clone();

    SetWindowTextW(
        GetDlgItem(hwnd, ID_SH_F15_NOTE),
        wide(if f15 { SETTINGS_OP_NOTICE } else { "" }).as_ptr(),
    );

    // F15 ガード: F15 オン中は変更系・テスト系コントロールをすべて無効化
    for id in [
        ID_SH_USER_EDIT,
        ID_SH_REMOTE_SHELL_COMBO,
        ID_SH_USER_ADD,
        ID_SH_USER_DEL,
        ID_SH_KEYGEN,
        ID_SH_COPY_PUB,
        ID_SH_KH_FETCH,
        ID_SH_TEST,
        ID_SH_LOCAL_SHELL_COMBO,
        ID_SH_LOCAL_TEST,
        ID_SH_BIND_COMBO,
        ID_SH_BIND_SAVE,
    ] {
        EnableWindow(GetDlgItem(hwnd, id), if f15 { 0 } else { 1 });
    }

    // リモート接続先一覧
    let ulist = GetDlgItem(hwnd, ID_SH_USER_LIST);
    let prev_usel = SendMessageW(ulist, LB_GETCURSEL as u32, 0, 0);
    SendMessageW(ulist, LB_RESETCONTENT as u32, 0, 0);
    for u in &cfg.users {
        let has_key = resolve_exe_relative(&u.key_file).exists();
        let sh = u.effective_shell(&cfg.default_shell);
        let label = format!(
            "[{}] {} ({})",
            if has_key { "鍵あり" } else { "鍵なし" },
            u.target_id(),
            sh
        );
        SendMessageW(ulist, LB_ADDSTRING as u32, 0, wide(&label).as_ptr() as isize);
    }
    if !cfg.users.is_empty() {
        let idx = if prev_usel >= 0 && (prev_usel as usize) < cfg.users.len() {
            prev_usel as usize
        } else {
            0
        };
        SendMessageW(ulist, LB_SETCURSEL as u32, idx, 0);
    }
    refresh_kh_status(hwnd);

    // ローカル実行シェル
    let lsh_combo = GetDlgItem(hwnd, ID_SH_LOCAL_SHELL_COMBO);
    let lsh_idx = LOCAL_SHELL_CHOICES
        .iter()
        .position(|c| *c == cfg.local_shell)
        .unwrap_or(0);
    SendMessageW(lsh_combo, CB_SETCURSEL, lsh_idx, 0);
    refresh_local_note(hwnd, &cfg.local_shell);

    // 名前付きトークン一覧と実行先選択コンボ
    let tlist = GetDlgItem(hwnd, ID_SH_TOKEN_LIST);
    let prev_tsel = SendMessageW(tlist, LB_GETCURSEL as u32, 0, 0);
    SendMessageW(tlist, LB_RESETCONTENT as u32, 0, 0);
    for t in &tokens {
        let name = if t.name.is_empty() { "(無名)" } else { &t.name };
        let tag = if t.source == "oauth" { "[OAuth]" } else { "[手動]" };
        let bound = format_bound_target(t.shell_user.as_deref());
        let label = format!("{} {}  →  {}", tag, name, bound);
        SendMessageW(tlist, LB_ADDSTRING as u32, 0, wide(&label).as_ptr() as isize);
    }
    let combo = GetDlgItem(hwnd, ID_SH_BIND_COMBO);
    SendMessageW(combo, CB_RESETCONTENT, 0, 0);
    SendMessageW(combo, CB_ADDSTRING, 0, wide("（なし / 実行不可）").as_ptr() as isize);
    SendMessageW(combo, CB_ADDSTRING, 0, wide("ローカル（直起動）").as_ptr() as isize);
    for u in &cfg.users {
        SendMessageW(combo, CB_ADDSTRING, 0, wide(&u.target_id()).as_ptr() as isize);
    }
    if !tokens.is_empty() {
        EnableWindow(tlist, 1);
        let idx = if prev_tsel >= 0 && (prev_tsel as usize) < tokens.len() {
            prev_tsel as usize
        } else {
            0
        };
        SendMessageW(tlist, LB_SETCURSEL as u32, idx, 0);
    } else {
        for msg in [
            "（名前付きトークンが未発行です）",
            "本体「公開」タブで発行してください",
            "※設定画面のエージェント操作を許すはオフ",
        ] {
            SendMessageW(tlist, LB_ADDSTRING as u32, 0, wide(msg).as_ptr() as isize);
        }
        EnableWindow(tlist, 0);
        EnableWindow(GetDlgItem(hwnd, ID_SH_BIND_COMBO), 0);
        EnableWindow(GetDlgItem(hwnd, ID_SH_BIND_SAVE), 0);
    }
    *SHELL_TOKEN_SNAPSHOT.lock().unwrap() = tokens
        .iter()
        .map(|t| {
            (
                t.name.clone(),
                t.token_hash.clone(),
                t.source.clone(),
                t.shell_user.clone(),
            )
        })
        .collect();
    refresh_bind_combo_selection(hwnd);

    refresh_shell_log_if_needed(hwnd, true);
    sync_test_status_label(hwnd, true);
    sync_local_status_label(hwnd, true);
}

pub(super) unsafe extern "system" fn shell_dialog_proc(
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
                // タブページの 1px 枠線 (メイン設定窓と同方式)
                let dark = system_dark_mode();
                let line = CreateSolidBrush(if dark { 0x0040_4040 } else { 0x00C8_C8C8 });
                let page = win32::Rect {
                    left: px(10),
                    top: px(39),
                    right: px(550),
                    bottom: px(444),
                };
                FrameRect(w as isize, &page, line);
                DeleteObject(line);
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
        WM_TIMER => {
            if w == SHELL_TIMER_ID {
                refresh_shell_log_if_needed(hwnd, false);
                sync_test_status_label(hwnd, false);
                sync_local_status_label(hwnd, false);
                let cur_snap: Vec<(String, String, String, Option<String>)> = shared()
                    .tokens
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|t| {
                        (
                            t.name.clone(),
                            t.token_hash.clone(),
                            t.source.clone(),
                            t.shell_user.clone(),
                        )
                    })
                    .collect();
                if *SHELL_TOKEN_SNAPSHOT.lock().unwrap() != cur_snap {
                    refresh_shell_window(hwnd);
                }
            }
            0
        }
        WM_NOTIFY => {
            if l != 0 {
                let hdr = &*(l as *const NmHdr);
                if hdr.id == ID_SH_TAB as usize && hdr.code == TCN_SELCHANGE {
                    apply_shell_tab(hwnd);
                }
            }
            0
        }
        WM_COMMAND => {
            let id = (w & 0xFFFF) as i32;
            let code = ((w >> 16) & 0xFFFF) as u16;
            match id {
                ID_SH_USER_LIST if code == LBN_SELCHANGE => {
                    refresh_kh_status(hwnd);
                    SetWindowTextW(GetDlgItem(hwnd, ID_SH_COPY_STATUS), wide("").as_ptr());
                }
                ID_SH_USER_ADD => handle_add_user(hwnd),
                ID_SH_USER_DEL => handle_del_user(hwnd),
                ID_SH_KEYGEN => handle_keygen(hwnd),
                ID_SH_COPY_PUB => handle_copy_pubkey(hwnd),
                ID_SH_KH_FETCH => handle_fetch_known_hosts(hwnd),
                ID_SH_TEST => handle_remote_test(hwnd),
                ID_SH_LOCAL_TEST => handle_local_test(hwnd),
                ID_SH_LOCAL_SHELL_COMBO if code == CBN_SELCHANGE => {
                    let sel = SendMessageW(GetDlgItem(hwnd, ID_SH_LOCAL_SHELL_COMBO), CB_GETCURSEL, 0, 0);
                    if let Some(&choice) = LOCAL_SHELL_CHOICES.get(sel as usize) {
                        apply_local_shell_choice(hwnd, choice);
                    }
                }
                ID_SH_TOKEN_LIST if code == LBN_SELCHANGE => {
                    refresh_bind_combo_selection(hwnd);
                }
                ID_SH_BIND_SAVE => handle_bind_save(hwnd),
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, SHELL_TIMER_ID);
            *SHELL_HWND.lock().unwrap() = 0;
            *SHELL_OPENED_FROM_PICKER.lock().unwrap() = false;
            *SHELL_TEST_STATUS.lock().unwrap() = String::new();
            *SHELL_TEST_STATUS_LAST.lock().unwrap() = String::new();
            *SHELL_LOCAL_STATUS.lock().unwrap() = String::new();
            *SHELL_LOCAL_STATUS_LAST.lock().unwrap() = String::new();
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}
