//! MCP ツールの実装 (call_tool / tools_list) と、その補助関数。
//! ツール本体はカテゴリ別モジュールに分け、ここは薄い
//! ディスパッチャと共通ヘルパーだけを持つ。

mod ask_tools;
mod capture;
mod keyboard;
mod misc;
mod overlay_tools;
mod pointer;
mod shell_tools;
mod uia_tools;

use base64::{engine::general_purpose::STANDARD, Engine};
use touchcursor_mcp::pointer as pointer_lib;

use crate::state::{log_line, request_frame_flash, Shared, FLASH_REFUSAL};
use crate::win32;

pub use capture::encode_capture;
pub use pointer::{pointer_origin_unchecked, pointer_target};

pub fn tool_error(msg: String) -> serde_json::Value {
    serde_json::json!({
        "content": [{"type": "text", "text": msg}],
        "isError": true
    })
}

/// ログに残してからツールエラーを返す (call_tool の失敗経路用)
pub fn err_logged(tool: &str, msg: String) -> serde_json::Value {
    log_line(&format!("{} -> error: {}", tool, msg));
    // 拒否・ブロックを持ち主に知らせる 2 回点滅 (F1)。
    // 共有していないときは picker 側で何もしない
    request_frame_flash(FLASH_REFUSAL);
    tool_error(msg)
}

pub fn tool_text(text: String) -> serde_json::Value {
    serde_json::json!({
        "content": [{"type": "text", "text": text}],
        "isError": false
    })
}

pub fn tool_image(bytes: Vec<u8>, mime: &str, meta: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "content": [
            {"type": "image", "data": STANDARD.encode(&bytes), "mimeType": mime},
            {"type": "text", "text": meta.to_string()}
        ],
        "isError": false
    })
}

/// list_windows / wait_for 共通の scope フィルタ。
/// 矩形/モニタモードは「面積の委譲」: 共有矩形と交差する
/// 窓だけを返す。矩形と無関係な窓の題名は渡さない
/// (窓モードのプライバシー方針は維持)。窓モードでは共有窓
/// だけを返す。他の窓の題名は持ち主のプライバシーなので、
/// 共有していない窓は操作側に渡さない
pub fn scope_filtered_windows(shared: &Shared, scope: &str) -> Vec<win32::WindowInfo> {
    let mut wins = win32::list_windows();
    if scope == "region" || scope == "monitor" {
        match shared.fixed_scope_rect() {
            Some(region) => wins.retain(|w| w.rect.intersect(&region).is_some()),
            None => wins.clear(),
        }
    } else if scope == "window" {
        let hwnd = *shared.shared_hwnd.lock().unwrap();
        wins.retain(|w| Some(w.hwnd) == hwnd);
    }
    wins
}

pub fn check_point_scope(shared: &Shared, x: i32, y: i32) -> Result<(), String> {
    let scope = shared.scope.lock().unwrap().clone();
    match scope.as_str() {
        "window" => match shared.shared_rect() {
            Some(r) if r.contains(x, y) => Ok(()),
            Some(_) => Err("scope=window: point is outside the shared window".into()),
            None => Err("scope=window: the shared window is gone".into()),
        },
        "region" | "monitor" => match shared.fixed_scope_rect() {
            Some(r) if r.contains(x, y) => Ok(()),
            Some(_) => Err(format!("scope={}: point is outside the shared {}", scope, scope)),
            None => Err(format!("scope={}: no {} selected", scope, scope)),
        },
        _ => Ok(()),
    }
}

