//! コマンド設定窓のユーザー操作ハンドラ (接続先追加/削除・鍵生成・文面コピー・known_hosts・テスト・紐付け)。

use std::sync::atomic::Ordering;
use std::sync::Arc;

use touchcursor_mcp::shell::{
    default_key_file_for_target, format_remote_target, format_test_failure_inline, is_local_target,
    known_hosts_line_matches_host, merge_known_hosts_for_host, parse_remote_target_input,
    ShellUserEntry, LOCAL_TARGET,
};

use super::super::*;
use super::sys::{
    apply_strict_key_acl, find_system_exe, invalidate_kh_cache,
    read_known_hosts_fingerprint_for_host_uncached, read_known_hosts_fingerprint_uncached,
    run_hidden_cmd,
};
use super::{
    format_bound_target, get_edit_text, lv_selected_index, refresh_shell_window,
    selected_remote_target, COPY_DESC_DEFAULT,
    sync_local_status_label, sync_test_status_label, CB_GETCURSEL, ID_SH_BIND_COMBO,
    ID_SH_COPY_STATUS, ID_SH_REMOTE_SHELL_COMBO, ID_SH_TOKEN_LIST, ID_SH_USER_EDIT,
    REMOTE_SHELL_CHOICES, SHELL_LOCAL_STATUS, SHELL_LOCAL_TEST_SEQ, SHELL_TEST_SEQ,
    SHELL_TEST_STATUS, SHELL_TOKEN_SNAPSHOT,
};
use crate::config::{persist_shell_local_shell, persist_shell_users};
use crate::shell_jobs::resolve_exe_relative;

pub(super) unsafe fn handle_add_user(hwnd: Hwnd) {
    if *shared().allow_settings_operation.lock().unwrap() {
        return;
    }
    let raw = get_edit_text(hwnd, ID_SH_USER_EDIT);
    let mgr = &shared().shell_manager;
    let mut cfg = mgr.get_config();
    let Some((user, host, port)) = parse_remote_target_input(&raw, &cfg.ssh_host, cfg.ssh_port)
    else {
        win32::info_box(
            hwnd,
            "接続先は「user」または「user@host:port」の形式で入力してください（空白・制御文字・先頭ハイフン不可）。",
            "TouchCursorMCP",
        );
        return;
    };
    let tid = format_remote_target(&user, &host, port);
    if cfg.users.iter().any(|u| u.target_id() == tid) {
        win32::info_box(
            hwnd,
            &format!("接続先「{}」は既に登録されています。", tid),
            "TouchCursorMCP",
        );
        return;
    }
    let sh_sel = SendMessageW(GetDlgItem(hwnd, ID_SH_REMOTE_SHELL_COMBO), CB_GETCURSEL, 0, 0);
    let chosen_shell = REMOTE_SHELL_CHOICES
        .get(sh_sel as usize)
        .copied()
        .unwrap_or("powershell")
        .to_string();
    let key_file = default_key_file_for_target(&user, &host, port);
    cfg.users.push(ShellUserEntry {
        user,
        host,
        port,
        key_file,
        shell: Some(chosen_shell.clone()),
    });
    mgr.set_config(cfg.clone());
    persist_shell_users(&cfg.users);
    SetWindowTextW(GetDlgItem(hwnd, ID_SH_USER_EDIT), wide("").as_ptr());
    let msg = format!("[リモート] 接続先を追加しました: {} ({})", tid, chosen_shell);
    log_line(&msg);
    mgr.push_shell_log(&msg);
    refresh_shell_window(hwnd);
}

