//! クリップボード・batch ツール。

use super::{err_logged, tool_error, tool_text};
use crate::state::{log_line, one_line, Shared};
use crate::win32;
use touchcursor_mcp::batch;

pub(super) fn tool_clipboard_read(shared: &Shared, _scope: &str, name: &str, _args: &serde_json::Value) -> serde_json::Value {
    // F4: 持ち主が共有タブで許可したときだけ。内容は
    // ログに残さず文字数だけ出す (秘密情報が入り得る)
    if !*shared.clipboard_read_enabled.lock().unwrap() {
        return err_logged(
            name,
            "clipboard_read is disabled: the owner must enable it in the TouchCursorMCP window (Sharing tab)".into(),
        );
    }
    match win32::clipboard_read_text(100_000) {
        Ok(Some((text, truncated))) => {
            log_line(&format!(
                "clipboard_read: {} chars{}",
                text.chars().count(),
                if truncated { " (truncated)" } else { "" }
            ));
            tool_text(
                serde_json::json!({"text": text, "truncated": truncated}).to_string(),
            )
        }
        Ok(None) => {
            log_line("clipboard_read: (no text)");
            tool_text(serde_json::json!({"text": null, "truncated": false}).to_string())
        }
        Err(e) => err_logged(name, e),
    }
}

pub(super) fn tool_clipboard_write(shared: &Shared, _scope: &str, name: &str, args: &serde_json::Value) -> serde_json::Value {
    if !*shared.clipboard_write_enabled.lock().unwrap() {
        return err_logged(
            name,
            "clipboard_write is disabled: the owner must enable it in the TouchCursorMCP window (Sharing tab)".into(),
        );
    }
    let Some(text) = args.get("text").and_then(|v| v.as_str()) else {
        return err_logged(name, "clipboard_write: text is required".into());
    };
    let chars = text.chars().count();
    if chars > 100_000 {
        return err_logged(
            name,
            format!("clipboard_write: text too long ({} chars, max 100000)", chars),
        );
    }
    let secure = args.get("secure").and_then(|v| v.as_bool()).unwrap_or(false);
    match win32::clipboard_write_text(text, secure) {
        Ok(()) => {
            if secure {
                log_line(&format!("clipboard_write: (secure, {} chars)", chars));
            } else {
                let head: String = text.chars().take(100).collect();
                log_line(&format!(
                    "clipboard_write: \"{}\" ({} chars)",
                    one_line(&head),
                    chars
                ));
            }
            tool_text(format!("written ({} chars)", chars))
        }
        Err(e) => err_logged(name, e),
    }
}

pub(super) fn tool_batch(shared: &Shared, caller: &crate::server::Caller, _scope: &str, name: &str, args: &serde_json::Value) -> serde_json::Value {
    // 入力系ツールだけを 1 回の呼び出しで順に実行する。
    // 各 op の実行はこの call_tool 自身を再帰で通すので、共有
    // ゲート・scope チェック・アクションログは単体呼び出しと
    // 完全に同じ経路になる。認証はこの batch 呼び出し自体が
    // 署名検証を通して届いている (op ごとの署名はない)
    let Some(ops) = args.get("ops").and_then(|v| v.as_array()) else {
        return err_logged(name, "ops is required (an array of {tool, args})".into());
    };
    // 1 回の op 数上限 (M-2)
    if let Err(e) = touchcursor_mcp::limits::check_batch_len(ops.len()) {
        return err_logged(name, e);
    }
    let mut results: Vec<serde_json::Value> = Vec::new();
    let mut stopped_at: Option<usize> = None;
    for (i, op) in ops.iter().enumerate() {
        let op_name = op.get("tool").and_then(|v| v.as_str()).unwrap_or("");
        if stopped_at.is_some() {
            // 停止後の op は実行せず skipped として返す
            results.push(serde_json::json!({
                "index": i, "tool": op_name, "status": "skipped",
            }));
            continue;
        }
        // op の形と対象ツールは先に判定する。対象外のツールは
        // その op のエラーとして扱い、そこで停止する
        let failure: Option<String> = if op_name.is_empty() {
            Some("op must be an object with a \"tool\" name".into())
        } else if !batch::is_batchable(op_name) {
            Some(format!("tool is not allowed in batch: {}", op_name))
        } else {
            None
        };
        let (status, detail) = match failure {
            Some(msg) => {
                stopped_at = Some(i);
                ("error", msg)
            }
            None => {
                let op_args = op.get("args").cloned().unwrap_or(serde_json::json!({}));
                let r = super::call_tool_inner(shared, caller, op_name, &op_args);
                let text = r
                    .get("content")
                    .and_then(|c| c.get(0))
                    .and_then(|c| c.get("text"))
                    .and_then(|t| t.as_str())
                    .unwrap_or("")
                    .to_string();
                if r.get("isError").and_then(|v| v.as_bool()).unwrap_or(false) {
                    stopped_at = Some(i);
                    ("error", text)
                } else {
                    ("ok", text)
                }
            }
        };
        results.push(serde_json::json!({
            "index": i, "tool": op_name, "status": status, "detail": detail,
        }));
    }
    let ok_count = results
        .iter()
        .filter(|r| r.get("status").and_then(|v| v.as_str()) == Some("ok"))
        .count();
    let payload = serde_json::json!({
        "results": results,
        "completed": ok_count,
        "stopped_at": stopped_at,
    });
    match stopped_at {
        None => {
            log_line(&format!("batch: {} ops, all ok", ops.len()));
            tool_text(payload.to_string())
        }
        Some(i) => {
            log_line(&format!(
                "batch: stopped at op {} ({} of {} ok)",
                i,
                ok_count,
                ops.len()
            ));
            // 全体の成否も isError で返す (明細は payload の JSON)
            tool_error(payload.to_string())
        }
    }
}
