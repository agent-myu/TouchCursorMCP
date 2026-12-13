//! Win32 の薄いラッパ: 画面キャプチャ、ウィンドウ列挙、入力注入。

#![allow(non_snake_case, dead_code)]

use std::ffi::c_void;

use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, HANDLE, HWND,
    INVALID_HANDLE_VALUE, LPARAM, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, EnumDisplayMonitors,
    GetDC, GetDIBits, GetMonitorInfoW, MonitorFromRect, ReleaseDC, SelectObject, BITMAPINFO,
    BITMAPINFOHEADER, CAPTUREBLT, DIB_RGB_COLORS, HDC, HGDIOBJ, HMONITOR, MONITORINFO,
    MONITORINFOEXW, MONITOR_DEFAULTTONEAREST, SRCCOPY,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_GENERIC_WRITE, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Console::{AllocConsole, FreeConsole, GetConsoleWindow, WriteConsoleW};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
    TH32CS_SNAPPROCESS,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcessId, OpenProcess, WaitForSingleObject, INFINITE,
    PROCESS_ACCESS_RIGHTS,
};
use windows::Win32::UI::Controls::{EM_REPLACESEL, EM_SCROLLCARET, EM_SETLIMITTEXT, EM_SETSEL};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::Ime::{ImmGetDefaultIMEWnd, IMC_SETOPENSTATUS};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL,
    MOUSEINPUT, MOUSE_EVENT_FLAGS, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, DeleteMenu, EnumWindows, FindWindowW, GetAncestor, GetForegroundWindow,
    GetSystemMenu, GetSystemMetrics, GetWindow, GetWindowLongW, GetWindowPlacement, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    MessageBoxW, PostMessageW, SendMessageTimeoutW, SendMessageW, SetForegroundWindow,
    SetWindowTextW, ShowWindow, GA_ROOTOWNER, GW_OWNER, GWL_EXSTYLE, IDOK, MB_ICONERROR,
    MB_ICONINFORMATION, MB_ICONQUESTION,
    MB_OK, MB_OKCANCEL,
    MF_BYCOMMAND, MONITORINFOF_PRIMARY, SC_CLOSE, SMTO_ABORTIFHUNG, SM_CXVIRTUALSCREEN,
    SM_CXSCREEN, SM_CYVIRTUALSCREEN, SM_CYSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    SW_RESTORE, SW_SHOW, WHEEL_DELTA, WINDOWPLACEMENT, WM_GETTEXTLENGTH, WM_IME_CONTROL,
    WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};

pub type Hwnd = isize;

/// 自前の Hwnd (isize) から windows クレートの HWND へ
fn hwnd_of(h: Hwnd) -> HWND {
    HWND(h as *mut c_void)
}

/// windows クレートの HWND から自前の Hwnd (isize) へ
fn hwnd_value(h: HWND) -> Hwnd {
    h.0 as isize
}

