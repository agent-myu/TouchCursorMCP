//! トレイアイコンの HICON 生成とキャッシュ（Win32 側）。
//!
//! 見た目は共有状態と連動する：共有中は枠色設定（`frame_color`）
//! の実線枠、待機中はグレーの破線枠、エラーは赤の実線枠、
//! 更新中はシアンの実線枠。ピクセル合成の純粋計算は lib の
//! `trayimg` が担い、ここはテンプレート PNG の埋め込み・
//! HICON 化・状態別キャッシュと、窓クラス用の静的アイコン
//! （埋め込み `.ico`）の用意だけを持つ。picker は状態変化の
//! タイミングでここの関数を呼ぶだけにする。

use std::ffi::c_void;
use std::sync::Mutex;

use touchcursor_mcp::trayimg;

use windows::core::BOOL;
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS,
    HGDIOBJ, RGBQUAD,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, DestroyIcon, HICON, ICONINFO};

// テンプレート一式（リポジトリ直下の assets/ から埋め込む）。
// 地は枠なしのコネクタ絵、マスクは枠の輝度（グレースケール）
const BASE_32: &[u8] = include_bytes!("../../assets/tray-base-32.png");
const BASE_64: &[u8] = include_bytes!("../../assets/tray-base-64.png");
const MASK_SOLID_32: &[u8] = include_bytes!("../../assets/tray-frame-mask-32.png");
const MASK_SOLID_64: &[u8] = include_bytes!("../../assets/tray-frame-mask-64.png");
const MASK_DASHED_32: &[u8] = include_bytes!("../../assets/tray-frame-dashed-mask-32.png");
const MASK_DASHED_64: &[u8] = include_bytes!("../../assets/tray-frame-dashed-mask-64.png");
/// 窓クラス・exe 用の静的アイコン（複数解像度の PNG 入り .ico）
const APP_ICO: &[u8] = include_bytes!("../../assets/icon.ico");

/// トレイの表示状態（picker の `tray_state_now` と番号を揃える）
pub const STATE_IDLE: i32 = 0;
pub const STATE_SHARING: i32 = 1;
pub const STATE_ERROR: i32 = 2;
pub const STATE_UPDATING: i32 = 3;
const STATE_COUNT: usize = 4;

/// 状態別に生成済みの HICON と、生成条件の控え。
/// 共有中アイコンは frame_color に依存するので、色が変わって
/// いたら作り直す。テンプレート寸法（32/64）も条件に含める
struct IconCache {
    icons: [isize; STATE_COUNT],
    sharing_color: u32,
    big: bool,
    initialized: bool,
}

static CACHE: Mutex<IconCache> = Mutex::new(IconCache {
    icons: [0; STATE_COUNT],
    sharing_color: 0,
    big: false,
    initialized: false,
});

/// 状態 → （合成色 RGB, 破線かどうか）。共有中だけ色が
/// frame_color（COLORREF）由来で、他は固定色
fn appearance(state: i32, frame_color: u32) -> ((u8, u8, u8), bool) {
    match state {
        STATE_SHARING => (trayimg::colorref_to_rgb(frame_color), false),
        STATE_ERROR => (trayimg::ERROR_RGB, false),
        STATE_UPDATING => (trayimg::UPDATING_RGB, false),
        _ => (trayimg::IDLE_RGB, true),
    }
}

