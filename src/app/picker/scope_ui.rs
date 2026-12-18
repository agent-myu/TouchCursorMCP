//! 共有タブまわり (窓/モニタ一覧・scope・タブ・枠色)。picker 本体 (mod.rs) から分割 (A1)。
//! 振る舞いは分割前と同一で、共有状態は mod.rs の static 群を使う

use super::*;

pub(super) unsafe fn refresh_window_list(hwnd: Hwnd) {
    let s = shared();
    let list = GetDlgItem(hwnd, ID_LIST);
    let sharing = s.sharing.load(std::sync::atomic::Ordering::Relaxed);
    let is_window_scope = s.scope.lock().unwrap().as_str() == "window";
    let preferred_hwnd = if sharing {
        if is_window_scope {
            *s.shared_hwnd.lock().unwrap()
        } else {
            None
        }
    } else {
        let sel = SendMessageW(list, LB_GETCURSEL as u32, 0, 0);
        if sel >= 0 {
            s.picker_windows.lock().unwrap().get(sel as usize).copied()
        } else {
            None
        }
    };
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
    let keep = scope::find_window_index(&hwnds, preferred_hwnd);
    *s.picker_windows.lock().unwrap() = hwnds;
    if let Some(i) = keep {
        SendMessageW(list, LB_SETCURSEL as u32, i, 0);
    }
}

/// モニタリストを最新の列挙で作り直す。ラベルは
/// 「モニタ 1 (1920x1080)（プライマリ）」の形。共有中でモニタ
/// 共有中なら現在の共有モニタを優先し、選択が無ければ
/// プライマリを初期選択にする
pub(super) unsafe fn refresh_monitor_list(hwnd: Hwnd) {
    let s = shared();
    let list = GetDlgItem(hwnd, ID_MONITOR_LIST);
    let sharing = s.sharing.load(std::sync::atomic::Ordering::Relaxed);
    let is_monitor_scope = s.scope.lock().unwrap().as_str() == "monitor";
    let preferred_idx = if sharing {
        if is_monitor_scope {
            Some(*s.shared_monitor_index.lock().unwrap())
        } else {
            None
        }
    } else {
        let sel = SendMessageW(list, LB_GETCURSEL as u32, 0, 0);
        if sel >= 0 {
            s.picker_monitors.lock().unwrap().get(sel as usize).map(|e| e.0)
        } else {
            None
        }
    };
    SendMessageW(list, LB_RESETCONTENT as u32, 0, 0);
    let monitors = win32::list_monitors();
    let mut entries = Vec::new();
    let mut indices = Vec::new();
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
        indices.push(m.index);
    }
    *s.picker_monitors.lock().unwrap() = entries;
    if let Some(sel) = scope::select_monitor_index(&indices, preferred_idx, primary_sel) {
        SendMessageW(list, LB_SETCURSEL as u32, sel, 0);
    }
}

pub(super) unsafe fn set_sharing_ui(hwnd: Hwnd, on: bool) {
    // 共有中も範囲ラジオ・窓/モニタ一覧は有効のままにし、
    // 停止・再開なしで持ち主が共有範囲を切り替えられる (F17)。
    // 無効化するのは「共有を開始」ボタンのみ
    EnableWindow(GetDlgItem(hwnd, ID_START), if on { 0 } else { 1 });
    for id in [ID_RADIO_SCREEN, ID_RADIO_WINDOW, ID_RADIO_REGION, ID_RADIO_MONITOR] {
        EnableWindow(GetDlgItem(hwnd, id), 1);
    }
    sync_list_visibility(hwnd);
    // 「範囲選択」は範囲選択モードのときだけ有効。共有中も
    // 有効で、選び直し確定で範囲が差し替わる (F10 / F17)
    let region_mode = SendMessageW(GetDlgItem(hwnd, ID_RADIO_REGION), BM_GETCHECK as u32, 0, 0) == 1;
    EnableWindow(GetDlgItem(hwnd, ID_REGION_SELECT), if region_mode { 1 } else { 0 });
    EnableWindow(GetDlgItem(hwnd, ID_STOP), if on { 1 } else { 0 });
    // 「ピンを追加」(操作タブ) と「ピン追加」(共有タブ)
    // は共有中のみ
    EnableWindow(GetDlgItem(hwnd, ID_PIN_ADD), if on { 1 } else { 0 });
    EnableWindow(GetDlgItem(hwnd, ID_PIN_ADD_SHARE), if on { 1 } else { 0 });
    // 操作盤の開始／止める実行ボタンも共有状態に合わせる
    sync_operation_ui(hwnd);
}

/// 共有タブの窓/モニタリストの出し分け (同じ場所に重ねてあり、
/// モードに合う方だけ見せる)。ラジオ切替時とタブ切替時で同じ
/// 規則を使う。共有中もモードに合う一覧を有効のままにする (F17)
pub(super) unsafe fn sync_list_visibility(hwnd: Hwnd) {
    let window_mode = SendMessageW(GetDlgItem(hwnd, ID_RADIO_WINDOW), BM_GETCHECK as u32, 0, 0) == 1;
    let monitor_mode = SendMessageW(GetDlgItem(hwnd, ID_RADIO_MONITOR), BM_GETCHECK as u32, 0, 0) == 1;
    let share_tab = current_tab(hwnd) == TAB_SHARE as isize;
    let list = GetDlgItem(hwnd, ID_LIST);
    ShowWindow(list, if share_tab && window_mode { 5 } else { 0 });
    EnableWindow(list, if window_mode { 1 } else { 0 });
    let mlist = GetDlgItem(hwnd, ID_MONITOR_LIST);
    ShowWindow(mlist, if share_tab && monitor_mode { 5 } else { 0 });
    EnableWindow(mlist, if monitor_mode { 1 } else { 0 });
}

