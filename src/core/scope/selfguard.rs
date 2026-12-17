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
//!
//! F15: 持ち主が設定タブの「設定画面のエージェント操作を
//! 許す」をオンにした場合だけ、許可対象として渡された自窓
//! (設定窓・色設定ダイアログ・範囲選択オーバーレイ) への
//! 入力を通す。承認ダイアログは許可対象に入らないので、
//! オン中も常時拒否のままである。

/// 点判定の候補になるトップレベル窓 1 件分
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HitCandidate {
    /// 窓ハンドル (HWND の数値)。設定窓など、許可対象の自窓と
    /// 照合するために使う (F15)
    pub hwnd: i64,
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

/// 点の最前面の受け手の分類 (F15)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointTarget {
    /// 他プロセスの窓 (または受け手なし)。通常の scope
    /// チェックで判定する
    Other,
    /// 自プロセスの窓で、リモート入力を拒否する
    /// (承認ダイアログ、吹き出し本体など。所有者不明の窓も
    /// 安全側でここに入る)
    OwnBlocked,
    /// 持ち主が「設定画面のエージェント操作を許す」を
    /// オンにしていて、受け手が許可対象の自窓 (設定窓・
    /// 色設定ダイアログ・範囲選択オーバーレイ) の点。
    /// scope チェックも免除して通す
    OwnAllowed,
}

/// 点 (x, y) の最前面の受け手を分類する。
///
/// `allowed_hwnds` は許可対象の自窓の HWND 一覧で、
/// `allow_settings_operation` が true のときだけ効く。
/// 許可対象でない自窓 (ペアリング／OAuth 承認ダイアログ等)
/// はオン中も OwnBlocked のまま。所有プロセス ID が取れ
/// なかった窓 (0) は自窓でないと証明できないので、許可の
/// 有無にかかわらず安全側に倒す
pub fn classify_point(
    candidates: &[HitCandidate],
    own_process_id: u32,
    allowed_hwnds: &[i64],
    allow_settings_operation: bool,
    x: i32,
    y: i32,
) -> PointTarget {
    for c in candidates {
        if !c.visible || c.minimized || c.cloaked || c.click_through {
            continue;
        }
        let (left, top, right, bottom) = c.rect;
        if x < left || x >= right || y < top || y >= bottom {
            continue;
        }
        if c.process_id == 0 {
            return PointTarget::OwnBlocked;
        }
        if c.process_id != own_process_id {
            return PointTarget::Other;
        }
        if allow_settings_operation && c.hwnd != 0 && allowed_hwnds.contains(&c.hwnd) {
            return PointTarget::OwnAllowed;
        }
        return PointTarget::OwnBlocked;
    }
    PointTarget::Other
}

