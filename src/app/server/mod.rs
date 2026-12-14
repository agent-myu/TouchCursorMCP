//! HTTP / JSON-RPC の待ち受けと振り分け。

use std::io::{BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;

use touchcursor_mcp::netprofile::{token_matches, ListenerProfile};

use crate::state::{log_line, set_caller_label, set_log_prefix_mcp, Shared, LOG_EDIT_HWND};

mod mcp;
mod oauth;

#[allow(unused_imports)]
pub use mcp::{handle_rpc, Caller};

/// HTTP ハンドラ群で共有するパース済みリクエスト情報
pub(super) struct HttpRequest<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub path_only: &'a str,
    pub query: &'a str,
    pub headers: &'a [(String, String)],
    pub body: &'a [u8],
    pub peer: &'a str,
}

/// 現在時刻の UNIX 秒 (取得できなければ 0)
pub(super) fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// ヘッダ値の取得 (無ければ空文字)。ヘッダ名は小文字化済み
pub(super) fn find_header(headers: &[(String, String)], name: &str) -> String {
    headers
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.clone())
        .unwrap_or_default()
}


pub fn respond(stream: &mut TcpStream, status: &str, body: &[u8], content_type: &str) {
    respond_extra(stream, status, body, content_type, "")
}

/// 追加ヘッダ付きの応答。`extra` は "名前: 値\r\n" の並び
pub fn respond_extra(stream: &mut TcpStream, status: &str, body: &[u8], content_type: &str, extra: &str) {
    let head = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\n{}Content-Length: {}\r\nConnection: close\r\n\r\n",
        status,
        content_type,
        extra,
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

/// OAuth / Discovery 応答用の CORS ヘッダ。ブラウザ上の MCP
/// クライアントからも /oauth/token 等を使えるようにする。
/// Cookie 等の資格情報は使わず、トークン発行は承認ダイアログ
/// と PKCE で守られているため、Origin は絞らない
pub(super) const CORS_HEADERS: &str = "Access-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type, Authorization\r\nAccess-Control-Expose-Headers: WWW-Authenticate\r\n";

pub fn respond_cors(stream: &mut TcpStream, status: &str, body: &[u8], content_type: &str) {
    respond_extra(stream, status, body, content_type, CORS_HEADERS);
}

/// 本文サイズの上限。これを超える Content-Length は、認証の前に
/// 本文を読まずに切る (巨大な長さを宣言してメモリを食わせる
/// 未認証 DoS への対策)。通常の JSON-RPC は数 KB しかない
pub const MAX_BODY_BYTES: usize = 1024 * 1024;

/// 署名ヘッダの無いリクエストの本文上限 (M-4)。署名なしで
/// 届くのはペアリング要求だけで、本文は数百バイトしかない。
/// 未認証のまま 1MB の JSON を展開させる経路を塞ぐ
pub const MAX_UNSIGNED_BODY_BYTES: usize = 4 * 1024;

/// ヘッダ 1 行の長さ上限と、ヘッダ行数の上限。本文と同じく
/// 未認証で届く入力なので、改行を送り続けてメモリとスレッドを
/// 食わせる接続への対策として上限を設ける (通常のリクエストは
/// 10 行程度・1 行も数百バイトしかない)
pub const MAX_HEADER_LINE_BYTES: usize = 8192;
pub const MAX_HEADER_LINES: usize = 100;

/// ヘッダブロック全体のバイト数上限。分割受信に備えて読み足し
/// ながら貯める方式にしたため、1 行上限 × 行数上限と等価な
/// 総量キャップとして持つ (値が外れたら接続を打ち切る)
pub const MAX_HEADER_BYTES: usize = MAX_HEADER_LINE_BYTES * (MAX_HEADER_LINES + 1);

/// 公開口のヘッダブロック総量上限。インターネット越しに届く
/// 入力なので、標準口よりずっと小さく締める (通常のリクエスト
/// のヘッダは 1KB 程度しかない)
pub const MAX_PUBLIC_HEADER_BYTES: usize = 32 * 1024;

// ヘッダ数の上限は lib 側のパーサ (httphead) と一致させる
const _: () = assert!(MAX_HEADER_LINES == touchcursor_mcp::httphead::MAX_HEADERS);

/// 同時接続 (処理中スレッド) 数の上限。正規のクライアントは
/// 逐次リクエストしか送らないので、これは未認証接続がスレッドを
/// 増やし続けることへの歯止めでしかない。カウンタは口ごとに
/// 分ける: 公開口へのフラッドで標準口 (tailnet) の枠まで
/// 食い潰されないようにするため。公開口の上限は小さめにする
pub const MAX_CONNECTIONS: usize = 32;
pub const MAX_PUBLIC_CONNECTIONS: usize = 8;
static ACTIVE_CONNECTIONS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static ACTIVE_PUBLIC_CONNECTIONS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// 読み取りタイムアウト。標準口は従来どおり 10 秒、公開口は
/// インターネット越しのスロークライアント耐性を上げるため短め
const READ_TIMEOUT_SECS: u64 = 10;
const PUBLIC_READ_TIMEOUT_SECS: u64 = 4;

/// 接続スレッドの冒頭で作る番人。Drop で接続数を 1 つ戻すので、
/// handle_conn がパニックしても枠が消費されたままにならない
struct ConnGuard(&'static std::sync::atomic::AtomicUsize);

impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// 公開口の Bearer 拒否ログのレート制限の状態 (プロセス全体で 1 つ)
static PUBLIC_REFUSAL_LOG: std::sync::Mutex<touchcursor_mcp::netprofile::RefusalLog> =
    std::sync::Mutex::new(touchcursor_mcp::netprofile::RefusalLog::new());

/// 同時接続上限の拒否ログのレート制限の状態 (H-4)。上限に
/// 張り付いた状態で接続が来続けると、拒否のたびにログが
/// 流れてしまうため、拒否ログと同じ窓方式でまとめる。
/// 口ごとに分ける (公開口へのフラッドで標準口の拒否ログが
/// 抑制・合算されないように)
static CONN_REFUSAL_LOG_MAIN: std::sync::Mutex<touchcursor_mcp::netprofile::RefusalLog> =
    std::sync::Mutex::new(touchcursor_mcp::netprofile::RefusalLog::new());
static CONN_REFUSAL_LOG_PUBLIC: std::sync::Mutex<touchcursor_mcp::netprofile::RefusalLog> =
    std::sync::Mutex::new(touchcursor_mcp::netprofile::RefusalLog::new());

/// 認証失敗ログのレート制限の状態 (M-5)。署名なし・不正署名の
/// 連打で監査ログが流れないよう、拒否ログと同じ窓方式で
/// まとめる
static AUTH_FAILURE_LOG: std::sync::Mutex<touchcursor_mcp::netprofile::RefusalLog> =
    std::sync::Mutex::new(touchcursor_mcp::netprofile::RefusalLog::new());

/// 認証失敗をレート制限付きでログに出す。detail は呼び出し側で
/// サニタイズ済みの文字列を渡すこと
pub(super) fn log_auth_failure(detail: &str) {
    let now_secs = now_unix_secs();
    let event = AUTH_FAILURE_LOG.lock().unwrap().on_refusal(now_secs);
    match event {
        touchcursor_mcp::netprofile::RefusalLogEvent::First => {
            log_line(&format!("auth failed: {}", detail))
        }
        touchcursor_mcp::netprofile::RefusalLogEvent::Summary(n) => log_line(&format!(
            "auth failed: {} failures in the last {}s (latest: {})",
            n + 1,
            touchcursor_mcp::netprofile::REFUSAL_LOG_WINDOW_SECS,
            detail
        )),
        touchcursor_mcp::netprofile::RefusalLogEvent::Suppressed => {}
    }
}

/// 締切までの残り時間を読み取りタイムアウトに設定する。
/// 締切を過ぎていたら false (呼び出し側は接続を打ち切る)
fn arm_deadline(stream: &TcpStream, deadline: std::time::Instant) -> bool {
    match touchcursor_mcp::netprofile::deadline_remaining(
        deadline,
        std::time::Instant::now(),
    ) {
        Some(remain) => {
            let _ = stream.set_read_timeout(Some(remain));
            true
        }
        None => false,
    }
}

/// リクエストヘッダを読み切ってパースする。打ち切る場合は
/// 応答済みか無言で None を返す
fn read_request_head(
    stream: &mut TcpStream,
    reader: &mut BufReader<TcpStream>,
    header_cap: usize,
    deadline: std::time::Instant,
    peer: &str,
) -> Option<(touchcursor_mcp::httphead::RequestHead, Vec<u8>)> {
    // ヘッダのパースは httparse に任せる。TCP の分割受信で
    // ヘッダが 1 回の read で届き切らないことがあるため、
    // Partial の間は上限 (行長・総量・行数) の範囲で読み足して
    // 再パースするループにする。Complete の消費バイト数を超えた
    // 分は本文の先頭なので、捨てずに body_prefix として本文の
    // 読み取りへ引き継ぐ
    use touchcursor_mcp::httphead::{parse_request_head, has_overlong_line, HeadError, HeadParse};
    let mut pending: Vec<u8> = Vec::new();
    let (head, body_prefix) = loop {
        match parse_request_head(&pending) {
            Ok(HeadParse::Complete { head, consumed }) => {
                let rest = pending.split_off(consumed);
                break (head, rest);
            }
            Ok(HeadParse::Partial) => {
                if pending.len() > header_cap
                    || has_overlong_line(&pending, MAX_HEADER_LINE_BYTES)
                {
                    return None;
                }
                if !arm_deadline(reader.get_ref(), deadline) {
                    return None;
                }
                let mut chunk = [0u8; 4096];
                match reader.read(&mut chunk) {
                    Ok(0) => return None,
                    Ok(n) => pending.extend_from_slice(&chunk[..n]),
                    Err(_) => return None,
                }
            }
            Err(HeadError::TooManyHeaders) => {
                log_line(&format!(
                    "request refused: too many headers (limit {}) from {}",
                    MAX_HEADER_LINES, peer
                ));
                respond(stream, "431 Request Header Fields Too Large", b"too many headers", "text/plain");
                return None;
            }
            Err(_) => {
                respond(stream, "400 Bad Request", b"bad request", "text/plain");
                return None;
            }
        }
    };
    Some((head, body_prefix))
}

fn is_known_key_id(shared: &Shared, key_b64: &str) -> bool {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let Ok(raw) = STANDARD.decode(key_b64.trim()) else {
        return false;
    };
    let Ok(arr): Result<[u8; 32], _> = raw.try_into() else {
        return false;
    };
    shared
        .keys
        .lock()
        .unwrap()
        .iter()
        .any(|e| e.key.to_bytes() == arr)
}

/// 公開口の Bearer チェック。通れば Some(Some(トークン名))、
/// 署名ヘッダまたは標準口なら Some(None)、拒否応答を書いたら None。
/// /oauth/* は未認証でも通す (承認ダイアログが守る)
fn check_bearer(
    shared: &Shared,
    stream: &mut TcpStream,
    profile: &ListenerProfile,
    req: &HttpRequest<'_>,
) -> Option<Option<String>> {
    let mut bearer_name: Option<String> = None;
    if profile.allow_bearer {
        let bearer_presented = Some(find_header(req.headers, "authorization"))
            .and_then(|v| v.trim().strip_prefix("Bearer ").map(|t| t.trim().to_string()))
            .filter(|v| !v.is_empty());
        let token_name = bearer_presented.as_deref().and_then(|t| {
            shared.tokens.lock().unwrap().iter()
                .find(|e| token_matches(t, &e.token_hash))
                .map(|e| e.name.clone())
        });
        if let Some(name) = token_name {
            set_log_prefix_mcp(true);
            // 台帳の手編集等で名前が空でも無名ラベルにしない保険
            let label = if name.trim().is_empty() { "Bearer".to_string() } else { name };
            set_caller_label(&label);
            bearer_name = Some(label);
        }
        let has_sig = profile.allow_signature
            && !find_header(req.headers, "x-signature").trim().is_empty()
            && is_known_key_id(shared, &find_header(req.headers, "x-key-id"));
        if bearer_name.is_none() && !has_sig && !req.path_only.starts_with("/oauth/") {
            // 拒否のたびにログを出すと、インターネット側の
            // スキャンでログ欄とコンソールが埋まってしまう。
            // 最初の 1 件だけ詳細を出し、以降は窓 (60 秒) 内の
            // 件数を数えてサマリにまとめる。method / path は
            // 未検証の入力なので、印字可能 ASCII・長さ上限で
            // サニタイズしてから出す
            use touchcursor_mcp::netprofile::{sanitize_for_log, RefusalLogEvent};
            let now_secs = now_unix_secs();
            let event = PUBLIC_REFUSAL_LOG.lock().unwrap().on_refusal(now_secs);
            match event {
                RefusalLogEvent::First | RefusalLogEvent::Summary(_) => {
                    let detail = format!(
                        "{} {} from {}",
                        sanitize_for_log(req.method, 16),
                        sanitize_for_log(req.path, 64),
                        req.peer
                    );
                    if let RefusalLogEvent::Summary(n) = event {
                        log_line(&format!(
                            "bearer refused on public port: {} refusals in the last {}s (latest: {})",
                            n + 1,
                            touchcursor_mcp::netprofile::REFUSAL_LOG_WINDOW_SECS,
                            detail
                        ));
                    } else {
                        log_line(&format!("bearer refused on public port: {}", detail));
                    }
                }
                RefusalLogEvent::Suppressed => {}
            }
            // Host は WWW-Authenticate へ埋め込むので、形を絞る
            let host = find_header(req.headers, "host").trim().to_string();
            if !touchcursor_mcp::netprofile::valid_host_header(&host) {
                respond_cors(stream, "400 Bad Request", b"invalid host", "text/plain");
                return None;
            }
            let head = format!("HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Bearer resource_metadata=\"https://{}/.well-known/oauth-protected-resource\"\r\n{}Content-Length: 0\r\nConnection: close\r\n\r\n", host, CORS_HEADERS);
            let _ = stream.write_all(head.as_bytes());
            return None;
        }
    }
    Some(bearer_name)
}

pub fn handle_conn(
    shared: Arc<Shared>,
    mut stream: TcpStream,
    profile: &ListenerProfile,
    timeout_secs: u64,
    header_cap: usize,
) {
    set_log_prefix_mcp(false);
    set_caller_label("");
    // 書き込み側も読み取りと同じ上限で縛る (応答を受け取ら
    // ない接続に接続枠を掴ませ続けない防御の深み)
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(timeout_secs)));
    // リクエスト全体の絶対締切 (H-1: Slowloris 対策)。
    // 読み取りタイムアウトは「1 回の read が止まっている時間」
    // しか縛れないため、少しずつ送り続ける接続は接続枠を
    // 掴んだままになれる。ヘッダ＋本文の受信全体に締切を
    // 設け、各 read の前に残り時間を読み取りタイムアウトへ
    // 設定し直すことで、総受信時間を timeout_secs 以内に縛る
    let deadline =
        std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    let peer = stream
        .peer_addr()
        .map(|a| a.ip().to_string())
        .unwrap_or_default();
    let cloned = match stream.try_clone() {
        Ok(c) => c,
        Err(_) => return,
    };
    let mut reader = BufReader::new(cloned);
    let Some((head, body_prefix)) =
        read_request_head(&mut stream, &mut reader, header_cap, deadline, &peer)
    else {
        return;
    };
    let method = head.method;
    let path = head.path;
    let headers = head.headers;
    let content_length = head.content_length;
    // 公開口は Bearer 認証のみ: 名前付きトークン (手動発行・
    // OAuth 発行) が合わない接続は、/health を含めて何も
    // 見せずに落とす (存在自体を隠すのが役目)
    let (path_only, query) = path.split_once('?').unwrap_or((&path, ""));
    let req = HttpRequest {
        method: &method,
        path: &path,
        path_only,
        query,
        headers: &headers,
        // 本文読み取り前は空のプレースホルダ。本文依存の処理へ渡さない
        body: &[],
        peer: &peer,
    };
    // CORS プリフライトと Discovery は Bearer チェックより前
    if oauth::handle_preflight_and_discovery(&mut stream, profile, &req) {
        return;
    }
    let Some(bearer_name) = check_bearer(&shared, &mut stream, profile, &req) else {
        return;
    };
    if method == "GET" && path == "/health" {
        mcp::handle_health(&shared, &mut stream, profile, &req, bearer_name.as_deref());
        return;
    }
    // Origin 検証 (DNS リバインディング防止)。ブラウザ由来の
    // Origin が付いていたら拒否する (標準クライアントは付けない)。
    // ただし公開口の /oauth/* はブラウザ上のクライアントからも
    // 使えるよう免除する (発行は承認ダイアログと PKCE が守る)。
    // /mcp の拒否は維持する
    let oauth_path = profile.is_public && path_only.starts_with("/oauth/");
    if !oauth_path && headers.iter().any(|(k, v)| k == "origin" && !v.trim().is_empty()) {
        respond(&mut stream, "403 Forbidden", b"origin not allowed", "text/plain");
        return;
    }
    if path == "/mcp" && method != "POST" {
        // Streamable HTTP: SSE / セッション終了を提供しない
        // 場合は 405 が正規
        respond(&mut stream, "405 Method Not Allowed", b"method not allowed", "text/plain");
        return;
    }
    if profile.is_public && path_only.starts_with("/oauth/") {
        // body read below handles
    } else if !(method == "POST" && path == "/mcp") {
        respond(&mut stream, "404 Not Found", b"not found", "text/plain");
        return;
    }
    // 本文の上限チェックは認証より前 (そもそも読まない)。上限を
    // 超えたら本文を読まずに切断する。署名ヘッダが無い
    // リクエスト (ペアリング専用になり得るもの) は上限を
    // 4KB に締める (M-4)
    let has_signature = headers
        .iter()
        .any(|(k, v)| k == "x-signature" && !v.trim().is_empty());
    // 公開口では署名ヘッダの X-Key-Id が登録鍵と一致する場合のみ
    // 本文上限を 1MB に引き上げる (M-4: ダミー署名での DoS 防止)
    let sig_candidate = profile.allow_signature
        && has_signature
        && (!profile.is_public || is_known_key_id(&shared, &find_header(&headers, "x-key-id")));
    let body_limit = if sig_candidate || bearer_name.is_some() {
        MAX_BODY_BYTES
    } else {
        MAX_UNSIGNED_BODY_BYTES
    };
    if content_length > body_limit {
        log_line(&format!(
            "request refused: body too large ({} bytes, limit {}) from {}",
            content_length, body_limit, peer
        ));
        respond(&mut stream, "413 Payload Too Large", b"body too large", "text/plain");
        return;
    }
    // 本文は「ヘッダ読み込み時に先読みしてしまった分
    // (body_prefix) + 残りの追加 read」で Content-Length 分を
    // 揃える。先読み分が Content-Length を超えていたら切り捨て
    // る (応答後に接続を閉じるので余りは捨ててよい)
    let mut body = body_prefix;
    body.truncate(content_length);
    // 本文もチャンク読みで、締切の残り時間を毎回設定し直す
    // (read_exact 一発では途中で締切を再設定できない)
    let mut chunk = [0u8; 16 * 1024];
    while body.len() < content_length {
        if !arm_deadline(reader.get_ref(), deadline) {
            return;
        }
        let want = (content_length - body.len()).min(chunk.len());
        match reader.read(&mut chunk[..want]) {
            Ok(0) => return,
            Ok(n) => body.extend_from_slice(&chunk[..n]),
            Err(_) => return,
        }
    }

    let req = HttpRequest { body: &body, ..req };
    if profile.is_public && path_only.starts_with("/oauth/") {
        oauth::handle_oauth(&shared, &mut stream, &req);
        return;
    }
    mcp::handle_mcp_post(&shared, &mut stream, profile, &req, has_signature, bearer_name.as_deref());
}

