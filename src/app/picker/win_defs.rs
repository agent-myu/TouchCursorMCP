// ---------- Win32 定数・FFI 宣言 ----------
// picker サブモジュール群から super::* 経由で共有する Win32 定数・構造体・FFI 関数。

use super::*;

/// picker 内の Hwnd (isize) から windows クレートの HWND へ
pub(super) fn hwnd_of(h: Hwnd) -> HWND {
    HWND(h as *mut c_void)
}
pub(super) const WM_DESTROY: u32 = 0x0002;
pub(super) const WM_SIZE: u32 = 0x0005;
pub(super) const WM_SHOWWINDOW: u32 = 0x0018;
/// WM_SIZE の wparam: 最小化された
pub(super) const SIZE_MINIMIZED: usize = 1;
pub(super) const WM_CLOSE: u32 = 0x0010;
pub(super) const WM_COMMAND: u32 = 0x0111;
pub(super) const WM_TIMER: u32 = 0x0113;
/// 物理キルスイッチ (F2) のホットキー通知と登録 ID
pub(super) const WM_HOTKEY: u32 = 0x0312;
pub(super) const HOTKEY_ID_KILL: i32 = 1;
/// ピン留め (逆コールアウト) のホットキー登録 ID
pub(super) const HOTKEY_ID_PIN: i32 = 2;
/// 操作盤の追加ホットキー登録 ID (常時登録)
pub(super) const HOTKEY_ID_START: i32 = 3;
pub(super) const HOTKEY_ID_REGION: i32 = 4;
pub(super) const HOTKEY_ID_CAPTURE: i32 = 5;
pub(super) const HOTKEY_ID_CLEAR: i32 = 6;
pub(super) const HOTKEY_ID_OPEN: i32 = 7;
pub(super) const WM_SETFONT: u32 = 0x0030;
/// サーバスレッド → 窓への「ペアリング要求が来た」通知 (WM_APP + 10)
pub(super) const WM_APP_PAIRING: u32 = 0x8000 + 10;
/// 矩形選択オーバーレイ → ピッカーへの「選択が終わった」通知 (WM_APP + 11)
pub(super) const WM_APP_REGION: u32 = 0x8000 + 11;
pub(super) const WM_PAINT: u32 = 0x000F;
pub(super) const WM_KEYDOWN: u32 = 0x0100;
pub(super) const WM_CHAR: u32 = 0x0102;
pub(super) const WM_SYSKEYDOWN: u32 = 0x0104;
pub(super) const WM_MOUSEMOVE: u32 = 0x0200;
pub(super) const WM_LBUTTONDOWN: u32 = 0x0201;
pub(super) const WM_LBUTTONUP: u32 = 0x0202;
pub(super) const WM_CAPTURECHANGED: u32 = 0x0215;
pub(super) const WM_RBUTTONDOWN: u32 = 0x0204;
pub(super) const LB_ADDSTRING: usize = 0x0180;
pub(super) const LB_GETCURSEL: usize = 0x0188;
pub(super) const LB_SETCURSEL: usize = 0x0186;
pub(super) const LB_RESETCONTENT: usize = 0x0184;
pub(super) const BM_GETCHECK: usize = 0x00F0;
pub(super) const BM_SETCHECK: usize = 0x00F1;
/// ボタン／ラジオのクリック通知 (WM_COMMAND の HIWORD)
pub(super) const BN_CLICKED: i32 = 0;
/// リストボックスの選択変更通知 (WM_COMMAND の HIWORD)
pub(super) const LBN_SELCHANGE: i32 = 1;