/// RGBA ピクセル列から HICON を作る。DIB は上から下への並び
/// （biHeight 負）で、画素は BGRA 順に格納する。AND マスクは
/// アルファが半分未満の画素を透明として作る（32bpp の
/// アルファ付きアイコンでも、単色フォールバックで形が
/// 崩れないように）
unsafe fn hicon_from_rgba(w: u32, h: u32, rgba: &[u8]) -> isize {
    if w == 0 || h == 0 || rgba.len() < (w * h * 4) as usize {
        return 0;
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32), // 負 = 上から下への並び
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        bmiColors: [RGBQUAD::default(); 1],
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let dib = match CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0) {
        Ok(hbmp) => hbmp,
        Err(_) => return 0,
    };
    if bits.is_null() {
        let _ = DeleteObject(HGDIOBJ(dib.0));
        return 0;
    }
    let px = bits as *mut u32;
    for i in 0..(w * h) as usize {
        let (r, g, b, a) = (rgba[i * 4], rgba[i * 4 + 1], rgba[i * 4 + 2], rgba[i * 4 + 3]);
        *px.add(i) = ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | b as u32;
    }
    // AND マスク（1bpp、行は 32 ビット境界に揃える）
    let row_bytes = (((w + 31) / 32) * 4) as usize;
    let mut mask_bits = vec![0u8; row_bytes * h as usize];
    for y in 0..h as usize {
        for x in 0..w as usize {
            if rgba[(y * w as usize + x) * 4 + 3] < 128 {
                mask_bits[y * row_bytes + x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    let mask = CreateBitmap(w as i32, h as i32, 1, 1, Some(mask_bits.as_ptr() as *const c_void));
    if mask.0.is_null() {
        let _ = DeleteObject(HGDIOBJ(dib.0));
        return 0;
    }
    let ii = ICONINFO { fIcon: BOOL(1), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: dib };
    let hicon = CreateIconIndirect(&ii).map(|icon| icon.0 as isize).unwrap_or(0);
    let _ = DeleteObject(HGDIOBJ(mask.0));
    let _ = DeleteObject(HGDIOBJ(dib.0));
    hicon
}

/// 状態のアイコンを 1 つ生成する（キャッシュには入れない）
unsafe fn build_icon(state: i32, frame_color: u32, big: bool) -> isize {
    let (rgb, dashed) = appearance(state, frame_color);
    let (base, mask) = match (big, dashed) {
        (true, true) => (BASE_64, MASK_DASHED_64),
        (true, false) => (BASE_64, MASK_SOLID_64),
        (false, true) => (BASE_32, MASK_DASHED_32),
        (false, false) => (BASE_32, MASK_SOLID_32),
    };
    match trayimg::compose_icon_rgba(base, mask, rgb) {
        Some((w, h, rgba)) => hicon_from_rgba(w, h, &rgba),
        None => 0,
    }
}

/// キャッシュ済みの 1 状態分を破棄する（ロック保持中に呼ぶ）
fn destroy_cached(cache: &mut IconCache, state: i32) {
    let h = cache.icons[state as usize];
    if h != 0 {
        unsafe {
            let _ = DestroyIcon(HICON(h as *mut c_void));
        }
        cache.icons[state as usize] = 0;
    }
}

/// 状態に対応するトレイアイコンの HICON を返す（遅延生成＋
/// キャッシュ）。`big` はテンプレート寸法の選択（高 DPI なら
/// 64、通常は 32）で、途中で変わったら全状態を作り直す。
/// 共有中アイコンは frame_color が前回生成時と違えば作り直す
pub unsafe fn icon_for(state: i32, frame_color: u32, big: bool) -> isize {
    if !(0..STATE_COUNT as i32).contains(&state) {
        return 0;
    }
    let mut cache = CACHE.lock().unwrap();
    if !cache.initialized || cache.big != big {
        for s in 0..STATE_COUNT as i32 {
            destroy_cached(&mut cache, s);
        }
        cache.big = big;
        cache.initialized = true;
    }
    if state == STATE_SHARING && cache.icons[STATE_SHARING as usize] != 0 && cache.sharing_color != frame_color {
        destroy_cached(&mut cache, STATE_SHARING);
    }
    if cache.icons[state as usize] == 0 {
        let h = build_icon(state, frame_color, big);
        if h != 0 {
            cache.icons[state as usize] = h;
            if state == STATE_SHARING {
                cache.sharing_color = frame_color;
            }
        }
    }
    cache.icons[state as usize]
}

/// 共有中アイコンのキャッシュを破棄する。frame_color の変更を
/// 確定させたタイミング（picker の apply_frame_settings）で
/// 呼ばれ、次回 `icon_for` で新しい色で作り直される
pub fn invalidate_sharing() {
    let mut cache = CACHE.lock().unwrap();
    destroy_cached(&mut cache, STATE_SHARING);
}

/// `.ico` の中から希望寸法に一番近いエントリの PNG を取り出す。
/// エントリは全て PNG 圧縮（アセットの作り）。希望以上で最小の
/// ものを選び、無ければ最大のものを返す
fn pick_ico_entry(ico: &[u8], desired: u32) -> Option<&[u8]> {
    if ico.len() < 6 {
        return None;
    }
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    let mut best: Option<(u32, &[u8])> = None; // 希望以上で最小
    let mut largest: Option<(u32, &[u8])> = None; // 最大
    for i in 0..count {
        let e = 6 + i * 16;
        if e + 16 > ico.len() {
            break;
        }
        let w = if ico[e] == 0 { 256 } else { ico[e] as u32 };
        let size = u32::from_le_bytes([ico[e + 8], ico[e + 9], ico[e + 10], ico[e + 11]]) as usize;
        let off = u32::from_le_bytes([ico[e + 12], ico[e + 13], ico[e + 14], ico[e + 15]]) as usize;
        let data = ico.get(off..off + size)?;
        if largest.map_or(true, |(lw, _)| w > lw) {
            largest = Some((w, data));
        }
        if w >= desired && best.map_or(true, |(bw, _)| w < bw) {
            best = Some((w, data));
        }
    }
    best.or(largest).map(|(_, data)| data)
}

/// 窓クラス用の静的アイコン（メインの `icon.ico`）の HICON。
/// 生成はプロセスで 1 回だけ（クラスアイコンは終了まで使う
/// ので破棄しない）。`desired` は希望する一辺のピクセル数
pub unsafe fn window_icon(desired: u32) -> isize {
    static WINDOW_ICON: Mutex<isize> = Mutex::new(0);
    let mut cached = WINDOW_ICON.lock().unwrap();
    if *cached == 0 {
        if let Some(png) = pick_ico_entry(APP_ICO, desired) {
            if let Ok(img) = image::load_from_memory_with_format(png, image::ImageFormat::Png) {
                let rgba = img.to_rgba8();
                let (w, h) = rgba.dimensions();
                *cached = hicon_from_rgba(w, h, rgba.as_raw());
            }
        }
    }
    *cached
}
