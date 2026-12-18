//! サーバ・ピッカー間で共有する状態 (Shared) と、アクションログの配管。

use std::sync::Mutex;

use touchcursor_mcp::logtext;
use touchcursor_mcp::scope;
use touchcursor_mcp::uia;

use crate::win32::{self, Rect};


/// ペアリング (初回の鍵登録) の状態
#[derive(Clone, Copy, PartialEq)]
pub enum PairStatus {
    Pending,
    Approved,
    Denied,
    Expired,
}

pub struct Pairing {
    pub id: String,
    /// 接続を求めているクライアントの表示名
    pub name: String,
    /// 接続元 IP アドレス (ダイアログに表示する)
    pub peer: String,
    /// 正規化済みのクライアント公開鍵
    pub key: ed25519_dalek::VerifyingKey,
    /// 両側で見比べる 6 桁コード
    pub code: String,
    #[allow(dead_code)]
    pub server_nonce: [u8; 16],
    pub expires_at: std::time::Instant,
    pub status: PairStatus,
    pub finished_at: Option<std::time::Instant>,
}

pub struct Shared {
    pub bind: String,
    pub port: u16,
    /// 単独モードかどうか (親プロセスが TouchCursor.exe で
    /// ない起動 = 単独モード)。起動時に main が親プロセスで
    /// 判定して決める。ini には書かない (起動のされ方で毎回
    /// 決まる性質のもの)。トレイの有無や更新の適用方法の
    /// 分岐に使う
    pub standalone: bool,
    /// サーバの待ち受けに失敗した理由 (ポート使用中など)。
    /// run_server がバインドに失敗したときに記録し、ピッカー
    /// の状態表示とトレイのエラー状態が参照する。待ち受けが
    /// できていれば None のまま
    pub server_error: Mutex<Option<String>>,
    /// 登録済みの公開鍵 (ペアリング承認で増える)
    pub keys: Mutex<Vec<touchcursor_mcp::authledger::KeyEntry>>,
    /// 共有中かどうか (ピッカー窓の開始/停止で切り替える)。
    /// Arc なのは、ui_invoke のワーカースレッドが実行直前に
    /// 「まだ共有中か」を確認できるようにするため (H-3)
    pub sharing: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// 共有範囲 ("screen" | "window" | "region" | "monitor")。
    /// ピッカー窓で持ち主が選ぶ
    pub scope: Mutex<String>,
    /// scope=window のときに共有する窓
    pub shared_hwnd: Mutex<Option<i64>>,
    /// scope=region のときに共有する固定矩形 (ピッカーで持ち主が選ぶ。
    /// 窓には追随しない)
    pub shared_region: Mutex<Option<Rect>>,
    /// scope=monitor のときに共有するモニタの固定矩形 (共有開始時点の
    /// もの。開始後にディスプレイ構成が変わっても追随しない)
    pub shared_monitor: Mutex<Option<Rect>>,
    /// scope=monitor のモニタ番号 (1 始まり。ログ表示用)
    pub shared_monitor_index: Mutex<usize>,
    /// ピッカー窓のリストと hwnd の対応表
    pub picker_windows: Mutex<Vec<i64>>,
    /// ピッカー窓のモニタリストと (番号, 矩形) の対応表
    pub picker_monitors: Mutex<Vec<(usize, Rect)>>,
    /// 進行中/直近のペアリング (1 件だけ)
    pub pairing: Mutex<Option<Pairing>>,
    /// 窓から「ペアリングを受け付ける」を押したときの受付期限
    pub pairing_armed_until: Mutex<Option<std::time::Instant>>,
    /// ペアリングの拒否・期限切れ後のクールダウン期限。この間は
    /// pair_request を受け付けない (ダイアログ連打・なりすまし対策)
    pub pairing_cooldown_until: Mutex<Option<std::time::Instant>>,
    /// 検証済み署名の記録 (key_id + 署名値, 受付時刻)。同一署名の
    /// 再送 (リプレイ) を拒否するための短期キャッシュ
    pub seen_signatures: Mutex<Vec<(String, std::time::Instant)>>,
    /// mouse_down ツールで押したままになっているボタン名の集合。
    /// mouse_up と押下中の mouse_move を scope から免除するために
    /// 保持する (v0.4.1: 窓モードで窓自身を掴むと move/up が範囲外に
    /// なり、up まで弾かれてボタンが押されたまま残った実機不具合)
    pub pressed_buttons: Mutex<std::collections::HashSet<String>>,
    /// 枠（共有中の実線枠と未共有時のドット線プレビュー枠で共通）
    /// の色 (COLORREF)。ピッカーで持ち主が変え、ini に保存される
    pub frame_color: Mutex<u32>,
    pub callout_color: Mutex<u32>,
    pub callout_bg: Mutex<u32>,
    pub callout_text: Mutex<u32>,
    /// 吹き出し強調枠の太さ (物理ピクセル、1〜10)
    pub callout_frame_width: Mutex<i32>,
    /// 枠の太さ (物理ピクセル、1〜10)
    pub frame_width: Mutex<i32>,
    /// 前回共有した範囲 (ini から読み、共有開始のたびに更新して
    /// ini へ書き戻す)。ピッカーの初期選択と自動開始の対象
    pub last_scope: Mutex<Option<scope::SavedScope>>,
    /// 起動時に前回の範囲で共有を自動開始するか (ピッカーの
    /// チェックボックスで持ち主が切り替え、ini に保存される)。
    /// 既定オフで、オフの間は従来どおり自動では再開しない
    pub auto_start_scope: Mutex<bool>,
    /// UI Automation の読み取り (ui_list / ui_detail) が有効か
    /// (ピッカーのチェックボックスで持ち主が切り替え、ini に
    /// 保存される)。既定オフで、オフの間は UIA 系ツールは
    /// すべて拒否される。変更はその場で門番に反映される
    pub uia_enabled: Mutex<bool>,
    /// UI Automation の操作 (ui_invoke) が有効か。読み取りとは
    /// 別のチェックボックス (ini の uia_invoke_enabled、既定
    /// オフ) で、uia_enabled もオンのときだけ効く。ui_invoke は
    /// ピクセル経路を通らず要素を直接叩くため、門番を分けてある。
    /// Arc<AtomicBool> なのは sharing と同じ理由 (H-3: ワーカー
    /// がパターン実行直前に許可がまだ生きているか確認する)
    pub uia_invoke_enabled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// 最小化中の窓の前面化を許可するか。読み取りとは
    /// 別のチェックボックス (ini の uia_include_minimized、
    /// 既定オフ) で、uia_enabled もオンのときだけ効く。
    /// 範囲 / モニタ scope で最小化窓への restore だけを
    /// 許可する門番 (一覧への表示はこの設定に関わらない)
    pub uia_include_minimized: Mutex<bool>,
    /// コンソール窓 (アクションログの表示先) を表示するか
    /// (ピッカーのチェックボックスで持ち主が切り替え、ini に
    /// 保存される)。既定オン。オフでもログ出力自体は止まらず、
    /// 窓を隠すだけ (起動時は main が読み込んで最初から適用する)
    pub show_console: Mutex<bool>,
    /// 公開口（標準MCPクライアント用）を有効にするか。
    /// 起動時に ini から読み込んで決める (bind / port と同じ
    /// 扱い: ピッカーでの変更は ini に保存され、反映は再起動後)
    pub public_enabled: bool,
    /// 公開口のポート番号 (起動時に ini から読み込む)
    pub public_port: u16,
    /// 名前付き Bearer トークン (手動発行・OAuth 発行)。
    /// ハッシュのみ保持し、公開口の Bearer 認証が参照する
    pub tokens: Mutex<Vec<touchcursor_mcp::authledger::TokenEntry>>,
    /// ピッカー「UIA」タブの表示状態: 最後に成功した UIA 取得の
    /// スナップショットと、手動取得の失敗理由。RPC (ui_list /
    /// ui_detail) とピッカーの手動取得の両方がここへ公開し、
    /// GUI はタイマで seq の変化を見て表へ反映する。メモリ上
    /// だけの状態で、ini にもアクションログにも残さない
    pub uia_view: Mutex<UiaViewState>,
    /// クリップボード読み取り / 書き込みの許可 (F4)。
    /// ピッカー「設定」タブのチェックで切り替え、ini に
    /// 保存される。既定オフで、変更はその場で門番に反映
    pub clipboard_read_enabled: Mutex<bool>,
    pub clipboard_write_enabled: Mutex<bool>,
    /// 物理キルスイッチのホットキー文字列 (F2、起動時に ini
    /// から読み込む。共有開始時に picker が登録する)
    pub kill_hotkey: Mutex<String>,
    /// ピン留め (逆コールアウト) のホットキー文字列 (起動時に
    /// ini から読み込む。共有開始時に picker が登録する)
    pub pin_hotkey: Mutex<String>,
    /// 持ち主がピン留めした点/矩形 (逆コールアウト)。
    /// get_pins で操作側が取得する。共有停止で空になる (共有中の範囲変更では残す: F17)
    pub pins: Mutex<Vec<UserPin>>,
    /// 次のピンの id (1 始まり、プロセス生存中は連番を続ける。
    /// 全消し/共有停止でも戻さない: 操作側は消えたことを
    /// 知らないため、id の再利用は取り違え (ABA) になる)
    pub pin_next_id: std::sync::atomic::AtomicU32,
    /// 共有範囲の世代番号 (scope epoch)。共有開始・停止・共有中の範囲変更の
    /// たびに +1 する通し番号で、全ツール応答の
    /// structuredContent に入る。操作側は値の変化で
    /// 「同意の境界が切り替わった」ことを検知できる
    /// (窓ドラッグ等の幾何変化では変わらない)
    pub scope_epoch: std::sync::atomic::AtomicU64,
    /// アップデート確認で RC 版も対象にするか (設定タブの
    /// チェックで切り替え、ini に保存される。既定オフ)
    pub update_include_rc: Mutex<bool>,
    pub callout_in_capture: Mutex<bool>,
    /// ask 入力ダイアログをキャプチャに含めるか (既定 false = 除外)
    pub ask_in_capture: Mutex<bool>,
    /// トレイメニューの表示可否 (操作タブ、ini 保存、
    /// 既定オン)。設定を開く／終了は常に出す
    pub tray_show_stop: Mutex<bool>,
    pub tray_show_pin: Mutex<bool>,
    /// 操作盤の追加ホットキー文字列 (常時登録)
    pub start_hotkey: Mutex<String>,
    pub region_hotkey: Mutex<String>,
    pub capture_hotkey: Mutex<String>,
    pub clear_hotkey: Mutex<String>,
    pub open_hotkey: Mutex<String>,
    /// ×でトレイ常駐するか (単独モードのみ)
    pub close_to_tray: Mutex<bool>,
    /// 公開口有効の設定値 (ini 側)。public_enabled は起動時の
    /// 実効値で、こちらはピッカー／トレイでの切替を保持する
    /// (反映は再起動後)
    pub public_enabled_setting: Mutex<bool>,
    pub tray_show_start: Mutex<bool>,
    pub tray_show_region: Mutex<bool>,
    pub tray_show_clear: Mutex<bool>,
    pub tray_show_capture: Mutex<bool>,
    pub tray_show_uia_read: Mutex<bool>,
    pub tray_show_uia_invoke: Mutex<bool>,
    pub tray_show_uia_minimized: Mutex<bool>,
    pub tray_show_log: Mutex<bool>,
    /// 設定画面のエージェント操作を許すか (F15、設定タブの
    /// チェックで切り替え、ini に保存される。既定オフ)。
    /// オン中は自窓ガードを設定窓・色設定ダイアログ・範囲
    /// 選択オーバーレイに対して解除し、その点は共有範囲
    /// チェックも免除する。承認ダイアログは常時拒否のまま。
    /// 資格情報まわりのボタンはオン中グレーアウトされる
    pub allow_settings_operation: Mutex<bool>,
    /// 設定窓 (ピッカー主窓) の HWND。picker が作成時に登録し、
    /// 破棄時に 0 へ戻す。自窓ガードの許可対象照合用 (F15)
    pub settings_hwnd: Mutex<i64>,
    /// 色設定ダイアログの HWND (開いている間だけ)。F15 の
    /// 許可対象照合用
    pub color_dialog_hwnd: Mutex<i64>,
    /// 範囲選択オーバーレイの HWND (出ている間だけ)。F15 の
    /// 許可対象照合用 (範囲の囲い直しまで任せるため)
    pub region_overlay_hwnd: Mutex<i64>,
    /// Windows 自動起動の現在状態 (オフ / ユーザー / 管理者、OS 実態を優先)
    pub autostart: Mutex<touchcursor_mcp::autostart::Autostart>,
    /// mcp-shell のワーカー・結果リングバッファ管理
    pub shell_manager: std::sync::Arc<crate::shell_jobs::ShellManager>,
    /// F18: 持ち主入力ロングポーリング (`ask`) の待機キュー・クールダウン管理
    pub ask_queue: std::sync::Arc<touchcursor_mcp::ask::AskQueue>,
}

