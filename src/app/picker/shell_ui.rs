//! シェル設定の独立ウィンドウ (F15 対象外: エージェント操作常時拒否)。
//!
//! 公開タブの「シェル設定...」またはトレイメニューから開く。
//! 認証タブ・公開タブのレイアウトを肥大化させず、以下を 1 窓に完結させる:
//! 1. シェル受付 ON/OFF と状態表示 (公開タブ・トレイと双方向同期)
//! 2. OS ユーザー ⇔ 接続用の鍵 (SSH 秘密鍵) リスト、鍵生成+ACL設定、公開鍵コピー、接続テスト
//! 3. 名前付きトークン (公開口) → OS ユーザー紐付け (台帳 JSON 即時更新・再起動不要)
//! 4. 接続先のホスト鍵 (known_hosts) 取得・指紋確認・固定
//! 5. リモートシェル (default_shell) 選択と pwsh 不在警告
//! 6. シェル専用ログ欄 (失敗 stderr 先頭・テスト・鍵生成結果)

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use touchcursor_mcp::shell::{
    default_key_file_for_user, is_valid_ssh_token, parse_known_hosts_fingerprint,
    parse_whoami_user_sid, verify_strict_icacls_output, ShellUserEntry,
};

use super::*;
use crate::config::{persist_shell_default_shell, persist_shell_enabled, persist_shell_users};
use crate::shell_jobs::resolve_exe_relative;

pub(super) static SHELL_HWND: Mutex<Hwnd> = Mutex::new(0);
static SHELL_OPENED_FROM_PICKER: Mutex<bool> = Mutex::new(false);
static SHELL_LOG_LAST_SEQ: Mutex<u64> = Mutex::new(0);
static SHELL_TOKEN_SNAPSHOT: Mutex<Vec<(String, String, String, Option<String>)>> =
    Mutex::new(Vec::new());
static SHELL_KH_CACHE: Mutex<Option<(PathBuf, String, Option<String>)>> = Mutex::new(None);
static SHELL_TEST_STATUS: Mutex<String> = Mutex::new(String::new());
static SHELL_TEST_STATUS_LAST: Mutex<String> = Mutex::new(String::new());
static SHELL_TEST_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const TAB_SH_LOG: usize = 0;
const TAB_SH_SETUP: usize = 1;

const ID_SH_STATE_BOX: i32 = 700;
const ID_SH_STATE: i32 = 701;
const ID_SH_ENABLE: i32 = 702;
const ID_SH_F15_NOTE: i32 = 703;
const ID_SH_TAB: i32 = 704;
const ID_SH_SEC1_LABEL: i32 = 709;
const ID_SH_USER_LIST: i32 = 710;
const ID_SH_USER_EDIT: i32 = 711;
const ID_SH_USER_ADD: i32 = 712;
const ID_SH_USER_DEL: i32 = 713;
const ID_SH_KEYGEN: i32 = 714;
const ID_SH_COPY_PUB: i32 = 715;
const ID_SH_TEST: i32 = 716;
const ID_SH_COPY_STATUS: i32 = 717;
const ID_SH_SEC1_HINT: i32 = 718;
const ID_SH_SEC3_LABEL: i32 = 719;
const ID_SH_TOKEN_LIST: i32 = 720;
const ID_SH_BIND_COMBO: i32 = 721;
const ID_SH_BIND_SAVE: i32 = 722;
const ID_SH_BIND_LABEL: i32 = 723;
const ID_SH_SEC2_LABEL: i32 = 729;
const ID_SH_KH_STATUS: i32 = 730;
const ID_SH_KH_FETCH: i32 = 731;
const ID_SH_TEST_STATUS: i32 = 732;
const ID_SH_SEC4_LABEL: i32 = 739;
const ID_SH_SHELL_COMBO: i32 = 740;
const ID_SH_SHELL_SWITCH_PS: i32 = 741;
const ID_SH_SHELL_NOTE: i32 = 742;
const ID_SH_LOG_EDIT: i32 = 750;
const ID_SH_LOG_LABEL: i32 = 751;

const SH_LOG_TAB_IDS: &[i32] = &[ID_SH_LOG_LABEL, ID_SH_LOG_EDIT];
const SH_SETUP_TAB_IDS: &[i32] = &[
    ID_SH_SEC1_LABEL,
    ID_SH_USER_LIST,
    ID_SH_USER_EDIT,
    ID_SH_USER_ADD,
    ID_SH_USER_DEL,
    ID_SH_KEYGEN,
    ID_SH_COPY_PUB,
    ID_SH_SEC1_HINT,
    ID_SH_COPY_STATUS,
    ID_SH_SEC2_LABEL,
    ID_SH_KH_FETCH,
    ID_SH_TEST,
    ID_SH_TEST_STATUS,
    ID_SH_KH_STATUS,
    ID_SH_SEC3_LABEL,
    ID_SH_TOKEN_LIST,
    ID_SH_BIND_LABEL,
    ID_SH_BIND_COMBO,
    ID_SH_BIND_SAVE,
    ID_SH_SEC4_LABEL,
    ID_SH_SHELL_COMBO,
    ID_SH_SHELL_NOTE,
];

const SHELL_TIMER_ID: usize = 101;
const SHELL_CHOICES: &[&str] = &["powershell", "pwsh", "cmd", "bash", "sh"];

const CB_ADDSTRING: u32 = 0x0143;
const CB_RESETCONTENT: u32 = 0x014B;
const CB_GETCURSEL: u32 = 0x0147;
const CB_SETCURSEL: u32 = 0x014E;
const LBN_SELCHANGE: u16 = 1;
const CBN_SELCHANGE: u16 = 1;

fn get_edit_text(hwnd: Hwnd, id: i32) -> String {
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

fn find_system_exe(name: &str) -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(root) = std::env::var("SystemRoot") {
            let sys_ssh = PathBuf::from(&root).join("System32").join("OpenSSH").join(name);
            if sys_ssh.exists() {
                return sys_ssh;
            }
            let sys32 = PathBuf::from(&root).join("System32").join(name);
            if sys32.exists() {
                return sys32;
            }
        }
    }
    PathBuf::from(name)
}

