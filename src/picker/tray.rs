//! 自動起動とトレイ (単独モード)。picker 本体 (mod.rs) から分割 (A1)。
//! 振る舞いは分割前と同一で、共有状態は mod.rs の static 群を使う

use super::*;

// ---------- 自動起動 (HKCU Run キー) ----------

const RUN_KEY_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE_NAME: &str = "TouchCursorMCP";

/// 自動起動が登録されているか (Run キーに自分の値があるか)。
/// 値の中身までは見ない (登録の有無がチェックの意味なので)
pub(super) fn autostart_enabled() -> bool {
    unsafe {
        let mut key = HKEY::default();
        let sub = wide(RUN_KEY_PATH);
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()), None, KEY_QUERY_VALUE, &mut key) != ERROR_SUCCESS {
            return false;
        }
        let name = wide(RUN_VALUE_NAME);
        let mut len: u32 = 0;
        let rc = RegQueryValueExW(key, PCWSTR(name.as_ptr()), None, None, None, Some(&mut len));
        let _ = RegCloseKey(key);
        rc == ERROR_SUCCESS
    }
}

/// 自動起動の登録/解除。登録値は自分の exe パス (空白を含む
/// パスでも壊れないよう引用符で囲む)。管理者権限は不要
/// (HKCU のため)。タスクスケジューラは使わない
pub(super) fn set_autostart(on: bool) -> Result<(), String> {
    // exe パスはキーを開く前に解決する (途中で ? で抜けると
    // キーのハンドルを閉じ損ねるため)
    let exe_value = if on {
        let exe = std::env::current_exe()
            .map_err(|e| format!("自分の exe パスが分かりません: {}", e))?;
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
            return Err(format!("Run キーを開けませんでした ({})", rc.0));
        }
        let name = wide(RUN_VALUE_NAME);
        let result = if let Some(value) = &exe_value {
            let bytes = std::slice::from_raw_parts(value.as_ptr() as *const u8, value.len() * 2);
            let rc = RegSetValueExW(key, PCWSTR(name.as_ptr()), None, REG_SZ, Some(bytes));
            if rc == ERROR_SUCCESS { Ok(()) } else { Err(format!("登録に失敗しました ({})", rc.0)) }
        } else {
            let rc = RegDeleteValueW(key, PCWSTR(name.as_ptr()));
            // 値が無い (ERROR_FILE_NOT_FOUND = 2) のは解除済み
            // ということなので成功扱い
            if rc == ERROR_SUCCESS || rc == ERROR_FILE_NOT_FOUND { Ok(()) } else { Err(format!("解除に失敗しました ({})", rc.0)) }
        };
        let _ = RegCloseKey(key);
        result
    }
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

/// 物理キルスイッチ (F2) を登録する。共有開始時に呼ぶ。
/// ini の kill_hotkey が空・不正なら何もしない。戻り値は
/// 登録できたか (無効設定は true)。競合で失敗したら
/// 呼び出し側が状態行に併記する (直後の set_status で
/// 上書きされて見えなくなるのを避けるため)
pub(super) unsafe fn register_kill_hotkey(hwnd: Hwnd) -> bool {
    if *KILL_HOTKEY_REGISTERED.lock().unwrap() {
        return true;
    }
    let spec = shared().kill_hotkey.lock().unwrap().clone();
    let Some((modifiers, vk)) = touchcursor_mcp::hotkey::parse_hotkey(&spec) else {
        if !spec.trim().is_empty() {
            log_line(&format!(
                "kill hotkey: invalid setting \"{}\" (ignored)",
                spec
            ));
        }
        return true;
    };
    if RegisterHotKey(hwnd, HOTKEY_ID_KILL, modifiers, vk) != 0 {
        *KILL_HOTKEY_REGISTERED.lock().unwrap() = true;
        log_line(&format!("kill hotkey registered: {}", spec));
        true
    } else {
        log_line(&format!(
            "kill hotkey: failed to register {} (already in use by another app?)",
            spec
        ));
        false
    }
}

