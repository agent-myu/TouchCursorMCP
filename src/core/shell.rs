//! mcp-shell に関する純粋ロジック (プロファイル、mcp-shell.ini 解析、
//! ワーカー IPC、ssh.exe 引数構築、認可判定、結果リングバッファ)。
//!
//! OS 依存のプロセス起動・ファイル IO は app 側 (`shell_helper` /
//! `shell_jobs` / `config`) が担い、ここはユニットテスト可能な純粋
//! 関数とデータ構造だけを持つ。

use std::collections::{HashMap, VecDeque};

use serde_json::{json, Value};

/// 権限プロファイル。数値の大小で上限比較できるようにする
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ShellProfile {
    Read = 1,
    Work = 2,
    Admin = 3,
}

impl ShellProfile {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "read" => Some(Self::Read),
            "work" => Some(Self::Work),
            "admin" => Some(Self::Admin),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Work => "work",
            Self::Admin => "admin",
        }
    }

    /// 要求プロファイルがクライアントに許可された上限以内か
    pub fn is_within(self, max_allowed: Self) -> bool {
        (self as u8) <= (max_allowed as u8)
    }
}

/// 認可判定に渡す呼び出し元の種別 (app::server::Caller からマッピングする)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellCallerKind<'a> {
    Key {
        key_id: &'a str,
        name: &'a str,
        shell_profile: Option<ShellProfile>,
    },
    Bearer,
}

/// シェル系ツール (`exec` / `exec_result` / `exec_cancel`) の呼び出し元認可。
/// 画面共有ゲートとは独立し、`shell_enabled` と鍵の `shell_profile` で判定する。
pub fn authorize_shell_caller(
    shell_enabled: bool,
    caller: ShellCallerKind<'_>,
) -> Result<(String, String, ShellProfile), String> {
    if !shell_enabled {
        return Err("shell execution is disabled by the owner".into());
    }
    match caller {
        ShellCallerKind::Key {
            key_id,
            name,
            shell_profile: Some(max_profile),
        } => Ok((key_id.to_string(), name.to_string(), max_profile)),
        ShellCallerKind::Key {
            shell_profile: None,
            ..
        } => Err("this key is not authorized for shell execution".into()),
        ShellCallerKind::Bearer => {
            Err("shell tools require key-signature authentication".into())
        }
    }
}

/// 要求プロファイルを解決し、鍵の許可上限以内かを検証する。
pub fn resolve_requested_profile(
    requested: Option<&str>,
    max_profile: ShellProfile,
) -> Result<ShellProfile, String> {
    let req_profile = match requested {
        Some(p) => ShellProfile::parse(p).ok_or_else(|| format!("unknown profile: {}", p))?,
        None => max_profile,
    };
    if !req_profile.is_within(max_profile) {
        return Err(format!(
            "requested profile '{}' exceeds key limit '{}'",
            req_profile.as_str(),
            max_profile.as_str()
        ));
    }
    Ok(req_profile)
}

/// 既定の mcp-shell.ini 内容 (exe と同じフォルダに無ければ自動生成)
pub const DEFAULT_SHELL_INI: &str = "\
# mcp-shell settings - managed alongside TouchCursorMCP.
# Shell execution is disabled by default (shell_enabled=0).
shell_enabled=0

# Target sshd host and port (e.g. 127.0.0.1 when running on the same Windows host)
ssh_host=127.0.0.1
ssh_port=22

# Pinned host key file relative to exe directory (or absolute path)
known_hosts_file=shell_keys/known_hosts

# Per-profile Windows account and Ed25519 private key path (separate from SFTP!)
read_user=shell_read
read_key_file=shell_keys/id_ed25519_read
work_user=shell_work
work_key_file=shell_keys/id_ed25519_work
admin_user=shell_admin
admin_key_file=shell_keys/id_ed25519_admin

# Remote shell wrapper: pwsh | powershell | cmd | bash | sh
default_shell=pwsh

# Worker pool and job retention limits
max_workers=5
sync_wait_ms=15000
job_timeout_ms=600000
max_output_bytes=65536
max_jobs_retained=32
job_ttl_secs=1800

