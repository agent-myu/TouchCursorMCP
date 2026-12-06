//! TouchCursorMCP: myu がこの PC を見て操作するための橋。
//! HTTP で MCP の最小サブセット (JSON-RPC) を話し、公開鍵認証で守る。

mod uia_client;
mod win32;

use touchcursor_mcp::auth;
use touchcursor_mcp::batch;
use touchcursor_mcp::capture;
use touchcursor_mcp::frame;
use touchcursor_mcp::ime;
use touchcursor_mcp::logtext;
use touchcursor_mcp::pointer;
use touchcursor_mcp::scope;
use touchcursor_mcp::uia;

use base64::{engine::general_purpose::STANDARD, Engine};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use win32::Rect;

// ---------- 設定 ----------

struct Config {
    bind: String,
    port: u16,
    keys: Vec<ed25519_dalek::VerifyingKey>,
    /// 枠（共有中の実線枠／プレビュー枠）の色 (COLORREF)
    frame_color: u32,
    /// 枠の太さ (物理ピクセル)
    frame_width: i32,
    /// 前回共有した範囲 (ピッカーの初期選択と自動開始の対象)
    last_scope: Option<scope::SavedScope>,
    /// 起動時に前回の範囲で共有を自動開始するか (既定オフ)
    auto_start_scope: bool,
    /// UI Automation の読み取り (ui_list / ui_detail) を有効にするか
    /// (既定オフ。ピッカーのチェックボックスで持ち主が切り替える)
    uia_enabled: bool,
    /// UI Automation の操作 (ui_invoke) も有効にするか (既定オフ。
    /// 読み取りとは別のチェックボックスで、uia_enabled がオンの
    /// ときだけ効く)
    uia_invoke_enabled: bool,
    /// コンソール窓 (アクションログの表示先) を表示するか
    /// (既定オン。ピッカーのチェックボックスで持ち主が切り替え、
    /// オフでも窓を隠すだけでログ出力自体は止まらない)
    show_console: bool,
}

fn exe_dir() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}

const DEFAULT_INI: &str = "\
# TouchCursorMCP settings - this file is managed by TouchCursorMCP itself.
# You normally never need to edit it: authorized_keys is written for you
# when you approve a pairing in the TouchCursorMCP window.
# bind: 0.0.0.0 (all interfaces). Set to 127.0.0.1 for local only, or to
# this machine's Tailscale address to restrict listening to the tailnet.
bind=0.0.0.0
port=8377
# authorized_keys: comma-separated Ed25519 public keys (base64, 32 bytes each)
authorized_keys=
# frame_color (RRGGBB hex) and frame_width (1-10 px) set the colour
# and thickness of the sharing frame and the preview frame. Both are
# editable from the sharing window.
frame_color=FF0000
frame_width=4
# last_scope* records the scope most recently shared, written by the
# bridge itself. The picker opens with it pre-selected.
# auto_start_scope=1 additionally begins sharing with it at launch;
# the default 0 never auto-starts (sharing always begins from the
# picker button).
last_scope=
last_scope_window_title=
last_scope_rect=
last_scope_monitor_index=
auto_start_scope=0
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
# show_console=0 hides the console window, applied at
# startup. Toggled from the sharing window's Log tab. The
# console is only hidden, never detached: logging keeps
# flowing and its history is intact when the window is
# shown again. Default 1 (shown).
show_console=1
";

fn load_config() -> Config {
    let path = exe_dir().join("TouchCursorMCP.ini");
    if !path.exists() {
        let _ = std::fs::write(&path, DEFAULT_INI);
        println!("[TouchCursorMCP] wrote default ini: {}", path.display());
    }
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let mut cfg = Config {
        bind: "0.0.0.0".into(),
        port: 8377,
        keys: Vec::new(),
        frame_color: frame::DEFAULT_FRAME_COLOR,
        frame_width: frame::DEFAULT_FRAME_WIDTH,
        last_scope: None,
        auto_start_scope: false,
        uia_enabled: false,
        uia_invoke_enabled: false,
        show_console: true,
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
            "authorized_keys" => cfg.keys = auth::parse_keys(v),
            // 不正な値は既定にフォールバックする (パース規則は lib 側)
            "frame_color" => {
                if let Some(c) = frame::parse_frame_color(v) {
                    cfg.frame_color = c;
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
            "uia_enabled" => cfg.uia_enabled = uia::parse_uia_flag(v),
            "uia_invoke_enabled" => cfg.uia_invoke_enabled = uia::parse_uia_flag(v),
            // 既定がオンのフラグなので、明示的な 0 のときだけ
            // オフにする (行が無い旧 ini でも従来どおり表示する)
            "show_console" => cfg.show_console = v.trim() != "0",
            _ => {}
        }
    }
    cfg.last_scope = scope::build_saved_scope(
        last_kind.as_deref(),
        last_title.as_deref(),
        last_rect.as_deref(),
        last_monitor.as_deref(),
    );
    cfg
}

/// 登録済み鍵を ini に書き戻す (ペアリング承認時)。
/// bind / port など他の行はそのまま残し、authorized_keys 行だけ差し替える
fn persist_keys(keys: &[ed25519_dalek::VerifyingKey]) {
    let path = exe_dir().join("TouchCursorMCP.ini");
    let line = format!(
        "authorized_keys={}",
        keys.iter()
            .map(|k| STANDARD.encode(k.to_bytes()))
            .collect::<Vec<_>>()
            .join(",")
    );
    let text = std::fs::read_to_string(&path).unwrap_or_else(|_| DEFAULT_INI.to_string());
    let mut out: Vec<String> = Vec::new();
    let mut replaced = false;
    for l in text.lines() {
        if l.trim_start().starts_with("authorized_keys=") {
            if !replaced {
                out.push(line.clone());
                replaced = true;
            }
        } else {
            out.push(l.to_string());
        }
    }
    if !replaced {
        out.push(line);
    }
    let _ = std::fs::write(&path, out.join("\n") + "\n");
}

/// 枠の色と太さを ini に書き戻す (ピッカーでの変更時)。
/// 他の行はそのまま残し、frame_color / frame_width 行だけ
/// 差し替える (無ければ末尾に足す)
fn persist_frame_settings(color: u32, width: i32) {
    let path = exe_dir().join("TouchCursorMCP.ini");
    let updates = [
        ("frame_color", frame::format_frame_color(color)),
        ("frame_width", width.to_string()),
    ];
    let text = std::fs::read_to_string(&path).unwrap_or_else(|_| DEFAULT_INI.to_string());
    let mut out: Vec<String> = Vec::new();
    let mut done = [false; 2];
    for l in text.lines() {
        let key = l.split('=').next().map(|k| k.trim());
        let mut replaced = false;
        for (i, (k, v)) in updates.iter().enumerate() {
            if key == Some(k) {
                if !done[i] {
                    out.push(format!("{}={}", k, v));
                    done[i] = true;
                }
                replaced = true;
            }
        }
        if !replaced {
            out.push(l.to_string());
        }
    }
    for (i, (k, v)) in updates.iter().enumerate() {
        if !done[i] {
            out.push(format!("{}={}", k, v));
        }
    }
    let _ = std::fs::write(&path, out.join("\n") + "\n");
}

/// 前回範囲と自動開始の有効/無効を ini に書き戻す (共有開始時と
/// チェックボックスの変更時)。他の行はそのまま残し、対象の行
/// だけ差し替える (無ければ末尾に足す)
fn persist_scope_settings(saved: Option<&scope::SavedScope>, auto_start: bool) {
    let path = exe_dir().join("TouchCursorMCP.ini");
    let (kind, title, rect, monitor) = match saved {
        Some(s) => (
            s.kind.clone(),
            s.window_title.clone(),
            s.rect.map(scope::format_rect).unwrap_or_default(),
            if s.monitor_index > 0 {
                s.monitor_index.to_string()
            } else {
                String::new()
            },
        ),
        None => (String::new(), String::new(), String::new(), String::new()),
    };
    let updates = [
        ("last_scope", kind),
        ("last_scope_window_title", title),
        ("last_scope_rect", rect),
        ("last_scope_monitor_index", monitor),
        (
            "auto_start_scope",
            if auto_start { "1".to_string() } else { "0".to_string() },
        ),
    ];
    let text = std::fs::read_to_string(&path).unwrap_or_else(|_| DEFAULT_INI.to_string());
    let mut out: Vec<String> = Vec::new();
    let mut done = [false; 5];
    for l in text.lines() {
        let key = l.split('=').next().map(|k| k.trim());
        let mut replaced = false;
        for (i, (k, v)) in updates.iter().enumerate() {
            if key == Some(k) {
                if !done[i] {
                    out.push(format!("{}={}", k, v));
                    done[i] = true;
                }
                replaced = true;
            }
        }
        if !replaced {
            out.push(l.to_string());
        }
    }
    for (i, (k, v)) in updates.iter().enumerate() {
        if !done[i] {
            out.push(format!("{}={}", k, v));
        }
    }
    let _ = std::fs::write(&path, out.join("\n") + "\n");
}

/// 有効/無効フラグ 1 行を ini に書き戻す (ピッカーでのチェック
/// 変更時。uia_enabled / uia_invoke_enabled / show_console が共用)。
/// persist_keys と同じく、対象行だけ差し替える (無ければ末尾に足す)
fn persist_bool_flag(key: &str, on: bool) {
    let path = exe_dir().join("TouchCursorMCP.ini");
    let line = format!("{}={}", key, if on { "1" } else { "0" });
    let prefix = format!("{}=", key);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|_| DEFAULT_INI.to_string());
    let mut out: Vec<String> = Vec::new();
    let mut replaced = false;
    for l in text.lines() {
        if l.trim_start().starts_with(&prefix) {
            if !replaced {
                out.push(line.clone());
                replaced = true;
            }
        } else {
            out.push(l.to_string());
        }
    }
    if !replaced {
        out.push(line);
    }
    let _ = std::fs::write(&path, out.join("\n") + "\n");
}

// ---------- MCP中フラグ (TouchCursor 連携) ----------

// ---------- 画像エンコード ----------

fn encode_capture(rgb: Vec<u8>, w: i32, h: i32, max_width: Option<i32>, format: &str) -> Result<(Vec<u8>, String, i32, i32), String> {
    let img = image::ImageBuffer::<image::Rgb<u8>, Vec<u8>>::from_raw(w as u32, h as u32, rgb)
        .ok_or("image buffer size mismatch")?;
    let img = match max_width {
        Some(mw) if mw > 0 && w > mw => {
            let nh = (h as f64 * mw as f64 / w as f64).round() as u32;
            image::imageops::resize(&img, mw as u32, nh, image::imageops::FilterType::Triangle)
        }
        _ => img,
    };
    let (ow, oh) = (img.width() as i32, img.height() as i32);
    let mut out: Vec<u8> = Vec::new();
    if format == "png" {
        let enc = image::codecs::png::PngEncoder::new(&mut out);
        image::ImageEncoder::write_image(enc, img.as_raw(), img.width(), img.height(), image::ExtendedColorType::Rgb8)
            .map_err(|e| e.to_string())?;
        Ok((out, "image/png".into(), ow, oh))
    } else {
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80);
        enc.encode(img.as_raw(), img.width(), img.height(), image::ExtendedColorType::Rgb8)
            .map_err(|e| e.to_string())?;
        Ok((out, "image/jpeg".into(), ow, oh))
    }
}

// ---------- ツール ----------

/// ペアリング (初回の鍵登録) の状態
#[derive(Clone, Copy, PartialEq)]
enum PairStatus {
    Pending,
    Approved,
    Denied,
    Expired,
}

struct Pairing {
    id: String,
    /// 接続を求めているクライアントの表示名
    name: String,
    /// 接続元 IP アドレス (ダイアログに表示する)
    peer: String,
    /// 正規化済みのクライアント公開鍵
    key: ed25519_dalek::VerifyingKey,
    /// 両側で見比べる 6 桁コード
    code: String,
    #[allow(dead_code)]
    server_nonce: [u8; 16],
    expires_at: std::time::Instant,
    status: PairStatus,
    finished_at: Option<std::time::Instant>,
}

