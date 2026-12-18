use super::super::*;

// ---------- callout (F9): 指差し吹き出し ----------

/// 吹き出し 1 件分。anchor_hwnd があるとき、強調枠 (と手動
/// ドラッグしていない吹き出し) がその窓の平行移動に追従する
#[derive(Clone, Copy)]
struct CalloutEntry {
    bubble: Hwnd,
    frame: Hwnd,
    anchor_hwnd: Option<i64>,
    /// 前回確認した anchor 窓の左上
    last_origin: (i32, i32),
    /// anchor 窓の最小化で隠しているか
    hidden: bool,
    /// 持ち主が吹き出しを手動ドラッグしたか (以降は枠だけ追従)
    user_dragged: bool,
}
static CALLOUTS: std::sync::LazyLock<Mutex<std::collections::HashMap<String, CalloutEntry>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));
static CALLOUT_DATA: std::sync::LazyLock<Mutex<std::collections::HashMap<Hwnd, (String, String, Option<(String, String)>)>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));
/// ドラッグ中の吹き出し (hwnd, カーソルと窓左上の差分 dx/dy, 開始カーソル座標 sx/sy)
static CALLOUT_DRAG: Mutex<Option<(Hwnd, i32, i32, i32, i32)>> = Mutex::new(None);

/// × ボタンの矩形 (クライアント座標)。描画と当たり判定で共用
fn callout_close_rect(rc: &win32::Rect) -> win32::Rect {
    win32::Rect { left: rc.right - px(24), top: px(4), right: rc.right - px(4), bottom: px(24) }
}

/// 吹き出しとペアの強調枠を両方閉じる。CALLOUTS から先に
/// 取り出してロックを離してから DestroyWindow する
/// (WM_DESTROY が同じロックを取るため再入デッドロック防止)
unsafe fn close_callout_pair(hwnd: Hwnd) {
    let pair = {
        let mut map = CALLOUTS.lock().unwrap();
        let key = map.iter().find(|(_, e)| e.bubble == hwnd || e.frame == hwnd).map(|(k, _)| k.clone());
        key.and_then(|k| map.remove(&k)).map(|e| (e.bubble, e.frame))
    };
    if let Some((h, f)) = pair {
        if h != 0 { DestroyWindow(h); }
        if f != 0 { DestroyWindow(f); }
    } else if hwnd != 0 {
        DestroyWindow(hwnd);
    }
}

/// 吹き出し窓の大きさ (テキストは折り返し)
/// 吹き出しサイズは文字数から自動決定 (短文は小さく)
fn callout_size(label: &str, text: &str) -> (i32, i32) {
    let n = text.chars().count() as i32;
    let ln = label.chars().count() as i32;
    let text_w = px(160) + n * px(8);
    // ラベル行は左余白 10px + 右の × ボタン領域 28px を除いた幅に収める
    let label_w = px(48) + ln * px(13);
    let w = text_w.max(label_w).clamp(px(200), px(400));
    let lines = ((n * px(13)) / (w - px(20))).max(1) + 1;
    let h = px(44) + lines * px(20);
    (w, h.clamp(px(80), px(180)))
}

pub(in crate::picker) unsafe fn close_callout() {
    let all: Vec<(Hwnd, Hwnd)> = CALLOUTS.lock().unwrap().drain().map(|(_, v)| (v.bubble, v.frame)).collect();
    for (h, f) in all {
        if h != 0 { DestroyWindow(h); }
        if f != 0 { DestroyWindow(f); }
    }
}

pub(in crate::picker) unsafe fn show_callout(req: CalloutRequest) {
    show_callout_inner(req, None);
}

/// F18: ask 通知用の callout 風表示を右下指定で出す（クリックで入力欄を開く）。
/// キー空間を `ask:<caller>` に分け、通常の指差し callout と衝突させない。
pub(in crate::picker) unsafe fn show_ask_callout(job_id: &str, caller: &str, question: &str) {
    let scope_rect = {
        let s = shared();
        s.fixed_scope_rect().or_else(|| s.shared_rect())
    };
    let (rx, ry) = match scope_rect {
        Some(r) => (r.right.saturating_sub(1), r.bottom.saturating_sub(1)),
        None => {
            let vx = GetSystemMetrics(76);
            let vy = GetSystemMetrics(77);
            let vw = GetSystemMetrics(78);
            let vh = GetSystemMetrics(79);
            (vx + vw - 1, vy + vh - 1)
        }
    };
    let req = CalloutRequest {
        x: rx,
        y: ry,
        w: 0,
        h: 0,
        text: touchcursor_mcp::ask::format_ask_callout_text(question),
        duration_ms: 0,
        label: touchcursor_mcp::ask::format_ask_callout_label(caller),
        anchor_hwnd: None,
    };
    show_callout_inner(req, Some((job_id.to_string(), caller.to_string())));
}

