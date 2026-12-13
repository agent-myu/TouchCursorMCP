//! ポインタ系ツール (click / mouse_* / scroll / drag / activate_window)。

use super::{arg_i, check_point_input_target, err_logged, tool_text};
use crate::state::{log_line, Shared};
use crate::win32;
use touchcursor_mcp::pointer as pointer_lib;

pub(super) fn tool_click(shared: &Shared, scope: &str, name: &str, args: &serde_json::Value) -> serde_json::Value {
    let (Some(x), Some(y)) = (arg_i(args,"x"), arg_i(args,"y")) else {
        return err_logged(name, "x and y are required".into());
    };
    let origin = match pointer_origin(shared, &scope, args) {
        Ok(o) => o,
        Err(e) => return err_logged(name, e),
    };
    let (x, y) = resolve_point(origin, x, y);
    if let Err(e) = check_point_input_target(shared, x, y) {
        return err_logged(name, e);
    }
    let button = args.get("button").and_then(|v| v.as_str()).unwrap_or("left");
    let double = args.get("double").and_then(|v| v.as_bool()).unwrap_or(false);
    match win32::click(x, y, button, double) {
        Ok(()) => {
            log_line(&format!("click: ({}, {}) {}{}", x, y, button, if double { " double" } else { "" }));
            tool_text("clicked".into())
        }
        Err(e) => err_logged(name, e),
    }
}

pub(super) fn tool_mouse_move(shared: &Shared, scope: &str, name: &str, args: &serde_json::Value) -> serde_json::Value {
    let (Some(x), Some(y)) = (arg_i(args,"x"), arg_i(args,"y")) else {
        return err_logged(name, "x and y are required".into());
    };
    let origin = match pointer_origin(shared, &scope, args) {
        Ok(o) => o,
        Err(e) => return err_logged(name, e),
    };
    let (x, y) = resolve_point(origin, x, y);
    // 押下中の移動は手動ドラッグの一部なので scope を免除
    // する (窓モードで窓自身を掴んで現在矩形の外へ動かせる
    // ように)。押していないときは従来どおりチェックする
    if !shared.any_pressed() {
        if let Err(e) = check_point_input_target(shared, x, y) {
            return err_logged(name, e);
        }
    }
    match win32::mouse_move(x, y) {
        Ok(()) => {
            log_line(&format!("mouse_move: ({}, {})", x, y));
            tool_text("moved".into())
        }
        Err(e) => err_logged(name, e),
    }
}

pub(super) fn tool_scroll(shared: &Shared, scope: &str, name: &str, args: &serde_json::Value) -> serde_json::Value {
    let (Some(x), Some(y)) = (arg_i(args,"x"), arg_i(args,"y")) else {
        return err_logged(name, "x and y are required".into());
    };
    let origin = match pointer_origin(shared, &scope, args) {
        Ok(o) => o,
        Err(e) => return err_logged(name, e),
    };
    let (x, y) = resolve_point(origin, x, y);
    if let Err(e) = check_point_input_target(shared, x, y) {
        return err_logged(name, e);
    }
    let notches = arg_i(args,"notches").unwrap_or(-3);
    match win32::scroll(x, y, notches) {
        Ok(()) => {
            log_line(&format!("scroll: ({}, {}) notches={}", x, y, notches));
            tool_text("scrolled".into())
        }
        Err(e) => err_logged(name, e),
    }
}

pub(super) fn tool_mouse_down(shared: &Shared, scope: &str, name: &str, args: &serde_json::Value) -> serde_json::Value {
    let (Some(x), Some(y)) = (arg_i(args,"x"), arg_i(args,"y")) else {
        return err_logged(name, "x and y are required".into());
    };
    let origin = match pointer_origin(shared, &scope, args) {
        Ok(o) => o,
        Err(e) => return err_logged(name, e),
    };
    let (x, y) = resolve_point(origin, x, y);
    if let Err(e) = check_point_input_target(shared, x, y) {
        return err_logged(name, e);
    }
    let button = args.get("button").and_then(|v| v.as_str()).unwrap_or("left");
    match win32::mouse_down(x, y, button) {
        Ok(()) => {
            shared.mark_pressed(button);
            log_line(&format!("mouse_down: ({}, {}) {}", x, y, button));
            tool_text("pressed".into())
        }
        Err(e) => err_logged(name, e),
    }
}