/// windows クレートの RECT から自前の Rect へ (レイアウトは同一)
fn rect_from(r: RECT) -> Rect {
    Rect {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

/// 自前の Rect から windows クレートの RECT へ (レイアウトは同一)
fn rect_to(r: &Rect) -> RECT {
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

// ---------- 入力注入 ----------
// INPUT / MOUSEINPUT / KEYBDINPUT と MOUSEEVENTF_* / KEYEVENTF_*
// 定数は windows クレートのものを使う (INPUT 系はレイアウトが
// 厳密に決まっているため、手書き union の置き換え効果が大きい)

/// SendInput で全部のイベントを挿入する。戻り値 (実際に挿入された
/// 件数) を確認し、部分挿入なら残りを bounded にリトライする。
/// それでも全部入らなければ Err (呼び出し側のツールが失敗として
/// 応答できるように)。部分挿入に気づけないと、type_text の末尾の
/// 文字が黙って落ちるようなことが起きる (v0.4.2)
fn send(inputs: &[INPUT]) -> Result<(), String> {
    let size = std::mem::size_of::<INPUT>() as i32;
    let total = inputs.len();
    let mut rest = inputs;
    let mut retries = 0;
    while !rest.is_empty() {
        let inserted = unsafe { SendInput(rest, size) } as usize;
        if inserted >= rest.len() {
            return Ok(());
        }
        rest = &rest[inserted.min(rest.len())..];
        retries += 1;
        if retries > 3 {
            return Err(format!(
                "SendInput inserted only {} of {} events",
                total - rest.len(),
                total
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    Ok(())
}

fn mouse(flags: MOUSE_EVENT_FLAGS, x: i32, y: i32, data: u32) -> INPUT {
    // 絶対座標は仮想デスクトップ全体 (全モニタを包含する矩形)
    // を基準に正規化し、MOUSEEVENTF_VIRTUALDESK を付ける。
    // プライマリ画面基準だと、左・上に置いたサブモニタ
    // (負座標) へのクリックやドラッグがずれる。単一モニタ
    // では仮想画面 = プライマリ画面なので従来と一致する。
    // 演算は i64 (x * 65535 が i32 では溢れるため)
    let vs = virtual_screen_rect();
    let (vw, vh) = (vs.width() as i64, vs.height() as i64);
    let ax = if vw > 1 {
        (((x as i64 - vs.left as i64) * 65535 + vw / 2) / (vw - 1)) as i32
    } else {
        0
    };
    let ay = if vh > 1 {
        (((y as i64 - vs.top as i64) * 65535 + vh / 2) / (vh - 1)) as i32
    } else {
        0
    };
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: ax,
                dy: ay,
                mouseData: data,
                dwFlags: flags | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

pub fn screen_size() -> (i32, i32) {
    unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
}

/// 仮想画面全体の矩形 (全モニタを包含する矩形、物理ピクセル)。
/// 矩形選択オーバーレイを全モニタに広げるために使う
pub fn virtual_screen_rect() -> Rect {
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        Rect {
            left: x,
            top: y,
            right: x + GetSystemMetrics(SM_CXVIRTUALSCREEN),
            bottom: y + GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    }
}

// ---------- モニタ列挙 ----------

#[derive(Debug, Clone, Copy)]
pub struct MonitorInfo {
    /// 1 始まりのモニタ番号 (列挙順)
    pub index: usize,
    /// モニタの矩形 (物理ピクセル。DPI 対応済みなので実画面と一致)
    pub rect: Rect,
    /// プライマリモニタか
    pub primary: bool,
}

static mut MONITORS: Vec<MonitorInfo> = Vec::new();

extern "system" fn monitor_enum_cb(
    monitor: HMONITOR,
    _hdc: HDC,
    _clip: *mut RECT,
    _data: LPARAM,
) -> BOOL {
    unsafe {
        let mut info: MONITORINFOEXW = std::mem::zeroed();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(monitor, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO).as_bool() {
            // static mut への参照を作らず、生ポインタ経由で触る
            // (static_mut_refs 警告を増やさないための既存方針)
            let monitors = std::ptr::addr_of_mut!(MONITORS);
            let index = (*monitors).len() + 1;
            (*monitors).push(MonitorInfo {
                index,
                rect: rect_from(info.monitorInfo.rcMonitor),
                primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
            });
        }
        BOOL(1)
    }
}

/// 矩形に最も近いモニタのワークエリア (タスクバー等を除いた領域)。
/// 窓の初期位置が画面外にはみ出さないよう寄せるために使う
pub fn work_area_for_rect(rect: &Rect) -> Option<Rect> {
    unsafe {
        let mon = MonitorFromRect(&rect_to(rect), MONITOR_DEFAULTTONEAREST);
        if mon.0.is_null() {
            return None;
        }
        let mut info: MONITORINFOEXW = std::mem::zeroed();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if !GetMonitorInfoW(mon, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO).as_bool() {
            return None;
        }
        Some(rect_from(info.monitorInfo.rcWork))
    }
}

/// 接続されているモニタの一覧 (列挙順に 1 から番号を振る)
pub fn list_monitors() -> Vec<MonitorInfo> {
    // ウィンドウ列挙と同じく、列挙中はロックする
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap();
    unsafe {
        *std::ptr::addr_of_mut!(MONITORS) = Vec::new();
        let _ = EnumDisplayMonitors(None, None, Some(monitor_enum_cb), LPARAM(0));
        (*std::ptr::addr_of!(MONITORS)).clone()
    }
}

pub fn mouse_move(x: i32, y: i32) -> Result<(), String> {
    send(&[mouse(MOUSEEVENTF_MOVE, x, y, 0)])
}

/// ボタン名から (押下, 離す) のマウスイベントフラグを引く
fn button_flags(button: &str) -> (MOUSE_EVENT_FLAGS, MOUSE_EVENT_FLAGS) {
    match button {
        "right" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        "middle" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        _ => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
    }
}

pub fn click(x: i32, y: i32, button: &str, double: bool) -> Result<(), String> {
    let (down, up) = button_flags(button);
    let once = [
        mouse(MOUSEEVENTF_MOVE, x, y, 0),
        mouse(down, x, y, 0),
        mouse(up, x, y, 0),
    ];
    send(&once)?;
    if double {
        std::thread::sleep(std::time::Duration::from_millis(60));
        send(&once)?;
    }
    Ok(())
}

/// ボタンを押したままにする (離すのは mouse_up)
pub fn mouse_down(x: i32, y: i32, button: &str) -> Result<(), String> {
    let (down, _) = button_flags(button);
    send(&[mouse(MOUSEEVENTF_MOVE, x, y, 0), mouse(down, x, y, 0)])
}

/// mouse_down で押したボタンを離す
pub fn mouse_up(x: i32, y: i32, button: &str) -> Result<(), String> {
    let (_, up) = button_flags(button);
    send(&[mouse(MOUSEEVENTF_MOVE, x, y, 0), mouse(up, x, y, 0)])
}

/// カーソルを動かさず、現在位置でボタンを離す (M-3)。
/// MOUSEEVENTF_MOVE も絶対座標フラグも付けないので、離す
/// 操作が範囲外へのカーソル移動を伴わない。共有停止時の
/// 自動解放と、範囲外 mouse_up の例外経路で使う
pub fn mouse_up_in_place(button: &str) -> Result<(), String> {
    let (_, up) = button_flags(button);
    send(&[INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: up,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }])
}

/// ドラッグ: 始点で押して、途中を刻みながら終点まで動かして離す。
/// 窓の移動・テキスト選択・ドラッグ&ドロップに使う。
/// 途中で失敗しても、押したボタンは必ず離す試みをしてから
/// エラーを返す (押されたまま残さない)
pub fn drag(x1: i32, y1: i32, x2: i32, y2: i32, button: &str) -> Result<(), String> {
    let (down, up) = button_flags(button);
    send(&[mouse(MOUSEEVENTF_MOVE, x1, y1, 0), mouse(down, x1, y1, 0)])?;
    // 補間は i64 で計算する (座標差 × steps が i32 で溢れない)
    let dist = ((x2 as i64 - x1 as i64).abs()).max((y2 as i64 - y1 as i64).abs());
    let steps = (dist / 24).clamp(4, 32);
    let mut result = Ok(());
    for i in 1..=steps {
        let x = (x1 as i64 + (x2 as i64 - x1 as i64) * i / steps) as i32;
        let y = (y1 as i64 + (y2 as i64 - y1 as i64) * i / steps) as i32;
        std::thread::sleep(std::time::Duration::from_millis(12));
        if let Err(e) = send(&[mouse(MOUSEEVENTF_MOVE, x, y, 0)]) {
            result = Err(e);
            break;
        }
    }
    let up_result = send(&[mouse(up, x2, y2, 0)]);
    result.and(up_result)
}

pub fn scroll(x: i32, y: i32, notches: i32) -> Result<(), String> {
    send(&[
        mouse(MOUSEEVENTF_MOVE, x, y, 0),
        mouse(
            MOUSEEVENTF_WHEEL,
            x,
            y,
            notches.saturating_mul(WHEEL_DELTA as i32) as u32,
        ),
    ])
}

fn key_event(vk: u16, scan: u16, up: bool, unicode: bool) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    if unicode {
        flags |= KEYEVENTF_UNICODE;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

// ---------- IME の一時クローズ (type_text 用) ----------

// IMC_GET* は windows クレートに収録がない (SET 系のみ) ため自前で持つ
const IMC_GETCONVERSIONMODE: usize = 0x0001;
const IMC_GETOPENSTATUS: usize = 0x0005;

/// IME 窓へ WM_IME_CONTROL を送り、応答値を返す。相手が応答しない
/// 場合に備えて SendMessageTimeoutW (2 秒) で送り、タイムアウトや
/// 失敗なら None (呼び出し側は「分からなかった」として続行する)
fn ime_control(ime_wnd: Hwnd, wparam: usize, lparam: isize) -> Option<isize> {
    unsafe {
        let mut result: usize = 0;
        let ok = SendMessageTimeoutW(
            hwnd_of(ime_wnd),
            WM_IME_CONTROL,
            WPARAM(wparam),
            LPARAM(lparam),
            SMTO_ABORTIFHUNG,
            2000,
            Some(&mut result),
        );
        if ok.0 == 0 {
            None
        } else {
            Some(result as isize)
        }
    }
}

/// フォアグラウンド窓に属する IME 窓。フォアグラウンド窓が無い、
/// または IME 窓が無い (IME を持たない窓) なら 0
fn foreground_ime_wnd() -> Hwnd {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return 0;
        }
        hwnd_value(ImmGetDefaultIMEWnd(fg))
    }
}

/// IME の状態の読み取り結果 (スナップショット)。読めなかった
/// 項目は None で、note に理由が入る。これは読み取り専用で、
/// IME の状態は一切変更しない (v0.4.3)
pub struct ImeStatus {
    /// IME が開いているか (IMC_GETOPENSTATUS)
    pub open: Option<bool>,
    /// 変換モードの生フラグ (IME_CMODE_*、IMC_GETCONVERSIONMODE)
    pub conversion_mode: Option<u32>,
    /// 読めなかった理由 (全部読めた場合は None)
    pub note: Option<String>,
}

/// フォアグラウンド窓の IME の状態を読む。IME 窓が無い窓
/// (コンソール窓など) や、IME 窓が応答しない場合は、エラーに
/// せず「読めなかった」として返す
pub fn ime_status() -> ImeStatus {
    let ime_wnd = foreground_ime_wnd();
    if ime_wnd == 0 {
        return ImeStatus {
            open: None,
            conversion_mode: None,
            note: Some("no IME window for the foreground window".into()),
        };
    }
    let open = ime_control(ime_wnd, IMC_GETOPENSTATUS, 0).map(|v| v != 0);
    let conversion_mode =
        ime_control(ime_wnd, IMC_GETCONVERSIONMODE, 0).map(|v| v as u32);
    let note = if open.is_none() || conversion_mode.is_none() {
        Some("the IME window did not respond".into())
    } else {
        None
    };
    ImeStatus {
        open,
        conversion_mode,
        note,
    }
}

/// Unicode 文字列をそのまま入力する。
///
/// 注入の前に対象窓の IME が開いていたら一時的に閉じ、注入後に
/// 元の開閉状態へ戻す。新しいメモ帳のような TSF 経由の窓では、
/// IME がひらがなモードで開いていると注入したカタカナが IME の
/// 未確定文字列として取り込まれ、ひらがなに変換されてしまう
/// (実機確認、v0.4.2)。IME の状態取得・変更に失敗しても注入は
/// 続行し、失敗の旨は note コールバックで呼び出し側 (ログ) へ
/// 伝える。自分が閉じた IME の復帰は、注入が失敗しても必ず試みる。
/// still_allowed が false になったら (共有停止) 即中断する
pub fn type_text(
    text: &str,
    note: &dyn Fn(&str),
    still_allowed: &dyn Fn() -> bool,
) -> Result<(), String> {
    // 自窓ガード (F14): 呼び出し側の確定チェック後に承認
    // ダイアログ等が前面へ出た場合も、自分の GUI へは打たない
    if is_own_window(foreground_window()) {
        return Err(
            "the foreground window is the TouchCursorMCP window itself; no input was sent".into(),
        );
    }
    // --- IME を一時的に閉じる ---
    let ime_wnd = foreground_ime_wnd();
    let mut closed_by_us = false;
    if ime_wnd != 0 {
        match ime_control(ime_wnd, IMC_GETOPENSTATUS, 0) {
            Some(status) if status != 0 => {
                // 開いている: 閉じて、閉じたことを再確認できた場合
                // だけ「自分が閉じた」と記録する
                if ime_control(ime_wnd, IMC_SETOPENSTATUS as usize, 0).is_some() {
                    match ime_control(ime_wnd, IMC_GETOPENSTATUS, 0) {
                        Some(0) => closed_by_us = true,
                        Some(_) => {
                            note("type_text: IME is still open after the close attempt; typing anyway")
                        }
                        None => {
                            note("type_text: could not confirm the IME closed; typing anyway")
                        }
                    }
                } else {
                    note("type_text: could not close the IME; typing anyway");
                }
            }
            Some(_) => {} // 閉じている: 何もしない
            None => note("type_text: could not query the IME state; typing anyway"),
        }
    }

    // --- 1 文字ずつ (down+up の組) 送る ---
    // 全文を 1 回の SendInput にまとめると、受け側 (TSF/IME) が
    // 末尾を取りこぼすことがあった (実機で 9 文字中 8 文字に
    // なった)。文字間に 3ms 空ける: 75 文字でも 1 秒に収まる
    let mut result = Ok(());
    let mut first = true;
    let total = text.chars().count();
    let mut typed = 0usize;
    for ch in text.chars() {
        // 共有が止まったら即中断する (M-2)。IME の復帰は
        // 下の共通経路で必ず行われる
        if !still_allowed() {
            result = Err(format!(
                "type_text aborted: sharing stopped ({} of {} chars typed)",
                typed, total
            ));
            break;
        }
        // 入力中に自窓が前面へ出たら、残りを自分の GUI へ
        // 打ち込まないよう即中断する (F14)
        if is_own_window(foreground_window()) {
            result = Err(format!(
                "type_text aborted: the TouchCursorMCP window came to the foreground ({} of {} chars typed)",
                typed, total
            ));
            break;
        }
        if !first {
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
        first = false;
        let mut buf = [0u16; 2];
        let mut inputs = Vec::with_capacity(4);
        for &unit in ch.encode_utf16(&mut buf).iter() {
            inputs.push(key_event(0, unit, false, true));
            inputs.push(key_event(0, unit, true, true));
        }
        if let Err(e) = send(&inputs) {
            result = Err(e);
            break;
        }
        typed += 1;
    }

    // --- 自分が閉じた IME を元に戻す (注入の成否によらず必ず) ---
    if closed_by_us {
        match ime_control(ime_wnd, IMC_SETOPENSTATUS as usize, 1) {
            Some(_) => {
                if let Some(0) = ime_control(ime_wnd, IMC_GETOPENSTATUS, 0) {
                    note("type_text: the IME did not reopen after typing");
                }
            }
            None => note("type_text: could not restore the IME state after typing"),
        }
    }
    result
}

const VK_KANJI: u16 = 0x19;

/// key_combo でスキャンコードを付けるのは半角/全角
/// (VK_KANJI) だけ。このキーは TSF／キーボードレイアウト層が
/// スキャンコードで処理するため、scan=0 では IME が切り替わ
/// らないことがある。それ以外のキーは従来どおり scan=0 で
/// 送る (挙動を変えない)
fn scan_code_of(vk: u16) -> u16 {
    if vk == VK_KANJI {
        unsafe { MapVirtualKeyW(VK_KANJI as u32, MAPVK_VK_TO_VSC) as u16 }
    } else {
        0
    }
}

/// "ctrl+l" "enter" "alt+tab" のような指定を押す
pub fn key_combo(spec: &str) -> Result<(), String> {
    // 自窓ガード (F14): 確定チェック後に自窓が前面へ出た
    // 場合も、自分の GUI へはキーを送らない
    if is_own_window(foreground_window()) {
        return Err(
            "the foreground window is the TouchCursorMCP window itself; no input was sent".into(),
        );
    }
    let parts: Vec<&str> = spec.split('+').map(|p| p.trim()).collect();
    let (mods, main) = parts.split_at(parts.len().saturating_sub(1));
    let mut vks: Vec<u16> = Vec::new();
    for m in mods {
        vks.push(vk_of(m).ok_or_else(|| format!("unknown key: {}", m))?);
    }
    let main_vk = vk_of(main[0]).ok_or_else(|| format!("unknown key: {}", main[0]))?;
    let mut inputs: Vec<INPUT> = vks
        .iter()
        .map(|&vk| key_event(vk, scan_code_of(vk), false, false))
        .collect();
    inputs.push(key_event(main_vk, scan_code_of(main_vk), false, false));
    inputs.push(key_event(main_vk, scan_code_of(main_vk), true, false));
    for &vk in vks.iter().rev() {
        inputs.push(key_event(vk, scan_code_of(vk), true, false));
    }
    send(&inputs)
}

fn vk_of(name: &str) -> Option<u16> {
    let n = name.to_ascii_lowercase();
    let vk = match n.as_str() {
        "ctrl" | "control" => 0x11,
        "alt" => 0x12,
        "shift" => 0x10,
        "win" | "meta" | "cmd" => 0x5B,
        "enter" | "return" => 0x0D,
        "tab" => 0x09,
        "esc" | "escape" => 0x1B,
        "space" => 0x20,
        "backspace" | "back" => 0x08,
        "delete" | "del" => 0x2E,
        "insert" => 0x2D,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" => 0x21,
        "pagedown" => 0x22,
        "up" => 0x26,
        "down" => 0x28,
        "left" => 0x25,
        "right" => 0x27,
        "kanji" | "hankaku" | "ime" => 0x19,
        _ => {
            if n.len() == 1 {
                let c = n.as_bytes()[0];
                if c.is_ascii_alphanumeric() {
                    return Some(c.to_ascii_uppercase() as u16);
                }
                return None;
            }
            if let Some(rest) = n.strip_prefix('f') {
                if let Ok(num) = rest.parse::<u16>() {
                    if (1..=12).contains(&num) {
                        return Some(0x70 + num - 1);
                    }
                }
            }
            return None;
        }
    };
    Some(vk)
}

// ---------- ウィンドウ列挙 ----------

#[derive(Debug, Clone)]
pub struct WindowInfo {
    pub hwnd: i64,
    pub title: String,
    pub rect: Rect,
    /// 最小化されているか (矩形は画面外ダミーで、撮ると真っ黒になる)
    pub minimized: bool,
}

static mut WINDOWS: Vec<WindowInfo> = Vec::new();

extern "system" fn enum_cb(hwnd: HWND, _param: LPARAM) -> BOOL {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        // クロークされている窓は見えていない幽霊 (UWP 系が二重に出る
        // 原因) なので除外する。最小化されている窓は一覧に出す
        let mut cloaked: u32 = 0;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut c_void,
            4,
        )
        .is_ok()
            && cloaked != 0
        {
            return BOOL(1);
        }
        // ツールウィンドウは対象外
        if GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0 {
            return BOOL(1);
        }
        // 自分 (TouchCursorMCP) の窓は対象外
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == GetCurrentProcessId() {
            return BOOL(1);
        }
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return BOOL(1);
        }
        let mut buf = vec![0u16; len as usize + 1];
        let got = GetWindowTextW(hwnd, &mut buf);
        if got <= 0 {
            return BOOL(1);
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return BOOL(1);
        }
        let rect = rect_from(rect);
        if rect.width() < 8 || rect.height() < 8 {
            return BOOL(1);
        }
        (*std::ptr::addr_of_mut!(WINDOWS)).push(WindowInfo {
            hwnd: hwnd_value(hwnd) as i64,
            title: String::from_utf16_lossy(&buf[..got as usize]),
            rect,
            minimized: IsIconic(hwnd).as_bool(),
        });
        BOOL(1)
    }
}

/// hwnd の現在の矩形 (窓が無くなっていたら None)
pub fn window_rect(hwnd: i64) -> Option<Rect> {
    unsafe {
        let h = hwnd_of(hwnd as Hwnd);
        let mut rect = RECT::default();
        if GetWindowRect(h, &mut rect).is_err() {
            return None;
        }
        let rect = rect_from(rect);
        if rect.width() <= 0 || rect.height() <= 0 {
            return None;
        }
        Some(rect)
    }
}

/// 窓が最小化されているか
pub fn is_iconic(hwnd: i64) -> bool {
    unsafe { IsIconic(hwnd_of(hwnd as Hwnd)).as_bool() }
}

/// 窓が表示されているか (非表示・トレイ常駐で隠れている間は false。
/// 最小化中は true のままなので、必要なら is_iconic と併用する)
pub fn is_visible(hwnd: i64) -> bool {
    unsafe { IsWindowVisible(hwnd_of(hwnd as Hwnd)).as_bool() }
}

/// 窓の「通常時」の矩形 (最小化されていても復元後の位置を返す)。
/// 最小化窓に対する scope 判定 (復元したら共有矩形と重なるか) に使う
pub fn window_normal_rect(hwnd: i64) -> Option<Rect> {
    unsafe {
        let mut placement = WINDOWPLACEMENT {
            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
            flags: windows::Win32::UI::WindowsAndMessaging::WINDOWPLACEMENT_FLAGS(0),
            showCmd: 0,
            ptMinPosition: POINT::default(),
            ptMaxPosition: POINT::default(),
            rcNormalPosition: RECT::default(),
        };
        if GetWindowPlacement(hwnd_of(hwnd as Hwnd), &mut placement).is_err() {
            return None;
        }
        let r = rect_from(placement.rcNormalPosition);
        if r.width() <= 0 || r.height() <= 0 {
            return None;
        }
        Some(r)
    }
}

/// 現在のフォアグラウンド窓の hwnd (無ければ 0)。
/// type_text / key の scope 強制 (C-1) で、入力先が共有範囲
/// 内の窓であることの確定チェックに使う
pub fn foreground_window() -> i64 {
    unsafe { hwnd_value(GetForegroundWindow()) as i64 }
}

/// 窓の所有者 (GW_OWNER) の hwnd (無ければ 0)。モーダル
/// ダイアログは所有者の一部として扱う判定に使う
pub fn window_owner(hwnd: i64) -> i64 {
    unsafe {
        match GetWindow(hwnd_of(hwnd as Hwnd), GW_OWNER) {
            Ok(owner) => hwnd_value(owner) as i64,
            Err(_) => 0,
        }
    }
}

/// 窓のルート所有者 (GA_ROOTOWNER) の hwnd (無ければ 0)。
/// 「名前を付けて保存 → 上書き確認」のようにモーダルが
/// ネストしても、1 ホップの GW_OWNER ではなく最上位の
/// 所有者まで辿って判定できる
pub fn root_owner(hwnd: i64) -> i64 {
    unsafe { hwnd_value(GetAncestor(hwnd_of(hwnd as Hwnd), GA_ROOTOWNER)) as i64 }
}

/// 窓へメッセージを投げる (PostMessageW の薄いラッパー)。
/// 投げられたら true。state のログキュー通知 (H-4) が使う
pub fn post_message(hwnd: isize, msg: u32, w: usize, l: isize) -> bool {
    unsafe { PostMessageW(Some(hwnd_of(hwnd)), msg, WPARAM(w), LPARAM(l)).is_ok() }
}

/// 窓を前面に出す。最小化されていたら復元してから前面へ。
/// 窓が存在すれば true (SetForegroundWindow はフォアグラウンド
/// ロックで失敗することがあるが、その場合も窓は復元・最前面化
/// されるので成否は窓の有無で見る)
pub fn activate_window(hwnd: i64) -> bool {
    unsafe {
        let h = hwnd_of(hwnd as Hwnd);
        let mut rect = RECT::default();
        if GetWindowRect(h, &mut rect).is_err() {
            return false;
        }
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        } else {
            let _ = ShowWindow(h, SW_SHOW);
        }
        let _ = BringWindowToTop(h);
        let _ = SetForegroundWindow(h);
        true
    }
}

/// コンソール窓 (アクションログの表示先) の表示/非表示。
/// 本体は Windows サブシステム exe で、起動時にはコンソール
/// 自体が作られない。表示は AllocConsole、非表示は
/// FreeConsole の対で行う (C10: コンソールサブシステム時代の
/// 「Windows Terminal のホスト窓を探して SW_HIDE する」方式は、
/// 非昇格だと既存 WT 窓へタブ相乗りしてタイトルの照合が外れる
/// うえ、タブ単位の非表示手段も無く、設計上の行き止まりだった)。
/// ログの履歴は state 側のリングバッファが保持し、AllocConsole
/// 直後に再送されるため「再表示で履歴ごと戻る」挙動は維持される
/// コンソールの割り当て/解放と書き込みを直列化するロック。
/// HTTP スレッドの console_write_line がハンドルを取った直後に
/// GUI スレッドが FreeConsole する、といった交差を防ぐ。
/// ロックの取得順は CONSOLE_LOCK → LOG_HISTORY (state 側) の
/// 一方向のみで、逆順は取らない (log_line は履歴のロックを
/// 保持したままコンソールへ書かない)
static CONSOLE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn set_console_visible(visible: bool) {
    let _guard = CONSOLE_LOCK.lock().unwrap();
    unsafe {
        let has_console = !GetConsoleWindow().0.is_null();
        if visible && !has_console {
            if AllocConsole().is_ok() {
                disable_console_close_button();
                // 履歴の再送もロック保持中に行い、別スレッドの
                // log_line と前後・重複しないようにする
                for line in crate::state::log_history_snapshot() {
                    console_write_line_inner(&line);
                }
            }
        } else if !visible && has_console {
            let _ = FreeConsole();
        }
    }
}

/// AllocConsole で出したコンソール窓の「×」を無効化する。
/// ×を押すと CTRL_CLOSE_EVENT で本体プロセスごと終了して
/// しまうため、閉じる操作はピッカーのチェック (FreeConsole)
/// に一本化する。Windows Terminal にハンドオフされた環境では
/// 擬似窓のシステムメニューが実窓に届かないことがあるが、
/// その場合の挙動は従来 (コンソール窓を閉じれば終了) と
/// 同じで、悪化はしない
fn disable_console_close_button() {
    unsafe {
        let h = GetConsoleWindow();
        if h.0.is_null() {
            return;
        }
        let menu = GetSystemMenu(h, false);
        if !menu.0.is_null() {
            let _ = DeleteMenu(menu, SC_CLOSE, MF_BYCOMMAND);
        }
    }
}

/// コンソールへ 1 行書く (コンソールが無いときは何もしない)。
/// Windows サブシステムでは標準出力ハンドルが無効で println!
/// の行き先が無いため、WriteConsoleW で UTF-16 のまま直接
/// 書く (コードページ変換を介さないので文字化けもしない)
pub fn console_write_line(text: &str) {
    let _guard = CONSOLE_LOCK.lock().unwrap();
    console_write_line_inner(text);
}

/// console_write_line の実体 (CONSOLE_LOCK を取得済みの側から呼ぶ)
fn console_write_line_inner(text: &str) {
    unsafe {
        // GetStdHandle は使わない: FreeConsole → AllocConsole の
        // 2 回目では標準出力ハンドルが解放済みコンソールを指した
        // まま更新されず、WriteConsoleW が無音で失敗する (実機で
        // 2 回目の再表示だけ履歴が出なかった)。CONOUT$ を都度
        // 開けば常に現在のコンソールを指す。ログの頻度では
        // 開閉コストは問題にならない
        let name: Vec<u16> = "CONOUT$".encode_utf16().chain([0]).collect();
        let Ok(h) = CreateFileW(
            PCWSTR(name.as_ptr()),
            FILE_GENERIC_WRITE.0,
            FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            Default::default(),
            None,
        ) else {
            return;
        };
        if h == INVALID_HANDLE_VALUE {
            return;
        }
        let units: Vec<u16> = format!("{text}\r\n").encode_utf16().collect();
        let mut written: u32 = 0;
        let _ = WriteConsoleW(h, &units, Some(&mut written), None);
        let _ = CloseHandle(h);
    }
}

/// 編集コントロールのテキスト上限 (文字数) を引き上げる。
/// EDIT の既定上限は約 32,767 文字で、ログタブのように延々と
/// 追記する用途では上限に達した時点で追記が無音で失敗する
/// (切り落としポリシー側の閾値 128KB には永遠に届かない)。
/// 作成直後に十分大きな値へ広げておくこと
pub fn set_edit_text_limit(hwnd: Hwnd, limit: usize) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let _ = SendMessageW(
            hwnd_of(hwnd),
            EM_SETLIMITTEXT,
            Some(WPARAM(limit)),
            Some(LPARAM(0)),
        );
    }
}

/// 編集コントロール (ピッカーの「ログ」タブ) の末尾にテキストを
/// 足す。EM_SETSEL で選択を末尾へ移してから EM_REPLACESEL で
/// 差し込む。呼び出しは GUI スレッドからだけ行う (H-4:
/// ワーカースレッドからの直接 SendMessage は、GUI が詰まると
/// 呼び出し側ごと止まるため、log_line はキュー＋通知方式に
/// 変えた)。最後に EM_SCROLLCARET で表示を末尾へ追随させる
pub fn append_edit_text(hwnd: Hwnd, text: &str) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let h = hwnd_of(hwnd);
        let len = SendMessageW(h, WM_GETTEXTLENGTH, Some(WPARAM(0)), Some(LPARAM(0))).0;
        let _ = SendMessageW(h, EM_SETSEL, Some(WPARAM(len as usize)), Some(LPARAM(len)));
        let _ = SendMessageW(
            h,
            EM_REPLACESEL,
            Some(WPARAM(0)),
            Some(LPARAM(wide_z(text).as_ptr() as isize)),
        );
        let _ = SendMessageW(h, EM_SCROLLCARET, Some(WPARAM(0)), Some(LPARAM(0)));
    }
}

