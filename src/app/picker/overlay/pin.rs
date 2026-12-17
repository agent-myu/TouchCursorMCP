use super::super::*;
use super::begin_region_select;

// ---------- ピン留め (逆コールアウト / get_pins) ----------

/// 選択オーバーレイがピン配置モードかどうか
pub(super) static PIN_MODE: Mutex<bool> = Mutex::new(false);
/// ピン id → (バッジ窓, 強調枠窓, バッジの向き, anchor 最小化で非表示中か)。
/// 枠が無い点ピンは frame=0。向きは (flip_x, flip_y) で、バッジのどの角が
/// ピン座標に接するか (通常は左上、画面右端/下端では反転)
static PIN_WINDOWS: std::sync::LazyLock<Mutex<std::collections::HashMap<u32, (Hwnd, Hwnd, (bool, bool), bool)>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

/// バッジの配置と向きを決める。バッジの角 (通常は左上) が
/// ピン座標そのものに接し、画面右端/下端に収まらないときは
/// 反対側へ反転する。戻りは (左上 x, 左上 y, flip_x, flip_y)
fn pin_badge_placement(x: i32, y: i32, bw: i32, bh: i32) -> (i32, i32, bool, bool) {
    let v = win32::virtual_screen_rect();
    let flip_x = x + bw > v.right && x - bw >= v.left;
    let flip_y = y + bh > v.bottom && y - bh >= v.top;
    let bx = if flip_x { x - bw } else { x }.clamp(v.left, (v.right - bw).max(v.left));
    let by = if flip_y { y - bh } else { y }.clamp(v.top, (v.bottom - bh).max(v.top));
    (bx, by, flip_x, flip_y)
}


/// 枠色が変わったときに表示中のピンバッジ/枠を描き直させる
pub(in crate::picker) unsafe fn invalidate_pin_windows() {
    let hwnds: Vec<Hwnd> = PIN_WINDOWS.lock().unwrap().values()
        .flat_map(|e| [e.0, e.1]).collect();
    for h in hwnds {
        if h != 0 {
            InvalidateRect(h, std::ptr::null(), 1);
        }
    }
}

/// バッジのドラッグ移動中状態。5px 以上動いたら移動、
/// 未満で離したらクリック (削除) として扱う
#[derive(Clone, Copy)]
struct PinDrag {
    id: u32,
    hwnd: Hwnd,
    frame: Hwnd,
    start_cursor: (i32, i32),
    badge_origin: (i32, i32),
    pin_origin: (i32, i32),
    w: i32,
    h: i32,
    moved: bool,
}
static PIN_DRAG: Mutex<Option<PinDrag>> = Mutex::new(None);

/// 窓共有のときだけ、共有窓への anchor と相対座標を返す
fn pin_anchor(s: &Shared, x: i32, y: i32) -> (Option<i64>, i32, i32) {
    if s.scope.lock().unwrap().as_str() != "window" {
        return (None, 0, 0);
    }
    let hwnd = *s.shared_hwnd.lock().unwrap();
    match hwnd.and_then(win32::window_rect) {
        Some(wr) => (hwnd, x - wr.left, y - wr.top),
        None => (None, 0, 0),
    }
}

/// ピン配置モードを開始する (共有中のみ)。既存の矩形選択
/// オーバーレイを兼用し、クリック=点 / ドラッグ=矩形
pub(in crate::picker) unsafe fn begin_pin_select(hwnd: Hwnd) {
    if !shared().sharing.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    if shared().pins.lock().unwrap().len() >= MAX_PINS {
        set_status(hwnd, &format!("ピンは最大{}件までです（バッジをクリックして削除するか、全消ししてください）", MAX_PINS));
        return;
    }
    if *REGION_HWND.lock().unwrap() != 0 {
        return;
    }
    begin_region_select();
    let rh = *REGION_HWND.lock().unwrap();
    if rh != 0 {
        *PIN_MODE.lock().unwrap() = true;
        // 初回 WM_PAINT は PIN_MODE=false で描かれているので
        // 案内文をピン用に描き直させる
        InvalidateRect(rh, std::ptr::null(), 0);
        set_status(hwnd, "ピンを置く場所をクリック（矩形はドラッグ、Esc でキャンセル）");
    }
}