/// ピンの上限。これを超えたら追加せず状態行で通知する
pub const MAX_PINS: usize = 8;

/// 持ち主がピン留めした 1 件 (逆コールアウト)。座標は画面の
/// 絶対座標で、点指定は w = h = 0。image_png は crop_rect の
/// 切り抜き (ピン配置時点の画面)
#[derive(Clone)]
pub struct UserPin {
    pub id: u32,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub crop_rect: Rect,
    pub image_png: Vec<u8>,
    pub pinned_at: std::time::Instant,
    /// 窓共有時にピンが貼り付く共有窓と、その左上からの相対座標。
    /// 窓が動くと x / y / crop_rect が同じ差分だけ追従する。
    /// 窓共有以外では None (rel_x / rel_y は 0)
    pub anchor_hwnd: Option<i64>,
    pub rel_x: i32,
    pub rel_y: i32,
}

/// UIA 取得 1 回分のスナップショット。ピッカー「UIA」タブの
/// 表がそのまま表示する内容で、行データは RPC が返すものと
/// 同じ (窓一覧は uia::ListRow、要素ツリーは uia::ElementRow)
#[derive(Clone)]
pub struct UiaSnapshot {
    pub kind: uia::AcquireKind,
    pub source: uia::AcquireSource,
    /// 要素ツリーのときの対象窓タイトル (窓一覧では空)
    pub title: String,
    /// 取得時刻 (ローカル時刻 "HH:MM:SS")
    pub time: String,
    /// 窓一覧の行 (kind == WindowList のときだけ中身がある)
    pub list_rows: Vec<uia::ListRow>,
    /// 要素ツリーの行 (kind == ElementTree のときだけ中身がある)
    pub element_rows: Vec<uia::ElementRow>,
    pub truncated: bool,
}