/// キルスイッチのキー設定を終える。spec が Some なら保存して
/// 即反映する (空文字列は無効化)。None はキャンセル
pub(super) unsafe fn end_kill_capture(hwnd: Hwnd, spec: Option<String>) {
    *KILL_CAPTURING.lock().unwrap() = false;
    SetWindowTextW(GetDlgItem(hwnd, ID_KILL_CHANGE), wide("変更").as_ptr());
    let Some(spec) = spec else {
        // 入力待ち開始時に外した登録を戻す
        if shared().sharing.load(std::sync::atomic::Ordering::Relaxed) {
            register_kill_hotkey(hwnd);
            register_pin_hotkey(hwnd);
        }
        set_status(hwnd, "キー設定をキャンセルしました");
        return;
    };
    // ピン留めと同じキーは競合するので受け付けない
    if !spec.is_empty()
        && touchcursor_mcp::hotkey::parse_hotkey(&spec)
            == touchcursor_mcp::hotkey::parse_hotkey(&shared().pin_hotkey.lock().unwrap())
    {
        if shared().sharing.load(std::sync::atomic::Ordering::Relaxed) {
            register_kill_hotkey(hwnd);
            register_pin_hotkey(hwnd);
        }
        set_status(hwnd, "ピン留めと同じキーは使えません");
        return;
    }
    *shared().kill_hotkey.lock().unwrap() = spec.clone();
    persist_kill_hotkey(&spec);
    SetWindowTextW(
        GetDlgItem(hwnd, ID_KILL_LABEL),
        wide(&touchcursor_mcp::hotkey::display_hotkey(&spec))
        .as_ptr(),
    );
    log_line(&format!(
        "kill hotkey changed: {}",
        if spec.is_empty() { "(disabled)" } else { &spec }
    ));
    // 共有中なら登録し直して即反映する
    if shared().sharing.load(std::sync::atomic::Ordering::Relaxed) {
        unregister_kill_hotkey(hwnd);
        let ok = register_kill_hotkey(hwnd);
        register_pin_hotkey(hwnd);
        if ok {
            set_status(hwnd, "キルスイッチを変更しました");
        } else {
            set_status(hwnd, "キルスイッチを変更しました（登録失敗：競合しています）");
        }
    } else {
        set_status(hwnd, "キルスイッチを変更しました");
    }
}

/// 物理キルスイッチの登録を外す。共有停止時と終了時に呼ぶ
pub(super) unsafe fn unregister_kill_hotkey(hwnd: Hwnd) {
    if *KILL_HOTKEY_REGISTERED.lock().unwrap() {
        UnregisterHotKey(hwnd, HOTKEY_ID_KILL);
        *KILL_HOTKEY_REGISTERED.lock().unwrap() = false;
    }
}


/// ピン留め (逆コールアウト) のホットキーを登録する。
/// 共有開始時に呼ぶ。空・不正なら何もしない (戻り値 true)
pub(super) unsafe fn register_pin_hotkey(hwnd: Hwnd) -> bool {
    if *PIN_HOTKEY_REGISTERED.lock().unwrap() {
        return true;
    }
    let spec = shared().pin_hotkey.lock().unwrap().clone();
    let Some((modifiers, vk)) = touchcursor_mcp::hotkey::parse_hotkey(&spec) else {
        if !spec.trim().is_empty() {
            log_line(&format!("pin hotkey: invalid setting \"{}\" (ignored)", spec));
        }
        return true;
    };
    if RegisterHotKey(hwnd, HOTKEY_ID_PIN, modifiers, vk) != 0 {
        *PIN_HOTKEY_REGISTERED.lock().unwrap() = true;
        log_line(&format!("pin hotkey registered: {}", spec));
        true
    } else {
        log_line(&format!(
            "pin hotkey: failed to register {} (already in use by another app?)",
            spec
        ));
        false
    }
}

pub(super) unsafe fn unregister_pin_hotkey(hwnd: Hwnd) {
    if *PIN_HOTKEY_REGISTERED.lock().unwrap() {
        UnregisterHotKey(hwnd, HOTKEY_ID_PIN);
        *PIN_HOTKEY_REGISTERED.lock().unwrap() = false;
    }
}

