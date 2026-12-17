//! GET /health と POST /mcp (署名検証・ペアリング・RPC)。
//! 呼び出し順序 (Bearer / Origin / 本文上限との前後) は
//! mod.rs の handle_conn パイプラインが決める。

use std::net::TcpStream;

use base64::{engine::general_purpose::STANDARD, Engine};
use touchcursor_mcp::auth;
use touchcursor_mcp::netprofile::ListenerProfile;

use crate::auth::pairing::{check_and_record_signature, pair_request_rpc, pair_status_rpc};
use crate::state::{set_caller_label, Shared};
use crate::tools::{call_tool, tools_list};

use super::{find_header, log_auth_failure, now_unix_secs, respond, HttpRequest};

// ---------- HTTP / JSON-RPC ----------

/// 認証済みの呼び出し元。tools/list の出し分けや exec の認可に使う
#[derive(Clone, Debug)]
pub enum Caller {
    Key {
        #[allow(dead_code)]
        key_id: String,
        #[allow(dead_code)]
        name: String,
    },
    Bearer {
        token_id: String,
        name: String,
        shell_user: Option<String>,
    },
}

fn negotiate_protocol_version(req: &serde_json::Value) -> &'static str {
    let want = req.pointer("/params/protocolVersion").and_then(|v| v.as_str()).unwrap_or("");
    match want {
        "2025-06-18" => "2025-06-18",
        "2025-03-26" => "2025-03-26",
        _ => "2024-11-05",
    }
}

