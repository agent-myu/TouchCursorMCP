//! TouchCursorMCP を呼ぶための小さなクライアント。
//! 使い方 (TouchCursorMCP と同じフォルダに置く):
//!   mcp-call gen-key [--force]       … 鍵を新しく作る (mcp-call.key)。公開鍵を表示する。
//!                                      既存の鍵ファイルがある場合は --force が無いと上書きしない
//!   mcp-call pair                    … 初回の鍵登録 (ペアリング)。鍵が無ければ作り、
//!                                      TouchCursorMCPに要求を送って、PC 側で「許可」を押してもらう
//!   mcp-call health                  … 生存確認 (認証なし)
//!   mcp-call list_windows
//!   mcp-call screenshot              … 画像は shot-screenshot-<時刻>.jpg にも保存する
//!   mcp-call screenshot_window {"title_contains":"メモ帳"}
//!   mcp-call click {"x":100,"y":200}
//!   mcp-call type_text {"text":"こんにちは"}
//!   mcp-call key {"keys":"ctrl+l"}
//! オプション: --url http://127.0.0.1:8377/mcp  --key-file mcp-call.key  --name myu (pair 用)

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
    eprintln!("usage: mcp-call gen-key | pair | health | <tool> [json-args] [--url URL] [--key-file FILE] [--name NAME]");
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
    // https は未対応。黙って http として解釈せず明示エラーにする
    // (公開口へは mcp_call.py を使う)
    if url.to_ascii_lowercase().starts_with("https://") {
        return Err("https:// URLs are not supported by mcp-call (plain HTTP only); use mcp_call.py for the public port".into());
    }
    let (host, port, path) = parse_url(url);
    let mut stream = std::net::TcpStream::connect((host.as_str(), port))
        .map_err(|e| format!("connect failed: {}", e))?;
    // 応答が返らない相手に無期限にぶら下がらない。ask_result の
    // ロングポーリング上限 (120 秒) より長く取る
    let timeout = Some(std::time::Duration::from_secs(180));
    let _ = stream.set_read_timeout(timeout);
    let _ = stream.set_write_timeout(timeout);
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

/// JSON-RPC を 1 往復する。seed があれば署名ヘッダを付ける
fn rpc(url: &str, seed: Option<&[u8; 32]>, method: &str, params: serde_json::Value) -> Result<serde_json::Value, String> {
    let rpc = serde_json::json!({"jsonrpc": "2.0", "id": now_secs(), "method": method, "params": params});
    let body = serde_json::to_vec(&rpc).unwrap();
    let mut headers: Vec<(&str, String)> = vec![("Content-Type", "application/json".to_string())];
    if let Some(seed) = seed {
        let ts = now_secs();
        let (pub_b64, sig_b64) = auth::sign(seed, ts, "POST", "/mcp", &body);
        headers.push(("X-Key-Id", pub_b64));
        headers.push(("X-Signature", sig_b64));
        headers.push(("X-Timestamp", ts.to_string()));
    }
    let (status, resp) = http_raw(url, "POST", &headers, &body)?;
    if status != 200 {
        return Err(format!("HTTP {}: {}", status, String::from_utf8_lossy(&resp)));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&resp).map_err(|_| "bad json response".to_string())?;
    if let Some(err) = parsed.get("error") {
        return Err(format!("rpc error: {}", err));
    }
    Ok(parsed.get("result").cloned().unwrap_or(serde_json::Value::Null))
}

