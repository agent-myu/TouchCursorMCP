//! 設定 (ini) の読み込みと書き戻し。

use touchcursor_mcp::authledger::{self, KeyEntry, Ledger};
use touchcursor_mcp::frame;
use touchcursor_mcp::hotkey;
use touchcursor_mcp::ini;
use touchcursor_mcp::netprofile;
use touchcursor_mcp::scope;
use touchcursor_mcp::uia;


// ---------- 設定 ----------

pub struct Config {
    pub bind: String,
    pub port: u16,
    pub keys: Vec<KeyEntry>,
    /// 枠（共有中の実線枠／プレビュー枠）の色 (COLORREF)
    pub frame_color: u32,
    pub callout_color: u32,
    pub callout_bg: u32,
    pub callout_text: u32,
    /// 吹き出し強調枠の太さ (物理ピクセル、既定3)
    pub callout_frame_width: i32,
    /// 枠の太さ (物理ピクセル)
    pub frame_width: i32,
    /// 前回共有した範囲 (ピッカーの初期選択と自動開始の対象)
    pub last_scope: Option<scope::SavedScope>,
    /// 起動時に前回の範囲で共有を自動開始するか (既定オフ)
    pub auto_start_scope: bool,
    /// Windows ログオン時の自動起動 (off / user / admin)
    pub autostart: touchcursor_mcp::autostart::Autostart,
    /// UI Automation の読み取り (ui_list / ui_detail) を有効にするか
    /// (既定オフ。ピッカーのチェックボックスで持ち主が切り替える)
    pub uia_enabled: bool,
    /// UI Automation の操作 (ui_invoke) も有効にするか (既定オフ。
    /// 読み取りとは別のチェックボックスで、uia_enabled がオンの
    /// ときだけ効く)
    pub uia_invoke_enabled: bool,
    /// 最小化中の窓の前面化を許可するか (既定オフ。
    /// 範囲 / モニタ scope で、最小化窓への restore
    /// (ui_invoke) だけを許可する。一覧への表示もこの設定が
    /// オンなときだけ行い (M-1)、中身の読み取りや通常の
    /// 操作は最小化中は許可しない。読み取りとは別のチェック
    /// ボックスで、uia_enabled がオンのときだけ効く)
    pub uia_include_minimized: bool,
    /// コンソール窓 (アクションログの表示先) を表示するか
    /// (既定オン。ピッカーのチェックボックスで持ち主が切り替え、
    /// オフでも窓を隠すだけでログ出力自体は止まらない)
    pub show_console: bool,
    /// 公開口（標準MCPクライアント用）を有効にするか
    /// (既定オフ)。有効なときだけ、標準口とは別に 127.0.0.1 の
    /// 公開口でも待ち受ける。ピッカーの「認証」タブで
    /// 持ち主が切り替え、反映は再起動後
    pub public_enabled: bool,
    /// 公開口のポート番号 (既定 8378)
    pub public_port: u16,
    /// 名前付き Bearer トークン (台帳から読み込む)
    pub tokens: Vec<touchcursor_mcp::authledger::TokenEntry>,
    /// クリップボード読み取り (clipboard_read) を有効にするか
    /// (既定オフ、F4)。クリップボードには秘密情報が入り得る
    /// ため、UIA と同じくピッカーのチェックでオプトインする
    pub clipboard_read_enabled: bool,
    /// クリップボード書き込み (clipboard_write) を有効に
    /// するか (既定オフ、F4)。読み取りとは別トグル
    pub clipboard_write_enabled: bool,
    /// 物理キルスイッチのホットキー (F2、既定 shift+f1)。
    /// 共有中だけ登録され、押すと即座に共有を止める。ini の
    /// kill_hotkey で変更でき、空にすれば無効。反映は再起動後
    pub kill_hotkey: String,
    /// ピン留め (逆コールアウト) のホットキー (既定 shift+f2)。
    /// 共有中だけ登録され、押すとピン配置モードに入る。ini の
    /// pin_hotkey で変更でき、空にすれば無効
    pub pin_hotkey: String,
    /// アップデート確認で RC 版 (prerelease) も対象にするか
    /// (既定オフ)。オフの間は releases/latest (正式版のみ)
    pub update_include_rc: bool,
    pub callout_in_capture: bool,
    /// ask 入力ダイアログをキャプチャに含めるか (既定 false = WDA_EXCLUDEFROMCAPTURE で除外)
    pub ask_in_capture: bool,
    /// トレイメニューに「共有を止める」を出すか (既定オン、
    /// 操作タブで切り替え)
    pub tray_show_stop: bool,
    /// トレイメニューに「ピンを追加」を出すか
    /// (既定オン、操作タブで切り替え)
    pub tray_show_pin: bool,
    /// 操作盤 (操作タブ) の追加ホットキー。
    /// start / clear は既定なし (誤爆回避)、region は
    /// shift+f3、capture は shift+f4、open は shift+f5。空で無効
    pub start_hotkey: String,
    pub region_hotkey: String,
    pub capture_hotkey: String,
    pub clear_hotkey: String,
    /// 「共有の設定を開く」ホットキー (既定 shift+f5)
    pub open_hotkey: String,
    /// ×で閉じたらトレイに常駐するか (既定オフ。
    /// 単独モードでのみ効く)
    pub close_to_tray: bool,
    /// トレイメニューの項目表示 (操作タブ、既定オン)
    pub tray_show_start: bool,
    pub tray_show_region: bool,
    pub tray_show_clear: bool,
    pub tray_show_capture: bool,
    pub tray_show_uia_read: bool,
    pub tray_show_uia_invoke: bool,
    pub tray_show_uia_minimized: bool,
    pub tray_show_log: bool,
    /// 設定画面のエージェント操作を許すか (既定オフ、F15)。
    /// オン中は自窓ガードを設定窓等に対して解除するが、
    /// 承認ダイアログは常時拒否のままで、資格情報まわりの
    /// ボタンは無効化される
    pub allow_settings_operation: bool,
}