/// 編集コントロールの文字数 (UTF-16 コード単位)。全文取得の
/// 前に、切り落としが要るかどうかを安く判定するために使う
pub fn edit_text_len(hwnd: Hwnd) -> isize {
    if hwnd == 0 {
        return 0;
    }
    unsafe {
        SendMessageW(
            hwnd_of(hwnd),
            WM_GETTEXTLENGTH,
            Some(WPARAM(0)),
            Some(LPARAM(0)),
        )
        .0
    }
}

/// 編集コントロールの全文を返す (切り落としの適用用)
pub fn edit_text(hwnd: Hwnd) -> String {
    if hwnd == 0 {
        return String::new();
    }
    unsafe {
        let h = hwnd_of(hwnd);
        let len = GetWindowTextLengthW(h);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let got = GetWindowTextW(h, &mut buf);
        if got <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..got as usize])
    }
}

/// 編集コントロールの全文を差し替える (切り落としの適用用)。
/// 差し替え後は選択が先頭へ戻るので、末尾へ移して表示も追随させる
pub fn set_edit_text(hwnd: Hwnd, text: &str) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let h = hwnd_of(hwnd);
        let _ = SetWindowTextW(h, PCWSTR(wide_z(text).as_ptr()));
        let len = SendMessageW(h, WM_GETTEXTLENGTH, Some(WPARAM(0)), Some(LPARAM(0))).0;
        let _ = SendMessageW(h, EM_SETSEL, Some(WPARAM(len as usize)), Some(LPARAM(len)));
        let _ = SendMessageW(h, EM_SCROLLCARET, Some(WPARAM(0)), Some(LPARAM(0)));
    }
}