/// 鍵ファイルがあれば読み、無ければ作って保存する (pair 用)
fn ensure_seed(path: &std::path::Path) -> Result<[u8; 32], String> {
    if path.exists() {
        return read_seed(path);
    }
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|e| format!("random failed: {}", e))?;
    std::fs::write(path, seed).map_err(|e| format!("cannot write {}: {}", path.display(), e))?;
    println!("wrote new key file {}", path.display());
    Ok(seed)
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut url = "http://127.0.0.1:8377/mcp".to_string();
    let mut key_file = exe_dir().join("mcp-call.key");
    let mut name = "agent".to_string();
    let mut positional: Vec<String> = Vec::new();
    let mut force = false;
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
            "--name" => {
                i += 1;
                name = argv.get(i).cloned().unwrap_or_else(|| usage());
            }
            "--force" => force = true,
            other => positional.push(other.to_string()),
        }
        i += 1;
    }
    if positional.is_empty() {
        usage();
    }

    // --- gen-key: 鍵を作って公開鍵を表示 ---
    if positional[0] == "gen-key" {
        // 既存の鍵を黙って潰さない (登録済みの鍵を失う事故防止)
        if key_file.exists() && !force {
            eprintln!(
                "key file {} already exists; pass --force to overwrite it",
                key_file.display()
            );
            std::process::exit(1);
        }
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).expect("random failed");
        if std::fs::write(&key_file, seed).is_err() {
            eprintln!("cannot write {}", key_file.display());
            std::process::exit(1);
        }
        let (pub_b64, _) = auth::sign(&seed, 0, "", "", b"");
        println!("wrote {}", key_file.display());
        println!("public key: {}", pub_b64);
        println!("register it with `mcp-call pair` (recommended), or paste it into");
        println!("the manual key registration in the TouchCursorMCP window.");
        return;
    }

    // --- pair: 初回の鍵登録 (Bluetooth 式) ---
    if positional[0] == "pair" {
        let seed = match ensure_seed(&key_file) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error: {}", e);
                std::process::exit(1);
            }
        };
        let (pub_b64, _) = auth::sign(&seed, 0, "", "", b"");
        let pub_bytes: [u8; 32] = STANDARD
            .decode(&pub_b64)
            .ok()
            .and_then(|v| v.try_into().ok())
            .expect("public key must be 32 bytes");
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).expect("random failed");
        let result = match rpc(
            &url,
            None,
            "pair_request",
            serde_json::json!({"name": name, "public_key": pub_b64, "nonce": STANDARD.encode(nonce)}),
        ) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("pair_request failed: {}", e);
                std::process::exit(1);
            }
        };
        let pairing_id = result.get("pairing_id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let server_nonce: [u8; 16] = result
            .get("server_nonce")
            .and_then(|v| v.as_str())
            .and_then(|s| STANDARD.decode(s).ok())
            .and_then(|v| v.try_into().ok())
            .unwrap_or([0u8; 16]);
        // コードは手元でも計算して、サーバの返す値と一致するか確かめる
        let code = auth::pairing_code(&pub_bytes, &nonce, &server_nonce);
        if let Some(server_code) = result.get("code").and_then(|v| v.as_str()) {
            if server_code != code {
                eprintln!("warning: server code {} differs from locally computed {}", server_code, code);
            }
        }
        println!();
        println!("  pairing code: {}", code);
        println!();
        println!("PC の画面に同じコードが出ていることを確認して、「許可」を押してください。");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(130);
        let mut status = String::new();
        while std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_secs(2));
            match rpc(&url, None, "pair_status", serde_json::json!({"pairing_id": pairing_id})) {
                Ok(r) => {
                    status = r.get("status").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    if status != "pending" {
                        break;
                    }
                }
                Err(e) => {
                    eprintln!("pair_status failed: {}", e);
                    std::process::exit(1);
                }
            }
        }
        match status.as_str() {
            "approved" => {
                // 登録された鍵で実際に署名呼び出しができるか確認する
                match rpc(&url, Some(&seed), "tools/list", serde_json::json!({})) {
                    Ok(r) => {
                        let n = r.get("tools").and_then(|t| t.as_array()).map(|a| a.len()).unwrap_or(0);
                        println!("paired: key registered and verified (tools/list returned {} tools)", n);
                    }
                    Err(e) => {
                        eprintln!("paired, but verification call failed: {}", e);
                        std::process::exit(1);
                    }
                }
            }
            "denied" => {
                eprintln!("pairing was denied on the PC");
                std::process::exit(1);
            }
            "expired" => {
                eprintln!("pairing expired before approval");
                std::process::exit(1);
            }
            _ => {
                eprintln!("pairing timed out waiting for approval");
                std::process::exit(1);
            }
        }
        return;
    }

    // --- health: 鍵があれば署名して詳細 (名前・版・モード) まで
    // 返してもらう。無ければ無認証の生存確認のみ ---
    if positional[0] == "health" {
        let health_url = url.replace("/mcp", "/health");
        let mut headers: Vec<(&str, String)> = Vec::new();
        if let Ok(seed) = read_seed(&key_file) {
            let ts = now_secs();
            let (pub_b64, sig_b64) = auth::sign(&seed, ts, "GET", "/health", b"");
            headers.push(("X-Key-Id", pub_b64));
            headers.push(("X-Signature", sig_b64));
            headers.push(("X-Timestamp", ts.to_string()));
        }
        match http_raw(&health_url, "GET", &headers, b"") {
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
