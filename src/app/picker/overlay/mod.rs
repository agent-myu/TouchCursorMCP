//! 枠オーバーレイ・プレビュー枠・矩形選択。picker 本体 (mod.rs) から分割 (A1)。
//! 振る舞いは分割前と同一で、共有状態は mod.rs の static 群を使う

use super::*;

mod callout;
mod pin;

pub(super) use callout::*;
pub(super) use pin::*;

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

/// callout_in_capture の切り替えを表示中の吹き出し/枠と
/// ピンバッジ/枠へ即反映する (WDA_NONE=0 で含める、
/// WDA_EXCLUDEFROMCAPTURE=0x11 で除外)
pub(super) unsafe fn apply_capture_affinity(on: bool) {
    let affinity = if on { 0 } else { 0x00000011 };
    let mut hwnds = callout::callout_window_hwnds();
    hwnds.extend(pin::pin_window_hwnds());
    for h in hwnds {
        if h != 0 {
            SetWindowDisplayAffinity(h, affinity);
        }
    }
}
