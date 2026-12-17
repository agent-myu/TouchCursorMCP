//! mcp-shell に関する純粋ロジック (ローカル直起動／リモート SSH 接続先管理、
//! mcp-shell.ini 解析、known_hosts マルチホスト管理、ワーカー IPC、
//! ssh.exe / ローカルシェル引数構築、認可判定、結果リングバッファ、ログ整形)。
//!
//! OS 依存のプロセス起動・ファイル IO は app 側 (`shell_helper` /
//! `shell_jobs` / `config` / `picker::shell_ui`) が担い、ここはユニットテスト可能な
//! 純粋関数とデータ構造だけを持つ。

use std::collections::{HashMap, VecDeque};

use serde_json::{json, Value};

/// audit.log / ログ欄へ載せる stderr 先頭の最大文字数
pub const MAX_STDERR_HEAD_CHARS: usize = 512;

/// ローカル直起動を示す予約ターゲット識別子 (リモートは必ず `@` を含む `user@host:port` のため衝突しない)
pub const LOCAL_TARGET: &str = "local";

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

/// 実行経路種別
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecMode {
    Local,
    Remote,
}

impl ExecMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            ExecMode::Local => "local",
            ExecMode::Remote => "remote",
        }
    }

    pub fn log_tag(&self) -> &'static str {
        match self {
            ExecMode::Local => "ローカル",
            ExecMode::Remote => "リモート",
        }
    }
}

/// ログインユーザー名用の安全なトークン判定。
/// オプション誤認 (`-` 始まり)、空白、制御文字、`"`、`@`、パス区切り (`/` `\`)、`=`、`|`、`:` を拒否する。
pub fn is_valid_ssh_token(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && !s.chars().any(|c| {
            c.is_control()
                || c.is_whitespace()
                || matches!(c, '"' | '@' | '/' | '\\' | '=' | '|' | ':')
        })
}

/// SSH ホスト名 / IP アドレス用の安全な判定 (IPv6 アドレスの `:` は許可)。
pub fn is_valid_ssh_host(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && !s.chars().any(|c| {
            c.is_control()
                || c.is_whitespace()
                || matches!(c, '"' | '@' | '/' | '\\' | '=' | '|' | '[' | ']' | ',')
        })
}

/// known_hosts_file / 秘密鍵パス / audit_log_file 用のパス値判定。
/// スペースを含む Windows パスは許可しつつ、制御文字・`"`・`|` を拒否する。
pub fn is_valid_ssh_path(s: &str) -> bool {
    !s.is_empty() && !s.chars().any(|c| c.is_control() || matches!(c, '"' | '|'))
}

/// リモートシェル種別の妥当性判定
pub fn is_valid_remote_shell_kind(s: &str) -> bool {
    matches!(s, "powershell" | "pwsh" | "cmd" | "bash" | "sh")
}

/// ローカル直起動シェル種別の妥当性判定 (Windows ローカルシェルのみ)
pub fn is_valid_local_shell_kind(s: &str) -> bool {
    matches!(s, "powershell" | "pwsh" | "cmd")
}

/// `user@host:port` 形式へ正規化する (IPv6 ホストは `[host]` で囲む)
pub fn format_remote_target(user: &str, host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("{}@[{}]:{}", user, host, port)
    } else {
        format!("{}@{}:{}", user, host, port)
    }
}

/// 入力文字列 (`myu` / `myu@host` / `myu@host:port` / `myu@[::1]:2222`) を `(user, host, port)` へ分解する。
/// - `@` が無い場合: `(input, default_host, default_port)`
/// - `@` がある場合: ポート省略時は `22`
pub fn parse_remote_target_input(
    input: &str,
    default_host: &str,
    default_port: u16,
) -> Option<(String, String, u16)> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (user_raw, host_port_opt) = match trimmed.split_once('@') {
        Some((u, hp)) => (u.trim(), Some(hp.trim())),
        None => (trimmed, None),
    };
    if !is_valid_ssh_token(user_raw) {
        return None;
    }
    let (host, port) = match host_port_opt {
        None => (default_host.to_string(), default_port),
        Some(hp) => {
            if hp.is_empty() {
                return None;
            }
            if let Some(rest) = hp.strip_prefix('[') {
                let (h, after) = rest.split_once(']')?;
                let p = if after.is_empty() {
                    22
                } else if let Some(pstr) = after.strip_prefix(':') {
                    let p = pstr.parse::<u16>().ok()?;
                    if p == 0 {
                        return None;
                    }
                    p
                } else {
                    return None;
                };
                (h.to_string(), p)
            } else if let Some((h, pstr)) = hp.rsplit_once(':') {
                if h.contains(':') {
                    (hp.to_string(), 22)
                } else {
                    let p = pstr.parse::<u16>().ok()?;
                    if p == 0 {
                        return None;
                    }
                    (h.to_string(), p)
                }
            } else {
                (hp.to_string(), 22)
            }
        }
    };
    if !is_valid_ssh_host(&host) {
        return None;
    }
    Some((user_raw.to_string(), host, port))
}

