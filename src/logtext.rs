//! ピッカーの「ログ」タブに表示するテキストの衛生管理 (純粋ロジック)。
//!
//! ログはプロセスの間ずっと増え続けるので、表示テキストが上限を
//! 超えたら古い方から行境界で切り落とす。履歴の継続は目的では
//! なく (切り替え時の扱いは SPEC 参照)、あくまで際限なく大きく
//! ならないための上限である。

/// type_text の内容をログに出すときの表示上限 (文字数)。
/// これを超える分は先頭だけを出し、末尾に全文字数を併記する
/// (書式は type_text_log_display を参照)。監査として「何を
/// 打ったか」の大要は残しつつ、1 行が際限なく長くなって
/// ログ欄を埋めないための上限 (v0.11.5)
pub const TYPE_TEXT_LOG_MAX_CHARS: usize = 100;

/// type_text の内容の、ログ表示用の文字列を返す。max_chars
/// 文字以下ならそのまま、超えていれば先頭 max_chars 文字 +
/// 「…（全N文字）」 (N は元の文字数)。数え方は chars 単位
/// なので、マルチバイト文字の途中で切れることはない
pub fn truncate_for_log(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_string();
    }
    let head: String = text.chars().take(max_chars).collect();
    format!("{}…（全{}文字）", head, total)
}

/// type_text の内容のログ表示 (上限は TYPE_TEXT_LOG_MAX_CHARS)
pub fn type_text_log_display(text: &str) -> String {
    truncate_for_log(text, TYPE_TEXT_LOG_MAX_CHARS)
}

/// 表示テキストの上限 (バイト数)。これを超えたら切り落としが入る
pub const MAX_LOG_TEXT_BYTES: usize = 128 * 1024;
/// 切り落としの 1 回分 (バイト数)。上限を超えるたびに、古い方
/// からこの量を目安に行境界で落とす
pub const TRIM_DROP_BYTES: usize = 32 * 1024;