pub fn exe_dir() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}

pub const DEFAULT_INI: &str = "\
# TouchCursorMCP settings - this file is managed by TouchCursorMCP itself.
# You normally never need to edit it. Registered keys and named
# token hashes live in TouchCursorMCP.json next to this file.
# bind: 0.0.0.0 (all interfaces). Set to 127.0.0.1 for local only, or to
# this machine's Tailscale address to restrict listening to the tailnet.
bind=0.0.0.0
port=8377
# frame_color (RRGGBB hex) and frame_width (1-10 px) set the colour
# and thickness of the sharing frame and the preview frame. Both are
# editable from the sharing window.
frame_color=FF0000
frame_width=4
# callout_color (RRGGBB hex) is the callout accent colour.
callout_color=0078D7
callout_bg=282828
callout_text=FFFFFF
callout_frame_width=3
# last_scope* records the scope most recently shared, written by the
# TouchCursorMCP itself. The picker opens with it pre-selected.
# auto_start_scope=1 additionally begins sharing with it at launch;
# the default 0 never auto-starts (sharing always begins from the
# picker button).
last_scope=
last_scope_window_title=
last_scope_rect=
last_scope_monitor_index=
auto_start_scope=0
# Windows logon autostart: off / user (HKCU Run) / admin (Task Scheduler).
autostart=off
# uia_enabled=1 lets operators read UI Automation element trees
# (ui_list / ui_detail). The trees include elements that are not
# visible on screen (covered or scrolled out). Default 0; toggled
# from the sharing window, never by editing this file.
uia_enabled=0
# uia_invoke_enabled=1 additionally lets operators ACT on elements
# via UI Automation patterns (ui_invoke), bypassing the pixel
# input path entirely - covered and off-screen elements can be
# actuated. Only takes effect while uia_enabled is also on.
# Default 0; toggled from the sharing window.
uia_invoke_enabled=0
# uia_include_minimized=1 allows bringing minimized windows to
# the front (the ui_invoke restore action) in region / monitor
# scope - nothing more: their contents stay off-limits while
# minimized. Minimized windows are always listed there either
# way; this setting only gates the restore. Default 0. Only
# takes effect while uia_enabled is also on. Toggled from the
# sharing window.
uia_include_minimized=0
# show_console controls the console window (the action
# log's display), applied at startup and toggled from the
# sharing window's Log tab. The app is a Windows-subsystem
# exe, so no console exists until one is allocated: 1
# allocates a console (the in-memory log history is
# replayed into it), 0 frees it. Logging keeps flowing to
# the history and the Log tab either way. Default 1 (shown).
show_console=1
# Public listener for standard MCP clients. When
# public_enabled=1 TouchCursorMCP additionally listens on
# 127.0.0.1:public_port (loopback only; expose it via
# `tailscale serve`, or `tailscale funnel` if a client outside
# the tailnet needs it). Every request there must authenticate
# with Authorization: Bearer <token> (a named token issued in
# the sharing window, or an OAuth 2.1 access token). Pairing is
# never accepted there. Only the tokens' SHA-256 hashes are
# kept in TouchCursorMCP.json; the tokens themselves are never
# stored.
# Toggled from the sharing window; applied at startup.
public_enabled=0
public_port=8378
# clipboard_read_enabled / clipboard_write_enabled (default 0)
# let operators read / write the clipboard (clipboard_read /
# clipboard_write). The clipboard may hold secrets, so both
# are opt-in from the sharing window's Settings tab, toggled
# separately. Writing with secure=true additionally excludes
# the content from clipboard history and cloud sync.
clipboard_read_enabled=0
clipboard_write_enabled=0
# kill_hotkey is the owner's emergency stop: registered at
# all times; pressing it while sharing stops sharing immediately (held buttons are
# released, in-flight typing aborts). Default shift+f1;
# set e.g. kill_hotkey=ctrl+alt+pause, or leave it empty
# to disable. Applied at startup.
kill_hotkey=shift+f1
# pin_hotkey starts pin placement (reverse callout) while
# sharing (registered at all times, inert otherwise): click a point or drag a rectangle inside the shared
# scope and it is pinned for the operator to fetch with
# get_pins. Default shift+f2; empty disables.
pin_hotkey=shift+f2
# update_include_rc=1 makes the update check consider RC
# (prerelease) builds too, via the releases Atom feed.
# Default 0:
# only stable releases (releases/latest) are offered.
update_include_rc=0
# callout_in_capture=1 makes callouts visible in screenshots
callout_in_capture=0
# ask_in_capture=1 makes the ask reply dialog visible in screenshots (and OS capture tools)
ask_in_capture=0
# tray_show_stop / tray_show_pin (default 1) control whether
# the tray menu shows the stop / pin entries. Toggled from
# the Operation tab; the open-settings/exit entries always show.
tray_show_stop=1
tray_show_pin=1
# Operation-centre hotkeys (Operation tab). start_hotkey and
# clear_hotkey default to empty (disabled, to avoid accidental
# sharing); region_hotkey (re-draw / select-and-start) defaults
# to shift+f3 and capture_hotkey (toggle callout_in_capture)
# to shift+f4; open_hotkey (bring the settings window to the
# front) defaults to shift+f5. All are registered at all
# times, not only while sharing. Empty disables.
start_hotkey=
region_hotkey=shift+f3
capture_hotkey=shift+f4
clear_hotkey=
open_hotkey=shift+f5
# close_to_tray=1 makes the window close button hide the
# picker to the tray instead of exiting (standalone mode
# only; exit stays on the tray menu). Default 0.
close_to_tray=0
# tray_show_* (default 1) control which entries the tray
# menu's per-tab submenus show. Toggled from the Operation tab.
tray_show_start=1
tray_show_region=1
tray_show_clear=1
tray_show_capture=1
tray_show_uia_read=1
tray_show_uia_invoke=1
tray_show_uia_minimized=1
tray_show_log=1
# allow_settings_operation=1 lets operators drive the settings
# window itself (sharing scope, UIA / clipboard permissions,
# public listener toggle, ...), lifting the self-window guard
# for the settings window, the colour dialog and the region
# selection overlay, including points outside the sharing
# scope. Approval dialogs (pairing / OAuth) stay refused at
# all times, and while this is on the credential buttons
# (manual key registration / deletion, named token issue /
# deletion, pairing arming) are disabled in the window.
# Default 0; toggled from the Settings tab.
allow_settings_operation=0
";