/// 範囲モードのラジオが切り替わったときの追随処理 (リストの
/// 出し分け、矩形選択ボタンの有効化、リストの再読み込み)。
/// ラジオの操作時と、起動時の前回範囲の初期選択とで同じ規則
/// を使うために切り出してある
pub(super) unsafe fn on_scope_mode_changed(hwnd: Hwnd) {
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

/// 現在の共有状態から `LiveScope` スナップショットを組み立てる
fn current_live_scope(s: &Shared) -> Option<scope::LiveScope> {
    let kind = s.scope.lock().unwrap().clone();
    let hwnd = *s.shared_hwnd.lock().unwrap();
    let region = s.shared_region.lock().unwrap().map(|r| (r.left, r.top, r.right, r.bottom));
    let monitor_idx = *s.shared_monitor_index.lock().unwrap();
    let monitor = s
        .shared_monitor
        .lock()
        .unwrap()
        .map(|r| (monitor_idx, (r.left, r.top, r.right, r.bottom)));
    scope::LiveScope::from_state(&kind, hwnd, region, monitor)
}

/// 共有中の範囲を停止・再開なしでライブ切り替えする (F17)。
/// - 同一対象の再選択は何もせず false を返す
/// - 実際に範囲が変わったら `scope_epoch` を +1 する
/// - 既存の吹き出し (callout)・ピン・`ask` 待機は切らずにそのまま残す
/// - 枠オーバーレイ・状態表示・`last_scope` (ini) を新範囲へ追従させる
pub(super) unsafe fn apply_live_scope(hwnd: Hwnd, next: scope::LiveScope) -> bool {
    let s = shared();
    if !s.sharing.load(std::sync::atomic::Ordering::Relaxed) {
        return false;
    }
    let cur = current_live_scope(&s);
    if !scope::LiveScope::should_bump_epoch(cur.as_ref(), &next) {
        return false;
    }
    let (saved, status, log_msg) = match next {
        scope::LiveScope::Screen => {
            *s.scope.lock().unwrap() = "screen".to_string();
            *s.shared_hwnd.lock().unwrap() = None;
            (
                scope::SavedScope {
                    kind: "screen".to_string(),
                    window_title: String::new(),
                    rect: None,
                    monitor_index: 0,
                },
                "共有中: 画面全体（範囲を変更しました）".to_string(),
                "sharing scope changed: screen".to_string(),
            )
        }
        scope::LiveScope::Window(h) => {
            *s.shared_hwnd.lock().unwrap() = Some(h);
            *s.scope.lock().unwrap() = "window".to_string();
            let title = win32::window_title(h).unwrap_or_default();
            (
                scope::SavedScope {
                    kind: "window".to_string(),
                    window_title: title.clone(),
                    rect: None,
                    monitor_index: 0,
                },
                "共有中: 窓のみ（範囲を変更しました）".to_string(),
                format!("sharing scope changed: window \"{}\"", title),
            )
        }
        scope::LiveScope::Region((l, t, r, b)) => {
            let rect = win32::Rect { left: l, top: t, right: r, bottom: b };
            *s.shared_region.lock().unwrap() = Some(rect);
            *s.scope.lock().unwrap() = "region".to_string();
            *s.shared_hwnd.lock().unwrap() = None;
            (
                scope::SavedScope {
                    kind: "region".to_string(),
                    window_title: String::new(),
                    rect: Some((l, t, r, b)),
                    monitor_index: 0,
                },
                "共有中: 範囲選択（範囲を変更しました）".to_string(),
                format!(
                    "sharing scope changed: region ({}, {}) {}x{}",
                    rect.left,
                    rect.top,
                    rect.width(),
                    rect.height()
                ),
            )
        }
        scope::LiveScope::Monitor { index, rect: (l, t, r, b) } => {
            let rect = win32::Rect { left: l, top: t, right: r, bottom: b };
            *s.shared_monitor.lock().unwrap() = Some(rect);
            *s.shared_monitor_index.lock().unwrap() = index;
            *s.scope.lock().unwrap() = "monitor".to_string();
            *s.shared_hwnd.lock().unwrap() = None;
            (
                scope::SavedScope {
                    kind: "monitor".to_string(),
                    window_title: String::new(),
                    rect: Some((l, t, r, b)),
                    monitor_index: index,
                },
                format!("共有中: モニタ {}（範囲を変更しました）", index),
                format!(
                    "sharing scope changed: monitor {} ({}, {}) {}x{}",
                    index,
                    rect.left,
                    rect.top,
                    rect.width(),
                    rect.height()
                ),
            )
        }
    };
    s.scope_epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    // 範囲を跨いでマウスボタンが押しっぱなしにならないよう安全に解放する
    let released = s.release_pressed_buttons();
    if !released.is_empty() {
        log_line(&format!(
            "released held mouse button(s) on scope change: {}",
            released.join(", ")
        ));
    }
    *s.last_scope.lock().unwrap() = Some(saved.clone());
    persist_scope_settings(Some(&saved), *s.auto_start_scope.lock().unwrap());
    set_status(hwnd, &status);
    log_line(&log_msg);
    update_frame();
    true
}

/// 共有中に窓一覧で選択された窓へライブ切り替えする (F17)
pub(super) unsafe fn switch_live_scope_window(hwnd: Hwnd) {
    let s = shared();
    if !s.sharing.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let sel = SendMessageW(GetDlgItem(hwnd, ID_LIST), LB_GETCURSEL as u32, 0, 0);
    let picked = if sel >= 0 {
        s.picker_windows.lock().unwrap().get(sel as usize).copied()
    } else {
        None
    };
    let Some(h) = picked else {
        return;
    };
    // 一覧表示後に閉じられた窓は切り替えず、一覧を最新化して案内する
    if win32::window_rect(h).is_none() && !win32::is_iconic(h) {
        refresh_window_list(hwnd);
        set_status(hwnd, "選択した窓は既に閉じられています（一覧を更新しました）");
        return;
    }
    apply_live_scope(hwnd, scope::LiveScope::Window(h));
}

/// 共有中にモニタ一覧で選択されたモニタへライブ切り替えする (F17)
pub(super) unsafe fn switch_live_scope_monitor(hwnd: Hwnd) {
    let s = shared();
    if !s.sharing.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let sel = SendMessageW(GetDlgItem(hwnd, ID_MONITOR_LIST), LB_GETCURSEL as u32, 0, 0);
    let picked = if sel >= 0 {
        s.picker_monitors.lock().unwrap().get(sel as usize).copied()
    } else {
        None
    };
    let Some((idx, rect)) = picked else {
        return;
    };
    apply_live_scope(
        hwnd,
        scope::LiveScope::Monitor {
            index: idx,
            rect: (rect.left, rect.top, rect.right, rect.bottom),
        },
    );
}

/// 範囲モードのラジオが持ち主にクリックされたときの処理。
/// 共有中なら停止・再開を挟まずその場で範囲を切り替える (F17)
pub(super) unsafe fn on_scope_radio_clicked(hwnd: Hwnd) {
    on_scope_mode_changed(hwnd);
    let s = shared();
    if !s.sharing.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let window_mode = SendMessageW(GetDlgItem(hwnd, ID_RADIO_WINDOW), BM_GETCHECK as u32, 0, 0) == 1;
    let region_mode = SendMessageW(GetDlgItem(hwnd, ID_RADIO_REGION), BM_GETCHECK as u32, 0, 0) == 1;
    let monitor_mode = SendMessageW(GetDlgItem(hwnd, ID_RADIO_MONITOR), BM_GETCHECK as u32, 0, 0) == 1;
    if window_mode {
        // 既に窓共有中なら現在の共有窓が再選択されている。
        // 他モードから移った直後は一覧未選択なので、選ぶまでは現在の共有を維持する
        let sel = SendMessageW(GetDlgItem(hwnd, ID_LIST), LB_GETCURSEL as u32, 0, 0);
        if sel >= 0 {
            switch_live_scope_window(hwnd);
        } else {
            set_status(hwnd, "共有中: 切り替える窓を一覧から選んでください");
        }
    } else if monitor_mode {
        switch_live_scope_monitor(hwnd);
    } else if region_mode {
        // MutexGuard を if let のスクルーティニに置くとブロック末尾まで生存し、
        // apply_live_scope 内の shared_region 再ロックで自己デッドロックするため先にコピーする
        let region = *s.shared_region.lock().unwrap();
        if let Some(r) = region {
            apply_live_scope(hwnd, scope::LiveScope::Region((r.left, r.top, r.right, r.bottom)));
        } else {
            set_status(hwnd, "共有中: 「範囲選択」で範囲を指定してください");
        }
    } else {
        apply_live_scope(hwnd, scope::LiveScope::Screen);
    }
}

/// 前回範囲 (ini の記憶) をピッカーの初期選択にする。自動開始
/// の有効/無効に関係なく常に行う。対象の窓/モニタが今は無い
/// 場合はモードの選択だけ合わせ、対象は未選択のままにする
/// (開始するときは持ち主が選び直す)
pub(super) unsafe fn preselect_last_scope(hwnd: Hwnd) {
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
    // プログラムからの BM_SETCHECK では自動ラジオボタンの兄弟の
    // チェックは外れない (相互排他はクリック時のダイアログ処理が
    // 担う)。生成時にチェック済みの「画面全体」が残って二重チェック
    // 表示になるため、対象以外は明示的に外して1つだけチェックする
    for id in [ID_RADIO_SCREEN, ID_RADIO_WINDOW, ID_RADIO_REGION, ID_RADIO_MONITOR] {
        SendMessageW(GetDlgItem(hwnd, id), BM_SETCHECK as u32, if id == radio { 1 } else { 0 }, 0);
    }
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
pub(super) unsafe fn try_auto_start(hwnd: Hwnd) {
    let s = shared();
    if !*s.auto_start_scope.lock().unwrap() {
        return;
    }
    let Some(saved) = s.last_scope.lock().unwrap().clone() else {
        return;
    };
    start_with_saved(hwnd, &saved, true);
}

/// 前回範囲で共有を開始する (自動開始と操作盤の「共有を
/// 開始」で共用)。対象の窓/モニタが今は無ければ開始せず
/// false を返す (黙って別の範囲を共有することはしない)
pub(super) unsafe fn start_with_saved(hwnd: Hwnd, saved: &scope::SavedScope, auto: bool) -> bool {
    let s = shared();
    if s.sharing.load(std::sync::atomic::Ordering::Relaxed) {
        return true;
    }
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
                    "窓のみ"
                }
                None => {
                    set_status(hwnd, "前回の共有窓が見つからないため、開始しませんでした");
                    log_line(&format!(
                        "start skipped: previous window \"{}\" not found",
                        saved.window_title
                    ));
                    return false;
                }
            }
        }
        "region" => {
            let Some((l, t, r, b)) = saved.rect else {
                return false;
            };
            *s.shared_region.lock().unwrap() =
                Some(win32::Rect { left: l, top: t, right: r, bottom: b });
            *s.scope.lock().unwrap() = "region".to_string();
            *s.shared_hwnd.lock().unwrap() = None;
            "範囲選択"
        }
        "monitor" => {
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
                    set_status(hwnd, "前回の共有モニタが見つからないため、開始しませんでした");
                    log_line(&format!(
                        "start skipped: previous monitor {} not found",
                        saved.monitor_index
                    ));
                    return false;
                }
            }
        }
        _ => return false,
    };
    clear_all_pins();
    close_callout();
    s.sharing.store(true, std::sync::atomic::Ordering::SeqCst);
    s.scope_epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    set_sharing_ui(hwnd, true);
    // 共有タブのラジオ・一覧も実態へ合わせる
    preselect_last_scope(hwnd);
    if auto {
        set_status(hwnd, &format!("共有中: {}（前回の範囲で自動開始）", label));
        log_line(&format!("sharing started: {} (auto-start)", saved.kind));
    } else {
        set_status(hwnd, &format!("共有中: {}（前回の範囲）", label));
        log_line(&format!("sharing started: {} (previous scope)", saved.kind));
    }
    update_frame();
    true
}