pub fn handle_rpc(shared: &Shared, caller: &Caller, req: &serde_json::Value) -> Option<serde_json::Value> {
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
        "tools/list" => tools_list(shared, caller),
        "tools/call" => {
            let params = req.get("params").cloned().unwrap_or(serde_json::json!({}));
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(serde_json::json!({}));
            call_tool(shared, caller, name, &args)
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


/// GET /health。詳細 (名前・版・モード) は認証が通ったときだけ。
pub(super) fn handle_health(
    shared: &Shared,
    stream: &mut TcpStream,
    profile: &ListenerProfile,
    req: &HttpRequest<'_>,
    bearer_name: Option<&str>,
) {
    // 生存確認。素性 (名前・版・起動モード) は認証が通った
    // ときだけ返す (C1): 標準口は既定で全インターフェース
    // 待ち受けなので、無認証で版数を出すと LAN から古い版を
    // 使っていることが分かってしまう。認証は Bearer (公開口)
    // か、登録鍵による署名 (標準口。署名対象は通常どおり
    // "時刻\nGET\n/health\n空本文の SHA-256")。読み取り専用で
    // 返る情報も版数だけなので、リプレイ記録はしない
    // (時刻窓 120 秒の検証のみ)。署名が通らなければ無認証と
    // 同じ扱いで、詳細は出さない
    let signed = profile.allow_signature && !find_header(req.headers, "x-signature").trim().is_empty() && {
        let keys: Vec<_> = shared.keys.lock().unwrap().iter().map(|e| e.key).collect();
        let now = now_unix_secs() as i64;
        let ts: i64 = find_header(req.headers, "x-timestamp").parse().unwrap_or(0);
        !keys.is_empty()
            && auth::verify(
                &keys,
                &find_header(req.headers, "x-key-id"),
                &find_header(req.headers, "x-signature"),
                ts,
                req.method,
                req.path,
                b"",
                now,
            )
    };
    if profile.is_public && bearer_name.is_none() && !signed {
        respond(stream, "401 Unauthorized", b"unauthorized", "text/plain");
        return;
    }
    let body = if bearer_name.is_some() || signed {
        serde_json::json!({
            "ok": true,
            "name": "TouchCursorMCP",
            "version": env!("CARGO_PKG_VERSION"),
            "mode": if shared.standalone { "standalone" } else { "companion" },
        })
    } else {
        serde_json::json!({"ok": true})
    };
    respond(stream, "200 OK", body.to_string().as_bytes(), "application/json");
}

/// POST /mcp 本体 (署名検証・ペアリング・RPC 実行)。
/// 本文の読み取りと上限チェックは handle_conn 側で済んでいる。
pub(super) fn handle_mcp_post(
    shared: &Shared,
    stream: &mut TcpStream,
    profile: &ListenerProfile,
    req: &HttpRequest<'_>,
    has_signature: bool,
    bearer_auth: Option<&super::BearerAuth>,
) {
    // 署名のある経路では、JSON パースより先に署名検証と
    // リプレイ判定を済ませる (M-4 追補: ダミーの X-Signature
    // で 1MB 上限だけ素通りして未認証 JSON 展開を走らせる
    // 経路を閉じる。検証は生の本文だけでできる)。
    // 署名の無い経路は本文が 4KB 上限なので、先にパースして
    // ペアリングだけを受け、それ以外は 401 で落とす
    let mut key_caller: Option<Caller> = None;
    if has_signature && profile.allow_signature {
        // 検証と Caller::Key 構築で同一スナップショットを使い、鍵更新の TOCTOU を防ぐ
        let key_entries = shared.keys.lock().unwrap().clone();
        let keys: Vec<_> = key_entries.iter().map(|e| e.key).collect();
        if keys.is_empty() {
            respond(stream, "503 Service Unavailable", b"no authorized keys configured", "text/plain");
            return;
        }
        let now = now_unix_secs() as i64;
        let ts: i64 = find_header(req.headers, "x-timestamp").parse().unwrap_or(0);
        let verified = auth::verify(
            &keys,
            &find_header(req.headers, "x-key-id"),
            &find_header(req.headers, "x-signature"),
            ts,
            req.method,
            req.path,
            req.body,
            now,
        );
        if !verified {
            // 認証失敗は監査ログに残す (未知の鍵か、署名/時刻の不一致か)
            let presented: Option<[u8; 32]> = STANDARD
                .decode(find_header(req.headers, "x-key-id").trim())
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
            let kid_prefix = touchcursor_mcp::netprofile::sanitize_for_log(&find_header(req.headers, "x-key-id"), 8);
            log_auth_failure(&format!("{} (key-id {}...)", why, kid_prefix));
            respond(stream, "401 Unauthorized", b"unauthorized", "text/plain");
            return;
        }
        {
            let kid = find_header(req.headers, "x-key-id");
            if let Ok(raw) = STANDARD.decode(kid.trim()) {
                if let Ok(arr) = <[u8; 32]>::try_from(raw.as_slice()) {
                    if let Some(e) = key_entries.iter().find(|e| e.key.to_bytes() == arr) {
                        set_caller_label(&e.name);
                        key_caller = Some(Caller::Key {
                            key_id: STANDARD.encode(arr),
                            name: e.name.clone(),
                        });
                    }
                }
            }
        }
        if key_caller.is_none() {
            log_auth_failure(&format!("verified key lookup failed (from {})", req.peer));
            respond(stream, "401 Unauthorized", b"unauthorized", "text/plain");
            return;
        }
        // 署名リプレイ対策: 検証に通っても、同一署名の再送は拒否する
        if !check_and_record_signature(shared, &find_header(req.headers, "x-key-id"), &find_header(req.headers, "x-signature")) {
            log_auth_failure(&format!("replayed signature rejected (from {})", req.peer));
            respond(stream, "401 Unauthorized", b"replayed signature", "text/plain");
            return;
        }
    }
    let peer = req.peer;
    let Ok(req) = serde_json::from_slice::<serde_json::Value>(req.body) else {
        respond(stream, "400 Bad Request", b"bad json", "text/plain");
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
            respond(stream, "200 OK", &bytes, "application/json");
            return;
        }
        let res = if rpc_method == "pair_request" {
            pair_request_rpc(shared, &req, &peer)
        } else {
            pair_status_rpc(shared, &req)
        };
        let bytes = serde_json::to_vec(&res).unwrap_or_default();
        respond(stream, "200 OK", &bytes, "application/json");
        return;
    }
    let caller = match (key_caller, bearer_auth) {
        (Some(c), _) => c,
        (None, Some(b)) => {
            let shell_user = b
                .shell_user
                .as_deref()
                .map(|u| u.trim().to_string())
                .filter(|u| touchcursor_mcp::shell::is_valid_shell_target(u));
            let display_name = touchcursor_mcp::shell::format_token_display_name(
                &b.name,
                shell_user.as_deref(),
            );
            Caller::Bearer {
                token_id: b.token_hash.clone(),
                name: display_name,
                shell_user,
            }
        }
        (None, None) => {
        // 署名なしでペアリング以外は受けない。鍵が未登録の間は
        // 従来どおり 503 で「まず鍵を登録せよ」と分かる形にする
        if shared.keys.lock().unwrap().is_empty() {
            respond(stream, "503 Service Unavailable", b"no authorized keys configured", "text/plain");
        } else {
            log_auth_failure(&format!("unsigned request rejected (from {})", peer));
            respond(stream, "401 Unauthorized", b"unauthorized", "text/plain");
        }
            return;
        }
    };
    match handle_rpc(shared, &caller, &req) {
        Some(res) => {
            let bytes = serde_json::to_vec(&res).unwrap_or_default();
            respond(stream, "200 OK", &bytes, "application/json");
        }
        None => {
            respond(stream, "202 Accepted", b"", "text/plain");
        }
    }
}
