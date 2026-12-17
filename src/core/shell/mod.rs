//! mcp-shell に関する純粋ロジック (ローカル直起動／リモート SSH 接続先管理、
//! mcp-shell.ini 解析、known_hosts マルチホスト管理、ワーカー IPC、
//! ssh.exe / ローカルシェル引数構築、認可判定、結果リングバッファ、ログ整形)。
//!
//! OS 依存のプロセス起動・ファイル IO は app 側 (`shell_helper` /
//! `shell_jobs` / `config` / `picker::shell_ui`) が担い、ここはユニットテスト可能な
//! 純粋関数とデータ構造だけを持つ。

mod config;
mod format;
mod ipc;
mod jobs;
mod known_hosts;

#[cfg(test)]
mod tests;

pub use self::config::{
    apply_shell_users_to_ini, parse_shell_ini, ShellConfig, ShellUserEntry, DEFAULT_SHELL_INI,
};
pub use self::format::{
    build_exec_tool_description, format_stderr_head, format_test_failure_inline,
    format_token_display_name, sanitize_token_name_brackets, unescape_octal_bytes,
    validate_token_name,
};
pub use self::ipc::{
    build_local_shell_args, build_shell_stdin_payload, build_ssh_args,
    build_ssh_hostkey_fetch_args, truncate_output, HelperRequest, HelperResponse,
    COMPAT_KEX_ALGORITHMS,
};
pub use self::jobs::{JobBuffer, JobRecord, JobStatus};
pub use self::known_hosts::{
    extract_known_hosts_for_host, extract_openssh_pubkey_line, known_hosts_has_host,
    known_hosts_host_token, known_hosts_line_matches_host, merge_known_hosts_for_host,
    parse_known_hosts_fingerprint, parse_whoami_user_sid, validate_selected_private_key_path,
    verify_strict_icacls_output,
};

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

