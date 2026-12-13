//! stdio プロキシ: 標準 MCP クライアント (stdio) から受けた
//! JSON-RPC を、Bearer 付きで公開口 (または指定 URL) へ転送する。
//! 環境変数 TCMCP_URL (既定 http://127.0.0.1:8378/mcp) と
//! TCMCP_BEARER (名前付きトークン) を使う。

use std::io::{BufRead, Read, Write};
use std::net::TcpStream;

pub fn run() {
    let url = std::env::var("TCMCP_URL").unwrap_or_else(|_| "http://127.0.0.1:8378/mcp".into());
    let bearer: String = std::env::var("TCMCP_BEARER").unwrap_or_default().chars().filter(|c| *c != '\r' && *c != '\n').collect::<String>().trim().to_string();
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() { continue; }
        match forward(&url, &bearer, line.as_bytes()) {
            Some(resp) if !resp.is_empty() => {
                let _ = out.write_all(resp.as_bytes());
                let _ = out.write_all(b"\n");
                let _ = out.flush();
            }
            _ => {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) {
                    if let Some(id) = v.get("id") {
                        let err = serde_json::json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,"message":"upstream unavailable"}});
                        let _ = out.write_all(err.to_string().as_bytes());
                        let _ = out.write_all(b"\n");
                        let _ = out.flush();
                    }
                }
            }
        }
    }
}

fn forward(url: &str, bearer: &str, body: &[u8]) -> Option<String> {
    let rest = url.strip_prefix("http://")?;
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/mcp"),
    };
    let mut stream = TcpStream::connect(hostport).ok()?;
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(60)));
    let head = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        path, hostport, bearer, body.len()
    );
    stream.write_all(head.as_bytes()).ok()?;
    stream.write_all(body).ok()?;
    let mut resp = String::new();
    stream.read_to_string(&mut resp).ok()?;
    if !resp.starts_with("HTTP/1.1 200") && !resp.starts_with("HTTP/1.1 202") {
        return None;
    }
    let idx = resp.find("\r\n\r\n")?;
    let payload = resp[idx + 4..].trim().to_string();
    if payload.is_empty() { None } else { Some(payload) }
}
