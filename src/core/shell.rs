//! mcp-shell に関する純粋ロジック (OS ユーザー⇔秘密鍵対応、mcp-shell.ini 解析、
//! ワーカー IPC、ssh.exe 引数構築、認可判定、結果リングバッファ、ログ整形)。
//!
//! OS 依存のプロセス起動・ファイル IO は app 側 (`shell_helper` /
//! `shell_jobs` / `config` / `picker::shell_ui`) が担い、ここはユニットテスト可能な
//! 純粋関数とデータ構造だけを持つ。

use std::collections::{HashMap, VecDeque};

use serde_json::{json, Value};

/// audit.log / ログ欄へ載せる stderr 先頭の最大文字数
pub const MAX_STDERR_HEAD_CHARS: usize = 512;

/// 認可判定に渡す呼び出し元の種別 (app::server::Caller からマッピングする)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellCallerKind<'a> {
    Key,
    Bearer {
        token_id: &'a str,
        name: &'a str,
        shell_user: Option<&'a str>,
    },
}

/// ssh_host / OS ユーザー名用の安全なトークン判定。
/// オプション誤認 (`-` 始まり)、空白、制御文字、`"`、`@`、パス区切り (`/` `\`)、`=` を拒否する。
pub fn is_valid_ssh_token(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && !s.chars().any(|c| {
            c.is_control()
                || c.is_whitespace()
                || matches!(c, '"' | '@' | '/' | '\\' | '=')
        })
}

/// known_hosts_file / 秘密鍵パス / audit_log_file 用のパス値判定。
/// スペースを含む Windows パスは許可しつつ、制御文字と `"` を拒否する。
pub fn is_valid_ssh_path(s: &str) -> bool {
    !s.is_empty() && !s.chars().any(|c| c.is_control() || c == '"')
}

/// OS ユーザー名から既定の接続用秘密鍵パス (exe フォルダ基準の相対パス) を作る
pub fn default_key_file_for_user(user: &str) -> String {
    format!("shell_keys/id_ed25519_{}", user)
}

/// シェル系ツール (`exec` / `exec_result` / `exec_cancel`) の呼び出し元認可。
/// 画面共有ゲートとは独立し、`shell_enabled` と名前付きトークンの `shell_user` で判定する。
pub fn authorize_shell_caller(
    shell_enabled: bool,
    caller: ShellCallerKind<'_>,
) -> Result<(String, String, String), String> {
    if !shell_enabled {
        return Err("shell execution is disabled by the owner".into());
    }
    match caller {
        ShellCallerKind::Bearer {
            token_id,
            name,
            shell_user: Some(user),
        } => {
            let trimmed = user.trim();
            if !is_valid_ssh_token(trimmed) {
                return Err(format!("invalid shell_user configured for token: {}", name));
            }
            Ok((token_id.to_string(), name.to_string(), trimmed.to_string()))
        }
        ShellCallerKind::Bearer {
            shell_user: None, ..
        } => Err("this token is not authorized for shell execution".into()),
        ShellCallerKind::Key => {
            Err("shell tools are only available via named Bearer tokens on the public port".into())
        }
    }
}