pub fn load_config() -> Config {
    let path = exe_dir().join("TouchCursorMCP.ini");
    if !path.exists() {
        let _ = std::fs::write(&path, DEFAULT_INI);
        // この時点ではコンソールがまだ無いので、log_line 経由で
        // 履歴バッファへ残す (割り当て直後に再送されて見える)
        crate::state::log_line(&format!("wrote default ini: {}", path.display()));
    }
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let mut cfg = Config {
        bind: "0.0.0.0".into(),
        port: 8377,
        keys: Vec::new(),
        frame_color: frame::DEFAULT_FRAME_COLOR,
        callout_color: 0x00D77800,
        callout_bg: 0x00282828,
        callout_text: 0x00FFFFFF,
        callout_frame_width: 3,
        frame_width: frame::DEFAULT_FRAME_WIDTH,
        last_scope: None,
        auto_start_scope: false,
        autostart: touchcursor_mcp::autostart::Autostart::Off,
        uia_enabled: false,
        uia_invoke_enabled: false,
        uia_include_minimized: false,
        show_console: true,
        public_enabled: false,
        public_port: netprofile::DEFAULT_PUBLIC_PORT,
        tokens: Vec::new(),
        clipboard_read_enabled: false,
        clipboard_write_enabled: false,
        kill_hotkey: hotkey::DEFAULT_KILL_HOTKEY.to_string(),
        pin_hotkey: hotkey::DEFAULT_PIN_HOTKEY.to_string(),
        update_include_rc: false,
        callout_in_capture: false,
        ask_in_capture: false,
        tray_show_stop: true,
        tray_show_pin: true,
        start_hotkey: String::new(),
        region_hotkey: hotkey::DEFAULT_REGION_HOTKEY.to_string(),
        capture_hotkey: hotkey::DEFAULT_CAPTURE_HOTKEY.to_string(),
        clear_hotkey: String::new(),
        open_hotkey: hotkey::DEFAULT_OPEN_HOTKEY.to_string(),
        close_to_tray: false,
        tray_show_start: true,
        tray_show_region: true,
        tray_show_clear: true,
        tray_show_capture: true,
        tray_show_uia_read: true,
        tray_show_uia_invoke: true,
        tray_show_uia_minimized: true,
        tray_show_log: true,
        allow_settings_operation: false,
    };
    // 前回範囲は複数行に分かれているので、生の値を集めてから
    // 最後に組み立てる (組み立て規則は lib の scope が担う)
    let mut last_kind: Option<String> = None;
    let mut last_title: Option<String> = None;
    let mut last_rect: Option<String> = None;
    let mut last_monitor: Option<String> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        match k.trim() {
            "bind" => cfg.bind = v.trim().to_string(),
            "port" => cfg.port = v.trim().parse().unwrap_or(8377),
            // authorized_keys は台帳 (TouchCursorMCP.json) へ移行済み。
            // ini の行は残っていても読み込まない (C7)
            "authorized_keys" => {}
            // 不正な値は既定にフォールバックする (パース規則は lib 側)
            "frame_color" => {
                if let Some(c) = frame::parse_frame_color(v) {
                    cfg.frame_color = c;
                }
            }
            "callout_color" => {
                if let Some(c) = frame::parse_frame_color(v) {
                    cfg.callout_color = c;
                }
            }
            "callout_bg" => {
                if let Some(c) = frame::parse_frame_color(v) {
                    cfg.callout_bg = c;
                }
            }
            "callout_text" => {
                if let Some(c) = frame::parse_frame_color(v) {
                    cfg.callout_text = c;
                }
            }
            "callout_frame_width" => {
                if let Some(w) = frame::parse_frame_width(v) {
                    cfg.callout_frame_width = w;
                }
            }
            "frame_width" => {
                if let Some(w) = frame::parse_frame_width(v) {
                    cfg.frame_width = w;
                }
            }
            "last_scope" => last_kind = Some(v.trim().to_string()),
            // タイトルは前後の空白も含めてそのまま保持する
            // ('=' を含むタイトルも、最初の '=' で割るので残る)
            "last_scope_window_title" => last_title = Some(v.to_string()),
            "last_scope_rect" => last_rect = Some(v.trim().to_string()),
            "last_scope_monitor_index" => last_monitor = Some(v.trim().to_string()),
            "auto_start_scope" => cfg.auto_start_scope = scope::parse_auto_start(v),
            "autostart" => cfg.autostart = touchcursor_mcp::autostart::parse_autostart(v),
            "uia_enabled" => cfg.uia_enabled = uia::parse_uia_flag(v),
            "uia_invoke_enabled" => cfg.uia_invoke_enabled = uia::parse_uia_flag(v),
            "uia_include_minimized" => cfg.uia_include_minimized = uia::parse_uia_flag(v),
            // 既定がオンのフラグなので、明示的な 0 のときだけ
            // オフにする (行が無い旧 ini でも従来どおり表示する)
            "show_console" => cfg.show_console = v.trim() != "0",
            "public_enabled" => cfg.public_enabled = netprofile::parse_public_enabled(v),
            "public_port" => cfg.public_port = netprofile::parse_public_port(v),
            "clipboard_read_enabled" => cfg.clipboard_read_enabled = uia::parse_uia_flag(v),
            "clipboard_write_enabled" => cfg.clipboard_write_enabled = uia::parse_uia_flag(v),
            "kill_hotkey" => cfg.kill_hotkey = v.trim().to_string(),
            "pin_hotkey" => cfg.pin_hotkey = v.trim().to_string(),
            "update_include_rc" => cfg.update_include_rc = uia::parse_uia_flag(v),
            "callout_in_capture" => cfg.callout_in_capture = uia::parse_uia_flag(v),
            "ask_in_capture" => cfg.ask_in_capture = uia::parse_uia_flag(v),
            // 既定オン: 明示的な 0 のときだけオフ (旧 ini 互換)
            "tray_show_stop" => cfg.tray_show_stop = v.trim() != "0",
            "tray_show_pin" => cfg.tray_show_pin = v.trim() != "0",
            "start_hotkey" => cfg.start_hotkey = v.trim().to_string(),
            "region_hotkey" => cfg.region_hotkey = v.trim().to_string(),
            "capture_hotkey" => cfg.capture_hotkey = v.trim().to_string(),
            "clear_hotkey" => cfg.clear_hotkey = v.trim().to_string(),
            "open_hotkey" => cfg.open_hotkey = v.trim().to_string(),
            "close_to_tray" => cfg.close_to_tray = uia::parse_uia_flag(v),
            "tray_show_start" => cfg.tray_show_start = v.trim() != "0",
            "tray_show_region" => cfg.tray_show_region = v.trim() != "0",
            "tray_show_clear" => cfg.tray_show_clear = v.trim() != "0",
            "tray_show_capture" => cfg.tray_show_capture = v.trim() != "0",
            "tray_show_uia_read" => cfg.tray_show_uia_read = v.trim() != "0",
            "tray_show_uia_invoke" => cfg.tray_show_uia_invoke = v.trim() != "0",
            "tray_show_uia_minimized" => cfg.tray_show_uia_minimized = v.trim() != "0",
            "tray_show_log" => cfg.tray_show_log = v.trim() != "0",
            "allow_settings_operation" => {
                cfg.allow_settings_operation = uia::parse_uia_flag(v)
            }
            _ => {}
        }
    }
    let ledger = load_ledger();
    cfg.keys = ledger.keys;
    cfg.tokens = ledger.tokens;
    cfg.last_scope = scope::build_saved_scope(
        last_kind.as_deref(),
        last_title.as_deref(),
        last_rect.as_deref(),
        last_monitor.as_deref(),
    );
    cfg
}

