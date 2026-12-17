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
    take_callouts, CalloutRequest, UserPin, MAX_PINS, LOG_EDIT_HWND, WM_APP_CALLOUT, WM_APP_FLASH, WM_APP_LOG, WM_APP_PIN_CLEAR,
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

// A1: 機能単位のサブモジュールへ分割 (振る舞い変更なし)。
// 共有状態 (static 群) と FFI 宣言はこの mod.rs に置き、
// サブモジュールは super::* で参照する
mod overlay;
mod pairing_ui;
mod scope_ui;
mod shell_ui;
mod tray;
mod update_check;
mod wnd_proc;

use overlay::*;
use pairing_ui::*;
use scope_ui::*;
use shell_ui::*;
use tray::*;
pub use tray::{detect_autostart_actual, run_autostart_schtasks};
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
/// 操作盤の追加ホットキー登録 ID (常時登録)
const HOTKEY_ID_START: i32 = 3;
const HOTKEY_ID_REGION: i32 = 4;
const HOTKEY_ID_CAPTURE: i32 = 5;
const HOTKEY_ID_CLEAR: i32 = 6;
const HOTKEY_ID_OPEN: i32 = 7;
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
/// タブ番号 (並び順の単一ソース。apply_tab / open_picker_tab
/// 呼び出しは必ずこの定数を使う)
pub(super) const TAB_OPERATION: usize = 0;
pub(super) const TAB_SHARE: usize = 1;
pub(super) const TAB_AUTH: usize = 2;
pub(super) const TAB_PUBLIC: usize = 3;
pub(super) const TAB_UIA: usize = 4;
pub(super) const TAB_LOG: usize = 5;
pub(super) const TAB_SETTINGS: usize = 6;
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
/// 「UIA」タブの「最後の取得: …」ラベル
const ID_UIA_LAST_LABEL: i32 = 240;
/// 「UIA」タブの「窓一覧を取得」ボタン
const ID_UIA_FETCH_LIST: i32 = 241;
/// 「UIA」タブの「選択した窓の要素を取得」ボタン
const ID_UIA_FETCH_DETAIL: i32 = 242;
/// 「UIA」タブの取得内容テーブル (ListView)
const ID_UIA_TABLE: i32 = 243;
/// 「UIA」タブの「最小化中の窓の前面化を許可する」チェック
const ID_UIA_MINIMIZED: i32 = 244;
/// 「設定」タブのバージョン/モード表示 (STATIC)
const ID_SET_VERSION: i32 = 250;
/// 「設定」タブの「更新を確認」ボタン
const ID_SET_UPDATE: i32 = 251;
/// 「設定」タブの更新状態表示 (STATIC)
const ID_SET_UPDATE_STATUS: i32 = 252;
/// 「設定」タブの「Windows の起動時に自動で立ち上げる」チェック
const ID_SET_AUTOSTART: i32 = 253;
const ID_SET_AUTOSTART_USER: i32 = 335;
const ID_SET_AUTOSTART_ADMIN: i32 = 336;
const ID_SET_AUTOSTART_NOTE: i32 = 337;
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
/// キルスイッチ表示ラベルと変更ボタン (操作タブ)
const ID_KILL_LABEL: i32 = 257;
const ID_KILL_CHANGE: i32 = 258;
/// ピン留めホットキー表示ラベルと変更ボタン (操作タブ)
const ID_PIN_LABEL: i32 = 295;
const ID_PIN_CHANGE: i32 = 296;
/// 「ピンを追加」ボタン (操作タブ、共有中のみ有効)
const ID_PIN_ADD: i32 = 297;
/// 「操作」タブ: トレイ表示チェックは行名の前に置くので、
/// 列見出しは出さず左端へ「☑ はトレイに表示」の凡例だけ出す
const ID_HK_LEGEND_TRAY: i32 = 329;
const ID_HK_TRAY_STOP: i32 = 311;
const ID_HK_TRAY_PIN: i32 = 312;
const ID_HK_TRAY_OPEN: i32 = 313;
const ID_HK_TRAY_EXIT: i32 = 314;
const ID_HK_ROW_STOP: i32 = 315;
const ID_HK_ROW_PIN: i32 = 316;
const ID_HK_ROW_OPEN: i32 = 317;
const ID_HK_ROW_EXIT: i32 = 318;
/// 共有タブ「色の設定」ボタンと、色の設定ウィンドウの OK/キャンセル
const ID_COLOR_SETTINGS: i32 = 320;
const ID_COLOR_OK: i32 = 321;
const ID_COLOR_CANCEL: i32 = 322;
/// 共有タブ「ピン追加」ボタン (操作タブの ID_PIN_ADD と同機能)
const ID_PIN_ADD_SHARE: i32 = 323;
const ID_COLOR_WIDTH_LABEL: i32 = 324;
const ID_COLOR_WIDTH_EDIT: i32 = 325;
const ID_COLOR_WIDTH_SPIN: i32 = 326;
/// 設定タブ「×で閉じたらトレイに常駐する」チェック
const ID_CLOSE_TO_TRAY: i32 = 327;
/// ホットキー入力待ち中の案内バナー (タブ非依存、入力待ちの
/// 間だけタブ帯の下に重ねて表示する)
const ID_HOTKEY_BANNER: i32 = 328;
/// 設定タブ「設定画面のエージェント操作を許す」チェック (F15)
const ID_ALLOW_SETTINGS_OP: i32 = 330;
/// 認証タブ: 現在状態を囲う枠と、F15 オン中の注意書き (2行目)
const ID_AUTH_STATE_BOX: i32 = 331;
const ID_AUTH_NOTICE: i32 = 332;
/// 公開タブ: 現在状態を囲う枠と、F15 オン中の注意書き (2行目)
const ID_PUB_STATE_BOX: i32 = 333;
const ID_PUB_NOTICE: i32 = 334;
/// F15 オン中に認証・公開タブの状態枠へ出す文言 (持ち主指定)
const SETTINGS_OP_NOTICE: &str = "設定画面のエージェント操作を許す、だが断る。";
/// 操作タブ (操作盤) の節見出しと各行。
/// 行は (名前, 実行, トレイ表示, ホットキー表示, 変更) の組
const ID_HK_SEC_SHARE: i32 = 500;
const ID_HK_SEC_UIA: i32 = 503;
const ID_HK_SEC_LOG: i32 = 504;
const ID_HK_ROW_START: i32 = 510;
const ID_HK_EXEC_START: i32 = 511;
const ID_HK_TRAY_START: i32 = 512;
const ID_START_LABEL: i32 = 513;
const ID_START_CHANGE: i32 = 514;
const ID_HK_EXEC_STOP: i32 = 515;
const ID_HK_ROW_REGION: i32 = 520;
const ID_HK_EXEC_REGION: i32 = 521;
const ID_HK_TRAY_REGION: i32 = 522;
const ID_REGION_HK_LABEL: i32 = 523;
const ID_REGION_CHANGE: i32 = 524;
const ID_HK_ROW_CLEAR: i32 = 530;
const ID_HK_EXEC_CLEAR: i32 = 531;
const ID_HK_TRAY_CLEAR: i32 = 532;
const ID_CLEAR_LABEL: i32 = 533;
const ID_CLEAR_CHANGE: i32 = 534;
const ID_HK_ROW_CAPTURE: i32 = 540;
const ID_HK_EXEC_CAPTURE: i32 = 541;
const ID_HK_TRAY_CAPTURE: i32 = 542;
const ID_CAPTURE_LABEL: i32 = 543;
const ID_CAPTURE_CHANGE: i32 = 544;
const ID_HK_ROW_UIA_READ: i32 = 570;
const ID_HK_EXEC_UIA_READ: i32 = 571;
const ID_HK_TRAY_UIA_READ: i32 = 572;
const ID_HK_ROW_UIA_INVOKE: i32 = 580;
const ID_HK_EXEC_UIA_INVOKE: i32 = 581;
const ID_HK_TRAY_UIA_INVOKE: i32 = 582;
const ID_HK_ROW_UIA_MIN: i32 = 590;
const ID_HK_EXEC_UIA_MIN: i32 = 591;
const ID_HK_TRAY_UIA_MIN: i32 = 592;
const ID_HK_ROW_LOG: i32 = 600;
const ID_HK_EXEC_LOG: i32 = 601;
const ID_HK_TRAY_LOG: i32 = 602;
/// 節配下の行のツリー記号 (┣／┗) ラベル。行名・チェックとは
/// 別コントロールなので専用 ID を持つ (固定行は記号なし = 0)
const ID_HK_MARK_START: i32 = 640;
const ID_HK_MARK_STOP: i32 = 641;
const ID_HK_MARK_REGION: i32 = 642;
const ID_HK_MARK_PIN: i32 = 643;
const ID_HK_MARK_CLEAR: i32 = 644;
const ID_HK_MARK_CAPTURE: i32 = 645;
const ID_HK_MARK_UIA_READ: i32 = 646;
const ID_HK_MARK_UIA_INVOKE: i32 = 647;
const ID_HK_MARK_UIA_MIN: i32 = 648;
const ID_HK_MARK_LOG: i32 = 649;
/// 固定行 (共有の設定を開く／終了) の実行ボタン
const ID_HK_EXEC_OPEN: i32 = 631;
const ID_HK_EXEC_EXIT: i32 = 632;
const ID_OPEN_LABEL: i32 = 633;
const ID_OPEN_CHANGE: i32 = 634;
/// 固定行 (コマンド設定...) の操作盤コントロール
const ID_HK_ROW_SHELL_SETTINGS: i32 = 663;
const ID_HK_EXEC_SHELL_SETTINGS: i32 = 664;
const ID_HK_TRAY_SHELL_SETTINGS: i32 = 665;
/// 操作タブの全コントロール (apply_tab の表示切替用)
const HK_ALL_IDS: &[i32] = &[
    ID_HK_LEGEND_TRAY,
    ID_HK_MARK_START, ID_HK_MARK_STOP, ID_HK_MARK_REGION, ID_HK_MARK_PIN,
    ID_HK_MARK_CLEAR, ID_HK_MARK_CAPTURE, ID_HK_MARK_UIA_READ,
    ID_HK_MARK_UIA_INVOKE, ID_HK_MARK_UIA_MIN, ID_HK_MARK_LOG,
    ID_HK_SEC_SHARE, ID_HK_SEC_UIA, ID_HK_SEC_LOG,
    ID_HK_ROW_START, ID_HK_EXEC_START, ID_HK_TRAY_START, ID_START_LABEL, ID_START_CHANGE,
    ID_HK_ROW_STOP, ID_HK_EXEC_STOP, ID_HK_TRAY_STOP, ID_KILL_LABEL, ID_KILL_CHANGE,
    ID_HK_ROW_REGION, ID_HK_EXEC_REGION, ID_HK_TRAY_REGION, ID_REGION_HK_LABEL, ID_REGION_CHANGE,
    ID_HK_ROW_PIN, ID_PIN_ADD, ID_HK_TRAY_PIN, ID_PIN_LABEL, ID_PIN_CHANGE,
    ID_HK_ROW_CLEAR, ID_HK_EXEC_CLEAR, ID_HK_TRAY_CLEAR, ID_CLEAR_LABEL, ID_CLEAR_CHANGE,
    ID_HK_ROW_CAPTURE, ID_HK_EXEC_CAPTURE, ID_HK_TRAY_CAPTURE, ID_CAPTURE_LABEL, ID_CAPTURE_CHANGE,
    ID_HK_ROW_UIA_READ, ID_HK_EXEC_UIA_READ, ID_HK_TRAY_UIA_READ,
    ID_HK_ROW_UIA_INVOKE, ID_HK_EXEC_UIA_INVOKE, ID_HK_TRAY_UIA_INVOKE,
    ID_HK_ROW_UIA_MIN, ID_HK_EXEC_UIA_MIN, ID_HK_TRAY_UIA_MIN,
    ID_HK_ROW_LOG, ID_HK_EXEC_LOG, ID_HK_TRAY_LOG,
    ID_HK_ROW_SHELL_SETTINGS, ID_HK_EXEC_SHELL_SETTINGS, ID_HK_TRAY_SHELL_SETTINGS,
    ID_HK_ROW_OPEN, ID_HK_EXEC_OPEN, ID_HK_TRAY_OPEN, ID_OPEN_LABEL, ID_OPEN_CHANGE,
    ID_HK_ROW_EXIT, ID_HK_EXEC_EXIT, ID_HK_TRAY_EXIT,
];
/// 「認証」タブの公開ポート（標準MCPクライアント用）節
const ID_PUB_HEADING: i32 = 260;
/// 公開ポートを有効にするか
const ID_PUB_ENABLE: i32 = 261;
/// ポート番号のラベル
const ID_PUB_PORT_LABEL: i32 = 262;
/// ポート番号の入力欄
const ID_PUB_PORT_EDIT: i32 = 263;
/// 名前付きトークンの表示欄 (幅 0 で平文を保持し、コピー用)
const ID_NAMED_TOKEN_EDIT: i32 = 294;
/// 名前付きトークンのコピーボタン
const ID_NAMED_TOKEN_COPY: i32 = 291;
/// 手動鍵登録 (C6): 公開鍵貼り付け欄・名前欄・登録ボタン
const ID_KEY_MANUAL_LABEL: i32 = 270;
const ID_KEY_MANUAL_EDIT: i32 = 271;
const ID_KEY_MANUAL_NAME: i32 = 272;
const ID_KEY_MANUAL_ADD: i32 = 273;
/// 公開タブ: 現在状態表示と再起動ボタン
const ID_PUB_STATE: i32 = 274;
const ID_PUB_RESTART: i32 = 275;
const ID_PUB_SHELL_SETTINGS: i32 = 391;
const ID_PUB_SHELL_ENABLED: i32 = 392;
/// トレイメニューの項目 ID (WM_COMMAND ではなく TrackPopupMenu の
/// 戻り値で受けるので、コントロール ID とは別枠でよい)
const ID_TRAY_OPEN: i32 = 401;
const ID_TRAY_STOP: i32 = 402;
const ID_TRAY_EXIT: i32 = 403;
const ID_TRAY_PIN_ADD: i32 = 404;
const ID_TRAY_PIN_CLEAR: i32 = 405;
/// トレイのタブ別サブメニュー項目
const ID_TRAY_START: i32 = 410;
const ID_TRAY_REGION: i32 = 411;
const ID_TRAY_CLEAR: i32 = 412;
const ID_TRAY_CAPTURE: i32 = 413;
const ID_TRAY_UIA_READ: i32 = 416;
const ID_TRAY_UIA_INVOKE: i32 = 417;
const ID_TRAY_UIA_MIN: i32 = 418;
const ID_TRAY_CONSOLE: i32 = 419;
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
/// ホットキーを登録済みかどうか (HOTKEY_ID_* で引く。
/// GUI スレッド専用)。常時登録なので共有状態では外さない
static HOTKEY_REGISTERED: Mutex<std::collections::BTreeSet<i32>> =
    Mutex::new(std::collections::BTreeSet::new());
