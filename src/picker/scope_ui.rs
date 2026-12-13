//! 共有タブまわり (窓/モニタ一覧・scope・タブ・枠色)。picker 本体 (mod.rs) から分割 (A1)。
//! 振る舞いは分割前と同一で、共有状態は mod.rs の static 群を使う

use super::*;

pub(super) unsafe fn refresh_window_list(hwnd: Hwnd) {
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
pub(super) unsafe fn refresh_monitor_list(hwnd: Hwnd) {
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

pub(super) unsafe fn set_sharing_ui(hwnd: Hwnd, on: bool) {
    for id in [ID_RADIO_SCREEN, ID_RADIO_WINDOW, ID_RADIO_REGION, ID_RADIO_MONITOR, ID_LIST, ID_MONITOR_LIST, ID_START] {
        EnableWindow(GetDlgItem(hwnd, id), if on { 0 } else { 1 });
    }
    // 「範囲を選ぶ」は範囲選択モードのときだけ有効。共有中も
    // 有効で、選び直し確定で範囲が差し替わる (F10。epoch +1
    // とピン/吹き出し全消しは WM_APP_REGION 側)
    let region_mode = SendMessageW(GetDlgItem(hwnd, ID_RADIO_REGION), BM_GETCHECK as u32, 0, 0) == 1;
    EnableWindow(GetDlgItem(hwnd, ID_REGION_SELECT), if region_mode { 1 } else { 0 });
    EnableWindow(GetDlgItem(hwnd, ID_STOP), if on { 1 } else { 0 });
    // 「ピンを追加」は共有中のみ
    EnableWindow(GetDlgItem(hwnd, ID_PIN_ADD), if on { 1 } else { 0 });
}

/// 共有タブの窓/モニタリストの出し分け (同じ場所に重ねてあり、
/// モードに合う方だけ見せる)。ラジオ切替時とタブ切替時で同じ
/// 規則を使う。共有中は両方とも無効のままにする
/// (set_sharing_ui の状態を壊さない)
pub(super) unsafe fn sync_list_visibility(hwnd: Hwnd) {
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
            "範囲選択"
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
    clear_all_pins(hwnd);
    s.sharing.store(true, std::sync::atomic::Ordering::SeqCst);
    s.scope_epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let kill_ok = register_kill_hotkey(hwnd);
    let pin_ok = register_pin_hotkey(hwnd);
    set_sharing_ui(hwnd, true);
    if kill_ok && pin_ok {
        set_status(hwnd, &format!("共有中： {}（前回の範囲で自動開始）", label));
    } else {
        set_status(hwnd, &format!("共有中： {}（前回の範囲で自動開始、ホットキー登録失敗）", label));
    }
    log_line(&format!("sharing started: {} (auto-start)", saved.kind));
    update_frame();
}

/// 現在のタブ (0 = 共有 / 1 = 認証 / 2 = 公開 / 3 = UIA /
/// 4 = ログ / 5 = 設定)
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
    let keys_tab = tab == 1;
    let pub_tab = tab == 2;
    let uia_tab = tab == 3;
    let log_tab = tab == 4;
    let hotkey_tab = tab == 5;
    let settings_tab = tab == 6;
    for id in [
        ID_AUTH_ADDR,
        ID_AUTH_BIND_EDIT,
        ID_AUTH_PORT_EDIT,
        ID_AUTH_STATE,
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
        ID_PUB_TOKEN_LABEL,
        ID_PUB_TOKEN_NEW,
        ID_PUB_TOKEN_REVOKE,
        ID_PUB_TOKEN_EDIT,
        ID_PUB_TOKEN_COPY,
        ID_PUB_NOTE,
        ID_PUB_STATE,
        ID_PUB_RESTART,
        ID_NAMED_LIST,
        ID_NAMED_NAME,
        ID_NAMED_ADD,
        ID_NAMED_DELETE,
        ID_NAMED_LABEL,
        290,
        291,
        ID_PUB_COUNTDOWN,
        ID_NAMED_TOKEN_EDIT,
    ] {
        ShowWindow(GetDlgItem(hwnd, id), if pub_tab { 5 } else { 0 });
    }
    if pub_tab {
        refresh_pub_state(hwnd);
        refresh_named_list(hwnd);
    }
    // 平文のゲートトークンは公開タブを離れたら表示欄から消す
    // (共有画面や UIA に写り続けないように)
    if !pub_tab {
        clear_pub_token_edit(hwnd);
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
    for id in [ID_HK_HEADING, ID_HK_ROW_STOP, ID_HK_TRAY_STOP, ID_KILL_LABEL, ID_KILL_CHANGE, ID_HK_ROW_PIN, ID_HK_TRAY_PIN, ID_PIN_LABEL, ID_PIN_CHANGE, ID_PIN_ADD, ID_HK_ROW_OPEN, ID_HK_TRAY_OPEN, ID_HK_ROW_EXIT, ID_HK_TRAY_EXIT, ID_HK_NOTE] {
        ShowWindow(GetDlgItem(hwnd, id), if hotkey_tab { 5 } else { 0 });
    }
    for id in [ID_SET_VERSION, ID_SET_UPDATE, ID_SET_UPDATE_STATUS, ID_SET_AUTOSTART, ID_UPDATE_RC] {
        ShowWindow(GetDlgItem(hwnd, id), if settings_tab { 5 } else { 0 });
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
        ID_CLIP_READ,
        ID_CLIP_WRITE,
        ID_CALLOUT_CAPTURE,
        ID_CALLOUT_COLOR,
        ID_CALLOUT_BG,
        ID_CALLOUT_TEXT,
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

/// 「カスタム色」: Windows の色選択ダイアログを開き、選ばれた
/// 色を枠色にする。キャンセルされたら何もしない
pub(super) unsafe fn pick_callout_color(hwnd: Hwnd, which: i32) {
    let cust_ptr = {
        let mut g = CUST_COLORS.lock().unwrap();
        g.as_mut_ptr()
    };
    let mut cc = CHOOSECOLORW {
        lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: hwnd_of(hwnd),
        hInstance: HWND::default(),
        rgbResult: COLORREF(match which {
            1 => *shared().callout_bg.lock().unwrap(),
            2 => *shared().callout_text.lock().unwrap(),
            _ => *shared().callout_color.lock().unwrap(),
        }),
        lpCustColors: cust_ptr as *mut COLORREF,
        Flags: CC_RGBINIT | CC_ANYCOLOR,
        lCustData: LPARAM(0),
        lpfnHook: None,
        lpTemplateName: PCWSTR::null(),
    };
    if ChooseColorW(&mut cc).as_bool() {
        match which {
            1 => *shared().callout_bg.lock().unwrap() = cc.rgbResult.0,
            2 => *shared().callout_text.lock().unwrap() = cc.rgbResult.0,
            _ => *shared().callout_color.lock().unwrap() = cc.rgbResult.0,
        }
        persist_callout_colors(
            *shared().callout_color.lock().unwrap(),
            *shared().callout_bg.lock().unwrap(),
            *shared().callout_text.lock().unwrap(),
        );
        log_line("callout colour updated");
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

