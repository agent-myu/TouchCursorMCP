// ---------- 共有ピッカー窓 ----------

use std::ffi::c_void;
use std::sync::{Arc, Mutex};

use touchcursor_mcp::auth;
use touchcursor_mcp::frame;
use touchcursor_mcp::netprofile;
use touchcursor_mcp::scope;
use touchcursor_mcp::uia;

use touchcursor_mcp::update;

use crate::config::{persist_auth, persist_bool_flag, persist_bind_port, persist_callout_colors, persist_frame_settings, persist_kill_hotkey, persist_pin_hotkey, persist_public_settings, persist_scope_settings};
use crate::pairing::begin_pairing_cooldown;
use crate::state::{
    drain_log_queue, log_line, register_log_edit, register_log_wake, trim_log_edit,
    unregister_log_targets, PairStatus, Shared, UiaSnapshot, FLASH_REFUSAL,
    take_callouts, CalloutRequest, UserPin, MAX_PINS, LOG_EDIT_HWND, WM_APP_CALLOUT, WM_APP_FLASH, WM_APP_LOG, WM_APP_PIN_CLEAR,
};
use crate::trayicon;
use crate::updater;
use crate::uia_bridge::{publish_uia_fetch_error, publish_uia_snapshot, uia_acquire_detail, uia_acquire_list};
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

// A1: 機能単位のサブモジュールへ分割 (振る舞い変更なし)。
// 共有状態 (static 群) と FFI 宣言はこの mod.rs に置き、
// サブモジュールは super::* で参照する
mod overlay;
mod pairing_ui;
mod scope_ui;
mod tray;
mod update_check;
mod wnd_proc;

use overlay::*;
use pairing_ui::*;
use scope_ui::*;
use tray::*;
use update_check::*;
use wnd_proc::*;

/// picker 内の Hwnd (isize) から windows クレートの HWND へ
fn hwnd_of(h: Hwnd) -> HWND {
    HWND(h as *mut c_void)
}
const WM_DESTROY: u32 = 0x0002;
const WM_SIZE: u32 = 0x0005;
const WM_SHOWWINDOW: u32 = 0x0018;
/// WM_SIZE の wparam: 最小化された
const SIZE_MINIMIZED: usize = 1;
const WM_CLOSE: u32 = 0x0010;
const WM_COMMAND: u32 = 0x0111;
const WM_TIMER: u32 = 0x0113;
/// 物理キルスイッチ (F2) のホットキー通知と登録 ID
const WM_HOTKEY: u32 = 0x0312;
const HOTKEY_ID_KILL: i32 = 1;
/// ピン留め (逆コールアウト) のホットキー登録 ID
const HOTKEY_ID_PIN: i32 = 2;
const WM_SETFONT: u32 = 0x0030;
/// サーバスレッド → 窓への「ペアリング要求が来た」通知 (WM_APP + 10)
const WM_APP_PAIRING: u32 = 0x8000 + 10;
/// 矩形選択オーバーレイ → ピッカーへの「選択が終わった」通知 (WM_APP + 11)
const WM_APP_REGION: u32 = 0x8000 + 11;
const WM_PAINT: u32 = 0x000F;
const WM_KEYDOWN: u32 = 0x0100;
const WM_SYSKEYDOWN: u32 = 0x0104;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_CAPTURECHANGED: u32 = 0x0215;
const WM_RBUTTONDOWN: u32 = 0x0204;
const LB_ADDSTRING: usize = 0x0180;
const LB_GETCURSEL: usize = 0x0188;
const LB_SETCURSEL: usize = 0x0186;
const LB_RESETCONTENT: usize = 0x0184;
const BM_GETCHECK: usize = 0x00F0;
const BM_SETCHECK: usize = 0x00F1;

const ID_RADIO_SCREEN: i32 = 201;
const ID_RADIO_WINDOW: i32 = 202;
const ID_LIST: i32 = 203;
const ID_START: i32 = 204;
const ID_STOP: i32 = 205;
const ID_STATUS: i32 = 206;
const ID_PAIR: i32 = 207;
const ID_RADIO_REGION: i32 = 208;
const ID_REGION_SELECT: i32 = 209;
const ID_REGION_LABEL: i32 = 210;
const ID_RADIO_MONITOR: i32 = 211;
const ID_MONITOR_LIST: i32 = 212;
const ID_KEY_LIST: i32 = 213;
const ID_KEY_DELETE: i32 = 214;
const ID_PAIR_OK: i32 = 301;
const ID_PAIR_NO: i32 = 302;
const ID_TAB: i32 = 215;
const ID_SCOPE_LABEL: i32 = 216;
const ID_KEY_LABEL: i32 = 217;
const ID_FRAME_LABEL: i32 = 218;
/// 枠色プリセットのスウォッチ (オーナードローのボタン) の先頭 ID。
/// FRAME_PRESETS の並びで連番にする
const ID_SWATCH_BASE: i32 = 220;
const ID_FRAME_CUSTOM: i32 = 230;
const ID_WIDTH_LABEL: i32 = 231;
const ID_WIDTH_EDIT: i32 = 232;
const ID_WIDTH_SPIN: i32 = 233;
/// 「起動時に前回の範囲で共有する」チェックボックス
const ID_AUTO_START: i32 = 234;
/// 「UI Automation の使用」見出し (STATIC)
const ID_UIA_HEADING: i32 = 239;
/// 「読取を有効にする」チェックボックス (UIA 読み取り)
const ID_UIA_ENABLE: i32 = 235;
/// 「操作を有効にする」チェックボックス (UIA 操作)。
/// 読み取りがオフの間は無効化され、チェックも外れる
const ID_UIA_INVOKE: i32 = 236;
/// 「コンソールを表示する」チェックボックス (「ログ」タブ置き)
const ID_CONSOLE: i32 = 237;
/// 「ログ」タブのログ表示 (読み取り専用の編集コントロール)
const ID_LOG_EDIT: i32 = 238;
/// 「UIA」タブの「最後の取得：…」ラベル
const ID_UIA_LAST_LABEL: i32 = 240;
/// 「UIA」タブの「窓一覧を取得」ボタン
const ID_UIA_FETCH_LIST: i32 = 241;
/// 「UIA」タブの「選択した窓の要素を取得」ボタン
const ID_UIA_FETCH_DETAIL: i32 = 242;
/// 「UIA」タブの取得内容テーブル (ListView)
const ID_UIA_TABLE: i32 = 243;
/// 「UIA」タブの「最小化中の窓を前面に移動可能にする」チェック
const ID_UIA_MINIMIZED: i32 = 244;
/// 「設定」タブのバージョン/モード表示 (STATIC)
const ID_SET_VERSION: i32 = 250;
/// 「設定」タブの「アップデートを確認」ボタン
const ID_SET_UPDATE: i32 = 251;
/// 「設定」タブの更新状態表示 (STATIC)
const ID_SET_UPDATE_STATUS: i32 = 252;
/// 「設定」タブの「Windows の起動時に自動で立ち上げる」チェック
const ID_SET_AUTOSTART: i32 = 253;
/// クリップボード読み取り / 書き込みの許可 (F4、設定タブ)
const ID_CLIP_READ: i32 = 254;
const ID_CLIP_WRITE: i32 = 255;
/// アップデート確認で RC 版も対象にするか (設定タブ)
const ID_UPDATE_RC: i32 = 256;
const ID_CALLOUT_CAPTURE: i32 = 276;
const ID_CALLOUT_COLOR: i32 = 277;
const ID_CALLOUT_BG: i32 = 278;
const ID_CALLOUT_TEXT: i32 = 279;
const ID_AUTH_ADDR: i32 = 280;
const ID_AUTH_BIND_EDIT: i32 = 281;
const ID_NAMED_LIST: i32 = 285;
const ID_NAMED_NAME: i32 = 286;
const ID_NAMED_ADD: i32 = 287;
const ID_NAMED_DELETE: i32 = 288;
const ID_NAMED_LABEL: i32 = 289;
const ID_AUTH_PORT_EDIT: i32 = 282;
/// 認証タブ: 待ち受けの現在状態表示と再起動ボタン (公開タブと同形)
const ID_AUTH_STATE: i32 = 298;
const ID_AUTH_RESTART: i32 = 299;
/// キルスイッチ表示ラベルと変更ボタン (ホットキータブ)
const ID_KILL_LABEL: i32 = 257;
const ID_KILL_CHANGE: i32 = 258;
/// ピン留めホットキー表示ラベルと変更ボタン (ホットキータブ)
const ID_PIN_LABEL: i32 = 295;
const ID_PIN_CHANGE: i32 = 296;
/// 「ピンを追加」ボタン (ホットキータブ、共有中のみ有効)
const ID_PIN_ADD: i32 = 297;
/// 「ホットキー」タブ: 見出しと各行 (アクション名・トレイ表示)
const ID_HK_HEADING: i32 = 310;
const ID_HK_TRAY_STOP: i32 = 311;
const ID_HK_TRAY_PIN: i32 = 312;
const ID_HK_TRAY_OPEN: i32 = 313;
const ID_HK_TRAY_EXIT: i32 = 314;
const ID_HK_ROW_STOP: i32 = 315;
const ID_HK_ROW_PIN: i32 = 316;
const ID_HK_ROW_OPEN: i32 = 317;
const ID_HK_ROW_EXIT: i32 = 318;
const ID_HK_NOTE: i32 = 319;
/// 共有タブ「色の設定」ボタンと、色の設定ウィンドウの OK/キャンセル
const ID_COLOR_SETTINGS: i32 = 320;
const ID_COLOR_OK: i32 = 321;
const ID_COLOR_CANCEL: i32 = 322;
/// 共有タブ「ピン追加」ボタン (ホットキータブの ID_PIN_ADD と同機能)
const ID_PIN_ADD_SHARE: i32 = 323;
const ID_COLOR_WIDTH_LABEL: i32 = 324;
const ID_COLOR_WIDTH_EDIT: i32 = 325;
const ID_COLOR_WIDTH_SPIN: i32 = 326;
/// 「認証」タブの公開ポート（標準MCPクライアント用）節
const ID_PUB_HEADING: i32 = 260;
/// 公開ポートを有効にするか
const ID_PUB_ENABLE: i32 = 261;
/// ポート番号のラベル
const ID_PUB_PORT_LABEL: i32 = 262;
/// ポート番号の入力欄
const ID_PUB_PORT_EDIT: i32 = 263;
/// ゲートトークンの発行状態の表示
const ID_PUB_TOKEN_LABEL: i32 = 264;
/// ゲートトークンの発行ボタン
const ID_PUB_TOKEN_NEW: i32 = 265;
/// ゲートトークンの無効化ボタン
const ID_PUB_TOKEN_REVOKE: i32 = 266;
/// 発行したトークンの表示欄 (この窓でのみ・読み取り専用)
const ID_PUB_TOKEN_EDIT: i32 = 267;
/// 公開ポート節の注記
const ID_PUB_NOTE: i32 = 268;
/// 発行したトークンのコピーボタン
const ID_PUB_TOKEN_COPY: i32 = 269;
/// コピーボタン左の残り秒数表示 (ゲート / 名前付き)
const ID_PUB_COUNTDOWN: i32 = 292;
/// 名前付きトークンの表示欄 (ゲートとは別に持つ)
const ID_NAMED_TOKEN_EDIT: i32 = 294;
/// 手動鍵登録 (C6): 公開鍵貼り付け欄・名前欄・登録ボタン
const ID_KEY_MANUAL_LABEL: i32 = 270;
const ID_KEY_MANUAL_EDIT: i32 = 271;
const ID_KEY_MANUAL_NAME: i32 = 272;
const ID_KEY_MANUAL_ADD: i32 = 273;
/// 公開タブ: 現在状態表示と再起動ボタン
const ID_PUB_STATE: i32 = 274;
const ID_PUB_RESTART: i32 = 275;
/// トレイメニューの項目 ID (WM_COMMAND ではなく TrackPopupMenu の
/// 戻り値で受けるので、コントロール ID とは別枠でよい)
const ID_TRAY_OPEN: i32 = 401;
const ID_TRAY_STOP: i32 = 402;
const ID_TRAY_EXIT: i32 = 403;
const ID_TRAY_PIN_ADD: i32 = 404;
const ID_TRAY_PIN_CLEAR: i32 = 405;
/// トレイアイコンからのコールバック (WM_APP + 20)
const WM_APP_TRAY: u32 = 0x8000 + 20;
/// 更新ワーカー → 窓への完了通知 (WM_APP + 21)。wparam:
/// 0 = 状態表示の更新だけ (処理は継続中)、1 = 完了、2 = 完了
/// + 自己再起動 (Standalone での更新適用)、3 = 完了 (エラー)。
/// 完了時はボタンを再有効化し、結果はダイアログで出す
const WM_APP_UPDATE: u32 = 0x8000 + 21;
/// 更新ワーカー → 窓への確認依頼 (WM_APP + 22)。更新するか
/// どうかの確認ダイアログは窓のスレッドで出す (ワーカー
/// スレッドから別スレッド所有の窓をオーナーにしてモーダル
/// ダイアログを出すと、入力キューのアタッチによるデッド
/// ロックやフォーカス異常の恐れがあり、確認中に窓が閉じ
/// られると無効な HWND を参照する)。ワーカーは
/// UPDATE_CONFIRM のチャネルで結果を待つ
const WM_APP_UPDATE_CONFIRM: u32 = 0x8000 + 22;

