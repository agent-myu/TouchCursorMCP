//! 更新確認 (設定タブ)。picker 本体 (mod.rs) から分割 (A1)。
//! 振る舞いは分割前と同一で、共有状態は mod.rs の static 群を使う

use super::*;

// ---------- 更新確認 (設定タブ) ----------

/// 更新ワーカーから窓へ状態文面を渡し、完了コードを送る
/// (code は WM_APP_UPDATE の wparam: 0 = 継続中 / 1 = 完了 /
/// 2 = 完了 + 自己再起動 / 3 = 完了 (エラー))
pub(super) unsafe fn post_update(hwnd: Hwnd, code: usize, text: String) {
    UPDATE_STATUS_TEXT.lock().unwrap().push_back(text);
    PostMessageW(hwnd, WM_APP_UPDATE, code, 0);
}

/// 更新するかどうかの確認を窓のスレッドへ委譲する。
/// ダイアログ自体は WM_APP_UPDATE_CONFIRM を受けた wnd_proc が
/// 出し、結果はチャネルで返る。窓が閉じられて返信側が消えた
/// 場合はキャンセルとして扱う
pub(super) fn ask_update_confirm(hwnd: Hwnd, text: &str) -> bool {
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
pub(super) fn run_update_check(hwnd: Hwnd) {
    let current = env!("CARGO_PKG_VERSION");
    let include_rc = *shared().update_include_rc.lock().unwrap();
    let tag = match updater::fetch_latest_tag(include_rc) {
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