pub(super) unsafe fn handle_del_user(hwnd: Hwnd) {
    if *shared().allow_settings_operation.lock().unwrap() {
        return;
    }
    let Some(entry) = selected_remote_target(hwnd) else {
        win32::info_box(hwnd, "削除する接続先を選択してください。", "TouchCursorMCP");
        return;
    };
    let tid = entry.target_id();
    if !win32::confirm_box(
        hwnd,
        &format!(
            "接続先「{}」を一覧から削除しますか？\n（この接続先に紐付いている名前付きトークンは未割り当てに戻り、実行中ジョブも停止します。秘密鍵ファイル自体は削除しません）",
            tid
        ),
        "TouchCursorMCP",
    ) {
        return;
    }
    let mgr = &shared().shell_manager;
    let mut cfg = mgr.get_config();
    cfg.users.retain(|u| u.target_id() != tid);
    mgr.set_config(cfg.clone());
    persist_shell_users(&cfg.users);
    mgr.kill_by_user(&tid);
    mgr.kill_by_user(&entry.user);

    let (keys_snap, toks_snap, unbound_count) = {
        let sh = shared();
        let mut toks = sh.tokens.lock().unwrap();
        let mut cnt = 0usize;
        for t in toks.iter_mut() {
            if let Some(bound) = t.shell_user.as_deref() {
                if entry.matches_target(bound, &cfg.ssh_host, cfg.ssh_port) {
                    t.shell_user = None;
                    cnt += 1;
                }
            }
        }
        let ts = toks.clone();
        drop(toks);
        let ks = shared().keys.lock().unwrap().clone();
        (ks, ts, cnt)
    };
    if unbound_count > 0 {
        persist_auth(&keys_snap, &toks_snap);
        let main = *MAIN_HWND.lock().unwrap();
        if main != 0 {
            refresh_named_list(main);
        }
    }
    let msg = format!(
        "[リモート] 接続先を削除しました: {} (紐付け解除 {} 件)",
        tid, unbound_count
    );
    log_line(&msg);
    mgr.push_shell_log(&msg);
    refresh_shell_window(hwnd);
}

