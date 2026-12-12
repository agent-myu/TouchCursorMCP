//! 認証・公開口・UIA タブ。picker 本体 (mod.rs) から分割 (A1)。
//! 振る舞いは分割前と同一で、共有状態は mod.rs の static 群を使う

use super::*;

// ---------- ペアリング ----------

/// 「ペアリングを受け付ける」ボタンの表示を現在の状態に合わせる
pub(super) unsafe fn refresh_pair_button(hwnd: Hwnd) {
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
/// ゲートトークンの発行状態の表示を Shared の現在値に合わせる
/// 公開ポートの現在状態表示。チェック／ポート欄の設定値と
/// 起動時に決まった実際の待ち受けが食い違うときは、再起動で
/// 反映される旨を明示する (チェックを外したのに開いたまま、
/// という誤解の防止)
/// 認証タブの待ち受け欄 (IP プルダウン＋ポート) の現在入力。
/// from_sel は選択直後 (CBN_SELCHANGE) のときだけ true: 欄の
/// 文字列がまだ古いことがあるので選択行を優先する。手入力中や
/// フォーカス喪失時は欄の文字列 (GetWindowTextW) が正で、残った
/// 選択状態を優先すると手入力した IP が無視されてしまう
pub(super) unsafe fn auth_settings_from_ui(hwnd: Hwnd, from_sel: bool) -> (String, String) {
    let combo = GetDlgItem(hwnd, ID_AUTH_BIND_EDIT);
    // CB_GETCURSEL / CB_GETLBTEXTLEN / CB_GETLBTEXT
    let sel = if from_sel { SendMessageW(combo, 0x0147, 0, 0) } else { -1 };
    let bind = if sel >= 0 {
        let len = SendMessageW(combo, 0x0149, sel as usize, 0);
        if len > 0 {
            let mut buf = vec![0u16; len as usize + 1];
            SendMessageW(combo, 0x0148, sel as usize, buf.as_mut_ptr() as isize);
            String::from_utf16_lossy(&buf[..len as usize]).trim().to_string()
        } else {
            String::new()
        }
    } else {
        let mut buf = [0u16; 64];
        let n = GetWindowTextW(combo, buf.as_mut_ptr(), 64);
        String::from_utf16_lossy(&buf[..n.max(0) as usize]).trim().to_string()
    };
    let mut buf2 = [0u16; 16];
    let n2 = GetWindowTextW(GetDlgItem(hwnd, ID_AUTH_PORT_EDIT), buf2.as_mut_ptr(), 16);
    let port = String::from_utf16_lossy(&buf2[..n2.max(0) as usize]).trim().to_string();
    (bind, port)
}

/// 認証タブの待ち受け現在状態表示 (公開タブの refresh_pub_state と
/// 同形)。欄の設定値と起動時に決まった実際の待ち受けが食い違う
/// ときは、再起動で反映される旨を明示する
pub(super) unsafe fn refresh_auth_state(hwnd: Hwnd) {
    refresh_auth_state_from(hwnd, false);
}

/// from_sel は auth_settings_from_ui と同じ意味 (選択直後のみ true)
pub(super) unsafe fn refresh_auth_state_from(hwnd: Hwnd, from_sel: bool) {
    let (bind, port_text) = auth_settings_from_ui(hwnd, from_sel);
    let s = shared();
    let same = bind == s.bind && port_text.parse::<u16>().ok() == Some(s.port);
    let text = if same {
        format!("現在: {}:{} で待ち受け中", s.bind, s.port)
    } else {
        format!("現在: {}:{} → 設定変更は再起動で反映", s.bind, s.port)
    };
    SetWindowTextW(GetDlgItem(hwnd, ID_AUTH_STATE), wide(&text).as_ptr());
}

pub(super) unsafe fn refresh_pub_state(hwnd: Hwnd) {
    let (on, port) = public_settings_from_ui(hwnd);
    let s = shared();
    let text = if on == s.public_enabled && port == s.public_port {
        if s.public_enabled {
            format!("現在: 有効（127.0.0.1:{} で待ち受け中）", s.public_port)
        } else {
            "現在: 無効".to_string()
        }
    } else if s.public_enabled {
        format!(
            "現在: 有効（127.0.0.1:{}）→ 設定変更は再起動で反映",
            s.public_port
        )
    } else {
        "現在: 無効 → 設定変更は再起動で反映".to_string()
    };
    SetWindowTextW(GetDlgItem(hwnd, ID_PUB_STATE), wide(&text).as_ptr());
}

pub(super) unsafe fn refresh_gate_ui(hwnd: Hwnd) {
    let issued = !shared().gate_token_hash.lock().unwrap().is_empty();
    SetWindowTextW(
        GetDlgItem(hwnd, ID_PUB_TOKEN_NEW),
        wide(if issued { "再発行" } else { "発行" }).as_ptr(),
    );
    SetWindowTextW(
        GetDlgItem(hwnd, ID_PUB_TOKEN_LABEL),
        wide(if issued {
            "ゲートトークン: 発行済み"
        } else {
            "ゲートトークン: 未発行"
        })
        .as_ptr(),
    );
    // 未発行の間は無効化するものが無いので押せなくする
    EnableWindow(GetDlgItem(hwnd, ID_PUB_TOKEN_REVOKE), issued as i32);
}

/// 発行したトークンを表示欄へ出した時刻。平文のトークンが
/// 画面に残り続けないよう、表示から 60 秒で自動的に消す
/// ための記録 (消したら None に戻す)。60 秒制限はゲートだけ。
/// 名前付きは個別に消して出し直せるので時間制限なしで、
/// タブ切替・最小化・非表示のときだけ消す
pub(super) static PUB_TOKEN_SHOWN_AT: std::sync::Mutex<Option<std::time::Instant>> =
    std::sync::Mutex::new(None);

fn countdown_text(shown_at: &std::sync::Mutex<Option<std::time::Instant>>) -> String {
    match *shown_at.lock().unwrap() {
        Some(t) => {
            let remain = 60i64 - t.elapsed().as_secs() as i64;
            if remain > 0 {
                format!("({})", remain)
            } else {
                String::new()
            }
        }
        None => String::new(),
    }
}

/// コピーボタン左の残り秒数表示を現在値に合わせる。
/// 1 秒タイマーと発行直後に呼ぶ
pub(super) unsafe fn refresh_copy_countdown(hwnd: Hwnd) {
    let h = GetDlgItem(hwnd, ID_PUB_COUNTDOWN);
    if h != 0 {
        SetWindowTextW(h, wide(&countdown_text(&PUB_TOKEN_SHOWN_AT)).as_ptr());
    }
}

/// ゲートトークンの表示欄だけを消す (無効化・60 秒経過)
pub(super) unsafe fn clear_gate_token_edit(hwnd: Hwnd) {
    *PUB_TOKEN_SHOWN_AT.lock().unwrap() = None;
    let edit = GetDlgItem(hwnd, ID_PUB_TOKEN_EDIT);
    if edit != 0 {
        SetWindowTextW(edit, wide("").as_ptr());
        EnableWindow(GetDlgItem(hwnd, ID_PUB_TOKEN_COPY), 0);
    }
    refresh_copy_countdown(hwnd);
}

/// 名前付きトークンの表示欄だけを消す
/// (タブ切替・最小化・非表示。時間制限はない)
pub(super) unsafe fn clear_named_token_edit(hwnd: Hwnd) {
    let edit = GetDlgItem(hwnd, ID_NAMED_TOKEN_EDIT);
    if edit != 0 {
        SetWindowTextW(edit, wide("").as_ptr());
        EnableWindow(GetDlgItem(hwnd, 291), 0);
    }
}

/// 両方の表示欄を消す。タブ切替・最小化・非表示で呼ぶ
pub(super) unsafe fn clear_pub_token_edit(hwnd: Hwnd) {
    clear_gate_token_edit(hwnd);
    clear_named_token_edit(hwnd);
}

/// テキストをクリップボードへ入れる。失敗したら false。
/// ゲートトークンのコピー専用なので secure (履歴・同期・
/// 監視から除外) で書く (M-7)
pub(super) unsafe fn set_clipboard_text(_hwnd: Hwnd, text: &str) -> bool {
    win32::clipboard_write_text(text, true).is_ok()
}

/// ポート欄の入力を「確定できる値」として読む。空文字や
/// 範囲外など、入力途中の無効な状態なら None (保存しない)
pub(super) unsafe fn public_port_edit_value(hwnd: Hwnd) -> Option<u16> {
    let edit = GetDlgItem(hwnd, ID_PUB_PORT_EDIT);
    let mut buf = [0u16; 16];
    let n = GetWindowTextW(edit, buf.as_mut_ptr(), buf.len() as i32);
    if n <= 0 {
        return None;
    }
    let text = String::from_utf16_lossy(&buf[..n as usize]);
    match text.trim().parse::<u32>() {
        Ok(v) if (1..=65535).contains(&v) => Some(v as u16),
        _ => None,
    }
}

/// 公開ポート節の入力 (チェックとポート欄) の現在値を読む。
/// ポート欄が無効な入力中なら、起動時に読み込んだ現在の
/// 設定値をそのまま使う (既定値で上書きしない)
pub(super) unsafe fn public_settings_from_ui(hwnd: Hwnd) -> (bool, u16) {
    let on = SendMessageW(GetDlgItem(hwnd, ID_PUB_ENABLE), BM_GETCHECK as u32, 0, 0) == 1;
    let port = public_port_edit_value(hwnd).unwrap_or_else(|| shared().public_port);
    (on, port)
}

/// 現在の鍵一覧とゲートトークンハッシュを台帳へ書き戻す
pub(super) fn persist_current_auth() -> bool {
    let s = shared();
    let keys = s.keys.lock().unwrap().clone();
    let hash = s.gate_token_hash.lock().unwrap().clone();
    let tokens = s.tokens.lock().unwrap().clone();
    persist_auth(&keys, &hash, &tokens)
}

pub(super) unsafe fn refresh_named_list(hwnd: Hwnd) {
    let list = GetDlgItem(hwnd, ID_NAMED_LIST);
    if list == 0 { return; }
    *NAMED_LIST_COUNT.lock().unwrap() = shared().tokens.lock().unwrap().len();
    SendMessageW(list, LB_RESETCONTENT as u32, 0, 0);
    for t in shared().tokens.lock().unwrap().iter() {
        SendMessageW(list, LB_ADDSTRING as u32, 0, wide(&t.name).as_ptr() as isize);
    }
}

pub(super) unsafe fn refresh_key_list(hwnd: Hwnd) {
    let list = GetDlgItem(hwnd, ID_KEY_LIST);
    if list == 0 {
        return;
    }
    SendMessageW(list, LB_RESETCONTENT as u32, 0, 0);
    let keys = shared().keys.lock().unwrap().clone();
    for k in &keys {
        let label = if k.name.is_empty() {
            auth::fingerprint(&k.key)
        } else {
            format!("({}) {}", auth::fingerprint(&k.key), k.name)
        };
        SendMessageW(list, LB_ADDSTRING as u32, 0, wide(&label).as_ptr() as isize);
    }
    *KEY_LIST_COUNT.lock().unwrap() = keys.len();
}

/// 選択中の登録鍵を削除する。メモリ上の鍵セットへ即反映し、
/// 台帳にも書き戻す
pub(super) unsafe fn delete_selected_key(hwnd: Hwnd) {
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
            Some((auth::fingerprint(&k.key), keys.len()))
        } else {
            None
        }
    };
    if removed.is_some() {
        persist_current_auth();
    }
    if let Some((fp, left)) = removed {
        log_line(&format!("key removed: {} ({} key(s) left)", fp, left));
        set_status(hwnd, "鍵を削除しました");
    }
    refresh_key_list(hwnd);
    refresh_pair_button(hwnd);
}

