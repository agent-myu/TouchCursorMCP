// ---------- 共有ピッカー窓 ----------

use std::ffi::c_void;
use std::sync::{Arc, Mutex};

use touchcursor_mcp::auth;
use touchcursor_mcp::frame;
use touchcursor_mcp::netprofile;
use touchcursor_mcp::scope;
use touchcursor_mcp::uia;

use touchcursor_mcp::update;

use crate::config::{persist_bool_flag, persist_frame_settings, persist_gate_token_hash, persist_keys, persist_public_settings, persist_scope_settings};
use crate::pairing::begin_pairing_cooldown;
use crate::state::{log_line, register_log_edit, PairStatus, Shared, UiaSnapshot};
use crate::updater;
use crate::uia_bridge::{publish_uia_fetch_error, publish_uia_snapshot, uia_acquire_detail, uia_acquire_list};
use crate::win32;

type Hwnd = isize;
const WM_DESTROY: u32 = 0x0002;
const WM_SIZE: u32 = 0x0005;
const WM_SHOWWINDOW: u32 = 0x0018;
/// WM_SIZE の wparam: 最小化された
const SIZE_MINIMIZED: usize = 1;
const WM_CLOSE: u32 = 0x0010;
const WM_COMMAND: u32 = 0x0111;
const WM_TIMER: u32 = 0x0113;
const WM_SETFONT: u32 = 0x0030;
/// サーバスレッド → 窓への「ペアリング要求が来た」通知 (WM_APP + 10)
const WM_APP_PAIRING: u32 = 0x8000 + 10;
/// 矩形選択オーバーレイ → ピッカーへの「選択が終わった」通知 (WM_APP + 11)
const WM_APP_REGION: u32 = 0x8000 + 11;
const WM_PAINT: u32 = 0x000F;
const WM_KEYDOWN: u32 = 0x0100;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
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
/// 「ペアリング・鍵」タブの公開ポート (Funnel 用) 節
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
/// トレイメニューの項目 ID (WM_COMMAND ではなく TrackPopupMenu の
/// 戻り値で受けるので、コントロール ID とは別枠でよい)
const ID_TRAY_OPEN: i32 = 401;
const ID_TRAY_STOP: i32 = 402;
const ID_TRAY_EXIT: i32 = 403;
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
/// LVIF_TEXT (テキストだけを持つ項目)
const LVIF_TEXT: u32 = 0x0001;
/// LVCOLUMN の mask: LVCF_WIDTH | LVCF_TEXT | LVCF_SUBITEM
const LVCF_ALL: u32 = 0x0002 | 0x0004 | 0x0008;

/// LVCOLUMNW (列の定義)
#[repr(C)]
struct LvColumnW {
    mask: u32,
    fmt: i32,
    cx: i32,
    text: *mut u16,
    text_max: i32,
    sub_item: i32,
    image: i32,
    order: i32,
    min_width: i32,
    default_width: i32,
    ideal_width: i32,
}

/// LVITEMW (行とセルの定義。使うのはテキストまわりだけ)
#[repr(C)]
struct LvItemW {
    mask: u32,
    item: i32,
    sub_item: i32,
    state: u32,
    state_mask: u32,
    text: *mut u16,
    text_max: i32,
    image: i32,
    lparam: isize,
    indent: i32,
}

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
const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const COLOR_WINDOW: i32 = 5;
const COLOR_WINDOWTEXT: i32 = 8;
const KEY_READ: u32 = 0x0002_0019;
const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as i32 as isize;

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

#[repr(C)]
struct InitCommonControlsExT {
    size: u32,
    icc: u32,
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

/// ChooseColorW の引数 (CHOOSECOLORW)
#[repr(C)]
struct ChooseColorT {
    size: u32,
    owner: Hwnd,
    instance: isize,
    result: u32,
    cust_colors: *mut u32,
    flags: u32,
    cust_data: isize,
    hook: usize,
    template_name: *const u16,
}

#[link(name = "comdlg32")]
extern "system" {
    fn ChooseColorW(cc: *mut ChooseColorT) -> i32;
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
    fn EnableWindow(hwnd: Hwnd, enable: i32) -> i32;
    fn PostQuitMessage(code: i32);
    fn DestroyWindow(hwnd: Hwnd) -> i32;
    fn PostMessageW(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> i32;
    fn RegisterWindowMessageW(text: *const u16) -> u32;
    fn SetTimer(hwnd: Hwnd, id: usize, elapse: u32, proc_: usize) -> usize;
    fn OpenClipboard(owner: Hwnd) -> i32;
    fn CloseClipboard() -> i32;
    fn EmptyClipboard() -> i32;
    fn SetClipboardData(format: u32, mem: isize) -> isize;
    fn GlobalAlloc(flags: u32, bytes: usize) -> isize;
    fn GlobalLock(mem: isize) -> *mut c_void;
    fn GlobalUnlock(mem: isize) -> i32;
    fn GlobalFree(mem: isize) -> isize;
    fn SetWindowPos(hwnd: Hwnd, after: Hwnd, x: i32, y: i32, w: i32, h: i32, flags: u32) -> i32;
    fn SetLayeredWindowAttributes(hwnd: Hwnd, key: u32, alpha: u8, flags: u32) -> i32;
    fn SetForegroundWindow(hwnd: Hwnd) -> i32;
    fn SetFocus(hwnd: Hwnd) -> Hwnd;
    fn SetCapture(hwnd: Hwnd) -> Hwnd;
    fn ReleaseCapture() -> i32;
    fn InvalidateRect(hwnd: Hwnd, rect: *const win32::Rect, erase: i32) -> i32;
    fn GetClientRect(hwnd: Hwnd, rect: *mut win32::Rect) -> i32;
    fn BeginPaint(hwnd: Hwnd, ps: *mut PaintStruct) -> isize;
    fn EndPaint(hwnd: Hwnd, ps: *const PaintStruct) -> i32;
    fn FillRect(hdc: isize, rect: *const win32::Rect, brush: isize) -> i32;
    fn SelectObject(hdc: isize, obj: isize) -> isize;
    fn SetBkMode(hdc: isize, mode: i32) -> i32;
    fn SetTextColor(hdc: isize, color: u32) -> u32;
    fn DrawTextW(hdc: isize, text: *const u16, count: i32, rect: *mut win32::Rect, format: u32) -> i32;
    fn SetWindowRgn(hwnd: Hwnd, rgn: isize, redraw: i32) -> i32;
    fn CreateRectRgn(x1: i32, y1: i32, x2: i32, y2: i32) -> isize;
    fn CombineRgn(dst: isize, src1: isize, src2: isize, mode: i32) -> i32;
    fn CreateSolidBrush(color: u32) -> isize;
    fn DeleteObject(obj: isize) -> i32;
    fn GetDpiForSystem() -> u32;
    fn AdjustWindowRectEx(rect: *mut win32::Rect, style: u32, menu: i32, ex_style: u32) -> i32;
    fn GetModuleHandleW(name: *const u16) -> isize;
    fn CreateFontW(h: i32, w: i32, esc: i32, ori: i32, weight: i32, italic: u32, underline: u32, strike: u32, charset: u32, out: u32, clip: u32, quality: u32, pitch: u32, face: *const u16) -> isize;
    fn GetSysColor(index: i32) -> u32;
    fn SetBkColor(hdc: isize, color: u32) -> u32;
    fn EnumChildWindows(hwnd: Hwnd, proc_: usize, lparam: isize) -> i32;
}

#[link(name = "comctl32")]
extern "system" {
    fn InitCommonControlsEx(init: *const InitCommonControlsExT) -> i32;
}

#[link(name = "uxtheme")]
extern "system" {
    fn SetWindowTheme(hwnd: Hwnd, sub_app: *const u16, sub_id: *const u16) -> i32;
}

#[link(name = "dwmapi")]
extern "system" {
    fn DwmSetWindowAttribute(hwnd: Hwnd, attr: u32, value: *const c_void, size: u32) -> i32;
}

#[link(name = "advapi32")]
extern "system" {
    fn RegOpenKeyExW(key: isize, sub: *const u16, opt: u32, sam: u32, result: *mut isize) -> i32;
    fn RegQueryValueExW(key: isize, name: *const u16, res: *mut u32, typ: *mut u32, data: *mut u8, len: *mut u32) -> i32;
    fn RegCloseKey(key: isize) -> i32;
    fn RegCreateKeyExW(key: isize, sub: *const u16, res: u32, class: *const u16, opt: u32, sam: u32, sec: *const c_void, result: *mut isize, disp: *mut u32) -> i32;
    fn RegSetValueExW(key: isize, name: *const u16, res: u32, typ: u32, data: *const u8, len: u32) -> i32;
    fn RegDeleteValueW(key: isize, name: *const u16) -> i32;
}

// ---------- トレイ (単独モード) まわりの FFI ----------

/// NOTIFYICONDATAW (トレイアイコンの登録/更新/削除に使う。
/// cbSize で伝える分だけ OS が読むが、構造は現行の定義どおり
/// フルに持つ)
#[repr(C)]
struct NotifyIconDataW {
    cb_size: u32,
    hwnd: Hwnd,
    id: u32,
    flags: u32,
    callback_message: u32,
    icon: isize,
    tip: [u16; 128],
    state: u32,
    state_mask: u32,
    info: [u16; 256],
    version: u32,
    info_title: [u16; 64],
    info_flags: u32,
    guid: [u8; 16],
    balloon_icon: isize,
}

/// ICONINFO (プログラム生成アイコン用)
#[repr(C)]
struct IconInfo {
    icon: i32,
    x_hotspot: u32,
    y_hotspot: u32,
    mask_bitmap: isize,
    color_bitmap: isize,
}

/// BITMAPINFO (DIB セクション作成用。色テーブルは 32bpp では不使用)
#[repr(C)]
struct BitmapInfoT {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bit_count: u16,
    compression: u32,
    size_image: u32,
    x_pels: i32,
    y_pels: i32,
    clr_used: u32,
    clr_important: u32,
    colors: [u32; 1],
}

/// GetCursorPos の受け先
#[repr(C)]
#[derive(Default)]
struct CursorPt {
    x: i32,
    y: i32,
}

#[link(name = "shell32")]
extern "system" {
    fn Shell_NotifyIconW(msg: u32, data: *mut NotifyIconDataW) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn CreatePopupMenu() -> Hwnd;
    fn AppendMenuW(menu: Hwnd, flags: u32, id: usize, text: *const u16) -> i32;
    fn DestroyMenu(menu: Hwnd) -> i32;
    fn TrackPopupMenu(menu: Hwnd, flags: u32, x: i32, y: i32, res: i32, hwnd: Hwnd, rect: *const c_void) -> u32;
    fn GetCursorPos(pt: *mut CursorPt) -> i32;
    fn CreateIconIndirect(info: *const IconInfo) -> isize;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateDIBSection(hdc: isize, info: *const BitmapInfoT, usage: u32, bits: *mut *mut c_void, section: isize, offset: u32) -> isize;
    fn CreateBitmap(w: i32, h: i32, planes: u32, bit_count: u32, bits: *const c_void) -> isize;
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
/// 「UIA」タブの表示が追いついている取得状態の通し番号
/// (Shared.uia_view.seq と比較し、変わっていたら表を作り直す)
static UIA_VIEW_APPLIED: Mutex<u64> = Mutex::new(0);
/// 手動取得の実行中フラグ (二重起動の防止とボタンの
/// 無効化に使う。完了は uia_view.seq の変化で知る)
static UIA_FETCH_BUSY: Mutex<bool> = Mutex::new(false);
/// 枠オーバーレイのクラスブラシへ反映済みの枠色 (色が変わった
/// ときだけブラシを作り直すために使う)
static FRAME_COLOR_APPLIED: Mutex<Option<u32>> = Mutex::new(None);
/// 色選択ダイアログのカスタム色パレット (ChooseColorW に渡す)
static CUST_COLORS: Mutex<[u32; 16]> = Mutex::new([0; 16]);
/// テーマの背景ブラシと (背景色, 文字色)。picker_apply_theme が
/// 現在の OS テーマに合わせて差し替え、WM_ERASEBKGND と
/// WM_CTLCOLOR* がここを参照する (TC の SettingsUi の
/// bg_brush / bg_color / text_color に相当)
static THEME_BRUSH: Mutex<isize> = Mutex::new(0);
static THEME_COLORS: Mutex<(u32, u32)> = Mutex::new((0, 0));
static DIALOG_HWND: Mutex<Hwnd> = Mutex::new(0);
/// ダイアログが表示しているペアリングの id (別の要求に化けたら閉じる)
static DIALOG_PAIRING_ID: Mutex<String> = Mutex::new(String::new());
/// トレイアイコンを登録済みかどうかと、表示済みの状態
/// (0 = 待機 / 1 = 共有中 / 2 = エラー。-1 = 未表示)。
/// 状態が変わったときだけ NIM_MODIFY するために使う
static TRAY_ADDED: Mutex<bool> = Mutex::new(false);
static TRAY_STATE: Mutex<i32> = Mutex::new(-1);
/// 状態別の生成済みアイコン (待機/共有中/エラーの順。遅延生成)
static TRAY_ICONS: Mutex<[isize; 3]> = Mutex::new([0; 3]);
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
        let mut key: isize = 0;
        let sub = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
        if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_READ, &mut key) != 0 {
            return false;
        }
        let name = wide("AppsUseLightTheme");
        let mut typ: u32 = 0;
        let mut data: u32 = 1;
        let mut len: u32 = 4;
        let rc = RegQueryValueExW(key, name.as_ptr(), std::ptr::null_mut(), &mut typ, &mut data as *mut u32 as *mut u8, &mut len);
        RegCloseKey(key);
        rc == 0 && data == 0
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
        DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &v as *const i32 as *const c_void, 4);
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
        SetWindowTheme(h, theme_name.as_ptr(), std::ptr::null());
        InvalidateRect(h, std::ptr::null(), 1);
    }
    InvalidateRect(hwnd, std::ptr::null(), 1);
}

unsafe fn set_status(hwnd: Hwnd, text: &str) {
    SetWindowTextW(GetDlgItem(hwnd, ID_STATUS), wide(text).as_ptr());
}

// ---------- 自動起動 (HKCU Run キー) ----------

const RUN_KEY_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE_NAME: &str = "TouchCursorMCP";
const KEY_QUERY_VALUE: u32 = 0x0001;
const KEY_SET_VALUE: u32 = 0x0002;
const REG_SZ: u32 = 1;

/// 自動起動が登録されているか (Run キーに自分の値があるか)。
/// 値の中身までは見ない (登録の有無がチェックの意味なので)
fn autostart_enabled() -> bool {
    unsafe {
        let mut key: isize = 0;
        let sub = wide(RUN_KEY_PATH);
        if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_QUERY_VALUE, &mut key) != 0 {
            return false;
        }
        let name = wide(RUN_VALUE_NAME);
        let mut len: u32 = 0;
        let rc = RegQueryValueExW(key, name.as_ptr(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), &mut len);
        RegCloseKey(key);
        rc == 0
    }
}

