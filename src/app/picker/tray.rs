//! 自動起動とトレイ (単独モード)。picker 本体 (mod.rs) から分割 (A1)。
//! 振る舞いは分割前と同一で、共有状態は mod.rs の static 群を使う

use super::*;

// ---------- 自動起動 (TC 同形: オフ / ユーザー=HKCU Run / 管理者=タスクスケジューラ) ----------

const RUN_KEY_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const AUTOSTART_NAME: &str = "TouchCursorMCP";
const CREATE_NO_WINDOW_FLAG: u32 = 0x0800_0000;

fn schtasks_exe() -> std::path::PathBuf {
    if let Ok(root) = std::env::var("SystemRoot") {
        let p = std::path::PathBuf::from(root).join("System32").join("schtasks.exe");
        if p.exists() {
            return p;
        }
    }
    std::path::PathBuf::from("schtasks.exe")
}

/// HKCU Run キーに TouchCursorMCP が登録されているか
fn autostart_user_registered() -> bool {
    unsafe {
        let mut key = HKEY::default();
        let sub = wide(RUN_KEY_PATH);
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()), None, KEY_QUERY_VALUE, &mut key) != ERROR_SUCCESS {
            return false;
        }
        let name = wide(AUTOSTART_NAME);
        let mut len: u32 = 0;
        let rc = RegQueryValueExW(key, PCWSTR(name.as_ptr()), None, None, None, Some(&mut len));
        let _ = RegCloseKey(key);
        rc == ERROR_SUCCESS
    }
}

/// タスクスケジューラに TouchCursorMCP のログオンタスクが登録されているか
fn autostart_admin_registered() -> bool {
    use std::os::windows::process::CommandExt;
    let mut cmd = std::process::Command::new(schtasks_exe());
    cmd.args(["/Query", "/TN", AUTOSTART_NAME])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW_FLAG);
    cmd.status().map(|s| s.success()).unwrap_or(false)
}

/// OS の実態 (HKCU Run キー / タスクスケジューラ) から現在の自動起動状態を検出する
pub fn detect_autostart_actual() -> touchcursor_mcp::autostart::Autostart {
    touchcursor_mcp::autostart::resolve_autostart(
        autostart_user_registered(),
        autostart_admin_registered(),
    )
}

fn set_user_run(on: bool) -> Result<(), String> {
    let exe_value = if on {
        let exe = std::env::current_exe()
            .map_err(|e| format!("実行ファイルのパスを取得できませんでした: {}", e))?;
        Some(wide(&format!("\"{}\"", exe.display())))
    } else {
        None
    };
    unsafe {
        let mut key = HKEY::default();
        let sub = wide(RUN_KEY_PATH);
        let rc = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPEN_CREATE_OPTIONS(0),
            KEY_SET_VALUE | KEY_QUERY_VALUE,
            None,
            &mut key,
            None,
        );
        if rc != ERROR_SUCCESS {
            return Err(format!("自動起動の設定（レジストリ）を開けませんでした（{}）", rc.0));
        }
        let name = wide(AUTOSTART_NAME);
        let result = if let Some(value) = &exe_value {
            let bytes = std::slice::from_raw_parts(value.as_ptr() as *const u8, value.len() * 2);
            let rc = RegSetValueExW(key, PCWSTR(name.as_ptr()), None, REG_SZ, Some(bytes));
            if rc == ERROR_SUCCESS { Ok(()) } else { Err(format!("登録に失敗しました（{}）", rc.0)) }
        } else {
            let rc = RegDeleteValueW(key, PCWSTR(name.as_ptr()));
            if rc == ERROR_SUCCESS || rc == ERROR_FILE_NOT_FOUND { Ok(()) } else { Err(format!("解除に失敗しました（{}）", rc.0)) }
        };
        let _ = RegCloseKey(key);
        result
    }
}

/// schtasks を実行する (--autostart-admin 昇格ヘルパー本体)。
/// 任意バイナリの特権タスク登録踏み台を防ぐため、外部引数は受けず常に自分自身の current_exe() を登録する。
pub fn run_autostart_schtasks(on: bool) -> i32 {
    use std::os::windows::process::CommandExt;
    let mut cmd = std::process::Command::new(schtasks_exe());
    if on {
        let Ok(exe_path) = std::env::current_exe() else {
            return 2;
        };
        let exe = exe_path.to_string_lossy();
        if !touchcursor_mcp::autostart::is_safe_autostart_exe_path(&exe) {
            return 2;
        }
        let tr = format!("\"{}\"", exe.trim());
        cmd.args(["/Create", "/SC", "ONLOGON", "/TN", AUTOSTART_NAME, "/TR", &tr, "/RL", "HIGHEST", "/F"]);
    } else {
        cmd.args(["/Delete", "/TN", AUTOSTART_NAME, "/F"]);
    }
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW_FLAG);
    match cmd.status() {
        Ok(s) => s.code().unwrap_or(1),
        Err(_) => 1,
    }
}

/// 自分自身を UAC 昇格で起動し、タスクスケジューラ登録/解除を行って待つ
fn elevate_autostart(on: bool) -> Result<(), String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Foundation::WAIT_OBJECT_0;
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};

    let exe_path = std::env::current_exe()
        .map_err(|e| format!("実行ファイルのパスを取得できませんでした: {}", e))?;
    let exe = exe_path.to_string_lossy().into_owned();
    if !touchcursor_mcp::autostart::is_safe_autostart_exe_path(&exe) {
        return Err("実行ファイルのパスに使用できない文字が含まれています".into());
    }
    let file = wide(&exe);
    let verb = wide("runas");
    let params = wide(&format!(
        "--autostart-admin {}",
        if on { "on" } else { "off" }
    ));
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: 0, // SW_HIDE
        ..Default::default()
    };
    unsafe {
        if ShellExecuteExW(&mut sei).is_err() || sei.hProcess.is_invalid() {
            return Err("UAC 昇格がキャンセルされたか起動に失敗しました".into());
        }
        let waited = WaitForSingleObject(sei.hProcess, 30_000);
        if waited != WAIT_OBJECT_0 {
            let _ = CloseHandle(sei.hProcess);
            return Err("タスクスケジューラの変更がタイムアウトしました".into());
        }
        let mut code: u32 = 1;
        let _ = GetExitCodeProcess(sei.hProcess, &mut code);
        let _ = CloseHandle(sei.hProcess);
        if code == 0 {
            Ok(())
        } else {
            Err(format!("タスクスケジューラの変更に失敗しました（終了コード {}）", code))
        }
    }
}