pub(super) unsafe fn handle_keygen(hwnd: Hwnd) {
    if *shared().allow_settings_operation.lock().unwrap() {
        return;
    }
    let Some(entry) = selected_remote_target(hwnd) else {
        win32::info_box(hwnd, "先にリモート接続先を追加・選択してください。", "TouchCursorMCP");
        return;
    };
    let tid = entry.target_id();
    let key_path = resolve_exe_relative(&entry.key_file);
    let pub_path = resolve_exe_relative(&format!("{}.pub", entry.key_file));
    if key_path.exists() {
        if !win32::confirm_box(
            hwnd,
            &format!(
                "「{}」の接続用の鍵は既に存在します。上書き再生成しますか？\n上書きすると、接続先の authorized_keys に登録済みの旧公開鍵は無効になります。",
                tid
            ),
            "TouchCursorMCP",
        ) {
            return;
        }
    }
    let mgr = &shared().shell_manager;
    if let Some(parent) = key_path.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            let msg = format!("鍵フォルダ作成失敗: {}", e);
            mgr.push_shell_log(&msg);
            win32::error_box(hwnd, &msg, "TouchCursorMCP");
            return;
        }
        if let Err(e) = apply_strict_key_acl(parent, mgr) {
            mgr.push_shell_log(&e);
            win32::error_box(hwnd, &e, "TouchCursorMCP");
            return;
        }
    }

    let tmp_key = resolve_exe_relative(&format!("{}.new", entry.key_file));
    let tmp_pub = resolve_exe_relative(&format!("{}.new.pub", entry.key_file));
    let _ = std::fs::remove_file(&tmp_key);
    let _ = std::fs::remove_file(&tmp_pub);

    let keygen = find_system_exe("ssh-keygen.exe");
    let comment = format!("touchcursormcp-{}", entry.user);
    let tmp_key_str = tmp_key.to_string_lossy().to_string();
    let out = match run_hidden_cmd(
        &keygen,
        &["-t", "ed25519", "-N", "", "-C", &comment, "-f", &tmp_key_str],
    ) {
        Ok(o) => o,
        Err(e) => {
            mgr.push_shell_log(&e);
            win32::error_box(hwnd, &e, "TouchCursorMCP");
            return;
        }
    };
    if !out.status.success() {
        let _ = std::fs::remove_file(&tmp_key);
        let _ = std::fs::remove_file(&tmp_pub);
        let err = crate::win32::decode_console_bytes(&out.stderr);
        let msg = format!("ssh-keygen 失敗: {}", err.trim());
        mgr.push_shell_log(&msg);
        win32::error_box(hwnd, &msg, "TouchCursorMCP");
        return;
    }
    if let Err(e) = apply_strict_key_acl(&tmp_key, mgr) {
        let _ = std::fs::remove_file(&tmp_key);
        let _ = std::fs::remove_file(&tmp_pub);
        mgr.push_shell_log(&e);
        win32::error_box(hwnd, &e, "TouchCursorMCP");
        return;
    }

    let bak_key = resolve_exe_relative(&format!("{}.bak", entry.key_file));
    let bak_pub = resolve_exe_relative(&format!("{}.pub.bak", entry.key_file));
    let _ = std::fs::remove_file(&bak_key);
    let _ = std::fs::remove_file(&bak_pub);
    let had_old_key = key_path.exists();
    let had_old_pub = pub_path.exists();
    if had_old_key {
        if let Err(e) = std::fs::rename(&key_path, &bak_key) {
            let _ = std::fs::remove_file(&tmp_key);
            let _ = std::fs::remove_file(&tmp_pub);
            let msg = format!("旧秘密鍵の退避失敗: {}", e);
            mgr.push_shell_log(&msg);
            win32::error_box(hwnd, &msg, "TouchCursorMCP");
            return;
        }
    }
    if had_old_pub {
        let _ = std::fs::rename(&pub_path, &bak_pub);
    }
    if let Err(e) = std::fs::rename(&tmp_key, &key_path) {
        if had_old_key {
            let _ = std::fs::rename(&bak_key, &key_path);
        }
        if had_old_pub {
            let _ = std::fs::rename(&bak_pub, &pub_path);
        }
        let _ = std::fs::remove_file(&tmp_key);
        let _ = std::fs::remove_file(&tmp_pub);
        let msg = format!("秘密鍵の反映失敗: {}", e);
        mgr.push_shell_log(&msg);
        win32::error_box(hwnd, &msg, "TouchCursorMCP");
        return;
    }
    let _ = std::fs::rename(&tmp_pub, &pub_path);
    let _ = std::fs::remove_file(&bak_key);
    let _ = std::fs::remove_file(&bak_pub);

    let msg = format!("[リモート] 接続用の鍵を生成しました ({}): {}", tid, entry.key_file);
    log_line(&msg);
    mgr.push_shell_log(&msg);
    refresh_shell_window(hwnd);
}

pub(super) unsafe fn handle_copy_pubkey(hwnd: Hwnd) {
    if *shared().allow_settings_operation.lock().unwrap() {
        return;
    }
    let Some(entry) = selected_remote_target(hwnd) else {
        win32::info_box(hwnd, "先にリモート接続先を追加・選択してください。", "TouchCursorMCP");
        return;
    };
    let tid = entry.target_id();
    let pub_path = resolve_exe_relative(&format!("{}.pub", entry.key_file));
    let pubkey_line = std::fs::read_to_string(&pub_path).ok().and_then(|s| {
        s.lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(str::to_string)
    });
    match pubkey_line {
        Some(pubkey) => {
            let prompt = format!(
                "TouchCursorMCP のリモートコマンド実行 (SSH) 用に、以下の公開鍵を接続先の authorized_keys へ登録したいです。\r\n\
                \r\n\
                接続先: {}（ユーザー: {} / ホスト: {}:{}）\r\n\
                まず、この接続先がどの環境（このPCのWindows／WSL／別のマシン）で、そこで sshd が稼働しているかをユーザーに確認してください。\r\n\
                稼働している場合は、その環境のログインユーザー「{}」の authorized_keys の登録先を案内し、以下の 1 行を登録する手順を教えてください。\r\n\
                \r\n\
                restrict {}",
                tid, entry.user, entry.host, entry.port, entry.user, pubkey
            );
            if set_clipboard_text(&prompt) {
                SetWindowTextW(
                    GetDlgItem(hwnd, ID_SH_COPY_STATUS),
                    wide(&format!("コピーしました（{}）\r\n{}", tid, COPY_DESC_DEFAULT)).as_ptr(),
                );
                shared().shell_manager.push_shell_log(&format!(
                    "[リモート] エージェント向け登録文面をコピーしました ({})",
                    tid
                ));
            } else {
                win32::error_box(
                    hwnd,
                    "クリップボードへのコピーに失敗しました。もう一度お試しください。",
                    "TouchCursorMCP",
                );
            }
        }
        None => {
            win32::info_box(hwnd, "先に「鍵を生成」を実行してください。", "TouchCursorMCP");
        }
    }
}