/// 自動起動の登録/解除。登録値は自分の exe パス (空白を含む
/// パスでも壊れないよう引用符で囲む)。管理者権限は不要
/// (HKCU のため)。タスクスケジューラは使わない
fn set_autostart(on: bool) -> Result<(), String> {
    // exe パスはキーを開く前に解決する (途中で ? で抜けると
    // キーのハンドルを閉じ損ねるため)
    let exe_value = if on {
        let exe = std::env::current_exe()
            .map_err(|e| format!("自分の exe パスが分かりません: {}", e))?;
        Some(wide(&format!("\"{}\"", exe.display())))
    } else {
        None
    };
    unsafe {
        let mut key: isize = 0;
        let sub = wide(RUN_KEY_PATH);
        let rc = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            sub.as_ptr(),
            0,
            std::ptr::null(),
            0,
            KEY_SET_VALUE | KEY_QUERY_VALUE,
            std::ptr::null(),
            &mut key,
            std::ptr::null_mut(),
        );
        if rc != 0 {
            return Err(format!("Run キーを開けませんでした ({})", rc));
        }
        let name = wide(RUN_VALUE_NAME);
        let result = if let Some(value) = &exe_value {
            let bytes = std::slice::from_raw_parts(value.as_ptr() as *const u8, value.len() * 2);
            let rc = RegSetValueExW(key, name.as_ptr(), 0, REG_SZ, bytes.as_ptr(), bytes.len() as u32);
            if rc == 0 { Ok(()) } else { Err(format!("登録に失敗しました ({})", rc)) }
        } else {
            let rc = RegDeleteValueW(key, name.as_ptr());
            // 値が無い (ERROR_FILE_NOT_FOUND = 2) のは解除済み
            // ということなので成功扱い
            if rc == 0 || rc == 2 { Ok(()) } else { Err(format!("解除に失敗しました ({})", rc)) }
        };
        RegCloseKey(key);
        result
    }
}

// ---------- トレイ (単独モードのみ) ----------

const NIM_ADD: u32 = 0;
const NIM_MODIFY: u32 = 1;
const NIM_DELETE: u32 = 2;
/// NIF_MESSAGE | NIF_ICON | NIF_TIP
const NIF_ALL: u32 = 0x1 | 0x2 | 0x4;
const TRAY_UID: u32 = 1;

/// 現在のトレイ状態 (0 = 待機 / 1 = 共有中 / 2 = エラー)
fn tray_state_now() -> i32 {
    let s = shared();
    if s.server_error.lock().unwrap().is_some() {
        2
    } else if s.sharing.load(std::sync::atomic::Ordering::Relaxed) {
        1
    } else {
        0
    }
}

fn tray_tip(state: i32) -> &'static str {
    match state {
        1 => "TouchCursorMCP (Standalone): 共有中",
        2 => "TouchCursorMCP (Standalone): エラー（ポート使用中）",
        _ => "TouchCursorMCP (Standalone): 待機中",
    }
}

/// 状態色のアイコンをプログラム生成する (32x32 の単色四角 +
/// 白枠。色: 待機 = グレー、共有中 = 緑、エラー = 赤)。
/// 生成したアイコンは状態ごとにキャッシュする
unsafe fn tray_icon(state: i32) -> isize {
    let mut icons = TRAY_ICONS.lock().unwrap();
    let cached = icons[state as usize];
    if cached != 0 {
        return cached;
    }
    let (r, g, b): (u32, u32, u32) = match state {
        1 => (0x2E, 0x9E, 0x4F),
        2 => (0xD8, 0x3A, 0x28),
        _ => (0x80, 0x80, 0x80),
    };
    let fill: u32 = 0xFF00_0000 | (r << 16) | (g << 8) | b;
    let border: u32 = 0xFFFF_FFFF;
    let info = BitmapInfoT {
        size: std::mem::size_of::<BitmapInfoT>() as u32 - 4,
        width: 32,
        height: -32, // 負 = 上から下への並び (書き込み順と一致させる)
        planes: 1,
        bit_count: 32,
        compression: 0,
        size_image: 0,
        x_pels: 0,
        y_pels: 0,
        clr_used: 0,
        clr_important: 0,
        colors: [0; 1],
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let dib = CreateDIBSection(0, &info, 0, &mut bits, 0, 0);
    if dib == 0 || bits.is_null() {
        return 0;
    }
    let px = bits as *mut u32;
    for y in 0..32 {
        for x in 0..32 {
            let on_edge = x < 2 || y < 2 || x >= 30 || y >= 30;
            *px.add(y * 32 + x) = if on_edge { border } else { fill };
        }
    }
    // マスクは全 0 (= 全面不透明)。1bpp 32x32 は 128 バイト
    let mask_bits = [0u8; 128];
    let mask = CreateBitmap(32, 32, 1, 1, mask_bits.as_ptr() as *const c_void);
    let ii = IconInfo { icon: 1, x_hotspot: 0, y_hotspot: 0, mask_bitmap: mask, color_bitmap: dib };
    let h = CreateIconIndirect(&ii);
    DeleteObject(mask);
    DeleteObject(dib);
    if h != 0 {
        icons[state as usize] = h;
    }
    h
}

/// Shell_NotifyIconW へ渡すデータを現在の状態で組み立てる
unsafe fn tray_data(hwnd: Hwnd, state: i32) -> NotifyIconDataW {
    let mut data = NotifyIconDataW {
        cb_size: std::mem::size_of::<NotifyIconDataW>() as u32,
        hwnd,
        id: TRAY_UID,
        flags: NIF_ALL,
        callback_message: WM_APP_TRAY,
        icon: tray_icon(state),
        tip: [0; 128],
        state: 0,
        state_mask: 0,
        info: [0; 256],
        version: 0,
        info_title: [0; 64],
        info_flags: 0,
        guid: [0; 16],
        balloon_icon: 0,
    };
    for (i, u) in tray_tip(state).encode_utf16().enumerate() {
        if i < 127 {
            data.tip[i] = u;
        }
    }
    data
}

/// "TaskbarCreated" のメッセージ ID (RegisterWindowMessageW で
/// 実行時に決まる)。explorer.exe が再起動するとタスクバーが
/// 作り直され、登録済みのトレイアイコンは消えてしまう。その
/// 知らせを受けて登録し直すために使う
fn taskbar_created_msg() -> u32 {
    static MSG: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *MSG.get_or_init(|| unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) })
}

/// トレイアイコンを登録する (単独モードの起動時に 1 回)
unsafe fn tray_add(hwnd: Hwnd) {
    let state = tray_state_now();
    let mut data = tray_data(hwnd, state);
    if Shell_NotifyIconW(NIM_ADD, &mut data) != 0 {
        *TRAY_ADDED.lock().unwrap() = true;
        *TRAY_STATE.lock().unwrap() = state;
    }
}

/// トレイの状態表示を実態へ追随させる (1 秒タイマから)。
/// 状態が変わったときだけ更新する
unsafe fn tray_sync(hwnd: Hwnd) {
    if !*TRAY_ADDED.lock().unwrap() {
        return;
    }
    let state = tray_state_now();
    if state == *TRAY_STATE.lock().unwrap() {
        return;
    }
    let mut data = tray_data(hwnd, state);
    if Shell_NotifyIconW(NIM_MODIFY, &mut data) != 0 {
        *TRAY_STATE.lock().unwrap() = state;
    }
}

/// トレイアイコンを消す (終了時)
unsafe fn tray_remove(hwnd: Hwnd) {
    if !*TRAY_ADDED.lock().unwrap() {
        return;
    }
    let mut data = tray_data(hwnd, 0);
    data.flags = 0;
    data.icon = 0;
    Shell_NotifyIconW(NIM_DELETE, &mut data);
    *TRAY_ADDED.lock().unwrap() = false;
    *TRAY_STATE.lock().unwrap() = -1;
}

/// 共有を止める (「共有を止める」ボタンとトレイメニューで共用)
unsafe fn stop_sharing(hwnd: Hwnd) {
    let s = shared();
    s.sharing.store(false, std::sync::atomic::Ordering::SeqCst);
    set_sharing_ui(hwnd, false);
    set_status(hwnd, "停止しました");
    log_line("sharing stopped");
    update_frame();
}

/// トレイの右クリックメニュー。選択は TrackPopupMenu の
/// 戻り値で受け、その場で実行する。合成クリックでは項目が
/// 発火しない既知の制約があるため、操作は物理クリック前提
unsafe fn show_tray_menu(hwnd: Hwnd) {
    let menu = CreatePopupMenu();
    if menu == 0 {
        return;
    }
    AppendMenuW(menu, 0, ID_TRAY_OPEN as usize, wide("共有の設定を開く").as_ptr());
    let sharing = shared().sharing.load(std::sync::atomic::Ordering::Relaxed);
    // MF_GRAYED (0x1) | MF_DISABLED (0x2)
    AppendMenuW(menu, if sharing { 0 } else { 0x1 | 0x2 }, ID_TRAY_STOP as usize, wide("共有を止める").as_ptr());
    AppendMenuW(menu, 0, ID_TRAY_EXIT as usize, wide("終了").as_ptr());
    let mut pt = CursorPt::default();
    GetCursorPos(&mut pt);
    // メニューを出した窓を前面にしておかないと、よそを
    // クリックしたときにメニューが閉じない (定番の作法)
    SetForegroundWindow(hwnd);
    // TPM_RIGHTBUTTON | TPM_RETURNCMD
    let cmd = TrackPopupMenu(menu, 0x0002 | 0x0100, pt.x, pt.y, 0, hwnd, std::ptr::null());
    DestroyMenu(menu);
    match cmd as i32 {
        ID_TRAY_OPEN => {
            win32::bring_to_front(hwnd);
        }
        ID_TRAY_STOP => {
            if shared().sharing.load(std::sync::atomic::Ordering::Relaxed) {
                stop_sharing(hwnd);
            }
        }
        ID_TRAY_EXIT => {
            // 共有を止め、アイコンを消してから窓を閉じる
            // (WM_DESTROY が終了処理の本体)
            shared().sharing.store(false, std::sync::atomic::Ordering::SeqCst);
            tray_remove(hwnd);
            DestroyWindow(hwnd);
        }
        _ => {}
    }
}

// ---------- 更新確認 (設定タブ) ----------

/// 更新ワーカーから窓へ状態文面を渡し、完了コードを送る
/// (code は WM_APP_UPDATE の wparam: 0 = 継続中 / 1 = 完了 /
/// 2 = 完了 + 自己再起動 / 3 = 完了 (エラー))
unsafe fn post_update(hwnd: Hwnd, code: usize, text: String) {
    UPDATE_STATUS_TEXT.lock().unwrap().push_back(text);
    PostMessageW(hwnd, WM_APP_UPDATE, code, 0);
}

/// 更新するかどうかの確認を窓のスレッドへ委譲する。
/// ダイアログ自体は WM_APP_UPDATE_CONFIRM を受けた wnd_proc が
/// 出し、結果はチャネルで返る。窓が閉じられて返信側が消えた
/// 場合はキャンセルとして扱う
fn ask_update_confirm(hwnd: Hwnd, text: &str) -> bool {
    let (tx, rx) = std::sync::mpsc::channel();
    *UPDATE_CONFIRM.lock().unwrap() = Some(PendingUpdateConfirm {
        text: text.to_string(),
        reply: tx,
    });
    let posted = unsafe { PostMessageW(hwnd, WM_APP_UPDATE_CONFIRM, 0, 0) };
    if posted == 0 {
        // 窓が閉じられた直後などでメッセージが届けられなかった。
        // 取り出す相手が居ないまま recv すると永久に待ってしまう
        // ので、保留を取り消してキャンセルとして返す (WM_DESTROY
        // 側の取り消しと競合しても take なので安全)
        let _ = UPDATE_CONFIRM.lock().unwrap().take();
        return false;
    }
    rx.recv().unwrap_or(false)
}

/// 「アップデートを確認」の実処理 (ワーカースレッドで動く。curl が
/// 数十秒掛かっても GUI を固めないため)。確認のダイアログは
/// 窓のスレッドへ委譲する (ask_update_confirm)
fn run_update_check(hwnd: Hwnd) {
    let current = env!("CARGO_PKG_VERSION");
    let tag = match updater::fetch_latest_tag() {
        Ok(t) => t,
        Err(e) => {
            log_line(&format!("update check failed: {}", e.replace('\n', " ")));
            unsafe {
                post_update(hwnd, 3, format!("更新を確認できませんでした: {}", e.lines().next().unwrap_or("")));
            }
            return;
        }
    };
    if !update::is_newer(&tag, current) {
        unsafe {
            post_update(hwnd, 1, format!("最新版です (v{})", current));
        }
        return;
    }
    let yes = ask_update_confirm(
        hwnd,
        &format!("新しいバージョン {} があります（現在 v{}）。更新しますか？", tag, current),
    );
    if !yes {
        unsafe {
            post_update(hwnd, 1, "更新をキャンセルしました".to_string());
        }
        return;
    }
    unsafe {
        post_update(hwnd, 0, "ダウンロード中…".to_string());
    }
    match updater::download_and_replace(&tag) {
        Ok(placed) => {
            log_line(&format!("update placed: {} ({})", tag, placed.join(", ")));
            if shared().standalone {
                // 単独モード: その場で再起動して適用まで行う
                unsafe {
                    post_update(hwnd, 2, format!("{} に更新しました。OK を押すと再起動します。", tag));
                }
            } else {
                // お供モード: 差し替えまでに留める。自分で再起動
                // すると親が TC でないプロセスとして上がり直し、
                // 単独モードに化けてしまうため
                unsafe {
                    post_update(
                        hwnd,
                        1,
                        format!(
                            "{} の準備が完了しました。反映するには TouchCursor の「MCP」タブで「再起動」を押してください。",
                            tag
                        ),
                    );
                }
            }
        }
        Err(e) => {
            log_line(&format!("update failed: {}", e.replace('\n', " ")));
            unsafe {
                post_update(hwnd, 3, format!("更新に失敗しました: {}", e.lines().next().unwrap_or("")));
            }
        }
    }
}

unsafe fn refresh_window_list(hwnd: Hwnd) {
    let list = GetDlgItem(hwnd, ID_LIST);
    SendMessageW(list, LB_RESETCONTENT as u32, 0, 0);
    let wins = win32::list_windows();
    let mut hwnds = Vec::new();
    for w in &wins {
        // 最小化窓は矩形が画面外ダミーで撮ると真っ黒になるので、
        // 持ち主が選ぶ前に分かるよう印を付ける
        let label = if w.minimized {
            format!("{}（最小化）", w.title)
        } else {
            w.title.clone()
        };
        SendMessageW(list, LB_ADDSTRING as u32, 0, wide(&label).as_ptr() as isize);
        hwnds.push(w.hwnd);
    }
    *shared().picker_windows.lock().unwrap() = hwnds;
}

/// モニタリストを最新の列挙で作り直す。ラベルは
/// 「モニタ 1 (1920x1080)（プライマリ）」の形。選択が無ければ
/// プライマリを初期選択にする
unsafe fn refresh_monitor_list(hwnd: Hwnd) {
    let list = GetDlgItem(hwnd, ID_MONITOR_LIST);
    SendMessageW(list, LB_RESETCONTENT as u32, 0, 0);
    let monitors = win32::list_monitors();
    let mut entries = Vec::new();
    let mut primary_sel = 0usize;
    for (i, m) in monitors.iter().enumerate() {
        let label = format!(
            "モニタ {} ({}x{}){}",
            m.index,
            m.rect.width(),
            m.rect.height(),
            if m.primary { "（プライマリ）" } else { "" }
        );
        SendMessageW(list, LB_ADDSTRING as u32, 0, wide(&label).as_ptr() as isize);
        if m.primary {
            primary_sel = i;
        }
        entries.push((m.index, m.rect));
    }
    *shared().picker_monitors.lock().unwrap() = entries;
    if !monitors.is_empty() {
        SendMessageW(list, LB_SETCURSEL as u32, primary_sel, 0);
    }
}