fn command_exists_in_path(exe_name: &str) -> bool {
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            if dir.join(exe_name).is_file() {
                return true;
            }
        }
    }
    false
}

fn run_hidden_cmd(exe: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.output()
        .map_err(|e| format!("{} 実行失敗: {}", exe.display(), e))
}

fn read_known_hosts_fingerprint_uncached(kh_path: &Path) -> Option<String> {
    if !kh_path.exists() {
        return None;
    }
    let text = std::fs::read_to_string(kh_path).ok()?;
    if !text.lines().any(|l| !l.trim().is_empty() && !l.trim().starts_with('#')) {
        return None;
    }
    let keygen = find_system_exe("ssh-keygen.exe");
    let kh_str = kh_path.to_string_lossy();
    let out = run_hidden_cmd(&keygen, &["-lf", &kh_str]).ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    parse_known_hosts_fingerprint(&stdout)
}

fn read_known_hosts_fingerprint_cached(kh_path: &Path) -> Option<String> {
    let text = match std::fs::read_to_string(kh_path) {
        Ok(s) => s,
        Err(_) => {
            *SHELL_KH_CACHE.lock().unwrap() = None;
            return None;
        }
    };
    if !text.lines().any(|l| !l.trim().is_empty() && !l.trim().starts_with('#')) {
        *SHELL_KH_CACHE.lock().unwrap() = None;
        return None;
    }
    {
        let cache = SHELL_KH_CACHE.lock().unwrap();
        if let Some((ref p, ref prev_text, ref fp)) = *cache {
            if p == kh_path && prev_text == &text {
                return fp.clone();
            }
        }
    }
    let fp = read_known_hosts_fingerprint_uncached(kh_path);
    *SHELL_KH_CACHE.lock().unwrap() = Some((kh_path.to_path_buf(), text, fp.clone()));
    fp
}

/// 公開タブ・トレイ・シェル設定窓のシェル受付トグルと F15 状態をまとめて同期する
pub(super) unsafe fn sync_shell_enabled_ui(main_hwnd: Hwnd) {
    let s = shared();
    let on = *s.shell_enabled.lock().unwrap();
    let f15 = *s.allow_settings_operation.lock().unwrap();
    if main_hwnd != 0 {
        set_check(main_hwnd, ID_PUB_SHELL_ENABLE, on);
        EnableWindow(GetDlgItem(main_hwnd, ID_PUB_SHELL_ENABLE), if f15 { 0 } else { 1 });
        sync_operation_ui(main_hwnd);
    }
    let sh = *SHELL_HWND.lock().unwrap();
    if sh != 0 {
        set_check(sh, ID_SH_ENABLE, on);
        refresh_shell_window(sh);
    }
}

/// シェル受付 ON/OFF を変更し、ini 保存・必要なら kill_all・全 UI 同期を行う
pub(super) unsafe fn set_shell_enabled(main_hwnd: Hwnd, next: bool) {
    let s = shared();
    if *s.allow_settings_operation.lock().unwrap() {
        sync_shell_enabled_ui(main_hwnd);
        return;
    }
    *s.shell_enabled.lock().unwrap() = next;
    persist_shell_enabled(next);
    if !next {
        s.shell_manager.kill_all();
    }
    let msg = if next {
        "shell execution enabled"
    } else {
        "shell execution disabled"
    };
    log_line(msg);
    s.shell_manager.push_shell_log(if next {
        "シェル受付をオンにしました"
    } else {
        "シェル受付をオフにしました"
    });
    sync_shell_enabled_ui(main_hwnd);
}

/// 設定窓（公開タブ／操作盤）経由で開かれていた場合のみシェル設定窓を閉じる (#9)
pub(super) unsafe fn close_shell_window_if_from_picker() {
    if !*SHELL_OPENED_FROM_PICKER.lock().unwrap() {
        return;
    }
    let sh_dlg = *SHELL_HWND.lock().unwrap();
    if sh_dlg != 0 {
        DestroyWindow(sh_dlg);
    }
}

