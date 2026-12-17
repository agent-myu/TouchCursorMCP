//! known_hosts マージ・指紋抽出・公開鍵抽出・厳格 ACL (`icacls`) 検証。

use super::is_valid_ssh_path;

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

