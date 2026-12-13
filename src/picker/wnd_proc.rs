//! ピッカー主窓のウィンドウプロシージャ。picker 本体 (mod.rs) から分割 (A1)。
//! 振る舞いは分割前と同一で、共有状態は mod.rs の static 群を使う

use super::*;

pub(super) unsafe extern "system" fn wnd_proc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize {
    if msg == taskbar_created_msg() {
        // explorer.exe の再起動でトレイアイコンが消えた。
        // 登録済みだった場合だけ登録し直す (単独モードでは
        // 起動時に登録している。お供モードでは出していない)
        if shared().standalone && *TRAY_ADDED.lock().unwrap() {
            tray_add(hwnd);
        }
        return 0;
    }
    match msg {
        WM_ERASEBKGND => {
            // 窓の地はテーマ背景の単一色で塗る (クラスブラシは
            // 持たない作り。TC の設定ウィンドウと同じ)
            let brush = *THEME_BRUSH.lock().unwrap();
            if brush != 0 {
                let mut rc = win32::Rect::default();
                GetClientRect(hwnd, &mut rc);
                FillRect(w as isize, &rc, brush);
                // タブページの枠線 (タブ帯の下から状態行の上
                // まで)。テーマに合わせた灰色の 1px 線
                let dark = system_dark_mode();
                let line = CreateSolidBrush(if dark { 0x0040_4040 } else { 0x00C8_C8C8 });
                let page = win32::Rect {
                    left: px(8),
                    top: px(41),
                    right: px(392),
                    bottom: px(478),
                };
                FrameRect(w as isize, &page, line);
                DeleteObject(line);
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
        WM_SIZE if w == SIZE_MINIMIZED => {
            // 最小化されたら平文トークンの表示を消す
            clear_pub_token_edit(hwnd);
            DefWindowProcW(hwnd, msg, w, l)
        }
        WM_SHOWWINDOW if w == 0 => {
            // 窓が隠れたら平文トークンの表示を消す
            clear_pub_token_edit(hwnd);
            DefWindowProcW(hwnd, msg, w, l)
        }
        WM_APP_PAIRING => {
            show_pair_dialog(hwnd);
            0
        }
        WM_APP_LOG => {
            // ログタブへの追記は GUI スレッド単一で行う (H-4)。
            // キューに溜まった行をまとめて 1 回で追記し、
            // 切り落としも最後に 1 回だけ判定する
            let lines = drain_log_queue();
            let edit = *LOG_EDIT_HWND.lock().unwrap();
            if edit != 0 && !lines.is_empty() {
                let mut text = lines.join("\r\n");
                text.push_str("\r\n");
                win32::append_edit_text(edit, &text);
                trim_log_edit(edit);
            }
            0
        }
        WM_HOTKEY => {
            // 物理キルスイッチ (F2): 共有中なら即座に止める。
            // ボタン解放・type_text 中断・ui_invoke 中断は
            // stop_sharing 経由で連動する
            if w == HOTKEY_ID_KILL as usize
                && shared().sharing.load(std::sync::atomic::Ordering::Relaxed)
            {
                log_line("kill hotkey pressed");
                stop_sharing(hwnd);
            } else if w == HOTKEY_ID_PIN as usize
                && shared().sharing.load(std::sync::atomic::Ordering::Relaxed)
            {
                begin_pin_select(hwnd);
            }
            0
        }
        WM_APP_CALLOUT => {
            for req in take_callouts() {
                show_callout(req);
            }
            0
        }
        WM_APP_PIN_CLEAR => {
            // get_pins clear=true からの依頼 (データは消し済み)
            clear_all_pins(hwnd);
            0
        }
        WM_APP_FLASH => {
            // 共有枠フラッシュ (F1): 撮影直後のカシャッ /
            // 拒否時の 2 回点滅
            flash_start(hwnd, w);
            0
        }
        WM_APP_TRAY => {
            // トレイアイコンからのコールバック。lparam の下位
            // ワードがマウスメッセージ (単独モードのときだけ
            // アイコンが登録されている)
            let mouse = (l & 0xFFFF) as u32;
            match mouse {
                // WM_LBUTTONUP / WM_LBUTTONDBLCLK: ピッカーを前面へ
                0x0202 | 0x0203 => {
                    win32::bring_to_front(hwnd);
                }
                // WM_RBUTTONUP / WM_CONTEXTMENU: メニューを出す
                0x0205 | 0x007B => {
                    show_tray_menu(hwnd);
                }
                _ => {}
            }
            0
        }
        WM_APP_UPDATE_CONFIRM => {
            // 更新ワーカーからの確認依頼。ダイアログは窓の
            // スレッドであるここで出す (ワーカーから直接出すと
            // 他スレッド所有の窓をオーナーにする問題がある)。
            // 結果はチャネルでワーカーへ返す
            if let Some(pending) = UPDATE_CONFIRM.lock().unwrap().take() {
                let yes = win32::confirm_box(hwnd, &pending.text, "TouchCursorMCP");
                let _ = pending.reply.send(yes);
            }
            0
        }
        WM_APP_UPDATE => {
            // 更新ワーカーからの通知。途中経過は状態テキストへ
            // 出し、結果はダイアログで出す (TC の結果表示に
            // 寄せる)。完了時はボタンを戻し、状態テキストは
            // 途中経過用なので空へ戻す。2 (Standalone の適用)
            // ではダイアログを閉じた後に後継を起動して自分は
            // 終わる
            let text = UPDATE_STATUS_TEXT
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_default();
            if w == 0 {
                SetWindowTextW(GetDlgItem(hwnd, ID_SET_UPDATE_STATUS), wide(&text).as_ptr());
                InvalidateRect(GetDlgItem(hwnd, ID_SET_UPDATE_STATUS), std::ptr::null(), 1);
            } else {
                SetWindowTextW(GetDlgItem(hwnd, ID_SET_UPDATE_STATUS), wide("").as_ptr());
                *UPDATE_BUSY.lock().unwrap() = false;
                EnableWindow(GetDlgItem(hwnd, ID_SET_UPDATE), 1);
                if w == 3 {
                    win32::error_box(hwnd, &text, "TouchCursorMCP");
                } else {
                    win32::info_box(hwnd, &text, "TouchCursorMCP");
                }
            }
            if w == 2 {
                // 二重起動制限に引っかからないよう、先に
                // ミューテックスを手放してから後継を起動する
                // (TC の更新適用と同じ手順)。終了は
                // DestroyWindow 経由 (WM_DESTROY の後片付け
                // を通すため)
                win32::release_single_instance();
                if let Ok(exe) = std::env::current_exe() {
                    // std ハンドル継承はコンソール無し状態で
                    // os error 6 になり得る (updater 参照)
                    let _ = std::process::Command::new(exe)
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .spawn();
                }
                DestroyWindow(hwnd);
            }
            0
        }
        WM_APP_REGION => {
            // 矩形選択が終わった: 選択中ラベルの表示を最新にする
            let region = *shared().shared_region.lock().unwrap();
            let label = match region {
                Some(r) => format!("範囲: ({}, {}) {}x{}", r.left, r.top, r.width(), r.height()),
                None => "範囲: 未選択".to_string(),
            };
            SetWindowTextW(GetDlgItem(hwnd, ID_REGION_LABEL), wide(&label).as_ptr());
            // 共有中の選び直し確定 (w=1) は範囲の差し替え (F10)。
            // 座標の前提が変わるので epoch を進め、ピンと吹き出し
            // は全消しする。キャンセル/小さすぎ (w=0) は何もしない
            let s = shared();
            if w == 1
                && s.sharing.load(std::sync::atomic::Ordering::Relaxed)
                && s.scope.lock().unwrap().as_str() == "region"
            {
                if let Some(r) = region {
                    clear_all_pins(hwnd);
                    close_callout();
                    s.scope_epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let saved = scope::SavedScope {
                        kind: "region".to_string(),
                        window_title: String::new(),
                        rect: Some((r.left, r.top, r.right, r.bottom)),
                        monitor_index: 0,
                    };
                    *s.last_scope.lock().unwrap() = Some(saved.clone());
                    persist_scope_settings(Some(&saved), *s.auto_start_scope.lock().unwrap());
                    set_status(hwnd, "共有中： 範囲選択（範囲を変更しました）");
                    log_line(&format!(
                        "sharing region changed: ({}, {}) {}x{}",
                        r.left,
                        r.top,
                        r.width(),
                        r.height()
                    ));
                    update_frame();
                }
            }
            0
        }
        WM_TIMER => {
            if w == 3 {
                // 共有枠フラッシュの点滅 (F1、120ms 間隔)
                flash_tick(hwnd);
            } else if w == 2 {
                // 赤枠オーバーレイとプレビュー枠の追随 (250ms 間隔)
                update_frame();
                sync_callout_anchors();
                sync_pin_anchors();
                update_preview();
            } else {
                refresh_pair_button(hwnd);
                // ペアリング承認で鍵が増えたら一覧へ反映する
                // (数が変わったときだけ作り直すので選択は飛ばない)
                if shared().keys.lock().unwrap().len() != *KEY_LIST_COUNT.lock().unwrap() {
                    refresh_key_list(hwnd);
                }
                // 名前付きトークンも数が変わったときだけ作り直す
                // (毎回作り直すと選択が 1 秒で外れて削除できない)
                if shared().tokens.lock().unwrap().len() != *NAMED_LIST_COUNT.lock().unwrap() {
                    refresh_named_list(hwnd);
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
                // サーバエラー (ポート使用中) が記録されていたら
                // 一度だけ状態行へ出す (ログには run_server が
                // 既に出している)。黙って待ち受けなしで動いて
                // いる状態にしないための表示
                if !*SERVER_ERR_SHOWN.lock().unwrap() {
                    let err = shared().server_error.lock().unwrap().clone();
                    if let Some(msg) = err {
                        *SERVER_ERR_SHOWN.lock().unwrap() = true;
                        set_status(hwnd, &msg);
                    }
                }
                // トレイの状態表示 (待機/共有中/エラー) を追随
                // させる (単独モードで登録されているときだけ)
                tray_sync(hwnd);
                // ゲートトークンの平文表示は 60 秒で自動的に消す。
                // コピーボタン左の残り秒数もここで追随させる。
                // 名前付きは時間制限なし
                // ロックを保持したまま clear を呼ぶと再ロックで
                // デッドロックするので、先にコピーして落とす
                let shown_at = *PUB_TOKEN_SHOWN_AT.lock().unwrap();
                if let Some(t) = shown_at {
                    if t.elapsed() >= std::time::Duration::from_secs(60) {
                        clear_gate_token_edit(hwnd);
                    }
                }
                refresh_copy_countdown(hwnd);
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
        0x0008 => {
            // WM_KILLFOCUS: キー入力待ち中に他へフォーカスが
            // 移ったら自動キャンセル (待ち状態で残らないように)。
            // ただし変更ボタン自身への移動は除く (再クリック
            // キャンセルが WM_COMMAND 側で効くように)
            if *KILL_CAPTURING.lock().unwrap()
                && (w as Hwnd) != GetDlgItem(hwnd, ID_KILL_CHANGE)
            {
                end_kill_capture(hwnd, None);
            }
            if *PIN_CAPTURING.lock().unwrap()
                && (w as Hwnd) != GetDlgItem(hwnd, ID_PIN_CHANGE)
            {
                end_pin_capture(hwnd, None);
            }
            DefWindowProcW(hwnd, msg, w, l)
        }
        WM_NOTIFY => {
            // タブの選択変更: 表示するグループを切り替える
            let hdr = &*(l as *const NmHdr);
            if hdr.id == ID_TAB as usize && hdr.code == TCN_SELCHANGE {
                if *KILL_CAPTURING.lock().unwrap() {
                    end_kill_capture(hwnd, None);
                }
                if *PIN_CAPTURING.lock().unwrap() {
                    end_pin_capture(hwnd, None);
                }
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
        WM_KEYDOWN | WM_SYSKEYDOWN if *KILL_CAPTURING.lock().unwrap() || *PIN_CAPTURING.lock().unwrap() => {
            // キルスイッチのキー設定中: 押された組み合わせを拾う。
            // 修飾キー単体は待ち続け、Esc 単体でキャンセル、
            // Backspace / Delete 単体で無効化
            let vk = w as u32;
            let down = |code: i32| unsafe { GetKeyState(code) } < 0;
            let mut modifiers = 0u32;
            if down(0x11) {
                modifiers |= touchcursor_mcp::hotkey::MOD_CONTROL;
            }
            if down(0x12) {
                modifiers |= touchcursor_mcp::hotkey::MOD_ALT;
            }
            if down(0x10) {
                modifiers |= touchcursor_mcp::hotkey::MOD_SHIFT;
            }
            if down(0x5B) || down(0x5C) {
                modifiers |= touchcursor_mcp::hotkey::MOD_WIN;
            }
            let is_modifier_key = matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5);
            if !is_modifier_key {
                let pin = *PIN_CAPTURING.lock().unwrap();
                let end = |spec: Option<String>| unsafe {
                    if pin { end_pin_capture(hwnd, spec) } else { end_kill_capture(hwnd, spec) }
                };
                if vk == 0x1B && modifiers == 0 {
                    end(None);
                } else if (vk == 0x08 || vk == 0x2E) && modifiers == 0 {
                    end(Some(String::new()));
                } else if let Some(spec) = touchcursor_mcp::hotkey::format_hotkey(modifiers, vk) {
                    end(Some(spec));
                } else {
                    set_status(hwnd, "修飾キー（Ctrl / Alt / Shift / Win）と組み合わせてください");
                }
            }
            0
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
                            set_status(hwnd, "まず「範囲を選ぶ」で範囲を指定してください");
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
                    clear_all_pins(hwnd);
                    s.sharing.store(true, std::sync::atomic::Ordering::SeqCst);
                    s.scope_epoch.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let kill_ok = register_kill_hotkey(hwnd);
                    let pin_ok = register_pin_hotkey(hwnd);
                    set_sharing_ui(hwnd, true);
                    let label = if window_mode {
                        "共有中： ウィンドウのみ".to_string()
                    } else if region_mode {
                        "共有中： 範囲選択".to_string()
                    } else if monitor_mode {
                        format!("共有中： モニタ {}", *s.shared_monitor_index.lock().unwrap())
                    } else {
                        "共有中： 画面全体".to_string()
                    };
                    if kill_ok && pin_ok {
                        set_status(hwnd, &label);
                    } else {
                        set_status(hwnd, &format!("{}（ホットキー登録失敗）", label));
                    }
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
                    stop_sharing(hwnd);
                }
                ID_SET_UPDATE => {
                    // 「アップデートを確認」: 実処理はワーカースレッドで
                    // 行い、結果は WM_APP_UPDATE で受け取る
                    let mut busy = UPDATE_BUSY.lock().unwrap();
                    if !*busy {
                        *busy = true;
                        drop(busy);
                        EnableWindow(GetDlgItem(hwnd, ID_SET_UPDATE), 0);
                        SetWindowTextW(GetDlgItem(hwnd, ID_SET_UPDATE_STATUS), wide("確認中…").as_ptr());
                        InvalidateRect(GetDlgItem(hwnd, ID_SET_UPDATE_STATUS), std::ptr::null(), 1);
                        std::thread::spawn(move || run_update_check(hwnd));
                    }
                }
                ID_SET_AUTOSTART => {
                    // 自動起動 (HKCU Run) の切り替え。レジストリ
                    // の状態そのものが設定なので ini には書かない。
                    // 失敗したらチェックを実態へ戻す
                    let on = SendMessageW(GetDlgItem(hwnd, ID_SET_AUTOSTART), BM_GETCHECK as u32, 0, 0) == 1;
                    match set_autostart(on) {
                        Ok(()) => {
                            log_line(&format!(
                                "autostart at logon: {}",
                                if on { "enabled" } else { "disabled" }
                            ));
                        }
                        Err(e) => {
                            log_line(&format!("autostart change failed: {}", e));
                            let actual = autostart_enabled();
                            SendMessageW(GetDlgItem(hwnd, ID_SET_AUTOSTART), BM_SETCHECK as u32, if actual { 1 } else { 0 }, 0);
                            set_status(hwnd, "自動起動の変更に失敗しました");
                        }
                    }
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
                    // 操作と最小化は読み取りの下位: 読み取りを
                    // 切ったら両方とも外して無効化する。読み取り
                    // を入れ直しても自動では戻らない (チェック
                    // し直すのが明示の許可になる)
                    let invoke_h = GetDlgItem(hwnd, ID_UIA_INVOKE);
                    if !on && s.uia_invoke_enabled.load(std::sync::atomic::Ordering::SeqCst) {
                        SendMessageW(invoke_h, BM_SETCHECK as u32, 0, 0);
                        s.uia_invoke_enabled.store(false, std::sync::atomic::Ordering::SeqCst);
                        persist_bool_flag("uia_invoke_enabled", false);
                        log_line("UI Automation (operate): disabled");
                    }
                    EnableWindow(invoke_h, if on { 1 } else { 0 });
                    let minimized_h = GetDlgItem(hwnd, ID_UIA_MINIMIZED);
                    if !on && *s.uia_include_minimized.lock().unwrap() {
                        SendMessageW(minimized_h, BM_SETCHECK as u32, 0, 0);
                        *s.uia_include_minimized.lock().unwrap() = false;
                        persist_bool_flag("uia_include_minimized", false);
                        log_line("UI Automation (include minimized): disabled");
                    }
                    EnableWindow(minimized_h, if on { 1 } else { 0 });
                }
                ID_UIA_INVOKE => {
                    // UIA の操作 (ui_invoke) の切り替え。その場で
                    // ini に保存し門番へ即反映される。読み取りが
                    // オフの間はこのチェック自体が無効化されて
                    // いるので、ここに来るのは読み取りがオンの
                    // ときだけ
                    let s = shared();
                    let on = SendMessageW(GetDlgItem(hwnd, ID_UIA_INVOKE), BM_GETCHECK as u32, 0, 0) == 1;
                    s.uia_invoke_enabled.store(on, std::sync::atomic::Ordering::SeqCst);
                    persist_bool_flag("uia_invoke_enabled", on);
                    log_line(&format!(
                        "UI Automation (operate): {}",
                        if on { "enabled" } else { "disabled" }
                    ));
                }
                ID_UIA_MINIMIZED => {
                    // 最小化中の窓を前面に移動可能にするかの切り替え。
                    // 操作と同じく読み取りの下位で、その場で
                    // ini に保存し門番へ即反映される
                    let s = shared();
                    let on = SendMessageW(GetDlgItem(hwnd, ID_UIA_MINIMIZED), BM_GETCHECK as u32, 0, 0) == 1;
                    *s.uia_include_minimized.lock().unwrap() = on;
                    persist_bool_flag("uia_include_minimized", on);
                    log_line(&format!(
                        "UI Automation (include minimized): {}",
                        if on { "enabled" } else { "disabled" }
                    ));
                }
                ID_CLIP_READ => {
                    // クリップボード読み取りの許可切り替え (F4)
                    let s = shared();
                    let on = SendMessageW(GetDlgItem(hwnd, ID_CLIP_READ), BM_GETCHECK as u32, 0, 0) == 1;
                    *s.clipboard_read_enabled.lock().unwrap() = on;
                    persist_bool_flag("clipboard_read_enabled", on);
                    log_line(&format!(
                        "clipboard read: {}",
                        if on { "enabled" } else { "disabled" }
                    ));
                }
                ID_CLIP_WRITE => {
                    // クリップボード書き込みの許可切り替え (F4)
                    let s = shared();
                    let on = SendMessageW(GetDlgItem(hwnd, ID_CLIP_WRITE), BM_GETCHECK as u32, 0, 0) == 1;
                    *s.clipboard_write_enabled.lock().unwrap() = on;
                    persist_bool_flag("clipboard_write_enabled", on);
                    log_line(&format!(
                        "clipboard write: {}",
                        if on { "enabled" } else { "disabled" }
                    ));
                }
                ID_UPDATE_RC => {
                    let s = shared();
                    let on = SendMessageW(GetDlgItem(hwnd, ID_UPDATE_RC), BM_GETCHECK as u32, 0, 0) == 1;
                    *s.update_include_rc.lock().unwrap() = on;
                    persist_bool_flag("update_include_rc", on);
                    log_line(&format!(
                        "update check includes RC: {}",
                        if on { "yes" } else { "no" }
                    ));
                }
                ID_CALLOUT_CAPTURE => {
                    let s = shared();
                    let on = SendMessageW(GetDlgItem(hwnd, ID_CALLOUT_CAPTURE), BM_GETCHECK as u32, 0, 0) == 1;
                    *s.callout_in_capture.lock().unwrap() = on;
                    persist_bool_flag("callout_in_capture", on);
                    // 表示中の吹き出し/ピンバッジにも即反映する
                    apply_capture_affinity(on);
                    log_line(&format!("callout in capture: {}", if on { "yes" } else { "no" }));
                }
                ID_CALLOUT_COLOR => pick_callout_color(hwnd, 0),
                ID_CALLOUT_BG => pick_callout_color(hwnd, 1),
                ID_CALLOUT_TEXT => pick_callout_color(hwnd, 2),
                ID_HK_TRAY_STOP => {
                    let s = shared();
                    let on = SendMessageW(GetDlgItem(hwnd, ID_HK_TRAY_STOP), BM_GETCHECK as u32, 0, 0) == 1;
                    *s.tray_show_stop.lock().unwrap() = on;
                    persist_bool_flag("tray_show_stop", on);
                    log_line(&format!("tray stop entry: {}", if on { "shown" } else { "hidden" }));
                }
                ID_HK_TRAY_PIN => {
                    let s = shared();
                    let on = SendMessageW(GetDlgItem(hwnd, ID_HK_TRAY_PIN), BM_GETCHECK as u32, 0, 0) == 1;
                    *s.tray_show_pin.lock().unwrap() = on;
                    persist_bool_flag("tray_show_pin", on);
                    log_line(&format!("tray pin entries: {}", if on { "shown" } else { "hidden" }));
                }
                ID_KILL_CHANGE => {
                    if *KILL_CAPTURING.lock().unwrap() {
                        // 入力待ち中の再クリックはキャンセル
                        end_kill_capture(hwnd, None);
                    } else {
                        *KILL_CAPTURING.lock().unwrap() = true;
                        // 入力待ち中に現在のホットキーを押して
                        // 共有が止まらないよう、一時的に登録を外す
                        // (ピン側も、入力待ち中の誤発火防止に外す)
                        unregister_kill_hotkey(hwnd);
                        unregister_pin_hotkey(hwnd);
                        SetWindowTextW(
                            GetDlgItem(hwnd, ID_KILL_CHANGE),
                            wide("キー入力待ち…").as_ptr(),
                        );
                        set_status(hwnd, "キルスイッチに使うキーを押してください（Esc でキャンセル、Backspace で無効化）");
                        SetFocus(hwnd);
                    }
                }
                ID_PIN_ADD => {
                    begin_pin_select(hwnd);
                }
                ID_PIN_CHANGE => {
                    if *PIN_CAPTURING.lock().unwrap() {
                        end_pin_capture(hwnd, None);
                    } else {
                        *PIN_CAPTURING.lock().unwrap() = true;
                        unregister_kill_hotkey(hwnd);
                        unregister_pin_hotkey(hwnd);
                        SetWindowTextW(
                            GetDlgItem(hwnd, ID_PIN_CHANGE),
                            wide("キー入力待ち…").as_ptr(),
                        );
                        set_status(hwnd, "ピン留めに使うキーを押してください（Esc でキャンセル、Backspace で無効化）");
                        SetFocus(hwnd);
                    }
                }
                ID_CONSOLE => {
                    // コンソール窓 (アクションログの表示先) の
                    // 表示切り替え。表示は AllocConsole (履歴は
                    // リングバッファから再送される)、非表示は
                    // FreeConsole でコンソール自体を解放する
                    // (ログはバッファと「ログ」タブに流れ続ける)。
                    // 状態はその場で ini に保存し、次回起動時は
                    // main が最初から適用する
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
                ID_NAMED_ADD => {
                    let mut buf = [0u16; 128];
                    let n = GetWindowTextW(GetDlgItem(hwnd, ID_NAMED_NAME), buf.as_mut_ptr(), 128);
                    let name = String::from_utf16_lossy(&buf[..n.max(0) as usize]).trim().to_string();
                    if name.is_empty() { set_status(hwnd, "名前を入れてください"); return 0; }
                    if shared().tokens.lock().unwrap().iter().any(|t| t.name == name) { set_status(hwnd, "同じ名前があります"); return 0; }
                    if let Some(token) = netprofile::generate_gate_token() {
                        let hash = netprofile::hash_gate_token(&token);
                        shared().tokens.lock().unwrap().push(touchcursor_mcp::authledger::TokenEntry { name, token_hash: hash, added_at: touchcursor_mcp::authledger::format_added_at(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)) });
                        persist_current_auth();
                        SetWindowTextW(GetDlgItem(hwnd, ID_NAMED_TOKEN_EDIT), wide(&token).as_ptr()); EnableWindow(GetDlgItem(hwnd, 291), 1);
                        refresh_named_list(hwnd); set_status(hwnd, "名前付きトークンを発行しました");
                    }
                }
                ID_NAMED_DELETE => {
                    let sel = SendMessageW(GetDlgItem(hwnd, ID_NAMED_LIST), LB_GETCURSEL as u32, 0, 0);
                    if sel >= 0 {
                        let sh = shared(); let mut toks = sh.tokens.lock().unwrap();
                        if (sel as usize) < toks.len() { toks.remove(sel as usize); }
                        drop(toks);
                        persist_current_auth();
                        refresh_named_list(hwnd); set_status(hwnd, "名前付きトークンを削除しました");
                    }
                }
                ID_KEY_DELETE => {
                    delete_selected_key(hwnd);
                }
                ID_KEY_MANUAL_ADD => {
                    add_manual_key(hwnd);
                }
                ID_PUB_ENABLE => {
                    // 公開ポートの有効/無効。ini に保存し、反映は
                    // 再起動後 (待ち受けは起動時に決まるため)
                    let (on, port) = public_settings_from_ui(hwnd);
                    persist_public_settings(on, port);
                    log_line(&format!(
                        "public port (standard MCP clients): {} (port {}, applies at restart)",
                        if on { "enabled" } else { "disabled" },
                        port
                    ));
                    refresh_pub_state(hwnd);
                }
                ID_PUB_RESTART | ID_AUTH_RESTART => {
                    // 公開ポート設定の反映などに使う自己再起動。
                    // 共有は切断されるので確認を挟む
                    let msg = if shared().standalone {
                        "TouchCursorMCP を再起動しますか？\n共有は切断されます。"
                    } else {
                        "TouchCursorMCP を再起動しますか？\n共有は切断され、再起動後は Standalone モードになります（TouchCursor 側は停止として扱います）。"
                    };
                    if win32::confirm_box(hwnd, msg, "TouchCursorMCP") {
                        win32::release_single_instance();
                        if let Ok(exe) = std::env::current_exe() {
                            let _ = std::process::Command::new(exe)
                                .stdin(std::process::Stdio::null())
                                .stdout(std::process::Stdio::null())
                                .stderr(std::process::Stdio::null())
                                .spawn();
                        }
                        DestroyWindow(hwnd);
                    }
                }
                // IP プルダウンは選択 (CBN_SELCHANGE=1) と
                // フォーカス喪失 (CBN_KILLFOCUS=4)、ポート欄は
                // EN_KILLFOCUS で ini へ保存する。反映は再起動後
                ID_AUTH_BIND_EDIT if code == 1 || code == 4 => {
                    let (bind, port_text) = auth_settings_from_ui(hwnd, code == 1);
                    if bind.parse::<std::net::IpAddr>().is_ok() {
                        if let Ok(v) = port_text.parse::<u32>() {
                            if (1..=65535).contains(&v) {
                                persist_bind_port(&bind, v as u16);
                            }
                        }
                    }
                    refresh_auth_state_from(hwnd, code == 1);
                }
                ID_AUTH_PORT_EDIT if code == EN_KILLFOCUS => {
                    let (bind, port_text) = auth_settings_from_ui(hwnd, false);
                    if bind.parse::<std::net::IpAddr>().is_ok() {
                        if let Ok(v) = port_text.parse::<u32>() {
                            if (1..=65535).contains(&v) {
                                persist_bind_port(&bind, v as u16);
                            }
                        }
                    }
                    refresh_auth_state(hwnd);
                }
                // 打鍵のたびに現在状態表示だけ追随させる
                // (CBN_EDITCHANGE=5 / EN_CHANGE)
                ID_AUTH_BIND_EDIT if code == 5 => {
                    refresh_auth_state(hwnd);
                }
                ID_AUTH_PORT_EDIT if code == EN_CHANGE => {
                    refresh_auth_state(hwnd);
                }
                ID_PUB_PORT_EDIT if code == EN_KILLFOCUS => {
                    // ポート欄は確定時 (フォーカスを失ったとき)
                    // だけ ini へ保存する。打鍵ごとの保存だと
                    // 打ち直しの途中で 1 文字ごとに書き換わり、
                    // 空文字の瞬間に既定値で上書きされてしまう。
                    // 無効な入力のまま離れたら保存しない
                    if let Some(port) = public_port_edit_value(hwnd) {
                        let (on, _) = public_settings_from_ui(hwnd);
                        persist_public_settings(on, port);
                        refresh_pub_state(hwnd);
                    }
                }
                ID_PUB_TOKEN_NEW => {
                    // ゲートトークンの発行 (再発行で旧トークンは
                    // 失効する)。トークンそのものはこの窓の欄に
                    // 一度出すだけで、保存はハッシュのみ。即反映。
                    // 発行済みの再発行は確認を挟む (配布済み
                    // クライアントが切れるため)
                    let issued = !shared().gate_token_hash.lock().unwrap().is_empty();
                    if issued
                        && !win32::confirm_box(
                            hwnd,
                            "新しいトークンを発行しますか？\n現在のトークンは無効になり、配布済みのクライアントは接続できなくなります。",
                            "TouchCursorMCP",
                        )
                    {
                        return 0;
                    }
                    match netprofile::generate_gate_token() {
                        Some(token) => {
                            let hash = netprofile::hash_gate_token(&token);
                            *shared().gate_token_hash.lock().unwrap() = hash.clone();
                            persist_current_auth();
                            SetWindowTextW(
                                GetDlgItem(hwnd, ID_PUB_TOKEN_EDIT),
                                wide(&token).as_ptr(),
                            );
                            // 平文表示の自動クリア (60 秒) の起点
                            *PUB_TOKEN_SHOWN_AT.lock().unwrap() =
                                Some(std::time::Instant::now());
                            refresh_gate_ui(hwnd); EnableWindow(GetDlgItem(hwnd, ID_PUB_TOKEN_COPY), 1);
                            refresh_copy_countdown(hwnd);
                            log_line("gate token issued"); set_status(hwnd, "ゲートトークンを発行しました");
                        }
                        None => {
                            set_status(hwnd, "トークンの発行に失敗しました");
                        }
                    }
                }
                ID_PUB_TOKEN_REVOKE => {
                    // ゲートトークンの無効化。以後の公開口への
                    // 接続は (再発行まで) 全部落ちる。即反映。
                    // 発行済みのときだけ確認を挟む
                    let issued = !shared().gate_token_hash.lock().unwrap().is_empty();
                    if !issued {
                        return 0;
                    }
                    if !win32::confirm_box(
                        hwnd,
                        "トークンを無効化しますか？\n配布済みのクライアントは接続できなくなります。",
                        "TouchCursorMCP",
                    ) {
                        return 0;
                    }
                    *shared().gate_token_hash.lock().unwrap() = String::new();
                    persist_current_auth();
                    clear_gate_token_edit(hwnd);
                    refresh_gate_ui(hwnd);
                    log_line("gate token revoked"); set_status(hwnd, "ゲートトークンを無効化しました");
                }
                ID_PUB_TOKEN_COPY | 291 => {
                    // 表示中のトークンをクリップボードへ
                    // (ゲートと名前付きで表示欄が別)
                    let edit = GetDlgItem(
                        hwnd,
                        if id == 291 { ID_NAMED_TOKEN_EDIT } else { ID_PUB_TOKEN_EDIT },
                    );
                    let mut buf = [0u16; 64];
                    let n = GetWindowTextW(edit, buf.as_mut_ptr(), buf.len() as i32);
                    if n > 0 {
                        let text = String::from_utf16_lossy(&buf[..n as usize]);
                        if set_clipboard_text(hwnd, &text) {
                            set_status(hwnd, "トークンをコピーしました");
                        } else {
                            set_status(hwnd, "コピーに失敗しました");
                        }
                    }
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
            unregister_kill_hotkey(hwnd);
            unregister_pin_hotkey(hwnd);
            shared().sharing.store(false, std::sync::atomic::Ordering::SeqCst);
            // 終了時も押下中のボタンを残さない (M-3)
            let _ = shared().release_pressed_buttons();
            // ログキューの通知先とログ欄の登録を外す (消えた
            // 窓への誤ポスト防止。以後の log_line はコンソール
            // と履歴だけに出る)
            unregister_log_targets();
            // 確認待ちの更新ワーカーがいたら、保留分を取り出して
            // 落とす (送信側が消え、ワーカーはキャンセル扱いで
            // 目覚める。窓が無くなるのでダイアログは出せない)
            let _ = UPDATE_CONFIRM.lock().unwrap().take();
            // 単独モードではトレイアイコンも消す (お供モード
            // では登録されていないので何も起きない)
            tray_remove(hwnd);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