/// ピッカー「UIA」タブの表示状態一式
pub struct UiaViewState {
    /// 表示内容が変わるたびに増える通し番号。GUI のタイマが
    /// 反映済みの番号と比較し、変わっていたら表を作り直す
    pub seq: u64,
    /// 最後に成功した取得 (無ければ None)
    pub snapshot: Option<UiaSnapshot>,
    /// 直近の手動取得の失敗理由 (ラベル表示用)。成功したら消える
    pub fetch_error: Option<String>,
}

impl Shared {
    pub fn shared_rect(&self) -> Option<Rect> {
        let hwnd = *self.shared_hwnd.lock().unwrap();
        hwnd.and_then(win32::window_rect)
    }

    /// 固定矩形で表せる scope (region / monitor) の共有矩形。
    /// それ以外の scope では None
    pub fn fixed_scope_rect(&self) -> Option<Rect> {
        let scope = self.scope.lock().unwrap().clone();
        match scope.as_str() {
            "region" => *self.shared_region.lock().unwrap(),
            "monitor" => *self.shared_monitor.lock().unwrap(),
            _ => None,
        }
    }

    /// 現在の共有範囲を絶対矩形で返す (ピン配置の範囲判定と
    /// クロップのクランプ用)。screen は screenshot と同じ
    /// プライマリ画面全体。共有対象が消えていれば None
    pub fn scope_rect(&self) -> Option<Rect> {
        // match の条件式で MutexGuard を握ったまま
        // fixed_scope_rect() を呼ぶと scope を再ロックして
        // 自己デッドロックする。先に clone して解放する
        let scope = self.scope.lock().unwrap().clone();
        match scope.as_str() {
            "window" => self.shared_rect(),
            "region" => *self.shared_region.lock().unwrap(),
            "monitor" => *self.shared_monitor.lock().unwrap(),
            _ => {
                let (sw, sh) = win32::screen_size();
                Some(Rect { left: 0, top: 0, right: sw, bottom: sh })
            }
        }
    }

