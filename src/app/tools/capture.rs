//! キャプチャ系ツール (screenshot / list_windows / wait_for)。

use touchcursor_mcp::waitfor;

use super::{arg_i, err_logged, scope_filtered_windows, tool_image, tool_text};
use touchcursor_mcp::capture as capture_lib;
use crate::state::{log_line, one_line, request_frame_flash, Shared, FLASH_CAPTURE};
use crate::win32::{self, Rect};

pub(super) fn tool_screenshot(shared: &Shared, scope: &str, name: &str, args: &serde_json::Value) -> serde_json::Value {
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
            Some(r) => (r, scope.to_string()),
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
            match encode_capture(rgb, w, h, arg_i(args,"max_width").or(Some(1280)), format) {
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

pub(super) fn tool_list_windows(shared: &Shared, scope: &str, _name: &str, _args: &serde_json::Value) -> serde_json::Value {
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

pub(super) fn tool_wait_for(shared: &Shared, scope: &str, name: &str, args: &serde_json::Value) -> serde_json::Value {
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

pub(super) fn tool_screenshot_window(shared: &Shared, scope: &str, name: &str, args: &serde_json::Value) -> serde_json::Value {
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
            match encode_capture(rgb, w, h, arg_i(args,"max_width"), format) {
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

/// screenshot / screenshot_window の部分キャプチャ指定 {x, y, w, h} を、
/// 基準矩形 (画面上の絶対座標) に対して解決する。{x, y} は基準矩形の
/// 左上を原点とする相対座標。指定が全く無ければ基準矩形そのまま、
/// 一部だけの指定は残りを基準矩形全体として補う (計算は lib の
/// capture_lib::clip_subrect)。基準矩形と重ならない・空になる指定はエラー
pub fn sub_rect(args: &serde_json::Value, base: Rect) -> Result<Rect, String> {
    let get = |k: &str| {
        args.get(k)
            .and_then(|v| v.as_i64())
            .map(|v| v.clamp(i32::MIN as i64, i32::MAX as i64) as i32)
    };
    if ["x", "y", "w", "h"].iter().all(|k| args.get(k).is_none()) {
        return Ok(base);
    }
    match capture_lib::clip_subrect(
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
