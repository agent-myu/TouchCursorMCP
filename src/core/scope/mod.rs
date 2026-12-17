//! 共有範囲の記憶に関する純粋ロジック。
//!
//! 最後に共有を開始した範囲を ini に残し、次回のピッカーで
//! 初期選択にしたり、持ち主が有効化した場合だけ起動時の自動
//! 開始に使ったりする。ini には次の行で保存する:
//!
//! - `last_scope` … 範囲の種別 ("screen" | "window" | "region" |
//!   "monitor")
//! - `last_scope_window_title` … 種別 window の対象窓のタイトル
//!   (hwnd は再起動をまたぐと意味を持たないので残さない)
//! - `last_scope_rect` … 種別 region / monitor の固定矩形
//!   ("left,top,right,bottom")
//! - `last_scope_monitor_index` … 種別 monitor のモニタ番号
//!   (1 始まり)
//! - `auto_start_scope` … "1" のときだけ、起動時に前回の範囲で
//!   共有を自動開始する (既定は "0" = 自動開始しない)
//!
//! ここにあるのは値のパースと組み立てだけで、ini の読み書きと
//! 実際の共有開始は呼び出し側 (main) が担う。

pub mod capture;
pub mod selfguard;

/// 前回共有した範囲 (ini へ保存できる形)
#[derive(Clone, Debug, PartialEq)]
pub struct SavedScope {
    /// 範囲の種別 ("screen" | "window" | "region" | "monitor")
    pub kind: String,
    /// 種別 window の対象窓のタイトル (それ以外では空)
    pub window_title: String,
    /// 種別 region / monitor の固定矩形 (left, top, right, bottom)。
    /// monitor では共有開始時点のモニタ矩形 (それ以外では None)
    pub rect: Option<(i32, i32, i32, i32)>,
    /// 種別 monitor のモニタ番号 (1 始まり。それ以外では 0)
    pub monitor_index: usize,
}

/// 範囲の種別として正しい文字列か
pub fn is_scope_kind(s: &str) -> bool {
    matches!(s.trim(), "screen" | "window" | "region" | "monitor")
}

/// 矩形を ini の `last_scope_rect` 表記 ("left,top,right,bottom")
/// に直す
pub fn format_rect(rect: (i32, i32, i32, i32)) -> String {
    format!("{},{},{},{}", rect.0, rect.1, rect.2, rect.3)
}

/// ini の `last_scope_rect` 値をパースする。4 つの整数が
/// カンマ区切りで並び、幅と高さが正のときだけ受け付ける
pub fn parse_rect(s: &str) -> Option<(i32, i32, i32, i32)> {
    let parts: Vec<&str> = s.trim().split(',').collect();
    if parts.len() != 4 {
        return None;
    }
    let v: Vec<i32> = parts
        .iter()
        .map(|p| p.trim().parse::<i32>())
        .collect::<Result<_, _>>()
        .ok()?;
    // 引き算だと極端な値で溢れるため比較で判定する
    if v[2] > v[0] && v[3] > v[1] {
        Some((v[0], v[1], v[2], v[3]))
    } else {
        None
    }
}

/// ini の値として書く前に改行を取り除く (M-6)。窓タイトルは
/// 改行を含み得るため、そのまま書くと ini の行構造が壊れて
/// 別の設定行を注入できてしまう
pub fn strip_line_breaks(s: &str) -> String {
    s.chars().filter(|c| *c != '\r' && *c != '\n').collect()
}

/// ini の `auto_start_scope` 値をパースする。"1" のときだけ
/// true で、それ以外 (未設定含む) は false (自動開始しない側に倒す)
pub fn parse_auto_start(s: &str) -> bool {
    s.trim() == "1"
}