unsafe fn set_sharing_ui(hwnd: Hwnd, on: bool) {
    for id in [ID_RADIO_SCREEN, ID_RADIO_WINDOW, ID_RADIO_REGION, ID_RADIO_MONITOR, ID_LIST, ID_MONITOR_LIST, ID_START] {
        EnableWindow(GetDlgItem(hwnd, id), if on { 0 } else { 1 });
    }
    // 「範囲を選ぶ」は、範囲選択モードのときだけ有効という
    // 規則 (on_scope_mode_changed) を共有停止時にも保つ。
    // 共有中は常に無効
    let region_mode = SendMessageW(GetDlgItem(hwnd, ID_RADIO_REGION), BM_GETCHECK as u32, 0, 0) == 1;
    EnableWindow(GetDlgItem(hwnd, ID_REGION_SELECT), if !on && region_mode { 1 } else { 0 });
    EnableWindow(GetDlgItem(hwnd, ID_STOP), if on { 1 } else { 0 });
}

/// 共有タブの窓/モニタリストの出し分け (同じ場所に重ねてあり、
/// モードに合う方だけ見せる)。ラジオ切替時とタブ切替時で同じ
/// 規則を使う。共有中は両方とも無効のままにする
/// (set_sharing_ui の状態を壊さない)
unsafe fn sync_list_visibility(hwnd: Hwnd) {
    let window_mode = SendMessageW(GetDlgItem(hwnd, ID_RADIO_WINDOW), BM_GETCHECK as u32, 0, 0) == 1;
    let monitor_mode = SendMessageW(GetDlgItem(hwnd, ID_RADIO_MONITOR), BM_GETCHECK as u32, 0, 0) == 1;
    let sharing = shared().sharing.load(std::sync::atomic::Ordering::Relaxed);
    let list = GetDlgItem(hwnd, ID_LIST);
    ShowWindow(list, if window_mode { 5 } else { 0 });
    EnableWindow(list, if window_mode && !sharing { 1 } else { 0 });
    let mlist = GetDlgItem(hwnd, ID_MONITOR_LIST);
    ShowWindow(mlist, if monitor_mode { 5 } else { 0 });
    EnableWindow(mlist, if monitor_mode && !sharing { 1 } else { 0 });
}

/// 範囲モードのラジオが切り替わったときの追随処理 (リストの
/// 出し分け、矩形選択ボタンの有効化、リストの再読み込み)。
/// ラジオの操作時と、起動時の前回範囲の初期選択とで同じ規則
/// を使うために切り出してある
unsafe fn on_scope_mode_changed(hwnd: Hwnd) {
    let window_mode = SendMessageW(GetDlgItem(hwnd, ID_RADIO_WINDOW), BM_GETCHECK as u32, 0, 0) == 1;
    let region_mode = SendMessageW(GetDlgItem(hwnd, ID_RADIO_REGION), BM_GETCHECK as u32, 0, 0) == 1;
    let monitor_mode = SendMessageW(GetDlgItem(hwnd, ID_RADIO_MONITOR), BM_GETCHECK as u32, 0, 0) == 1;
    // 窓リストとモニタリストは同じ場所に重ねてあり、
    // モードに合う方だけ見せる
    sync_list_visibility(hwnd);
    EnableWindow(GetDlgItem(hwnd, ID_REGION_SELECT), if region_mode { 1 } else { 0 });
    if window_mode {
        refresh_window_list(hwnd);
    }
    if monitor_mode {
        refresh_monitor_list(hwnd);
    }
}

/// 前回範囲 (ini の記憶) をピッカーの初期選択にする。自動開始
/// の有効/無効に関係なく常に行う。対象の窓/モニタが今は無い
/// 場合はモードの選択だけ合わせ、対象は未選択のままにする
/// (開始するときは持ち主が選び直す)
unsafe fn preselect_last_scope(hwnd: Hwnd) {
    let s = shared();
    let Some(saved) = s.last_scope.lock().unwrap().clone() else {
        return;
    };
    let radio = match saved.kind.as_str() {
        "window" => ID_RADIO_WINDOW,
        "region" => ID_RADIO_REGION,
        "monitor" => ID_RADIO_MONITOR,
        _ => return, // screen は既定の初期選択のまま
    };
    SendMessageW(GetDlgItem(hwnd, radio), BM_SETCHECK as u32, 1, 0);
    on_scope_mode_changed(hwnd);
    match saved.kind.as_str() {
        "window" => {
            // hwnd は再起動をまたいで使えないので、タイトルが
            // 一致する行を選び直す
            let hwnds = s.picker_windows.lock().unwrap().clone();
            for (i, h) in hwnds.iter().enumerate() {
                if win32::window_title(*h).as_deref() == Some(saved.window_title.as_str()) {
                    SendMessageW(GetDlgItem(hwnd, ID_LIST), LB_SETCURSEL as u32, i, 0);
                    break;
                }
            }
        }
        "region" => {
            if let Some((l, t, r, b)) = saved.rect {
                let rect = win32::Rect { left: l, top: t, right: r, bottom: b };
                *s.shared_region.lock().unwrap() = Some(rect);
                let label = format!("範囲: ({}, {}) {}x{}", l, t, rect.width(), rect.height());
                SetWindowTextW(GetDlgItem(hwnd, ID_REGION_LABEL), wide(&label).as_ptr());
            }
        }
        "monitor" => {
            let entries = s.picker_monitors.lock().unwrap().clone();
            for (i, e) in entries.iter().enumerate() {
                if e.0 == saved.monitor_index {
                    SendMessageW(GetDlgItem(hwnd, ID_MONITOR_LIST), LB_SETCURSEL as u32, i, 0);
                    break;
                }
            }
        }
        _ => {}
    }
}

/// 「起動時に前回の範囲で共有する」が有効なときの起動時処理:
/// 前回範囲でそのまま共有を始める。対象の窓/モニタが今は
/// 無ければ開始せず、状態行 (タブ外の下部) にその旨を出して
/// ログにも残す (黙って別の範囲を共有することはしない)
unsafe fn try_auto_start(hwnd: Hwnd) {
    let s = shared();
    if !*s.auto_start_scope.lock().unwrap() {
        return;
    }
    let Some(saved) = s.last_scope.lock().unwrap().clone() else {
        return;
    };
    let label = match saved.kind.as_str() {
        "screen" => {
            *s.scope.lock().unwrap() = "screen".to_string();
            *s.shared_hwnd.lock().unwrap() = None;
            "画面全体"
        }
        "window" => {
            let wins = win32::list_windows();
            match wins.iter().find(|w| w.title == saved.window_title) {
                Some(w) => {
                    *s.shared_hwnd.lock().unwrap() = Some(w.hwnd);
                    *s.scope.lock().unwrap() = "window".to_string();
                    "ウィンドウのみ"
                }
                None => {
                    set_status(hwnd, "前回の共有窓が見つからないため、自動開始しませんでした");
                    log_line(&format!(
                        "auto-start skipped: previous window \"{}\" not found",
                        saved.window_title
                    ));
                    return;
                }
            }
        }
        "region" => {
            let Some((l, t, r, b)) = saved.rect else {
                return;
            };
            *s.shared_region.lock().unwrap() =
                Some(win32::Rect { left: l, top: t, right: r, bottom: b });
            *s.scope.lock().unwrap() = "region".to_string();
            *s.shared_hwnd.lock().unwrap() = None;
            "範囲選択"
        }
        "monitor" => {
            // モニタは番号で現在の列挙を引き直し、今の矩形を
            // 使う (保存時点の矩形は、ディスプレイ構成が
            // 変わっていると別の場所を指しかねないため)
            let monitors = win32::list_monitors();
            match monitors.iter().find(|m| m.index == saved.monitor_index) {
                Some(m) => {
                    *s.shared_monitor.lock().unwrap() = Some(m.rect);
                    *s.shared_monitor_index.lock().unwrap() = m.index;
                    *s.scope.lock().unwrap() = "monitor".to_string();
                    *s.shared_hwnd.lock().unwrap() = None;
                    "モニタ"
                }
                None => {
                    set_status(hwnd, "前回の共有モニタが見つからないため、自動開始しませんでした");
                    log_line(&format!(
                        "auto-start skipped: previous monitor {} not found",
                        saved.monitor_index
                    ));
                    return;
                }
            }
        }
        _ => return,
    };
    s.sharing.store(true, std::sync::atomic::Ordering::SeqCst);
    set_sharing_ui(hwnd, true);
    set_status(hwnd, &format!("共有中： {}（前回の範囲で自動開始）", label));
    log_line(&format!("sharing started: {} (auto-start)", saved.kind));
    update_frame();
}

/// 現在のタブ (0 = 共有 / 1 = ペアリング・鍵 / 2 = UIA /
/// 3 = ログ / 4 = 設定)
unsafe fn current_tab(hwnd: Hwnd) -> isize {
    let tab = GetDlgItem(hwnd, ID_TAB);
    if tab == 0 {
        0
    } else {
        SendMessageW(tab, TCM_GETCURSEL as u32, 0, 0)
    }
}

/// タブの選択に合わせて、表示するグループを切り替える。
/// コントロールは全部この窓の子で、グループごとに表示/非表示する
unsafe fn apply_tab(hwnd: Hwnd) {
    let tab = current_tab(hwnd);
    let keys_tab = tab == 1;
    let uia_tab = tab == 2;
    let log_tab = tab == 3;
    let settings_tab = tab == 4;
    for id in [
        ID_PAIR,
        ID_KEY_LABEL,
        ID_KEY_LIST,
        ID_KEY_DELETE,
        ID_PUB_HEADING,
        ID_PUB_ENABLE,
        ID_PUB_PORT_LABEL,
        ID_PUB_PORT_EDIT,
        ID_PUB_TOKEN_LABEL,
        ID_PUB_TOKEN_NEW,
        ID_PUB_TOKEN_REVOKE,
        ID_PUB_TOKEN_EDIT,
        ID_PUB_TOKEN_COPY,
        ID_PUB_NOTE,
    ] {
        ShowWindow(GetDlgItem(hwnd, id), if keys_tab { 5 } else { 0 });
    }
    // 平文のゲートトークンは鍵タブを離れたら表示欄から消す
    // (共有画面や UIA に写り続けないように)
    if !keys_tab {
        clear_pub_token_edit(hwnd);
    }
    for id in [
        ID_UIA_HEADING,
        ID_UIA_ENABLE,
        ID_UIA_INVOKE,
        ID_UIA_MINIMIZED,
        ID_UIA_LAST_LABEL,
        ID_UIA_FETCH_LIST,
        ID_UIA_FETCH_DETAIL,
        ID_UIA_TABLE,
    ] {
        ShowWindow(GetDlgItem(hwnd, id), if uia_tab { 5 } else { 0 });
    }
    for id in [ID_CONSOLE, ID_LOG_EDIT] {
        ShowWindow(GetDlgItem(hwnd, id), if log_tab { 5 } else { 0 });
    }
    for id in [ID_SET_VERSION, ID_SET_UPDATE, ID_SET_UPDATE_STATUS, ID_SET_AUTOSTART] {
        ShowWindow(GetDlgItem(hwnd, id), if settings_tab { 5 } else { 0 });
    }
    // 状態行 (ID_STATUS) はタブの外 (窓の下部固定) にあるので、
    // どのグループにも入れず常に見せたままにする
    for id in [
        ID_SCOPE_LABEL,
        ID_RADIO_SCREEN,
        ID_RADIO_WINDOW,
        ID_RADIO_REGION,
        ID_RADIO_MONITOR,
        ID_REGION_SELECT,
        ID_REGION_LABEL,
        ID_START,
        ID_STOP,
        ID_AUTO_START,
        ID_FRAME_LABEL,
        ID_FRAME_CUSTOM,
        ID_WIDTH_LABEL,
        ID_WIDTH_EDIT,
        ID_WIDTH_SPIN,
    ] {
        ShowWindow(GetDlgItem(hwnd, id), if tab == 0 { 5 } else { 0 });
    }
    for i in 0..FRAME_PRESETS.len() {
        let sw = GetDlgItem(hwnd, ID_SWATCH_BASE + i as i32);
        if sw != 0 {
            ShowWindow(sw, if tab == 0 { 5 } else { 0 });
        }
    }
    if tab == 0 {
        sync_list_visibility(hwnd);
    } else {
        ShowWindow(GetDlgItem(hwnd, ID_LIST), 0);
        ShowWindow(GetDlgItem(hwnd, ID_MONITOR_LIST), 0);
    }
}

/// 矩形を 1 色で塗る小さなヘルパー (スウォッチ描画用)
unsafe fn fill_rect_color(hdc: isize, r: win32::Rect, color: u32) {
    let b = CreateSolidBrush(color);
    FillRect(hdc, &r, b);
    DeleteObject(b);
}

/// 矩形の縁を太さ t の帯で描く (スウォッチの選択枠用)
unsafe fn stroke_rect(hdc: isize, r: win32::Rect, inset: i32, t: i32, color: u32) {
    let (l, tp, rt, bt) = (r.left + inset, r.top + inset, r.right - inset, r.bottom - inset);
    if rt <= l || bt <= tp {
        return;
    }
    fill_rect_color(hdc, win32::Rect { left: l, top: tp, right: rt, bottom: tp + t }, color);
    fill_rect_color(hdc, win32::Rect { left: l, top: bt - t, right: rt, bottom: bt }, color);
    fill_rect_color(hdc, win32::Rect { left: l, top: tp, right: l + t, bottom: bt }, color);
    fill_rect_color(hdc, win32::Rect { left: rt - t, top: tp, right: rt, bottom: bt }, color);
}

/// 枠色スウォッチ (オーナードローのボタン) の描画。
/// 現在の枠色と一致するスウォッチには選択枠を付ける
unsafe fn draw_swatch(dis: &DrawItemStruct, color: u32) {
    let rc = dis.rc_item;
    fill_rect_color(dis.hdc, rc, color);
    if color == *shared().frame_color.lock().unwrap() {
        // 選択中: 黒の太枠 + 白の内枠 (どの色でも見分けが付く)
        stroke_rect(dis.hdc, rc, 0, 2, 0x00000000);
        stroke_rect(dis.hdc, rc, 2, 1, 0x00FFFFFF);
    } else {
        stroke_rect(dis.hdc, rc, 0, 1, 0x00707070);
    }
}

/// 枠設定の変更を確定させる: ini に保存し、スウォッチの
/// 選択表示と両枠の見た目へ即反映する
unsafe fn apply_frame_settings(hwnd: Hwnd) {
    let s = shared();
    let color = *s.frame_color.lock().unwrap();
    let width = *s.frame_width.lock().unwrap();
    persist_frame_settings(color, width);
    for i in 0..FRAME_PRESETS.len() {
        let sw = GetDlgItem(hwnd, ID_SWATCH_BASE + i as i32);
        if sw != 0 {
            InvalidateRect(sw, std::ptr::null(), 1);
        }
    }
    update_frame();
    update_preview();
}