/// ini 書き戻しの排他。persist_* は「現在の ini を読む → 対象行を
/// 差し替える → 一時ファイル経由で書き戻す」という read-modify-write
/// なので、HTTP スレッド (ペアリング承認時の persist_keys) と
/// GUI スレッド (ピッカーの設定変更) が同時に走ると、固定名の
/// 一時ファイルの競合や、後勝ちで相手の変更を消す事故が起き得る。
/// 読み込みから書き戻しまでをこのロックで囲んで直列化する。
/// persist_* 同士は互いを呼ばないので、ロックの再入は起きない
static INI_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// ini への書き戻しを一時ファイル経由にする (書いている途中で
/// 落ちても、ini が壊れた状態で残らないように)。同じフォルダの
/// 一時ファイルへ書き切ってから置き換える。置き換えの
/// std::fs::rename は Windows では MoveFileEx の
/// REPLACE_EXISTING に当たる。失敗したら一時ファイルを消す
/// (呼び出し側は従来どおり結果を見ない)
pub fn write_atomic(path: &std::path::Path, content: &str, tmp_ext: &str) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension(tmp_ext);
    let result = (|| -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(content.as_bytes())?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

fn write_ini(path: &std::path::Path, content: &str) {
    if let Err(e) = write_atomic(path, content, "ini.tmp") {
        crate::state::log_line(&format!("ini write failed: {}", e));
    }
}

/// ini へ (キー, 値) の更新を書き戻す共通処理 (A2)。
/// INI_LOCK の下で読み→差し替え (lib ini::apply_updates) →
/// 原子的に書き換える。他の行はそのまま残り、対象キーが
/// 無ければ末尾に足される
fn persist_ini_updates(updates: &[(&str, String)]) {
    let _ini_guard = INI_LOCK.lock().unwrap();
    let path = exe_dir().join("TouchCursorMCP.ini");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|_| DEFAULT_INI.to_string());
    write_ini(&path, &ini::apply_updates(&text, updates));
}