pub(super) const ID_RADIO_SCREEN: i32 = 201;
pub(super) const ID_RADIO_WINDOW: i32 = 202;
pub(super) const ID_LIST: i32 = 203;
pub(super) const ID_START: i32 = 204;
pub(super) const ID_STOP: i32 = 205;
pub(super) const ID_STATUS: i32 = 206;
pub(super) const ID_PAIR: i32 = 207;
pub(super) const ID_RADIO_REGION: i32 = 208;
pub(super) const ID_REGION_SELECT: i32 = 209;
pub(super) const ID_REGION_LABEL: i32 = 210;
pub(super) const ID_RADIO_MONITOR: i32 = 211;
pub(super) const ID_MONITOR_LIST: i32 = 212;
pub(super) const ID_KEY_LIST: i32 = 213;
pub(super) const ID_KEY_DELETE: i32 = 214;
pub(super) const ID_PAIR_OK: i32 = 301;
pub(super) const ID_PAIR_NO: i32 = 302;
pub(super) const ID_TAB: i32 = 215;
/// タブ番号 (並び順の単一ソース。apply_tab / open_picker_tab
/// 呼び出しは必ずこの定数を使う)
pub(super) const TAB_OPERATION: usize = 0;
pub(super) const TAB_SHARE: usize = 1;
pub(super) const TAB_AUTH: usize = 2;
pub(super) const TAB_PUBLIC: usize = 3;
pub(super) const TAB_UIA: usize = 4;
pub(super) const TAB_LOG: usize = 5;
pub(super) const TAB_SETTINGS: usize = 6;
pub(super) const ID_SCOPE_LABEL: i32 = 216;
pub(super) const ID_KEY_LABEL: i32 = 217;
pub(super) const ID_FRAME_LABEL: i32 = 218;
/// 枠色プリセットのスウォッチ (オーナードローのボタン) の先頭 ID。
/// FRAME_PRESETS の並びで連番にする
pub(super) const ID_SWATCH_BASE: i32 = 220;
pub(super) const ID_FRAME_CUSTOM: i32 = 230;
pub(super) const ID_WIDTH_LABEL: i32 = 231;
pub(super) const ID_WIDTH_EDIT: i32 = 232;
pub(super) const ID_WIDTH_SPIN: i32 = 233;
/// 「起動時に前回の範囲で共有する」チェックボックス
pub(super) const ID_AUTO_START: i32 = 234;
/// 「UI Automation の使用」見出し (STATIC)
pub(super) const ID_UIA_HEADING: i32 = 239;
/// 「読取を有効にする」チェックボックス (UIA 読み取り)
pub(super) const ID_UIA_ENABLE: i32 = 235;
/// 「操作を有効にする」チェックボックス (UIA 操作)。
/// 読み取りがオフの間は無効化され、チェックも外れる
pub(super) const ID_UIA_INVOKE: i32 = 236;
/// 「コンソールを表示する」チェックボックス (「ログ」タブ置き)
pub(super) const ID_CONSOLE: i32 = 237;
/// 「ログ」タブのログ表示 (読み取り専用の編集コントロール)
pub(super) const ID_LOG_EDIT: i32 = 238;
/// 「UIA」タブの「最後の取得: …」ラベル
pub(super) const ID_UIA_LAST_LABEL: i32 = 240;
/// 「UIA」タブの「窓一覧を取得」ボタン
pub(super) const ID_UIA_FETCH_LIST: i32 = 241;
/// 「UIA」タブの「選択した窓の要素を取得」ボタン
pub(super) const ID_UIA_FETCH_DETAIL: i32 = 242;
/// 「UIA」タブの取得内容テーブル (ListView)
pub(super) const ID_UIA_TABLE: i32 = 243;
/// 「UIA」タブの「最小化中の窓の前面化を許可する」チェック
pub(super) const ID_UIA_MINIMIZED: i32 = 244;
/// 「設定」タブのバージョン/モード表示 (STATIC)
pub(super) const ID_SET_VERSION: i32 = 250;
/// 「設定」タブの「更新を確認」ボタン
pub(super) const ID_SET_UPDATE: i32 = 251;
/// 「設定」タブの更新状態表示 (STATIC)
pub(super) const ID_SET_UPDATE_STATUS: i32 = 252;
/// 「設定」タブの「Windows の起動時に自動で立ち上げる」チェック
pub(super) const ID_SET_AUTOSTART: i32 = 253;
pub(super) const ID_SET_AUTOSTART_USER: i32 = 335;
pub(super) const ID_SET_AUTOSTART_ADMIN: i32 = 336;
pub(super) const ID_SET_AUTOSTART_NOTE: i32 = 337;
/// クリップボード読み取り / 書き込みの許可 (F4、設定タブ)
pub(super) const ID_CLIP_READ: i32 = 254;
pub(super) const ID_CLIP_WRITE: i32 = 255;
/// アップデート確認で RC 版も対象にするか (設定タブ)
pub(super) const ID_UPDATE_RC: i32 = 256;
pub(super) const ID_CALLOUT_CAPTURE: i32 = 276;
pub(super) const ID_CALLOUT_COLOR: i32 = 277;
pub(super) const ID_CALLOUT_BG: i32 = 278;
pub(super) const ID_CALLOUT_TEXT: i32 = 279;
pub(super) const ID_AUTH_ADDR: i32 = 280;
pub(super) const ID_AUTH_BIND_EDIT: i32 = 281;
pub(super) const ID_NAMED_LIST: i32 = 285;
pub(super) const ID_NAMED_NAME: i32 = 286;
pub(super) const ID_NAMED_ADD: i32 = 287;
pub(super) const ID_NAMED_DELETE: i32 = 288;
pub(super) const ID_NAMED_LABEL: i32 = 289;
pub(super) const ID_AUTH_PORT_EDIT: i32 = 282;
/// 認証タブ: 待ち受けの現在状態表示と再起動ボタン (公開タブと同形)
pub(super) const ID_AUTH_STATE: i32 = 298;
pub(super) const ID_AUTH_RESTART: i32 = 299;
/// キルスイッチ表示ラベルと変更ボタン (操作タブ)
pub(super) const ID_KILL_LABEL: i32 = 257;
pub(super) const ID_KILL_CHANGE: i32 = 258;
/// ピン留めホットキー表示ラベルと変更ボタン (操作タブ)
pub(super) const ID_PIN_LABEL: i32 = 295;
pub(super) const ID_PIN_CHANGE: i32 = 296;
/// 「ピンを追加」ボタン (操作タブ、共有中のみ有効)
pub(super) const ID_PIN_ADD: i32 = 297;
/// 「操作」タブ: トレイ表示チェックは行名の前に置くので、
/// 列見出しは出さず左端へ「☑ はトレイに表示」の凡例だけ出す
pub(super) const ID_HK_LEGEND_TRAY: i32 = 329;
pub(super) const ID_HK_TRAY_STOP: i32 = 311;
pub(super) const ID_HK_TRAY_PIN: i32 = 312;
pub(super) const ID_HK_TRAY_OPEN: i32 = 313;
pub(super) const ID_HK_TRAY_EXIT: i32 = 314;
pub(super) const ID_HK_ROW_STOP: i32 = 315;
pub(super) const ID_HK_ROW_PIN: i32 = 316;
pub(super) const ID_HK_ROW_OPEN: i32 = 317;
pub(super) const ID_HK_ROW_EXIT: i32 = 318;
/// 共有タブ「色の設定」ボタンと、色の設定ウィンドウの OK/キャンセル
pub(super) const ID_COLOR_SETTINGS: i32 = 320;
pub(super) const ID_COLOR_OK: i32 = 321;
pub(super) const ID_COLOR_CANCEL: i32 = 322;
/// 共有タブ「ピン追加」ボタン (操作タブの ID_PIN_ADD と同機能)
pub(super) const ID_PIN_ADD_SHARE: i32 = 323;
pub(super) const ID_COLOR_WIDTH_LABEL: i32 = 324;
pub(super) const ID_COLOR_WIDTH_EDIT: i32 = 325;
pub(super) const ID_COLOR_WIDTH_SPIN: i32 = 326;
/// F18: 持ち主入力ウィンドウ (TouchCursorMCPAskDlg) のコントロール ID
pub(super) const ID_ASK_TARGET_LABEL: i32 = 340;
pub(super) const ID_ASK_TARGET_COMBO: i32 = 341;
pub(super) const ID_ASK_CALLER_TITLE: i32 = 342;
pub(super) const ID_ASK_QUESTION_EDIT: i32 = 343;
pub(super) const ID_ASK_REPLY_LABEL: i32 = 344;
pub(super) const ID_ASK_REPLY_EDIT: i32 = 345;
pub(super) const ID_ASK_SEND: i32 = 346;
pub(super) const ID_ASK_DECLINE: i32 = 347;
/// 共有タブ「問いかけ入力欄をキャプチャに含める」チェック
pub(super) const ID_ASK_CAPTURE: i32 = 349;
/// 設定タブ「×で閉じたらトレイに常駐する」チェック
pub(super) const ID_CLOSE_TO_TRAY: i32 = 327;
/// ホットキー入力待ち中の案内バナー (タブ非依存、入力待ちの
/// 間だけタブ帯の下に重ねて表示する)
pub(super) const ID_HOTKEY_BANNER: i32 = 328;
/// 設定タブ「設定画面のエージェント操作を許す」チェック (F15)
pub(super) const ID_ALLOW_SETTINGS_OP: i32 = 330;
/// 認証タブ: 現在状態を囲う枠と、F15 オン中の注意書き (2行目)
pub(super) const ID_AUTH_STATE_BOX: i32 = 331;
pub(super) const ID_AUTH_NOTICE: i32 = 332;
/// 公開タブ: 現在状態を囲う枠と、F15 オン中の注意書き (2行目)
pub(super) const ID_PUB_STATE_BOX: i32 = 333;
pub(super) const ID_PUB_NOTICE: i32 = 334;
/// F15 オン中に認証・公開タブの状態枠へ出す文言 (持ち主指定)
pub(super) const SETTINGS_OP_NOTICE: &str = "設定画面のエージェント操作を許す、だが断る。";
/// 操作タブ (操作盤) の節見出しと各行。
/// 行は (名前, 実行, トレイ表示, ホットキー表示, 変更) の組
pub(super) const ID_HK_SEC_SHARE: i32 = 500;
pub(super) const ID_HK_SEC_UIA: i32 = 503;
pub(super) const ID_HK_SEC_LOG: i32 = 504;
pub(super) const ID_HK_ROW_START: i32 = 510;
pub(super) const ID_HK_EXEC_START: i32 = 511;
pub(super) const ID_HK_TRAY_START: i32 = 512;
pub(super) const ID_START_LABEL: i32 = 513;
pub(super) const ID_START_CHANGE: i32 = 514;
pub(super) const ID_HK_EXEC_STOP: i32 = 515;
pub(super) const ID_HK_ROW_REGION: i32 = 520;
pub(super) const ID_HK_EXEC_REGION: i32 = 521;
pub(super) const ID_HK_TRAY_REGION: i32 = 522;
pub(super) const ID_REGION_HK_LABEL: i32 = 523;
pub(super) const ID_REGION_CHANGE: i32 = 524;
pub(super) const ID_HK_ROW_CLEAR: i32 = 530;
pub(super) const ID_HK_EXEC_CLEAR: i32 = 531;
pub(super) const ID_HK_TRAY_CLEAR: i32 = 532;
pub(super) const ID_CLEAR_LABEL: i32 = 533;
pub(super) const ID_CLEAR_CHANGE: i32 = 534;
pub(super) const ID_HK_ROW_CAPTURE: i32 = 540;
pub(super) const ID_HK_EXEC_CAPTURE: i32 = 541;
pub(super) const ID_HK_TRAY_CAPTURE: i32 = 542;
pub(super) const ID_CAPTURE_LABEL: i32 = 543;
pub(super) const ID_CAPTURE_CHANGE: i32 = 544;
pub(super) const ID_HK_ROW_UIA_READ: i32 = 570;
pub(super) const ID_HK_EXEC_UIA_READ: i32 = 571;
pub(super) const ID_HK_TRAY_UIA_READ: i32 = 572;
pub(super) const ID_HK_ROW_UIA_INVOKE: i32 = 580;
pub(super) const ID_HK_EXEC_UIA_INVOKE: i32 = 581;
pub(super) const ID_HK_TRAY_UIA_INVOKE: i32 = 582;
pub(super) const ID_HK_ROW_UIA_MIN: i32 = 590;
pub(super) const ID_HK_EXEC_UIA_MIN: i32 = 591;
pub(super) const ID_HK_TRAY_UIA_MIN: i32 = 592;
pub(super) const ID_HK_ROW_LOG: i32 = 600;
pub(super) const ID_HK_EXEC_LOG: i32 = 601;
pub(super) const ID_HK_TRAY_LOG: i32 = 602;
/// 節配下の行のツリー記号 (┣／┗) ラベル。行名・チェックとは
/// 別コントロールなので専用 ID を持つ (固定行は記号なし = 0)
pub(super) const ID_HK_MARK_START: i32 = 640;
pub(super) const ID_HK_MARK_STOP: i32 = 641;
pub(super) const ID_HK_MARK_REGION: i32 = 642;
pub(super) const ID_HK_MARK_PIN: i32 = 643;
pub(super) const ID_HK_MARK_CLEAR: i32 = 644;
pub(super) const ID_HK_MARK_CAPTURE: i32 = 645;
pub(super) const ID_HK_MARK_UIA_READ: i32 = 646;
pub(super) const ID_HK_MARK_UIA_INVOKE: i32 = 647;
pub(super) const ID_HK_MARK_UIA_MIN: i32 = 648;
pub(super) const ID_HK_MARK_LOG: i32 = 649;
/// 固定行 (共有の設定を開く／終了) の実行ボタン
pub(super) const ID_HK_EXEC_OPEN: i32 = 631;
pub(super) const ID_HK_EXEC_EXIT: i32 = 632;
pub(super) const ID_OPEN_LABEL: i32 = 633;
pub(super) const ID_OPEN_CHANGE: i32 = 634;
/// 固定行 (コマンド設定...) の操作盤コントロール
pub(super) const ID_HK_ROW_SHELL_SETTINGS: i32 = 663;
pub(super) const ID_HK_EXEC_SHELL_SETTINGS: i32 = 664;
pub(super) const ID_HK_TRAY_SHELL_SETTINGS: i32 = 665;
/// 操作タブの全コントロール (apply_tab の表示切替用)
pub(super) const HK_ALL_IDS: &[i32] = &[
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
pub(super) const ID_PUB_HEADING: i32 = 260;
/// 公開ポートを有効にするか
pub(super) const ID_PUB_ENABLE: i32 = 261;
/// ポート番号のラベル
pub(super) const ID_PUB_PORT_LABEL: i32 = 262;
/// ポート番号の入力欄
pub(super) const ID_PUB_PORT_EDIT: i32 = 263;
/// 名前付きトークンの表示欄 (幅 0 で平文を保持し、コピー用)
pub(super) const ID_NAMED_TOKEN_EDIT: i32 = 294;
/// 名前付きトークンのコピーボタン
pub(super) const ID_NAMED_TOKEN_COPY: i32 = 291;
/// 手動鍵登録 (C6): 公開鍵貼り付け欄・名前欄・登録ボタン
pub(super) const ID_KEY_MANUAL_LABEL: i32 = 270;
pub(super) const ID_KEY_MANUAL_EDIT: i32 = 271;
pub(super) const ID_KEY_MANUAL_NAME: i32 = 272;
pub(super) const ID_KEY_MANUAL_ADD: i32 = 273;
/// 公開タブ: 現在状態表示と再起動ボタン
pub(super) const ID_PUB_STATE: i32 = 274;
pub(super) const ID_PUB_RESTART: i32 = 275;
pub(super) const ID_PUB_SHELL_SETTINGS: i32 = 391;
pub(super) const ID_PUB_SHELL_ENABLED: i32 = 392;
/// トレイメニューの項目 ID (WM_COMMAND ではなく TrackPopupMenu の
/// 戻り値で受けるので、コントロール ID とは別枠でよい)
pub(super) const ID_TRAY_OPEN: i32 = 401;
pub(super) const ID_TRAY_STOP: i32 = 402;
pub(super) const ID_TRAY_EXIT: i32 = 403;
pub(super) const ID_TRAY_PIN_ADD: i32 = 404;
pub(super) const ID_TRAY_PIN_CLEAR: i32 = 405;
/// トレイのタブ別サブメニュー項目
pub(super) const ID_TRAY_START: i32 = 410;
pub(super) const ID_TRAY_REGION: i32 = 411;
pub(super) const ID_TRAY_CLEAR: i32 = 412;
pub(super) const ID_TRAY_CAPTURE: i32 = 413;
pub(super) const ID_TRAY_UIA_READ: i32 = 416;
pub(super) const ID_TRAY_UIA_INVOKE: i32 = 417;
pub(super) const ID_TRAY_UIA_MIN: i32 = 418;
pub(super) const ID_TRAY_CONSOLE: i32 = 419;
/// トレイアイコンからのコールバック (WM_APP + 20)
pub(super) const WM_APP_TRAY: u32 = 0x8000 + 20;
/// 更新ワーカー → 窓への完了通知 (WM_APP + 21)。wparam:
/// 0 = 状態表示の更新だけ (処理は継続中)、1 = 完了、2 = 完了
/// + 自己再起動 (Standalone での更新適用)、3 = 完了 (エラー)。
/// 完了時はボタンを再有効化し、結果はダイアログで出す
pub(super) const WM_APP_UPDATE: u32 = 0x8000 + 21;
/// 更新ワーカー → 窓への確認依頼 (WM_APP + 22)。更新するか
/// どうかの確認ダイアログは窓のスレッドで出す (ワーカー
/// スレッドから別スレッド所有の窓をオーナーにしてモーダル
/// ダイアログを出すと、入力キューのアタッチによるデッド
/// ロックやフォーカス異常の恐れがあり、確認中に窓が閉じ
/// られると無効な HWND を参照する)。ワーカーは
/// UPDATE_CONFIRM のチャネルで結果を待つ
pub(super) const WM_APP_UPDATE_CONFIRM: u32 = 0x8000 + 22;

/// ListView (SysListView32) のメッセージと構造体まわり
pub(super) const LVM_FIRST: usize = 0x1000;
pub(super) const LVM_INSERTCOLUMNW: usize = LVM_FIRST + 97;
pub(super) const LVM_INSERTITEMW: usize = LVM_FIRST + 77;
pub(super) const LVM_SETITEMTEXTW: usize = LVM_FIRST + 116;
pub(super) const LVM_DELETEALLITEMS: usize = LVM_FIRST + 9;
pub(super) const LVM_GETNEXTITEM: usize = LVM_FIRST + 12;
/// LVNI_SELECTED (選択行の検索)
pub(super) const LVNI_SELECTED: isize = 0x0002;
// LVCOLUMNW / LVITEMW と LVIF_* / LVCF_* 定数は windows
// クレートのものを使う (使うのはテキストまわりだけだが、
// 構造体はフルレイアウトのものが正)

pub(super) const WM_DRAWITEM: u32 = 0x002B;
/// WM_COMMAND の通知コード (wparam 上位ワード)
pub(super) const EN_CHANGE: i32 = 0x0300;
pub(super) const EN_KILLFOCUS: i32 = 0x0200;
/// アップダウンコントロール (msctls_updown32) のメッセージ
pub(super) const UDM_SETBUDDY: u32 = 0x0400 + 105;
pub(super) const UDM_SETRANGE32: u32 = 0x0400 + 111;
pub(super) const UDM_SETPOS32: u32 = 0x0400 + 113;

/// 枠色のプリセット (COLORREF = 0x00BBGGRR)。スウォッチの並び順
pub(super) const FRAME_PRESETS: [u32; 7] = [
    0x000000FF, // 赤 FF0000
    0x000080FF, // オレンジ FF8000
    0x0000FFFF, // 黄 FFFF00
    0x0000FF00, // 緑 00FF00
    0x00FFFF00, // シアン 00FFFF
    0x00FF00FF, // マゼンタ FF00FF
    0x00FFFFFF, // 白 FFFFFF
];
pub(super) const WM_NOTIFY: u32 = 0x004E;
/// タブの選択変更通知 (TCN_FIRST = -550 の -1)
pub(super) const TCN_SELCHANGE: i32 = -551;
pub(super) const TCM_GETCURSEL: usize = 0x130B;
pub(super) const TCM_INSERTITEMW: usize = 0x133E;

// ---------- テーマまわり (TC の設定ウィンドウと同じ方式) ----------
pub(super) const WM_ERASEBKGND: u32 = 0x0014;
pub(super) const WM_SETTINGCHANGE: u32 = 0x001A;
pub(super) const WM_CTLCOLORLISTBOX: u32 = 0x0134;
pub(super) const WM_CTLCOLOREDIT: u32 = 0x0133;
pub(super) const WM_CTLCOLORBTN: u32 = 0x0135;
pub(super) const WM_CTLCOLORSTATIC: u32 = 0x0138;
pub(super) const COLOR_WINDOW: i32 = 5;
pub(super) const COLOR_WINDOWTEXT: i32 = 8;

#[repr(C)]
pub(super) struct WndClassW {
    pub(super) style: u32,
    pub(super) wnd_proc: usize,
    pub(super) cls_extra: i32,
    pub(super) wnd_extra: i32,
    pub(super) instance: isize,
    pub(super) icon: isize,
    pub(super) cursor: isize,
    pub(super) background: isize,
    pub(super) menu_name: *const u16,
    pub(super) class_name: *const u16,
}

#[repr(C)]
#[derive(Default)]
pub(super) struct Msg {
    pub(super) hwnd: Hwnd,
    pub(super) message: u32,
    pub(super) wparam: usize,
    pub(super) lparam: isize,
    pub(super) time: u32,
    pub(super) pt_x: i32,
    pub(super) pt_y: i32,
}

#[repr(C)]
#[derive(Default)]
pub(super) struct PaintStruct {
    pub(super) hdc: isize,
    pub(super) erase: i32,
    pub(super) rc_left: i32,
    pub(super) rc_top: i32,
    pub(super) rc_right: i32,
    pub(super) rc_bottom: i32,
    pub(super) restore: i32,
    pub(super) inc_update: i32,
    pub(super) reserved: [u8; 32],
}

/// WM_NOTIFY の先頭 (NMHDR)
#[repr(C)]
pub(super) struct NmHdr {
    pub(super) hwnd: Hwnd,
    pub(super) id: usize,
    pub(super) code: i32,
}

/// タブ項目 (TCITEMW)
#[repr(C)]
pub(super) struct TcItemW {
    pub(super) mask: u32,
    pub(super) state: u32,
    pub(super) state_mask: u32,
    pub(super) text: *mut u16,
    pub(super) text_max: i32,
    pub(super) image: i32,
    pub(super) lparam: isize,
}

/// WM_DRAWITEM の引数 (DRAWITEMSTRUCT)。スウォッチの
/// オーナードロー描画で使う
#[repr(C)]
pub(super) struct DrawItemStruct {
    pub(super) ctl_type: u32,
    pub(super) ctl_id: u32,
    pub(super) item_id: u32,
    pub(super) item_action: u32,
    pub(super) item_state: u32,
    pub(super) hwnd_item: Hwnd,
    pub(super) hdc: isize,
    pub(super) rc_item: win32::Rect,
    pub(super) item_data: usize,
}

#[link(name = "user32")]
#[link(name = "gdi32")]
#[link(name = "kernel32")]
extern "system" {
    pub(super) fn RegisterClassW(cls: *const WndClassW) -> u16;
    pub(super) fn CreateWindowExW(ex: u32, class: *const u16, name: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: Hwnd, menu: isize, inst: isize, param: *mut c_void) -> Hwnd;
    pub(super) fn DefWindowProcW(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize;
    pub(super) fn GetMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32) -> i32;
    pub(super) fn TranslateMessage(msg: *const Msg) -> i32;
    pub(super) fn DispatchMessageW(msg: *const Msg) -> isize;
    pub(super) fn IsChild(parent: Hwnd, hwnd: Hwnd) -> i32;
    pub(super) fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
    pub(super) fn UpdateWindow(hwnd: Hwnd) -> i32;
    pub(super) fn SendMessageW(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize;
    pub(super) fn SetWindowTextW(hwnd: Hwnd, text: *const u16) -> i32;
    pub(super) fn GetWindowTextW(hwnd: Hwnd, text: *mut u16, max: i32) -> i32;
    pub(super) fn SetClassLongPtrW(hwnd: Hwnd, index: i32, new_long: isize) -> isize;
    pub(super) fn GetDlgItem(hwnd: Hwnd, id: i32) -> Hwnd;
    pub(super) fn GetDlgCtrlID(hwnd: Hwnd) -> i32;
    pub(super) fn LoadCursorW(inst: isize, name: *const u16) -> isize;
    pub(super) fn EnableWindow(hwnd: Hwnd, enable: i32) -> i32;
    pub(super) fn PostQuitMessage(code: i32);
    pub(super) fn DestroyWindow(hwnd: Hwnd) -> i32;
    pub(super) fn PostMessageW(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> i32;
    pub(super) fn RegisterWindowMessageW(text: *const u16) -> u32;
    pub(super) fn SetTimer(hwnd: Hwnd, id: usize, elapse: u32, proc_: usize) -> usize;
    pub(super) fn KillTimer(hwnd: Hwnd, id: usize) -> i32;
    pub(super) fn RegisterHotKey(hwnd: Hwnd, id: i32, modifiers: u32, vk: u32) -> i32;
    pub(super) fn GetKeyState(vk: i32) -> i16;
    pub(super) fn SetWindowLongPtrW(hwnd: Hwnd, index: i32, new_long: isize) -> isize;
    pub(super) fn CallWindowProcW(prev: isize, hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize;
    pub(super) fn UnregisterHotKey(hwnd: Hwnd, id: i32) -> i32;
    pub(super) fn SetWindowPos(hwnd: Hwnd, after: Hwnd, x: i32, y: i32, w: i32, h: i32, flags: u32) -> i32;
    pub(super) fn SetLayeredWindowAttributes(hwnd: Hwnd, key: u32, alpha: u8, flags: u32) -> i32;
    pub(super) fn SetWindowDisplayAffinity(hwnd: Hwnd, affinity: u32) -> i32;
    pub(super) fn GetSystemMetrics(index: i32) -> i32;
    pub(super) fn SetForegroundWindow(hwnd: Hwnd) -> i32;
    pub(super) fn SetFocus(hwnd: Hwnd) -> Hwnd;
    pub(super) fn SetCapture(hwnd: Hwnd) -> Hwnd;
    pub(super) fn ReleaseCapture() -> i32;
    pub(super) fn InvalidateRect(hwnd: Hwnd, rect: *const win32::Rect, erase: i32) -> i32;
    pub(super) fn GetClientRect(hwnd: Hwnd, rect: *mut win32::Rect) -> i32;
    pub(super) fn GetWindowRect(hwnd: Hwnd, rect: *mut win32::Rect) -> i32;
    pub(super) fn BeginPaint(hwnd: Hwnd, ps: *mut PaintStruct) -> isize;
    pub(super) fn EndPaint(hwnd: Hwnd, ps: *const PaintStruct) -> i32;
    pub(super) fn FillRect(hdc: isize, rect: *const win32::Rect, brush: isize) -> i32;
    pub(super) fn FrameRect(hdc: isize, rect: *const win32::Rect, brush: isize) -> i32;
    pub(super) fn SelectObject(hdc: isize, obj: isize) -> isize;
    pub(super) fn SetBkMode(hdc: isize, mode: i32) -> i32;
    pub(super) fn SetTextColor(hdc: isize, color: u32) -> u32;
    pub(super) fn DrawTextW(hdc: isize, text: *const u16, count: i32, rect: *mut win32::Rect, format: u32) -> i32;
    pub(super) fn SetWindowRgn(hwnd: Hwnd, rgn: isize, redraw: i32) -> i32;
    pub(super) fn CreateRectRgn(x1: i32, y1: i32, x2: i32, y2: i32) -> isize;
    pub(super) fn CombineRgn(dst: isize, src1: isize, src2: isize, mode: i32) -> i32;
    pub(super) fn CreateSolidBrush(color: u32) -> isize;
    pub(super) fn CreatePen(style: i32, width: i32, color: u32) -> isize;
    pub(super) fn Polygon(hdc: isize, points: *const POINT, count: i32) -> i32;
    pub(super) fn DeleteObject(obj: isize) -> i32;
    pub(super) fn GetDpiForSystem() -> u32;
    pub(super) fn AdjustWindowRectEx(rect: *mut win32::Rect, style: u32, menu: i32, ex_style: u32) -> i32;
    pub(super) fn GetModuleHandleW(name: *const u16) -> isize;
    pub(super) fn CreateFontW(h: i32, w: i32, esc: i32, ori: i32, weight: i32, italic: u32, underline: u32, strike: u32, charset: u32, out: u32, clip: u32, quality: u32, pitch: u32, face: *const u16) -> isize;
    pub(super) fn GetSysColor(index: i32) -> u32;
    pub(super) fn SetBkColor(hdc: isize, color: u32) -> u32;
    pub(super) fn EnumChildWindows(hwnd: Hwnd, proc_: usize, lparam: isize) -> i32;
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
    pub(super) fn CreatePopupMenu() -> Hwnd;
    pub(super) fn AppendMenuW(menu: Hwnd, flags: u32, id: usize, text: *const u16) -> i32;
    pub(super) fn DestroyMenu(menu: Hwnd) -> i32;
    pub(super) fn TrackPopupMenu(menu: Hwnd, flags: u32, x: i32, y: i32, res: i32, hwnd: Hwnd, rect: *const c_void) -> u32;
}

pub(super) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