/// 自動起動の登録状態を old から new へ移す (TC と同形の先作り→旧削除→失敗時復旧)。
pub(super) fn apply_autostart(
    old: touchcursor_mcp::autostart::Autostart,
    new: touchcursor_mcp::autostart::Autostart,
) -> Result<(), String> {
    use touchcursor_mcp::autostart::Autostart;
    if old == new {
        return Ok(());
    }
    let added = match new {
        Autostart::User => set_user_run(true),
        Autostart::Admin => elevate_autostart(true),
        Autostart::Off => Ok(()),
    };
    added?;
    let removed = match old {
        Autostart::User => set_user_run(false),
        Autostart::Admin => elevate_autostart(false),
        Autostart::Off => Ok(()),
    };
    if let Err(e) = removed {
        // 新旧の二重登録を避けるため、新しい登録だけ戻す
        match new {
            Autostart::User => {
                let _ = set_user_run(false);
            }
            Autostart::Admin => {
                let _ = elevate_autostart(false);
            }
            Autostart::Off => {}
        }
        return Err(e);
    }
    Ok(())
}

// ---------- トレイ (単独モードのみ) ----------

const TRAY_UID: u32 = 1;

/// 現在のトレイ状態 (番号は trayicon の STATE_*)。
/// エラー > 更新中 > 共有中 > 待機 の優先で決める
pub(super) fn tray_state_now() -> i32 {
    let s = shared();
    if s.server_error.lock().unwrap().is_some() {
        trayicon::STATE_ERROR
    } else if *UPDATE_BUSY.lock().unwrap() {
        trayicon::STATE_UPDATING
    } else if s.sharing.load(std::sync::atomic::Ordering::Relaxed) {
        trayicon::STATE_SHARING
    } else {
        trayicon::STATE_IDLE
    }
}

pub(super) fn tray_tip(state: i32) -> &'static str {
    match state {
        trayicon::STATE_SHARING => "TouchCursorMCP (Standalone): 共有中",
        trayicon::STATE_ERROR => "TouchCursorMCP (Standalone): エラー（ポート使用中）",
        trayicon::STATE_UPDATING => "TouchCursorMCP (Standalone): 更新を確認中",
        _ => "TouchCursorMCP (Standalone): 待機中",
    }
}

/// 状態のトレイアイコン (HICON)。生成とキャッシュは trayicon
/// モジュールが担う (共有中は枠色設定に連動した色になる)。
/// テンプレート寸法はシステムの表示スケールで選ぶ
pub(super) unsafe fn tray_icon(state: i32) -> isize {
    let color = *shared().frame_color.lock().unwrap();
    trayicon::icon_for(state, color, scale() >= 1.5)
}

/// Shell_NotifyIconW へ渡すデータを現在の状態で組み立てる
pub(super) unsafe fn tray_data(hwnd: Hwnd, state: i32) -> NOTIFYICONDATAW {
    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd_of(hwnd),
        uID: TRAY_UID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_APP_TRAY,
        hIcon: HICON(tray_icon(state) as *mut c_void),
        ..Default::default()
    };
    for (i, u) in tray_tip(state).encode_utf16().enumerate() {
        if i < 127 {
            data.szTip[i] = u;
        }
    }
    data
}

/// "TaskbarCreated" のメッセージ ID (RegisterWindowMessageW で
/// 実行時に決まる)。explorer.exe が再起動するとタスクバーが
/// 作り直され、登録済みのトレイアイコンは消えてしまう。その
/// 知らせを受けて登録し直すために使う
pub(super) fn taskbar_created_msg() -> u32 {
    static MSG: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *MSG.get_or_init(|| unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) })
}

/// トレイアイコンを登録する (単独モードの起動時に 1 回)
pub(super) unsafe fn tray_add(hwnd: Hwnd) {
    let state = tray_state_now();
    let data = tray_data(hwnd, state);
    if Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
        *TRAY_ADDED.lock().unwrap() = true;
        *TRAY_STATE.lock().unwrap() = state;
    }
}

/// トレイの状態表示を実態へ追随させる (1 秒タイマから)。
/// 状態が変わったときだけ更新する
pub(super) unsafe fn tray_sync(hwnd: Hwnd) {
    if !*TRAY_ADDED.lock().unwrap() {
        return;
    }
    let state = tray_state_now();
    if state == *TRAY_STATE.lock().unwrap() {
        return;
    }
    let data = tray_data(hwnd, state);
    if Shell_NotifyIconW(NIM_MODIFY, &data).as_bool() {
        *TRAY_STATE.lock().unwrap() = state;
    }
}

/// トレイ表示を、状態番号が同じでも現在の実態で送り直す。
/// 枠色の変更など「状態は同じで見た目だけ変わる」変化を
/// 即反映するために使う
pub(super) unsafe fn tray_refresh(hwnd: Hwnd) {
    if !*TRAY_ADDED.lock().unwrap() {
        return;
    }
    let state = tray_state_now();
    let data = tray_data(hwnd, state);
    if Shell_NotifyIconW(NIM_MODIFY, &data).as_bool() {
        *TRAY_STATE.lock().unwrap() = state;
    }
}

/// トレイアイコンを消す (終了時)
pub(super) unsafe fn tray_remove(hwnd: Hwnd) {
    if !*TRAY_ADDED.lock().unwrap() {
        return;
    }
    let mut data = tray_data(hwnd, 0);
    data.uFlags = Default::default();
    data.hIcon = HICON::default();
    let _ = Shell_NotifyIconW(NIM_DELETE, &data);
    *TRAY_ADDED.lock().unwrap() = false;
    *TRAY_STATE.lock().unwrap() = -1;
}

// ---------- 操作盤の行定義 (単一ソース) ----------

/// 操作盤 (操作タブ) の 1 行。トレイメニューの
/// タブ別サブメニューもこの定義から生成するので、並び順・
/// 文言・トレイ表示キー・ホットキーが両者でズレない
pub(super) struct OpRow {
    pub name: &'static str,
    /// ツリー記号 (┣／┗) ラベルの ID (固定行は 0 = 記号なし)
    pub mark_id: i32,
    pub row_id: i32,
    pub exec_id: i32,
    pub tray_id: i32,
    /// tray_show_* ini キー (空 = トレイ固定表示)
    pub tray_key: &'static str,
    /// HOTKEY_ID_* (0 = ホットキーなし)
    pub hotkey_id: i32,
    /// トレイメニューの項目 ID
    pub tray_cmd: i32,
}

