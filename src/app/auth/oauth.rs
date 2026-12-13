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

/// redirect_uri 1 件の長さ上限 (バイト)。承認ダイアログの
/// 他の行を画面外へ押し出せない程度に締める
pub const MAX_REDIRECT_URI_LEN: usize = 512;
/// 1 クライアントが登録できる redirect_uris の件数上限
pub const MAX_REDIRECT_URIS: usize = 10;

/// DCR の redirect_uri 検証。https (ホスト部必須) か
/// http://localhost / http://127.0.0.1 のみ。ASCII 限定で
/// BiDi 制御文字等によるダイアログ上のドメイン偽装と
/// Location ヘッダへの非 ASCII 出力を防ぎ、フラグメント
/// (#) は RFC 6749 §3.1.2 に従い禁止する
pub fn valid_redirect(u: &str) -> bool {
    if u.len() > MAX_REDIRECT_URI_LEN || !u.is_ascii() { return false; }
    if u.chars().any(|c| c.is_control() || c == ' ' || c == '@' || c == '#' || c == '\\') { return false; }
    if let Some(rest) = u.strip_prefix("https://") {
        let host_end = rest.find(['/', '?', ':']).unwrap_or(rest.len());
        return host_end > 0;
    }
    for local in ["http://localhost", "http://127.0.0.1"] {
        if u == local { return true; }
        if let Some(rest) = u.strip_prefix(local) {
            return rest.starts_with('/') || rest.starts_with(':');
        }
    }
    false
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
    fn valid_redirect_accepts_normal_uris() {
        assert!(valid_redirect("https://example.com/callback"));
        assert!(valid_redirect("https://example.com:8443/cb?x=1"));
        assert!(valid_redirect("https://example.com"));
        assert!(valid_redirect("http://localhost/callback"));
        assert!(valid_redirect("http://localhost:3000/cb"));
        assert!(valid_redirect("http://localhost"));
        assert!(valid_redirect("http://127.0.0.1:8080/cb"));
        assert!(valid_redirect("http://127.0.0.1"));
    }

    #[test]
    fn valid_redirect_rejects_spoofing_and_broken_uris() {
        // BiDi 制御文字・非 ASCII (ダイアログ偽装 / Location 生出力)
        assert!(!valid_redirect("https://example.com/\u{202E}gpj"));
        assert!(!valid_redirect("https://\u{65e5}\u{672c}.example/cb"));
        // 長さ上限
        assert!(!valid_redirect(&format!("https://example.com/{}", "a".repeat(512))));
        // フラグメント・バックスラッシュ・空白・@・制御文字
        assert!(!valid_redirect("https://example.com/cb#frag"));
        assert!(!valid_redirect("https://example.com\\@evil.example/"));
        assert!(!valid_redirect("https://example.com/c b"));
        assert!(!valid_redirect("https://user@example.com/cb"));
        // ホスト空
        assert!(!valid_redirect("https://"));
        assert!(!valid_redirect("https:///callback"));
        assert!(!valid_redirect("https://?code=1"));
        assert!(!valid_redirect("https://:443/cb"));
        // スキーム・ローカル偽装
        assert!(!valid_redirect("http://example.com/cb"));
        assert!(!valid_redirect("http://localhost.evil.example/cb"));
        assert!(!valid_redirect("http://127.0.0.1.evil.example/cb"));
        assert!(!valid_redirect("javascript:alert(1)"));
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
