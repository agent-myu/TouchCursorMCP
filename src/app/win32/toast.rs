//! F18: Windows トースト通知と AUMID 付きスタートメニューショートカット登録。
//!
//! Store 登録不要で WinRT `ToastNotificationManager` を利用するため、
//! 1. `SetCurrentProcessExplicitAppUserModelID("TouchCursorMCP.App")` を設定し、
//! 2. `%APPDATA%\Microsoft\Windows\Start Menu\Programs\TouchCursorMCP.lnk` に
//!    実行ファイルパスと `PKEY_AppUserModel_ID` を書き込む。
//! トーストのクリック時は `Activated` ハンドラから `WM_APP_ASK_OPEN` をポストして
//! 持ち主入力ウィンドウを前面化する。

use std::path::PathBuf;
use std::sync::{Mutex, Once};

use touchcursor_mcp::ask::{build_toast_xml, TOAST_AUMID};
use windows::core::{GUID, HSTRING, Interface, PCWSTR};
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{
    FOLDERID_Programs, IShellLinkW, SHGetKnownFolderPath, SetCurrentProcessExplicitAppUserModelID,
    ShellLink, KNOWN_FOLDER_FLAG,
};

use super::wide_z;

/// System.AppUserModel.ID (`{9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3}`, pid = 5)
const PKEY_APPUSERMODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
    pid: 5,
};

static SHORTCUT_INIT: Once = Once::new();
/// 通知クリック時の `Activated` イベントがプロセス生存中に有効であり続けるよう
/// 直近の `ToastNotification` を少数保持する
static RECENT_TOASTS: Mutex<Vec<ToastNotification>> = Mutex::new(Vec::new());

struct ComGuard(bool);
impl ComGuard {
    fn init() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self(hr.is_ok())
    }
}
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

/// スタートメニューの Programs フォルダパスを取得する
fn start_menu_programs_dir() -> Option<PathBuf> {
    unsafe {
        let raw = SHGetKnownFolderPath(&FOLDERID_Programs, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let s = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0 as *const _));
        s.map(PathBuf::from)
    }
}

/// 現在の実行ファイルへ向けた AUMID 付き `.lnk` を作成/更新する
fn ensure_toast_shortcut_inner() -> Result<(), String> {
    let _com = ComGuard::init();
    unsafe {
        let aumid_w = wide_z(TOAST_AUMID);
        let _ = SetCurrentProcessExplicitAppUserModelID(PCWSTR(aumid_w.as_ptr()));
    }
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {}", e))?;
    let exe_str = exe
        .to_str()
        .ok_or_else(|| "exe path is not valid UTF-8".to_string())?;
    let programs_dir =
        start_menu_programs_dir().ok_or_else(|| "FOLDERID_Programs unavailable".to_string())?;
    let lnk_path = programs_dir.join("TouchCursorMCP.lnk");
    let lnk_str = lnk_path
        .to_str()
        .ok_or_else(|| "lnk path is not valid UTF-8".to_string())?;

    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("CoCreateInstance(ShellLink): {}", e))?;
        let exe_w = wide_z(exe_str);
        link.SetPath(PCWSTR(exe_w.as_ptr()))
            .map_err(|e| format!("IShellLinkW::SetPath: {}", e))?;
        if let Some(dir) = exe.parent().and_then(|p| p.to_str()) {
            let dir_w = wide_z(dir);
            let _ = link.SetWorkingDirectory(PCWSTR(dir_w.as_ptr()));
        }
        let desc_w = wide_z("TouchCursorMCP");
        let _ = link.SetDescription(PCWSTR(desc_w.as_ptr()));

        let store: IPropertyStore = link
            .cast()
            .map_err(|e| format!("cast IPropertyStore: {}", e))?;
        let prop = PROPVARIANT::from(TOAST_AUMID);
        store
            .SetValue(&PKEY_APPUSERMODEL_ID, &prop)
            .map_err(|e| format!("IPropertyStore::SetValue: {}", e))?;
        store
            .Commit()
            .map_err(|e| format!("IPropertyStore::Commit: {}", e))?;

        let persist: IPersistFile = link
            .cast()
            .map_err(|e| format!("cast IPersistFile: {}", e))?;
        let lnk_w = wide_z(lnk_str);
        persist
            .Save(PCWSTR(lnk_w.as_ptr()), true)
            .map_err(|e| format!("IPersistFile::Save: {}", e))?;
    }
    Ok(())
}

/// 起動時にバックグラウンドで AUMID とショートカットを事前登録する（UI 起動をブロックしない）
pub fn init_toast_registration() {
    std::thread::spawn(|| {
        SHORTCUT_INIT.call_once(|| {
            if let Err(e) = ensure_toast_shortcut_inner() {
                crate::state::log_line(&format!("ask toast shortcut setup skipped: {}", e));
            }
        });
    });
}

fn send_toast_sync(job_id: &str, caller: &str, question: &str) -> Result<(), String> {
    let _com = ComGuard::init();
    SHORTCUT_INIT.call_once(|| {
        let _ = ensure_toast_shortcut_inner();
    });

    let xml_text = build_toast_xml(caller, question);
    let doc = XmlDocument::new().map_err(|e| format!("XmlDocument::new: {}", e))?;
    doc.LoadXml(&HSTRING::from(xml_text))
        .map_err(|e| format!("XmlDocument::LoadXml: {}", e))?;

    let toast = ToastNotification::CreateToastNotification(&doc)
        .map_err(|e| format!("CreateToastNotification: {}", e))?;

    let job_id_cb = job_id.to_string();
    let handler = TypedEventHandler::new(move |_sender: windows::core::Ref<ToastNotification>, _args: windows::core::Ref<windows::core::IInspectable>| {
        crate::state::request_ask_open_job(job_id_cb.clone());
        Ok(())
    });
    let _ = toast.Activated(&handler);

    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(TOAST_AUMID))
        .map_err(|e| format!("CreateToastNotifierWithId: {}", e))?;
    notifier
        .Show(&toast)
        .map_err(|e| format!("ToastNotifier::Show: {}", e))?;

    let mut recent = RECENT_TOASTS.lock().unwrap();
    recent.push(toast);
    if recent.len() > 32 {
        let drain_n = recent.len() - 32;
        recent.drain(..drain_n);
    }
    Ok(())
}

/// F18: ask 到着時の Windows トースト通知を非同期で出す。
/// 失敗しても callout 風表示と入力欄は動くためパニックせずログだけ残す。
pub fn show_ask_toast(job_id: &str, caller: &str, question: &str) {
    let job_id = job_id.to_string();
    let caller = caller.to_string();
    let question = question.to_string();
    std::thread::spawn(move || {
        if let Err(e) = send_toast_sync(&job_id, &caller, &question) {
            crate::state::log_line(&format!("ask toast notification failed: {}", e));
        }
    });
}
