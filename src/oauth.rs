//! OAuth 2.1 (C5): discovery / DCR / authorize / token
use std::collections::HashMap;
use std::sync::Mutex;

pub struct Client { pub name: String, pub redirects: Vec<String> }
pub struct Code { pub client_id: String, pub challenge: String, pub redirect: String, pub expires: u64 }

/// DCR で受け付けるクライアント登録の上限。枠を埋められても
/// 承認済みトークンの保持者は無影響で、新規登録ができなく
/// なるだけなので、追い出しやレート制限はせず上限で拒否する
pub const MAX_CLIENTS: usize = 10;

pub static CLIENTS: Mutex<Option<HashMap<String, Client>>> = Mutex::new(None);
pub static CODES: Mutex<Option<HashMap<String, Code>>> = Mutex::new(None);

pub fn now() -> u64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) }

pub fn valid_redirect(u: &str) -> bool {
    if u.chars().any(|c| c.is_control() || c == ' ' || c == '@') { return false; }
    u.starts_with("https://") || u.starts_with("http://localhost/") || u.starts_with("http://localhost:") || u == "http://localhost" || u.starts_with("http://127.0.0.1/") || u.starts_with("http://127.0.0.1:") || u == "http://127.0.0.1"
}
pub fn urlencode(s: &str) -> String { s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{:02X}", b) }).collect() }

/// DCR の client_name (クライアント申告) を承認ダイアログ・
/// ログ・台帳 tokens[] に出せる形にする。制御文字・BiDi
/// 制御文字を取り除き、空文字・空白のみなら "client" に
/// フォールバックする (無名トークンを作らない)
pub fn normalize_client_name(raw: Option<&str>) -> String {
    let name = touchcursor_mcp::netprofile::sanitize_display_name(raw.unwrap_or(""), 40);
    let name = name.trim();
    if name.is_empty() { "client".to_string() } else { name.to_string() }
}

static AUTHORIZE_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// authorize 承認ダイアログの同時表示を1件に絞るガード。
/// Drop で解放するので、ダイアログ表示中にパニックしても
/// 再起動まで 429 busy のままにならない
pub struct AuthorizeBusyGuard;

impl AuthorizeBusyGuard {
    pub fn try_acquire() -> Option<Self> {
        if AUTHORIZE_BUSY.swap(true, std::sync::atomic::Ordering::SeqCst) {
            None
        } else {
            Some(Self)
        }
    }
}

impl Drop for AuthorizeBusyGuard {
    fn drop(&mut self) {
        AUTHORIZE_BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// authorize を拒否した後のクールダウン (秒)。ペアリングの
/// 拒否後クールダウンと同じ考え方で、ダイアログ連打による
/// うっかり承認を防ぐ。接続元では分けず全体に効かせる
/// (serve 経由では接続元が一律になるため)
pub const AUTHORIZE_COOLDOWN_SECS: u64 = 60;
static AUTHORIZE_COOLDOWN_UNTIL: Mutex<Option<std::time::Instant>> = Mutex::new(None);

pub fn begin_authorize_cooldown() {
    *AUTHORIZE_COOLDOWN_UNTIL.lock().unwrap() =
        Some(std::time::Instant::now() + std::time::Duration::from_secs(AUTHORIZE_COOLDOWN_SECS));
}

pub fn authorize_in_cooldown() -> bool {
    AUTHORIZE_COOLDOWN_UNTIL
        .lock()
        .unwrap()
        .map(|t| std::time::Instant::now() < t)
        .unwrap_or(false)
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_client_name_falls_back_when_empty() {
        assert_eq!(normalize_client_name(None), "client");
        assert_eq!(normalize_client_name(Some("")), "client");
        assert_eq!(normalize_client_name(Some("   ")), "client");
        assert_eq!(normalize_client_name(Some("\u{202E}")), "client");
    }

    #[test]
    fn normalize_client_name_sanitizes_and_trims() {
        assert_eq!(normalize_client_name(Some("  my client  ")), "my client");
        assert_eq!(normalize_client_name(Some("evil\u{202E}gpj.exe")), "evilgpj.exe");
        assert_eq!(normalize_client_name(Some(&"a".repeat(50))).chars().count(), 40);
    }

    #[test]
    fn authorize_busy_guard_releases_on_drop_and_panic() {
        let guard = AuthorizeBusyGuard::try_acquire().expect("first acquire");
        assert!(AuthorizeBusyGuard::try_acquire().is_none());
        drop(guard);
        let guard = AuthorizeBusyGuard::try_acquire().expect("acquire after drop");
        drop(guard);
        let _ = std::panic::catch_unwind(|| {
            let _guard = AuthorizeBusyGuard::try_acquire().expect("acquire before panic");
            panic!("boom");
        });
        assert!(AuthorizeBusyGuard::try_acquire().is_some());
    }
}