/// トークンに設定された `shell_user`（実行先ターゲット）が妥当か判定する。
/// `"local"` / `user@host:port` / 後方互換の単純ユーザー名を許可する。
pub fn is_valid_shell_target(s: &str) -> bool {
    let trimmed = s.trim();
    if trimmed == LOCAL_TARGET {
        return true;
    }
    if trimmed.contains('@') {
        parse_remote_target_input(trimmed, "127.0.0.1", 22).is_some()
    } else {
        is_valid_ssh_token(trimmed)
    }
}

/// ターゲット識別子がローカル直起動かどうか
pub fn is_local_target(target: &str) -> bool {
    target.trim() == LOCAL_TARGET
}

/// OS ユーザー名から既定の接続用秘密鍵パス (127.0.0.1:22 互換) を作る
pub fn default_key_file_for_user(user: &str) -> String {
    format!("shell_keys/id_ed25519_{}", user)
}

/// リモート接続先 `(user, host, port)` から既定の秘密鍵パスを作る。
/// `127.0.0.1:22` は従来の `shell_keys/id_ed25519_<user>` と完全互換を維持する。
pub fn default_key_file_for_target(user: &str, host: &str, port: u16) -> String {
    if host == "127.0.0.1" && port == 22 {
        return default_key_file_for_user(user);
    }
    let safe_host: String = host
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("shell_keys/id_ed25519_{}_{}_{}", user, safe_host, port)
}

/// シェル系ツール (`exec` / `exec_result` / `exec_cancel`) の呼び出し元認可。
/// 画面共有ゲートとは独立し、公開タブの全体スイッチ (`shell_enabled`) がオンかつ
/// 名前付きトークンに有効な `shell_user` (実行先) が割り当てられているかで判定する (#42)。
pub fn authorize_shell_caller(
    shell_enabled: bool,
    caller: ShellCallerKind<'_>,
) -> Result<(String, String, String), String> {
    match caller {
        ShellCallerKind::Key => {
            Err("shell tools are only available via named Bearer tokens on the public port".into())
        }
        ShellCallerKind::Bearer { .. } if !shell_enabled => {
            Err("command execution is disabled (enable it on the Public tab)".into())
        }
        ShellCallerKind::Bearer {
            token_id,
            name,
            shell_user: Some(target),
        } => {
            let trimmed = target.trim();
            if !is_valid_shell_target(trimmed) {
                return Err(format!("invalid shell_user configured for token: {}", name));
            }
            Ok((token_id.to_string(), name.to_string(), trimmed.to_string()))
        }
        ShellCallerKind::Bearer {
            shell_user: None, ..
        } => Err("this token is not authorized for shell execution".into()),
    }
}

/// OpenSSH 公開鍵ファイル / `ssh-keygen -y` 出力から妥当な公開鍵 1 行を抽出する (#44)。
pub fn extract_openssh_pubkey_line(raw: &str) -> Option<String> {
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let mut parts = t.split_whitespace();
        let key_type = parts.next()?;
        let key_data = parts.next()?;
        let valid_type = matches!(
            key_type,
            "ssh-ed25519"
                | "ssh-rsa"
                | "ecdsa-sha2-nistp256"
                | "ecdsa-sha2-nistp384"
                | "ecdsa-sha2-nistp521"
                | "sk-ssh-ed25519@openssh.com"
                | "sk-ecdsa-sha2-nistp256@openssh.com"
        );
        if valid_type && !key_data.is_empty() && !t.chars().any(|c| c.is_control()) {
            return Some(t.to_string());
        }
    }
    None
}

/// 既存秘密鍵ファイル選択ダイアログで選ばれたパスの妥当性検証 (#43)。
pub fn validate_selected_private_key_path(path: &str) -> Result<(), &'static str> {
    let trimmed = path.trim();
    if !is_valid_ssh_path(trimmed) {
        return Err("鍵パスに使用できない文字が含まれています（制御文字・\"・| は不可）。");
    }
    if trimmed.to_ascii_lowercase().ends_with(".pub") {
        return Err("公開鍵 (.pub) ではなく、秘密鍵ファイルを選択してください。");
    }
    Ok(())
}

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

