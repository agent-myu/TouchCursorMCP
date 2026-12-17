//! `mcp-shell.ini` の設定構造体・パース・書き戻し。

use super::{
    default_key_file_for_target, default_key_file_for_user, format_remote_target,
    is_valid_local_shell_kind, is_valid_remote_shell_kind, is_valid_ssh_host, is_valid_ssh_path,
    is_valid_ssh_token, parse_remote_target_input,
};

/// リモート SSH 接続先 (`user@host:port`) と秘密鍵・シェル種別の対応
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellUserEntry {
    pub user: String,
    pub host: String,
    pub port: u16,
    pub key_file: String,
    pub shell: Option<String>,
}

impl ShellUserEntry {
    /// 既定ホスト (`127.0.0.1:22`) のエントリを作る簡易コンストラクタ
    pub fn local_ssh(user: impl Into<String>, key_file: impl Into<String>) -> Self {
        Self {
            user: user.into(),
            host: "127.0.0.1".into(),
            port: 22,
            key_file: key_file.into(),
            shell: None,
        }
    }

    /// 正規化された接続先識別子 (`user@host:port`)
    pub fn target_id(&self) -> String {
        format_remote_target(&self.user, &self.host, self.port)
    }

    /// 実際に使用するリモートシェル種別
    pub fn effective_shell<'a>(&'a self, default_shell: &'a str) -> &'a str {
        self.shell.as_deref().unwrap_or(default_shell)
    }

    /// トークンに保存されたターゲット文字列（新形式 `user@host:port` または旧形式 `user`）と一致するか
    pub fn matches_target(&self, target: &str, default_host: &str, default_port: u16) -> bool {
        let t = target.trim();
        if t == self.target_id() {
            return true;
        }
        if !t.contains('@') {
            return self.user == t && self.host == default_host && self.port == default_port;
        }
        if let Some((u, h, p)) = parse_remote_target_input(t, default_host, default_port) {
            return self.user == u && self.host == h && self.port == p;
        }
        false
    }
}

/// 既定の mcp-shell.ini 内容 (exe と同じフォルダに無ければ自動生成)
pub const DEFAULT_SHELL_INI: &str = "\
# mcp-shell settings - managed alongside TouchCursorMCP.
# Master switch for command execution (0=off, 1=on; toggled from Public tab)
shell_enabled=0

# Default sshd host and port for shorthand entries
ssh_host=127.0.0.1
ssh_port=22

# Pinned host key file relative to exe directory (or absolute path)
known_hosts_file=shell_keys/known_hosts

# Local direct execution shell: powershell | pwsh | cmd
local_shell=powershell

# Default remote shell wrapper: powershell | pwsh | cmd | bash | sh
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

# Remote SSH target -> private key (|shell) mappings (managed from Command Settings UI):
# user.<user>@<host>:<port>=shell_keys/id_ed25519_<user>|powershell
";

#[derive(Clone, Debug, PartialEq)]
pub struct ShellConfig {
    pub enabled: bool,
    pub ssh_host: String,
    pub ssh_port: u16,
    pub known_hosts_file: String,
    pub users: Vec<ShellUserEntry>,
    pub local_shell: String,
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
            local_shell: "powershell".into(),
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
    /// ターゲット文字列 (`user@host:port` または旧形式 `user`) に一致するリモート接続先を返す
    pub fn find_target(&self, target: &str) -> Option<&ShellUserEntry> {
        self.users
            .iter()
            .find(|u| u.matches_target(target, &self.ssh_host, self.ssh_port))
    }

    /// 後方互換ヘルパー: 登録済み接続先に対応する秘密鍵パスを返す
    pub fn key_file_for_user(&self, target: &str) -> Option<&str> {
        self.find_target(target).map(|u| u.key_file.as_str())
    }
}

/// mcp-shell.ini のパース。異常値は無視して安全な既定値を保ち、数値は範囲にクランプする。
/// `ssh_host` / `ssh_port` を先に確定してから `user.*` 行を解決するため、行順に依存しない。
pub fn parse_shell_ini(text: &str) -> ShellConfig {
    let mut cfg = ShellConfig::default();
    let mut raw_users: Vec<(&str, &str)> = Vec::new();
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
        if let Some(target_key) = k.strip_prefix("user.") {
            raw_users.push((target_key.trim(), v));
            continue;
        }
        match k {
            "shell_enabled" => cfg.enabled = v == "1",
            "ssh_host" if is_valid_ssh_host(v) => cfg.ssh_host = v.to_string(),
            "ssh_port" => {
                if let Ok(p) = v.parse::<u16>() {
                    if p >= 1 {
                        cfg.ssh_port = p;
                    }
                }
            }
            "known_hosts_file" if is_valid_ssh_path(v) => cfg.known_hosts_file = v.to_string(),
            "local_shell" => {
                let low = v.to_ascii_lowercase();
                if is_valid_local_shell_kind(&low) {
                    cfg.local_shell = low;
                }
            }
            "default_shell" => {
                let low = v.to_ascii_lowercase();
                if is_valid_remote_shell_kind(&low) {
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

    for (target_key, v) in raw_users {
        let Some((user, host, port)) =
            parse_remote_target_input(target_key, &cfg.ssh_host, cfg.ssh_port)
        else {
            continue;
        };
        let (key_part, shell_opt) = match v.split_once('|') {
            Some((kp, sp)) => {
                let low = sp.trim().to_ascii_lowercase();
                let sh = if is_valid_remote_shell_kind(&low) {
                    Some(low)
                } else {
                    None
                };
                (kp.trim(), sh)
            }
            None => (v, None),
        };
        let key_file = if key_part.is_empty() {
            if !target_key.contains('@') {
                default_key_file_for_user(&user)
            } else {
                default_key_file_for_target(&user, &host, port)
            }
        } else if is_valid_ssh_path(key_part) {
            key_part.to_string()
        } else {
            continue;
        };
        let tid = format_remote_target(&user, &host, port);
        if let Some(existing) = cfg.users.iter_mut().find(|u| u.target_id() == tid) {
            existing.key_file = key_file;
            existing.shell = shell_opt;
        } else {
            cfg.users.push(ShellUserEntry {
                user,
                host,
                port,
                key_file,
                shell: shell_opt,
            });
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
        .filter(|u| {
            is_valid_ssh_token(&u.user)
                && is_valid_ssh_host(&u.host)
                && u.port >= 1
                && is_valid_ssh_path(&u.key_file)
        })
        .map(|u| {
            let key_part = format!("user.{}", u.target_id());
            match u.shell.as_deref() {
                Some(sh) if is_valid_remote_shell_kind(sh) => {
                    format!("{}={}|{}", key_part, u.key_file, sh)
                }
                _ => format!("{}={}", key_part, u.key_file),
            }
        })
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

