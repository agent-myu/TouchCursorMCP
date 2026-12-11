//! 設定 (ini) の読み込みと書き戻し。

use base64::{engine::general_purpose::STANDARD, Engine};
use touchcursor_mcp::auth;
use touchcursor_mcp::frame;
use touchcursor_mcp::netprofile;
use touchcursor_mcp::scope;
use touchcursor_mcp::uia;


// ---------- 設定 ----------

pub struct Config {
    pub bind: String,
    pub port: u16,
    pub keys: Vec<ed25519_dalek::VerifyingKey>,
    /// 枠（共有中の実線枠／プレビュー枠）の色 (COLORREF)
    pub frame_color: u32,
    /// 枠の太さ (物理ピクセル)
    pub frame_width: i32,
    /// 前回共有した範囲 (ピッカーの初期選択と自動開始の対象)
    pub last_scope: Option<scope::SavedScope>,
    /// 起動時に前回の範囲で共有を自動開始するか (既定オフ)
    pub auto_start_scope: bool,
    /// UI Automation の読み取り (ui_list / ui_detail) を有効にするか
    /// (既定オフ。ピッカーのチェックボックスで持ち主が切り替える)
    pub uia_enabled: bool,
    /// UI Automation の操作 (ui_invoke) も有効にするか (既定オフ。
    /// 読み取りとは別のチェックボックスで、uia_enabled がオンの
    /// ときだけ効く)
    pub uia_invoke_enabled: bool,
    /// 最小化中の窓を前面に移動可能にするか (既定オフ。
    /// 範囲 / モニタ scope で、最小化窓への restore
    /// (ui_invoke) だけを許可する。一覧への表示はこの設定に
    /// 関わらず常時行い、中身の読み取りや通常の操作は
    /// 最小化中は許可しない。読み取りとは別のチェック
    /// ボックスで、uia_enabled がオンのときだけ効く)
    pub uia_include_minimized: bool,
    /// コンソール窓 (アクションログの表示先) を表示するか
    /// (既定オン。ピッカーのチェックボックスで持ち主が切り替え、
    /// オフでも窓を隠すだけでログ出力自体は止まらない)
    pub show_console: bool,
    /// 公開口 (Tailscale Funnel の転送先) を有効にするか
    /// (既定オフ)。有効なときだけ、標準口とは別に 127.0.0.1 の
    /// 公開口でも待ち受ける。ピッカーの「ペアリング・鍵」タブで
    /// 持ち主が切り替え、反映は再起動後
    pub public_enabled: bool,
    /// 公開口のポート番号 (既定 8378)
    pub public_port: u16,
    /// ゲートトークンの SHA-256 ハッシュ (未発行なら空)。
    /// 公開口ではこのトークンの提示 (X-Gate-Token ヘッダ) が
    /// 無い接続を、署名認証より手前で全部落とす
    pub gate_token_hash: String,
}

pub fn exe_dir() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}

pub const DEFAULT_INI: &str = "\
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
# Public listener for Tailscale Funnel. When public_enabled=1
# the bridge additionally listens on 127.0.0.1:public_port,
# meant to be the target of `tailscale funnel`. That port is
# gated: every request must present the gate token in an
# X-Gate-Token header before signature auth even runs, and
# pairing is never accepted there. gate_token_hash is the
# SHA-256 of the token (the token itself is never stored;
# it is shown once in the sharing window when issued).
# Toggled from the sharing window; applied at startup.
public_enabled=0
public_port=8378
gate_token_hash=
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
        frame_width: frame::DEFAULT_FRAME_WIDTH,
        last_scope: None,
        auto_start_scope: false,
        uia_enabled: false,
        uia_invoke_enabled: false,
        uia_include_minimized: false,
        show_console: true,
        public_enabled: false,
        public_port: netprofile::DEFAULT_PUBLIC_PORT,
        gate_token_hash: String::new(),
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
            "uia_include_minimized" => cfg.uia_include_minimized = uia::parse_uia_flag(v),
            // 既定がオンのフラグなので、明示的な 0 のときだけ
            // オフにする (行が無い旧 ini でも従来どおり表示する)
            "show_console" => cfg.show_console = v.trim() != "0",
            "public_enabled" => cfg.public_enabled = netprofile::parse_public_enabled(v),
            "public_port" => cfg.public_port = netprofile::parse_public_port(v),
            "gate_token_hash" => cfg.gate_token_hash = v.trim().to_string(),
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
fn write_ini(path: &std::path::Path, content: &str) {
    use std::io::Write;
    let tmp = path.with_extension("ini.tmp");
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
}

/// 登録済み鍵を ini に書き戻す (ペアリング承認時)。
/// bind / port など他の行はそのまま残し、authorized_keys 行だけ差し替える
pub fn persist_keys(keys: &[ed25519_dalek::VerifyingKey]) {
    let _ini_guard = INI_LOCK.lock().unwrap();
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
    write_ini(&path, &(out.join("\n") + "\n"));
}

/// 枠の色と太さを ini に書き戻す (ピッカーでの変更時)。
/// 他の行はそのまま残し、frame_color / frame_width 行だけ
/// 差し替える (無ければ末尾に足す)
pub fn persist_frame_settings(color: u32, width: i32) {
    let _ini_guard = INI_LOCK.lock().unwrap();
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
    write_ini(&path, &(out.join("\n") + "\n"));
}

/// 前回範囲と自動開始の有効/無効を ini に書き戻す (共有開始時と
/// チェックボックスの変更時)。他の行はそのまま残し、対象の行
/// だけ差し替える (無ければ末尾に足す)
pub fn persist_scope_settings(saved: Option<&scope::SavedScope>, auto_start: bool) {
    let _ini_guard = INI_LOCK.lock().unwrap();
    let path = exe_dir().join("TouchCursorMCP.ini");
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
    write_ini(&path, &(out.join("\n") + "\n"));
}

/// 公開口の設定 (有効/無効とポート) を ini に書き戻す
/// (ピッカーでの変更時)。persist_frame_settings と同じく、
/// 対象の行だけ差し替える (無ければ末尾に足す)
pub fn persist_public_settings(enabled: bool, port: u16) {
    let _ini_guard = INI_LOCK.lock().unwrap();
    let path = exe_dir().join("TouchCursorMCP.ini");
    let updates = [
        (
            "public_enabled",
            if enabled { "1".to_string() } else { "0".to_string() },
        ),
        ("public_port", port.to_string()),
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
    write_ini(&path, &(out.join("\n") + "\n"));
}

/// ゲートトークンのハッシュを ini に書き戻す (発行/無効化時)。
/// persist_keys と同じく、対象行だけ差し替える
pub fn persist_gate_token_hash(hash: &str) {
    let _ini_guard = INI_LOCK.lock().unwrap();
    let path = exe_dir().join("TouchCursorMCP.ini");
    let line = format!("gate_token_hash={}", hash);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|_| DEFAULT_INI.to_string());
    let mut out: Vec<String> = Vec::new();
    let mut replaced = false;
    for l in text.lines() {
        if l.trim_start().starts_with("gate_token_hash=") {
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
    write_ini(&path, &(out.join("\n") + "\n"));
}

/// 有効/無効フラグ 1 行を ini に書き戻す (ピッカーでのチェック
/// 変更時。uia_enabled / uia_invoke_enabled / show_console が共用)。
/// persist_keys と同じく、対象行だけ差し替える (無ければ末尾に足す)
pub fn persist_bool_flag(key: &str, on: bool) {
    let _ini_guard = INI_LOCK.lock().unwrap();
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
    write_ini(&path, &(out.join("\n") + "\n"));
}
