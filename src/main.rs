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
    scope: String, // "screen" | "window"
    keys: Vec<ed25519_dalek::VerifyingKey>,
}

fn exe_dir() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}

const DEFAULT_INI: &str = "\
# TouchCursorMCP settings
# bind: 127.0.0.1 (local only). Set to this machine's Tailscale address for tailnet use.
bind=127.0.0.1
port=8377
# scope: screen = whole display, window = only the window captured by screenshot_window
scope=screen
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
        bind: "127.0.0.1".into(),
        port: 8377,
        scope: "screen".into(),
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
            "scope" => cfg.scope = v.trim().to_string(),
            "authorized_keys" => cfg.keys = auth::parse_keys(v),
            _ => {}
        }
    }
    cfg
}

// ---------- MCP中フラグ (TouchCursor 連携) ----------

fn flag_heartbeat(scope: String) {
    let Ok(local) = std::env::var("LOCALAPPDATA") else {
        return;
    };
    let dir = std::path::PathBuf::from(local).join("TouchCursor");
    if !dir.exists() {
        return; // TouchCursor が無ければ連携しない
    }
    let flag = dir.join("mcp-active");
    let pid = std::process::id();
    let mut created = false;
    loop {
        // フラグが手元操作で消されていたら、取り消されたものとして終わる
        if created && !flag.exists() {
            println!("[TouchCursorMCP] MCP flag removed locally - exiting.");
            std::process::exit(0);
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if std::fs::write(&flag, format!("pid={}\nstarted={}\nscope={}\n", pid, now, scope)).is_ok() {
            created = true;
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}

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

struct Shared {
    cfg: Config,
    last_window: Mutex<Option<Rect>>,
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
    if shared.cfg.scope == "window" {
        let guard = shared.last_window.lock().unwrap();
        match *guard {
            Some(r) if r.contains(x, y) => Ok(()),
            Some(_) => Err("scope=window: point is outside the shared window".into()),
            None => Err("scope=window: no window shared yet (call screenshot_window first)".into()),
        }
    } else {
        Ok(())
    }
}

fn call_tool(shared: &Shared, name: &str, args: &serde_json::Value) -> serde_json::Value {
    let get_i = |key: &str| args.get(key).and_then(|v| v.as_i64()).map(|v| v as i32);
    match name {
        "screenshot" => {
            if shared.cfg.scope == "window" {
                return tool_error("scope=window: full screenshots are disabled".into());
            }
            let (sw, sh) = win32::screen_size();
            match win32::capture_rect(Rect { left: 0, top: 0, right: sw, bottom: sh }) {
                Ok((rgb, w, h)) => {
                    let format = args.get("format").and_then(|v| v.as_str()).unwrap_or("jpeg");
                    match encode_capture(rgb, w, h, get_i("max_width").or(Some(1280)), format) {
                        Ok((bytes, mime, ow, oh)) => tool_image(
                            bytes,
                            &mime,
                            serde_json::json!({"width": ow, "height": oh, "screen_width": w, "screen_height": h}),
                        ),
                        Err(e) => tool_error(e),
                    }
                }
                Err(e) => tool_error(e),
            }
        }
        "list_windows" => {
            let wins: Vec<serde_json::Value> = win32::list_windows()
                .iter()
                .map(|w| {
                    serde_json::json!({
                        "hwnd": w.hwnd, "title": w.title,
                        "left": w.rect.left, "top": w.rect.top,
                        "right": w.rect.right, "bottom": w.rect.bottom
                    })
                })
                .collect();
            tool_text(serde_json::json!({"windows": wins}).to_string())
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
                return tool_error("window not found".into());
            };
            let rect = target.rect;
            *shared.last_window.lock().unwrap() = Some(rect);
            match win32::capture_rect(rect) {
                Ok((rgb, w, h)) => {
                    let format = args.get("format").and_then(|v| v.as_str()).unwrap_or("jpeg");
                    match encode_capture(rgb, w, h, get_i("max_width"), format) {
                        Ok((bytes, mime, ow, oh)) => tool_image(
                            bytes,
                            &mime,
                            serde_json::json!({
                                "hwnd": target.hwnd, "title": target.title,
                                "left": rect.left, "top": rect.top,
                                "width": ow, "height": oh,
                                "window_width": w, "window_height": h
                            }),
                        ),
                        Err(e) => tool_error(e),
                    }
                }
                Err(e) => tool_error(e),
            }
        }
        "click" => {
            let (Some(x), Some(y)) = (get_i("x"), get_i("y")) else {
                return tool_error("x and y are required".into());
            };
            if let Err(e) = check_point_scope(shared, x, y) {
                return tool_error(e);
            }
            let button = args.get("button").and_then(|v| v.as_str()).unwrap_or("left");
            let double = args.get("double").and_then(|v| v.as_bool()).unwrap_or(false);
            win32::click(x, y, button, double);
            tool_text("clicked".into())
        }
        "mouse_move" => {
            let (Some(x), Some(y)) = (get_i("x"), get_i("y")) else {
                return tool_error("x and y are required".into());
            };
            if let Err(e) = check_point_scope(shared, x, y) {
                return tool_error(e);
            }
            win32::mouse_move(x, y);
            tool_text("moved".into())
        }
        "scroll" => {
            let (Some(x), Some(y)) = (get_i("x"), get_i("y")) else {
                return tool_error("x and y are required".into());
            };
            if let Err(e) = check_point_scope(shared, x, y) {
                return tool_error(e);
            }
            win32::scroll(x, y, get_i("notches").unwrap_or(-3));
            tool_text("scrolled".into())
        }
        "type_text" => {
            let Some(text) = args.get("text").and_then(|v| v.as_str()) else {
                return tool_error("text is required".into());
            };
            win32::type_text(text);
            tool_text("typed".into())
        }
        "key" => {
            let Some(keys) = args.get("keys").and_then(|v| v.as_str()) else {
                return tool_error("keys is required".into());
            };
            match win32::key_combo(keys) {
                Ok(()) => tool_text("key sent".into()),
                Err(e) => tool_error(e),
            }
        }
        _ => tool_error(format!("unknown tool: {}", name)),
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
    // 認証
    if shared.cfg.keys.is_empty() {
        respond(&mut stream, "503 Service Unavailable", b"no authorized keys configured", "text/plain");
        return;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let ts: i64 = header("x-timestamp").parse().unwrap_or(0);
    if !auth::verify(
        &shared.cfg.keys,
        &header("x-key-id"),
        &header("x-signature"),
        ts,
        &method,
        &path,
        &body,
        now,
    ) {
        respond(&mut stream, "401 Unauthorized", b"unauthorized", "text/plain");
        return;
    }
    let Ok(req) = serde_json::from_slice::<serde_json::Value>(&body) else {
        respond(&mut stream, "400 Bad Request", b"bad json", "text/plain");
        return;
    };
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

fn main() {
    let cfg = load_config();
    let scope = cfg.scope.clone();
    let addr = format!("{}:{}", cfg.bind, cfg.port);
    println!(
        "[TouchCursorMCP] v{} listening on {} (scope={}, {} authorized key(s))",
        env!("CARGO_PKG_VERSION"),
        addr,
        scope,
        cfg.keys.len()
    );
    if cfg.keys.is_empty() {
        println!("[TouchCursorMCP] WARNING: no authorized keys - all /mcp calls will be refused. Add a key to TouchCursorMCP.ini.");
    }
    std::thread::spawn(move || flag_heartbeat(scope));
    let shared = Arc::new(Shared {
        cfg,
        last_window: Mutex::new(None),
    });
    let listener = TcpListener::bind(&addr).expect("bind failed");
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
