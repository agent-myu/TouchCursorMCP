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

/// プレビュー枠のドット矩形を全部列挙する。(left, top, right,
/// bottom) の組で、並びは「上の帯（左→右）→ 下の帯 → 左の帯
/// （上→下）→ 右の帯」。ドットは「太さ x 太さ の四角を、太さ
/// 1 個分空けて」並べたもので、端はクライアント領域 (幅 cw、
/// 高さ ch) で切り取る。角は上下の帯と左右の帯で重なってよい
/// （呼び出し側は塗りつぶしとリージョン合成に使うので重なりは
/// 無害）。幅・高さ・太さのいずれかが 0 以下なら空。
///
/// プレビュー枠の描画 (WM_PAINT) と、オーバーレイ窓の
/// リージョン構築 (SetWindowRgn) はこの同じ列挙を使い、
/// 「見えている形」と「窓が存在する形」を一致させる
pub fn dot_rects(cw: i32, ch: i32, thick: i32) -> Vec<(i32, i32, i32, i32)> {
    let mut out = Vec::new();
    if cw <= 0 || ch <= 0 || thick <= 0 {
        return out;
    }
    // 上下の帯: 横方向にドットを並べる
    for top in [0, (ch - thick).max(0)] {
        let mut x = 0;
        while x < cw {
            out.push((x, top, (x + thick).min(cw), (top + thick).min(ch)));
            x += thick * 2;
        }
    }
    // 左右の帯: 縦方向にドットを並べる
    for left in [0, (cw - thick).max(0)] {
        let mut y = 0;
        while y < ch {
            out.push((left, y, (left + thick).min(cw), (y + thick).min(ch)));
            y += thick * 2;
        }
    }
    out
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

    #[test]
    fn dot_rects_counts_and_first_row() {
        // 100x50、太さ 4: 上下の帯は x = 0,8,...,96 で 13 個ずつ、
        // 左右の帯は y = 0,8,...,48 で 7 個ずつ → 計 40 個
        let dots = dot_rects(100, 50, 4);
        assert_eq!(dots.len(), 40);
        // 上の帯の先頭と末尾
        assert_eq!(dots[0], (0, 0, 4, 4));
        assert_eq!(dots[1], (8, 0, 12, 4));
        assert_eq!(dots[12], (96, 0, 100, 4));
        // 下の帯は top = 50 - 4 = 46
        assert_eq!(dots[13], (0, 46, 4, 50));
        // 左の帯は下端で切り取られる
        assert_eq!(dots[26], (0, 0, 4, 4));
        assert_eq!(dots[32], (0, 48, 4, 50));
        // 右の帯は left = 100 - 4 = 96
        assert_eq!(dots[33], (96, 0, 100, 4));
        assert_eq!(dots[39], (96, 48, 100, 50));
    }

    #[test]
    fn dot_rects_gap_equals_thickness() {
        // 上の帯の隣り合うドットの間隔は太さ 1 個分
        let dots = dot_rects(64, 64, 3);
        let top_band: Vec<_> = dots.iter().take_while(|r| r.1 == 0).collect();
        assert!(!top_band.is_empty());
        for pair in top_band.windows(2) {
            assert_eq!(pair[1].0 - pair[0].2, 3);
        }
        // 全ドットがクライアント領域の中に収まる
        for &(l, t, r, b) in &dots {
            assert!(0 <= l && l < r && r <= 64);
            assert!(0 <= t && t < b && b <= 64);
        }
    }

    #[test]
    fn dot_rects_thin_frame_and_degenerate() {
        // 太さ 1、5x5: 上下は x = 0,2,4 で 3 個ずつ、左右は
        // y = 0,2,4 で 3 個ずつ → 計 12 個
        assert_eq!(dot_rects(5, 5, 1).len(), 12);
        // 退化した入力は空 (無限ループ防止のガード)
        assert!(dot_rects(0, 10, 4).is_empty());
        assert!(dot_rects(10, 0, 4).is_empty());
        assert!(dot_rects(10, 10, 0).is_empty());
        assert!(dot_rects(10, 10, -2).is_empty());
    }
}