struct Shared {
    bind: String,
    port: u16,
    /// 登録済みの公開鍵 (ペアリング承認で増える)
    keys: Mutex<Vec<ed25519_dalek::VerifyingKey>>,
    /// 共有中かどうか (ピッカー窓の開始/停止で切り替える)
    sharing: std::sync::atomic::AtomicBool,
    /// 共有範囲 ("screen" | "window" | "region" | "monitor")。
    /// ピッカー窓で持ち主が選ぶ
    scope: Mutex<String>,
    /// scope=window のときに共有する窓
    shared_hwnd: Mutex<Option<i64>>,
    /// scope=region のときに共有する固定矩形 (ピッカーで持ち主が選ぶ。
    /// 窓には追随しない)
    shared_region: Mutex<Option<Rect>>,
    /// scope=monitor のときに共有するモニタの固定矩形 (共有開始時点の
    /// もの。開始後にディスプレイ構成が変わっても追随しない)
    shared_monitor: Mutex<Option<Rect>>,
    /// scope=monitor のモニタ番号 (1 始まり。ログ表示用)
    shared_monitor_index: Mutex<usize>,
    /// ピッカー窓のリストと hwnd の対応表
    picker_windows: Mutex<Vec<i64>>,
    /// ピッカー窓のモニタリストと (番号, 矩形) の対応表
    picker_monitors: Mutex<Vec<(usize, Rect)>>,
    /// 進行中/直近のペアリング (1 件だけ)
    pairing: Mutex<Option<Pairing>>,
    /// 窓から「ペアリングを受け付ける」を押したときの受付期限
    pairing_armed_until: Mutex<Option<std::time::Instant>>,
    /// ペアリングの拒否・期限切れ後のクールダウン期限。この間は
    /// pair_request を受け付けない (ダイアログ連打・なりすまし対策)
    pairing_cooldown_until: Mutex<Option<std::time::Instant>>,
    /// 検証済み署名の記録 (key_id + 署名値, 受付時刻)。同一署名の
    /// 再送 (リプレイ) を拒否するための短期キャッシュ
    seen_signatures: Mutex<Vec<(String, std::time::Instant)>>,
    /// mouse_down ツールで押したままになっているボタン名の集合。
    /// mouse_up と押下中の mouse_move を scope から免除するために
    /// 保持する (v0.4.1: 窓モードで窓自身を掴むと move/up が範囲外に
    /// なり、up まで弾かれてボタンが押されたまま残った実機不具合)
    pressed_buttons: Mutex<std::collections::HashSet<String>>,
    /// 枠（共有中の実線枠と未共有時のドット線プレビュー枠で共通）
    /// の色 (COLORREF)。ピッカーで持ち主が変え、ini に保存される
    frame_color: Mutex<u32>,
    /// 枠の太さ (物理ピクセル、1〜10)
    frame_width: Mutex<i32>,
    /// 前回共有した範囲 (ini から読み、共有開始のたびに更新して
    /// ini へ書き戻す)。ピッカーの初期選択と自動開始の対象
    last_scope: Mutex<Option<scope::SavedScope>>,
    /// 起動時に前回の範囲で共有を自動開始するか (ピッカーの
    /// チェックボックスで持ち主が切り替え、ini に保存される)。
    /// 既定オフで、オフの間は従来どおり自動では再開しない
    auto_start_scope: Mutex<bool>,
    /// UI Automation の読み取り (ui_list / ui_detail) が有効か
    /// (ピッカーのチェックボックスで持ち主が切り替え、ini に
    /// 保存される)。既定オフで、オフの間は UIA 系ツールは
    /// すべて拒否される。変更はその場で門番に反映される
    uia_enabled: Mutex<bool>,
    /// UI Automation の操作 (ui_invoke) が有効か。読み取りとは
    /// 別のチェックボックス (ini の uia_invoke_enabled、既定
    /// オフ) で、uia_enabled もオンのときだけ効く。ui_invoke は
    /// ピクセル経路を通らず要素を直接叩くため、門番を分けてある
    uia_invoke_enabled: Mutex<bool>,
    /// コンソール窓 (アクションログの表示先) を表示するか
    /// (ピッカーのチェックボックスで持ち主が切り替え、ini に
    /// 保存される)。既定オン。オフでもログ出力自体は止まらず、
    /// 窓を隠すだけ (起動時は main が読み込んで最初から適用する)
    show_console: Mutex<bool>,
    /// ピッカー「UIA」タブの表示状態: 最後に成功した UIA 取得の
    /// スナップショットと、手動取得の失敗理由。RPC (ui_list /
    /// ui_detail) とピッカーの手動取得の両方がここへ公開し、
    /// GUI はタイマで seq の変化を見て表へ反映する。メモリ上
    /// だけの状態で、ini にもアクションログにも残さない
    uia_view: Mutex<UiaViewState>,
}

/// UIA 取得 1 回分のスナップショット。ピッカー「UIA」タブの
/// 表がそのまま表示する内容で、行データは RPC が返すものと
/// 同じ (窓一覧は uia::ListRow、要素ツリーは uia::ElementRow)
#[derive(Clone)]
struct UiaSnapshot {
    kind: uia::AcquireKind,
    source: uia::AcquireSource,
    /// 要素ツリーのときの対象窓タイトル (窓一覧では空)
    title: String,
    /// 取得時刻 (ローカル時刻 "HH:MM:SS")
    time: String,
    /// 窓一覧の行 (kind == WindowList のときだけ中身がある)
    list_rows: Vec<uia::ListRow>,
    /// 要素ツリーの行 (kind == ElementTree のときだけ中身がある)
    element_rows: Vec<uia::ElementRow>,
    truncated: bool,
}

/// ピッカー「UIA」タブの表示状態一式
struct UiaViewState {
    /// 表示内容が変わるたびに増える通し番号。GUI のタイマが
    /// 反映済みの番号と比較し、変わっていたら表を作り直す
    seq: u64,
    /// 最後に成功した取得 (無ければ None)
    snapshot: Option<UiaSnapshot>,
    /// 直近の手動取得の失敗理由 (ラベル表示用)。成功したら消える
    fetch_error: Option<String>,
}

/// UIA 取得の成功をピッカー「UIA」タブへ公開する (RPC・手動
/// 共通)。失敗理由は消え、GUI が次のタイマで表へ反映する
fn publish_uia_snapshot(shared: &Shared, snap: UiaSnapshot) {
    let mut v = shared.uia_view.lock().unwrap();
    v.snapshot = Some(snap);
    v.fetch_error = None;
    v.seq += 1;
}

/// 手動取得の失敗をピッカー「UIA」タブへ公開する。表の中身は
/// 変えず、GUI がラベルに理由だけを出す
fn publish_uia_fetch_error(shared: &Shared, reason: String) {
    let mut v = shared.uia_view.lock().unwrap();
    v.fetch_error = Some(reason);
    v.seq += 1;
}

impl Shared {
    fn shared_rect(&self) -> Option<Rect> {
        let hwnd = *self.shared_hwnd.lock().unwrap();
        hwnd.and_then(win32::window_rect)
    }

    /// 固定矩形で表せる scope (region / monitor) の共有矩形。
    /// それ以外の scope では None
    fn fixed_scope_rect(&self) -> Option<Rect> {
        match self.scope.lock().unwrap().as_str() {
            "region" => *self.shared_region.lock().unwrap(),
            "monitor" => *self.shared_monitor.lock().unwrap(),
            _ => None,
        }
    }

    /// mouse_down でボタンを押下状態として記録する
    fn mark_pressed(&self, button: &str) {
        self.pressed_buttons.lock().unwrap().insert(button.to_string());
    }

    /// ボタンが押下状態なら記録を外して true を返す
    fn take_pressed(&self, button: &str) -> bool {
        self.pressed_buttons.lock().unwrap().remove(button)
    }

    /// いずれかのボタンが押下中のままかどうか
    fn any_pressed(&self) -> bool {
        !self.pressed_buttons.lock().unwrap().is_empty()
    }
}

fn tool_error(msg: String) -> serde_json::Value {
    serde_json::json!({
        "content": [{"type": "text", "text": msg}],
        "isError": true
    })
}

fn tool_text(text: String) -> serde_json::Value {
    serde_json::json!({
        "content": [{"type": "text", "text": text}],
        "isError": false
    })
}

fn tool_image(bytes: Vec<u8>, mime: &str, meta: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "content": [
            {"type": "image", "data": STANDARD.encode(&bytes), "mimeType": mime},
            {"type": "text", "text": meta.to_string()}
        ],
        "isError": false
    })
}

fn check_point_scope(shared: &Shared, x: i32, y: i32) -> Result<(), String> {
    let scope = shared.scope.lock().unwrap().clone();
    match scope.as_str() {
        "window" => match shared.shared_rect() {
            Some(r) if r.contains(x, y) => Ok(()),
            Some(_) => Err("scope=window: point is outside the shared window".into()),
            None => Err("scope=window: the shared window is gone".into()),
        },
        "region" | "monitor" => match shared.fixed_scope_rect() {
            Some(r) if r.contains(x, y) => Ok(()),
            Some(_) => Err(format!("scope={}: point is outside the shared {}", scope, scope)),
            None => Err(format!("scope={}: no {} selected", scope, scope)),
        },
        _ => Ok(()),
    }
}

// ---------- アクションログ (コンソール + 「ログ」タブ) ----------

/// ピッカーの「ログ」タブの編集コントロールの HWND。gui が
/// コントロール作成時に登録する。0 の間 (ピッカー作成前) は
/// タブへの出力先が無いので、その分の行は stdout だけに出る
static LOG_EDIT_HWND: Mutex<isize> = Mutex::new(0);

/// gui が「ログ」タブの編集コントロールを作ったときに登録する
fn register_log_edit(hwnd: isize) {
    *LOG_EDIT_HWND.lock().unwrap() = hwnd;
}

/// 時刻 (ローカル) つきで 1 行出す。持ち主が自分の PC で
/// 「何をされたか」を後から追えるようにするための監査ログ
/// (v0.2.1)。行き先は 2 つ (tee): コンソール (stdout) と、
/// ピッカーの「ログ」タブ。HTTP の命令口は stdout ではない
/// ので println で問題ない。タブ側はコントロールが作られて
/// から受け取り始める。起動バナーと listening 行はタブにも
/// 出すため、表示をコントロール登録後に寄せてある (gui の
/// 作成部と run_server を参照)。それ以外の作成前の行は
/// コンソールだけに出る
fn log_line(msg: &str) {
    let line = format!("[{}] {}", win32::local_time_hms(), msg);
    println!("{}", line);
    let edit = *LOG_EDIT_HWND.lock().unwrap();
    if edit != 0 {
        win32::append_edit_text(edit, &format!("{}\r\n", line));
        trim_log_edit(edit);
    }
}

/// ログタブのテキストが上限を超えたら、古い方を行境界で
/// 切り落とす (際限なく大きくならないための衛生管理)。
/// 文字数 (UTF-16 単位) で安く当たりを付けてから全文を取り、
/// 実際の切り落とし判定は lib の logtext がバイト数で行う
fn trim_log_edit(edit: isize) {
    if (win32::edit_text_len(edit) as usize).saturating_mul(2) <= logtext::MAX_LOG_TEXT_BYTES {
        return;
    }
    let text = win32::edit_text(edit);
    let kept = logtext::trim_oldest(&text, logtext::MAX_LOG_TEXT_BYTES, logtext::TRIM_DROP_BYTES);
    if kept.len() != text.len() {
        win32::set_edit_text(edit, kept);
    }
}

/// ログに残してからツールエラーを返す (call_tool の失敗経路用)
fn err_logged(tool: &str, msg: String) -> serde_json::Value {
    log_line(&format!("{} -> error: {}", tool, msg));
    tool_error(msg)
}

/// ログを 1 行に収めるため改行をエスケープする (type_text 用)
fn one_line(s: &str) -> String {
    s.replace('\r', "\\r").replace('\n', "\\n")
}