pub(super) unsafe fn handle_remote_test(hwnd: Hwnd) {
    if *shared().allow_settings_operation.lock().unwrap() {
        return;
    }
    let Some(entry) = selected_remote_target(hwnd) else {
        win32::info_box(hwnd, "先にリモート接続先を追加・選択してください。", "TouchCursorMCP");
        return;
    };
    let mgr = Arc::clone(&shared().shell_manager);
    if mgr.is_test_running() {
        win32::info_box(hwnd, "接続テストを実行中です。完了までお待ちください。", "TouchCursorMCP");
        return;
    }
    let tid = entry.target_id();
    let seq = SHELL_TEST_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    *SHELL_TEST_STATUS.lock().unwrap() = format!("テスト中 ({})...", tid);
    sync_test_status_label(hwnd, true);
    mgr.push_shell_log(&format!("[リモート] 接続テスト開始: {} (whoami)", tid));

    std::thread::spawn(move || {
        let res = mgr.run_connection_test(&tid);
        if SHELL_TEST_SEQ.load(Ordering::SeqCst) != seq {
            return;
        }
        match res {
            Ok(out) => {
                let first = out.lines().next().unwrap_or("(ok)").trim().to_string();
                let log_msg = format!("[リモート] 接続テスト成功 ({}): {}", tid, first);
                log_line(&log_msg);
                mgr.push_shell_log(&log_msg);
                *SHELL_TEST_STATUS.lock().unwrap() = format!("成功: {}", first);
            }
            Err(e) => {
                let log_msg = format!("[リモート] 接続テスト失敗 ({}): {}", tid, e);
                log_line(&log_msg);
                mgr.push_shell_log(&log_msg);
                *SHELL_TEST_STATUS.lock().unwrap() = format_test_failure_inline(&e, 56);
            }
        }
    });
}

pub(super) unsafe fn handle_local_test(hwnd: Hwnd) {
    if *shared().allow_settings_operation.lock().unwrap() {
        return;
    }
    let mgr = Arc::clone(&shared().shell_manager);
    if mgr.is_test_running() {
        win32::info_box(hwnd, "接続テストを実行中です。完了までお待ちください。", "TouchCursorMCP");
        return;
    }
    let seq = SHELL_LOCAL_TEST_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    *SHELL_LOCAL_STATUS.lock().unwrap() = "テスト中...".to_string();
    sync_local_status_label(hwnd, true);
    mgr.push_shell_log("[ローカル] 接続テスト開始: local (whoami)");

    std::thread::spawn(move || {
        let res = mgr.run_connection_test(LOCAL_TARGET);
        if SHELL_LOCAL_TEST_SEQ.load(Ordering::SeqCst) != seq {
            return;
        }
        match res {
            Ok(out) => {
                let first = out.lines().next().unwrap_or("(ok)").trim().to_string();
                let log_msg = format!("[ローカル] 接続テスト成功: {}", first);
                log_line(&log_msg);
                mgr.push_shell_log(&log_msg);
                *SHELL_LOCAL_STATUS.lock().unwrap() = format!("成功: {}", first);
            }
            Err(e) => {
                let log_msg = format!("[ローカル] 接続テスト失敗: {}", e);
                log_line(&log_msg);
                mgr.push_shell_log(&log_msg);
                *SHELL_LOCAL_STATUS.lock().unwrap() = format_test_failure_inline(&e, 64);
            }
        }
    });
}