/// (節見出しID, 節名, 行の並び)
pub(super) const OP_SECTIONS: &[(i32, &str, &[OpRow])] = &[
    (ID_HK_SEC_SHARE, "共有", &[
        OpRow { name: "共有を開始", mark_id: ID_HK_MARK_START, row_id: ID_HK_ROW_START, exec_id: ID_HK_EXEC_START, tray_id: ID_HK_TRAY_START, tray_key: "tray_show_start", hotkey_id: HOTKEY_ID_START, tray_cmd: ID_TRAY_START },
        OpRow { name: "共有を止める", mark_id: ID_HK_MARK_STOP, row_id: ID_HK_ROW_STOP, exec_id: ID_HK_EXEC_STOP, tray_id: ID_HK_TRAY_STOP, tray_key: "tray_show_stop", hotkey_id: HOTKEY_ID_KILL, tray_cmd: ID_TRAY_STOP },
        OpRow { name: "範囲選択", mark_id: ID_HK_MARK_REGION, row_id: ID_HK_ROW_REGION, exec_id: ID_HK_EXEC_REGION, tray_id: ID_HK_TRAY_REGION, tray_key: "tray_show_region", hotkey_id: HOTKEY_ID_REGION, tray_cmd: ID_TRAY_REGION },
        OpRow { name: "ピンを追加", mark_id: ID_HK_MARK_PIN, row_id: ID_HK_ROW_PIN, exec_id: ID_PIN_ADD, tray_id: ID_HK_TRAY_PIN, tray_key: "tray_show_pin", hotkey_id: HOTKEY_ID_PIN, tray_cmd: ID_TRAY_PIN_ADD },
        OpRow { name: "ピン・吹き出しをすべて消す", mark_id: ID_HK_MARK_CLEAR, row_id: ID_HK_ROW_CLEAR, exec_id: ID_HK_EXEC_CLEAR, tray_id: ID_HK_TRAY_CLEAR, tray_key: "tray_show_clear", hotkey_id: HOTKEY_ID_CLEAR, tray_cmd: ID_TRAY_CLEAR },
        OpRow { name: "吹き出しをキャプチャに含める", mark_id: ID_HK_MARK_CAPTURE, row_id: ID_HK_ROW_CAPTURE, exec_id: ID_HK_EXEC_CAPTURE, tray_id: ID_HK_TRAY_CAPTURE, tray_key: "tray_show_capture", hotkey_id: HOTKEY_ID_CAPTURE, tray_cmd: ID_TRAY_CAPTURE },
    ]),
    (ID_HK_SEC_UIA, "UIA", &[
        OpRow { name: "読取を有効にする", mark_id: ID_HK_MARK_UIA_READ, row_id: ID_HK_ROW_UIA_READ, exec_id: ID_HK_EXEC_UIA_READ, tray_id: ID_HK_TRAY_UIA_READ, tray_key: "tray_show_uia_read", hotkey_id: 0, tray_cmd: ID_TRAY_UIA_READ },
        OpRow { name: "操作を有効にする", mark_id: ID_HK_MARK_UIA_INVOKE, row_id: ID_HK_ROW_UIA_INVOKE, exec_id: ID_HK_EXEC_UIA_INVOKE, tray_id: ID_HK_TRAY_UIA_INVOKE, tray_key: "tray_show_uia_invoke", hotkey_id: 0, tray_cmd: ID_TRAY_UIA_INVOKE },
        OpRow { name: "最小化窓の前面化を許可", mark_id: ID_HK_MARK_UIA_MIN, row_id: ID_HK_ROW_UIA_MIN, exec_id: ID_HK_EXEC_UIA_MIN, tray_id: ID_HK_TRAY_UIA_MIN, tray_key: "tray_show_uia_minimized", hotkey_id: 0, tray_cmd: ID_TRAY_UIA_MIN },
    ]),
    (ID_HK_SEC_LOG, "ログ", &[
        OpRow { name: "コンソールを表示する", mark_id: ID_HK_MARK_LOG, row_id: ID_HK_ROW_LOG, exec_id: ID_HK_EXEC_LOG, tray_id: ID_HK_TRAY_LOG, tray_key: "tray_show_log", hotkey_id: 0, tray_cmd: ID_TRAY_CONSOLE },
    ]),
];

/// トレイ固定表示の行 (操作盤では実行ボタンも押せる)
pub(super) const OP_FIXED_ROWS: &[OpRow] = &[
    OpRow { name: "コマンド設定...", mark_id: 0, row_id: ID_HK_ROW_SHELL_SETTINGS, exec_id: ID_HK_EXEC_SHELL_SETTINGS, tray_id: ID_HK_TRAY_SHELL_SETTINGS, tray_key: "", hotkey_id: 0, tray_cmd: ID_TRAY_SHELL_SETTINGS },
    OpRow { name: "共有の設定を開く", mark_id: 0, row_id: ID_HK_ROW_OPEN, exec_id: ID_HK_EXEC_OPEN, tray_id: ID_HK_TRAY_OPEN, tray_key: "", hotkey_id: HOTKEY_ID_OPEN, tray_cmd: ID_TRAY_OPEN },
    OpRow { name: "終了", mark_id: 0, row_id: ID_HK_ROW_EXIT, exec_id: ID_HK_EXEC_EXIT, tray_id: ID_HK_TRAY_EXIT, tray_key: "", hotkey_id: 0, tray_cmd: ID_TRAY_EXIT },
];

/// トグル行の現在値 (トグルでない行は None)
fn op_toggle_value(exec_id: i32) -> Option<bool> {
    let s = shared();
    Some(match exec_id {
        ID_HK_EXEC_CAPTURE => *s.callout_in_capture.lock().unwrap(),
        ID_HK_EXEC_UIA_READ => *s.uia_enabled.lock().unwrap(),
        ID_HK_EXEC_UIA_INVOKE => s.uia_invoke_enabled.load(std::sync::atomic::Ordering::SeqCst),
        ID_HK_EXEC_UIA_MIN => *s.uia_include_minimized.lock().unwrap(),
        ID_HK_EXEC_LOG => *s.show_console.lock().unwrap(),
        _ => return None,
    })
}

/// 操作盤の実行ボタンの文言 (トグルはオン/オフ表示)
pub(super) fn op_exec_text(exec_id: i32) -> String {
    if let Some(on) = op_toggle_value(exec_id) {
        return if on { "オン".into() } else { "オフ".into() };
    }
    match exec_id {
        ID_HK_EXEC_SHELL_SETTINGS => "開く".into(),
        ID_HK_EXEC_OPEN => "開く".into(),
        ID_HK_EXEC_EXIT => "終了".into(),
        _ => "実行".into(),
    }
}

