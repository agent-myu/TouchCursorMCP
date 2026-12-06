//! TouchCursorMCP: myu がこの PC を見て操作するための橋。
//! HTTP で MCP の最小サブセット (JSON-RPC) を話し、公開鍵認証で守る。

mod config;
mod pairing;
mod picker;
mod server;
mod state;
mod tools;
mod uia_bridge;
mod uia_client;
mod win32;

use std::sync::{Arc, Mutex};

use config::load_config;
use server::run_server;
use state::{Shared, UiaViewState};

// ---------- MCP中フラグ (TouchCursor 連携) ----------

fn main() {
    // 窓を作る前に DPI 対応を宣言する (Per-Monitor V2)。スケーリング
    // 環境で座標が仮想化され、キャプチャ矩形が実画面とずれるのを防ぐ
    win32::enable_dpi_awareness();
    // ini が無ければ load_config が既定を書く (ブリッジ自身の記録)。
    // 初回でもそのまま起動し、鍵は窓でのペアリング承認で登録する
    let loaded = load_config();
    // コンソール非表示の設定なら、できるだけ早い段階で窓を隠す。
    // 隠すだけでコンソールは切り離さないので、以降の println! も
    // 裏でコンソールに残り続ける (再表示すれば履歴ごと読める)
    if !loaded.show_console {
        win32::set_console_visible(false);
        // コンソール窓の出現が遅れる環境 (Windows Terminal 等) 向けに、
        // 現れるまでポーリングして隠す方も併走させる
        win32::hide_console_when_ready();
    }
    // 前提: TouchCursor から起動されること。単独では意味がないので、
    // 親が TouchCursor.exe でなければ起動しない
    match win32::parent_process() {
        Some((parent_pid, name)) if name.eq_ignore_ascii_case("TouchCursor.exe") => {
            std::thread::spawn(move || {
                win32::wait_parent_exit(parent_pid);
                println!("[TouchCursorMCP] TouchCursor exited - exiting.");
                std::process::exit(0);
            });
        }
        _ => {
            win32::message_box(
                "TouchCursorMCP は TouchCursor から起動してください。\n(TouchCursor のパッドの MCP ボタン、またはトレイの「MCPを開始」)",
                "TouchCursorMCP",
            );
            return;
        }
    }
    // 起動バナー (版数と鍵の数) は gui 側で、ログタブの編集
    // コントロールを登録した直後に log_line で出す (ここで
    // println すると窓がまだ無く、タブに届かないため)
    let initial_scope = "screen".to_string(); // 初期値。範囲は窓で選ぶ
    let shared = Arc::new(Shared {
        bind: loaded.bind,
        port: loaded.port,
        keys: Mutex::new(loaded.keys),
        sharing: std::sync::atomic::AtomicBool::new(false),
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
        frame_width: Mutex::new(loaded.frame_width),
        last_scope: Mutex::new(loaded.last_scope),
        auto_start_scope: Mutex::new(loaded.auto_start_scope),
        uia_enabled: Mutex::new(loaded.uia_enabled),
        uia_invoke_enabled: Mutex::new(loaded.uia_invoke_enabled),
        show_console: Mutex::new(loaded.show_console),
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
    picker::run(Arc::clone(&shared));
}
