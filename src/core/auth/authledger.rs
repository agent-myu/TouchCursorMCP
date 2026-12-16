//! 認証台帳 (TouchCursorMCP.json) の読み書き (C7)。
//!
//! 登録済み公開鍵と名前付き Bearer トークンのハッシュを ini
//! から分離した JSON 台帳。
//! ファイル IO は config.rs が担い、ここは純粋な変換だけを持つ。

use base64::{engine::general_purpose::STANDARD, Engine};
use ed25519_dalek::VerifyingKey;
use serde_json::{json, Value};

/// 登録済み鍵 1 件
#[derive(Clone, Debug, PartialEq)]
pub struct KeyEntry {
    pub name: String,
    pub key: VerifyingKey,
    pub added_at: String,
    /// "pairing" / "manual"
    pub source: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TokenEntry {
    pub name: String,
    pub token_hash: String,
    pub added_at: String,
    /// "manual" / "oauth" (旧台帳で省略された場合は "manual" 扱い)
    pub source: String,
    /// シェル実行時に SSH 接続する OS ユーザー名。
    /// 省略・None はシェル実行不可
    pub shell_user: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ledger {
    pub keys: Vec<KeyEntry>,
    pub tokens: Vec<TokenEntry>,
}

/// 台帳が無いときに書く初期内容。書式の見本として値が空の
/// エントリを 1 つ入れる (読み込み側は public_key 空を読み飛ばす)
pub fn default_text() -> String {
    let v = json!({
        "version": 1,
        "keys": [{
            "name": "",
            "public_key": "",
            "added_at": "",
            "source": "",
        }],
        "tokens": [],
    });
    serde_json::to_string_pretty(&v).unwrap() + "\n"
}

pub fn parse(text: &str) -> Result<Ledger, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let version = v.get("version").and_then(Value::as_u64).unwrap_or(0);
    if version != 1 {
        return Err(format!("unsupported ledger version {}", version));
    }
    let mut ledger = Ledger::default();
    if let Some(keys) = v.get("keys").and_then(Value::as_array) {
        for k in keys {
            let pub_b64 = k.get("public_key").and_then(Value::as_str).unwrap_or("");
            if pub_b64.is_empty() {
                continue; // 見本エントリ
            }
            let Some(key) = crate::auth::parse_one_key(pub_b64) else {
                return Err(format!("invalid public_key in ledger: {}", pub_b64));
            };
            ledger.keys.push(KeyEntry {
                name: k.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                key,
                added_at: k
                    .get("added_at")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                source: k
                    .get("source")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            });
        }
    }
    if let Some(tokens) = v.get("tokens").and_then(Value::as_array) {
        for t in tokens {
            let hash = t.get("token_hash").and_then(Value::as_str).unwrap_or("");
            if hash.is_empty() { continue; }
            let src = t
                .get("source")
                .and_then(Value::as_str)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or("manual")
                .to_string();
            ledger.tokens.push(TokenEntry {
                name: t.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                token_hash: hash.to_string(),
                added_at: t.get("added_at").and_then(Value::as_str).unwrap_or("").to_string(),
                source: src,
                shell_user: t
                    .get("shell_user")
                    .and_then(Value::as_str)
                    .map(|x| x.trim().to_string())
                    .filter(|x| crate::shell::is_valid_shell_target(x)),
            });
        }
    }
    Ok(ledger)
}

pub fn serialize(ledger: &Ledger) -> String {
    let keys: Vec<Value> = ledger
        .keys
        .iter()
        .map(|k| {
            json!({
                "name": k.name,
                "public_key": STANDARD.encode(k.key.to_bytes()),
                "added_at": k.added_at,
                "source": k.source,
            })
        })
        .collect();
    let tokens: Vec<Value> = ledger
        .tokens
        .iter()
        .map(|t| {
            let mut obj = serde_json::Map::new();
            obj.insert("name".into(), json!(t.name));
            obj.insert("token_hash".into(), json!(t.token_hash));
            obj.insert("added_at".into(), json!(t.added_at));
            let src = if t.source.trim().is_empty() { "manual" } else { t.source.trim() };
            obj.insert("source".into(), json!(src));
            if let Some(u) = &t.shell_user {
                obj.insert("shell_user".into(), json!(u));
            }
            Value::Object(obj)
        })
        .collect();
    let v = json!({
        "version": 1,
        "keys": keys,
        "tokens": tokens,
    });
    serde_json::to_string_pretty(&v).unwrap() + "\n"
}

/// UNIX 秒を JST の ISO 8601 文字列にする (added_at 用)
pub fn format_added_at(unix_secs: i64) -> String {
    let jst = unix_secs + 9 * 3600;
    let days = jst.div_euclid(86400);
    let secs = jst.rem_euclid(86400);
    // civil from days (Howard Hinnant のアルゴリズム)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}+09:00",
        y,
        m,
        d,
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_text_parses_to_empty_ledger() {
        let l = parse(&default_text()).unwrap();
        assert!(l.keys.is_empty());
        assert!(l.tokens.is_empty());
    }

    #[test]
    fn roundtrip() {
        let key = crate::auth::parse_one_key(
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl",
        )
        .unwrap();
        let l = Ledger {
            keys: vec![KeyEntry {
                name: "agent".into(),
                key,
                added_at: "2026-12-12T08:40:00+09:00".into(),
                source: "manual".into(),
            }],
            tokens: vec![
                TokenEntry {
                    name: "agy".into(),
                    token_hash: "def".into(),
                    added_at: "".into(),
                    source: "manual".into(),
                    shell_user: Some("myu".into()),
                },
                TokenEntry {
                    name: "claude".into(),
                    token_hash: "abc".into(),
                    added_at: "".into(),
                    source: "oauth".into(),
                    shell_user: None,
                },
            ],
        };
        assert_eq!(parse(&serialize(&l)).unwrap(), l);
    }

    #[test]
    fn rejects_newer_version_and_bad_key() {
        assert!(parse(r#"{"version":2,"keys":[]}"#).is_err());
        assert!(parse(r#"{"version":1,"keys":[{"public_key":"!!!"}]}"#).is_err());
        assert!(parse("not json").is_err());
    }

    #[test]
    fn added_at_jst() {
        assert_eq!(format_added_at(0), "1970-01-01T09:00:00+09:00");
        assert_eq!(
            format_added_at(1765584000),
            "2025-12-13T09:00:00+09:00"
        );
    }

    #[test]
    fn shell_user_roundtrips_remote_local_and_legacy_targets() {
        let mut ledger = Ledger::default();
        for (name, target) in [
            ("remote-v4", Some("myu@127.0.0.1:22")),
            ("remote-v6", Some("myu@[::1]:2222")),
            ("local-tok", Some("local")),
            ("legacy-tok", Some("myu")),
            ("none-tok", None),
        ] {
            ledger.tokens.push(TokenEntry {
                name: name.into(),
                token_hash: format!("hash-{}", name),
                added_at: "2026-12-16T00:00:00Z".into(),
                source: "manual".into(),
                shell_user: target.map(str::to_string),
            });
        }
        let raw = serialize(&ledger);
        let parsed = parse(&raw).unwrap();
        assert_eq!(parsed.tokens.len(), 5);
        assert_eq!(parsed.tokens[0].shell_user.as_deref(), Some("myu@127.0.0.1:22"));
        assert_eq!(parsed.tokens[1].shell_user.as_deref(), Some("myu@[::1]:2222"));
        assert_eq!(parsed.tokens[2].shell_user.as_deref(), Some("local"));
        assert_eq!(parsed.tokens[3].shell_user.as_deref(), Some("myu"));
        assert_eq!(parsed.tokens[4].shell_user.as_deref(), None);

        // 不正なターゲット文字列は読み込み時に落とされる
        let tampered = raw.replace("myu@127.0.0.1:22", "-oProxyCommand=evil");
        let parsed2 = parse(&tampered).unwrap();
        assert_eq!(parsed2.tokens[0].shell_user, None);
    }
}