/// 編集コントロールの文字列を読む
unsafe fn edit_text_of(hwnd: Hwnd, id: i32) -> String {
    let edit = GetDlgItem(hwnd, id);
    let mut buf = [0u16; 1024];
    let n = GetWindowTextW(edit, buf.as_mut_ptr(), buf.len() as i32);
    if n <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize])
}

/// 公開鍵の手動登録 (C6)。貼り付け欄の OpenSSH 行 / 生 base64 を
/// 解釈し、台帳へ追加して即反映する。名前欄が空なら OpenSSH 行の
/// コメントを使う。重複は追加しない
pub(super) unsafe fn add_manual_key(hwnd: Hwnd) {
    let text = edit_text_of(hwnd, ID_KEY_MANUAL_EDIT);
    let Some(key) = auth::parse_one_key(text.trim()) else {
        set_status(hwnd, "公開鍵として読めませんでした");
        return;
    };
    let mut name = edit_text_of(hwnd, ID_KEY_MANUAL_NAME).trim().to_string();
    if name.is_empty() {
        // OpenSSH 行 "ssh-ed25519 AAAA... コメント" のコメント部
        let parts: Vec<&str> = text.split_whitespace().collect();
        if parts.len() > 2 {
            name = parts[2..].join(" ");
        }
    }
    let name = netprofile::sanitize_display_name(&name, 64);
    let added = {
        let s = shared();
        let mut keys = s.keys.lock().unwrap();
        if keys.iter().any(|k| k.key.to_bytes() == key.to_bytes()) {
            false
        } else {
            keys.push(touchcursor_mcp::authledger::KeyEntry {
                name,
                key,
                added_at: touchcursor_mcp::authledger::format_added_at(now_unix()),
                source: "manual".into(),
            });
            true
        }
    };
    if added {
        if !persist_current_auth() {
            set_status(hwnd, "台帳への保存に失敗しました（ログ参照）");
            refresh_key_list(hwnd);
            return;
        }
        SetWindowTextW(GetDlgItem(hwnd, ID_KEY_MANUAL_EDIT), wide("").as_ptr());
        SetWindowTextW(GetDlgItem(hwnd, ID_KEY_MANUAL_NAME), wide("").as_ptr());
        log_line(&format!("key registered manually: {}", auth::fingerprint(&key)));
        set_status(hwnd, "鍵を登録しました");
        refresh_key_list(hwnd);
        refresh_pair_button(hwnd);
    } else {
        set_status(hwnd, "その鍵は登録済みです");
    }
}

