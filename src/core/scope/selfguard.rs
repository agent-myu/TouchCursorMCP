//! 自窓ガード (F14) の純粋ロジック。
//!
//! 共有範囲が画面全体でも、リモート入力で TouchCursorMCP 自身の
//! 設定窓・承認ダイアログを操作できてはいけない。持ち主が許可を
//! 握る前提が崩れ、エージェントが自分の許可を広げられてしまう
//! ためである。
//!
//! ここでは、Z オーダー順 (手前から) に並んだトップレベル窓の
//! 候補から、点の最前面の受け手が自プロセスかどうかだけを判定
//! する。Win32 からの候補収集は呼び出し側 (win32) が担う。

/// 点判定の候補になるトップレベル窓 1 件分
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HitCandidate {
    /// 所有プロセス ID。取得できなければ 0
    pub process_id: u32,
    /// 窓矩形 (left, top, right, bottom)。右・下は含まない
    pub rect: (i32, i32, i32, i32),
    /// 表示されているか
    pub visible: bool,
    /// 最小化されているか (矩形は画面外ダミーなので受け手にしない)
    pub minimized: bool,
    /// DWM にクロークされているか (見えていない幽霊窓)
    pub cloaked: bool,
    /// WS_EX_TRANSPARENT のクリック透過窓か
    /// (共有枠・強調枠のような、操作を下へ通すための窓)
    pub click_through: bool,
}

/// 点 (x, y) の最前面の受け手が自プロセスの窓かどうか。
///
/// 候補は Z オーダー順 (手前から) で渡すこと。非表示・最小化・
/// クローク・クリック透過の窓は受け手にならないので飛ばし、
/// 最初に点を含む窓で決める。その窓が他プロセスなら、その下に
/// 自窓があっても入力は届かないので false。
///
/// 所有プロセス ID が取れなかった窓 (0) が最前面の受け手なら、
/// 自窓でないと証明できないので安全側に倒して true にする。
pub fn point_hits_own_window(
    candidates: &[HitCandidate],
    own_process_id: u32,
    x: i32,
    y: i32,
) -> bool {
    for c in candidates {
        if !c.visible || c.minimized || c.cloaked || c.click_through {
            continue;
        }
        let (left, top, right, bottom) = c.rect;
        if x < left || x >= right || y < top || y >= bottom {
            continue;
        }
        return c.process_id == 0 || c.process_id == own_process_id;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(process_id: u32, rect: (i32, i32, i32, i32)) -> HitCandidate {
        HitCandidate {
            process_id,
            rect,
            visible: true,
            minimized: false,
            cloaked: false,
            click_through: false,
        }
    }

    #[test]
    fn own_window_on_top_is_blocked() {
        let wins = [cand(42, (0, 0, 400, 500))];
        assert!(point_hits_own_window(&wins, 42, 200, 250));
    }

    #[test]
    fn other_window_covering_own_window_is_allowed() {
        // 他アプリが自窓を覆っている点は、そのアプリへの入力になる
        let wins = [cand(7, (0, 0, 400, 500)), cand(42, (0, 0, 400, 500))];
        assert!(!point_hits_own_window(&wins, 42, 200, 250));
    }

    #[test]
    fn click_through_own_frame_does_not_block() {
        // 共有枠・強調枠はクリック透過なので、下の対象を操作できる
        let mut frame = cand(42, (0, 0, 1920, 1080));
        frame.click_through = true;
        let wins = [frame, cand(7, (0, 0, 800, 600))];
        assert!(!point_hits_own_window(&wins, 42, 100, 100));
    }

    #[test]
    fn invisible_minimized_and_cloaked_windows_are_skipped() {
        let mut hidden = cand(42, (0, 0, 400, 500));
        hidden.visible = false;
        let mut minimized = cand(42, (0, 0, 400, 500));
        minimized.minimized = true;
        let mut cloaked = cand(42, (0, 0, 400, 500));
        cloaked.cloaked = true;
        let wins = [hidden, minimized, cloaked, cand(7, (0, 0, 800, 600))];
        assert!(!point_hits_own_window(&wins, 42, 100, 100));
    }

    #[test]
    fn point_outside_own_window_is_allowed() {
        let wins = [cand(42, (100, 100, 500, 600))];
        assert!(!point_hits_own_window(&wins, 42, 99, 300));
        // 右・下の辺は矩形に含まない
        assert!(!point_hits_own_window(&wins, 42, 500, 300));
        assert!(!point_hits_own_window(&wins, 42, 300, 600));
        assert!(point_hits_own_window(&wins, 42, 499, 599));
    }

    #[test]
    fn unknown_owner_on_top_fails_closed() {
        let wins = [cand(0, (0, 0, 400, 500))];
        assert!(point_hits_own_window(&wins, 42, 200, 250));
    }
}