/// screenshot / screenshot_window の部分キャプチャ指定 {x, y, w, h} を、
/// 基準矩形 (画面上の絶対座標) に対して解決する。{x, y} は基準矩形の
/// 左上を原点とする相対座標。指定が全く無ければ基準矩形そのまま、
/// 一部だけの指定は残りを基準矩形全体として補う (計算は lib の
/// capture::clip_subrect)。基準矩形と重ならない・空になる指定はエラー
fn sub_rect(args: &serde_json::Value, base: Rect) -> Result<Rect, String> {
    let get = |k: &str| {
        args.get(k)
            .and_then(|v| v.as_i64())
            .map(|v| v.clamp(i32::MIN as i64, i32::MAX as i64) as i32)
    };
    if ["x", "y", "w", "h"].iter().all(|k| args.get(k).is_none()) {
        return Ok(base);
    }
    match capture::clip_subrect(
        base.left,
        base.top,
        base.width(),
        base.height(),
        get("x"),
        get("y"),
        get("w"),
        get("h"),
    ) {
        Some(r) => Ok(Rect {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }),
        None => Err(
            "capture region {x, y, w, h} is empty or outside the capturable area".into(),
        ),
    }
}

/// ポインタ系ツール (click / mouse_move / scroll / mouse_down /
/// mouse_up / drag) の対象窓指定 (hwnd / title_contains) を解決し、
/// 窓内座標の原点 (その窓の現在の左上) を返す。指定が無ければ
/// None で、座標は従来どおり画面の絶対座標として扱う。
///
/// 窓の探し方と scope 規則は screenshot_window / activate_window
/// と同じ: 窓モードでは共有窓だけ、矩形/モニタモードでは共有
/// 矩形と交差する窓だけが対象にでき、最小化された窓はエラーに
/// する。原点は列挙時点の矩形ではなく実行時点の現在位置
/// (window_rect で引き直す) から取るので、対象の窓が動いても
/// 相対座標は古くならない
fn pointer_origin(
    shared: &Shared,
    scope: &str,
    args: &serde_json::Value,
) -> Result<Option<(i32, i32)>, String> {
    let hwnd_arg = args.get("hwnd").and_then(|v| v.as_i64());
    let title_arg = args.get("title_contains").and_then(|v| v.as_str());
    if hwnd_arg.is_none() && title_arg.is_none() {
        return Ok(None);
    }
    let wins = win32::list_windows();
    let target = if let Some(hwnd) = hwnd_arg {
        wins.iter().find(|w| w.hwnd == hwnd)
    } else {
        wins.iter().find(|w| w.title.contains(title_arg.unwrap()))
    };
    let Some(target) = target else {
        return Err("window not found".into());
    };
    if scope == "window" && Some(target.hwnd) != *shared.shared_hwnd.lock().unwrap() {
        return Err("scope=window: only the shared window can be targeted".into());
    }
    if scope == "region" || scope == "monitor" {
        let Some(region) = shared.fixed_scope_rect() else {
            return Err(format!("scope={}: no {} selected", scope, scope));
        };
        // 最小化窓の現在の矩形は画面外ダミーなので、交差判定は
        // 復元後の矩形で行う (activate_window と同じ)
        let check_rect = if target.minimized {
            win32::window_normal_rect(target.hwnd).unwrap_or(target.rect)
        } else {
            target.rect
        };
        if check_rect.intersect(&region).is_none() {
            return Err(format!(
                "scope={}: window is outside the shared {}: \"{}\"",
                scope, scope, target.title
            ));
        }
    }
    if target.minimized {
        return Err(format!(
            "window is minimized: \"{}\" - restore it before operating",
            target.title
        ));
    }
    match win32::window_rect(target.hwnd) {
        Some(r) => Ok(Some((r.left, r.top))),
        None => Err(format!("window is gone: \"{}\"", target.title)),
    }
}

/// mouse_up の例外経路 (共有ゲートより前) 専用の窓解決。scope
/// 規則は適用せず、対象窓の現在位置だけを返す。窓指定が無い、
/// または窓が見つからない・消えている場合は None
fn pointer_origin_unchecked(args: &serde_json::Value) -> Option<(i32, i32)> {
    let hwnd_arg = args.get("hwnd").and_then(|v| v.as_i64());
    let title_arg = args.get("title_contains").and_then(|v| v.as_str());
    if hwnd_arg.is_none() && title_arg.is_none() {
        return None;
    }
    let wins = win32::list_windows();
    let target = if let Some(hwnd) = hwnd_arg {
        wins.iter().find(|w| w.hwnd == hwnd)
    } else {
        wins.iter().find(|w| w.title.contains(title_arg.unwrap()))
    }?;
    win32::window_rect(target.hwnd).map(|r| (r.left, r.top))
}

