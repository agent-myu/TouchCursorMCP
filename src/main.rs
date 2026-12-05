//! TouchCursorMCP: myu がこの PC を見て操作するための橋。
//! HTTP で MCP の最小サブセット (JSON-RPC) を話し、公開鍵認証で守る。

mod win32;

use touchcursor_mcp::auth;

use base64::{engine::general_purpose::STANDARD, Engine};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use win32::Rect;

// ---------- 設定 ----------

struct Config {
    bind: String,
    port: u16,
    keys: Vec<ed25519_dalek::VerifyingKey>,
}

fn exe_dir() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}

const DEFAULT_INI: &str = "\
# TouchCursorMCP settings - this file is managed by TouchCursorMCP itself.
# You normally never need to edit it: authorized_keys is written for you
# when you approve a pairing in the TouchCursorMCP window.
# bind: 0.0.0.0 (all interfaces). Set to 127.0.0.1 for local only, or to
# this machine's Tailscale address to restrict listening to the tailnet.
bind=0.0.0.0
port=8377
# authorized_keys: comma-separated Ed25519 public keys (base64, 32 bytes each)
authorized_keys=
";

fn load_config() -> Config {
    let path = exe_dir().join("TouchCursorMCP.ini");
    if !path.exists() {
        let _ = std::fs::write(&path, DEFAULT_INI);
        println!("[TouchCursorMCP] wrote default ini: {}", path.display());
    }
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let mut cfg = Config {
        bind: "0.0.0.0".into(),
        port: 8377,
        keys: Vec::new(),
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        match k.trim() {
            "bind" => cfg.bind = v.trim().to_string(),
            "port" => cfg.port = v.trim().parse().unwrap_or(8377),
            "authorized_keys" => cfg.keys = auth::parse_keys(v),
            _ => {}
        }
    }
    cfg
}

/// 登録済み鍵を ini に書き戻す (ペアリング承認時)。
/// bind / port など他の行はそのまま残し、authorized_keys 行だけ差し替える
fn persist_keys(keys: &[ed25519_dalek::VerifyingKey]) {
    let path = exe_dir().join("TouchCursorMCP.ini");
    let line = format!(
        "authorized_keys={}",
        keys.iter()
            .map(|k| STANDARD.encode(k.to_bytes()))
            .collect::<Vec<_>>()
            .join(",")
    );
    let text = std::fs::read_to_string(&path).unwrap_or_else(|_| DEFAULT_INI.to_string());
    let mut out: Vec<String> = Vec::new();
    let mut replaced = false;
    for l in text.lines() {
        if l.trim_start().starts_with("authorized_keys=") {
            if !replaced {
                out.push(line.clone());
                replaced = true;
            }
        } else {
            out.push(l.to_string());
        }
    }
    if !replaced {
        out.push(line);
    }
    let _ = std::fs::write(&path, out.join("\n") + "\n");
}

// ---------- MCP中フラグ (TouchCursor 連携) ----------

// ---------- 画像エンコード ----------

fn encode_capture(rgb: Vec<u8>, w: i32, h: i32, max_width: Option<i32>, format: &str) -> Result<(Vec<u8>, String, i32, i32), String> {
    let img = image::ImageBuffer::<image::Rgb<u8>, Vec<u8>>::from_raw(w as u32, h as u32, rgb)
        .ok_or("image buffer size mismatch")?;
    let img = match max_width {
        Some(mw) if mw > 0 && w > mw => {
            let nh = (h as f64 * mw as f64 / w as f64).round() as u32;
            image::imageops::resize(&img, mw as u32, nh, image::imageops::FilterType::Triangle)
        }
        _ => img,
    };
    let (ow, oh) = (img.width() as i32, img.height() as i32);
    let mut out: Vec<u8> = Vec::new();
    if format == "png" {
        let enc = image::codecs::png::PngEncoder::new(&mut out);
        image::ImageEncoder::write_image(enc, img.as_raw(), img.width(), img.height(), image::ExtendedColorType::Rgb8)
            .map_err(|e| e.to_string())?;
        Ok((out, "image/png".into(), ow, oh))
    } else {
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80);
        enc.encode(img.as_raw(), img.width(), img.height(), image::ExtendedColorType::Rgb8)
            .map_err(|e| e.to_string())?;
        Ok((out, "image/jpeg".into(), ow, oh))
    }
}

// ---------- ツール ----------

/// ペアリング (初回の鍵登録) の状態
#[derive(Clone, Copy, PartialEq)]
enum PairStatus {
    Pending,
    Approved,
    Denied,
    Expired,
}

struct Pairing {
    id: String,
    /// 接続を求めているクライアントの表示名
    name: String,
    /// 正規化済みのクライアント公開鍵
    key: ed25519_dalek::VerifyingKey,
    /// 両側で見比べる 6 桁コード
    code: String,
    #[allow(dead_code)]
    server_nonce: [u8; 16],
    expires_at: std::time::Instant,
    status: PairStatus,
    finished_at: Option<std::time::Instant>,
}

struct Shared {
    bind: String,
    port: u16,
    /// 登録済みの公開鍵 (ペアリング承認で増える)
    keys: Mutex<Vec<ed25519_dalek::VerifyingKey>>,
    /// 共有中かどうか (ピッカー窓の開始/停止で切り替える)
    sharing: std::sync::atomic::AtomicBool,
    /// 共有範囲 ("screen" | "window" | "region" | "monitor")。
    /// ピッカー窓で持ち主が選ぶ
    scope: Mutex<String>,
    /// scope=window のときに共有する窓
    shared_hwnd: Mutex<Option<i64>>,
    /// scope=region のときに共有する固定矩形 (ピッカーで持ち主が選ぶ。
    /// 窓には追随しない)
    shared_region: Mutex<Option<Rect>>,
    /// scope=monitor のときに共有するモニタの固定矩形 (共有開始時点の
    /// もの。開始後にディスプレイ構成が変わっても追随しない)
    shared_monitor: Mutex<Option<Rect>>,
    /// scope=monitor のモニタ番号 (1 始まり。ログ表示用)
    shared_monitor_index: Mutex<usize>,
    /// ピッカー窓のリストと hwnd の対応表
    picker_windows: Mutex<Vec<i64>>,
    /// ピッカー窓のモニタリストと (番号, 矩形) の対応表
    picker_monitors: Mutex<Vec<(usize, Rect)>>,
    /// 進行中/直近のペアリング (1 件だけ)
    pairing: Mutex<Option<Pairing>>,
    /// 窓から「ペアリングを受け付ける」を押したときの受付期限
    pairing_armed_until: Mutex<Option<std::time::Instant>>,
}

impl Shared {
    fn shared_rect(&self) -> Option<Rect> {
        let hwnd = *self.shared_hwnd.lock().unwrap();
        hwnd.and_then(win32::window_rect)
    }

    /// 固定矩形で表せる scope (region / monitor) の共有矩形。
    /// それ以外の scope では None
    fn fixed_scope_rect(&self) -> Option<Rect> {
        match self.scope.lock().unwrap().as_str() {
            "region" => *self.shared_region.lock().unwrap(),
            "monitor" => *self.shared_monitor.lock().unwrap(),
            _ => None,
        }
    }
}

fn tool_error(msg: String) -> serde_json::Value {
    serde_json::json!({
        "content": [{"type": "text", "text": msg}],
        "isError": true
    })
}

fn tool_text(text: String) -> serde_json::Value {
    serde_json::json!({
        "content": [{"type": "text", "text": text}],
        "isError": false
    })
}

fn tool_image(bytes: Vec<u8>, mime: &str, meta: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "content": [
            {"type": "image", "data": STANDARD.encode(&bytes), "mimeType": mime},
            {"type": "text", "text": meta.to_string()}
        ],
        "isError": false
    })
}

fn check_point_scope(shared: &Shared, x: i32, y: i32) -> Result<(), String> {
    let scope = shared.scope.lock().unwrap().clone();
    match scope.as_str() {
        "window" => match shared.shared_rect() {
            Some(r) if r.contains(x, y) => Ok(()),
            Some(_) => Err("scope=window: point is outside the shared window".into()),
            None => Err("scope=window: the shared window is gone".into()),
        },
        "region" | "monitor" => match shared.fixed_scope_rect() {
            Some(r) if r.contains(x, y) => Ok(()),
            Some(_) => Err(format!("scope={}: point is outside the shared {}", scope, scope)),
            None => Err(format!("scope={}: no {} selected", scope, scope)),
        },
        _ => Ok(()),
    }
}

// ---------- アクションログ (コンソール) ----------

/// 時刻 (ローカル) つきでコンソールに 1 行出す。持ち主が自分の PC で
/// 「何をされたか」を後から追えるようにするための監査ログ (v0.2.1)。
/// HTTP の命令口は stdout ではないので println で問題ない
fn log_line(msg: &str) {
    println!("[{}] {}", win32::local_time_hms(), msg);
}

/// ログに残してからツールエラーを返す (call_tool の失敗経路用)
fn err_logged(tool: &str, msg: String) -> serde_json::Value {
    log_line(&format!("{} -> error: {}", tool, msg));
    tool_error(msg)
}