/// 操作盤／ホットキー／トレイの「共有を開始」: 前回範囲で
/// 開始し、開始できなければ設定窓の共有タブを開く
pub(super) unsafe fn start_sharing_last(hwnd: Hwnd) {
    let s = shared();
    if s.sharing.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let saved = s.last_scope.lock().unwrap().clone();
    let ok = match &saved {
        Some(saved) => start_with_saved(hwnd, saved, false),
        None => false,
    };
    if !ok {
        open_picker_tab(hwnd, TAB_SHARE);
        if saved.is_none() {
            set_status(hwnd, "前回の範囲がありません。範囲を選んで開始してください");
        }
    }
}

/// 範囲選択の確定でその範囲の共有を開始する (未共有時) /
/// 範囲を差し替える (共有中)。操作盤経由の範囲選択用
pub(super) unsafe fn start_region_sharing(hwnd: Hwnd) {
    let s = shared();
    let Some(r) = *s.shared_region.lock().unwrap() else {
        return;
    };
    if s.sharing.load(std::sync::atomic::Ordering::Relaxed) {
        // 共有中の範囲差し替えは F17 のライブ切り替え規則に従い、
        // ピンと吹き出し・ask 待機を消さずに残す
        apply_live_scope(hwnd, scope::LiveScope::Region((r.left, r.top, r.right, r.bottom)));
        preselect_last_scope(hwnd);
        return;
    }
    clear_all_pins();
    close_callout();
    *s.scope.lock().unwrap() = "region".to_string();
    *s.shared_hwnd.lock().unwrap() = None;
    s.sharing.store(true, std::sync::atomic::Ordering::SeqCst);
    s.scope_epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let saved = scope::SavedScope {
        kind: "region".to_string(),
        window_title: String::new(),
        rect: Some((r.left, r.top, r.right, r.bottom)),
        monitor_index: 0,
    };
    *s.last_scope.lock().unwrap() = Some(saved.clone());
    persist_scope_settings(Some(&saved), *s.auto_start_scope.lock().unwrap());
    set_sharing_ui(hwnd, true);
    preselect_last_scope(hwnd);
    set_status(hwnd, "共有中: 範囲選択");
    log_line(&format!("sharing started: region ({}, {}) {}x{}", r.left, r.top, r.width(), r.height()));
    update_frame();
}