/// OpenSSH known_hosts 形式のホスト表記を返す (port 22 は `host`、非 22 は `[host]:port`)
pub fn known_hosts_host_token(host: &str, port: u16) -> String {
    if port == 22 {
        host.to_string()
    } else {
        format!("[{}]:{}", host, port)
    }
}

/// known_hosts の 1 行が指定 `host:port` のエントリを含むか判定する
pub fn known_hosts_line_matches_host(line: &str, host: &str, port: u16) -> bool {
    let t = line.trim();
    if t.is_empty() || t.starts_with('#') {
        return false;
    }
    let Some(first) = t.split_whitespace().next() else {
        return false;
    };
    let expected = known_hosts_host_token(host, port);
    first.split(',').any(|tok| tok.eq_ignore_ascii_case(&expected))
}

/// known_hosts 全文に指定 `host:port` のホスト鍵行が含まれているか判定する
pub fn known_hosts_has_host(content: &str, host: &str, port: u16) -> bool {
    content
        .lines()
        .any(|l| known_hosts_line_matches_host(l, host, port))
}

/// known_hosts 全文から指定 `host:port` に一致する行だけを抽出する
pub fn extract_known_hosts_for_host(content: &str, host: &str, port: u16) -> String {
    let matched: Vec<&str> = content
        .lines()
        .filter(|l| known_hosts_line_matches_host(l, host, port))
        .collect();
    if matched.is_empty() {
        String::new()
    } else {
        matched.join("\n") + "\n"
    }
}