/// ポインタ入力 (click / mouse_move / scroll / mouse_down /
/// mouse_up / drag) の点チェック。scope 内であることに加え、
/// 点の最前面の受け手が TouchCursorMCP 自身の窓でないことを
/// 全 scope 共通で確認する (F14)。画面全体共有でも設定窓や
/// 承認ダイアログをリモート操作できると、持ち主が許可を握る
/// 前提が崩れるため。callout のような入力を伴わない表示は
/// check_point_scope のみでよい。
///
/// F15: 持ち主が「設定画面のエージェント操作を許す」を
/// オンにしている間は、設定窓・色設定ダイアログ・範囲選択
/// オーバーレイ上の点だけ自窓ガードを解除し、共有範囲
/// チェックも免除する (共有範囲の変更自体を任せるため)。
/// 承認ダイアログ等の他の自窓はオン中も拒否する。共有
/// ゲート (共有停止中は入力ツール全体を拒否) は変えない
pub fn check_point_input_target(shared: &Shared, x: i32, y: i32) -> Result<(), String> {
    use touchcursor_mcp::selfguard::PointTarget;
    let allow = *shared.allow_settings_operation.lock().unwrap();
    match win32::point_target(x, y, &shared.allowed_own_hwnds(), allow) {
        PointTarget::OwnAllowed => Ok(()),
        PointTarget::OwnBlocked => {
            let scope = shared.scope.lock().unwrap().clone();
            Err(format!(
                "scope={}: point is on the TouchCursorMCP window itself; remote input cannot operate the owner's control window",
                scope
            ))
        }
        PointTarget::Other => check_point_scope(shared, x, y),
    }
}

/// 全ツール応答に structuredContent {sharing, scope_kind,
/// scope_epoch} を付ける入口。scope_epoch は共有開始・停止・共有中の範囲変更で
/// +1 される世代番号で、操作側が範囲の切り替わりを検知する
/// ためのもの (batch の op は内側を直接通るので二重に付かない)
pub fn call_tool(
    shared: &Shared,
    caller: &crate::server::Caller,
    name: &str,
    args: &serde_json::Value,
) -> serde_json::Value {
    let mut result = match name {
        "exec" => shell_tools::tool_exec(shared, caller, name, args),
        "exec_result" => shell_tools::tool_exec_result(shared, caller, name, args),
        "exec_cancel" => shell_tools::tool_exec_cancel(shared, caller, name, args),
        "ask_result" => ask_tools::tool_ask_result(shared, caller, name, args),
        _ => call_tool_inner(shared, caller, name, args),
    };
    if let Some(obj) = result.as_object_mut() {
        obj.insert(
            "structuredContent".to_string(),
            serde_json::json!({
                "sharing": shared.sharing.load(std::sync::atomic::Ordering::SeqCst),
                "scope_kind": shared.scope.lock().unwrap().clone(),
                "scope_epoch": shared.scope_epoch.load(std::sync::atomic::Ordering::SeqCst),
            }),
        );
    }
    result
}

/// i32 に収まらない整数は「指定なし」として扱う (as i32 の
/// 切り捨てで、巨大な座標が別の座標へ化けるのを防ぐ)
pub(super) fn arg_i(args: &serde_json::Value, key: &str) -> Option<i32> {
    args.get(key)
        .and_then(|v| v.as_i64())
        .and_then(|v| i32::try_from(v).ok())
}