/// hwnd のタイトル (取れなければ None)。ログ表示用
pub fn window_title(hwnd: i64) -> Option<String> {
    unsafe {
        let h = hwnd_of(hwnd as Hwnd);
        let len = GetWindowTextLengthW(h);
        if len <= 0 {
            return None;
        }
        let mut buf = vec![0u16; len as usize + 1];
        let got = GetWindowTextW(h, &mut buf);
        if got <= 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..got as usize]))
    }
}

/// hwnd の所有プロセス ID (取れなければ None)。ui_list の表示用
pub fn window_process_id(hwnd: i64) -> Option<u32> {
    unsafe {
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd_of(hwnd as Hwnd), Some(&mut pid));
        if pid == 0 {
            None
        } else {
            Some(pid)
        }
    }
}

/// hwnd が自プロセス (TouchCursorMCP) の窓かどうか (F14)
pub fn is_own_window(hwnd: i64) -> bool {
    hwnd != 0 && window_process_id(hwnd) == Some(std::process::id())
}

extern "system" fn point_hit_cb(hwnd: HWND, param: LPARAM) -> BOOL {
    unsafe {
        let candidates = &mut *(param.0 as *mut Vec<touchcursor_mcp::selfguard::HitCandidate>);
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return BOOL(1);
        }
        let mut cloaked: u32 = 0;
        let cloaked = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut c_void,
            4,
        )
        .is_ok()
            && cloaked != 0;
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        // 他プロセスの窓は、GetWindowRect に含まれる透明なドロップ
        // シャドウ領域を「覆っている」と誤判定しないよう、可視枠の
        // 矩形を優先する。自プロセスの窓は広めの GetWindowRect の
        // ままで安全側に倒す。取得に失敗したら元の矩形を使う。
        if pid != 0 && pid != std::process::id() {
            let mut frame = RECT::default();
            let ok = DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                &mut frame as *mut RECT as *mut c_void,
                std::mem::size_of::<RECT>() as u32,
            )
            .is_ok();
            if ok && frame.right > frame.left && frame.bottom > frame.top {
                rect = frame;
            }
        }
        candidates.push(touchcursor_mcp::selfguard::HitCandidate {
            process_id: pid,
            rect: (rect.left, rect.top, rect.right, rect.bottom),
            visible: IsWindowVisible(hwnd).as_bool(),
            minimized: IsIconic(hwnd).as_bool(),
            cloaked,
            click_through: GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 != 0,
        });
        BOOL(1)
    }
}