/// キー入力待ち中のホットキー ID (GUI スレッド専用)
static HOTKEY_CAPTURING: Mutex<Option<i32>> = Mutex::new(None);
/// 操作盤／ホットキー／トレイから範囲選択を始めた印。
/// 確定したらその範囲で共有開始 (共有中は範囲差し替え)
static REGION_THEN_START: Mutex<bool> = Mutex::new(false);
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
/// uxtheme.dll の非公開ダークモード API (Windows 10 1903+ / Windows 11) を
/// 動的ロードして安全に呼ぶ。見つからない環境では何もしない (#30)。
unsafe fn uxtheme_apply_dark_mode(hwnd: Hwnd, dark: bool, set_app_mode: bool) {
    extern "system" {
        fn LoadLibraryW(lp_lib_file_name: *const u16) -> isize;
        fn GetProcAddress(h_module: isize, lp_proc_name: *const u8) -> *const std::ffi::c_void;
    }
    static UXTHEME_MOD: std::sync::OnceLock<isize> = std::sync::OnceLock::new();
    let hmod = *UXTHEME_MOD.get_or_init(|| {
        let name = wide("uxtheme.dll");
        let h = GetModuleHandleW(name.as_ptr());
        if h != 0 { h } else { LoadLibraryW(name.as_ptr()) }
    });
    if hmod == 0 {
        return;
    }
    if set_app_mode {
        // ordinal 135: SetPreferredAppMode(AllowDark = 1, Default = 0)
        let p = GetProcAddress(hmod, 135usize as *const u8);
        if !p.is_null() {
            let f: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(p);
            let _ = f(if dark { 1 } else { 0 });
        }
        // ordinal 136: FlushMenuThemes()
        let p_flush = GetProcAddress(hmod, 136usize as *const u8);
        if !p_flush.is_null() {
            let f: unsafe extern "system" fn() = std::mem::transmute(p_flush);
            f();
        }
    }
    // ordinal 133: AllowDarkModeForWindow(HWND, BOOL)
    let p = GetProcAddress(hmod, 133usize as *const u8);
    if !p.is_null() {
        let f: unsafe extern "system" fn(Hwnd, i32) -> i32 = std::mem::transmute(p);
        let _ = f(hwnd, if dark { 1 } else { 0 });
    }
}