# Audit log file path (relative to exe directory or absolute)
audit_log_file=shell_audit.log
";

#[derive(Clone, Debug, PartialEq)]
pub struct ShellConfig {
    pub enabled: bool,
    pub ssh_host: String,
    pub ssh_port: u16,
    pub known_hosts_file: String,
    pub read_user: String,
    pub read_key_file: String,
    pub work_user: String,
    pub work_key_file: String,
    pub admin_user: String,
    pub admin_key_file: String,
    pub default_shell: String,
    pub max_workers: usize,
    pub sync_wait_ms: u64,
    pub job_timeout_ms: u64,
    pub max_output_bytes: usize,
    pub max_jobs_retained: usize,
    pub job_ttl_secs: u64,
    pub audit_log_file: String,
}

impl Default for ShellConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            ssh_host: "127.0.0.1".into(),
            ssh_port: 22,
            known_hosts_file: "shell_keys/known_hosts".into(),
            read_user: "shell_read".into(),
            read_key_file: "shell_keys/id_ed25519_read".into(),
            work_user: "shell_work".into(),
            work_key_file: "shell_keys/id_ed25519_work".into(),
            admin_user: "shell_admin".into(),
            admin_key_file: "shell_keys/id_ed25519_admin".into(),
            default_shell: "pwsh".into(),
            max_workers: 5,
            sync_wait_ms: 15_000,
            job_timeout_ms: 600_000,
            max_output_bytes: 65_536,
            max_jobs_retained: 32,
            job_ttl_secs: 1_800,
            audit_log_file: "shell_audit.log".into(),
        }
    }
}

impl ShellConfig {
    pub fn user_and_key(&self, profile: ShellProfile) -> (&str, &str) {
        match profile {
            ShellProfile::Read => (&self.read_user, &self.read_key_file),
            ShellProfile::Work => (&self.work_user, &self.work_key_file),
            ShellProfile::Admin => (&self.admin_user, &self.admin_key_file),
        }
    }
}

/// ssh_host / *_user 用の安全なトークン判定。
/// オプション誤認 (`-` 始まり)、空白、制御文字、`"`、`@` を拒否する。
fn is_valid_ssh_token(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && !s
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '"' || c == '@')
}

/// known_hosts_file / *_key_file / audit_log_file 用のパス値判定。
/// スペースを含む Windows パスは許可しつつ、制御文字と `"` を拒否する。
fn is_valid_ssh_path(s: &str) -> bool {
    !s.is_empty() && !s.chars().any(|c| c.is_control() || c == '"')
}

/// mcp-shell.ini のパース。異常値は無視して安全な既定値を保ち、数値は範囲にクランプする
pub fn parse_shell_ini(text: &str) -> ShellConfig {
    let mut cfg = ShellConfig::default();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let k = k.trim();
        let v = v.trim();
        match k {
            "shell_enabled" => cfg.enabled = v == "1",
            "ssh_host" if is_valid_ssh_token(v) => cfg.ssh_host = v.to_string(),
            "ssh_port" => {
                if let Ok(p) = v.parse::<u16>() {
                    if p >= 1 {
                        cfg.ssh_port = p;
                    }
                }
            }
            "known_hosts_file" if is_valid_ssh_path(v) => cfg.known_hosts_file = v.to_string(),
            "read_user" if is_valid_ssh_token(v) => cfg.read_user = v.to_string(),
            "read_key_file" if is_valid_ssh_path(v) => cfg.read_key_file = v.to_string(),
            "work_user" if is_valid_ssh_token(v) => cfg.work_user = v.to_string(),
            "work_key_file" if is_valid_ssh_path(v) => cfg.work_key_file = v.to_string(),
            "admin_user" if is_valid_ssh_token(v) => cfg.admin_user = v.to_string(),
            "admin_key_file" if is_valid_ssh_path(v) => cfg.admin_key_file = v.to_string(),
            "default_shell" => {
                let low = v.to_ascii_lowercase();
                if matches!(low.as_str(), "pwsh" | "powershell" | "cmd" | "bash" | "sh") {
                    cfg.default_shell = low;
                }
            }
            "max_workers" => {
                if let Ok(n) = v.parse::<usize>() {
                    cfg.max_workers = n.clamp(1, 16);
                }
            }
            "sync_wait_ms" => {
                if let Ok(n) = v.parse::<u64>() {
                    cfg.sync_wait_ms = n.clamp(0, 30_000);
                }
            }
            "job_timeout_ms" => {
                if let Ok(n) = v.parse::<u64>() {
                    cfg.job_timeout_ms = n.clamp(1_000, 1_800_000);
                }
            }
            "max_output_bytes" => {
                if let Ok(n) = v.parse::<usize>() {
                    cfg.max_output_bytes = n.clamp(1024, 262_144);
                }
            }
            "max_jobs_retained" => {
                if let Ok(n) = v.parse::<usize>() {
                    cfg.max_jobs_retained = n.clamp(4, 128);
                }
            }
            "job_ttl_secs" => {
                if let Ok(n) = v.parse::<u64>() {
                    cfg.job_ttl_secs = n.clamp(60, 86_400);
                }
            }
            "audit_log_file" if is_valid_ssh_path(v) => cfg.audit_log_file = v.to_string(),
            _ => {}
        }
    }
    cfg
}

