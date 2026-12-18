// ---------- 共有ピッカー窓 ----------

use std::ffi::c_void;
use std::sync::{Arc, Mutex};

use touchcursor_mcp::auth;
use touchcursor_mcp::frame;
use touchcursor_mcp::netprofile;
use touchcursor_mcp::scope;
use touchcursor_mcp::uia;

use touchcursor_mcp::update;

use crate::config::{persist_auth, persist_autostart, persist_bool_flag, persist_bind_port, persist_callout_colors, persist_frame_settings, persist_hotkey, persist_public_settings, persist_scope_settings};
use crate::auth::pairing::begin_pairing_cooldown;
use crate::state::{
    drain_log_queue, log_line, register_log_edit, register_log_wake, trim_log_edit,
    unregister_log_targets, PairStatus, Shared, UiaSnapshot, FLASH_REFUSAL,
    now_unix_secs, take_ask_open_jobs, take_ask_ui_events, take_callouts, AskUiEvent, CalloutRequest, UserPin, MAX_PINS, LOG_EDIT_HWND, WM_APP_ASK_OPEN, WM_APP_ASK_SYNC, WM_APP_CALLOUT, WM_APP_FLASH, WM_APP_LOG, WM_APP_PIN_CLEAR,
};
use crate::trayicon;
use crate::updater;
use crate::uia::bridge::{publish_uia_fetch_error, publish_uia_snapshot, uia_acquire_detail, uia_acquire_list};
use crate::win32;

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{COLORREF, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, HWND, LPARAM, POINT};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_READ, KEY_SET_VALUE,
    REG_OPEN_CREATE_OPTIONS, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::UI::Controls::Dialogs::{ChooseColorW, CC_ANYCOLOR, CC_RGBINIT, CHOOSECOLORW};
use windows::Win32::UI::Controls::{
    InitCommonControlsEx, SetWindowTheme, ICC_LISTVIEW_CLASSES, ICC_TAB_CLASSES, ICC_UPDOWN_CLASS,
    INITCOMMONCONTROLSEX, LVCOLUMNW, LVCF_SUBITEM, LVCF_TEXT, LVCF_WIDTH, LVIF_TEXT, LVITEMW,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, HICON};

type Hwnd = isize;

// 機能単位のサブモジュールへ分割 (振る舞い変更なし)。
// 共有状態 (static 群) と共通ヘルパはこの mod.rs に置き、
// サブモジュールは super::* で参照する
mod ask_ui;
mod layout;
mod overlay;
mod pairing_ui;
mod scope_ui;
mod shell_ui;
mod theme;
mod tray;
mod update_check;
mod win_defs;
mod wnd_proc;

use ask_ui::*;
use layout::*;
use overlay::*;
use pairing_ui::*;
use scope_ui::*;
use shell_ui::*;
use theme::*;
use tray::*;
pub use tray::{detect_autostart_actual, run_autostart_schtasks};
use update_check::*;
use win_defs::*;
use wnd_proc::*;

static SHARED: Mutex<Option<Arc<Shared>>> = Mutex::new(None);
static FONT: Mutex<isize> = Mutex::new(0);
static BIG_FONT: Mutex<isize> = Mutex::new(0);
static MAIN_HWND: Mutex<Hwnd> = Mutex::new(0);
static FRAME_HWND: Mutex<Hwnd> = Mutex::new(0);
static PREVIEW_HWND: Mutex<Hwnd> = Mutex::new(0);
/// プレビュー窓へ適用済みのリージョンの形 (幅・高さ・太さ)。
/// 変わったときだけリージョンを作り直すために使う
static PREVIEW_RGN_APPLIED: Mutex<Option<(i32, i32, i32)>> = Mutex::new(None);
/// 鍵一覧の表示が追いついている登録鍵数 (変化したときだけ
/// 一覧を作り直すために使う)
static KEY_LIST_COUNT: Mutex<usize> = Mutex::new(usize::MAX);
static NAMED_LIST_COUNT: Mutex<usize> = Mutex::new(usize::MAX);
/// 「UIA」タブの表示が追いついている取得状態の通し番号
/// (Shared.uia_view.seq と比較し、変わっていたら表を作り直す)
static UIA_VIEW_APPLIED: Mutex<u64> = Mutex::new(0);
/// 手動取得の実行中フラグ (二重起動の防止とボタンの
/// 無効化に使う。完了は uia_view.seq の変化で知る)
static UIA_FETCH_BUSY: Mutex<bool> = Mutex::new(false);
/// 枠オーバーレイのクラスブラシへ反映済みの枠色 (色が変わった
/// ときだけブラシを作り直すために使う)
static FRAME_COLOR_APPLIED: Mutex<Option<u32>> = Mutex::new(None);
/// 共有枠フラッシュ (F1) の残りティック数と現在の点灯状態。
/// GUI スレッドだけが触る (WM_APP_FLASH とタイマ 3)
static FLASH_TICKS_LEFT: Mutex<u32> = Mutex::new(0);
static FLASH_ON: Mutex<bool> = Mutex::new(false);
/// フラッシュのクールダウン用: 種別ごとの最終開始時刻
static FLASH_LAST_CAPTURE: Mutex<Option<std::time::Instant>> = Mutex::new(None);
static FLASH_LAST_REFUSAL: Mutex<Option<std::time::Instant>> = Mutex::new(None);
/// カシャッのフェード開始時刻 (Some の間、白→枠色へ補間する)
static FLASH_FADE_START: Mutex<Option<std::time::Instant>> = Mutex::new(None);
/// ホットキーを登録済みかどうか (HOTKEY_ID_* で引く。
/// GUI スレッド専用)。常時登録なので共有状態では外さない
static HOTKEY_REGISTERED: Mutex<std::collections::BTreeSet<i32>> =
    Mutex::new(std::collections::BTreeSet::new());
