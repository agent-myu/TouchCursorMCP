//! MCP ツールの実装 (call_tool / tools_list) と、その補助関数。

use base64::{engine::general_purpose::STANDARD, Engine};
use touchcursor_mcp::batch;
use touchcursor_mcp::capture;
use touchcursor_mcp::ime;
use touchcursor_mcp::logtext;
use touchcursor_mcp::pointer;
use touchcursor_mcp::uia;
use touchcursor_mcp::waitfor;

use crate::state::{log_line, one_line, request_callout, request_frame_flash, request_pin_clear, CalloutRequest, Shared, UiaSnapshot, FLASH_CAPTURE, FLASH_REFUSAL};
use crate::uia_bridge::{publish_uia_snapshot, scope_limit_rect, scope_region, uia_acquire_detail, uia_acquire_list, uia_gate, uia_target_window, uia_target_window_for_restore};
use crate::uia_client;
use crate::win32::{self, Rect};


// ---------- 画像エンコード ----------

pub fn encode_capture(rgb: Vec<u8>, w: i32, h: i32, max_width: Option<i32>, format: &str) -> Result<(Vec<u8>, String, i32, i32), String> {
    let img = image::ImageBuffer::<image::Rgb<u8>, Vec<u8>>::from_raw(w as u32, h as u32, rgb)
        .ok_or("image buffer size mismatch")?;
    let img = match max_width {
        Some(mw) if mw > 0 && w > mw => {
            let nh = ((h as f64 * mw as f64 / w as f64).round() as u32).max(1);
            image::imageops::resize(&img, mw as u32, nh, image::imageops::FilterType::Triangle)
        }
        _ => img,
    };
    let (ow, oh) = (img.width() as i32, img.height() as i32);
    let mut out: Vec<u8> = Vec::new();
    if format == "png" {
        let enc = image::codecs::png::PngEncoder::new(&mut out);
        image::ImageEncoder::write_image(enc, img.as_raw(), img.width(), img.height(), image::ExtendedColorType::Rgb8)
            .map_err(|e| e.to_string())?;
        Ok((out, "image/png".into(), ow, oh))
    } else {
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80);
        enc.encode(img.as_raw(), img.width(), img.height(), image::ExtendedColorType::Rgb8)
            .map_err(|e| e.to_string())?;
        Ok((out, "image/jpeg".into(), ow, oh))
    }
}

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
/// check_point_scope のみでよい
pub fn check_point_input_target(shared: &Shared, x: i32, y: i32) -> Result<(), String> {
    check_point_scope(shared, x, y)?;
    if win32::point_hits_own_window(x, y) {
        let scope = shared.scope.lock().unwrap().clone();
        return Err(format!(
            "scope={}: point is on the TouchCursorMCP window itself; remote input cannot operate the owner's control window",
            scope
        ));
    }
    Ok(())
}