// ---------- 操作盤ホットキー (常時登録) ----------

/// ホットキー 1 件の定義: (登録ID, 名前, iniキー,
/// 表示ラベルID, 変更ボタンID)
pub(super) const HOTKEY_DEFS: &[(i32, &str, &str, i32, i32)] = &[
    (HOTKEY_ID_START, "共有を開始", "start_hotkey", ID_START_LABEL, ID_START_CHANGE),
    (HOTKEY_ID_KILL, "共有を止める", "kill_hotkey", ID_KILL_LABEL, ID_KILL_CHANGE),
    (HOTKEY_ID_REGION, "範囲選択", "region_hotkey", ID_REGION_HK_LABEL, ID_REGION_CHANGE),
    (HOTKEY_ID_PIN, "ピンを追加", "pin_hotkey", ID_PIN_LABEL, ID_PIN_CHANGE),
    (HOTKEY_ID_CLEAR, "ピン・吹き出しをすべて消す", "clear_hotkey", ID_CLEAR_LABEL, ID_CLEAR_CHANGE),
    (HOTKEY_ID_CAPTURE, "吹き出しをキャプチャに含める", "capture_hotkey", ID_CAPTURE_LABEL, ID_CAPTURE_CHANGE),
    (HOTKEY_ID_OPEN, "共有の設定を開く", "open_hotkey", ID_OPEN_LABEL, ID_OPEN_CHANGE),
];

fn hotkey_def(id: i32) -> Option<&'static (i32, &'static str, &'static str, i32, i32)> {
    HOTKEY_DEFS.iter().find(|d| d.0 == id)
}

pub(super) fn hotkey_spec(id: i32) -> String {
    let s = shared();
    match id {
        HOTKEY_ID_START => s.start_hotkey.lock().unwrap().clone(),
        HOTKEY_ID_KILL => s.kill_hotkey.lock().unwrap().clone(),
        HOTKEY_ID_REGION => s.region_hotkey.lock().unwrap().clone(),
        HOTKEY_ID_PIN => s.pin_hotkey.lock().unwrap().clone(),
        HOTKEY_ID_CLEAR => s.clear_hotkey.lock().unwrap().clone(),
        HOTKEY_ID_CAPTURE => s.capture_hotkey.lock().unwrap().clone(),
        HOTKEY_ID_OPEN => s.open_hotkey.lock().unwrap().clone(),
        _ => String::new(),
    }
}

fn set_hotkey_spec(id: i32, spec: &str) {
    let s = shared();
    match id {
        HOTKEY_ID_START => *s.start_hotkey.lock().unwrap() = spec.to_string(),
        HOTKEY_ID_KILL => *s.kill_hotkey.lock().unwrap() = spec.to_string(),
        HOTKEY_ID_REGION => *s.region_hotkey.lock().unwrap() = spec.to_string(),
        HOTKEY_ID_PIN => *s.pin_hotkey.lock().unwrap() = spec.to_string(),
        HOTKEY_ID_CLEAR => *s.clear_hotkey.lock().unwrap() = spec.to_string(),
        HOTKEY_ID_CAPTURE => *s.capture_hotkey.lock().unwrap() = spec.to_string(),
        HOTKEY_ID_OPEN => *s.open_hotkey.lock().unwrap() = spec.to_string(),
        _ => {}
    }
}

/// ホットキー 1 件を登録する。空・不正なら何もしない
/// (戻り値 true)。競合で失敗したら false
pub(super) unsafe fn register_hotkey(hwnd: Hwnd, id: i32) -> bool {
    if HOTKEY_REGISTERED.lock().unwrap().contains(&id) {
        return true;
    }
    let spec = hotkey_spec(id);
    let Some((modifiers, vk)) = touchcursor_mcp::hotkey::parse_hotkey(&spec) else {
        if !spec.trim().is_empty() {
            log_line(&format!("hotkey {}: invalid setting \"{}\" (ignored)", id, spec));
        }
        return true;
    };
    if RegisterHotKey(hwnd, id, modifiers, vk) != 0 {
        HOTKEY_REGISTERED.lock().unwrap().insert(id);
        log_line(&format!("hotkey registered: {} ({})", spec, hotkey_def(id).map(|d| d.1).unwrap_or("")));
        true
    } else {
        log_line(&format!(
            "hotkey: failed to register {} (already in use by another app?)",
            spec
        ));
        false
    }
}

pub(super) unsafe fn unregister_hotkey(hwnd: Hwnd, id: i32) {
    if HOTKEY_REGISTERED.lock().unwrap().contains(&id) {
        UnregisterHotKey(hwnd, id);
        HOTKEY_REGISTERED.lock().unwrap().remove(&id);
    }
}

/// 全ホットキーを登録する (起動時・キー設定の終了時)。
/// 常時登録なので共有開始／停止では触らない
pub(super) unsafe fn register_all_hotkeys(hwnd: Hwnd) -> bool {
    let mut ok = true;
    for def in HOTKEY_DEFS {
        ok = register_hotkey(hwnd, def.0) && ok;
    }
    ok
}

pub(super) unsafe fn unregister_all_hotkeys(hwnd: Hwnd) {
    for def in HOTKEY_DEFS {
        unregister_hotkey(hwnd, def.0);
    }
}

/// 入力待ちバナーの表示/非表示。表示時は Z 順最前面へ
/// 持ち上げ、フォーカスは奪わない (SWP_NOACTIVATE)
pub(super) unsafe fn set_hotkey_banner(hwnd: Hwnd, show: bool) {
    let banner = GetDlgItem(hwnd, ID_HOTKEY_BANNER);
    if banner == 0 {
        return;
    }
    if show {
        // HWND_TOP / SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW
        SetWindowPos(banner, 0, 0, 0, 0, 0, 0x0002 | 0x0001 | 0x0010 | 0x0040);
        InvalidateRect(banner, std::ptr::null(), 1);
    } else {
        ShowWindow(banner, 0);
    }
}

/// キー入力待ちを始める。入力待ち中の誤発火防止に全登録を
/// 外す (終了時に戻す)
pub(super) unsafe fn begin_hotkey_capture(hwnd: Hwnd, id: i32) {
    if *HOTKEY_CAPTURING.lock().unwrap() == Some(id) {
        end_hotkey_capture(hwnd, None);
        return;
    }
    if HOTKEY_CAPTURING.lock().unwrap().is_some() {
        end_hotkey_capture(hwnd, None);
    }
    *HOTKEY_CAPTURING.lock().unwrap() = Some(id);
    set_hotkey_banner(hwnd, true);
    unregister_all_hotkeys(hwnd);
    if let Some(def) = hotkey_def(id) {
        SetWindowTextW(GetDlgItem(hwnd, def.4), wide("入力中").as_ptr());
        set_status(hwnd, &format!("「{}」に使うキーを押してください", def.1));
    }
    SetFocus(hwnd);
}