/// 指定 `job_id` を表示中の ask callout だけを閉じる (新しい job_id へ差し替わっていれば触らない)
pub(in crate::picker) unsafe fn close_ask_callout_for_job(job_id: &str, caller: &str) {
    let key = format!("ask:{}", caller);
    let prev = {
        let mut map = CALLOUTS.lock().unwrap();
        let matches = map.get(&key).map(|e| {
            CALLOUT_DATA
                .lock()
                .unwrap()
                .get(&e.bubble)
                .and_then(|d| d.2.as_ref())
                .map(|(jid, _)| jid == job_id)
                .unwrap_or(false)
        }).unwrap_or(false);
        if matches {
            map.remove(&key).map(|e| (e.bubble, e.frame))
        } else {
            None
        }
    };
    if let Some((old, old_f)) = prev {
        if old != 0 { DestroyWindow(old); }
        if old_f != 0 { DestroyWindow(old_f); }
    }
}

pub(in crate::picker) unsafe fn close_all_ask_callouts() {
    let keys: Vec<String> = CALLOUTS
        .lock()
        .unwrap()
        .keys()
        .filter(|k| k.starts_with("ask:"))
        .cloned()
        .collect();
    let mut pairs = Vec::new();
    {
        let mut map = CALLOUTS.lock().unwrap();
        for k in keys {
            if let Some(e) = map.remove(&k) {
                pairs.push((e.bubble, e.frame));
            }
        }
    }
    for (h, f) in pairs {
        if h != 0 { DestroyWindow(h); }
        if f != 0 { DestroyWindow(f); }
    }
}