/// 既存 known_hosts から指定 `host:port` の行だけを除去し、新しい行を追記して返す (他ホストは保持)
pub fn merge_known_hosts_for_host(
    existing: &str,
    host: &str,
    port: u16,
    new_lines: &[&str],
) -> String {
    let expected = known_hosts_host_token(host, port);
    let mut out: Vec<String> = Vec::new();
    for raw in existing.lines() {
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        if t.starts_with('#') {
            out.push(raw.to_string());
            continue;
        }
        let mut parts = t.splitn(2, char::is_whitespace);
        let Some(first) = parts.next() else {
            continue;
        };
        let rest = parts.next().unwrap_or("").trim_start();
        let remaining_hosts: Vec<&str> = first
            .split(',')
            .filter(|tok| !tok.is_empty() && !tok.eq_ignore_ascii_case(&expected))
            .collect();
        if remaining_hosts.is_empty() {
            continue;
        }
        if remaining_hosts.len() == first.split(',').count() {
            out.push(raw.to_string());
        } else if !rest.is_empty() {
            out.push(format!("{} {}", remaining_hosts.join(","), rest));
        }
    }
    for nl in new_lines {
        let trimmed = nl.trim();
        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            out.push(trimmed.to_string());
        }
    }
    if out.is_empty() {
        String::new()
    } else {
        out.join("\n") + "\n"
    }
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
    pub mode: String,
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
    pub fn is_local(&self) -> bool {
        self.mode == "local"
    }

    pub fn to_json_string(&self) -> String {
        json!({
            "mode": self.mode,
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
        let mode = v
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("remote")
            .to_string();
        if mode != "remote" && mode != "local" {
            return Err(format!("invalid mode: {}", mode));
        }
        let shell = v
            .get("shell")
            .and_then(Value::as_str)
            .unwrap_or("powershell")
            .to_ascii_lowercase();
        let command = get_str("command")?;
        let timeout_ms = v
            .get("timeout_ms")
            .and_then(Value::as_u64)
            .unwrap_or(600_000)
            .clamp(1_000, 1_800_000);
        let max_output_bytes = v
            .get("max_output_bytes")
            .and_then(Value::as_u64)
            .unwrap_or(65_536)
            .clamp(1024, 262_144) as usize;

        if mode == "local" {
            if !is_valid_local_shell_kind(&shell) {
                return Err(format!("unsupported local shell: {}", shell));
            }
            return Ok(Self {
                mode,
                host: String::new(),
                port: 0,
                user: String::new(),
                key_file: String::new(),
                known_hosts_file: String::new(),
                shell,
                command,
                timeout_ms,
                max_output_bytes,
            });
        }

        if !is_valid_remote_shell_kind(&shell) {
            return Err(format!("unsupported remote shell: {}", shell));
        }
        let host = get_str("host")?;
        let user = get_str("user")?;
        if !is_valid_ssh_host(&host) {
            return Err(format!("invalid ssh host: {}", host));
        }
        if !is_valid_ssh_token(&user) {
            return Err(format!("invalid ssh user: {}", user));
        }
        let port = v.get("port").and_then(Value::as_u64).unwrap_or(22);
        if port == 0 || port > 65535 {
            return Err(format!("invalid ssh port: {}", port));
        }
        Ok(Self {
            mode,
            host,
            port: port as u16,
            user,
            key_file: get_str("key_file")?,
            known_hosts_file: get_str("known_hosts_file")?,
            shell,
            command,
            timeout_ms,
            max_output_bytes,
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

/// ローカル直起動用の実行ファイル名と固定引数リストを返す。
pub fn build_local_shell_args(shell: &str) -> (&'static str, Vec<&'static str>) {
    match shell {
        "cmd" => ("cmd.exe", vec!["/Q", "/D"]),
        "pwsh" => (
            "pwsh.exe",
            vec!["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", "-"],
        ),
        _ => (
            "powershell.exe",
            vec!["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", "-"],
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

/// 古い Windows 付属 OpenSSH と新しい sshd (OpenSSH 9.x 等) の間で
/// `choose_kex: unsupported KEX method` を回避する互換 KEX 一覧 (#45)。
pub const COMPAT_KEX_ALGORITHMS: &str = "curve25519-sha256,curve25519-sha256@libssh.org,ecdh-sha2-nistp256,ecdh-sha2-nistp384,ecdh-sha2-nistp521,diffie-hellman-group14-sha256";

/// `ssh-keyscan.exe` が新しい sshd の KEX 非対応で失敗した際のフォールバック用 `ssh.exe` 引数 (#45)。
/// `PreferredAuthentications=none` でログイン試行せず、`StrictHostKeyChecking=accept-new` で
/// 一時 known_hosts へ `ssh-ed25519` ホスト鍵だけを書き出させる。
pub fn build_ssh_hostkey_fetch_args(
    host: &str,
    port: u16,
    user: &str,
    tmp_known_hosts: &str,
) -> Vec<String> {
    #[cfg(windows)]
    let null_config = "NUL";
    #[cfg(not(windows))]
    let null_config = "none";

    vec![
        "-F".to_string(),
        null_config.to_string(),
        "-o".to_string(),
        "BatchMode=yes".to_string(),
        "-o".to_string(),
        "ConnectTimeout=5".to_string(),
        "-o".to_string(),
        "StrictHostKeyChecking=accept-new".to_string(),
        "-o".to_string(),
        format!("UserKnownHostsFile=\"{}\"", tmp_known_hosts),
        "-o".to_string(),
        "GlobalKnownHostsFile=none".to_string(),
        "-o".to_string(),
        "HashKnownHosts=no".to_string(),
        "-o".to_string(),
        "HostKeyAlgorithms=ssh-ed25519".to_string(),
        "-o".to_string(),
        format!("KexAlgorithms={}", COMPAT_KEX_ALGORITHMS),
        "-o".to_string(),
        "PreferredAuthentications=none".to_string(),
        "-o".to_string(),
        "IdentitiesOnly=yes".to_string(),
        "-o".to_string(),
        "ClearAllForwardings=yes".to_string(),
        "-o".to_string(),
        "ForwardAgent=no".to_string(),
        "-o".to_string(),
        "ForwardX11=no".to_string(),
        "-o".to_string(),
        "PermitLocalCommand=no".to_string(),
        "-p".to_string(),
        port.to_string(),
        "--".to_string(),
        format!("{}@{}", user, host),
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


/// OpenSSH (`ssh-keyscan` / `ssh` 等) が日本語 Windows の CP932 エラー文を
/// `\202\273\202\314...` のように 8 進数エスケープして stderr へ出すケースを
/// 生バイト列へ戻す。ASCII 領域 (`0x00..=0x7F`) は Windows パス等の誤変換を
/// 避けるため触らず、非 ASCII (`0x80..=0xFF`, 8 進 `\200`〜`\377`) のみ復元する。
pub fn unescape_octal_bytes(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'\\' && i + 1 < raw.len() && raw[i + 1] == b'\\' {
            out.push(b'\\');
            out.push(b'\\');
            i += 2;
            continue;
        }
        if raw[i] == b'\\' && i + 3 < raw.len() {
            let d0 = raw[i + 1];
            let d1 = raw[i + 2];
            let d2 = raw[i + 3];
            if (b'2'..=b'3').contains(&d0)
                && (b'0'..=b'7').contains(&d1)
                && (b'0'..=b'7').contains(&d2)
            {
                let val = ((d0 - b'0') << 6) | ((d1 - b'0') << 3) | (d2 - b'0');
                out.push(val);
                i += 4;
                continue;
            }
        }
        out.push(raw[i]);
        i += 1;
    }
    out
}

/// 名前付きトークンの命名規則を検証する。
/// 表示側で割り当て先を `[ローカル]` / `[user@host:port]` の形式で自動付与するため、
/// 名前本体に `[` や `]` を含めると紛れる。命名時点で拒否する。
pub fn validate_token_name(name: &str) -> Result<(), &'static str> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("名前を入れてください");
    }
    if trimmed.contains('[') || trimmed.contains(']') {
        return Err("名前に [ ] は使えません");
    }
    Ok(())
}

/// OAuth 経由など外部から渡されるトークン名から `[` `]` を無害化する。
pub fn sanitize_token_name_brackets(name: &str) -> String {
    let replaced: String = name
        .trim()
        .chars()
        .map(|c| if c == '[' || c == ']' { '_' } else { c })
        .collect();
    if replaced.is_empty() {
        "oauth".to_string()
    } else {
        replaced
    }
}

/// トークン表示名に割り当て先を `[...]` で自動付与する (保存名は変更しない)。
/// 例: `myu [ローカル]` / `myu [myu@127.0.0.1:22]` / 未割り当て時は `myu`。
pub fn format_token_display_name(name: &str, shell_user: Option<&str>) -> String {
    let base = {
        let t = name.trim();
        if t.is_empty() { "(無名)" } else { t }
    };
    match shell_user
        .map(str::trim)
        .filter(|s| is_valid_shell_target(s))
    {
        None => base.to_string(),
        Some(t) if is_local_target(t) => format!("{} [ローカル]", base),
        Some(t) => format!("{} [{}]", base, t),
    }
}


/// ローカル／リモート接続テスト失敗時の短い表示文を作る (#36, #37)。
/// 制御文字・改行を潰して max_chars 文字に切り詰め、「失敗: <理由>（ログ参照）」形式にする。
pub fn format_test_failure_inline(err: &str, max_chars: usize) -> String {
    let cleaned: String = err
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let compact: String = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.is_empty() {
        return "失敗（ログ参照）".to_string();
    }
    let count = compact.chars().count();
    let head = if max_chars == 0 || count <= max_chars {
        compact
    } else {
        let mut t: String = compact.chars().take(max_chars).collect();
        t.push('…');
        t
    };
    format!("失敗: {}（ログ参照）", head)
}

/// tools/list で公開する `exec` ツールの説明文を生成する (#40)。
/// 接続先ホスト名・ユーザー名は露出せず、経路 (ローカル / リモート SSH) とシェル種別のみ伝える。
pub fn build_exec_tool_description(is_local: bool, shell: &str) -> String {
    let shell_label = match shell.trim().to_ascii_lowercase().as_str() {
        "powershell" => "PowerShell",
        "pwsh" => "PowerShell (pwsh)",
        "cmd" => "cmd.exe",
        "bash" => "bash",
        "sh" => "sh",
        other if !other.is_empty() => shell.trim(),
        _ => "shell",
    };
    if is_local {
        format!(
            "Run a non-interactive command locally on this host PC via {}. Waits briefly for fast commands and returns {{job_id, shell_user, status, exit_code, stdout, stderr, truncated}} or {{job_id, shell_user, status: \"running\"}} for longer jobs.",
            shell_label
        )
    } else {
        format!(
            "Run a non-interactive command on the remote target over SSH via {}. Waits briefly for fast commands and returns {{job_id, shell_user, status, exit_code, stdout, stderr, truncated}} or {{job_id, shell_user, status: \"running\"}} for longer jobs.",
            shell_label
        )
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
            "user.a@b@c=shell_keys/c\n",
            "user.a@-evil=shell_keys/d\n",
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
                host: "127.0.0.1".into(),
                port: 22,
                key_file: "shell_keys/id_ed25519_myu".into(),
                shell: Some("powershell".into()),
            }],
        );
        let lines: Vec<&str> = updated.lines().collect();
        let comment_idx = lines
            .iter()
            .position(|l| l.starts_with("# user.<user>@<host>:<port>="))
            .expect("mapping comment should exist at end of DEFAULT_SHELL_INI");
        assert_eq!(
            lines.get(comment_idx + 1).copied(),
            Some("user.myu@127.0.0.1:22=shell_keys/id_ed25519_myu|powershell")
        );
    }

    #[test]
    fn apply_shell_users_to_ini_replaces_only_user_lines() {
        let base = "# comment\nshell_enabled=1\nuser.old=shell_keys/old\ndefault_shell=powershell\n";
        let updated = apply_shell_users_to_ini(
            base,
            &[
                ShellUserEntry::local_ssh("myu", "shell_keys/id_ed25519_myu"),
                ShellUserEntry {
                    user: "ai_read".into(),
                    host: "192.168.1.50".into(),
                    port: 2222,
                    key_file: "shell_keys/id_ed25519_ai_read_192_168_1_50_2222".into(),
                    shell: Some("bash".into()),
                },
            ],
        );
        assert_eq!(
            updated,
            "# comment\nshell_enabled=1\nuser.myu@127.0.0.1:22=shell_keys/id_ed25519_myu\nuser.ai_read@192.168.1.50:2222=shell_keys/id_ed25519_ai_read_192_168_1_50_2222|bash\ndefault_shell=powershell\n"
        );
        let parsed = parse_shell_ini(&updated);
        assert_eq!(parsed.users.len(), 2);
        assert_eq!(parsed.key_file_for_user("old"), None);
    }

    #[test]
    fn ssh_args_enforce_hardening_flags_and_quote_known_hosts() {
        let req = HelperRequest {
            mode: "remote".into(),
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

        // 5. リモート形式 (user@host:port / IPv6) と local の割り当てが通る (#25 回帰テスト)
        let (_, _, t_remote) = authorize_shell_caller(
            true,
            ShellCallerKind::Bearer {
                token_id: "tok1",
                name: "myu-rc4",
                shell_user: Some("myu@127.0.0.1:22"),
            },
        )
        .unwrap();
        assert_eq!(t_remote, "myu@127.0.0.1:22");
        let (_, _, t_v6) = authorize_shell_caller(
            true,
            ShellCallerKind::Bearer {
                token_id: "tok1",
                name: "myu-rc4",
                shell_user: Some("myu@[::1]:2222"),
            },
        )
        .unwrap();
        assert_eq!(t_v6, "myu@[::1]:2222");
        let (_, _, t_local) = authorize_shell_caller(
            true,
            ShellCallerKind::Bearer {
                token_id: "tok1",
                name: "myu-rc4",
                shell_user: Some("local"),
            },
        )
        .unwrap();
        assert_eq!(t_local, "local");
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

    #[test]
    fn remote_target_parse_and_backward_compat() {
        assert_eq!(
            parse_remote_target_input("myu", "127.0.0.1", 22),
            Some(("myu".into(), "127.0.0.1".into(), 22))
        );
        assert_eq!(
            parse_remote_target_input("myu@192.168.1.10", "127.0.0.1", 22),
            Some(("myu".into(), "192.168.1.10".into(), 22))
        );
        assert_eq!(
            parse_remote_target_input("myu@192.168.1.10:2222", "127.0.0.1", 22),
            Some(("myu".into(), "192.168.1.10".into(), 2222))
        );
        assert_eq!(
            parse_remote_target_input("myu@[::1]:2222", "127.0.0.1", 22),
            Some(("myu".into(), "::1".into(), 2222))
        );
        assert_eq!(parse_remote_target_input("-evil@127.0.0.1:22", "127.0.0.1", 22), None);
        assert_eq!(parse_remote_target_input("myu@-evil:22", "127.0.0.1", 22), None);
        assert_eq!(parse_remote_target_input("myu@host:0", "127.0.0.1", 22), None);

        let cfg = parse_shell_ini(
            "user.legacy=shell_keys/id_ed25519_legacy\n\
             ssh_host=10.0.0.5\n\
             ssh_port=2200\n\
             local_shell=cmd\n\
             user.wsl@127.0.0.1:2222=shell_keys/id_ed25519_wsl|bash\n",
        );
        assert_eq!(cfg.local_shell, "cmd");
        let legacy = cfg.find_target("legacy").expect("legacy lookup works");
        assert_eq!(legacy.host, "10.0.0.5");
        assert_eq!(legacy.port, 2200);
        assert_eq!(legacy.effective_shell(&cfg.default_shell), "powershell");
        let wsl = cfg.find_target("wsl@127.0.0.1:2222").expect("new target lookup");
        assert_eq!(wsl.effective_shell(&cfg.default_shell), "bash");
    }

    #[test]
    fn known_hosts_merge_preserves_other_hosts_and_replaces_target() {
        let existing = "\
127.0.0.1 ssh-ed25519 AAAA_OLD_LOCAL
[192.168.1.10]:2222 ssh-ed25519 AAAA_REMOTE_KEEP
";
        assert!(known_hosts_has_host(existing, "127.0.0.1", 22));
        assert!(known_hosts_has_host(existing, "192.168.1.10", 2222));
        assert!(!known_hosts_has_host(existing, "192.168.1.10", 22));

        let merged = merge_known_hosts_for_host(
            existing,
            "127.0.0.1",
            22,
            &["127.0.0.1 ssh-ed25519 AAAA_NEW_LOCAL"],
        );
        assert!(merged.contains("[192.168.1.10]:2222 ssh-ed25519 AAAA_REMOTE_KEEP"));
        assert!(merged.contains("127.0.0.1 ssh-ed25519 AAAA_NEW_LOCAL"));
        assert!(!merged.contains("AAAA_OLD_LOCAL"));
    }

    #[test]
    fn local_target_authorization_and_helper_request() {
        let ok = authorize_shell_caller(
            true,
            ShellCallerKind::Bearer {
                token_id: "t1",
                name: "local-agent",
                shell_user: Some(LOCAL_TARGET),
            },
        );
        assert_eq!(ok.unwrap().2, "local");

        let ok_remote = authorize_shell_caller(
            true,
            ShellCallerKind::Bearer {
                token_id: "t2",
                name: "wsl-agent",
                shell_user: Some("myu@127.0.0.1:2222"),
            },
        );
        assert_eq!(ok_remote.unwrap().2, "myu@127.0.0.1:2222");

        let req = HelperRequest {
            mode: "local".into(),
            host: String::new(),
            port: 0,
            user: String::new(),
            key_file: String::new(),
            known_hosts_file: String::new(),
            shell: "powershell".into(),
            command: "whoami".into(),
            timeout_ms: 5000,
            max_output_bytes: 4096,
        };
        let parsed = HelperRequest::from_json_str(&req.to_json_string()).unwrap();
        assert!(parsed.is_local());
        assert_eq!(parsed.shell, "powershell");

        let bad = HelperRequest::from_json_str(r#"{"mode":"local","shell":"bash","command":"id"}"#);
        assert!(bad.is_err());

        let (exe, args) = build_local_shell_args("cmd");
        assert_eq!(exe, "cmd.exe");
        assert_eq!(args, vec!["/Q", "/D"]);
    }

    #[test]
    fn known_hosts_merge_handles_comma_hosts_and_ipv6() {
        let existing = "127.0.0.1,localhost ssh-ed25519 AAAA_SHARED
[::1]:2222 ssh-ed25519 AAAA_V6_OLD
";
        let m1 = merge_known_hosts_for_host(
            existing,
            "127.0.0.1",
            22,
            &["127.0.0.1 ssh-ed25519 AAAA_NEW"],
        );
        assert!(m1.contains("localhost ssh-ed25519 AAAA_SHARED"));
        assert!(m1.contains("127.0.0.1 ssh-ed25519 AAAA_NEW"));
        assert!(m1.contains("[::1]:2222 ssh-ed25519 AAAA_V6_OLD"));

        let m2 = merge_known_hosts_for_host(
            &m1,
            "::1",
            2222,
            &["[::1]:2222 ssh-ed25519 AAAA_V6_NEW"],
        );
        assert!(m2.contains("[::1]:2222 ssh-ed25519 AAAA_V6_NEW"));
        assert!(!m2.contains("AAAA_V6_OLD"));
    }

    #[test]
    fn unescape_octal_bytes_restores_cp932_and_preserves_ascii() {
        // CP932 "その" = 0x82 0xBB 0x82 0xCC = octal 202 273 202 314
        let raw = br"getaddrinfo host.local: \202\273\202\314";
        let dec = unescape_octal_bytes(raw);
        assert_eq!(&dec[..24], b"getaddrinfo host.local: ");
        assert_eq!(&dec[24..], &[0x82, 0xBB, 0x82, 0xCC]);

        // ASCII 領域 (@ 等) や通常のパスはそのまま保持する
        let path = br"C:\100\test\077\file";
        assert_eq!(unescape_octal_bytes(path), path);

        // 連続バックスラッシュ直後の数字は UNC/パス等とみなして誤変換しない
        assert_eq!(unescape_octal_bytes(br"\\202\share"), br"\\202\share");

        // 末尾が途中で切れてもパニックしない
        assert_eq!(unescape_octal_bytes(br"abc\20"), br"abc\20");
    }

    #[test]
    fn token_name_validation_and_display_formatting() {
        assert!(validate_token_name("myu").is_ok());
        assert!(validate_token_name("myu-rc5").is_ok());
        assert!(validate_token_name("   ").is_err());
        assert!(validate_token_name("myu [local]").is_err());
        assert!(validate_token_name("myu[").is_err());
        assert!(validate_token_name("myu]").is_err());

        assert_eq!(sanitize_token_name_brackets("agent [1]"), "agent _1_");
        assert_eq!(sanitize_token_name_brackets("   "), "oauth");

        assert_eq!(format_token_display_name("myu", None), "myu");
        assert_eq!(format_token_display_name("myu", Some("")), "myu");
        assert_eq!(format_token_display_name("myu", Some("local")), "myu [ローカル]");
        assert_eq!(format_token_display_name("myu", Some(" local ")), "myu [ローカル]");
        assert_eq!(
            format_token_display_name("myu", Some("myu@127.0.0.1:22")),
            "myu [myu@127.0.0.1:22]"
        );
        assert_eq!(format_token_display_name("", Some("local")), "(無名) [ローカル]");
        // 不正な割り当て先文字列は認可側と同じく未割り当て扱いにする
        assert_eq!(format_token_display_name("myu", Some("-bad")), "myu");
    }

    #[test]
    fn test_failure_inline_formats_and_truncates() {
        assert_eq!(format_test_failure_inline("", 40), "失敗（ログ参照）");
        assert_eq!(format_test_failure_inline("  
 ", 40), "失敗（ログ参照）");
        assert_eq!(
            format_test_failure_inline("exit=255 : Permission denied
(publickey)", 60),
            "失敗: exit=255 : Permission denied (publickey)（ログ参照）"
        );
        let cut = format_test_failure_inline("あいうえおかきくけこ", 5);
        assert_eq!(cut, "失敗: あいうえお…（ログ参照）");
    }

    #[test]
    fn exec_tool_description_includes_shell_and_hides_remote_host() {
        let loc = build_exec_tool_description(true, "powershell");
        assert!(loc.contains("locally on this host PC via PowerShell"));
        assert!(!loc.contains("over SSH"));

        let rem = build_exec_tool_description(false, "bash");
        assert!(rem.contains("on the remote target over SSH via bash"));
        assert!(!rem.contains('@'));

        let cmd = build_exec_tool_description(true, "cmd");
        assert!(cmd.contains("via cmd.exe"));
    }

    #[test]
    fn master_switch_off_refuses_even_bound_bearer_token() {
        let denied = authorize_shell_caller(
            false,
            ShellCallerKind::Bearer {
                token_id: "t1",
                name: "myu",
                shell_user: Some("local"),
            },
        );
        assert!(denied.is_err());
        assert!(denied.unwrap_err().contains("disabled"));

        let denied_remote = authorize_shell_caller(
            false,
            ShellCallerKind::Bearer {
                token_id: "t2",
                name: "myu",
                shell_user: Some("myu@127.0.0.1:22"),
            },
        );
        assert!(denied_remote.is_err());

        // DEFAULT_SHELL_INI は fail-closed (shell_enabled=0)
        let def_cfg = parse_shell_ini(DEFAULT_SHELL_INI);
        assert!(!def_cfg.enabled);
    }

    #[test]
    fn validate_selected_private_key_path_rejects_pub_and_bad_chars() {
        assert!(validate_selected_private_key_path(r"C:\Users\myu\.ssh\id_ed25519").is_ok());
        assert!(validate_selected_private_key_path("shell_keys/id_ed25519_myu").is_ok());
        assert!(validate_selected_private_key_path(r"C:\Users\myu\.ssh\id_ed25519.pub").is_err());
        assert!(validate_selected_private_key_path(r"C:\Users\myu\.ssh\ID_RSA.PUB").is_err());
        assert!(validate_selected_private_key_path("bad|path").is_err());
        assert!(validate_selected_private_key_path("bad\npath").is_err());
        assert!(validate_selected_private_key_path("").is_err());
    }

    #[test]
    fn extract_openssh_pubkey_line_parses_valid_and_rejects_noise() {
        let sample = "# comment\n\nssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITestKey user@host\n";
        assert_eq!(
            extract_openssh_pubkey_line(sample).as_deref(),
            Some("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITestKey user@host")
        );
        assert_eq!(
            extract_openssh_pubkey_line("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITestKey").as_deref(),
            Some("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITestKey")
        );
        assert!(extract_openssh_pubkey_line("Enter passphrase:").is_none());
        assert!(extract_openssh_pubkey_line("ssh-ed25519").is_none());
        assert!(extract_openssh_pubkey_line("").is_none());
    }

    #[test]
    fn build_ssh_hostkey_fetch_args_sets_compat_kex_and_no_auth() {
        let args = build_ssh_hostkey_fetch_args("192.168.1.50", 2222, "pi", r"C:\tmp\kh.tmp");
        assert!(args.contains(&"StrictHostKeyChecking=accept-new".to_string()));
        assert!(args.contains(&"HostKeyAlgorithms=ssh-ed25519".to_string()));
        assert!(args.contains(&format!("KexAlgorithms={}", COMPAT_KEX_ALGORITHMS)));
        assert!(args.contains(&"PreferredAuthentications=none".to_string()));
        assert!(args.contains(&"GlobalKnownHostsFile=none".to_string()));
        assert!(args.contains(&"BatchMode=yes".to_string()));
        assert!(args.contains(&"2222".to_string()));
        assert_eq!(args.last().map(String::as_str), Some("pi@192.168.1.50"));
    }
}