/// 点 (x, y) へのポインタ入力が自プロセスの窓に当たるかどうか
/// (F14)。EnumWindows は Z オーダー順 (手前から) に列挙するので、
/// その順のまま純粋ロジックへ渡し、最前面の受け手で判定する。
/// 共有枠・強調枠のようなクリック透過の自窓は受け手に数えない
pub fn point_hits_own_window(x: i32, y: i32) -> bool {
    let mut candidates: Vec<touchcursor_mcp::selfguard::HitCandidate> = Vec::new();
    let ok = unsafe {
        EnumWindows(
            Some(point_hit_cb),
            LPARAM(&mut candidates as *mut _ as isize),
        )
        .is_ok()
    };
    if !ok {
        // 列挙できなければ自窓でないと証明できないので安全側へ倒す
        return true;
    }
    touchcursor_mcp::selfguard::point_hits_own_window(&candidates, std::process::id(), x, y)
}

pub fn list_windows() -> Vec<WindowInfo> {
    // 複数スレッドから呼ばれるため、列挙中はロックする
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap();
    unsafe {
        WINDOWS = Vec::new();
        let _ = EnumWindows(Some(enum_cb), LPARAM(0));
        // static mut への参照を作らない (static_mut_refs 警告対策)
        (*std::ptr::addr_of!(WINDOWS)).clone()
    }
}