/// 親 (リスナー) → ワーカー (`--shell-helper`) への stdin JSON 入力
#[derive(Clone, Debug, PartialEq)]
pub struct HelperRequest {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub key_file: String,
    pub known_hosts_file: String,
    pub shell: String,
    pub command: String,
    pub timeout_ms: u64,
    pub max_output_bytes: usize,
}

impl HelperRequest {
    pub fn to_json_string(&self) -> String {
        json!({
            "host": self.host,
            "port": self.port,
            "user": self.user,
            "key_file": self.key_file,
            "known_hosts_file": self.known_hosts_file,
            "shell": self.shell,
            "command": self.command,
            "timeout_ms": self.timeout_ms,
            "max_output_bytes": self.max_output_bytes,
        })
        .to_string()
    }

    pub fn from_json_str(s: &str) -> Result<Self, String> {
        let v: Value = serde_json::from_str(s).map_err(|e| format!("invalid helper json: {}", e))?;
        let get_str = |k: &str| -> Result<String, String> {
            v.get(k)
                .and_then(Value::as_str)
                .filter(|x| !x.is_empty())
                .map(|x| x.to_string())
                .ok_or_else(|| format!("missing {}", k))
        };
        Ok(Self {
            host: get_str("host")?,
            port: v.get("port").and_then(Value::as_u64).unwrap_or(22) as u16,
            user: get_str("user")?,
            key_file: get_str("key_file")?,
            known_hosts_file: get_str("known_hosts_file")?,
            shell: v
                .get("shell")
                .and_then(Value::as_str)
                .unwrap_or("pwsh")
                .to_string(),
            command: get_str("command")?,
            timeout_ms: v
                .get("timeout_ms")
                .and_then(Value::as_u64)
                .unwrap_or(600_000)
                .clamp(1_000, 1_800_000),
            max_output_bytes: v
                .get("max_output_bytes")
                .and_then(Value::as_u64)
                .unwrap_or(65_536)
                .clamp(1024, 262_144) as usize,
        })
    }
}

/// ワーカー (`--shell-helper`) → 親 (リスナー) への stdout JSON 出力
#[derive(Clone, Debug, PartialEq)]
pub struct HelperResponse {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
    pub timed_out: bool,
    pub error: Option<String>,
}

impl HelperResponse {
    pub fn to_json_string(&self) -> String {
        json!({
            "exit_code": self.exit_code,
            "stdout": self.stdout,
            "stderr": self.stderr,
            "truncated": self.truncated,
            "timed_out": self.timed_out,
            "error": self.error,
        })
        .to_string()
    }

    pub fn from_json_str(s: &str) -> Result<Self, String> {
        let v: Value =
            serde_json::from_str(s).map_err(|e| format!("invalid helper response: {}", e))?;
        Ok(Self {
            exit_code: v.get("exit_code").and_then(Value::as_i64).unwrap_or(-1) as i32,
            stdout: v
                .get("stdout")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            stderr: v
                .get("stderr")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            truncated: v
                .get("truncated")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            timed_out: v
                .get("timed_out")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            error: v
                .get("error")
                .and_then(Value::as_str)
                .map(|x| x.to_string()),
        })
    }
}