/// シェル設定ウィンドウを開く (既に開いていれば経路を変えず前面化のみ)
pub(super) unsafe fn open_shell_settings_window(owner: Hwnd, from_picker: bool) {
    let existing = *SHELL_HWND.lock().unwrap();
    if existing != 0 {
        win32::bring_to_front(existing);
        refresh_shell_window(existing);
        return;
    }
    let mut want = win32::Rect {
        left: 0,
        top: 0,
        right: px(560),
        bottom: px(582),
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
        wide("TouchCursorMCP - シェル設定").as_ptr(),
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
        win32::error_box(owner, "シェル設定ウィンドウの作成に失敗しました", "TouchCursorMCP");
        return;
    }
    *SHELL_HWND.lock().unwrap() = dlg;
    *SHELL_OPENED_FROM_PICKER.lock().unwrap() = from_picker;
    *SHELL_LOG_LAST_SEQ.lock().unwrap() = 0;
    *SHELL_TEST_STATUS_LAST.lock().unwrap() = String::new();

    // 上部共通エリア: 状態枠 + 有効チェック
    // child() は WS_CLIPSIBLINGS を付与するため、中身を先に作り最後に BS_GROUPBOX を置く
    // (BS_GROUPBOX を先に作ると Z 順が最前面になり中身がクリップされて真っ白になる)
    child(dlg, "STATIC", "", 0, 24, 20, 512, 20, ID_SH_STATE);
    child(dlg, "BUTTON", "SSH（シェル実行）を有効にする", 0x00000003, 24, 44, 230, 22, ID_SH_ENABLE);
    child(dlg, "STATIC", "", 0, 260, 46, 276, 20, ID_SH_F15_NOTE);
    child(dlg, "BUTTON", "", 0x00000007, 12, 8, 536, 66, ID_SH_STATE_BOX);

    // タブ帯（「ログ」 / 「設定」）
    let tab = child(dlg, "SysTabControl32", "", 0, 12, 82, 536, 30, ID_SH_TAB);
    for (i, label) in ["ログ", "設定"].iter().enumerate() {
        let mut text = wide(label);
        let item = TcItemW {
            mask: 0x00000001, // TCIF_TEXT
            state: 0,
            state_mask: 0,
            text: text.as_mut_ptr(),
            text_max: 0,
            image: 0,
            lparam: 0,
        };
        SendMessageW(tab, TCM_INSERTITEMW as u32, i, &item as *const TcItemW as isize);
    }

    // --- タブ 0: ログ ---
    child(
        dlg,
        "STATIC",
        "シェルログ（実行履歴・失敗時の stderr 先頭・接続テスト・鍵生成結果）",
        0,
        12,
        124,
        536,
        20,
        ID_SH_LOG_LABEL,
    );
    child(
        dlg,
        "EDIT",
        "",
        0x0004 | 0x0040 | 0x0800 | 0x00200000 | 0x00800000,
        12,
        148,
        536,
        420,
        ID_SH_LOG_EDIT,
    );

    // --- タブ 1: 設定（実作業順: 1.鍵 → 2.ホスト鍵＆接続テスト → 3.トークン紐付け → 4.シェル） ---
    // 1. OS ユーザー ⇔ 接続用の鍵
    child(
        dlg,
        "STATIC",
        "1. OS ユーザーと接続用の鍵（権限は OS アカウントの ACL で決まります）",
        0,
        12,
        124,
        536,
        18,
        ID_SH_SEC1_LABEL,
    );
    child(dlg, "LISTBOX", "", 0x0001 | 0x00800000 | 0x00200000, 12, 146, 256, 70, ID_SH_USER_LIST);
    let user_edit = child(dlg, "EDIT", "", 0x00000080 | 0x00800000, 278, 146, 150, 24, ID_SH_USER_EDIT);
    SendMessageW(user_edit, 0x1501, 1, wide("OS ユーザー名").as_ptr() as isize);
    child(dlg, "BUTTON", "追加", 0, 434, 145, 54, 26, ID_SH_USER_ADD);
    child(dlg, "BUTTON", "削除", 0, 494, 145, 54, 26, ID_SH_USER_DEL);
    child(dlg, "BUTTON", "接続用の鍵を生成", 0, 278, 180, 124, 28, ID_SH_KEYGEN);
    child(dlg, "BUTTON", "登録用文面をコピー", 0, 408, 180, 140, 28, ID_SH_COPY_PUB);
    child(
        dlg,
        "STATIC",
        "手順: 鍵を生成したら「登録用文面をコピー」を押し、AI エージェントへ貼り付けて\r\nauthorized_keys への登録を進めてください。",
        0,
        12,
        222,
        536,
        34,
        ID_SH_SEC1_HINT,
    );
    child(dlg, "STATIC", "", 0, 12, 258, 536, 18, ID_SH_COPY_STATUS);

    // 2. 接続先のホスト鍵 (known_hosts) と接続テスト
    child(
        dlg,
        "STATIC",
        "2. 接続先のホスト鍵（known_hosts）と接続テスト ※公開鍵登録後に実行",
        0,
        12,
        286,
        536,
        18,
        ID_SH_SEC2_LABEL,
    );
    child(dlg, "BUTTON", "ホスト鍵を取得して固定", 0, 12, 308, 170, 28, ID_SH_KH_FETCH);
    child(dlg, "BUTTON", "接続テスト (whoami)", 0, 188, 308, 148, 28, ID_SH_TEST);
    child(dlg, "STATIC", "", 0, 342, 313, 206, 20, ID_SH_TEST_STATUS);
    child(dlg, "STATIC", "", 0, 12, 342, 536, 38, ID_SH_KH_STATUS);

    // 3. 名前付きトークン → OS ユーザー紐付け
    child(
        dlg,
        "STATIC",
        "3. 名前付きトークンと OS ユーザーの紐付け",
        0,
        12,
        392,
        536,
        18,
        ID_SH_SEC3_LABEL,
    );
    child(dlg, "LISTBOX", "", 0x0001 | 0x00800000 | 0x00200000, 12, 414, 300, 82, ID_SH_TOKEN_LIST);
    child(dlg, "STATIC", "割り当てる OS ユーザー:", 0, 322, 414, 226, 18, ID_SH_BIND_LABEL);
    child(dlg, "COMBOBOX", "", 0x0003 | 0x00200000, 322, 436, 150, 160, ID_SH_BIND_COMBO);
    child(dlg, "BUTTON", "保存", 0, 478, 435, 70, 26, ID_SH_BIND_SAVE);

    // 4. リモートシェル (default_shell)
    child(dlg, "STATIC", "4. リモートシェル:", 0, 12, 510, 116, 20, ID_SH_SEC4_LABEL);
    let sh_combo = child(dlg, "COMBOBOX", "", 0x0003 | 0x00200000, 130, 507, 120, 160, ID_SH_SHELL_COMBO);
    for ch in SHELL_CHOICES {
        SendMessageW(sh_combo, CB_ADDSTRING, 0, wide(ch).as_ptr() as isize);
    }
    child(dlg, "BUTTON", "powershell に切替", 0, 258, 506, 164, 26, ID_SH_SHELL_SWITCH_PS);
    child(dlg, "STATIC", "", 0, 12, 538, 536, 30, ID_SH_SHELL_NOTE);

    picker_apply_theme(dlg);
    let init_tab = if should_open_setup_tab() { TAB_SH_SETUP } else { TAB_SH_LOG };
    SendMessageW(tab, 0x130C, init_tab, 0); // TCM_SETCURSEL
    refresh_shell_window(dlg);
    apply_shell_tab(dlg);
    SetTimer(dlg, SHELL_TIMER_ID, 500, 0);
    ShowWindow(dlg, 5);
    UpdateWindow(dlg);
}

/// セットアップ未完了（ユーザー/鍵/ホスト鍵固定/紐付けのいずれか欠け）なら設定タブを初期選択にする
fn should_open_setup_tab() -> bool {
    let s = shared();
    let cfg = s.shell_manager.get_config();
    if cfg.users.is_empty() {
        return true;
    }
    let has_any_key = cfg
        .users
        .iter()
        .any(|u| resolve_exe_relative(&u.key_file).exists());
    if !has_any_key {
        return true;
    }
    let kh_path = resolve_exe_relative(&cfg.known_hosts_file);
    if read_known_hosts_fingerprint_cached(&kh_path).is_none() {
        return true;
    }
    let tokens = s.tokens.lock().unwrap();
    !tokens.iter().any(|t| t.shell_user.is_some())
}