/// screenshot / screenshot_window の部分キャプチャ指定 {x, y, w, h} を、
/// 基準矩形 (画面上の絶対座標) に対して解決する。{x, y} は基準矩形の
/// 左上を原点とする相対座標。指定が全く無ければ基準矩形そのまま、
/// 一部だけの指定は残りを基準矩形全体として補う (計算は lib の
/// capture::clip_subrect)。基準矩形と重ならない・空になる指定はエラー
pub fn sub_rect(args: &serde_json::Value, base: Rect) -> Result<Rect, String> {
    let get = |k: &str| {
        args.get(k)
            .and_then(|v| v.as_i64())
            .map(|v| v.clamp(i32::MIN as i64, i32::MAX as i64) as i32)
    };
    if ["x", "y", "w", "h"].iter().all(|k| args.get(k).is_none()) {
        return Ok(base);
    }
    match capture::clip_subrect(
        base.left,
        base.top,
        base.width(),
        base.height(),
        get("x"),
        get("y"),
        get("w"),
        get("h"),
    ) {
        Some(r) => Ok(Rect {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }),
        None => Err(
            "capture region {x, y, w, h} is empty or outside the capturable area".into(),
        ),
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

/// type_text / key の入力先を確定する (C-1)。キー入力は
/// フォアグラウンド窓へ届くため、クリック系の点チェックに
/// 相当する強制がここに要る。2 段階で確認する:
///
/// - 窓指定 (hwnd / title_contains) がある場合: activate_window
///   と同じ scope 規則で前チェックし (最小化窓は復元後矩形で
///   判定)、範囲外なら前面化せずエラー。範囲内なら必要に応じ
///   前面化し、GetForegroundWindow が対象窓になったことを
///   確定チェックしてから戻る。前面化に失敗したらエラーで、
///   入力は送らない。scope=window では所有ダイアログ
///   (ルート所有者が共有窓) が前面にある場合も対象とみなす
///   (モーダルダイアログは共有窓の一部。ネストしたモーダル
///   でも辿れるよう GA_ROOTOWNER で判定する)
/// - 窓指定が無い場合: scope が画面全体でなければ、現在の
///   フォアグラウンド窓が scope 内であることを確認する。
///   範囲外なら勝手に前面化せずエラー (持ち主が今使っている
///   窓へ入力を送らないため)
/// - 全 scope 共通で、フォアグラウンドが TouchCursorMCP 自身の
///   窓なら拒否する (F14。画面全体共有でも設定窓・承認
///   ダイアログをリモート操作させない)
pub fn prepare_key_target(
    shared: &Shared,
    scope: &str,
    args: &serde_json::Value,
) -> Result<(), String> {
    let hwnd_arg = args.get("hwnd").and_then(|v| v.as_i64());
    let title_arg = args.get("title_contains").and_then(|v| v.as_str());
    if hwnd_arg.is_none() && title_arg.is_none() {
        // 自窓ガード (F14): 画面全体共有でも、ピッカーや承認
        // ダイアログがフォーカスを持っている間はキー入力を
        // 受け付けない (list_windows の自プロセス除外と揃える)
        if win32::is_own_window(win32::foreground_window()) {
            return Err(format!(
                "scope={}: the foreground window is the TouchCursorMCP window itself; pass hwnd/title_contains to target another window",
                scope
            ));
        }
        // 窓指定なし: 現在のフォアグラウンド窓が scope 内かだけ見る
        return match scope {
            "window" => {
                let shared_hwnd = *shared.shared_hwnd.lock().unwrap();
                let fg = win32::foreground_window();
                if fg != 0
                    && (Some(fg) == shared_hwnd
                        || Some(win32::root_owner(fg)) == shared_hwnd)
                {
                    Ok(())
                } else {
                    Err("scope=window: the foreground window is not the shared window; pass hwnd/title_contains to target it explicitly".into())
                }
            }
            "region" | "monitor" => {
                let Some(region) = shared.fixed_scope_rect() else {
                    return Err(format!("scope={}: no {} selected", scope, scope));
                };
                let fg = win32::foreground_window();
                match win32::window_rect(fg) {
                    Some(r) if fg != 0 && r.intersect(&region).is_some() => Ok(()),
                    _ => Err(format!(
                        "scope={}: the foreground window is outside the shared {}; pass hwnd/title_contains to target a window inside it",
                        scope, scope
                    )),
                }
            }
            _ => Ok(()),
        };
    }
    // 窓指定あり: 前チェック (activate_window と同じ scope 規則)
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
        let check_rect = if target.minimized {
            win32::window_normal_rect(target.hwnd).unwrap_or(target.rect)
        } else {
            target.rect
        };
        if check_rect.intersect(&region).is_none() {
            // 未発見と文面を揃える (M-1 存在オラクル対策)
            return Err(format!(
                "scope={}: window not found or outside scope",
                scope
            ));
        }
    }
    // 前面化＋確定チェック。フォーカスの移行は非同期に効く
    // ことがあるため、短く粘って確認する
    let is_target_fg = |fg: i64| {
        fg == target.hwnd
            || (scope == "window" && win32::root_owner(fg) == target.hwnd)
    };
    if !is_target_fg(win32::foreground_window()) {
        if !win32::activate_window(target.hwnd) {
            return Err("window is gone".into());
        }
        let mut ok = false;
        for _ in 0..30 {
            if is_target_fg(win32::foreground_window()) {
                ok = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if !ok {
            return Err(
                "could not bring the target window to the foreground; no input was sent"
                    .into(),
            );
        }
    }
    // 復帰後の実矩形でもう一度 scope を確認する (最小化窓は
    // 復元後矩形で事前判定したが、DPI やモニタ構成の変化で
    // 実際の復帰位置がずれていることがある)
    if scope == "region" || scope == "monitor" {
        if let Some(region) = shared.fixed_scope_rect() {
            match win32::window_rect(target.hwnd) {
                Some(r) if r.intersect(&region).is_some() => {}
                _ => {
                    return Err(format!(
                        "scope={}: window is outside the shared {} after activation; no input was sent",
                        scope, scope
                    ));
                }
            }
        }
    }
    // 前面化の直後に承認ダイアログ等の自窓が前面へ出ていたら、
    // 対象窓への入力にはならないので送らない (F14)
    if win32::is_own_window(win32::foreground_window()) {
        return Err(format!(
            "scope={}: the TouchCursorMCP window came to the foreground; no input was sent",
            scope
        ));
    }
    Ok(())
}

/// 原点があれば窓内座標として絶対座標へ直し、無ければ
/// (絶対座標指定なら) そのまま返す
pub fn resolve_point(origin: Option<(i32, i32)>, x: i32, y: i32) -> (i32, i32) {
    match origin {
        Some((ox, oy)) => pointer::to_absolute(ox, oy, x, y),
        None => (x, y),
    }
}

/// 全ツール応答に structuredContent {sharing, scope_kind,
/// scope_epoch} を付ける入口。scope_epoch は共有開始・停止で
/// +1 される世代番号で、操作側が範囲の切り替わりを検知する
/// ためのもの (batch の op は内側を直接通るので二重に付かない)
pub fn call_tool(shared: &Shared, name: &str, args: &serde_json::Value) -> serde_json::Value {
    let mut result = call_tool_inner(shared, name, args);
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

fn call_tool_inner(shared: &Shared, name: &str, args: &serde_json::Value) -> serde_json::Value {
    // i32 に収まらない整数は「指定なし」として扱う (as i32 の
    // 切り捨てで、巨大な座標が別の座標へ化けるのを防ぐ)
    let get_i = |key: &str| {
        args.get(key)
            .and_then(|v| v.as_i64())
            .and_then(|v| i32::try_from(v).ok())
    };
    // mouse_up は例外扱い: TouchCursorMCPが mouse_down で押したままの
    // ボタンは、共有が止まっていても・共有範囲の外でも必ず離せる。
    // 離す操作は安全側であり、弾くとボタンが押されたまま残る
    // 実害があるため、共有ゲートと scope チェックの前に処理する
    // (v0.4.1)
    if name == "mouse_up" {
        let button = args.get("button").and_then(|v| v.as_str()).unwrap_or("left");
        if shared.pressed_buttons.lock().unwrap().contains(button) {
            let (Some(x), Some(y)) = (get_i("x"), get_i("y")) else {
                return err_logged(name, "x and y are required".into());
            };
            // 窓指定があれば窓内座標として解決する。ただし離す
            // 操作は何があっても通すのがこの例外経路の役目なので、
            // 窓が見つからない・消えているときは解決を諦め、渡
            // された座標を絶対座標としてそのまま使う (解決の
            // 失敗でボタンが離せなくなることは決してしない)
            let (x, y) = match pointer_origin_unchecked(args) {
                Some((ox, oy)) => pointer::to_absolute(ox, oy, x, y),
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
        "screenshot" => {
            let (target_rect, label) = if scope == "window" {
                let hwnd = *shared.shared_hwnd.lock().unwrap();
                let Some(h) = hwnd else {
                    return err_logged(name, "scope=window: the shared window is gone".into());
                };
                if win32::is_iconic(h) {
                    return err_logged(name, "scope=window: the shared window is minimized".into());
                }
                match shared.shared_rect() {
                    Some(r) => (r, win32::window_title(h).unwrap_or_default()),
                    None => return err_logged(name, "scope=window: the shared window is gone".into()),
                }
            } else if scope == "region" || scope == "monitor" {
                // 矩形/モニタモード: 共有範囲は固定矩形そのもの
                // (矩形はドラッグ選択、モニタは開始時点のモニタ矩形)
                match shared.fixed_scope_rect() {
                    Some(r) => (r, scope.clone()),
                    None => {
                        return err_logged(
                            name,
                            format!("scope={}: no {} selected", scope, scope),
                        )
                    }
                }
            } else {
                let (sw, sh) = win32::screen_size();
                (Rect { left: 0, top: 0, right: sw, bottom: sh }, "screen".to_string())
            };
            // 部分キャプチャ {x, y, w, h}: 原点はこのキャプチャ可能
            // 範囲 (scope) の左上。範囲外は切り取られ、重ならなければ
            // エラーになる
            let target_rect = match sub_rect(args, target_rect) {
                Ok(r) => r,
                Err(e) => return err_logged(name, e),
            };
            match win32::capture_rect(target_rect) {
                Ok((rgb, w, h)) => {
                    let format = args.get("format").and_then(|v| v.as_str()).unwrap_or("jpeg");
                    match encode_capture(rgb, w, h, get_i("max_width").or(Some(1280)), format) {
                        Ok((bytes, mime, ow, oh)) => {
                            log_line(&format!("screenshot: \"{}\" {}x{}", label, w, h));
                            // 撮影完了直後のカシャッ (F1)。画像には映らない
                            request_frame_flash(FLASH_CAPTURE);
                            tool_image(
                                bytes,
                                &mime,
                                serde_json::json!({
                                    "left": target_rect.left, "top": target_rect.top,
                                    "width": ow, "height": oh, "screen_width": w, "screen_height": h
                                }),
                            )
                        }
                        Err(e) => err_logged(name, e),
                    }
                }
                Err(e) => err_logged(name, e),
            }
        }
        "list_windows" => {
            let wins = scope_filtered_windows(shared, &scope);
            log_line(&format!("list_windows: {} window(s)", wins.len()));
            let wins_json: Vec<serde_json::Value> = wins
                .iter()
                .map(|w| {
                    serde_json::json!({
                        "hwnd": w.hwnd, "title": w.title,
                        "left": w.rect.left, "top": w.rect.top,
                        "right": w.rect.right, "bottom": w.rect.bottom,
                        "minimized": w.minimized
                    })
                })
                .collect();
            tool_text(serde_json::json!({"windows": wins_json}).to_string())
        }
        "wait_for" => {
            // F3: 窓の出現 / 消滅をサーバー側で待つ。条件は
            // title_contains の部分一致で、対象は list_windows
            // と同じ scope フィルタを通った窓だけ (範囲外の窓の
            // 出現を待つ存在オラクルにしない)
            let Some(title) = args.get("title_contains").and_then(|v| v.as_str()) else {
                return err_logged(name, "wait_for: title_contains is required".into());
            };
            if title.is_empty() {
                return err_logged(name, "wait_for: title_contains must not be empty".into());
            }
            let Some(state) = waitfor::parse_state(args.get("state").and_then(|v| v.as_str())) else {
                return err_logged(name, "wait_for: state must be \"present\" or \"gone\"".into());
            };
            let timeout_ms = waitfor::clamp_timeout_ms(args.get("timeout_ms").and_then(|v| v.as_i64()));
            let started = std::time::Instant::now();
            loop {
                if !shared.sharing.load(std::sync::atomic::Ordering::SeqCst) {
                    return err_logged(name, "wait_for: sharing stopped while waiting".into());
                }
                let found = scope_filtered_windows(shared, &scope)
                    .into_iter()
                    .find(|w| w.title.contains(title));
                let satisfied = match state {
                    waitfor::WaitState::Present => found.is_some(),
                    waitfor::WaitState::Gone => found.is_none(),
                };
                if satisfied {
                    let waited = started.elapsed().as_millis() as u64;
                    log_line(&format!(
                        "wait_for: \"{}\" {} after {} ms",
                        one_line(title),
                        match state {
                            waitfor::WaitState::Present => "present",
                            waitfor::WaitState::Gone => "gone",
                        },
                        waited
                    ));
                    let win_json = found.map(|w| {
                        serde_json::json!({
                            "hwnd": w.hwnd, "title": w.title,
                            "left": w.rect.left, "top": w.rect.top,
                            "right": w.rect.right, "bottom": w.rect.bottom,
                            "minimized": w.minimized
                        })
                    });
                    return tool_text(
                        serde_json::json!({
                            "satisfied": true,
                            "state": match state {
                                waitfor::WaitState::Present => "present",
                                waitfor::WaitState::Gone => "gone",
                            },
                            "waited_ms": waited,
                            "window": win_json
                        })
                        .to_string(),
                    );
                }
                if started.elapsed().as_millis() as u64 >= timeout_ms {
                    return err_logged(
                        name,
                        format!(
                            "wait_for: timed out after {} ms waiting for \"{}\" to be {}",
                            timeout_ms,
                            one_line(title),
                            match state {
                                waitfor::WaitState::Present => "present",
                                waitfor::WaitState::Gone => "gone",
                            }
                        ),
                    );
                }
                let remaining = timeout_ms.saturating_sub(started.elapsed().as_millis() as u64);
                std::thread::sleep(std::time::Duration::from_millis(
                    remaining.min(waitfor::POLL_INTERVAL_MS),
                ));
            }
        }
        "screenshot_window" => {
            let wins = win32::list_windows();
            let target = if let Some(hwnd) = args.get("hwnd").and_then(|v| v.as_i64()) {
                wins.iter().find(|w| w.hwnd == hwnd)
            } else if let Some(title) = args.get("title_contains").and_then(|v| v.as_str()) {
                wins.iter().find(|w| w.title.contains(title))
            } else {
                None
            };
            // 存在オラクルを潰す (M-1): 「見つからない」と
            // 「範囲外」を同じ文面にし、タイトルも出さない。
            // 最小化チェックは scope チェックの後に置く
            // (範囲外の最小化窓の存在・状態を漏らさない)
            let Some(target) = target else {
                return err_logged(
                    name,
                    format!("scope={}: window not found or outside scope", scope),
                );
            };
            if scope == "window" && Some(target.hwnd) != *shared.shared_hwnd.lock().unwrap() {
                return err_logged(name, "scope=window: window not found or outside scope".into());
            }
            // 矩形/モニタモードでは、窓と共有矩形の交差部分だけを撮る
            // (矩形の外は決して出さない)。まったく交差しなければ拒否
            let rect = if scope == "region" || scope == "monitor" {
                let region = shared.fixed_scope_rect();
                let Some(region) = region else {
                    return err_logged(
                        name,
                        format!("scope={}: no {} selected", scope, scope),
                    );
                };
                match target.rect.intersect(&region) {
                    Some(r) => r,
                    None => {
                        return err_logged(
                            name,
                            format!("scope={}: window not found or outside scope", scope),
                        )
                    }
                }
            } else {
                target.rect
            };
            // scope を通った後に最小化を弾く (真っ黒な画像では
            // なく明確なエラー。順序は存在オラクル対策で上記)
            if win32::is_iconic(target.hwnd) {
                return err_logged(
                    name,
                    "window is minimized - restore it before capturing".into(),
                );
            }
            // 部分キャプチャ {x, y, w, h}: 原点は対象ウィンドウの左上。
            // まず窓基準で解決し、次にキャプチャ可能矩形 (scope との
            // 交差) で切り取る。交差しなければエラー
            let rect = match sub_rect(args, target.rect) {
                Ok(r) => match r.intersect(&rect) {
                    Some(r) => r,
                    None => {
                        return err_logged(
                            name,
                            "capture region {x, y, w, h} is outside the capturable area".into(),
                        )
                    }
                },
                Err(e) => return err_logged(name, e),
            };
            match win32::capture_rect(rect) {
                Ok((rgb, w, h)) => {
                    let format = args.get("format").and_then(|v| v.as_str()).unwrap_or("jpeg");
                    match encode_capture(rgb, w, h, get_i("max_width"), format) {
                        Ok((bytes, mime, ow, oh)) => {
                            log_line(&format!("screenshot_window: \"{}\" {}x{}", target.title, w, h));
                            request_frame_flash(FLASH_CAPTURE);
                            tool_image(
                                bytes,
                                &mime,
                                serde_json::json!({
                                    "hwnd": target.hwnd, "title": target.title,
                                    "left": rect.left, "top": rect.top,
                                    "width": ow, "height": oh,
                                    "window_width": w, "window_height": h
                                }),
                            )
                        }
                        Err(e) => err_logged(name, e),
                    }
                }
                Err(e) => err_logged(name, e),
            }
        }
        "click" => {
            let (Some(x), Some(y)) = (get_i("x"), get_i("y")) else {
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
        "mouse_move" => {
            let (Some(x), Some(y)) = (get_i("x"), get_i("y")) else {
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
        "scroll" => {
            let (Some(x), Some(y)) = (get_i("x"), get_i("y")) else {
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
            let notches = get_i("notches").unwrap_or(-3);
            match win32::scroll(x, y, notches) {
                Ok(()) => {
                    log_line(&format!("scroll: ({}, {}) notches={}", x, y, notches));
                    tool_text("scrolled".into())
                }
                Err(e) => err_logged(name, e),
            }
        }
        "mouse_down" => {
            let (Some(x), Some(y)) = (get_i("x"), get_i("y")) else {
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
        "mouse_up" => {
            let (Some(x), Some(y)) = (get_i("x"), get_i("y")) else {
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
        "drag" => {
            let (Some(fx), Some(fy), Some(tx), Some(ty)) = (
                get_i("from_x"),
                get_i("from_y"),
                get_i("to_x"),
                get_i("to_y"),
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
        "activate_window" => {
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
        "type_text" => {
            let Some(text) = args.get("text").and_then(|v| v.as_str()) else {
                return err_logged(name, "text is required".into());
            };
            // 1 回の文字数上限 (M-2)
            if let Err(e) = touchcursor_mcp::limits::check_type_text_len(text) {
                return err_logged(name, e);
            }
            // 入力先の確定 (C-1): 窓指定があれば scope 内か
            // 確認して前面化し、無ければ現在のフォアグラウンド
            // 窓が scope 内であることを確認する
            if let Err(e) = prepare_key_target(shared, &scope, args) {
                return err_logged(name, e);
            }
            // secure: true なら内容をログに一切出さない (パスワード
            // や認証コード用)。省略時は false
            let secure = args
                .get("secure")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            // 対象窓の IME 状態を先に読み、成功時のログに併記する
            // (読み取りのみ。v0.4.2 の一時クローズの挙動は変えない)
            let st = win32::ime_status();
            let ime_label = ime::describe(st.open, st.conversion_mode);
            // IME の一時クローズにまつわる注意はアクションログへ出す
            let sharing = shared.sharing.clone();
            match win32::type_text(text, &|msg| log_line(msg), &move || {
                sharing.load(std::sync::atomic::Ordering::SeqCst)
            }) {
                Ok(()) => {
                    if secure {
                        // 秘密は文字数だけを記録する (v0.11.5)
                        log_line(&format!(
                            "type_text: (secure, {} chars)",
                            text.chars().count()
                        ));
                    } else {
                        // 内容は先頭 100 文字まで＋全文字数の併記
                        // (v0.11.5 で全文表示から変更。長い貼り付け
                        // 1 件でログ欄が埋まるのを防ぐ)
                        log_line(&format!(
                            "type_text: \"{}\" (ime: {})",
                            one_line(&logtext::type_text_log_display(text)),
                            ime_label
                        ));
                    }
                    tool_text("typed".into())
                }
                Err(e) => err_logged(name, e),
            }
        }
        "ime_status" => {
            // 読み取り専用: 対象窓の IME の状態 (開閉と変換モード)
            // を返すだけで、状態は一切変更しない。読めない場合
            // (IME 窓が無いコンソール窓など) はエラーにせず、
            // mode: "unavailable" と note で状態として返す
            let st = win32::ime_status();
            let value = match st.conversion_mode {
                Some(cm) => {
                    let d = ime::decode_conversion_mode(cm);
                    serde_json::json!({
                        "open": st.open,
                        "conversion_mode": cm,
                        "native": d.native,
                        "katakana": d.katakana,
                        "fullshape": d.fullshape,
                        "mode": d.mode_name(),
                    })
                }
                None => serde_json::json!({
                    "open": st.open,
                    "mode": "unavailable",
                    "note": st
                        .note
                        .clone()
                        .unwrap_or_else(|| "IME state unavailable".into()),
                }),
            };
            log_line(&format!(
                "ime_status: {}",
                ime::describe(st.open, st.conversion_mode)
            ));
            tool_text(value.to_string())
        }
        "key" => {
            let Some(keys) = args.get("keys").and_then(|v| v.as_str()) else {
                return err_logged(name, "keys is required".into());
            };
            // OS 脱出ショートカットは、共有範囲が画面全体で
            // ないとき禁止する (C-1: フォーカスが範囲外へ出て
            // 以後の入力が範囲外の窓へ届くのを防ぐ)
            if scope != "screen" && touchcursor_mcp::keyspec::is_escape_combo(keys) {
                return err_logged(
                    name,
                    format!(
                        "scope={}: OS escape shortcuts (win+..., alt+tab, alt+esc, ctrl+esc) are not allowed",
                        scope
                    ),
                );
            }
            if let Err(e) = prepare_key_target(shared, &scope, args) {
                return err_logged(name, e);
            }
            match win32::key_combo(keys) {
                Ok(()) => {
                    log_line(&format!("key: {}", keys));
                    tool_text("key sent".into())
                }
                Err(e) => err_logged(name, e),
            }
        }
        "ui_list" => {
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
        "ui_detail" => {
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
                get_i("max_depth").map(|v| v as i64),
                get_i("max_items").map(|v| v as i64),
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
        "ui_invoke" => {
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
                let (Some(x), Some(y)) = (get_i("x"), get_i("y")) else {
                    return err_logged(name, "x and y are required for move".into());
                };
                let (width, height) = (get_i("width"), get_i("height"));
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
                target.hwnd,
                &query,
                action,
                value,
                invoke_timeout,
                scope_region(shared, &scope),
                move_req,
                scope_limit_rect(shared, &scope),
                std::time::Instant::now() + invoke_timeout,
                still_allowed,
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
        "ui_text" => {
            // F5: 1 要素の本文を読む (TextPattern、無ければ
            // ValuePattern)。門番は UIA 読取のみ。内容はログに
            // 残さず文字数だけ出す
            if let Err(e) = uia_gate(shared, &scope) {
                return err_logged(name, e);
            }
            let Some(elem_name) = args.get("name").and_then(|v| v.as_str()) else {
                return err_logged(name, "name is required".into());
            };
            let max_chars = get_i("max_chars").unwrap_or(20_000).clamp(1, 100_000) as i32;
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
                target.hwnd,
                &query,
                max_chars,
                timeout,
                scope_region(shared, &scope),
                std::time::Instant::now() + timeout,
                still_allowed,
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
        "callout" => {
            // F9: 画面上に指差し吹き出しを出す。入力注入は
            // しないので閲覧のみでも使える。1人1個・複数人同時可、
            // 自動消滅、キャプチャには映らない
            let (mut x, mut y, mut ew, mut eh) = (get_i("x"), get_i("y"), None, None);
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
            let w = get_i("w").or(ew).unwrap_or(0).clamp(0, 4000);
            let h = get_i("h").or(eh).unwrap_or(0).clamp(0, 4000);
            let duration_ms = match get_i("duration_ms") {
                Some(0) | None => 0, // 既定は無期限 (× / 次の callout / 共有停止まで)
                Some(v) => v.clamp(500, 30000) as u32,
            };
            request_callout(CalloutRequest { x, y, w, h, text: text.to_string(), duration_ms, label: crate::state::caller_label(), anchor_hwnd });
            log_line(&format!("callout: ({}, {}) {} chars", x, y, text.chars().count()));
            tool_text(serde_json::json!({"detail": "shown", "duration_ms": duration_ms}).to_string())
        }
        "get_pins" => {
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
        "clipboard_read" => {
            // F4: 持ち主が共有タブで許可したときだけ。内容は
            // ログに残さず文字数だけ出す (秘密情報が入り得る)
            if !*shared.clipboard_read_enabled.lock().unwrap() {
                return err_logged(
                    name,
                    "clipboard_read is disabled: the owner must enable it in the TouchCursorMCP window (Sharing tab)".into(),
                );
            }
            match win32::clipboard_read_text(100_000) {
                Ok(Some((text, truncated))) => {
                    log_line(&format!(
                        "clipboard_read: {} chars{}",
                        text.chars().count(),
                        if truncated { " (truncated)" } else { "" }
                    ));
                    tool_text(
                        serde_json::json!({"text": text, "truncated": truncated}).to_string(),
                    )
                }
                Ok(None) => {
                    log_line("clipboard_read: (no text)");
                    tool_text(serde_json::json!({"text": null, "truncated": false}).to_string())
                }
                Err(e) => err_logged(name, e),
            }
        }
        "clipboard_write" => {
            if !*shared.clipboard_write_enabled.lock().unwrap() {
                return err_logged(
                    name,
                    "clipboard_write is disabled: the owner must enable it in the TouchCursorMCP window (Sharing tab)".into(),
                );
            }
            let Some(text) = args.get("text").and_then(|v| v.as_str()) else {
                return err_logged(name, "clipboard_write: text is required".into());
            };
            let chars = text.chars().count();
            if chars > 100_000 {
                return err_logged(
                    name,
                    format!("clipboard_write: text too long ({} chars, max 100000)", chars),
                );
            }
            let secure = args.get("secure").and_then(|v| v.as_bool()).unwrap_or(false);
            match win32::clipboard_write_text(text, secure) {
                Ok(()) => {
                    if secure {
                        log_line(&format!("clipboard_write: (secure, {} chars)", chars));
                    } else {
                        let head: String = text.chars().take(100).collect();
                        log_line(&format!(
                            "clipboard_write: \"{}\" ({} chars)",
                            one_line(&head),
                            chars
                        ));
                    }
                    tool_text(format!("written ({} chars)", chars))
                }
                Err(e) => err_logged(name, e),
            }
        }
        "batch" => {
            // 入力系ツールだけを 1 回の呼び出しで順に実行する。
            // 各 op の実行はこの call_tool 自身を再帰で通すので、共有
            // ゲート・scope チェック・アクションログは単体呼び出しと
            // 完全に同じ経路になる。認証はこの batch 呼び出し自体が
            // 署名検証を通して届いている (op ごとの署名はない)
            let Some(ops) = args.get("ops").and_then(|v| v.as_array()) else {
                return err_logged(name, "ops is required (an array of {tool, args})".into());
            };
            // 1 回の op 数上限 (M-2)
            if let Err(e) = touchcursor_mcp::limits::check_batch_len(ops.len()) {
                return err_logged(name, e);
            }
            let mut results: Vec<serde_json::Value> = Vec::new();
            let mut stopped_at: Option<usize> = None;
            for (i, op) in ops.iter().enumerate() {
                let op_name = op.get("tool").and_then(|v| v.as_str()).unwrap_or("");
                if stopped_at.is_some() {
                    // 停止後の op は実行せず skipped として返す
                    results.push(serde_json::json!({
                        "index": i, "tool": op_name, "status": "skipped",
                    }));
                    continue;
                }
                // op の形と対象ツールは先に判定する。対象外のツールは
                // その op のエラーとして扱い、そこで停止する
                let failure: Option<String> = if op_name.is_empty() {
                    Some("op must be an object with a \"tool\" name".into())
                } else if !batch::is_batchable(op_name) {
                    Some(format!("tool is not allowed in batch: {}", op_name))
                } else {
                    None
                };
                let (status, detail) = match failure {
                    Some(msg) => {
                        stopped_at = Some(i);
                        ("error", msg)
                    }
                    None => {
                        let op_args = op.get("args").cloned().unwrap_or(serde_json::json!({}));
                        let r = call_tool_inner(shared, op_name, &op_args);
                        let text = r
                            .get("content")
                            .and_then(|c| c.get(0))
                            .and_then(|c| c.get("text"))
                            .and_then(|t| t.as_str())
                            .unwrap_or("")
                            .to_string();
                        if r.get("isError").and_then(|v| v.as_bool()).unwrap_or(false) {
                            stopped_at = Some(i);
                            ("error", text)
                        } else {
                            ("ok", text)
                        }
                    }
                };
                results.push(serde_json::json!({
                    "index": i, "tool": op_name, "status": status, "detail": detail,
                }));
            }
            let ok_count = results
                .iter()
                .filter(|r| r.get("status").and_then(|v| v.as_str()) == Some("ok"))
                .count();
            let payload = serde_json::json!({
                "results": results,
                "completed": ok_count,
                "stopped_at": stopped_at,
            });
            match stopped_at {
                None => {
                    log_line(&format!("batch: {} ops, all ok", ops.len()));
                    tool_text(payload.to_string())
                }
                Some(i) => {
                    log_line(&format!(
                        "batch: stopped at op {} ({} of {} ok)",
                        i,
                        ok_count,
                        ops.len()
                    ));
                    // 全体の成否も isError で返す (明細は payload の JSON)
                    tool_error(payload.to_string())
                }
            }
        }
        _ => err_logged(name, format!("unknown tool: {}", name)),
    }
}

pub fn tools_list() -> serde_json::Value {
    let s = |props: serde_json::Value, req: serde_json::Value| {
        serde_json::json!({"type": "object", "properties": props, "required": req})
    };
    serde_json::json!({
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
            {"name": "get_pins", "description": "Fetch pins the owner placed on their screen (reverse callout): while sharing, the owner can pin a point (click) or rectangle (drag) inside the sharing scope, and each pin keeps a cropped screenshot from when it was placed. Returns {\"pins\": [{id, x, y, w, h, age_sec, crop_rect}]} as text (w/h are 0 for a point pin; coordinates are absolute screen pixels), followed by one PNG image per pin in the same order unless include_images is false. Optional id fetches just that pin; clear=true removes all pins after fetching. Read-only; no operation permission needed. In window scope each pin also carries hwnd/rel_x/rel_y (position relative to the shared window's top-left, ready for click {hwnd, x: rel_x, y: rel_y}) and the pin follows the window when it moves. Pins are cleared when sharing stops or the scope changes, and the owner can click a pin badge to remove it.",
             "inputSchema": s(serde_json::json!({"id": {"type": "integer"}, "include_images": {"type": "boolean"}, "clear": {"type": "boolean"}}), serde_json::json!([]))},
{"name": "clipboard_read", "description": "Read the clipboard text (up to 100000 characters, truncated flag set when cut). Returns {text, truncated}; text is null when the clipboard holds no text. The content is never written to the action log (only the character count). Requires the owner to have enabled clipboard reading in the TouchCursorMCP window (Sharing tab); disabled by default.",
             "inputSchema": s(serde_json::json!({}), serde_json::json!([]))},
            {"name": "clipboard_write", "description": "Write text to the clipboard (up to 100000 characters) so it can be pasted with key ctrl+v - much faster and more reliable than type_text for long text. Pass \"secure\": true for secrets: the content is then excluded from clipboard history, cloud sync and monitoring, and the action log records only the character count. Requires the owner to have enabled clipboard writing in the TouchCursorMCP window (Sharing tab); disabled by default.",
             "inputSchema": s(serde_json::json!({"text": {"type": "string"}, "secure": {"type": "boolean"}}), serde_json::json!(["text"]))},
            {"name": "batch", "description": "Run several input tools in order as one call: {\"ops\": [{\"tool\": \"click\", \"args\": {...}}, ...]}. Only input tools are allowed (click, mouse_move, scroll, drag, mouse_down, mouse_up, key, type_text, activate_window). Each op goes through the normal dispatch (sharing gate, scope checks, action log). At most 64 ops per call. Stops at the first error; the result lists every op as ok / error / skipped.",
             "inputSchema": s(serde_json::json!({"ops": {"type": "array", "items": {"type": "object", "properties": {"tool": {"type": "string"}, "args": {"type": "object"}}, "required": ["tool"]}}}), serde_json::json!(["ops"]))}
        ]
    })
}
