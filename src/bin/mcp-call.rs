//! TouchCursorMCP を呼ぶための小さなクライアント。
//! 使い方 (TouchCursorMCP と同じフォルダに置く):
//!   mcp-call gen-key                 … 鍵を新しく作る (mcp-call.key)。公開鍵を表示するので authorized_keys に貼る
//!   mcp-call health                  … 生存確認 (認証なし)
//!   mcp-call list_windows
//!   mcp-call screenshot              … 画像は shot-screenshot-<時刻>.jpg にも保存する
//!   mcp-call screenshot_window {"title_contains":"メモ帳"}
//!   mcp-call click {"x":100,"y":200}
//!   mcp-call type_text {"text":"こんにちは"}
//!   mcp-call key {"keys":"ctrl+l"}
//! オプション: --url http://127.0.0.1:8377/mcp  --key-file mcp-call.key

use base64::{engine::general_purpose::STANDARD, Engine};
use std::io::{Read, Write};
use touchcursor_mcp::auth;

fn exe_dir() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}

fn usage() -> ! {
    eprintln!("usage: mcp-call gen-key | health | <tool> [json-args] [--url URL] [--key-file FILE]");
    std::process::exit(2);
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn read_seed(path: &std::path::Path) -> Result<[u8; 32], String> {
    let raw = std::fs::read(path).map_err(|e| format!("cannot read key file {}: {}", path.display(), e))?;
    // 生の 32 バイトか、base64 のどちらでも受け付ける
    if raw.len() == 32 {
        return Ok(raw.try_into().unwrap());
    }
    let text = String::from_utf8_lossy(&raw).trim().to_string();
    // OpenSSH 秘密鍵 (ssh-keygen で作った既存の鍵) もそのまま使える
    if text.contains("-----BEGIN OPENSSH PRIVATE KEY-----") {
        return auth::parse_openssh_private_key(&text);
    }
    let decoded = STANDARD.decode(&text).map_err(|_| "key file is neither 32 raw bytes, base64, nor an OpenSSH private key".to_string())?;
    decoded
        .try_into()
        .map_err(|_| "key must be 32 bytes".to_string())
}

/// http://host:port/path を (host, port, path) に分ける
fn parse_url(url: &str) -> (String, u16, String) {
    let rest = url.strip_prefix("http://").unwrap_or(url);
    let (hostport, path) = match rest.split_once('/') {
        Some((h, p)) => (h, format!("/{}", p)),
        None => (rest, "/mcp".to_string()),
    };
    let (host, port) = match hostport.split_once(':') {
        Some((h, p)) => (h.to_string(), p.parse().unwrap_or(8377)),
        None => (hostport.to_string(), 80),
    };
    (host, port, path)
}

fn http_raw(url: &str, method: &str, headers: &[(&str, String)], body: &[u8]) -> Result<(u16, Vec<u8>), String> {
    let (host, port, path) = parse_url(url);
    let mut stream = std::net::TcpStream::connect((host.as_str(), port))
        .map_err(|e| format!("connect failed: {}", e))?;
    let mut req = format!("{} {} HTTP/1.1\r\nHost: {}:{}\r\nContent-Length: {}\r\nConnection: close\r\n", method, path, host, port, body.len());
    for (k, v) in headers {
        req.push_str(&format!("{}: {}\r\n", k, v));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    stream.write_all(body).map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&raw);
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    Ok((status, body.as_bytes().to_vec()))
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut url = "http://127.0.0.1:8377/mcp".to_string();
    let mut key_file = exe_dir().join("mcp-call.key");
    let mut positional: Vec<String> = Vec::new();
    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            "--url" => {
                i += 1;
                url = argv.get(i).cloned().unwrap_or_else(|| usage());
            }
            "--key-file" => {
                i += 1;
                key_file = std::path::PathBuf::from(argv.get(i).cloned().unwrap_or_else(|| usage()));
            }
            other => positional.push(other.to_string()),
        }
        i += 1;
    }
    if positional.is_empty() {
        usage();
    }

    // --- gen-key: 鍵を作って公開鍵を表示 ---
    if positional[0] == "gen-key" {
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).expect("random failed");
        if std::fs::write(&key_file, seed).is_err() {
            eprintln!("cannot write {}", key_file.display());
            std::process::exit(1);
        }
        let (pub_b64, _) = auth::sign(&seed, 0, "", "", b"");
        println!("wrote {}", key_file.display());
        println!("public key (paste into authorized_keys in TouchCursorMCP.ini):");
        println!("{}", pub_b64);
        return;
    }

    // --- health: 認証なし ---
    if positional[0] == "health" {
        let health_url = url.replace("/mcp", "/health");
        match http_raw(&health_url, "GET", &[], b"") {
            Ok((status, body)) => {
                println!("{} {}", status, String::from_utf8_lossy(&body));
            }
            Err(e) => {
                eprintln!("error: {}", e);
                std::process::exit(1);
            }
        }
        return;
    }

    // --- ツール呼び出し ---
    let tool = positional[0].clone();
    let args: serde_json::Value = positional
        .get(1)
        .map(|s| serde_json::from_str(s).unwrap_or_else(|_| serde_json::json!({})))
        .unwrap_or(serde_json::json!({}));
    let seed = match read_seed(&key_file) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: {}. Run `mcp-call gen-key` first.", e);
            std::process::exit(1);
        }
    };
    let id = now_secs();
    let rpc = serde_json::json!({
        "jsonrpc": "2.0", "id": id,
        "method": "tools/call",
        "params": {"name": tool, "arguments": args}
    });
    let body = serde_json::to_vec(&rpc).unwrap();
    let ts = now_secs();
    let (pub_b64, sig_b64) = auth::sign(&seed, ts, "POST", "/mcp", &body);
    let (status, resp) = match http_raw(
        &url,
        "POST",
        &[
            ("Content-Type", "application/json".to_string()),
            ("X-Key-Id", pub_b64),
            ("X-Signature", sig_b64),
            ("X-Timestamp", ts.to_string()),
        ],
        &body,
    ) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: {}", e);
            std::process::exit(1);
        }
    };
    if status != 200 {
        eprintln!("HTTP {}: {}", status, String::from_utf8_lossy(&resp));
        std::process::exit(1);
    }
    let parsed: serde_json::Value = match serde_json::from_slice(&resp) {
        Ok(v) => v,
        Err(_) => {
            println!("{}", String::from_utf8_lossy(&resp));
            return;
        }
    };
    let result = parsed.get("result");
    // 画像が含まれていたらファイルにも保存する
    if let Some(content) = result.and_then(|r| r.get("content")).and_then(|c| c.as_array()) {
        for item in content {
            if item.get("type").and_then(|t| t.as_str()) == Some("image") {
                let data = item.get("data").and_then(|d| d.as_str()).unwrap_or("");
                let mime = item.get("mimeType").and_then(|m| m.as_str()).unwrap_or("image/jpeg");
                let ext = if mime.contains("png") { "png" } else { "jpg" };
                let name = format!("shot-{}-{}.{}", tool, now_secs(), ext);
                if let Ok(bytes) = STANDARD.decode(data) {
                    if std::fs::write(&name, bytes).is_ok() {
                        println!("saved image: {}", name);
                    }
                }
            }
            if item.get("type").and_then(|t| t.as_str()) == Some("text") {
                if let Some(t) = item.get("text").and_then(|t| t.as_str()) {
                    println!("{}", t);
                }
            }
        }
    }
    if let Some(err) = parsed.get("error") {
        eprintln!("error: {}", err);
        std::process::exit(1);
    }
}