unsafe fn is_setup_tab_active(hwnd: Hwnd) -> bool {
    let tab = GetDlgItem(hwnd, ID_SH_TAB);
    if tab == 0 {
        return true;
    }
    SendMessageW(tab, TCM_GETCURSEL as u32, 0, 0) as usize == TAB_SH_SETUP
}

unsafe fn apply_shell_tab(hwnd: Hwnd) {
    let setup = is_setup_tab_active(hwnd);
    for &id in SH_LOG_TAB_IDS {
        ShowWindow(GetDlgItem(hwnd, id), if setup { 0 } else { 5 });
    }
    for &id in SH_SETUP_TAB_IDS {
        ShowWindow(GetDlgItem(hwnd, id), if setup { 5 } else { 0 });
    }
    let cfg = shared().shell_manager.get_config();
    refresh_shell_note(hwnd, &cfg.default_shell);
    InvalidateRect(hwnd, std::ptr::null(), 1);
}

unsafe fn sync_test_status_label(hwnd: Hwnd, force: bool) {
    let cur = SHELL_TEST_STATUS.lock().unwrap().clone();
    let mut last = SHELL_TEST_STATUS_LAST.lock().unwrap();
    if !force && *last == cur {
        return;
    }
    *last = cur.clone();
    drop(last);
    SetWindowTextW(GetDlgItem(hwnd, ID_SH_TEST_STATUS), wide(&cur).as_ptr());
}

unsafe fn selected_os_user(hwnd: Hwnd) -> Option<ShellUserEntry> {
    let sel = SendMessageW(GetDlgItem(hwnd, ID_SH_USER_LIST), LB_GETCURSEL as u32, 0, 0);
    if sel < 0 {
        return None;
    }
    let cfg = shared().shell_manager.get_config();
    cfg.users.get(sel as usize).cloned()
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
    let idx = entry
        .shell_user
        .as_deref()
        .and_then(|u| cfg.users.iter().position(|e| e.user == u))
        .map(|i| i + 1)
        .unwrap_or(0);
    SendMessageW(combo, CB_SETCURSEL, idx, 0);
}

unsafe fn refresh_shell_note(hwnd: Hwnd, default_shell: &str) {
    let missing_pwsh = default_shell == "pwsh" && !command_exists_in_path("pwsh.exe");
    let show_switch = missing_pwsh && is_setup_tab_active(hwnd);
    ShowWindow(GetDlgItem(hwnd, ID_SH_SHELL_SWITCH_PS), if show_switch { 5 } else { 0 });
    let note = if missing_pwsh {
        "警告: pwsh.exe が PATH に見つかりません。Windows 標準の powershell へ切り替えてください。"
    } else if default_shell == "bash" || default_shell == "sh" {
        "注記: bash / sh は WSL2 側の sshd へ接続する構成が前提です。"
    } else {
        ""
    };
    SetWindowTextW(GetDlgItem(hwnd, ID_SH_SHELL_NOTE), wide(note).as_ptr());
}