/// OS ユーザーと接続用 SSH 秘密鍵パスの 1 対 1 対応
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellUserEntry {
    pub user: String,
    pub key_file: String,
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

# Remote shell wrapper: powershell | pwsh | cmd | bash | sh
default_shell=powershell

# Worker pool and job retention limits
max_workers=5
sync_wait_ms=15000
job_timeout_ms=600000
max_output_bytes=65536
max_jobs_retained=32
job_ttl_secs=1800

# Audit log file path (relative to exe directory or absolute)
audit_log_file=shell_audit.log

# OS user -> SSH private key mappings (managed from Shell Settings UI):
# user.<os_user>=shell_keys/id_ed25519_<os_user>
";

#[derive(Clone, Debug, PartialEq)]
pub struct ShellConfig {
    pub enabled: bool,
    pub ssh_host: String,
    pub ssh_port: u16,
    pub known_hosts_file: String,
    pub users: Vec<ShellUserEntry>,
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
            users: Vec::new(),
            default_shell: "powershell".into(),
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
    /// 登録済み OS ユーザーに対応する秘密鍵パスを返す
    pub fn key_file_for_user(&self, user: &str) -> Option<&str> {
        self.users
            .iter()
            .find(|u| u.user == user)
            .map(|u| u.key_file.as_str())
    }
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
        if let Some(user_name) = k.strip_prefix("user.") {
            let user_name = user_name.trim();
            if !is_valid_ssh_token(user_name) {
                continue;
            }
            let key_file = if v.is_empty() {
                default_key_file_for_user(user_name)
            } else if is_valid_ssh_path(v) {
                v.to_string()
            } else {
                continue;
            };
            if let Some(existing) = cfg.users.iter_mut().find(|u| u.user == user_name) {
                existing.key_file = key_file;
            } else {
                cfg.users.push(ShellUserEntry {
                    user: user_name.to_string(),
                    key_file,
                });
            }
            continue;
        }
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

/// mcp-shell.ini テキスト中の `user.*=` 行だけを新しい一覧で差し替える。
/// 他の設定行やコメントはそのまま保持する。
pub fn apply_shell_users_to_ini(text: &str, users: &[ShellUserEntry]) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut insert_at: Option<usize> = None;
    for l in text.lines() {
        let trimmed = l.trim();
        if !trimmed.starts_with('#') {
            if let Some((k, _)) = trimmed.split_once('=') {
                if k.trim().starts_with("user.") {
                    if insert_at.is_none() {
                        insert_at = Some(out.len());
                    }
                    continue;
                }
            }
        }
        out.push(l.to_string());
    }
    let user_lines: Vec<String> = users
        .iter()
        .filter(|u| is_valid_ssh_token(&u.user) && is_valid_ssh_path(&u.key_file))
        .map(|u| format!("user.{}={}", u.user, u.key_file))
        .collect();
    if let Some(pos) = insert_at {
        for (i, line) in user_lines.into_iter().enumerate() {
            out.insert(pos + i, line);
        }
    } else {
        out.extend(user_lines);
    }
    out.join("\n") + "\n"
}

/// 失敗時の stderr 先頭を 1 行の安全な文字列へ整形して返す (audit.log / ログ欄共用)
pub fn format_stderr_head(stderr: &str, max_chars: usize) -> Option<String> {
    if max_chars == 0 {
        return None;
    }
    let mut cleaned = String::new();
    let mut prev_space = true;
    for ch in stderr.chars() {
        if ch == '\r' || ch == '\n' || ch == '\t' {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
        } else if !ch.is_control() {
            if ch == ' ' {
                if !prev_space {
                    cleaned.push(' ');
                    prev_space = true;
                }
            } else {
                cleaned.push(ch);
                prev_space = false;
            }
        }
    }
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    let count = trimmed.chars().count();
    if count <= max_chars {
        Some(trimmed.to_string())
    } else {
        let keep = max_chars.saturating_sub(3);
        let head: String = trimmed.chars().take(keep).collect();
        Some(format!("{}...", head))
    }
}

/// `ssh-keygen -lf <known_hosts>` の標準出力から指紋サマリ (例: "SHA256:...") を抽出する
pub fn parse_known_hosts_fingerprint(keygen_stdout: &str) -> Option<String> {
    let mut fps: Vec<String> = Vec::new();
    for line in keygen_stdout.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 2 && parts[1].starts_with("SHA256:") {
            let alg = parts.last().copied().unwrap_or("");
            if alg.starts_with('(') && alg.ends_with(')') {
                fps.push(format!("{} {}", parts[1], alg));
            } else {
                fps.push(parts[1].to_string());
            }
        }
    }
    if fps.is_empty() {
        None
    } else {
        fps.sort();
        fps.dedup();
        Some(fps.join(" / "))
    }
}

/// `whoami /user /fo csv /nh` の出力から現在ユーザーの Windows SID (`S-1-...`) を抽出する
pub fn parse_whoami_user_sid(output: &str) -> Option<String> {
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((_, rest)) = trimmed.rsplit_once(',') else {
            continue;
        };
        let sid = rest.trim().trim_matches('"').trim();
        if sid.starts_with("S-1-")
            && sid.len() >= 8
            && sid.chars().all(|c| c.is_ascii_digit() || c == 'S' || c == '-')
        {
            return Some(sid.to_string());
        }
    }
    None
}

