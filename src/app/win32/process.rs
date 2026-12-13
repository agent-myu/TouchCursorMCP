//! プロセス確認・監視、単一インスタンス、クリップボード、メッセージボックス。

use std::ffi::c_void;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, HANDLE,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
    TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcessId, OpenProcess, WaitForSingleObject, INFINITE,
    PROCESS_ACCESS_RIGHTS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, IsIconic, MessageBoxW, SetForegroundWindow, ShowWindow,
    IDOK, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_OKCANCEL, SW_RESTORE,
    SW_SHOW,
};

use super::window::console_write_line;
use super::{hwnd_of, hwnd_value, wide_z, Hwnd};

// ---------- プロセス (親の確認と監視) ----------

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