unsafe fn show_callout_inner(req: CalloutRequest, ask_meta: Option<(String, String)>) {
    // 同じ人の既存があれば閉じてから (1人1個)
    let display_label = if req.label.is_empty() { "agent".to_string() } else { req.label.clone() };
    let key = match &ask_meta {
        Some((_, c)) => format!("ask:{}", c),
        None => display_label.clone(),
    };
    let prev = CALLOUTS.lock().unwrap().remove(&key).map(|e| (e.bubble, e.frame));
    if let Some((old, old_f)) = prev {
        if old != 0 { DestroyWindow(old); }
        if old_f != 0 { DestroyWindow(old_f); }
    }
    // 吹き出しは対象の右下、画面端では左/上へ寄せる簡易配置
    let (cw, ch) = callout_size(&display_label, &req.text);
    // 仮想画面 (マルチモニタ・負座標対応)
    let vx = GetSystemMetrics(76); // SM_XVIRTUALSCREEN
    let vy = GetSystemMetrics(77);
    let vw = GetSystemMetrics(78);
    let vh = GetSystemMetrics(79);
    // 吹き出しは枠の四隅のうち画面中央に近い側へ、隅に
    // 接する形で出す (指したいところに近い位置)
    let fw = if req.w > 0 { req.w } else { 0 };
    let fh = if req.h > 0 { req.h } else { 0 };
    // 吹き出しは共有枠の四隅 (内側) のうち、指差し枠に
    // 被らないものを枠に近い順に選ぶ。出る位置が固定され、
    // 枠の周辺が見える。共有矩形が取れないときは画面四隅
    let scope_rect = {
        let s = shared();
        s.fixed_scope_rect().or_else(|| s.shared_rect())
    };
    let (sx, sy, sw, sh) = match scope_rect {
        Some(r) => (r.left, r.top, r.width(), r.height()),
        None => (vx, vy, vw, vh),
    };
    let m = px(8);
    let corners = [
        (sx + m, sy + m),
        (sx + sw - cw - m, sy + m),
        (sx + m, sy + sh - ch - m),
        (sx + sw - cw - m, sy + sh - ch - m),
    ];
    let (fcx, fcy) = (req.x + fw / 2, req.y + fh / 2);
    let mut order: Vec<usize> = (0..4).collect();
    order.sort_by_key(|&i| {
        let (x, y) = corners[i];
        let dx = (x + cw / 2 - fcx) as i64;
        let dy = (y + ch / 2 - fcy) as i64;
        dx * dx + dy * dy
    });
    let overlaps_frame = |x: i32, y: i32| {
        fw > 0 && fh > 0 && x < req.x + fw && x + cw > req.x && y < req.y + fh && y + ch > req.y
    };
    let (mut bx, mut by) = corners[order[0]];
    for &i in &order {
        let (x, y) = corners[i];
        if !overlaps_frame(x, y) {
            bx = x;
            by = y;
            break;
        }
    }
    bx = bx.clamp(vx, (vx + vw - cw).max(vx));
    by = by.clamp(vy, (vy + vh - ch).max(vy));
    let hwnd = CreateWindowExW(
        // TOPMOST | LAYERED | NOACTIVATE | TOOLWINDOW
        // 本体はクリック透過しない (× で閉じる / ドラッグ移動)。
        // 強調枠の方は TRANSPARENT のまま対象操作を邪魔しない
        0x00000008 | 0x00080000 | 0x08000000 | 0x00000080,
        wide("TouchCursorMCPCallout").as_ptr(),
        wide("").as_ptr(),
        0x80000000, // WS_POPUP
        bx,
        by,
        cw,
        ch,
        0,
        0,
        GetModuleHandleW(std::ptr::null()),
        std::ptr::null_mut(),
    );
    if hwnd == 0 {
        return;
    }
    CALLOUT_DATA.lock().unwrap().insert(hwnd, (display_label.clone(), req.text.clone(), ask_meta));
    let last_origin = req.anchor_hwnd
        .and_then(win32::window_rect)
        .map(|r| (r.left, r.top))
        .unwrap_or((req.x, req.y));
    CALLOUTS.lock().unwrap().insert(key.clone(), CalloutEntry {
        bubble: hwnd, frame: 0, anchor_hwnd: req.anchor_hwnd,
        last_origin, hidden: false, user_dragged: false,
    });
    // キャプチャ除外: 人間には見えて screenshot には映らない
    if !*shared().callout_in_capture.lock().unwrap() {
        SetWindowDisplayAffinity(hwnd, 0x00000011); // WDA_EXCLUDEFROMCAPTURE
    }
    SetLayeredWindowAttributes(hwnd, 0, 240, 0x00000002); // LWA_ALPHA
    if req.duration_ms > 0 {
        SetTimer(hwnd, 1, req.duration_ms, 0);
    }
    ShowWindow(hwnd, 4); // SW_SHOWNOACTIVATE
    UpdateWindow(hwnd);
    // w/h があれば強調枠も出す (同じ寿命・キャプチャ除外)
    if req.w > 0 && req.h > 0 {
        let f = CreateWindowExW(
            0x00000008 | 0x00080000 | 0x00000020 | 0x08000000 | 0x00000080,
            wide("TouchCursorMCPCalloutFrame").as_ptr(),
            wide("").as_ptr(),
            0x80000000,
            req.x,
            req.y,
            req.w,
            req.h,
            0,
            0,
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null_mut(),
        );
        if f != 0 {
            if let Some(e) = CALLOUTS.lock().unwrap().get_mut(&key) { e.frame = f; }
            if !*shared().callout_in_capture.lock().unwrap() {
                SetWindowDisplayAffinity(f, 0x00000011);
            }
            SetLayeredWindowAttributes(f, 0, 255, 0x00000001); // LWA_COLORKEY: 黒=透明
            if req.duration_ms > 0 {
                SetTimer(f, 1, req.duration_ms, 0);
            }
            ShowWindow(f, 4);
            UpdateWindow(f);
        }
    }
}

