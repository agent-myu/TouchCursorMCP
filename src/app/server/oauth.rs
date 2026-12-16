//! 公開口の OAuth 2.1 / Discovery 経路。
//! 呼び出し順序 (Bearer チェックより前か後か) は mod.rs の
//! handle_conn パイプラインが決める。ここは応答を書いて
//! 戻るだけ。

use std::io::Write;
use std::net::TcpStream;

use base64::Engine;
use touchcursor_mcp::netprofile::ListenerProfile;

use crate::auth::oauth::*;
use crate::state::{log_line, Shared};

use super::{find_header, now_unix_secs, respond_cors, respond_extra, HttpRequest, CORS_HEADERS};

/// DCR 枠枯渇の拒否ログのレート制限の状態。枠が埋まって
/// 正規クライアントが登録できない状態にログで気づけるよう
/// 出すが、連打でログが流れないよう窓方式でまとめる
static DCR_REFUSAL_LOG: std::sync::Mutex<touchcursor_mcp::netprofile::RefusalLog> =
    std::sync::Mutex::new(touchcursor_mcp::netprofile::RefusalLog::new());

/// CORS プリフライトと Discovery。Bearer チェックより前に
/// 処理する (handle_conn の順序が不変条件)。処理したら true。
pub(super) fn handle_preflight_and_discovery(
    stream: &mut TcpStream,
    profile: &ListenerProfile,
    req: &HttpRequest<'_>,
) -> bool {
// CORS プリフライト: ブラウザ上のクライアントが /oauth/* と
// Discovery を叩く前の OPTIONS。認証は要らない (実リクエスト
// 側で Bearer / 承認ダイアログが守る)
if profile.is_public && req.method == "OPTIONS"
    && (req.path_only.starts_with("/oauth/") || req.path_only.starts_with("/.well-known/"))
{
    respond_extra(stream, "204 No Content", b"", "text/plain",
        &format!("{}Access-Control-Max-Age: 600\r\n", CORS_HEADERS));
    return true;
}
if profile.is_public && req.method == "GET" && (req.path_only == "/.well-known/oauth-protected-resource" || req.path_only == "/.well-known/oauth-authorization-server") {
    // Host は base URL へそのまま埋め込むので、形を絞る
    let host = find_header(req.headers, "host").trim().to_string();
    if !touchcursor_mcp::netprofile::valid_host_header(&host) {
        respond_cors(stream, "400 Bad Request", b"invalid host", "text/plain");
        return true;
    }
    let base = format!("https://{}", host);
    let body = if req.path_only.contains("protected") {
        serde_json::json!({"resource": format!("{}/mcp", base), "authorization_servers": [base]})
    } else {
        serde_json::json!({"issuer": base, "authorization_endpoint": format!("{}/oauth/authorize", base), "token_endpoint": format!("{}/oauth/token", base), "registration_endpoint": format!("{}/oauth/register", base), "response_types_supported": ["code"], "grant_types_supported": ["authorization_code"], "code_challenge_methods_supported": ["S256"]})
    };
    respond_cors(stream, "200 OK", body.to_string().as_bytes(), "application/json");
    return true;
}
    false
}