/// 「UIA」タブの「最後の取得：…」ラベルへ文面を出す
pub(super) unsafe fn set_uia_label(hwnd: Hwnd, text: &str) {
    SetWindowTextW(GetDlgItem(hwnd, ID_UIA_LAST_LABEL), wide(text).as_ptr());
}

/// テキストだけを持つ LVITEMW を作る。text のバッファは
/// SendMessage の間だけ呼び出し側が生かしておくこと
pub(super) fn lv_text_item(item: i32, sub_item: i32, text: *mut u16) -> LVITEMW {
    LVITEMW {
        mask: LVIF_TEXT,
        iItem: item,
        iSubItem: sub_item,
        pszText: PWSTR(text),
        ..Default::default()
    }
}

/// スナップショットで「UIA」タブの表を作り直し、ラベルも
/// 合わせる。セルの文面変換は lib (uia) の純粋関数に寄せる
pub(super) unsafe fn refill_uia_table(hwnd: Hwnd, snap: &UiaSnapshot) {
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
        SendMessageW(table, LVM_INSERTITEMW as u32, 0, &item as *const LVITEMW as isize);
        for (col, cell) in row.iter().enumerate().skip(1) {
            let mut text = wide(cell);
            let sub = lv_text_item(i as i32, col as i32, text.as_mut_ptr());
            SendMessageW(table, LVM_SETITEMTEXTW as u32, i, &sub as *const LVITEMW as isize);
        }
    }
}