    /// ピンのデータを空にする (窓の破棄は GUI スレッド側の
    /// 仕事。ここはデータだけ)。id の連番は戻さない
    pub fn clear_pins_data(&self) {
        self.pins.lock().unwrap().clear();
    }

    /// F15 の許可対象の自窓 HWND 一覧 (設定窓・色設定
    /// ダイアログ・範囲選択オーバーレイ)。未登録 (0) は除く
    pub fn allowed_own_hwnds(&self) -> Vec<i64> {
        [
            *self.settings_hwnd.lock().unwrap(),
            *self.color_dialog_hwnd.lock().unwrap(),
            *self.region_overlay_hwnd.lock().unwrap(),
        ]
        .into_iter()
        .filter(|h| *h != 0)
        .collect()
    }

    /// フォアグラウンド窓へのキー・文字入力を自窓ガードで
    /// 拒否すべきか (F14/F15)。判定の純粋ロジックは lib の
    /// selfguard が担う
    pub fn own_foreground_blocked(&self, hwnd: i64) -> bool {
        touchcursor_mcp::selfguard::own_foreground_blocked(
            win32::is_own_window(hwnd),
            hwnd,
            &self.allowed_own_hwnds(),
            *self.allow_settings_operation.lock().unwrap(),
        )
    }

