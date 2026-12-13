//! アップデート確認まわりの純粋ロジック (版数の解釈と比較、
//! リリース URL からのタグ抽出)。ネットワークやファイルの
//! 操作は bin 側 (updater) が担い、ここは判定だけを行う。
//! 方式は TouchCursor のアップデート確認と同じ: GitHub API は
//! 使わず、releases/latest のリダイレクト先 URL の末尾が
//! 最新タグであることを利用する。

/// 版数文字列 ("v0.11.7" / "0.11.7" のどちらでも) を
/// (major, minor, patch, pre) に分解する。解釈できない要素は
/// 0。pre はプレリリース接尾辞 ("-rc.3" 等) の末尾の数字で、
/// 接尾辞なし (正式版) はどのプレリリースよりも大きくなる
/// 値にする。これがないと 0.12.0-rc.1 と 0.12.0-rc.2 が
/// 同じ版に見えて、RC 同士の更新を検出できない
/// (TC の parse_version と同じ規則)
pub fn parse_version(s: &str) -> (u32, u32, u32, u32) {
    let s = s.trim_start_matches('v');
    let (core, suffix) = match s.split_once('-') {
        Some((c, suf)) => (c, Some(suf)),
        None => (s, None),
    };
    let mut it = core.split('.');
    let a = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    let b = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    let c = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    let pre = match suffix {
        None => u32::MAX,
        Some(suf) => {
            // 接尾辞の末尾の数字列 ("rc.3" → 3、"rc1" → 1)。
            // 数字が無ければ 0
            let digits: String = suf
                .chars()
                .rev()
                .take_while(|ch| ch.is_ascii_digit())
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            digits.parse().unwrap_or(0)
        }
    };
    (a, b, c, pre)
}

/// releases/latest のリダイレクト先 URL からタグを取り出す
/// (H-2 で厳格化)。自リポジトリのタグ URL のプレフィックス
/// 完全一致を要求し、タグ部分は 'v' 始まり＋文字種
/// [A-Za-z0-9._-] のみを受け付ける。タグはそのまま
/// ダウンロード URL の組み立てに使われるため、'/' や
/// クエリ混じりの値を通すと想定外の URL を叩かせられる。
/// 別ホスト・別リポジトリへのリダイレクトもここで弾く
pub fn extract_tag(final_url: &str) -> Option<String> {
    const TAG_URL_PREFIX: &str =
        "https://github.com/agent-myu/TouchCursorMCP/releases/tag/";
    let t = final_url.trim().strip_prefix(TAG_URL_PREFIX)?;
    if valid_tag(t) {
        Some(t.to_string())
    } else {
        None
    }
}

/// 最新タグが現在の版より新しいか
pub fn is_newer(latest_tag: &str, current: &str) -> bool {
    parse_version(latest_tag) > parse_version(current)
}

/// 指定タグの配布 zip のダウンロード URL を組み立てる
pub fn download_url(tag: &str) -> String {
    format!(
        "https://github.com/agent-myu/TouchCursorMCP/releases/download/{}/TouchCursorMCP.zip",
        tag
    )
}

/// 最新リリースの確認先 URL (リダイレクトで最新タグへ飛ぶ)
pub const LATEST_URL: &str = "https://github.com/agent-myu/TouchCursorMCP/releases/latest";

/// RC 込みの最新リリース確認先 (Atom フィード)。
/// releases/latest は prerelease を除外するため、RC も対象に
/// するときだけこちらを使う。GitHub API と違ってレート制限が
/// なく、フィードの先頭エントリが prerelease 込みの最新になる
pub const RELEASES_ATOM_URL: &str =
    "https://github.com/agent-myu/TouchCursorMCP/releases.atom";

/// Atom フィードから、zip 付き Release の最新タグを取り出す。
/// フィードにはタグ push 時点の entry (author はタグを打った
/// 人) と、ワークフローが Release を作った時点の entry
/// (author は github-actions[bot]) の両方が載る。前者の段階
/// ではまだビルド中で zip が無く、更新を提示すると
/// ダウンロードに失敗するため、bot の entry だけを対象に
/// する。entry ごとに切り分けて、bot の最初のものを拾う
pub fn extract_tag_from_atom(atom: &str) -> Option<String> {
    const PREFIX: &str =
        "href=\"https://github.com/agent-myu/TouchCursorMCP/releases/tag/";
    for entry in atom.split("<entry>").skip(1) {
        if !entry.contains("<name>github-actions[bot]</name>") {
            continue;
        }
        let Some((_, rest)) = entry.split_once(PREFIX) else {
            continue;
        };
        let Some(end) = rest.find('"') else {
            continue;
        };
        let tag = &rest[..end];
        if valid_tag(tag) {
            return Some(tag.to_string());
        }
    }
    None
}

