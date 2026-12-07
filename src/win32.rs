//! Win32 の薄いラッパ: 画面キャプチャ、ウィンドウ列挙、入力注入。

#![allow(non_snake_case, dead_code)]

use std::ffi::c_void;

pub type Hwnd = isize;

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

#[repr(C)]
#[derive(Default)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
struct WindowPlacement {
    length: u32,
    flags: u32,
    show_cmd: u32,
    pt_min: Point,
    pt_max: Point,
    rc_normal: Rect,
}

#[repr(C)]
struct BitmapInfoHeader {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bit_count: u16,
    compression: u32,
    size_image: u32,
    x_pels_per_meter: i32,
    y_pels_per_meter: i32,
    clr_used: u32,
    clr_important: u32,
}

#[repr(C)]
struct BitmapInfo {
    header: BitmapInfoHeader,
    colors: [u32; 1],
}

const SRCCOPY: u32 = 0x00CC_0020;
const CAPTUREBLT: u32 = 0x4000_0000;

// MSVC では user32/gdi32 は自動リンクされないため明示する
// (GNU ターゲットでは既定でリンクされるので、ローカルの check では出ない)
#[link(name = "user32")]
#[link(name = "gdi32")]
extern "system" {
    fn GetDC(hwnd: Hwnd) -> isize;
    fn ReleaseDC(hwnd: Hwnd, hdc: isize) -> i32;
    fn CreateCompatibleDC(hdc: isize) -> isize;
    fn CreateCompatibleBitmap(hdc: isize, w: i32, h: i32) -> isize;
    fn SelectObject(hdc: isize, obj: isize) -> isize;
    fn DeleteObject(obj: isize) -> i32;
    fn DeleteDC(hdc: isize) -> i32;
    fn BitBlt(dst: isize, x: i32, y: i32, w: i32, h: i32, src: isize, sx: i32, sy: i32, rop: u32) -> i32;
    fn GetDIBits(hdc: isize, bmp: isize, start: u32, lines: u32, bits: *mut c_void, info: *mut BitmapInfo, usage: u32) -> i32;
    fn GetSystemMetrics(index: i32) -> i32;
    fn EnumDisplayMonitors(hdc: isize, clip: *const Rect, proc_: isize, data: isize) -> i32;
    fn GetMonitorInfoW(monitor: isize, info: *mut MonitorInfoExW) -> i32;
    fn MonitorFromRect(rect: *const Rect, flags: u32) -> isize;
    fn EnumWindows(proc_: isize, param: isize) -> i32;
    fn IsWindowVisible(hwnd: Hwnd) -> i32;
    fn IsIconic(hwnd: Hwnd) -> i32;
    fn GetWindowTextW(hwnd: Hwnd, text: *mut u16, max: i32) -> i32;
    fn GetWindowTextLengthW(hwnd: Hwnd) -> i32;
    fn GetWindowRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
    fn GetWindowLongW(hwnd: Hwnd, index: i32) -> i32;
    fn GetWindowThreadProcessId(hwnd: Hwnd, pid: *mut u32) -> u32;
    fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
    fn SetForegroundWindow(hwnd: Hwnd) -> i32;
    fn BringWindowToTop(hwnd: Hwnd) -> i32;
    fn GetWindowPlacement(hwnd: Hwnd, placement: *mut WindowPlacement) -> i32;
    fn SetWindowTextW(hwnd: Hwnd, text: *const u16) -> i32;
    fn SendMessageW(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> isize;
    fn SendInput(count: u32, inputs: *const Input, size: i32) -> u32;
    fn MapVirtualKeyW(code: u32, map_type: u32) -> u32;
    fn SetProcessDpiAwarenessContext(ctx: isize) -> i32;
    fn GetForegroundWindow() -> Hwnd;
    fn SendMessageTimeoutW(
        hwnd: Hwnd,
        msg: u32,
        wparam: usize,
        lparam: isize,
        flags: u32,
        timeout: u32,
        result: *mut usize,
    ) -> isize;
}

#[link(name = "imm32")]
extern "system" {
    fn ImmGetDefaultIMEWnd(hwnd: Hwnd) -> Hwnd;
}

#[link(name = "dwmapi")]
extern "system" {
    fn DwmGetWindowAttribute(hwnd: Hwnd, attr: u32, value: *mut c_void, size: u32) -> i32;
}

// ---------- DPI / 時刻 ----------

/// プロセスを Per-Monitor V2 の DPI 対応にする。スケーリング環境でも
/// GetWindowRect / BitBlt / SendInput の座標が仮想化されず、実ピクセルで
/// 一致するようにする。窓を作る前に (main の最初で) 呼ぶこと。
/// 既に設定済みなどの理由で失敗しても致命的ではないので結果は見ない
pub fn enable_dpi_awareness() {
    // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 = -4
    unsafe {
        let _ = SetProcessDpiAwarenessContext(-4);
    }
}

#[repr(C)]
#[derive(Default)]
struct SystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    millis: u16,
}