    /// mouse_down でボタンを押下状態として記録する
    pub fn mark_pressed(&self, button: &str) {
        self.pressed_buttons.lock().unwrap().insert(button.to_string());
    }

    /// ボタンが押下状態なら記録を外して true を返す
    pub fn take_pressed(&self, button: &str) -> bool {
        self.pressed_buttons.lock().unwrap().remove(button)
    }

    /// いずれかのボタンが押下中のままかどうか
    pub fn any_pressed(&self) -> bool {
        !self.pressed_buttons.lock().unwrap().is_empty()
    }

    /// 押下中のまま残っている全ボタンを現在カーソル位置で
    /// 解放して記録をクリアする (M-3)。共有停止時に呼ぶ。
    /// 解放したボタン名を返す (ログ用)
    pub fn release_pressed_buttons(&self) -> Vec<String> {
        let buttons: Vec<String> = self
            .pressed_buttons
            .lock()
            .unwrap()
            .drain()
            .collect();
        for b in &buttons {
            let _ = win32::mouse_up_in_place(b);
        }
        buttons
    }
}

// ---------- アクションログ (コンソール + 「ログ」タブ) ----------

/// ピッカーの「ログ」タブの編集コントロールの HWND。picker が
/// コントロール作成時に登録する。0 の間 (ピッカー作成前) は
/// タブへの出力先が無いので、その分の行はコンソールと履歴
/// だけに出る
pub static LOG_EDIT_HWND: Mutex<isize> = Mutex::new(0);