/// タグ文字列として受け付けられる形か。ダウンロード URL の
/// 組み立てにそのまま使われるため厳格に見る
fn valid_tag(t: &str) -> bool {
    t.starts_with('v')
        && t.len() > 1
        && t.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_version_reads_v_prefix_and_plain() {
        assert_eq!(parse_version("v0.11.7"), (0, 11, 7, u32::MAX));
        assert_eq!(parse_version("0.11.7"), (0, 11, 7, u32::MAX));
        assert_eq!(parse_version("v1.2.3"), (1, 2, 3, u32::MAX));
    }

    #[test]
    fn parse_version_tolerates_junk() {
        assert_eq!(parse_version(""), (0, 0, 0, u32::MAX));
        assert_eq!(parse_version("v0.10"), (0, 10, 0, u32::MAX));
        assert_eq!(parse_version("v0.11.7-rc1"), (0, 11, 7, 1));
        assert_eq!(parse_version("abc"), (0, 0, 0, u32::MAX));
    }

    #[test]
    fn extract_tag_from_release_url() {
        assert_eq!(
            extract_tag("https://github.com/agent-myu/TouchCursorMCP/releases/tag/v0.11.7"),
            Some("v0.11.7".to_string())
        );
        assert_eq!(
            extract_tag("https://github.com/agent-myu/TouchCursorMCP/releases/tag/v0.11.7\n"),
            Some("v0.11.7".to_string())
        );
    }

    #[test]
    fn extract_tag_rejects_non_tag_urls() {
        assert_eq!(extract_tag("https://github.com/agent-myu/TouchCursorMCP/releases"), None);
        assert_eq!(extract_tag("https://example.com/tag/abc"), None);
        assert_eq!(extract_tag(""), None);
        // "/tag/" の区切りが無いのに 'v' で始まるだけの文字列は
        // タグとして扱わない (rsplit だと誤マッチしていた)
        assert_eq!(extract_tag("v9.9.9"), None);
        assert_eq!(extract_tag("https://example.com/releases/v9.9.9"), None);
    }

    #[test]
    fn extract_tag_rejects_foreign_or_dirty_tags() {
        // 別リポジトリ・別ホスト・http はプレフィックス不一致で弾く
        assert_eq!(
            extract_tag("https://github.com/agent-myu/TouchCursor/releases/tag/v0.11.7"),
            None
        );
        assert_eq!(
            extract_tag("https://github.example.com/agent-myu/TouchCursorMCP/releases/tag/v0.11.7"),
            None
        );
        assert_eq!(
            extract_tag("http://github.com/agent-myu/TouchCursorMCP/releases/tag/v0.11.7"),
            None
        );
        // タグ部分にパス・クエリ・空白が混ざるものは弾く
        // (ダウンロード URL の組み立てにそのまま使われるため)
        let base = "https://github.com/agent-myu/TouchCursorMCP/releases/tag/";
        assert_eq!(extract_tag(&format!("{}v0.11.7/extra", base)), None);
        assert_eq!(extract_tag(&format!("{}v0.11.7?x=1", base)), None);
        assert_eq!(extract_tag(&format!("{}v0.11 .7", base)), None);
        assert_eq!(extract_tag(&format!("{}../v0.11.7", base)), None);
        // 'v' 始まりでない・'v' だけも弾く
        assert_eq!(extract_tag(&format!("{}0.11.7", base)), None);
        assert_eq!(extract_tag(&format!("{}v", base)), None);
        // RC タグの形は通す
        assert_eq!(
            extract_tag(&format!("{}v0.12.0-rc.3", base)),
            Some("v0.12.0-rc.3".to_string())
        );
    }

    #[test]
    fn is_newer_compares_semver_order() {
        assert!(is_newer("v0.11.8", "0.11.7"));
        assert!(is_newer("v0.12.0", "0.11.9"));
        assert!(is_newer("v1.0.0", "0.99.99"));
        assert!(!is_newer("v0.11.7", "0.11.7"));
        assert!(!is_newer("v0.11.6", "0.11.7"));
    }

    #[test]
    fn is_newer_orders_prereleases() {
        // RC 同士は番号で順序が付く (これが付かず rc.1 から
        // rc.2 へ更新できなかったのが 2026-12-07 の実害)
        assert!(is_newer("v0.12.0-rc.2", "0.12.0-rc.1"));
        assert!(is_newer("v0.12.0-rc.10", "0.12.0-rc.9"));
        assert!(!is_newer("v0.12.0-rc.1", "0.12.0-rc.1"));
        // 正式版は同じ番号の RC より新しい
        assert!(is_newer("v0.12.0", "0.12.0-rc.3"));
        assert!(!is_newer("v0.12.0-rc.3", "0.12.0"));
        // 次の版の RC は前の版の正式版より新しい
        assert!(is_newer("v0.12.0-rc.1", "0.11.7"));
    }

    #[test]
    fn extract_tag_from_atom_reads_first_bot_entry() {
        // タグ push 時点の entry (author は人) は zip がまだ
        // 無いので飛ばし、bot の entry を拾う
        let atom = concat!(
            "<feed><entry>",
            "<link href=\"https://github.com/agent-myu/TouchCursorMCP/releases/tag/v0.16.0-rc.5\"/>",
            "<author><name>agent-myu</name></author>",
            "</entry><entry>",
            "<link href=\"https://github.com/agent-myu/TouchCursorMCP/releases/tag/v0.16.0-rc.4\"/>",
            "<author><name>github-actions[bot]</name></author>",
            "</entry></feed>"
        );
        assert_eq!(
            extract_tag_from_atom(atom),
            Some("v0.16.0-rc.4".to_string())
        );
        // bot の entry が無ければ更新対象なし
        assert_eq!(extract_tag_from_atom("<feed></feed>"), None);
        let human_only = concat!(
            "<feed><entry>",
            "<link href=\"https://github.com/agent-myu/TouchCursorMCP/releases/tag/v0.16.0-rc.5\"/>",
            "<author><name>agent-myu</name></author>",
            "</entry></feed>"
        );
        assert_eq!(extract_tag_from_atom(human_only), None);
        // 別リポジトリのフィードは拾わない
        let foreign = concat!(
            "<feed><entry>",
            "<link href=\"https://github.com/agent-myu/TouchCursor/releases/tag/v0.1.0\"/>",
            "<author><name>github-actions[bot]</name></author>",
            "</entry></feed>"
        );
        assert_eq!(extract_tag_from_atom(foreign), None);
    }

    #[test]
    fn download_url_points_at_release_zip() {
        assert_eq!(
            download_url("v0.11.7"),
            "https://github.com/agent-myu/TouchCursorMCP/releases/download/v0.11.7/TouchCursorMCP.zip"
        );
    }
}