/// キー設定を終える。spec が Some なら保存して即反映する
/// (空文字列は無効化)。None はキャンセル。他のアクションと
/// 同じキーは競合するので受け付けない
pub(super) unsafe fn end_hotkey_capture(hwnd: Hwnd, spec: Option<String>) {
    let Some(id) = HOTKEY_CAPTURING.lock().unwrap().take() else {
        return;
    };
    set_hotkey_banner(hwnd, false);
    let Some(def) = hotkey_def(id) else {
        register_all_hotkeys(hwnd);
        return;
    };
    SetWindowTextW(GetDlgItem(hwnd, def.4), wide("変更").as_ptr());
    let Some(spec) = spec else {
        register_all_hotkeys(hwnd);
        set_status(hwnd, "キー設定をキャンセルしました");
        return;
    };
    if !spec.is_empty() {
        let parsed = touchcursor_mcp::hotkey::parse_hotkey(&spec);
        for other in HOTKEY_DEFS {
            if other.0 != id
                && parsed == touchcursor_mcp::hotkey::parse_hotkey(&hotkey_spec(other.0))
            {
                register_all_hotkeys(hwnd);
                set_status(hwnd, &format!("「{}」と同じキーは使えません", other.1));
                return;
            }
        }
    }
    set_hotkey_spec(id, &spec);
    persist_hotkey(def.2, &spec);
    SetWindowTextW(
        GetDlgItem(hwnd, def.3),
        wide(&touchcursor_mcp::hotkey::display_hotkey(&spec)).as_ptr(),
    );
    log_line(&format!(
        "hotkey changed: {} = {}",
        def.2,
        if spec.is_empty() { "(disabled)" } else { &spec }
    ));
    let ok = register_all_hotkeys(hwnd);
    if ok {
        set_status(hwnd, &format!("「{}」のキーを変更しました", def.1));
    } else {
        set_status(hwnd, &format!("「{}」のキーを変更しました（登録失敗: 競合しています）", def.1));
    }
}

/// ホットキー ID から変更ボタン ID を引く
pub(super) fn hotkey_def_change_id(id: i32) -> i32 {
    hotkey_def(id).map(|d| d.4).unwrap_or(0)
}

/// 変更ボタン ID からホットキー ID を引く
pub(super) fn hotkey_id_for_change_button(control_id: i32) -> Option<i32> {
    HOTKEY_DEFS.iter().find(|d| d.4 == control_id).map(|d| d.0)
}

// ---------- トレイ表示設定 (tray_show_*) ----------

pub(super) fn tray_show_value(key: &str) -> bool {
    let s = shared();
    match key {
        "tray_show_start" => *s.tray_show_start.lock().unwrap(),
        "tray_show_stop" => *s.tray_show_stop.lock().unwrap(),
        "tray_show_region" => *s.tray_show_region.lock().unwrap(),
        "tray_show_pin" => *s.tray_show_pin.lock().unwrap(),
        "tray_show_clear" => *s.tray_show_clear.lock().unwrap(),
        "tray_show_capture" => *s.tray_show_capture.lock().unwrap(),
        "tray_show_uia_read" => *s.tray_show_uia_read.lock().unwrap(),
        "tray_show_uia_invoke" => *s.tray_show_uia_invoke.lock().unwrap(),
        "tray_show_uia_minimized" => *s.tray_show_uia_minimized.lock().unwrap(),
        "tray_show_log" => *s.tray_show_log.lock().unwrap(),
        _ => true,
    }
}

fn set_tray_show_value(key: &str, on: bool) {
    let s = shared();
    match key {
        "tray_show_start" => *s.tray_show_start.lock().unwrap() = on,
        "tray_show_stop" => *s.tray_show_stop.lock().unwrap() = on,
        "tray_show_region" => *s.tray_show_region.lock().unwrap() = on,
        "tray_show_pin" => *s.tray_show_pin.lock().unwrap() = on,
        "tray_show_clear" => *s.tray_show_clear.lock().unwrap() = on,
        "tray_show_capture" => *s.tray_show_capture.lock().unwrap() = on,
        "tray_show_uia_read" => *s.tray_show_uia_read.lock().unwrap() = on,
        "tray_show_uia_invoke" => *s.tray_show_uia_invoke.lock().unwrap() = on,
        "tray_show_uia_minimized" => *s.tray_show_uia_minimized.lock().unwrap() = on,
        "tray_show_log" => *s.tray_show_log.lock().unwrap() = on,
        _ => {}
    }
}

/// トレイ表示チェックのコントロール ID → ini キー
pub(super) fn tray_show_key_for_control(control_id: i32) -> Option<&'static str> {
    Some(match control_id {
        ID_HK_TRAY_START => "tray_show_start",
        ID_HK_TRAY_STOP => "tray_show_stop",
        ID_HK_TRAY_REGION => "tray_show_region",
        ID_HK_TRAY_PIN => "tray_show_pin",
        ID_HK_TRAY_CLEAR => "tray_show_clear",
        ID_HK_TRAY_CAPTURE => "tray_show_capture",
        ID_HK_TRAY_UIA_READ => "tray_show_uia_read",
        ID_HK_TRAY_UIA_INVOKE => "tray_show_uia_invoke",
        ID_HK_TRAY_UIA_MIN => "tray_show_uia_minimized",
        ID_HK_TRAY_LOG => "tray_show_log",
        _ => return None,
    })
}

pub(super) unsafe fn on_tray_show_check(hwnd: Hwnd, control_id: i32) {
    let Some(key) = tray_show_key_for_control(control_id) else {
        return;
    };
    let on = SendMessageW(GetDlgItem(hwnd, control_id), BM_GETCHECK as u32, 0, 0) == 1;
    set_tray_show_value(key, on);
    persist_bool_flag(key, on);
    log_line(&format!("tray entry {}: {}", key, if on { "shown" } else { "hidden" }));
}

// ---------- 操作盤アクションとトグル同期 ----------

