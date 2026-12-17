//! MCP ツール: exec / exec_result / exec_cancel。
//! 画面共有 (sharing) ゲートとは独立し、
//! 公開口の名前付き Bearer トークン (Caller::Bearer) に紐付いた shell_user で制御する。

use serde_json::json;
use touchcursor_mcp::shell::{authorize_shell_caller, ShellCallerKind};

use super::{err_logged, tool_text};
use crate::server::Caller;
use crate::shell_jobs::ExecOutcome;
use crate::state::Shared;

fn require_shell_caller(
    shared: &Shared,
    caller: &Caller,
    tool_name: &str,
) -> Result<(String, String, String), serde_json::Value> {
    shared.shell_manager.reload_config_if_changed();
    let enabled = shared.shell_manager.is_enabled();
    let kind = match caller {
        Caller::Bearer {
            token_id,
            name,
            shell_user,
        } => ShellCallerKind::Bearer {
            token_id,
            name,
            shell_user: shell_user.as_deref(),
        },
        Caller::Key { .. } => ShellCallerKind::Key,
    };
    authorize_shell_caller(enabled, kind).map_err(|msg| err_logged(tool_name, msg))
}

pub(super) fn tool_exec(
    shared: &Shared,
    caller: &Caller,
    name: &str,
    args: &serde_json::Value,
) -> serde_json::Value {
    let (key_id, key_name, shell_user) = match require_shell_caller(shared, caller, name) {
        Ok(v) => v,
        Err(e) => return e,
    };
    const MAX_COMMAND_BYTES: usize = 65_536;
    let Some(command) = args
        .get("command")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
    else {
        return err_logged(name, "command is required".into());
    };
    if command.len() > MAX_COMMAND_BYTES {
        return err_logged(
            name,
            format!(
                "command too large ({} bytes, max {})",
                command.len(),
                MAX_COMMAND_BYTES
            ),
        );
    }
    match shared.shell_manager.start_exec(
        &key_id,
        &key_name,
        &shell_user,
        command,
    ) {
        Ok(ExecOutcome::Completed { job_id, response }) => {
            let status = if response.timed_out {
                "timed_out"
            } else if response.error.is_some() && response.exit_code != 0 {
                "error"
            } else {
                "completed"
            };
            tool_text(
                json!({
                    "job_id": job_id,
                    "shell_user": shell_user,
                    "status": status,
                    "exit_code": response.exit_code,
                    "stdout": response.stdout,
                    "stderr": response.stderr,
                    "truncated": response.truncated,
                    "error": response.error,
                })
                .to_string(),
            )
        }
        Ok(ExecOutcome::Running { job_id }) => tool_text(
            json!({
                "job_id": job_id,
                "shell_user": shell_user,
                "status": "running",
            })
            .to_string(),
        ),
        Ok(ExecOutcome::Cancelled { job_id }) => tool_text(
            json!({
                "job_id": job_id,
                "shell_user": shell_user,
                "status": "cancelled",
            })
            .to_string(),
        ),
        Err(e) => err_logged(name, e),
    }
}

pub(super) fn tool_exec_result(
    shared: &Shared,
    caller: &Caller,
    name: &str,
    args: &serde_json::Value,
) -> serde_json::Value {
    let (key_id, _, _) = match require_shell_caller(shared, caller, name) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let Some(job_id) = args
        .get("job_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
    else {
        return err_logged(name, "job_id is required".into());
    };
    match shared.shell_manager.get_result(&key_id, job_id) {
        Some(rec) => tool_text(rec.to_json().to_string()),
        None => err_logged(name, format!("job not found or expired: {}", job_id)),
    }
}

pub(super) fn tool_exec_cancel(
    shared: &Shared,
    caller: &Caller,
    name: &str,
    args: &serde_json::Value,
) -> serde_json::Value {
    let (key_id, _, _) = match require_shell_caller(shared, caller, name) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let Some(job_id) = args
        .get("job_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
    else {
        return err_logged(name, "job_id is required".into());
    };
    match shared.shell_manager.cancel_job(&key_id, job_id) {
        Ok(rec) => tool_text(rec.to_json().to_string()),
        Err(e) => err_logged(name, e),
    }
}
