//! HTTP / JSON-RPC の待ち受けと振り分け。

use std::io::{BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;

use base64::{engine::general_purpose::STANDARD, Engine};
use touchcursor_mcp::auth;
use touchcursor_mcp::netprofile::{token_matches, ListenerProfile};

use crate::pairing::{check_and_record_signature, pair_request_rpc, pair_status_rpc};
use crate::state::{log_line, set_caller_label, set_log_prefix_mcp, Shared, LOG_EDIT_HWND};
use crate::tools::{call_tool, tools_list};


// ---------- HTTP / JSON-RPC ----------

fn negotiate_protocol_version(req: &serde_json::Value) -> &'static str {
    let want = req.pointer("/params/protocolVersion").and_then(|v| v.as_str()).unwrap_or("");
    match want {
        "2025-06-18" => "2025-06-18",
        "2025-03-26" => "2025-03-26",
        _ => "2024-11-05",
    }
}

pub fn handle_rpc(shared: &Shared, req: &serde_json::Value) -> Option<serde_json::Value> {
    let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let id = req.get("id").cloned().unwrap_or(serde_json::Value::Null);
    if method.starts_with("notifications/") {
        return None; // 通知には返事しない
    }
    let result = match method {
        "initialize" => serde_json::json!({
            "protocolVersion": negotiate_protocol_version(req),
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
const CORS_HEADERS: &str = "Access-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type, Authorization\r\nAccess-Control-Expose-Headers: WWW-Authenticate\r\n";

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

/// DCR 枠枯渇の拒否ログのレート制限の状態。枠が埋まって
/// 正規クライアントが登録できない状態にログで気づけるよう
/// 出すが、連打でログが流れないよう窓方式でまとめる
static DCR_REFUSAL_LOG: std::sync::Mutex<touchcursor_mcp::netprofile::RefusalLog> =
    std::sync::Mutex::new(touchcursor_mcp::netprofile::RefusalLog::new());

/// 認証失敗ログのレート制限の状態 (M-5)。署名なし・不正署名の
/// 連打で監査ログが流れないよう、拒否ログと同じ窓方式で
/// まとめる
static AUTH_FAILURE_LOG: std::sync::Mutex<touchcursor_mcp::netprofile::RefusalLog> =
    std::sync::Mutex::new(touchcursor_mcp::netprofile::RefusalLog::new());

/// 認証失敗をレート制限付きでログに出す。detail は呼び出し側で
/// サニタイズ済みの文字列を渡すこと
fn log_auth_failure(detail: &str) {
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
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
    // 締切までの残り時間を読み取りタイムアウトに設定する。
    // 締切を過ぎていたら false (呼び出し側は接続を打ち切る)
    let arm_deadline = |stream: &TcpStream| -> bool {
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
    };
    let peer = stream
        .peer_addr()
        .map(|a| a.ip().to_string())
        .unwrap_or_default();
    let cloned = match stream.try_clone() {
        Ok(c) => c,
        Err(_) => return,
    };
    let mut reader = BufReader::new(cloned);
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
                    return;
                }
                if !arm_deadline(reader.get_ref()) {
                    return;
                }
                let mut chunk = [0u8; 4096];
                match reader.read(&mut chunk) {
                    Ok(0) => return,
                    Ok(n) => pending.extend_from_slice(&chunk[..n]),
                    Err(_) => return,
                }
            }
            Err(HeadError::TooManyHeaders) => {
                log_line(&format!(
                    "request refused: too many headers (limit {}) from {}",
                    MAX_HEADER_LINES, peer
                ));
                respond(&mut stream, "431 Request Header Fields Too Large", b"too many headers", "text/plain");
                return;
            }
            Err(_) => {
                respond(&mut stream, "400 Bad Request", b"bad request", "text/plain");
                return;
            }
        }
    };
    let method = head.method;
    let path = head.path;
    let headers = head.headers;
    let content_length = head.content_length;
    // 公開口は Bearer 認証のみ: 名前付きトークン (手動発行・
    // OAuth 発行) が合わない接続は、/health を含めて何も
    // 見せずに落とす (存在自体を隠すのが役目)
    let (path_only, query) = match path.split_once('?') { Some((p,q))=>(p.to_string(),q.to_string()), None=>(path.clone(),String::new()) };
    // CORS プリフライト: ブラウザ上のクライアントが /oauth/* と
    // Discovery を叩く前の OPTIONS。認証は要らない (実リクエスト
    // 側で Bearer / 承認ダイアログが守る)
    if profile.bearer_required && method == "OPTIONS"
        && (path_only.starts_with("/oauth/") || path_only.starts_with("/.well-known/"))
    {
        respond_extra(&mut stream, "204 No Content", b"", "text/plain",
            &format!("{}Access-Control-Max-Age: 600\r\n", CORS_HEADERS));
        return;
    }
    if profile.bearer_required && method == "GET" && (path_only == "/.well-known/oauth-protected-resource" || path_only == "/.well-known/oauth-authorization-server") {
        // Host は base URL へそのまま埋め込むので、形を絞る
        let host = headers.iter().find(|(k,_)| k=="host").map(|(_,v)| v.trim().to_string()).unwrap_or_default();
        if !touchcursor_mcp::netprofile::valid_host_header(&host) {
            respond_cors(&mut stream, "400 Bad Request", b"invalid host", "text/plain");
            return;
        }
        let base = format!("https://{}", host);
        let body = if path_only.contains("protected") {
            serde_json::json!({"resource": format!("{}/mcp", base), "authorization_servers": [base]})
        } else {
            serde_json::json!({"issuer": base, "authorization_endpoint": format!("{}/oauth/authorize", base), "token_endpoint": format!("{}/oauth/token", base), "registration_endpoint": format!("{}/oauth/register", base), "response_types_supported": ["code"], "grant_types_supported": ["authorization_code"], "code_challenge_methods_supported": ["S256"]})
        };
        respond_cors(&mut stream, "200 OK", body.to_string().as_bytes(), "application/json");
        return;
    }
    let mut bearer_authed = false;
    if profile.bearer_required {
        let bearer_presented = headers
            .iter()
            .find(|(k, _)| k == "authorization")
            .and_then(|(_, v)| v.trim().strip_prefix("Bearer ").map(|t| t.trim().to_string()))
            .filter(|v| !v.is_empty());
        let token_name = bearer_presented.as_deref().and_then(|t| {
            shared.tokens.lock().unwrap().iter()
                .find(|e| token_matches(t, &e.token_hash))
                .map(|e| e.name.clone())
        });
        bearer_authed = token_name.is_some();
        if let Some(name) = &token_name {
            set_log_prefix_mcp(true);
            // 台帳の手編集等で名前が空でも無名ラベルにしない保険
            set_caller_label(if name.trim().is_empty() { "Bearer" } else { name });
        }
        if !bearer_authed && !path_only.starts_with("/oauth/") {
            // 拒否のたびにログを出すと、インターネット側の
            // スキャンでログ欄とコンソールが埋まってしまう。
            // 最初の 1 件だけ詳細を出し、以降は窓 (60 秒) 内の
            // 件数を数えてサマリにまとめる。method / path は
            // 未検証の入力なので、印字可能 ASCII・長さ上限で
            // サニタイズしてから出す
            use touchcursor_mcp::netprofile::{sanitize_for_log, RefusalLogEvent};
            let now_secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let event = PUBLIC_REFUSAL_LOG.lock().unwrap().on_refusal(now_secs);
            match event {
                RefusalLogEvent::First | RefusalLogEvent::Summary(_) => {
                    let detail = format!(
                        "{} {} from {}",
                        sanitize_for_log(&method, 16),
                        sanitize_for_log(&path, 64),
                        peer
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
            let host = headers.iter().find(|(k,_)| k=="host").map(|(_,v)| v.trim().to_string()).unwrap_or_default();
            if !touchcursor_mcp::netprofile::valid_host_header(&host) {
                respond_cors(&mut stream, "400 Bad Request", b"invalid host", "text/plain");
                return;
            }
            let head = format!("HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Bearer resource_metadata=\"https://{}/.well-known/oauth-protected-resource\"\r\n{}Content-Length: 0\r\nConnection: close\r\n\r\n", host, CORS_HEADERS);
            let _ = stream.write_all(head.as_bytes());
            return;
        }
    }
    if method == "GET" && path == "/health" {
        // 生存確認。素性 (名前・版・起動モード) は認証が通った
        // ときだけ返す (C1): 標準口は既定で全インターフェース
        // 待ち受けなので、無認証で版数を出すと LAN から古い版を
        // 使っていることが分かってしまう。認証は Bearer (公開口)
        // か、登録鍵による署名 (標準口。署名対象は通常どおり
        // "時刻\nGET\n/health\n空本文の SHA-256")。読み取り専用で
        // 返る情報も版数だけなので、リプレイ記録はしない
        // (時刻窓 120 秒の検証のみ)。署名が通らなければ無認証と
        // 同じ扱いで、詳細は出さない
        let header = |name: &str| {
            headers
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        };
        let signed = !profile.bearer_required && !header("x-signature").trim().is_empty() && {
            let keys: Vec<_> = shared.keys.lock().unwrap().iter().map(|e| e.key).collect();
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let ts: i64 = header("x-timestamp").parse().unwrap_or(0);
            !keys.is_empty()
                && auth::verify(
                    &keys,
                    &header("x-key-id"),
                    &header("x-signature"),
                    ts,
                    &method,
                    &path,
                    b"",
                    now,
                )
        };
        let body = if bearer_authed || signed {
            serde_json::json!({
                "ok": true,
                "name": "TouchCursorMCP",
                "version": env!("CARGO_PKG_VERSION"),
                "mode": if shared.standalone { "standalone" } else { "companion" },
            })
        } else {
            serde_json::json!({"ok": true})
        };
        respond(&mut stream, "200 OK", body.to_string().as_bytes(), "application/json");
        return;
    }
    // Origin 検証 (DNS リバインディング防止)。ブラウザ由来の
    // Origin が付いていたら拒否する (標準クライアントは付けない)。
    // ただし公開口の /oauth/* はブラウザ上のクライアントからも
    // 使えるよう免除する (発行は承認ダイアログと PKCE が守る)。
    // /mcp の拒否は維持する
    let oauth_path = profile.bearer_required && path_only.starts_with("/oauth/");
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
    if profile.bearer_required && path_only.starts_with("/oauth/") {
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
    // 公開口では署名検証を通らない経路 (/oauth/*) があるため、
    // ダミーの X-Signature で上限を引き上げられないよう
    // bearer_required の口では has_signature を見ない
    let body_limit = if (!profile.bearer_required && has_signature) || bearer_authed {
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
        if !arm_deadline(reader.get_ref()) {
            return;
        }
        let want = (content_length - body.len()).min(chunk.len());
        match reader.read(&mut chunk[..want]) {
            Ok(0) => return,
            Ok(n) => body.extend_from_slice(&chunk[..n]),
            Err(_) => return,
        }
    }

    if profile.bearer_required && path_only.starts_with("/oauth/") {
        use crate::oauth::*;
        if method == "POST" && path_only == "/oauth/register" {
            let v: serde_json::Value = serde_json::from_slice(&body).unwrap_or(serde_json::json!({}));
            let name = normalize_client_name(v.get("client_name").and_then(|x| x.as_str()));
            let redirects: Vec<String> = v.get("redirect_uris").and_then(|x| x.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect()).unwrap_or_default();
            if redirects.is_empty() || redirects.len() > MAX_REDIRECT_URIS || !redirects.iter().all(|u| valid_redirect(u)) {
                respond_cors(&mut stream, "400 Bad Request", b"{\"error\":\"invalid_redirect_uri\"}", "application/json"); return;
            }
            let Some(id) = touchcursor_mcp::netprofile::generate_token() else { respond_cors(&mut stream, "500 Internal Server Error", b"error", "text/plain"); return; };
            let inserted = {
                let mut map = CLIENTS.lock().unwrap();
                let m = map.get_or_insert_with(Default::default);
                if m.len() >= MAX_CLIENTS {
                    false
                } else {
                    m.insert(id.clone(), Client { name: name.clone(), redirects: redirects.clone() });
                    true
                }
            };
            if !inserted {
                // サイレント拒否だと枠枯渇に気づけないので、
                // レート制限付きでログに出す
                use touchcursor_mcp::netprofile::RefusalLogEvent;
                let now_secs = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let event = DCR_REFUSAL_LOG.lock().unwrap().on_refusal(now_secs);
                match event {
                    RefusalLogEvent::First => log_line(&format!(
                        "oauth register refused: client limit ({}) reached ({} from {})",
                        MAX_CLIENTS, name, peer
                    )),
                    RefusalLogEvent::Summary(n) => log_line(&format!(
                        "oauth register refused: {} refusals in the last {}s (latest: {} from {})",
                        n + 1,
                        touchcursor_mcp::netprofile::REFUSAL_LOG_WINDOW_SECS,
                        name, peer
                    )),
                    RefusalLogEvent::Suppressed => {}
                }
                respond_cors(&mut stream, "400 Bad Request", b"{\"error\":\"too_many_clients\"}", "application/json"); return;
            }
            let body = serde_json::json!({"client_id": id, "client_name": name, "redirect_uris": redirects});
            log_line(&format!("oauth register: {}", name)); respond_cors(&mut stream, "201 Created", body.to_string().as_bytes(), "application/json"); return;
        }
        if method == "GET" && path_only == "/oauth/authorize" {
            let cid = query_param(&query, "client_id").unwrap_or_default();
            let redirect = query_param(&query, "redirect_uri").unwrap_or_default();
            let challenge = query_param(&query, "code_challenge").unwrap_or_default();
            let method_q = query_param(&query, "code_challenge_method").unwrap_or_default();
            let state = query_param(&query, "state").unwrap_or_default();
            let client_name = {
                let map = CLIENTS.lock().unwrap();
                match map.as_ref().and_then(|m| m.get(&cid)) {
                    Some(c) if c.redirects.contains(&redirect) => c.name.clone(),
                    _ => { respond_cors(&mut stream, "400 Bad Request", b"invalid client/redirect", "text/plain"); return; }
                }
            };
            if challenge.is_empty() || method_q != "S256" {
                respond_cors(&mut stream, "400 Bad Request", b"PKCE S256 required", "text/plain"); return;
            }
            // 拒否直後のクールダウン中はダイアログを出さない
            // (連打でうっかり承認させる手口への対策)
            if authorize_in_cooldown() {
                log_line(&format!("oauth authorize refused: cooldown ({} from {})", client_name, peer));
                respond_cors(&mut stream, "429 Too Many Requests", b"cooldown", "text/plain"); return;
            }
            let Some(busy_guard) = AuthorizeBusyGuard::try_acquire() else { respond_cors(&mut stream, "429 Too Many Requests", b"busy", "text/plain"); return; };
            // 名前は自己申告なので、リダイレクト先と接続元も
            // 見せて判断材料にする (serve 経由では接続元は
            // 127.0.0.1 になる)
            let peer_disp = if peer.is_empty() { "不明" } else { &peer };
            let approved = crate::win32::confirm_box(0, &format!(
                "「{}」が接続を要求しています。許可しますか？\n\n名前は自己申告です。\nリダイレクト先: {}\n接続元: {}\n\n許可すると、この名前でトークンが発行されます。",
                client_name, redirect, peer_disp), "TouchCursorMCP");
            drop(busy_guard);
            if !approved {
                // 拒否した相手に DCR の枠を居座らせない
                if let Some(m) = CLIENTS.lock().unwrap().as_mut() {
                    m.remove(&cid);
                }
                begin_authorize_cooldown();
                log_line(&format!("oauth authorize denied: cooldown {}s ({} from {})", AUTHORIZE_COOLDOWN_SECS, client_name, peer));
                respond_cors(&mut stream, "403 Forbidden", b"denied", "text/plain"); return;
            }
            let Some(code) = touchcursor_mcp::netprofile::generate_token() else { respond_cors(&mut stream, "500 Internal Server Error", b"error", "text/plain"); return; };
            CODES.lock().unwrap().get_or_insert_with(Default::default).insert(code.clone(), Code { client_id: cid, challenge, redirect: redirect.clone(), expires: now() + 60 });
            let sep = if redirect.contains('?') { "&" } else { "?" }; let loc = format!("{}{}code={}&state={}", redirect, sep, code, urlencode(&state));
            log_line(&format!("oauth authorize: {}", client_name)); let head = format!("HTTP/1.1 302 Found\r\nLocation: {}\r\n{}Content-Length: 0\r\nConnection: close\r\n\r\n", loc, CORS_HEADERS);
            let _ = stream.write_all(head.as_bytes()); return;
        }
        if method == "POST" && path_only == "/oauth/token" {
            let text = String::from_utf8_lossy(&body).to_string();
            let code = form_param(&text, "code").unwrap_or_default();
            let verifier = form_param(&text, "code_verifier").unwrap_or_default();
            if form_param(&text, "grant_type").as_deref() != Some("authorization_code") || verifier.len() < 43 { respond_cors(&mut stream, "400 Bad Request", b"{\"error\":\"invalid_request\"}", "application/json"); return; }
            let entry = CODES.lock().unwrap().as_mut().and_then(|m| m.remove(&code));
            let Some(entry) = entry else { respond_cors(&mut stream, "400 Bad Request", b"{\"error\":\"invalid_grant\"}", "application/json"); return; };
            if form_param(&text, "redirect_uri").as_deref() != Some(entry.redirect.as_str()) || form_param(&text, "client_id").as_deref() != Some(entry.client_id.as_str()) { respond_cors(&mut stream, "400 Bad Request", b"{\"error\":\"invalid_grant\"}", "application/json"); return; }
            if entry.expires < now() { respond_cors(&mut stream, "400 Bad Request", b"{\"error\":\"expired\"}", "application/json"); return; }
            use sha2::{Digest, Sha256};
            let digest = Sha256::digest(verifier.as_bytes());
            let calc = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest);
            if calc != entry.challenge { respond_cors(&mut stream, "400 Bad Request", b"{\"error\":\"invalid_verifier\"}", "application/json"); return; }
            let client_name = CLIENTS.lock().unwrap().as_ref().and_then(|m| m.get(&entry.client_id)).map(|c| c.name.clone()).unwrap_or_else(|| "oauth".into());
            let Some(token) = touchcursor_mcp::netprofile::generate_token() else { respond_cors(&mut stream, "500 Internal Server Error", b"error", "text/plain"); return; };
            let hash = touchcursor_mcp::netprofile::hash_token(&token);
            shared.tokens.lock().unwrap().push(touchcursor_mcp::authledger::TokenEntry { name: client_name, token_hash: hash, added_at: touchcursor_mcp::authledger::format_added_at(now() as i64) });
            let keys = shared.keys.lock().unwrap().clone();
            let toks = shared.tokens.lock().unwrap().clone();
            crate::config::persist_auth(&keys, &toks);
            let body = serde_json::json!({"access_token": token, "token_type": "Bearer"});
            log_line("oauth token issued"); respond_cors(&mut stream, "200 OK", body.to_string().as_bytes(), "application/json"); return;
        }
        respond_cors(&mut stream, "404 Not Found", b"not found", "text/plain"); return;
    }
    let header = |name: &str| {
        headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    // 署名のある経路では、JSON パースより先に署名検証と
    // リプレイ判定を済ませる (M-4 追補: ダミーの X-Signature
    // で 1MB 上限だけ素通りして未認証 JSON 展開を走らせる
    // 経路を閉じる。検証は生の本文だけでできる)。
    // 署名の無い経路は本文が 4KB 上限なので、先にパースして
    // ペアリングだけを受け、それ以外は 401 で落とす
    if has_signature {
        let keys: Vec<_> = shared.keys.lock().unwrap().iter().map(|e| e.key).collect();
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
            let kid_prefix = touchcursor_mcp::netprofile::sanitize_for_log(&header("x-key-id"), 8);
            log_auth_failure(&format!("{} (key-id {}...)", why, kid_prefix));
            respond(&mut stream, "401 Unauthorized", b"unauthorized", "text/plain");
            return;
        }
        {
            let kid = header("x-key-id");
            if let Ok(raw) = STANDARD.decode(kid.trim()) {
                if let Ok(arr) = <[u8; 32]>::try_from(raw.as_slice()) {
                    if let Some(e) = shared.keys.lock().unwrap().iter().find(|e| e.key.to_bytes() == arr) {
                        set_caller_label(&e.name);
                    }
                }
            }
        }
        // 署名リプレイ対策: 検証に通っても、同一署名の再送は拒否する
        if !check_and_record_signature(&shared, &header("x-key-id"), &header("x-signature")) {
            log_auth_failure(&format!("replayed signature rejected (from {})", peer));
            respond(&mut stream, "401 Unauthorized", b"replayed signature", "text/plain");
            return;
        }
    }
    let Ok(req) = serde_json::from_slice::<serde_json::Value>(&body) else {
        respond(&mut stream, "400 Bad Request", b"bad json", "text/plain");
        return;
    };
    // ペアリングだけは認証なしで受ける (鍵登録そのものが目的なので)。
    // それ以外のメソッドは署名必須 (上の検証を通ったものだけが
    // ここへ来る)。ただしペアリングを受け付けるかどうかは口
    // ごとの方針: 公開口からは受け付けない (鍵の登録は tailnet
    // 側の口からだけ)
    let rpc_method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
    if rpc_method == "pair_request" || rpc_method == "pair_status" {
        if !profile.allow_pairing {
            let res = serde_json::json!({
                "jsonrpc": "2.0",
                "id": req.get("id").cloned().unwrap_or(serde_json::Value::Null),
                "error": {"code": -32000, "message": "pairing is not accepted on this port"}
            });
            let bytes = serde_json::to_vec(&res).unwrap_or_default();
            respond(&mut stream, "200 OK", &bytes, "application/json");
            return;
        }
        let res = if rpc_method == "pair_request" {
            pair_request_rpc(&shared, &req, &peer)
        } else {
            pair_status_rpc(&shared, &req)
        };
        let bytes = serde_json::to_vec(&res).unwrap_or_default();
        respond(&mut stream, "200 OK", &bytes, "application/json");
        return;
    }
    if !has_signature && !bearer_authed {
        // 署名なしでペアリング以外は受けない。鍵が未登録の間は
        // 従来どおり 503 で「まず鍵を登録せよ」と分かる形にする
        if shared.keys.lock().unwrap().is_empty() {
            respond(&mut stream, "503 Service Unavailable", b"no authorized keys configured", "text/plain");
        } else {
            log_auth_failure(&format!("unsigned request rejected (from {})", peer));
            respond(&mut stream, "401 Unauthorized", b"unauthorized", "text/plain");
        }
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

/// 標準口の待ち受け (従来どおり)
pub fn run_server(shared: Arc<Shared>) {
    let profile = ListenerProfile::main(&shared.bind, shared.port);
    serve(shared, profile, true);
}

/// 公開口の待ち受け（標準MCPクライアント用。プロファイルは
/// 127.0.0.1 bind + Bearer 必須 + ペアリング不可)
pub fn run_public_server(shared: Arc<Shared>) {
    let profile = ListenerProfile::public(shared.public_port);
    serve(shared, profile, false);
}

fn serve(shared: Arc<Shared>, profile: ListenerProfile, is_main: bool) {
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
    if profile.bearer_required {
        log_line(&format!(
            "[TouchCursorMCP] listening on {} (public, bearer)",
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
                    let now_secs = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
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