/// /oauth/* 本体 (register / authorize / token)。
/// 本文の読み取りと上限チェックは handle_conn 側で済んでいる。
pub(super) fn handle_oauth(
    shared: &Shared,
    stream: &mut TcpStream,
    req: &HttpRequest<'_>,
) {
    let (method, path_only, query, body, peer) =
        (req.method, req.path_only, req.query, req.body, req.peer);
    if method == "POST" && path_only == "/oauth/register" {
        let v: serde_json::Value = serde_json::from_slice(body).unwrap_or(serde_json::json!({}));
        let name = normalize_client_name(v.get("client_name").and_then(|x| x.as_str()));
        let redirects: Vec<String> = v.get("redirect_uris").and_then(|x| x.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect()).unwrap_or_default();
        if redirects.is_empty() || redirects.len() > MAX_REDIRECT_URIS || !redirects.iter().all(|u| valid_redirect(u)) {
            respond_cors(stream, "400 Bad Request", b"{\"error\":\"invalid_redirect_uri\"}", "application/json"); return;
        }
        let Some(id) = touchcursor_mcp::netprofile::generate_token() else { respond_cors(stream, "500 Internal Server Error", b"error", "text/plain"); return; };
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
            let now_secs = now_unix_secs();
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
            respond_cors(stream, "400 Bad Request", b"{\"error\":\"too_many_clients\"}", "application/json"); return;
        }
        let body = serde_json::json!({"client_id": id, "client_name": name, "redirect_uris": redirects});
        log_line(&format!("oauth register: {}", name)); respond_cors(stream, "201 Created", body.to_string().as_bytes(), "application/json"); return;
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
                _ => { respond_cors(stream, "400 Bad Request", b"invalid client/redirect", "text/plain"); return; }
            }
        };
        if challenge.is_empty() || method_q != "S256" {
            respond_cors(stream, "400 Bad Request", b"PKCE S256 required", "text/plain"); return;
        }
        // 拒否直後のクールダウン中はダイアログを出さない
        // (連打でうっかり承認させる手口への対策)
        if authorize_in_cooldown() {
            log_line(&format!("oauth authorize refused: cooldown ({} from {})", client_name, peer));
            respond_cors(stream, "429 Too Many Requests", b"cooldown", "text/plain"); return;
        }
        let Some(busy_guard) = AuthorizeBusyGuard::try_acquire() else { respond_cors(stream, "429 Too Many Requests", b"busy", "text/plain"); return; };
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
            respond_cors(stream, "403 Forbidden", b"denied", "text/plain"); return;
        }
        let Some(code) = touchcursor_mcp::netprofile::generate_token() else { respond_cors(stream, "500 Internal Server Error", b"error", "text/plain"); return; };
        CODES.lock().unwrap().get_or_insert_with(Default::default).insert(code.clone(), Code { client_id: cid, challenge, redirect: redirect.clone(), expires: now() + 60 });
        let sep = if redirect.contains('?') { "&" } else { "?" }; let loc = format!("{}{}code={}&state={}", redirect, sep, code, urlencode(&state));
        log_line(&format!("oauth authorize: {}", client_name)); let head = format!("HTTP/1.1 302 Found\r\nLocation: {}\r\n{}Content-Length: 0\r\nConnection: close\r\n\r\n", loc, CORS_HEADERS);
        let _ = stream.write_all(head.as_bytes()); return;
    }
    if method == "POST" && path_only == "/oauth/token" {
        let text = String::from_utf8_lossy(&body).to_string();
        let code = form_param(&text, "code").unwrap_or_default();
        let verifier = form_param(&text, "code_verifier").unwrap_or_default();
        if form_param(&text, "grant_type").as_deref() != Some("authorization_code") || verifier.len() < 43 { respond_cors(stream, "400 Bad Request", b"{\"error\":\"invalid_request\"}", "application/json"); return; }
        let entry = CODES.lock().unwrap().as_mut().and_then(|m| m.remove(&code));
        let Some(entry) = entry else { respond_cors(stream, "400 Bad Request", b"{\"error\":\"invalid_grant\"}", "application/json"); return; };
        if form_param(&text, "redirect_uri").as_deref() != Some(entry.redirect.as_str()) || form_param(&text, "client_id").as_deref() != Some(entry.client_id.as_str()) { respond_cors(stream, "400 Bad Request", b"{\"error\":\"invalid_grant\"}", "application/json"); return; }
        if entry.expires < now() { respond_cors(stream, "400 Bad Request", b"{\"error\":\"expired\"}", "application/json"); return; }
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(verifier.as_bytes());
        let calc = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest);
        if calc != entry.challenge { respond_cors(stream, "400 Bad Request", b"{\"error\":\"invalid_verifier\"}", "application/json"); return; }
        let raw_client_name = CLIENTS.lock().unwrap().as_ref().and_then(|m| m.get(&entry.client_id)).map(|c| c.name.clone()).unwrap_or_else(|| "oauth".into());
        let client_name = touchcursor_mcp::shell::sanitize_token_name_brackets(&raw_client_name);
        let Some(token) = touchcursor_mcp::netprofile::generate_token() else { respond_cors(stream, "500 Internal Server Error", b"error", "text/plain"); return; };
        let hash = touchcursor_mcp::netprofile::hash_token(&token);
        shared.tokens.lock().unwrap().push(touchcursor_mcp::authledger::TokenEntry { name: client_name, token_hash: hash, added_at: touchcursor_mcp::authledger::format_added_at(now() as i64), source: "oauth".into(), shell_user: None });
        let keys = shared.keys.lock().unwrap().clone();
        let toks = shared.tokens.lock().unwrap().clone();
        crate::config::persist_auth(&keys, &toks);
        let body = serde_json::json!({"access_token": token, "token_type": "Bearer"});
        log_line("oauth token issued"); respond_cors(stream, "200 OK", body.to_string().as_bytes(), "application/json"); return;
    }
    respond_cors(stream, "404 Not Found", b"not found", "text/plain"); return;
}