unsafe fn refresh_shell_log_if_needed(hwnd: Hwnd, force: bool) {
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

pub(super) unsafe fn refresh_shell_window(hwnd: Hwnd) {
    let s = shared();
    let on = *s.shell_enabled.lock().unwrap();
    let f15 = *s.allow_settings_operation.lock().unwrap();
    let cfg = s.shell_manager.get_config();
    let tokens = s.tokens.lock().unwrap().clone();

    // 状態枠
    let user_summary = if cfg.users.is_empty() {
        "ユーザー未登録".to_string()
    } else {
        let names: Vec<&str> = cfg.users.iter().map(|u| u.user.as_str()).collect();
        names.join(", ")
    };
    let state_text = format!(
        "現在: シェル受付 {}（{}:{} / {}）",
        if on { "オン" } else { "オフ" },
        cfg.ssh_host,
        cfg.ssh_port,
        user_summary
    );
    SetWindowTextW(GetDlgItem(hwnd, ID_SH_STATE), wide(&state_text).as_ptr());
    set_check(hwnd, ID_SH_ENABLE, on);
    SetWindowTextW(
        GetDlgItem(hwnd, ID_SH_F15_NOTE),
        wide(if f15 { SETTINGS_OP_NOTICE } else { "" }).as_ptr(),
    );

    // F15 ガード: F15 オン中は変更系・テスト系コントロールをすべて無効化
    for id in [
        ID_SH_ENABLE,
        ID_SH_USER_EDIT,
        ID_SH_USER_ADD,
        ID_SH_USER_DEL,
        ID_SH_KEYGEN,
        ID_SH_COPY_PUB,
        ID_SH_TEST,
        ID_SH_BIND_COMBO,
        ID_SH_BIND_SAVE,
        ID_SH_KH_FETCH,
        ID_SH_SHELL_COMBO,
        ID_SH_SHELL_SWITCH_PS,
    ] {
        EnableWindow(GetDlgItem(hwnd, id), if f15 { 0 } else { 1 });
    }

    // 1. OS ユーザー一覧
    let ulist = GetDlgItem(hwnd, ID_SH_USER_LIST);
    let prev_usel = SendMessageW(ulist, LB_GETCURSEL as u32, 0, 0);
    SendMessageW(ulist, LB_RESETCONTENT as u32, 0, 0);
    for u in &cfg.users {
        let has_key = resolve_exe_relative(&u.key_file).exists();
        let label = format!("[{}] {}", if has_key { "鍵あり" } else { "鍵なし" }, u.user);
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

    // 2. 名前付きトークン一覧と OS ユーザー選択コンボ
    let tlist = GetDlgItem(hwnd, ID_SH_TOKEN_LIST);
    let prev_tsel = SendMessageW(tlist, LB_GETCURSEL as u32, 0, 0);
    SendMessageW(tlist, LB_RESETCONTENT as u32, 0, 0);
    for t in &tokens {
        let name = if t.name.is_empty() { "(無名)" } else { &t.name };
        let tag = if t.source == "oauth" { "[OAuth]" } else { "[手動]" };
        let bound = t.shell_user.as_deref().unwrap_or("なし");
        let label = format!("{} {}  →  {}", tag, name, bound);
        SendMessageW(tlist, LB_ADDSTRING as u32, 0, wide(&label).as_ptr() as isize);
    }
    let combo = GetDlgItem(hwnd, ID_SH_BIND_COMBO);
    SendMessageW(combo, CB_RESETCONTENT, 0, 0);
    SendMessageW(combo, CB_ADDSTRING, 0, wide("（なし / シェル不可）").as_ptr() as isize);
    for u in &cfg.users {
        SendMessageW(combo, CB_ADDSTRING, 0, wide(&u.user).as_ptr() as isize);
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

    // 3. known_hosts 状態
    let kh_path = resolve_exe_relative(&cfg.known_hosts_file);
    let kh_text = match read_known_hosts_fingerprint_cached(&kh_path) {
        Some(fp) => format!("状態: 固定済み ({})\r\n{}", cfg.known_hosts_file, fp),
        None => format!(
            "状態: 未固定 ({})\r\n上の「ホスト鍵を取得して固定」で {}:{} のホスト鍵を取得してください",
            cfg.known_hosts_file, cfg.ssh_host, cfg.ssh_port
        ),
    };
    SetWindowTextW(GetDlgItem(hwnd, ID_SH_KH_STATUS), wide(&kh_text).as_ptr());

    // 4. default_shell
    let sh_combo = GetDlgItem(hwnd, ID_SH_SHELL_COMBO);
    let sh_idx = SHELL_CHOICES
        .iter()
        .position(|c| *c == cfg.default_shell.as_str())
        .unwrap_or(0);
    SendMessageW(sh_combo, CB_SETCURSEL, sh_idx, 0);
    refresh_shell_note(hwnd, &cfg.default_shell);

    // 専用ログ・接続テスト状態
    refresh_shell_log_if_needed(hwnd, true);
    sync_test_status_label(hwnd, true);
}

unsafe fn handle_add_user(hwnd: Hwnd) {
    if *shared().allow_settings_operation.lock().unwrap() {
        return;
    }
    let name = get_edit_text(hwnd, ID_SH_USER_EDIT);
    if !is_valid_ssh_token(&name) {
        win32::error_box(
            hwnd,
            "OS ユーザー名が不正です（空白・記号・- 始まりは使えません）。",
            "TouchCursorMCP",
        );
        return;
    }
    let mgr = &shared().shell_manager;
    let mut cfg = mgr.get_config();
    if cfg.users.iter().any(|u| u.user == name) {
        win32::info_box(hwnd, "その OS ユーザーは既に登録されています。", "TouchCursorMCP");
        return;
    }
    let key_file = default_key_file_for_user(&name);
    cfg.users.push(ShellUserEntry {
        user: name.clone(),
        key_file: key_file.clone(),
    });
    mgr.set_users(cfg.users.clone());
    persist_shell_users(&cfg.users);
    SetWindowTextW(GetDlgItem(hwnd, ID_SH_USER_EDIT), wide("").as_ptr());
    let msg = format!("OS ユーザーを追加しました: {} ({})", name, key_file);
    log_line(&msg);
    mgr.push_shell_log(&msg);
    refresh_shell_window(hwnd);
}

unsafe fn handle_del_user(hwnd: Hwnd) {
    if *shared().allow_settings_operation.lock().unwrap() {
        return;
    }
    let Some(entry) = selected_os_user(hwnd) else {
        return;
    };
    if !win32::confirm_box(
        hwnd,
        &format!(
            "OS ユーザー「{}」をリストから削除しますか？\n（秘密鍵ファイル自体は自動削除しません。紐付いていた名前付きトークンはシェル不可になり、稼働中ジョブも停止します）",
            entry.user
        ),
        "TouchCursorMCP",
    ) {
        return;
    }
    let mgr = &shared().shell_manager;
    let mut cfg = mgr.get_config();
    cfg.users.retain(|u| u.user != entry.user);
    mgr.set_users(cfg.users.clone());
    persist_shell_users(&cfg.users);
    mgr.kill_by_user(&entry.user);

    // 削除したユーザーに紐付いていた名前付きトークンを解除して即時保存
    let (keys_snap, toks_snap, unbound_count) = {
        let s = shared();
        let mut toks = s.tokens.lock().unwrap();
        let mut cnt = 0usize;
        for t in toks.iter_mut() {
            if t.shell_user.as_deref() == Some(entry.user.as_str()) {
                t.shell_user = None;
                cnt += 1;
            }
        }
        let ts = toks.clone();
        drop(toks);
        let ks = shared().keys.lock().unwrap().clone();
        (ks, ts, cnt)
    };
    if unbound_count > 0 {
        persist_auth(&keys_snap, &toks_snap);
    }
    let msg = format!("OS ユーザーを削除しました: {} (紐付け解除 {} 件)", entry.user, unbound_count);
    log_line(&msg);
    mgr.push_shell_log(&msg);
    refresh_shell_window(hwnd);
}

fn current_user_sid() -> Result<String, String> {
    let whoami = find_system_exe("whoami.exe");
    let out = run_hidden_cmd(&whoami, &["/user", "/fo", "csv", "/nh"])?;
    if !out.status.success() {
        return Err("whoami /user の実行に失敗しました".into());
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    parse_whoami_user_sid(&stdout)
        .ok_or_else(|| "現在ユーザーの SID を取得できませんでした".into())
}

fn apply_strict_key_acl(target: &Path, mgr: &crate::shell_jobs::ShellManager) -> Result<(), String> {
    let icacls = find_system_exe("icacls.exe");
    let sid = current_user_sid()?;
    let grant_user = format!("*{}:(F)", sid);
    let target_str = target.to_string_lossy().to_string();
    // 既存の明示 ACE を掃除するため、まず継承リセットしてから継承削除＋2件のみ付与する
    let reset_out = run_hidden_cmd(&icacls, &[&target_str, "/reset"])?;
    if !reset_out.status.success() {
        let err = String::from_utf8_lossy(&reset_out.stderr);
        let out_s = String::from_utf8_lossy(&reset_out.stdout);
        return Err(format!("icacls /reset 失敗: {} {}", out_s.trim(), err.trim()));
    }
    let out = run_hidden_cmd(
        &icacls,
        &[&target_str, "/inheritance:r", "/grant:r", &grant_user, "*S-1-5-18:(F)"],
    )?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let out_s = String::from_utf8_lossy(&out.stdout);
        return Err(format!("icacls 失敗: {} {}", out_s.trim(), err.trim()));
    }
    // 言語非依存で ACE 行数 (2 件のみ) と広すぎるグループの不在を検証する
    let verify = run_hidden_cmd(&icacls, &[&target_str])?;
    if !verify.status.success() {
        return Err(format!("ACL 検証コマンド失敗 ({})", target_str));
    }
    let v_out = String::from_utf8_lossy(&verify.stdout);
    if let Err(reason) = verify_strict_icacls_output(&v_out, &target_str) {
        return Err(format!("ACL 検証失敗 ({}): {}", target_str, reason));
    }
    mgr.push_shell_log(&format!("ACL 設定・検証OK ({} + SYSTEM のみ): {}", sid, target_str));
    Ok(())
}

unsafe fn handle_keygen(hwnd: Hwnd) {
    if *shared().allow_settings_operation.lock().unwrap() {
        return;
    }
    let Some(entry) = selected_os_user(hwnd) else {
        win32::info_box(hwnd, "先に OS ユーザーを追加・選択してください。", "TouchCursorMCP");
        return;
    };
    let key_path = resolve_exe_relative(&entry.key_file);
    let pub_path = resolve_exe_relative(&format!("{}.pub", entry.key_file));
    if key_path.exists() {
        if !win32::confirm_box(
            hwnd,
            &format!(
                "「{}」の接続用の鍵は既に存在します。上書き再生成しますか？\n上書きすると、このユーザーの authorized_keys に登録済みの旧公開鍵は無効になります。",
                entry.user
            ),
            "TouchCursorMCP",
        ) {
            return;
        }
    }
    let mgr = &shared().shell_manager;
    if let Some(parent) = key_path.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            let msg = format!("鍵フォルダ作成失敗: {}", e);
            mgr.push_shell_log(&msg);
            win32::error_box(hwnd, &msg, "TouchCursorMCP");
            return;
        }
        if let Err(e) = apply_strict_key_acl(parent, mgr) {
            mgr.push_shell_log(&e);
            win32::error_box(hwnd, &e, "TouchCursorMCP");
            return;
        }
    }
    // 既存鍵を失わないよう一時パスに生成＋厳格ACL＋読取確認してから置換する
    let tmp_key = resolve_exe_relative(&format!("{}.new", entry.key_file));
    let tmp_pub = resolve_exe_relative(&format!("{}.new.pub", entry.key_file));
    let _ = std::fs::remove_file(&tmp_key);
    let _ = std::fs::remove_file(&tmp_pub);

    let keygen = find_system_exe("ssh-keygen.exe");
    let tmp_key_str = tmp_key.to_string_lossy().to_string();
    let comment = format!("TouchCursorMCP-{}", entry.user);
    let out = match run_hidden_cmd(&keygen, &["-t", "ed25519", "-N", "", "-C", &comment, "-f", &tmp_key_str]) {
        Ok(o) => o,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp_key);
            let _ = std::fs::remove_file(&tmp_pub);
            mgr.push_shell_log(&e);
            win32::error_box(hwnd, &e, "TouchCursorMCP");
            return;
        }
    };
    if !out.status.success() {
        let _ = std::fs::remove_file(&tmp_key);
        let _ = std::fs::remove_file(&tmp_pub);
        let err = String::from_utf8_lossy(&out.stderr);
        let msg = format!("ssh-keygen 失敗: {}", err.trim());
        mgr.push_shell_log(&msg);
        win32::error_box(hwnd, &msg, "TouchCursorMCP");
        return;
    }
    if let Err(e) = apply_strict_key_acl(&tmp_key, mgr) {
        let _ = std::fs::remove_file(&tmp_key);
        let _ = std::fs::remove_file(&tmp_pub);
        mgr.push_shell_log(&e);
        win32::error_box(hwnd, &e, "TouchCursorMCP");
        return;
    }
    if let Err(e) = std::fs::File::open(&tmp_key) {
        let _ = std::fs::remove_file(&tmp_key);
        let _ = std::fs::remove_file(&tmp_pub);
        let msg = format!("生成した秘密鍵の読取確認に失敗しました: {}", e);
        mgr.push_shell_log(&msg);
        win32::error_box(hwnd, &msg, "TouchCursorMCP");
        return;
    }
    if let Err(e) = std::fs::rename(&tmp_key, &key_path) {
        let _ = std::fs::remove_file(&tmp_key);
        let _ = std::fs::remove_file(&tmp_pub);
        let msg = format!("秘密鍵の配置に失敗しました: {}", e);
        mgr.push_shell_log(&msg);
        win32::error_box(hwnd, &msg, "TouchCursorMCP");
        return;
    }
    if let Err(e) = std::fs::rename(&tmp_pub, &pub_path) {
        let _ = std::fs::remove_file(&tmp_pub);
        let msg = format!("公開鍵の配置に失敗しました: {}", e);
        mgr.push_shell_log(&msg);
        win32::error_box(hwnd, &msg, "TouchCursorMCP");
        return;
    }
    let msg = format!("接続用の鍵を生成しました: {} ({})", entry.user, entry.key_file);
    log_line(&msg);
    mgr.push_shell_log(&msg);
    *SHELL_TEST_STATUS.lock().unwrap() = "鍵を生成しました".to_string();
    refresh_shell_window(hwnd);
}

