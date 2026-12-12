//! OAuth 2.1 (C5): discovery / DCR / authorize / token
use std::collections::HashMap;
use std::sync::Mutex;

pub struct Client { pub name: String, pub redirects: Vec<String> }
pub struct Code { pub client_id: String, pub challenge: String, pub redirect: String, pub expires: u64 }

pub static CLIENTS: Mutex<Option<HashMap<String, Client>>> = Mutex::new(None);
pub static CODES: Mutex<Option<HashMap<String, Code>>> = Mutex::new(None);

pub fn now() -> u64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) }

pub fn valid_redirect(u: &str) -> bool {
    if u.chars().any(|c| c.is_control() || c == ' ' || c == '@') { return false; }
    u.starts_with("https://") || u.starts_with("http://localhost/") || u.starts_with("http://localhost:") || u == "http://localhost" || u.starts_with("http://127.0.0.1/") || u.starts_with("http://127.0.0.1:") || u == "http://127.0.0.1"
}
pub fn urlencode(s: &str) -> String { s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{:02X}", b) }).collect() }
pub static AUTHORIZE_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn query_param(q: &str, key: &str) -> Option<String> {
    for part in q.split('&') {
        if let Some((k, v)) = part.split_once('=') {
            if k == key { return Some(urldecode(v)); }
        }
    }
    None
}
pub fn urldecode(s: &str) -> String {
    let mut out = Vec::new(); let b = s.as_bytes(); let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(t) = std::str::from_utf8(&b[i+1..i+3]) { if let Ok(v) = u8::from_str_radix(t, 16) { out.push(v); i += 3; continue; } }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] }); i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}
pub fn form_param(body: &str, key: &str) -> Option<String> { query_param(body, key) }