/// ListView (SysListView32) のメッセージと構造体まわり
const LVM_FIRST: usize = 0x1000;
const LVM_INSERTCOLUMNW: usize = LVM_FIRST + 97;
const LVM_INSERTITEMW: usize = LVM_FIRST + 77;
const LVM_SETITEMTEXTW: usize = LVM_FIRST + 116;
const LVM_DELETEALLITEMS: usize = LVM_FIRST + 9;
const LVM_GETNEXTITEM: usize = LVM_FIRST + 12;
/// LVNI_SELECTED (選択行の検索)
const LVNI_SELECTED: isize = 0x0002;
// LVCOLUMNW / LVITEMW と LVIF_* / LVCF_* 定数は windows
// クレートのものを使う (使うのはテキストまわりだけだが、
// 構造体はフルレイアウトのものが正)

const WM_DRAWITEM: u32 = 0x002B;
/// WM_COMMAND の通知コード (wparam 上位ワード)
const EN_CHANGE: i32 = 0x0300;
const EN_KILLFOCUS: i32 = 0x0200;
/// アップダウンコントロール (msctls_updown32) のメッセージ
const UDM_SETBUDDY: u32 = 0x0400 + 105;
const UDM_SETRANGE32: u32 = 0x0400 + 111;
const UDM_SETPOS32: u32 = 0x0400 + 113;

/// 枠色のプリセット (COLORREF = 0x00BBGGRR)。スウォッチの並び順
const FRAME_PRESETS: [u32; 7] = [
    0x000000FF, // 赤 FF0000
    0x000080FF, // オレンジ FF8000
    0x0000FFFF, // 黄 FFFF00
    0x0000FF00, // 緑 00FF00
    0x00FFFF00, // シアン 00FFFF
    0x00FF00FF, // マゼンタ FF00FF
    0x00FFFFFF, // 白 FFFFFF
];
const WM_NOTIFY: u32 = 0x004E;
/// タブの選択変更通知 (TCN_FIRST = -550 の -1)
const TCN_SELCHANGE: i32 = -551;
const TCM_GETCURSEL: usize = 0x130B;
const TCM_INSERTITEMW: usize = 0x133E;

// ---------- テーマまわり (TC の設定ウィンドウと同じ方式) ----------
const WM_ERASEBKGND: u32 = 0x0014;
const WM_SETTINGCHANGE: u32 = 0x001A;
const WM_CTLCOLORLISTBOX: u32 = 0x0134;
const WM_CTLCOLOREDIT: u32 = 0x0133;
const WM_CTLCOLORBTN: u32 = 0x0135;
const WM_CTLCOLORSTATIC: u32 = 0x0138;
const COLOR_WINDOW: i32 = 5;
const COLOR_WINDOWTEXT: i32 = 8;

#[repr(C)]
struct WndClassW {
    style: u32,
    wnd_proc: usize,
    cls_extra: i32,
    wnd_extra: i32,
    instance: isize,
    icon: isize,
    cursor: isize,
    background: isize,
    menu_name: *const u16,
    class_name: *const u16,
}

#[repr(C)]
#[derive(Default)]
struct Msg {
    hwnd: Hwnd,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    pt_x: i32,
    pt_y: i32,
}

#[repr(C)]
#[derive(Default)]
struct PaintStruct {
    hdc: isize,
    erase: i32,
    rc_left: i32,
    rc_top: i32,
    rc_right: i32,
    rc_bottom: i32,
    restore: i32,
    inc_update: i32,
    reserved: [u8; 32],
}

/// WM_NOTIFY の先頭 (NMHDR)
#[repr(C)]
struct NmHdr {
    hwnd: Hwnd,
    id: usize,
    code: i32,
}

/// タブ項目 (TCITEMW)
#[repr(C)]
struct TcItemW {
    mask: u32,
    state: u32,
    state_mask: u32,
    text: *mut u16,
    text_max: i32,
    image: i32,
    lparam: isize,
}

/// WM_DRAWITEM の引数 (DRAWITEMSTRUCT)。スウォッチの
/// オーナードロー描画で使う
#[repr(C)]
struct DrawItemStruct {
    ctl_type: u32,
    ctl_id: u32,
    item_id: u32,
    item_action: u32,
    item_state: u32,
    hwnd_item: Hwnd,
    hdc: isize,
    rc_item: win32::Rect,
    item_data: usize,
}