unsafe fn handle_copy_pubkey(hwnd: Hwnd) {
    if *shared().allow_settings_operation.lock().unwrap() {
        return;
    }
    let Some(entry) = selected_os_user(hwnd) else {
        win32::info_box(hwnd, "先に OS ユーザーを追加・選択してください。", "TouchCursorMCP");
        return;
    };
    let pub_path = resolve_exe_relative(&format!("{}.pub", entry.key_file));
    let pubkey_line = std::fs::read_to_string(&pub_path)
        .ok()
        .and_then(|s| {
            s.lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .map(str::to_string)
        });
    match pubkey_line {
        Some(pubkey) => {
            let prompt = format!(
                "TouchCursorMCP の SSH シェル実行用に、以下の公開鍵を authorized_keys へ登録したいです。\r\n\
                \r\n\
                まず、この Windows PC に OpenSSH Server (sshd) が入っているか・稼働しているかをユーザーに確認してください。\r\n\
                稼働している場合は、OS ユーザー「{}」の authorized_keys の登録先（sshd_config の AuthorizedKeysFile に応じた場所）を案内し、以下の 1 行を登録する手順を教えてください。\r\n\
                \r\n\
                no-port-forwarding,no-agent-forwarding,no-X11-forwarding,no-pty {}",
                entry.user, pubkey
            );
            if set_clipboard_text(&prompt) {
                SetWindowTextW(
                    GetDlgItem(hwnd, ID_SH_COPY_STATUS),
                    wide(&format!("登録用文面をコピーしました（{}）", entry.user)).as_ptr(),
                );
                shared()
                    .shell_manager
                    .push_shell_log(&format!("エージェント向け登録文面をコピーしました ({})", entry.user));
            } else {
                win32::error_box(hwnd, "クリップボードへのコピーに失敗しました。もう一度お試しください。", "TouchCursorMCP");
            }
        }
        None => {
            win32::info_box(hwnd, "先に「接続用の鍵を生成」を実行してください。", "TouchCursorMCP");
        }
    }
}

