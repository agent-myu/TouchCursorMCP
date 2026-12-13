//! MCP ツール: exec / exec_result / exec_cancel。
//! 画面共有 (sharing) ゲートとは独立し、shell_enabled と
//! Caller::Key の shell_profile 上限で制御する。

use serde_json::json;
use touchcursor_mcp::shell::{
    authorize_shell_caller, resolve_requested_profile, ShellCallerKind, ShellProfile,
};

use super::{err_logged, tool_text};
use crate::server::Caller;
use crate::shell_jobs::ExecOutcome;
use crate::state::Shared;

fn require_shell_caller(
    shared: &Shared,
    caller: &Caller,
    tool_name: &str,
) -> Result<(String, String, ShellProfile), serde_json::Value> {
    let enabled = *shared.shell_enabled.lock().unwrap();
    let kind = match caller {
        Caller::Key {
            key_id,
            name,
            shell_profile,
        } => ShellCallerKind::Key {
            key_id,
            name,
            shell_profile: *shell_profile,
        },
        Caller::Bearer { .. } => ShellCallerKind::Bearer,
    };
    authorize_shell_caller(enabled, kind).map_err(|msg| err_logged(tool_name, msg))
}

pub(super) fn tool_exec(
    shared: &Shared,
    caller: &Caller,
    name: &str,
    args: &serde_json::Value,
) -> serde_json::Value {
    let (key_id, key_name, max_profile) = match require_shell_caller(shared, caller, name) {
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
    let req_profile = match resolve_requested_profile(
        args.get("profile").and_then(|v| v.as_str()),
        max_profile,
    ) {
        Ok(sp) => sp,
        Err(msg) => return err_logged(name, msg),
    };
    match shared.shell_manager.start_exec(
        &shared.shell_enabled,
        &key_id,
        &key_name,
        req_profile,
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
                    "profile": req_profile.as_str(),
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
                "profile": req_profile.as_str(),
                "status": "running",
            })
            .to_string(),
        ),
        Ok(ExecOutcome::Cancelled { job_id }) => tool_text(
            json!({
                "job_id": job_id,
                "profile": req_profile.as_str(),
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
