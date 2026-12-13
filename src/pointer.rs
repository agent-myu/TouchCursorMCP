//! ポインタ系ツール (click / mouse_move / scroll / mouse_down /
//! mouse_up / drag) の窓内座標に関する純粋ロジック。
//!
//! 窓を指定した呼び出しでは、x / y はその窓の左上を原点とする
//! 相対座標で渡され、TouchCursorMCPが実行時点の窓の現在位置から絶対
//! 座標へ直す。窓が動いても座標が古くならないようにするための
//! もので、ここにあるのは原点との加算だけ (窓の探索と scope
//! 規則の適用は呼び出し側 = call_tool が担う)。

/// 窓の左上 (origin_left, origin_top) を原点として、窓内座標
/// (x, y) を画面の絶対座標へ変換する。計算は i64 で行い、結果は
/// i32 の範囲に収める (極端な指定でもオーバーフローしない)。
/// 窓内座標は負でもよい (窓の左や上にはみ出す指定は、そのまま
/// 絶対座標になる。範囲内かどうかは scope チェックが判断する)
pub fn to_absolute(origin_left: i32, origin_top: i32, x: i32, y: i32) -> (i32, i32) {
    let ax = (origin_left as i64 + x as i64).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
    let ay = (origin_top as i64 + y as i64).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
    (ax, ay)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_origin() {
        // 窓が (100, 50) にあるとき、窓内 (10, 20) は絶対 (110, 70)
        assert_eq!(to_absolute(100, 50, 10, 20), (110, 70));
        // 窓内原点そのものは窓の左上と一致する
        assert_eq!(to_absolute(100, 50, 0, 0), (100, 50));
    }

    #[test]
    fn negative_origin_for_left_monitor() {
        // プライマリの左に置いたモニタ上の窓は原点が負になる
        assert_eq!(to_absolute(-1800, 100, 300, 40), (-1500, 140));
    }

    #[test]
    fn negative_relative_coords_pass_through() {
        // 窓の外側 (左・上) を指す負の相対座標もそのまま変換する
        assert_eq!(to_absolute(100, 50, -30, -10), (70, 40));
    }

    #[test]
    fn extreme_values_clamp_without_overflow() {
        assert_eq!(
            to_absolute(i32::MAX - 5, i32::MIN + 5, 1000, -1000),
            (i32::MAX, i32::MIN)
        );
        assert_eq!(to_absolute(0, 0, i32::MAX, i32::MIN), (i32::MAX, i32::MIN));
    }
}