/// 「カスタム色」: Windows の色選択ダイアログを開き、選ばれた
/// 色を枠色にする。キャンセルされたら何もしない
unsafe fn pick_custom_frame_color(hwnd: Hwnd) {
    let cust_ptr = {
        let mut g = CUST_COLORS.lock().unwrap();
        g.as_mut_ptr()
    };
    let mut cc = ChooseColorT {
        size: std::mem::size_of::<ChooseColorT>() as u32,
        owner: hwnd,
        instance: 0,
        result: *shared().frame_color.lock().unwrap(),
        cust_colors: cust_ptr,
        flags: 0x00000001 | 0x00000100, // CC_RGBINIT | CC_ANYCOLOR
        cust_data: 0,
        hook: 0,
        template_name: std::ptr::null(),
    };
    if ChooseColorW(&mut cc) != 0 {
        *shared().frame_color.lock().unwrap() = cc.result;
        apply_frame_settings(hwnd);
    }
}

// ---------- 共有範囲の枠オーバーレイ ----------

unsafe extern "system" fn frame_proc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize {
    // 塗りはクラスブラシ (枠色。sync_frame_brush が設定に合わせて
    // 差し替える) が担う。中身はリージョンで枠だけに
    // 抜いてあるので、DefWindowProc の背景消去だけで枠が描かれる
    DefWindowProcW(hwnd, msg, w, l)
}

/// 枠オーバーレイの塗り色を設定に合わせる。塗りは窓クラスの
/// 背景ブラシが担うので、色が変わっていたらクラスブラシを
/// 差し替える (古いブラシは破棄する)
unsafe fn sync_frame_brush(fh: Hwnd) {
    let color = *shared().frame_color.lock().unwrap();
    let mut applied = FRAME_COLOR_APPLIED.lock().unwrap();
    if *applied != Some(color) {
        let brush = CreateSolidBrush(color);
        // GCLP_HBRBACKGROUND = -10
        let old = SetClassLongPtrW(fh, -10, brush);
        if old != 0 && old != brush {
            DeleteObject(old);
        }
        *applied = Some(color);
        InvalidateRect(fh, std::ptr::null(), 1);
    }
}

/// 枠を現在の共有状態に合わせる (250ms タイマから定期的に呼ばれる)。
/// 共有窓の移動・リサイズに追随し、共有していないときと共有窓が
/// 最小化されているときは隠す (最小化中はそもそも何も撮れない)
unsafe fn update_frame() {
    let fh = *FRAME_HWND.lock().unwrap();
    if fh == 0 {
        return;
    }
    sync_frame_brush(fh);
    let s = shared();
    let scope_now = s.scope.lock().unwrap().clone();
    let target: Option<win32::Rect> = if !s.sharing.load(std::sync::atomic::Ordering::Relaxed) {
        None
    } else if scope_now == "window" {
        match *s.shared_hwnd.lock().unwrap() {
            Some(h) if !win32::is_iconic(h) => win32::window_rect(h),
            _ => None,
        }
    } else if scope_now == "region" || scope_now == "monitor" {
        // 矩形/モニタモード: 枠は固定矩形そのもの (追随は不要だが、
        // 同じタイマ基盤に載せて表示だけ合わせる)
        s.fixed_scope_rect()
    } else {
        let (sw, sh) = win32::screen_size();
        Some(win32::Rect { left: 0, top: 0, right: sw, bottom: sh })
    };
    match target {
        None => {
            ShowWindow(fh, 0); // SW_HIDE
        }
        Some(r) => {
            let (w, h) = (r.width(), r.height());
            if w > 0 && h > 0 {
                let thick = frame::clamp_frame_width(*s.frame_width.lock().unwrap());
                // 窓のリージョンを「外枠 − 内側」にして中身を抜く。
                // リージョンの所有権は SetWindowRgn に移る
                let outer = CreateRectRgn(0, 0, w, h);
                if w > thick * 2 && h > thick * 2 {
                    let inner = CreateRectRgn(thick, thick, w - thick, h - thick);
                    CombineRgn(outer, outer, inner, 3); // RGN_DIFF
                    DeleteObject(inner);
                }
                SetWindowRgn(fh, outer, 1);
                // HWND_TOPMOST = -1 / SWP_NOACTIVATE | SWP_SHOWWINDOW
                SetWindowPos(fh, -1, r.left, r.top, w, h, 0x0010 | 0x0040);
            }
        }
    }
}

// ---------- 未共有時のプレビュー枠 (ドット線) ----------

