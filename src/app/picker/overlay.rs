//! 枠オーバーレイ・プレビュー枠・矩形選択。picker 本体 (mod.rs) から分割 (A1)。
//! 振る舞いは分割前と同一で、共有状態は mod.rs の static 群を使う

use super::*;

// ---------- 共有範囲の枠オーバーレイ ----------

pub(super) unsafe extern "system" fn frame_proc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize {
    // 塗りはクラスブラシ (枠色。sync_frame_brush が設定に合わせて
    // 差し替える) が担う。中身はリージョンで枠だけに
    // 抜いてあるので、DefWindowProc の背景消去だけで枠が描かれる
    DefWindowProcW(hwnd, msg, w, l)
}

/// 枠オーバーレイの塗り色を設定に合わせる。塗りは窓クラスの
/// 背景ブラシが担うので、色が変わっていたらクラスブラシを
/// 差し替える (古いブラシは破棄する)
/// フラッシュの点灯色 (枠色自体が白なら黒)
fn flash_color(base: u32) -> u32 {
    if base == 0x00FFFFFF {
        0x00000000
    } else {
        0x00FFFFFF
    }
}

/// COLORREF (0x00BBGGRR) 同士を t (0.0..=1.0) で補間する
fn blend_color(from: u32, to: u32, t: f32) -> u32 {
    let mut out = 0u32;
    for shift in [0, 8, 16] {
        let a = ((from >> shift) & 0xFF) as f32;
        let b = ((to >> shift) & 0xFF) as f32;
        out |= ((a + (b - a) * t).round() as u32) << shift;
    }
    out
}

/// カシャッのフェード時間 (白→枠色へ戻るまで)
const FLASH_FADE_MS: u64 = 300;

/// 今この瞬間に枠へ出す色 (F1)。カシャッのフェード中は
/// 白から枠色へ補間し、拒否点滅の点灯中は白、それ以外は
/// 枠色そのまま
pub(super) fn effective_frame_color() -> u32 {
    let base = *shared().frame_color.lock().unwrap();
    let fade_start = *FLASH_FADE_START.lock().unwrap();
    if let Some(start) = fade_start {
        let t = (start.elapsed().as_millis() as f32 / FLASH_FADE_MS as f32).min(1.0);
        return blend_color(flash_color(base), base, t);
    }
    if *FLASH_ON.lock().unwrap() {
        flash_color(base)
    } else {
        base
    }
}

/// 共有枠フラッシュを開始する (F1、GUI スレッド専用)。
/// 撮影 (カシャッ) は白へ一気に変えて枠色へゆっくり
/// フェードで戻し、拒否は白と枠色のカチカチ 2 回点滅。
/// 見た目で区別できるようにするための使い分け。連打で
/// チカチカしないよう種別ごとにクールダウンを置く。
/// 共有していないときは枠自体が出ていないので何もしない
pub(super) unsafe fn flash_start(hwnd: Hwnd, kind: usize) {
    if !shared().sharing.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let now = std::time::Instant::now();
    // 拒否は 120ms 間隔で点灯→消灯→点灯→消灯 (3 ティック)。
    // 撮影はフェードで、30ms 間隔のティックが補間を進める
    let (last, cooldown_ms, ticks, interval_ms) = if kind == FLASH_REFUSAL {
        (&FLASH_LAST_REFUSAL, 1_500, 3, 120)
    } else {
        (&FLASH_LAST_CAPTURE, 600, 0, 30)
    };
    {
        let mut last = last.lock().unwrap();
        if let Some(t) = *last {
            if now.duration_since(t) < std::time::Duration::from_millis(cooldown_ms) {
                return;
            }
        }
        *last = Some(now);
    }
    *FLASH_TICKS_LEFT.lock().unwrap() = ticks;
    if kind == FLASH_REFUSAL {
        *FLASH_FADE_START.lock().unwrap() = None;
        *FLASH_ON.lock().unwrap() = true;
    } else {
        *FLASH_ON.lock().unwrap() = false;
        *FLASH_FADE_START.lock().unwrap() = Some(now);
    }
    SetTimer(hwnd, 3, interval_ms, 0);
    update_frame();
}

/// フラッシュを即座に消して状態を戻す。共有停止時に呼ぶ
/// (止めてすぐ再開したときに白枠のまま始まらないように)
pub(super) unsafe fn flash_reset(hwnd: Hwnd) {
    KillTimer(hwnd, 3);
    *FLASH_ON.lock().unwrap() = false;
    *FLASH_TICKS_LEFT.lock().unwrap() = 0;
    *FLASH_FADE_START.lock().unwrap() = None;
}