/// 操作盤の実行ボタンの文言 (トグルのオン/オフ) と有効化を
/// 実状態へ合わせる
pub(super) unsafe fn sync_operation_ui(hwnd: Hwnd) {
    let s = shared();
    let sharing = s.sharing.load(std::sync::atomic::Ordering::Relaxed);
    for (_, _, rows) in OP_SECTIONS {
        for row in *rows {
            if op_toggle_value(row.exec_id).is_some() {
                SetWindowTextW(GetDlgItem(hwnd, row.exec_id), wide(&op_exec_text(row.exec_id)).as_ptr());
            }
        }
    }
    for row in OP_FIXED_ROWS {
        if op_toggle_value(row.exec_id).is_some() {
            SetWindowTextW(GetDlgItem(hwnd, row.exec_id), wide(&op_exec_text(row.exec_id)).as_ptr());
        }
    }
    // 共有中限定の行は共有外ではグレーアウト (トレイと一致)
    EnableWindow(GetDlgItem(hwnd, ID_HK_EXEC_START), if sharing { 0 } else { 1 });
    EnableWindow(GetDlgItem(hwnd, ID_HK_EXEC_STOP), if sharing { 1 } else { 0 });
    EnableWindow(GetDlgItem(hwnd, ID_PIN_ADD), if sharing { 1 } else { 0 });
    EnableWindow(GetDlgItem(hwnd, ID_HK_EXEC_CLEAR), if sharing { 1 } else { 0 });
    let uia_on = *s.uia_enabled.lock().unwrap();
    EnableWindow(GetDlgItem(hwnd, ID_HK_EXEC_UIA_INVOKE), if uia_on { 1 } else { 0 });
    EnableWindow(GetDlgItem(hwnd, ID_HK_EXEC_UIA_MIN), if uia_on { 1 } else { 0 });
}

pub(super) unsafe fn set_check(hwnd: Hwnd, id: i32, on: bool) {
    SendMessageW(GetDlgItem(hwnd, id), BM_SETCHECK as u32, if on { 1 } else { 0 }, 0);
}

pub(super) unsafe fn set_capture_included(hwnd: Hwnd, on: bool) {
    let s = shared();
    *s.callout_in_capture.lock().unwrap() = on;
    persist_bool_flag("callout_in_capture", on);
    set_check(hwnd, ID_CALLOUT_CAPTURE, on);
    apply_capture_affinity(on);
    log_line(&format!("callout in capture: {}", if on { "yes" } else { "no" }));
    sync_operation_ui(hwnd);
}

pub(super) unsafe fn toggle_capture_included(hwnd: Hwnd) {
    let on = !*shared().callout_in_capture.lock().unwrap();
    set_capture_included(hwnd, on);
    set_status(hwnd, if on { "吹き出しをキャプチャに含めます" } else { "吹き出しをキャプチャに含めません" });
}

pub(super) unsafe fn set_ask_capture_included(hwnd: Hwnd, on: bool) {
    *shared().ask_in_capture.lock().unwrap() = on;
    persist_bool_flag("ask_in_capture", on);
    set_check(hwnd, ID_ASK_CAPTURE, on);
    apply_ask_capture_affinity(on);
    log_line(&format!("ask dialog in capture: {}", if on { "yes" } else { "no" }));
}

pub(super) unsafe fn set_public_enabled_setting(hwnd: Hwnd, on: bool) {
    *shared().public_enabled_setting.lock().unwrap() = on;
    set_check(hwnd, ID_PUB_ENABLE, on);
    let (_, port) = public_settings_from_ui(hwnd);
    persist_public_settings(on, port);
    log_line(&format!(
        "public port (standard MCP clients): {} (port {}, applies at restart)",
        if on { "enabled" } else { "disabled" },
        port
    ));
    refresh_pub_state(hwnd);
    sync_operation_ui(hwnd);
}

pub(super) unsafe fn set_uia_read(hwnd: Hwnd, on: bool) {
    let s = shared();
    *s.uia_enabled.lock().unwrap() = on;
    persist_bool_flag("uia_enabled", on);
    set_check(hwnd, ID_UIA_ENABLE, on);
    log_line(&format!("UI Automation (read): {}", if on { "enabled" } else { "disabled" }));
    // 操作と最小化は読み取りの下位: 切ったら両方とも外す
    let invoke_h = GetDlgItem(hwnd, ID_UIA_INVOKE);
    if !on && s.uia_invoke_enabled.load(std::sync::atomic::Ordering::SeqCst) {
        SendMessageW(invoke_h, BM_SETCHECK as u32, 0, 0);
        s.uia_invoke_enabled.store(false, std::sync::atomic::Ordering::SeqCst);
        persist_bool_flag("uia_invoke_enabled", false);
        log_line("UI Automation (operate): disabled");
    }
    EnableWindow(invoke_h, if on { 1 } else { 0 });
    let minimized_h = GetDlgItem(hwnd, ID_UIA_MINIMIZED);
    if !on && *s.uia_include_minimized.lock().unwrap() {
        SendMessageW(minimized_h, BM_SETCHECK as u32, 0, 0);
        *s.uia_include_minimized.lock().unwrap() = false;
        persist_bool_flag("uia_include_minimized", false);
        log_line("UI Automation (include minimized): disabled");
    }
    EnableWindow(minimized_h, if on { 1 } else { 0 });
    sync_operation_ui(hwnd);
}

pub(super) unsafe fn set_uia_invoke(hwnd: Hwnd, on: bool) {
    let s = shared();
    s.uia_invoke_enabled.store(on, std::sync::atomic::Ordering::SeqCst);
    persist_bool_flag("uia_invoke_enabled", on);
    set_check(hwnd, ID_UIA_INVOKE, on);
    log_line(&format!("UI Automation (operate): {}", if on { "enabled" } else { "disabled" }));
    sync_operation_ui(hwnd);
}

pub(super) unsafe fn set_uia_minimized(hwnd: Hwnd, on: bool) {
    let s = shared();
    *s.uia_include_minimized.lock().unwrap() = on;
    persist_bool_flag("uia_include_minimized", on);
    set_check(hwnd, ID_UIA_MINIMIZED, on);
    log_line(&format!("UI Automation (include minimized): {}", if on { "enabled" } else { "disabled" }));
    sync_operation_ui(hwnd);
}

pub(super) unsafe fn set_console_shown(hwnd: Hwnd, on: bool) {
    let s = shared();
    *s.show_console.lock().unwrap() = on;
    persist_bool_flag("show_console", on);
    set_check(hwnd, ID_CONSOLE, on);
    win32::set_console_visible(on);
    log_line(&format!("console window: {}", if on { "shown" } else { "hidden" }));
    sync_operation_ui(hwnd);
}