/// 認証台帳 (TouchCursorMCP.json) を読み込む。無ければ見本
/// エントリ入りの初期内容で作成する。壊れていたら鍵なしで
/// 起動せず止める (認証が空になる事故防止)
fn load_ledger() -> Ledger {
    let path = exe_dir().join("TouchCursorMCP.json");
    if !path.exists() {
        let _ = std::fs::write(&path, authledger::default_text());
        crate::state::log_line(&format!("wrote default ledger: {}", path.display()));
        return Ledger::default();
    }
    let fail = |e: String| -> ! {
        crate::win32::message_box(
            &format!(
                "TouchCursorMCP.json を読み込めませんでした。\n{}\n\n{}",
                path.display(),
                e
            ),
            "TouchCursorMCP",
        );
        std::process::exit(1);
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => fail(e.to_string()),
    };
    match authledger::parse(&text) {
        Ok(l) => l,
        Err(e) => fail(e),
    }
}

/// 認証台帳へ書き戻す (ペアリング承認・鍵削除・手動登録・
/// 名前付きトークン発行/削除時)。INI_LOCK を共用して直列化し、
/// 一時ファイル経由で原子的に置き換える
pub fn persist_auth(keys: &[KeyEntry], tokens: &[touchcursor_mcp::authledger::TokenEntry]) -> bool {
    let _guard = INI_LOCK.lock().unwrap();
    let path = exe_dir().join("TouchCursorMCP.json");
    let ledger = Ledger {
        keys: keys.to_vec(),
        tokens: tokens.to_vec(),
    };
    match write_atomic(&path, &authledger::serialize(&ledger), "json.tmp") {
        Ok(()) => true,
        Err(e) => {
            crate::state::log_line(&format!("ledger write failed: {}", e));
            false
        }
    }
}