/// ログを 1 行に収めるため改行をエスケープする (type_text 用)
fn one_line(s: &str) -> String {
    s.replace('\r', "\\r").replace('\n', "\\n")
}

fn call_tool(shared: &Shared, name: &str, args: &serde_json::Value) -> serde_json::Value {
    if !shared.sharing.load(std::sync::atomic::Ordering::SeqCst) {
        return err_logged(name, "not sharing: start sharing from the TouchCursorMCP window first".into());
    }
    let scope = shared.scope.lock().unwrap().clone();
    let get_i = |key: &str| args.get(key).and_then(|v| v.as_i64()).map(|v| v as i32);
    match name {
        "screenshot" => {
            let (target_rect, label) = if scope == "window" {
                let hwnd = *shared.shared_hwnd.lock().unwrap();
                let Some(h) = hwnd else {
                    return err_logged(name, "scope=window: the shared window is gone".into());
                };
                if win32::is_iconic(h) {
                    return err_logged(name, "scope=window: the shared window is minimized".into());
                }
                match shared.shared_rect() {
                    Some(r) => (r, win32::window_title(h).unwrap_or_default()),
                    None => return err_logged(name, "scope=window: the shared window is gone".into()),
                }
            } else if scope == "region" || scope == "monitor" {
                // 矩形/モニタモード: 共有範囲は固定矩形そのもの
                // (矩形はドラッグ選択、モニタは開始時点のモニタ矩形)
                match shared.fixed_scope_rect() {
                    Some(r) => (r, scope.clone()),
                    None => {
                        return err_logged(
                            name,
                            format!("scope={}: no {} selected", scope, scope),
                        )
                    }
                }
            } else {
                let (sw, sh) = win32::screen_size();
                (Rect { left: 0, top: 0, right: sw, bottom: sh }, "screen".to_string())
            };
            match win32::capture_rect(target_rect) {
                Ok((rgb, w, h)) => {
                    let format = args.get("format").and_then(|v| v.as_str()).unwrap_or("jpeg");
                    match encode_capture(rgb, w, h, get_i("max_width").or(Some(1280)), format) {
                        Ok((bytes, mime, ow, oh)) => {
                            log_line(&format!("screenshot: \"{}\" {}x{}", label, w, h));
                            tool_image(
                                bytes,
                                &mime,
                                serde_json::json!({"width": ow, "height": oh, "screen_width": w, "screen_height": h}),
                            )
                        }
                        Err(e) => err_logged(name, e),
                    }
                }
                Err(e) => err_logged(name, e),
            }
        }
        "list_windows" => {
            let mut wins = win32::list_windows();
            if scope == "region" || scope == "monitor" {
                // 矩形/モニタモードは「面積の委譲」: 共有矩形と交差する
                // 窓だけを返す。矩形と無関係な窓の題名は渡さない
                // (窓モードのプライバシー方針は維持)
                match shared.fixed_scope_rect() {
                    Some(region) => wins.retain(|w| w.rect.intersect(&region).is_some()),
                    None => wins.clear(),
                }
            } else if scope == "window" {
                // 窓モードでは共有窓だけを返す。他の窓の題名は持ち主の
                // プライバシーなので、共有していない窓は操作側に渡さない
                let hwnd = *shared.shared_hwnd.lock().unwrap();
                wins.retain(|w| Some(w.hwnd) == hwnd);
            }
            log_line(&format!("list_windows: {} window(s)", wins.len()));
            let wins_json: Vec<serde_json::Value> = wins
                .iter()
                .map(|w| {
                    serde_json::json!({
                        "hwnd": w.hwnd, "title": w.title,
                        "left": w.rect.left, "top": w.rect.top,
                        "right": w.rect.right, "bottom": w.rect.bottom,
                        "minimized": w.minimized
                    })
                })
                .collect();
            tool_text(serde_json::json!({"windows": wins_json}).to_string())
        }
        "screenshot_window" => {
            let wins = win32::list_windows();
            let target = if let Some(hwnd) = args.get("hwnd").and_then(|v| v.as_i64()) {
                wins.iter().find(|w| w.hwnd == hwnd)
            } else if let Some(title) = args.get("title_contains").and_then(|v| v.as_str()) {
                wins.iter().find(|w| w.title.contains(title))
            } else {
                None
            };
            let Some(target) = target else {
                return err_logged(name, "window not found".into());
            };
            if scope == "window" && Some(target.hwnd) != *shared.shared_hwnd.lock().unwrap() {
                return err_logged(name, "scope=window: only the shared window can be captured".into());
            }
            if win32::is_iconic(target.hwnd) {
                return err_logged(
                    name,
                    format!("window is minimized: \"{}\" - restore it before capturing", target.title),
                );
            }
            // 矩形/モニタモードでは、窓と共有矩形の交差部分だけを撮る
            // (矩形の外は決して出さない)。まったく交差しなければ拒否
            let rect = if scope == "region" || scope == "monitor" {
                let region = shared.fixed_scope_rect();
                let Some(region) = region else {
                    return err_logged(
                        name,
                        format!("scope={}: no {} selected", scope, scope),
                    );
                };
                match target.rect.intersect(&region) {
                    Some(r) => r,
                    None => {
                        return err_logged(
                            name,
                            format!(
                                "scope={}: window is outside the shared {}: \"{}\"",
                                scope, scope, target.title
                            ),
                        )
                    }
                }
            } else {
                target.rect
            };
            match win32::capture_rect(rect) {
                Ok((rgb, w, h)) => {
                    let format = args.get("format").and_then(|v| v.as_str()).unwrap_or("jpeg");
                    match encode_capture(rgb, w, h, get_i("max_width"), format) {
                        Ok((bytes, mime, ow, oh)) => {
                            log_line(&format!("screenshot_window: \"{}\" {}x{}", target.title, w, h));
                            tool_image(
                                bytes,
                                &mime,
                                serde_json::json!({
                                    "hwnd": target.hwnd, "title": target.title,
                                    "left": rect.left, "top": rect.top,
                                    "width": ow, "height": oh,
                                    "window_width": w, "window_height": h
                                }),
                            )
                        }
                        Err(e) => err_logged(name, e),
                    }
                }
                Err(e) => err_logged(name, e),
            }
        }
        "click" => {
            let (Some(x), Some(y)) = (get_i("x"), get_i("y")) else {
                return err_logged(name, "x and y are required".into());
            };
            if let Err(e) = check_point_scope(shared, x, y) {
                return err_logged(name, e);
            }
            let button = args.get("button").and_then(|v| v.as_str()).unwrap_or("left");
            let double = args.get("double").and_then(|v| v.as_bool()).unwrap_or(false);
            win32::click(x, y, button, double);
            log_line(&format!("click: ({}, {}) {}{}", x, y, button, if double { " double" } else { "" }));
            tool_text("clicked".into())
        }
        "mouse_move" => {
            let (Some(x), Some(y)) = (get_i("x"), get_i("y")) else {
                return err_logged(name, "x and y are required".into());
            };
            if let Err(e) = check_point_scope(shared, x, y) {
                return err_logged(name, e);
            }
            win32::mouse_move(x, y);
            log_line(&format!("mouse_move: ({}, {})", x, y));
            tool_text("moved".into())
        }
        "scroll" => {
            let (Some(x), Some(y)) = (get_i("x"), get_i("y")) else {
                return err_logged(name, "x and y are required".into());
            };
            if let Err(e) = check_point_scope(shared, x, y) {
                return err_logged(name, e);
            }
            let notches = get_i("notches").unwrap_or(-3);
            win32::scroll(x, y, notches);
            log_line(&format!("scroll: ({}, {}) notches={}", x, y, notches));
            tool_text("scrolled".into())
        }
        "type_text" => {
            let Some(text) = args.get("text").and_then(|v| v.as_str()) else {
                return err_logged(name, "text is required".into());
            };
            win32::type_text(text);
            // 内容は全文出す (持ち主の決定: 監査のため一旦全部出す)
            log_line(&format!("type_text: \"{}\"", one_line(text)));
            tool_text("typed".into())
        }
        "key" => {
            let Some(keys) = args.get("keys").and_then(|v| v.as_str()) else {
                return err_logged(name, "keys is required".into());
            };
            match win32::key_combo(keys) {
                Ok(()) => {
                    log_line(&format!("key: {}", keys));
                    tool_text("key sent".into())
                }
                Err(e) => err_logged(name, e),
            }
        }
        _ => err_logged(name, format!("unknown tool: {}", name)),
    }
}