/// フラッシュのティック (タイマ 3)。
/// 点灯/消灯を切り替え、残りが無くなったら通常色へ戻して
/// タイマを止める
pub(super) unsafe fn flash_tick(hwnd: Hwnd) {
    // カシャッのフェード中は補間を進め、終わったら止める。
    // ガードを if let のスクルーティニに置くとブロック末尾まで
    // 生きて、中の再 lock で自己デッドロックするので先に写す
    let fade_start = *FLASH_FADE_START.lock().unwrap();
    if let Some(start) = fade_start {
        if start.elapsed() >= std::time::Duration::from_millis(FLASH_FADE_MS) {
            *FLASH_FADE_START.lock().unwrap() = None;
            KillTimer(hwnd, 3);
        }
        update_frame();
        return;
    }
    let left = {
        let mut left = FLASH_TICKS_LEFT.lock().unwrap();
        *left = left.saturating_sub(1);
        *left
    };
    if left == 0 {
        *FLASH_ON.lock().unwrap() = false;
        KillTimer(hwnd, 3);
    } else {
        let mut on = FLASH_ON.lock().unwrap();
        *on = !*on;
    }
    update_frame();
}

pub(super) unsafe fn sync_frame_brush(fh: Hwnd) {
    let color = effective_frame_color();
    let mut applied = FRAME_COLOR_APPLIED.lock().unwrap();
    if *applied != Some(color) {
        let brush = CreateSolidBrush(color);
        // GCLP_HBRBACKGROUND = -10
        let old = SetClassLongPtrW(fh, -10, brush);
        if old != 0 && old != brush {
            DeleteObject(old);
        }
        *applied = Some(color);
        InvalidateRect(fh, std::ptr::null(), 1);
    }
}

/// 枠を現在の共有状態に合わせる (250ms タイマから定期的に呼ばれる)。
/// 共有窓の移動・リサイズに追随し、共有していないときと共有窓が
/// 最小化されているときは隠す (最小化中はそもそも何も撮れない)
pub(super) unsafe fn update_frame() {
    let fh = *FRAME_HWND.lock().unwrap();
    if fh == 0 {
        return;
    }
    sync_frame_brush(fh);
    let s = shared();
    let scope_now = s.scope.lock().unwrap().clone();
    let target: Option<win32::Rect> = if !s.sharing.load(std::sync::atomic::Ordering::Relaxed) {
        None
    } else if scope_now == "window" {
        match *s.shared_hwnd.lock().unwrap() {
            Some(h) if !win32::is_iconic(h) => win32::window_rect(h),
            _ => None,
        }
    } else if scope_now == "region" || scope_now == "monitor" {
        // 矩形/モニタモード: 枠は固定矩形そのもの (追随は不要だが、
        // 同じタイマ基盤に載せて表示だけ合わせる)
        s.fixed_scope_rect()
    } else {
        let (sw, sh) = win32::screen_size();
        Some(win32::Rect { left: 0, top: 0, right: sw, bottom: sh })
    };
    match target {
        None => {
            ShowWindow(fh, 0); // SW_HIDE
        }
        Some(r) => {
            let (w, h) = (r.width(), r.height());
            if w > 0 && h > 0 {
                let thick = frame::clamp_frame_width(*s.frame_width.lock().unwrap());
                // 窓のリージョンを「外枠 − 内側」にして中身を抜く。
                // リージョンの所有権は SetWindowRgn に移る
                let outer = CreateRectRgn(0, 0, w, h);
                if w > thick * 2 && h > thick * 2 {
                    let inner = CreateRectRgn(thick, thick, w - thick, h - thick);
                    CombineRgn(outer, outer, inner, 3); // RGN_DIFF
                    DeleteObject(inner);
                }
                SetWindowRgn(fh, outer, 1);
                // HWND_TOPMOST = -1 / SWP_NOACTIVATE | SWP_SHOWWINDOW
                SetWindowPos(fh, -1, r.left, r.top, w, h, 0x0010 | 0x0040);
            }
        }
    }
}

// ---------- 未共有時のプレビュー枠 (ドット線) ----------