/// 枠の色と太さを ini に書き戻す (ピッカーでの変更時)
pub fn persist_callout_colors(color: u32, bg: u32, text: u32, width: i32) {
    persist_ini_updates(&[
        ("callout_color", frame::format_frame_color(color)),
        ("callout_bg", frame::format_frame_color(bg)),
        ("callout_text", frame::format_frame_color(text)),
        ("callout_frame_width", width.to_string()),
    ]);
}

pub fn persist_frame_settings(color: u32, width: i32) {
    persist_ini_updates(&[
        ("frame_color", frame::format_frame_color(color)),
        ("frame_width", width.to_string()),
    ]);
}

/// 前回範囲と自動開始の有効/無効を ini に書き戻す (共有開始時と
/// チェックボックスの変更時)
pub fn persist_scope_settings(saved: Option<&scope::SavedScope>, auto_start: bool) {
    let (kind, title, rect, monitor) = match saved {
        Some(s) => (
            s.kind.clone(),
            // 窓タイトルの改行で ini の行構造を壊させない (M-6)
            scope::strip_line_breaks(&s.window_title),
            s.rect.map(scope::format_rect).unwrap_or_default(),
            if s.monitor_index > 0 {
                s.monitor_index.to_string()
            } else {
                String::new()
            },
        ),
        None => (String::new(), String::new(), String::new(), String::new()),
    };
    persist_ini_updates(&[
        ("last_scope", kind),
        ("last_scope_window_title", title),
        ("last_scope_rect", rect),
        ("last_scope_monitor_index", monitor),
        (
            "auto_start_scope",
            if auto_start { "1".to_string() } else { "0".to_string() },
        ),
    ]);
}