fn tools_list() -> serde_json::Value {
    let s = |props: serde_json::Value, req: serde_json::Value| {
        serde_json::json!({"type": "object", "properties": props, "required": req})
    };
    serde_json::json!({
        "tools": [
            {"name": "screenshot", "description": "Capture the whole screen (scaled). Returns an image.",
             "inputSchema": s(serde_json::json!({"max_width": {"type": "integer"}, "format": {"type": "string", "enum": ["jpeg", "png"]}}), serde_json::json!([]))},
            {"name": "list_windows", "description": "List visible top-level windows with titles and rectangles.",
             "inputSchema": s(serde_json::json!({}), serde_json::json!([]))},
            {"name": "screenshot_window", "description": "Capture one window by hwnd or title_contains. Returns an image.",
             "inputSchema": s(serde_json::json!({"hwnd": {"type": "integer"}, "title_contains": {"type": "string"}, "max_width": {"type": "integer"}, "format": {"type": "string", "enum": ["jpeg", "png"]}}), serde_json::json!([]))},
            {"name": "click", "description": "Click at screen coordinates.",
             "inputSchema": s(serde_json::json!({"x": {"type": "integer"}, "y": {"type": "integer"}, "button": {"type": "string", "enum": ["left", "right", "middle"]}, "double": {"type": "boolean"}}), serde_json::json!(["x", "y"]))},
            {"name": "mouse_move", "description": "Move the cursor to screen coordinates.",
             "inputSchema": s(serde_json::json!({"x": {"type": "integer"}, "y": {"type": "integer"}}), serde_json::json!(["x", "y"]))},
            {"name": "scroll", "description": "Scroll the wheel at screen coordinates (notches, negative = down).",
             "inputSchema": s(serde_json::json!({"x": {"type": "integer"}, "y": {"type": "integer"}, "notches": {"type": "integer"}}), serde_json::json!(["x", "y"]))},
            {"name": "type_text", "description": "Type a Unicode string.",
             "inputSchema": s(serde_json::json!({"text": {"type": "string"}}), serde_json::json!(["text"]))},
            {"name": "key", "description": "Press a key or combo like \"ctrl+l\", \"enter\", \"alt+tab\".",
             "inputSchema": s(serde_json::json!({"keys": {"type": "string"}}), serde_json::json!(["keys"]))}
        ]
    })
}

// ---------- ペアリング (初回の鍵登録, Bluetooth 式) ----------

fn rpc_result(id: serde_json::Value, result: serde_json::Value) -> serde_json::Value {
    serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn rpc_error(id: serde_json::Value, code: i64, message: &str) -> serde_json::Value {
    serde_json::json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// ペアリングを受け付けられる状態か:
/// (a) 鍵がまだ 1 つも登録されていない、または
/// (b) 持ち主がピッカー窓から受付を有効化 (120 秒) している
fn pairing_available(shared: &Shared) -> bool {
    if shared.keys.lock().unwrap().is_empty() {
        return true;
    }
    shared
        .pairing_armed_until
        .lock()
        .unwrap()
        .map(|t| std::time::Instant::now() < t)
        .unwrap_or(false)
}

fn pair_request_rpc(shared: &Shared, req: &serde_json::Value) -> serde_json::Value {
    let id = req.get("id").cloned().unwrap_or(serde_json::Value::Null);
    let params = req.get("params").cloned().unwrap_or(serde_json::json!({}));
    if !pairing_available(shared) {
        return rpc_error(id, -32000, "pairing is not available: register a key first, or arm pairing from the TouchCursorMCP window");
    }
    let name: String = params
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .chars()
        .take(64)
        .collect();
    let pub_text = params.get("public_key").and_then(|v| v.as_str()).unwrap_or("");
    let Some(key) = auth::parse_one_key(pub_text) else {
        return rpc_error(id, -32602, "invalid public_key");
    };
    let nonce_text = params.get("nonce").and_then(|v| v.as_str()).unwrap_or("");
    let Ok(nonce_raw) = STANDARD.decode(nonce_text) else {
        return rpc_error(id, -32602, "invalid nonce (base64 expected)");
    };
    let Ok(client_nonce): Result<[u8; 16], _> = nonce_raw.try_into() else {
        return rpc_error(id, -32602, "nonce must be 16 bytes");
    };
    // サーバ nonce と pairing_id は OS の乱数から (getrandom は Windows では
    // BCryptGenRandom が裏側)
    let mut server_nonce = [0u8; 16];
    let mut id_bytes = [0u8; 16];
    if getrandom::fill(&mut server_nonce).is_err() || getrandom::fill(&mut id_bytes).is_err() {
        return rpc_error(id, -32000, "random source unavailable");
    }
    let pairing_id: String = id_bytes.iter().map(|b| format!("{:02x}", b)).collect();
    let code = auth::pairing_code(&key.to_bytes(), &client_nonce, &server_nonce);
    {
        let mut g = shared.pairing.lock().unwrap();
        if let Some(p) = g.as_ref() {
            if p.status == PairStatus::Pending && std::time::Instant::now() <= p.expires_at {
                return rpc_error(id, -32001, "pairing already in progress");
            }
        }
        // 終わった記録はここで掃除して新しい要求に置き換える
        *g = Some(Pairing {
            id: pairing_id.clone(),
            name: name.clone(),
            key,
            code: code.clone(),
            server_nonce,
            expires_at: std::time::Instant::now() + std::time::Duration::from_secs(120),
            status: PairStatus::Pending,
            finished_at: None,
        });
    }
    log_line(&format!("pairing request from \"{}\"", name));
    // ダイアログ表示は GUI スレッドへ依頼する (HTTP はブロックしない)
    gui::notify_pairing();
    rpc_result(
        id,
        serde_json::json!({
            "pairing_id": pairing_id,
            "server_nonce": STANDARD.encode(server_nonce),
            "code": code,
            "expires_in": 120
        }),
    )
}

fn pair_status_rpc(shared: &Shared, req: &serde_json::Value) -> serde_json::Value {
    let id = req.get("id").cloned().unwrap_or(serde_json::Value::Null);
    let params = req.get("params").cloned().unwrap_or(serde_json::json!({}));
    let want = params.get("pairing_id").and_then(|v| v.as_str()).unwrap_or("");
    let mut g = shared.pairing.lock().unwrap();
    // 終了から時間が経った記録は掃除する
    if let Some(p) = g.as_ref() {
        if let Some(fin) = p.finished_at {
            if fin.elapsed() > std::time::Duration::from_secs(300) {
                *g = None;
            }
        }
    }
    let Some(p) = g.as_mut() else {
        return rpc_error(id, -32602, "unknown pairing_id");
    };
    if p.id != want {
        return rpc_error(id, -32602, "unknown pairing_id");
    }
    if p.status == PairStatus::Pending && std::time::Instant::now() > p.expires_at {
        p.status = PairStatus::Expired;
        p.finished_at = Some(std::time::Instant::now());
        log_line("pairing expired (no response within 120s)");
    }
    let status = match p.status {
        PairStatus::Pending => "pending",
        PairStatus::Approved => "approved",
        PairStatus::Denied => "denied",
        PairStatus::Expired => "expired",
    };
    rpc_result(id, serde_json::json!({"status": status}))
}

// ---------- HTTP / JSON-RPC ----------

fn handle_rpc(shared: &Shared, req: &serde_json::Value) -> Option<serde_json::Value> {
    let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let id = req.get("id").cloned().unwrap_or(serde_json::Value::Null);
    if method.starts_with("notifications/") {
        return None; // 通知には返事しない
    }
    let result = match method {
        "initialize" => serde_json::json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "TouchCursorMCP", "version": env!("CARGO_PKG_VERSION")}
        }),
        "ping" => serde_json::json!({}),
        "tools/list" => tools_list(),
        "tools/call" => {
            let params = req.get("params").cloned().unwrap_or(serde_json::json!({}));
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(serde_json::json!({}));
            call_tool(shared, name, &args)
        }
        _ => {
            return Some(serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "error": {"code": -32601, "message": format!("method not found: {}", method)}
            }));
        }
    };
    Some(serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

fn respond(stream: &mut TcpStream, status: &str, body: &[u8], content_type: &str) {
    let head = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        status,
        content_type,
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn handle_conn(shared: Arc<Shared>, mut stream: TcpStream) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() {
        return;
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("").to_string();
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => return,
            Ok(_) => {
                let t = line.trim();
                if t.is_empty() {
                    break;
                }
                if let Some((k, v)) = t.split_once(':') {
                    let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().to_string());
                    if k == "content-length" {
                        content_length = v.parse().unwrap_or(0);
                    }
                    headers.push((k, v));
                }
            }
            Err(_) => return,
        }
    }
    let mut body = vec![0u8; content_length];
    if content_length > 0 && reader.read_exact(&mut body).is_err() {
        return;
    }
    let header = |name: &str| {
        headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };

    if method == "GET" && path == "/health" {
        respond(&mut stream, "200 OK", b"{\"ok\":true}", "application/json");
        return;
    }
    if !(method == "POST" && path == "/mcp") {
        respond(&mut stream, "404 Not Found", b"not found", "text/plain");
        return;
    }
    let Ok(req) = serde_json::from_slice::<serde_json::Value>(&body) else {
        respond(&mut stream, "400 Bad Request", b"bad json", "text/plain");
        return;
    };
    // ペアリングだけは認証なしで受ける (鍵登録そのものが目的なので)。
    // それ以外のメソッドは従来どおり署名必須
    let rpc_method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
    if rpc_method == "pair_request" || rpc_method == "pair_status" {
        let res = if rpc_method == "pair_request" {
            pair_request_rpc(&shared, &req)
        } else {
            pair_status_rpc(&shared, &req)
        };
        let bytes = serde_json::to_vec(&res).unwrap_or_default();
        respond(&mut stream, "200 OK", &bytes, "application/json");
        return;
    }
    // 認証
    let keys = shared.keys.lock().unwrap().clone();
    if keys.is_empty() {
        respond(&mut stream, "503 Service Unavailable", b"no authorized keys configured", "text/plain");
        return;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let ts: i64 = header("x-timestamp").parse().unwrap_or(0);
    let verified = auth::verify(
        &keys,
        &header("x-key-id"),
        &header("x-signature"),
        ts,
        &method,
        &path,
        &body,
        now,
    );
    if !verified {
        // 認証失敗は監査ログに残す (未知の鍵か、署名/時刻の不一致か)
        let presented: Option<[u8; 32]> = STANDARD
            .decode(header("x-key-id").trim())
            .ok()
            .and_then(|raw| raw.try_into().ok());
        let known = presented
            .map(|b| keys.iter().any(|k| k.to_bytes() == b))
            .unwrap_or(false);
        let why = if known {
            "signature mismatch or stale timestamp"
        } else {
            "unknown key"
        };
        let kid_prefix: String = header("x-key-id").chars().take(8).collect();
        log_line(&format!("auth failed: {} (key-id {}...)", why, kid_prefix));
        respond(&mut stream, "401 Unauthorized", b"unauthorized", "text/plain");
        return;
    }
    match handle_rpc(&shared, &req) {
        Some(res) => {
            let bytes = serde_json::to_vec(&res).unwrap_or_default();
            respond(&mut stream, "200 OK", &bytes, "application/json");
        }
        None => {
            respond(&mut stream, "202 Accepted", b"", "text/plain");
        }
    }
}

