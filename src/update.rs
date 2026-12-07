//! アップデート確認まわりの純粋ロジック (版数の解釈と比較、
//! リリース URL からのタグ抽出)。ネットワークやファイルの
//! 操作は bin 側 (updater) が担い、ここは判定だけを行う。
//! 方式は TouchCursor のアップデート確認と同じ: GitHub API は
//! 使わず、releases/latest のリダイレクト先 URL の末尾が
//! 最新タグであることを利用する。

/// 版数文字列 ("v0.11.7" / "0.11.7" のどちらでも) を
/// (major, minor, patch) に分解する。解釈できない要素は 0。
/// patch の後ろに余分な文字が付いていても数字の部分だけ読む
/// (TC の parse_version と同じ規則)
pub fn parse_version(s: &str) -> (u32, u32, u32) {
    let mut it = s.trim_start_matches('v').split('.');
    let a = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    let b = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    let c = it
        .next()
        .and_then(|v| v.split(|ch: char| !ch.is_ascii_digit()).next())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    (a, b, c)
}

/// releases/latest のリダイレクト先 URL からタグを取り出す。
/// ".../releases/tag/v0.11.7" の末尾がタグ。'v' で始まらない
/// ものはタグとして扱わない (TC の install_mcp と同じ判定)
pub fn extract_tag(final_url: &str) -> Option<String> {
    let t = final_url.trim().rsplit("/tag/").next()?;
    if t.starts_with('v') && t.len() > 1 {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_version_reads_v_prefix_and_plain() {
        assert_eq!(parse_version("v0.11.7"), (0, 11, 7));
        assert_eq!(parse_version("0.11.7"), (0, 11, 7));
        assert_eq!(parse_version("v1.2.3"), (1, 2, 3));
    }

    #[test]
    fn parse_version_tolerates_junk() {
        assert_eq!(parse_version(""), (0, 0, 0));
        assert_eq!(parse_version("v0.10"), (0, 10, 0));
        assert_eq!(parse_version("v0.11.7-rc1"), (0, 11, 7));
        assert_eq!(parse_version("abc"), (0, 0, 0));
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
    fn download_url_points_at_release_zip() {
        assert_eq!(
            download_url("v0.11.7"),
            "https://github.com/agent-myu/TouchCursorMCP/releases/download/v0.11.7/TouchCursorMCP.zip"
        );
    }
}
