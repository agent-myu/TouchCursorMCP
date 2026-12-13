//! ペアリング (初回の鍵登録, Bluetooth 式) の受付まわり。

use base64::{engine::general_purpose::STANDARD, Engine};
use touchcursor_mcp::auth;

use crate::picker;
use crate::rpc::{rpc_error, rpc_result};
use crate::state::{log_line, PairStatus, Pairing, Shared};


// ---------- ペアリング (初回の鍵登録, Bluetooth 式) ----------


/// ペアリングを受け付けられる状態か:
/// (a) 鍵がまだ 1 つも登録されていない、または
/// (b) 持ち主がピッカー窓から受付を有効化 (120 秒) している
pub fn pairing_available(shared: &Shared) -> bool {
    if shared.keys.lock().unwrap().is_empty() {
        return true;
    }
    shared
        .pairing_armed_until
        .lock()
        .unwrap()
        .map(|t| std::time::Instant::now() < t)
        .unwrap_or(false)
}

/// ペアリングが拒否・期限切れになったらクールダウンを開始する。
/// この間 pair_request は受け付けない (ダイアログの連打や、名前を
/// 変えての再試行を抑える)
pub fn begin_pairing_cooldown(shared: &Shared) {
    *shared.pairing_cooldown_until.lock().unwrap() =
        Some(std::time::Instant::now() + std::time::Duration::from_secs(60));
    log_line("pairing cooldown: requests refused for 60s (after denial/expiry)");
}

/// クールダウン中かどうか
pub fn pairing_in_cooldown(shared: &Shared) -> bool {
    shared
        .pairing_cooldown_until
        .lock()
        .unwrap()
        .map(|t| std::time::Instant::now() < t)
        .unwrap_or(false)
}

/// 署名リプレイ対策: 検証済みの (key_id, 署名) の組を記録し、
/// 同じ組が再び来たら false を返す。記録は署名の有効窓 (±120 秒) を
/// 十分に覆う 300 秒保持し、古いものはその場で掃除する
pub fn check_and_record_signature(shared: &Shared, key_id: &str, signature: &str) -> bool {
    let entry = format!("{}\n{}", key_id.trim(), signature.trim());
    let now = std::time::Instant::now();
    let mut seen = shared.seen_signatures.lock().unwrap();
    seen.retain(|(_, at)| now.duration_since(*at) < std::time::Duration::from_secs(300));
    if seen.iter().any(|(e, _)| *e == entry) {
        return false;
    }
    // 上限キャップ: 300 秒窓でも無制限に溜めない。溢れたら
    // 古いものから落とす (拒否にすると正規クライアントまで
    // 締め出されるため)
    const MAX_SEEN_SIGNATURES: usize = 4096;
    if seen.len() >= MAX_SEEN_SIGNATURES {
        let drop = seen.len() + 1 - MAX_SEEN_SIGNATURES;
        seen.drain(..drop);
    }
    seen.push((entry, now));
    true
}

