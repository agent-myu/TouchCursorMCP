//! F18: 非同期持ち主入力 (`ask` / `ask_result` ツール)。

use std::time::Instant;

use touchcursor_mcp::ask;

use super::{err_logged, tool_text};
use crate::server::Caller;
use crate::state::{log_line, now_unix_secs, request_ask_arrived, Shared};
use crate::win32;

fn owner_id_from_caller(caller: &Caller) -> String {
    match caller {
        Caller::Key { key_id, .. } => format!("key:{}", key_id),
        Caller::Bearer { token_id, .. } => format!("bearer:{}", token_id),
    }
}

pub(super) fn tool_ask(
    shared: &Shared,
    caller: &Caller,
    _scope: &str,
    name: &str,
    args: &serde_json::Value,
) -> serde_json::Value {
    let question_opt = match args.get("question") {
        None | Some(serde_json::Value::Null) => None,
        Some(v) => match v.as_str() {
            Some(s) => Some(s),
            None => return err_logged(name, "ask: question must be a string".into()),
        },
    };
    let question = match ask::validate_question(question_opt) {
        Ok(q) => q,
        Err(e) => return err_logged(name, format!("ask: {}", e)),
    };
    let timeout_ms = ask::clamp_timeout_ms(args.get("timeout_ms").and_then(|v| v.as_i64()));
    let caller_label = ask::normalize_caller_label(&crate::state::caller_label());
    let owner_id = owner_id_from_caller(caller);
    let q_chars = question.chars().count();
    let now = Instant::now();
    let now_unix = now_unix_secs();

    let reg = match shared.ask_queue.register(
        &owner_id,
        &caller_label,
        question.clone(),
        timeout_ms,
        now,
        now_unix,
    ) {
        Ok(r) => r,
        Err(rem) => {
            return err_logged(
                name,
                format!("ask: declined recently; retry after {}s", rem),
            );
        }
    };

    let tz_offset = win32::local_utc_offset_minutes();
    let expires_at = ask::format_iso8601_with_offset(reg.expires_at_unix, tz_offset);

    if let Some(old_id) = &reg.replaced_job_id {
        let acted_at = ask::format_iso8601_with_offset(now_unix, tz_offset);
        log_line(&format!(
            "ask: replaced {} (old_job_id={}, new_job_id={}, acted_at={})",
            caller_label, old_id, reg.job_id, acted_at
        ));
    }

    // ログには文字数・job_id・期限だけ記録し、質問文・回答文の中身は書かない
    log_line(&format!(
        "ask: registered {} (job_id={}, {} chars, timeout {} ms, expires_at={})",
        caller_label, reg.job_id, q_chars, reg.timeout_ms, expires_at
    ));
    request_ask_arrived(owner_id, reg.job_id.clone(), caller_label, question);

    tool_text(
        serde_json::json!({
            "job_id": reg.job_id,
            "status": "pending",
            "timeout_ms": reg.timeout_ms,
            "expires_at": expires_at
        })
        .to_string(),
    )
}

pub(super) fn tool_ask_result(
    shared: &Shared,
    caller: &Caller,
    name: &str,
    args: &serde_json::Value,
) -> serde_json::Value {
    let Some(job_id) = args
        .get("job_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
    else {
        return err_logged(name, "job_id is required".into());
    };
    let owner_id = owner_id_from_caller(caller);
    let wait_ms = ask::clamp_wait_ms(args.get("wait_ms").and_then(|v| v.as_i64()));

    match shared
        .ask_queue
        .wait_result(&owner_id, job_id, wait_ms, now_unix_secs)
    {
        Some(res) => {
            let tz_offset = win32::local_utc_offset_minutes();
            let acted_at = res
                .acted_at_unix
                .map(|ts| ask::format_iso8601_with_offset(ts, tz_offset));
            tool_text(
                serde_json::json!({
                    "job_id": res.job_id,
                    "status": res.status.as_str(),
                    "text": res.text,
                    "acted_at": acted_at,
                    "waited_ms": res.waited_ms
                })
                .to_string(),
            )
        }
        None => err_logged(name, format!("job not found or expired: {}", job_id)),
    }
}