/// text が max_bytes を超えていたら、drop_bytes を目安に古い方
/// から落とし、残りの先頭が必ず行頭になるよう次の改行の直後から
/// を返す。超えていなければ text をそのまま返す。返る長さは
/// text.len() - drop_bytes 以下で、呼び出し側が 1 行ごとに見る
/// 運用 (追記直後に確認する) では、入力が max_bytes + drop_bytes
/// 以下に収まっているため結果も max_bytes 以下になる。
///
/// 落とす位置はバイト単位で探す: 改行 (0x0A) は UTF-8 のマルチ
/// バイト文字の中には現れないので、任意のバイト位置から探しても
/// 文字の途中で切れることはない。drop_bytes 以降に改行が無い
/// (1 行が極端に長い) 場合は、文字境界まで進めてから返す
pub fn trim_oldest(text: &str, max_bytes: usize, drop_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let bytes = text.as_bytes();
    let cut = drop_bytes.min(bytes.len());
    if let Some(pos) = bytes[cut..].iter().position(|&b| b == b'\n') {
        return &text[cut + pos + 1..];
    }
    // 改行が見つからない: 文字境界まで進めて返す (空でもよい)
    let mut end = cut;
    while end < bytes.len() && !text.is_char_boundary(end) {
        end += 1;
    }
    &text[end..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_short_text_is_unchanged() {
        assert_eq!(truncate_for_log("", 100), "");
        assert_eq!(truncate_for_log("hello", 100), "hello");
        // ちょうど上限でも切り詰めない
        let exact = "a".repeat(100);
        assert_eq!(truncate_for_log(&exact, 100), exact);
    }

    #[test]
    fn truncate_long_text_keeps_head_and_total() {
        let text = "a".repeat(101);
        assert_eq!(
            truncate_for_log(&text, 100),
            format!("{}…（全101文字）", "a".repeat(100))
        );
        // 上限は引数で変えられる
        assert_eq!(truncate_for_log("abcdef", 3), "abc…（全6文字）");
    }

    #[test]
    fn truncate_counts_chars_not_bytes() {
        // 日本語 (1 文字 3 バイト) でも文字数で数え、途中で
        // 切れない
        let text = "あ".repeat(150);
        let shown = truncate_for_log(&text, 100);
        assert_eq!(shown, format!("{}…（全150文字）", "あ".repeat(100)));
        // 上限以下ならそのまま
        let exact = "あ".repeat(100);
        assert_eq!(truncate_for_log(&exact, 100), exact);
    }

    #[test]
    fn type_text_display_uses_the_real_limit() {
        let text = "x".repeat(TYPE_TEXT_LOG_MAX_CHARS + 1);
        let shown = type_text_log_display(&text);
        assert!(shown.ends_with(&format!(
            "…（全{}文字）",
            TYPE_TEXT_LOG_MAX_CHARS + 1
        )));
        assert_eq!(
            shown.chars().count(),
            TYPE_TEXT_LOG_MAX_CHARS + "…（全101文字）".chars().count()
        );
    }

    #[test]
    fn under_limit_is_unchanged() {
        let s = "line1\nline2\n";
        assert_eq!(trim_oldest(s, 1024, 512), s);
        assert_eq!(trim_oldest("", 1024, 512), "");
        // ちょうど上限でも切り落とさない
        let exact = "a".repeat(64);
        assert_eq!(trim_oldest(&exact, 64, 32).len(), 64);
    }

    #[test]
    fn over_limit_drops_oldest_at_line_boundary() {
        // 8 文字 + 改行 = 9 バイトの行を並べる
        let line = "abcdefgh\n"; // 9 bytes
        let text = line.repeat(100); // 900 bytes
        let kept = trim_oldest(&text, 450, 500);
        assert!(kept.len() <= 450);
        // 先頭は必ず行頭 (行の途中から始まらない)
        assert!(kept.starts_with("abcdefgh\n"));
        // 落とした量は drop_bytes 以上
        assert!(text.len() - kept.len() >= 500);
    }

    #[test]
    fn multibyte_text_is_not_split_mid_char() {
        // 日本語 (1 文字 3 バイト) の行。drop 位置が文字の途中に
        // なっても、返る文字列は行頭から始まる
        let line = "あいうえお\n"; // 5*3 + 1 = 16 bytes
        let text = line.repeat(100); // 1600 bytes
        let kept = trim_oldest(&text, 800, 900);
        assert!(kept.starts_with("あいうえお\n"));
        assert!(kept.len() <= 800);
        assert!(kept.chars().all(|c| "あいうえお\n".contains(c)));
    }

    #[test]
    fn no_newline_after_cut_falls_back_without_panic() {
        // 改行の無い 1 行だけのテキスト: 行境界では落とせない
        // ので上限には届かないが、panic せず文字境界から返り、
        // drop_bytes 以上は落ちる (実運用のログ行は短いので、
        // この形になることはない)
        let text = "あ".repeat(1000); // 3000 bytes, no newline
        let kept = trim_oldest(&text, 1024, 1000);
        assert!(text.len() - kept.len() >= 1000);
        assert!(!kept.is_empty());
        assert!(kept.chars().all(|c| c == 'あ'));
    }

    #[test]
    fn crlf_lines_trim_at_line_boundary() {
        // ログタブのテキストは \r\n 区切り。\n の直後から返るので
        // 行頭に \r が残ることはない
        let line = "log line\r\n"; // 10 bytes
        let text = line.repeat(200); // 2000 bytes
        let kept = trim_oldest(&text, 1000, 500);
        assert!(kept.starts_with("log line\r\n"));
        assert!(!kept.starts_with('\r'));
    }

    #[test]
    fn round_trip_with_real_constants() {
        // 実際の上限値でも不変条件 (上限以下・行頭始まり) が保たれる
        let line = "[09:00:00] screenshot: \"monitor\" 1920x1080\r\n";
        let mut text = String::new();
        while text.len() <= MAX_LOG_TEXT_BYTES {
            text.push_str(line);
        }
        let kept = trim_oldest(&text, MAX_LOG_TEXT_BYTES, TRIM_DROP_BYTES);
        assert!(kept.len() <= MAX_LOG_TEXT_BYTES);
        assert!(kept.starts_with("[09:00:00]"));
        assert!(text.len() - kept.len() >= TRIM_DROP_BYTES);
    }
}