pub(super) unsafe fn handle_bind_save(hwnd: Hwnd) {
    if *shared().allow_settings_operation.lock().unwrap() {
        return;
    }
    let tlist = GetDlgItem(hwnd, ID_SH_TOKEN_LIST);
    let Some(tsel) = lv_selected_index(tlist) else {
        win32::info_box(hwnd, "先に名前付きトークンを選択してください。", "TouchCursorMCP");
        return;
    };
    let snap = SHELL_TOKEN_SNAPSHOT.lock().unwrap().clone();
    let Some((snap_name, snap_hash, snap_source, _)) = snap.get(tsel).cloned() else {
        win32::info_box(
            hwnd,
            "選択中のトークンが見つかりません。一覧を再読込してください。",
            "TouchCursorMCP",
        );
        return;
    };
    let csel = SendMessageW(GetDlgItem(hwnd, ID_SH_BIND_COMBO), CB_GETCURSEL, 0, 0);
    let cfg = shared().shell_manager.get_config();
    // 0: なし / 1: ローカル / 2..: リモート接続先
    let new_target: Option<String> = if csel <= 0 {
        None
    } else if csel == 1 {
        Some(LOCAL_TARGET.to_string())
    } else {
        cfg.users
            .get((csel - 2) as usize)
            .map(|u| u.target_id())
    };

    if let Some(ref target) = new_target {
        if is_local_target(target) {
            let oauth_extra = if snap_source == "oauth" {
                "\n\n【追加警告】これは OAuth 発行トークンです。外部エージェントからローカルコマンドが実行可能になります。"
            } else {
                ""
            };
            if !win32::confirm_box(
                hwnd,
                &format!(
                    "トークン「{}」に「ローカル」を割り当てますか？\n\n\
                    SSH や鍵を経由せず、TouchCursorMCP 本体と同じユーザー権限で直接コマンドが実行されます。\n\
                    （TouchCursorMCP を管理者権限で起動している場合は、管理者権限で実行されます）{}\n\n\
                    本当に割り当てますか？",
                    snap_name, oauth_extra
                ),
                "TouchCursorMCP",
            ) {
                return;
            }
        } else if snap_source == "oauth" {
            if !win32::confirm_box(
                hwnd,
                &format!(
                    "「{}」は OAuth で発行されたトークンです。\n接続先「{}」のコマンド実行を許可してもよろしいですか？",
                    snap_name, target
                ),
                "TouchCursorMCP",
            ) {
                return;
            }
        }
    }

    let (keys_snap, toks_snap, changed_desc, should_kill_running) = {
        let sh = shared();
        let mut toks = sh.tokens.lock().unwrap();
        let Some(entry) = toks.iter_mut().find(|t| t.token_hash == snap_hash) else {
            win32::info_box(
                hwnd,
                "対象トークンは既に削除されています。一覧を更新します。",
                "TouchCursorMCP",
            );
            drop(toks);
            refresh_shell_window(hwnd);
            return;
        };
        let kill = entry.shell_user.is_some() && entry.shell_user != new_target;
        let old_disp = format_bound_target(entry.shell_user.as_deref());
        let new_disp = format_bound_target(new_target.as_deref());
        entry.shell_user = new_target;
        let desc = format!("トークン「{}」の実行先を更新: {} → {}", entry.name, old_disp, new_disp);
        let ts = toks.clone();
        drop(toks);
        let ks = shared().keys.lock().unwrap().clone();
        (ks, ts, desc, kill)
    };
    if should_kill_running {
        shared().shell_manager.kill_by_owner(&snap_hash);
    }
    persist_auth(&keys_snap, &toks_snap);
    log_line(&changed_desc);
    shared().shell_manager.push_shell_log(&changed_desc);
    refresh_shell_window(hwnd);
    let main = *MAIN_HWND.lock().unwrap();
    if main != 0 {
        refresh_named_list(main);
    }
}