/// ピッカー窓を前面に出して指定タブを開く
pub(super) unsafe fn open_picker_tab(hwnd: Hwnd, tab: usize) {
    win32::bring_to_front(hwnd);
    // TCM_SETCURSEL
    SendMessageW(GetDlgItem(hwnd, ID_TAB), 0x130C, tab, 0);
    apply_tab(hwnd);
}

/// 現在のタブ (番号は TAB_* 定数: 操作/共有/認証/公開/
/// UIA/ログ/設定)
pub(super) unsafe fn current_tab(hwnd: Hwnd) -> isize {
    let tab = GetDlgItem(hwnd, ID_TAB);
    if tab == 0 {
        0
    } else {
        SendMessageW(tab, TCM_GETCURSEL as u32, 0, 0)
    }
}

/// タブの選択に合わせて、表示するグループを切り替える。
/// コントロールは全部この窓の子で、グループごとに表示/非表示する
pub(super) unsafe fn apply_tab(hwnd: Hwnd) {
    let tab = current_tab(hwnd);
    let operation_tab = tab == TAB_OPERATION as isize;
    let share_tab = tab == TAB_SHARE as isize;
    let keys_tab = tab == TAB_AUTH as isize;
    let pub_tab = tab == TAB_PUBLIC as isize;
    let uia_tab = tab == TAB_UIA as isize;
    let log_tab = tab == TAB_LOG as isize;
    let settings_tab = tab == TAB_SETTINGS as isize;
    for id in [
        ID_AUTH_ADDR,
        ID_AUTH_BIND_EDIT,
        ID_AUTH_PORT_EDIT,
        ID_AUTH_STATE_BOX,
        ID_AUTH_STATE,
        ID_AUTH_NOTICE,
        ID_AUTH_RESTART,
        ID_PAIR,
        ID_KEY_LABEL,
        ID_KEY_LIST,
        ID_KEY_DELETE,
        ID_KEY_MANUAL_LABEL,
        ID_KEY_MANUAL_EDIT,
        ID_KEY_MANUAL_NAME,
        ID_KEY_MANUAL_ADD,
    ] {
        ShowWindow(GetDlgItem(hwnd, id), if keys_tab { 5 } else { 0 });
    }
    for id in [
        ID_PUB_HEADING,
        ID_PUB_ENABLE,
        ID_PUB_PORT_LABEL,
        ID_PUB_PORT_EDIT,
        ID_PUB_STATE_BOX,
        ID_PUB_STATE,
        ID_PUB_NOTICE,
        ID_PUB_RESTART,
        ID_NAMED_LIST,
        ID_NAMED_NAME,
        ID_NAMED_ADD,
        ID_NAMED_DELETE,
        ID_NAMED_LABEL,
        ID_NAMED_TOKEN_COPY,
        ID_NAMED_TOKEN_EDIT,
        ID_PUB_SHELL_ENABLED,
        ID_PUB_SHELL_SETTINGS,
    ] {
        ShowWindow(GetDlgItem(hwnd, id), if pub_tab { 5 } else { 0 });
    }
    if keys_tab {
        refresh_auth_state(hwnd);
    }
    if pub_tab {
        shared().shell_manager.reload_config_if_changed();
        set_check(hwnd, ID_PUB_SHELL_ENABLED, shared().shell_manager.is_enabled());
        refresh_pub_state(hwnd);
        refresh_named_list(hwnd);
    }
    // 平文のトークンは公開タブを離れたら表示欄から消す
    // (共有画面や UIA に写り続けないように)
    if !pub_tab {
        clear_named_token_edit(hwnd);
    }
    for id in [
        ID_UIA_HEADING,
        283,
        284,
        ID_UIA_ENABLE,
        ID_UIA_INVOKE,
        ID_UIA_MINIMIZED,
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
    for id in HK_ALL_IDS {
        ShowWindow(GetDlgItem(hwnd, *id), if operation_tab { 5 } else { 0 });
    }
    if operation_tab {
        sync_operation_ui(hwnd);
    }
    for id in [ID_SET_VERSION, ID_SET_UPDATE, ID_SET_UPDATE_STATUS, ID_SET_AUTOSTART, ID_SET_AUTOSTART_USER, ID_SET_AUTOSTART_ADMIN, ID_SET_AUTOSTART_NOTE, ID_UPDATE_RC, ID_CLOSE_TO_TRAY, ID_ALLOW_SETTINGS_OP] {
        ShowWindow(GetDlgItem(hwnd, id), if settings_tab { 5 } else { 0 });
    }
    // F15 の注意書きはオンの間だけ出す (タブ切替で上の
    // グループ表示に上書きされるため、ここで合わせ直す)
    let notice_on = *shared().allow_settings_operation.lock().unwrap();
    if keys_tab {
        ShowWindow(GetDlgItem(hwnd, ID_AUTH_NOTICE), if notice_on { 5 } else { 0 });
    }
    if pub_tab {
        ShowWindow(GetDlgItem(hwnd, ID_PUB_NOTICE), if notice_on { 5 } else { 0 });
    }
    // 状態枠 (グループボックス) の再描画で枠内の文字が
    // 消えたままになることがあるため、文字側を最前面へ
    // 出して再描画させる
    for id in [ID_AUTH_STATE, ID_AUTH_NOTICE, ID_PUB_STATE, ID_PUB_NOTICE] {
        let ctl = GetDlgItem(hwnd, id);
        if ctl != 0 {
            // HWND_TOP, SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE
            SetWindowPos(ctl, 0, 0, 0, 0, 0, 0x0001 | 0x0002 | 0x0010);
            InvalidateRect(ctl, std::ptr::null(), 1);
        }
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
        ID_PIN_ADD_SHARE,
        ID_REGION_LABEL,
        ID_START,
        ID_STOP,
        ID_AUTO_START,
        ID_CLIP_READ,
        ID_CLIP_WRITE,
        ID_CALLOUT_CAPTURE,
        ID_ASK_CAPTURE,
        ID_COLOR_SETTINGS,
        ID_FRAME_LABEL,
        ID_FRAME_CUSTOM,
        ID_WIDTH_LABEL,
        ID_WIDTH_EDIT,
        ID_WIDTH_SPIN,
    ] {
        ShowWindow(GetDlgItem(hwnd, id), if share_tab { 5 } else { 0 });
    }
    for i in 0..FRAME_PRESETS.len() {
        let sw = GetDlgItem(hwnd, ID_SWATCH_BASE + i as i32);
        if sw != 0 {
            ShowWindow(sw, if share_tab { 5 } else { 0 });
        }
    }
    if share_tab {
        sync_list_visibility(hwnd);
    } else {
        ShowWindow(GetDlgItem(hwnd, ID_LIST), 0);
        ShowWindow(GetDlgItem(hwnd, ID_MONITOR_LIST), 0);
    }
}

/// 矩形を 1 色で塗る小さなヘルパー (スウォッチ描画用)
pub(super) unsafe fn fill_rect_color(hdc: isize, r: win32::Rect, color: u32) {
    let b = CreateSolidBrush(color);
    FillRect(hdc, &r, b);
    DeleteObject(b);
}

/// 矩形の縁を太さ t の帯で描く (スウォッチの選択枠用)
pub(super) unsafe fn stroke_rect(hdc: isize, r: win32::Rect, inset: i32, t: i32, color: u32) {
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
pub(super) unsafe fn draw_swatch(dis: &DrawItemStruct, color: u32) {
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
pub(super) unsafe fn apply_frame_settings(hwnd: Hwnd) {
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
    // ピンバッジ/枠も共有枠色なので描き直させる
    invalidate_pin_windows();
    // トレイの共有中アイコンも枠色に連動しているので、色の
    // キャッシュを捨てて表示を送り直し、即反映させる
    trayicon::invalidate_sharing();
    tray_refresh(hwnd);
}

/// Windows の色選択ダイアログを開き、選ばれた色を返す
/// (キャンセルは None)
unsafe fn choose_color(owner: Hwnd, initial: u32) -> Option<u32> {
    let cust_ptr = {
        let mut g = CUST_COLORS.lock().unwrap();
        g.as_mut_ptr()
    };
    let mut cc = CHOOSECOLORW {
        lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: hwnd_of(owner),
        hInstance: HWND::default(),
        rgbResult: COLORREF(initial),
        lpCustColors: cust_ptr as *mut COLORREF,
        Flags: CC_RGBINIT | CC_ANYCOLOR,
        lCustData: LPARAM(0),
        lpfnHook: None,
        lpTemplateName: PCWSTR::null(),
    };
    if ChooseColorW(&mut cc).as_bool() {
        Some(cc.rgbResult.0)
    } else {
        None
    }
}

/// 色の設定ウィンドウを開く (A10)。プレビューを見ながら
/// 枠色/地色/文字色を変え、プレビューは即時描画。実設定と
/// ini への保存は OK のときだけ (キャンセル/X は破棄)。
/// OK で閉じたら表示中の吹き出し/ピンバッジも新色で描き直す
pub(super) unsafe fn open_color_dialog(owner: Hwnd) {
    let existing = *COLOR_HWND.lock().unwrap();
    if existing != 0 {
        SetForegroundWindow(existing);
        return;
    }
    let s = shared();
    *COLOR_TEMP.lock().unwrap() = (
        *s.callout_color.lock().unwrap(),
        *s.callout_bg.lock().unwrap(),
        *s.callout_text.lock().unwrap(),
        *s.callout_frame_width.lock().unwrap(),
    );
    let mut want = win32::Rect { left: 0, top: 0, right: px(360), bottom: px(208) };
    AdjustWindowRectEx(&mut want, 0x00C80000, 0, 0);
    let dlg = CreateWindowExW(
        0,
        wide("TouchCursorMCPColorDlg").as_ptr(),
        wide("TouchCursorMCP - 吹き出しの色").as_ptr(),
        0x00C80000, // WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU
        180,
        180,
        want.right - want.left,
        want.bottom - want.top,
        owner,
        0,
        GetModuleHandleW(std::ptr::null()),
        std::ptr::null_mut(),
    );
    if dlg == 0 {
        return;
    }
    *COLOR_HWND.lock().unwrap() = dlg;
    *shared().color_dialog_hwnd.lock().unwrap() = dlg as i64;
    // 色ボタンは右側に 2x2 (4マス目は強調枠の太さ)
    child(dlg, "BUTTON", "枠色", 0, 216, 20, 60, 32, ID_CALLOUT_COLOR);
    child(dlg, "BUTTON", "地色", 0, 284, 20, 60, 32, ID_CALLOUT_BG);
    child(dlg, "BUTTON", "文字色", 0, 216, 60, 60, 32, ID_CALLOUT_TEXT);
    child(dlg, "STATIC", "太さ", 0, 278, 66, 24, 20, ID_COLOR_WIDTH_LABEL);
    let width_edit = child(dlg, "EDIT", "", 0x00002000 | 0x00800000, 304, 64, 40, 24, ID_COLOR_WIDTH_EDIT); // ES_NUMBER | WS_BORDER
    let spin = child(dlg, "msctls_updown32", "", 0x0002 | 0x0004 | 0x0020 | 0x0080, 304, 64, 16, 24, ID_COLOR_WIDTH_SPIN);
    let cur_width = COLOR_TEMP.lock().unwrap().3;
    SendMessageW(spin, UDM_SETBUDDY, width_edit as usize, 0);
    SendMessageW(spin, UDM_SETRANGE32, frame::MIN_FRAME_WIDTH as usize, frame::MAX_FRAME_WIDTH as isize);
    SendMessageW(spin, UDM_SETPOS32, 0, cur_width as isize);
    SetWindowTextW(width_edit, wide(&cur_width.to_string()).as_ptr());
    child(dlg, "BUTTON", "OK", 0, 148, 156, 92, 30, ID_COLOR_OK);
    child(dlg, "BUTTON", "キャンセル", 0, 252, 156, 92, 30, ID_COLOR_CANCEL);
    // 子コントロールのテーマは親の列挙でまとめて合わせる
    // (背景ブラシ等はピッカーと共用。picker_apply_theme は
    // ID_UIA_TABLE 等が無い窓でも素通りする)
    picker_apply_theme(dlg);
    ShowWindow(dlg, 5);
    UpdateWindow(dlg);
}

/// 色の設定ウィンドウのプレビュー描画。強調枠・吹き出し・
/// ピンバッジのダミーを編集中の色 (COLOR_TEMP) で描く
unsafe fn paint_color_preview(hwnd: Hwnd, hdc: isize) {
    let (accent, bg, text, width) = *COLOR_TEMP.lock().unwrap();
    let font = *FONT.lock().unwrap();
    let old_font = if font != 0 { SelectObject(hdc, font) } else { 0 };
    SetBkMode(hdc, 1); // TRANSPARENT
    // 強調枠 (指差し先の矩形)
    let accent_brush = CreateSolidBrush(accent);
    let frame = win32::Rect { left: px(16), top: px(14), right: px(112), bottom: px(78) };
    for i in 0..frame::clamp_frame_width(width) {
        let r = win32::Rect { left: frame.left + i, top: frame.top + i, right: frame.right - i, bottom: frame.bottom - i };
        FrameRect(hdc, &r, accent_brush);
    }
    // 吹き出し本体
    let bubble = win32::Rect { left: px(60), top: px(48), right: px(204), bottom: px(112) };
    let bg_brush = CreateSolidBrush(bg);
    FillRect(hdc, &bubble, bg_brush);
    DeleteObject(bg_brush);
    FrameRect(hdc, &bubble, accent_brush);
    let inner = win32::Rect { left: bubble.left + 1, top: bubble.top + 1, right: bubble.right - 1, bottom: bubble.bottom - 1 };
    FrameRect(hdc, &inner, accent_brush);
    SetTextColor(hdc, accent);
    let mut lr = win32::Rect { left: bubble.left + px(10), top: bubble.top + px(6), right: bubble.right - px(28), bottom: bubble.top + px(24) };
    DrawTextW(hdc, wide("agent").as_ptr(), -1, &mut lr, 0);
    SetTextColor(hdc, text);
    let mut tr = win32::Rect { left: bubble.left + px(10), top: bubble.top + px(26), right: bubble.right - px(10), bottom: bubble.bottom - px(8) };
    DrawTextW(hdc, wide("色見本ですよ").as_ptr(), -1, &mut tr, 0x0010); // DT_WORDBREAK
    let mut xr = win32::Rect { left: bubble.right - px(24), top: bubble.top + px(4), right: bubble.right - px(4), bottom: bubble.top + px(24) };
    DrawTextW(hdc, wide("×").as_ptr(), -1, &mut xr, 0x0001 | 0x0004 | 0x0020);
    // ピンバッジ (地色/文字色は吹き出しと共用だが、枠と三角は
    // 共有枠色 frame_color。本物の pin_proc と同じ色使いにする。
    // 色の設定で変わるのは地色/文字色だけ)
    let badge = win32::Rect { left: px(16), top: px(118), right: px(68), bottom: px(144) };
    let badge_bg = CreateSolidBrush(bg);
    FillRect(hdc, &badge, badge_bg);
    DeleteObject(badge_bg);
    let frame_color = *shared().frame_color.lock().unwrap();
    let frame_brush = CreateSolidBrush(frame_color);
    // 矩形ピンの範囲枠 (2:1 の横長、共有枠色 3px)。バッジは
    // その左上角に接する
    let pin_rect = win32::Rect { left: px(16), top: px(118), right: px(100), bottom: px(160) };
    for i in 0..3 {
        let r = win32::Rect { left: pin_rect.left + i, top: pin_rect.top + i, right: pin_rect.right - i, bottom: pin_rect.bottom - i };
        FrameRect(hdc, &r, frame_brush);
    }
    FrameRect(hdc, &badge, frame_brush);
    let badge2 = win32::Rect { left: badge.left + 1, top: badge.top + 1, right: badge.right - 1, bottom: badge.bottom - 1 };
    FrameRect(hdc, &badge2, frame_brush);
    let t = px(13);
    let pts = [
        POINT { x: badge.left, y: badge.top },
        POINT { x: badge.left + t, y: badge.top },
        POINT { x: badge.left, y: badge.top + t },
    ];
    let pen = CreatePen(0, 1, frame_color); // PS_SOLID
    let old_pen = SelectObject(hdc, pen);
    let old_brush = SelectObject(hdc, frame_brush);
    Polygon(hdc, pts.as_ptr(), 3);
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen);
    DeleteObject(frame_brush);
    SetTextColor(hdc, text);
    let mut br = win32::Rect { left: badge.left + px(8), top: badge.top + px(4), right: badge.right, bottom: badge.bottom };
    DrawTextW(hdc, wide("#1").as_ptr(), -1, &mut br, 0x0001 | 0x0004 | 0x0020);
    DeleteObject(accent_brush);
    if old_font != 0 {
        SelectObject(hdc, old_font);
    }
    let _ = hwnd;
}

pub(super) unsafe extern "system" fn color_dialog_proc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize {
    match msg {
        WM_ERASEBKGND => {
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
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN | WM_CTLCOLOREDIT => {
            let (bg, text) = *THEME_COLORS.lock().unwrap();
            SetTextColor(w as isize, text);
            SetBkColor(w as isize, bg);
            *THEME_BRUSH.lock().unwrap()
        }
        WM_PAINT => {
            let mut ps = PaintStruct::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            paint_color_preview(hwnd, hdc);
            EndPaint(hwnd, &ps);
            0
        }
        WM_COMMAND => {
            let id = (w & 0xFFFF) as i32;
            match id {
                ID_CALLOUT_COLOR | ID_CALLOUT_BG | ID_CALLOUT_TEXT => {
                    let which = match id {
                        ID_CALLOUT_BG => 1,
                        ID_CALLOUT_TEXT => 2,
                        _ => 0,
                    };
                    let cur = {
                        let t = *COLOR_TEMP.lock().unwrap();
                        [t.0, t.1, t.2][which]
                    };
                    if let Some(c) = choose_color(hwnd, cur) {
                        let mut t = COLOR_TEMP.lock().unwrap();
                        match which {
                            1 => t.1 = c,
                            2 => t.2 = c,
                            _ => t.0 = c,
                        }
                        drop(t);
                        // プレビューは即時描画 (実設定には触らない)
                        InvalidateRect(hwnd, std::ptr::null(), 1);
                    }
                }
                ID_COLOR_WIDTH_EDIT if ((w >> 16) & 0xFFFF) as i32 == EN_CHANGE => {
                    let edit = GetDlgItem(hwnd, ID_COLOR_WIDTH_EDIT);
                    let mut buf = [0u16; 16];
                    let n = GetWindowTextW(edit, buf.as_mut_ptr(), buf.len() as i32);
                    if n > 0 {
                        let text = String::from_utf16_lossy(&buf[..n as usize]);
                        if let Some(v) = frame::parse_frame_width(&text) {
                            if COLOR_TEMP.lock().unwrap().3 != v {
                                COLOR_TEMP.lock().unwrap().3 = v;
                                SendMessageW(GetDlgItem(hwnd, ID_COLOR_WIDTH_SPIN), UDM_SETPOS32, 0, v as isize);
                                InvalidateRect(hwnd, std::ptr::null(), 1);
                            }
                        }
                    }
                }
                ID_COLOR_OK => {
                    let (accent, bg, text, width) = *COLOR_TEMP.lock().unwrap();
                    let s = shared();
                    *s.callout_color.lock().unwrap() = accent;
                    *s.callout_bg.lock().unwrap() = bg;
                    *s.callout_text.lock().unwrap() = text;
                    *s.callout_frame_width.lock().unwrap() = width;
                    persist_callout_colors(accent, bg, text, width);
                    log_line("callout colour updated");
                    DestroyWindow(hwnd);
                    // 閉じたら表示中の本物も新色で描き直す
                    invalidate_callout_windows();
                    invalidate_pin_windows();
                }
                ID_COLOR_CANCEL => {
                    DestroyWindow(hwnd);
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
            *COLOR_HWND.lock().unwrap() = 0;
            *shared().color_dialog_hwnd.lock().unwrap() = 0;
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

pub(super) unsafe fn pick_custom_frame_color(hwnd: Hwnd) {
    let cust_ptr = {
        let mut g = CUST_COLORS.lock().unwrap();
        g.as_mut_ptr()
    };
    let mut cc = CHOOSECOLORW {
        lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: hwnd_of(hwnd),
        hInstance: HWND::default(),
        rgbResult: COLORREF(*shared().frame_color.lock().unwrap()),
        lpCustColors: cust_ptr as *mut COLORREF,
        Flags: CC_RGBINIT | CC_ANYCOLOR,
        lCustData: LPARAM(0),
        lpfnHook: None,
        lpTemplateName: PCWSTR::null(),
    };
    if ChooseColorW(&mut cc).as_bool() {
        *shared().frame_color.lock().unwrap() = cc.rgbResult.0;
        apply_frame_settings(hwnd);
    }
}