/// ピン留めのキー設定を終える (end_kill_capture と同じ流儀)
pub(super) unsafe fn end_pin_capture(hwnd: Hwnd, spec: Option<String>) {
    *PIN_CAPTURING.lock().unwrap() = false;
    SetWindowTextW(GetDlgItem(hwnd, ID_PIN_CHANGE), wide("変更").as_ptr());
    let Some(spec) = spec else {
        if shared().sharing.load(std::sync::atomic::Ordering::Relaxed) {
            register_kill_hotkey(hwnd);
            register_pin_hotkey(hwnd);
        }
        set_status(hwnd, "キー設定をキャンセルしました");
        return;
    };
    // キルスイッチと同じキーは競合するので受け付けない
    if !spec.is_empty()
        && touchcursor_mcp::hotkey::parse_hotkey(&spec)
            == touchcursor_mcp::hotkey::parse_hotkey(&shared().kill_hotkey.lock().unwrap())
    {
        if shared().sharing.load(std::sync::atomic::Ordering::Relaxed) {
            register_kill_hotkey(hwnd);
            register_pin_hotkey(hwnd);
        }
        set_status(hwnd, "キルスイッチと同じキーは使えません");
        return;
    }
    *shared().pin_hotkey.lock().unwrap() = spec.clone();
    persist_pin_hotkey(&spec);
    SetWindowTextW(
        GetDlgItem(hwnd, ID_PIN_LABEL),
        wide(&touchcursor_mcp::hotkey::display_hotkey(&spec))
        .as_ptr(),
    );
    log_line(&format!(
        "pin hotkey changed: {}",
        if spec.is_empty() { "(disabled)" } else { &spec }
    ));
    if shared().sharing.load(std::sync::atomic::Ordering::Relaxed) {
        unregister_pin_hotkey(hwnd);
        let ok = register_pin_hotkey(hwnd);
        register_kill_hotkey(hwnd);
        if ok {
            set_status(hwnd, "ピン留めのキーを変更しました");
        } else {
            set_status(hwnd, "ピン留めのキーを変更しました（登録失敗：競合しています）");
        }
    } else {
        set_status(hwnd, "ピン留めのキーを変更しました");
    }
}

/// 共有を止める (「共有を止める」ボタンとトレイメニューで共用)
pub(super) unsafe fn stop_sharing(hwnd: Hwnd) {
    unregister_kill_hotkey(hwnd);
    unregister_pin_hotkey(hwnd);
    flash_reset(hwnd);
    close_callout();
    clear_all_pins(hwnd);
    let s = shared();
    s.sharing.store(false, std::sync::atomic::Ordering::SeqCst);
    s.scope_epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    // 押したまま残っているボタンは現在位置で解放する (M-3)。
    // 共有を止めたのにボタンだけ押され続ける状態を残さない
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

/// トレイの右クリックメニュー。選択は TrackPopupMenu の
/// 戻り値で受け、その場で実行する。合成クリックでは項目が
/// 発火しない既知の制約があるため、操作は物理クリック前提
pub(super) unsafe fn show_tray_menu(hwnd: Hwnd) {
    let menu = CreatePopupMenu();
    if menu == 0 {
        return;
    }
    AppendMenuW(menu, 0, ID_TRAY_OPEN as usize, wide("共有の設定を開く").as_ptr());
    let sharing = shared().sharing.load(std::sync::atomic::Ordering::Relaxed);
    // MF_GRAYED (0x1) | MF_DISABLED (0x2)。表示可否は
    // ホットキータブのチェック (tray_show_*) に従う
    if *shared().tray_show_stop.lock().unwrap() {
        AppendMenuW(menu, if sharing { 0 } else { 0x1 | 0x2 }, ID_TRAY_STOP as usize, wide("共有を止める").as_ptr());
    }
    if *shared().tray_show_pin.lock().unwrap() {
        AppendMenuW(menu, if sharing { 0 } else { 0x1 | 0x2 }, ID_TRAY_PIN_ADD as usize, wide("ピンを追加").as_ptr());
        let has_pins = !shared().pins.lock().unwrap().is_empty();
        AppendMenuW(menu, if has_pins { 0 } else { 0x1 | 0x2 }, ID_TRAY_PIN_CLEAR as usize, wide("ピンをすべて消す").as_ptr());
    }
    AppendMenuW(menu, 0, ID_TRAY_EXIT as usize, wide("終了").as_ptr());
    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    // メニューを出した窓を前面にしておかないと、よそを
    // クリックしたときにメニューが閉じない (定番の作法)
    SetForegroundWindow(hwnd);
    // TPM_RIGHTBUTTON | TPM_RETURNCMD
    let cmd = TrackPopupMenu(menu, 0x0002 | 0x0100, pt.x, pt.y, 0, hwnd, std::ptr::null());
    DestroyMenu(menu);
    match cmd as i32 {
        ID_TRAY_OPEN => {
            win32::bring_to_front(hwnd);
        }
        ID_TRAY_STOP => {
            if shared().sharing.load(std::sync::atomic::Ordering::Relaxed) {
                stop_sharing(hwnd);
            }
        }
        ID_TRAY_PIN_ADD => {
            begin_pin_select(hwnd);
        }
        ID_TRAY_PIN_CLEAR => {
            clear_all_pins(hwnd);
            set_status(hwnd, "ピンをすべて消しました");
        }
        ID_TRAY_EXIT => {
            // 共有を止め、アイコンを消してから窓を閉じる
            // (WM_DESTROY が終了処理の本体)
            shared().sharing.store(false, std::sync::atomic::Ordering::SeqCst);
            tray_remove(hwnd);
            DestroyWindow(hwnd);
        }
        _ => {}
    }
}