unsafe fn window_class_name(hwnd: Hwnd) -> String {
    extern "system" {
        fn GetClassNameW(hwnd: Hwnd, lp_class_name: *mut u16, n_max_count: i32) -> i32;
    }
    let mut buf = [0u16; 64];
    let n = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    if n <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

unsafe fn picker_apply_theme(hwnd: Hwnd) {
    let dark = system_dark_mode();
    let (bg, text) = theme_colors(dark);
    uxtheme_apply_dark_mode(hwnd, dark, true);
    set_dark_titlebar(hwnd, dark);
    {
        let mut colors = THEME_COLORS.lock().unwrap();
        let mut b = THEME_BRUSH.lock().unwrap();
        if *b == 0 || *colors != (bg, text) {
            let new_brush = CreateSolidBrush(bg);
            if *b != 0 {
                DeleteObject(*b);
            }
            *b = new_brush;
            *colors = (bg, text);
        }
    }
    // バナーは地より一段明るい (ライトでは薄黄) 色で目立たせる
    let (banner_bg, banner_text) = if dark {
        (0x0038_3838, 0x00FF_FFFF)
    } else {
        (0x00CC_F2FF, 0x0000_0000) // #FFF2CC / 黒
    };
    {
        let mut colors = BANNER_COLORS.lock().unwrap();
        let mut b = BANNER_BRUSH.lock().unwrap();
        if *b == 0 || *colors != (banner_bg, banner_text) {
            let banner_brush = CreateSolidBrush(banner_bg);
            if *b != 0 {
                DeleteObject(*b);
            }
            *b = banner_brush;
            *colors = (banner_bg, banner_text);
        }
    }
    let theme_explorer = if dark { wide("DarkMode_Explorer") } else { wide("") };
    let theme_cfd = if dark { wide("DarkMode_CFD") } else { wide("") };
    let theme_items = if dark { wide("DarkMode_ItemsView") } else { wide("") };
    let mut all: Vec<Hwnd> = Vec::new();
    EnumChildWindows(hwnd, theme_collect_child as *const () as usize, &mut all as *mut Vec<Hwnd> as isize);
    for h in all {
        let id = GetDlgCtrlID(h);
        let cls = window_class_name(h);
        // ラジオボタンは DarkMode_Explorer で文字が黒くなるため除外 (#31)
        if dark
            && [
                ID_RADIO_SCREEN,
                ID_RADIO_WINDOW,
                ID_RADIO_REGION,
                ID_RADIO_MONITOR,
                ID_SET_AUTOSTART_USER,
                ID_SET_AUTOSTART_ADMIN,
            ]
            .contains(&id)
        {
            let empty = wide("");
            let _ = SetWindowTheme(hwnd_of(h), PCWSTR(empty.as_ptr()), PCWSTR(empty.as_ptr()));
        } else if cls.eq_ignore_ascii_case("ComboBox") {
            // ComboBox 本体は DarkMode_CFD、ドロップダウン (ComboLBox) は DarkMode_Explorer (#30)
            uxtheme_apply_dark_mode(h, dark, false);
            let _ = SetWindowTheme(hwnd_of(h), PCWSTR(theme_cfd.as_ptr()), PCWSTR::null());
            let mut cbi = windows::Win32::UI::Controls::COMBOBOXINFO {
                cbSize: std::mem::size_of::<windows::Win32::UI::Controls::COMBOBOXINFO>() as u32,
                ..Default::default()
            };
            if windows::Win32::UI::Controls::GetComboBoxInfo(hwnd_of(h), &mut cbi).is_ok() {
                let lb = cbi.hwndList.0 as Hwnd;
                if lb != 0 {
                    uxtheme_apply_dark_mode(lb, dark, false);
                    let _ = SetWindowTheme(hwnd_of(lb), PCWSTR(theme_explorer.as_ptr()), PCWSTR::null());
                }
            }
        } else if cls.eq_ignore_ascii_case("SysListView32") {
            // ListView は WM_CTLCOLOR* を見ないので色とヘッダーテーマを直接送る (#30, #33)
            uxtheme_apply_dark_mode(h, dark, false);
            let _ = SetWindowTheme(hwnd_of(h), PCWSTR(theme_explorer.as_ptr()), PCWSTR::null());
            SendMessageW(h, 0x1001, 0, bg as isize); // LVM_SETBKCOLOR
            SendMessageW(h, 0x1026, 0, bg as isize); // LVM_SETTEXTBKCOLOR
            SendMessageW(h, 0x1024, 0, text as isize); // LVM_SETTEXTCOLOR
            let hdr = SendMessageW(h, 0x101F, 0, 0); // LVM_GETHEADER
            if hdr != 0 {
                uxtheme_apply_dark_mode(hdr, dark, false);
                let _ = SetWindowTheme(hwnd_of(hdr), PCWSTR(theme_items.as_ptr()), PCWSTR::null());
            }
        } else {
            uxtheme_apply_dark_mode(h, dark, false);
            let _ = SetWindowTheme(hwnd_of(h), PCWSTR(theme_explorer.as_ptr()), PCWSTR::null());
        }
        InvalidateRect(h, std::ptr::null(), 1);
    }
    for id in [ID_NAMED_TOKEN_COPY] { let h = GetDlgItem(hwnd, id); if h != 0 { let f = CreateFontW(-px(16), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 0, 0, wide("Segoe Fluent Icons").as_ptr()); SendMessageW(h, WM_SETFONT, f as usize, 1); } }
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
        let shell_class_name = wide("TouchCursorMCPShellDlg");
        let shell_cls = WndClassW {
            style: 0,
            wnd_proc: shell_dialog_proc as *const () as usize,
            cls_extra: 0,
            wnd_extra: 0,
            instance: GetModuleHandleW(std::ptr::null()),
            icon: trayicon::window_icon(32),
            cursor: LoadCursorW(0, 32512 as *const u16),
            background: 0,
            menu_name: std::ptr::null(),
            class_name: shell_class_name.as_ptr(),
        };
        RegisterClassW(&shell_cls);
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
        // 自窓ガードの許可対象照合用に Shared へも登録する (F15)
        *shared.settings_hwnd.lock().unwrap() = hwnd as i64;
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
        for (i, label) in ["操作", "共有", "認証", "公開", "UIA", "ログ", "設定"].iter().enumerate() {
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
        let _r_window = child(hwnd, "BUTTON", "窓のみ", 0x00000009, 96, 108, 104, 22, ID_RADIO_WINDOW);
        let _r_region = child(hwnd, "BUTTON", "範囲選択", 0x00000009, 204, 108, 96, 22, ID_RADIO_REGION);
        let _r_monitor = child(hwnd, "BUTTON", "モニタ", 0x00000009, 304, 108, 80, 22, ID_RADIO_MONITOR);
        // 一覧は高さ 100 (約5行)。空いた分に吹き出し設定を置く
        let list = child(hwnd, "LISTBOX", "", 0x0001 | 0x00800000 | 0x00200000, 16, 134, 368, 100, ID_LIST);
        // モニタリストは窓リストと同じ場所に重ね、モードで出し分ける
        let mlist = child(hwnd, "LISTBOX", "", 0x0001 | 0x00800000 | 0x00200000, 16, 134, 368, 100, ID_MONITOR_LIST);
        child(hwnd, "STATIC", "範囲: 未選択", 0, 16, 242, 140, 20, ID_REGION_LABEL);
        let region_btn = child(hwnd, "BUTTON", "範囲選択", 0, 164, 238, 104, 28, ID_REGION_SELECT);
        let pin_add_share = child(hwnd, "BUTTON", "ピンを追加", 0, 276, 238, 108, 28, ID_PIN_ADD_SHARE);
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
        // 1行目は現在状態の枠 (F15)。枠内1行目が「現在: 〜」、
        // 「設定画面のエージェント操作を許す」がオンの間は
        // 2行目に注意書きが出て、資格情報ボタンは無効化される
        child(hwnd, "BUTTON", "", 0x00000007, 16, 44, 368, 56, ID_AUTH_STATE_BOX); // BS_GROUPBOX
        child(hwnd, "STATIC", "", 0, 28, 58, 344, 20, ID_AUTH_STATE);
        child(hwnd, "STATIC", SETTINGS_OP_NOTICE, 0, 28, 78, 344, 20, ID_AUTH_NOTICE);
        child(hwnd, "STATIC", "待ち受け:", 0, 16, 112, 200, 20, ID_AUTH_ADDR);
        // IP は編集可能なプルダウン (CBS_DROPDOWN)。候補は
        // 0.0.0.0 / 127.0.0.1 / この PC の実 IP。高さは
        // ドロップダウンを開いたときの分
        child(hwnd, "COMBOBOX", "", 0x00000002 | 0x00000040 | 0x00200000, 216, 110, 110, 132, ID_AUTH_BIND_EDIT);
        child(hwnd, "EDIT", "", 0x00002000 | 0x00800000, 332, 110, 52, 22, ID_AUTH_PORT_EDIT);
        child(hwnd, "BUTTON", "ペアリングを受け付ける", 0, 60, 140, 200, 28, ID_PAIR);
        child(hwnd, "BUTTON", "再起動して反映", 0, 268, 140, 116, 28, ID_AUTH_RESTART);
        // 登録鍵の管理 (失効): 一覧はフィンガープリント表示で、
        // 選んだ鍵をその場で削除できる
        child(hwnd, "STATIC", "登録済み鍵", 0, 16, 184, 200, 20, ID_KEY_LABEL);
        child(hwnd, "LISTBOX", "", 0x0001 | 0x00800000 | 0x00200000, 16, 208, 260, 86, ID_KEY_LIST);
        child(hwnd, "BUTTON", "選択した鍵を\n削除", 0x00002000, 284, 208, 100, 41, ID_KEY_DELETE); // BS_MULTILINE
        // 手動登録 (C6): tailnet 外クライアント向け。OpenSSH 行
        // でも生 base64 でも可、名前は任意 (コメントが初期値)
        child(hwnd, "STATIC", "公開鍵を手動で登録（ssh-ed25519 … または base64）", 0, 16, 304, 368, 20, ID_KEY_MANUAL_LABEL);
        child(hwnd, "EDIT", "", 0x00000080 | 0x00800000, 16, 324, 368, 22, ID_KEY_MANUAL_EDIT); // ES_AUTOHSCROLL | WS_BORDER
        let name_edit = child(hwnd, "EDIT", "", 0x00000080 | 0x00800000, 16, 350, 240, 22, ID_KEY_MANUAL_NAME);
        // EM_SETCUEBANNER: 名前欄だと分かる薄文字
        SendMessageW(name_edit, 0x1501, 1, wide("名前（省略可）").as_ptr() as isize);
        child(hwnd, "BUTTON", "公開鍵を登録", 0, 264, 349, 120, 24, ID_KEY_MANUAL_ADD);
        // --- 「公開」タブ ---
        // 公開ポート（標準MCPクライアント用）の節。有効化と
        // ポートと名前付きトークンの管理だけを置き、外への転送
        // 自体の設定は Tailscale 側の仕事として切り分ける。
        // 有効化・ポートの変更は ini に保存され、待ち受けへの
        // 反映は再起動後 (bind / port と同じ扱い)。名前付き
        // トークンの発行/削除だけは即反映。
        // 1行目は認証タブと同じ現在状態の枠 (F15)
        child(hwnd, "BUTTON", "", 0x00000007, 16, 44, 368, 56, ID_PUB_STATE_BOX); // BS_GROUPBOX
        child(hwnd, "STATIC", "", 0, 28, 58, 344, 20, ID_PUB_STATE);
        child(hwnd, "STATIC", SETTINGS_OP_NOTICE, 0, 28, 78, 344, 20, ID_PUB_NOTICE);
        child(hwnd, "STATIC", "公開ポート（標準MCPクライアント用）", 0, 16, 112, 300, 20, ID_PUB_HEADING);
        child(hwnd, "BUTTON", "公開ポートを有効にする", 0x00000003, 32, 138, 300, 22, ID_PUB_ENABLE); // BS_AUTOCHECKBOX
        child(hwnd, "STATIC", "ポート:", 0, 32, 168, 50, 20, ID_PUB_PORT_LABEL);
        child(hwnd, "EDIT", "", 0x00002000 | 0x00800000, 88, 166, 64, 22, ID_PUB_PORT_EDIT); // ES_NUMBER | WS_BORDER
        child(hwnd, "BUTTON", "再起動して反映", 0, 254, 166, 130, 28, ID_PUB_RESTART);
        child(hwnd, "STATIC", "名前付きトークン", 0, 16, 206, 200, 20, ID_NAMED_LABEL);
        child(hwnd, "LISTBOX", "", 0x0001 | 0x00800000 | 0x00200000, 16, 228, 260, 158, ID_NAMED_LIST);
        child(hwnd, "BUTTON", "選択を削除", 0, 284, 228, 100, 28, ID_NAMED_DELETE);
        let named_name_edit = child(hwnd, "EDIT", "", 0x00000080 | 0x00800000, 16, 404, 240, 22, ID_NAMED_NAME);
        // EM_SETCUEBANNER: 認証タブの名前欄と同じ薄文字 (こちらは必須)
        SendMessageW(named_name_edit, 0x1501, 1, wide("名前（必須）").as_ptr() as isize);
        child(hwnd, "BUTTON", "発行", 0, 264, 403, 68, 24, ID_NAMED_ADD);
        // 名前付きトークンの平文も幅 0 の欄に一度だけ出す
        child(hwnd, "EDIT", "", 0x00000800 | 0x00800000, 16, 430, 0, 22, ID_NAMED_TOKEN_EDIT);
        let named_copy = child(hwnd, "BUTTON", "\u{e8c8}", 0, 340, 403, 44, 24, ID_NAMED_TOKEN_COPY);
        let icon_font2 = CreateFontW(-px(16), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 0, 0, wide("Segoe Fluent Icons").as_ptr());
        SendMessageW(named_copy, WM_SETFONT, icon_font2 as usize, 1); EnableWindow(named_copy, 0);
        // コマンド実行の全体スイッチ (#42) と別窓入口を公開タブ下段に置く
        child(hwnd, "BUTTON", "コマンド実行を許可する", 0x00000003, 16, 442, 210, 22, ID_PUB_SHELL_ENABLED); // BS_AUTOCHECKBOX
        child(hwnd, "BUTTON", "コマンド設定...", 0, 234, 439, 150, 28, ID_PUB_SHELL_SETTINGS);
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
        // 最小化中の窓の前面化を許可するか (既定オフ)。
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
        child(hwnd, "BUTTON", "最小化中の窓の前面化を許可する", 0x00000003, 48, 130, 336, 22, ID_UIA_MINIMIZED); // BS_AUTOCHECKBOX
        // 最後の取得の表示。RPC (ui_list / ui_detail) と、この
        // タブの手動取得の両方がここへ出す (Shared の
        // uia_view 経由で、タイマが反映する)
        child(hwnd, "STATIC", "最後の取得: まだありません", 0, 16, 164, 368, 20, ID_UIA_LAST_LABEL);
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
        // --- 「操作」タブ (操作盤) ---
        // タブ毎の節に分け、各行に実行ボタン・トレイ表示
        // チェック・ホットキー (共有節と設定を開く行) を並べる。
        // トレイメニューはタブ別サブメニューでこの写し。
        // 設定を開く／終了は
        // トレイから消せると戻る導線が無くなるので固定オン
        // トレイ表示チェックは行名の前 (ツリー記号の直後) に置く:
        // 「┣ ☑ 共有を開始」。列は 記号 x=16 / チェック x=33 /
        // 行名 x=51 (幅148、最長行が切れない幅) / 実行 x=202 /
        // ホットキー x=239 (幅95、3 キー組み合わせでも切れない) /
        // 変更 x=338。列見出しは出さず、左端にチェックの凡例だけ出す
        child(hwnd, "STATIC", "☑ はトレイに表示", 0, 16, 44, 170, 15, ID_HK_LEGEND_TRAY);
        {
            // 行定義は tray.rs の OP_SECTIONS / OP_FIXED_ROWS
            // が単一ソース (トレイメニューも同じ定義から作る)
            // 凡例 (y=44、高さ15) と最初の節見出しが被らないよう
            // 間隔を空ける (最下行の下端は 452 で状態行 y=486
            // まで十分空く)
            let mut y = 62;
            for (sec_id, sec_name, rows) in OP_SECTIONS {
                child(hwnd, "STATIC", sec_name, 0, 16, y, 368, 18, *sec_id);
                y += 18;
                for (i, row) in rows.iter().enumerate() {
                    // 節の下の行はツリー記号でぶら下げる (操作盤の
                    // 表示だけ。トレイメニューの文言には付けない)
                    let mark = if i + 1 == rows.len() { "┗" } else { "┣" };
                    child(hwnd, "STATIC", mark, 0, 16, y + 2, 15, 17, row.mark_id);
                    let tray_check = child(hwnd, "BUTTON", "", 0x00000003, 33, y, 16, 20, row.tray_id); // BS_AUTOCHECKBOX
                    if tray_show_value(row.tray_key) {
                        SendMessageW(tray_check, BM_SETCHECK as u32, 1, 0);
                    }
                    child(hwnd, "STATIC", row.name, 0, 51, y + 2, 148, 17, row.row_id);
                    child(hwnd, "BUTTON", &op_exec_text(row.exec_id), 0, 202, y, 34, 20, row.exec_id);
                    if row.hotkey_id != 0 {
                        let def = HOTKEY_DEFS.iter().find(|d| d.0 == row.hotkey_id).unwrap();
                        child(hwnd, "STATIC", &touchcursor_mcp::hotkey::display_hotkey(&hotkey_spec(row.hotkey_id)), 0, 239, y + 2, 95, 17, def.3);
                        child(hwnd, "BUTTON", "変更", 0, 338, y, 46, 20, def.4);
                    }
                    y += 24;
                }
            }
            // 固定行 (ツリー記号なしでチェック＋行名を節の行に
            // 揃える。トレイ表示は切り替え不可、実行は押せる)
            for row in OP_FIXED_ROWS {
                let c = child(hwnd, "BUTTON", "", 0x00000003, 33, y, 16, 20, row.tray_id);
                SendMessageW(c, BM_SETCHECK as u32, 1, 0);
                EnableWindow(c, 0);
                child(hwnd, "STATIC", row.name, 0, 51, y + 2, 148, 17, row.row_id);
                child(hwnd, "BUTTON", &op_exec_text(row.exec_id), 0, 202, y, 34, 20, row.exec_id);
                if row.hotkey_id != 0 {
                    let def = HOTKEY_DEFS.iter().find(|d| d.0 == row.hotkey_id).unwrap();
                    child(hwnd, "STATIC", &touchcursor_mcp::hotkey::display_hotkey(&hotkey_spec(row.hotkey_id)), 0, 239, y + 2, 95, 17, def.3);
                    child(hwnd, "BUTTON", "変更", 0, 338, y, 46, 20, def.4);
                }
                y += 24;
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
        child(hwnd, "BUTTON", "更新で RC 版も対象にする", 0x00000003, 16, 68, 368, 22, ID_UPDATE_RC); // BS_AUTOCHECKBOX
        // 状況テキスト (左) とボタン (右) を同じ行に置く
        // (TC の設定画面の行の並びに合わせる)
        child(hwnd, "STATIC", "", 0, 16, 98, 196, 42, ID_SET_UPDATE_STATUS);
        child(hwnd, "BUTTON", "更新を確認", 0, 220, 100, 164, 28, ID_SET_UPDATE);
        child(hwnd, "BUTTON", "Windows の起動時に自動で立ち上げる", 0x00000003, 16, 152, 368, 22, ID_SET_AUTOSTART); // BS_AUTOCHECKBOX
        child(hwnd, "BUTTON", "ユーザー権限で起動する", 0x00000009 | 0x00020000, 36, 178, 348, 22, ID_SET_AUTOSTART_USER); // BS_AUTORADIOBUTTON | WS_GROUP
        child(hwnd, "BUTTON", "管理者権限で起動する", 0x00000009, 36, 202, 348, 22, ID_SET_AUTOSTART_ADMIN); // BS_AUTORADIOBUTTON
        child(hwnd, "STATIC", "※管理者はタスクスケジューラ登録（登録・解除時に UAC）。\r\n　管理者起動時はローカルコマンド実行も管理者権限になります。", 0, 36, 226, 348, 40, ID_SET_AUTOSTART_NOTE);
        // ×でトレイ常駐 (単独モードのみ効く。お供モードでは
        // トレイが無いので現行どおり終了)
        child(hwnd, "BUTTON", "×で閉じたらトレイに常駐する", 0x00000003, 16, 274, 330, 22, ID_CLOSE_TO_TRAY); // BS_AUTOCHECKBOX
        // 設定画面のエージェント操作を許す (F15、既定オフ)。
        // オン中は自窓ガードを設定窓等に対して解除するが、
        // 承認ダイアログは常時拒否、資格情報ボタンは無効化
        child(hwnd, "BUTTON", "設定画面のエージェント操作を許す", 0x00000003, 16, 300, 368, 22, ID_ALLOW_SETTINGS_OP); // BS_AUTOCHECKBOX
        sync_autostart_ui(hwnd, *shared.autostart.lock().unwrap());
        // --- 状態行はタブの外 (窓の下部に固定) ---
        // 共有の状態も鍵操作のフィードバックもここ1か所に出す。
        // どちらのタブを見ていても常に読めるよう、apply_tab の
        // 表示/非表示の対象にはしない
        child(hwnd, "STATIC", "待機中", 0, 16, 486, 368, 20, ID_STATUS);
        // ホットキー入力待ちの案内バナー。タブ非依存なので
        // apply_tab の対象に入れず、入力待ちの開始/終了で
        // 出し分ける (tray.rs の set_hotkey_banner)。最後に
        // 作って Z 順の最前面に置き、初期状態は非表示
        let banner = child(
            hwnd,
            "STATIC",
            "\n設定したいキーを押してください\n　Esc: キャンセル\n　Backspace: 無効化",
            0x00000001 | 0x00000080 | 0x00800000, // SS_CENTER | SS_NOPREFIX | WS_BORDER
            8,
            44,
            384,
            76,
            ID_HOTKEY_BANNER,
        );
        ShowWindow(banner, 0);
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
        // 公開ポート節の初期状態 (チェックとポート)。待ち受け自体は起動時に決まっているので、
        // ここは表示と ini の現在値を合わせるだけ
        if shared.public_enabled {
            SendMessageW(GetDlgItem(hwnd, ID_PUB_ENABLE), BM_SETCHECK as u32, 1, 0);
        }
        if shared.shell_manager.is_enabled() {
            SendMessageW(GetDlgItem(hwnd, ID_PUB_SHELL_ENABLED), BM_SETCHECK as u32, 1, 0);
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
        if *shared.close_to_tray.lock().unwrap() {
            SendMessageW(GetDlgItem(hwnd, ID_CLOSE_TO_TRAY), BM_SETCHECK as u32, 1, 0);
        }
        // F15: ini でオンなら、チェック・資格情報ボタンの
        // 無効化・状態枠の注意書きを初期状態から合わせる
        apply_settings_operation_ui(hwnd);
        sync_operation_ui(hwnd);
        if *shared.show_console.lock().unwrap() {
            SendMessageW(GetDlgItem(hwnd, ID_CONSOLE), BM_SETCHECK as u32, 1, 0);
        }
        refresh_pair_button(hwnd);
        refresh_key_list(hwnd);
        preselect_last_scope(hwnd); // 前回範囲を初期選択にする (apply_tab より先に済ませる: B1)
        apply_tab(hwnd); // 初期タブは「操作」(タブ番号0が既定選択)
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
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

pub(super) unsafe fn sync_autostart_ui(hwnd: Hwnd, mode: touchcursor_mcp::autostart::Autostart) {
    use touchcursor_mcp::autostart::Autostart;
    let on = mode != Autostart::Off;
    set_check(hwnd, ID_SET_AUTOSTART, on);
    set_check(hwnd, ID_SET_AUTOSTART_USER, mode != Autostart::Admin);
    set_check(hwnd, ID_SET_AUTOSTART_ADMIN, mode == Autostart::Admin);
    EnableWindow(GetDlgItem(hwnd, ID_SET_AUTOSTART_USER), if on { 1 } else { 0 });
    EnableWindow(GetDlgItem(hwnd, ID_SET_AUTOSTART_ADMIN), if on { 1 } else { 0 });
}