/// キー入力待ち中のホットキー ID (GUI スレッド専用)
static HOTKEY_CAPTURING: Mutex<Option<i32>> = Mutex::new(None);
/// 操作盤／ホットキー／トレイから範囲選択を始めた印。
/// 確定したらその範囲で共有開始 (共有中は範囲差し替え)
static REGION_THEN_START: Mutex<bool> = Mutex::new(false);
/// 矩形選択オーバーレイで確定した矩形の受け渡し (GUI スレッド専用)。
/// WM_APP_REGION で変更前の shared_region と比較してから反映する (F17)
static PENDING_REGION: Mutex<Option<win32::Rect>> = Mutex::new(None);
/// 色選択ダイアログのカスタム色パレット (ChooseColorW に渡す)
static CUST_COLORS: Mutex<[u32; 16]> = Mutex::new([0; 16]);
/// テーマの背景ブラシと (背景色, 文字色)。picker_apply_theme が
/// 現在の OS テーマに合わせて差し替え、WM_ERASEBKGND と
/// WM_CTLCOLOR* がここを参照する (TC の SettingsUi の
/// bg_brush / bg_color / text_color に相当)
static THEME_BRUSH: Mutex<isize> = Mutex::new(0);
static THEME_COLORS: Mutex<(u32, u32)> = Mutex::new((0, 0));
/// 入力待ちバナーの背景ブラシと (背景色, 文字色)。地より
/// 少し目立つ色にして、picker_apply_theme がテーマに合わせて
/// 差し替える
static BANNER_BRUSH: Mutex<isize> = Mutex::new(0);
static BANNER_COLORS: Mutex<(u32, u32)> = Mutex::new((0, 0));
static DIALOG_HWND: Mutex<Hwnd> = Mutex::new(0);
/// 色の設定ウィンドウ (開いている間だけ) と編集中の色
/// (枠色, 地色, 文字色)。OK するまで実設定・ini には触らない
static COLOR_HWND: Mutex<Hwnd> = Mutex::new(0);
/// 色の設定ウィンドウの編集中の値 (枠色, 地色, 文字色, 強調枠の太さ)
static COLOR_TEMP: Mutex<(u32, u32, u32, i32)> = Mutex::new((0, 0, 0, 3));
/// ダイアログが表示しているペアリングの id (別の要求に化けたら閉じる)
static DIALOG_PAIRING_ID: Mutex<String> = Mutex::new(String::new());
/// トレイアイコンを登録済みかどうかと、表示済みの状態
/// (番号は trayicon の STATE_*。-1 = 未表示)。
/// 状態が変わったときだけ NIM_MODIFY するために使う
static TRAY_ADDED: Mutex<bool> = Mutex::new(false);
static TRAY_STATE: Mutex<i32> = Mutex::new(-1);
/// サーバエラー (ポート使用中) を状態行へ表示済みかどうか
static SERVER_ERR_SHOWN: Mutex<bool> = Mutex::new(false);
/// 更新確認の実行中フラグ (二重起動の防止)
static UPDATE_BUSY: Mutex<bool> = Mutex::new(false);
/// 更新ワーカーから窓へ渡す状態文面のキュー (WM_APP_UPDATE で
/// 窓が先頭から 1 件ずつ取り出す)。文面と通知は対で積むので、
/// 通知が連続しても前の文面が上書きで消えることはない
static UPDATE_STATUS_TEXT: Mutex<std::collections::VecDeque<String>> =
    Mutex::new(std::collections::VecDeque::new());