pub(super) fn tool_mouse_up(shared: &Shared, scope: &str, name: &str, args: &serde_json::Value) -> serde_json::Value {
    let (Some(x), Some(y)) = (arg_i(args,"x"), arg_i(args,"y")) else {
        return err_logged(name, "x and y are required".into());
    };
    let origin = match pointer_origin(shared, &scope, args) {
        Ok(o) => o,
        Err(e) => return err_logged(name, e),
    };
    let (x, y) = resolve_point(origin, x, y);
    if let Err(e) = check_point_input_target(shared, x, y) {
        return err_logged(name, e);
    }
    let button = args.get("button").and_then(|v| v.as_str()).unwrap_or("left");
    match win32::mouse_up(x, y, button) {
        Ok(()) => {
            // 押下中のボタンは冒頭の例外経路で処理されるため通常は
            // ここに来ないが、記録が残っていたら掃除しておく
            shared.take_pressed(button);
            log_line(&format!("mouse_up: ({}, {}) {}", x, y, button));
            tool_text("released".into())
        }
        Err(e) => err_logged(name, e),
    }
}

pub(super) fn tool_drag(shared: &Shared, scope: &str, name: &str, args: &serde_json::Value) -> serde_json::Value {
    let (Some(fx), Some(fy), Some(tx), Some(ty)) = (
        arg_i(args,"from_x"),
        arg_i(args,"from_y"),
        arg_i(args,"to_x"),
        arg_i(args,"to_y"),
    ) else {
        return err_logged(name, "from_x, from_y, to_x and to_y are required".into());
    };
    // 窓指定があれば、始点・終点とも同じ窓の窓内座標として
    // 実行時点の現在位置から解決する
    let origin = match pointer_origin(shared, &scope, args) {
        Ok(o) => o,
        Err(e) => return err_logged(name, e),
    };
    let (fx, fy) = resolve_point(origin, fx, fy);
    let (tx, ty) = resolve_point(origin, tx, ty);
    // 両端とも共有範囲の中だけを許可する
    if let Err(e) = check_point_input_target(shared, fx, fy) {
        return err_logged(name, e);
    }
    if let Err(e) = check_point_input_target(shared, tx, ty) {
        return err_logged(name, e);
    }
    let button = args.get("button").and_then(|v| v.as_str()).unwrap_or("left");
    match win32::drag(fx, fy, tx, ty, button) {
        Ok(()) => {
            log_line(&format!("drag: ({}, {}) -> ({}, {}) {}", fx, fy, tx, ty, button));
            tool_text("dragged".into())
        }
        Err(e) => err_logged(name, e),
    }
}

pub(super) fn tool_activate_window(shared: &Shared, scope: &str, name: &str, args: &serde_json::Value) -> serde_json::Value {
    let wins = win32::list_windows();
    let target = if let Some(hwnd) = args.get("hwnd").and_then(|v| v.as_i64()) {
        wins.iter().find(|w| w.hwnd == hwnd)
    } else if let Some(title) = args.get("title_contains").and_then(|v| v.as_str()) {
        wins.iter().find(|w| w.title.contains(title))
    } else {
        None
    };
    let Some(target) = target else {
        return err_logged(
            name,
            format!("scope={}: window not found or outside scope", scope),
        );
    };
    // scope 規則は screenshot_window と同じ: 窓モードは共有窓
    // のみ、矩形/モニタモードは共有矩形と交差する窓のみ。
    // 存在オラクルを潰すため文面は統一する (M-1)
    if scope == "window" && Some(target.hwnd) != *shared.shared_hwnd.lock().unwrap() {
        return err_logged(name, "scope=window: window not found or outside scope".into());
    }
    if scope == "region" || scope == "monitor" {
        let Some(region) = shared.fixed_scope_rect() else {
            return err_logged(name, format!("scope={}: no {} selected", scope, scope));
        };
        // 最小化窓は復元後の矩形で判定する (今の矩形は画面外
        // ダミーなので、そのままでは交差を測れない)
        let check_rect = if target.minimized {
            win32::window_normal_rect(target.hwnd).unwrap_or(target.rect)
        } else {
            target.rect
        };
        if check_rect.intersect(&region).is_none() {
            return err_logged(
                name,
                format!("scope={}: window not found or outside scope", scope),
            );
        }
    }
    if win32::activate_window(target.hwnd) {
        log_line(&format!("activate_window: \"{}\"", target.title));
        tool_text("activated".into())
    } else {
        err_logged(name, "window is gone".into())
    }
}

