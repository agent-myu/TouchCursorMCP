//! 枠（共有中の実線枠／未共有時のドット線プレビュー枠）の
//! 設定に関する純粋ロジック。
//!
//! 色と太さは両枠で共通の 1 設定（v0.5.0）。ini には
//! `frame_color`（RRGGBB の 16 進）と `frame_width`（1〜10 の
//! 整数）で保存され、ここにあるのはその値のパースと整形だけ。
//! Win32 の COLORREF は 0x00BBGGRR の並びなので、ini の
//! RRGGBB との間で赤と青を入れ替える変換もここが担う。

/// 既定の枠色（COLORREF = 0x00BBGGRR の赤。ini 表記では "FF0000"）
pub const DEFAULT_FRAME_COLOR: u32 = 0x000000FF;
/// 既定の枠の太さ（物理ピクセル）。v0.4.x までの実線枠の太さ
pub const DEFAULT_FRAME_WIDTH: i32 = 4;
/// 枠の太さの下限（物理ピクセル）
pub const MIN_FRAME_WIDTH: i32 = 1;
/// 枠の太さの上限（物理ピクセル）
pub const MAX_FRAME_WIDTH: i32 = 10;

/// ini の `frame_color` 値（"RRGGBB"、"#" 始まりも可）を
/// COLORREF (0x00BBGGRR) に変換する。不正な値は None
pub fn parse_frame_color(s: &str) -> Option<u32> {
    let s = s.trim();
    let s = s.strip_prefix('#').unwrap_or(s);
    if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    let r = (v >> 16) & 0xFF;
    let g = (v >> 8) & 0xFF;
    let b = v & 0xFF;
    Some(r | (g << 8) | (b << 16))
}

/// COLORREF (0x00BBGGRR) を ini の `frame_color` 表記
/// （"RRGGBB"、大文字 6 桁）に直す
pub fn format_frame_color(colorref: u32) -> String {
    let r = colorref & 0xFF;
    let g = (colorref >> 8) & 0xFF;
    let b = (colorref >> 16) & 0xFF;
    format!("{:02X}{:02X}{:02X}", r, g, b)
}

/// ini の `frame_width` 値をパースする。範囲 (1〜10) の
/// 整数だけを受け付け、それ以外は None
pub fn parse_frame_width(s: &str) -> Option<i32> {
    let v: i32 = s.trim().parse().ok()?;
    if (MIN_FRAME_WIDTH..=MAX_FRAME_WIDTH).contains(&v) {
        Some(v)
    } else {
        None
    }
}

/// 太さを範囲内に収める（ini 以外の入力経路用の保険）
pub fn clamp_frame_width(v: i32) -> i32 {
    v.clamp(MIN_FRAME_WIDTH, MAX_FRAME_WIDTH)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rgb_hex_to_colorref() {
        // 赤: RRGGBB の FF0000 は COLORREF では 0x000000FF
        assert_eq!(parse_frame_color("FF0000"), Some(0x000000FF));
        // 緑・青はバイト位置がずれる
        assert_eq!(parse_frame_color("00FF00"), Some(0x0000FF00));
        assert_eq!(parse_frame_color("0000FF"), Some(0x00FF0000));
        // 任意の色: 12AB34 → R=0x12, G=0xAB, B=0x34
        assert_eq!(parse_frame_color("12AB34"), Some(0x0034AB12));
    }

    #[test]
    fn color_parse_accepts_hash_and_lowercase() {
        assert_eq!(parse_frame_color("#FF0000"), Some(0x000000FF));
        assert_eq!(parse_frame_color("ff8000"), Some(0x000080FF));
        assert_eq!(parse_frame_color(" 00FFFF "), Some(0x00FFFF00));
    }

    #[test]
    fn color_parse_rejects_garbage() {
        assert_eq!(parse_frame_color(""), None);
        assert_eq!(parse_frame_color("FFF"), None); // 短い
        assert_eq!(parse_frame_color("FF00000"), None); // 長い
        assert_eq!(parse_frame_color("GGGGGG"), None); // 16進でない
        assert_eq!(parse_frame_color("FF 000"), None);
        assert_eq!(parse_frame_color("0xFF0000"), None);
    }

    #[test]
    fn color_format_round_trips() {
        assert_eq!(format_frame_color(0x000000FF), "FF0000");
        assert_eq!(format_frame_color(0x00FFFF00), "00FFFF");
        assert_eq!(format_frame_color(DEFAULT_FRAME_COLOR), "FF0000");
        for c in [0x000000FF, 0x0000FF00, 0x00FF0000, 0x0034AB12, 0x00FFFFFF] {
            assert_eq!(parse_frame_color(&format_frame_color(c)), Some(c));
        }
    }

    #[test]
    fn width_parse_accepts_range_only() {
        assert_eq!(parse_frame_width("1"), Some(1));
        assert_eq!(parse_frame_width("4"), Some(4));
        assert_eq!(parse_frame_width("10"), Some(10));
        assert_eq!(parse_frame_width(" 7 "), Some(7));
        assert_eq!(parse_frame_width("0"), None); // 下限未満
        assert_eq!(parse_frame_width("11"), None); // 上限超過
        assert_eq!(parse_frame_width("-3"), None);
        assert_eq!(parse_frame_width("abc"), None);
        assert_eq!(parse_frame_width(""), None);
        assert_eq!(parse_frame_width("4.5"), None);
    }

    #[test]
    fn width_clamp_bounds() {
        assert_eq!(clamp_frame_width(0), MIN_FRAME_WIDTH);
        assert_eq!(clamp_frame_width(99), MAX_FRAME_WIDTH);
        assert_eq!(clamp_frame_width(5), 5);
        assert_eq!(DEFAULT_FRAME_WIDTH, 4);
    }
}