pub(super) unsafe extern "system" fn preview_proc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize {
    match msg {
        WM_PAINT => {
            // 窓自体がドット矩形の形にリージョンで切り抜かれて
            // いる (update_preview が SetWindowRgn で設定する)
            // ので、ここではドット列の矩形だけを枠色で塗れば
            // よい。カラーキー透過は使わない: キー色に使って
            // いたマゼンタは枠色のプリセットにもあり、枠色 =
            // マゼンタでドットが全部透明になる事故があった
            // (v0.5.1)。ドットは「太さ x 太さ の四角を、太さ
            // 1 個分空けて」並べたもの: GDI の PS_DOT ペンは
            // 幅 1 でしか効かず、太くすると実線化してしまう
            // ため自前で塗る。太さは共有中の実線枠と共通設定
            // (持ち主の実機指摘: 1px のドット線は細すぎて
            // 見えない)。矩形の列挙はリージョン構築と共通
            // (frame::dot_rects) で、形を一致させる
            let mut ps = PaintStruct::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if hdc != 0 {
                let mut client = win32::Rect::default();
                GetClientRect(hwnd, &mut client);
                let (cw, ch) = (client.right, client.bottom);
                if cw > 0 && ch > 0 {
                    let s = shared();
                    let color = *s.frame_color.lock().unwrap();
                    let w = frame::clamp_frame_width(*s.frame_width.lock().unwrap());
                    let brush = CreateSolidBrush(color);
                    for &(left, top, right, bottom) in &frame::dot_rects(cw, ch, w) {
                        let seg = win32::Rect { left, top, right, bottom };
                        FillRect(hdc, &seg, brush);
                    }
                    DeleteObject(brush);
                }
                EndPaint(hwnd, &ps);
            }
            0
        }
        WM_DESTROY => {
            *PREVIEW_HWND.lock().unwrap() = 0;
            *PREVIEW_RGN_APPLIED.lock().unwrap() = None;
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

/// プレビュー窓のリージョンを、ドット矩形の和集合で作り直す。
/// 窓はドットの部分にしか存在しなくなるので、内側は素通しに
/// なり、枠色が何色でも (マゼンタ FF00FF でも) そのまま
/// 表示できる。リージョンの所有権は SetWindowRgn に移る
/// (作り直しのたびに OS が古い方を破棄する)
pub(super) unsafe fn apply_preview_region(ph: Hwnd, cw: i32, ch: i32, thick: i32) {
    let dots = frame::dot_rects(cw, ch, thick);
    if dots.is_empty() {
        // 空リージョン = 窓はどこにも存在しない
        SetWindowRgn(ph, CreateRectRgn(0, 0, 0, 0), 1);
        return;
    }
    let (l, t, r, b) = dots[0];
    let rgn = CreateRectRgn(l, t, r, b);
    for &(l, t, r, b) in &dots[1..] {
        let part = CreateRectRgn(l, t, r, b);
        CombineRgn(rgn, rgn, part, 2); // RGN_OR
        DeleteObject(part);
    }
    SetWindowRgn(ph, rgn, 1);
}

/// プレビュー枠を、ピッカーで選択中の候補に合わせる (250ms タイマ
/// から update_frame と一緒に呼ばれる)。共有中は実線の赤枠が
/// 出るのでプレビューは隠す。矩形選択オーバーレイの表示中も
/// 隠す。タブによらず常時表示するが、ピッカー窓自体が非表示
/// (×でトレイ常駐)・最小化のときは隠す。候補はモードごとに:
/// 窓リストの選択行 / モニタの選択 / 選択済みの自由矩形 /
/// 画面全体 (プライマリ画面)
pub(super) unsafe fn update_preview() {
    let ph = *PREVIEW_HWND.lock().unwrap();
    if ph == 0 {
        return;
    }
    let s = shared();
    let main = *MAIN_HWND.lock().unwrap();
    let target: Option<win32::Rect> = if main == 0
        || !win32::is_visible(main as i64)
        || win32::is_iconic(main as i64)
        || s.sharing.load(std::sync::atomic::Ordering::Relaxed)
        || *REGION_HWND.lock().unwrap() != 0
    {
        None
    } else {
        let checked = |id: i32| {
            SendMessageW(GetDlgItem(main, id), BM_GETCHECK as u32, 0, 0) == 1
        };
        if checked(ID_RADIO_WINDOW) {
            let sel = SendMessageW(GetDlgItem(main, ID_LIST), LB_GETCURSEL as u32, 0, 0);
            let picked = if sel >= 0 {
                s.picker_windows.lock().unwrap().get(sel as usize).copied()
            } else {
                None
            };
            match picked {
                // 最小化窓は矩形が画面外ダミーなので枠は出さない
                Some(h) if !win32::is_iconic(h) => win32::window_rect(h),
                _ => None,
            }
        } else if checked(ID_RADIO_MONITOR) {
            let sel = SendMessageW(GetDlgItem(main, ID_MONITOR_LIST), LB_GETCURSEL as u32, 0, 0);
            if sel >= 0 {
                s.picker_monitors
                    .lock()
                    .unwrap()
                    .get(sel as usize)
                    .map(|e| e.1)
            } else {
                None
            }
        } else if checked(ID_RADIO_REGION) {
            *s.shared_region.lock().unwrap()
        } else {
            let (sw, sh) = win32::screen_size();
            Some(win32::Rect { left: 0, top: 0, right: sw, bottom: sh })
        }
    };
    match target {
        Some(r) if r.width() > 0 && r.height() > 0 => {
            // 窓の大きさか太さが変わっていたら、先にリージョン
            // を作り直してから表示する (リージョンは窓座標
            // 基準なので、位置だけの移動では作り直さない)
            let thick = frame::clamp_frame_width(*s.frame_width.lock().unwrap());
            let key = (r.width(), r.height(), thick);
            let mut applied = PREVIEW_RGN_APPLIED.lock().unwrap();
            if *applied != Some(key) {
                apply_preview_region(ph, key.0, key.1, key.2);
                *applied = Some(key);
            }
            drop(applied);
            // HWND_TOPMOST = -1 / SWP_NOACTIVATE | SWP_SHOWWINDOW
            SetWindowPos(ph, -1, r.left, r.top, r.width(), r.height(), 0x0010 | 0x0040);
            InvalidateRect(ph, std::ptr::null(), 1);
        }
        _ => {
            ShowWindow(ph, 0); // SW_HIDE
        }
    }
}

// ---------- 矩形選択オーバーレイ (自由（矩形）モード) ----------

/// マウスメッセージの lparam からクライアント座標を取り出す
pub(super) fn mouse_client(l: isize) -> (i32, i32) {
    let x = (l & 0xFFFF) as i16 as i32;
    let y = ((l >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

/// ドラッグ中の 2 点 (スクリーン座標) から正規化した矩形を作る
pub(super) fn drag_rect() -> win32::Rect {
    let (sx, sy) = *DRAG_START.lock().unwrap();
    let (cx, cy) = *DRAG_CUR.lock().unwrap();
    win32::Rect {
        left: sx.min(cx),
        top: sy.min(cy),
        right: sx.max(cx),
        bottom: sy.max(cy),
    }
}

pub(super) unsafe fn paint_region_overlay(hwnd: Hwnd) {
    let mut ps = PaintStruct::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc == 0 {
        return;
    }
    let mut client = win32::Rect::default();
    GetClientRect(hwnd, &mut client);
    // 全面を暗く塗る (窓自体が半透明なので画面は透けて見える)
    let bg = CreateSolidBrush(0x00202020);
    FillRect(hdc, &client, bg);
    DeleteObject(bg);
    // 案内文 (プライマリ画面の左上。幕は仮想画面全体なので
    // 原点分ずらす)。ピン配置中は文言を出し分ける
    {
        let (ox, oy) = *REGION_ORIGIN.lock().unwrap();
        let font = *FONT.lock().unwrap();
        let old_font = if font != 0 { SelectObject(hdc, font) } else { 0 };
        SetBkMode(hdc, 1); // TRANSPARENT
        SetTextColor(hdc, *shared().callout_text.lock().unwrap());
        let text = if *PIN_MODE.lock().unwrap() {
            "クリックで点／ドラッグで矩形をピン留め（Esc でキャンセル）"
        } else {
            "ドラッグで共有範囲を選択（Esc でキャンセル）"
        };
        let mut tr = win32::Rect {
            left: px(16) - ox,
            top: px(12) - oy,
            right: px(640) - ox,
            bottom: px(40) - oy,
        };
        let wtext = wide(text);
        DrawTextW(hdc, wtext.as_ptr(), -1, &mut tr, 0);
        if old_font != 0 {
            SelectObject(hdc, old_font);
        }
    }
    if *DRAG_ON.lock().unwrap() {
        let (ox, oy) = *REGION_ORIGIN.lock().unwrap();
        let r = drag_rect();
        let local = win32::Rect {
            left: r.left - ox,
            top: r.top - oy,
            right: r.right - ox,
            bottom: r.bottom - oy,
        };
        // 選択範囲は少し明るく塗り、赤枠で囲む
        let fill = CreateSolidBrush(0x00404040);
        FillRect(hdc, &local, fill);
        DeleteObject(fill);
        let red = CreateSolidBrush(0x000000FF);
        let t = 3;
        let edges = [
            win32::Rect { left: local.left, top: local.top, right: local.right, bottom: local.top + t },
            win32::Rect { left: local.left, top: local.bottom - t, right: local.right, bottom: local.bottom },
            win32::Rect { left: local.left, top: local.top, right: local.left + t, bottom: local.bottom },
            win32::Rect { left: local.right - t, top: local.top, right: local.right, bottom: local.bottom },
        ];
        for e in &edges {
            FillRect(hdc, e, red);
        }
        DeleteObject(red);
        // サイズ表示 (ドラッグ中の目安)
        let font = *FONT.lock().unwrap();
        let old_font = if font != 0 { SelectObject(hdc, font) } else { 0 };
        SetBkMode(hdc, 1); // TRANSPARENT
        SetTextColor(hdc, *shared().callout_text.lock().unwrap());
        let text = format!("{}x{}", r.width(), r.height());
        let mut tr = win32::Rect {
            left: local.left + 8,
            top: local.top + 6,
            right: local.left + 308,
            bottom: local.top + 34,
        };
        let wtext = wide(&text);
        DrawTextW(hdc, wtext.as_ptr(), -1, &mut tr, 0);
        if old_font != 0 {
            SelectObject(hdc, old_font);
        }
    }
    EndPaint(hwnd, &ps);
}

pub(super) unsafe extern "system" fn region_proc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize {
    match msg {
        WM_PAINT => {
            paint_region_overlay(hwnd);
            0
        }
        WM_LBUTTONDOWN => {
            let (ox, oy) = *REGION_ORIGIN.lock().unwrap();
            let (x, y) = mouse_client(l);
            let pt = (x + ox, y + oy);
            *DRAG_START.lock().unwrap() = pt;
            *DRAG_CUR.lock().unwrap() = pt;
            *DRAG_ON.lock().unwrap() = true;
            SetCapture(hwnd);
            InvalidateRect(hwnd, std::ptr::null(), 1);
            0
        }
        WM_MOUSEMOVE => {
            if *DRAG_ON.lock().unwrap() {
                let (ox, oy) = *REGION_ORIGIN.lock().unwrap();
                let (x, y) = mouse_client(l);
                *DRAG_CUR.lock().unwrap() = (x + ox, y + oy);
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_LBUTTONUP => {
            if *PIN_MODE.lock().unwrap() {
                // 幕の上で押していない離し (トレイ/ボタン押下の
                // 離しタイミング等) では何もしない。前回の
                // DRAG_START/CUR で誤って置かないためのガード
                if !*DRAG_ON.lock().unwrap() {
                    return 0;
                }
                // ピン配置: 選択幕を先に消してから撮影する
                // (半透明幕が切り抜きに写り込まないように)
                *PIN_MODE.lock().unwrap() = false;
                *DRAG_ON.lock().unwrap() = false;
                ReleaseCapture();
                let start = *DRAG_START.lock().unwrap();
                let cur = *DRAG_CUR.lock().unwrap();
                DestroyWindow(hwnd);
                place_pin(start, cur);
                return 0;
            }
            let mut confirmed = false;
            if *DRAG_ON.lock().unwrap() {
                *DRAG_ON.lock().unwrap() = false;
                ReleaseCapture();
                let r = drag_rect();
                // あまりに小さい矩形は誤操作として扱い、前の選択を残す
                if r.width() >= 8 && r.height() >= 8 {
                    *shared().shared_region.lock().unwrap() = Some(r);
                    confirmed = true;
                }
            }
            DestroyWindow(hwnd);
            let main = *MAIN_HWND.lock().unwrap();
            if main != 0 {
                // w=1 は矩形確定 (キャンセル/小さすぎは投稿自体
                // しないか w=0。共有中の差し替え判定に使う)
                PostMessageW(main, WM_APP_REGION, if confirmed { 1 } else { 0 }, 0);
            }
            0
        }
        WM_RBUTTONDOWN => {
            // 右クリックはキャンセル (選択は変えない)
            *REGION_THEN_START.lock().unwrap() = false;
            *PIN_MODE.lock().unwrap() = false;
            *DRAG_ON.lock().unwrap() = false;
            DestroyWindow(hwnd);
            0
        }
        WM_KEYDOWN => {
            if w == 0x1B {
                // Esc はキャンセル (選択は変えない)
                *REGION_THEN_START.lock().unwrap() = false;
                *PIN_MODE.lock().unwrap() = false;
                *DRAG_ON.lock().unwrap() = false;
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            // Alt+F4 等で幕が閉じられてもピン配置モードを
            // 残さない (次の範囲選択がピン配置に化けるため)。
            // REGION_THEN_START は確定投稿 (WM_APP_REGION) が
            // 破棄後に届くのでここでは消さない
            *PIN_MODE.lock().unwrap() = false;
            *REGION_HWND.lock().unwrap() = 0;
            *shared().region_overlay_hwnd.lock().unwrap() = 0;
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

/// 矩形選択オーバーレイを仮想画面全体に出す。自プロセス＋
/// ツールウィンドウなので窓列挙 (自窓除外) には混ざらない
pub(super) unsafe fn begin_region_select() {
    // 通常の範囲選択として開く (ピン配置は呼び出し側が
    // 開いた後に PIN_MODE を立てる)
    *PIN_MODE.lock().unwrap() = false;
    if *REGION_HWND.lock().unwrap() != 0 {
        return;
    }
    let v = win32::virtual_screen_rect();
    if v.width() <= 0 || v.height() <= 0 {
        return;
    }
    *REGION_ORIGIN.lock().unwrap() = (v.left, v.top);
    *DRAG_ON.lock().unwrap() = false;
    let hwnd = CreateWindowExW(
        0x00000008 | 0x00080000 | 0x00000080, // WS_EX_TOPMOST | LAYERED | TOOLWINDOW
        wide("TouchCursorMCPRegion").as_ptr(),
        wide("").as_ptr(),
        0x80000000, // WS_POPUP
        v.left,
        v.top,
        v.width(),
        v.height(),
        0,
        0,
        GetModuleHandleW(std::ptr::null()),
        std::ptr::null_mut(),
    );
    if hwnd == 0 {
        return;
    }
    *REGION_HWND.lock().unwrap() = hwnd;
    *shared().region_overlay_hwnd.lock().unwrap() = hwnd as i64;
    SetLayeredWindowAttributes(hwnd, 0, 110, 0x00000002); // LWA_ALPHA
    ShowWindow(hwnd, 5);
    SetForegroundWindow(hwnd);
    SetFocus(hwnd);
    UpdateWindow(hwnd);
}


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
static CALLOUT_DATA: std::sync::LazyLock<Mutex<std::collections::HashMap<Hwnd, (String, String)>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));
/// ドラッグ中の吹き出し (hwnd, カーソルと窓左上の差分)
static CALLOUT_DRAG: Mutex<Option<(Hwnd, i32, i32)>> = Mutex::new(None);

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
fn callout_size(text: &str) -> (i32, i32) {
    let n = text.chars().count() as i32;
    let w = (px(160) + n * px(8)).clamp(px(200), px(400));
    let lines = ((n * px(13)) / (w - px(20))).max(1) + 1;
    let h = px(44) + lines * px(20);
    (w, h.clamp(px(80), px(180)))
}

pub(super) unsafe fn close_callout() {
    let all: Vec<(Hwnd, Hwnd)> = CALLOUTS.lock().unwrap().drain().map(|(_, v)| (v.bubble, v.frame)).collect();
    for (h, f) in all {
        if h != 0 { DestroyWindow(h); }
        if f != 0 { DestroyWindow(f); }
    }
}

pub(super) unsafe fn show_callout(req: CalloutRequest) {
    // 同じ人の既存があれば閉じてから (1人1個)
    let key = if req.label.is_empty() { "agent".to_string() } else { req.label.clone() };
    let prev = CALLOUTS.lock().unwrap().remove(&key).map(|e| (e.bubble, e.frame));
    if let Some((old, old_f)) = prev {
        if old != 0 { DestroyWindow(old); }
        if old_f != 0 { DestroyWindow(old_f); }
    }
    // 吹き出しは対象の右下、画面端では左/上へ寄せる簡易配置
    let (cw, ch) = callout_size(&req.text);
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
    CALLOUT_DATA.lock().unwrap().insert(hwnd, (key.clone(), req.text.clone()));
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

pub(super) unsafe extern "system" fn callout_frame_proc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize {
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

pub(super) unsafe extern "system" fn callout_proc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize {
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
            // 呼び出し元の名前ラベル (なりすまし防止。空なら myu)
            SetTextColor(hdc, *shared().callout_color.lock().unwrap());
            let mut lr = win32::Rect { left: px(10), top: px(6), right: rc.right - px(28), bottom: px(24) };
            let (lbl, _) = CALLOUT_DATA.lock().unwrap().get(&hwnd).cloned().unwrap_or_default();
            let label = wide(if lbl.is_empty() { "agent" } else { &lbl });
            DrawTextW(hdc, label.as_ptr(), -1, &mut lr, 0);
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
                *CALLOUT_DRAG.lock().unwrap() = Some((hwnd, pt.x - wr.left, pt.y - wr.top));
                SetCapture(hwnd);
            }
            0
        }
        WM_MOUSEMOVE => {
            let drag = *CALLOUT_DRAG.lock().unwrap();
            if let Some((h, dx, dy)) = drag {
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
            let mut drag = CALLOUT_DRAG.lock().unwrap();
            if drag.map(|(h, _, _)| h) == Some(hwnd) {
                *drag = None;
                drop(drag);
                ReleaseCapture();
            }
            0
        }
        WM_CAPTURECHANGED => {
            // キャプチャは既に移っているので ReleaseCapture は
            // 呼ばず状態だけ落とす (移った先を奪わないため)
            let mut drag = CALLOUT_DRAG.lock().unwrap();
            if drag.map(|(h, _, _)| h) == Some(hwnd) {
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
            if drag.map(|(h, _, _)| h) == Some(hwnd) {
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
pub(super) unsafe fn sync_callout_anchors() {
    let dragging = CALLOUT_DRAG.lock().unwrap().map(|(h, _, _)| h);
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

// ---------- ピン留め (逆コールアウト / get_pins) ----------

/// 選択オーバーレイがピン配置モードかどうか
static PIN_MODE: Mutex<bool> = Mutex::new(false);
/// ピン id → (バッジ窓, 強調枠窓, バッジの向き)。枠が無い
/// 点ピンは 0。向きは (flip_x, flip_y) で、バッジのどの角が
/// ピン座標に接するか (通常は左上、画面右端/下端では反転)
static PIN_WINDOWS: std::sync::LazyLock<Mutex<std::collections::HashMap<u32, (Hwnd, Hwnd, (bool, bool))>>> =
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
/// 表示中の吹き出し/強調枠を描き直させる (色変更の反映用)
pub(super) unsafe fn invalidate_callout_windows() {
    let hwnds: Vec<Hwnd> = CALLOUTS.lock().unwrap().values()
        .flat_map(|e| [e.bubble, e.frame]).collect();
    for h in hwnds {
        if h != 0 {
            InvalidateRect(h, std::ptr::null(), 1);
        }
    }
}

pub(super) unsafe fn invalidate_pin_windows() {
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
/// anchor 窓の最小化でピンバッジ/枠を隠しているか
static PIN_ANCHOR_HIDDEN: Mutex<bool> = Mutex::new(false);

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

/// callout_in_capture の切り替えを表示中の吹き出し/枠と
/// ピンバッジ/枠へ即反映する (WDA_NONE=0 で含める、
/// WDA_EXCLUDEFROMCAPTURE=0x11 で除外)
pub(super) unsafe fn apply_capture_affinity(on: bool) {
    let affinity = if on { 0 } else { 0x00000011 };
    let mut hwnds: Vec<Hwnd> = Vec::new();
    for e in CALLOUTS.lock().unwrap().values() {
        hwnds.push(e.bubble);
        hwnds.push(e.frame);
    }
    for e in PIN_WINDOWS.lock().unwrap().values() {
        hwnds.push(e.0);
        hwnds.push(e.1);
    }
    for h in hwnds {
        if h != 0 {
            SetWindowDisplayAffinity(h, affinity);
        }
    }
}

/// ピン配置モードを開始する (共有中のみ)。既存の矩形選択
/// オーバーレイを兼用し、クリック=点 / ドラッグ=矩形
pub(super) unsafe fn begin_pin_select(hwnd: Hwnd) {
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
pub(super) unsafe fn clear_all_pins(_hwnd: Hwnd) {
    *PIN_ANCHOR_HIDDEN.lock().unwrap() = false;
    let all: Vec<(Hwnd, Hwnd, (bool, bool))> = PIN_WINDOWS.lock().unwrap().drain().map(|(_, v)| v).collect();
    shared().clear_pins_data();
    for (badge, frame, _) in all {
        if badge != 0 { DestroyWindow(badge); }
        if frame != 0 { DestroyWindow(frame); }
    }
}

/// ピン 1 件を消す (バッジクリック)。ロック解放後に破棄する
unsafe fn remove_pin(id: u32) {
    let pair = PIN_WINDOWS.lock().unwrap().remove(&id);
    shared().pins.lock().unwrap().retain(|pin| pin.id != id);
    if let Some((badge, frame, _)) = pair {
        if badge != 0 { DestroyWindow(badge); }
        if frame != 0 { DestroyWindow(frame); }
    }
    log_line(&format!("pin #{} removed by owner", id));
}

/// 選択確定後のピン保存 (GUI スレッド)。選択幕は呼び出し側で
/// 破棄済み。範囲外・上限・撮影失敗は保存せず状態行で通知する
unsafe fn place_pin(start: (i32, i32), cur: (i32, i32)) {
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
    PIN_WINDOWS.lock().unwrap().insert(id, (badge, frame, (flip_x, flip_y)));
    if exclude {
        SetWindowDisplayAffinity(badge, 0x00000011);
    }
    SetLayeredWindowAttributes(badge, 0, 240, 0x00000002); // LWA_ALPHA
    ShowWindow(badge, 4);
    UpdateWindow(badge);
}

pub(super) unsafe extern "system" fn pin_frame_proc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize {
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

pub(super) unsafe extern "system" fn pin_proc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize {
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

/// ピンの anchor 追従 (250ms タイマから)。窓共有のピンだけが
/// 対象で、追うのは共有窓左上の平行移動・最小化・終了だけ。
/// 画像の再撮影はしない (crop_rect も同じ差分だけ平行移動)
pub(super) unsafe fn sync_pin_anchors() {
    let s = shared();
    // anchor 付きピンの共有窓 (全ピン共通のはず)
    let anchor = s.pins.lock().unwrap().iter()
        .find_map(|pin| pin.anchor_hwnd);
    let Some(ah) = anchor else {
        *PIN_ANCHOR_HIDDEN.lock().unwrap() = false;
        return;
    };
    // 1回だけ引いて使い回す (TOCTOU 回避)
    let Some(wr) = win32::window_rect(ah) else {
        // 共有窓が消えたらピンも全部消す
        clear_all_pins(*MAIN_HWND.lock().unwrap());
        return;
    };
    let windows: Vec<(u32, Hwnd, Hwnd)> = PIN_WINDOWS.lock().unwrap().iter()
        .map(|(id, e)| (*id, e.0, e.1)).collect();
    if win32::is_iconic(ah) {
        if !*PIN_ANCHOR_HIDDEN.lock().unwrap() {
            *PIN_ANCHOR_HIDDEN.lock().unwrap() = true;
            for (_, badge, frame) in &windows {
                if *badge != 0 { ShowWindow(*badge, 0); } // SW_HIDE
                if *frame != 0 { ShowWindow(*frame, 0); }
            }
        }
        return;
    }
    if *PIN_ANCHOR_HIDDEN.lock().unwrap() {
        *PIN_ANCHOR_HIDDEN.lock().unwrap() = false;
        for (_, badge, frame) in &windows {
            if *badge != 0 { ShowWindow(*badge, 4); } // SW_SHOWNOACTIVATE
            if *frame != 0 { ShowWindow(*frame, 4); }
        }
    }
    let dragging = PIN_DRAG.lock().unwrap().map(|d| d.id);
    // データ側を先に平行移動し、窓移動の材料を集める
    let mut moves: Vec<(u32, i32, i32)> = Vec::new();
    {
        let mut pins = s.pins.lock().unwrap();
        for pin in pins.iter_mut() {
            if pin.anchor_hwnd != Some(ah) || dragging == Some(pin.id) {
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
    for (id, nx, ny) in moves {
        let entry = PIN_WINDOWS.lock().unwrap().get(&id).copied();
        if let Some((badge, frame, _)) = entry {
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
