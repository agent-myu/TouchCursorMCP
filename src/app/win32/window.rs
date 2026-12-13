//! モニタ・ウィンドウ列挙、前面化、自窓ガード、コンソール／編集コントロール補助。

use std::ffi::c_void;

use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, INVALID_HANDLE_VALUE, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, MonitorFromRect, HDC, HMONITOR, MONITORINFO,
    MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_GENERIC_WRITE, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Console::{AllocConsole, FreeConsole, GetConsoleWindow, WriteConsoleW};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Controls::{EM_REPLACESEL, EM_SCROLLCARET, EM_SETLIMITTEXT, EM_SETSEL};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, DeleteMenu, EnumWindows, GetAncestor, GetForegroundWindow, GetSystemMenu,
    GetWindow, GetWindowLongW, GetWindowPlacement, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, PostMessageW,
    SendMessageW, SetForegroundWindow, SetWindowTextW, ShowWindow,
    GA_ROOTOWNER, GW_OWNER, GWL_EXSTYLE, MF_BYCOMMAND, MONITORINFOF_PRIMARY, SC_CLOSE,
    SW_RESTORE, SW_SHOW, WINDOWPLACEMENT, WM_GETTEXTLENGTH, WS_EX_TOOLWINDOW,
    WS_EX_TRANSPARENT,
};

use super::{hwnd_of, hwnd_value, rect_from, rect_to, wide_z, Hwnd, Rect};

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

extern "system" fn monitor_enum_cb(
    monitor: HMONITOR,
    _hdc: HDC,
    _clip: *mut RECT,
    data: LPARAM,
) -> BOOL {
    unsafe {
        let mut info: MONITORINFOEXW = std::mem::zeroed();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(monitor, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO).as_bool() {
            let monitors = &mut *(data.0 as *mut Vec<MonitorInfo>);
            let index = monitors.len() + 1;
            monitors.push(MonitorInfo {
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
    let mut monitors: Vec<MonitorInfo> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(monitor_enum_cb),
            LPARAM(&mut monitors as *mut _ as isize),
        );
    }
    monitors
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

extern "system" fn enum_cb(hwnd: HWND, param: LPARAM) -> BOOL {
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
        (&mut *(param.0 as *mut Vec<WindowInfo>)).push(WindowInfo {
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
            hwnd: hwnd_value(hwnd) as i64,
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

/// 点 (x, y) へのポインタ入力の最前面の受け手を分類する
/// (F14/F15)。EnumWindows は Z オーダー順 (手前から) に列挙
/// するので、その順のまま純粋ロジックへ渡し、最前面の受け手
/// で判定する。共有枠・強調枠のようなクリック透過の自窓は
/// 受け手に数えない。allowed_hwnds / allow は F15 の許可対象
/// (設定窓等) で、承認ダイアログは一覧に入らないため常時
/// OwnBlocked になる
pub fn point_target(
    x: i32,
    y: i32,
    allowed_hwnds: &[i64],
    allow_settings_operation: bool,
) -> touchcursor_mcp::selfguard::PointTarget {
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
        return touchcursor_mcp::selfguard::PointTarget::OwnBlocked;
    }
    touchcursor_mcp::selfguard::classify_point(
        &candidates,
        std::process::id(),
        allowed_hwnds,
        allow_settings_operation,
        x,
        y,
    )
}

pub fn list_windows() -> Vec<WindowInfo> {
    let mut windows: Vec<WindowInfo> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut windows as *mut _ as isize));
    }
    windows
}