unsafe fn handle_connection_test(hwnd: Hwnd) {
    if *shared().allow_settings_operation.lock().unwrap() {
        return;
    }
    let Some(entry) = selected_os_user(hwnd) else {
        win32::info_box(hwnd, "テストする OS ユーザーを選択してください。", "TouchCursorMCP");
        return;
    };
    let mgr = Arc::clone(&shared().shell_manager);
    if mgr.is_test_running() {
        return;
    }
    let user = entry.user.clone();
    let seq = SHELL_TEST_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    *SHELL_TEST_STATUS.lock().unwrap() = "接続テスト中...".to_string();
    sync_test_status_label(hwnd, true);
    mgr.push_shell_log(&format!("接続テスト開始: {} (whoami)...", user));
    std::thread::spawn(move || match mgr.run_connection_test(&user) {
        Ok(who) => {
            let msg = format!("接続テスト成功 [{}]: {}", user, who);
            log_line(&msg);
            mgr.push_shell_log(&msg);
            if SHELL_TEST_SEQ.load(std::sync::atomic::Ordering::SeqCst) == seq {
                *SHELL_TEST_STATUS.lock().unwrap() = format!("接続OK: {}", who);
            }
        }
        Err(e) => {
            let msg = format!("接続テスト失敗 [{}]: {}", user, e);
            log_line(&msg);
            mgr.push_shell_log(&msg);
            if !e.contains("実行中")
                && SHELL_TEST_SEQ.load(std::sync::atomic::Ordering::SeqCst) == seq
            {
                *SHELL_TEST_STATUS.lock().unwrap() = "接続失敗（ログ参照）".to_string();
            }
        }
    });
}

unsafe fn handle_bind_save(hwnd: Hwnd) {
    if *shared().allow_settings_operation.lock().unwrap() {
        return;
    }
    let tsel = SendMessageW(GetDlgItem(hwnd, ID_SH_TOKEN_LIST), LB_GETCURSEL as u32, 0, 0);
    if tsel < 0 {
        win32::info_box(hwnd, "紐付ける名前付きトークンを選択してください。", "TouchCursorMCP");
        return;
    }
    let csel = SendMessageW(GetDlgItem(hwnd, ID_SH_BIND_COMBO), CB_GETCURSEL, 0, 0);
    let cfg = shared().shell_manager.get_config();
    let new_user: Option<String> = if csel <= 0 {
        None
    } else {
        cfg.users.get((csel - 1) as usize).map(|u| u.user.clone())
    };
    if let Some(u) = &new_user {
        if !is_valid_ssh_token(u) {
            win32::error_box(hwnd, "不正な OS ユーザー名です。", "TouchCursorMCP");
            return;
        }
    }

    // スナップショットの token_hash で一意特定し、行番号ズレによる誤紐付けを防ぐ
    let Some((snap_name, target_hash, snap_source, _)) = SHELL_TOKEN_SNAPSHOT
        .lock()
        .unwrap()
        .get(tsel as usize)
        .cloned()
    else {
        refresh_shell_window(hwnd);
        return;
    };
    if snap_source == "oauth" && new_user.is_some() {
        let u_disp = new_user.as_deref().unwrap_or("");
        if !win32::confirm_box(
            hwnd,
            &format!(
                "「{}」は OAuth 2.1 で自動発行されたトークンです。\n本当に OS ユーザー「{}」でのシェル実行を許可しますか？",
                snap_name, u_disp
            ),
            "TouchCursorMCP",
        ) {
            return;
        }
    }

    let (keys_snap, toks_snap, log_msg) = {
        let s = shared();
        let mut toks = s.tokens.lock().unwrap();
        let Some(entry) = toks.iter_mut().find(|t| t.token_hash == target_hash) else {
            drop(toks);
            win32::info_box(
                hwnd,
                "トークン一覧が更新されました。対象を選び直してから保存してください。",
                "TouchCursorMCP",
            );
            refresh_shell_window(hwnd);
            return;
        };
        let old_disp = entry.shell_user.clone().unwrap_or_else(|| "なし".into());
        let new_disp = new_user.clone().unwrap_or_else(|| "なし".into());
        entry.shell_user = new_user;
        let tname = if entry.name.is_empty() {
            "(無名)".to_string()
        } else {
            entry.name.clone()
        };
        let ts = toks.clone();
        drop(toks);
        let ks = shared().keys.lock().unwrap().clone();
        (
            ks,
            ts,
            format!("名前付きトークン「{}」の OS ユーザーを変更しました: {} → {}", tname, old_disp, new_disp),
        )
    };
    persist_auth(&keys_snap, &toks_snap);
    log_line(&log_msg);
    shared().shell_manager.push_shell_log(&log_msg);
    refresh_shell_window(hwnd);
}