/// 公開口の設定 (有効/無効とポート) を ini に書き戻す
/// (ピッカーでの変更時)
pub fn persist_bind_port(bind: &str, port: u16) {
    persist_ini_updates(&[("bind", bind.to_string()), ("port", port.to_string())]);
}

pub fn persist_public_settings(enabled: bool, port: u16) {
    persist_ini_updates(&[
        (
            "public_enabled",
            if enabled { "1".to_string() } else { "0".to_string() },
        ),
        ("public_port", port.to_string()),
    ]);
}

/// 操作盤ホットキー 1 件を ini に書き戻す (キー設定 UI)。
/// 空文字列は無効
pub fn persist_hotkey(key: &str, spec: &str) {
    persist_ini_updates(&[(key, spec.to_string())]);
}

/// 有効/無効フラグ 1 行を ini に書き戻す (ピッカーでのチェック
/// 変更時。uia_enabled / uia_invoke_enabled / show_console が共用)
pub fn persist_bool_flag(key: &str, on: bool) {
    persist_ini_updates(&[(key, if on { "1".to_string() } else { "0".to_string() })]);
}

static SHELL_INI_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// mcp-shell.ini のファイルパス
pub fn shell_ini_path() -> std::path::PathBuf {
    exe_dir().join("mcp-shell.ini")
}

/// mcp-shell.ini を読み込む。無ければ既定内容で作成する。
pub fn load_shell_config() -> touchcursor_mcp::shell::ShellConfig {
    let _guard = SHELL_INI_LOCK.lock().unwrap();
    let path = shell_ini_path();
    if !path.exists() {
        let _ = std::fs::write(&path, touchcursor_mcp::shell::DEFAULT_SHELL_INI);
        crate::state::log_line(&format!("wrote default shell ini: {}", path.display()));
    }
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    touchcursor_mcp::shell::parse_shell_ini(&text)
}

/// mcp-shell.ini を再読込し、読み込み時点のメタデータスタンプと組で返す (#46)。
/// SHELL_INI_LOCK 下で stat + read を行うため、読込直後の外部編集を取りこぼさない。
pub fn reload_shell_config_if_present(
) -> Option<(touchcursor_mcp::shell::ShellConfig, Option<(Option<std::time::SystemTime>, u64)>)> {
    let _guard = SHELL_INI_LOCK.lock().unwrap();
    let path = shell_ini_path();
    let stamp = std::fs::metadata(&path)
        .ok()
        .map(|m| (m.modified().ok(), m.len()));
    let text = std::fs::read_to_string(&path).ok()?;
    Some((touchcursor_mcp::shell::parse_shell_ini(&text), stamp))
}

/// コマンド実行の全体スイッチ (`shell_enabled`) を mcp-shell.ini に書き戻す (#42)。
pub fn persist_shell_enabled(enabled: bool) {
    let _guard = SHELL_INI_LOCK.lock().unwrap();
    let path = shell_ini_path();
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| touchcursor_mcp::shell::DEFAULT_SHELL_INI.to_string());
    let val = if enabled { "1".to_string() } else { "0".to_string() };
    write_ini(&path, &ini::apply_updates(&text, &[("shell_enabled", val)]));
}

pub fn persist_autostart(mode: touchcursor_mcp::autostart::Autostart) {
    persist_ini_updates(&[("autostart", mode.as_str().to_string())]);
}

pub fn persist_shell_local_shell(shell: &str) {
    let _guard = SHELL_INI_LOCK.lock().unwrap();
    let path = exe_dir().join("mcp-shell.ini");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| touchcursor_mcp::shell::DEFAULT_SHELL_INI.to_string());
    write_ini(&path, &ini::apply_updates(&text, &[("local_shell", shell.to_string())]));
}

pub fn persist_shell_users(users: &[touchcursor_mcp::shell::ShellUserEntry]) {
    let _guard = SHELL_INI_LOCK.lock().unwrap();
    let path = exe_dir().join("mcp-shell.ini");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| touchcursor_mcp::shell::DEFAULT_SHELL_INI.to_string());
    let updated = touchcursor_mcp::shell::apply_shell_users_to_ini(&text, users);
    write_ini(&path, &updated);
}