/// フォアグラウンド窓へのキー・文字入力を拒否すべきか (F15)。
/// 自プロセスの窓で、かつ許可対象 (設定窓等) でない、または
/// 許可がオフのときに拒否する。承認ダイアログは許可対象に
/// 入らないので常時拒否になる
pub fn own_foreground_blocked(
    is_own: bool,
    hwnd: i64,
    allowed_hwnds: &[i64],
    allow_settings_operation: bool,
) -> bool {
    is_own
        && !(allow_settings_operation && hwnd != 0 && allowed_hwnds.contains(&hwnd))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(process_id: u32, rect: (i32, i32, i32, i32)) -> HitCandidate {
        HitCandidate {
            hwnd: 1000 + process_id as i64,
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
        assert_eq!(
            classify_point(&wins, 42, &[], false, 200, 250),
            PointTarget::OwnBlocked
        );
    }

    #[test]
    fn other_window_covering_own_window_is_allowed() {
        // 他アプリが自窓を覆っている点は、そのアプリへの入力になる
        let wins = [cand(7, (0, 0, 400, 500)), cand(42, (0, 0, 400, 500))];
        assert_eq!(
            classify_point(&wins, 42, &[], false, 200, 250),
            PointTarget::Other
        );
    }

    #[test]
    fn click_through_own_frame_does_not_block() {
        // 共有枠・強調枠はクリック透過なので、下の対象を操作できる
        let mut frame = cand(42, (0, 0, 1920, 1080));
        frame.click_through = true;
        let wins = [frame, cand(7, (0, 0, 800, 600))];
        assert_eq!(
            classify_point(&wins, 42, &[], false, 100, 100),
            PointTarget::Other
        );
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
        assert_eq!(
            classify_point(&wins, 42, &[], false, 100, 100),
            PointTarget::Other
        );
    }

    #[test]
    fn point_outside_own_window_is_allowed() {
        let wins = [cand(42, (100, 100, 500, 600))];
        assert_eq!(
            classify_point(&wins, 42, &[], false, 99, 300),
            PointTarget::Other
        );
        // 右・下の辺は矩形に含まない
        assert_eq!(
            classify_point(&wins, 42, &[], false, 500, 300),
            PointTarget::Other
        );
        assert_eq!(
            classify_point(&wins, 42, &[], false, 300, 600),
            PointTarget::Other
        );
        assert_eq!(
            classify_point(&wins, 42, &[], false, 499, 599),
            PointTarget::OwnBlocked
        );
    }

    #[test]
    fn unknown_owner_on_top_fails_closed() {
        let wins = [cand(0, (0, 0, 400, 500))];
        assert_eq!(
            classify_point(&wins, 42, &[], false, 200, 250),
            PointTarget::OwnBlocked
        );
        // 許可がオンでも所有者不明は安全側のまま
        assert_eq!(
            classify_point(&wins, 42, &[1000], true, 200, 250),
            PointTarget::OwnBlocked
        );
    }

    #[test]
    fn settings_window_allowed_only_when_owner_opted_in() {
        // 設定窓 (hwnd 1042) が最前面
        let wins = [cand(42, (0, 0, 400, 500))];
        assert_eq!(
            classify_point(&wins, 42, &[1042], true, 200, 250),
            PointTarget::OwnAllowed
        );
        // 許可オフなら従来どおり拒否
        assert_eq!(
            classify_point(&wins, 42, &[1042], false, 200, 250),
            PointTarget::OwnBlocked
        );
    }

    #[test]
    fn approval_dialog_stays_blocked_when_allowed() {
        // 承認ダイアログは許可対象の一覧に入らない自窓
        let mut dialog = cand(42, (0, 0, 400, 500));
        dialog.hwnd = 2000;
        let wins = [dialog];
        assert_eq!(
            classify_point(&wins, 42, &[1042], true, 200, 250),
            PointTarget::OwnBlocked
        );
    }

    #[test]
    fn other_window_covering_settings_window_is_other() {
        // 他アプリが設定窓を覆っている点は、そのアプリへの
        // 入力になる (許可の免除は付かない)
        let wins = [cand(7, (0, 0, 400, 500)), cand(42, (0, 0, 400, 500))];
        assert_eq!(
            classify_point(&wins, 42, &[1042], true, 200, 250),
            PointTarget::Other
        );
    }

    #[test]
    fn foreground_blocking_follows_the_same_rule() {
        // 設定窓が前景 + 許可オン → 通す
        assert!(!own_foreground_blocked(true, 1042, &[1042], true));
        // 設定窓が前景 + 許可オフ → 拒否
        assert!(own_foreground_blocked(true, 1042, &[1042], false));
        // 承認ダイアログが前景 → 許可オンでも拒否
        assert!(own_foreground_blocked(true, 2000, &[1042], true));
        // ask 入力窓も許可対象に入らないので F15 オンでも常時拒否
        assert!(own_foreground_blocked(true, 2001, &[1042], true));
        // 他アプリが前景 → 拒否しない
        assert!(!own_foreground_blocked(false, 3000, &[1042], false));
    }
}