unsafe fn handle_fetch_known_hosts(hwnd: Hwnd) {
    if *shared().allow_settings_operation.lock().unwrap() {
        return;
    }
    let mgr = &shared().shell_manager;
    let cfg = mgr.get_config();
    let kh_path = resolve_exe_relative(&cfg.known_hosts_file);
    let old_fp = read_known_hosts_fingerprint_uncached(&kh_path);

    let keyscan = find_system_exe("ssh-keyscan.exe");
    let port_str = cfg.ssh_port.to_string();
    let out = match run_hidden_cmd(
        &keyscan,
        &["-T", "3", "-p", &port_str, "-t", "ed25519", &cfg.ssh_host],
    ) {
        Ok(o) => o,
        Err(e) => {
            mgr.push_shell_log(&e);
            win32::error_box(hwnd, &e, "TouchCursorMCP");
            return;
        }
    };
    let scanned = String::from_utf8_lossy(&out.stdout).to_string();
    let valid_lines: Vec<&str> = scanned
        .lines()
        .filter(|l| {
            let t = l.trim();
            !t.is_empty() && !t.starts_with('#') && t.split_whitespace().nth(1) == Some("ssh-ed25519")
        })
        .collect();
    if valid_lines.is_empty() {
        let err = String::from_utf8_lossy(&out.stderr);
        let msg = format!(
            "ホスト鍵 (ed25519) の取得に失敗しました ({}:{}): {}",
            cfg.ssh_host,
            cfg.ssh_port,
            err.trim()
        );
        mgr.push_shell_log(&msg);
        win32::error_box(hwnd, &msg, "TouchCursorMCP");
        return;
    }

    if let Some(parent) = kh_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp_path = kh_path.with_extension("tmp");
    let content = valid_lines.join("\n") + "\n";
    if let Err(e) = std::fs::write(&tmp_path, &content) {
        let msg = format!("一時ファイル作成失敗: {}", e);
        mgr.push_shell_log(&msg);
        win32::error_box(hwnd, &msg, "TouchCursorMCP");
        return;
    }
    let new_fp = read_known_hosts_fingerprint_uncached(&tmp_path).unwrap_or_else(|| "(指紋取得不可)".into());
    let _ = std::fs::remove_file(&tmp_path);

    let prompt = match &old_fp {
        Some(old) if old != &new_fp => format!(
            "警告: ホスト鍵の指紋が変わりました！\n\n接続先: {}:{}\n旧: {}\n新: {}\n\n新しいホスト鍵で known_hosts を上書き固定しますか？",
            cfg.ssh_host, cfg.ssh_port, old, new_fp
        ),
        Some(old) => format!(
            "接続先 {}:{} のホスト鍵指紋（既存と一致）:\n{}\n\nknown_hosts を更新しますか？",
            cfg.ssh_host, cfg.ssh_port, old
        ),
        None => format!(
            "接続先 {}:{} のホスト鍵指紋:\n{}\n\nこのホスト鍵を known_hosts に固定しますか？",
            cfg.ssh_host, cfg.ssh_port, new_fp
        ),
    };
    if !win32::confirm_box(hwnd, &prompt, "TouchCursorMCP") {
        mgr.push_shell_log("ホスト鍵の固定をキャンセルしました");
        return;
    }
    if let Err(e) = crate::config::write_atomic(&kh_path, &content, "kh.tmp") {
        let msg = format!("known_hosts 書き込み失敗: {}", e);
        mgr.push_shell_log(&msg);
        win32::error_box(hwnd, &msg, "TouchCursorMCP");
        return;
    }
    *SHELL_KH_CACHE.lock().unwrap() = None;
    let msg = format!("ホスト鍵を固定しました ({}:{}): {}", cfg.ssh_host, cfg.ssh_port, new_fp);
    log_line(&msg);
    mgr.push_shell_log(&msg);
    refresh_shell_window(hwnd);
}

unsafe fn apply_default_shell_choice(hwnd: Hwnd, shell: &str) {
    if *shared().allow_settings_operation.lock().unwrap() {
        return;
    }
    let mgr = &shared().shell_manager;
    mgr.set_default_shell(shell.to_string());
    persist_shell_default_shell(shell);
    let msg = format!("リモートシェルを変更しました: {}", shell);
    log_line(&msg);
    mgr.push_shell_log(&msg);
    refresh_shell_window(hwnd);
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
                let cur: Vec<(String, String, String, Option<String>)> = shared()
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
                if *SHELL_TOKEN_SNAPSHOT.lock().unwrap() != cur {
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
                ID_SH_ENABLE => {
                    let on = SendMessageW(GetDlgItem(hwnd, ID_SH_ENABLE), BM_GETCHECK as u32, 0, 0) == 1;
                    let main_hwnd = *MAIN_HWND.lock().unwrap();
                    set_shell_enabled(main_hwnd, on);
                }
                ID_SH_USER_ADD => handle_add_user(hwnd),
                ID_SH_USER_DEL => handle_del_user(hwnd),
                ID_SH_KEYGEN => handle_keygen(hwnd),
                ID_SH_COPY_PUB => handle_copy_pubkey(hwnd),
                ID_SH_TEST => handle_connection_test(hwnd),
                ID_SH_TOKEN_LIST if code == LBN_SELCHANGE => {
                    refresh_bind_combo_selection(hwnd);
                }
                ID_SH_BIND_SAVE => handle_bind_save(hwnd),
                ID_SH_KH_FETCH => handle_fetch_known_hosts(hwnd),
                ID_SH_SHELL_COMBO if code == CBN_SELCHANGE => {
                    let sel = SendMessageW(GetDlgItem(hwnd, ID_SH_SHELL_COMBO), CB_GETCURSEL, 0, 0);
                    if let Some(&choice) = SHELL_CHOICES.get(sel as usize) {
                        apply_default_shell_choice(hwnd, choice);
                    }
                }
                ID_SH_SHELL_SWITCH_PS => {
                    apply_default_shell_choice(hwnd, "powershell");
                }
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
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}
