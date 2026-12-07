//! UI Automation 取得の橋渡し (門番・対象窓の解決・取得本体と、ピッカー「UIA」タブへの公開)。

use touchcursor_mcp::uia;

use crate::state::{Shared, UiaSnapshot};
use crate::uia_client;
use crate::win32::{self, Rect};


/// UIA 取得の成功をピッカー「UIA」タブへ公開する (RPC・手動
/// 共通)。失敗理由は消え、GUI が次のタイマで表へ反映する
pub fn publish_uia_snapshot(shared: &Shared, snap: UiaSnapshot) {
    let mut v = shared.uia_view.lock().unwrap();
    v.snapshot = Some(snap);
    v.fetch_error = None;
    v.seq += 1;
}

/// 手動取得の失敗をピッカー「UIA」タブへ公開する。表の中身は
/// 変えず、GUI がラベルに理由だけを出す
pub fn publish_uia_fetch_error(shared: &Shared, reason: String) {
    let mut v = shared.uia_view.lock().unwrap();
    v.fetch_error = Some(reason);
    v.seq += 1;
}

/// win32 の矩形を lib (uia) の矩形へ写す
pub fn ui_rect(r: Rect) -> uia::UiRect {
    uia::UiRect {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

/// ui_list / ui_detail / ui_invoke 共通の門番。共有ゲートは
/// call_tool の冒頭で済んでいる前提で、ここでは UIA の有効化を
/// 確認する。UIA はピクセルではなく要素ツリーの経路で、画面に
/// 見えていない要素も対象になり得るため、既定オフで持ち主の
/// 明示的な有効化が要る。region では要素単位の絞り込み
/// (中心ルール、uia::element_in_region) で範囲内に限る
pub fn uia_gate(shared: &Shared, scope: &str) -> Result<(), String> {
    let _ = scope;
    if !*shared.uia_enabled.lock().unwrap() {
        return Err(
            "UI Automation is disabled: enable it in the TouchCursorMCP window first".into(),
        );
    }
    Ok(())
}

/// region scope のときだけ、共有範囲の矩形を lib の矩形で
/// 返す (要素の中心ルールの判定用)。それ以外の scope では
/// None (絞り込みなし)
pub fn scope_region(shared: &Shared, scope: &str) -> Option<uia::UiRect> {
    if scope == "region" {
        shared.fixed_scope_rect().map(ui_rect)
    } else {
        None
    }
}

/// region / monitor scope のとき、共有範囲・共有モニタの
/// 矩形を返す (move の行き先の中心ルールの判定用)。
/// screen / window では None (行き先は無制限)
pub fn scope_limit_rect(shared: &Shared, scope: &str) -> Option<uia::UiRect> {
    if scope == "region" || scope == "monitor" {
        shared.fixed_scope_rect().map(ui_rect)
    } else {
        None
    }
}

/// 最小化中の窓も対象にする設定 (持ち主のチェック) が
/// 入っているか
fn include_minimized(shared: &Shared) -> bool {
    *shared.uia_include_minimized.lock().unwrap()
}

/// 窓の判定に使う矩形。最小化窓は現在の矩形が画面外ダミー
/// なので、含める設定のときは復元後の矩形を使う
fn membership_rect(w: &win32::WindowInfo) -> Rect {
    if w.minimized {
        win32::window_normal_rect(w.hwnd).unwrap_or(w.rect)
    } else {
        w.rect
    }
}

/// ui_detail / ui_invoke の対象窓を scope 規則で解決する。
/// 規則は screenshot_window と同じ方向: 窓モードは共有窓だけ
/// (引数が無ければ共有窓、引数で別の窓を指したら拒否)、
/// モニタモードは共有モニタ上の窓だけ (所属は窓の中心で判定
/// する。lib の uia::window_on_monitor)、region モードは
/// 共有範囲と交差する窓だけ (最小化中の窓は対象外。要素
/// 単位の絞り込みは中心ルールが別に担う)、画面モードは
/// 任意。
/// モニタ/画面/region モードで引数が無ければエラー
/// (ui_list で一覧を取ってから指定するのが前提)
pub fn uia_target_window(
    shared: &Shared,
    scope: &str,
    args: &serde_json::Value,
) -> Result<win32::WindowInfo, String> {
    let wins = win32::list_windows();
    let find = |wins: &Vec<win32::WindowInfo>| -> Option<win32::WindowInfo> {
        if let Some(hwnd) = args.get("hwnd").and_then(|v| v.as_i64()) {
            wins.iter().find(|w| w.hwnd == hwnd).cloned()
        } else if let Some(title) = args.get("title_contains").and_then(|v| v.as_str()) {
            wins.iter().find(|w| w.title.contains(title)).cloned()
        } else {
            None
        }
    };
    if scope == "window" {
        let Some(shared_hwnd) = *shared.shared_hwnd.lock().unwrap() else {
            return Err("scope=window: the shared window is gone".into());
        };
        if args.get("hwnd").is_some() || args.get("title_contains").is_some() {
            return match find(&wins) {
                Some(w) if w.hwnd == shared_hwnd => Ok(w),
                Some(_) => Err("scope=window: only the shared window can be inspected".into()),
                None => Err("window not found".into()),
            };
        }
        return match wins.iter().find(|w| w.hwnd == shared_hwnd) {
            Some(w) => Ok(w.clone()),
            None => Err("scope=window: the shared window is gone".into()),
        };
    }
    let Some(target) = find(&wins) else {
        return Err("window not found: specify hwnd or title_contains (see ui_list)".into());
    };
    if scope == "monitor" {
        let Some(mon) = shared.fixed_scope_rect() else {
            return Err("scope=monitor: no monitor selected".into());
        };
        // 最小化中の窓は既定で対象外 (最小化中はどのモニタ
        // にも映っておらず、復元先が保存矩形と違うモニタに
        // なることもあるため)。含める設定のときだけ、復元
        // 後の矩形で所属を判定する
        if target.minimized && !include_minimized(shared) {
            return Err(format!(
                "scope=monitor: window is minimized: \"{}\"",
                target.title
            ));
        }
        if !uia::window_on_monitor(ui_rect(membership_rect(&target)), ui_rect(mon)) {
            return Err(format!(
                "scope=monitor: window is not on the shared monitor: \"{}\"",
                target.title
            ));
        }
    }
    if scope == "region" {
        let Some(region) = shared.fixed_scope_rect() else {
            return Err("scope=region: no region selected".into());
        };
        // 最小化中の窓は既定で範囲に存在しないものとして
        // 対象外。含める設定のときだけ、復元後の矩形との
        // 交差で判定する
        if target.minimized && !include_minimized(shared) {
            return Err(format!(
                "scope=region: window is minimized: \"{}\"",
                target.title
            ));
        }
        // 窓の採否は範囲との交差で見る (中心ルールは要素単位
        // の絞り込み用。範囲をすっぽり含む大きな窓でも、その
        // 中の要素は対象になり得るため)
        if membership_rect(&target).intersect(&region).is_none() {
            return Err(format!(
                "scope=region: window does not overlap the shared region: \"{}\"",
                target.title
            ));
        }
    }
    Ok(target)
}

/// ui_list の取得本体: 門番 → scope での窓の絞り込み → UIA
/// プローブ。RPC ハンドラとピッカー「UIA」タブの手動取得が
/// 共用し、制約は完全に同じになる (門番・scope 規則・プローブ
/// の期限)。共有ゲート (sharing の確認) はこの関数には含め
/// ない: RPC は call_tool の冒頭で、手動取得は開始時に確認する
pub fn uia_acquire_list(shared: &Shared, scope: &str) -> Result<Vec<uia::ListRow>, String> {
    uia_gate(shared, scope)?;
    let mut wins = win32::list_windows();
    if scope == "window" {
        let hwnd = *shared.shared_hwnd.lock().unwrap();
        wins.retain(|w| Some(w.hwnd) == hwnd);
    } else if scope == "region" {
        // 範囲と交差する窓だけ。最小化中の窓は、含める
        // 設定のときだけ復元後の矩形で判定して入れる
        // (要素単位の絞り込みは ui_detail / ui_invoke 側の
        // 中心ルールが担う)
        match shared.fixed_scope_rect() {
            Some(region) => {
                let include = include_minimized(shared);
                wins.retain(|w| {
                    (include || !w.minimized) && membership_rect(w).intersect(&region).is_some()
                });
            }
            None => wins.clear(),
        }
    } else if scope == "monitor" {
        match shared.fixed_scope_rect() {
            Some(mon) => {
                let mon = ui_rect(mon);
                // 最小化中の窓は、含める設定のときだけ復元
                // 後の矩形で判定して入れる (対象窓の解決と
                // 同じ規則)
                let include = include_minimized(shared);
                wins.retain(|w| {
                    (include || !w.minimized)
                        && uia::window_on_monitor(ui_rect(membership_rect(w)), mon)
                });
            }
            None => wins.clear(),
        }
    }
    let hwnds: Vec<i64> = wins.iter().map(|w| w.hwnd).collect();
    let probes = uia_client::probe_windows(&hwnds);
    Ok(wins
        .iter()
        .zip(probes.iter())
        .map(|(w, p)| uia::ListRow {
            hwnd: w.hwnd,
            title: w.title.clone(),
            rect: ui_rect(w.rect),
            minimized: w.minimized,
            responded: p.responded,
            element_count: p.element_count,
        })
        .collect())
}

/// ui_detail の取得結果一式
pub struct UiaDetailData {
    pub target: win32::WindowInfo,
    pub rows: Vec<uia::ElementRow>,
    pub truncated: bool,
    pub notes: Vec<String>,
}

/// ui_detail の取得本体: 門番 → 対象窓の解決 → 要素ツリーの
/// 走査。RPC ハンドラとピッカー「UIA」タブの手動取得が共用し、
/// 制約は完全に同じになる (門番・対象の scope 規則・走査の
/// 上限と時間予算)。共有ゲートは uia_acquire_list と同じく
/// 呼び出し側の責務。1 件も取れず理由 (notes) がある場合は
/// Err として理由を返す (空の成功と区別する、従来の規則)
pub fn uia_acquire_detail(
    shared: &Shared,
    scope: &str,
    args: &serde_json::Value,
    filter: &uia::DetailFilter,
    caps: uia::WalkCaps,
) -> Result<UiaDetailData, String> {
    uia_gate(shared, scope)?;
    let target = uia_target_window(shared, scope, args)?;
    let out = uia_client::walk_window(target.hwnd, filter, caps, scope_region(shared, scope));
    if out.rows.is_empty() && !out.notes.is_empty() {
        return Err(out.notes[0].clone());
    }
    Ok(UiaDetailData {
        target,
        rows: out.rows,
        truncated: out.truncated,
        notes: out.notes,
    })
}