pub(super) unsafe fn set_update_rc(hwnd: Hwnd, on: bool) {
    let s = shared();
    *s.update_include_rc.lock().unwrap() = on;
    persist_bool_flag("update_include_rc", on);
    set_check(hwnd, ID_UPDATE_RC, on);
    log_line(&format!("update check includes RC: {}", if on { "yes" } else { "no" }));
    sync_operation_ui(hwnd);
}

pub(super) unsafe fn set_close_to_tray(hwnd: Hwnd, on: bool) {
    let s = shared();
    *s.close_to_tray.lock().unwrap() = on;
    persist_bool_flag("close_to_tray", on);
    set_check(hwnd, ID_CLOSE_TO_TRAY, on);
    log_line(&format!("close to tray: {}", if on { "enabled" } else { "disabled" }));
    sync_operation_ui(hwnd);
}

/// F15 オン中に無効化する資格情報まわりのボタン。
/// ペアリング受付は、承認ダイアログ自体は常時拒否でも、
/// 受付を開くこと自体が資格情報発行の入口になるため含める。
/// トークンのコピーは、発行済み平文をクリップボードへ
/// 出す経路になるため含める。コマンド設定ボタンは含めない:
/// 設定窓自体が F15 対象外で中は操作できず、開いて見る
/// だけなら持ち主の不便の方が大きい (トレイからも開ける)
pub(super) const CREDENTIAL_BUTTON_IDS: &[i32] = &[
    ID_PAIR,
    ID_KEY_DELETE,
    ID_KEY_MANUAL_ADD,
    ID_NAMED_ADD,
    ID_NAMED_DELETE,
    ID_NAMED_TOKEN_COPY,
    ID_PUB_SHELL_ENABLED,
];

/// F15 の現在値を UI へ反映する: 設定タブのチェック、
/// 資格情報ボタンの有効/無効、認証・公開タブ状態枠の
/// 注意書き (2行目) の表示。起動時の初期合わせと
/// 切替時の両方から呼ぶ
pub(super) unsafe fn apply_settings_operation_ui(hwnd: Hwnd) {
    let on = *shared().allow_settings_operation.lock().unwrap();
    set_check(hwnd, ID_ALLOW_SETTINGS_OP, on);
    for id in CREDENTIAL_BUTTON_IDS {
        // コピーボタンは平文が入っている間だけ有効なボタン
        // なので、オフへ戻すときは平文が残っている場合だけ
        // 有効化する
        if *id == ID_NAMED_TOKEN_COPY && !on {
            let mut buf = [0u16; 8];
            let n = GetWindowTextW(GetDlgItem(hwnd, ID_NAMED_TOKEN_EDIT), buf.as_mut_ptr(), 8);
            EnableWindow(GetDlgItem(hwnd, *id), if n > 0 { 1 } else { 0 });
            continue;
        }
        EnableWindow(GetDlgItem(hwnd, *id), if on { 0 } else { 1 });
    }
    // ペアリングボタンは受付中・鍵なしの間も無効なボタン
    // なので、オフへ戻したときは状態に合わせて直す
    if !on {
        refresh_pair_button(hwnd);
    }
    // 注意書きは該当タブが開いているときだけ出す
    // (設定タブでチェックを入れた瞬間に他タブ分まで
    // 重なって出ないように)
    let tab = current_tab(hwnd);
    ShowWindow(GetDlgItem(hwnd, ID_AUTH_NOTICE), if on && tab == TAB_AUTH as isize { 5 } else { 0 });
    ShowWindow(GetDlgItem(hwnd, ID_PUB_NOTICE), if on && tab == TAB_PUBLIC as isize { 5 } else { 0 });
    refresh_shell_window_if_open();
}

pub(super) unsafe fn set_allow_settings_operation(hwnd: Hwnd, on: bool) {
    let s = shared();
    *s.allow_settings_operation.lock().unwrap() = on;
    persist_bool_flag("allow_settings_operation", on);
    apply_settings_operation_ui(hwnd);
    log_line(&format!(
        "settings window operation by agents: {}",
        if on { "allowed" } else { "refused" }
    ));
    sync_operation_ui(hwnd);
}

/// ピンと吹き出しをすべて消す (操作盤／ホットキー／トレイ)
pub(super) unsafe fn clear_pins_and_callouts(hwnd: Hwnd) {
    clear_all_pins();
    close_callout();
    set_status(hwnd, "ピンと吹き出しをすべて消しました");
    log_line("pins and callouts cleared by owner");
}

/// 範囲選択アクション: 共有中は囲い直し (確定で差し替え)、
/// 未共有時は選択してその範囲で共有開始
pub(super) unsafe fn region_select_action() {
    *REGION_THEN_START.lock().unwrap() = true;
    begin_region_select();
    if *REGION_HWND.lock().unwrap() == 0 {
        *REGION_THEN_START.lock().unwrap() = false;
    }
}

/// 共有を止める (ボタン・トレイ・キルスイッチで共用)。
/// ホットキーは常時登録なのでここでは外さない
pub(super) const ID_TRAY_SHELL_SETTINGS: i32 = 9191;

