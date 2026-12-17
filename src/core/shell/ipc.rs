//! `--shell-helper` ワーカー IPC・SSH / ローカルシェル引数構築・出力切り詰め。

use serde_json::{json, Value};

use super::{
    is_valid_local_shell_kind, is_valid_remote_shell_kind, is_valid_ssh_host,
    is_valid_ssh_token,
};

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