pub(super) fn call_tool_inner(shared: &Shared, caller: &crate::server::Caller, name: &str, args: &serde_json::Value) -> serde_json::Value {
// mouse_up は例外扱い: TouchCursorMCPが mouse_down で押したままの
// ボタンは、共有が止まっていても・共有範囲の外でも必ず離せる。
// 離す操作は安全側であり、弾くとボタンが押されたまま残る
// 実害があるため、共有ゲートと scope チェックの前に処理する
// (v0.4.1)
if name == "mouse_up" {
    let button = args.get("button").and_then(|v| v.as_str()).unwrap_or("left");
    if shared.pressed_buttons.lock().unwrap().contains(button) {
        let (Some(x), Some(y)) = (arg_i(args,"x"), arg_i(args,"y")) else {
            return err_logged(name, "x and y are required".into());
        };
        // 窓指定があれば窓内座標として解決する。ただし離す
        // 操作は何があっても通すのがこの例外経路の役目なので、
        // 窓が見つからない・消えているときは解決を諦め、渡
        // された座標を絶対座標としてそのまま使う (解決の
        // 失敗でボタンが離せなくなることは決してしない)
        let (x, y) = match pointer_origin_unchecked(args) {
            Some((ox, oy)) => pointer_lib::to_absolute(ox, oy, x, y),
            None => (x, y),
        };
        // 離せたときだけ押下記録を消す。失敗したら記録を残し、
        // 次の mouse_up でもこの例外経路で再試行できるように。
        // 共有中かつ範囲内のときだけ指定座標へ動かして離し、
        // 共有停止後・範囲外では現在位置で離すだけにする
        // (M-3: 例外経路を範囲外へのカーソル移動に使わせない)
        let in_scope = shared.sharing.load(std::sync::atomic::Ordering::SeqCst)
            && check_point_input_target(shared, x, y).is_ok();
        let result = if in_scope {
            win32::mouse_up(x, y, button)
        } else {
            win32::mouse_up_in_place(button)
        };
        return match result {
            Ok(()) => {
                shared.take_pressed(button);
                if in_scope {
                    log_line(&format!("mouse_up: ({}, {}) {}", x, y, button));
                } else {
                    log_line(&format!("mouse_up: (in place) {}", button));
                }
                tool_text("released".into())
            }
            Err(e) => err_logged(name, e),
        };
    }
}
    if !shared.sharing.load(std::sync::atomic::Ordering::SeqCst) {
        return err_logged(name, "not sharing: start sharing from the TouchCursorMCP window first".into());
    }
    let scope = shared.scope.lock().unwrap().clone();
    match name {
        "screenshot" => capture::tool_screenshot(shared, &scope, name, args),
        "list_windows" => capture::tool_list_windows(shared, &scope, name, args),
        "wait_for" => capture::tool_wait_for(shared, &scope, name, args),
        "screenshot_window" => capture::tool_screenshot_window(shared, &scope, name, args),
        "click" => pointer::tool_click(shared, &scope, name, args),
        "mouse_move" => pointer::tool_mouse_move(shared, &scope, name, args),
        "scroll" => pointer::tool_scroll(shared, &scope, name, args),
        "mouse_down" => pointer::tool_mouse_down(shared, &scope, name, args),
        "mouse_up" => pointer::tool_mouse_up(shared, &scope, name, args),
        "drag" => pointer::tool_drag(shared, &scope, name, args),
        "activate_window" => pointer::tool_activate_window(shared, &scope, name, args),
        "type_text" => keyboard::tool_type_text(shared, &scope, name, args),
        "ime_status" => keyboard::tool_ime_status(shared, &scope, name, args),
        "key" => keyboard::tool_key(shared, &scope, name, args),
        "ui_list" => uia_tools::tool_ui_list(shared, &scope, name, args),
        "ui_detail" => uia_tools::tool_ui_detail(shared, &scope, name, args),
        "ui_invoke" => uia_tools::tool_ui_invoke(shared, &scope, name, args),
        "ui_text" => uia_tools::tool_ui_text(shared, &scope, name, args),
        "callout" => overlay_tools::tool_callout(shared, &scope, name, args),
        "get_pins" => overlay_tools::tool_get_pins(shared, &scope, name, args),
        "ask" => ask_tools::tool_ask(shared, caller, &scope, name, args),
        "clipboard_read" => misc::tool_clipboard_read(shared, &scope, name, args),
        "clipboard_write" => misc::tool_clipboard_write(shared, &scope, name, args),
        "batch" => misc::tool_batch(shared, caller, &scope, name, args),
        _ => err_logged(name, format!("unknown tool: {}", name)),
    }
}