/// picker が「ログ」タブの編集コントロールを作ったときに登録する
pub fn register_log_edit(hwnd: isize) {
    *LOG_EDIT_HWND.lock().unwrap() = hwnd;
}

/// ログタブへの未反映行のキュー (H-4)。log_line は任意の
/// スレッドから呼ばれるため、編集コントロールへの直接
/// SendMessage はやめ、ここへ積んで GUI スレッドが一括で
/// 追記する (GUI が詰まっても呼び出し側を道連れにしない)。
/// GUI が死んでいる・詰まっている場合に際限なく溜まらない
/// よう上限を設け、超えたら古い行から落とす (コンソールと
/// 履歴バッファには残るので、監査ログ自体は失われない)
static LOG_QUEUE: Mutex<std::collections::VecDeque<String>> =
    Mutex::new(std::collections::VecDeque::new());
const LOG_QUEUE_MAX: usize = 2000;

/// ログキューに未反映行があることを GUI へ知らせる通知
/// (WM_APP + 23)。picker の wnd_proc が受けて drain する
pub const WM_APP_LOG: u32 = 0x8000 + 23;

/// 共有枠フラッシュの依頼通知 (WM_APP + 24、F1)。
/// wparam: FLASH_CAPTURE / FLASH_REFUSAL
pub const WM_APP_FLASH: u32 = 0x8000 + 24;
/// スクショ撮影直後の「カシャッ」(1 回だけ光る)
pub const FLASH_CAPTURE: usize = 1;
/// 拒否・ブロック発生時の 2 回点滅
pub const FLASH_REFUSAL: usize = 2;

/// ツール実行スレッドから共有枠のフラッシュを依頼する (F1)。
/// 実際の描画は GUI スレッド (picker) が行う。ピッカー窓が
/// 無ければ何もしない。撮影後トリガなのでスクショ画像には
/// 映り込まない
/// callout (F9) の依頼通知 (WM_APP + 25)
pub const WM_APP_CALLOUT: u32 = 0x8000 + 25;

#[derive(Clone)]
pub struct CalloutRequest {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub text: String,
    pub duration_ms: u32,
    pub label: String,
    /// 追従先の窓。Some のとき強調枠 (と手動ドラッグしていない
    /// 吹き出し) が窓の平行移動に追従し、最小化で隠れ、窓が
    /// 閉じたらペアごと消える
    pub anchor_hwnd: Option<i64>,
}

static CALLOUT_PENDING: Mutex<Vec<CalloutRequest>> = Mutex::new(Vec::new());

pub fn request_callout(req: CalloutRequest) {
    CALLOUT_PENDING.lock().unwrap().push(req);
    let wake = *LOG_WAKE_HWND.lock().unwrap();
    if wake != 0 {
        let _ = win32::post_message(wake, WM_APP_CALLOUT, 0, 0);
    }
}

pub fn take_callouts() -> Vec<CalloutRequest> {
    std::mem::take(&mut *CALLOUT_PENDING.lock().unwrap())
}

/// ピン窓の全消し依頼通知 (WM_APP + 26)。get_pins の
/// clear=true は HTTP スレッドから来るため、窓の破棄は
/// GUI スレッドへ依頼する (データ側は呼び出し側で消し済み)
pub const WM_APP_PIN_CLEAR: u32 = 0x8000 + 26;

pub fn request_pin_clear() {
    let wake = *LOG_WAKE_HWND.lock().unwrap();
    if wake != 0 {
        let _ = win32::post_message(wake, WM_APP_PIN_CLEAR, 0, 0);
    }
}

/// F18: ask 待機状態の変化を GUI へ知らせる通知 (WM_APP + 27)
pub const WM_APP_ASK_SYNC: u32 = 0x8000 + 27;
/// F18: トースト通知や callout のクリックで入力欄を前面化するための通知 (WM_APP + 28)
pub const WM_APP_ASK_OPEN: u32 = 0x8000 + 28;

