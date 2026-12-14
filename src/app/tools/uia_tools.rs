//! UIA 系ツール (ui_list / ui_detail / ui_invoke / ui_text)。

use super::{arg_i, err_logged, tool_text};
use crate::state::{log_line, Shared, UiaSnapshot};
use crate::uia::bridge::{publish_uia_snapshot, scope_limit_rect, scope_region, uia_acquire_detail, uia_acquire_list, uia_gate, uia_target_window, uia_target_window_for_restore};
use crate::uia::client as uia_client;
use crate::win32;
use touchcursor_mcp::uia;

pub(super) fn tool_ui_list(shared: &Shared, scope: &str, name: &str, _args: &serde_json::Value) -> serde_json::Value {
    // UIA で見える窓の一覧 (読み取り専用)。対象集合は
    // scope で決まる: 窓モードは共有窓だけ (他の窓の題名を
    // 渡さない方針は list_windows と同じ)、モニタモードは
    // 共有モニタ上の窓だけ (中心で判定)、region モードは
    // 共有範囲と交差する窓だけ、画面モードは全部。
    // 取得本体はピッカーの手動取得と共用の uia_acquire_list
    let rows = match uia_acquire_list(shared, &scope) {
        Ok(rows) => rows,
        Err(e) => return err_logged(name, e),
    };
    let answered = rows.iter().filter(|r| r.responded).count();
    log_line(&format!(
        "ui_list: {} window(s), {} answered UI Automation",
        rows.len(),
        answered
    ));
    // ピッカー「UIA」タブの表にも同じ内容を出す
    publish_uia_snapshot(
        shared,
        UiaSnapshot {
            kind: uia::AcquireKind::WindowList,
            source: uia::AcquireSource::Remote,
            title: String::new(),
            time: win32::local_time_hms(),
            list_rows: rows.clone(),
            element_rows: Vec::new(),
            truncated: false,
        },
    );
    let wins_json: Vec<serde_json::Value> = rows
        .iter()
        .map(|r| {
            serde_json::json!({
                "hwnd": r.hwnd, "title": r.title,
                "process_id": win32::window_process_id(r.hwnd),
                "left": r.rect.left, "top": r.rect.top,
                "right": r.rect.right, "bottom": r.rect.bottom,
                "minimized": r.minimized,
                "uia": r.responded, "element_count": r.element_count
            })
        })
        .collect();
    tool_text(serde_json::json!({"windows": wins_json}).to_string())
}

pub(super) fn tool_ui_detail(shared: &Shared, scope: &str, name: &str, args: &serde_json::Value) -> serde_json::Value {
    // 1 窓の要素ツリー (読み取り専用)。要素は「地図」で、
    // 実際の操作は矩形を使った通常の入力ツールで行う
    // (ピクセル経路の scope・遮蔽の意味論を保つため)。
    // 取得本体はピッカーの手動取得と共用の uia_acquire_detail
    let filter = uia::DetailFilter {
        name_contains: args
            .get("name_contains")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        control_type: args
            .get("control_type")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
    };
    let caps = uia::WalkCaps::from_args(
        arg_i(args,"max_depth").map(|v| v as i64),
        arg_i(args,"max_items").map(|v| v as i64),
    );
    let data = match uia_acquire_detail(shared, &scope, args, &filter, caps) {
        Ok(d) => d,
        Err(e) => return err_logged(name, e),
    };
    log_line(&format!(
        "ui_detail: \"{}\" {} element(s){}",
        data.target.title,
        data.rows.len(),
        if data.truncated { " (truncated)" } else { "" }
    ));
    // ピッカー「UIA」タブの表にも同じ内容を出す
    publish_uia_snapshot(
        shared,
        UiaSnapshot {
            kind: uia::AcquireKind::ElementTree,
            source: uia::AcquireSource::Remote,
            title: data.target.title.clone(),
            time: win32::local_time_hms(),
            list_rows: Vec::new(),
            element_rows: data.rows.clone(),
            truncated: data.truncated,
        },
    );
    let elems: Vec<serde_json::Value> = data
        .rows
        .iter()
        .map(|r| {
            serde_json::json!({
                "name": r.name, "control_type": r.control_type,
                "left": r.rect.left, "top": r.rect.top,
                "right": r.rect.right, "bottom": r.rect.bottom,
                "is_enabled": r.is_enabled, "is_offscreen": r.is_offscreen,
                "depth": r.depth
            })
        })
        .collect();
    tool_text(
        serde_json::json!({
            "hwnd": data.target.hwnd, "title": data.target.title,
            "elements": elems, "truncated": data.truncated, "notes": data.notes
        })
        .to_string(),
    )
}

