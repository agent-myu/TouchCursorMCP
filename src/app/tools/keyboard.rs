//! キーボード系ツール (type_text / key / ime_status)。

use super::{err_logged, tool_text};
use crate::state::{log_line, one_line, Shared};
use crate::win32;
use touchcursor_mcp::ime;
use touchcursor_mcp::logtext;

pub(super) fn tool_type_text(shared: &Shared, scope: &str, name: &str, args: &serde_json::Value) -> serde_json::Value {
    let Some(text) = args.get("text").and_then(|v| v.as_str()) else {
        return err_logged(name, "text is required".into());
    };
    // 1 回の文字数上限 (M-2)
    if let Err(e) = touchcursor_mcp::limits::check_type_text_len(text) {
        return err_logged(name, e);
    }
    // 入力先の確定 (C-1): 窓指定があれば scope 内か
    // 確認して前面化し、無ければ現在のフォアグラウンド
    // 窓が scope 内であることを確認する
    if let Err(e) = prepare_key_target(shared, &scope, args) {
        return err_logged(name, e);
    }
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
    let sharing = shared.sharing.clone();
    // F15 の自窓前景の許可は窓指定なしのときだけ (窓指定時は
    // 対象と違う自窓へ打ち込まないよう従来どおり中断する)
    let allow_own_fg =
        args.get("hwnd").is_none() && args.get("title_contains").is_none();
    match win32::type_text(
        text,
        &|msg| log_line(msg),
        &move || sharing.load(std::sync::atomic::Ordering::SeqCst),
        &|hwnd| allow_own_fg && !shared.own_foreground_blocked(hwnd),
    ) {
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

pub(super) fn tool_ime_status(_shared: &Shared, _scope: &str, _name: &str, _args: &serde_json::Value) -> serde_json::Value {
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

pub(super) fn tool_key(shared: &Shared, scope: &str, name: &str, args: &serde_json::Value) -> serde_json::Value {
    let Some(keys) = args.get("keys").and_then(|v| v.as_str()) else {
        return err_logged(name, "keys is required".into());
    };
    // OS 脱出ショートカットは、共有範囲が画面全体で
    // ないとき禁止する (C-1: フォーカスが範囲外へ出て
    // 以後の入力が範囲外の窓へ届くのを防ぐ)
    if scope != "screen" && touchcursor_mcp::keyspec::is_escape_combo(keys) {
        return err_logged(
            name,
            format!(
                "scope={}: OS escape shortcuts (win+..., alt+tab, alt+esc, ctrl+esc) are not allowed",
                scope
            ),
        );
    }
    if let Err(e) = prepare_key_target(shared, &scope, args) {
        return err_logged(name, e);
    }
    let allow_own_fg =
        args.get("hwnd").is_none() && args.get("title_contains").is_none();
    match win32::key_combo(keys, &|hwnd| {
        allow_own_fg && !shared.own_foreground_blocked(hwnd)
    }) {
        Ok(()) => {
            log_line(&format!("key: {}", keys));
            tool_text("key sent".into())
        }
        Err(e) => err_logged(name, e),
    }
}

/// type_text / key の入力先を確定する (C-1)。キー入力は
/// フォアグラウンド窓へ届くため、クリック系の点チェックに
/// 相当する強制がここに要る。2 段階で確認する:
///
/// - 窓指定 (hwnd / title_contains) がある場合: activate_window
///   と同じ scope 規則で前チェックし (最小化窓は復元後矩形で
///   判定)、範囲外なら前面化せずエラー。範囲内なら必要に応じ
///   前面化し、GetForegroundWindow が対象窓になったことを
///   確定チェックしてから戻る。前面化に失敗したらエラーで、
///   入力は送らない。scope=window では所有ダイアログ
///   (ルート所有者が共有窓) が前面にある場合も対象とみなす
///   (モーダルダイアログは共有窓の一部。ネストしたモーダル
///   でも辿れるよう GA_ROOTOWNER で判定する)
/// - 窓指定が無い場合: scope が画面全体でなければ、現在の
///   フォアグラウンド窓が scope 内であることを確認する。
///   範囲外なら勝手に前面化せずエラー (持ち主が今使っている
///   窓へ入力を送らないため)
/// - 全 scope 共通で、フォアグラウンドが TouchCursorMCP 自身の
///   窓なら拒否する (F14。画面全体共有でも設定窓・承認
///   ダイアログをリモート操作させない)
pub fn prepare_key_target(
    shared: &Shared,
    scope: &str,
    args: &serde_json::Value,
) -> Result<(), String> {
    let hwnd_arg = args.get("hwnd").and_then(|v| v.as_i64());
    let title_arg = args.get("title_contains").and_then(|v| v.as_str());
    if hwnd_arg.is_none() && title_arg.is_none() {
        // 自窓ガード (F14): 画面全体共有でも、ピッカーや承認
        // ダイアログがフォーカスを持っている間はキー入力を
        // 受け付けない (list_windows の自プロセス除外と揃える)
        let fg = win32::foreground_window();
        if shared.own_foreground_blocked(fg) {
            return Err(format!(
                "scope={}: the foreground window is the TouchCursorMCP window itself; pass hwnd/title_contains to target another window",
                scope
            ));
        }
        // F15: 許可オンで設定窓等が前景なら、共有範囲の
        // 外にあってもキー入力を通す (ポインタの範囲免除と対)
        if win32::is_own_window(fg) {
            return Ok(());
        }
        // 窓指定なし: 現在のフォアグラウンド窓が scope 内かだけ見る
        return match scope {
            "window" => {
                let shared_hwnd = *shared.shared_hwnd.lock().unwrap();
                let fg = win32::foreground_window();
                if fg != 0
                    && (Some(fg) == shared_hwnd
                        || Some(win32::root_owner(fg)) == shared_hwnd)
                {
                    Ok(())
                } else {
                    Err("scope=window: the foreground window is not the shared window; pass hwnd/title_contains to target it explicitly".into())
                }
            }
            "region" | "monitor" => {
                let Some(region) = shared.fixed_scope_rect() else {
                    return Err(format!("scope={}: no {} selected", scope, scope));
                };
                let fg = win32::foreground_window();
                match win32::window_rect(fg) {
                    Some(r) if fg != 0 && r.intersect(&region).is_some() => Ok(()),
                    _ => Err(format!(
                        "scope={}: the foreground window is outside the shared {}; pass hwnd/title_contains to target a window inside it",
                        scope, scope
                    )),
                }
            }
            _ => Ok(()),
        };
    }
    // 窓指定あり: 前チェック (activate_window と同じ scope 規則)
    let wins = win32::list_windows();
    let target = if let Some(hwnd) = hwnd_arg {
        wins.iter().find(|w| w.hwnd == hwnd)
    } else {
        wins.iter().find(|w| w.title.contains(title_arg.unwrap()))
    };
    // 存在オラクルを潰す (M-1): 「見つからない」と「範囲外」
    // を同じ文面にし、非共有窓のタイトルも出さない
    let Some(target) = target else {
        return Err(format!("scope={}: window not found or outside scope", scope));
    };
    if scope == "window" && Some(target.hwnd) != *shared.shared_hwnd.lock().unwrap() {
        return Err("scope=window: window not found or outside scope".into());
    }
    if scope == "region" || scope == "monitor" {
        let Some(region) = shared.fixed_scope_rect() else {
            return Err(format!("scope={}: no {} selected", scope, scope));
        };
        let check_rect = if target.minimized {
            win32::window_normal_rect(target.hwnd).unwrap_or(target.rect)
        } else {
            target.rect
        };
        if check_rect.intersect(&region).is_none() {
            // 未発見と文面を揃える (M-1 存在オラクル対策)
            return Err(format!(
                "scope={}: window not found or outside scope",
                scope
            ));
        }
    }
    // 前面化＋確定チェック。フォーカスの移行は非同期に効く
    // ことがあるため、短く粘って確認する
    let is_target_fg = |fg: i64| {
        fg == target.hwnd
            || (scope == "window" && win32::root_owner(fg) == target.hwnd)
    };
    if !is_target_fg(win32::foreground_window()) {
        if !win32::activate_window(target.hwnd) {
            return Err("window is gone".into());
        }
        let mut ok = false;
        for _ in 0..30 {
            if is_target_fg(win32::foreground_window()) {
                ok = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if !ok {
            return Err(
                "could not bring the target window to the foreground; no input was sent"
                    .into(),
            );
        }
    }
    // 復帰後の実矩形でもう一度 scope を確認する (最小化窓は
    // 復元後矩形で事前判定したが、DPI やモニタ構成の変化で
    // 実際の復帰位置がずれていることがある)
    if scope == "region" || scope == "monitor" {
        if let Some(region) = shared.fixed_scope_rect() {
            match win32::window_rect(target.hwnd) {
                Some(r) if r.intersect(&region).is_some() => {}
                _ => {
                    return Err(format!(
                        "scope={}: window is outside the shared {} after activation; no input was sent",
                        scope, scope
                    ));
                }
            }
        }
    }
    // 前面化の直後に承認ダイアログ等の自窓が前面へ出ていたら、
    // 対象窓への入力にはならないので送らない (F14)
    // 窓指定の対象は他アプリの窓のはずなので、ここでは F15 の
    // 許可があっても自窓前景は拒否する (対象と違う窓へ
    // 打ち込まないため)
    if win32::is_own_window(win32::foreground_window()) {
        return Err(format!(
            "scope={}: the TouchCursorMCP window came to the foreground; no input was sent",
            scope
        ));
    }
    Ok(())
}
