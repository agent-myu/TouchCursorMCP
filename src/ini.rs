//! ini テキストへのキー差し替え (純粋ロジック)。
//!
//! config.rs の persist_* 群が共用する。対象キーを持つ行は
//! 最初の 1 行だけ新しい値に差し替え、重複行は落とす。
//! 対象キーが無ければ末尾に足す。それ以外の行 (コメント・
//! 空行・他キー) はそのまま残す

/// ini テキストへ (キー, 値) の更新を適用した新しいテキストを
/// 返す。末尾は必ず改行 1 つで終わる
pub fn apply_updates(text: &str, updates: &[(&str, String)]) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut done = vec![false; updates.len()];
    for l in text.lines() {
        let key = l.split('=').next().map(|k| k.trim());
        let mut replaced = false;
        for (i, (k, v)) in updates.iter().enumerate() {
            if key == Some(k) {
                if !done[i] {
                    out.push(format!("{}={}", k, v));
                    done[i] = true;
                }
                replaced = true;
            }
        }
        if !replaced {
            out.push(l.to_string());
        }
    }
    for (i, (k, v)) in updates.iter().enumerate() {
        if !done[i] {
            out.push(format!("{}={}", k, v));
        }
    }
    out.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn upd(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn apply(text: &str, pairs: &[(&str, &str)]) -> String {
        let owned = upd(pairs);
        let refs: Vec<(&str, String)> =
            owned.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
        apply_updates(text, &refs)
    }

    #[test]
    fn replaces_existing_and_keeps_others() {
        let text = "# comment\nbind=0.0.0.0\nport=8377\n";
        assert_eq!(
            apply(text, &[("port", "9000")]),
            "# comment\nbind=0.0.0.0\nport=9000\n"
        );
    }

    #[test]
    fn appends_missing_keys_at_end() {
        assert_eq!(
            apply("bind=0.0.0.0\n", &[("port", "8377"), ("public_enabled", "0")]),
            "bind=0.0.0.0\nport=8377\npublic_enabled=0\n"
        );
    }

    #[test]
    fn drops_duplicate_key_lines() {
        assert_eq!(
            apply("port=1\nport=2\n", &[("port", "8377")]),
            "port=8377\n"
        );
    }

    #[test]
    fn matches_key_with_surrounding_spaces() {
        assert_eq!(apply(" port = 1\n", &[("port", "8377")]), "port=8377\n");
    }

    #[test]
    fn empty_text_and_empty_value() {
        assert_eq!(apply("", &[("gate_token_hash", "")]), "gate_token_hash=\n");
    }

    #[test]
    fn value_may_contain_equals() {
        // 値側の '=' はキー判定に影響しない (最初の '=' で切る)
        assert_eq!(
            apply("authorized_keys=abc==\n", &[("authorized_keys", "xyz==")]),
            "authorized_keys=xyz==\n"
        );
    }
}