#[link(name = "user32")]
#[link(name = "gdi32")]
#[link(name = "kernel32")]
extern "system" {
    fn RegisterClassW(cls: *const WndClassW) -> u16;
    fn CreateWindowExW(ex: u32, class: *const u16, name: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: Hwnd, menu: isize, inst: isize, param: *mut c_void) -> Hwnd;
    fn DefWindowProcW(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize;
    fn GetMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
    fn UpdateWindow(hwnd: Hwnd) -> i32;
    fn SendMessageW(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize;
    fn SetWindowTextW(hwnd: Hwnd, text: *const u16) -> i32;
    fn GetWindowTextW(hwnd: Hwnd, text: *mut u16, max: i32) -> i32;
    fn SetClassLongPtrW(hwnd: Hwnd, index: i32, new_long: isize) -> isize;
    fn GetDlgItem(hwnd: Hwnd, id: i32) -> Hwnd;
    fn GetDlgCtrlID(hwnd: Hwnd) -> i32;
    fn LoadCursorW(inst: isize, name: *const u16) -> isize;
    fn EnableWindow(hwnd: Hwnd, enable: i32) -> i32;
    fn PostQuitMessage(code: i32);
    fn DestroyWindow(hwnd: Hwnd) -> i32;
    fn PostMessageW(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> i32;
    fn RegisterWindowMessageW(text: *const u16) -> u32;
    fn SetTimer(hwnd: Hwnd, id: usize, elapse: u32, proc_: usize) -> usize;
    fn KillTimer(hwnd: Hwnd, id: usize) -> i32;
    fn RegisterHotKey(hwnd: Hwnd, id: i32, modifiers: u32, vk: u32) -> i32;
    fn GetKeyState(vk: i32) -> i16;
    fn UnregisterHotKey(hwnd: Hwnd, id: i32) -> i32;
    fn SetWindowPos(hwnd: Hwnd, after: Hwnd, x: i32, y: i32, w: i32, h: i32, flags: u32) -> i32;
    fn SetLayeredWindowAttributes(hwnd: Hwnd, key: u32, alpha: u8, flags: u32) -> i32;
    fn SetWindowDisplayAffinity(hwnd: Hwnd, affinity: u32) -> i32;
    fn GetSystemMetrics(index: i32) -> i32;
    fn SetForegroundWindow(hwnd: Hwnd) -> i32;
    fn SetFocus(hwnd: Hwnd) -> Hwnd;
    fn SetCapture(hwnd: Hwnd) -> Hwnd;
    fn ReleaseCapture() -> i32;
    fn InvalidateRect(hwnd: Hwnd, rect: *const win32::Rect, erase: i32) -> i32;
    fn GetClientRect(hwnd: Hwnd, rect: *mut win32::Rect) -> i32;
    fn GetWindowRect(hwnd: Hwnd, rect: *mut win32::Rect) -> i32;
    fn BeginPaint(hwnd: Hwnd, ps: *mut PaintStruct) -> isize;
    fn EndPaint(hwnd: Hwnd, ps: *const PaintStruct) -> i32;
    fn FillRect(hdc: isize, rect: *const win32::Rect, brush: isize) -> i32;
    fn FrameRect(hdc: isize, rect: *const win32::Rect, brush: isize) -> i32;
    fn SelectObject(hdc: isize, obj: isize) -> isize;
    fn SetBkMode(hdc: isize, mode: i32) -> i32;
    fn SetTextColor(hdc: isize, color: u32) -> u32;
    fn DrawTextW(hdc: isize, text: *const u16, count: i32, rect: *mut win32::Rect, format: u32) -> i32;
    fn SetWindowRgn(hwnd: Hwnd, rgn: isize, redraw: i32) -> i32;
    fn CreateRectRgn(x1: i32, y1: i32, x2: i32, y2: i32) -> isize;
    fn CombineRgn(dst: isize, src1: isize, src2: isize, mode: i32) -> i32;
    fn CreateSolidBrush(color: u32) -> isize;
    fn CreatePen(style: i32, width: i32, color: u32) -> isize;
    fn Polygon(hdc: isize, points: *const POINT, count: i32) -> i32;
    fn DeleteObject(obj: isize) -> i32;
    fn GetDpiForSystem() -> u32;
    fn AdjustWindowRectEx(rect: *mut win32::Rect, style: u32, menu: i32, ex_style: u32) -> i32;
    fn GetModuleHandleW(name: *const u16) -> isize;
    fn CreateFontW(h: i32, w: i32, esc: i32, ori: i32, weight: i32, italic: u32, underline: u32, strike: u32, charset: u32, out: u32, clip: u32, quality: u32, pitch: u32, face: *const u16) -> isize;
    fn GetSysColor(index: i32) -> u32;
    fn SetBkColor(hdc: isize, color: u32) -> u32;
    fn EnumChildWindows(hwnd: Hwnd, proc_: usize, lparam: isize) -> i32;
}

// ---------- トレイ (単独モード) まわりの FFI ----------
// NOTIFYICONDATAW / Shell_NotifyIconW、GetCursorPos / POINT は
// windows クレートのものを使う。アイコン生成側 (ICONINFO /
// BITMAPINFO、CreateDIBSection / CreateBitmap /
// CreateIconIndirect) は trayicon モジュールへ切り出した。
// ポップアップメニューまわりだけ手書きのまま: クレートの
// TrackPopupMenu は戻り値が BOOL 型で、TPM_RETURNCMD で
// 選択項目 ID が返る実 API の意味を表せないため

#[link(name = "user32")]
extern "system" {
    fn CreatePopupMenu() -> Hwnd;
    fn AppendMenuW(menu: Hwnd, flags: u32, id: usize, text: *const u16) -> i32;
    fn DestroyMenu(menu: Hwnd) -> i32;
    fn TrackPopupMenu(menu: Hwnd, flags: u32, x: i32, y: i32, res: i32, hwnd: Hwnd, rect: *const c_void) -> u32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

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
/// 物理キルスイッチ (F2) を登録済みかどうか (GUI スレッド専用)
static KILL_HOTKEY_REGISTERED: Mutex<bool> = Mutex::new(false);
/// キルスイッチのキー入力待ち中かどうか (GUI スレッド専用)
static KILL_CAPTURING: Mutex<bool> = Mutex::new(false);
/// ピン留めホットキーを登録済みかどうか (GUI スレッド専用)
static PIN_HOTKEY_REGISTERED: Mutex<bool> = Mutex::new(false);
/// ピン留めのキー入力待ち中かどうか (GUI スレッド専用)
static PIN_CAPTURING: Mutex<bool> = Mutex::new(false);
/// 色選択ダイアログのカスタム色パレット (ChooseColorW に渡す)
static CUST_COLORS: Mutex<[u32; 16]> = Mutex::new([0; 16]);
/// テーマの背景ブラシと (背景色, 文字色)。picker_apply_theme が
/// 現在の OS テーマに合わせて差し替え、WM_ERASEBKGND と
/// WM_CTLCOLOR* がここを参照する (TC の SettingsUi の
/// bg_brush / bg_color / text_color に相当)
static THEME_BRUSH: Mutex<isize> = Mutex::new(0);
static THEME_COLORS: Mutex<(u32, u32)> = Mutex::new((0, 0));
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
        0x40000000 | 0x10000000 | style, // WS_CHILD | WS_VISIBLE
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

/// Windows のアプリテーマがダークかどうか
/// (HKCU\...\Themes\Personalize の AppsUseLightTheme、0 = ダーク)。
/// 読めなければライト扱い。TC の設定ウィンドウと同じ読み方で、
/// 両窓のテーマ判定が食い違わないようにする
fn system_dark_mode() -> bool {
    unsafe {
        let mut key = HKEY::default();
        let sub = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()), None, KEY_READ, &mut key) != ERROR_SUCCESS {
            return false;
        }
        let name = wide("AppsUseLightTheme");
        let mut typ = REG_VALUE_TYPE::default();
        let mut data: u32 = 1;
        let mut len: u32 = 4;
        let rc = RegQueryValueExW(key, PCWSTR(name.as_ptr()), None, Some(&mut typ), Some(&mut data as *mut u32 as *mut u8), Some(&mut len));
        let _ = RegCloseKey(key);
        rc == ERROR_SUCCESS && data == 0
    }
}

/// テーマ色 (COLORREF)。背景はラベル・窓地・入力欄で共用する
/// 単一色にし、コントロール種別ごとの色帯が出ないようにする
/// のが要 (TC の設定ウィンドウと同じ)
fn theme_colors(dark: bool) -> (u32, u32) {
    if dark {
        (0x0020_2020, 0x00FF_FFFF) // 背景 #202020 / 文字 白
    } else {
        unsafe { (GetSysColor(COLOR_WINDOW), GetSysColor(COLOR_WINDOWTEXT)) }
    }
}

/// タイトルバーを OS テーマに合わせる (古い Windows では
/// 失敗するが無視)
fn set_dark_titlebar(hwnd: Hwnd, dark: bool) {
    let v: i32 = if dark { 1 } else { 0 };
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd_of(hwnd), DWMWA_USE_IMMERSIVE_DARK_MODE, &v as *const i32 as *const c_void, 4);
    }
}

