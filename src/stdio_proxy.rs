//! stdio プロキシ: 標準 MCP クライアント (stdio) から受けた
//! JSON-RPC を、Bearer 付きで公開口 (または指定 URL) へ転送する。
//! 環境変数 TCMCP_URL (既定 http://127.0.0.1:8378/mcp) と
//! TCMCP_BEARER (ゲートトークン) を使う。

use std::io::{BufRead, Read, Write};
use std::net::TcpStream;

pub fn run() {
    let url = std::env::var("TCMCP_URL").unwrap_or_else(|_| "http://127.0.0.1:8378/mcp".into());
    let bearer = std::env::var("TCMCP_BEARER").unwrap_or_default();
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
            _ => {}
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
    let head = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        path, hostport, bearer, body.len()
    );
    stream.write_all(head.as_bytes()).ok()?;
    stream.write_all(body).ok()?;
    let mut resp = String::new();
    stream.read_to_string(&mut resp).ok()?;
    let idx = resp.find("\r\n\r\n")?;
    let payload = resp[idx + 4..].trim().to_string();
    if payload.is_empty() { None } else { Some(payload) }
}
