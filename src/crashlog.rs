//! 起動時クラッシュ診断用の crash.log。
//!
//! 本体は Windows サブシステム exe で、コンソールが割り当てられる
//! 前 (あるいは show_console=0 のとき) に panic すると、既定の
//! panic 出力の行き先が無く「無言で終了した」ように見える。
//! その切り分けのため、panic の内容と起動の到達段階を exe と
//! 同じフォルダの crash.log へ追記する。
//!
//! 書き込み失敗は黙って捨てる (診断が本体を落としてはいけない)。
//! 毎起動でマイルストーン数行が増えるので、診断が終わったら
//! startup_mark の呼び出しごと外す想定。

use std::io::Write;
use std::sync::Mutex;

/// 複数スレッド (サーバ側 panic と GUI 側マイルストーン) の
/// 追記が混ざらないようにする。取得できないとき (panic した
/// スレッド自身が保持中など) はロック無しで書く方を優先する
static WRITE_LOCK: Mutex<()> = Mutex::new(());

fn append(text: &str) {
    let _guard = WRITE_LOCK.try_lock().ok();
    let path = crate::config::exe_dir().join("crash.log");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = f.write_all(text.as_bytes());
        let _ = f.flush();
    }
}

/// 起動の到達段階を 1 行残す。最後の行がどこかで、落ちた
/// 段階が分かる
pub fn startup_mark(msg: &str) {
    append(&format!(
        "[{}] startup: {}\n",
        crate::win32::local_datetime(),
        msg
    ));
}

/// panic フックを仕掛ける。crash.log へ日時・メッセージ・
/// 場所・バックトレースを追記してから、既定フック (標準
/// エラーへの出力) も従来どおり呼ぶ
pub fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "(non-string panic payload)".to_string()
        };
        let location = match info.location() {
            Some(loc) => format!("{}:{}:{}", loc.file(), loc.line(), loc.column()),
            None => "(unknown location)".to_string(),
        };
        let thread = std::thread::current();
        let thread_name = thread.name().unwrap_or("(unnamed)");
        let backtrace = std::backtrace::Backtrace::force_capture();
        append(&format!(
            "[{}] panic in thread '{}' at {}: {}\nbacktrace:\n{}\n",
            crate::win32::local_datetime(),
            thread_name,
            location,
            payload,
            backtrace
        ));
        default_hook(info);
    }));
}