/// 現在時刻の UNIX 秒 (取得できなければ 0)
pub fn now_unix_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Clone)]
pub enum AskUiEvent {
    Arrived { owner_id: String, job_id: String, caller: String, question: String },
}

static ASK_UI_EVENTS: Mutex<Vec<AskUiEvent>> = Mutex::new(Vec::new());
static ASK_OPEN_JOBS: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn post_ask_sync() {
    let wake = *LOG_WAKE_HWND.lock().unwrap();
    if wake != 0 {
        let _ = win32::post_message(wake, WM_APP_ASK_SYNC, 0, 0);
    }
}

pub fn request_ask_arrived(owner_id: String, job_id: String, caller: String, question: String) {
    ASK_UI_EVENTS
        .lock()
        .unwrap()
        .push(AskUiEvent::Arrived { owner_id, job_id, caller, question });
    post_ask_sync();
}

pub fn take_ask_ui_events() -> Vec<AskUiEvent> {
    std::mem::take(&mut *ASK_UI_EVENTS.lock().unwrap())
}

pub fn request_ask_open_job(job_id: String) {
    ASK_OPEN_JOBS.lock().unwrap().push(job_id);
    let wake = *LOG_WAKE_HWND.lock().unwrap();
    if wake != 0 {
        let _ = win32::post_message(wake, WM_APP_ASK_OPEN, 0, 0);
    }
}

pub fn take_ask_open_jobs() -> Vec<String> {
    std::mem::take(&mut *ASK_OPEN_JOBS.lock().unwrap())
}

pub fn request_frame_flash(kind: usize) {
    let wake = *LOG_WAKE_HWND.lock().unwrap();
    if wake != 0 {
        let _ = win32::post_message(wake, WM_APP_FLASH, kind, 0);
    }
}

/// 通知先のピッカー主窓 HWND。picker が窓作成時に登録する
static LOG_WAKE_HWND: Mutex<isize> = Mutex::new(0);