/// ピン窓を全部閉じ、データも空にする (id 連番は継続)
/// (共有停止・範囲変更・全消し・get_pins clear で共用)
pub(in crate::picker) unsafe fn clear_all_pins() {
    let all: Vec<(Hwnd, Hwnd)> = PIN_WINDOWS.lock().unwrap().drain().map(|(_, v)| (v.0, v.1)).collect();
    shared().clear_pins_data();
    for (badge, frame) in all {
        if badge != 0 { DestroyWindow(badge); }
        if frame != 0 { DestroyWindow(frame); }
    }
}

/// ピン 1 件を消す (バッジクリック)。ロック解放後に破棄する
unsafe fn remove_pin(id: u32) {
    let pair = PIN_WINDOWS.lock().unwrap().remove(&id);
    shared().pins.lock().unwrap().retain(|pin| pin.id != id);
    if let Some((badge, frame, _, _)) = pair {
        if badge != 0 { DestroyWindow(badge); }
        if frame != 0 { DestroyWindow(frame); }
    }
    log_line(&format!("pin #{} removed by owner", id));
}

/// 選択確定後のピン保存 (GUI スレッド)。選択幕は呼び出し側で
/// 破棄済み。範囲外・上限・撮影失敗は保存せず状態行で通知する
pub(super) unsafe fn place_pin(start: (i32, i32), cur: (i32, i32)) {
    let main = *MAIN_HWND.lock().unwrap();
    let s = shared();
    if !s.sharing.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let dx = (cur.0 - start.0).abs();
    let dy = (cur.1 - start.1).abs();
    // 移動 5px 未満は点指定、それ以外は矩形指定
    let (x, y, w, h) = if dx < 5 && dy < 5 {
        (start.0, start.1, 0, 0)
    } else {
        (start.0.min(cur.0), start.1.min(cur.1), dx.max(1), dy.max(1))
    };
    let Some(scope) = s.scope_rect() else {
        set_status(main, "共有範囲が取得できないためピンを置けませんでした");
        return;
    };
    let inside = if w == 0 {
        scope.contains(x, y)
    } else {
        x >= scope.left && y >= scope.top && x + w <= scope.right && y + h <= scope.bottom
    };
    if !inside {
        set_status(main, "共有範囲の外なのでピンを置きませんでした");
        log_line(&format!("pin rejected: ({}, {}) {}x{} outside scope", x, y, w, h));
        return;
    }
    if s.pins.lock().unwrap().len() >= MAX_PINS {
        set_status(main, &format!("ピンは最大{}件までです（バッジをクリックして削除するか、全消ししてください）", MAX_PINS));
        return;
    }
    // クロップ範囲: 点は周囲 320x320、矩形は余白 +24px。
    // 共有範囲内へ必ずクランプする (範囲外は写さない)
    let want = if w == 0 {
        win32::Rect { left: x - 160, top: y - 160, right: x + 160, bottom: y + 160 }
    } else {
        win32::Rect { left: x - 24, top: y - 24, right: x + w + 24, bottom: y + h + 24 }
    };
    let Some(clipped) = touchcursor_mcp::capture::clip_subrect(
        scope.left, scope.top, scope.width(), scope.height(),
        Some(want.left - scope.left), Some(want.top - scope.top),
        Some(want.width()), Some(want.height()),
    ) else {
        set_status(main, "ピンの切り抜き範囲が取れませんでした");
        return;
    };
    let crop = win32::Rect { left: clipped.left, top: clipped.top, right: clipped.right, bottom: clipped.bottom };
    // 選択幕の消去が画面へ反映されるのを少し待ってから撮る
    std::thread::sleep(std::time::Duration::from_millis(50));
    let image_png = match win32::capture_rect(crop) {
        Ok((rgb, cw, ch)) => match crate::tools::encode_capture(rgb, cw, ch, None, "png") {
            Ok((bytes, _, _, _)) => bytes,
            Err(e) => {
                set_status(main, "ピンの切り抜きに失敗しました");
                log_line(&format!("pin capture encode failed: {}", e));
                return;
            }
        },
        Err(e) => {
            set_status(main, "ピンの切り抜きに失敗しました");
            log_line(&format!("pin capture failed: {}", e));
            return;
        }
    };
    let id = s.pin_next_id.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let (anchor_hwnd, rel_x, rel_y) = pin_anchor(&s, x, y);
    s.pins.lock().unwrap().push(UserPin {
        id, x, y, w, h, crop_rect: crop, image_png,
        pinned_at: std::time::Instant::now(),
        anchor_hwnd, rel_x, rel_y,
    });
    show_pin_windows(id, x, y, w, h);
    set_status(main, &format!("ピン #{} を置きました（バッジをクリックで削除、ドラッグで移動）", id));
    log_line(&format!("pin #{} placed: ({}, {}) {}x{}", id, x, y, w, h));
}

