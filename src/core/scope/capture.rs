//! 部分キャプチャの矩形クリッピングに関する純粋ロジック。
//!
//! screenshot / screenshot_window の任意パラメータ {x, y, w, h} を、
//! 実際にキャプチャ可能な基準矩形 (共有範囲や対象ウィンドウ) へ
//! 落とし込む計算だけを担う。座標は基準矩形の左上を原点とする
//! 相対指定で、負の原点やはみ出しは基準矩形との交差で切り取る。
//! 交差が無ければ (空矩形・完全な範囲外) None。

/// 画面上の絶対矩形 (ピクセル、right / bottom は排他)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClipRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl ClipRect {
    pub fn width(&self) -> i32 {
        self.right - self.left
    }
    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }
}

/// 基準矩形 (base_left, base_top, base_width, base_height) に対して、
/// 相対指定 (x, y, w, h) を絶対矩形へ変換し、基準矩形でクリップする。
///
/// - 省略された要素は「基準矩形全体」を意味する: x / y は 0、
///   w / h は基準矩形の幅 / 高さ
/// - x / y が負でもよい (基準矩形の外から始まる指定は切り取られる)
/// - w / h が 0 以下、または指定矩形が基準矩形と全く重ならなければ None
/// - 計算は i64 で行うので、極端な指定でもオーバーフローしない
pub fn clip_subrect(
    base_left: i32,
    base_top: i32,
    base_width: i32,
    base_height: i32,
    x: Option<i32>,
    y: Option<i32>,
    w: Option<i32>,
    h: Option<i32>,
) -> Option<ClipRect> {
    if base_width <= 0 || base_height <= 0 {
        return None;
    }
    let (bl, bt) = (base_left as i64, base_top as i64);
    let (br, bb) = (bl + base_width as i64, bt + base_height as i64);
    let left = bl + x.unwrap_or(0) as i64;
    let top = bt + y.unwrap_or(0) as i64;
    let right = left + w.unwrap_or(base_width) as i64;
    let bottom = top + h.unwrap_or(base_height) as i64;
    // 交差判定も i64 で行う。幅と高さが正になる場合に限れば、4 辺とも
    // 基準矩形の内側 (i32 の範囲内) に収まっているので、ここでの
    // i32 化は安全
    let (l, t) = (left.max(bl), top.max(bt));
    let (r, b) = (right.min(br), bottom.min(bb));
    if r - l > 0 && b - t > 0 {
        Some(ClipRect {
            left: l as i32,
            top: t as i32,
            right: r as i32,
            bottom: b as i32,
        })
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 基準矩形: 画面上の (100, 50) から 800x600
    fn clip(x: Option<i32>, y: Option<i32>, w: Option<i32>, h: Option<i32>) -> Option<ClipRect> {
        clip_subrect(100, 50, 800, 600, x, y, w, h)
    }

    #[test]
    fn no_params_means_whole_base() {
        assert_eq!(
            clip(None, None, None, None),
            Some(ClipRect {
                left: 100,
                top: 50,
                right: 900,
                bottom: 650
            })
        );
    }

    #[test]
    fn fully_inside_is_taken_as_is() {
        assert_eq!(
            clip(Some(10), Some(20), Some(300), Some(200)),
            Some(ClipRect {
                left: 110,
                top: 70,
                right: 410,
                bottom: 270
            })
        );
    }

    #[test]
    fn partial_overlap_is_clipped_to_base() {
        // 右下にはみ出す
        assert_eq!(
            clip(Some(700), Some(500), Some(300), Some(300)),
            Some(ClipRect {
                left: 800,
                top: 550,
                right: 900,
                bottom: 650
            })
        );
        // 左上 (負の原点) にはみ出す
        assert_eq!(
            clip(Some(-50), Some(-20), Some(200), Some(120)),
            Some(ClipRect {
                left: 100,
                top: 50,
                right: 250,
                bottom: 150
            })
        );
    }

    #[test]
    fn containing_rect_becomes_base() {
        // 基準矩形を完全に含む指定は基準矩形そのものになる
        assert_eq!(
            clip(Some(-1000), Some(-1000), Some(5000), Some(5000)),
            Some(ClipRect {
                left: 100,
                top: 50,
                right: 900,
                bottom: 650
            })
        );
    }

    #[test]
    fn fully_outside_is_none() {
        // 右に完全に外れる
        assert_eq!(clip(Some(800), Some(0), Some(100), Some(100)), None);
        // 上に完全に外れる (下端が基準の上端ちょうど)
        assert_eq!(clip(Some(0), Some(-100), Some(100), Some(100)), None);
        // 左に完全に外れる
        assert_eq!(clip(Some(-200), Some(0), Some(100), Some(100)), None);
    }

    #[test]
    fn empty_size_is_none() {
        assert_eq!(clip(Some(0), Some(0), Some(0), Some(100)), None);
        assert_eq!(clip(Some(0), Some(0), Some(100), Some(0)), None);
        assert_eq!(clip(Some(0), Some(0), Some(-10), Some(100)), None);
        assert_eq!(clip(Some(0), Some(0), Some(100), Some(-10)), None);
    }

    #[test]
    fn omitted_size_extends_to_base_edge() {
        // w / h 省略時は原点から基準矩形の端まで
        assert_eq!(
            clip(Some(100), Some(100), None, None),
            Some(ClipRect {
                left: 200,
                top: 150,
                right: 900,
                bottom: 650
            })
        );
        // 原点だけ省略 (サイズ指定のみ) は左上から
        assert_eq!(
            clip(None, None, Some(50), Some(60)),
            Some(ClipRect {
                left: 100,
                top: 50,
                right: 150,
                bottom: 110
            })
        );
    }

    #[test]
    fn degenerate_base_is_none() {
        assert_eq!(clip_subrect(0, 0, 0, 100, None, None, None, None), None);
        assert_eq!(clip_subrect(0, 0, 100, -5, None, None, None, None), None);
    }

    #[test]
    fn extreme_values_do_not_overflow() {
        // i32 の端に近い指定でもパニックせず、交差だけが返る
        assert_eq!(
            clip(Some(i32::MAX - 10), Some(0), Some(i32::MAX), Some(10)),
            None // 原点が基準の右端より外
        );
        assert_eq!(
            clip(
                Some(-i32::MAX),
                Some(-i32::MAX),
                Some(i32::MAX),
                Some(i32::MAX)
            ),
            None // 巨大でも基準に届かない
        );
        assert_eq!(
            clip(Some(0), Some(0), Some(i32::MAX), Some(i32::MAX)),
            Some(ClipRect {
                left: 100,
                top: 50,
                right: 900,
                bottom: 650
            })
        );
    }
}