/// win32 の矩形を lib (uia) の矩形へ写す
fn ui_rect(r: Rect) -> uia::UiRect {
    uia::UiRect {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

/// ui_list / ui_detail / ui_invoke 共通の門番。共有ゲートは
/// call_tool の冒頭で済んでいる前提で、ここでは UIA の有効化と
/// scope を確認する。UIA はピクセルではなく要素ツリーの経路で、
/// 画面に見えていない要素も対象になり得るため、既定オフで
/// 持ち主の明示的な有効化が要る。region では要素ツリーを任意の
/// 矩形で切ることができないので、UIA 自体を提供しない
/// (矩形と交差する要素、では意味が決まらないため)
fn uia_gate(shared: &Shared, scope: &str) -> Result<(), String> {
    if !*shared.uia_enabled.lock().unwrap() {
        return Err(
            "UI Automation is disabled: enable it in the TouchCursorMCP window first".into(),
        );
    }
    if scope == "region" {
        return Err("scope=region: UI Automation is not available for a free-form region scope (element trees cannot be cut by an arbitrary rectangle)".into());
    }
    Ok(())
}

/// ui_detail / ui_invoke の対象窓を scope 規則で解決する。
/// 規則は screenshot_window と同じ方向: 窓モードは共有窓だけ
/// (引数が無ければ共有窓、引数で別の窓を指したら拒否)、
/// モニタモードは共有モニタ上の窓だけ (所属は窓の中心で判定
/// する。lib の uia::window_on_monitor)、画面モードは任意。
/// モニタ/画面モードで引数が無ければエラー (ui_list で一覧を
/// 取ってから指定するのが前提)
fn uia_target_window(
    shared: &Shared,
    scope: &str,
    args: &serde_json::Value,
) -> Result<win32::WindowInfo, String> {
    let wins = win32::list_windows();
    let find = |wins: &Vec<win32::WindowInfo>| -> Option<win32::WindowInfo> {
        if let Some(hwnd) = args.get("hwnd").and_then(|v| v.as_i64()) {
            wins.iter().find(|w| w.hwnd == hwnd).cloned()
        } else if let Some(title) = args.get("title_contains").and_then(|v| v.as_str()) {
            wins.iter().find(|w| w.title.contains(title)).cloned()
        } else {
            None
        }
    };
    if scope == "window" {
        let Some(shared_hwnd) = *shared.shared_hwnd.lock().unwrap() else {
            return Err("scope=window: the shared window is gone".into());
        };
        if args.get("hwnd").is_some() || args.get("title_contains").is_some() {
            return match find(&wins) {
                Some(w) if w.hwnd == shared_hwnd => Ok(w),
                Some(_) => Err("scope=window: only the shared window can be inspected".into()),
                None => Err("window not found".into()),
            };
        }
        return match wins.iter().find(|w| w.hwnd == shared_hwnd) {
            Some(w) => Ok(w.clone()),
            None => Err("scope=window: the shared window is gone".into()),
        };
    }
    let Some(target) = find(&wins) else {
        return Err("window not found: specify hwnd or title_contains (see ui_list)".into());
    };
    if scope == "monitor" {
        let Some(mon) = shared.fixed_scope_rect() else {
            return Err("scope=monitor: no monitor selected".into());
        };
        // 最小化窓は復元後の矩形で判定する (現在の矩形は画面外
        // ダミーで、中心がモニタ外に出てしまうため)
        let check = if target.minimized {
            win32::window_normal_rect(target.hwnd).unwrap_or(target.rect)
        } else {
            target.rect
        };
        if !uia::window_on_monitor(ui_rect(check), ui_rect(mon)) {
            return Err(format!(
                "scope=monitor: window is not on the shared monitor: \"{}\"",
                target.title
            ));
        }
    }
    Ok(target)
}

/// ui_list の取得本体: 門番 → scope での窓の絞り込み → UIA
/// プローブ。RPC ハンドラとピッカー「UIA」タブの手動取得が
/// 共用し、制約は完全に同じになる (門番・scope 規則・プローブ
/// の期限)。共有ゲート (sharing の確認) はこの関数には含め
/// ない: RPC は call_tool の冒頭で、手動取得は開始時に確認する
fn uia_acquire_list(shared: &Shared, scope: &str) -> Result<Vec<uia::ListRow>, String> {
    uia_gate(shared, scope)?;
    let mut wins = win32::list_windows();
    if scope == "window" {
        let hwnd = *shared.shared_hwnd.lock().unwrap();
        wins.retain(|w| Some(w.hwnd) == hwnd);
    } else if scope == "monitor" {
        match shared.fixed_scope_rect() {
            Some(mon) => {
                let mon = ui_rect(mon);
                wins.retain(|w| {
                    let check = if w.minimized {
                        win32::window_normal_rect(w.hwnd).unwrap_or(w.rect)
                    } else {
                        w.rect
                    };
                    uia::window_on_monitor(ui_rect(check), mon)
                });
            }
            None => wins.clear(),
        }
    }
    let hwnds: Vec<i64> = wins.iter().map(|w| w.hwnd).collect();
    let probes = uia_client::probe_windows(&hwnds);
    Ok(wins
        .iter()
        .zip(probes.iter())
        .map(|(w, p)| uia::ListRow {
            hwnd: w.hwnd,
            title: w.title.clone(),
            rect: ui_rect(w.rect),
            minimized: w.minimized,
            responded: p.responded,
            element_count: p.element_count,
        })
        .collect())
}

/// ui_detail の取得結果一式
struct UiaDetailData {
    target: win32::WindowInfo,
    rows: Vec<uia::ElementRow>,
    truncated: bool,
    notes: Vec<String>,
}

/// ui_detail の取得本体: 門番 → 対象窓の解決 → 要素ツリーの
/// 走査。RPC ハンドラとピッカー「UIA」タブの手動取得が共用し、
/// 制約は完全に同じになる (門番・対象の scope 規則・走査の
/// 上限と時間予算)。共有ゲートは uia_acquire_list と同じく
/// 呼び出し側の責務。1 件も取れず理由 (notes) がある場合は
/// Err として理由を返す (空の成功と区別する、従来の規則)
fn uia_acquire_detail(
    shared: &Shared,
    scope: &str,
    args: &serde_json::Value,
    filter: &uia::DetailFilter,
    caps: uia::WalkCaps,
) -> Result<UiaDetailData, String> {
    uia_gate(shared, scope)?;
    let target = uia_target_window(shared, scope, args)?;
    let out = uia_client::walk_window(target.hwnd, filter, caps);
    if out.rows.is_empty() && !out.notes.is_empty() {
        return Err(out.notes[0].clone());
    }
    Ok(UiaDetailData {
        target,
        rows: out.rows,
        truncated: out.truncated,
        notes: out.notes,
    })
}

/// 原点があれば窓内座標として絶対座標へ直し、無ければ
/// (絶対座標指定なら) そのまま返す
fn resolve_point(origin: Option<(i32, i32)>, x: i32, y: i32) -> (i32, i32) {
    match origin {
        Some((ox, oy)) => pointer::to_absolute(ox, oy, x, y),
        None => (x, y),
    }
}

fn call_tool(shared: &Shared, name: &str, args: &serde_json::Value) -> serde_json::Value {
    let get_i = |key: &str| args.get(key).and_then(|v| v.as_i64()).map(|v| v as i32);
    // mouse_up は例外扱い: ブリッジが mouse_down で押したままの
    // ボタンは、共有が止まっていても・共有範囲の外でも必ず離せる。
    // 離す操作は安全側であり、弾くとボタンが押されたまま残る
    // 実害があるため、共有ゲートと scope チェックの前に処理する
    // (v0.4.1)
    if name == "mouse_up" {
        let button = args.get("button").and_then(|v| v.as_str()).unwrap_or("left");
        if shared.pressed_buttons.lock().unwrap().contains(button) {
            let (Some(x), Some(y)) = (get_i("x"), get_i("y")) else {
                return err_logged(name, "x and y are required".into());
            };
            // 窓指定があれば窓内座標として解決する。ただし離す
            // 操作は何があっても通すのがこの例外経路の役目なので、
            // 窓が見つからない・消えているときは解決を諦め、渡
            // された座標を絶対座標としてそのまま使う (解決の
            // 失敗でボタンが離せなくなることは決してしない)
            let (x, y) = match pointer_origin_unchecked(args) {
                Some((ox, oy)) => pointer::to_absolute(ox, oy, x, y),
                None => (x, y),
            };
            // 離せたときだけ押下記録を消す。失敗したら記録を残し、
            // 次の mouse_up でもこの例外経路で再試行できるように
            return match win32::mouse_up(x, y, button) {
                Ok(()) => {
                    shared.take_pressed(button);
                    log_line(&format!("mouse_up: ({}, {}) {}", x, y, button));
                    tool_text("released".into())
                }
                Err(e) => err_logged(name, e),
            };
        }
    }
    if !shared.sharing.load(std::sync::atomic::Ordering::SeqCst) {
        return err_logged(name, "not sharing: start sharing from the TouchCursorMCP window first".into());
    }
    let scope = shared.scope.lock().unwrap().clone();
    match name {
        "screenshot" => {
            let (target_rect, label) = if scope == "window" {
                let hwnd = *shared.shared_hwnd.lock().unwrap();
                let Some(h) = hwnd else {
                    return err_logged(name, "scope=window: the shared window is gone".into());
                };
                if win32::is_iconic(h) {
                    return err_logged(name, "scope=window: the shared window is minimized".into());
                }
                match shared.shared_rect() {
                    Some(r) => (r, win32::window_title(h).unwrap_or_default()),
                    None => return err_logged(name, "scope=window: the shared window is gone".into()),
                }
            } else if scope == "region" || scope == "monitor" {
                // 矩形/モニタモード: 共有範囲は固定矩形そのもの
                // (矩形はドラッグ選択、モニタは開始時点のモニタ矩形)
                match shared.fixed_scope_rect() {
                    Some(r) => (r, scope.clone()),
                    None => {
                        return err_logged(
                            name,
                            format!("scope={}: no {} selected", scope, scope),
                        )
                    }
                }
            } else {
                let (sw, sh) = win32::screen_size();
                (Rect { left: 0, top: 0, right: sw, bottom: sh }, "screen".to_string())
            };
            // 部分キャプチャ {x, y, w, h}: 原点はこのキャプチャ可能
            // 範囲 (scope) の左上。範囲外は切り取られ、重ならなければ
            // エラーになる
            let target_rect = match sub_rect(args, target_rect) {
                Ok(r) => r,
                Err(e) => return err_logged(name, e),
            };
            match win32::capture_rect(target_rect) {
                Ok((rgb, w, h)) => {
                    let format = args.get("format").and_then(|v| v.as_str()).unwrap_or("jpeg");
                    match encode_capture(rgb, w, h, get_i("max_width").or(Some(1280)), format) {
                        Ok((bytes, mime, ow, oh)) => {
                            log_line(&format!("screenshot: \"{}\" {}x{}", label, w, h));
                            tool_image(
                                bytes,
                                &mime,
                                serde_json::json!({
                                    "left": target_rect.left, "top": target_rect.top,
                                    "width": ow, "height": oh, "screen_width": w, "screen_height": h
                                }),
                            )
                        }
                        Err(e) => err_logged(name, e),
                    }
                }
                Err(e) => err_logged(name, e),
            }
        }
        "list_windows" => {
            let mut wins = win32::list_windows();
            if scope == "region" || scope == "monitor" {
                // 矩形/モニタモードは「面積の委譲」: 共有矩形と交差する
                // 窓だけを返す。矩形と無関係な窓の題名は渡さない
                // (窓モードのプライバシー方針は維持)
                match shared.fixed_scope_rect() {
                    Some(region) => wins.retain(|w| w.rect.intersect(&region).is_some()),
                    None => wins.clear(),
                }
            } else if scope == "window" {
                // 窓モードでは共有窓だけを返す。他の窓の題名は持ち主の
                // プライバシーなので、共有していない窓は操作側に渡さない
                let hwnd = *shared.shared_hwnd.lock().unwrap();
                wins.retain(|w| Some(w.hwnd) == hwnd);
            }
            log_line(&format!("list_windows: {} window(s)", wins.len()));
            let wins_json: Vec<serde_json::Value> = wins
                .iter()
                .map(|w| {
                    serde_json::json!({
                        "hwnd": w.hwnd, "title": w.title,
                        "left": w.rect.left, "top": w.rect.top,
                        "right": w.rect.right, "bottom": w.rect.bottom,
                        "minimized": w.minimized
                    })
                })
                .collect();
            tool_text(serde_json::json!({"windows": wins_json}).to_string())
        }
        "screenshot_window" => {
            let wins = win32::list_windows();
            let target = if let Some(hwnd) = args.get("hwnd").and_then(|v| v.as_i64()) {
                wins.iter().find(|w| w.hwnd == hwnd)
            } else if let Some(title) = args.get("title_contains").and_then(|v| v.as_str()) {
                wins.iter().find(|w| w.title.contains(title))
            } else {
                None
            };
            let Some(target) = target else {
                return err_logged(name, "window not found".into());
            };
            if scope == "window" && Some(target.hwnd) != *shared.shared_hwnd.lock().unwrap() {
                return err_logged(name, "scope=window: only the shared window can be captured".into());
            }
            if win32::is_iconic(target.hwnd) {
                return err_logged(
                    name,
                    format!("window is minimized: \"{}\" - restore it before capturing", target.title),
                );
            }
            // 矩形/モニタモードでは、窓と共有矩形の交差部分だけを撮る
            // (矩形の外は決して出さない)。まったく交差しなければ拒否
            let rect = if scope == "region" || scope == "monitor" {
                let region = shared.fixed_scope_rect();
                let Some(region) = region else {
                    return err_logged(
                        name,
                        format!("scope={}: no {} selected", scope, scope),
                    );
                };
                match target.rect.intersect(&region) {
                    Some(r) => r,
                    None => {
                        return err_logged(
                            name,
                            format!(
                                "scope={}: window is outside the shared {}: \"{}\"",
                                scope, scope, target.title
                            ),
                        )
                    }
                }
            } else {
                target.rect
            };
            // 部分キャプチャ {x, y, w, h}: 原点は対象ウィンドウの左上。
            // まず窓基準で解決し、次にキャプチャ可能矩形 (scope との
            // 交差) で切り取る。交差しなければエラー
            let rect = match sub_rect(args, target.rect) {
                Ok(r) => match r.intersect(&rect) {
                    Some(r) => r,
                    None => {
                        return err_logged(
                            name,
                            "capture region {x, y, w, h} is outside the capturable area".into(),
                        )
                    }
                },
                Err(e) => return err_logged(name, e),
            };
            match win32::capture_rect(rect) {
                Ok((rgb, w, h)) => {
                    let format = args.get("format").and_then(|v| v.as_str()).unwrap_or("jpeg");
                    match encode_capture(rgb, w, h, get_i("max_width"), format) {
                        Ok((bytes, mime, ow, oh)) => {
                            log_line(&format!("screenshot_window: \"{}\" {}x{}", target.title, w, h));
                            tool_image(
                                bytes,
                                &mime,
                                serde_json::json!({
                                    "hwnd": target.hwnd, "title": target.title,
                                    "left": rect.left, "top": rect.top,
                                    "width": ow, "height": oh,
                                    "window_width": w, "window_height": h
                                }),
                            )
                        }
                        Err(e) => err_logged(name, e),
                    }
                }
                Err(e) => err_logged(name, e),
            }
        }
        "click" => {
            let (Some(x), Some(y)) = (get_i("x"), get_i("y")) else {
                return err_logged(name, "x and y are required".into());
            };
            let origin = match pointer_origin(shared, &scope, args) {
                Ok(o) => o,
                Err(e) => return err_logged(name, e),
            };
            let (x, y) = resolve_point(origin, x, y);
            if let Err(e) = check_point_scope(shared, x, y) {
                return err_logged(name, e);
            }
            let button = args.get("button").and_then(|v| v.as_str()).unwrap_or("left");
            let double = args.get("double").and_then(|v| v.as_bool()).unwrap_or(false);
            match win32::click(x, y, button, double) {
                Ok(()) => {
                    log_line(&format!("click: ({}, {}) {}{}", x, y, button, if double { " double" } else { "" }));
                    tool_text("clicked".into())
                }
                Err(e) => err_logged(name, e),
            }
        }
        "mouse_move" => {
            let (Some(x), Some(y)) = (get_i("x"), get_i("y")) else {
                return err_logged(name, "x and y are required".into());
            };
            let origin = match pointer_origin(shared, &scope, args) {
                Ok(o) => o,
                Err(e) => return err_logged(name, e),
            };
            let (x, y) = resolve_point(origin, x, y);
            // 押下中の移動は手動ドラッグの一部なので scope を免除
            // する (窓モードで窓自身を掴んで現在矩形の外へ動かせる
            // ように)。押していないときは従来どおりチェックする
            if !shared.any_pressed() {
                if let Err(e) = check_point_scope(shared, x, y) {
                    return err_logged(name, e);
                }
            }
            match win32::mouse_move(x, y) {
                Ok(()) => {
                    log_line(&format!("mouse_move: ({}, {})", x, y));
                    tool_text("moved".into())
                }
                Err(e) => err_logged(name, e),
            }
        }
        "scroll" => {
            let (Some(x), Some(y)) = (get_i("x"), get_i("y")) else {
                return err_logged(name, "x and y are required".into());
            };
            let origin = match pointer_origin(shared, &scope, args) {
                Ok(o) => o,
                Err(e) => return err_logged(name, e),
            };
            let (x, y) = resolve_point(origin, x, y);
            if let Err(e) = check_point_scope(shared, x, y) {
                return err_logged(name, e);
            }
            let notches = get_i("notches").unwrap_or(-3);
            match win32::scroll(x, y, notches) {
                Ok(()) => {
                    log_line(&format!("scroll: ({}, {}) notches={}", x, y, notches));
                    tool_text("scrolled".into())
                }
                Err(e) => err_logged(name, e),
            }
        }
        "mouse_down" => {
            let (Some(x), Some(y)) = (get_i("x"), get_i("y")) else {
                return err_logged(name, "x and y are required".into());
            };
            let origin = match pointer_origin(shared, &scope, args) {
                Ok(o) => o,
                Err(e) => return err_logged(name, e),
            };
            let (x, y) = resolve_point(origin, x, y);
            if let Err(e) = check_point_scope(shared, x, y) {
                return err_logged(name, e);
            }
            let button = args.get("button").and_then(|v| v.as_str()).unwrap_or("left");
            match win32::mouse_down(x, y, button) {
                Ok(()) => {
                    shared.mark_pressed(button);
                    log_line(&format!("mouse_down: ({}, {}) {}", x, y, button));
                    tool_text("pressed".into())
                }
                Err(e) => err_logged(name, e),
            }
        }
        "mouse_up" => {
            let (Some(x), Some(y)) = (get_i("x"), get_i("y")) else {
                return err_logged(name, "x and y are required".into());
            };
            let origin = match pointer_origin(shared, &scope, args) {
                Ok(o) => o,
                Err(e) => return err_logged(name, e),
            };
            let (x, y) = resolve_point(origin, x, y);
            if let Err(e) = check_point_scope(shared, x, y) {
                return err_logged(name, e);
            }
            let button = args.get("button").and_then(|v| v.as_str()).unwrap_or("left");
            match win32::mouse_up(x, y, button) {
                Ok(()) => {
                    // 押下中のボタンは冒頭の例外経路で処理されるため通常は
                    // ここに来ないが、記録が残っていたら掃除しておく
                    shared.take_pressed(button);
                    log_line(&format!("mouse_up: ({}, {}) {}", x, y, button));
                    tool_text("released".into())
                }
                Err(e) => err_logged(name, e),
            }
        }
        "drag" => {
            let (Some(fx), Some(fy), Some(tx), Some(ty)) = (
                get_i("from_x"),
                get_i("from_y"),
                get_i("to_x"),
                get_i("to_y"),
            ) else {
                return err_logged(name, "from_x, from_y, to_x and to_y are required".into());
            };
            // 窓指定があれば、始点・終点とも同じ窓の窓内座標として
            // 実行時点の現在位置から解決する
            let origin = match pointer_origin(shared, &scope, args) {
                Ok(o) => o,
                Err(e) => return err_logged(name, e),
            };
            let (fx, fy) = resolve_point(origin, fx, fy);
            let (tx, ty) = resolve_point(origin, tx, ty);
            // 両端とも共有範囲の中だけを許可する
            if let Err(e) = check_point_scope(shared, fx, fy) {
                return err_logged(name, e);
            }
            if let Err(e) = check_point_scope(shared, tx, ty) {
                return err_logged(name, e);
            }
            let button = args.get("button").and_then(|v| v.as_str()).unwrap_or("left");
            match win32::drag(fx, fy, tx, ty, button) {
                Ok(()) => {
                    log_line(&format!("drag: ({}, {}) -> ({}, {}) {}", fx, fy, tx, ty, button));
                    tool_text("dragged".into())
                }
                Err(e) => err_logged(name, e),
            }
        }
        "activate_window" => {
            let wins = win32::list_windows();
            let target = if let Some(hwnd) = args.get("hwnd").and_then(|v| v.as_i64()) {
                wins.iter().find(|w| w.hwnd == hwnd)
            } else if let Some(title) = args.get("title_contains").and_then(|v| v.as_str()) {
                wins.iter().find(|w| w.title.contains(title))
            } else {
                None
            };
            let Some(target) = target else {
                return err_logged(name, "window not found".into());
            };
            // scope 規則は screenshot_window と同じ: 窓モードは共有窓
            // のみ、矩形/モニタモードは共有矩形と交差する窓のみ
            if scope == "window" && Some(target.hwnd) != *shared.shared_hwnd.lock().unwrap() {
                return err_logged(name, "scope=window: only the shared window can be activated".into());
            }
            if scope == "region" || scope == "monitor" {
                let Some(region) = shared.fixed_scope_rect() else {
                    return err_logged(name, format!("scope={}: no {} selected", scope, scope));
                };
                // 最小化窓は復元後の矩形で判定する (今の矩形は画面外
                // ダミーなので、そのままでは交差を測れない)
                let check_rect = if target.minimized {
                    win32::window_normal_rect(target.hwnd).unwrap_or(target.rect)
                } else {
                    target.rect
                };
                if check_rect.intersect(&region).is_none() {
                    return err_logged(
                        name,
                        format!(
                            "scope={}: window is outside the shared {}: \"{}\"",
                            scope, scope, target.title
                        ),
                    );
                }
            }
            if win32::activate_window(target.hwnd) {
                log_line(&format!("activate_window: \"{}\"", target.title));
                tool_text("activated".into())
            } else {
                err_logged(name, format!("window is gone: \"{}\"", target.title))
            }
        }
        "type_text" => {
            let Some(text) = args.get("text").and_then(|v| v.as_str()) else {
                return err_logged(name, "text is required".into());
            };
            // secure: true なら内容をログに一切出さない (パスワード
            // や認証コード用)。省略時は false
            let secure = args
                .get("secure")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            // 対象窓の IME 状態を先に読み、成功時のログに併記する
            // (読み取りのみ。v0.4.2 の一時クローズの挙動は変えない)
            let st = win32::ime_status();
            let ime_label = ime::describe(st.open, st.conversion_mode);
            // IME の一時クローズにまつわる注意はアクションログへ出す
            match win32::type_text(text, &|msg| log_line(msg)) {
                Ok(()) => {
                    if secure {
                        // 秘密は文字数だけを記録する (v0.11.5)
                        log_line(&format!(
                            "type_text: (secure, {} chars)",
                            text.chars().count()
                        ));
                    } else {
                        // 内容は先頭 100 文字まで＋全文字数の併記
                        // (v0.11.5 で全文表示から変更。長い貼り付け
                        // 1 件でログ欄が埋まるのを防ぐ)
                        log_line(&format!(
                            "type_text: \"{}\" (ime: {})",
                            one_line(&logtext::type_text_log_display(text)),
                            ime_label
                        ));
                    }
                    tool_text("typed".into())
                }
                Err(e) => err_logged(name, e),
            }
        }
        "ime_status" => {
            // 読み取り専用: 対象窓の IME の状態 (開閉と変換モード)
            // を返すだけで、状態は一切変更しない。読めない場合
            // (IME 窓が無いコンソール窓など) はエラーにせず、
            // mode: "unavailable" と note で状態として返す
            let st = win32::ime_status();
            let value = match st.conversion_mode {
                Some(cm) => {
                    let d = ime::decode_conversion_mode(cm);
                    serde_json::json!({
                        "open": st.open,
                        "conversion_mode": cm,
                        "native": d.native,
                        "katakana": d.katakana,
                        "fullshape": d.fullshape,
                        "mode": d.mode_name(),
                    })
                }
                None => serde_json::json!({
                    "open": st.open,
                    "mode": "unavailable",
                    "note": st
                        .note
                        .clone()
                        .unwrap_or_else(|| "IME state unavailable".into()),
                }),
            };
            log_line(&format!(
                "ime_status: {}",
                ime::describe(st.open, st.conversion_mode)
            ));
            tool_text(value.to_string())
        }
        "key" => {
            let Some(keys) = args.get("keys").and_then(|v| v.as_str()) else {
                return err_logged(name, "keys is required".into());
            };
            match win32::key_combo(keys) {
                Ok(()) => {
                    log_line(&format!("key: {}", keys));
                    tool_text("key sent".into())
                }
                Err(e) => err_logged(name, e),
            }
        }
        "ui_list" => {
            // UIA で見える窓の一覧 (読み取り専用)。対象集合は
            // scope で決まる: 窓モードは共有窓だけ (他の窓の題名を
            // 渡さない方針は list_windows と同じ)、モニタモードは
            // 共有モニタ上の窓だけ (中心で判定)、画面モードは全部。
            // region は門番で拒否される。取得本体はピッカーの
            // 手動取得と共用の uia_acquire_list
            let rows = match uia_acquire_list(shared, &scope) {
                Ok(rows) => rows,
                Err(e) => return err_logged(name, e),
            };
            let answered = rows.iter().filter(|r| r.responded).count();
            log_line(&format!(
                "ui_list: {} window(s), {} answered UI Automation",
                rows.len(),
                answered
            ));
            // ピッカー「UIA」タブの表にも同じ内容を出す
            publish_uia_snapshot(
                shared,
                UiaSnapshot {
                    kind: uia::AcquireKind::WindowList,
                    source: uia::AcquireSource::Remote,
                    title: String::new(),
                    time: win32::local_time_hms(),
                    list_rows: rows.clone(),
                    element_rows: Vec::new(),
                    truncated: false,
                },
            );
            let wins_json: Vec<serde_json::Value> = rows
                .iter()
                .map(|r| {
                    serde_json::json!({
                        "hwnd": r.hwnd, "title": r.title,
                        "process_id": win32::window_process_id(r.hwnd),
                        "left": r.rect.left, "top": r.rect.top,
                        "right": r.rect.right, "bottom": r.rect.bottom,
                        "minimized": r.minimized,
                        "uia": r.responded, "element_count": r.element_count
                    })
                })
                .collect();
            tool_text(serde_json::json!({"windows": wins_json}).to_string())
        }
        "ui_detail" => {
            // 1 窓の要素ツリー (読み取り専用)。要素は「地図」で、
            // 実際の操作は矩形を使った通常の入力ツールで行う
            // (ピクセル経路の scope・遮蔽の意味論を保つため)。
            // 取得本体はピッカーの手動取得と共用の uia_acquire_detail
            let filter = uia::DetailFilter {
                name_contains: args
                    .get("name_contains")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                control_type: args
                    .get("control_type")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
            };
            let caps = uia::WalkCaps::from_args(
                get_i("max_depth").map(|v| v as i64),
                get_i("max_items").map(|v| v as i64),
            );
            let data = match uia_acquire_detail(shared, &scope, args, &filter, caps) {
                Ok(d) => d,
                Err(e) => return err_logged(name, e),
            };
            log_line(&format!(
                "ui_detail: \"{}\" {} element(s){}",
                data.target.title,
                data.rows.len(),
                if data.truncated { " (truncated)" } else { "" }
            ));
            // ピッカー「UIA」タブの表にも同じ内容を出す
            publish_uia_snapshot(
                shared,
                UiaSnapshot {
                    kind: uia::AcquireKind::ElementTree,
                    source: uia::AcquireSource::Remote,
                    title: data.target.title.clone(),
                    time: win32::local_time_hms(),
                    list_rows: Vec::new(),
                    element_rows: data.rows.clone(),
                    truncated: data.truncated,
                },
            );
            let elems: Vec<serde_json::Value> = data
                .rows
                .iter()
                .map(|r| {
                    serde_json::json!({
                        "name": r.name, "control_type": r.control_type,
                        "left": r.rect.left, "top": r.rect.top,
                        "right": r.rect.right, "bottom": r.rect.bottom,
                        "is_enabled": r.is_enabled, "is_offscreen": r.is_offscreen,
                        "depth": r.depth
                    })
                })
                .collect();
            tool_text(
                serde_json::json!({
                    "hwnd": data.target.hwnd, "title": data.target.title,
                    "elements": elems, "truncated": data.truncated, "notes": data.notes
                })
                .to_string(),
            )
        }
        "ui_invoke" => {
            // UIA パターンで要素を直接操作する。ピクセル経路を
            // 通らないので、他の窓に隠れた要素や画面外の要素にも
            // 届く。それがこのツールの性質であり、だからこそ
            // 読み取り (uia_enabled) とは別の有効化
            // (uia_invoke_enabled) が両方要る
            if let Err(e) = uia_gate(shared, &scope) {
                return err_logged(name, e);
            }
            if !*shared.uia_invoke_enabled.lock().unwrap() {
                return err_logged(
                    name,
                    "UIA operation is disabled: enable \"読取を有効にする\" and \"操作を有効にする\" in the TouchCursorMCP window first".into(),
                );
            }
            let Some(action_str) = args.get("action").and_then(|v| v.as_str()) else {
                return err_logged(name, "action is required".into());
            };
            let Some(action) = uia::InvokeAction::parse(action_str) else {
                return err_logged(
                    name,
                    format!(
                        "unknown action: {} (expected invoke / toggle / expand / collapse / select / set_value)",
                        action_str
                    ),
                );
            };
            let Some(elem_name) = args.get("name").and_then(|v| v.as_str()) else {
                return err_logged(name, "name is required".into());
            };
            let value = args.get("value").and_then(|v| v.as_str());
            if action.needs_value() && value.is_none() {
                return err_logged(name, "value is required for set_value".into());
            }
            let target = match uia_target_window(shared, &scope, args) {
                Ok(w) => w,
                Err(e) => return err_logged(name, e),
            };
            let query = uia::TargetQuery {
                name: elem_name.to_string(),
                contains: args
                    .get("name_contains")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                control_type: args
                    .get("control_type")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
            };
            match uia_client::invoke_on_element(
                target.hwnd,
                &query,
                action,
                value,
                std::time::Duration::from_secs(6),
            ) {
                Ok(out) => {
                    // 入力系ツールと同様、監査ログに 1 行残す
                    log_line(&format!(
                        "ui_invoke: \"{}\" element \"{}\" ({}) action={}",
                        target.title,
                        out.element_name,
                        out.control_type,
                        action.as_str()
                    ));
                    tool_text(
                        serde_json::json!({
                            "hwnd": target.hwnd, "title": target.title,
                            "element": out.element_name,
                            "control_type": out.control_type,
                            "action": action.as_str(), "detail": "done"
                        })
                        .to_string(),
                    )
                }
                Err(e) => err_logged(name, e),
            }
        }
        "batch" => {
            // 入力系ツールだけを 1 回の呼び出しで順に実行する。
            // 各 op の実行はこの call_tool 自身を再帰で通すので、共有
            // ゲート・scope チェック・アクションログは単体呼び出しと
            // 完全に同じ経路になる。認証はこの batch 呼び出し自体が
            // 署名検証を通して届いている (op ごとの署名はない)
            let Some(ops) = args.get("ops").and_then(|v| v.as_array()) else {
                return err_logged(name, "ops is required (an array of {tool, args})".into());
            };
            let mut results: Vec<serde_json::Value> = Vec::new();
            let mut stopped_at: Option<usize> = None;
            for (i, op) in ops.iter().enumerate() {
                let op_name = op.get("tool").and_then(|v| v.as_str()).unwrap_or("");
                if stopped_at.is_some() {
                    // 停止後の op は実行せず skipped として返す
                    results.push(serde_json::json!({
                        "index": i, "tool": op_name, "status": "skipped",
                    }));
                    continue;
                }
                // op の形と対象ツールは先に判定する。対象外のツールは
                // その op のエラーとして扱い、そこで停止する
                let failure: Option<String> = if op_name.is_empty() {
                    Some("op must be an object with a \"tool\" name".into())
                } else if !batch::is_batchable(op_name) {
                    Some(format!("tool is not allowed in batch: {}", op_name))
                } else {
                    None
                };
                let (status, detail) = match failure {
                    Some(msg) => {
                        stopped_at = Some(i);
                        ("error", msg)
                    }
                    None => {
                        let op_args = op.get("args").cloned().unwrap_or(serde_json::json!({}));
                        let r = call_tool(shared, op_name, &op_args);
                        let text = r
                            .get("content")
                            .and_then(|c| c.get(0))
                            .and_then(|c| c.get("text"))
                            .and_then(|t| t.as_str())
                            .unwrap_or("")
                            .to_string();
                        if r.get("isError").and_then(|v| v.as_bool()).unwrap_or(false) {
                            stopped_at = Some(i);
                            ("error", text)
                        } else {
                            ("ok", text)
                        }
                    }
                };
                results.push(serde_json::json!({
                    "index": i, "tool": op_name, "status": status, "detail": detail,
                }));
            }
            let ok_count = results
                .iter()
                .filter(|r| r.get("status").and_then(|v| v.as_str()) == Some("ok"))
                .count();
            let payload = serde_json::json!({
                "results": results,
                "completed": ok_count,
                "stopped_at": stopped_at,
            });
            match stopped_at {
                None => {
                    log_line(&format!("batch: {} ops, all ok", ops.len()));
                    tool_text(payload.to_string())
                }
                Some(i) => {
                    log_line(&format!(
                        "batch: stopped at op {} ({} of {} ok)",
                        i,
                        ok_count,
                        ops.len()
                    ));
                    // 全体の成否も isError で返す (明細は payload の JSON)
                    tool_error(payload.to_string())
                }
            }
        }
        _ => err_logged(name, format!("unknown tool: {}", name)),
    }
}

fn tools_list() -> serde_json::Value {
    let s = |props: serde_json::Value, req: serde_json::Value| {
        serde_json::json!({"type": "object", "properties": props, "required": req})
    };
    serde_json::json!({
        "tools": [
            {"name": "screenshot", "description": "Capture the whole screen (scaled). Returns an image. Optional {x, y, w, h} captures only that sub-rectangle, relative to the top-left of the captured area (the sharing scope), clipped to it; the metadata reports the absolute left/top and size actually captured.",
             "inputSchema": s(serde_json::json!({"max_width": {"type": "integer"}, "format": {"type": "string", "enum": ["jpeg", "png"]}, "x": {"type": "integer"}, "y": {"type": "integer"}, "w": {"type": "integer"}, "h": {"type": "integer"}}), serde_json::json!([]))},
            {"name": "list_windows", "description": "List visible top-level windows with titles and rectangles.",
             "inputSchema": s(serde_json::json!({}), serde_json::json!([]))},
            {"name": "screenshot_window", "description": "Capture one window by hwnd or title_contains. Returns an image. Optional {x, y, w, h} captures only that sub-rectangle, relative to the window's top-left, clipped to the capturable area; the metadata reports the absolute left/top and size actually captured.",
             "inputSchema": s(serde_json::json!({"hwnd": {"type": "integer"}, "title_contains": {"type": "string"}, "max_width": {"type": "integer"}, "format": {"type": "string", "enum": ["jpeg", "png"]}, "x": {"type": "integer"}, "y": {"type": "integer"}, "w": {"type": "integer"}, "h": {"type": "integer"}}), serde_json::json!([]))},
            {"name": "click", "description": "Click at screen coordinates. Optional hwnd or title_contains targets a window instead: x/y are then relative to that window's top-left, resolved from the window's current position at execution time, so a moved window does not make coordinates stale. Scope rules for the target window match screenshot_window.",
             "inputSchema": s(serde_json::json!({"x": {"type": "integer"}, "y": {"type": "integer"}, "button": {"type": "string", "enum": ["left", "right", "middle"]}, "double": {"type": "boolean"}, "hwnd": {"type": "integer"}, "title_contains": {"type": "string"}}), serde_json::json!(["x", "y"]))},
            {"name": "mouse_move", "description": "Move the cursor to screen coordinates. Optional hwnd or title_contains targets a window: x/y are then relative to that window's top-left, resolved at execution time.",
             "inputSchema": s(serde_json::json!({"x": {"type": "integer"}, "y": {"type": "integer"}, "hwnd": {"type": "integer"}, "title_contains": {"type": "string"}}), serde_json::json!(["x", "y"]))},
            {"name": "mouse_down", "description": "Press and hold a mouse button at screen coordinates (release with mouse_up). Optional hwnd or title_contains targets a window: x/y are then relative to that window's top-left, resolved at execution time.",
             "inputSchema": s(serde_json::json!({"x": {"type": "integer"}, "y": {"type": "integer"}, "button": {"type": "string", "enum": ["left", "right", "middle"]}, "hwnd": {"type": "integer"}, "title_contains": {"type": "string"}}), serde_json::json!(["x", "y"]))},
            {"name": "mouse_up", "description": "Release a mouse button held down by mouse_down, at screen coordinates. A button held by mouse_down can always be released, even outside the sharing scope or after sharing stops. Optional hwnd or title_contains targets a window: x/y are then relative to that window's top-left, resolved at execution time; if that window can no longer be found, the coordinates are used as absolute screen coordinates so the release is never blocked.",
             "inputSchema": s(serde_json::json!({"x": {"type": "integer"}, "y": {"type": "integer"}, "button": {"type": "string", "enum": ["left", "right", "middle"]}, "hwnd": {"type": "integer"}, "title_contains": {"type": "string"}}), serde_json::json!(["x", "y"]))},
            {"name": "drag", "description": "Drag from one point to another (press, move in steps, release). For moving windows, selecting text, drag & drop. Optional hwnd or title_contains targets a window: both endpoints are then relative to that window's top-left, resolved at execution time.",
             "inputSchema": s(serde_json::json!({"from_x": {"type": "integer"}, "from_y": {"type": "integer"}, "to_x": {"type": "integer"}, "to_y": {"type": "integer"}, "button": {"type": "string", "enum": ["left", "right", "middle"]}, "hwnd": {"type": "integer"}, "title_contains": {"type": "string"}}), serde_json::json!(["from_x", "from_y", "to_x", "to_y"]))},
            {"name": "activate_window", "description": "Bring a window to the front by hwnd or title_contains (restores it first if minimized). Subject to the sharing scope.",
             "inputSchema": s(serde_json::json!({"hwnd": {"type": "integer"}, "title_contains": {"type": "string"}}), serde_json::json!([]))},
            {"name": "scroll", "description": "Scroll the wheel at screen coordinates (notches, negative = down). Optional hwnd or title_contains targets a window: x/y are then relative to that window's top-left, resolved at execution time.",
             "inputSchema": s(serde_json::json!({"x": {"type": "integer"}, "y": {"type": "integer"}, "notches": {"type": "integer"}, "hwnd": {"type": "integer"}, "title_contains": {"type": "string"}}), serde_json::json!(["x", "y"]))},
            {"name": "type_text", "description": "Type a Unicode string. While typing, the target window's IME is closed (and restored afterwards), so the text lands exactly as given instead of being caught by IME conversion. The action log normally records the typed text (first 100 characters plus the total length); pass \"secure\": true for secrets such as passwords or one-time codes - the log then records only \"(secure, N chars)\" and never the content.",
             "inputSchema": s(serde_json::json!({"text": {"type": "string"}, "secure": {"type": "boolean"}}), serde_json::json!(["text"]))},
            {"name": "key", "description": "Press a key or combo like \"ctrl+l\", \"enter\", \"alt+tab\".",
             "inputSchema": s(serde_json::json!({"keys": {"type": "string"}}), serde_json::json!(["keys"]))},
            {"name": "ime_status", "description": "Read the foreground window's IME state: open/closed and the conversion mode (hiragana / katakana / alphanumeric), decoded from the raw IME_CMODE flags. Read-only; never changes the IME state. Returns mode \"unavailable\" with a note when the state cannot be read (e.g. the foreground window has no IME window).",
             "inputSchema": s(serde_json::json!({}), serde_json::json!([]))},
            {"name": "ui_list", "description": "List the windows UI Automation can see within the sharing scope (hwnd, title, process id, bounding rect, whether UIA answered, rough element count). Read-only. Requires the owner to have enabled UI Automation in the bridge window; not available in region scope.",
             "inputSchema": s(serde_json::json!({}), serde_json::json!([]))},
            {"name": "ui_detail", "description": "Read the UI Automation element tree of one window (hwnd or title_contains; in window scope the shared window is the default and the only target). Returns compact rows (name, control type, absolute bounding rect, is_enabled, is_offscreen, depth), optionally filtered by name_contains / control_type, capped by max_depth / max_items and a time budget; \"truncated\": true means the walk was cut. Read-only: elements are a map - act on the returned rects with the normal input tools. Requires UI Automation enabled by the owner; not available in region scope.",
             "inputSchema": s(serde_json::json!({"hwnd": {"type": "integer"}, "title_contains": {"type": "string"}, "name_contains": {"type": "string"}, "control_type": {"type": "string"}, "max_depth": {"type": "integer"}, "max_items": {"type": "integer"}}), serde_json::json!([]))},
            {"name": "ui_invoke", "description": "Act on ONE UI Automation element via its pattern - NOT via pixel input. The element is re-resolved at execution time within one window (hwnd or title_contains; in window scope the shared window is the default and the only target), matched by name (exact match unless name_contains is true) plus optional control_type; the call fails if zero or several elements match. Actions: invoke (Invoke pattern), toggle (Toggle), expand / collapse (ExpandCollapse), select (SelectionItem), set_value (Value; requires \"value\"). This bypasses the pixel path entirely: it can act on covered or off-screen elements. Requires BOTH UI Automation and UIA operation to be enabled by the owner in the bridge window; not available in region scope.",
             "inputSchema": s(serde_json::json!({"hwnd": {"type": "integer"}, "title_contains": {"type": "string"}, "name": {"type": "string"}, "name_contains": {"type": "boolean"}, "control_type": {"type": "string"}, "action": {"type": "string", "enum": ["invoke", "toggle", "expand", "collapse", "select", "set_value"]}, "value": {"type": "string"}}), serde_json::json!(["name", "action"]))},
            {"name": "batch", "description": "Run several input tools in order as one call: {\"ops\": [{\"tool\": \"click\", \"args\": {...}}, ...]}. Only input tools are allowed (click, mouse_move, scroll, drag, mouse_down, mouse_up, key, type_text, activate_window). Each op goes through the normal dispatch (sharing gate, scope checks, action log). Stops at the first error; the result lists every op as ok / error / skipped.",
             "inputSchema": s(serde_json::json!({"ops": {"type": "array", "items": {"type": "object", "properties": {"tool": {"type": "string"}, "args": {"type": "object"}}, "required": ["tool"]}}}), serde_json::json!(["ops"]))}
        ]
    })
}

// ---------- ペアリング (初回の鍵登録, Bluetooth 式) ----------

fn rpc_result(id: serde_json::Value, result: serde_json::Value) -> serde_json::Value {
    serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn rpc_error(id: serde_json::Value, code: i64, message: &str) -> serde_json::Value {
    serde_json::json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// ペアリングを受け付けられる状態か:
/// (a) 鍵がまだ 1 つも登録されていない、または
/// (b) 持ち主がピッカー窓から受付を有効化 (120 秒) している
fn pairing_available(shared: &Shared) -> bool {
    if shared.keys.lock().unwrap().is_empty() {
        return true;
    }
    shared
        .pairing_armed_until
        .lock()
        .unwrap()
        .map(|t| std::time::Instant::now() < t)
        .unwrap_or(false)
}

/// ペアリングが拒否・期限切れになったらクールダウンを開始する。
/// この間 pair_request は受け付けない (ダイアログの連打や、名前を
/// 変えての再試行を抑える)
fn begin_pairing_cooldown(shared: &Shared) {
    *shared.pairing_cooldown_until.lock().unwrap() =
        Some(std::time::Instant::now() + std::time::Duration::from_secs(60));
    log_line("pairing cooldown: requests refused for 60s (after denial/expiry)");
}

/// クールダウン中かどうか
fn pairing_in_cooldown(shared: &Shared) -> bool {
    shared
        .pairing_cooldown_until
        .lock()
        .unwrap()
        .map(|t| std::time::Instant::now() < t)
        .unwrap_or(false)
}

/// 署名リプレイ対策: 検証済みの (key_id, 署名) の組を記録し、
/// 同じ組が再び来たら false を返す。記録は署名の有効窓 (±120 秒) を
/// 十分に覆う 300 秒保持し、古いものはその場で掃除する
fn check_and_record_signature(shared: &Shared, key_id: &str, signature: &str) -> bool {
    let entry = format!("{}\n{}", key_id.trim(), signature.trim());
    let now = std::time::Instant::now();
    let mut seen = shared.seen_signatures.lock().unwrap();
    seen.retain(|(_, at)| now.duration_since(*at) < std::time::Duration::from_secs(300));
    if seen.iter().any(|(e, _)| *e == entry) {
        return false;
    }
    seen.push((entry, now));
    true
}

fn pair_request_rpc(shared: &Shared, req: &serde_json::Value, peer: &str) -> serde_json::Value {
    let id = req.get("id").cloned().unwrap_or(serde_json::Value::Null);
    let params = req.get("params").cloned().unwrap_or(serde_json::json!({}));
    if pairing_in_cooldown(shared) {
        log_line(&format!("pairing request refused (cooldown) from {}", peer));
        return rpc_error(id, -32000, "pairing is in cooldown after a denial or expiry: try again in a minute");
    }
    if !pairing_available(shared) {
        return rpc_error(id, -32000, "pairing is not available: register a key first, or arm pairing from the TouchCursorMCP window");
    }
    let name: String = params
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .chars()
        .take(64)
        .collect();
    let pub_text = params.get("public_key").and_then(|v| v.as_str()).unwrap_or("");
    let Some(key) = auth::parse_one_key(pub_text) else {
        return rpc_error(id, -32602, "invalid public_key");
    };
    let nonce_text = params.get("nonce").and_then(|v| v.as_str()).unwrap_or("");
    let Ok(nonce_raw) = STANDARD.decode(nonce_text) else {
        return rpc_error(id, -32602, "invalid nonce (base64 expected)");
    };
    let Ok(client_nonce): Result<[u8; 16], _> = nonce_raw.try_into() else {
        return rpc_error(id, -32602, "nonce must be 16 bytes");
    };
    // サーバ nonce と pairing_id は OS の乱数から (getrandom は Windows では
    // BCryptGenRandom が裏側)
    let mut server_nonce = [0u8; 16];
    let mut id_bytes = [0u8; 16];
    if getrandom::fill(&mut server_nonce).is_err() || getrandom::fill(&mut id_bytes).is_err() {
        return rpc_error(id, -32000, "random source unavailable");
    }
    let pairing_id: String = id_bytes.iter().map(|b| format!("{:02x}", b)).collect();
    let code = auth::pairing_code(&key.to_bytes(), &client_nonce, &server_nonce);
    let mut stale_expired = false;
    {
        let mut g = shared.pairing.lock().unwrap();
        if let Some(p) = g.as_mut() {
            if p.status == PairStatus::Pending {
                if std::time::Instant::now() <= p.expires_at {
                    return rpc_error(id, -32001, "pairing already in progress");
                }
                // 前の要求が期限切れのまま残っていた: 期限切れとして
                // 確定させ、クールダウンに入る (この要求は受けない)
                p.status = PairStatus::Expired;
                p.finished_at = Some(std::time::Instant::now());
                stale_expired = true;
            }
        }
        if !stale_expired {
            // 終わった記録はここで掃除して新しい要求に置き換える
            *g = Some(Pairing {
                id: pairing_id.clone(),
                name: name.clone(),
                peer: peer.to_string(),
                key,
                code: code.clone(),
                server_nonce,
                expires_at: std::time::Instant::now() + std::time::Duration::from_secs(120),
                status: PairStatus::Pending,
                finished_at: None,
            });
        }
    }
    if stale_expired {
        log_line("pairing expired (no response within 120s)");
        begin_pairing_cooldown(shared);
        return rpc_error(id, -32000, "pairing is in cooldown after a denial or expiry: try again in a minute");
    }
    log_line(&format!(
        "pairing request from \"{}\" ({}, key {})",
        name,
        peer,
        auth::fingerprint(&key)
    ));
    // ダイアログ表示は GUI スレッドへ依頼する (HTTP はブロックしない)
    gui::notify_pairing();
    rpc_result(
        id,
        serde_json::json!({
            "pairing_id": pairing_id,
            "server_nonce": STANDARD.encode(server_nonce),
            "code": code,
            "expires_in": 120
        }),
    )
}

fn pair_status_rpc(shared: &Shared, req: &serde_json::Value) -> serde_json::Value {
    let id = req.get("id").cloned().unwrap_or(serde_json::Value::Null);
    let params = req.get("params").cloned().unwrap_or(serde_json::json!({}));
    let want = params.get("pairing_id").and_then(|v| v.as_str()).unwrap_or("");
    let mut g = shared.pairing.lock().unwrap();
    // 終了から時間が経った記録は掃除する
    if let Some(p) = g.as_ref() {
        if let Some(fin) = p.finished_at {
            if fin.elapsed() > std::time::Duration::from_secs(300) {
                *g = None;
            }
        }
    }
    let Some(p) = g.as_mut() else {
        return rpc_error(id, -32602, "unknown pairing_id");
    };
    if p.id != want {
        return rpc_error(id, -32602, "unknown pairing_id");
    }
    let mut just_expired = false;
    if p.status == PairStatus::Pending && std::time::Instant::now() > p.expires_at {
        p.status = PairStatus::Expired;
        p.finished_at = Some(std::time::Instant::now());
        just_expired = true;
    }
    let status = match p.status {
        PairStatus::Pending => "pending",
        PairStatus::Approved => "approved",
        PairStatus::Denied => "denied",
        PairStatus::Expired => "expired",
    };
    drop(g);
    if just_expired {
        log_line("pairing expired (no response within 120s)");
        begin_pairing_cooldown(shared);
    }
    rpc_result(id, serde_json::json!({"status": status}))
}

// ---------- HTTP / JSON-RPC ----------

fn handle_rpc(shared: &Shared, req: &serde_json::Value) -> Option<serde_json::Value> {
    let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let id = req.get("id").cloned().unwrap_or(serde_json::Value::Null);
    if method.starts_with("notifications/") {
        return None; // 通知には返事しない
    }
    let result = match method {
        "initialize" => serde_json::json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "TouchCursorMCP", "version": env!("CARGO_PKG_VERSION")}
        }),
        "ping" => serde_json::json!({}),
        "tools/list" => tools_list(),
        "tools/call" => {
            let params = req.get("params").cloned().unwrap_or(serde_json::json!({}));
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(serde_json::json!({}));
            call_tool(shared, name, &args)
        }
        _ => {
            return Some(serde_json::json!({
                "jsonrpc": "2.0", "id": id,
                "error": {"code": -32601, "message": format!("method not found: {}", method)}
            }));
        }
    };
    Some(serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

fn respond(stream: &mut TcpStream, status: &str, body: &[u8], content_type: &str) {
    let head = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        status,
        content_type,
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

/// 本文サイズの上限。これを超える Content-Length は、認証の前に
/// 本文を読まずに切る (巨大な長さを宣言してメモリを食わせる
/// 未認証 DoS への対策)。通常の JSON-RPC は数 KB しかない
const MAX_BODY_BYTES: usize = 1024 * 1024;

fn handle_conn(shared: Arc<Shared>, mut stream: TcpStream) {
    let peer = stream
        .peer_addr()
        .map(|a| a.ip().to_string())
        .unwrap_or_default();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() {
        return;
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("").to_string();
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => return,
            Ok(_) => {
                let t = line.trim();
                if t.is_empty() {
                    break;
                }
                if let Some((k, v)) = t.split_once(':') {
                    let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().to_string());
                    if k == "content-length" {
                        content_length = v.parse().unwrap_or(0);
                    }
                    headers.push((k, v));
                }
            }
            Err(_) => return,
        }
    }
    if method == "GET" && path == "/health" {
        respond(&mut stream, "200 OK", b"{\"ok\":true}", "application/json");
        return;
    }
    if !(method == "POST" && path == "/mcp") {
        respond(&mut stream, "404 Not Found", b"not found", "text/plain");
        return;
    }
    // 本文の上限チェックは認証より前 (そもそも読まない)。上限を
    // 超えたら本文を読まずに切断する
    if content_length > MAX_BODY_BYTES {
        log_line(&format!(
            "request refused: body too large ({} bytes, limit {}) from {}",
            content_length, MAX_BODY_BYTES, peer
        ));
        respond(&mut stream, "413 Payload Too Large", b"body too large", "text/plain");
        return;
    }
    let mut body = vec![0u8; content_length];
    if content_length > 0 && reader.read_exact(&mut body).is_err() {
        return;
    }
    let header = |name: &str| {
        headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    let Ok(req) = serde_json::from_slice::<serde_json::Value>(&body) else {
        respond(&mut stream, "400 Bad Request", b"bad json", "text/plain");
        return;
    };
    // ペアリングだけは認証なしで受ける (鍵登録そのものが目的なので)。
    // それ以外のメソッドは従来どおり署名必須
    let rpc_method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
    if rpc_method == "pair_request" || rpc_method == "pair_status" {
        let res = if rpc_method == "pair_request" {
            pair_request_rpc(&shared, &req, &peer)
        } else {
            pair_status_rpc(&shared, &req)
        };
        let bytes = serde_json::to_vec(&res).unwrap_or_default();
        respond(&mut stream, "200 OK", &bytes, "application/json");
        return;
    }
    // 認証
    let keys = shared.keys.lock().unwrap().clone();
    if keys.is_empty() {
        respond(&mut stream, "503 Service Unavailable", b"no authorized keys configured", "text/plain");
        return;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let ts: i64 = header("x-timestamp").parse().unwrap_or(0);
    let verified = auth::verify(
        &keys,
        &header("x-key-id"),
        &header("x-signature"),
        ts,
        &method,
        &path,
        &body,
        now,
    );
    if !verified {
        // 認証失敗は監査ログに残す (未知の鍵か、署名/時刻の不一致か)
        let presented: Option<[u8; 32]> = STANDARD
            .decode(header("x-key-id").trim())
            .ok()
            .and_then(|raw| raw.try_into().ok());
        let known = presented
            .map(|b| keys.iter().any(|k| k.to_bytes() == b))
            .unwrap_or(false);
        let why = if known {
            "signature mismatch or stale timestamp"
        } else {
            "unknown key"
        };
        let kid_prefix: String = header("x-key-id").chars().take(8).collect();
        log_line(&format!("auth failed: {} (key-id {}...)", why, kid_prefix));
        respond(&mut stream, "401 Unauthorized", b"unauthorized", "text/plain");
        return;
    }
    // 署名リプレイ対策: 検証に通っても、同一署名の再送は拒否する
    if !check_and_record_signature(&shared, &header("x-key-id"), &header("x-signature")) {
        log_line(&format!("auth failed: replayed signature rejected (from {})", peer));
        respond(&mut stream, "401 Unauthorized", b"replayed signature", "text/plain");
        return;
    }
    match handle_rpc(&shared, &req) {
        Some(res) => {
            let bytes = serde_json::to_vec(&res).unwrap_or_default();
            respond(&mut stream, "200 OK", &bytes, "application/json");
        }
        None => {
            respond(&mut stream, "202 Accepted", b"", "text/plain");
        }
    }
}

fn run_server(shared: Arc<Shared>) {
    let addr = format!("{}:{}", shared.bind, shared.port);
    let listener = TcpListener::bind(&addr).expect("bind failed");
    // 「listening」行もログタブに出すため、ピッカー (ログ欄) の
    // 登録が済むまで表示だけ待つ。bind は済んでいるので接続は
    // バックログに溜まり、リッスン開始自体は遅れない。GUI が
    // 作られなかった場合に備えて上限付き (過ぎたらそのまま出す)
    for _ in 0..500 {
        if *LOG_EDIT_HWND.lock().unwrap() != 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    log_line(&format!("[TouchCursorMCP] listening on {}", addr));
    for stream in listener.incoming() {
        match stream {
            Ok(s) => {
                // 読み取りタイムアウト: ヘッダや本文を送り切らない
                // 接続がスレッドを掴んだままにならないようにする。
                // /health やペアリングも含め全経路で効く
                let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(10)));
                let shared = Arc::clone(&shared);
                std::thread::spawn(move || handle_conn(shared, s));
            }
            Err(_) => continue,
        }
    }
}

fn main() {
    // 窓を作る前に DPI 対応を宣言する (Per-Monitor V2)。スケーリング
    // 環境で座標が仮想化され、キャプチャ矩形が実画面とずれるのを防ぐ
    win32::enable_dpi_awareness();
    // ini が無ければ load_config が既定を書く (ブリッジ自身の記録)。
    // 初回でもそのまま起動し、鍵は窓でのペアリング承認で登録する
    let loaded = load_config();
    // コンソール非表示の設定なら、できるだけ早い段階で窓を隠す。
    // 隠すだけでコンソールは切り離さないので、以降の println! も
    // 裏でコンソールに残り続ける (再表示すれば履歴ごと読める)
    if !loaded.show_console {
        win32::set_console_visible(false);
        // コンソール窓の出現が遅れる環境 (Windows Terminal 等) 向けに、
        // 現れるまでポーリングして隠す方も併走させる
        win32::hide_console_when_ready();
    }
    // 前提: TouchCursor から起動されること。単独では意味がないので、
    // 親が TouchCursor.exe でなければ起動しない
    match win32::parent_process() {
        Some((parent_pid, name)) if name.eq_ignore_ascii_case("TouchCursor.exe") => {
            std::thread::spawn(move || {
                win32::wait_parent_exit(parent_pid);
                println!("[TouchCursorMCP] TouchCursor exited - exiting.");
                std::process::exit(0);
            });
        }
        _ => {
            win32::message_box(
                "TouchCursorMCP は TouchCursor から起動してください。\n(TouchCursor のパッドの MCP ボタン、またはトレイの「MCPを開始」)",
                "TouchCursorMCP",
            );
            return;
        }
    }
    // 起動バナー (版数と鍵の数) は gui 側で、ログタブの編集
    // コントロールを登録した直後に log_line で出す (ここで
    // println すると窓がまだ無く、タブに届かないため)
    let initial_scope = "screen".to_string(); // 初期値。範囲は窓で選ぶ
    let shared = Arc::new(Shared {
        bind: loaded.bind,
        port: loaded.port,
        keys: Mutex::new(loaded.keys),
        sharing: std::sync::atomic::AtomicBool::new(false),
        scope: Mutex::new(initial_scope),
        shared_hwnd: Mutex::new(None),
        shared_region: Mutex::new(None),
        shared_monitor: Mutex::new(None),
        shared_monitor_index: Mutex::new(0),
        picker_windows: Mutex::new(Vec::new()),
        picker_monitors: Mutex::new(Vec::new()),
        pairing: Mutex::new(None),
        pairing_armed_until: Mutex::new(None),
        pairing_cooldown_until: Mutex::new(None),
        seen_signatures: Mutex::new(Vec::new()),
        pressed_buttons: Mutex::new(std::collections::HashSet::new()),
        frame_color: Mutex::new(loaded.frame_color),
        frame_width: Mutex::new(loaded.frame_width),
        last_scope: Mutex::new(loaded.last_scope),
        auto_start_scope: Mutex::new(loaded.auto_start_scope),
        uia_enabled: Mutex::new(loaded.uia_enabled),
        uia_invoke_enabled: Mutex::new(loaded.uia_invoke_enabled),
        show_console: Mutex::new(loaded.show_console),
        uia_view: Mutex::new(UiaViewState {
            seq: 0,
            snapshot: None,
            fetch_error: None,
        }),
    });
    {
        let s = Arc::clone(&shared);
        std::thread::spawn(move || run_server(s));
    }
    gui::run(Arc::clone(&shared));
}

// ---------- 共有ピッカー窓 ----------

mod gui {
    use super::{auth, begin_pairing_cooldown, log_line, persist_bool_flag, persist_frame_settings, persist_keys, persist_scope_settings, publish_uia_fetch_error, publish_uia_snapshot, register_log_edit, uia_acquire_detail, uia_acquire_list, win32, PairStatus, Shared, UiaSnapshot};
    use touchcursor_mcp::frame;
    use touchcursor_mcp::scope;
    use touchcursor_mcp::uia;
    use std::ffi::c_void;
    use std::sync::{Arc, Mutex};

    type Hwnd = isize;
    const WM_DESTROY: u32 = 0x0002;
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
        fn SetTimer(hwnd: Hwnd, id: usize, elapse: u32, proc_: usize) -> usize;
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
        for id in [ID_RADIO_SCREEN, ID_RADIO_WINDOW, ID_RADIO_REGION, ID_RADIO_MONITOR, ID_LIST, ID_MONITOR_LIST, ID_REGION_SELECT, ID_START] {
            EnableWindow(GetDlgItem(hwnd, id), if on { 0 } else { 1 });
        }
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
                "自由（矩形）"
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

    /// 現在のタブ (0 = 共有 / 1 = ペアリング・鍵 / 2 = UIA / 3 = ログ)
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
        for id in [ID_PAIR, ID_KEY_LABEL, ID_KEY_LIST, ID_KEY_DELETE] {
            ShowWindow(GetDlgItem(hwnd, id), if keys_tab { 5 } else { 0 });
        }
        for id in [
            ID_UIA_HEADING,
            ID_UIA_ENABLE,
            ID_UIA_INVOKE,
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
        let scope = s.scope.lock().unwrap().clone();
        if scope == "region" {
            return Err("自由（矩形）の範囲では使えません".to_string());
        }
        Ok(scope)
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
            "クライアント がペアリングを求めています".to_string()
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
            WM_APP_PAIRING => {
                show_pair_dialog(hwnd);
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
                                set_status(hwnd, "まず「範囲を選ぶ」で矩形を選んでください");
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
                            "共有中： 自由（矩形）".to_string()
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
                        let s = shared();
                        s.sharing.store(false, std::sync::atomic::Ordering::SeqCst);
                        set_sharing_ui(hwnd, false);
                        set_status(hwnd, "停止しました");
                        log_line("sharing stopped");
                        update_frame();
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
                        // 操作は読み取りの下位: 読み取りを切ったら
                        // 操作も外して無効化する。読み取りを入れ直
                        // しても操作は自動では戻らない (チェック
                        // し直すのが明示の許可になる)
                        let invoke_h = GetDlgItem(hwnd, ID_UIA_INVOKE);
                        if !on && *s.uia_invoke_enabled.lock().unwrap() {
                            SendMessageW(invoke_h, BM_SETCHECK as u32, 0, 0);
                            *s.uia_invoke_enabled.lock().unwrap() = false;
                            persist_bool_flag("uia_invoke_enabled", false);
                            log_line("UI Automation (operate): disabled");
                        }
                        EnableWindow(invoke_h, if on { 1 } else { 0 });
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
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, w, l),
        }
    }

    pub fn run(shared: Arc<Shared>) {
        *SHARED.lock().unwrap() = Some(Arc::clone(&shared));
        unsafe {
            let font = CreateFontW(-px(13), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 3, 0, wide("Yu Gothic UI").as_ptr());
            *FONT.lock().unwrap() = font;
            let big = CreateFontW(-px(40), 0, 0, 0, 700, 0, 0, 0, 1, 0, 0, 3, 0, wide("Yu Gothic UI").as_ptr());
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
            // を切り替える (鍵まわりを同じ窓に積んだら縦に収まら
            // なくなったため)。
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
            for (i, label) in ["共有", "ペアリング・鍵", "UIA", "ログ"].iter().enumerate() {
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
            let _r_region = child(hwnd, "BUTTON", "自由（矩形）", 0x00000009, 204, 68, 96, 22, ID_RADIO_REGION);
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
            // 最後の取得の表示。RPC (ui_list / ui_detail) と、この
            // タブの手動取得の両方がここへ出す (Shared の
            // uia_view 経由で、タイマが反映する)
            child(hwnd, "STATIC", "最後の取得：まだありません", 0, 16, 140, 368, 20, ID_UIA_LAST_LABEL);
            child(hwnd, "BUTTON", "窓一覧を取得", 0, 16, 166, 150, 28, ID_UIA_FETCH_LIST);
            child(hwnd, "BUTTON", "選択した窓の要素を取得", 0, 174, 166, 210, 28, ID_UIA_FETCH_DETAIL);
            // 取得内容の表 (レポート形式の ListView)。列は
            // 名前 / 種別 / 矩形 / 補足
            let uia_table = child(
                hwnd,
                "SysListView32",
                "",
                0x00000001 | 0x00000004 | 0x00000008 | 0x00800000 | 0x00200000 | 0x00100000, // LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS | WS_BORDER | WS_VSCROLL | WS_HSCROLL
                16,
                202,
                368,
                272,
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
            // 操作は読み取りの下位: 読み取りがオフで始まるなら、
            // 操作はチェックを外して無効化した状態にする (ini に
            // 操作だけオンが残っていても、見た目と実効を一致させ
            // る。共有状態への反映だけで ini は書き換えない)
            if !*shared.uia_enabled.lock().unwrap() {
                SendMessageW(GetDlgItem(hwnd, ID_UIA_INVOKE), BM_SETCHECK as u32, 0, 0);
                *shared.uia_invoke_enabled.lock().unwrap() = false;
                EnableWindow(GetDlgItem(hwnd, ID_UIA_INVOKE), 0);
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
}