/// picker が主窓を作ったときに通知先として登録する。
/// 登録時点でキューに未反映行があれば、その場で 1 回通知
/// しておく (窓生成前の行が次の log_line まで表示されない
/// ままになるのを防ぐ)
pub fn register_log_wake(hwnd: isize) {
    *LOG_WAKE_HWND.lock().unwrap() = hwnd;
    if hwnd != 0
        && !LOG_QUEUE.lock().unwrap().is_empty()
        && !LOG_WAKE_POSTED.swap(true, std::sync::atomic::Ordering::SeqCst)
        && !win32::post_message(hwnd, WM_APP_LOG, 0, 0)
    {
        LOG_WAKE_POSTED.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// picker 主窓の破棄時に通知先とログ欄の登録を外す
/// (消えた窓への誤ポスト・誤書き込みを防ぐ)
pub fn unregister_log_targets() {
    *LOG_WAKE_HWND.lock().unwrap() = 0;
    *LOG_EDIT_HWND.lock().unwrap() = 0;
}

/// 通知が既に投げられているか。行ごとに PostMessage すると
/// ログの連打でメッセージキューを埋めるため、未処理の通知が
/// ある間は投げ直さない。GUI 側は drain の前にこれを下ろす
/// (下ろしてから取り出す順序にすることで、drain 中に積まれた
/// 行も次の通知で必ず拾われる)
static LOG_WAKE_POSTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);



/// キューに積まれた未反映行を全部取り出す (GUI スレッド専用)。
/// 通知済みフラグは取り出しより先に下ろす (上記参照)
pub fn drain_log_queue() -> Vec<String> {
    LOG_WAKE_POSTED.store(false, std::sync::atomic::Ordering::SeqCst);
    LOG_QUEUE.lock().unwrap().drain(..).collect()
}

/// ログ履歴のリングバッファ。コンソールは AllocConsole の
/// たびに真っ新になるため、再表示時に履歴ごと戻すには本体側
/// で保持する必要がある (C10)。上限を超えたら古い行から落とす
pub static LOG_HISTORY: Mutex<std::collections::VecDeque<String>> =
    Mutex::new(std::collections::VecDeque::new());
const LOG_HISTORY_MAX: usize = 500;

/// 保持している履歴の複製を返す。コンソールが新たに割り
/// 当てられた直後の再送用で、書き込み自体は win32 側が
/// CONSOLE_LOCK を保持したまま行う (set_console_visible 参照)
pub fn log_history_snapshot() -> Vec<String> {
    LOG_HISTORY.lock().unwrap().iter().cloned().collect()
}

thread_local! {
    pub static LOG_PREFIX: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub static CALLER_LABEL: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}
pub fn set_caller_label(s: &str) { CALLER_LABEL.with(|c| *c.borrow_mut() = s.to_string()); }
pub fn caller_label() -> String { CALLER_LABEL.with(|c| c.borrow().clone()) }
pub fn set_log_prefix_mcp(on: bool) { LOG_PREFIX.with(|c| c.set(on)); }

/// 時刻 (ローカル) つきで 1 行出す。持ち主が自分の PC で
/// 「何をされたか」を後から追えるようにするための監査ログ
/// (v0.2.1)。行き先は 3 つ: コンソール (割り当てられている
/// ときだけ WriteConsoleW で書く)、履歴バッファ (コンソール
/// 再表示時の再送用)、ピッカーの「ログ」タブ。タブ側は
/// 直接書かず、キューへ積んで GUI スレッドへ通知するだけに
/// する (H-4: 任意スレッドからの SendMessage は GUI が
/// 詰まると呼び出し側ごと止まるため)。起動バナーと
/// listening 行はタブにも出すため、表示をコントロール登録
/// 後に寄せてある (picker の作成部と run_server を参照)。
/// それ以外の作成前の行はコンソールと履歴だけに出る
pub fn log_line(msg: &str) {
    let msg = if LOG_PREFIX.with(|c| c.get()) { format!("[Bearer] {}", msg) } else { msg.to_string() };
    let msg = &msg;
    let line = format!("[{}] {}", win32::local_time_hms(), msg);
    win32::console_write_line(&line);
    {
        let mut hist = LOG_HISTORY.lock().unwrap();
        hist.push_back(line.clone());
        while hist.len() > LOG_HISTORY_MAX {
            hist.pop_front();
        }
    }
    {
        let mut queue = LOG_QUEUE.lock().unwrap();
        queue.push_back(line);
        while queue.len() > LOG_QUEUE_MAX {
            queue.pop_front();
        }
    }
    let wake = *LOG_WAKE_HWND.lock().unwrap();
    if wake != 0
        && !LOG_WAKE_POSTED.swap(true, std::sync::atomic::Ordering::SeqCst)
    {
        // 通知に失敗したらフラグを戻し、次の行で投げ直せる
        // ようにする (キュー自体は残っている)
        if !win32::post_message(wake, WM_APP_LOG, 0, 0) {
            LOG_WAKE_POSTED.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

/// ログタブのテキストが上限を超えたら、古い方を行境界で
/// 切り落とす (際限なく大きくならないための衛生管理)。
/// 文字数 (UTF-16 単位) で安く当たりを付けてから全文を取り、
/// 実際の切り落とし判定は lib の logtext がバイト数で行う
pub fn trim_log_edit(edit: isize) {
    if (win32::edit_text_len(edit) as usize).saturating_mul(2) <= logtext::MAX_LOG_TEXT_BYTES {
        return;
    }
    let text = win32::edit_text(edit);
    let kept = logtext::trim_oldest(&text, logtext::MAX_LOG_TEXT_BYTES, logtext::TRIM_DROP_BYTES);
    if kept.len() != text.len() {
        win32::set_edit_text(edit, kept);
    }
}

/// ログを 1 行に収めるため改行をエスケープする (type_text 用)
pub fn one_line(s: &str) -> String {
    s.replace('\r', "\\r").replace('\n', "\\n")
}