/// ローカル時刻 "HH:MM:SS" (アクションログの時刻印用)
pub fn local_time_hms() -> String {
    unsafe {
        let mut t = SystemTime::default();
        GetLocalTime(&mut t);
        format!("{:02}:{:02}:{:02}", t.hour, t.minute, t.second)
    }
}

// ---------- 入力注入 ----------

#[repr(C)]
#[derive(Clone, Copy)]
struct MouseInput {
    dx: i32,
    dy: i32,
    mouse_data: u32,
    flags: u32,
    time: u32,
    extra_info: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct KeybdInput {
    vk: u16,
    scan: u16,
    flags: u32,
    time: u32,
    extra_info: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
union InputUnion {
    mi: MouseInput,
    ki: KeybdInput,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Input {
    kind: u32,
    u: InputUnion,
}

const INPUT_MOUSE: u32 = 0;
const INPUT_KEYBOARD: u32 = 1;
const MOUSEEVENTF_MOVE: u32 = 0x0001;
const MOUSEEVENTF_LEFTDOWN: u32 = 0x0002;
const MOUSEEVENTF_LEFTUP: u32 = 0x0004;
const MOUSEEVENTF_RIGHTDOWN: u32 = 0x0008;
const MOUSEEVENTF_RIGHTUP: u32 = 0x0010;
const MOUSEEVENTF_MIDDLEDOWN: u32 = 0x0020;
const MOUSEEVENTF_MIDDLEUP: u32 = 0x0040;
const MOUSEEVENTF_WHEEL: u32 = 0x0800;
const MOUSEEVENTF_VIRTUALDESK: u32 = 0x4000;
const MOUSEEVENTF_ABSOLUTE: u32 = 0x8000;
const KEYEVENTF_KEYUP: u32 = 0x0002;
const KEYEVENTF_UNICODE: u32 = 0x0004;
const WHEEL_DELTA: i32 = 120;

/// SendInput で全部のイベントを挿入する。戻り値 (実際に挿入された
/// 件数) を確認し、部分挿入なら残りを bounded にリトライする。
/// それでも全部入らなければ Err (呼び出し側のツールが失敗として
/// 応答できるように)。部分挿入に気づけないと、type_text の末尾の
/// 文字が黙って落ちるようなことが起きる (v0.4.2)
fn send(inputs: &[Input]) -> Result<(), String> {
    let size = std::mem::size_of::<Input>() as i32;
    let total = inputs.len();
    let mut rest = inputs;
    let mut retries = 0;
    while !rest.is_empty() {
        let inserted = unsafe { SendInput(rest.len() as u32, rest.as_ptr(), size) } as usize;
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

fn mouse(flags: u32, x: i32, y: i32, data: u32) -> Input {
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
    Input {
        kind: INPUT_MOUSE,
        u: InputUnion {
            mi: MouseInput {
                dx: ax,
                dy: ay,
                mouse_data: data,
                flags: flags | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                time: 0,
                extra_info: 0,
            },
        },
    }
}

pub fn screen_size() -> (i32, i32) {
    unsafe { (GetSystemMetrics(0), GetSystemMetrics(1)) }
}

/// 仮想画面全体の矩形 (全モニタを包含する矩形、物理ピクセル)。
/// 矩形選択オーバーレイを全モニタに広げるために使う
pub fn virtual_screen_rect() -> Rect {
    unsafe {
        let x = GetSystemMetrics(76); // SM_XVIRTUALSCREEN
        let y = GetSystemMetrics(77); // SM_YVIRTUALSCREEN
        Rect {
            left: x,
            top: y,
            right: x + GetSystemMetrics(78), // SM_CXVIRTUALSCREEN
            bottom: y + GetSystemMetrics(79), // SM_CYVIRTUALSCREEN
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

#[repr(C)]
struct MonitorInfoExW {
    size: u32,
    monitor: Rect,
    work: Rect,
    flags: u32,
    device: [u16; 32],
}

static mut MONITORS: Vec<MonitorInfo> = Vec::new();

extern "system" fn monitor_enum_cb(monitor: isize, _hdc: isize, _clip: *mut Rect, _data: isize) -> i32 {
    unsafe {
        let mut info = MonitorInfoExW {
            size: std::mem::size_of::<MonitorInfoExW>() as u32,
            monitor: Rect::default(),
            work: Rect::default(),
            flags: 0,
            device: [0; 32],
        };
        if GetMonitorInfoW(monitor, &mut info) != 0 {
            // static mut への参照を作らず、生ポインタ経由で触る
            // (static_mut_refs 警告を増やさないための既存方針)
            let monitors = std::ptr::addr_of_mut!(MONITORS);
            let index = (*monitors).len() + 1;
            (*monitors).push(MonitorInfo {
                index,
                rect: info.monitor,
                primary: info.flags & 1 != 0, // MONITORINFOF_PRIMARY
            });
        }
        1
    }
}

/// 矩形に最も近いモニタのワークエリア (タスクバー等を除いた領域)。
/// 窓の初期位置が画面外にはみ出さないよう寄せるために使う
pub fn work_area_for_rect(rect: &Rect) -> Option<Rect> {
    unsafe {
        let mon = MonitorFromRect(rect, 2); // MONITOR_DEFAULTTONEAREST
        if mon == 0 {
            return None;
        }
        let mut info = MonitorInfoExW {
            size: std::mem::size_of::<MonitorInfoExW>() as u32,
            monitor: Rect::default(),
            work: Rect::default(),
            flags: 0,
            device: [0; 32],
        };
        if GetMonitorInfoW(mon, &mut info) == 0 {
            return None;
        }
        Some(info.work)
    }
}

/// 接続されているモニタの一覧 (列挙順に 1 から番号を振る)
pub fn list_monitors() -> Vec<MonitorInfo> {
    // ウィンドウ列挙と同じく、列挙中はロックする
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap();
    unsafe {
        *std::ptr::addr_of_mut!(MONITORS) = Vec::new();
        EnumDisplayMonitors(0, std::ptr::null(), monitor_enum_cb as *const () as usize as isize, 0);
        (*std::ptr::addr_of!(MONITORS)).clone()
    }
}

pub fn mouse_move(x: i32, y: i32) -> Result<(), String> {
    send(&[mouse(MOUSEEVENTF_MOVE, x, y, 0)])
}

/// ボタン名から (押下, 離す) のマウスイベントフラグを引く
fn button_flags(button: &str) -> (u32, u32) {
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

/// ドラッグ: 始点で押して、途中を刻みながら終点まで動かして離す。
/// 窓の移動・テキスト選択・ドラッグ&ドロップに使う。
/// 途中で失敗しても、押したボタンは必ず離す試みをしてから
/// エラーを返す (押されたまま残さない)
pub fn drag(x1: i32, y1: i32, x2: i32, y2: i32, button: &str) -> Result<(), String> {
    let (down, up) = button_flags(button);
    send(&[mouse(MOUSEEVENTF_MOVE, x1, y1, 0), mouse(down, x1, y1, 0)])?;
    let dist = ((x2 - x1).abs()).max((y2 - y1).abs());
    let steps = (dist / 24).clamp(4, 32);
    let mut result = Ok(());
    for i in 1..=steps {
        let x = x1 + (x2 - x1) * i / steps;
        let y = y1 + (y2 - y1) * i / steps;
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
        mouse(MOUSEEVENTF_WHEEL, x, y, (notches * WHEEL_DELTA) as u32),
    ])
}

fn key_event(vk: u16, scan: u16, up: bool, unicode: bool) -> Input {
    let mut flags = 0u32;
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    if unicode {
        flags |= KEYEVENTF_UNICODE;
    }
    Input {
        kind: INPUT_KEYBOARD,
        u: InputUnion {
            ki: KeybdInput {
                vk,
                scan,
                flags,
                time: 0,
                extra_info: 0,
            },
        },
    }
}

// ---------- IME の一時クローズ (type_text 用) ----------

const WM_IME_CONTROL: u32 = 0x0283;
const IMC_GETCONVERSIONMODE: usize = 0x0001;
const IMC_GETOPENSTATUS: usize = 0x0005;
const IMC_SETOPENSTATUS: usize = 0x0006;
const SMTO_ABORTIFHUNG: u32 = 0x0002;

/// IME 窓へ WM_IME_CONTROL を送り、応答値を返す。相手が応答しない
/// 場合に備えて SendMessageTimeoutW (2 秒) で送り、タイムアウトや
/// 失敗なら None (呼び出し側は「分からなかった」として続行する)
fn ime_control(ime_wnd: Hwnd, wparam: usize, lparam: isize) -> Option<isize> {
    unsafe {
        let mut result: usize = 0;
        let ok = SendMessageTimeoutW(
            ime_wnd,
            WM_IME_CONTROL,
            wparam,
            lparam,
            SMTO_ABORTIFHUNG,
            2000,
            &mut result,
        );
        if ok == 0 {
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
        if fg == 0 {
            return 0;
        }
        ImmGetDefaultIMEWnd(fg)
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
/// 伝える。自分が閉じた IME の復帰は、注入が失敗しても必ず試みる
pub fn type_text(text: &str, note: &dyn Fn(&str)) -> Result<(), String> {
    // --- IME を一時的に閉じる ---
    let ime_wnd = foreground_ime_wnd();
    let mut closed_by_us = false;
    if ime_wnd != 0 {
        match ime_control(ime_wnd, IMC_GETOPENSTATUS, 0) {
            Some(status) if status != 0 => {
                // 開いている: 閉じて、閉じたことを再確認できた場合
                // だけ「自分が閉じた」と記録する
                if ime_control(ime_wnd, IMC_SETOPENSTATUS, 0).is_some() {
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
    for ch in text.chars() {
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
    }

    // --- 自分が閉じた IME を元に戻す (注入の成否によらず必ず) ---
    if closed_by_us {
        match ime_control(ime_wnd, IMC_SETOPENSTATUS, 1) {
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
const MAPVK_VK_TO_VSC: u32 = 0;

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
    let parts: Vec<&str> = spec.split('+').map(|p| p.trim()).collect();
    let (mods, main) = parts.split_at(parts.len().saturating_sub(1));
    let mut vks: Vec<u16> = Vec::new();
    for m in mods {
        vks.push(vk_of(m).ok_or_else(|| format!("unknown key: {}", m))?);
    }
    let main_vk = vk_of(main[0]).ok_or_else(|| format!("unknown key: {}", main[0]))?;
    let mut inputs: Vec<Input> = vks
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

extern "system" fn enum_cb(hwnd: Hwnd, _param: isize) -> i32 {
    unsafe {
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        // クロークされている窓は見えていない幽霊 (UWP 系が二重に出る
        // 原因) なので除外する。最小化されている窓は一覧に出す
        let mut cloaked: u32 = 0;
        if DwmGetWindowAttribute(hwnd, 14, &mut cloaked as *mut u32 as *mut c_void, 4) == 0
            && cloaked != 0
        {
            return 1;
        }
        // ツールウィンドウは対象外
        if GetWindowLongW(hwnd, -20) & 0x0000_0080 != 0 {
            return 1;
        }
        // 自分 (ブリッジ) の窓は対象外
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == GetCurrentProcessId() {
            return 1;
        }
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return 1;
        }
        let mut buf = vec![0u16; len as usize + 1];
        let got = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if got <= 0 {
            return 1;
        }
        let mut rect = Rect::default();
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return 1;
        }
        if rect.width() < 8 || rect.height() < 8 {
            return 1;
        }
        WINDOWS.push(WindowInfo {
            hwnd: hwnd as i64,
            title: String::from_utf16_lossy(&buf[..got as usize]),
            rect,
            minimized: IsIconic(hwnd) != 0,
        });
        1
    }
}

/// hwnd の現在の矩形 (窓が無くなっていたら None)
pub fn window_rect(hwnd: i64) -> Option<Rect> {
    unsafe {
        let h = hwnd as Hwnd;
        let mut rect = Rect::default();
        if GetWindowRect(h, &mut rect) == 0 {
            return None;
        }
        if rect.width() <= 0 || rect.height() <= 0 {
            return None;
        }
        Some(rect)
    }
}

/// 窓が最小化されているか
pub fn is_iconic(hwnd: i64) -> bool {
    unsafe { IsIconic(hwnd as Hwnd) != 0 }
}

/// 窓の「通常時」の矩形 (最小化されていても復元後の位置を返す)。
/// 最小化窓に対する scope 判定 (復元したら共有矩形と重なるか) に使う
pub fn window_normal_rect(hwnd: i64) -> Option<Rect> {
    unsafe {
        let mut placement = WindowPlacement {
            length: std::mem::size_of::<WindowPlacement>() as u32,
            flags: 0,
            show_cmd: 0,
            pt_min: Point::default(),
            pt_max: Point::default(),
            rc_normal: Rect::default(),
        };
        if GetWindowPlacement(hwnd as Hwnd, &mut placement) == 0 {
            return None;
        }
        let r = placement.rc_normal;
        if r.width() <= 0 || r.height() <= 0 {
            return None;
        }
        Some(r)
    }
}

/// 窓を前面に出す。最小化されていたら復元してから前面へ。
/// 窓が存在すれば true (SetForegroundWindow はフォアグラウンド
/// ロックで失敗することがあるが、その場合も窓は復元・最前面化
/// されるので成否は窓の有無で見る)
pub fn activate_window(hwnd: i64) -> bool {
    unsafe {
        let h = hwnd as Hwnd;
        let mut rect = Rect::default();
        if GetWindowRect(h, &mut rect) == 0 {
            return false;
        }
        if IsIconic(h) != 0 {
            ShowWindow(h, 9); // SW_RESTORE
        } else {
            ShowWindow(h, 5); // SW_SHOW
        }
        BringWindowToTop(h);
        SetForegroundWindow(h);
        true
    }
}

/// 自プロセスのコンソール窓 (アクションログの表示先) を表示/
/// 非表示する。隠すのは ShowWindow の SW_HIDE で、コンソール
/// 自体は切り離さない (FreeConsole はしない) ため、ログは裏で
/// 流れ続け、再表示したときに履歴ごと戻る。コンソールが無い
/// 環境 (GetConsoleWindow が 0) では何もしない
/// 起動時の「コンソールを隠す」が明示的な表示操作で取り消されたか。
/// hide_console_when_ready のポーリングが参照する
static CONSOLE_HIDE_CANCELLED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 自分のコンソールをホストしている実窓 (Windows Terminal の窓)
/// の列挙コールバック。候補は lparam で渡された呼び出し側の
/// ローカル Vec に集める (以前は static mut のグローバルに
/// 集めていたが、起動直後のバックグラウンドスレッド
/// (hide_console_when_ready) と GUI スレッドの表示切替が
/// 同時に列挙すると、無ロックの競合 = UB になるため廃止した)
extern "system" fn host_enum_cb(hwnd: Hwnd, param: isize) -> i32 {
    unsafe {
        // 可視かどうかは問わない (隠れている窓を再表示するためにも要る)。
        // ツールウィンドウだけは対象外にする
        if GetWindowLongW(hwnd, -20) & 0x0000_0080 != 0 {
            return 1;
        }
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return 1;
        }
        let mut buf = vec![0u16; len as usize + 1];
        let got = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if got <= 0 {
            return 1;
        }
        let title = String::from_utf16_lossy(&buf[..got as usize]);
        let exe = std::env::current_exe()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        if !exe.is_empty() && title.eq_ignore_ascii_case(&exe) && param != 0 {
            (*(param as *mut Vec<Hwnd>)).push(hwnd);
        }
        1
    }
}

/// 自分のコンソールをホストしている実窓を探す (無ければ 0)。
/// 既定ターミナルが Windows Terminal の環境では、GetConsoleWindow()
/// のハンドルへの SW_HIDE は WT に「最小化」として処理されてしまう
/// (実機で確認: 画面下部に最小化窓が残る)。一方、列挙で見つかる
/// 実窓 (タイトル = 自分の exe パス) は通常のトップレベル窓なので、
/// そちらへの SW_HIDE は本当に隠れる。conhost 環境では実窓 =
/// コンソール窓そのものなので、重ねて操作しても害はない
fn console_host_window() -> Hwnd {
    let mut candidates: Vec<Hwnd> = Vec::new();
    unsafe {
        EnumWindows(
            host_enum_cb as usize as isize,
            &mut candidates as *mut Vec<Hwnd> as isize,
        );
    }
    candidates.first().copied().unwrap_or(0)
}

pub fn set_console_visible(visible: bool) {
    if visible {
        // 明示的に表示されたら、起動時ポーリングの隠蔽は取り消す
        CONSOLE_HIDE_CANCELLED.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    unsafe {
        let h = GetConsoleWindow();
        if h != 0 {
            if visible {
                if IsIconic(h) != 0 {
                    ShowWindow(h, 9); // SW_RESTORE
                } else {
                    ShowWindow(h, 5); // SW_SHOW
                }
            } else {
                ShowWindow(h, 0); // SW_HIDE
            }
        }
        // WT 環境向け: ホスト実窓も同じ操作をする (上記の注記参照)。
        // WT の窓に他のタブが混ざっている場合は窓ごと隠れる/戻る
        let host = console_host_window();
        if host != 0 && host != h {
            if visible {
                if IsIconic(host) != 0 {
                    ShowWindow(host, 9); // SW_RESTORE
                } else {
                    ShowWindow(host, 5); // SW_SHOW
                }
            } else {
                ShowWindow(host, 0); // SW_HIDE
            }
        }
    }
}

/// コンソールが見えているか (コンソールハンドルとホスト実窓の両方を見る)。
/// 最小化も「見えている」に数える: WT 環境では SW_HIDE が最小化に
/// 化けるため、最小化を完了とみなすと実窓が残ってしまう
fn console_is_visible() -> bool {
    unsafe {
        let h = GetConsoleWindow();
        if h != 0 && IsWindowVisible(h) != 0 {
            return true;
        }
        let host = console_host_window();
        if host != 0 && host != h && IsWindowVisible(host) != 0 {
            return true;
        }
        false
    }
}

/// 起動直後専用: コンソール窓が現れて見えている間は隠し続ける。
/// 既定のターミナルが Windows Terminal の環境では、コンソール窓の
/// 出現がプロセス開始より遅れるうえ、ハンドルへの SW_HIDE は最小化
/// に化けるため、実窓側も含めて隠す必要がある (console_host_window
/// の注記参照)。一定時間 (約10秒) ポーリングし、見えていたらその
/// 都度隠す。隠せた状態が約2秒続けば終わる。
/// 表示への明示操作 (set_console_visible(true)) があれば取り消す
pub fn hide_console_when_ready() {
    std::thread::spawn(|| {
        let mut hidden_streak = 0u32;
        for _ in 0..40 {
            if CONSOLE_HIDE_CANCELLED.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            if console_is_visible() {
                set_console_visible(false);
                hidden_streak = 0;
            } else {
                // 見えていない状態が少し続けば実窓の出現は終わった
                hidden_streak += 1;
                if hidden_streak >= 8 {
                    return;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
    });
}

const WM_GETTEXTLENGTH: u32 = 0x000E;
const EM_SETSEL: u32 = 0x00B1;
const EM_REPLACESEL: u32 = 0x00C2;
const EM_SCROLLCARET: u32 = 0x00B7;
const EM_SETLIMITTEXT: u32 = 0x00C5;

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
        SendMessageW(hwnd, EM_SETLIMITTEXT, limit, 0);
    }
}

/// 編集コントロール (ピッカーの「ログ」タブ) の末尾にテキストを
/// 足す。EM_SETSEL で選択を末尾へ移してから EM_REPLACESEL で
/// 差し込む。ワーカースレッドから SendMessageW で直接呼んでよい
/// (メッセージは窓のスレッドで 1 件ずつ処理されるので、複数
/// スレッドから同時に呼ばれてもテキストが壊れることはない。
/// 並びが前後する可能性だけある)。最後に EM_SCROLLCARET で
/// 表示を末尾へ追随させる
pub fn append_edit_text(hwnd: Hwnd, text: &str) {
    if hwnd == 0 {
        return;
    }
    unsafe {
        let len = SendMessageW(hwnd, WM_GETTEXTLENGTH, 0, 0);
        SendMessageW(hwnd, EM_SETSEL, len as usize, len);
        SendMessageW(hwnd, EM_REPLACESEL, 0, wide_z(text).as_ptr() as isize);
        SendMessageW(hwnd, EM_SCROLLCARET, 0, 0);
    }
}

/// 編集コントロールの文字数 (UTF-16 コード単位)。全文取得の
/// 前に、切り落としが要るかどうかを安く判定するために使う
pub fn edit_text_len(hwnd: Hwnd) -> isize {
    if hwnd == 0 {
        return 0;
    }
    unsafe { SendMessageW(hwnd, WM_GETTEXTLENGTH, 0, 0) }
}

/// 編集コントロールの全文を返す (切り落としの適用用)
pub fn edit_text(hwnd: Hwnd) -> String {
    if hwnd == 0 {
        return String::new();
    }
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let got = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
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
        SetWindowTextW(hwnd, wide_z(text).as_ptr());
        let len = SendMessageW(hwnd, WM_GETTEXTLENGTH, 0, 0);
        SendMessageW(hwnd, EM_SETSEL, len as usize, len);
        SendMessageW(hwnd, EM_SCROLLCARET, 0, 0);
    }
}

/// hwnd のタイトル (取れなければ None)。ログ表示用
pub fn window_title(hwnd: i64) -> Option<String> {
    unsafe {
        let h = hwnd as Hwnd;
        let len = GetWindowTextLengthW(h);
        if len <= 0 {
            return None;
        }
        let mut buf = vec![0u16; len as usize + 1];
        let got = GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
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
        GetWindowThreadProcessId(hwnd as Hwnd, &mut pid);
        if pid == 0 {
            None
        } else {
            Some(pid)
        }
    }
}

pub fn list_windows() -> Vec<WindowInfo> {
    // 複数スレッドから呼ばれるため、列挙中はロックする
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap();
    unsafe {
        WINDOWS = Vec::new();
        EnumWindows(enum_cb as usize as isize, 0);
        WINDOWS.clone()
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
        let screen = GetDC(0);
        if screen == 0 {
            return Err("GetDC failed".into());
        }
        let mem = CreateCompatibleDC(screen);
        if mem == 0 {
            ReleaseDC(0, screen);
            return Err("CreateCompatibleDC failed".into());
        }
        let bmp = CreateCompatibleBitmap(screen, w, h);
        if bmp == 0 {
            DeleteDC(mem);
            ReleaseDC(0, screen);
            return Err("CreateCompatibleBitmap failed".into());
        }
        let old = SelectObject(mem, bmp);
        let ok = BitBlt(mem, 0, 0, w, h, screen, rect.left, rect.top, SRCCOPY | CAPTUREBLT);
        if ok == 0 {
            SelectObject(mem, old);
            DeleteObject(bmp);
            DeleteDC(mem);
            ReleaseDC(0, screen);
            return Err("BitBlt failed".into());
        }
        let mut info = BitmapInfo {
            header: BitmapInfoHeader {
                size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                width: w,
                height: -h, // 上から下へ
                planes: 1,
                bit_count: 32,
                compression: 0,
                size_image: 0,
                x_pels_per_meter: 0,
                y_pels_per_meter: 0,
                clr_used: 0,
                clr_important: 0,
            },
            colors: [0],
        };
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        let lines = GetDIBits(
            mem,
            bmp,
            0,
            h as u32,
            bgra.as_mut_ptr() as *mut c_void,
            &mut info,
            0,
        );
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
        ReleaseDC(0, screen);
        if lines == 0 {
            return Err("GetDIBits failed".into());
        }
        let mut rgb = vec![0u8; (w * h * 3) as usize];
        for i in 0..(w * h) as usize {
            rgb[i * 3] = bgra[i * 4 + 2];
            rgb[i * 3 + 1] = bgra[i * 4 + 1];
            rgb[i * 3 + 2] = bgra[i * 4];
        }
        Ok((rgb, w, h))
    }
}

// ---------- プロセス (親の確認と監視) ----------

#[repr(C)]
struct ProcessEntry32W {
    size: u32,
    cnt_usage: u32,
    process_id: u32,
    default_heap_id: usize,
    module_id: u32,
    cnt_threads: u32,
    parent_process_id: u32,
    pri_class_base: i32,
    flags: u32,
    exe_file: [u16; 260],
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> isize;
    fn Process32FirstW(snap: isize, entry: *mut ProcessEntry32W) -> i32;
    fn Process32NextW(snap: isize, entry: *mut ProcessEntry32W) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
    fn WaitForSingleObject(handle: isize, ms: u32) -> u32;
    fn GetCurrentProcessId() -> u32;
    fn GetConsoleWindow() -> Hwnd;
    fn CloseHandle(handle: isize) -> i32;
    fn MessageBoxW(hwnd: isize, text: *const u16, caption: *const u16, typ: u32) -> i32;
    fn GetLocalTime(t: *mut SystemTime);
}

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn message_box(text: &str, caption: &str) {
    unsafe {
        MessageBoxW(0, wide_z(text).as_ptr(), wide_z(caption).as_ptr(), 0x40);
    }
}

/// OK/キャンセルの確認ボックス。OK が選ばれたら true
/// (MB_OKCANCEL | MB_ICONQUESTION、戻り値 IDOK = 1)
pub fn confirm_box(hwnd: Hwnd, text: &str, caption: &str) -> bool {
    unsafe { MessageBoxW(hwnd, wide_z(text).as_ptr(), wide_z(caption).as_ptr(), 0x1 | 0x20) == 1 }
}

/// OK のみの情報ボックス (MB_OK | MB_ICONINFORMATION)
pub fn info_box(hwnd: Hwnd, text: &str, caption: &str) {
    unsafe {
        MessageBoxW(hwnd, wide_z(text).as_ptr(), wide_z(caption).as_ptr(), 0x40);
    }
}

/// OK のみのエラーボックス (MB_OK | MB_ICONERROR)
pub fn error_box(hwnd: Hwnd, text: &str, caption: &str) {
    unsafe {
        MessageBoxW(hwnd, wide_z(text).as_ptr(), wide_z(caption).as_ptr(), 0x10);
    }
}

fn snapshot_processes() -> Vec<(u32, u32, String)> {
    // (pid, parent_pid, exe名)
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(0x00000002, 0); // TH32CS_SNAPPROCESS
        if snap == -1 {
            return out;
        }
        let mut entry = ProcessEntry32W {
            size: std::mem::size_of::<ProcessEntry32W>() as u32,
            cnt_usage: 0,
            process_id: 0,
            default_heap_id: 0,
            module_id: 0,
            cnt_threads: 0,
            parent_process_id: 0,
            pri_class_base: 0,
            flags: 0,
            exe_file: [0; 260],
        };
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let end = entry.exe_file.iter().position(|&c| c == 0).unwrap_or(260);
                out.push((
                    entry.process_id,
                    entry.parent_process_id,
                    String::from_utf16_lossy(&entry.exe_file[..end]),
                ));
                entry.size = std::mem::size_of::<ProcessEntry32W>() as u32;
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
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
            let handle = OpenProcess(0x00100000, 0, parent_pid); // SYNCHRONIZE
            if handle != 0 {
                WaitForSingleObject(handle, 0xFFFF_FFFF);
                CloseHandle(handle);
                return;
            }
            let err = GetLastError();
            if err == 5 {
                // ERROR_ACCESS_DENIED: 親は生きている。監視を
                // 諦めず、少し待って開き直す
                if !logged_denied {
                    println!(
                        "[TouchCursorMCP] cannot open parent process {} (access denied); retrying in background.",
                        parent_pid
                    );
                    logged_denied = true;
                }
                std::thread::sleep(std::time::Duration::from_secs(5));
                continue;
            }
            println!(
                "[TouchCursorMCP] cannot watch parent process {} (OpenProcess error {}); treating it as exited.",
                parent_pid, err
            );
            return;
        }
    }
}

// ---------- 単一インスタンス (二重起動制限) ----------

#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(attr: *const c_void, initial_owner: i32, name: *const u16) -> isize;
    fn GetLastError() -> u32;
}

#[link(name = "user32")]
extern "system" {
    fn FindWindowW(class: *const u16, title: *const u16) -> Hwnd;
}

/// 単一インスタンス用のミューテックスのハンドル。取得できたら
/// プロセス生存中ずっと保持する (閉じると制限が解けてしまう)。
/// 自己再起動 (更新の適用) のときだけ release_single_instance
/// で先に手放す
static INSTANCE_MUTEX: std::sync::Mutex<isize> = std::sync::Mutex::new(0);

/// ERROR_ALREADY_EXISTS: 同名ミューテックスが既に存在する
const ERROR_ALREADY_EXISTS: u32 = 183;

/// 二重起動制限のミューテックスを取得する。true = 自分が
/// 最初のインスタンス。false = 既に別のインスタンスが居る
/// (その場合は呼び出し側が既存の窓を前面に出して終了する)。
/// 作成自体に失敗した場合は制限なしで起動を続ける方が安全
/// なので true を返す (制限は安全装置であり、起動の前提では
/// ないため)
pub fn acquire_single_instance() -> bool {
    unsafe {
        let name = wide_z("TouchCursorMCP-SingleInstance");
        let h = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        if h == 0 {
            return true;
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            CloseHandle(h);
            return false;
        }
        *INSTANCE_MUTEX.lock().unwrap() = h;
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
            CloseHandle(*g);
        }
        *g = 0;
    }
}

/// クラス名でトップレベル窓を探す (既存インスタンスの
/// ピッカーを前面に出すために使う)
pub fn find_window_by_class(class: &str) -> Hwnd {
    unsafe { FindWindowW(wide_z(class).as_ptr(), std::ptr::null()) }
}

/// 窓を前面に出す。最小化されていたら復元する
pub fn bring_to_front(hwnd: Hwnd) {
    unsafe {
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, 9); // SW_RESTORE
        } else {
            ShowWindow(hwnd, 5); // SW_SHOW
        }
        SetForegroundWindow(hwnd);
    }
}