/// バッジ窓 (＋矩形ピンは強調枠窓) を出す。撮影後に呼ぶ
unsafe fn show_pin_windows(id: u32, x: i32, y: i32, w: i32, h: i32) {
    let exclude = !*shared().callout_in_capture.lock().unwrap();
    let mut frame = 0;
    if w > 0 && h > 0 {
        frame = CreateWindowExW(
            // TOPMOST | LAYERED | TRANSPARENT | NOACTIVATE | TOOLWINDOW
            0x00000008 | 0x00080000 | 0x00000020 | 0x08000000 | 0x00000080,
            wide("TouchCursorMCPPinFrame").as_ptr(),
            wide("").as_ptr(),
            0x80000000,
            x, y, w, h,
            0, 0,
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null_mut(),
        );
        if frame != 0 {
            if exclude {
                SetWindowDisplayAffinity(frame, 0x00000011); // WDA_EXCLUDEFROMCAPTURE
            }
            SetLayeredWindowAttributes(frame, 0, 255, 0x00000001); // LWA_COLORKEY
            ShowWindow(frame, 4); // SW_SHOWNOACTIVATE
            UpdateWindow(frame);
        }
    }
    // 連番が二桁以上になっても収まるよう桁数で広げる
    let digits = id.to_string().len() as i32;
    let (bw, bh) = (px(42) + px(9) * (digits - 1).max(0), px(26));
    // バッジの角 (通常は左上) がピン座標そのものに接する。
    // 角の三角が「ここを指してる」になる
    let (bx, by, flip_x, flip_y) = pin_badge_placement(x, y, bw, bh);
    let badge = CreateWindowExW(
        // TOPMOST | LAYERED | NOACTIVATE | TOOLWINDOW (透過なし)
        0x00000008 | 0x00080000 | 0x08000000 | 0x00000080,
        wide("TouchCursorMCPPin").as_ptr(),
        wide(&format!("#{}", id)).as_ptr(),
        0x80000000,
        bx, by, bw, bh,
        0, 0,
        GetModuleHandleW(std::ptr::null()),
        std::ptr::null_mut(),
    );
    if badge == 0 {
        if frame != 0 { DestroyWindow(frame); }
        return;
    }
    PIN_WINDOWS.lock().unwrap().insert(id, (badge, frame, (flip_x, flip_y), false));
    if exclude {
        SetWindowDisplayAffinity(badge, 0x00000011);
    }
    SetLayeredWindowAttributes(badge, 0, 240, 0x00000002); // LWA_ALPHA
    ShowWindow(badge, 4);
    UpdateWindow(badge);
}

