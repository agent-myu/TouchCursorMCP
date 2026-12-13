//! panic 記録用の crash.log (常設)。
//!
//! 本体は Windows サブシステム exe で、コンソールが割り当てられる
//! 前 (あるいは show_console=0 のとき) に panic すると、既定の
//! panic 出力の行き先が無く「無言で終了した」ように見える。
//! その切り分けのため、panic の内容を exe と同じフォルダの
//! crash.log へ追記する。panic のときだけ書くので、通常起動で
//! ファイルが育つことはない。
//!
//! 書き込み失敗は黙って捨てる (記録が本体を落としてはいけない)。

use std::io::Write;
use std::sync::Mutex;

/// 複数スレッドの panic 追記が混ざらないようにする。
/// 取得できないとき (panic したスレッド自身が保持中など) は
/// ロック無しで書く方を優先する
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
