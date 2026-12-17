//! F18: 持ち主入力のロングポーリング (`ask` ツール)。

use std::sync::atomic::Ordering;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use touchcursor_mcp::ask::{self, AskOutcome};

use super::{err_logged, tool_text};
use crate::state::{
    log_line, request_ask_arrived, request_ask_finished, request_ask_sync, Shared,
};

pub(super) fn tool_ask(
    shared: &Shared,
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
    let caller = ask::normalize_caller_label(&crate::state::caller_label());
    let q_chars = question.chars().count();
    let started = Instant::now();

    let (id, rx) = match shared.ask_queue.register(&caller, question.clone(), started) {
        Ok(pair) => pair,
        Err(rem) => {
            return err_logged(
                name,
                format!("ask: declined recently; retry after {}s", rem),
            );
        }
    };

    // ログには文字数だけ記録し、質問文・回答文の中身は書かない
    log_line(&format!(
        "ask: waiting from {} ({} chars, timeout {} ms)",
        caller, q_chars, timeout_ms
    ));
    request_ask_arrived(caller.clone(), question);

    let deadline = started + Duration::from_millis(timeout_ms);
    loop {
        let now = Instant::now();
        let remaining = deadline.saturating_duration_since(now);
        let step = remaining.min(Duration::from_millis(200));

        match rx.recv_timeout(step) {
            Ok(AskOutcome::Answered(text)) => {
                let waited = started.elapsed().as_millis() as u64;
                let a_chars = text.chars().count();
                request_ask_sync();
                log_line(&format!(
                    "ask: answered {} ({} chars, {} ms)",
                    caller, a_chars, waited
                ));
                return tool_text(
                    serde_json::json!({
                        "status": "answered",
                        "text": text,
                        "waited_ms": waited
                    })
                    .to_string(),
                );
            }
            Ok(AskOutcome::Declined) => {
                let waited = started.elapsed().as_millis() as u64;
                request_ask_sync();
                log_line(&format!("ask: declined {} ({} ms)", caller, waited));
                return tool_text(
                    serde_json::json!({
                        "status": "declined",
                        "text": "",
                        "waited_ms": waited
                    })
                    .to_string(),
                );
            }
            Ok(AskOutcome::SharingStopped) | Err(RecvTimeoutError::Disconnected) => {
                let waited = started.elapsed().as_millis() as u64;
                request_ask_sync();
                log_line(&format!(
                    "ask: interrupted {} (sharing stopped, {} ms)",
                    caller, waited
                ));
                return tool_text(
                    serde_json::json!({
                        "status": "declined",
                        "text": "",
                        "waited_ms": waited
                    })
                    .to_string(),
                );
            }
            Ok(AskOutcome::Replaced) => {
                let waited = started.elapsed().as_millis() as u64;
                request_ask_sync();
                log_line(&format!("ask: replaced {} ({} ms)", caller, waited));
                return tool_text(
                    serde_json::json!({
                        "status": "timeout",
                        "text": "",
                        "waited_ms": waited
                    })
                    .to_string(),
                );
            }
            Err(RecvTimeoutError::Timeout) => {
                if !shared.sharing.load(Ordering::SeqCst) {
                    if shared.ask_queue.remove_if_id(id).is_some() {
                        request_ask_finished(caller.clone());
                    }
                    let waited = started.elapsed().as_millis() as u64;
                    log_line(&format!(
                        "ask: interrupted {} (sharing stopped, {} ms)",
                        caller, waited
                    ));
                    return tool_text(
                        serde_json::json!({
                            "status": "declined",
                            "text": "",
                            "waited_ms": waited
                        })
                        .to_string(),
                    );
                }
                if Instant::now() >= deadline {
                    if shared.ask_queue.remove_if_id(id).is_some() {
                        request_ask_finished(caller.clone());
                    }
                    let waited = started.elapsed().as_millis() as u64;
                    log_line(&format!("ask: timeout {} ({} ms)", caller, waited));
                    return tool_text(
                        serde_json::json!({
                            "status": "timeout",
                            "text": "",
                            "waited_ms": waited
                        })
                        .to_string(),
                    );
                }
            }
        }
    }
}