// ---------- キャプチャ ----------

/// 指定した矩形（スクリーン座標）を RGB ピクセルとして取る
pub fn capture_rect(rect: Rect) -> Result<(Vec<u8>, i32, i32), String> {
    let (w, h) = (rect.width(), rect.height());
    if w <= 0 || h <= 0 {
        return Err("empty rect".into());
    }
    unsafe {
        let screen = GetDC(None);
        if screen.0.is_null() {
            return Err("GetDC failed".into());
        }
        let mem = CreateCompatibleDC(Some(screen));
        if mem.0.is_null() {
            let _ = ReleaseDC(None, screen);
            return Err("CreateCompatibleDC failed".into());
        }
        let bmp = CreateCompatibleBitmap(screen, w, h);
        if bmp.0.is_null() {
            let _ = DeleteDC(mem);
            let _ = ReleaseDC(None, screen);
            return Err("CreateCompatibleBitmap failed".into());
        }
        let old = SelectObject(mem, HGDIOBJ(bmp.0));
        let ok = BitBlt(
            mem,
            0,
            0,
            w,
            h,
            Some(screen),
            rect.left,
            rect.top,
            SRCCOPY | CAPTUREBLT,
        );
        if ok.is_err() {
            let _ = SelectObject(mem, old);
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            let _ = DeleteDC(mem);
            let _ = ReleaseDC(None, screen);
            return Err("BitBlt failed".into());
        }
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // 上から下へ
            biPlanes: 1,
            biBitCount: 32,
            biCompression: 0,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        // 巨大矩形で確保サイズが溢れないよう checked で計算する
        let Some(bgra_len) = (w as usize)
            .checked_mul(h as usize)
            .and_then(|n| n.checked_mul(4))
        else {
            let _ = SelectObject(mem, old);
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            let _ = DeleteDC(mem);
            let _ = ReleaseDC(None, screen);
            return Err("rect too large".into());
        };
        let mut bgra = vec![0u8; bgra_len];
        let lines = GetDIBits(
            mem,
            bmp,
            0,
            h as u32,
            Some(bgra.as_mut_ptr() as *mut c_void),
            &mut info,
            DIB_RGB_COLORS,
        );
        let _ = SelectObject(mem, old);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(mem);
        let _ = ReleaseDC(None, screen);
        if lines == 0 {
            return Err("GetDIBits failed".into());
        }
        let pixels = (w as usize) * (h as usize);
        let mut rgb = vec![0u8; pixels * 3];
        for i in 0..pixels {
            rgb[i * 3] = bgra[i * 4 + 2];
            rgb[i * 3 + 1] = bgra[i * 4 + 1];
            rgb[i * 3 + 2] = bgra[i * 4];
        }
        Ok((rgb, w, h))
    }
}