fn paths_eq_windows_ascii(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.bytes().zip(b.bytes()).all(|(x, y)| {
        let nx = if x == b'/' { b'\\' } else { x.to_ascii_lowercase() };
        let ny = if y == b'/' { b'\\' } else { y.to_ascii_lowercase() };
        nx == ny
    })
}

fn strip_icacls_target_prefix<'a>(line: &'a str, target_path: &str) -> &'a str {
    let trimmed = line.trim();
    let norm_target = target_path
        .trim()
        .trim_matches('"')
        .trim_end_matches(|c| c == '\\' || c == '/');
    if norm_target.is_empty() {
        return trimmed;
    }
    if trimmed.len() > norm_target.len() && trimmed.is_char_boundary(norm_target.len()) {
        let prefix = &trimmed[..norm_target.len()];
        if paths_eq_windows_ascii(prefix, norm_target) {
            let rest = &trimmed[norm_target.len()..];
            if rest.starts_with(char::is_whitespace) {
                return rest.trim_start();
            }
        }
    }
    trimmed
}

/// `icacls <target>` の出力が「指定 2 プリンシパルのみ・危険グループ不在」かを言語非依存に検証する。
/// 1 行目先頭の対象パス (`C:\Users\...` 等、`\` と `/` の混在含む) は除去してからプリンシパル名だけを検査する。
pub fn verify_strict_icacls_output(output: &str, target_path: &str) -> Result<(), String> {
    let mut ace_lines: Vec<&str> = Vec::new();
    for line in output.lines() {
        let stripped = strip_icacls_target_prefix(line, target_path);
        if stripped.is_empty() {
            continue;
        }
        if let Some(pos) = stripped.rfind(":(") {
            let principal_part = stripped[..pos].trim().to_ascii_lowercase();
            if principal_part == "builtin\\users"
                || principal_part.ends_with("\\users")
                || principal_part == "users"
                || principal_part.contains("authenticated users")
                || principal_part.contains("everyone")
                || principal_part == "builtin\\administrators"
                || principal_part.ends_with("\\administrators")
                || principal_part == "administrators"
                || principal_part.contains("s-1-1-0")
                || principal_part.contains("s-1-5-11")
                || principal_part.contains("s-1-5-32-545")
                || principal_part.contains("s-1-5-32-544")
            {
                return Err(format!("broad principal remains in ACL: {}", stripped));
            }
            ace_lines.push(stripped);
        }
    }
    if ace_lines.len() != 2 {
        return Err(format!(
            "unexpected ACL entry count (expected 2, got {})",
            ace_lines.len()
        ));
    }
    Ok(())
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
                .unwrap_or("powershell")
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

/// ssh.exe に渡す固定引数リストを組み立てる。
/// -F NUL/none でユーザ・システム ssh_config を完全に無視し、
/// -T (no-pty), BatchMode=yes, IdentitiesOnly=yes, StrictHostKeyChecking=yes,
/// 転送系・LocalCommand 無効化、および引用符付き UserKnownHostsFile を強制する。
pub fn build_ssh_args(req: &HelperRequest) -> Vec<String> {
    let remote_cmd = match req.shell.as_str() {
        "cmd" => "cmd.exe /Q /D".to_string(),
        "pwsh" => "pwsh.exe -NoLogo -NoProfile -NonInteractive -Command -".to_string(),
        "bash" => "bash --noprofile --norc -s".to_string(),
        "sh" => "sh -s".to_string(),
        _ => "powershell.exe -NoLogo -NoProfile -NonInteractive -Command -".to_string(),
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
    pub shell_user: String,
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
            "shell_user": self.shell_user,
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
        shell_user: String,
        now_secs: u64,
    ) {
        self.prune_expired(now_secs);
        self.evict_if_full();
        let rec = JobRecord {
            job_id: job_id.clone(),
            owner_key_id,
            shell_user,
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

    pub fn running_job_ids_by_user(&self, shell_user: &str) -> Vec<String> {
        self.jobs
            .values()
            .filter(|j| j.status == JobStatus::Running && j.shell_user == shell_user)
            .map(|j| j.job_id.clone())
            .collect()
    }

    pub fn running_job_ids_by_owner(&self, owner_key_id: &str) -> Vec<String> {
        self.jobs
            .values()
            .filter(|j| j.status == JobStatus::Running && j.owner_key_id == owner_key_id)
            .map(|j| j.job_id.clone())
            .collect()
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
    fn shell_ini_parses_defaults_users_and_clamps() {
        let def = parse_shell_ini(DEFAULT_SHELL_INI);
        assert_eq!(def, ShellConfig::default());
        assert_eq!(def.default_shell, "powershell");
        assert_eq!(def.max_workers, 5);
        assert!(!def.enabled);
        assert!(def.users.is_empty());

        let custom = parse_shell_ini(
            "shell_enabled=1\n\
             max_workers=99\n\
             default_shell=cmd\n\
             ssh_port=2222\n\
             user.myu=shell_keys/id_ed25519_myu\n\
             user.ai_read=\n",
        );
        assert!(custom.enabled);
        assert_eq!(custom.max_workers, 16);
        assert_eq!(custom.default_shell, "cmd");
        assert_eq!(custom.ssh_port, 2222);
        assert_eq!(custom.users.len(), 2);
        assert_eq!(custom.key_file_for_user("myu"), Some("shell_keys/id_ed25519_myu"));
        assert_eq!(custom.key_file_for_user("ai_read"), Some("shell_keys/id_ed25519_ai_read"));
    }

    #[test]
    fn shell_ini_rejects_malformed_ssh_fields_and_allows_spaces_in_paths() {
        let bad = concat!(
            "ssh_host=-oProxyCommand=evil\n",
            "user.-bad=shell_keys/a\n",
            "user.bad user=shell_keys/b\n",
            "user.a@b=shell_keys/c\n",
            "user.myu=has\x07bell\n",
            "known_hosts_file=bad\"quote\n",
        );
        let cfg = parse_shell_ini(bad);
        let def = ShellConfig::default();
        assert_eq!(cfg.ssh_host, def.ssh_host);
        assert!(cfg.users.is_empty());
        assert_eq!(cfg.known_hosts_file, def.known_hosts_file);

        let with_spaces = parse_shell_ini(
            "known_hosts_file=C:\\Program Files\\TouchCursorMCP\\shell_keys\\known_hosts\n\
             user.myu=C:\\Program Files\\TouchCursorMCP\\shell_keys\\id_ed25519_myu\n",
        );
        assert_eq!(
            with_spaces.known_hosts_file,
            "C:\\Program Files\\TouchCursorMCP\\shell_keys\\known_hosts"
        );
        assert_eq!(
            with_spaces.key_file_for_user("myu"),
            Some("C:\\Program Files\\TouchCursorMCP\\shell_keys\\id_ed25519_myu")
        );
    }

    #[test]
    fn default_shell_ini_places_appended_users_under_mapping_comment() {
        let updated = apply_shell_users_to_ini(
            DEFAULT_SHELL_INI,
            &[ShellUserEntry {
                user: "myu".into(),
                key_file: "shell_keys/id_ed25519_myu".into(),
            }],
        );
        let lines: Vec<&str> = updated.lines().collect();
        let comment_idx = lines
            .iter()
            .position(|l| l.starts_with("# user.<os_user>="))
            .expect("mapping comment should exist at end of DEFAULT_SHELL_INI");
        assert_eq!(
            lines.get(comment_idx + 1).copied(),
            Some("user.myu=shell_keys/id_ed25519_myu")
        );
    }

    #[test]
    fn apply_shell_users_to_ini_replaces_only_user_lines() {
        let base = "# comment\nshell_enabled=1\nuser.old=shell_keys/old\ndefault_shell=powershell\n";
        let updated = apply_shell_users_to_ini(
            base,
            &[
                ShellUserEntry {
                    user: "myu".into(),
                    key_file: "shell_keys/id_ed25519_myu".into(),
                },
                ShellUserEntry {
                    user: "ai_read".into(),
                    key_file: "shell_keys/id_ed25519_ai_read".into(),
                },
            ],
        );
        assert_eq!(
            updated,
            "# comment\nshell_enabled=1\nuser.myu=shell_keys/id_ed25519_myu\nuser.ai_read=shell_keys/id_ed25519_ai_read\ndefault_shell=powershell\n"
        );
        let parsed = parse_shell_ini(&updated);
        assert_eq!(parsed.users.len(), 2);
        assert_eq!(parsed.key_file_for_user("old"), None);
    }

    #[test]
    fn ssh_args_enforce_hardening_flags_and_quote_known_hosts() {
        let req = HelperRequest {
            host: "127.0.0.1".into(),
            port: 22,
            user: "myu".into(),
            key_file: "C:\\Program Files\\TouchCursorMCP\\shell_keys\\id_ed25519_myu".into(),
            known_hosts_file: "C:\\Program Files\\TouchCursorMCP\\shell_keys\\known_hosts".into(),
            shell: "powershell".into(),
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
        assert_eq!(args[dash_pos + 1], "myu@127.0.0.1");
        assert_eq!(
            args.last().unwrap(),
            "powershell.exe -NoLogo -NoProfile -NonInteractive -Command -"
        );
        assert!(!args.iter().any(|a| a.contains("Get-Date")));

        let mut pwsh_req = req.clone();
        pwsh_req.shell = "pwsh".into();
        assert_eq!(
            build_ssh_args(&pwsh_req).last().unwrap(),
            "pwsh.exe -NoLogo -NoProfile -NonInteractive -Command -"
        );

        let mut cmd_req = req.clone();
        cmd_req.shell = "cmd".into();
        assert_eq!(build_ssh_args(&cmd_req).last().unwrap(), "cmd.exe /Q /D");

        let mut bash_req = req.clone();
        bash_req.shell = "bash".into();
        assert_eq!(
            build_ssh_args(&bash_req).last().unwrap(),
            "bash --noprofile --norc -s"
        );

        let mut sh_req = req.clone();
        sh_req.shell = "sh".into();
        assert_eq!(build_ssh_args(&sh_req).last().unwrap(), "sh -s");
    }

    #[test]
    fn shell_ini_accepts_bash_and_sh_and_payload_normalizes_crlf() {
        let bash_cfg = parse_shell_ini("default_shell=bash\n");
        assert_eq!(bash_cfg.default_shell, "bash");

        let sh_cfg = parse_shell_ini("default_shell=SH\n");
        assert_eq!(sh_cfg.default_shell, "sh");

        let bad_cfg = parse_shell_ini("default_shell=zsh\n");
        assert_eq!(bad_cfg.default_shell, "powershell");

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
        assert!(build_shell_stdin_payload("powershell", "Get-Date")
            .starts_with("[Console]::OutputEncoding = [System.Text.Encoding]::UTF8\n"));
    }

    #[test]
    fn shell_caller_authorization_enforces_bearer_and_shell_user() {
        // 1. 鍵 + 有効な shell_user → 許可
        let ok = authorize_shell_caller(
            true,
            ShellCallerKind::Bearer {
                token_id: "t1",
                name: "agy",
                shell_user: Some("myu"),
            },
        );
        assert_eq!(ok, Ok(("t1".into(), "agy".into(), "myu".into())));

        // 2. Bearer + shell_user なし → 拒否
        let no_user = authorize_shell_caller(
            true,
            ShellCallerKind::Bearer {
                token_id: "t2",
                name: "viewer",
                shell_user: None,
            },
        );
        assert!(no_user.is_err());

        // 3. Bearer + 不正トークンの shell_user → 拒否
        let bad_user = authorize_shell_caller(
            true,
            ShellCallerKind::Bearer {
                token_id: "t3",
                name: "bad",
                shell_user: Some("-oProxyCommand=evil"),
            },
        );
        assert!(bad_user.is_err());

        // 4. 標準口 Key 認証 → 拒否
        let key_caller = authorize_shell_caller(true, ShellCallerKind::Key);
        assert!(key_caller.is_err());

        // 5. shell_enabled = false → トークンに紐付けがあっても拒否
        let disabled = authorize_shell_caller(
            false,
            ShellCallerKind::Bearer {
                token_id: "t1",
                name: "agy",
                shell_user: Some("myu"),
            },
        );
        assert!(disabled.is_err());
    }

    #[test]
    fn format_stderr_head_cleans_and_truncates_utf8() {
        assert_eq!(format_stderr_head("   \r\n\t ", 512), None);
        assert_eq!(
            format_stderr_head("line1\r\n  line2\x07\nline3", 512),
            Some("line1 line2 line3".into())
        );
        assert_eq!(
            format_stderr_head("あいうえおかきく", 6),
            Some("あいう...".into())
        );
    }

    #[test]
    fn parse_known_hosts_fingerprint_extracts_and_normalizes_sha256() {
        let sample = "3072 SHA256:zzzzzz999999 127.0.0.1 (RSA)\n256 SHA256:abcdef123456 127.0.0.1 (ED25519)\n256 SHA256:abcdef123456 127.0.0.1 (ED25519)\n";
        assert_eq!(
            parse_known_hosts_fingerprint(sample),
            Some("SHA256:abcdef123456 (ED25519) / SHA256:zzzzzz999999 (RSA)".into())
        );
        assert_eq!(parse_known_hosts_fingerprint(""), None);
    }

    #[test]
    fn whoami_sid_and_strict_icacls_verification() {
        let who = "\"DESKTOP\\myu\",\"S-1-5-21-1234567890-111111111-222222222-1001\"\r\n";
        assert_eq!(
            parse_whoami_user_sid(who),
            Some("S-1-5-21-1234567890-111111111-222222222-1001".into())
        );
        assert_eq!(parse_whoami_user_sid("garbage"), None);

        let target = "C:\\Users\\auto\\AppData\\Local\\TouchCursor\\shell_keys";
        let ok_acl = format!(
            "{} NT AUTHORITY\\SYSTEM:(F)\r\n            DESKTOP\\auto:(F)\r\n\r\n1 個のファイルが正常に処理されました\r\n",
            target
        );
        assert!(verify_strict_icacls_output(&ok_acl, target).is_ok());

        let spaced_target = "C:\\Users\\John Doe\\AppData\\Local\\TouchCursor\\shell_keys\\id_ed25519_myu";
        let spaced_ok = format!(
            "{} NT AUTHORITY\\SYSTEM:(F)\r\n            DESKTOP\\John Doe:(F)\r\n",
            spaced_target
        );
        assert!(verify_strict_icacls_output(&spaced_ok, spaced_target).is_ok());

        let extra_acl = format!(
            "{} DESKTOP\\auto:(F)\r\n            NT AUTHORITY\\SYSTEM:(F)\r\n            DESKTOP\\other:(R)\r\n",
            target
        );
        assert!(verify_strict_icacls_output(&extra_acl, target).is_err());

        // resolve_exe_relative("shell_keys/id_ed25519_myu.new") のように / と \ が混在しても一致すること
        let mixed_target = "C:\\Users\\auto\\AppData\\Local\\TouchCursor\\shell_keys/id_ed25519_myu.new";
        let mixed_ok = "C:\\Users\\auto\\AppData\\Local\\TouchCursor\\shell_keys\\id_ed25519_myu.new NT AUTHORITY\\SYSTEM:(F)\r\n            DESKTOP\\users_ops:(F)\r\n";
        assert!(verify_strict_icacls_output(mixed_ok, mixed_target).is_ok());

        let broad_acl = format!(
            "{} BUILTIN\\Users:(RX)\r\n            NT AUTHORITY\\SYSTEM:(F)\r\n",
            target
        );
        assert!(verify_strict_icacls_output(&broad_acl, target).is_err());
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
        buf.insert_running("j1".into(), "keyA".into(), "myu".into(), 100);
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
        assert!(buf.get_owned("j1", "keyB", 110).is_none());
        let owned = buf.get_owned("j1", "keyA", 110).unwrap();
        assert_eq!(owned.shell_user, "myu");
        assert_eq!(owned.to_json()["shell_user"], "myu");

        buf.insert_running("j2".into(), "keyA".into(), "ai_read".into(), 110);
        buf.insert_running("j3".into(), "keyA".into(), "ai_read".into(), 115);
        assert!(buf.get_owned("j1", "keyA", 115).is_none());
        assert!(buf.get_owned("j2", "keyA", 115).is_some());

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

        buf.insert_running("j4".into(), "keyA".into(), "ai_read".into(), 200);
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