fn run_server(shared: Arc<Shared>) {
    let addr = format!("{}:{}", shared.bind, shared.port);
    let listener = TcpListener::bind(&addr).expect("bind failed");
    println!("[TouchCursorMCP] listening on {}", addr);
    for stream in listener.incoming() {
        match stream {
            Ok(s) => {
                let shared = Arc::clone(&shared);
                std::thread::spawn(move || handle_conn(shared, s));
            }
            Err(_) => continue,
        }
    }
}

fn main() {
    // 窓を作る前に DPI 対応を宣言する (Per-Monitor V2)。スケーリング
    // 環境で座標が仮想化され、キャプチャ矩形が実画面とずれるのを防ぐ
    win32::enable_dpi_awareness();
    // ini が無ければ load_config が既定を書く (ブリッジ自身の記録)。
    // 初回でもそのまま起動し、鍵は窓でのペアリング承認で登録する
    let loaded = load_config();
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
    let key_count = loaded.keys.len();
    println!(
        "[TouchCursorMCP] v{} ({} authorized key(s))",
        env!("CARGO_PKG_VERSION"),
        key_count
    );
    if key_count == 0 {
        println!("[TouchCursorMCP] no authorized keys yet - pairing is open: connect a client and approve it in this window.");
    }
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
    });
    {
        let s = Arc::clone(&shared);
        std::thread::spawn(move || run_server(s));
    }
    gui::run(Arc::clone(&shared));
}

// ---------- 共有ピッカー窓 ----------

mod gui {
    use super::{log_line, persist_keys, win32, PairStatus, Shared};
    use std::ffi::c_void;
    use std::sync::{Arc, Mutex};

    type Hwnd = isize;
    const WM_DESTROY: u32 = 0x0002;
    const WM_CLOSE: u32 = 0x0010;
    const WM_COMMAND: u32 = 0x0111;
    const WM_TIMER: u32 = 0x0113;
    const WM_SETFONT: u32 = 0x0030;
    /// サーバスレッド → 窓への「ペアリング要求が来た」通知 (WM_APP + 10)
    const WM_APP_PAIRING: u32 = 0x8000 + 10;
    /// 矩形選択オーバーレイ → ピッカーへの「選択が終わった」通知 (WM_APP + 11)
    const WM_APP_REGION: u32 = 0x8000 + 11;
    const WM_PAINT: u32 = 0x000F;
    const WM_KEYDOWN: u32 = 0x0100;
    const WM_MOUSEMOVE: u32 = 0x0200;
    const WM_LBUTTONDOWN: u32 = 0x0201;
    const WM_LBUTTONUP: u32 = 0x0202;
    const WM_RBUTTONDOWN: u32 = 0x0204;
    const LB_ADDSTRING: usize = 0x0180;
    const LB_GETCURSEL: usize = 0x0188;
    const LB_SETCURSEL: usize = 0x0186;
    const LB_RESETCONTENT: usize = 0x0184;
    const BM_GETCHECK: usize = 0x00F0;
    const BM_SETCHECK: usize = 0x00F1;

    const ID_RADIO_SCREEN: i32 = 201;
    const ID_RADIO_WINDOW: i32 = 202;
    const ID_LIST: i32 = 203;
    const ID_START: i32 = 204;
    const ID_STOP: i32 = 205;
    const ID_STATUS: i32 = 206;
    const ID_PAIR: i32 = 207;
    const ID_RADIO_REGION: i32 = 208;
    const ID_REGION_SELECT: i32 = 209;
    const ID_REGION_LABEL: i32 = 210;
    const ID_RADIO_MONITOR: i32 = 211;
    const ID_MONITOR_LIST: i32 = 212;
    const ID_PAIR_OK: i32 = 301;
    const ID_PAIR_NO: i32 = 302;

    #[repr(C)]
    struct WndClassW {
        style: u32,
        wnd_proc: usize,
        cls_extra: i32,
        wnd_extra: i32,
        instance: isize,
        icon: isize,
        cursor: isize,
        background: isize,
        menu_name: *const u16,
        class_name: *const u16,
    }

    #[repr(C)]
    #[derive(Default)]
    struct Msg {
        hwnd: Hwnd,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt_x: i32,
        pt_y: i32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct PaintStruct {
        hdc: isize,
        erase: i32,
        rc_left: i32,
        rc_top: i32,
        rc_right: i32,
        rc_bottom: i32,
        restore: i32,
        inc_update: i32,
        reserved: [u8; 32],
    }