pub(in crate::picker) unsafe extern "system" fn pin_frame_proc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize {
    match msg {
        WM_PAINT => {
            let mut ps = PaintStruct::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = win32::Rect::default();
            GetClientRect(hwnd, &mut rc);
            let black = CreateSolidBrush(0);
            FillRect(hdc, &rc, black);
            DeleteObject(black);
            // ピンは共有枠色 (callout の色とは分ける)
            let accent = CreateSolidBrush(*shared().frame_color.lock().unwrap());
            for i in 0..3 {
                let r = win32::Rect { left: rc.left + i, top: rc.top + i, right: rc.right - i, bottom: rc.bottom - i };
                FrameRect(hdc, &r, accent);
            }
            DeleteObject(accent);
            EndPaint(hwnd, &ps);
            0
        }
        WM_DESTROY => {
            for e in PIN_WINDOWS.lock().unwrap().values_mut() {
                if e.1 == hwnd { e.1 = 0; }
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

pub(in crate::picker) unsafe extern "system" fn pin_proc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize {
    match msg {
        WM_PAINT => {
            let mut ps = PaintStruct::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = win32::Rect::default();
            GetClientRect(hwnd, &mut rc);
            let bg = CreateSolidBrush(*shared().callout_bg.lock().unwrap());
            FillRect(hdc, &rc, bg);
            DeleteObject(bg);
            // 枠は共有枠色。ピン座標に接する角へ同じ色の三角を
            // 描いて「ここを指してる」を示す (通常は左上)
            let frame_color = *shared().frame_color.lock().unwrap();
            let accent = CreateSolidBrush(frame_color);
            FrameRect(hdc, &rc, accent);
            let rc2 = win32::Rect { left: rc.left + 1, top: rc.top + 1, right: rc.right - 1, bottom: rc.bottom - 1 };
            FrameRect(hdc, &rc2, accent);
            let (flip_x, flip_y) = PIN_WINDOWS.lock().unwrap().values()
                .find(|e| e.0 == hwnd).map(|e| e.2).unwrap_or((false, false));
            let t = px(13);
            let cx = if flip_x { rc.right - 1 } else { rc.left };
            let cy = if flip_y { rc.bottom - 1 } else { rc.top };
            let sx = if flip_x { -1 } else { 1 };
            let sy = if flip_y { -1 } else { 1 };
            let pts = [
                POINT { x: cx, y: cy },
                POINT { x: cx + sx * t, y: cy },
                POINT { x: cx, y: cy + sy * t },
            ];
            let pen = CreatePen(0, 1, frame_color); // PS_SOLID
            let old_pen = SelectObject(hdc, pen);
            let old_brush = SelectObject(hdc, accent);
            Polygon(hdc, pts.as_ptr(), 3);
            SelectObject(hdc, old_brush);
            SelectObject(hdc, old_pen);
            DeleteObject(pen);
            DeleteObject(accent);
            let font = *FONT.lock().unwrap();
            let old_font = if font != 0 { SelectObject(hdc, font) } else { 0 };
            SetBkMode(hdc, 1);
            SetTextColor(hdc, *shared().callout_text.lock().unwrap());
            // 窓タイトルに "#id" を入れてある
            let id = PIN_WINDOWS.lock().unwrap().iter()
                .find(|(_, e)| e.0 == hwnd).map(|(id, _)| *id).unwrap_or(0);
            let label = wide(&format!("#{}", id));
            let mut tr = rc;
            tr.left += if flip_x { 0 } else { px(8) };
            tr.right -= if flip_x { px(8) } else { 0 };
            tr.top += if flip_y { 0 } else { px(4) };
            tr.bottom -= if flip_y { px(4) } else { 0 };
            // DT_CENTER | DT_VCENTER | DT_SINGLELINE
            DrawTextW(hdc, label.as_ptr(), -1, &mut tr, 0x0001 | 0x0004 | 0x0020);
            if old_font != 0 {
                SelectObject(hdc, old_font);
            }
            EndPaint(hwnd, &ps);
            0
        }
        WM_LBUTTONDOWN => {
            // ここでは消さない。5px 未満で離したらクリック削除、
            // 以上動かしたらドラッグ移動＋再撮影 (WM_LBUTTONUP)
            let found = PIN_WINDOWS.lock().unwrap().iter()
                .find(|(_, e)| e.0 == hwnd).map(|(id, e)| (*id, e.1));
            if let Some((id, frame)) = found {
                let pin = shared().pins.lock().unwrap().iter()
                    .find(|pin| pin.id == id).map(|pin| (pin.x, pin.y, pin.w, pin.h));
                if let Some((x, y, w, h)) = pin {
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let mut wr = win32::Rect::default();
                    GetWindowRect(hwnd, &mut wr);
                    *PIN_DRAG.lock().unwrap() = Some(PinDrag {
                        id, hwnd, frame,
                        start_cursor: (pt.x, pt.y),
                        badge_origin: (wr.left, wr.top),
                        pin_origin: (x, y),
                        w, h, moved: false,
                    });
                    SetCapture(hwnd);
                }
            }
            0
        }
        WM_MOUSEMOVE => {
            let drag = {
                let mut guard = PIN_DRAG.lock().unwrap();
                match guard.as_mut() {
                    Some(d) if d.hwnd == hwnd => {
                        let mut pt = POINT::default();
                        let _ = GetCursorPos(&mut pt);
                        let (dx, dy) = (pt.x - d.start_cursor.0, pt.y - d.start_cursor.1);
                        if dx.abs() >= 5 || dy.abs() >= 5 {
                            d.moved = true;
                        }
                        if d.moved { Some((*d, dx, dy)) } else { None }
                    }
                    _ => None,
                }
            };
            if let Some((d, dx, dy)) = drag {
                // SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE
                SetWindowPos(hwnd, 0, d.badge_origin.0 + dx, d.badge_origin.1 + dy, 0, 0, 0x0001 | 0x0004 | 0x0010);
                if d.frame != 0 {
                    SetWindowPos(d.frame, 0, d.pin_origin.0 + dx, d.pin_origin.1 + dy, 0, 0, 0x0001 | 0x0004 | 0x0010);
                }
            }
            0
        }
        WM_LBUTTONUP => {
            let drag = {
                let mut guard = PIN_DRAG.lock().unwrap();
                if guard.map(|d| d.hwnd) == Some(hwnd) { guard.take() } else { None }
            };
            if let Some(d) = drag {
                ReleaseCapture();
                if d.moved {
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    finish_pin_drag(d, pt.x - d.start_cursor.0, pt.y - d.start_cursor.1);
                } else {
                    remove_pin(d.id);
                }
            }
            0
        }
        WM_CAPTURECHANGED => {
            // キャプチャは既に移っているので ReleaseCapture は
            // 呼ばず状態だけ落とす (callout_proc と同じ流儀)。
            // 移動途中のバッジ位置はそのまま残るが、ピンの
            // データは元のまま (次回ドラッグの起点は実位置)
            let mut guard = PIN_DRAG.lock().unwrap();
            if guard.map(|d| d.hwnd) == Some(hwnd) {
                *guard = None;
            }
            0
        }
        WM_DESTROY => {
            {
                let mut guard = PIN_DRAG.lock().unwrap();
                if guard.map(|d| d.hwnd) == Some(hwnd) {
                    *guard = None;
                }
            }
            for e in PIN_WINDOWS.lock().unwrap().values_mut() {
                if e.0 == hwnd { e.0 = 0; }
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

/// バッジのドラッグ移動を確定する (GUI スレッド)。新しい
/// 位置を共有範囲内へクランプし、切り抜きを撮り直して
/// ピンのデータを更新する。失敗したら元の位置へ戻す
unsafe fn finish_pin_drag(d: PinDrag, dx: i32, dy: i32) {
    let main = *MAIN_HWND.lock().unwrap();
    let s = shared();
    let revert = |d: &PinDrag| {
        SetWindowPos(d.hwnd, 0, d.badge_origin.0, d.badge_origin.1, 0, 0, 0x0001 | 0x0004 | 0x0010);
        if d.frame != 0 {
            SetWindowPos(d.frame, 0, d.pin_origin.0, d.pin_origin.1, 0, 0, 0x0001 | 0x0004 | 0x0010);
        }
    };
    if !s.sharing.load(std::sync::atomic::Ordering::Relaxed) {
        revert(&d);
        return;
    }
    let Some(scope) = s.scope_rect() else {
        revert(&d);
        set_status(main, "共有範囲が取得できないためピンを移動できませんでした");
        return;
    };
    // 点は範囲内の 1 点へ、矩形は全体が範囲内に収まる位置へ
    let nx = (d.pin_origin.0 + dx).clamp(scope.left, (scope.right - d.w.max(1)).max(scope.left));
    let ny = (d.pin_origin.1 + dy).clamp(scope.top, (scope.bottom - d.h.max(1)).max(scope.top));
    let mut wr = win32::Rect::default();
    GetWindowRect(d.hwnd, &mut wr);
    let (bx, by, flip_x, flip_y) = pin_badge_placement(nx, ny, wr.width(), wr.height());
    SetWindowPos(d.hwnd, 0, bx, by, 0, 0, 0x0001 | 0x0004 | 0x0010);
    if let Some(e) = PIN_WINDOWS.lock().unwrap().get_mut(&d.id) {
        e.2 = (flip_x, flip_y);
    }
    InvalidateRect(d.hwnd, std::ptr::null(), 1);
    if d.frame != 0 {
        SetWindowPos(d.frame, 0, nx, ny, 0, 0, 0x0001 | 0x0004 | 0x0010);
    }
    // クロップ範囲は配置時と同じ規則 (点は周囲 320x320、
    // 矩形は余白 +24px、共有範囲内へクランプ)
    let want = if d.w == 0 {
        win32::Rect { left: nx - 160, top: ny - 160, right: nx + 160, bottom: ny + 160 }
    } else {
        win32::Rect { left: nx - 24, top: ny - 24, right: nx + d.w + 24, bottom: ny + d.h + 24 }
    };
    let Some(clipped) = touchcursor_mcp::capture::clip_subrect(
        scope.left, scope.top, scope.width(), scope.height(),
        Some(want.left - scope.left), Some(want.top - scope.top),
        Some(want.width()), Some(want.height()),
    ) else {
        revert(&d);
        set_status(main, "ピンの切り抜き範囲が取れませんでした");
        return;
    };
    let crop = win32::Rect { left: clipped.left, top: clipped.top, right: clipped.right, bottom: clipped.bottom };
    // callout_in_capture が ON のときはバッジ/枠が写り込むので
    // 撮影の間だけ隠す (OFF のときはキャプチャ除外済み)
    let hide = *s.callout_in_capture.lock().unwrap();
    if hide {
        ShowWindow(d.hwnd, 0); // SW_HIDE
        if d.frame != 0 { ShowWindow(d.frame, 0); }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let captured = win32::capture_rect(crop)
        .and_then(|(rgb, cw, ch)| crate::tools::encode_capture(rgb, cw, ch, None, "png")
            .map(|(bytes, _, _, _)| bytes));
    if hide {
        ShowWindow(d.hwnd, 4); // SW_SHOWNOACTIVATE
        if d.frame != 0 { ShowWindow(d.frame, 4); }
    }
    match captured {
        Ok(image_png) => {
            let (anchor_hwnd, rel_x, rel_y) = pin_anchor(&s, nx, ny);
            let mut pins = s.pins.lock().unwrap();
            if let Some(pin) = pins.iter_mut().find(|pin| pin.id == d.id) {
                pin.x = nx;
                pin.y = ny;
                pin.crop_rect = crop;
                pin.image_png = image_png;
                pin.pinned_at = std::time::Instant::now();
                pin.anchor_hwnd = anchor_hwnd;
                pin.rel_x = rel_x;
                pin.rel_y = rel_y;
            }
            drop(pins);
            set_status(main, &format!("ピン #{} を移動しました（バッジをクリックで削除、ドラッグで移動）", d.id));
            log_line(&format!("pin #{} moved: ({}, {}) {}x{}", d.id, nx, ny, d.w, d.h));
        }
        Err(e) => {
            revert(&d);
            set_status(main, "ピンの切り抜きに失敗したため移動を取り消しました");
            log_line(&format!("pin #{} move capture failed: {}", d.id, e));
        }
    }
}

/// ピンの anchor 追従 (250ms タイマから)。F17 で共有中に別窓へ切り替えて
/// 複数窓のピンが混在し得るため、ピン個別の `anchor_hwnd` ごとに追従・
/// 最小化による非表示・窓消滅時の個別削除を行う。
/// 画像の再撮影はしない (crop_rect も同じ差分だけ平行移動)
pub(in crate::picker) unsafe fn sync_pin_anchors() {
    let s = shared();
    let dragging = PIN_DRAG.lock().unwrap().map(|d| d.id);
    // anchor 窓ごとに矩形と最小化状態を 1 回ずつ引く (TOCTOU 回避)
    let mut anchor_states: std::collections::HashMap<i64, Option<(win32::Rect, bool)>> =
        std::collections::HashMap::new();
    let mut gone_ids: Vec<u32> = Vec::new();
    let mut hidden_changes: Vec<(u32, bool)> = Vec::new();
    let mut moves: Vec<(u32, i32, i32)> = Vec::new();
    {
        let mut pins = s.pins.lock().unwrap();
        for pin in pins.iter_mut() {
            let Some(ah) = pin.anchor_hwnd else {
                continue;
            };
            let state = *anchor_states.entry(ah).or_insert_with(|| {
                win32::window_rect(ah).map(|wr| (wr, win32::is_iconic(ah)))
            });
            match state {
                None => {
                    // そのピンのアンカー窓が消えたら、そのピンだけ削除対象にする
                    gone_ids.push(pin.id);
                }
                Some((_, true)) => {
                    hidden_changes.push((pin.id, true));
                }
                Some((wr, false)) => {
                    hidden_changes.push((pin.id, false));
                    if dragging == Some(pin.id) {
                        continue;
                    }
                    let (nx, ny) = (wr.left + pin.rel_x, wr.top + pin.rel_y);
                    let (dx, dy) = (nx - pin.x, ny - pin.y);
                    if dx != 0 || dy != 0 {
                        pin.x = nx;
                        pin.y = ny;
                        pin.crop_rect.left += dx;
                        pin.crop_rect.right += dx;
                        pin.crop_rect.top += dy;
                        pin.crop_rect.bottom += dy;
                        moves.push((pin.id, nx, ny));
                    }
                }
            }
        }
        if !gone_ids.is_empty() {
            pins.retain(|pin| !gone_ids.contains(&pin.id));
        }
    }
    // 窓が消えたピンだけ個別に破棄する (ロック解放後に DestroyWindow)
    let mut destroy: Vec<(Hwnd, Hwnd)> = Vec::new();
    let mut visibility: Vec<(Hwnd, bool)> = Vec::new();
    {
        let mut map = PIN_WINDOWS.lock().unwrap();
        for id in &gone_ids {
            if let Some((badge, frame, _, _)) = map.remove(id) {
                destroy.push((badge, frame));
            }
        }
        for (id, want_hidden) in hidden_changes {
            if let Some(e) = map.get_mut(&id) {
                if e.3 != want_hidden {
                    e.3 = want_hidden;
                    if e.0 != 0 {
                        visibility.push((e.0, !want_hidden));
                    }
                    if e.1 != 0 {
                        visibility.push((e.1, !want_hidden));
                    }
                }
            }
        }
    }
    for (badge, frame) in destroy {
        if badge != 0 { DestroyWindow(badge); }
        if frame != 0 { DestroyWindow(frame); }
    }
    for (h, show) in visibility {
        ShowWindow(h, if show { 4 } else { 0 }); // SW_SHOWNOACTIVATE / SW_HIDE
    }
    for (id, nx, ny) in moves {
        let entry = PIN_WINDOWS.lock().unwrap().get(&id).copied();
        if let Some((badge, frame, _, _)) = entry {
            if frame != 0 {
                // SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE
                SetWindowPos(frame, 0, nx, ny, 0, 0, 0x0001 | 0x0004 | 0x0010);
            }
            if badge != 0 {
                let mut br = win32::Rect::default();
                GetWindowRect(badge, &mut br);
                // 端反転も再計算する
                let (bx, by, flip_x, flip_y) =
                    pin_badge_placement(nx, ny, br.width(), br.height());
                SetWindowPos(badge, 0, bx, by, 0, 0, 0x0001 | 0x0004 | 0x0010);
                let changed = {
                    let mut map = PIN_WINDOWS.lock().unwrap();
                    match map.get_mut(&id) {
                        Some(e) if e.2 != (flip_x, flip_y) => {
                            e.2 = (flip_x, flip_y);
                            true
                        }
                        _ => false,
                    }
                };
                if changed {
                    InvalidateRect(badge, std::ptr::null(), 1);
                }
            }
        }
    }
}

pub(super) fn pin_window_hwnds() -> Vec<Hwnd> {
    PIN_WINDOWS
        .lock()
        .unwrap()
        .values()
        .flat_map(|e| [e.0, e.1])
        .collect()
}