pub(super) unsafe fn handle_fetch_known_hosts(hwnd: Hwnd) {
    if *shared().allow_settings_operation.lock().unwrap() {
        return;
    }
    let Some(entry) = selected_remote_target(hwnd) else {
        win32::info_box(hwnd, "先にリモート接続先を追加・選択してください。", "TouchCursorMCP");
        return;
    };
    let mgr = &shared().shell_manager;
    let cfg = mgr.get_config();
    let kh_path = resolve_exe_relative(&cfg.known_hosts_file);
    let old_fp = read_known_hosts_fingerprint_for_host_uncached(&kh_path, &entry.host, entry.port);

    let keyscan = find_system_exe("ssh-keyscan.exe");
    let port_str = entry.port.to_string();
    let out = match run_hidden_cmd(
        &keyscan,
        &["-T", "3", "-p", &port_str, "-t", "ed25519", &entry.host],
    ) {
        Ok(o) => o,
        Err(e) => {
            mgr.push_shell_log(&e);
            win32::error_box(hwnd, &e, "TouchCursorMCP");
            return;
        }
    };
    let scanned = crate::win32::decode_console_bytes(&out.stdout);
    let valid_lines: Vec<&str> = scanned
        .lines()
        .filter(|l| {
            let t = l.trim();
            !t.is_empty()
                && !t.starts_with('#')
                && t.split_whitespace().nth(1) == Some("ssh-ed25519")
                && known_hosts_line_matches_host(t, &entry.host, entry.port)
        })
        .collect();
    if valid_lines.is_empty() {
        let err = crate::win32::decode_console_bytes(&out.stderr);
        let msg = format!(
            "[リモート] ホスト鍵 (ed25519) の取得に失敗しました ({}:{}): {}",
            entry.host,
            entry.port,
            err.trim()
        );
        mgr.push_shell_log(&msg);
        win32::error_box(hwnd, &msg, "TouchCursorMCP");
        return;
    }

    if let Some(parent) = kh_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp_path = kh_path.with_extension("tmp");
    let scanned_content = valid_lines.join("\n") + "\n";
    if let Err(e) = std::fs::write(&tmp_path, &scanned_content) {
        let msg = format!("一時ファイル作成失敗: {}", e);
        mgr.push_shell_log(&msg);
        win32::error_box(hwnd, &msg, "TouchCursorMCP");
        return;
    }
    let new_fp =
        read_known_hosts_fingerprint_uncached(&tmp_path).unwrap_or_else(|| "(指紋取得不可)".into());
    let _ = std::fs::remove_file(&tmp_path);

    let prompt = match &old_fp {
        Some(old) if old != &new_fp => format!(
            "警告: ホスト鍵の指紋が変わりました！\n\n接続先: {}:{}\n旧: {}\n新: {}\n\n新しいホスト鍵で known_hosts を上書き固定しますか？",
            entry.host, entry.port, old, new_fp
        ),
        Some(old) => format!(
            "接続先 {}:{} のホスト鍵指紋（既存と一致）:\n{}\n\nknown_hosts を更新しますか？",
            entry.host, entry.port, old
        ),
        None => format!(
            "接続先 {}:{} のホスト鍵指紋:\n{}\n\nこのホスト鍵を known_hosts に固定しますか？",
            entry.host, entry.port, new_fp
        ),
    };
    if !win32::confirm_box(hwnd, &prompt, "TouchCursorMCP") {
        return;
    }

    let existing = std::fs::read_to_string(&kh_path).unwrap_or_default();
    let merged = merge_known_hosts_for_host(&existing, &entry.host, entry.port, &valid_lines);
    let save_tmp = kh_path.with_extension("save.tmp");
    if let Err(e) = std::fs::write(&save_tmp, &merged) {
        let msg = format!("known_hosts 書き込み失敗: {}", e);
        mgr.push_shell_log(&msg);
        win32::error_box(hwnd, &msg, "TouchCursorMCP");
        return;
    }
    let bak_kh = kh_path.with_extension("bak");
    let _ = std::fs::remove_file(&bak_kh);
    let had_old_kh = kh_path.exists();
    if had_old_kh {
        if let Err(e) = std::fs::rename(&kh_path, &bak_kh) {
            let _ = std::fs::remove_file(&save_tmp);
            let msg = format!("既存 known_hosts の退避失敗: {}", e);
            mgr.push_shell_log(&msg);
            win32::error_box(hwnd, &msg, "TouchCursorMCP");
            return;
        }
    }
    if let Err(e) = std::fs::rename(&save_tmp, &kh_path) {
        if had_old_kh {
            let _ = std::fs::rename(&bak_kh, &kh_path);
        }
        let _ = std::fs::remove_file(&save_tmp);
        let msg = format!("known_hosts 反映失敗: {}", e);
        mgr.push_shell_log(&msg);
        win32::error_box(hwnd, &msg, "TouchCursorMCP");
        return;
    }
    let _ = std::fs::remove_file(&bak_kh);
    invalidate_kh_cache();
    let msg = format!(
        "[リモート] ホスト鍵を固定しました ({}:{}): {}",
        entry.host, entry.port, new_fp
    );
    log_line(&msg);
    mgr.push_shell_log(&msg);
    refresh_shell_window(hwnd);
}