    #[link(name = "user32")]
    #[link(name = "gdi32")]
    #[link(name = "kernel32")]
    extern "system" {
        fn RegisterClassW(cls: *const WndClassW) -> u16;
        fn CreateWindowExW(ex: u32, class: *const u16, name: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: Hwnd, menu: isize, inst: isize, param: *mut c_void) -> Hwnd;
        fn DefWindowProcW(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize;
        fn GetMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32) -> i32;
        fn TranslateMessage(msg: *const Msg) -> i32;
        fn DispatchMessageW(msg: *const Msg) -> isize;
        fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
        fn UpdateWindow(hwnd: Hwnd) -> i32;
        fn SendMessageW(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize;
        fn SetWindowTextW(hwnd: Hwnd, text: *const u16) -> i32;
        fn GetDlgItem(hwnd: Hwnd, id: i32) -> Hwnd;
        fn EnableWindow(hwnd: Hwnd, enable: i32) -> i32;
        fn PostQuitMessage(code: i32);
        fn DestroyWindow(hwnd: Hwnd) -> i32;
        fn PostMessageW(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> i32;
        fn SetTimer(hwnd: Hwnd, id: usize, elapse: u32, proc_: usize) -> usize;
        fn SetWindowPos(hwnd: Hwnd, after: Hwnd, x: i32, y: i32, w: i32, h: i32, flags: u32) -> i32;
        fn SetLayeredWindowAttributes(hwnd: Hwnd, key: u32, alpha: u8, flags: u32) -> i32;
        fn SetForegroundWindow(hwnd: Hwnd) -> i32;
        fn SetFocus(hwnd: Hwnd) -> Hwnd;
        fn SetCapture(hwnd: Hwnd) -> Hwnd;
        fn ReleaseCapture() -> i32;
        fn InvalidateRect(hwnd: Hwnd, rect: *const win32::Rect, erase: i32) -> i32;
        fn GetClientRect(hwnd: Hwnd, rect: *mut win32::Rect) -> i32;
        fn BeginPaint(hwnd: Hwnd, ps: *mut PaintStruct) -> isize;
        fn EndPaint(hwnd: Hwnd, ps: *const PaintStruct) -> i32;
        fn FillRect(hdc: isize, rect: *const win32::Rect, brush: isize) -> i32;
        fn SelectObject(hdc: isize, obj: isize) -> isize;
        fn SetBkMode(hdc: isize, mode: i32) -> i32;
        fn SetTextColor(hdc: isize, color: u32) -> u32;
        fn DrawTextW(hdc: isize, text: *const u16, count: i32, rect: *mut win32::Rect, format: u32) -> i32;
        fn SetWindowRgn(hwnd: Hwnd, rgn: isize, redraw: i32) -> i32;
        fn CreateRectRgn(x1: i32, y1: i32, x2: i32, y2: i32) -> isize;
        fn CombineRgn(dst: isize, src1: isize, src2: isize, mode: i32) -> i32;
        fn CreateSolidBrush(color: u32) -> isize;
        fn DeleteObject(obj: isize) -> i32;
        fn GetDpiForSystem() -> u32;
        fn GetModuleHandleW(name: *const u16) -> isize;
        fn CreateFontW(h: i32, w: i32, esc: i32, ori: i32, weight: i32, italic: u32, underline: u32, strike: u32, charset: u32, out: u32, clip: u32, quality: u32, pitch: u32, face: *const u16) -> isize;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    static SHARED: Mutex<Option<Arc<Shared>>> = Mutex::new(None);
    static FONT: Mutex<isize> = Mutex::new(0);
    static BIG_FONT: Mutex<isize> = Mutex::new(0);
    static MAIN_HWND: Mutex<Hwnd> = Mutex::new(0);
    static FRAME_HWND: Mutex<Hwnd> = Mutex::new(0);
    /// 共有範囲を示す赤枠の太さ (物理ピクセル)
    const FRAME_THICK: i32 = 4;
    static DIALOG_HWND: Mutex<Hwnd> = Mutex::new(0);
    /// ダイアログが表示しているペアリングの id (別の要求に化けたら閉じる)
    static DIALOG_PAIRING_ID: Mutex<String> = Mutex::new(String::new());
    static REGION_HWND: Mutex<Hwnd> = Mutex::new(0);
    /// 矩形選択オーバーレイの左上 = 仮想画面の原点 (クライアント座標を
    /// スクリーン座標へ直すために使う)
    static REGION_ORIGIN: Mutex<(i32, i32)> = Mutex::new((0, 0));
    /// ドラッグ中かどうかと、開始点/現在点 (スクリーン座標)
    static DRAG_ON: Mutex<bool> = Mutex::new(false);
    static DRAG_START: Mutex<(i32, i32)> = Mutex::new((0, 0));
    static DRAG_CUR: Mutex<(i32, i32)> = Mutex::new((0, 0));

    /// サーバスレッドから: ペアリング要求が来たことを窓に知らせる。
    /// ダイアログ自体は GUI スレッド (wnd_proc) が作る
    pub fn notify_pairing() {
        let h = *MAIN_HWND.lock().unwrap();
        if h != 0 {
            unsafe {
                PostMessageW(h, WM_APP_PAIRING, 0, 0);
            }
        }
    }

    fn shared() -> Arc<Shared> {
        SHARED.lock().unwrap().as_ref().unwrap().clone()
    }

    fn scale() -> f32 {
        unsafe { GetDpiForSystem() as f32 / 96.0 }
    }

    fn px(v: i32) -> i32 {
        (v as f32 * scale()).round() as i32
    }

    unsafe fn child(parent: Hwnd, class: &str, text: &str, style: u32, x: i32, y: i32, w: i32, h: i32, id: i32) -> Hwnd {
        let hwnd = CreateWindowExW(
            0,
            wide(class).as_ptr(),
            wide(text).as_ptr(),
            0x40000000 | 0x10000000 | style, // WS_CHILD | WS_VISIBLE
            px(x),
            px(y),
            px(w),
            px(h),
            parent,
            id as isize,
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null_mut(),
        );
        if hwnd != 0 {
            SendMessageW(hwnd, WM_SETFONT, *FONT.lock().unwrap() as usize, 1);
        }
        hwnd
    }

    unsafe fn set_status(hwnd: Hwnd, text: &str) {
        SetWindowTextW(GetDlgItem(hwnd, ID_STATUS), wide(text).as_ptr());
    }

    unsafe fn refresh_window_list(hwnd: Hwnd) {
        let list = GetDlgItem(hwnd, ID_LIST);
        SendMessageW(list, LB_RESETCONTENT as u32, 0, 0);
        let wins = win32::list_windows();
        let mut hwnds = Vec::new();
        for w in &wins {
            // 最小化窓は矩形が画面外ダミーで撮ると真っ黒になるので、
            // 持ち主が選ぶ前に分かるよう印を付ける
            let label = if w.minimized {
                format!("{}（最小化）", w.title)
            } else {
                w.title.clone()
            };
            SendMessageW(list, LB_ADDSTRING as u32, 0, wide(&label).as_ptr() as isize);
            hwnds.push(w.hwnd);
        }
        *shared().picker_windows.lock().unwrap() = hwnds;
    }

    /// モニタリストを最新の列挙で作り直す。ラベルは
    /// 「モニタ 1 (1920x1080)（プライマリ）」の形。選択が無ければ
    /// プライマリを初期選択にする
    unsafe fn refresh_monitor_list(hwnd: Hwnd) {
        let list = GetDlgItem(hwnd, ID_MONITOR_LIST);
        SendMessageW(list, LB_RESETCONTENT as u32, 0, 0);
        let monitors = win32::list_monitors();
        let mut entries = Vec::new();
        let mut primary_sel = 0usize;
        for (i, m) in monitors.iter().enumerate() {
            let label = format!(
                "モニタ {} ({}x{}){}",
                m.index,
                m.rect.width(),
                m.rect.height(),
                if m.primary { "（プライマリ）" } else { "" }
            );
            SendMessageW(list, LB_ADDSTRING as u32, 0, wide(&label).as_ptr() as isize);
            if m.primary {
                primary_sel = i;
            }
            entries.push((m.index, m.rect));
        }
        *shared().picker_monitors.lock().unwrap() = entries;
        if !monitors.is_empty() {
            SendMessageW(list, LB_SETCURSEL as u32, primary_sel, 0);
        }
    }

    unsafe fn set_sharing_ui(hwnd: Hwnd, on: bool) {
        for id in [ID_RADIO_SCREEN, ID_RADIO_WINDOW, ID_RADIO_REGION, ID_RADIO_MONITOR, ID_LIST, ID_MONITOR_LIST, ID_REGION_SELECT, ID_START] {
            EnableWindow(GetDlgItem(hwnd, id), if on { 0 } else { 1 });
        }
        EnableWindow(GetDlgItem(hwnd, ID_STOP), if on { 1 } else { 0 });
    }

    // ---------- 共有範囲の赤枠オーバーレイ ----------

    unsafe extern "system" fn frame_proc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize {
        // 塗りはクラスブラシ (赤) が担う。中身はリージョンで枠だけに
        // 抜いてあるので、DefWindowProc の背景消去だけで枠が描かれる
        DefWindowProcW(hwnd, msg, w, l)
    }

    /// 赤枠を現在の共有状態に合わせる (250ms タイマから定期的に呼ばれる)。
    /// 共有窓の移動・リサイズに追随し、共有していないときと共有窓が
    /// 最小化されているときは隠す (最小化中はそもそも何も撮れない)
    unsafe fn update_frame() {
        let fh = *FRAME_HWND.lock().unwrap();
        if fh == 0 {
            return;
        }
        let s = shared();
        let scope_now = s.scope.lock().unwrap().clone();
        let target: Option<win32::Rect> = if !s.sharing.load(std::sync::atomic::Ordering::Relaxed) {
            None
        } else if scope_now == "window" {
            match *s.shared_hwnd.lock().unwrap() {
                Some(h) if !win32::is_iconic(h) => win32::window_rect(h),
                _ => None,
            }
        } else if scope_now == "region" || scope_now == "monitor" {
            // 矩形/モニタモード: 枠は固定矩形そのもの (追随は不要だが、
            // 同じタイマ基盤に載せて表示だけ合わせる)
            s.fixed_scope_rect()
        } else {
            let (sw, sh) = win32::screen_size();
            Some(win32::Rect { left: 0, top: 0, right: sw, bottom: sh })
        };
        match target {
            None => {
                ShowWindow(fh, 0); // SW_HIDE
            }
            Some(r) => {
                let (w, h) = (r.width(), r.height());
                if w > 0 && h > 0 {
                    // 窓のリージョンを「外枠 − 内側」にして中身を抜く。
                    // リージョンの所有権は SetWindowRgn に移る
                    let outer = CreateRectRgn(0, 0, w, h);
                    if w > FRAME_THICK * 2 && h > FRAME_THICK * 2 {
                        let inner = CreateRectRgn(FRAME_THICK, FRAME_THICK, w - FRAME_THICK, h - FRAME_THICK);
                        CombineRgn(outer, outer, inner, 3); // RGN_DIFF
                        DeleteObject(inner);
                    }
                    SetWindowRgn(fh, outer, 1);
                    // HWND_TOPMOST = -1 / SWP_NOACTIVATE | SWP_SHOWWINDOW
                    SetWindowPos(fh, -1, r.left, r.top, w, h, 0x0010 | 0x0040);
                }
            }
        }
    }

    // ---------- 矩形選択オーバーレイ (自由（矩形）モード) ----------

    /// マウスメッセージの lparam からクライアント座標を取り出す
    fn mouse_client(l: isize) -> (i32, i32) {
        let x = (l & 0xFFFF) as i16 as i32;
        let y = ((l >> 16) & 0xFFFF) as i16 as i32;
        (x, y)
    }

    /// ドラッグ中の 2 点 (スクリーン座標) から正規化した矩形を作る
    fn drag_rect() -> win32::Rect {
        let (sx, sy) = *DRAG_START.lock().unwrap();
        let (cx, cy) = *DRAG_CUR.lock().unwrap();
        win32::Rect {
            left: sx.min(cx),
            top: sy.min(cy),
            right: sx.max(cx),
            bottom: sy.max(cy),
        }
    }

    unsafe fn paint_region_overlay(hwnd: Hwnd) {
        let mut ps = PaintStruct::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        if hdc == 0 {
            return;
        }
        let mut client = win32::Rect::default();
        GetClientRect(hwnd, &mut client);
        // 全面を暗く塗る (窓自体が半透明なので画面は透けて見える)
        let bg = CreateSolidBrush(0x00202020);
        FillRect(hdc, &client, bg);
        DeleteObject(bg);
        if *DRAG_ON.lock().unwrap() {
            let (ox, oy) = *REGION_ORIGIN.lock().unwrap();
            let r = drag_rect();
            let local = win32::Rect {
                left: r.left - ox,
                top: r.top - oy,
                right: r.right - ox,
                bottom: r.bottom - oy,
            };
            // 選択範囲は少し明るく塗り、赤枠で囲む
            let fill = CreateSolidBrush(0x00404040);
            FillRect(hdc, &local, fill);
            DeleteObject(fill);
            let red = CreateSolidBrush(0x000000FF);
            let t = 3;
            let edges = [
                win32::Rect { left: local.left, top: local.top, right: local.right, bottom: local.top + t },
                win32::Rect { left: local.left, top: local.bottom - t, right: local.right, bottom: local.bottom },
                win32::Rect { left: local.left, top: local.top, right: local.left + t, bottom: local.bottom },
                win32::Rect { left: local.right - t, top: local.top, right: local.right, bottom: local.bottom },
            ];
            for e in &edges {
                FillRect(hdc, e, red);
            }
            DeleteObject(red);
            // サイズ表示 (ドラッグ中の目安)
            let font = *FONT.lock().unwrap();
            let old_font = if font != 0 { SelectObject(hdc, font) } else { 0 };
            SetBkMode(hdc, 1); // TRANSPARENT
            SetTextColor(hdc, 0x00FFFFFF);
            let text = format!("{}x{}", r.width(), r.height());
            let mut tr = win32::Rect {
                left: local.left + 8,
                top: local.top + 6,
                right: local.left + 308,
                bottom: local.top + 34,
            };
            let wtext = wide(&text);
            DrawTextW(hdc, wtext.as_ptr(), -1, &mut tr, 0);
            if old_font != 0 {
                SelectObject(hdc, old_font);
            }
        }
        EndPaint(hwnd, &ps);
    }

    unsafe extern "system" fn region_proc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize {
        match msg {
            WM_PAINT => {
                paint_region_overlay(hwnd);
                0
            }
            WM_LBUTTONDOWN => {
                let (ox, oy) = *REGION_ORIGIN.lock().unwrap();
                let (x, y) = mouse_client(l);
                let pt = (x + ox, y + oy);
                *DRAG_START.lock().unwrap() = pt;
                *DRAG_CUR.lock().unwrap() = pt;
                *DRAG_ON.lock().unwrap() = true;
                SetCapture(hwnd);
                InvalidateRect(hwnd, std::ptr::null(), 1);
                0
            }
            WM_MOUSEMOVE => {
                if *DRAG_ON.lock().unwrap() {
                    let (ox, oy) = *REGION_ORIGIN.lock().unwrap();
                    let (x, y) = mouse_client(l);
                    *DRAG_CUR.lock().unwrap() = (x + ox, y + oy);
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
                0
            }
            WM_LBUTTONUP => {
                if *DRAG_ON.lock().unwrap() {
                    *DRAG_ON.lock().unwrap() = false;
                    ReleaseCapture();
                    let r = drag_rect();
                    // あまりに小さい矩形は誤操作として扱い、前の選択を残す
                    if r.width() >= 8 && r.height() >= 8 {
                        *shared().shared_region.lock().unwrap() = Some(r);
                    }
                }
                DestroyWindow(hwnd);
                let main = *MAIN_HWND.lock().unwrap();
                if main != 0 {
                    PostMessageW(main, WM_APP_REGION, 0, 0);
                }
                0
            }
            WM_RBUTTONDOWN => {
                // 右クリックはキャンセル (選択は変えない)
                *DRAG_ON.lock().unwrap() = false;
                DestroyWindow(hwnd);
                0
            }
            WM_KEYDOWN => {
                if w == 0x1B {
                    // Esc はキャンセル (選択は変えない)
                    *DRAG_ON.lock().unwrap() = false;
                    DestroyWindow(hwnd);
                }
                0
            }
            WM_DESTROY => {
                *REGION_HWND.lock().unwrap() = 0;
                0
            }
            _ => DefWindowProcW(hwnd, msg, w, l),
        }
    }

    /// 矩形選択オーバーレイを仮想画面全体に出す。自プロセス＋
    /// ツールウィンドウなので窓列挙 (自窓除外) には混ざらない
    unsafe fn begin_region_select() {
        if *REGION_HWND.lock().unwrap() != 0 {
            return;
        }
        let v = win32::virtual_screen_rect();
        if v.width() <= 0 || v.height() <= 0 {
            return;
        }
        *REGION_ORIGIN.lock().unwrap() = (v.left, v.top);
        *DRAG_ON.lock().unwrap() = false;
        let hwnd = CreateWindowExW(
            0x00000008 | 0x00080000 | 0x00000080, // WS_EX_TOPMOST | LAYERED | TOOLWINDOW
            wide("TouchCursorMCPRegion").as_ptr(),
            wide("").as_ptr(),
            0x80000000, // WS_POPUP
            v.left,
            v.top,
            v.width(),
            v.height(),
            0,
            0,
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null_mut(),
        );
        if hwnd == 0 {
            return;
        }
        *REGION_HWND.lock().unwrap() = hwnd;
        SetLayeredWindowAttributes(hwnd, 0, 110, 0x00000002); // LWA_ALPHA
        ShowWindow(hwnd, 5);
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
        UpdateWindow(hwnd);
    }

    // ---------- ペアリング ----------

    /// 「ペアリングを受け付ける」ボタンの表示を現在の状態に合わせる
    unsafe fn refresh_pair_button(hwnd: Hwnd) {
        let s = shared();
        let btn = GetDlgItem(hwnd, ID_PAIR);
        if btn == 0 {
            return;
        }
        if s.keys.lock().unwrap().is_empty() {
            // 鍵が無ければ常に受付中 (ボタンは不要)
            SetWindowTextW(btn, wide("ペアリング受付中（鍵は未登録）").as_ptr());
            EnableWindow(btn, 0);
            return;
        }
        let remaining = s
            .pairing_armed_until
            .lock()
            .unwrap()
            .and_then(|t| t.checked_duration_since(std::time::Instant::now()));
        match remaining {
            Some(d) if !d.is_zero() => {
                SetWindowTextW(btn, wide(&format!("ペアリング受付中（あと {} 秒）", d.as_secs() + 1)).as_ptr());
                EnableWindow(btn, 0);
            }
            _ => {
                SetWindowTextW(btn, wide("ペアリングを受け付ける").as_ptr());
                EnableWindow(btn, 1);
            }
        }
    }

    /// 承認: クライアントの鍵を登録し、ini に書き戻して受付を閉じる
    fn approve_pairing() {
        let s = shared();
        let key = {
            let mut g = s.pairing.lock().unwrap();
            match g.as_mut() {
                Some(p) if p.status == PairStatus::Pending && std::time::Instant::now() <= p.expires_at => {
                    p.status = PairStatus::Approved;
                    p.finished_at = Some(std::time::Instant::now());
                    Some(p.key)
                }
                _ => None,
            }
        };
        if let Some(key) = key {
            let mut keys = s.keys.lock().unwrap();
            if !keys.iter().any(|k| k.to_bytes() == key.to_bytes()) {
                keys.push(key);
            }
            persist_keys(&keys);
            *s.pairing_armed_until.lock().unwrap() = None;
            log_line(&format!("pairing approved - key registered ({} key(s) total)", keys.len()));
        }
    }

    /// 拒否・期限切れなど、承認以外の終わり方を記録する
    fn finish_pairing(status: PairStatus) {
        let s = shared();
        let mut g = s.pairing.lock().unwrap();
        if let Some(p) = g.as_mut() {
            if p.status == PairStatus::Pending {
                p.status = status;
                p.finished_at = Some(std::time::Instant::now());
                if status == PairStatus::Denied {
                    log_line("pairing denied");
                }
            }
        }
    }

    unsafe fn show_pair_dialog(owner: Hwnd) {
        if *DIALOG_HWND.lock().unwrap() != 0 {
            return;
        }
        let (pairing_id, name, code) = {
            let s = shared();
            let g = s.pairing.lock().unwrap();
            match g.as_ref() {
                Some(p) if p.status == PairStatus::Pending => (p.id.clone(), p.name.clone(), p.code.clone()),
                _ => return,
            }
        };
        let dlg = CreateWindowExW(
            0x00000008, // WS_EX_TOPMOST
            wide("TouchCursorMCPairDlg").as_ptr(),
            wide("TouchCursorMCP - ペアリング").as_ptr(),
            0x00C80000, // WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU
            160,
            160,
            px(360),
            px(252),
            owner,
            0,
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null_mut(),
        );
        if dlg == 0 {
            return;
        }
        *DIALOG_HWND.lock().unwrap() = dlg;
        *DIALOG_PAIRING_ID.lock().unwrap() = pairing_id;
        let who = if name.is_empty() {
            "クライアント がペアリングを求めています".to_string()
        } else {
            format!("{} がペアリングを求めています", name)
        };
        child(dlg, "STATIC", &who, 0, 16, 14, 328, 22, 0);
        let code_h = child(dlg, "STATIC", &code, 0x00000001, 16, 44, 328, 58, 0); // SS_CENTER
        SendMessageW(code_h, WM_SETFONT, *BIG_FONT.lock().unwrap() as usize, 1);
        child(dlg, "STATIC", "接続側に表示されたコードと同じか確認してください", 0, 16, 112, 328, 36, 0);
        child(dlg, "BUTTON", "許可", 0, 16, 162, 150, 36, ID_PAIR_OK);
        child(dlg, "BUTTON", "拒否", 0, 194, 162, 150, 36, ID_PAIR_NO);
        SetTimer(dlg, 1, 1000, 0);
        ShowWindow(dlg, 5);
        UpdateWindow(dlg);
    }

    /// ダイアログが表示中の要求と現在の保留レコードが同じか。
    /// 期限切れで次の要求に差し替わっていたら、古いコードのまま
    /// 許可してしまう事故を防ぐため、ダイアログは閉じる
    fn dialog_is_current() -> bool {
        let s = shared();
        let g = s.pairing.lock().unwrap();
        let want = DIALOG_PAIRING_ID.lock().unwrap();
        match g.as_ref() {
            Some(p) => p.id == *want && p.status == PairStatus::Pending,
            None => false,
        }
    }

    unsafe extern "system" fn pair_dialog_proc(hwnd: Hwnd, msg: u32, w: usize, _l: isize) -> isize {
        match msg {
            WM_COMMAND => {
                let id = (w & 0xFFFF) as i32;
                match id {
                    ID_PAIR_OK => {
                        if dialog_is_current() {
                            approve_pairing();
                        }
                        DestroyWindow(hwnd);
                    }
                    ID_PAIR_NO => {
                        if dialog_is_current() {
                            finish_pairing(PairStatus::Denied);
                        }
                        DestroyWindow(hwnd);
                    }
                    _ => {}
                }
                0
            }
            WM_TIMER => {
                // 自分の要求が終わった/差し替わった/期限切れなら閉じる
                let s = shared();
                let mut close = !dialog_is_current();
                if !close {
                    let mut g = s.pairing.lock().unwrap();
                    if let Some(p) = g.as_mut() {
                        if std::time::Instant::now() > p.expires_at {
                            p.status = PairStatus::Expired;
                            p.finished_at = Some(std::time::Instant::now());
                            log_line("pairing expired (dialog timeout)");
                            close = true;
                        }
                    }
                }
                if close {
                    DestroyWindow(hwnd);
                }
                0
            }
            WM_CLOSE => {
                if dialog_is_current() {
                    finish_pairing(PairStatus::Denied);
                }
                DestroyWindow(hwnd);
                0
            }
            WM_DESTROY => {
                *DIALOG_HWND.lock().unwrap() = 0;
                DIALOG_PAIRING_ID.lock().unwrap().clear();
                0
            }
            _ => DefWindowProcW(hwnd, msg, w, _l),
        }
    }

    unsafe extern "system" fn wnd_proc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize {
        match msg {
            WM_APP_PAIRING => {
                show_pair_dialog(hwnd);
                0
            }
            WM_APP_REGION => {
                // 矩形選択が終わった: 選択中ラベルの表示を最新にする
                let label = match *shared().shared_region.lock().unwrap() {
                    Some(r) => format!("範囲: ({}, {}) {}x{}", r.left, r.top, r.width(), r.height()),
                    None => "範囲: 未選択".to_string(),
                };
                SetWindowTextW(GetDlgItem(hwnd, ID_REGION_LABEL), wide(&label).as_ptr());
                0
            }
            WM_TIMER => {
                if w == 2 {
                    // 赤枠オーバーレイの追随 (250ms 間隔)
                    update_frame();
                } else {
                    refresh_pair_button(hwnd);
                    // 通知を取りこぼしても、保留中の要求があればダイアログを出す
                    let pending = {
                        let s = shared();
                        let g = s.pairing.lock().unwrap();
                        g.as_ref().map(|p| p.status == PairStatus::Pending).unwrap_or(false)
                    };
                    if pending {
                        show_pair_dialog(hwnd);
                    }
                }
                0
            }
            0x0006 => {
                // WM_ACTIVATE: 他のアプリを開いて戻ってきたときに一覧を最新にする
                let active = (w & 0xFFFF) != 0;
                let not_sharing = !shared().sharing.load(std::sync::atomic::Ordering::Relaxed);
                let window_mode = SendMessageW(GetDlgItem(hwnd, ID_RADIO_WINDOW), BM_GETCHECK as u32, 0, 0) == 1;
                let monitor_mode = SendMessageW(GetDlgItem(hwnd, ID_RADIO_MONITOR), BM_GETCHECK as u32, 0, 0) == 1;
                if active && not_sharing && window_mode {
                    refresh_window_list(hwnd);
                }
                if active && not_sharing && monitor_mode {
                    refresh_monitor_list(hwnd);
                }
                0
            }
            WM_COMMAND => {
                let id = (w & 0xFFFF) as i32;
                match id {
                    ID_RADIO_WINDOW | ID_RADIO_SCREEN | ID_RADIO_REGION | ID_RADIO_MONITOR => {
                        let window_mode = SendMessageW(GetDlgItem(hwnd, ID_RADIO_WINDOW), BM_GETCHECK as u32, 0, 0) == 1;
                        let region_mode = SendMessageW(GetDlgItem(hwnd, ID_RADIO_REGION), BM_GETCHECK as u32, 0, 0) == 1;
                        let monitor_mode = SendMessageW(GetDlgItem(hwnd, ID_RADIO_MONITOR), BM_GETCHECK as u32, 0, 0) == 1;
                        // 窓リストとモニタリストは同じ場所に重ねてあり、
                        // モードに合う方だけ見せる
                        let list = GetDlgItem(hwnd, ID_LIST);
                        ShowWindow(list, if window_mode { 5 } else { 0 });
                        EnableWindow(list, if window_mode { 1 } else { 0 });
                        let mlist = GetDlgItem(hwnd, ID_MONITOR_LIST);
                        ShowWindow(mlist, if monitor_mode { 5 } else { 0 });
                        EnableWindow(mlist, if monitor_mode { 1 } else { 0 });
                        EnableWindow(GetDlgItem(hwnd, ID_REGION_SELECT), if region_mode { 1 } else { 0 });
                        if window_mode {
                            refresh_window_list(hwnd);
                        }
                        if monitor_mode {
                            refresh_monitor_list(hwnd);
                        }
                    }
                    ID_REGION_SELECT => {
                        begin_region_select();
                    }
                    ID_START => {
                        let s = shared();
                        let window_mode = SendMessageW(GetDlgItem(hwnd, ID_RADIO_WINDOW), BM_GETCHECK as u32, 0, 0) == 1;
                        let region_mode = SendMessageW(GetDlgItem(hwnd, ID_RADIO_REGION), BM_GETCHECK as u32, 0, 0) == 1;
                        let monitor_mode = SendMessageW(GetDlgItem(hwnd, ID_RADIO_MONITOR), BM_GETCHECK as u32, 0, 0) == 1;
                        if window_mode {
                            let sel = SendMessageW(GetDlgItem(hwnd, ID_LIST), LB_GETCURSEL as u32, 0, 0);
                            let picked = if sel >= 0 {
                                s.picker_windows.lock().unwrap().get(sel as usize).copied()
                            } else {
                                None
                            };
                            match picked {
                                Some(h) => {
                                    *s.shared_hwnd.lock().unwrap() = Some(h);
                                    *s.scope.lock().unwrap() = "window".to_string();
                                }
                                None => {
                                    set_status(hwnd, "共有する窓を選んでください");
                                    return 0;
                                }
                            }
                        } else if region_mode {
                            if s.shared_region.lock().unwrap().is_none() {
                                set_status(hwnd, "まず「範囲を選ぶ」で矩形を選んでください");
                                return 0;
                            }
                            *s.scope.lock().unwrap() = "region".to_string();
                            *s.shared_hwnd.lock().unwrap() = None;
                        } else if monitor_mode {
                            let sel = SendMessageW(GetDlgItem(hwnd, ID_MONITOR_LIST), LB_GETCURSEL as u32, 0, 0);
                            let picked = if sel >= 0 {
                                s.picker_monitors.lock().unwrap().get(sel as usize).copied()
                            } else {
                                None
                            };
                            match picked {
                                Some((idx, rect)) => {
                                    // モニタ矩形は開始時点で固定する
                                    // (開始後の構成変更には追随しない)
                                    *s.shared_monitor.lock().unwrap() = Some(rect);
                                    *s.shared_monitor_index.lock().unwrap() = idx;
                                    *s.scope.lock().unwrap() = "monitor".to_string();
                                    *s.shared_hwnd.lock().unwrap() = None;
                                }
                                None => {
                                    set_status(hwnd, "共有するモニタを選んでください");
                                    return 0;
                                }
                            }
                        } else {
                            *s.scope.lock().unwrap() = "screen".to_string();
                            *s.shared_hwnd.lock().unwrap() = None;
                        }
                        s.sharing.store(true, std::sync::atomic::Ordering::SeqCst);
                        set_sharing_ui(hwnd, true);
                        let label = if window_mode {
                            "共有中： ウィンドウのみ".to_string()
                        } else if region_mode {
                            "共有中： 自由（矩形）".to_string()
                        } else if monitor_mode {
                            format!("共有中： モニタ {}", *s.shared_monitor_index.lock().unwrap())
                        } else {
                            "共有中： 画面全体".to_string()
                        };
                        set_status(hwnd, &label);
                        if window_mode {
                            let title = s
                                .shared_hwnd
                                .lock()
                                .unwrap()
                                .and_then(win32::window_title)
                                .unwrap_or_default();
                            log_line(&format!("sharing started: window \"{}\"", title));
                        } else if region_mode {
                            let r = s.shared_region.lock().unwrap().unwrap();
                            log_line(&format!("sharing started: region ({}, {}) {}x{}", r.left, r.top, r.width(), r.height()));
                        } else if monitor_mode {
                            let r = s.shared_monitor.lock().unwrap().unwrap();
                            let idx = *s.shared_monitor_index.lock().unwrap();
                            log_line(&format!(
                                "sharing started: monitor {} ({}, {}) {}x{}",
                                idx,
                                r.left,
                                r.top,
                                r.width(),
                                r.height()
                            ));
                        } else {
                            log_line("sharing started: screen");
                        }
                        update_frame();
                    }
                    ID_STOP => {
                        let s = shared();
                        s.sharing.store(false, std::sync::atomic::Ordering::SeqCst);
                        set_sharing_ui(hwnd, false);
                        set_status(hwnd, "停止しました");
                        log_line("sharing stopped");
                        update_frame();
                    }
                    ID_PAIR => {
                        // 追加のクライアント向けに 120 秒だけ受付を開く
                        let s = shared();
                        *s.pairing_armed_until.lock().unwrap() =
                            Some(std::time::Instant::now() + std::time::Duration::from_secs(120));
                        refresh_pair_button(hwnd);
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
                shared().sharing.store(false, std::sync::atomic::Ordering::SeqCst);
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, w, l),
        }
    }

    pub fn run(shared: Arc<Shared>) {
        *SHARED.lock().unwrap() = Some(Arc::clone(&shared));
        unsafe {
            let font = CreateFontW(-px(13), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 3, 0, wide("Yu Gothic UI").as_ptr());
            *FONT.lock().unwrap() = font;
            let big = CreateFontW(-px(40), 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 3, 0, wide("Yu Gothic UI").as_ptr());
            *BIG_FONT.lock().unwrap() = big;
            let class_name = wide("TouchCursorMCPicker");
            let cls = WndClassW {
                style: 0,
                wnd_proc: wnd_proc as usize,
                cls_extra: 0,
                wnd_extra: 0,
                instance: GetModuleHandleW(std::ptr::null()),
                icon: 0,
                cursor: 0,
                background: 16, // COLOR_BTNFACE + 1
                menu_name: std::ptr::null(),
                class_name: class_name.as_ptr(),
            };
            RegisterClassW(&cls);
            let dlg_class_name = wide("TouchCursorMCPairDlg");
            let dlg_cls = WndClassW {
                style: 0,
                wnd_proc: pair_dialog_proc as usize,
                cls_extra: 0,
                wnd_extra: 0,
                instance: GetModuleHandleW(std::ptr::null()),
                icon: 0,
                cursor: 0,
                background: 16,
                menu_name: std::ptr::null(),
                class_name: dlg_class_name.as_ptr(),
            };
            RegisterClassW(&dlg_cls);
            let region_class_name = wide("TouchCursorMCPRegion");
            let region_cls = WndClassW {
                style: 0,
                wnd_proc: region_proc as *const () as usize,
                cls_extra: 0,
                wnd_extra: 0,
                instance: GetModuleHandleW(std::ptr::null()),
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: std::ptr::null(),
                class_name: region_class_name.as_ptr(),
            };
            RegisterClassW(&region_cls);
            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                wide("TouchCursorMCP - 共有の設定").as_ptr(),
                0x00C80000, // WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU
                120,
                120,
                px(400),
                px(410),
                0,
                0,
                GetModuleHandleW(std::ptr::null()),
                std::ptr::null_mut(),
            );
            if hwnd == 0 {
                eprintln!("[TouchCursorMCP] failed to create picker window");
                return;
            }
            *MAIN_HWND.lock().unwrap() = hwnd;
            // 共有範囲を示す赤枠オーバーレイ。クリック透過＋最前面で、
            // 中身はリージョンで枠だけに抜く。自プロセスの窓なので
            // 窓列挙 (自窓除外) には混ざらない。位置と表示は
            // update_frame が 250ms タイマで追随させる
            let frame_class_name = wide("TouchCursorMCPFrame");
            let frame_cls = WndClassW {
                style: 0,
                wnd_proc: frame_proc as *const () as usize,
                cls_extra: 0,
                wnd_extra: 0,
                instance: GetModuleHandleW(std::ptr::null()),
                icon: 0,
                cursor: 0,
                background: CreateSolidBrush(0x000000FF), // 赤 (COLORREF は BGR)
                menu_name: std::ptr::null(),
                class_name: frame_class_name.as_ptr(),
            };
            RegisterClassW(&frame_cls);
            let fh = CreateWindowExW(
                0x00000008 | 0x00000020 | 0x08000000 | 0x00000080, // WS_EX_TOPMOST | TRANSPARENT | NOACTIVATE | TOOLWINDOW
                frame_class_name.as_ptr(),
                wide("").as_ptr(),
                0x80000000, // WS_POPUP
                0,
                0,
                100,
                100,
                0,
                0,
                GetModuleHandleW(std::ptr::null()),
                std::ptr::null_mut(),
            );
            *FRAME_HWND.lock().unwrap() = fh;
            child(hwnd, "STATIC", "共有する範囲", 0, 16, 12, 200, 20, 0);
            let r_screen = child(hwnd, "BUTTON", "画面全体", 0x00000009 | 0x00020000, 16, 36, 76, 22, ID_RADIO_SCREEN);
            let _r_window = child(hwnd, "BUTTON", "ウィンドウのみ", 0x00000009, 96, 36, 104, 22, ID_RADIO_WINDOW);
            let _r_region = child(hwnd, "BUTTON", "自由（矩形）", 0x00000009, 204, 36, 96, 22, ID_RADIO_REGION);
            let _r_monitor = child(hwnd, "BUTTON", "モニタ", 0x00000009, 304, 36, 80, 22, ID_RADIO_MONITOR);
            let list = child(hwnd, "LISTBOX", "", 0x0001 | 0x00800000 | 0x00200000, 16, 66, 368, 150, ID_LIST);
            // モニタリストは窓リストと同じ場所に重ね、モードで出し分ける
            let mlist = child(hwnd, "LISTBOX", "", 0x0001 | 0x00800000 | 0x00200000, 16, 66, 368, 150, ID_MONITOR_LIST);
            let region_btn = child(hwnd, "BUTTON", "範囲を選ぶ", 0, 16, 226, 130, 28, ID_REGION_SELECT);
            child(hwnd, "STATIC", "範囲: 未選択", 0, 158, 230, 226, 20, ID_REGION_LABEL);
            child(hwnd, "BUTTON", "共有を開始", 0, 16, 264, 130, 30, ID_START);
            let stop = child(hwnd, "BUTTON", "共有を止める", 0, 158, 264, 130, 30, ID_STOP);
            child(hwnd, "STATIC", "待機中", 0, 16, 306, 368, 20, ID_STATUS);
            child(hwnd, "BUTTON", "ペアリングを受け付ける", 0, 16, 336, 230, 28, ID_PAIR);
            // 初期選択は画面全体 (範囲はこの窓で毎回選ぶ)。
            // 両リストとも、対応するモードを選ぶまで隠しておく
            SendMessageW(r_screen, BM_SETCHECK as u32, 1, 0);
            ShowWindow(list, 0);
            ShowWindow(mlist, 0);
            EnableWindow(list, 0);
            EnableWindow(mlist, 0);
            EnableWindow(region_btn, 0);
            EnableWindow(stop, 0);
            refresh_pair_button(hwnd);
            SetTimer(hwnd, 1, 1000, 0);
            SetTimer(hwnd, 2, 250, 0); // 赤枠の追随用
            ShowWindow(hwnd, 5);
            UpdateWindow(hwnd);
            let mut msg = Msg::default();
            loop {
                let r = GetMessageW(&mut msg, 0, 0, 0);
                if r <= 0 {
                    break;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}