/// ini から読んだ各行の値から、前回範囲を組み立てる。種別に
/// 必要な対象 (窓タイトル / 矩形 / モニタ番号) が欠けていたり
/// 不正だったりすれば、記憶が無いものとして None を返す
/// (壊れた記憶で誤った範囲を共有しないため)
pub fn build_saved_scope(
    kind: Option<&str>,
    window_title: Option<&str>,
    rect: Option<&str>,
    monitor_index: Option<&str>,
) -> Option<SavedScope> {
    let kind = kind?.trim();
    if !is_scope_kind(kind) {
        return None;
    }
    let mut saved = SavedScope {
        kind: kind.to_string(),
        window_title: String::new(),
        rect: None,
        monitor_index: 0,
    };
    match kind {
        "screen" => {}
        "window" => {
            let title = window_title?;
            if title.trim().is_empty() {
                return None;
            }
            saved.window_title = title.to_string();
        }
        "region" => {
            saved.rect = Some(parse_rect(rect?)?);
        }
        "monitor" => {
            saved.rect = Some(parse_rect(rect?)?);
            let idx: usize = monitor_index?.trim().parse().ok()?;
            if idx == 0 {
                return None;
            }
            saved.monitor_index = idx;
        }
        _ => return None,
    }
    Some(saved)
}


/// 共有中の実効範囲スナップショット (F17: ライブ範囲変更の差分判定用)。
/// 同じ範囲を選び直したときに不要な `scope_epoch` 増加を避けるために使う
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiveScope {
    Screen,
    Window(i64),
    Region((i32, i32, i32, i32)),
    Monitor {
        index: usize,
        rect: (i32, i32, i32, i32),
    },
}

impl LiveScope {
    /// 共有状態フィールドから現在の実効範囲を組み立てる
    pub fn from_state(
        kind: &str,
        shared_hwnd: Option<i64>,
        shared_region: Option<(i32, i32, i32, i32)>,
        shared_monitor: Option<(usize, (i32, i32, i32, i32))>,
    ) -> Option<Self> {
        match kind {
            "screen" => Some(Self::Screen),
            "window" => shared_hwnd.map(Self::Window),
            "region" => shared_region.map(Self::Region),
            "monitor" => shared_monitor.map(|(index, rect)| Self::Monitor { index, rect }),
            _ => None,
        }
    }

    /// 範囲が実質的に変化したか (`scope_epoch` を進めるべきか)。
    /// 同一対象の再選択は false とし、不要な世代更新を防ぐ
    pub fn should_bump_epoch(current: Option<&Self>, next: &Self) -> bool {
        match current {
            Some(prev) => prev != next,
            None => true,
        }
    }
}

/// 窓リストを再構築したとき、対象の HWND が残っていればその行番号を返す
pub fn find_window_index(hwnds: &[i64], target: Option<i64>) -> Option<usize> {
    let t = target?;
    hwnds.iter().position(|&h| h == t)
}