/// EnumChildWindows のコールバック: 子コントロールを Vec に集める
unsafe extern "system" fn theme_collect_child(hwnd: Hwnd, lparam: isize) -> i32 {
    let v = &mut *(lparam as *mut Vec<Hwnd>);
    v.push(hwnd);
    1
}

/// ピッカー全体へ現在のテーマを適用する (生成直後と OS の
/// テーマ変更時)。背景ブラシ・タイトルバー・各コントロールの
/// テーマをまとめて差し替える、TC の settings_apply_theme と
/// 同じ手順。TC はコントロールの HWND 一覧を保持しているが、
/// ピッカーは ID で引く作りなので、対象は子窓の列挙で集める
unsafe fn picker_apply_theme(hwnd: Hwnd) {
    let dark = system_dark_mode();
    let (bg, text) = theme_colors(dark);
    set_dark_titlebar(hwnd, dark);
    let new_brush = CreateSolidBrush(bg);
    {
        let mut b = THEME_BRUSH.lock().unwrap();
        if *b != 0 {
            DeleteObject(*b);
        }
        *b = new_brush;
    }
    *THEME_COLORS.lock().unwrap() = (bg, text);
    let theme_name = if dark { wide("DarkMode_Explorer") } else { wide("") };
    let mut all: Vec<Hwnd> = Vec::new();
    EnumChildWindows(hwnd, theme_collect_child as *const () as usize, &mut all as *mut Vec<Hwnd> as isize);
    for h in all {
        // ラジオボタンは DarkMode_Explorer で文字が黒くなるため除外
        let id = GetDlgCtrlID(h);
        if dark && [ID_RADIO_SCREEN, ID_RADIO_WINDOW, ID_RADIO_REGION, ID_RADIO_MONITOR].contains(&id) {
            let empty = wide("");
            let _ = SetWindowTheme(hwnd_of(h), PCWSTR(empty.as_ptr()), PCWSTR(empty.as_ptr()));
        } else {
            let _ = SetWindowTheme(hwnd_of(h), PCWSTR(theme_name.as_ptr()), PCWSTR::null());
        }
        InvalidateRect(h, std::ptr::null(), 1);
    }
    // ListView は WM_CTLCOLOR* を見ないので色を直接送る。
    let lv = GetDlgItem(hwnd, ID_UIA_TABLE);
    if lv != 0 {
        SendMessageW(lv, 0x1001, 0, bg as isize); // LVM_SETBKCOLOR
        SendMessageW(lv, 0x1026, 0, bg as isize); // LVM_SETTEXTBKCOLOR
        SendMessageW(lv, 0x1024, 0, text as isize); // LVM_SETTEXTCOLOR
    }
    for id in [ID_PUB_TOKEN_COPY, 291] { let h = GetDlgItem(hwnd, id); if h != 0 { let f = CreateFontW(-px(16), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 0, 0, wide("Segoe Fluent Icons").as_ptr()); SendMessageW(h, WM_SETFONT, f as usize, 1); } }
    InvalidateRect(hwnd, std::ptr::null(), 1);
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
        let class_name = wide("TouchCursorMCPicker");
        let cls = WndClassW {
            style: 0,
            wnd_proc: wnd_proc as *const () as usize,
            cls_extra: 0,
            wnd_extra: 0,
            instance: GetModuleHandleW(std::ptr::null()),
            icon: trayicon::window_icon(32),
            cursor: LoadCursorW(0, 32512 as *const u16),
            background: 0, // クラスブラシは持たない (地は WM_ERASEBKGND でテーマ色を塗る)
            menu_name: std::ptr::null(),
            class_name: class_name.as_ptr(),
        };
        RegisterClassW(&cls);
        let dlg_class_name = wide("TouchCursorMCPairDlg");
        let dlg_cls = WndClassW {
            style: 0,
            wnd_proc: pair_dialog_proc as *const () as usize,
            cls_extra: 0,
            wnd_extra: 0,
            instance: GetModuleHandleW(std::ptr::null()),
            icon: trayicon::window_icon(32),
            cursor: LoadCursorW(0, 32512 as *const u16),
            background: 16,
            menu_name: std::ptr::null(),
            class_name: dlg_class_name.as_ptr(),
        };
        RegisterClassW(&dlg_cls);
        let color_class_name = wide("TouchCursorMCPColorDlg");
        let color_cls = WndClassW {
            style: 0,
            wnd_proc: color_dialog_proc as *const () as usize,
            cls_extra: 0,
            wnd_extra: 0,
            instance: GetModuleHandleW(std::ptr::null()),
            icon: trayicon::window_icon(32),
            cursor: LoadCursorW(0, 32512 as *const u16),
            background: 0, // 地は WM_ERASEBKGND でテーマ色を塗る
            menu_name: std::ptr::null(),
            class_name: color_class_name.as_ptr(),
        };
        RegisterClassW(&color_cls);
        let region_class_name = wide("TouchCursorMCPRegion");
        let region_cls = WndClassW {
            style: 0,
            wnd_proc: region_proc as *const () as usize,
            cls_extra: 0,
            wnd_extra: 0,
            instance: GetModuleHandleW(std::ptr::null()),
            icon: 0,
            cursor: LoadCursorW(0, 32515 as *const u16),
            background: 0,
            menu_name: std::ptr::null(),
            class_name: region_class_name.as_ptr(),
        };
        RegisterClassW(&region_cls);
        let callout_class_name = wide("TouchCursorMCPCallout");
        let callout_cls = WndClassW {
            style: 0,
            wnd_proc: callout_proc as *const () as usize,
            cls_extra: 0,
            wnd_extra: 0,
            instance: GetModuleHandleW(std::ptr::null()),
            icon: 0,
            // 吹き出し本体はクリックを受ける (× / ドラッグ) ので
            // 矢印カーソルを明示する (0 だと前窓のまま固まる)
            cursor: LoadCursorW(0, 32512 as *const u16), // IDC_ARROW
            background: 0,
            menu_name: std::ptr::null(),
            class_name: callout_class_name.as_ptr(),
        };
        RegisterClassW(&callout_cls);
        let callout_frame_name = wide("TouchCursorMCPCalloutFrame");
        let callout_frame_cls = WndClassW {
            style: 0,
            wnd_proc: callout_frame_proc as *const () as usize,
            cls_extra: 0,
            wnd_extra: 0,
            instance: GetModuleHandleW(std::ptr::null()),
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: std::ptr::null(),
            class_name: callout_frame_name.as_ptr(),
        };
        RegisterClassW(&callout_frame_cls);
        // ピン留め (逆コールアウト) のバッジと強調枠
        let pin_class_name = wide("TouchCursorMCPPin");
        let pin_cls = WndClassW {
            style: 0,
            wnd_proc: pin_proc as *const () as usize,
            cls_extra: 0,
            wnd_extra: 0,
            instance: GetModuleHandleW(std::ptr::null()),
            icon: 0,
            // バッジはクリックを受ける (クリックで消える) ので
            // カーソルを明示する (0 だと前窓のまま固まる)
            cursor: LoadCursorW(0, 32649 as *const u16), // IDC_HAND
            background: 0,
            menu_name: std::ptr::null(),
            class_name: pin_class_name.as_ptr(),
        };
        RegisterClassW(&pin_cls);
        let pin_frame_name = wide("TouchCursorMCPPinFrame");
        let pin_frame_cls = WndClassW {
            style: 0,
            wnd_proc: pin_frame_proc as *const () as usize,
            cls_extra: 0,
            wnd_extra: 0,
            instance: GetModuleHandleW(std::ptr::null()),
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: std::ptr::null(),
            class_name: pin_frame_name.as_ptr(),
        };
        RegisterClassW(&pin_frame_cls);
        // 窓サイズは「欲しいクライアント領域」から逆算する。
        // タイトルバーや枠の分を直書きで足すと、環境によっては
        // 高さが足りず最下段のコントロールが切れるため。
        // クライアントは 400x514 (タブは上部の帯のみ + タブ外の
        // 状態行 20 と上下の余白)
        let mut want = win32::Rect { left: 0, top: 0, right: px(400), bottom: px(514) };
        AdjustWindowRectEx(&mut want, 0x00CA0000, 0, 0);
        let (win_w, win_h) = (want.right - want.left, want.bottom - want.top);
        // 位置は従来どおり (120, 120)。ただし窓がワークエリアの
        // 右端・下端を超える場合は内側へ寄せる
        let (mut pos_x, mut pos_y) = (120, 120);
        let win_rect = win32::Rect { left: pos_x, top: pos_y, right: pos_x + win_w, bottom: pos_y + win_h };
        if let Some(work) = win32::work_area_for_rect(&win_rect) {
            if pos_x + win_w > work.right {
                pos_x = (work.right - win_w).max(work.left);
            }
            if pos_y + win_h > work.bottom {
                pos_y = (work.bottom - win_h).max(work.top);
            }
        }
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            wide("TouchCursorMCP - 共有の設定").as_ptr(),
            // WS_MINIMIZEBOX を足して最小化できるようにする
            // (設定窓が作業の邪魔にならないよう退かせるため)。
            // 最小化/復元は DefWindowProcW の既定動作に任せる
            0x00CA0000, // WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX
            pos_x,
            pos_y,
            win_w,
            win_h,
            0,
            0,
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null_mut(),
        );
        if hwnd == 0 {
            // 起動の致命的失敗は、コンソールの有無にかかわらず
            // 持ち主に届くようエラーボックスで知らせる
            win32::error_box(0, "[TouchCursorMCP] failed to create picker window", "TouchCursorMCP");
            return;
        }
        *MAIN_HWND.lock().unwrap() = hwnd;
        // 共有範囲を示す赤枠オーバーレイ。クリック透過＋最前面で、
        // 中身はリージョンで枠だけに抜く。自プロセスの窓なので
        // 窓列挙 (自窓除外) には混ざらない。位置と表示は
        // update_frame が 250ms タイマで追随させる
        let frame_class_name = wide("TouchCursorMCPFrame");
        let frame_cls = WndClassW {
            style: 0,
            wnd_proc: frame_proc as *const () as usize,
            cls_extra: 0,
            wnd_extra: 0,
            instance: GetModuleHandleW(std::ptr::null()),
            icon: 0,
            cursor: 0,
            background: CreateSolidBrush(0x000000FF), // 赤 (COLORREF は BGR)
            menu_name: std::ptr::null(),
            class_name: frame_class_name.as_ptr(),
        };
        RegisterClassW(&frame_cls);
        let fh = CreateWindowExW(
            0x00000008 | 0x00000020 | 0x08000000 | 0x00000080, // WS_EX_TOPMOST | TRANSPARENT | NOACTIVATE | TOOLWINDOW
            frame_class_name.as_ptr(),
            wide("").as_ptr(),
            0x80000000, // WS_POPUP
            0,
            0,
            100,
            100,
            0,
            0,
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null_mut(),
        );
        *FRAME_HWND.lock().unwrap() = fh;
        // 未共有時のプレビュー枠オーバーレイ。実線の赤枠と違い、
        // ドット線 (preview_proc が描く) で「まだ共有していない
        // 候補」だと分かるようにする。透過はカラーキーでは
        // なく、窓自体をドットの形にリージョンで切り抜いて
        // 行う (update_preview が SetWindowRgn で設定する)。
        // カラーキー時代はキー色のマゼンタが枠色のプリセット
        // と衝突し、マゼンタを選ぶと枠が消えた (v0.5.1 で
        // 方式変更)。窓が存在するのはドットの部分だけなので
        // 背景ブラシも要らない (リージョン内は WM_PAINT の
        // 塗りで全面が覆われる)。
        // クリック透過＋最前面、自プロセスの窓なので窓列挙には
        // 混ざらない。表示位置は update_preview が 250ms タイマで
        // 候補に追随させる
        let preview_class_name = wide("TouchCursorMCPPreview");
        let preview_cls = WndClassW {
            style: 0,
            wnd_proc: preview_proc as *const () as usize,
            cls_extra: 0,
            wnd_extra: 0,
            instance: GetModuleHandleW(std::ptr::null()),
            icon: 0,
            cursor: 0,
            background: 0, // 背景ブラシなし (リージョンで切り抜くため)
            menu_name: std::ptr::null(),
            class_name: preview_class_name.as_ptr(),
        };
        RegisterClassW(&preview_cls);
        let ph = CreateWindowExW(
            0x00000008 | 0x00000020 | 0x08000000 | 0x00000080, // TOPMOST | TRANSPARENT | NOACTIVATE | TOOLWINDOW
            preview_class_name.as_ptr(),
            wide("").as_ptr(),
            0x80000000, // WS_POPUP
            0,
            0,
            100,
            100,
            0,
            0,
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null_mut(),
        );
        *PREVIEW_HWND.lock().unwrap() = ph;
        // 上部のタブで「共有」「認証」「UIA」「ログ」
        // 「設定」を切り替える (鍵まわりを同じ窓に積んだら縦に
        // 収まらなくなったため)。
        // コントロールは全部この窓の子で、タブ切替時は apply_tab が
        // グループごとに表示/非表示する。
        // タブはツマミの帯だけ (ページ全面にするとダーク時も
        // 明るい灰色の面が残るため)。ページの枠線は親の
        // WM_ERASEBKGND でテーマ色の 1px 線として描く
        let _ = InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES | ICC_TAB_CLASSES | ICC_UPDOWN_CLASS,
        });
        let tab = child(hwnd, "SysTabControl32", "", 0, 8, 8, 384, 34, ID_TAB);
        for (i, label) in ["共有", "認証", "公開", "UIA", "ログ", "ホットキー", "設定"].iter().enumerate() {
            let mut text = wide(label);
            let item = TcItemW {
                mask: 0x00000001, // TCIF_TEXT
                state: 0,
                state_mask: 0,
                text: text.as_mut_ptr(),
                text_max: 0,
                image: 0,
                lparam: 0,
            };
            SendMessageW(tab, TCM_INSERTITEMW as u32, i, &item as *const TcItemW as isize);
        }
        // --- 「共有」タブ ---
        // 開始/終了は一番上 (操作の中心)。ボタンは右端 (x=384)
        // 揃え、ラベルは左
        child(hwnd, "BUTTON", "共有を開始", 0, 112, 44, 130, 30, ID_START);
        let stop = child(hwnd, "BUTTON", "共有を止める", 0, 254, 44, 130, 30, ID_STOP);
        child(hwnd, "STATIC", "共有する範囲", 0, 16, 84, 200, 20, ID_SCOPE_LABEL);
        let r_screen = child(hwnd, "BUTTON", "画面全体", 0x00000009 | 0x00020000, 16, 108, 76, 22, ID_RADIO_SCREEN);
        let _r_window = child(hwnd, "BUTTON", "ウィンドウのみ", 0x00000009, 96, 108, 104, 22, ID_RADIO_WINDOW);
        let _r_region = child(hwnd, "BUTTON", "範囲選択", 0x00000009, 204, 108, 96, 22, ID_RADIO_REGION);
        let _r_monitor = child(hwnd, "BUTTON", "モニタ", 0x00000009, 304, 108, 80, 22, ID_RADIO_MONITOR);
        // 一覧は高さ 100 (約5行)。空いた分に吹き出し設定を置く
        let list = child(hwnd, "LISTBOX", "", 0x0001 | 0x00800000 | 0x00200000, 16, 134, 368, 100, ID_LIST);
        // モニタリストは窓リストと同じ場所に重ね、モードで出し分ける
        let mlist = child(hwnd, "LISTBOX", "", 0x0001 | 0x00800000 | 0x00200000, 16, 134, 368, 100, ID_MONITOR_LIST);
        child(hwnd, "STATIC", "範囲: 未選択", 0, 16, 242, 140, 20, ID_REGION_LABEL);
        let region_btn = child(hwnd, "BUTTON", "範囲選択", 0, 164, 238, 104, 28, ID_REGION_SELECT);
        let pin_add_share = child(hwnd, "BUTTON", "ピン追加", 0, 276, 238, 108, 28, ID_PIN_ADD_SHARE);
        // 前回範囲での自動開始 (既定オフ)。オフの間は起動して
        // も共有は自動で始まらず、従来どおり開始ボタンから。
        // 枠設定と同じく共有中でも切り替えられ、変更はその場
        // で ini に保存される (効くのは次回起動時)
        child(hwnd, "BUTTON", "起動時に前回の範囲で共有する", 0x00000003, 16, 274, 250, 22, ID_AUTO_START); // BS_AUTOCHECKBOX
        // クリップボードの読み書き許可 (F4)。中身に秘密情報が
        // 入り得るため既定オフで、読み / 書き別トグル。変更は
        // その場で ini に保存され門番へ即反映される
        child(hwnd, "BUTTON", "クリップボードの読み取りを許可する", 0x00000003, 16, 302, 368, 22, ID_CLIP_READ); // BS_AUTOCHECKBOX
        child(hwnd, "BUTTON", "クリップボードへの書き込みを許可する", 0x00000003, 16, 326, 368, 22, ID_CLIP_WRITE); // BS_AUTOCHECKBOX
        // 吹き出しのキャプチャ含める/色の設定 (色はプレビュー
        // 付きの別ウィンドウで変える。A10)
        child(hwnd, "BUTTON", "吹き出しをキャプチャに含める", 0x00000003, 16, 356, 236, 22, ID_CALLOUT_CAPTURE); // BS_AUTOCHECKBOX
        child(hwnd, "BUTTON", "色の設定", 0, 264, 352, 120, 28, ID_COLOR_SETTINGS);
        // --- 枠 (プレビュー/共有中) の色と太さ。両枠で共通の
        // 設定で、変更はプレビューへ即反映され ini にも残る。
        // 共有中でも変えられるよう、set_sharing_ui の無効化
        // 対象には入れない
        child(hwnd, "STATIC", "枠の色", 0, 16, 394, 44, 20, ID_FRAME_LABEL);
        for i in 0..FRAME_PRESETS.len() {
            // BS_OWNERDRAW: 中身は draw_swatch が描く
            child(hwnd, "BUTTON", "", 0x0000000B, 62 + i as i32 * 24, 390, 20, 20, ID_SWATCH_BASE + i as i32);
        }
        child(hwnd, "BUTTON", "カスタム", 0, 232, 388, 62, 24, ID_FRAME_CUSTOM);
        child(hwnd, "STATIC", "太さ", 0, 300, 394, 26, 20, ID_WIDTH_LABEL);
        let width_edit = child(hwnd, "EDIT", "", 0x00002000 | 0x00800000, 328, 390, 40, 22, ID_WIDTH_EDIT); // ES_NUMBER | WS_BORDER
        let spin = child(
            hwnd,
            "msctls_updown32",
            "",
            0x0002 | 0x0004 | 0x0020 | 0x0080, // UDS_SETBUDDYINT | ALIGNRIGHT | ARROWKEYS | NOTHOUSANDS
            328,
            390,
            16,
            22,
            ID_WIDTH_SPIN,
        );
        let cur_width = *shared.frame_width.lock().unwrap();
        SendMessageW(spin, UDM_SETBUDDY, width_edit as usize, 0);
        SendMessageW(spin, UDM_SETRANGE32, frame::MIN_FRAME_WIDTH as usize, frame::MAX_FRAME_WIDTH as isize);
        SendMessageW(spin, UDM_SETPOS32, 0, cur_width as isize);
        SetWindowTextW(width_edit, wide(&cur_width.to_string()).as_ptr());
        // --- 「認証」タブ ---
        child(hwnd, "STATIC", "待ち受け:", 0, 16, 44, 200, 20, ID_AUTH_ADDR);
        // IP は編集可能なプルダウン (CBS_DROPDOWN)。候補は
        // 0.0.0.0 / 127.0.0.1 / この PC の実 IP。高さは
        // ドロップダウンを開いたときの分
        child(hwnd, "COMBOBOX", "", 0x00000002 | 0x00000040 | 0x00200000, 216, 42, 110, 132, ID_AUTH_BIND_EDIT);
        child(hwnd, "EDIT", "", 0x00002000 | 0x00800000, 332, 42, 52, 22, ID_AUTH_PORT_EDIT);
        // 現在状態は公開タブと同じく幅いっぱいの独立行
        // (IP が長いと 230px では「再起動で反映」が切れる)
        child(hwnd, "STATIC", "", 0, 16, 72, 368, 20, ID_AUTH_STATE);
        child(hwnd, "BUTTON", "ペアリングを受け付ける", 0, 60, 98, 200, 28, ID_PAIR);
        child(hwnd, "BUTTON", "再起動して反映", 0, 268, 98, 116, 28, ID_AUTH_RESTART);
        // 登録鍵の管理 (失効): 一覧はフィンガープリント表示で、
        // 選んだ鍵をその場で削除できる
        child(hwnd, "STATIC", "登録済み鍵", 0, 16, 142, 200, 20, ID_KEY_LABEL);
        child(hwnd, "LISTBOX", "", 0x0001 | 0x00800000 | 0x00200000, 16, 166, 260, 86, ID_KEY_LIST);
        child(hwnd, "BUTTON", "選択した鍵を\n削除", 0x00002000, 284, 166, 100, 41, ID_KEY_DELETE); // BS_MULTILINE
        // 手動登録 (C6): tailnet 外クライアント向け。OpenSSH 行
        // でも生 base64 でも可、名前は任意 (コメントが初期値)
        child(hwnd, "STATIC", "公開鍵を手動で登録（ssh-ed25519 … または base64）", 0, 16, 262, 368, 20, ID_KEY_MANUAL_LABEL);
        child(hwnd, "EDIT", "", 0x00000080 | 0x00800000, 16, 282, 368, 22, ID_KEY_MANUAL_EDIT); // ES_AUTOHSCROLL | WS_BORDER
        let name_edit = child(hwnd, "EDIT", "", 0x00000080 | 0x00800000, 16, 308, 240, 22, ID_KEY_MANUAL_NAME);
        // EM_SETCUEBANNER: 名前欄だと分かる薄文字
        SendMessageW(name_edit, 0x1501, 1, wide("名前（省略可）").as_ptr() as isize);
        child(hwnd, "BUTTON", "名前を付けて登録", 0, 264, 307, 120, 24, ID_KEY_MANUAL_ADD);
        // 公開ポート（標準MCPクライアント用）の節。有効化と
        // ポートとゲートトークンの管理だけを置き、外への転送自体の
        // 設定は Tailscale 側の仕事として切り分ける。変更は ini
        // に保存され、待ち受けへの反映は再起動後 (bind / port と
        // 同じ扱い)。ゲートトークンの発行/無効化だけは即反映
        child(hwnd, "STATIC", "公開ポート（標準MCPクライアント用）", 0, 16, 44, 300, 20, ID_PUB_HEADING);
        child(hwnd, "BUTTON", "公開ポートを有効にする", 0x00000003, 32, 70, 300, 22, ID_PUB_ENABLE); // BS_AUTOCHECKBOX
        child(hwnd, "STATIC", "ポート:", 0, 32, 100, 50, 20, ID_PUB_PORT_LABEL);
        child(hwnd, "EDIT", "", 0x00002000 | 0x00800000, 88, 98, 64, 22, ID_PUB_PORT_EDIT); // ES_NUMBER | WS_BORDER
        child(hwnd, "STATIC", "", 0, 16, 128, 368, 20, ID_PUB_STATE);
        child(hwnd, "BUTTON", "再起動して反映", 0, 254, 98, 130, 28, ID_PUB_RESTART);
        // ラベル幅は残り秒数 (x=292) とコピーボタン (x=340) に
        // 被らない幅にする。被るとラベルの再描画で塗り潰される
        child(hwnd, "STATIC", "ゲートトークン: 未発行", 0, 16, 164, 272, 20, ID_PUB_TOKEN_LABEL);
        child(hwnd, "STATIC", "", 0x0002, 292, 164, 44, 20, ID_PUB_COUNTDOWN); // SS_RIGHT
        child(hwnd, "BUTTON", "発行", 0, 76, 188, 150, 26, ID_PUB_TOKEN_NEW);
        child(hwnd, "BUTTON", "無効化", 0, 234, 188, 150, 26, ID_PUB_TOKEN_REVOKE);
        // 発行したトークンはこの欄に一度だけ出す (ini には
        // ハッシュしか残らない)。ES_READONLY | WS_BORDER
        child(hwnd, "EDIT", "", 0x00000800 | 0x00800000, 16, 220, 0, 22, ID_PUB_TOKEN_EDIT);
        let copy_btn = child(hwnd, "BUTTON", "\u{e8c8}", 0, 340, 160, 44, 24, ID_PUB_TOKEN_COPY);
        let icon_font = CreateFontW(-px(16), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 0, 0, wide("Segoe Fluent Icons").as_ptr());
        SendMessageW(copy_btn, WM_SETFONT, icon_font as usize, 1); EnableWindow(copy_btn, 0);
        child(hwnd, "STATIC", "※ ゲートトークンのコピーは 60 秒間使用できます。\n※ 再発行すると配布済みのクライアントは接続できなくなります。", 0, 16, 250, 368, 56, ID_PUB_NOTE);
        child(hwnd, "STATIC", "", 0x00000010, 16, 306, 368, 2, 290);
        child(hwnd, "STATIC", "名前付きトークン", 0, 16, 312, 200, 20, ID_NAMED_LABEL);
        child(hwnd, "LISTBOX", "", 0x0001 | 0x00800000 | 0x00200000, 16, 334, 260, 64, ID_NAMED_LIST);
        child(hwnd, "BUTTON", "選択を削除", 0, 284, 334, 100, 28, ID_NAMED_DELETE);
        let named_name_edit = child(hwnd, "EDIT", "", 0x00000080 | 0x00800000, 16, 404, 240, 22, ID_NAMED_NAME);
        // EM_SETCUEBANNER: 認証タブの名前欄と同じ薄文字 (こちらは必須)
        SendMessageW(named_name_edit, 0x1501, 1, wide("名前（必須）").as_ptr() as isize);
        child(hwnd, "BUTTON", "発行", 0, 264, 403, 68, 24, ID_NAMED_ADD);
        // 名前付きトークンの平文も幅 0 の欄に一度だけ出す
        child(hwnd, "EDIT", "", 0x00000800 | 0x00800000, 16, 430, 0, 22, ID_NAMED_TOKEN_EDIT);
        let named_copy = child(hwnd, "BUTTON", "\u{e8c8}", 0, 340, 403, 44, 24, 291);
        let icon_font2 = CreateFontW(-px(16), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 0, 0, wide("Segoe Fluent Icons").as_ptr());
        SendMessageW(named_copy, WM_SETFONT, icon_font2 as usize, 1); EnableWindow(named_copy, 0);
        // --- 「UIA」タブ ---
        // UIA の見出し。要素ツリーは画面に見えていない要素も
        // 対象になることを、見出しの注記で伝える。下の 2 つの
        // チェックが読み取り / 操作の門番で、どちらも自動開始
        // と同じく共有中でも切り替えられ、変更はその場で ini
        // に保存されて門番へ即反映される (v0.10.2 までは
        // 「共有」タブにあった)
        child(hwnd, "STATIC", "UI Automation の使用（見えていない要素も対象になります）", 0, 16, 44, 368, 34, ID_UIA_HEADING);
        // UIA の読み取り (ui_list / ui_detail) の有効化 (既定オフ)
        child(hwnd, "BUTTON", "読取を有効にする", 0x00000003, 32, 82, 352, 22, ID_UIA_ENABLE); // BS_AUTOCHECKBOX
        // UIA の操作 (ui_invoke) の有効化 (既定オフ)。ピクセル
        // 経路を通らず要素を直接叩く操作の許可で、読み取りの
        // 下位: 読み取りがオフの間はこのチェック自体が無効
        // (グレー) になり、チェックも外れた状態になる
        child(hwnd, "STATIC", "┗", 0, 32, 106, 16, 22, 283);
        child(hwnd, "BUTTON", "操作を有効にする", 0x00000003, 48, 106, 336, 22, ID_UIA_INVOKE); // BS_AUTOCHECKBOX
        // 最小化中の窓を前面に移動可能にするか (既定オフ)。
        // 最小化中の窓は範囲 / モニタ scope でも ui_list には
        // 常に出る (存在の表示は許可の対象外) ので、この
        // チェックが門番するのは ui_invoke の restore
        // (前面への復元) だけ。restore は ui_invoke の
        // アクションなので、実行には読み取り・操作・この
        // チェックの 3 つすべてが入っていることが必要
        // (並びは読み取りの下位に並列だが、条件は 3 つ)。
        // 操作と同じく読み取りの下位で、読み取りがオフの間は
        // 無効化され、チェックも外れる
        child(hwnd, "STATIC", "┗", 0, 32, 130, 16, 22, 284);
        child(hwnd, "BUTTON", "最小化中の窓を前面に移動可能にする", 0x00000003, 48, 130, 336, 22, ID_UIA_MINIMIZED); // BS_AUTOCHECKBOX
        // 最後の取得の表示。RPC (ui_list / ui_detail) と、この
        // タブの手動取得の両方がここへ出す (Shared の
        // uia_view 経由で、タイマが反映する)
        child(hwnd, "STATIC", "最後の取得：まだありません", 0, 16, 164, 368, 20, ID_UIA_LAST_LABEL);
        child(hwnd, "BUTTON", "窓一覧を取得", 0, 16, 190, 150, 28, ID_UIA_FETCH_LIST);
        child(hwnd, "BUTTON", "選択した窓の要素を取得", 0, 174, 190, 210, 28, ID_UIA_FETCH_DETAIL);
        // 取得内容の表 (レポート形式の ListView)。列は
        // 名前 / 種別 / 矩形 / 補足
        let uia_table = child(
            hwnd,
            "SysListView32",
            "",
            0x00000001 | 0x00000004 | 0x00000008 | 0x00800000 | 0x00200000 | 0x00100000, // LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS | WS_BORDER | WS_VSCROLL | WS_HSCROLL
            16,
            226,
            368,
            248,
            ID_UIA_TABLE,
        );
        for (i, (title, width)) in [("名前", 150), ("種別", 60), ("矩形", 105), ("補足", 120)].iter().enumerate() {
            let mut text = wide(title);
            let col = LVCOLUMNW {
                mask: LVCF_WIDTH | LVCF_TEXT | LVCF_SUBITEM,
                cx: px(*width),
                pszText: PWSTR(text.as_mut_ptr()),
                iSubItem: i as i32,
                iOrder: i as i32,
                ..Default::default()
            };
            SendMessageW(uia_table, LVM_INSERTCOLUMNW as u32, i, &col as *const LVCOLUMNW as isize);
        }
        // --- 「ログ」タブ ---
        // コンソール窓の表示切り替え (既定オン)。v0.9.1 までは
        // 「共有」タブにあったが、ログの表示まわりはこのタブに
        // 集約する。意味は従来どおり: オフにしても窓を隠す
        // だけで、コンソールは切り離さずログは裏で流れ続け、
        // オンに戻すと履歴ごと再表示される。変更はその場で
        // ini に保存され、起動時は main が読み込んで最初から
        // 適用する
        child(hwnd, "BUTTON", "コンソールを表示する", 0x00000003, 16, 44, 250, 22, ID_CONSOLE); // BS_AUTOCHECKBOX
        // アクションログの表示 (読み取り専用)。log_line が
        // コンソールとこのコントロールの両方へ同じ行を出す
        // (tee)。作成した時点で行き先として登録し、以降の行
        // がここにも流れる (作成前の行はコンソールだけ)
        let log_edit = child(
            hwnd,
            "EDIT",
            "",
            0x0004 | 0x0040 | 0x0800 | 0x00800000 | 0x00200000, // ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY | WS_BORDER | WS_VSCROLL
            16,
            74,
            368,
            400,
            ID_LOG_EDIT,
        );
        // EDIT の既定上限 (約 32,767 文字) のままだと、ログが
        // 溜まった時点で追記が無音で止まり、128KB の切り落とし
        // ポリシーも発動しない (v0.11.4 までの実挙動)。上限を
        // 十分大きく広げてから行き先として登録する (v0.11.5)
        win32::set_edit_text_limit(log_edit, 1_000_000);
        register_log_edit(log_edit);
        // ログキューの通知先は主窓 (H-4)。以降の log_line は
        // キューへ積んで WM_APP_LOG で知らせるだけになり、
        // 編集コントロールへの追記は wnd_proc が行う
        register_log_wake(hwnd);
        // 起動バナー (版数と鍵の数) は、窓ができる前に出すと
        // ログタブへ届かないので、登録が済んだこの時点で
        // log_line 経由で出す (コンソールにも同じ行が行く)。
        // main 側にあった println はこちらへ移した
        {
            let key_count = shared.keys.lock().unwrap().len();
            log_line(&format!(
                "[TouchCursorMCP] v{} ({} authorized key(s))",
                env!("CARGO_PKG_VERSION"),
                key_count
            ));
            if key_count == 0 {
                log_line("[TouchCursorMCP] no authorized keys yet - pairing is open: connect a client and approve it in this window.");
            }
            if shared.standalone {
                log_line("[TouchCursorMCP] standalone mode: not started by TouchCursor, resident in the tray.");
            }
        }
        // --- 「ホットキー」タブ ---
        // アクションごとに「トレイに出すか」とホットキーを
        // 並べる器 (F13)。設定を開く／終了はトレイから消せると
        // 戻る導線が無くなるので固定オン。ホットキーは共有中
        // だけ登録される (現行どおり)
        child(hwnd, "STATIC", "アクション　　　　　トレイ　　ホットキー", 0, 16, 48, 368, 20, ID_HK_HEADING);
        child(hwnd, "STATIC", "共有を止める", 0, 16, 80, 170, 20, ID_HK_ROW_STOP);
        child(hwnd, "BUTTON", "表示", 0x00000003, 196, 78, 54, 22, ID_HK_TRAY_STOP); // BS_AUTOCHECKBOX
        child(
            hwnd,
            "STATIC",
            &touchcursor_mcp::hotkey::display_hotkey(&shared.kill_hotkey.lock().unwrap()),
            0,
            258,
            80,
            70,
            20,
            ID_KILL_LABEL,
        );
        child(hwnd, "BUTTON", "変更", 0, 332, 76, 52, 28, ID_KILL_CHANGE);
        child(hwnd, "STATIC", "ピンを追加", 0, 16, 120, 170, 20, ID_HK_ROW_PIN);
        child(hwnd, "BUTTON", "表示", 0x00000003, 196, 118, 54, 22, ID_HK_TRAY_PIN); // BS_AUTOCHECKBOX
        child(
            hwnd,
            "STATIC",
            &touchcursor_mcp::hotkey::display_hotkey(&shared.pin_hotkey.lock().unwrap()),
            0,
            258,
            120,
            70,
            20,
            ID_PIN_LABEL,
        );
        child(hwnd, "BUTTON", "変更", 0, 332, 116, 52, 28, ID_PIN_CHANGE);
        let pin_add = child(hwnd, "BUTTON", "ピンを追加", 0, 258, 152, 126, 28, ID_PIN_ADD);
        EnableWindow(pin_add, 0);
        child(hwnd, "STATIC", "共有の設定を開く", 0, 16, 200, 170, 20, ID_HK_ROW_OPEN);
        let hk_open = child(hwnd, "BUTTON", "表示", 0x00000003, 196, 198, 54, 22, ID_HK_TRAY_OPEN); // BS_AUTOCHECKBOX
        SendMessageW(hk_open, BM_SETCHECK as u32, 1, 0);
        EnableWindow(hk_open, 0);
        child(hwnd, "STATIC", "終了", 0, 16, 240, 170, 20, ID_HK_ROW_EXIT);
        let hk_exit = child(hwnd, "BUTTON", "表示", 0x00000003, 196, 238, 54, 22, ID_HK_TRAY_EXIT); // BS_AUTOCHECKBOX
        SendMessageW(hk_exit, BM_SETCHECK as u32, 1, 0);
        EnableWindow(hk_exit, 0);
        child(
            hwnd,
            "STATIC",
            "トレイ表示は単独モードのトレイメニューに即反映されます。ピンの表示を切ると「ピンをすべて消す」も出なくなります。ホットキーは共有中だけ有効で、変更は「変更」を押してキーを入力（Esc でキャンセル、Backspace で無効化）。",
            0,
            16,
            286,
            368,
            66,
            ID_HK_NOTE,
        );
        // --- 「設定」タブ ---
        // 単独常駐まわりの設定の集約先。バージョンと現在の
        // モードの表示、更新確認、自動起動の切り替えを置く。
        // 自動起動の状態はレジストリ (HKCU Run) が実態なので、
        // チェックの初期値はそこから読む (ini には書かない)
        let mode_label = if shared.standalone {
            "Standalone"
        } else {
            "Companion"
        };
        child(
            hwnd,
            "STATIC",
            &format!("バージョン: v{}　{}", env!("CARGO_PKG_VERSION"), mode_label),
            0,
            16,
            44,
            368,
            20,
            ID_SET_VERSION,
        );
        child(hwnd, "BUTTON", "アップデートで RC 版も対象にする", 0x00000003, 16, 68, 368, 22, ID_UPDATE_RC); // BS_AUTOCHECKBOX
        // 状況テキスト (左) とボタン (右) を同じ行に置く
        // (TC の設定画面の行の並びに合わせる)
        child(hwnd, "STATIC", "", 0, 16, 98, 196, 42, ID_SET_UPDATE_STATUS);
        child(hwnd, "BUTTON", "アップデートを確認", 0, 220, 100, 164, 28, ID_SET_UPDATE);
        child(hwnd, "BUTTON", "Windows の起動時に自動で立ち上げる", 0x00000003, 16, 152, 330, 22, ID_SET_AUTOSTART); // BS_AUTOCHECKBOX
        if autostart_enabled() {
            SendMessageW(GetDlgItem(hwnd, ID_SET_AUTOSTART), BM_SETCHECK as u32, 1, 0);
        }
        // --- 状態行はタブの外 (窓の下部に固定) ---
        // 共有の状態も鍵操作のフィードバックもここ1か所に出す。
        // どちらのタブを見ていても常に読めるよう、apply_tab の
        // 表示/非表示の対象にはしない
        child(hwnd, "STATIC", "待機中", 0, 16, 486, 368, 20, ID_STATUS);
        // 初期選択は画面全体。ただし前回範囲の記憶があれば、
        // preselect_last_scope がそちらへ合わせ直す。
        // 両リストとも、対応するモードを選ぶまで隠しておく
        SendMessageW(r_screen, BM_SETCHECK as u32, 1, 0);
        ShowWindow(list, 0);
        ShowWindow(mlist, 0);
        EnableWindow(list, 0);
        EnableWindow(mlist, 0);
        EnableWindow(region_btn, 0);
        EnableWindow(pin_add_share, 0);
        EnableWindow(stop, 0);
        // 「要素を取得」は、表に窓一覧が出て行が選ばれるまで
        // 無効 (以降は sync_uia_view がタイマで合わせ直す)
        EnableWindow(GetDlgItem(hwnd, ID_UIA_FETCH_DETAIL), 0);
        if *shared.auto_start_scope.lock().unwrap() {
            SendMessageW(GetDlgItem(hwnd, ID_AUTO_START), BM_SETCHECK as u32, 1, 0);
        }
        if *shared.uia_enabled.lock().unwrap() {
            SendMessageW(GetDlgItem(hwnd, ID_UIA_ENABLE), BM_SETCHECK as u32, 1, 0);
        }
        if shared.uia_invoke_enabled.load(std::sync::atomic::Ordering::SeqCst) {
            SendMessageW(GetDlgItem(hwnd, ID_UIA_INVOKE), BM_SETCHECK as u32, 1, 0);
        }
        if *shared.uia_include_minimized.lock().unwrap() {
            SendMessageW(GetDlgItem(hwnd, ID_UIA_MINIMIZED), BM_SETCHECK as u32, 1, 0);
        }
        // 公開ポート節の初期状態 (チェックとポートとトークンの
        // 発行状態)。待ち受け自体は起動時に決まっているので、
        // ここは表示と ini の現在値を合わせるだけ
        if shared.public_enabled {
            SendMessageW(GetDlgItem(hwnd, ID_PUB_ENABLE), BM_SETCHECK as u32, 1, 0);
        }
        SetWindowTextW(
            GetDlgItem(hwnd, ID_PUB_PORT_EDIT),
            wide(&shared.public_port.to_string()).as_ptr(),
        );
        for cand in netprofile::bind_candidates(&shared.bind) {
            // CB_ADDSTRING
            SendMessageW(GetDlgItem(hwnd, ID_AUTH_BIND_EDIT), 0x0143, 0, wide(&cand).as_ptr() as isize);
        }
        SetWindowTextW(GetDlgItem(hwnd, ID_AUTH_BIND_EDIT), wide(&shared.bind).as_ptr());
        SetWindowTextW(
            GetDlgItem(hwnd, ID_AUTH_PORT_EDIT),
            wide(&shared.port.to_string()).as_ptr(),
        );
        refresh_auth_state(hwnd);
        refresh_gate_ui(hwnd);
        // 操作と最小化は読み取りの下位: 読み取りがオフで始まる
        // なら、両方ともチェックを外して無効化した状態にする
        // (ini に下位だけオンが残っていても、見た目と実効を
        // 一致させる。共有状態への反映だけで ini は書き換え
        // ない)
        if !*shared.uia_enabled.lock().unwrap() {
            SendMessageW(GetDlgItem(hwnd, ID_UIA_INVOKE), BM_SETCHECK as u32, 0, 0);
            shared.uia_invoke_enabled.store(false, std::sync::atomic::Ordering::SeqCst);
            EnableWindow(GetDlgItem(hwnd, ID_UIA_INVOKE), 0);
            SendMessageW(GetDlgItem(hwnd, ID_UIA_MINIMIZED), BM_SETCHECK as u32, 0, 0);
            *shared.uia_include_minimized.lock().unwrap() = false;
            EnableWindow(GetDlgItem(hwnd, ID_UIA_MINIMIZED), 0);
        }
        if *shared.clipboard_read_enabled.lock().unwrap() {
            SendMessageW(GetDlgItem(hwnd, ID_CLIP_READ), BM_SETCHECK as u32, 1, 0);
        }
        if *shared.clipboard_write_enabled.lock().unwrap() {
            SendMessageW(GetDlgItem(hwnd, ID_CLIP_WRITE), BM_SETCHECK as u32, 1, 0);
        }
        if *shared.update_include_rc.lock().unwrap() {
            SendMessageW(GetDlgItem(hwnd, ID_UPDATE_RC), BM_SETCHECK as u32, 1, 0);
        }
        if *shared.callout_in_capture.lock().unwrap() {
            SendMessageW(GetDlgItem(hwnd, ID_CALLOUT_CAPTURE), BM_SETCHECK as u32, 1, 0);
        }
        if *shared.tray_show_stop.lock().unwrap() {
            SendMessageW(GetDlgItem(hwnd, ID_HK_TRAY_STOP), BM_SETCHECK as u32, 1, 0);
        }
        if *shared.tray_show_pin.lock().unwrap() {
            SendMessageW(GetDlgItem(hwnd, ID_HK_TRAY_PIN), BM_SETCHECK as u32, 1, 0);
        }
        if *shared.show_console.lock().unwrap() {
            SendMessageW(GetDlgItem(hwnd, ID_CONSOLE), BM_SETCHECK as u32, 1, 0);
        }
        refresh_pair_button(hwnd);
        refresh_key_list(hwnd);
        apply_tab(hwnd); // 初期タブは「共有」: 鍵グループを隠す
        preselect_last_scope(hwnd); // 前回範囲を初期選択にする
        picker_apply_theme(hwnd); // OS テーマを地・タイトルバー・全コントロールへ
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
        // チェックが入っている場合だけ、前回範囲で共有を
        // 自動開始する (対象が無ければ開始せず状態行に出す)
        try_auto_start(hwnd);
        let mut msg = Msg::default();
        loop {
            let r = GetMessageW(&mut msg, 0, 0, 0);
            if r <= 0 {
                break;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
