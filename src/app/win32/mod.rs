//! Win32 の薄いラッパ: 画面キャプチャ、ウィンドウ列挙、入力注入。
//! ドメイン別サブモジュールに分け、ここから再エクスポートする
//! (呼び出し元の `win32::xxx` は従来どおり)。

#![allow(non_snake_case, dead_code)]

mod capture;
mod input;
mod process;
mod toast;
mod window;

pub use capture::*;
pub use input::*;
pub use process::*;
pub use toast::*;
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

/// ローカルタイムゾーンの UTC オフセット (分、東向き正: 例 JST = +540, EST = -300)。
/// Windows の `TIME_ZONE_INFORMATION.Bias` は `UTC = local + Bias` のため符号を反転する。
pub fn local_utc_offset_minutes() -> i32 {
    use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
    const TIME_ZONE_ID_STANDARD: u32 = 1;
    const TIME_ZONE_ID_DAYLIGHT: u32 = 2;
    const TIME_ZONE_ID_INVALID: u32 = u32::MAX;
    unsafe {
        let mut tzi = TIME_ZONE_INFORMATION::default();
        let id = GetTimeZoneInformation(&mut tzi);
        if id == TIME_ZONE_ID_INVALID {
            return 0;
        }
        let active_bias = match id {
            TIME_ZONE_ID_STANDARD => tzi.StandardBias,
            TIME_ZONE_ID_DAYLIGHT => tzi.DaylightBias,
            _ => 0,
        };
        tzi.Bias.saturating_add(active_bias).saturating_neg()
    }
}


/// 外部コマンド (`ssh-keyscan` / `ssh` / `icacls` / `cmd` 等) の stdout/stderr を
/// 文字化けせずに String へ変換する (#28)。
/// 1) OpenSSH が出す 8 進数エスケープ (`\202\273...`) を生バイトへ復元
/// 2) 妥当な UTF-8 ならそのまま返す
/// 3) UTF-8 でない場合は Windows の ANSI コードページ (CP_ACP: 日本語環境なら CP932) で変換する
pub fn decode_console_bytes(raw: &[u8]) -> String {
    let unescaped = touchcursor_mcp::shell::unescape_octal_bytes(raw);
    if let Ok(s) = std::str::from_utf8(&unescaped) {
        return s.to_string();
    }
    #[cfg(windows)]
    {
        extern "system" {
            fn MultiByteToWideChar(
                code_page: u32,
                dw_flags: u32,
                lp_multi_byte_str: *const u8,
                cb_multi_byte: i32,
                lp_wide_char_str: *mut u16,
                cch_wide_char: i32,
            ) -> i32;
        }
        const CP_ACP: u32 = 0;
        if let Ok(len) = i32::try_from(unescaped.len()) {
            if len > 0 {
                unsafe {
                    let needed = MultiByteToWideChar(
                        CP_ACP,
                        0,
                        unescaped.as_ptr(),
                        len,
                        std::ptr::null_mut(),
                        0,
                    );
                    if needed > 0 {
                        let mut wide = vec![0u16; needed as usize];
                        let written = MultiByteToWideChar(
                            CP_ACP,
                            0,
                            unescaped.as_ptr(),
                            len,
                            wide.as_mut_ptr(),
                            needed,
                        );
                        if written > 0 {
                            return String::from_utf16_lossy(&wide[..written as usize]);
                        }
                    }
                }
            }
        }
    }
    String::from_utf8_lossy(&unescaped).into_owned()
}