/// ssh.exe に渡す固定引数リストを組み立てる。
/// -F NUL/none でユーザ・システム ssh_config を完全に無視し、
/// -T (no-pty), BatchMode=yes, IdentitiesOnly=yes, StrictHostKeyChecking=yes,
/// 転送系・LocalCommand 無効化、および引用符付き UserKnownHostsFile を強制する。
/// リモートシェルの stdin へ流すペイロードを組み立てる。
/// - `bash` / `sh`: CRLF を LF に正規化し末尾改行を付与 (EOF で終了コードそのまま返却)
/// - `cmd`: 末尾に `exit %ERRORLEVEL%` を付与し非 0 終了コードを保持
/// - `pwsh` / `powershell`: UTF-8 出力エンコーディング指定を前置
pub fn build_shell_stdin_payload(shell: &str, command: &str) -> String {
    match shell {
        "bash" | "sh" => format!("{}\n", command.replace("\r\n", "\n")),
        "cmd" => format!("{}\r\nexit %ERRORLEVEL%\r\n", command),
        _ => format!(
            "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8\n{}\n",
            command
        ),
    }
}

pub fn build_ssh_args(req: &HelperRequest) -> Vec<String> {
    let remote_cmd = match req.shell.as_str() {
        "cmd" => "cmd.exe /Q /D".to_string(),
        "powershell" => {
            "powershell.exe -NoLogo -NoProfile -NonInteractive -Command -".to_string()
        }
        "bash" => "bash --noprofile --norc -s".to_string(),
        "sh" => "sh -s".to_string(),
        _ => "pwsh.exe -NoLogo -NoProfile -NonInteractive -Command -".to_string(),
    };
    #[cfg(windows)]
    let null_config = "NUL";
    #[cfg(not(windows))]
    let null_config = "none";

    vec![
        "-F".to_string(),
        null_config.to_string(),
        "-T".to_string(),
        "-o".to_string(),
        "BatchMode=yes".to_string(),
        "-o".to_string(),
        "IdentitiesOnly=yes".to_string(),
        "-o".to_string(),
        "StrictHostKeyChecking=yes".to_string(),
        "-o".to_string(),
        "ClearAllForwardings=yes".to_string(),
        "-o".to_string(),
        "ForwardAgent=no".to_string(),
        "-o".to_string(),
        "ForwardX11=no".to_string(),
        "-o".to_string(),
        "PermitLocalCommand=no".to_string(),
        "-o".to_string(),
        format!("UserKnownHostsFile=\"{}\"", req.known_hosts_file),
        "-o".to_string(),
        "ConnectTimeout=5".to_string(),
        "-p".to_string(),
        req.port.to_string(),
        "-i".to_string(),
        req.key_file.clone(),
        "--".to_string(),
        format!("{}@{}", req.user, req.host),
        remote_cmd,
    ]
}

/// UTF-8 境界を壊さず stdout / stderr を合計 max_bytes 以内に切り詰める
pub fn truncate_output(stdout: &[u8], stderr: &[u8], max_bytes: usize) -> (String, String, bool) {
    let total = stdout.len().saturating_add(stderr.len());
    if total <= max_bytes {
        return (
            String::from_utf8_lossy(stdout).into_owned(),
            String::from_utf8_lossy(stderr).into_owned(),
            false,
        );
    }
    let out_cap = stdout.len().min(max_bytes);
    let out_str = truncate_utf8_bytes(&stdout[..out_cap]);
    let err_cap = max_bytes.saturating_sub(out_str.len()).min(stderr.len());
    let err_str = truncate_utf8_bytes(&stderr[..err_cap]);
    (out_str, err_str, true)
}

fn truncate_utf8_bytes(slice: &[u8]) -> String {
    match std::str::from_utf8(slice) {
        Ok(s) => s.to_string(),
        Err(e) => {
            let valid_up_to = e.valid_up_to();
            String::from_utf8_lossy(&slice[..valid_up_to]).into_owned()
        }
    }
}