pub(super) unsafe fn stop_sharing(hwnd: Hwnd) {
    flash_reset(hwnd);
    close_callout();
    close_all_ask_callouts();
    clear_all_pins();
    let s = shared();
    // ask_result 応答の structuredContent と整合するよう
    // sharing=false と新 scope_epoch を確定させてから cancelled へ遷移する
    if s.sharing.swap(false, std::sync::atomic::Ordering::SeqCst) {
        s.scope_epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    let cancelled = s
        .ask_queue
        .cancel_all_on_stop(std::time::Instant::now(), now_unix_secs());
    let tz_offset = win32::local_utc_offset_minutes();
    for outcome in cancelled {
        let acted_at = touchcursor_mcp::ask::format_iso8601_with_offset(
            outcome.acted_at_unix,
            tz_offset,
        );
        log_line(&format!(
            "ask: cancelled {} on sharing stop (job_id={}, waited {} ms, acted_at={})",
            outcome.caller, outcome.job_id, outcome.waited_ms, acted_at
        ));
    }
    close_ask_dialog();
    let released = s.release_pressed_buttons();
    if !released.is_empty() {
        log_line(&format!(
            "released held mouse button(s) on sharing stop: {}",
            released.join(", ")
        ));
    }
    set_sharing_ui(hwnd, false);
    set_status(hwnd, "停止しました");
    log_line("sharing stopped");
    update_frame();
}

// ---------- トレイメニュー (タブ別サブメニュー) ----------

/// トレイの右クリックメニュー。タブ名▶サブメニュー構成で、
/// 項目は操作タブのトレイ表示チェックに従う。
/// 全項目オフのタブは▶自体を出さない。共有の設定を開く／
/// 終了はトップレベル固定。選択は TrackPopupMenu の戻り値で
/// 受け、その場で実行する (合成クリックでは発火しない制約)
pub(super) unsafe fn show_tray_menu(hwnd: Hwnd) {
    let menu = CreatePopupMenu();
    if menu == 0 {
        return;
    }
    let s = shared();
    let sharing = s.sharing.load(std::sync::atomic::Ordering::Relaxed);
    const MF_GRAYED_DISABLED: u32 = 0x1 | 0x2;
    const MF_CHECKED: u32 = 0x8;
    const MF_POPUP: u32 = 0x10;
    let checked = |on: bool| if on { MF_CHECKED } else { 0 };
    let grayed = |enabled: bool| if enabled { 0 } else { MF_GRAYED_DISABLED };

    // タブ別サブメニューは操作盤の行定義 (OP_SECTIONS) から
    // 生成する。表示オンの行をそのまま並べ、ホットキーが
    // あれば文言に添える (例: 共有を止める (Shift+F1))
    for (_, sec_name, rows) in OP_SECTIONS {
        let mut items: Vec<(u32, i32, String)> = Vec::new();
        for row in *rows {
            if !tray_show_value(row.tray_key) {
                continue;
            }
            let flags = match row.tray_cmd {
                ID_TRAY_START => grayed(!sharing),
                // 共有中限定の行は共有外でグレーアウト
                ID_TRAY_STOP | ID_TRAY_PIN_ADD | ID_TRAY_CLEAR => grayed(sharing),
                ID_TRAY_CAPTURE => checked(*s.callout_in_capture.lock().unwrap()),
                ID_TRAY_UIA_READ => checked(*s.uia_enabled.lock().unwrap()),
                ID_TRAY_UIA_INVOKE => {
                    checked(s.uia_invoke_enabled.load(std::sync::atomic::Ordering::SeqCst))
                        | grayed(*s.uia_enabled.lock().unwrap())
                }
                ID_TRAY_UIA_MIN => {
                    checked(*s.uia_include_minimized.lock().unwrap())
                        | grayed(*s.uia_enabled.lock().unwrap())
                }
                ID_TRAY_CONSOLE => checked(*s.show_console.lock().unwrap()),
                _ => 0,
            };
            let mut label = row.name.to_string();
            if row.hotkey_id != 0 {
                let spec = hotkey_spec(row.hotkey_id);
                if !spec.trim().is_empty() {
                    label = format!("{} ({})", label, touchcursor_mcp::hotkey::display_hotkey(&spec));
                }
            }
            items.push((flags, row.tray_cmd, label));
        }
        if items.is_empty() {
            continue;
        }
        let sub = CreatePopupMenu();
        if sub == 0 {
            continue;
        }
        for (flags, id, text) in &items {
            AppendMenuW(sub, *flags, *id as usize, wide(text).as_ptr());
        }
        AppendMenuW(menu, MF_POPUP, sub as usize, wide(sec_name).as_ptr());
    }

    // 固定行も行定義から文言とホットキー表記を作る
    let open_row = OP_FIXED_ROWS
        .iter()
        .find(|r| r.tray_cmd == ID_TRAY_OPEN)
        .unwrap();
    let mut open_label = open_row.name.to_string();
    let open_spec = hotkey_spec(open_row.hotkey_id);
    if !open_spec.trim().is_empty() {
        open_label = format!("{} ({})", open_label, touchcursor_mcp::hotkey::display_hotkey(&open_spec));
    }
    let shell_settings_row = OP_FIXED_ROWS
        .iter()
        .find(|r| r.tray_cmd == ID_TRAY_SHELL_SETTINGS)
        .unwrap();
    let exit_row = OP_FIXED_ROWS
        .iter()
        .find(|r| r.tray_cmd == ID_TRAY_EXIT)
        .unwrap();
    AppendMenuW(menu, 0, ID_TRAY_SHELL_SETTINGS as usize, wide(shell_settings_row.name).as_ptr());
    AppendMenuW(menu, 0, ID_TRAY_OPEN as usize, wide(&open_label).as_ptr());
    AppendMenuW(menu, 0, ID_TRAY_EXIT as usize, wide(exit_row.name).as_ptr());
    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    // TPM_RIGHTBUTTON | TPM_RETURNCMD
    let cmd = TrackPopupMenu(menu, 0x0002 | 0x0100, pt.x, pt.y, 0, hwnd, std::ptr::null());
    DestroyMenu(menu);
    match cmd as i32 {
        ID_TRAY_OPEN => {
            open_picker_tab(hwnd, TAB_OPERATION);
        }
        ID_TRAY_START => start_sharing_last(hwnd),
        ID_TRAY_STOP => {
            if shared().sharing.load(std::sync::atomic::Ordering::Relaxed) {
                stop_sharing(hwnd);
            }
        }
        ID_TRAY_REGION => region_select_action(),
        ID_TRAY_PIN_ADD => begin_pin_select(hwnd),
        ID_TRAY_CLEAR | ID_TRAY_PIN_CLEAR => clear_pins_and_callouts(hwnd),
        ID_TRAY_CAPTURE => toggle_capture_included(hwnd),
        ID_TRAY_UIA_READ => {
            let on = !*shared().uia_enabled.lock().unwrap();
            set_uia_read(hwnd, on);
        }
        ID_TRAY_UIA_INVOKE => {
            let on = !shared().uia_invoke_enabled.load(std::sync::atomic::Ordering::SeqCst);
            set_uia_invoke(hwnd, on);
        }
        ID_TRAY_UIA_MIN => {
            let on = !*shared().uia_include_minimized.lock().unwrap();
            set_uia_minimized(hwnd, on);
        }
        ID_TRAY_CONSOLE => {
            let on = !*shared().show_console.lock().unwrap();
            set_console_shown(hwnd, on);
        }
        ID_TRAY_SHELL_SETTINGS => {
            open_shell_settings_window(hwnd, false);
        }
        ID_TRAY_EXIT => {
            if shared().sharing.swap(false, std::sync::atomic::Ordering::SeqCst) {
                shared().scope_epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            shared().shell_manager.kill_all();
            tray_remove(hwnd);
            DestroyWindow(hwnd);
        }
        _ => {}
    }
}