pub fn tools_list(shared: &Shared, caller: &crate::server::Caller) -> serde_json::Value {
    let s = |props: serde_json::Value, req: serde_json::Value| {
        serde_json::json!({"type": "object", "properties": props, "required": req})
    };
    let mut val = serde_json::json!({
        "tools": [
            {"name": "screenshot", "description": "Capture the whole screen (scaled). Returns an image. Optional {x, y, w, h} captures only that sub-rectangle, relative to the top-left of the captured area (the sharing scope), clipped to it; the metadata reports the absolute left/top and size actually captured.",
             "inputSchema": s(serde_json::json!({"max_width": {"type": "integer"}, "format": {"type": "string", "enum": ["jpeg", "png"]}, "x": {"type": "integer"}, "y": {"type": "integer"}, "w": {"type": "integer"}, "h": {"type": "integer"}}), serde_json::json!([]))},
            {"name": "list_windows", "description": "List visible top-level windows with titles and rectangles.",
             "inputSchema": s(serde_json::json!({}), serde_json::json!([]))},
            {"name": "wait_for", "description": "Wait until a window whose title contains title_contains appears (state \"present\", the default) or disappears (state \"gone\") within the sharing scope, polling server-side every 200 ms instead of repeated screenshot/list round trips. timeout_ms defaults to 5000 and is capped at 15000; 0 checks once. Aborts immediately if the owner stops sharing. On success returns {satisfied, state, waited_ms, window} (window is null for \"gone\"); on timeout it is an error. Only windows visible to list_windows in the current scope count.",
             "inputSchema": s(serde_json::json!({"title_contains": {"type": "string"}, "state": {"type": "string", "enum": ["present", "gone"]}, "timeout_ms": {"type": "integer"}}), serde_json::json!(["title_contains"]))},
            {"name": "screenshot_window", "description": "Capture one window by hwnd or title_contains. Returns an image. Optional {x, y, w, h} captures only that sub-rectangle, relative to the window's top-left, clipped to the capturable area; the metadata reports the absolute left/top and size actually captured.",
             "inputSchema": s(serde_json::json!({"hwnd": {"type": "integer"}, "title_contains": {"type": "string"}, "max_width": {"type": "integer"}, "format": {"type": "string", "enum": ["jpeg", "png"]}, "x": {"type": "integer"}, "y": {"type": "integer"}, "w": {"type": "integer"}, "h": {"type": "integer"}}), serde_json::json!([]))},
            {"name": "click", "description": "Click at screen coordinates. Optional hwnd or title_contains targets a window instead: x/y are then relative to that window's top-left, resolved from the window's current position at execution time, so a moved window does not make coordinates stale. Scope rules for the target window match screenshot_window.",
             "inputSchema": s(serde_json::json!({"x": {"type": "integer"}, "y": {"type": "integer"}, "button": {"type": "string", "enum": ["left", "right", "middle"]}, "double": {"type": "boolean"}, "hwnd": {"type": "integer"}, "title_contains": {"type": "string"}}), serde_json::json!(["x", "y"]))},
            {"name": "mouse_move", "description": "Move the cursor to screen coordinates. Optional hwnd or title_contains targets a window: x/y are then relative to that window's top-left, resolved at execution time.",
             "inputSchema": s(serde_json::json!({"x": {"type": "integer"}, "y": {"type": "integer"}, "hwnd": {"type": "integer"}, "title_contains": {"type": "string"}}), serde_json::json!(["x", "y"]))},
            {"name": "mouse_down", "description": "Press and hold a mouse button at screen coordinates (release with mouse_up). Optional hwnd or title_contains targets a window: x/y are then relative to that window's top-left, resolved at execution time.",
             "inputSchema": s(serde_json::json!({"x": {"type": "integer"}, "y": {"type": "integer"}, "button": {"type": "string", "enum": ["left", "right", "middle"]}, "hwnd": {"type": "integer"}, "title_contains": {"type": "string"}}), serde_json::json!(["x", "y"]))},
            {"name": "mouse_up", "description": "Release a mouse button held down by mouse_down, at screen coordinates. A button held by mouse_down can always be released, even outside the sharing scope or after sharing stops; in that case it is released at the current cursor position without moving the cursor (the coordinates are only honored while sharing and inside the scope). Stopping sharing also releases any held buttons automatically. Optional hwnd or title_contains targets a window: x/y are then relative to that window's top-left, resolved at execution time; if that window can no longer be found, the coordinates are used as absolute screen coordinates so the release is never blocked.",
             "inputSchema": s(serde_json::json!({"x": {"type": "integer"}, "y": {"type": "integer"}, "button": {"type": "string", "enum": ["left", "right", "middle"]}, "hwnd": {"type": "integer"}, "title_contains": {"type": "string"}}), serde_json::json!(["x", "y"]))},
            {"name": "drag", "description": "Drag from one point to another (press, move in steps, release). For moving windows, selecting text, drag & drop. Optional hwnd or title_contains targets a window: both endpoints are then relative to that window's top-left, resolved at execution time.",
             "inputSchema": s(serde_json::json!({"from_x": {"type": "integer"}, "from_y": {"type": "integer"}, "to_x": {"type": "integer"}, "to_y": {"type": "integer"}, "button": {"type": "string", "enum": ["left", "right", "middle"]}, "hwnd": {"type": "integer"}, "title_contains": {"type": "string"}}), serde_json::json!(["from_x", "from_y", "to_x", "to_y"]))},
            {"name": "activate_window", "description": "Bring a window to the front by hwnd or title_contains (restores it first if minimized). Subject to the sharing scope.",
             "inputSchema": s(serde_json::json!({"hwnd": {"type": "integer"}, "title_contains": {"type": "string"}}), serde_json::json!([]))},
            {"name": "scroll", "description": "Scroll the wheel at screen coordinates (notches, negative = down). Optional hwnd or title_contains targets a window: x/y are then relative to that window's top-left, resolved at execution time.",
             "inputSchema": s(serde_json::json!({"x": {"type": "integer"}, "y": {"type": "integer"}, "notches": {"type": "integer"}, "hwnd": {"type": "integer"}, "title_contains": {"type": "string"}}), serde_json::json!(["x", "y"]))},
            {"name": "type_text", "description": "Type a Unicode string into the foreground window. Optional hwnd or title_contains targets a window instead: it must lie inside the sharing scope (same rules as activate_window), is brought to the front first, and typing only proceeds once it actually is the foreground window. Without a window target, the current foreground window must already be inside the sharing scope (except in screen scope); otherwise the call fails without typing. While typing, the target window's IME is closed (and restored afterwards), so the text lands exactly as given instead of being caught by IME conversion. At most 4000 characters per call; if the owner stops sharing mid-typing, typing aborts immediately. The action log normally records the typed text (first 100 characters plus the total length); pass \"secure\": true for secrets such as passwords or one-time codes - the log then records only \"(secure, N chars)\" and never the content.",
             "inputSchema": s(serde_json::json!({"text": {"type": "string"}, "secure": {"type": "boolean"}, "hwnd": {"type": "integer"}, "title_contains": {"type": "string"}}), serde_json::json!(["text"]))},
            {"name": "key", "description": "Press a key or combo like \"ctrl+l\" or \"enter\" in the foreground window. Optional hwnd or title_contains targets a window instead, with the same scope and bring-to-front rules as type_text. Without a window target, the current foreground window must already be inside the sharing scope (except in screen scope). OS escape shortcuts (win+..., alt+tab, alt+esc, ctrl+esc) are refused unless the whole screen is shared.",
             "inputSchema": s(serde_json::json!({"keys": {"type": "string"}, "hwnd": {"type": "integer"}, "title_contains": {"type": "string"}}), serde_json::json!(["keys"]))},
            {"name": "ime_status", "description": "Read the foreground window's IME state: open/closed and the conversion mode (hiragana / katakana / alphanumeric), decoded from the raw IME_CMODE flags. Read-only; never changes the IME state. Returns mode \"unavailable\" with a note when the state cannot be read (e.g. the foreground window has no IME window).",
             "inputSchema": s(serde_json::json!({}), serde_json::json!([]))},
            {"name": "ui_list", "description": "List the windows UI Automation can see within the sharing scope (hwnd, title, process id, bounding rect, whether UIA answered, rough element count). Read-only. In region / monitor scope only windows overlapping the shared scope are listed; minimized windows are listed there only when the owner has enabled bringing minimized windows to the front (their rectangle is the off-screen dummy). Requires the owner to have enabled UI Automation in the bridge window.",
             "inputSchema": s(serde_json::json!({}), serde_json::json!([]))},
            {"name": "ui_detail", "description": "Read the UI Automation element tree of one window (hwnd or title_contains; in window scope the shared window is the default and the only target). Returns compact rows (name, control type, absolute bounding rect, is_enabled, is_offscreen, depth), optionally filtered by name_contains / control_type, capped by max_depth / max_items and a time budget; \"truncated\": true means the walk was cut. In region scope the target window must overlap the shared region, and only elements whose bounding-rect center lies inside the region are returned. Read-only: elements are a map - act on the returned rects with the normal input tools. Requires UI Automation enabled by the owner.",
             "inputSchema": s(serde_json::json!({"hwnd": {"type": "integer"}, "title_contains": {"type": "string"}, "name_contains": {"type": "string"}, "control_type": {"type": "string"}, "max_depth": {"type": "integer"}, "max_items": {"type": "integer"}}), serde_json::json!([]))},
            {"name": "ui_invoke", "description": "Act on ONE UI Automation element via its pattern - NOT via pixel input. The element is re-resolved at execution time within one window (hwnd or title_contains; in window scope the shared window is the default and the only target), matched by name (exact match unless name_contains is true) plus optional control_type; the call fails if zero or several elements match. Actions: invoke (Invoke pattern), toggle (Toggle), expand / collapse (ExpandCollapse), select (SelectionItem), set_value (Value; requires \"value\"), move (Transform; requires \"x\" and \"y\" as absolute screen coordinates, optional \"width\" / \"height\" keep the current size when omitted - use it on the window element itself to move a window), restore (Window pattern; un-minimizes the window element itself). This bypasses the pixel path entirely: it can act on covered or off-screen elements. In region scope the target window must overlap the shared region, and only elements whose bounding-rect center lies inside the region can match; in region / monitor scope a move destination is refused unless the moved element's center stays inside the shared scope. In region / monitor scope a minimized window is not a target for reading or operation - except that restore may be used on it when the owner has enabled bringing minimized windows to the front; after a restore the normal scope rules apply to its real rectangle. Requires BOTH UI Automation and UIA operation to be enabled by the owner in the bridge window.",
             "inputSchema": s(serde_json::json!({"hwnd": {"type": "integer"}, "title_contains": {"type": "string"}, "name": {"type": "string"}, "name_contains": {"type": "boolean"}, "control_type": {"type": "string"}, "action": {"type": "string", "enum": ["invoke", "toggle", "expand", "collapse", "select", "set_value", "move", "restore"]}, "value": {"type": "string"}, "x": {"type": "integer"}, "y": {"type": "integer"}, "width": {"type": "integer"}, "height": {"type": "integer"}}), serde_json::json!(["name", "action"]))},
            {"name": "ui_text", "description": "Read the text content of ONE UI Automation element (Text pattern DocumentRange, falling back to Value pattern for single-line fields). Element is resolved like ui_invoke (name exact unless name_contains, optional control_type, within one window); zero or several matches fail. Password fields are always refused. max_chars defaults to 20000, capped at 100000; truncated flag set when cut. Content is never written to the action log (only the character count). Requires UI Automation read enabled by the owner; operation permission is NOT required.",
             "inputSchema": s(serde_json::json!({"hwnd": {"type": "integer"}, "title_contains": {"type": "string"}, "name": {"type": "string"}, "name_contains": {"type": "boolean"}, "control_type": {"type": "string"}, "max_chars": {"type": "integer"}}), serde_json::json!(["name"]))},
                        {"name": "callout", "description": "Show a pointing callout (tooltip) on the owner's screen at x/y, optionally highlighting a w/h rectangle, with a short text (max 120 chars). It never injects input and never takes focus. duration_ms defaults to 0 (stays until closed by the user, replaced, or sharing stops); a positive value auto-expires it after 500-30000 ms. The highlight frame is click-through, but the bubble itself can be closed with its x button and dragged to move it. It replaces the caller's previous callout and is excluded from screenshots. Use it to guide the human to something they should look at or press themselves. Point must be inside the sharing scope. With hwnd/title_contains (and no element_name), x/y are relative to that window's top-left, like click. The callout follows its anchor window (the element/window target, or the shared window in window scope) when it moves, hides while it is minimized, and disappears when it closes; a bubble the owner dragged stays put (only the frame follows).",
             "inputSchema": s(serde_json::json!({"x": {"type": "integer"}, "y": {"type": "integer"}, "w": {"type": "integer"}, "h": {"type": "integer"}, "text": {"type": "string"}, "duration_ms": {"type": "integer"}, "element_name": {"type": "string"}, "hwnd": {"type": "integer"}, "title_contains": {"type": "string"}, "control_type": {"type": "string"}}), serde_json::json!(["text"]))},
            {"name": "get_pins", "description": "Fetch pins the owner placed on their screen (reverse callout): while sharing, the owner can pin a point (click) or rectangle (drag) inside the sharing scope, and each pin keeps a cropped screenshot from when it was placed. Returns {\"pins\": [{id, x, y, w, h, age_sec, crop_rect}]} as text (w/h are 0 for a point pin; coordinates are absolute screen pixels), followed by one PNG image per pin in the same order unless include_images is false. Optional id fetches just that pin; clear=true removes all pins after fetching. Read-only; no operation permission needed. In window scope each pin also carries hwnd/rel_x/rel_y (position relative to the shared window's top-left, ready for click {hwnd, x: rel_x, y: rel_y}) and the pin follows the window when it moves. Pins are cleared when sharing stops (they remain across live scope changes while sharing continues), and the owner can click a pin badge to remove it.",
             "inputSchema": s(serde_json::json!({"id": {"type": "integer"}, "include_images": {"type": "boolean"}, "clear": {"type": "boolean"}}), serde_json::json!([]))},
{"name": "clipboard_read", "description": "Read the clipboard text (up to 100000 characters, truncated flag set when cut). Returns {text, truncated}; text is null when the clipboard holds no text. The content is never written to the action log (only the character count). Requires the owner to have enabled clipboard reading in the TouchCursorMCP window (Sharing tab); disabled by default.",
             "inputSchema": s(serde_json::json!({}), serde_json::json!([]))},
            {"name": "clipboard_write", "description": "Write text to the clipboard (up to 100000 characters) so it can be pasted with key ctrl+v - much faster and more reliable than type_text for long text. Pass \"secure\": true for secrets: the content is then excluded from clipboard history, cloud sync and monitoring, and the action log records only the character count. Requires the owner to have enabled clipboard writing in the TouchCursorMCP window (Sharing tab); disabled by default.",
             "inputSchema": s(serde_json::json!({"text": {"type": "string"}, "secure": {"type": "boolean"}}), serde_json::json!(["text"]))},
            {"name": "batch", "description": "Run several input tools in order as one call: {\"ops\": [{\"tool\": \"click\", \"args\": {...}}, ...]}. Only input tools are allowed (click, mouse_move, scroll, drag, mouse_down, mouse_up, key, type_text, activate_window). Each op goes through the normal dispatch (sharing gate, scope checks, action log). At most 64 ops per call. Stops at the first error; the result lists every op as ok / error / skipped.",
             "inputSchema": s(serde_json::json!({"ops": {"type": "array", "items": {"type": "object", "properties": {"tool": {"type": "string"}, "args": {"type": "object"}}, "required": ["tool"]}}}), serde_json::json!(["ops"]))}
        ]
    });
    // F18: ask は共有中のときだけ tools/list に出し、ask_result は共有停止後も
    // cancelled / answered 結果を取れるよう常に出す
    if let Some(arr) = val.get_mut("tools").and_then(|v| v.as_array_mut()) {
        if shared.sharing.load(std::sync::atomic::Ordering::SeqCst) {
            arr.push(serde_json::json!({
                "name": "ask",
                "description": "Register an asynchronous question or input request for the owner and return immediately with {job_id, status: \"pending\", timeout_ms, expires_at} (available only while sharing). Poll ask_result {job_id} to retrieve the outcome. Optional question (max 1000 chars; omit or leave empty to simply wait for owner input). timeout_ms defaults to 1800000 (30 min), min 1000 (1s), max 14400000 (4 hours). Shows a bottom-right callout and Windows toast notification; the owner clicks to open the reply dialog. Each caller has at most one pending ask (calling again replaces the previous pending ask, marking the old job cancelled). After being declined, further asks from the same caller are rejected for 60 seconds. Stopping sharing cancels any pending ask immediately.",
                "inputSchema": s(serde_json::json!({
                    "question": {"type": "string"},
                    "timeout_ms": {"type": "integer"}
                }), serde_json::json!([]))
            }));
        }
        arr.push(serde_json::json!({
            "name": "ask_result",
            "description": "Fetch the status and owner reply for a previously registered ask by job_id (available even after sharing stops so you can observe cancelled/answered outcomes). While the job is pending, it waits up to wait_ms milliseconds (default 120000 = 120s, clamped to 0..=120000; pass wait_ms: 0 for an immediate check) and returns immediately as soon as the job reaches any terminal state (answered / declined / expired / cancelled). If wait_ms elapses while still pending, it returns normally with status \"pending\"; if the connection drops, the job stays on the server and you can simply call ask_result again. Returns {job_id, status: \"pending\" | \"answered\" | \"declined\" | \"expired\" | \"cancelled\", text, acted_at, waited_ms}. text is present only on \"answered\" (null otherwise); acted_at is an ISO 8601 timestamp with local timezone offset on all terminal states (null while pending). Completed results are retained for 30 minutes (up to 64 jobs) and are scoped to the caller that created them.",
            "inputSchema": s(serde_json::json!({
                "job_id": {"type": "string"},
                "wait_ms": {"type": "integer"}
            }), serde_json::json!(["job_id"]))
        }));
    }
    if let crate::server::Caller::Bearer { shell_user: Some(target), .. } = caller {
            shared.shell_manager.reload_config_if_changed();
            let cfg = shared.shell_manager.get_config();
            if cfg.enabled && touchcursor_mcp::shell::is_valid_shell_target(target.trim()) {
                let is_local = touchcursor_mcp::shell::is_local_target(target);
                let shell_name = if is_local {
                    cfg.local_shell.as_str()
                } else {
                    cfg.find_target(target)
                        .map(|u| u.effective_shell(&cfg.default_shell))
                        .unwrap_or(cfg.default_shell.as_str())
                };
                let desc = touchcursor_mcp::shell::build_exec_tool_description(is_local, shell_name);
                if let Some(arr) = val.get_mut("tools").and_then(|v| v.as_array_mut()) {
                arr.push(serde_json::json!({
                    "name": "exec",
                    "description": desc,
                    "inputSchema": s(serde_json::json!({
                        "command": {"type": "string"}
                    }), serde_json::json!(["command"]))
                }));
                arr.push(serde_json::json!({
                    "name": "exec_result",
                    "description": "Fetch the status and output of a previously started shell job by job_id.",
                    "inputSchema": s(serde_json::json!({"job_id": {"type": "string"}}), serde_json::json!(["job_id"]))
                }));
                arr.push(serde_json::json!({
                    "name": "exec_cancel",
                    "description": "Cancel a running shell job by job_id and terminate its worker process.",
                    "inputSchema": s(serde_json::json!({"job_id": {"type": "string"}}), serde_json::json!(["job_id"]))
                }));
                }
            }
        }
    val
}
