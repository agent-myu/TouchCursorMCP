//! 吹き出し・ピン系ツール (callout / get_pins)。

use base64::{engine::general_purpose::STANDARD, Engine};
use super::{arg_i, check_point_scope, err_logged, pointer_target, tool_text};
use crate::state::{log_line, request_callout, request_pin_clear, CalloutRequest, Shared};
use crate::uia::bridge::{scope_region, uia_gate, uia_target_window};
use touchcursor_mcp::uia;
use crate::uia::client as uia_client;

pub(super) fn tool_callout(shared: &Shared, scope: &str, name: &str, args: &serde_json::Value) -> serde_json::Value {
    // F9: 画面上に指差し吹き出しを出す。入力注入は
    // しないので閲覧のみでも使える。1人1個・複数人同時可、
    // 自動消滅、キャプチャには映らない
    let (mut x, mut y, mut ew, mut eh) = (arg_i(args,"x"), arg_i(args,"y"), None, None);
    let mut anchor_hwnd: Option<i64> = None;
    if let Some(elem) = args.get("element_name").and_then(|v| v.as_str()) {
        if let Err(e) = uia_gate(shared, &scope) { return err_logged(name, e); }
        let target = match uia_target_window(shared, &scope, args) { Ok(w)=>w, Err(e)=>return err_logged(name,e) };
        let filter = uia::DetailFilter { name_contains: Some(elem.to_string()), control_type: args.get("control_type").and_then(|v|v.as_str()).map(|s|s.to_string()) };
        let out = uia_client::walk_window(target.hwnd, &filter, uia::WalkCaps::from_args(None,None), scope_region(shared,&scope));
        let exact: Vec<_> = out.rows.into_iter().filter(|r| r.name==elem).collect();
        if exact.len()!=1 { return err_logged(name, format!("element \"{}\" matched {} (need exactly 1)", elem, exact.len())); }
        let r=exact[0].rect; x=Some(r.left); y=Some(r.top); ew=Some(r.width()); eh=Some(r.height());
        anchor_hwnd = Some(target.hwnd);
    } else if args.get("hwnd").is_some() || args.get("title_contains").is_some() {
        // 窓指定あり: x / y は窓左上基準の相対座標として
        // 絶対座標へ変換し、その窓へ追従させる
        match pointer_target(shared, &scope, args) {
            Ok(Some((hwnd, (ox, oy)))) => {
                anchor_hwnd = Some(hwnd);
                x = x.map(|v| v.saturating_add(ox));
                y = y.map(|v| v.saturating_add(oy));
            }
            Ok(None) => {}
            Err(e) => return err_logged(name, e),
        }
    } else if scope == "window" {
        // 窓指定なし＋窓共有: 座標は絶対のまま後方互換を
        // 保ちつつ、共有窓への追従だけ自動で付ける
        anchor_hwnd = *shared.shared_hwnd.lock().unwrap();
    }
    let (Some(x), Some(y)) = (x, y) else {
        return err_logged(name, "x and y (or element_name) are required".into());
    };
    let Some(text) = args.get("text").and_then(|v| v.as_str()) else {
        return err_logged(name, "text is required".into());
    };
    if text.trim().is_empty() {
        return err_logged(name, "text must not be empty".into());
    }
    if text.chars().count() > 120 {
        return err_logged(name, "text must be at most 120 characters".into());
    }
    if let Err(e) = check_point_scope(shared, x, y) {
        return err_logged(name, e);
    }
    let w = arg_i(args,"w").or(ew).unwrap_or(0).clamp(0, 4000);
    let h = arg_i(args,"h").or(eh).unwrap_or(0).clamp(0, 4000);
    let duration_ms = match arg_i(args,"duration_ms") {
        Some(0) | None => 0, // 既定は無期限 (× / 次の callout / 共有停止まで)
        Some(v) => v.clamp(500, 30000) as u32,
    };
    request_callout(CalloutRequest { x, y, w, h, text: text.to_string(), duration_ms, label: crate::state::caller_label(), anchor_hwnd });
    log_line(&format!("callout: ({}, {}) {} chars", x, y, text.chars().count()));
    tool_text(serde_json::json!({"detail": "shown", "duration_ms": duration_ms}).to_string())
}

pub(super) fn tool_get_pins(shared: &Shared, _scope: &str, name: &str, args: &serde_json::Value) -> serde_json::Value {
    // 逆コールアウト: 持ち主がピン留めした点/矩形を返す。
    // 閲覧のみで操作許可は不要 (共有中であることは共通門番)
    let want_id = match args.get("id") {
        None | Some(serde_json::Value::Null) => None,
        Some(v) => match v.as_u64().and_then(|n| u32::try_from(n).ok()) {
            Some(id) => Some(id),
            None => return err_logged(name, format!("no pin with id {}", v)),
        },
    };
    let include_images = args.get("include_images").and_then(|v| v.as_bool()).unwrap_or(true);
    let clear = args.get("clear").and_then(|v| v.as_bool()).unwrap_or(false);
    let pins: Vec<_> = shared.pins.lock().unwrap().iter()
        .filter(|pin| want_id.is_none() || want_id == Some(pin.id))
        .cloned().collect();
    if let Some(id) = want_id {
        if pins.is_empty() {
            return err_logged(name, format!("no pin with id {}", id));
        }
    }
    if clear {
        shared.clear_pins_data();
        request_pin_clear();
    }
    log_line(&format!("get_pins: {} pin(s){}", pins.len(), if clear { " (cleared)" } else { "" }));
    let meta: Vec<serde_json::Value> = pins.iter().map(|pin| {
        let mut m = serde_json::json!({
            "id": pin.id, "x": pin.x, "y": pin.y, "w": pin.w, "h": pin.h,
            "age_sec": pin.pinned_at.elapsed().as_secs(),
            "crop_rect": {"left": pin.crop_rect.left, "top": pin.crop_rect.top,
                          "right": pin.crop_rect.right, "bottom": pin.crop_rect.bottom},
        });
        // 窓共有のピンは相対座標も併記する。そのまま
        // click {hwnd, x: rel_x, y: rel_y} に繋げられる
        if let Some(hwnd) = pin.anchor_hwnd {
            m["hwnd"] = serde_json::json!(hwnd);
            m["rel_x"] = serde_json::json!(pin.rel_x);
            m["rel_y"] = serde_json::json!(pin.rel_y);
        }
        m
    }).collect();
    let mut content = vec![serde_json::json!({
        "type": "text",
        "text": serde_json::json!({"pins": meta}).to_string(),
    })];
    if include_images {
        // 画像は pins と同じ順序で続く
        for pin in &pins {
            content.push(serde_json::json!({
                "type": "image", "data": STANDARD.encode(&pin.image_png),
                "mimeType": "image/png",
            }));
        }
    }
    serde_json::json!({"content": content, "isError": false})
}