/// 確認待ちの更新確認 (WM_APP_UPDATE_CONFIRM で窓が取り出す)。
/// ワーカーが文面と返信チャネルを置いて窓へ知らせ、窓の
/// スレッドがダイアログを出して結果をチャネルへ返す。窓が
/// 閉じられるときは取り出して落とし (送信側が消える)、
/// ワーカーはキャンセル扱いで目覚める
struct PendingUpdateConfirm {
    text: String,
    reply: std::sync::mpsc::Sender<bool>,
}
static UPDATE_CONFIRM: Mutex<Option<PendingUpdateConfirm>> = Mutex::new(None);
static REGION_HWND: Mutex<Hwnd> = Mutex::new(0);
/// 矩形選択オーバーレイの左上 = 仮想画面の原点 (クライアント座標を
/// スクリーン座標へ直すために使う)
static REGION_ORIGIN: Mutex<(i32, i32)> = Mutex::new((0, 0));
/// ドラッグ中かどうかと、開始点/現在点 (スクリーン座標)
static DRAG_ON: Mutex<bool> = Mutex::new(false);
static DRAG_START: Mutex<(i32, i32)> = Mutex::new((0, 0));
static DRAG_CUR: Mutex<(i32, i32)> = Mutex::new((0, 0));

/// サーバスレッドから: ペアリング要求が来たことを窓に知らせる。
/// ダイアログ自体は GUI スレッド (wnd_proc) が作る
pub fn notify_pairing() {
    let h = *MAIN_HWND.lock().unwrap();
    if h != 0 {
        unsafe {
            PostMessageW(h, WM_APP_PAIRING, 0, 0);
        }
    }
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn shared() -> Arc<Shared> {
    SHARED.lock().unwrap().as_ref().unwrap().clone()
}

fn scale() -> f32 {
    unsafe { GetDpiForSystem() as f32 / 96.0 }
}

fn px(v: i32) -> i32 {
    (v as f32 * scale()).round() as i32
}

unsafe fn child(parent: Hwnd, class: &str, text: &str, style: u32, x: i32, y: i32, w: i32, h: i32, id: i32) -> Hwnd {
    let hwnd = CreateWindowExW(
        0,
        wide(class).as_ptr(),
        wide(text).as_ptr(),
        // WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS。
        // クリッピングが無いと、後から再描画した下の兄弟
        // コントロールが上に重なった窓 (キー入力バナー等) を
        // 上書きしてしまう
        0x40000000 | 0x10000000 | 0x04000000 | style,
        px(x),
        px(y),
        px(w),
        px(h),
        parent,
        id as isize,
        GetModuleHandleW(std::ptr::null()),
        std::ptr::null_mut(),
    );
    if hwnd != 0 {
        SendMessageW(hwnd, WM_SETFONT, *FONT.lock().unwrap() as usize, 1);
    }
    hwnd
}

unsafe fn set_status(hwnd: Hwnd, text: &str) {
    SetWindowTextW(GetDlgItem(hwnd, ID_STATUS), wide(text).as_ptr());
}

pub fn run(shared: Arc<Shared>) {
    *SHARED.lock().unwrap() = Some(Arc::clone(&shared));
    unsafe {
        let font = CreateFontW(-px(13), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 0, 0, wide("Yu Gothic UI").as_ptr());
        *FONT.lock().unwrap() = font;
        let big = CreateFontW(-px(40), 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 0, 0, wide("Yu Gothic UI").as_ptr());
        *BIG_FONT.lock().unwrap() = big;

        register_window_classes();
        let hwnd = create_main_window(&shared);
        if hwnd == 0 {
            return;
        }
        create_overlay_windows();
        build_tab_strip(hwnd);
        build_share_tab(hwnd, &shared);
        build_auth_tab(hwnd);
        build_public_tab(hwnd);
        build_uia_tab(hwnd);
        build_log_tab(hwnd, &shared);
        build_operation_tab(hwnd);
        build_settings_tab(hwnd, &shared);
        build_status_and_banner(hwnd);
        init_picker_controls(hwnd, &shared);

        SetTimer(hwnd, 1, 1000, 0);
        SetTimer(hwnd, 2, 250, 0); // 赤枠とプレビュー枠の追随用
        ShowWindow(hwnd, 5);
        UpdateWindow(hwnd);
        // 単独モードではトレイに常駐する (お供モードでは
        // 状態表示は TC 側が担うので出さない)。状態の追随と
        // 削除はタイマと WM_DESTROY が行う
        if shared.standalone {
            tray_add(hwnd);
        }
        // ホットキーは常時登録 (開始・範囲選択・キャプチャ
        // 切替は未共有時にも効く必要があるため)
        register_all_hotkeys(hwnd);
        // チェックが入っている場合だけ、前回範囲で共有を
        // 自動開始する (対象が無ければ開始せず状態行に出す)
        try_auto_start(hwnd);
        let mut msg = Msg::default();
        loop {
            let r = GetMessageW(&mut msg, 0, 0, 0);
            if r <= 0 {
                break;
            }
            if try_handle_ask_escape(&msg) {
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