/// ポインタ系ツール (click / mouse_move / scroll / mouse_down /
/// mouse_up / drag) の対象窓指定 (hwnd / title_contains) を解決し、
/// 窓内座標の原点 (その窓の現在の左上) を返す。指定が無ければ
/// None で、座標は従来どおり画面の絶対座標として扱う。
///
/// 窓の探し方と scope 規則は screenshot_window / activate_window
/// と同じ: 窓モードでは共有窓だけ、矩形/モニタモードでは共有
/// 矩形と交差する窓だけが対象にでき、最小化された窓はエラーに
/// する。原点は列挙時点の矩形ではなく実行時点の現在位置
/// (window_rect で引き直す) から取るので、対象の窓が動いても
/// 相対座標は古くならない
pub fn pointer_origin(
    shared: &Shared,
    scope: &str,
    args: &serde_json::Value,
) -> Result<Option<(i32, i32)>, String> {
    Ok(pointer_target(shared, scope, args)?.map(|(_, origin)| origin))
}

/// pointer_origin と同じ解決で、対象窓の hwnd も返す
/// (callout の追従先 anchor に使う)
pub fn pointer_target(
    shared: &Shared,
    scope: &str,
    args: &serde_json::Value,
) -> Result<Option<(i64, (i32, i32))>, String> {
    let hwnd_arg = args.get("hwnd").and_then(|v| v.as_i64());
    let title_arg = args.get("title_contains").and_then(|v| v.as_str());
    if hwnd_arg.is_none() && title_arg.is_none() {
        return Ok(None);
    }
    let wins = win32::list_windows();
    let target = if let Some(hwnd) = hwnd_arg {
        wins.iter().find(|w| w.hwnd == hwnd)
    } else {
        wins.iter().find(|w| w.title.contains(title_arg.unwrap()))
    };
    // 存在オラクルを潰す (M-1): 「見つからない」と「範囲外」
    // を同じ文面にし、非共有窓のタイトルも出さない
    let Some(target) = target else {
        return Err(format!("scope={}: window not found or outside scope", scope));
    };
    if scope == "window" && Some(target.hwnd) != *shared.shared_hwnd.lock().unwrap() {
        return Err("scope=window: window not found or outside scope".into());
    }
    if scope == "region" || scope == "monitor" {
        let Some(region) = shared.fixed_scope_rect() else {
            return Err(format!("scope={}: no {} selected", scope, scope));
        };
        // 最小化窓の現在の矩形は画面外ダミーなので、交差判定は
        // 復元後の矩形で行う (activate_window と同じ)
        let check_rect = if target.minimized {
            win32::window_normal_rect(target.hwnd).unwrap_or(target.rect)
        } else {
            target.rect
        };
        if check_rect.intersect(&region).is_none() {
            return Err(format!(
                "scope={}: window not found or outside scope",
                scope
            ));
        }
    }
    if target.minimized {
        return Err("window is minimized - restore it before operating".into());
    }
    match win32::window_rect(target.hwnd) {
        Some(r) => Ok(Some((target.hwnd, (r.left, r.top)))),
        None => Err("window is gone".into()),
    }
}

/// mouse_up の例外経路 (共有ゲートより前) 専用の窓解決。scope
/// 規則は適用せず、対象窓の現在位置だけを返す。窓指定が無い、
/// または窓が見つからない・消えている場合は None
pub fn pointer_origin_unchecked(args: &serde_json::Value) -> Option<(i32, i32)> {
    let hwnd_arg = args.get("hwnd").and_then(|v| v.as_i64());
    let title_arg = args.get("title_contains").and_then(|v| v.as_str());
    if hwnd_arg.is_none() && title_arg.is_none() {
        return None;
    }
    let wins = win32::list_windows();
    let target = if let Some(hwnd) = hwnd_arg {
        wins.iter().find(|w| w.hwnd == hwnd)
    } else {
        wins.iter().find(|w| w.title.contains(title_arg.unwrap()))
    }?;
    win32::window_rect(target.hwnd).map(|r| (r.left, r.top))
}

/// 原点があれば窓内座標として絶対座標へ直し、無ければ
/// (絶対座標指定なら) そのまま返す
pub fn resolve_point(origin: Option<(i32, i32)>, x: i32, y: i32) -> (i32, i32) {
    match origin {
        Some((ox, oy)) => pointer_lib::to_absolute(ox, oy, x, y),
        None => (x, y),
    }
}