/// モニタリストを再構築したとき、優先モニタ番号が残っていればその行番号を、
/// 見つからなければプライマリの行番号 (空なら None) を返す
pub fn select_monitor_index(
    monitor_indices: &[usize],
    preferred_index: Option<usize>,
    primary_pos: usize,
) -> Option<usize> {
    if monitor_indices.is_empty() {
        return None;
    }
    if let Some(pref) = preferred_index {
        if let Some(pos) = monitor_indices.iter().position(|&idx| idx == pref) {
            return Some(pos);
        }
    }
    Some(primary_pos.min(monitor_indices.len() - 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_line_breaks_removes_cr_and_lf() {
        assert_eq!(strip_line_breaks("通常のタイトル"), "通常のタイトル");
        assert_eq!(strip_line_breaks("a\r\nb\nc\rd"), "abcd");
        assert_eq!(
            strip_line_breaks("title\nbind=0.0.0.0"),
            "titlebind=0.0.0.0"
        );
        assert_eq!(strip_line_breaks(""), "");
    }

    #[test]
    fn scope_kind_accepts_four_kinds_only() {
        for k in ["screen", "window", "region", "monitor"] {
            assert!(is_scope_kind(k));
        }
        assert!(is_scope_kind(" window "));
        assert!(!is_scope_kind(""));
        assert!(!is_scope_kind("desktop"));
        assert!(!is_scope_kind("Window")); // 大文字小文字は区別する
    }

    #[test]
    fn rect_format_round_trips() {
        assert_eq!(format_rect((10, 20, 300, 400)), "10,20,300,400");
        assert_eq!(parse_rect("10,20,300,400"), Some((10, 20, 300, 400)));
        // 負の座標 (左モニタ) も往復できる
        assert_eq!(parse_rect("-1920,0,0,1080"), Some((-1920, 0, 0, 1080)));
        assert_eq!(
            parse_rect(&format_rect((-100, -50, 200, 300))),
            Some((-100, -50, 200, 300))
        );
        // 要素の前後の空白は許す
        assert_eq!(parse_rect(" 1, 2, 30, 40 "), Some((1, 2, 30, 40)));
        // 幅・高さが 0 以下は受け付けない (境界)
        assert_eq!(parse_rect("10,20,10,400"), None);
        assert_eq!(parse_rect("10,20,300,20"), None);
        assert_eq!(parse_rect("300,400,10,20"), None);
        // 極端な値でも引き算の溢れで誤判定しない
        assert_eq!(
            parse_rect("-2147483648,-2147483648,2147483647,2147483647"),
            Some((i32::MIN, i32::MIN, i32::MAX, i32::MAX))
        );
        assert_eq!(parse_rect("2147483647,0,-2147483648,10"), None);
    }

    #[test]
    fn rect_parse_rejects_garbage() {
        assert_eq!(parse_rect(""), None);
        assert_eq!(parse_rect("1,2,3"), None); // 要素不足
        assert_eq!(parse_rect("1,2,3,4,5"), None); // 要素過多
        assert_eq!(parse_rect("a,b,c,d"), None);
        assert_eq!(parse_rect("100,100,100,200"), None); // 幅 0
        assert_eq!(parse_rect("100,100,200,100"), None); // 高さ 0
        assert_eq!(parse_rect("300,100,200,400"), None); // 幅が負
    }

    #[test]
    fn auto_start_is_opt_in_only() {
        assert!(parse_auto_start("1"));
        assert!(parse_auto_start(" 1 "));
        assert!(!parse_auto_start("0"));
        assert!(!parse_auto_start(""));
        assert!(!parse_auto_start("true"));
        assert!(!parse_auto_start("2"));
    }

    #[test]
    fn build_screen_needs_nothing() {
        let s = build_saved_scope(Some("screen"), None, None, None).unwrap();
        assert_eq!(s.kind, "screen");
        assert_eq!(s.window_title, "");
        assert_eq!(s.rect, None);
        assert_eq!(s.monitor_index, 0);
    }

    #[test]
    fn build_window_needs_a_title() {
        let s = build_saved_scope(Some("window"), Some("メモ帳"), None, None).unwrap();
        assert_eq!(s.kind, "window");
        assert_eq!(s.window_title, "メモ帳");
        // タイトルに '=' が含まれていても、そのまま保持する
        let s = build_saved_scope(Some("window"), Some("a=b"), None, None).unwrap();
        assert_eq!(s.window_title, "a=b");
        // タイトルなし・空白だけは記憶として不成立
        assert_eq!(build_saved_scope(Some("window"), None, None, None), None);
        assert_eq!(build_saved_scope(Some("window"), Some("  "), None, None), None);
    }

    #[test]
    fn build_region_and_monitor_need_rect() {
        let s = build_saved_scope(Some("region"), None, Some("0,0,640,480"), None).unwrap();
        assert_eq!(s.rect, Some((0, 0, 640, 480)));
        assert_eq!(build_saved_scope(Some("region"), None, None, None), None);
        assert_eq!(build_saved_scope(Some("region"), None, Some("x"), None), None);

        let s = build_saved_scope(Some("monitor"), None, Some("0,0,1920,1080"), Some("2")).unwrap();
        assert_eq!(s.rect, Some((0, 0, 1920, 1080)));
        assert_eq!(s.monitor_index, 2);
        // モニタ番号が無い・0 のものは不成立
        assert_eq!(
            build_saved_scope(Some("monitor"), None, Some("0,0,1920,1080"), None),
            None
        );
        assert_eq!(
            build_saved_scope(Some("monitor"), None, Some("0,0,1920,1080"), Some("0")),
            None
        );
    }

    #[test]
    fn build_rejects_unknown_kind() {
        assert_eq!(build_saved_scope(None, None, None, None), None);
        assert_eq!(build_saved_scope(Some(""), None, None, None), None);
        assert_eq!(build_saved_scope(Some("desktop"), None, None, None), None);
    }

    #[test]
    fn live_scope_from_state_builds_all_kinds() {
        assert_eq!(
            LiveScope::from_state("screen", None, None, None),
            Some(LiveScope::Screen)
        );
        assert_eq!(
            LiveScope::from_state("window", Some(42), None, None),
            Some(LiveScope::Window(42))
        );
        assert_eq!(LiveScope::from_state("window", None, None, None), None);
        assert_eq!(
            LiveScope::from_state("region", None, Some((10, 20, 300, 400)), None),
            Some(LiveScope::Region((10, 20, 300, 400)))
        );
        assert_eq!(LiveScope::from_state("region", None, None, None), None);
        assert_eq!(
            LiveScope::from_state("monitor", None, None, Some((2, (1920, 0, 3840, 1080)))),
            Some(LiveScope::Monitor {
                index: 2,
                rect: (1920, 0, 3840, 1080),
            })
        );
        assert_eq!(LiveScope::from_state("monitor", None, None, None), None);
        assert_eq!(LiveScope::from_state("unknown", None, None, None), None);
    }

    #[test]
    fn live_scope_epoch_bumps_only_on_actual_change() {
        let scr = LiveScope::Screen;
        let w1 = LiveScope::Window(100);
        let w2 = LiveScope::Window(200);
        let r1 = LiveScope::Region((0, 0, 640, 480));
        let r2 = LiveScope::Region((10, 10, 650, 490));
        let m1 = LiveScope::Monitor {
            index: 1,
            rect: (0, 0, 1920, 1080),
        };
        let m2 = LiveScope::Monitor {
            index: 2,
            rect: (1920, 0, 3840, 1080),
        };
        let m1_resized = LiveScope::Monitor {
            index: 1,
            rect: (0, 0, 2560, 1440),
        };

        // 同一対象の再選択では epoch を進めない
        assert!(!LiveScope::should_bump_epoch(Some(&scr), &scr));
        assert!(!LiveScope::should_bump_epoch(Some(&w1), &w1));
        assert!(!LiveScope::should_bump_epoch(Some(&r1), &r1));
        assert!(!LiveScope::should_bump_epoch(Some(&m1), &m1));

        // 対象やモードが変わったら epoch を進める
        assert!(LiveScope::should_bump_epoch(Some(&scr), &w1));
        assert!(LiveScope::should_bump_epoch(Some(&w1), &w2));
        assert!(LiveScope::should_bump_epoch(Some(&w1), &m1));
        assert!(LiveScope::should_bump_epoch(Some(&r1), &r2));
        assert!(LiveScope::should_bump_epoch(Some(&m1), &m2));
        assert!(LiveScope::should_bump_epoch(Some(&m1), &m1_resized));
        assert!(LiveScope::should_bump_epoch(None, &scr));
    }

    #[test]
    fn find_window_index_matches_or_returns_none() {
        assert_eq!(find_window_index(&[10, 20, 30], Some(20)), Some(1));
        assert_eq!(find_window_index(&[10, 20, 30], Some(99)), None);
        assert_eq!(find_window_index(&[10, 20, 30], None), None);
        assert_eq!(find_window_index(&[], Some(10)), None);
    }

    #[test]
    fn select_monitor_index_prefers_current_then_falls_back_to_primary() {
        assert_eq!(select_monitor_index(&[1, 2, 3], Some(2), 0), Some(1));
        assert_eq!(select_monitor_index(&[1, 2, 3], Some(9), 2), Some(2));
        assert_eq!(select_monitor_index(&[1, 2, 3], None, 1), Some(1));
        // primary_pos が範囲外でも安全にクランプする
        assert_eq!(select_monitor_index(&[1, 2], None, 5), Some(1));
        assert_eq!(select_monitor_index(&[], Some(1), 0), None);
    }
}
