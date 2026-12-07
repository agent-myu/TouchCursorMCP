//! HTTP / JSON-RPC の待ち受けと振り分け。

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;

use base64::{engine::general_purpose::STANDARD, Engine};
use touchcursor_mcp::auth;

use crate::pairing::{check_and_record_signature, pair_request_rpc, pair_status_rpc};
use crate::state::{log_line, Shared, LOG_EDIT_HWND};
use crate::tools::{call_tool, tools_list};


// ---------- HTTP / JSON-RPC ----------

pub fn handle_rpc(shared: &Shared, req: &serde_json::Value) -> Option<serde_json::Value> {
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

pub fn respond(stream: &mut TcpStream, status: &str, body: &[u8], content_type: &str) {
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

/// 本文サイズの上限。これを超える Content-Length は、認証の前に
/// 本文を読まずに切る (巨大な長さを宣言してメモリを食わせる
/// 未認証 DoS への対策)。通常の JSON-RPC は数 KB しかない
pub const MAX_BODY_BYTES: usize = 1024 * 1024;

pub fn handle_conn(shared: Arc<Shared>, mut stream: TcpStream) {
    let peer = stream
        .peer_addr()
        .map(|a| a.ip().to_string())
        .unwrap_or_default();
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
    if method == "GET" && path == "/health" {
        respond(&mut stream, "200 OK", b"{\"ok\":true}", "application/json");
        return;
    }
    if !(method == "POST" && path == "/mcp") {
        respond(&mut stream, "404 Not Found", b"not found", "text/plain");
        return;
    }
    // 本文の上限チェックは認証より前 (そもそも読まない)。上限を
    // 超えたら本文を読まずに切断する
    if content_length > MAX_BODY_BYTES {
        log_line(&format!(
            "request refused: body too large ({} bytes, limit {}) from {}",
            content_length, MAX_BODY_BYTES, peer
        ));
        respond(&mut stream, "413 Payload Too Large", b"body too large", "text/plain");
        return;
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
    let Ok(req) = serde_json::from_slice::<serde_json::Value>(&body) else {
        respond(&mut stream, "400 Bad Request", b"bad json", "text/plain");
        return;
    };
    // ペアリングだけは認証なしで受ける (鍵登録そのものが目的なので)。
    // それ以外のメソッドは従来どおり署名必須
    let rpc_method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
    if rpc_method == "pair_request" || rpc_method == "pair_status" {
        let res = if rpc_method == "pair_request" {
            pair_request_rpc(&shared, &req, &peer)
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
    // 署名リプレイ対策: 検証に通っても、同一署名の再送は拒否する
    if !check_and_record_signature(&shared, &header("x-key-id"), &header("x-signature")) {
        log_line(&format!("auth failed: replayed signature rejected (from {})", peer));
        respond(&mut stream, "401 Unauthorized", b"replayed signature", "text/plain");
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

pub fn run_server(shared: Arc<Shared>) {
    let addr = format!("{}:{}", shared.bind, shared.port);
    // バインドは少し粘る: 自己再起動 (更新の適用) では、後継
    // プロセスが先代の終了を待たずに上がってくるため、先代が
    // ポートを手放すまでの僅かな間、競合が起きうる。数秒だけ
    // 再試行し、それでも駄目なら本当の競合として扱う
    let mut bind_result = TcpListener::bind(&addr);
    for _ in 0..20 {
        if bind_result.is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
        bind_result = TcpListener::bind(&addr);
    }
    let listener = match bind_result {
        Ok(l) => l,
        Err(e) => {
            // バインド失敗 (典型的にはポート使用中 = 別フォルダに
            // 置いた別コピーが先に待ち受けている) では、黙って
            // 落ちずに理由を記録してこのスレッドだけ終える。
            // プロセス自体は残り、ピッカーの状態表示とトレイが
            // エラーを伝える (単独モードでは常駐したまま待機
            // する)。勝手に別ポートへは逃げない
            let msg = format!(
                "ポート {} は使用中です。別の TouchCursorMCP が動いている可能性があります",
                shared.port
            );
            *shared.server_error.lock().unwrap() = Some(msg.clone());
            // ログタブにも届くよう、ピッカー (ログ欄) の登録を
            // 待ってから出す (listening 行と同じ扱い)
            for _ in 0..500 {
                if *LOG_EDIT_HWND.lock().unwrap() != 0 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            log_line(&format!("{} (bind {} failed: {})", msg, addr, e));
            return;
        }
    };
    // 「listening」行もログタブに出すため、ピッカー (ログ欄) の
    // 登録が済むまで表示だけ待つ。bind は済んでいるので接続は
    // バックログに溜まり、リッスン開始自体は遅れない。GUI が
    // 作られなかった場合に備えて上限付き (過ぎたらそのまま出す)
    for _ in 0..500 {
        if *LOG_EDIT_HWND.lock().unwrap() != 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    log_line(&format!("[TouchCursorMCP] listening on {}", addr));
    for stream in listener.incoming() {
        match stream {
            Ok(s) => {
                // 読み取りタイムアウト: ヘッダや本文を送り切らない
                // 接続がスレッドを掴んだままにならないようにする。
                // /health やペアリングも含め全経路で効く
                let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(10)));
                let shared = Arc::clone(&shared);
                std::thread::spawn(move || handle_conn(shared, s));
            }
            Err(_) => continue,
        }
    }
}