/// ジョブの状態
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobStatus {
    Running,
    Completed,
    TimedOut,
    Cancelled,
    Error,
}

impl JobStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::TimedOut => "timed_out",
            Self::Cancelled => "cancelled",
            Self::Error => "error",
        }
    }
}

/// リスナーがリングバッファに保持する 1 ジョブ分の記録
#[derive(Clone, Debug)]
pub struct JobRecord {
    pub job_id: String,
    pub owner_key_id: String,
    pub profile: ShellProfile,
    pub status: JobStatus,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
    pub error: Option<String>,
    pub created_at_secs: u64,
    pub finished_at_secs: Option<u64>,
}

impl JobRecord {
    pub fn to_json(&self) -> Value {
        json!({
            "job_id": self.job_id,
            "profile": self.profile.as_str(),
            "status": self.status.as_str(),
            "exit_code": self.exit_code,
            "stdout": self.stdout,
            "stderr": self.stderr,
            "truncated": self.truncated,
            "error": self.error,
        })
    }
}

/// リスナー側のジョブ結果リングバッファ (件数上限 + TTL + 所有鍵照合)
pub struct JobBuffer {
    max_retained: usize,
    ttl_secs: u64,
    order: VecDeque<String>,
    jobs: HashMap<String, JobRecord>,
}

impl JobBuffer {
    pub fn new(max_retained: usize, ttl_secs: u64) -> Self {
        Self {
            max_retained: max_retained.max(1),
            ttl_secs: ttl_secs.max(1),
            order: VecDeque::new(),
            jobs: HashMap::new(),
        }
    }

    pub fn prune_expired(&mut self, now_secs: u64) {
        let ttl = self.ttl_secs;
        let mut keep_order = VecDeque::with_capacity(self.order.len());
        while let Some(id) = self.order.pop_front() {
            let expired = self.jobs.get(&id).map_or(true, |j| {
                j.status != JobStatus::Running
                    && now_secs.saturating_sub(j.finished_at_secs.unwrap_or(j.created_at_secs))
                        >= ttl
            });
            if expired {
                self.jobs.remove(&id);
            } else {
                keep_order.push_back(id);
            }
        }
        self.order = keep_order;
    }

    fn evict_if_full(&mut self) {
        while self.jobs.len() >= self.max_retained {
            // 完了済みの最も古いジョブから優先して追い出す
            let pos = self
                .order
                .iter()
                .position(|id| {
                    self.jobs
                        .get(id)
                        .map_or(true, |j| j.status != JobStatus::Running)
                })
                .unwrap_or(0);
            if let Some(evict_id) = self.order.remove(pos) {
                self.jobs.remove(&evict_id);
            } else {
                break;
            }
        }
    }

    pub fn insert_running(
        &mut self,
        job_id: String,
        owner_key_id: String,
        profile: ShellProfile,
        now_secs: u64,
    ) {
        self.prune_expired(now_secs);
        self.evict_if_full();
        let rec = JobRecord {
            job_id: job_id.clone(),
            owner_key_id,
            profile,
            status: JobStatus::Running,
            exit_code: None,
            stdout: String::new(),
            stderr: String::new(),
            truncated: false,
            error: None,
            created_at_secs: now_secs,
            finished_at_secs: None,
        };
        self.order.push_back(job_id.clone());
        self.jobs.insert(job_id, rec);
    }

    pub fn finish_with_response(
        &mut self,
        job_id: &str,
        res: HelperResponse,
        now_secs: u64,
    ) {
        let Some(rec) = self.jobs.get_mut(job_id) else {
            return;
        };
        // 既にキャンセル済みなら結果を上書きしない
        if rec.status == JobStatus::Cancelled {
            return;
        }
        rec.status = if res.timed_out {
            JobStatus::TimedOut
        } else if res.error.is_some() && res.exit_code != 0 {
            JobStatus::Error
        } else {
            JobStatus::Completed
        };
        rec.exit_code = Some(res.exit_code);
        rec.stdout = res.stdout;
        rec.stderr = res.stderr;
        rec.truncated = res.truncated;
        rec.error = res.error;
        rec.finished_at_secs = Some(now_secs);
    }