pub fn pair_request_rpc(shared: &Shared, req: &serde_json::Value, peer: &str) -> serde_json::Value {
    let id = req.get("id").cloned().unwrap_or(serde_json::Value::Null);
    let params = req.get("params").cloned().unwrap_or(serde_json::json!({}));
    if pairing_in_cooldown(shared) {
        log_line(&format!("pairing request refused (cooldown) from {}", peer));
        return rpc_error(id, -32000, "pairing is in cooldown after a denial or expiry: try again in a minute");
    }
    if !pairing_available(shared) {
        return rpc_error(id, -32000, "pairing is not available: register a key first, or arm pairing from the TouchCursorMCP window");
    }
    // 表示名は承認ダイアログとログに出るため、制御文字・
    // 改行・BiDi 制御文字を取り除く (M-5)
    let name: String = touchcursor_mcp::netprofile::sanitize_display_name(
        params.get("name").and_then(|v| v.as_str()).unwrap_or(""),
        64,
    );
    let pub_text = params.get("public_key").and_then(|v| v.as_str()).unwrap_or("");
    let Some(key) = auth::parse_one_key(pub_text) else {
        return rpc_error(id, -32602, "invalid public_key");
    };
    let nonce_text = params.get("nonce").and_then(|v| v.as_str()).unwrap_or("");
    let Ok(nonce_raw) = STANDARD.decode(nonce_text) else {
        return rpc_error(id, -32602, "invalid nonce (base64 expected)");
    };
    let Ok(client_nonce): Result<[u8; 16], _> = nonce_raw.try_into() else {
        return rpc_error(id, -32602, "nonce must be 16 bytes");
    };
    // サーバ nonce と pairing_id は OS の乱数から (getrandom は Windows では
    // BCryptGenRandom が裏側)
    let mut server_nonce = [0u8; 16];
    let mut id_bytes = [0u8; 16];
    if getrandom::fill(&mut server_nonce).is_err() || getrandom::fill(&mut id_bytes).is_err() {
        return rpc_error(id, -32000, "random source unavailable");
    }
    let pairing_id: String = id_bytes.iter().map(|b| format!("{:02x}", b)).collect();
    let code = auth::pairing_code(&key.to_bytes(), &client_nonce, &server_nonce);
    let mut stale_expired = false;
    {
        let mut g = shared.pairing.lock().unwrap();
        if let Some(p) = g.as_mut() {
            if p.status == PairStatus::Pending {
                if std::time::Instant::now() <= p.expires_at {
                    return rpc_error(id, -32001, "pairing already in progress");
                }
                // 前の要求が期限切れのまま残っていた: 期限切れとして
                // 確定させ、クールダウンに入る (この要求は受けない)
                p.status = PairStatus::Expired;
                p.finished_at = Some(std::time::Instant::now());
                stale_expired = true;
            }
        }
        if !stale_expired {
            // 終わった記録はここで掃除して新しい要求に置き換える
            *g = Some(Pairing {
                id: pairing_id.clone(),
                name: name.clone(),
                peer: peer.to_string(),
                key,
                code: code.clone(),
                server_nonce,
                expires_at: std::time::Instant::now() + std::time::Duration::from_secs(120),
                status: PairStatus::Pending,
                finished_at: None,
            });
        }
    }
    if stale_expired {
        log_line("pairing expired (no response within 120s)");
        begin_pairing_cooldown(shared);
        return rpc_error(id, -32000, "pairing is in cooldown after a denial or expiry: try again in a minute");
    }
    log_line(&format!(
        "pairing request from \"{}\" ({}, key {})",
        name,
        peer,
        auth::fingerprint(&key)
    ));
    // ダイアログ表示は GUI スレッドへ依頼する (HTTP はブロックしない)
    picker::notify_pairing();
    rpc_result(
        id,
        serde_json::json!({
            "pairing_id": pairing_id,
            "server_nonce": STANDARD.encode(server_nonce),
            "code": code,
            "expires_in": 120
        }),
    )
}

pub fn pair_status_rpc(shared: &Shared, req: &serde_json::Value) -> serde_json::Value {
    let id = req.get("id").cloned().unwrap_or(serde_json::Value::Null);
    let params = req.get("params").cloned().unwrap_or(serde_json::json!({}));
    let want = params.get("pairing_id").and_then(|v| v.as_str()).unwrap_or("");
    let mut g = shared.pairing.lock().unwrap();
    // 終了から時間が経った記録は掃除する
    if let Some(p) = g.as_ref() {
        if let Some(fin) = p.finished_at {
            if fin.elapsed() > std::time::Duration::from_secs(300) {
                *g = None;
            }
        }
    }
    let Some(p) = g.as_mut() else {
        return rpc_error(id, -32602, "unknown pairing_id");
    };
    if p.id != want {
        return rpc_error(id, -32602, "unknown pairing_id");
    }
    let mut just_expired = false;
    if p.status == PairStatus::Pending && std::time::Instant::now() > p.expires_at {
        p.status = PairStatus::Expired;
        p.finished_at = Some(std::time::Instant::now());
        just_expired = true;
    }
    let status = match p.status {
        PairStatus::Pending => "pending",
        PairStatus::Approved => "approved",
        PairStatus::Denied => "denied",
        PairStatus::Expired => "expired",
    };
    drop(g);
    if just_expired {
        log_line("pairing expired (no response within 120s)");
        begin_pairing_cooldown(shared);
    }
    rpc_result(id, serde_json::json!({"status": status}))
}