pub(super) fn tool_ui_invoke(shared: &Shared, scope: &str, name: &str, args: &serde_json::Value) -> serde_json::Value {
    // UIA パターンで要素を直接操作する。ピクセル経路を
    // 通らないので、他の窓に隠れた要素や画面外の要素にも
    // 届く。それがこのツールの性質であり、だからこそ
    // 読み取り (uia_enabled) とは別の有効化
    // (uia_invoke_enabled) が両方要る
    if let Err(e) = uia_gate(shared, &scope) {
        return err_logged(name, e);
    }
    if !shared.uia_invoke_enabled.load(std::sync::atomic::Ordering::SeqCst) {
        return err_logged(
            name,
            "UIA operation is disabled: enable \"読取を有効にする\" and \"操作を有効にする\" in the TouchCursorMCP window first".into(),
        );
    }
    let Some(action_str) = args.get("action").and_then(|v| v.as_str()) else {
        return err_logged(name, "action is required".into());
    };
    let Some(action) = uia::InvokeAction::parse(action_str) else {
        return err_logged(
            name,
            format!(
                "unknown action: {} (expected invoke / toggle / expand / collapse / select / set_value / move / restore)",
                action_str
            ),
        );
    };
    let Some(elem_name) = args.get("name").and_then(|v| v.as_str()) else {
        return err_logged(name, "name is required".into());
    };
    let value = args.get("value").and_then(|v| v.as_str());
    if action.needs_value() && value.is_none() {
        return err_logged(name, "value is required for set_value".into());
    }
    // move は行き先 (x, y) が必須で、大きさは任意
    // (省略したら現在の大きさを保つ)。大きさを指定する
    // なら正の値でなければならない (0 以下は矩形として
    // 意味を持たず、行き先判定も壊れるため先に弾く)
    let move_req = if action.needs_point() {
        let (Some(x), Some(y)) = (arg_i(args,"x"), arg_i(args,"y")) else {
            return err_logged(name, "x and y are required for move".into());
        };
        let (width, height) = (arg_i(args,"width"), arg_i(args,"height"));
        if width.map_or(false, |w| w <= 0) || height.map_or(false, |h| h <= 0) {
            return err_logged(name, "width and height for move must be positive".into());
        }
        Some(uia::MoveRequest { x, y, width, height })
    } else {
        None
    };
    // restore だけは最小化中の窓の解決が別規則
    // (範囲 / モニタでも、含める設定があれば通す)
    let target = match if action == uia::InvokeAction::Restore {
        uia_target_window_for_restore(shared, &scope, args)
    } else {
        uia_target_window(shared, &scope, args)
    } {
        Ok(w) => w,
        Err(e) => return err_logged(name, e),
    };
    let query = uia::TargetQuery {
        name: elem_name.to_string(),
        contains: args
            .get("name_contains")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        control_type: args
            .get("control_type")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
    };
    // タイムアウト後の暴走防止 (H-3): ワーカーへ期限と
    // 「共有＋UIA 操作許可がまだ生きているか」の判定を
    // 渡し、走査中と実行直前に確認させる
    let invoke_timeout = std::time::Duration::from_secs(6);
    let still_allowed = {
        let sharing = shared.sharing.clone();
        let invoke_enabled = shared.uia_invoke_enabled.clone();
        std::sync::Arc::new(move || {
            sharing.load(std::sync::atomic::Ordering::SeqCst)
                && invoke_enabled.load(std::sync::atomic::Ordering::SeqCst)
        })
    };
    match uia_client::invoke_on_element(
        uia_client::InvokeRequest {
            hwnd: target.hwnd,
            query: &query,
            action,
            value,
            region: scope_region(shared, &scope),
            move_req,
            dest_limit: scope_limit_rect(shared, &scope),
        },
        uia_client::ExecGuard {
            timeout: invoke_timeout,
            deadline: std::time::Instant::now() + invoke_timeout,
            still_allowed,
        },
    ) {
        Ok(out) => {
            // 入力系ツールと同様、監査ログに 1 行残す
            log_line(&format!(
                "ui_invoke: \"{}\" element \"{}\" ({}) action={}",
                target.title,
                out.element_name,
                out.control_type,
                action.as_str()
            ));
            tool_text(
                serde_json::json!({
                    "hwnd": target.hwnd, "title": target.title,
                    "element": out.element_name,
                    "control_type": out.control_type,
                    "action": action.as_str(), "detail": "done"
                })
                .to_string(),
            )
        }
        Err(e) => err_logged(name, e),
    }
}

pub(super) fn tool_ui_text(shared: &Shared, scope: &str, name: &str, args: &serde_json::Value) -> serde_json::Value {
    // F5: 1 要素の本文を読む (TextPattern、無ければ
    // ValuePattern)。門番は UIA 読取のみ。内容はログに
    // 残さず文字数だけ出す
    if let Err(e) = uia_gate(shared, &scope) {
        return err_logged(name, e);
    }
    let Some(elem_name) = args.get("name").and_then(|v| v.as_str()) else {
        return err_logged(name, "name is required".into());
    };
    let max_chars = arg_i(args,"max_chars").unwrap_or(20_000).clamp(1, 100_000) as i32;
    let target = match uia_target_window(shared, &scope, args) {
        Ok(w) => w,
        Err(e) => return err_logged(name, e),
    };
    let query = uia::TargetQuery {
        name: elem_name.to_string(),
        contains: args
            .get("name_contains")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        control_type: args
            .get("control_type")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
    };
    let timeout = std::time::Duration::from_secs(6);
    let still_allowed = {
        let sharing = shared.sharing.clone();
        std::sync::Arc::new(move || {
            sharing.load(std::sync::atomic::Ordering::SeqCst)
        })
    };
    match uia_client::read_text_on_element(
        uia_client::ReadTextRequest {
            hwnd: target.hwnd,
            query: &query,
            max_chars,
            region: scope_region(shared, &scope),
        },
        uia_client::ExecGuard {
            timeout,
            deadline: std::time::Instant::now() + timeout,
            still_allowed,
        },
    ) {
        Ok(out) => {
            log_line(&format!(
                "ui_text: \"{}\" element \"{}\" ({}) {} chars{}",
                target.title,
                out.element_name,
                out.control_type,
                out.text.chars().count(),
                if out.truncated { " (truncated)" } else { "" }
            ));
            tool_text(
                serde_json::json!({
                    "hwnd": target.hwnd, "title": target.title,
                    "element": out.element_name,
                    "control_type": out.control_type,
                    "text": out.text, "truncated": out.truncated
                })
                .to_string(),
            )
        }
        Err(e) => err_logged(name, e),
    }
}
