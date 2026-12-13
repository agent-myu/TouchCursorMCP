//! Win32 の薄いラッパ: 画面キャプチャ、ウィンドウ列挙、入力注入。
//! ドメイン別サブモジュールに分け、ここから再エクスポートする
//! (呼び出し元の `win32::xxx` は従来どおり)。

#![allow(non_snake_case, dead_code)]

mod capture;
mod input;
mod process;
mod window;

pub use capture::*;
pub use input::*;
pub use process::*;
pub use window::*;

use std::ffi::c_void;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

pub type Hwnd = isize;

pub(super) fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 自前の Hwnd (isize) から windows クレートの HWND へ
pub(super) fn hwnd_of(h: Hwnd) -> HWND {
    HWND(h as *mut c_void)
}

/// windows クレートの HWND から自前の Hwnd (isize) へ
pub(super) fn hwnd_value(h: HWND) -> Hwnd {
    h.0 as isize
}

/// windows クレートの RECT から自前の Rect へ (レイアウトは同一)
pub(super) fn rect_from(r: RECT) -> Rect {
    Rect {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

/// 自前の Rect から windows クレートの RECT へ (レイアウトは同一)
pub(super) fn rect_to(r: &Rect) -> RECT {
    RECT {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn width(&self) -> i32 {
        self.right - self.left
    }
    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
    /// もう一方の矩形との交差部分。重なりが無ければ None
    pub fn intersect(&self, other: &Rect) -> Option<Rect> {
        let r = Rect {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        };
        if r.width() > 0 && r.height() > 0 {
            Some(r)
        } else {
            None
        }
    }
}

// Win32 の宣言・構造体・定数は windows クレートを使う (手書きの
// extern 宣言や #[repr(C)] 構造体は、型やアラインメントのズレが
// コンパイルエラーにならずサイレント UB になりやすいため)。
// このモジュールが他へ公開する型 (Hwnd = isize、Rect) と関数
// シグネチャは従来どおりで、変換はモジュール内部に閉じている

// ---------- DPI / 時刻 ----------

/// プロセスを Per-Monitor V2 の DPI 対応にする。スケーリング環境でも
/// GetWindowRect / BitBlt / SendInput の座標が仮想化されず、実ピクセルで
/// 一致するようにする。窓を作る前に (main の最初で) 呼ぶこと。
/// 既に設定済みなどの理由で失敗しても致命的ではないので結果は見ない
pub fn enable_dpi_awareness() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// ローカル時刻 "HH:MM:SS" (アクションログの時刻印用)
pub fn local_time_hms() -> String {
    unsafe {
        let t = GetLocalTime();
        format!("{:02}:{:02}:{:02}", t.wHour, t.wMinute, t.wSecond)
    }
}

/// ローカル日時 "YYYY-MM-DD HH:MM:SS" (crash.log の時刻印用)
pub fn local_datetime() -> String {
    unsafe {
        let t = GetLocalTime();
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
        )
    }
}