/// 標準口の待ち受け (従来どおり)
pub fn run_server(shared: Arc<Shared>) {
    let profile = ListenerProfile::main(&shared.bind, shared.port);
    serve(shared, profile);
}

/// 公開口の待ち受け（標準MCPクライアント用。プロファイルは
/// 127.0.0.1 bind + Bearer 必須 + ペアリング不可)
pub fn run_public_server(shared: Arc<Shared>) {
    let profile = ListenerProfile::public(shared.public_port);
    serve(shared, profile);
}

fn serve(shared: Arc<Shared>, profile: ListenerProfile) {
    let is_main = !profile.is_public;
    let addr = format!("{}:{}", profile.bind, profile.port);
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
                profile.port
            );
            if is_main {
                *shared.server_error.lock().unwrap() = Some(msg.clone());
            }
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
    if profile.is_public {
        log_line(&format!(
            "[TouchCursorMCP] listening on {} (public, bearer+sig)",
            addr
        ));
    } else {
        log_line(&format!("[TouchCursorMCP] listening on {}", addr));
    }
    // 同時接続の枠は口ごとに独立させる (公開口のフラッドで
    // 標準口を巻き込まない)。上限と読み取りタイムアウトも
    // 口ごとに変える
    let (counter, limit, timeout_secs): (
        &'static std::sync::atomic::AtomicUsize,
        usize,
        u64,
    ) = if is_main {
        (&ACTIVE_CONNECTIONS, MAX_CONNECTIONS, READ_TIMEOUT_SECS)
    } else {
        (
            &ACTIVE_PUBLIC_CONNECTIONS,
            MAX_PUBLIC_CONNECTIONS,
            PUBLIC_READ_TIMEOUT_SECS,
        )
    };
    for stream in listener.incoming() {
        match stream {
            Ok(s) => {
                // 同時接続の上限: 数えてから増やすのでは競合する
                // ので、先に増やして上限を超えたら戻して切る
                if counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= limit {
                    counter.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                    // 拒否ログはレート制限する (H-4: 上限に
                    // 張り付いたまま接続が来続けると、ログ欄と
                    // コンソールが拒否行で埋まる)
                    use touchcursor_mcp::netprofile::RefusalLogEvent;
                    let now_secs = now_unix_secs();
                    let refusal_log = if is_main {
                        &CONN_REFUSAL_LOG_MAIN
                    } else {
                        &CONN_REFUSAL_LOG_PUBLIC
                    };
                    let event = refusal_log.lock().unwrap().on_refusal(now_secs);
                    match event {
                        RefusalLogEvent::First => log_line(&format!(
                            "connection refused: too many concurrent connections on {} port (limit {})",
                            profile.name, limit
                        )),
                        // Summary(n) の n は前の窓で抑えた件数。
                        // 拒否ログと揃えて、窓内の総数
                        // (抑えた分＋最初の 1 件) で出す
                        RefusalLogEvent::Summary(n) => log_line(&format!(
                            "connection refused: {} refusals in the last {}s on {} port (too many concurrent connections, limit {})",
                            n + 1,
                            touchcursor_mcp::netprofile::REFUSAL_LOG_WINDOW_SECS,
                            profile.name,
                            limit
                        )),
                        RefusalLogEvent::Suppressed => {}
                    }
                    continue;
                }
                // 読み取りタイムアウト: ヘッダや本文を送り切らない
                // 接続がスレッドを掴んだままにならないようにする。
                // /health やペアリングも含め全経路で効く。
                // handle_conn 側ではこれをリクエスト全体の絶対
                // 締切として扱い、各 read の前に残り時間へ
                // 設定し直す (H-1)
                let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(timeout_secs)));
                let header_cap = if is_main {
                    MAX_HEADER_BYTES
                } else {
                    MAX_PUBLIC_HEADER_BYTES
                };
                let shared = Arc::clone(&shared);
                let profile = profile.clone();
                std::thread::spawn(move || {
                    let _guard = ConnGuard(counter);
                    handle_conn(shared, s, &profile, timeout_secs, header_cap);
                });
            }
            Err(_) => continue,
        }
    }
}