pub(super) unsafe fn apply_local_shell_choice(hwnd: Hwnd, choice: &str) {
    if *shared().allow_settings_operation.lock().unwrap() {
        return;
    }
    let mgr = &shared().shell_manager;
    let mut cfg = mgr.get_config();
    cfg.local_shell = choice.to_string();
    mgr.set_config(cfg);
    persist_shell_local_shell(choice);
    let msg = format!("[ローカル] ローカルシェルを変更しました: {}", choice);
    log_line(&msg);
    mgr.push_shell_log(&msg);
    refresh_shell_window(hwnd);
}

pub(super) unsafe fn handle_open_keys_dir(hwnd: Hwnd) {
    if *shared().allow_settings_operation.lock().unwrap() {
        return;
    }
    let dir = resolve_exe_relative("shell_keys");
    if !dir.exists() {
        win32::info_box(
            hwnd,
            "shell_keys フォルダはまだありません。先に「鍵を生成」を実行すると作成されます。",
            "TouchCursorMCP",
        );
        return;
    }
    let verb = wide("open");
    let target = wide(&dir.to_string_lossy());
    windows::Win32::UI::Shell::ShellExecuteW(
        Some(hwnd_of(hwnd)),
        PCWSTR(verb.as_ptr()),
        PCWSTR(target.as_ptr()),
        PCWSTR::null(),
        PCWSTR::null(),
        windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
    );
}

pub(super) unsafe fn handle_open_shell_ini(hwnd: Hwnd) {
    if *shared().allow_settings_operation.lock().unwrap() {
        return;
    }
    let ini = resolve_exe_relative("mcp-shell.ini");
    if !ini.exists() {
        win32::info_box(
            hwnd,
            "mcp-shell.ini が見つかりませんでした。",
            "TouchCursorMCP",
        );
        return;
    }
    let verb = wide("open");
    let target = wide(&ini.to_string_lossy());
    windows::Win32::UI::Shell::ShellExecuteW(
        Some(hwnd_of(hwnd)),
        PCWSTR(verb.as_ptr()),
        PCWSTR(target.as_ptr()),
        PCWSTR::null(),
        PCWSTR::null(),
        windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
    );
}