    /// Running 中のジョブだけを Cancelled に遷移させる。
    /// 既に完了済みなら上書きせず false を返す。
    pub fn mark_cancelled(&mut self, job_id: &str, now_secs: u64) -> bool {
        if let Some(rec) = self.jobs.get_mut(job_id) {
            if rec.status == JobStatus::Running {
                rec.status = JobStatus::Cancelled;
                rec.finished_at_secs = Some(now_secs);
                return true;
            }
        }
        false
    }

    pub fn is_cancelled(&self, job_id: &str) -> bool {
        self.jobs
            .get(job_id)
            .map_or(false, |j| j.status == JobStatus::Cancelled)
    }

    pub fn mark_error(&mut self, job_id: &str, msg: String, now_secs: u64) {
        if let Some(rec) = self.jobs.get_mut(job_id) {
            if rec.status == JobStatus::Cancelled {
                return;
            }
            rec.status = JobStatus::Error;
            rec.error = Some(msg);
            rec.finished_at_secs = Some(now_secs);
        }
    }

    /// 所有鍵が一致するジョブだけ返す
    pub fn get_owned(&mut self, job_id: &str, caller_key_id: &str, now_secs: u64) -> Option<JobRecord> {
        self.prune_expired(now_secs);
        self.jobs
            .get(job_id)
            .filter(|j| j.owner_key_id == caller_key_id)
            .cloned()
    }