unsafe extern "system" fn preview_proc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize {
    match msg {
        WM_PAINT => {
            // 窓自体がドット矩形の形にリージョンで切り抜かれて
            // いる (update_preview が SetWindowRgn で設定する)
            // ので、ここではドット列の矩形だけを枠色で塗れば
            // よい。カラーキー透過は使わない: キー色に使って
            // いたマゼンタは枠色のプリセットにもあり、枠色 =
            // マゼンタでドットが全部透明になる事故があった
            // (v0.5.1)。ドットは「太さ x 太さ の四角を、太さ
            // 1 個分空けて」並べたもの: GDI の PS_DOT ペンは
            // 幅 1 でしか効かず、太くすると実線化してしまう
            // ため自前で塗る。太さは共有中の実線枠と共通設定
            // (持ち主の実機指摘: 1px のドット線は細すぎて
            // 見えない)。矩形の列挙はリージョン構築と共通
            // (frame::dot_rects) で、形を一致させる
            let mut ps = PaintStruct::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if hdc != 0 {
                let mut client = win32::Rect::default();
                GetClientRect(hwnd, &mut client);
                let (cw, ch) = (client.right, client.bottom);
                if cw > 0 && ch > 0 {
                    let s = shared();
                    let color = *s.frame_color.lock().unwrap();
                    let w = frame::clamp_frame_width(*s.frame_width.lock().unwrap());
                    let brush = CreateSolidBrush(color);
                    for &(left, top, right, bottom) in &frame::dot_rects(cw, ch, w) {
                        let seg = win32::Rect { left, top, right, bottom };
                        FillRect(hdc, &seg, brush);
                    }
                    DeleteObject(brush);
                }
                EndPaint(hwnd, &ps);
            }
            0
        }
        WM_DESTROY => {
            *PREVIEW_HWND.lock().unwrap() = 0;
            *PREVIEW_RGN_APPLIED.lock().unwrap() = None;
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

/// プレビュー窓のリージョンを、ドット矩形の和集合で作り直す。
/// 窓はドットの部分にしか存在しなくなるので、内側は素通しに
/// なり、枠色が何色でも (マゼンタ FF00FF でも) そのまま
/// 表示できる。リージョンの所有権は SetWindowRgn に移る
/// (作り直しのたびに OS が古い方を破棄する)
unsafe fn apply_preview_region(ph: Hwnd, cw: i32, ch: i32, thick: i32) {
    let dots = frame::dot_rects(cw, ch, thick);
    if dots.is_empty() {
        // 空リージョン = 窓はどこにも存在しない
        SetWindowRgn(ph, CreateRectRgn(0, 0, 0, 0), 1);
        return;
    }
    let (l, t, r, b) = dots[0];
    let rgn = CreateRectRgn(l, t, r, b);
    for &(l, t, r, b) in &dots[1..] {
        let part = CreateRectRgn(l, t, r, b);
        CombineRgn(rgn, rgn, part, 2); // RGN_OR
        DeleteObject(part);
    }
    SetWindowRgn(ph, rgn, 1);
}

/// プレビュー枠を、ピッカーで選択中の候補に合わせる (250ms タイマ
/// から update_frame と一緒に呼ばれる)。共有中は実線の赤枠が
/// 出るのでプレビューは隠す。矩形選択オーバーレイの表示中と、
/// 「共有」以外のタブの表示中も隠す (候補は共有タブのもの
/// なので)。候補はモードごとに: 窓リストの選択行 / モニタの
/// 選択 / 選択済みの自由矩形 / 画面全体 (プライマリ画面)
unsafe fn update_preview() {
    let ph = *PREVIEW_HWND.lock().unwrap();
    if ph == 0 {
        return;
    }
    let s = shared();
    let main = *MAIN_HWND.lock().unwrap();
    let target: Option<win32::Rect> = if main == 0
        || current_tab(main) != 0
        || s.sharing.load(std::sync::atomic::Ordering::Relaxed)
        || *REGION_HWND.lock().unwrap() != 0
    {
        None
    } else {
        let checked = |id: i32| {
            SendMessageW(GetDlgItem(main, id), BM_GETCHECK as u32, 0, 0) == 1
        };
        if checked(ID_RADIO_WINDOW) {
            let sel = SendMessageW(GetDlgItem(main, ID_LIST), LB_GETCURSEL as u32, 0, 0);
            let picked = if sel >= 0 {
                s.picker_windows.lock().unwrap().get(sel as usize).copied()
            } else {
                None
            };
            match picked {
                // 最小化窓は矩形が画面外ダミーなので枠は出さない
                Some(h) if !win32::is_iconic(h) => win32::window_rect(h),
                _ => None,
            }
        } else if checked(ID_RADIO_MONITOR) {
            let sel = SendMessageW(GetDlgItem(main, ID_MONITOR_LIST), LB_GETCURSEL as u32, 0, 0);
            if sel >= 0 {
                s.picker_monitors
                    .lock()
                    .unwrap()
                    .get(sel as usize)
                    .map(|e| e.1)
            } else {
                None
            }
        } else if checked(ID_RADIO_REGION) {
            *s.shared_region.lock().unwrap()
        } else {
            let (sw, sh) = win32::screen_size();
            Some(win32::Rect { left: 0, top: 0, right: sw, bottom: sh })
        }
    };
    match target {
        Some(r) if r.width() > 0 && r.height() > 0 => {
            // 窓の大きさか太さが変わっていたら、先にリージョン
            // を作り直してから表示する (リージョンは窓座標
            // 基準なので、位置だけの移動では作り直さない)
            let thick = frame::clamp_frame_width(*s.frame_width.lock().unwrap());
            let key = (r.width(), r.height(), thick);
            let mut applied = PREVIEW_RGN_APPLIED.lock().unwrap();
            if *applied != Some(key) {
                apply_preview_region(ph, key.0, key.1, key.2);
                *applied = Some(key);
            }
            drop(applied);
            // HWND_TOPMOST = -1 / SWP_NOACTIVATE | SWP_SHOWWINDOW
            SetWindowPos(ph, -1, r.left, r.top, r.width(), r.height(), 0x0010 | 0x0040);
            InvalidateRect(ph, std::ptr::null(), 1);
        }
        _ => {
            ShowWindow(ph, 0); // SW_HIDE
        }
    }
}

// ---------- 矩形選択オーバーレイ (自由（矩形）モード) ----------

/// マウスメッセージの lparam からクライアント座標を取り出す
fn mouse_client(l: isize) -> (i32, i32) {
    let x = (l & 0xFFFF) as i16 as i32;
    let y = ((l >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

/// ドラッグ中の 2 点 (スクリーン座標) から正規化した矩形を作る
fn drag_rect() -> win32::Rect {
    let (sx, sy) = *DRAG_START.lock().unwrap();
    let (cx, cy) = *DRAG_CUR.lock().unwrap();
    win32::Rect {
        left: sx.min(cx),
        top: sy.min(cy),
        right: sx.max(cx),
        bottom: sy.max(cy),
    }
}

unsafe fn paint_region_overlay(hwnd: Hwnd) {
    let mut ps = PaintStruct::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc == 0 {
        return;
    }
    let mut client = win32::Rect::default();
    GetClientRect(hwnd, &mut client);
    // 全面を暗く塗る (窓自体が半透明なので画面は透けて見える)
    let bg = CreateSolidBrush(0x00202020);
    FillRect(hdc, &client, bg);
    DeleteObject(bg);
    if *DRAG_ON.lock().unwrap() {
        let (ox, oy) = *REGION_ORIGIN.lock().unwrap();
        let r = drag_rect();
        let local = win32::Rect {
            left: r.left - ox,
            top: r.top - oy,
            right: r.right - ox,
            bottom: r.bottom - oy,
        };
        // 選択範囲は少し明るく塗り、赤枠で囲む
        let fill = CreateSolidBrush(0x00404040);
        FillRect(hdc, &local, fill);
        DeleteObject(fill);
        let red = CreateSolidBrush(0x000000FF);
        let t = 3;
        let edges = [
            win32::Rect { left: local.left, top: local.top, right: local.right, bottom: local.top + t },
            win32::Rect { left: local.left, top: local.bottom - t, right: local.right, bottom: local.bottom },
            win32::Rect { left: local.left, top: local.top, right: local.left + t, bottom: local.bottom },
            win32::Rect { left: local.right - t, top: local.top, right: local.right, bottom: local.bottom },
        ];
        for e in &edges {
            FillRect(hdc, e, red);
        }
        DeleteObject(red);
        // サイズ表示 (ドラッグ中の目安)
        let font = *FONT.lock().unwrap();
        let old_font = if font != 0 { SelectObject(hdc, font) } else { 0 };
        SetBkMode(hdc, 1); // TRANSPARENT
        SetTextColor(hdc, 0x00FFFFFF);
        let text = format!("{}x{}", r.width(), r.height());
        let mut tr = win32::Rect {
            left: local.left + 8,
            top: local.top + 6,
            right: local.left + 308,
            bottom: local.top + 34,
        };
        let wtext = wide(&text);
        DrawTextW(hdc, wtext.as_ptr(), -1, &mut tr, 0);
        if old_font != 0 {
            SelectObject(hdc, old_font);
        }
    }
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn region_proc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize {
    match msg {
        WM_PAINT => {
            paint_region_overlay(hwnd);
            0
        }
        WM_LBUTTONDOWN => {
            let (ox, oy) = *REGION_ORIGIN.lock().unwrap();
            let (x, y) = mouse_client(l);
            let pt = (x + ox, y + oy);
            *DRAG_START.lock().unwrap() = pt;
            *DRAG_CUR.lock().unwrap() = pt;
            *DRAG_ON.lock().unwrap() = true;
            SetCapture(hwnd);
            InvalidateRect(hwnd, std::ptr::null(), 1);
            0
        }
        WM_MOUSEMOVE => {
            if *DRAG_ON.lock().unwrap() {
                let (ox, oy) = *REGION_ORIGIN.lock().unwrap();
                let (x, y) = mouse_client(l);
                *DRAG_CUR.lock().unwrap() = (x + ox, y + oy);
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_LBUTTONUP => {
            if *DRAG_ON.lock().unwrap() {
                *DRAG_ON.lock().unwrap() = false;
                ReleaseCapture();
                let r = drag_rect();
                // あまりに小さい矩形は誤操作として扱い、前の選択を残す
                if r.width() >= 8 && r.height() >= 8 {
                    *shared().shared_region.lock().unwrap() = Some(r);
                }
            }
            DestroyWindow(hwnd);
            let main = *MAIN_HWND.lock().unwrap();
            if main != 0 {
                PostMessageW(main, WM_APP_REGION, 0, 0);
            }
            0
        }
        WM_RBUTTONDOWN => {
            // 右クリックはキャンセル (選択は変えない)
            *DRAG_ON.lock().unwrap() = false;
            DestroyWindow(hwnd);
            0
        }
        WM_KEYDOWN => {
            if w == 0x1B {
                // Esc はキャンセル (選択は変えない)
                *DRAG_ON.lock().unwrap() = false;
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            *REGION_HWND.lock().unwrap() = 0;
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

/// 矩形選択オーバーレイを仮想画面全体に出す。自プロセス＋
/// ツールウィンドウなので窓列挙 (自窓除外) には混ざらない
unsafe fn begin_region_select() {
    if *REGION_HWND.lock().unwrap() != 0 {
        return;
    }
    let v = win32::virtual_screen_rect();
    if v.width() <= 0 || v.height() <= 0 {
        return;
    }
    *REGION_ORIGIN.lock().unwrap() = (v.left, v.top);
    *DRAG_ON.lock().unwrap() = false;
    let hwnd = CreateWindowExW(
        0x00000008 | 0x00080000 | 0x00000080, // WS_EX_TOPMOST | LAYERED | TOOLWINDOW
        wide("TouchCursorMCPRegion").as_ptr(),
        wide("").as_ptr(),
        0x80000000, // WS_POPUP
        v.left,
        v.top,
        v.width(),
        v.height(),
        0,
        0,
        GetModuleHandleW(std::ptr::null()),
        std::ptr::null_mut(),
    );
    if hwnd == 0 {
        return;
    }
    *REGION_HWND.lock().unwrap() = hwnd;
    SetLayeredWindowAttributes(hwnd, 0, 110, 0x00000002); // LWA_ALPHA
    ShowWindow(hwnd, 5);
    SetForegroundWindow(hwnd);
    SetFocus(hwnd);
    UpdateWindow(hwnd);
}

// ---------- ペアリング ----------

/// 「ペアリングを受け付ける」ボタンの表示を現在の状態に合わせる
unsafe fn refresh_pair_button(hwnd: Hwnd) {
    let s = shared();
    let btn = GetDlgItem(hwnd, ID_PAIR);
    if btn == 0 {
        return;
    }
    if s.keys.lock().unwrap().is_empty() {
        // 鍵が無ければ常に受付中 (ボタンは不要)
        SetWindowTextW(btn, wide("ペアリング受付中（鍵は未登録）").as_ptr());
        EnableWindow(btn, 0);
        return;
    }
    let remaining = s
        .pairing_armed_until
        .lock()
        .unwrap()
        .and_then(|t| t.checked_duration_since(std::time::Instant::now()));
    match remaining {
        Some(d) if !d.is_zero() => {
            SetWindowTextW(btn, wide(&format!("ペアリング受付中（あと {} 秒）", d.as_secs() + 1)).as_ptr());
            EnableWindow(btn, 0);
        }
        _ => {
            SetWindowTextW(btn, wide("ペアリングを受け付ける").as_ptr());
            EnableWindow(btn, 1);
        }
    }
}

/// 登録鍵の一覧を最新の状態に作り直す。各行は鍵の
/// フィンガープリント (持ち主が「どの鍵か」を見分ける識別子)。
/// 行の並びは shared.keys の順そのまま (削除はこの行番号で引く)
/// ゲートトークンの発行状態の表示を Shared の現在値に合わせる
unsafe fn refresh_gate_ui(hwnd: Hwnd) {
    let issued = !shared().gate_token_hash.lock().unwrap().is_empty();
    SetWindowTextW(
        GetDlgItem(hwnd, ID_PUB_TOKEN_LABEL),
        wide(if issued {
            "ゲートトークン: 発行済み"
        } else {
            "ゲートトークン: 未発行"
        })
        .as_ptr(),
    );
}

/// 発行したトークンを表示欄へ出した時刻。平文のトークンが
/// 画面に残り続けないよう、表示から 60 秒で自動的に消す
/// ための記録 (消したら None に戻す)
static PUB_TOKEN_SHOWN_AT: std::sync::Mutex<Option<std::time::Instant>> =
    std::sync::Mutex::new(None);

/// 発行トークンの表示欄を消し、表示時刻の記録も落とす。
/// タブ切替・最小化・非表示・60 秒経過のタイミングで呼ぶ
unsafe fn clear_pub_token_edit(hwnd: Hwnd) {
    *PUB_TOKEN_SHOWN_AT.lock().unwrap() = None;
    let edit = GetDlgItem(hwnd, ID_PUB_TOKEN_EDIT);
    if edit != 0 {
        SetWindowTextW(edit, wide("").as_ptr());
    }
}

/// テキストをクリップボードへ入れる (CF_UNICODETEXT)。
/// 失敗したら false
unsafe fn set_clipboard_text(hwnd: Hwnd, text: &str) -> bool {
    const CF_UNICODETEXT: u32 = 13;
    const GMEM_MOVEABLE: u32 = 0x0002;
    if OpenClipboard(hwnd) == 0 {
        return false;
    }
    let mut ok = false;
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let mem = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2);
    if mem != 0 {
        let ptr = GlobalLock(mem) as *mut u16;
        if !ptr.is_null() {
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
            GlobalUnlock(mem);
            EmptyClipboard();
            // SetClipboardData が成功したら所有権は OS へ移る
            ok = SetClipboardData(CF_UNICODETEXT, mem) != 0;
        }
        if !ok {
            GlobalFree(mem);
        }
    }
    CloseClipboard();
    ok
}

/// ポート欄の入力を「確定できる値」として読む。空文字や
/// 範囲外など、入力途中の無効な状態なら None (保存しない)
unsafe fn public_port_edit_value(hwnd: Hwnd) -> Option<u16> {
    let edit = GetDlgItem(hwnd, ID_PUB_PORT_EDIT);
    let mut buf = [0u16; 16];
    let n = GetWindowTextW(edit, buf.as_mut_ptr(), buf.len() as i32);
    if n <= 0 {
        return None;
    }
    let text = String::from_utf16_lossy(&buf[..n as usize]);
    match text.trim().parse::<u32>() {
        Ok(v) if (1..=65535).contains(&v) => Some(v as u16),
        _ => None,
    }
}

/// 公開ポート節の入力 (チェックとポート欄) の現在値を読む。
/// ポート欄が無効な入力中なら、起動時に読み込んだ現在の
/// 設定値をそのまま使う (既定値で上書きしない)
unsafe fn public_settings_from_ui(hwnd: Hwnd) -> (bool, u16) {
    let on = SendMessageW(GetDlgItem(hwnd, ID_PUB_ENABLE), BM_GETCHECK as u32, 0, 0) == 1;
    let port = public_port_edit_value(hwnd).unwrap_or_else(|| shared().public_port);
    (on, port)
}

unsafe fn refresh_key_list(hwnd: Hwnd) {
    let list = GetDlgItem(hwnd, ID_KEY_LIST);
    if list == 0 {
        return;
    }
    SendMessageW(list, LB_RESETCONTENT as u32, 0, 0);
    let keys = shared().keys.lock().unwrap().clone();
    for k in &keys {
        let label = auth::fingerprint(k);
        SendMessageW(list, LB_ADDSTRING as u32, 0, wide(&label).as_ptr() as isize);
    }
    *KEY_LIST_COUNT.lock().unwrap() = keys.len();
}

/// 選択中の登録鍵を削除する。メモリ上の鍵セットへ即反映し、
/// ini にも書き戻す (承認時の書き戻しと同じ persist_keys)
unsafe fn delete_selected_key(hwnd: Hwnd) {
    let sel = SendMessageW(GetDlgItem(hwnd, ID_KEY_LIST), LB_GETCURSEL as u32, 0, 0);
    if sel < 0 {
        set_status(hwnd, "削除する鍵を選んでください");
        return;
    }
    let removed = {
        let s = shared();
        let mut keys = s.keys.lock().unwrap();
        if (sel as usize) < keys.len() {
            let k = keys.remove(sel as usize);
            persist_keys(&keys);
            Some((auth::fingerprint(&k), keys.len()))
        } else {
            None
        }
    };
    if let Some((fp, left)) = removed {
        log_line(&format!("key removed: {} ({} key(s) left)", fp, left));
        set_status(hwnd, "鍵を削除しました");
    }
    refresh_key_list(hwnd);
    refresh_pair_button(hwnd);
}

/// 「UIA」タブの「最後の取得：…」ラベルへ文面を出す
unsafe fn set_uia_label(hwnd: Hwnd, text: &str) {
    SetWindowTextW(GetDlgItem(hwnd, ID_UIA_LAST_LABEL), wide(text).as_ptr());
}

/// テキストだけを持つ LVITEMW を作る。text のバッファは
/// SendMessage の間だけ呼び出し側が生かしておくこと
fn lv_text_item(item: i32, sub_item: i32, text: *mut u16) -> LvItemW {
    LvItemW {
        mask: LVIF_TEXT,
        item,
        sub_item,
        state: 0,
        state_mask: 0,
        text,
        text_max: 0,
        image: 0,
        lparam: 0,
        indent: 0,
    }
}

/// スナップショットで「UIA」タブの表を作り直し、ラベルも
/// 合わせる。セルの文面変換は lib (uia) の純粋関数に寄せる
unsafe fn refill_uia_table(hwnd: Hwnd, snap: &UiaSnapshot) {
    let table = GetDlgItem(hwnd, ID_UIA_TABLE);
    if table == 0 {
        return;
    }
    let (label, cells): (String, Vec<[String; 4]>) = match snap.kind {
        uia::AcquireKind::WindowList => (
            uia::describe_last_acquire(
                snap.kind,
                snap.source,
                "",
                &snap.time,
                snap.list_rows.len(),
                snap.truncated,
            ),
            snap.list_rows.iter().map(uia::list_row_cells).collect(),
        ),
        uia::AcquireKind::ElementTree => (
            uia::describe_last_acquire(
                snap.kind,
                snap.source,
                &snap.title,
                &snap.time,
                snap.element_rows.len(),
                snap.truncated,
            ),
            snap.element_rows.iter().map(uia::element_row_cells).collect(),
        ),
    };
    set_uia_label(hwnd, &label);
    SendMessageW(table, LVM_DELETEALLITEMS as u32, 0, 0);
    for (i, row) in cells.iter().enumerate() {
        let mut text0 = wide(&row[0]);
        let item = lv_text_item(i as i32, 0, text0.as_mut_ptr());
        SendMessageW(table, LVM_INSERTITEMW as u32, 0, &item as *const LvItemW as isize);
        for (col, cell) in row.iter().enumerate().skip(1) {
            let mut text = wide(cell);
            let sub = lv_text_item(i as i32, col as i32, text.as_mut_ptr());
            SendMessageW(table, LVM_SETITEMTEXTW as u32, i, &sub as *const LvItemW as isize);
        }
    }
}

/// 「UIA」タブの表示を Shared の取得状態へ追随させる (1 秒
/// タイマから呼ばれる)。通し番号が変わっていたら、失敗理由
/// があればラベルへ出し、スナップショットがあれば表へ反映
/// する。あわせて「要素を取得」ボタンの有効/無効を、表示中
/// の内容と選択行に合わせて毎回合わせ直す
unsafe fn sync_uia_view(hwnd: Hwnd) {
    let s = shared();
    let (seq, snap, err) = {
        let v = s.uia_view.lock().unwrap();
        (v.seq, v.snapshot.clone(), v.fetch_error.clone())
    };
    if seq != *UIA_VIEW_APPLIED.lock().unwrap() {
        *UIA_VIEW_APPLIED.lock().unwrap() = seq;
        // 取得が終わった (成功・失敗どちらでも) ので、手動
        // 取得の実行中表示を解除する。「要素を取得」の可否は
        // この後の毎回判定が決める
        *UIA_FETCH_BUSY.lock().unwrap() = false;
        EnableWindow(GetDlgItem(hwnd, ID_UIA_FETCH_LIST), 1);
        if let Some(reason) = &err {
            set_uia_label(hwnd, &format!("最後の取得：{}", reason));
        } else if let Some(snap) = &snap {
            refill_uia_table(hwnd, snap);
        }
    }
    // 「要素を取得」は、表が窓一覧を表示していて行が選ばれて
    // いる間だけ有効にする
    let busy = *UIA_FETCH_BUSY.lock().unwrap();
    let detail_ok = !busy
        && matches!(snap.as_ref().map(|s| s.kind), Some(uia::AcquireKind::WindowList))
        && SendMessageW(GetDlgItem(hwnd, ID_UIA_TABLE), LVM_GETNEXTITEM as u32, usize::MAX, LVNI_SELECTED) >= 0;
    EnableWindow(GetDlgItem(hwnd, ID_UIA_FETCH_DETAIL), if detail_ok { 1 } else { 0 });
}

/// 手動取得の門番 (同期で判定できる分)。RPC と同じ制約を、
/// ラベル表示用の日本語の理由で返す。通過したら現在の
/// scope を返す。実際の取得 (uia_acquire_list /
/// uia_acquire_detail) 側でも門番は再度掛かる
fn manual_uia_gate(s: &Shared) -> Result<String, String> {
    if !s.sharing.load(std::sync::atomic::Ordering::SeqCst) {
        return Err("共有中ではありません".to_string());
    }
    if !*s.uia_enabled.lock().unwrap() {
        return Err("読取が有効になっていません".to_string());
    }
    // region でも使える (要素は中心ルールで範囲内に限られる。
    // 判定は取得本体側の門番と絞り込みが担う)
    Ok(s.scope.lock().unwrap().clone())
}

/// 「UIA」タブの手動取得を開始する。target が None なら窓
/// 一覧、Some(hwnd) ならその窓の要素ツリー。取得はワー
/// カースレッドで行い (GUI を固めない)、結果は Shared 経由
/// でタイマが表へ反映する。制約は RPC と完全に同じ (共用の
/// 取得本体を通す)。持ち主自身の閲覧なので、アクション
/// ログには残さない
unsafe fn start_manual_uia_fetch(hwnd: Hwnd, target: Option<i64>) {
    {
        let mut busy = UIA_FETCH_BUSY.lock().unwrap();
        if *busy {
            return;
        }
        *busy = true;
    }
    EnableWindow(GetDlgItem(hwnd, ID_UIA_FETCH_LIST), 0);
    EnableWindow(GetDlgItem(hwnd, ID_UIA_FETCH_DETAIL), 0);
    set_uia_label(hwnd, "最後の取得：取得中…");
    std::thread::spawn(move || {
        let s = shared();
        let scope = match manual_uia_gate(&s) {
            Ok(scope) => scope,
            Err(reason) => {
                publish_uia_fetch_error(&s, reason);
                return;
            }
        };
        let snap = match target {
            None => uia_acquire_list(&s, &scope).map(|rows| UiaSnapshot {
                kind: uia::AcquireKind::WindowList,
                source: uia::AcquireSource::Manual,
                title: String::new(),
                time: win32::local_time_hms(),
                list_rows: rows,
                element_rows: Vec::new(),
                truncated: false,
            }),
            Some(h) => {
                let args = serde_json::json!({ "hwnd": h });
                let filter = uia::DetailFilter::default();
                let caps = uia::WalkCaps::from_args(None, None);
                uia_acquire_detail(&s, &scope, &args, &filter, caps).map(|data| UiaSnapshot {
                    kind: uia::AcquireKind::ElementTree,
                    source: uia::AcquireSource::Manual,
                    title: data.target.title.clone(),
                    time: win32::local_time_hms(),
                    list_rows: Vec::new(),
                    element_rows: data.rows,
                    truncated: data.truncated,
                })
            }
        };
        match snap {
            Ok(snap) => publish_uia_snapshot(&s, snap),
            Err(e) => publish_uia_fetch_error(&s, format!("取得できませんでした（{}）", e)),
        }
    });
}

/// 承認: クライアントの鍵を登録し、ini に書き戻して受付を閉じる
fn approve_pairing() {
    let s = shared();
    let key = {
        let mut g = s.pairing.lock().unwrap();
        match g.as_mut() {
            Some(p) if p.status == PairStatus::Pending && std::time::Instant::now() <= p.expires_at => {
                p.status = PairStatus::Approved;
                p.finished_at = Some(std::time::Instant::now());
                Some(p.key)
            }
            _ => None,
        }
    };
    if let Some(key) = key {
        let mut keys = s.keys.lock().unwrap();
        if !keys.iter().any(|k| k.to_bytes() == key.to_bytes()) {
            keys.push(key);
        }
        persist_keys(&keys);
        *s.pairing_armed_until.lock().unwrap() = None;
        log_line(&format!("pairing approved - key registered ({} key(s) total)", keys.len()));
    }
}

/// 拒否・期限切れなど、承認以外の終わり方を記録する。
/// 拒否したらクールダウンに入る (ダイアログ連打対策)
fn finish_pairing(status: PairStatus) {
    let s = shared();
    let mut denied = false;
    {
        let mut g = s.pairing.lock().unwrap();
        if let Some(p) = g.as_mut() {
            if p.status == PairStatus::Pending {
                p.status = status;
                p.finished_at = Some(std::time::Instant::now());
                if status == PairStatus::Denied {
                    log_line("pairing denied");
                    denied = true;
                }
            }
        }
    }
    if denied {
        begin_pairing_cooldown(&s);
    }
}

unsafe fn show_pair_dialog(owner: Hwnd) {
    if *DIALOG_HWND.lock().unwrap() != 0 {
        return;
    }
    let (pairing_id, name, code, meta) = {
        let s = shared();
        let g = s.pairing.lock().unwrap();
        match g.as_ref() {
            Some(p) if p.status == PairStatus::Pending => (
                p.id.clone(),
                p.name.clone(),
                p.code.clone(),
                // なりすましを見分ける材料: 接続元 IP と鍵の
                // フィンガープリントも一緒に出す
                format!("接続元: {}　鍵: {}", p.peer, auth::fingerprint(&p.key)),
            ),
            _ => return,
        }
    };
    let dlg = CreateWindowExW(
        0x00000008, // WS_EX_TOPMOST
        wide("TouchCursorMCPairDlg").as_ptr(),
        wide("TouchCursorMCP - ペアリング").as_ptr(),
        0x00C80000, // WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU
        160,
        160,
        px(360),
        px(262),
        owner,
        0,
        GetModuleHandleW(std::ptr::null()),
        std::ptr::null_mut(),
    );
    if dlg == 0 {
        return;
    }
    *DIALOG_HWND.lock().unwrap() = dlg;
    *DIALOG_PAIRING_ID.lock().unwrap() = pairing_id;
    let who = if name.is_empty() {
        "クライアントがペアリングを求めています".to_string()
    } else {
        format!("{} がペアリングを求めています", name)
    };
    child(dlg, "STATIC", &who, 0, 16, 12, 328, 20, 0);
    child(dlg, "STATIC", &meta, 0, 16, 36, 328, 20, 0);
    let code_h = child(dlg, "STATIC", &code, 0x00000001, 16, 62, 328, 56, 0); // SS_CENTER
    SendMessageW(code_h, WM_SETFONT, *BIG_FONT.lock().unwrap() as usize, 1);
    child(dlg, "STATIC", "接続側に表示されたコードと同じか確認してください", 0, 16, 128, 328, 30, 0);
    child(dlg, "BUTTON", "許可", 0, 16, 168, 150, 36, ID_PAIR_OK);
    child(dlg, "BUTTON", "拒否", 0, 194, 168, 150, 36, ID_PAIR_NO);
    SetTimer(dlg, 1, 1000, 0);
    ShowWindow(dlg, 5);
    UpdateWindow(dlg);
}

/// ダイアログが表示中の要求と現在の保留レコードが同じか。
/// 期限切れで次の要求に差し替わっていたら、古いコードのまま
/// 許可してしまう事故を防ぐため、ダイアログは閉じる
fn dialog_is_current() -> bool {
    let s = shared();
    let g = s.pairing.lock().unwrap();
    let want = DIALOG_PAIRING_ID.lock().unwrap();
    match g.as_ref() {
        Some(p) => p.id == *want && p.status == PairStatus::Pending,
        None => false,
    }
}

unsafe extern "system" fn pair_dialog_proc(hwnd: Hwnd, msg: u32, w: usize, _l: isize) -> isize {
    match msg {
        WM_COMMAND => {
            let id = (w & 0xFFFF) as i32;
            match id {
                ID_PAIR_OK => {
                    if dialog_is_current() {
                        approve_pairing();
                    }
                    DestroyWindow(hwnd);
                }
                ID_PAIR_NO => {
                    if dialog_is_current() {
                        finish_pairing(PairStatus::Denied);
                    }
                    DestroyWindow(hwnd);
                }
                _ => {}
            }
            0
        }
        WM_TIMER => {
            // 自分の要求が終わった/差し替わった/期限切れなら閉じる
            let s = shared();
            let mut close = !dialog_is_current();
            let mut expired = false;
            if !close {
                let mut g = s.pairing.lock().unwrap();
                if let Some(p) = g.as_mut() {
                    if std::time::Instant::now() > p.expires_at {
                        p.status = PairStatus::Expired;
                        p.finished_at = Some(std::time::Instant::now());
                        expired = true;
                    }
                }
            }
            if expired {
                log_line("pairing expired (dialog timeout)");
                begin_pairing_cooldown(&s);
                close = true;
            }
            if close {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_CLOSE => {
            if dialog_is_current() {
                finish_pairing(PairStatus::Denied);
            }
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            *DIALOG_HWND.lock().unwrap() = 0;
            DIALOG_PAIRING_ID.lock().unwrap().clear();
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, _l),
    }
}

unsafe extern "system" fn wnd_proc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize {
    if msg == taskbar_created_msg() {
        // explorer.exe の再起動でトレイアイコンが消えた。
        // 登録済みだった場合だけ登録し直す (単独モードでは
        // 起動時に登録している。お供モードでは出していない)
        if shared().standalone && *TRAY_ADDED.lock().unwrap() {
            tray_add(hwnd);
        }
        return 0;
    }
    match msg {
        WM_ERASEBKGND => {
            // 窓の地はテーマ背景の単一色で塗る (クラスブラシは
            // 持たない作り。TC の設定ウィンドウと同じ)
            let brush = *THEME_BRUSH.lock().unwrap();
            if brush != 0 {
                let mut rc = win32::Rect::default();
                GetClientRect(hwnd, &mut rc);
                FillRect(w as isize, &rc, brush);
                1
            } else {
                DefWindowProcW(hwnd, msg, w, l)
            }
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            // ラベル類の背景はすべて窓の地と同じ色・ブラシで
            // 答え、コントロール種別ごとの色帯が出ないように
            // する (TC の設定ウィンドウと同じ。リストボックス
            // 用の CTLCOLORLISTBOX は、ピッカーが一覧を持つ
            // ための同方式の拡張)
            let (bg, text) = *THEME_COLORS.lock().unwrap();
            SetTextColor(w as isize, text);
            SetBkColor(w as isize, bg);
            *THEME_BRUSH.lock().unwrap()
        }
        WM_SETTINGCHANGE => {
            // OS のテーマ変更に再起動なしで追随する
            if l != 0 {
                let mut s = Vec::new();
                let mut p = l as *const u16;
                while *p != 0 && s.len() < 64 {
                    s.push(*p);
                    p = p.add(1);
                }
                if String::from_utf16_lossy(&s) == "ImmersiveColorSet" {
                    picker_apply_theme(hwnd);
                    return 0;
                }
            }
            DefWindowProcW(hwnd, msg, w, l)
        }
        WM_SIZE if w == SIZE_MINIMIZED => {
            // 最小化されたら平文トークンの表示を消す
            clear_pub_token_edit(hwnd);
            DefWindowProcW(hwnd, msg, w, l)
        }
        WM_SHOWWINDOW if w == 0 => {
            // 窓が隠れたら平文トークンの表示を消す
            clear_pub_token_edit(hwnd);
            DefWindowProcW(hwnd, msg, w, l)
        }
        WM_APP_PAIRING => {
            show_pair_dialog(hwnd);
            0
        }
        WM_APP_TRAY => {
            // トレイアイコンからのコールバック。lparam の下位
            // ワードがマウスメッセージ (単独モードのときだけ
            // アイコンが登録されている)
            let mouse = (l & 0xFFFF) as u32;
            match mouse {
                // WM_LBUTTONUP / WM_LBUTTONDBLCLK: ピッカーを前面へ
                0x0202 | 0x0203 => {
                    win32::bring_to_front(hwnd);
                }
                // WM_RBUTTONUP / WM_CONTEXTMENU: メニューを出す
                0x0205 | 0x007B => {
                    show_tray_menu(hwnd);
                }
                _ => {}
            }
            0
        }
        WM_APP_UPDATE_CONFIRM => {
            // 更新ワーカーからの確認依頼。ダイアログは窓の
            // スレッドであるここで出す (ワーカーから直接出すと
            // 他スレッド所有の窓をオーナーにする問題がある)。
            // 結果はチャネルでワーカーへ返す
            if let Some(pending) = UPDATE_CONFIRM.lock().unwrap().take() {
                let yes = win32::confirm_box(hwnd, &pending.text, "TouchCursorMCP");
                let _ = pending.reply.send(yes);
            }
            0
        }
        WM_APP_UPDATE => {
            // 更新ワーカーからの通知。途中経過は状態テキストへ
            // 出し、結果はダイアログで出す (TC の結果表示に
            // 寄せる)。完了時はボタンを戻し、状態テキストは
            // 途中経過用なので空へ戻す。2 (Standalone の適用)
            // ではダイアログを閉じた後に後継を起動して自分は
            // 終わる
            let text = UPDATE_STATUS_TEXT
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_default();
            if w == 0 {
                SetWindowTextW(GetDlgItem(hwnd, ID_SET_UPDATE_STATUS), wide(&text).as_ptr());
            } else {
                SetWindowTextW(GetDlgItem(hwnd, ID_SET_UPDATE_STATUS), wide("").as_ptr());
                *UPDATE_BUSY.lock().unwrap() = false;
                EnableWindow(GetDlgItem(hwnd, ID_SET_UPDATE), 1);
                if w == 3 {
                    win32::error_box(hwnd, &text, "TouchCursorMCP");
                } else {
                    win32::info_box(hwnd, &text, "TouchCursorMCP");
                }
            }
            if w == 2 {
                // 二重起動制限に引っかからないよう、先に
                // ミューテックスを手放してから後継を起動する
                // (TC の更新適用と同じ手順)。終了は
                // DestroyWindow 経由 (WM_DESTROY の後片付け
                // を通すため)
                win32::release_single_instance();
                if let Ok(exe) = std::env::current_exe() {
                    let _ = std::process::Command::new(exe).spawn();
                }
                DestroyWindow(hwnd);
            }
            0
        }
        WM_APP_REGION => {
            // 矩形選択が終わった: 選択中ラベルの表示を最新にする
            let label = match *shared().shared_region.lock().unwrap() {
                Some(r) => format!("範囲: ({}, {}) {}x{}", r.left, r.top, r.width(), r.height()),
                None => "範囲: 未選択".to_string(),
            };
            SetWindowTextW(GetDlgItem(hwnd, ID_REGION_LABEL), wide(&label).as_ptr());
            0
        }
        WM_TIMER => {
            if w == 2 {
                // 赤枠オーバーレイとプレビュー枠の追随 (250ms 間隔)
                update_frame();
                update_preview();
            } else {
                refresh_pair_button(hwnd);
                // ペアリング承認で鍵が増えたら一覧へ反映する
                // (数が変わったときだけ作り直すので選択は飛ばない)
                if shared().keys.lock().unwrap().len() != *KEY_LIST_COUNT.lock().unwrap() {
                    refresh_key_list(hwnd);
                }
                // UIA の取得状態 (RPC / 手動) が変わっていたら
                // 「UIA」タブの表へ反映する
                sync_uia_view(hwnd);
                // 通知を取りこぼしても、保留中の要求があればダイアログを出す
                let pending = {
                    let s = shared();
                    let g = s.pairing.lock().unwrap();
                    g.as_ref().map(|p| p.status == PairStatus::Pending).unwrap_or(false)
                };
                if pending {
                    show_pair_dialog(hwnd);
                }
                // サーバエラー (ポート使用中) が記録されていたら
                // 一度だけ状態行へ出す (ログには run_server が
                // 既に出している)。黙って待ち受けなしで動いて
                // いる状態にしないための表示
                if !*SERVER_ERR_SHOWN.lock().unwrap() {
                    let err = shared().server_error.lock().unwrap().clone();
                    if let Some(msg) = err {
                        *SERVER_ERR_SHOWN.lock().unwrap() = true;
                        set_status(hwnd, &msg);
                    }
                }
                // トレイの状態表示 (待機/共有中/エラー) を追随
                // させる (単独モードで登録されているときだけ)
                tray_sync(hwnd);
                // 発行トークンの平文表示は 60 秒で自動的に消す
                let shown_at = *PUB_TOKEN_SHOWN_AT.lock().unwrap();
                if let Some(t) = shown_at {
                    if t.elapsed() >= std::time::Duration::from_secs(60) {
                        clear_pub_token_edit(hwnd);
                    }
                }
            }
            0
        }
        0x0006 => {
            // WM_ACTIVATE: 他のアプリを開いて戻ってきたときに一覧を最新にする
            let active = (w & 0xFFFF) != 0;
            let not_sharing = !shared().sharing.load(std::sync::atomic::Ordering::Relaxed);
            let window_mode = SendMessageW(GetDlgItem(hwnd, ID_RADIO_WINDOW), BM_GETCHECK as u32, 0, 0) == 1;
            let monitor_mode = SendMessageW(GetDlgItem(hwnd, ID_RADIO_MONITOR), BM_GETCHECK as u32, 0, 0) == 1;
            if active && not_sharing && window_mode {
                refresh_window_list(hwnd);
            }
            if active && not_sharing && monitor_mode {
                refresh_monitor_list(hwnd);
            }
            if active {
                refresh_key_list(hwnd);
            }
            0
        }
        WM_NOTIFY => {
            // タブの選択変更: 表示するグループを切り替える
            let hdr = &*(l as *const NmHdr);
            if hdr.id == ID_TAB as usize && hdr.code == TCN_SELCHANGE {
                apply_tab(hwnd);
            }
            0
        }
        WM_DRAWITEM => {
            // 枠色スウォッチ (オーナードロー) の描画
            let dis = &*(l as *const DrawItemStruct);
            let idx = dis.ctl_id as i32 - ID_SWATCH_BASE;
            if idx >= 0 {
                if let Some(&color) = FRAME_PRESETS.get(idx as usize) {
                    draw_swatch(dis, color);
                }
            }
            1
        }
        WM_COMMAND => {
            let id = (w & 0xFFFF) as i32;
            let code = ((w >> 16) & 0xFFFF) as i32;
            match id {
                ID_RADIO_WINDOW | ID_RADIO_SCREEN | ID_RADIO_REGION | ID_RADIO_MONITOR => {
                    on_scope_mode_changed(hwnd);
                }
                ID_REGION_SELECT => {
                    begin_region_select();
                }
                ID_START => {
                    let s = shared();
                    let window_mode = SendMessageW(GetDlgItem(hwnd, ID_RADIO_WINDOW), BM_GETCHECK as u32, 0, 0) == 1;
                    let region_mode = SendMessageW(GetDlgItem(hwnd, ID_RADIO_REGION), BM_GETCHECK as u32, 0, 0) == 1;
                    let monitor_mode = SendMessageW(GetDlgItem(hwnd, ID_RADIO_MONITOR), BM_GETCHECK as u32, 0, 0) == 1;
                    if window_mode {
                        let sel = SendMessageW(GetDlgItem(hwnd, ID_LIST), LB_GETCURSEL as u32, 0, 0);
                        let picked = if sel >= 0 {
                            s.picker_windows.lock().unwrap().get(sel as usize).copied()
                        } else {
                            None
                        };
                        match picked {
                            Some(h) => {
                                *s.shared_hwnd.lock().unwrap() = Some(h);
                                *s.scope.lock().unwrap() = "window".to_string();
                            }
                            None => {
                                set_status(hwnd, "共有する窓を選んでください");
                                return 0;
                            }
                        }
                    } else if region_mode {
                        if s.shared_region.lock().unwrap().is_none() {
                            set_status(hwnd, "まず「範囲を選ぶ」で範囲を指定してください");
                            return 0;
                        }
                        *s.scope.lock().unwrap() = "region".to_string();
                        *s.shared_hwnd.lock().unwrap() = None;
                    } else if monitor_mode {
                        let sel = SendMessageW(GetDlgItem(hwnd, ID_MONITOR_LIST), LB_GETCURSEL as u32, 0, 0);
                        let picked = if sel >= 0 {
                            s.picker_monitors.lock().unwrap().get(sel as usize).copied()
                        } else {
                            None
                        };
                        match picked {
                            Some((idx, rect)) => {
                                // モニタ矩形は開始時点で固定する
                                // (開始後の構成変更には追随しない)
                                *s.shared_monitor.lock().unwrap() = Some(rect);
                                *s.shared_monitor_index.lock().unwrap() = idx;
                                *s.scope.lock().unwrap() = "monitor".to_string();
                                *s.shared_hwnd.lock().unwrap() = None;
                            }
                            None => {
                                set_status(hwnd, "共有するモニタを選んでください");
                                return 0;
                            }
                        }
                    } else {
                        *s.scope.lock().unwrap() = "screen".to_string();
                        *s.shared_hwnd.lock().unwrap() = None;
                    }
                    s.sharing.store(true, std::sync::atomic::Ordering::SeqCst);
                    set_sharing_ui(hwnd, true);
                    let label = if window_mode {
                        "共有中： ウィンドウのみ".to_string()
                    } else if region_mode {
                        "共有中： 範囲選択".to_string()
                    } else if monitor_mode {
                        format!("共有中： モニタ {}", *s.shared_monitor_index.lock().unwrap())
                    } else {
                        "共有中： 画面全体".to_string()
                    };
                    set_status(hwnd, &label);
                    if window_mode {
                        let title = s
                            .shared_hwnd
                            .lock()
                            .unwrap()
                            .and_then(win32::window_title)
                            .unwrap_or_default();
                        log_line(&format!("sharing started: window \"{}\"", title));
                    } else if region_mode {
                        let r = s.shared_region.lock().unwrap().unwrap();
                        log_line(&format!("sharing started: region ({}, {}) {}x{}", r.left, r.top, r.width(), r.height()));
                    } else if monitor_mode {
                        let r = s.shared_monitor.lock().unwrap().unwrap();
                        let idx = *s.shared_monitor_index.lock().unwrap();
                        log_line(&format!(
                            "sharing started: monitor {} ({}, {}) {}x{}",
                            idx,
                            r.left,
                            r.top,
                            r.width(),
                            r.height()
                        ));
                    } else {
                        log_line("sharing started: screen");
                    }
                    // 開始できた範囲を ini に記憶する (次回の
                    // ピッカーの初期選択と、自動開始の対象)。
                    // 窓モードは hwnd ではなくタイトルで残す
                    // (hwnd は再起動をまたぐと意味を持たない)
                    let saved = if window_mode {
                        scope::SavedScope {
                            kind: "window".to_string(),
                            window_title: s
                                .shared_hwnd
                                .lock()
                                .unwrap()
                                .and_then(win32::window_title)
                                .unwrap_or_default(),
                            rect: None,
                            monitor_index: 0,
                        }
                    } else if region_mode {
                        let r = s.shared_region.lock().unwrap().unwrap();
                        scope::SavedScope {
                            kind: "region".to_string(),
                            window_title: String::new(),
                            rect: Some((r.left, r.top, r.right, r.bottom)),
                            monitor_index: 0,
                        }
                    } else if monitor_mode {
                        let r = s.shared_monitor.lock().unwrap().unwrap();
                        scope::SavedScope {
                            kind: "monitor".to_string(),
                            window_title: String::new(),
                            rect: Some((r.left, r.top, r.right, r.bottom)),
                            monitor_index: *s.shared_monitor_index.lock().unwrap(),
                        }
                    } else {
                        scope::SavedScope {
                            kind: "screen".to_string(),
                            window_title: String::new(),
                            rect: None,
                            monitor_index: 0,
                        }
                    };
                    *s.last_scope.lock().unwrap() = Some(saved.clone());
                    persist_scope_settings(
                        Some(&saved),
                        *s.auto_start_scope.lock().unwrap(),
                    );
                    update_frame();
                }
                ID_STOP => {
                    stop_sharing(hwnd);
                }
                ID_SET_UPDATE => {
                    // 「アップデートを確認」: 実処理はワーカースレッドで
                    // 行い、結果は WM_APP_UPDATE で受け取る
                    let mut busy = UPDATE_BUSY.lock().unwrap();
                    if !*busy {
                        *busy = true;
                        drop(busy);
                        EnableWindow(GetDlgItem(hwnd, ID_SET_UPDATE), 0);
                        SetWindowTextW(GetDlgItem(hwnd, ID_SET_UPDATE_STATUS), wide("確認中…").as_ptr());
                        std::thread::spawn(move || run_update_check(hwnd));
                    }
                }
                ID_SET_AUTOSTART => {
                    // 自動起動 (HKCU Run) の切り替え。レジストリ
                    // の状態そのものが設定なので ini には書かない。
                    // 失敗したらチェックを実態へ戻す
                    let on = SendMessageW(GetDlgItem(hwnd, ID_SET_AUTOSTART), BM_GETCHECK as u32, 0, 0) == 1;
                    match set_autostart(on) {
                        Ok(()) => {
                            log_line(&format!(
                                "autostart at logon: {}",
                                if on { "enabled" } else { "disabled" }
                            ));
                        }
                        Err(e) => {
                            log_line(&format!("autostart change failed: {}", e));
                            let actual = autostart_enabled();
                            SendMessageW(GetDlgItem(hwnd, ID_SET_AUTOSTART), BM_SETCHECK as u32, if actual { 1 } else { 0 }, 0);
                            set_status(hwnd, "自動起動の変更に失敗しました");
                        }
                    }
                }
                ID_AUTO_START => {
                    // 「起動時に前回の範囲で共有する」の切り替え。
                    // 状態はその場で ini に保存する (次回起動時に
                    // try_auto_start が読む)。共有中でも切り替え
                    // られる (効くのは次回起動時)
                    let s = shared();
                    let on = SendMessageW(GetDlgItem(hwnd, ID_AUTO_START), BM_GETCHECK as u32, 0, 0) == 1;
                    *s.auto_start_scope.lock().unwrap() = on;
                    let saved = s.last_scope.lock().unwrap().clone();
                    persist_scope_settings(saved.as_ref(), on);
                    log_line(&format!(
                        "auto-start with previous scope: {}",
                        if on { "enabled" } else { "disabled" }
                    ));
                }
                ID_UIA_ENABLE => {
                    // UIA の読み取り (ui_list / ui_detail) の
                    // 切り替え。状態はその場で ini に保存し、
                    // ツールの門番へ即反映される (共有中でも
                    // 切り替えられる)
                    let s = shared();
                    let on = SendMessageW(GetDlgItem(hwnd, ID_UIA_ENABLE), BM_GETCHECK as u32, 0, 0) == 1;
                    *s.uia_enabled.lock().unwrap() = on;
                    persist_bool_flag("uia_enabled", on);
                    log_line(&format!(
                        "UI Automation (read): {}",
                        if on { "enabled" } else { "disabled" }
                    ));
                    // 操作と最小化は読み取りの下位: 読み取りを
                    // 切ったら両方とも外して無効化する。読み取り
                    // を入れ直しても自動では戻らない (チェック
                    // し直すのが明示の許可になる)
                    let invoke_h = GetDlgItem(hwnd, ID_UIA_INVOKE);
                    if !on && *s.uia_invoke_enabled.lock().unwrap() {
                        SendMessageW(invoke_h, BM_SETCHECK as u32, 0, 0);
                        *s.uia_invoke_enabled.lock().unwrap() = false;
                        persist_bool_flag("uia_invoke_enabled", false);
                        log_line("UI Automation (operate): disabled");
                    }
                    EnableWindow(invoke_h, if on { 1 } else { 0 });
                    let minimized_h = GetDlgItem(hwnd, ID_UIA_MINIMIZED);
                    if !on && *s.uia_include_minimized.lock().unwrap() {
                        SendMessageW(minimized_h, BM_SETCHECK as u32, 0, 0);
                        *s.uia_include_minimized.lock().unwrap() = false;
                        persist_bool_flag("uia_include_minimized", false);
                        log_line("UI Automation (include minimized): disabled");
                    }
                    EnableWindow(minimized_h, if on { 1 } else { 0 });
                }
                ID_UIA_INVOKE => {
                    // UIA の操作 (ui_invoke) の切り替え。その場で
                    // ini に保存し門番へ即反映される。読み取りが
                    // オフの間はこのチェック自体が無効化されて
                    // いるので、ここに来るのは読み取りがオンの
                    // ときだけ
                    let s = shared();
                    let on = SendMessageW(GetDlgItem(hwnd, ID_UIA_INVOKE), BM_GETCHECK as u32, 0, 0) == 1;
                    *s.uia_invoke_enabled.lock().unwrap() = on;
                    persist_bool_flag("uia_invoke_enabled", on);
                    log_line(&format!(
                        "UI Automation (operate): {}",
                        if on { "enabled" } else { "disabled" }
                    ));
                }
                ID_UIA_MINIMIZED => {
                    // 最小化中の窓を前面に移動可能にするかの切り替え。
                    // 操作と同じく読み取りの下位で、その場で
                    // ini に保存し門番へ即反映される
                    let s = shared();
                    let on = SendMessageW(GetDlgItem(hwnd, ID_UIA_MINIMIZED), BM_GETCHECK as u32, 0, 0) == 1;
                    *s.uia_include_minimized.lock().unwrap() = on;
                    persist_bool_flag("uia_include_minimized", on);
                    log_line(&format!(
                        "UI Automation (include minimized): {}",
                        if on { "enabled" } else { "disabled" }
                    ));
                }
                ID_CONSOLE => {
                    // コンソール窓 (アクションログの表示先) の
                    // 表示切り替え。窓を隠す/出すだけで、コン
                    // ソール自体は切り離さない (ログは裏で流れ
                    // 続ける)。状態はその場で ini に保存し、
                    // 次回起動時は main が最初から適用する
                    let s = shared();
                    let on = SendMessageW(GetDlgItem(hwnd, ID_CONSOLE), BM_GETCHECK as u32, 0, 0) == 1;
                    *s.show_console.lock().unwrap() = on;
                    persist_bool_flag("show_console", on);
                    win32::set_console_visible(on);
                    log_line(&format!(
                        "console window: {}",
                        if on { "shown" } else { "hidden" }
                    ));
                }
                ID_UIA_FETCH_LIST => {
                    // 「UIA」タブの手動取得 (窓一覧)。制約は
                    // RPC の ui_list と完全に同じ
                    start_manual_uia_fetch(hwnd, None);
                }
                ID_UIA_FETCH_DETAIL => {
                    // 「UIA」タブの手動取得 (要素ツリー)。表が
                    // 窓一覧を表示しているときだけ意味がある
                    // (ボタンの有効化も sync_uia_view がその
                    // 条件で制御している)。選択行の hwnd は
                    // スナップショットから引き直す
                    let sel = SendMessageW(GetDlgItem(hwnd, ID_UIA_TABLE), LVM_GETNEXTITEM as u32, usize::MAX, LVNI_SELECTED);
                    let target = if sel >= 0 {
                        let s = shared();
                        let v = s.uia_view.lock().unwrap();
                        match &v.snapshot {
                            Some(snap) if snap.kind == uia::AcquireKind::WindowList => {
                                snap.list_rows.get(sel as usize).map(|r| r.hwnd)
                            }
                            _ => None,
                        }
                    } else {
                        None
                    };
                    if let Some(h) = target {
                        start_manual_uia_fetch(hwnd, Some(h));
                    }
                }
                ID_PAIR => {
                    // 追加のクライアント向けに 120 秒だけ受付を開く
                    let s = shared();
                    *s.pairing_armed_until.lock().unwrap() =
                        Some(std::time::Instant::now() + std::time::Duration::from_secs(120));
                    refresh_pair_button(hwnd);
                }
                ID_KEY_DELETE => {
                    delete_selected_key(hwnd);
                }
                ID_PUB_ENABLE => {
                    // 公開ポートの有効/無効。ini に保存し、反映は
                    // 再起動後 (待ち受けは起動時に決まるため)
                    let (on, port) = public_settings_from_ui(hwnd);
                    persist_public_settings(on, port);
                    log_line(&format!(
                        "public port (Funnel): {} (port {}, applies at restart)",
                        if on { "enabled" } else { "disabled" },
                        port
                    ));
                }
                ID_PUB_PORT_EDIT if code == EN_KILLFOCUS => {
                    // ポート欄は確定時 (フォーカスを失ったとき)
                    // だけ ini へ保存する。打鍵ごとの保存だと
                    // 打ち直しの途中で 1 文字ごとに書き換わり、
                    // 空文字の瞬間に既定値で上書きされてしまう。
                    // 無効な入力のまま離れたら保存しない
                    if let Some(port) = public_port_edit_value(hwnd) {
                        let (on, _) = public_settings_from_ui(hwnd);
                        persist_public_settings(on, port);
                    }
                }
                ID_PUB_TOKEN_NEW => {
                    // ゲートトークンの発行 (再発行で旧トークンは
                    // 失効する)。トークンそのものはこの窓の欄に
                    // 一度出すだけで、保存はハッシュのみ。即反映
                    match netprofile::generate_gate_token() {
                        Some(token) => {
                            let hash = netprofile::hash_gate_token(&token);
                            *shared().gate_token_hash.lock().unwrap() = hash.clone();
                            persist_gate_token_hash(&hash);
                            SetWindowTextW(
                                GetDlgItem(hwnd, ID_PUB_TOKEN_EDIT),
                                wide(&token).as_ptr(),
                            );
                            // 平文表示の自動クリア (60 秒) の起点
                            *PUB_TOKEN_SHOWN_AT.lock().unwrap() =
                                Some(std::time::Instant::now());
                            refresh_gate_ui(hwnd);
                            log_line("gate token issued");
                        }
                        None => {
                            set_status(hwnd, "トークンの発行に失敗しました");
                        }
                    }
                }
                ID_PUB_TOKEN_REVOKE => {
                    // ゲートトークンの無効化。以後の公開口への
                    // 接続は (再発行まで) 全部落ちる。即反映
                    *shared().gate_token_hash.lock().unwrap() = String::new();
                    persist_gate_token_hash("");
                    clear_pub_token_edit(hwnd);
                    refresh_gate_ui(hwnd);
                    log_line("gate token revoked");
                }
                ID_PUB_TOKEN_COPY => {
                    // 表示中のトークンをクリップボードへ
                    let edit = GetDlgItem(hwnd, ID_PUB_TOKEN_EDIT);
                    let mut buf = [0u16; 64];
                    let n = GetWindowTextW(edit, buf.as_mut_ptr(), buf.len() as i32);
                    if n > 0 {
                        let text = String::from_utf16_lossy(&buf[..n as usize]);
                        if set_clipboard_text(hwnd, &text) {
                            set_status(hwnd, "トークンをコピーしました");
                        } else {
                            set_status(hwnd, "コピーに失敗しました");
                        }
                    }
                }
                ID_FRAME_CUSTOM => {
                    pick_custom_frame_color(hwnd);
                }
                ID_WIDTH_EDIT if code == EN_CHANGE => {
                    // 太さの数値が変わった (スピンの操作でも
                    // バディ経由でここに来る)。範囲内の整数に
                    // なったときだけ確定させる
                    let edit = GetDlgItem(hwnd, ID_WIDTH_EDIT);
                    let mut buf = [0u16; 16];
                    let n = GetWindowTextW(edit, buf.as_mut_ptr(), buf.len() as i32);
                    if n > 0 {
                        let text = String::from_utf16_lossy(&buf[..n as usize]);
                        if let Some(v) = frame::parse_frame_width(&text) {
                            if *shared().frame_width.lock().unwrap() != v {
                                *shared().frame_width.lock().unwrap() = v;
                                // スピン側の位置も同期させる
                                SendMessageW(GetDlgItem(hwnd, ID_WIDTH_SPIN), UDM_SETPOS32, 0, v as isize);
                                apply_frame_settings(hwnd);
                            }
                        }
                    }
                }
                _ if (ID_SWATCH_BASE..ID_SWATCH_BASE + FRAME_PRESETS.len() as i32).contains(&id) => {
                    // 枠色プリセットのスウォッチ
                    let color = FRAME_PRESETS[(id - ID_SWATCH_BASE) as usize];
                    if *shared().frame_color.lock().unwrap() != color {
                        *shared().frame_color.lock().unwrap() = color;
                        apply_frame_settings(hwnd);
                    }
                }
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            shared().sharing.store(false, std::sync::atomic::Ordering::SeqCst);
            // 確認待ちの更新ワーカーがいたら、保留分を取り出して
            // 落とす (送信側が消え、ワーカーはキャンセル扱いで
            // 目覚める。窓が無くなるのでダイアログは出せない)
            let _ = UPDATE_CONFIRM.lock().unwrap().take();
            // 単独モードではトレイアイコンも消す (お供モード
            // では登録されていないので何も起きない)
            tray_remove(hwnd);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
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
            wnd_proc: wnd_proc as usize,
            cls_extra: 0,
            wnd_extra: 0,
            instance: GetModuleHandleW(std::ptr::null()),
            icon: 0,
            cursor: 0,
            background: 0, // クラスブラシは持たない (地は WM_ERASEBKGND でテーマ色を塗る)
            menu_name: std::ptr::null(),
            class_name: class_name.as_ptr(),
        };
        RegisterClassW(&cls);
        let dlg_class_name = wide("TouchCursorMCPairDlg");
        let dlg_cls = WndClassW {
            style: 0,
            wnd_proc: pair_dialog_proc as usize,
            cls_extra: 0,
            wnd_extra: 0,
            instance: GetModuleHandleW(std::ptr::null()),
            icon: 0,
            cursor: 0,
            background: 16,
            menu_name: std::ptr::null(),
            class_name: dlg_class_name.as_ptr(),
        };
        RegisterClassW(&dlg_cls);
        let region_class_name = wide("TouchCursorMCPRegion");
        let region_cls = WndClassW {
            style: 0,
            wnd_proc: region_proc as *const () as usize,
            cls_extra: 0,
            wnd_extra: 0,
            instance: GetModuleHandleW(std::ptr::null()),
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: std::ptr::null(),
            class_name: region_class_name.as_ptr(),
        };
        RegisterClassW(&region_cls);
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
            eprintln!("[TouchCursorMCP] failed to create picker window");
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
        // 上部のタブで「共有」「ペアリング・鍵」「UIA」「ログ」
        // 「設定」を切り替える (鍵まわりを同じ窓に積んだら縦に
        // 収まらなくなったため)。
        // コントロールは全部この窓の子で、タブ切替時は apply_tab が
        // グループごとに表示/非表示する。
        // タブは TC の設定ウィンドウと同じくツマミの帯だけを
        // 本物のタブコントロールにし、中身は窓の地の上に直接
        // 置く (タブのページ色とラベル色がずれて帯になるのを
        // 避け、背景を窓の単一色で統一するため)。以前はページ
        // 全面ぶんの高さ (420) があり、その下辺の枠線が枠設定
        // の行 (y 418〜442) を横切って表示が崩れていた
        InitCommonControlsEx(&InitCommonControlsExT {
            size: std::mem::size_of::<InitCommonControlsExT>() as u32,
            icc: 0x00000001 | 0x00000008 | 0x00000010, // ICC_LISTVIEW_CLASSES | ICC_TAB_CLASSES | ICC_UPDOWN_CLASS
        });
        let tab = child(hwnd, "SysTabControl32", "", 0, 8, 8, 384, 34, ID_TAB);
        for (i, label) in ["共有", "ペアリング・鍵", "UIA", "ログ", "設定"].iter().enumerate() {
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
        child(hwnd, "STATIC", "共有する範囲", 0, 16, 44, 200, 20, ID_SCOPE_LABEL);
        let r_screen = child(hwnd, "BUTTON", "画面全体", 0x00000009 | 0x00020000, 16, 68, 76, 22, ID_RADIO_SCREEN);
        let _r_window = child(hwnd, "BUTTON", "ウィンドウのみ", 0x00000009, 96, 68, 104, 22, ID_RADIO_WINDOW);
        let _r_region = child(hwnd, "BUTTON", "範囲選択", 0x00000009, 204, 68, 96, 22, ID_RADIO_REGION);
        let _r_monitor = child(hwnd, "BUTTON", "モニタ", 0x00000009, 304, 68, 80, 22, ID_RADIO_MONITOR);
        let list = child(hwnd, "LISTBOX", "", 0x0001 | 0x00800000 | 0x00200000, 16, 98, 368, 150, ID_LIST);
        // モニタリストは窓リストと同じ場所に重ね、モードで出し分ける
        let mlist = child(hwnd, "LISTBOX", "", 0x0001 | 0x00800000 | 0x00200000, 16, 98, 368, 150, ID_MONITOR_LIST);
        let region_btn = child(hwnd, "BUTTON", "範囲を選ぶ", 0, 16, 258, 130, 28, ID_REGION_SELECT);
        child(hwnd, "STATIC", "範囲: 未選択", 0, 158, 262, 226, 20, ID_REGION_LABEL);
        child(hwnd, "BUTTON", "共有を開始", 0, 16, 296, 130, 30, ID_START);
        let stop = child(hwnd, "BUTTON", "共有を止める", 0, 158, 296, 130, 30, ID_STOP);
        // 前回範囲での自動開始 (既定オフ)。オフの間は起動して
        // も共有は自動で始まらず、従来どおり開始ボタンから。
        // 枠設定と同じく共有中でも切り替えられ、変更はその場
        // で ini に保存される (効くのは次回起動時)
        child(hwnd, "BUTTON", "起動時に前回の範囲で共有する", 0x00000003, 16, 330, 250, 22, ID_AUTO_START); // BS_AUTOCHECKBOX
        // --- 枠 (プレビュー/共有中) の色と太さ。両枠で共通の
        // 設定で、変更はプレビューへ即反映され ini にも残る。
        // 共有中でも変えられるよう、set_sharing_ui の無効化
        // 対象には入れない
        child(hwnd, "STATIC", "枠の色", 0, 16, 450, 44, 20, ID_FRAME_LABEL);
        for i in 0..FRAME_PRESETS.len() {
            // BS_OWNERDRAW: 中身は draw_swatch が描く
            child(hwnd, "BUTTON", "", 0x0000000B, 62 + i as i32 * 24, 446, 20, 20, ID_SWATCH_BASE + i as i32);
        }
        child(hwnd, "BUTTON", "カスタム", 0, 232, 444, 62, 24, ID_FRAME_CUSTOM);
        child(hwnd, "STATIC", "太さ", 0, 300, 450, 26, 20, ID_WIDTH_LABEL);
        let width_edit = child(hwnd, "EDIT", "", 0x00002000 | 0x00800000, 328, 446, 40, 22, ID_WIDTH_EDIT); // ES_NUMBER | WS_BORDER
        let spin = child(
            hwnd,
            "msctls_updown32",
            "",
            0x0002 | 0x0004 | 0x0020 | 0x0080, // UDS_SETBUDDYINT | ALIGNRIGHT | ARROWKEYS | NOTHOUSANDS
            328,
            446,
            16,
            22,
            ID_WIDTH_SPIN,
        );
        let cur_width = *shared.frame_width.lock().unwrap();
        SendMessageW(spin, UDM_SETBUDDY, width_edit as usize, 0);
        SendMessageW(spin, UDM_SETRANGE32, frame::MIN_FRAME_WIDTH as usize, frame::MAX_FRAME_WIDTH as isize);
        SendMessageW(spin, UDM_SETPOS32, 0, cur_width as isize);
        SetWindowTextW(width_edit, wide(&cur_width.to_string()).as_ptr());
        // --- 「ペアリング・鍵」タブ ---
        child(hwnd, "BUTTON", "ペアリングを受け付ける", 0, 16, 44, 230, 28, ID_PAIR);
        // 登録鍵の管理 (失効): 一覧はフィンガープリント表示で、
        // 選んだ鍵をその場で削除できる
        child(hwnd, "STATIC", "登録済み鍵", 0, 16, 84, 200, 20, ID_KEY_LABEL);
        child(hwnd, "LISTBOX", "", 0x0001 | 0x00800000 | 0x00200000, 16, 108, 368, 120, ID_KEY_LIST);
        child(hwnd, "BUTTON", "選択した鍵を削除", 0, 16, 236, 180, 26, ID_KEY_DELETE);
        // 公開ポート (Tailscale Funnel の転送先) の節。有効化と
        // ポートとゲートトークンの管理だけを置き、Funnel 自体の
        // 設定は Tailscale 側の仕事として切り分ける。変更は ini
        // に保存され、待ち受けへの反映は再起動後 (bind / port と
        // 同じ扱い)。ゲートトークンの発行/無効化だけは即反映
        child(hwnd, "STATIC", "公開ポート（Tailscale Funnel 用）", 0, 16, 280, 300, 20, ID_PUB_HEADING);
        child(hwnd, "BUTTON", "公開ポートを有効にする", 0x00000003, 32, 304, 300, 22, ID_PUB_ENABLE); // BS_AUTOCHECKBOX
        child(hwnd, "STATIC", "ポート:", 0, 32, 334, 50, 20, ID_PUB_PORT_LABEL);
        child(hwnd, "EDIT", "", 0x00002000 | 0x00800000, 88, 332, 64, 22, ID_PUB_PORT_EDIT); // ES_NUMBER | WS_BORDER
        child(hwnd, "STATIC", "ゲートトークン: 未発行", 0, 16, 362, 368, 20, ID_PUB_TOKEN_LABEL);
        child(hwnd, "BUTTON", "トークンを発行", 0, 16, 388, 150, 26, ID_PUB_TOKEN_NEW);
        child(hwnd, "BUTTON", "トークンを無効化", 0, 174, 388, 150, 26, ID_PUB_TOKEN_REVOKE);
        // 発行したトークンはこの欄に一度だけ出す (ini には
        // ハッシュしか残らない)。ES_READONLY | WS_BORDER
        child(hwnd, "EDIT", "", 0x00000800 | 0x00800000, 16, 422, 272, 22, ID_PUB_TOKEN_EDIT);
        child(hwnd, "BUTTON", "コピー", 0, 296, 421, 88, 24, ID_PUB_TOKEN_COPY);
        child(hwnd, "STATIC", "発行したトークンは上の欄に表示されます（60 秒で自動的に消えます。再表示はできません）。公開ポートの変更は再起動後に反映されます", 0, 16, 450, 368, 32, ID_PUB_NOTE);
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
        child(hwnd, "BUTTON", "操作を有効にする", 0x00000003, 32, 106, 352, 22, ID_UIA_INVOKE); // BS_AUTOCHECKBOX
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
        child(hwnd, "BUTTON", "最小化中の窓を前面に移動可能にする", 0x00000003, 32, 130, 352, 22, ID_UIA_MINIMIZED); // BS_AUTOCHECKBOX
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
            let col = LvColumnW {
                mask: LVCF_ALL,
                fmt: 0,
                cx: px(*width),
                text: text.as_mut_ptr(),
                text_max: 0,
                sub_item: i as i32,
                image: 0,
                order: i as i32,
                min_width: 0,
                default_width: 0,
                ideal_width: 0,
            };
            SendMessageW(uia_table, LVM_INSERTCOLUMNW as u32, i, &col as *const LvColumnW as isize);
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
        // 状況テキスト (左) とボタン (右) を同じ行に置く
        // (TC の設定画面の行の並びに合わせる)
        child(hwnd, "STATIC", "", 0, 16, 74, 196, 42, ID_SET_UPDATE_STATUS);
        child(hwnd, "BUTTON", "アップデートを確認", 0, 220, 76, 164, 28, ID_SET_UPDATE);
        child(hwnd, "BUTTON", "Windows の起動時に自動で立ち上げる", 0x00000003, 16, 128, 330, 22, ID_SET_AUTOSTART); // BS_AUTOCHECKBOX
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
        if *shared.uia_invoke_enabled.lock().unwrap() {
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
        refresh_gate_ui(hwnd);
        // 操作と最小化は読み取りの下位: 読み取りがオフで始まる
        // なら、両方ともチェックを外して無効化した状態にする
        // (ini に下位だけオンが残っていても、見た目と実効を
        // 一致させる。共有状態への反映だけで ini は書き換え
        // ない)
        if !*shared.uia_enabled.lock().unwrap() {
            SendMessageW(GetDlgItem(hwnd, ID_UIA_INVOKE), BM_SETCHECK as u32, 0, 0);
            *shared.uia_invoke_enabled.lock().unwrap() = false;
            EnableWindow(GetDlgItem(hwnd, ID_UIA_INVOKE), 0);
            SendMessageW(GetDlgItem(hwnd, ID_UIA_MINIMIZED), BM_SETCHECK as u32, 0, 0);
            *shared.uia_include_minimized.lock().unwrap() = false;
            EnableWindow(GetDlgItem(hwnd, ID_UIA_MINIMIZED), 0);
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