// ---------- プロセス (親の確認と監視) ----------

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn message_box(text: &str, caption: &str) {
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR(wide_z(text).as_ptr()),
            PCWSTR(wide_z(caption).as_ptr()),
            MB_ICONINFORMATION,
        );
    }
}

/// OK/キャンセルの確認ボックス。OK が選ばれたら true
/// (MB_OKCANCEL | MB_ICONQUESTION、戻り値 IDOK)
pub fn confirm_box(hwnd: Hwnd, text: &str, caption: &str) -> bool {
    unsafe {
        MessageBoxW(
            Some(hwnd_of(hwnd)),
            PCWSTR(wide_z(text).as_ptr()),
            PCWSTR(wide_z(caption).as_ptr()),
            MB_OKCANCEL | MB_ICONQUESTION,
        ) == IDOK
    }
}

/// OK のみの情報ボックス (MB_OK | MB_ICONINFORMATION)
pub fn info_box(hwnd: Hwnd, text: &str, caption: &str) {
    unsafe {
        let _ = MessageBoxW(
            Some(hwnd_of(hwnd)),
            PCWSTR(wide_z(text).as_ptr()),
            PCWSTR(wide_z(caption).as_ptr()),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

/// OK のみのエラーボックス (MB_OK | MB_ICONERROR)
pub fn error_box(hwnd: Hwnd, text: &str, caption: &str) {
    unsafe {
        let _ = MessageBoxW(
            Some(hwnd_of(hwnd)),
            PCWSTR(wide_z(text).as_ptr()),
            PCWSTR(wide_z(caption).as_ptr()),
            MB_ICONERROR,
        );
    }
}

fn snapshot_processes() -> Vec<(u32, u32, String)> {
    // (pid, parent_pid, exe名)
    let mut out = Vec::new();
    unsafe {
        let snap = match CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            Ok(h) => h,
            Err(_) => return out,
        };
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let end = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(260);
                out.push((
                    entry.th32ProcessID,
                    entry.th32ParentProcessID,
                    String::from_utf16_lossy(&entry.szExeFile[..end]),
                ));
                entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// 親プロセスの (pid, exe名)
pub fn parent_process() -> Option<(u32, String)> {
    let me = unsafe { GetCurrentProcessId() };
    let procs = snapshot_processes();
    let parent_pid = procs.iter().find(|(pid, _, _)| *pid == me)?.1;
    procs
        .iter()
        .find(|(pid, _, _)| *pid == parent_pid)
        .map(|(pid, _, name)| (*pid, name.clone()))
}

/// 親プロセスが終わるまで待つ (親の終了 = 自分も終わる前提)。
/// OpenProcess が失敗しても即「親終了」とは決めつけない:
/// ERROR_ACCESS_DENIED (5) は親が居るのに権限差で開けない
/// (親が管理者権限で起動している等) 場合なので、間隔を空けて
/// 開き直し、開けたところから通常の監視に入る。親が本当に
/// 終われば、開き直しのどこかで ERROR_INVALID_PARAMETER (87)
/// になり、そちらは終了として扱う。従来は失敗 = 無言で監視を
/// 終えていた (お供が理由なく消える) ので、経緯はログに残す
pub fn wait_parent_exit(parent_pid: u32) {
    unsafe {
        let mut logged_denied = false;
        loop {
            // SYNCHRONIZE は windows クレートでは数値のまま
            // PROCESS_ACCESS_RIGHTS で渡す (名前付き定数がない)
            if let Ok(handle) = OpenProcess(PROCESS_ACCESS_RIGHTS(0x0010_0000), false, parent_pid)
            {
                let _ = WaitForSingleObject(handle, INFINITE);
                let _ = CloseHandle(handle);
                return;
            }
            let err = GetLastError();
            if err == ERROR_ACCESS_DENIED {
                // ERROR_ACCESS_DENIED: 親は生きている。監視を
                // 諦めず、少し待って開き直す
                if !logged_denied {
                    console_write_line(&format!(
                        "[TouchCursorMCP] cannot open parent process {} (access denied); retrying in background.",
                        parent_pid
                    ));
                    logged_denied = true;
                }
                std::thread::sleep(std::time::Duration::from_secs(5));
                continue;
            }
            console_write_line(&format!(
                "[TouchCursorMCP] cannot watch parent process {} (OpenProcess error {}); treating it as exited.",
                parent_pid, err.0
            ));
            return;
        }
    }
}

// ---------- 単一インスタンス (二重起動制限) ----------

/// 単一インスタンス用のミューテックスのハンドル。取得できたら
/// プロセス生存中ずっと保持する (閉じると制限が解けてしまう)。
/// 自己再起動 (更新の適用) のときだけ release_single_instance
/// で先に手放す
static INSTANCE_MUTEX: std::sync::Mutex<isize> = std::sync::Mutex::new(0);

/// 二重起動制限のミューテックスを取得する。true = 自分が
/// 最初のインスタンス。false = 既に別のインスタンスが居る
/// (その場合は呼び出し側が既存の窓を前面に出して終了する)。
/// 作成自体に失敗した場合は制限なしで起動を続ける方が安全
/// なので true を返す (制限は安全装置であり、起動の前提では
/// ないため)
pub fn acquire_single_instance() -> bool {
    unsafe {
        let name = wide_z("TouchCursorMCP-SingleInstance");
        let h = match CreateMutexW(None, false, PCWSTR(name.as_ptr())) {
            Ok(h) => h,
            Err(_) => return true,
        };
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(h);
            return false;
        }
        *INSTANCE_MUTEX.lock().unwrap() = h.0 as isize;
        true
    }
}

/// 保持中のミューテックスを手放す (自己再起動で後継プロセスが
/// 制限に引っかからないようにするため。TC のアップデート適用
/// と同じ手順)
pub fn release_single_instance() {
    let mut g = INSTANCE_MUTEX.lock().unwrap();
    if *g != 0 {
        unsafe {
            let _ = CloseHandle(HANDLE(*g as *mut c_void));
        }
        *g = 0;
    }
}

/// クラス名でトップレベル窓を探す (既存インスタンスの
/// ピッカーを前面に出すために使う)
pub fn find_window_by_class(class: &str) -> Hwnd {
    unsafe {
        FindWindowW(PCWSTR(wide_z(class).as_ptr()), PCWSTR::null())
            .map(hwnd_value)
            .unwrap_or(0)
    }
}

/// 窓を前面に出す。最小化されていたら復元する
pub fn bring_to_front(hwnd: Hwnd) {
    unsafe {
        let h = hwnd_of(hwnd);
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        } else {
            let _ = ShowWindow(h, SW_SHOW);
        }
        let _ = SetForegroundWindow(h);
    }
}

// ---------- クリップボード (F4) ----------
// windows クレートの feature を増やさず、picker 側と同じ
// 手書き FFI で済ませる。呼び出しは HTTP スレッドからで、
// OpenClipboard のオーナーは null (窓に紐付けない)

#[link(name = "user32")]
#[link(name = "kernel32")]
extern "system" {
    fn OpenClipboard(owner: isize) -> i32;
    fn CloseClipboard() -> i32;
    fn EmptyClipboard() -> i32;
    fn SetClipboardData(format: u32, mem: isize) -> isize;
    fn GetClipboardData(format: u32) -> isize;
    fn RegisterClipboardFormatW(name: *const u16) -> u32;
    fn GlobalAlloc(flags: u32, bytes: usize) -> isize;
    fn GlobalLock(mem: isize) -> *mut c_void;
    fn GlobalUnlock(mem: isize) -> i32;
    fn GlobalFree(mem: isize) -> isize;
    fn GlobalSize(mem: isize) -> usize;
}

const CF_UNICODETEXT: u32 = 13;
const GMEM_MOVEABLE: u32 = 0x0002;

/// OpenClipboard は他アプリ (エクスプローラや常駐ツール) が
/// 一瞬掴んでいることが多いので、少しだけ粘って開く
unsafe fn open_clipboard_retry() -> bool {
    for i in 0..5 {
        if OpenClipboard(0) != 0 {
            return true;
        }
        if i < 4 {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    false
}

/// クリップボードへテキストを入れる (CF_UNICODETEXT)。
/// secure のときは履歴・クラウド同期・監視から除外する
/// 形式も併記する (M-7 のトークンコピーと同じ)
pub fn clipboard_write_text(text: &str, secure: bool) -> Result<(), String> {
    unsafe {
        if !open_clipboard_retry() {
            return Err("clipboard is busy (another app holds it open)".into());
        }
        let result = (|| {
            EmptyClipboard();
            let wide_text: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let mem = GlobalAlloc(GMEM_MOVEABLE, wide_text.len() * 2);
            if mem == 0 {
                return Err("clipboard allocation failed".to_string());
            }
            let ptr = GlobalLock(mem) as *mut u16;
            if ptr.is_null() {
                GlobalFree(mem);
                return Err("clipboard allocation failed".to_string());
            }
            std::ptr::copy_nonoverlapping(wide_text.as_ptr(), ptr, wide_text.len());
            GlobalUnlock(mem);
            // SetClipboardData が成功したら所有権は OS へ移る
            if SetClipboardData(CF_UNICODETEXT, mem) == 0 {
                GlobalFree(mem);
                return Err("failed to set clipboard data".to_string());
            }
            if secure {
                for name in [
                    "ExcludeClipboardContentFromMonitorProcessing",
                    "CanIncludeInClipboardHistory",
                    "CanUploadClipboardDataToCloud",
                ] {
                    let format = RegisterClipboardFormatW(wide_z(name).as_ptr());
                    if format == 0 {
                        continue;
                    }
                    let mem = GlobalAlloc(GMEM_MOVEABLE, 4);
                    if mem == 0 {
                        continue;
                    }
                    let ptr = GlobalLock(mem) as *mut u32;
                    if ptr.is_null() {
                        GlobalFree(mem);
                        continue;
                    }
                    *ptr = 0;
                    GlobalUnlock(mem);
                    if SetClipboardData(format, mem) == 0 {
                        GlobalFree(mem);
                    }
                }
            }
            Ok(())
        })();
        CloseClipboard();
        result
    }
}

/// クリップボードのテキストを読む。テキストが無ければ
/// Ok(None)。max_chars を超える分は切り捨てて返す
/// (戻り値の bool は切り捨てたかどうか)
pub fn clipboard_read_text(max_chars: usize) -> Result<Option<(String, bool)>, String> {
    unsafe {
        if !open_clipboard_retry() {
            return Err("clipboard is busy (another app holds it open)".into());
        }
        let result = (|| {
            let mem = GetClipboardData(CF_UNICODETEXT);
            if mem == 0 {
                return Ok(None);
            }
            let size = GlobalSize(mem);
            let ptr = GlobalLock(mem) as *const u16;
            if ptr.is_null() {
                return Ok(None);
            }
            let units = size / 2;
            let slice = std::slice::from_raw_parts(ptr, units);
            let end = slice.iter().position(|&c| c == 0).unwrap_or(units);
            let truncated = end > max_chars;
            let mut cut = end.min(max_chars);
            // サロゲートペアの途中で切ると末尾に U+FFFD が
            // 混ざるので、高サロゲートで終わる場合は 1 単位戻す
            if truncated && cut > 0 && (0xD800..=0xDBFF).contains(&slice[cut - 1]) {
                cut -= 1;
            }
            let text = String::from_utf16_lossy(&slice[..cut]);
            GlobalUnlock(mem);
            Ok(Some((text, truncated)))
        })();
        CloseClipboard();
        result
    }
}