pub(in crate::picker) unsafe extern "system" fn callout_frame_proc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize {
    match msg {
        WM_PAINT => {
            let mut ps = PaintStruct::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = win32::Rect::default();
            GetClientRect(hwnd, &mut rc);
            let black = CreateSolidBrush(0);
            FillRect(hdc, &rc, black);
            DeleteObject(black);
            let accent = CreateSolidBrush(*shared().callout_color.lock().unwrap());
            let width = frame::clamp_frame_width(*shared().callout_frame_width.lock().unwrap());
            for i in 0..width {
                let r = win32::Rect { left: rc.left + i, top: rc.top + i, right: rc.right - i, bottom: rc.bottom - i };
                FrameRect(hdc, &r, accent);
            }
            DeleteObject(accent);
            EndPaint(hwnd, &ps);
            0
        }
        WM_TIMER => {
            // 寿命はペア共通。先に発火した側が両方閉じる
            close_callout_pair(hwnd);
            0
        }
        WM_DESTROY => {
            for e in CALLOUTS.lock().unwrap().values_mut() {
                if e.frame == hwnd { e.frame = 0; }
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

pub(in crate::picker) unsafe extern "system" fn callout_proc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize {
    match msg {
        WM_PAINT => {
            let mut ps = PaintStruct::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = win32::Rect::default();
            GetClientRect(hwnd, &mut rc);
            // 背景: 濃いグレー、枠: アクセント色
            let bg = CreateSolidBrush(*shared().callout_bg.lock().unwrap());
            FillRect(hdc, &rc, bg);
            DeleteObject(bg);
            let accent = CreateSolidBrush(*shared().callout_color.lock().unwrap());
            FrameRect(hdc, &rc, accent);
            let rc2 = win32::Rect { left: rc.left + 1, top: rc.top + 1, right: rc.right - 1, bottom: rc.bottom - 1 };
            FrameRect(hdc, &rc2, accent);
            DeleteObject(accent);
            let font = *FONT.lock().unwrap();
            let old_font = if font != 0 { SelectObject(hdc, font) } else { 0 };
            SetBkMode(hdc, 1);
            // 呼び出し元の名前ラベル (なりすまし防止。空なら agent)
            SetTextColor(hdc, *shared().callout_color.lock().unwrap());
            let mut lr = win32::Rect { left: px(10), top: px(6), right: rc.right - px(28), bottom: px(24) };
            let (lbl, _, _) = CALLOUT_DATA.lock().unwrap().get(&hwnd).cloned().unwrap_or_default();
            let label = wide(if lbl.is_empty() { "agent" } else { &lbl });
            // DT_SINGLELINE | DT_END_ELLIPSIS
            DrawTextW(hdc, label.as_ptr(), -1, &mut lr, 0x0020 | 0x8000);
            SetTextColor(hdc, *shared().callout_text.lock().unwrap());
            let text = CALLOUT_DATA.lock().unwrap().get(&hwnd).map(|d| d.1.clone()).unwrap_or_default();
            let mut tr = win32::Rect { left: px(10), top: px(26), right: rc.right - px(10), bottom: rc.bottom - px(8) };
            let wtext = wide(&text);
            DrawTextW(hdc, wtext.as_ptr(), -1, &mut tr, 0x0010); // DT_WORDBREAK
            // 右上の × (常時表示。クリックでペアごと閉じる)
            let mut xr = callout_close_rect(&rc);
            let xtext = wide("×");
            // DT_CENTER | DT_VCENTER | DT_SINGLELINE
            DrawTextW(hdc, xtext.as_ptr(), -1, &mut xr, 0x0001 | 0x0004 | 0x0020);
            if old_font != 0 {
                SelectObject(hdc, old_font);
            }
            EndPaint(hwnd, &ps);
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = mouse_client(l);
            let mut rc = win32::Rect::default();
            GetClientRect(hwnd, &mut rc);
            let xr = callout_close_rect(&rc);
            if x >= xr.left && x < xr.right && y >= xr.top && y < xr.bottom {
                close_callout_pair(hwnd);
            } else {
                // ドラッグ開始 (強調枠はターゲット位置に残る)
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let mut wr = win32::Rect::default();
                GetWindowRect(hwnd, &mut wr);
                *CALLOUT_DRAG.lock().unwrap() = Some((hwnd, pt.x - wr.left, pt.y - wr.top, pt.x, pt.y));
                SetCapture(hwnd);
            }
            0
        }
        WM_MOUSEMOVE => {
            let drag = *CALLOUT_DRAG.lock().unwrap();
            if let Some((h, dx, dy, _, _)) = drag {
                if h == hwnd {
                    // 手動ドラッグした吹き出しは以降追従させない
                    // (強調枠だけが窓に追従する)
                    for e in CALLOUTS.lock().unwrap().values_mut() {
                        if e.bubble == hwnd { e.user_dragged = true; }
                    }
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    // SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE
                    SetWindowPos(hwnd, 0, pt.x - dx, pt.y - dy, 0, 0, 0x0001 | 0x0004 | 0x0010);
                }
            }
            0
        }
        WM_LBUTTONUP => {
            let drag_info = {
                let mut drag = CALLOUT_DRAG.lock().unwrap();
                if drag.map(|d| d.0) == Some(hwnd) {
                    drag.take()
                } else {
                    None
                }
            };
            if let Some((_, _, _, sx, sy)) = drag_info {
                ReleaseCapture();
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                if (pt.x - sx).abs() < 5 && (pt.y - sy).abs() < 5 {
                    let ask_meta = CALLOUT_DATA
                        .lock()
                        .unwrap()
                        .get(&hwnd)
                        .and_then(|d| d.2.clone());
                    if let Some((job_id, _caller)) = ask_meta {
                        let main = *MAIN_HWND.lock().unwrap();
                        open_ask_dialog_for_job(main, &job_id);
                    }
                }
            }
            0
        }
        WM_CAPTURECHANGED => {
            // キャプチャは既に移っているので ReleaseCapture は
            // 呼ばず状態だけ落とす (移った先を奪わないため)
            let mut drag = CALLOUT_DRAG.lock().unwrap();
            if drag.map(|d| d.0) == Some(hwnd) {
                *drag = None;
            }
            0
        }
        WM_TIMER => {
            close_callout_pair(hwnd);
            0
        }
        WM_DESTROY => {
            let mut drag = CALLOUT_DRAG.lock().unwrap();
            if drag.map(|d| d.0) == Some(hwnd) {
                *drag = None;
            }
            drop(drag);
            CALLOUT_DATA.lock().unwrap().remove(&hwnd);
            CALLOUTS.lock().unwrap().retain(|_, e| e.bubble != hwnd);
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}


/// anchor 窓への追従 (250ms タイマから)。追うのは窓左上の
/// 平行移動・最小化・終了だけ (リサイズやスクロールは追わない)。
/// 消去対象は Vec に集めてロック解放後に DestroyWindow する
pub(in crate::picker) unsafe fn sync_callout_anchors() {
    let dragging = CALLOUT_DRAG.lock().unwrap().map(|d| d.0);
    let mut destroy: Vec<(Hwnd, Hwnd)> = Vec::new();
    let mut moves: Vec<(Hwnd, i32, i32)> = Vec::new();
    let mut visibility: Vec<(Hwnd, bool)> = Vec::new();
    {
        let mut map = CALLOUTS.lock().unwrap();
        let mut gone: Vec<String> = Vec::new();
        for (key, e) in map.iter_mut() {
            let Some(ah) = e.anchor_hwnd else { continue };
            // 1回だけ引いて使い回す (確認と使用の間で窓が
            // 閉じると unwrap が panic する TOCTOU 回避)
            let Some(wr) = win32::window_rect(ah) else {
                gone.push(key.clone());
                continue;
            };
            if win32::is_iconic(ah) {
                if !e.hidden {
                    e.hidden = true;
                    visibility.push((e.bubble, false));
                    if e.frame != 0 { visibility.push((e.frame, false)); }
                }
                continue;
            }
            if e.hidden {
                e.hidden = false;
                visibility.push((e.bubble, true));
                if e.frame != 0 { visibility.push((e.frame, true)); }
            }
            let (dx, dy) = (wr.left - e.last_origin.0, wr.top - e.last_origin.1);
            if dx != 0 || dy != 0 {
                e.last_origin = (wr.left, wr.top);
                if e.frame != 0 {
                    moves.push((e.frame, dx, dy));
                }
                if !e.user_dragged && dragging != Some(e.bubble) {
                    moves.push((e.bubble, dx, dy));
                }
            }
        }
        for key in gone {
            if let Some(e) = map.remove(&key) {
                destroy.push((e.bubble, e.frame));
            }
        }
    }
    for (h, show) in visibility {
        if h != 0 {
            ShowWindow(h, if show { 4 } else { 0 }); // SW_SHOWNOACTIVATE / SW_HIDE
        }
    }
    for (h, dx, dy) in moves {
        let mut wr = win32::Rect::default();
        GetWindowRect(h, &mut wr);
        // SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE
        SetWindowPos(h, 0, wr.left + dx, wr.top + dy, 0, 0, 0x0001 | 0x0004 | 0x0010);
    }
    for (h, f) in destroy {
        if h != 0 { DestroyWindow(h); }
        if f != 0 { DestroyWindow(f); }
    }
}

/// 表示中の吹き出し/強調枠を描き直させる (色変更の反映用)
pub(in crate::picker) unsafe fn invalidate_callout_windows() {
    let hwnds: Vec<Hwnd> = CALLOUTS.lock().unwrap().values()
        .flat_map(|e| [e.bubble, e.frame]).collect();
    for h in hwnds {
        if h != 0 {
            InvalidateRect(h, std::ptr::null(), 1);
        }
    }
}

pub(super) fn callout_window_hwnds() -> Vec<Hwnd> {
    CALLOUTS
        .lock()
        .unwrap()
        .values()
        .flat_map(|e| [e.bubble, e.frame])
        .collect()
}
