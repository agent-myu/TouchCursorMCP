//! TouchCursorMCP: エージェントがこの PC を見て操作するためのサーバー。
//! HTTP で MCP の最小サブセット (JSON-RPC) を話し、公開鍵認証で守る。

// Windows サブシステム: 起動時にコンソールは作られない。
// コンソール表示は ini の show_console に従い、AllocConsole /
// FreeConsole で出し入れする (C10。コンソールサブシステム＋
// SW_HIDE 方式は Windows Terminal 環境で行き止まりだった)
#![windows_subsystem = "windows"]

mod config;
mod crashlog;
mod auth;
mod picker;
mod rpc;
mod server;
mod shell_helper;
mod shell_jobs;
mod stdio_proxy;
mod state;
mod tools;
mod trayicon;
mod uia;
mod updater;
mod win32;

use std::sync::{Arc, Mutex};

use config::load_config;
use server::run_server;
use state::{Shared, UiaViewState};

fn main() {
    // コンソールが無い状態での panic を crash.log に残す
    // (無言終了の切り分け用。--stdio 側も同じフックで拾う)
    crashlog::install_panic_hook();
    if std::env::args().any(|a| a == "--stdio") {
        stdio_proxy::run();
        return;
    }
    if std::env::args().any(|a| a == "--shell-helper") {
        shell_helper::run();
        return;
    }
    // 昇格ヘルパーモード: タスクスケジューラへの自動起動登録/解除だけを行い、
    // 結果を終了コードで返す。UAC 昇格した自分自身がここを通る (二重起動チェックより前)。
    {
        let argv: Vec<String> = std::env::args().collect();
        if argv.len() >= 3 && argv[1] == "--autostart-admin" {
            std::process::exit(picker::run_autostart_schtasks(argv[2] == "on"));
        }
    }
    // 窓を作る前に DPI 対応を宣言する (Per-Monitor V2)。スケーリング
    // 環境で座標が仮想化され、キャプチャ矩形が実画面とずれるのを防ぐ
    win32::enable_dpi_awareness();
    // 二重起動制限を最初に判定する: 既にインスタンスが居たら、
    // その窓を前面に出して自分は終了する (モードは先に居る側が
    // 維持される)。ini の読み書き・*.old 掃除・コンソール割り
    // 当てより前に置き、2 つ目のプロセスが副作用を残さない
    // ようにする。TC から起動された場合も同じで、TC 側は子
    // プロセスの終了を見て通常に戻る (単独で常駐中のものは
    // TC には落とせない、という線引きは単独常駐仕様の判断
    // どおり)
    if !win32::acquire_single_instance() {
        // 既存インスタンスが起動の途中 (窓がまだ無い) かもしれ
        // ないので、少しだけ待って探す
        for _ in 0..20 {
            let existing = win32::find_window_by_class("TouchCursorMCPicker");
            if existing != 0 {
                win32::bring_to_front(existing);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        return;
    }
    // ini が無ければ load_config が既定を書く (TouchCursorMCP自身の記録)。
    // 初回でもそのまま起動し、鍵は窓でのペアリング承認で登録する
    let loaded = load_config();
    let shell_cfg = config::load_shell_config();
    let shell_manager = Arc::new(shell_jobs::ShellManager::new(shell_cfg));
    // 自動起動は OS の実態 (HKCU Run / タスクスケジューラ) を優先し、ini と食い違う場合は合わせる
    let actual_autostart = picker::detect_autostart_actual();
    if actual_autostart != loaded.autostart {
        config::persist_autostart(actual_autostart);
    }
    // 更新で退避した *.old が残っていたら掃除する (前回プロセスは
    // 終わっているので、この時点なら消せる)
    updater::cleanup_stale_old();
    // F18: トースト通知用の AUMID 付きスタートメニューショートカットを事前登録
    win32::init_toast_registration();
    // コンソール表示の設定なら、できるだけ早い段階で割り当てる
    // (Windows サブシステムなので、割り当てるまではコンソール
    // 自体が存在しない。履歴は state のリングバッファから再送
    // される)
    if loaded.show_console {
        win32::set_console_visible(true);
    }
    // モード判定: 親プロセスが TouchCursor.exe かどうかで決める
    // (ini には書かない。起動のされ方で毎回決まる性質のもの)。
    // お供モード (親 = TC) は親の終了を監視して連動終了する。
    // 単独モード (それ以外の起動: 直接起動・自動起動など) は
    // 親を監視せず、トレイに常駐する
    let standalone = match win32::parent_process() {
        Some((parent_pid, name)) if name.eq_ignore_ascii_case("TouchCursor.exe") => {
            std::thread::spawn(move || {
                win32::wait_parent_exit(parent_pid);
                win32::console_write_line("[TouchCursorMCP] TouchCursor exited - exiting.");
                std::process::exit(0);
            });
            false
        }
        _ => true,
    };
    // 起動バナー (版数と鍵の数) は picker 側で、ログタブの編集
    // コントロールを登録した直後に log_line で出す (ここで
    // println すると窓がまだ無く、タブに届かないため)
    let initial_scope = "screen".to_string(); // 初期値。範囲は窓で選ぶ
    let shared = Arc::new(Shared {
        bind: loaded.bind,
        port: loaded.port,
        standalone,
        server_error: Mutex::new(None),
        keys: Mutex::new(loaded.keys),
        sharing: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        scope: Mutex::new(initial_scope),
        shared_hwnd: Mutex::new(None),
        shared_region: Mutex::new(None),
        shared_monitor: Mutex::new(None),
        shared_monitor_index: Mutex::new(0),
        picker_windows: Mutex::new(Vec::new()),
        picker_monitors: Mutex::new(Vec::new()),
        pairing: Mutex::new(None),
        pairing_armed_until: Mutex::new(None),
        pairing_cooldown_until: Mutex::new(None),
        seen_signatures: Mutex::new(Vec::new()),
        pressed_buttons: Mutex::new(std::collections::HashSet::new()),
        frame_color: Mutex::new(loaded.frame_color),
        callout_color: Mutex::new(loaded.callout_color),
        callout_bg: Mutex::new(loaded.callout_bg),
        callout_text: Mutex::new(loaded.callout_text),
        callout_frame_width: Mutex::new(loaded.callout_frame_width),
        frame_width: Mutex::new(loaded.frame_width),
        last_scope: Mutex::new(loaded.last_scope),
        auto_start_scope: Mutex::new(loaded.auto_start_scope),
        uia_enabled: Mutex::new(loaded.uia_enabled),
        uia_invoke_enabled: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(loaded.uia_invoke_enabled)),
        uia_include_minimized: Mutex::new(loaded.uia_include_minimized),
        show_console: Mutex::new(loaded.show_console),
        public_enabled: loaded.public_enabled,
        public_port: loaded.public_port,
        tokens: Mutex::new(loaded.tokens),
        clipboard_read_enabled: Mutex::new(loaded.clipboard_read_enabled),
        clipboard_write_enabled: Mutex::new(loaded.clipboard_write_enabled),
        kill_hotkey: Mutex::new(loaded.kill_hotkey),
        pin_hotkey: Mutex::new(loaded.pin_hotkey),
        pins: Mutex::new(Vec::new()),
        pin_next_id: std::sync::atomic::AtomicU32::new(1),
        scope_epoch: std::sync::atomic::AtomicU64::new(0),
        update_include_rc: Mutex::new(loaded.update_include_rc),
        callout_in_capture: Mutex::new(loaded.callout_in_capture),
        ask_in_capture: Mutex::new(loaded.ask_in_capture),
        tray_show_stop: Mutex::new(loaded.tray_show_stop),
        tray_show_pin: Mutex::new(loaded.tray_show_pin),
        start_hotkey: Mutex::new(loaded.start_hotkey),
        region_hotkey: Mutex::new(loaded.region_hotkey),
        capture_hotkey: Mutex::new(loaded.capture_hotkey),
        clear_hotkey: Mutex::new(loaded.clear_hotkey),
        open_hotkey: Mutex::new(loaded.open_hotkey),
        close_to_tray: Mutex::new(loaded.close_to_tray),
        public_enabled_setting: Mutex::new(loaded.public_enabled),
        tray_show_start: Mutex::new(loaded.tray_show_start),
        tray_show_region: Mutex::new(loaded.tray_show_region),
        tray_show_clear: Mutex::new(loaded.tray_show_clear),
        tray_show_capture: Mutex::new(loaded.tray_show_capture),
        tray_show_uia_read: Mutex::new(loaded.tray_show_uia_read),
        tray_show_uia_invoke: Mutex::new(loaded.tray_show_uia_invoke),
        tray_show_uia_minimized: Mutex::new(loaded.tray_show_uia_minimized),
        tray_show_log: Mutex::new(loaded.tray_show_log),
        allow_settings_operation: Mutex::new(loaded.allow_settings_operation),
        settings_hwnd: Mutex::new(0),
        color_dialog_hwnd: Mutex::new(0),
        region_overlay_hwnd: Mutex::new(0),
        autostart: Mutex::new(actual_autostart),
        shell_manager,
        ask_queue: Arc::new(touchcursor_mcp::ask::AskQueue::new()),
        uia_view: Mutex::new(UiaViewState {
            seq: 0,
            snapshot: None,
            fetch_error: None,
        }),
    });
    {
        let s = Arc::clone(&shared);
        std::thread::spawn(move || run_server(s));
    }
    // 公開口（標準MCPクライアント用）は有効なときだけ、標準口とは
    // 別のプロファイルで待ち受ける。ただし標準口と同じポート
    // 番号では起動しない (bind の競合で意図しない口が優先
    // されたり、公開口だけ失敗して沈んだりするのを避ける)
    if shared.public_enabled {
        if shared.public_port == shared.port {
            // ログタブにも届くよう、ピッカー (ログ欄) の登録を
            // 待ってから出す (server の bind 失敗時と同じ扱い)
            let port = shared.public_port;
            std::thread::spawn(move || {
                for _ in 0..500 {
                    if *state::LOG_EDIT_HWND.lock().unwrap() != 0 {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                state::log_line(&format!(
                    "public port {} is the same as the main port; public listener not started (change the public port in the picker)",
                    port
                ));
            });
        } else {
            let s = Arc::clone(&shared);
            std::thread::spawn(move || server::run_public_server(s));
        }
    }
    picker::run(Arc::clone(&shared));
}