    pub fn remove_job(&mut self, job_id: &str) {
        self.jobs.remove(job_id);
        self.order.retain(|id| id != job_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_ordering_and_parsing() {
        assert_eq!(ShellProfile::parse("read"), Some(ShellProfile::Read));
        assert_eq!(ShellProfile::parse(" WORK "), Some(ShellProfile::Work));
        assert_eq!(ShellProfile::parse("admin"), Some(ShellProfile::Admin));
        assert_eq!(ShellProfile::parse("root"), None);

        assert!(ShellProfile::Read.is_within(ShellProfile::Read));
        assert!(ShellProfile::Read.is_within(ShellProfile::Work));
        assert!(ShellProfile::Work.is_within(ShellProfile::Admin));
        assert!(!ShellProfile::Work.is_within(ShellProfile::Read));
        assert!(!ShellProfile::Admin.is_within(ShellProfile::Work));
    }

    #[test]
    fn shell_ini_parses_defaults_and_clamps() {
        let def = parse_shell_ini(DEFAULT_SHELL_INI);
        assert_eq!(def, ShellConfig::default());
        assert_eq!(def.max_workers, 5);
        assert!(!def.enabled);

        let custom = parse_shell_ini("shell_enabled=1\nmax_workers=99\ndefault_shell=cmd\nssh_port=2222\n");
        assert!(custom.enabled);
        assert_eq!(custom.max_workers, 16);
        assert_eq!(custom.default_shell, "cmd");
        assert_eq!(custom.ssh_port, 2222);
    }

    #[test]
    fn shell_ini_rejects_malformed_ssh_fields_and_allows_spaces_in_paths() {
        let bad = concat!(
            "ssh_host=-oProxyCommand=evil\n",
            "read_user=bad user\n",
            "work_user=evil\"quote\n",
            "admin_user=a@b\n",
            "known_hosts_file=bad\"quote\n",
            "read_key_file=has\x07bell\n",
        );
        let cfg = parse_shell_ini(bad);
        let def = ShellConfig::default();
        assert_eq!(cfg.ssh_host, def.ssh_host);
        assert_eq!(cfg.read_user, def.read_user);
        assert_eq!(cfg.work_user, def.work_user);
        assert_eq!(cfg.admin_user, def.admin_user);
        assert_eq!(cfg.known_hosts_file, def.known_hosts_file);
        assert_eq!(cfg.read_key_file, def.read_key_file);

        // スペース入りの Windows パスは受理される
        let with_spaces = parse_shell_ini(
            "known_hosts_file=C:\\Program Files\\TouchCursorMCP\\shell_keys\\known_hosts\n\
             read_key_file=C:\\Program Files\\TouchCursorMCP\\shell_keys\\id_ed25519_read\n",
        );
        assert_eq!(
            with_spaces.known_hosts_file,
            "C:\\Program Files\\TouchCursorMCP\\shell_keys\\known_hosts"
        );
        assert_eq!(
            with_spaces.read_key_file,
            "C:\\Program Files\\TouchCursorMCP\\shell_keys\\id_ed25519_read"
        );
    }

    #[test]
    fn ssh_args_enforce_hardening_flags_and_quote_known_hosts() {
        let req = HelperRequest {
            host: "127.0.0.1".into(),
            port: 22,
            user: "shell_work".into(),
            key_file: "C:\\Program Files\\TouchCursorMCP\\shell_keys\\id_ed25519_work".into(),
            known_hosts_file: "C:\\Program Files\\TouchCursorMCP\\shell_keys\\known_hosts".into(),
            shell: "pwsh".into(),
            command: "Get-Date".into(),
            timeout_ms: 30_000,
            max_output_bytes: 65_536,
        };
        let args = build_ssh_args(&req);
        let f_pos = args.iter().position(|a| a == "-F").expect("-F flag");
        #[cfg(windows)]
        assert_eq!(args[f_pos + 1], "NUL");
        #[cfg(not(windows))]
        assert_eq!(args[f_pos + 1], "none");

        assert!(args.contains(&"-T".to_string()));
        assert!(args.contains(&"BatchMode=yes".to_string()));
        assert!(args.contains(&"IdentitiesOnly=yes".to_string()));
        assert!(args.contains(&"StrictHostKeyChecking=yes".to_string()));
        assert!(args.contains(&"ClearAllForwardings=yes".to_string()));
        assert!(args.contains(&"ForwardAgent=no".to_string()));
        assert!(args.contains(&"ForwardX11=no".to_string()));
        assert!(args.contains(&"PermitLocalCommand=no".to_string()));
        assert!(args.contains(
            &"UserKnownHostsFile=\"C:\\Program Files\\TouchCursorMCP\\shell_keys\\known_hosts\""
                .to_string()
        ));
        let dash_pos = args.iter().position(|a| a == "--").expect("-- separator");
        assert_eq!(args[dash_pos + 1], "shell_work@127.0.0.1");
        assert!(!args.iter().any(|a| a.contains("Get-Date")));

        let mut cmd_req = req.clone();
        cmd_req.shell = "cmd".into();
        let cmd_args = build_ssh_args(&cmd_req);
        assert_eq!(cmd_args.last().unwrap(), "cmd.exe /Q /D");

        let mut bash_req = req.clone();
        bash_req.shell = "bash".into();
        let bash_args = build_ssh_args(&bash_req);
        assert_eq!(bash_args.last().unwrap(), "bash --noprofile --norc -s");

        let mut sh_req = req.clone();
        sh_req.shell = "sh".into();
        let sh_args = build_ssh_args(&sh_req);
        assert_eq!(sh_args.last().unwrap(), "sh -s");
    }

    #[test]
    fn shell_ini_accepts_bash_and_sh_and_payload_normalizes_crlf() {
        let bash_cfg = parse_shell_ini("default_shell=bash\n");
        assert_eq!(bash_cfg.default_shell, "bash");

        let sh_cfg = parse_shell_ini("default_shell=SH\n");
        assert_eq!(sh_cfg.default_shell, "sh");

        let bad_cfg = parse_shell_ini("default_shell=zsh\n");
        assert_eq!(bad_cfg.default_shell, "pwsh");

        assert_eq!(
            build_shell_stdin_payload("bash", "echo a\r\necho b"),
            "echo a\necho b\n"
        );
        assert_eq!(
            build_shell_stdin_payload("sh", "exit 7\r\n"),
            "exit 7\n\n"
        );
        assert_eq!(
            build_shell_stdin_payload("cmd", "ver"),
            "ver\r\nexit %ERRORLEVEL%\r\n"
        );
        assert!(build_shell_stdin_payload("pwsh", "Get-Date")
            .starts_with("[Console]::OutputEncoding = [System.Text.Encoding]::UTF8\n"));
    }

    #[test]
    fn shell_caller_authorization_and_profile_limits() {
        // 1. 鍵 + shell_profile あり → 許可
        let ok = authorize_shell_caller(
            true,
            ShellCallerKind::Key {
                key_id: "k1",
                name: "myu",
                shell_profile: Some(ShellProfile::Work),
            },
        );
        assert_eq!(ok, Ok(("k1".into(), "myu".into(), ShellProfile::Work)));

        // 2. 鍵 + shell_profile なし → 拒否
        let no_prof = authorize_shell_caller(
            true,
            ShellCallerKind::Key {
                key_id: "k2",
                name: "viewer",
                shell_profile: None,
            },
        );
        assert!(no_prof.is_err());

        // 3. Bearer 認証 → 拒否
        let bearer = authorize_shell_caller(true, ShellCallerKind::Bearer);
        assert!(bearer.is_err());

        // 4. shell_enabled = false → 鍵に権限があっても拒否
        let disabled = authorize_shell_caller(
            false,
            ShellCallerKind::Key {
                key_id: "k1",
                name: "myu",
                shell_profile: Some(ShellProfile::Admin),
            },
        );
        assert!(disabled.is_err());

        // 5. プロファイル上限チェックと省略時の既定解決
        assert_eq!(
            resolve_requested_profile(None, ShellProfile::Work),
            Ok(ShellProfile::Work)
        );
        assert_eq!(
            resolve_requested_profile(Some("read"), ShellProfile::Work),
            Ok(ShellProfile::Read)
        );
        assert!(resolve_requested_profile(Some("admin"), ShellProfile::Work).is_err());
        assert!(resolve_requested_profile(Some("root"), ShellProfile::Admin).is_err());
    }

    #[test]
    fn truncate_output_respects_utf8_and_total_cap() {
        let out = "あいうえお".as_bytes(); // 15 bytes
        let err = b"12345"; // 5 bytes
        let (s_out, s_err, trunc) = truncate_output(out, err, 10);
        assert!(trunc);
        assert_eq!(s_out, "あいう"); // 9 bytes, valid UTF-8
        assert_eq!(s_err, "1"); // remaining 1 byte
    }

    #[test]
    fn job_buffer_enforces_ownership_eviction_and_ttl() {
        let mut buf = JobBuffer::new(2, 60);
        buf.insert_running("j1".into(), "keyA".into(), ShellProfile::Work, 100);
        buf.finish_with_response(
            "j1",
            HelperResponse {
                exit_code: 0,
                stdout: "ok".into(),
                stderr: String::new(),
                truncated: false,
                timed_out: false,
                error: None,
            },
            105,
        );
        // 別鍵からは見えない
        assert!(buf.get_owned("j1", "keyB", 110).is_none());
        assert!(buf.get_owned("j1", "keyA", 110).is_some());

        // 上限 2 件を超えると古い完了済みから追い出される
        buf.insert_running("j2".into(), "keyA".into(), ShellProfile::Read, 110);
        buf.insert_running("j3".into(), "keyA".into(), ShellProfile::Read, 115);
        assert!(buf.get_owned("j1", "keyA", 115).is_none());
        assert!(buf.get_owned("j2", "keyA", 115).is_some());

        // TTL 経過後に完了済みジョブは消える (Running は残る)
        buf.finish_with_response(
            "j2",
            HelperResponse {
                exit_code: 0,
                stdout: "done".into(),
                stderr: String::new(),
                truncated: false,
                timed_out: false,
                error: None,
            },
            120,
        );
        assert!(buf.get_owned("j2", "keyA", 180).is_none());
        assert!(buf.get_owned("j3", "keyA", 180).is_some());

        // 完了済みジョブへの cancel は上書きしない
        buf.insert_running("j4".into(), "keyA".into(), ShellProfile::Read, 200);
        buf.finish_with_response(
            "j4",
            HelperResponse {
                exit_code: 0,
                stdout: "ok".into(),
                stderr: String::new(),
                truncated: false,
                timed_out: false,
                error: None,
            },
            205,
        );
        assert!(!buf.mark_cancelled("j4", 210));
        assert_eq!(
            buf.get_owned("j4", "keyA", 210).unwrap().status,
            JobStatus::Completed
        );
    }
}