/// 「UIA」タブの表示を Shared の取得状態へ追随させる (1 秒
/// タイマから呼ばれる)。通し番号が変わっていたら、失敗理由
/// があればラベルへ出し、スナップショットがあれば表へ反映
/// する。あわせて「要素を取得」ボタンの有効/無効を、表示中
/// の内容と選択行に合わせて毎回合わせ直す
pub(super) unsafe fn sync_uia_view(hwnd: Hwnd) {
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
pub(super) fn manual_uia_gate(s: &Shared) -> Result<String, String> {
    if !s.sharing.load(std::sync::atomic::Ordering::SeqCst) {
        return Err("共有中ではありません".to_string());
    }
    if !*s.uia_enabled.lock().unwrap() {
        return Err("読取が有効になっていません".to_string());
    }
    // region でも使える (要素は中心ルールで範囲内に限られる。
    // 判定は取得本体側の門番と絞り込みが担う)
    Ok(s.scope.lock().unwrap().clone())
}

/// 「UIA」タブの手動取得を開始する。target が None なら窓
/// 一覧、Some(hwnd) ならその窓の要素ツリー。取得はワー
/// カースレッドで行い (GUI を固めない)、結果は Shared 経由
/// でタイマが表へ反映する。制約は RPC と完全に同じ (共用の
/// 取得本体を通す)。持ち主自身の閲覧なので、アクション
/// ログには残さない
pub(super) unsafe fn start_manual_uia_fetch(hwnd: Hwnd, target: Option<i64>) {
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

/// 承認: クライアントの鍵を登録し、台帳に書き戻して受付を閉じる
pub(super) fn approve_pairing() {
    let s = shared();
    let key = {
        let mut g = s.pairing.lock().unwrap();
        match g.as_mut() {
            Some(p) if p.status == PairStatus::Pending && std::time::Instant::now() <= p.expires_at => {
                p.status = PairStatus::Approved;
                p.finished_at = Some(std::time::Instant::now());
                Some((p.key, p.name.clone()))
            }
            _ => None,
        }
    };
    if let Some((key, name)) = key {
        let mut keys = s.keys.lock().unwrap();
        if !keys.iter().any(|k| k.key.to_bytes() == key.to_bytes()) {
            keys.push(touchcursor_mcp::authledger::KeyEntry {
                name,
                key,
                added_at: touchcursor_mcp::authledger::format_added_at(now_unix()),
                source: "pairing".into(),
            });
        }
        drop(keys);
        persist_current_auth();
        let keys = s.keys.lock().unwrap();
        *s.pairing_armed_until.lock().unwrap() = None;
        log_line(&format!("pairing approved - key registered ({} key(s) total)", keys.len()));
    }
}

/// 拒否・期限切れなど、承認以外の終わり方を記録する。
/// 拒否したらクールダウンに入る (ダイアログ連打対策)
pub(super) fn finish_pairing(status: PairStatus) {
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

pub(super) unsafe fn show_pair_dialog(owner: Hwnd) {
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
        "クライアントがペアリングを求めています".to_string()
    } else {
        format!("{} がペアリングを求めています", name)
    };
    // SS_NOPREFIX (0x0080): クライアント申告の名前や接続元に
    // 含まれる '&' をニーモニックとして解釈させない (M-5)
    const SS_NOPREFIX: u32 = 0x0000_0080;
    child(dlg, "STATIC", &who, SS_NOPREFIX, 16, 12, 328, 20, 0);
    child(dlg, "STATIC", &meta, SS_NOPREFIX, 16, 36, 328, 20, 0);
    let code_h = child(dlg, "STATIC", &code, 0x00000001 | SS_NOPREFIX, 16, 62, 328, 56, 0); // SS_CENTER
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
pub(super) fn dialog_is_current() -> bool {
    let s = shared();
    let g = s.pairing.lock().unwrap();
    let want = DIALOG_PAIRING_ID.lock().unwrap();
    match g.as_ref() {
        Some(p) => p.id == *want && p.status == PairStatus::Pending,
        None => false,
    }
}

pub(super) unsafe extern "system" fn pair_dialog_proc(hwnd: Hwnd, msg: u32, w: usize, _l: isize) -> isize {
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

