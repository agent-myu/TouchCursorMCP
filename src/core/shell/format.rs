//! ログ・UI 表示・トークン名検証・`tools/list` 説明文の整形ヘルパ。

use super::{is_local_target, is_valid_shell_target};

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

