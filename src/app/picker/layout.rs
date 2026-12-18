// ---------- ピッカー窓のクラス登録・コントロール構築・初期同期 ----------

use super::*;

/// Win32 ウィンドウクラスを共通フィールド付きで登録する。
pub(super) unsafe fn register_window_class(
    name: &str,
    wnd_proc: usize,
    icon: isize,
    cursor: isize,
    background: isize,
) {
    let class_name = wide(name);
    let cls = WndClassW {
        style: 0,
        wnd_proc,
        cls_extra: 0,
        wnd_extra: 0,
        instance: GetModuleHandleW(std::ptr::null()),
        icon,
        cursor,
        background,
        menu_name: std::ptr::null(),
        class_name: class_name.as_ptr(),
    };
    RegisterClassW(&cls);
}

/// 主窓・ダイアログ・オーバーレイ各ウィンドウクラスを登録する。
pub(super) unsafe fn register_window_classes() {
    let icon = trayicon::window_icon(32);
    let arrow = LoadCursorW(0, 32512 as *const u16); // IDC_ARROW
    let cross = LoadCursorW(0, 32515 as *const u16); // IDC_CROSS
    let hand = LoadCursorW(0, 32649 as *const u16); // IDC_HAND

    // クラスブラシは持たない (地は WM_ERASEBKGND でテーマ色を塗る)
    register_window_class("TouchCursorMCPicker", wnd_proc as *const () as usize, icon, arrow, 0);
    register_window_class("TouchCursorMCPairDlg", pair_dialog_proc as *const () as usize, icon, arrow, 16);
    // 地は WM_ERASEBKGND でテーマ色を塗る
    register_window_class("TouchCursorMCPColorDlg", color_dialog_proc as *const () as usize, icon, arrow, 0);
    register_window_class("TouchCursorMCPShellDlg", shell_dialog_proc as *const () as usize, icon, arrow, 0);
    register_window_class("TouchCursorMCPAskDlg", ask_dialog_proc as *const () as usize, icon, arrow, 0);
    register_window_class("TouchCursorMCPRegion", region_proc as *const () as usize, 0, cross, 0);
    // 吹き出し本体はクリックを受ける (× / ドラッグ) ので矢印カーソルを明示する (0 だと前窓のまま固まる)
    register_window_class("TouchCursorMCPCallout", callout_proc as *const () as usize, 0, arrow, 0);
    register_window_class("TouchCursorMCPCalloutFrame", callout_frame_proc as *const () as usize, 0, 0, 0);
    // ピン留め (逆コールアウト) のバッジと強調枠。
    // バッジはクリックを受ける (クリックで消える) のでカーソルを明示する (0 だと前窓のまま固まる)
    register_window_class("TouchCursorMCPPin", pin_proc as *const () as usize, 0, hand, 0);
    register_window_class("TouchCursorMCPPinFrame", pin_frame_proc as *const () as usize, 0, 0, 0);
}

/// ピッカー主窓を作成し、MAIN_HWND と Shared.settings_hwnd (F15) へ登録する。
pub(super) unsafe fn create_main_window(shared: &Arc<Shared>) -> Hwnd {
    // 窓サイズは「欲しいクライアント領域」から逆算する。
    // タイトルバーや枠の分を直書きで足すと、環境によっては
    // 高さが足りず最下段のコントロールが切れるため。
    // クライアントは 400x514 (タブは上部の帯のみ + タブ外の
    // 状態行 20 と上下の余白)
    let mut want = win32::Rect { left: 0, top: 0, right: px(400), bottom: px(514) };
    AdjustWindowRectEx(&mut want, 0x00CA0000, 0, 0);
    let (win_w, win_h) = (want.right - want.left, want.bottom - want.top);
    // 位置は従来どおり (120, 120)。ただし窓がワークエリアの
    // 右端・下端を超える場合は内側へ寄せる
    let (mut pos_x, mut pos_y) = (120, 120);
    let win_rect = win32::Rect { left: pos_x, top: pos_y, right: pos_x + win_w, bottom: pos_y + win_h };
    if let Some(work) = win32::work_area_for_rect(&win_rect) {
        if pos_x + win_w > work.right {
            pos_x = (work.right - win_w).max(work.left);
        }
        if pos_y + win_h > work.bottom {
            pos_y = (work.bottom - win_h).max(work.top);
        }
    }
    let hwnd = CreateWindowExW(
        0,
        wide("TouchCursorMCPicker").as_ptr(),
        wide("TouchCursorMCP - 共有の設定").as_ptr(),
        // WS_MINIMIZEBOX を足して最小化できるようにする
        // (設定窓が作業の邪魔にならないよう退かせるため)。
        // 最小化/復元は DefWindowProcW の既定動作に任せる
        0x00CA0000, // WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX
        pos_x,
        pos_y,
        win_w,
        win_h,
        0,
        0,
        GetModuleHandleW(std::ptr::null()),
        std::ptr::null_mut(),
    );
    if hwnd == 0 {
        // 起動の致命的失敗は、コンソールの有無にかかわらず
        // 持ち主に届くようエラーボックスで知らせる
        win32::error_box(0, "[TouchCursorMCP] failed to create picker window", "TouchCursorMCP");
        return 0;
    }
    *MAIN_HWND.lock().unwrap() = hwnd;
    // 自窓ガードの許可対象照合用に Shared へも登録する (F15)
    *shared.settings_hwnd.lock().unwrap() = hwnd as i64;
    hwnd
}

/// 共有範囲を示す赤枠オーバーレイと未共有時のプレビュー枠オーバーレイを作成する。
pub(super) unsafe fn create_overlay_windows() {
    // 共有範囲を示す赤枠オーバーレイ。クリック透過＋最前面で、
    // 中身はリージョンで枠だけに抜く。自プロセスの窓なので
    // 窓列挙 (自窓除外) には混ざらない。位置と表示は
    // update_frame が 250ms タイマで追随させる
    register_window_class(
        "TouchCursorMCPFrame",
        frame_proc as *const () as usize,
        0,
        0,
        CreateSolidBrush(0x000000FF), // 赤 (COLORREF は BGR)
    );
    let fh = CreateWindowExW(
        0x00000008 | 0x00000020 | 0x08000000 | 0x00000080, // WS_EX_TOPMOST | TRANSPARENT | NOACTIVATE | TOOLWINDOW
        wide("TouchCursorMCPFrame").as_ptr(),
        wide("").as_ptr(),
        0x80000000, // WS_POPUP
        0,
        0,
        100,
        100,
        0,
        0,
        GetModuleHandleW(std::ptr::null()),
        std::ptr::null_mut(),
    );
    *FRAME_HWND.lock().unwrap() = fh;

    // 未共有時のプレビュー枠オーバーレイ。実線の赤枠と違い、
    // ドット線 (preview_proc が描く) で「まだ共有していない
    // 候補」だと分かるようにする。透過はカラーキーでは
    // なく、窓自体をドットの形にリージョンで切り抜いて
    // 行う (update_preview が SetWindowRgn で設定する)。
    // カラーキー時代はキー色のマゼンタが枠色のプリセット
    // と衝突し、マゼンタを選ぶと枠が消えた (v0.5.1 で
    // 方式変更)。窓が存在するのはドットの部分だけなので
    // 背景ブラシも要らない (リージョン内は WM_PAINT の
    // 塗りで全面が覆われる)。
    // クリック透過＋最前面、自プロセスの窓なので窓列挙には
    // 混ざらない。表示位置は update_preview が 250ms タイマで
    // 候補に追随させる
    register_window_class(
        "TouchCursorMCPPreview",
        preview_proc as *const () as usize,
        0,
        0,
        0, // 背景ブラシなし (リージョンで切り抜くため)
    );
    let ph = CreateWindowExW(
        0x00000008 | 0x00000020 | 0x08000000 | 0x00000080, // TOPMOST | TRANSPARENT | NOACTIVATE | TOOLWINDOW
        wide("TouchCursorMCPPreview").as_ptr(),
        wide("").as_ptr(),
        0x80000000, // WS_POPUP
        0,
        0,
        100,
        100,
        0,
        0,
        GetModuleHandleW(std::ptr::null()),
        std::ptr::null_mut(),
    );
    *PREVIEW_HWND.lock().unwrap() = ph;
}

/// 上部のタブ帯を構築する。
pub(super) unsafe fn build_tab_strip(hwnd: Hwnd) {
    // 上部のタブで「共有」「認証」「UIA」「ログ」
    // 「設定」を切り替える (鍵まわりを同じ窓に積んだら縦に
    // 収まらなくなったため)。
    // コントロールは全部この窓の子で、タブ切替時は apply_tab が
    // グループごとに表示/非表示する。
    // タブはツマミの帯だけ (ページ全面にするとダーク時も
    // 明るい灰色の面が残るため)。ページの枠線は親の
    // WM_ERASEBKGND でテーマ色の 1px 線として描く
    let _ = InitCommonControlsEx(&INITCOMMONCONTROLSEX {
        dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
        dwICC: ICC_LISTVIEW_CLASSES | ICC_TAB_CLASSES | ICC_UPDOWN_CLASS,
    });
    let tab = child(hwnd, "SysTabControl32", "", 0, 8, 8, 384, 34, ID_TAB);
    for (i, label) in ["操作", "共有", "認証", "公開", "UIA", "ログ", "設定"].iter().enumerate() {
        let mut text = wide(label);
        let item = TcItemW {
            mask: 0x00000001, // TCIF_TEXT
            state: 0,
            state_mask: 0,
            text: text.as_mut_ptr(),
            text_max: 0,
            image: 0,
            lparam: 0,
        };
        SendMessageW(tab, TCM_INSERTITEMW as u32, i, &item as *const TcItemW as isize);
    }
}

/// 「共有」タブのコントロール群を構築する。
pub(super) unsafe fn build_share_tab(hwnd: Hwnd, shared: &Arc<Shared>) {
    // 開始/終了は一番上 (操作の中心)。ボタンは右端 (x=384)
    // 揃え、ラベルは左
    child(hwnd, "BUTTON", "共有を開始", 0, 112, 44, 130, 30, ID_START);
    child(hwnd, "BUTTON", "共有を止める", 0, 254, 44, 130, 30, ID_STOP);
    child(hwnd, "STATIC", "共有する範囲", 0, 16, 84, 200, 20, ID_SCOPE_LABEL);
    child(hwnd, "BUTTON", "画面全体", 0x00000009 | 0x00020000, 16, 108, 76, 22, ID_RADIO_SCREEN);
    child(hwnd, "BUTTON", "窓のみ", 0x00000009, 96, 108, 104, 22, ID_RADIO_WINDOW);
    child(hwnd, "BUTTON", "範囲選択", 0x00000009, 204, 108, 96, 22, ID_RADIO_REGION);
    child(hwnd, "BUTTON", "モニタ", 0x00000009, 304, 108, 80, 22, ID_RADIO_MONITOR);
    // 一覧は高さ 100 (約5行)。空いた分に吹き出し設定を置く
    let lb_style = 0x0001 | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS | 0x00800000 | 0x00200000;
    let win_list = child(hwnd, "LISTBOX", "", lb_style, 16, 134, 368, 100, ID_LIST);
    SendMessageW(win_list, LB_SETITEMHEIGHT, 0, px(20) as isize);
    // モニタリストは窓リストと同じ場所に重ね、モードで出し分ける
    let mon_list = child(hwnd, "LISTBOX", "", lb_style, 16, 134, 368, 100, ID_MONITOR_LIST);
    SendMessageW(mon_list, LB_SETITEMHEIGHT, 0, px(20) as isize);
    child(hwnd, "STATIC", "範囲: 未選択", 0, 16, 242, 140, 20, ID_REGION_LABEL);
    child(hwnd, "BUTTON", "範囲選択", 0, 164, 238, 104, 28, ID_REGION_SELECT);
    child(hwnd, "BUTTON", "ピンを追加", 0, 276, 238, 108, 28, ID_PIN_ADD_SHARE);
    // 前回範囲での自動開始 (既定オフ)。オフの間は起動して
    // も共有は自動で始まらず、従来どおり開始ボタンから。
    // 枠設定と同じく共有中でも切り替えられ、変更はその場
    // で ini に保存される (効くのは次回起動時)
    child(hwnd, "BUTTON", "起動時に前回の範囲で共有する", 0x00000003, 16, 274, 250, 22, ID_AUTO_START); // BS_AUTOCHECKBOX
    // クリップボードの読み書き許可 (F4)。中身に秘密情報が
    // 入り得るため既定オフで、読み / 書き別トグル。変更は
    // その場で ini に保存され門番へ即反映される
    child(hwnd, "BUTTON", "クリップボードの読み取りを許可する", 0x00000003, 16, 302, 368, 22, ID_CLIP_READ); // BS_AUTOCHECKBOX
    child(hwnd, "BUTTON", "クリップボードへの書き込みを許可する", 0x00000003, 16, 326, 368, 22, ID_CLIP_WRITE); // BS_AUTOCHECKBOX
    // 吹き出しのキャプチャ含める/色の設定 (色はプレビュー
    // 付きの別ウィンドウで変える。A10)
    child(hwnd, "BUTTON", "吹き出しをキャプチャに含める", 0x00000003, 16, 356, 236, 22, ID_CALLOUT_CAPTURE); // BS_AUTOCHECKBOX
    child(hwnd, "BUTTON", "色の設定", 0, 264, 352, 120, 28, ID_COLOR_SETTINGS);
    child(hwnd, "BUTTON", "問いかけ入力欄をキャプチャに含める", 0x00000003, 16, 384, 368, 22, ID_ASK_CAPTURE); // BS_AUTOCHECKBOX
    // --- 枠 (プレビュー/共有中) の色と太さ。両枠で共通の
    // 設定で、変更はプレビューへ即反映され ini にも残る。
    // 共有中でも変えられるよう、set_sharing_ui の無効化
    // 対象には入れない
    child(hwnd, "STATIC", "枠の色", 0, 16, 420, 44, 20, ID_FRAME_LABEL);
    for i in 0..FRAME_PRESETS.len() {
        // BS_OWNERDRAW: 中身は draw_swatch が描く
        child(hwnd, "BUTTON", "", 0x0000000B, 62 + i as i32 * 24, 416, 20, 20, ID_SWATCH_BASE + i as i32);
    }
    child(hwnd, "BUTTON", "カスタム", 0, 232, 414, 62, 24, ID_FRAME_CUSTOM);
    child(hwnd, "STATIC", "太さ", 0, 300, 420, 26, 20, ID_WIDTH_LABEL);
    let width_edit = child(hwnd, "EDIT", "", 0x00002000 | 0x00800000, 328, 416, 40, 22, ID_WIDTH_EDIT); // ES_NUMBER | WS_BORDER
    let spin = child(
        hwnd,
        "msctls_updown32",
        "",
        0x0002 | 0x0004 | 0x0020 | 0x0080, // UDS_SETBUDDYINT | ALIGNRIGHT | ARROWKEYS | NOTHOUSANDS
        328,
        416,
        16,
        22,
        ID_WIDTH_SPIN,
    );
    let cur_width = *shared.frame_width.lock().unwrap();
    SendMessageW(spin, UDM_SETBUDDY, width_edit as usize, 0);
    SendMessageW(spin, UDM_SETRANGE32, frame::MIN_FRAME_WIDTH as usize, frame::MAX_FRAME_WIDTH as isize);
    SendMessageW(spin, UDM_SETPOS32, 0, cur_width as isize);
    SetWindowTextW(width_edit, wide(&cur_width.to_string()).as_ptr());
}

/// 「認証」タブのコントロール群を構築する。
pub(super) unsafe fn build_auth_tab(hwnd: Hwnd) {
    // 1行目は現在状態の枠 (F15)。枠内1行目が「現在: 〜」、
    // 「設定画面のエージェント操作を許す」がオンの間は
    // 2行目に注意書きが出て、資格情報ボタンは無効化される
    child(hwnd, "BUTTON", "", 0x00000007, 16, 44, 368, 56, ID_AUTH_STATE_BOX); // BS_GROUPBOX
    child(hwnd, "STATIC", "", 0, 28, 58, 344, 20, ID_AUTH_STATE);
    child(hwnd, "STATIC", SETTINGS_OP_NOTICE, 0, 28, 78, 344, 20, ID_AUTH_NOTICE);
    child(hwnd, "STATIC", "待ち受け:", 0, 16, 112, 200, 20, ID_AUTH_ADDR);
    // IP は編集可能なプルダウン (CBS_DROPDOWN)。候補は
    // 0.0.0.0 / 127.0.0.1 / この PC の実 IP。高さは
    // ドロップダウンを開いたときの分
    let bind_combo = child(hwnd, "COMBOBOX", "", 0x00000002 | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS | 0x00000040 | 0x00200000, 216, 110, 110, 132, ID_AUTH_BIND_EDIT);
    SendMessageW(bind_combo, CB_SETITEMHEIGHT, 0, px(20) as isize);
    child(hwnd, "EDIT", "", 0x00002000 | 0x00800000, 332, 110, 52, 22, ID_AUTH_PORT_EDIT);
    child(hwnd, "BUTTON", "ペアリングを受け付ける", 0, 60, 140, 200, 28, ID_PAIR);
    child(hwnd, "BUTTON", "再起動して反映", 0, 268, 140, 116, 28, ID_AUTH_RESTART);
    // 登録鍵の管理 (失効): 一覧はフィンガープリント表示で、
    // 選んだ鍵をその場で削除できる
    child(hwnd, "STATIC", "登録済み鍵", 0, 16, 184, 200, 20, ID_KEY_LABEL);
    let key_list = child(hwnd, "LISTBOX", "", 0x0001 | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS | 0x00800000 | 0x00200000, 16, 208, 260, 86, ID_KEY_LIST);
    SendMessageW(key_list, LB_SETITEMHEIGHT, 0, px(20) as isize);
    child(hwnd, "BUTTON", "選択した鍵を\n削除", 0x00002000, 284, 208, 100, 41, ID_KEY_DELETE); // BS_MULTILINE
    // 手動登録 (C6): tailnet 外クライアント向け。OpenSSH 行
    // でも生 base64 でも可、名前は任意 (コメントが初期値)
    child(hwnd, "STATIC", "公開鍵を手動で登録（ssh-ed25519 … または base64）", 0, 16, 304, 368, 20, ID_KEY_MANUAL_LABEL);
    child(hwnd, "EDIT", "", 0x00000080 | 0x00800000, 16, 324, 368, 22, ID_KEY_MANUAL_EDIT); // ES_AUTOHSCROLL | WS_BORDER
    let name_edit = child(hwnd, "EDIT", "", 0x00000080 | 0x00800000, 16, 350, 240, 22, ID_KEY_MANUAL_NAME);
    // EM_SETCUEBANNER: 名前欄だと分かる薄文字
    SendMessageW(name_edit, 0x1501, 1, wide("名前（省略可）").as_ptr() as isize);
    child(hwnd, "BUTTON", "公開鍵を登録", 0, 264, 349, 120, 24, ID_KEY_MANUAL_ADD);
}

/// 「公開」タブのコントロール群を構築する。
pub(super) unsafe fn build_public_tab(hwnd: Hwnd) {
    // 公開ポート（標準MCPクライアント用）の節。有効化と
    // ポートと名前付きトークンの管理だけを置き、外への転送
    // 自体の設定は Tailscale 側の仕事として切り分ける。
    // 有効化・ポートの変更は ini に保存され、待ち受けへの
    // 反映は再起動後 (bind / port と同じ扱い)。名前付き
    // トークンの発行/削除だけは即反映。
    // 1行目は認証タブと同じ現在状態の枠 (F15)
    child(hwnd, "BUTTON", "", 0x00000007, 16, 44, 368, 56, ID_PUB_STATE_BOX); // BS_GROUPBOX
    child(hwnd, "STATIC", "", 0, 28, 58, 344, 20, ID_PUB_STATE);
    child(hwnd, "STATIC", SETTINGS_OP_NOTICE, 0, 28, 78, 344, 20, ID_PUB_NOTICE);
    child(hwnd, "STATIC", "公開ポート（標準MCPクライアント用）", 0, 16, 112, 300, 20, ID_PUB_HEADING);
    child(hwnd, "BUTTON", "公開ポートを有効にする", 0x00000003, 32, 138, 300, 22, ID_PUB_ENABLE); // BS_AUTOCHECKBOX
    child(hwnd, "STATIC", "ポート:", 0, 32, 168, 50, 20, ID_PUB_PORT_LABEL);
    child(hwnd, "EDIT", "", 0x00002000 | 0x00800000, 88, 166, 64, 22, ID_PUB_PORT_EDIT); // ES_NUMBER | WS_BORDER
    child(hwnd, "BUTTON", "再起動して反映", 0, 254, 166, 130, 28, ID_PUB_RESTART);
    child(hwnd, "STATIC", "名前付きトークン", 0, 16, 206, 200, 20, ID_NAMED_LABEL);
    let named_list = child(hwnd, "LISTBOX", "", 0x0001 | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS | 0x00800000 | 0x00200000, 16, 228, 260, 158, ID_NAMED_LIST);
    SendMessageW(named_list, LB_SETITEMHEIGHT, 0, px(20) as isize);
    child(hwnd, "BUTTON", "選択を削除", 0, 284, 228, 100, 28, ID_NAMED_DELETE);
    let named_name_edit = child(hwnd, "EDIT", "", 0x00000080 | 0x00800000, 16, 404, 240, 22, ID_NAMED_NAME);
    // EM_SETCUEBANNER: 認証タブの名前欄と同じ薄文字 (こちらは必須)
    SendMessageW(named_name_edit, 0x1501, 1, wide("名前（必須）").as_ptr() as isize);
    child(hwnd, "BUTTON", "発行", 0, 264, 403, 68, 24, ID_NAMED_ADD);
    // 名前付きトークンの平文も幅 0 の欄に一度だけ出す
    child(hwnd, "EDIT", "", 0x00000800 | 0x00800000, 16, 430, 0, 22, ID_NAMED_TOKEN_EDIT);
    let named_copy = child(hwnd, "BUTTON", "\u{e8c8}", 0, 340, 403, 44, 24, ID_NAMED_TOKEN_COPY);
    apply_icon_font(named_copy, 16);
    EnableWindow(named_copy, 0);
    // コマンド実行の全体スイッチ (#42) と別窓入口を公開タブ下段に置く
    child(hwnd, "BUTTON", "コマンド実行を許可する", 0x00000003, 16, 442, 210, 22, ID_PUB_SHELL_ENABLED); // BS_AUTOCHECKBOX
    child(hwnd, "BUTTON", "コマンド設定...", 0, 234, 439, 150, 28, ID_PUB_SHELL_SETTINGS);
}

/// 「UIA」タブのコントロール群を構築する。
pub(super) unsafe fn build_uia_tab(hwnd: Hwnd) {
    // UIA の見出し。要素ツリーは画面に見えていない要素も
    // 対象になることを、見出しの注記で伝える。下の 2 つの
    // チェックが読み取り / 操作の門番で、どちらも自動開始
    // と同じく共有中でも切り替えられ、変更はその場で ini
    // に保存されて門番へ即反映される (v0.10.2 までは
    // 「共有」タブにあった)
    child(hwnd, "STATIC", "UI Automation の使用（見えていない要素も対象になります）", 0, 16, 44, 368, 34, ID_UIA_HEADING);
    // UIA の読み取り (ui_list / ui_detail) の有効化 (既定オフ)
    child(hwnd, "BUTTON", "読取を有効にする", 0x00000003, 32, 82, 352, 22, ID_UIA_ENABLE); // BS_AUTOCHECKBOX
    // UIA の操作 (ui_invoke) の有効化 (既定オフ)。ピクセル
    // 経路を通らず要素を直接叩く操作の許可で、読み取りの
    // 下位: 読み取りがオフの間はこのチェック自体が無効
    // (グレー) になり、チェックも外れた状態になる
    child(hwnd, "STATIC", "┗", 0, 32, 106, 16, 22, 283);
    child(hwnd, "BUTTON", "操作を有効にする", 0x00000003, 48, 106, 336, 22, ID_UIA_INVOKE); // BS_AUTOCHECKBOX
    // 最小化中の窓の前面化を許可するか (既定オフ)。
    // 最小化中の窓は範囲 / モニタ scope でも ui_list には
    // 常に出る (存在の表示は許可の対象外) ので、この
    // チェックが門番するのは ui_invoke の restore
    // (前面への復元) だけ。restore は ui_invoke の
    // アクションなので、実行には読み取り・操作・この
    // チェックの 3 つすべてが入っていることが必要
    // (並びは読み取りの下位に並列だが、条件は 3 つ)。
    // 操作と同じく読み取りの下位で、読み取りがオフの間は
    // 無効化され、チェックも外れる
    child(hwnd, "STATIC", "┗", 0, 32, 130, 16, 22, 284);
    child(hwnd, "BUTTON", "最小化中の窓の前面化を許可する", 0x00000003, 48, 130, 336, 22, ID_UIA_MINIMIZED); // BS_AUTOCHECKBOX
    // 最後の取得の表示。RPC (ui_list / ui_detail) と、この
    // タブの手動取得の両方がここへ出す (Shared の
    // uia_view 経由で、タイマが反映する)
    child(hwnd, "STATIC", "最後の取得: まだありません", 0, 16, 164, 368, 20, ID_UIA_LAST_LABEL);
    child(hwnd, "BUTTON", "窓一覧を取得", 0, 16, 190, 150, 28, ID_UIA_FETCH_LIST);
    child(hwnd, "BUTTON", "選択した窓の要素を取得", 0, 174, 190, 210, 28, ID_UIA_FETCH_DETAIL);
    // 取得内容の表 (レポート形式の ListView)。列は
    // 名前 / 種別 / 矩形 / 補足
    let uia_table = child(
        hwnd,
        "SysListView32",
        "",
        0x00000001 | 0x00000004 | 0x00000008 | 0x00800000 | 0x00200000 | 0x00100000, // LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS | WS_BORDER | WS_VSCROLL | WS_HSCROLL
        16,
        226,
        368,
        248,
        ID_UIA_TABLE,
    );
    for (i, (title, width)) in [("名前", 150), ("種別", 60), ("矩形", 105), ("補足", 120)].iter().enumerate() {
        let mut text = wide(title);
        let col = LVCOLUMNW {
            mask: LVCF_WIDTH | LVCF_TEXT | LVCF_SUBITEM,
            cx: px(*width),
            pszText: PWSTR(text.as_mut_ptr()),
            iSubItem: i as i32,
            iOrder: i as i32,
            ..Default::default()
        };
        SendMessageW(uia_table, LVM_INSERTCOLUMNW as u32, i, &col as *const LVCOLUMNW as isize);
    }
}

/// 「ログ」タブのコントロール群を構築し、ログ出力先登録と起動バナー出力を行う。
pub(super) unsafe fn build_log_tab(hwnd: Hwnd, shared: &Arc<Shared>) {
    // コンソール窓の表示切り替え (既定オン)。v0.9.1 までは
    // 「共有」タブにあったが、ログの表示まわりはこのタブに
    // 集約する。意味は従来どおり: オフにしても窓を隠す
    // だけで、コンソールは切り離さずログは裏で流れ続け、
    // オンに戻すと履歴ごと再表示される。変更はその場で
    // ini に保存され、起動時は main が読み込んで最初から
    // 適用する
    child(hwnd, "BUTTON", "コンソールを表示する", 0x00000003, 16, 44, 250, 22, ID_CONSOLE); // BS_AUTOCHECKBOX
    // アクションログの表示 (読み取り専用)。log_line が
    // コンソールとこのコントロールの両方へ同じ行を出す
    // (tee)。作成した時点で行き先として登録し、以降の行
    // がここにも流れる (作成前の行はコンソールだけ)
    let log_edit = child(
        hwnd,
        "EDIT",
        "",
        0x0004 | 0x0040 | 0x0800 | 0x00800000 | 0x00200000, // ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY | WS_BORDER | WS_VSCROLL
        16,
        74,
        368,
        400,
        ID_LOG_EDIT,
    );
    // EDIT の既定上限 (約 32,767 文字) のままだと、ログが
    // 溜まった時点で追記が無音で止まり、128KB の切り落とし
    // ポリシーも発動しない (v0.11.4 までの実挙動)。上限を
    // 十分大きく広げてから行き先として登録する (v0.11.5)
    win32::set_edit_text_limit(log_edit, 1_000_000);
    register_log_edit(log_edit);
    // ログキューの通知先は主窓 (H-4)。以降の log_line は
    // キューへ積んで WM_APP_LOG で知らせるだけになり、
    // 編集コントロールへの追記は wnd_proc が行う
    register_log_wake(hwnd);
    // 起動バナー (版数と鍵の数) は、窓ができる前に出すと
    // ログタブへ届かないので、登録が済んだこの時点で
    // log_line 経由で出す (コンソールにも同じ行が行く)。
    // main 側にあった println はこちらへ移した
    let key_count = shared.keys.lock().unwrap().len();
    log_line(&format!(
        "[TouchCursorMCP] v{} ({} authorized key(s))",
        env!("CARGO_PKG_VERSION"),
        key_count
    ));
    if key_count == 0 {
        log_line("[TouchCursorMCP] no authorized keys yet - pairing is open: connect a client and approve it in this window.");
    }
    if shared.standalone {
        log_line("[TouchCursorMCP] standalone mode: not started by TouchCursor, resident in the tray.");
    }
}

/// 「操作」タブ (操作盤) のコントロール群を構築する。
pub(super) unsafe fn build_operation_tab(hwnd: Hwnd) {
    // タブ毎の節に分け、各行に実行ボタン・トレイ表示
    // チェック・ホットキー (共有節と設定を開く行) を並べる。
    // トレイメニューはタブ別サブメニューでこの写し。
    // 設定を開く／終了は
    // トレイから消せると戻る導線が無くなるので固定オン
    // トレイ表示チェックは行名の前 (ツリー記号の直後) に置く:
    // 「┣ ☑ 共有を開始」。列は 記号 x=16 / チェック x=33 /
    // 行名 x=51 (幅148、最長行が切れない幅) / 実行 x=202 /
    // ホットキー x=239 (幅95、3 キー組み合わせでも切れない) /
    // 変更 x=338。列見出しは出さず、左端にチェックの凡例だけ出す
    child(hwnd, "STATIC", "☑ はトレイに表示", 0, 16, 44, 170, 15, ID_HK_LEGEND_TRAY);
    // 行定義は tray.rs の OP_SECTIONS / OP_FIXED_ROWS
    // が単一ソース (トレイメニューも同じ定義から作る)
    // 凡例 (y=44、高さ15) と最初の節見出しが被らないよう
    // 間隔を空ける (最下行の下端は 452 で状態行 y=486
    // まで十分空く)
    let mut y = 62;
    for (sec_id, sec_name, rows) in OP_SECTIONS {
        child(hwnd, "STATIC", sec_name, 0, 16, y, 368, 18, *sec_id);
        y += 18;
        for (i, row) in rows.iter().enumerate() {
            // 節の下の行はツリー記号でぶら下げる (操作盤の
            // 表示だけ。トレイメニューの文言には付けない)
            let mark = if i + 1 == rows.len() { "┗" } else { "┣" };
            child(hwnd, "STATIC", mark, 0, 16, y + 2, 15, 17, row.mark_id);
            let tray_check = child(hwnd, "BUTTON", "", 0x00000003, 33, y, 16, 20, row.tray_id); // BS_AUTOCHECKBOX
            if tray_show_value(row.tray_key) {
                SendMessageW(tray_check, BM_SETCHECK as u32, 1, 0);
            }
            child(hwnd, "STATIC", row.name, 0, 51, y + 2, 148, 17, row.row_id);
            child(hwnd, "BUTTON", &op_exec_text(row.exec_id), 0, 202, y, 34, 20, row.exec_id);
            if row.hotkey_id != 0 {
                let def = HOTKEY_DEFS.iter().find(|d| d.0 == row.hotkey_id).unwrap();
                child(hwnd, "STATIC", &touchcursor_mcp::hotkey::display_hotkey(&hotkey_spec(row.hotkey_id)), 0, 239, y + 2, 95, 17, def.3);
                child(hwnd, "BUTTON", "変更", 0, 338, y, 46, 20, def.4);
            }
            y += 24;
        }
    }
    // 固定行 (ツリー記号なしでチェック＋行名を節の行に
    // 揃える。トレイ表示は切り替え不可、実行は押せる)
    for row in OP_FIXED_ROWS {
        let c = child(hwnd, "BUTTON", "", 0x00000003, 33, y, 16, 20, row.tray_id);
        SendMessageW(c, BM_SETCHECK as u32, 1, 0);
        EnableWindow(c, 0);
        child(hwnd, "STATIC", row.name, 0, 51, y + 2, 148, 17, row.row_id);
        child(hwnd, "BUTTON", &op_exec_text(row.exec_id), 0, 202, y, 34, 20, row.exec_id);
        if row.hotkey_id != 0 {
            let def = HOTKEY_DEFS.iter().find(|d| d.0 == row.hotkey_id).unwrap();
            child(hwnd, "STATIC", &touchcursor_mcp::hotkey::display_hotkey(&hotkey_spec(row.hotkey_id)), 0, 239, y + 2, 95, 17, def.3);
            child(hwnd, "BUTTON", "変更", 0, 338, y, 46, 20, def.4);
        }
        y += 24;
    }
}

/// 「設定」タブのコントロール群を構築する。
pub(super) unsafe fn build_settings_tab(hwnd: Hwnd, shared: &Arc<Shared>) {
    // 単独常駐まわりの設定の集約先。バージョンと現在の
    // モードの表示、更新確認、自動起動の切り替えを置く。
    // 自動起動の状態はレジストリ (HKCU Run) が実態なので、
    // チェックの初期値はそこから読む (ini には書かない)
    let mode_label = if shared.standalone {
        "Standalone"
    } else {
        "Companion"
    };
    child(
        hwnd,
        "STATIC",
        &format!("バージョン: v{}　{}", env!("CARGO_PKG_VERSION"), mode_label),
        0,
        16,
        44,
        368,
        20,
        ID_SET_VERSION,
    );
    child(hwnd, "BUTTON", "更新で RC 版も対象にする", 0x00000003, 16, 68, 368, 22, ID_UPDATE_RC); // BS_AUTOCHECKBOX
    // 状況テキスト (左) とボタン (右) を同じ行に置く
    // (TC の設定画面の行の並びに合わせる)
    child(hwnd, "STATIC", "", 0, 16, 98, 196, 42, ID_SET_UPDATE_STATUS);
    child(hwnd, "BUTTON", "更新を確認", 0, 220, 100, 164, 28, ID_SET_UPDATE);
    child(hwnd, "BUTTON", "Windows の起動時に自動で立ち上げる", 0x00000003, 16, 152, 368, 22, ID_SET_AUTOSTART); // BS_AUTOCHECKBOX
    child(hwnd, "BUTTON", "ユーザー権限で起動する", 0x00000009 | 0x00020000, 36, 178, 348, 22, ID_SET_AUTOSTART_USER); // BS_AUTORADIOBUTTON | WS_GROUP
    child(hwnd, "BUTTON", "管理者権限で起動する", 0x00000009, 36, 202, 348, 22, ID_SET_AUTOSTART_ADMIN); // BS_AUTORADIOBUTTON
    child(hwnd, "STATIC", "※管理者はタスクスケジューラ登録（登録・解除時に UAC）。\r\n　管理者起動時はローカルコマンド実行も管理者権限になります。", 0, 36, 226, 348, 40, ID_SET_AUTOSTART_NOTE);
    // ×でトレイ常駐 (単独モードのみ効く。お供モードでは
    // トレイが無いので現行どおり終了)
    child(hwnd, "BUTTON", "×で閉じたらトレイに常駐する", 0x00000003, 16, 274, 330, 22, ID_CLOSE_TO_TRAY); // BS_AUTOCHECKBOX
    // 設定画面のエージェント操作を許す (F15、既定オフ)。
    // オン中は自窓ガードを設定窓等に対して解除するが、
    // 承認ダイアログは常時拒否、資格情報ボタンは無効化
    child(hwnd, "BUTTON", "設定画面のエージェント操作を許す", 0x00000003, 16, 300, 368, 22, ID_ALLOW_SETTINGS_OP); // BS_AUTOCHECKBOX
    sync_autostart_ui(hwnd, *shared.autostart.lock().unwrap());
}

/// タブ外の状態行とホットキー入力待ち案内バナーを構築する。
pub(super) unsafe fn build_status_and_banner(hwnd: Hwnd) {
    // 共有の状態も鍵操作のフィードバックもここ1か所に出す。
    // どちらのタブを見ていても常に読めるよう、apply_tab の
    // 表示/非表示の対象にはしない
    child(hwnd, "STATIC", "待機中", 0, 16, 486, 368, 20, ID_STATUS);
    // ホットキー入力待ちの案内バナー。タブ非依存なので
    // apply_tab の対象に入れず、入力待ちの開始/終了で
    // 出し分ける (tray.rs の set_hotkey_banner)。最後に
    // 作って Z 順の最前面に置き、初期状態は非表示
    let banner = child(
        hwnd,
        "STATIC",
        "\n設定したいキーを押してください\n　Esc: キャンセル\n　Backspace: 無効化",
        0x00000001 | 0x00000080 | 0x00800000, // SS_CENTER | SS_NOPREFIX | WS_BORDER
        8,
        44,
        384,
        76,
        ID_HOTKEY_BANNER,
    );
    ShowWindow(banner, 0);
}

/// 全コントロールの初期チェック・テキスト・有効状態・初期タブ・テーマを適用する。
pub(super) unsafe fn init_picker_controls(hwnd: Hwnd, shared: &Arc<Shared>) {
    // 初期選択は画面全体。ただし前回範囲の記憶があれば、
    // preselect_last_scope がそちらへ合わせ直す。
    // 両リストとも、対応するモードを選ぶまで隠しておく
    let r_screen = GetDlgItem(hwnd, ID_RADIO_SCREEN);
    let list = GetDlgItem(hwnd, ID_LIST);
    let mlist = GetDlgItem(hwnd, ID_MONITOR_LIST);
    let region_btn = GetDlgItem(hwnd, ID_REGION_SELECT);
    let pin_add_share = GetDlgItem(hwnd, ID_PIN_ADD_SHARE);
    let stop = GetDlgItem(hwnd, ID_STOP);
    SendMessageW(r_screen, BM_SETCHECK as u32, 1, 0);
    ShowWindow(list, 0);
    ShowWindow(mlist, 0);
    EnableWindow(list, 0);
    EnableWindow(mlist, 0);
    EnableWindow(region_btn, 0);
    EnableWindow(pin_add_share, 0);
    EnableWindow(stop, 0);
    // 「要素を取得」は、表に窓一覧が出て行が選ばれるまで
    // 無効 (以降は sync_uia_view がタイマで合わせ直す)
    EnableWindow(GetDlgItem(hwnd, ID_UIA_FETCH_DETAIL), 0);
    if *shared.auto_start_scope.lock().unwrap() {
        SendMessageW(GetDlgItem(hwnd, ID_AUTO_START), BM_SETCHECK as u32, 1, 0);
    }
    if *shared.uia_enabled.lock().unwrap() {
        SendMessageW(GetDlgItem(hwnd, ID_UIA_ENABLE), BM_SETCHECK as u32, 1, 0);
    }
    if shared.uia_invoke_enabled.load(std::sync::atomic::Ordering::SeqCst) {
        SendMessageW(GetDlgItem(hwnd, ID_UIA_INVOKE), BM_SETCHECK as u32, 1, 0);
    }
    if *shared.uia_include_minimized.lock().unwrap() {
        SendMessageW(GetDlgItem(hwnd, ID_UIA_MINIMIZED), BM_SETCHECK as u32, 1, 0);
    }
    // 公開ポート節の初期状態 (チェックとポート)。待ち受け自体は起動時に決まっているので、
    // ここは表示と ini の現在値を合わせるだけ
    if shared.public_enabled {
        SendMessageW(GetDlgItem(hwnd, ID_PUB_ENABLE), BM_SETCHECK as u32, 1, 0);
    }
    if shared.shell_manager.is_enabled() {
        SendMessageW(GetDlgItem(hwnd, ID_PUB_SHELL_ENABLED), BM_SETCHECK as u32, 1, 0);
    }
    SetWindowTextW(
        GetDlgItem(hwnd, ID_PUB_PORT_EDIT),
        wide(&shared.public_port.to_string()).as_ptr(),
    );
    for cand in netprofile::bind_candidates(&shared.bind) {
        // CB_ADDSTRING
        SendMessageW(GetDlgItem(hwnd, ID_AUTH_BIND_EDIT), 0x0143, 0, wide(&cand).as_ptr() as isize);
    }
    SetWindowTextW(GetDlgItem(hwnd, ID_AUTH_BIND_EDIT), wide(&shared.bind).as_ptr());
    SetWindowTextW(
        GetDlgItem(hwnd, ID_AUTH_PORT_EDIT),
        wide(&shared.port.to_string()).as_ptr(),
    );
    refresh_auth_state(hwnd);
    // 操作と最小化は読み取りの下位: 読み取りがオフで始まる
    // なら、両方ともチェックを外して無効化した状態にする
    // (ini に下位だけオンが残っていても、見た目と実効を
    // 一致させる。共有状態への反映だけで ini は書き換え
    // ない)
    if !*shared.uia_enabled.lock().unwrap() {
        SendMessageW(GetDlgItem(hwnd, ID_UIA_INVOKE), BM_SETCHECK as u32, 0, 0);
        shared.uia_invoke_enabled.store(false, std::sync::atomic::Ordering::SeqCst);
        EnableWindow(GetDlgItem(hwnd, ID_UIA_INVOKE), 0);
        SendMessageW(GetDlgItem(hwnd, ID_UIA_MINIMIZED), BM_SETCHECK as u32, 0, 0);
        *shared.uia_include_minimized.lock().unwrap() = false;
        EnableWindow(GetDlgItem(hwnd, ID_UIA_MINIMIZED), 0);
    }
    if *shared.clipboard_read_enabled.lock().unwrap() {
        SendMessageW(GetDlgItem(hwnd, ID_CLIP_READ), BM_SETCHECK as u32, 1, 0);
    }
    if *shared.clipboard_write_enabled.lock().unwrap() {
        SendMessageW(GetDlgItem(hwnd, ID_CLIP_WRITE), BM_SETCHECK as u32, 1, 0);
    }
    if *shared.update_include_rc.lock().unwrap() {
        SendMessageW(GetDlgItem(hwnd, ID_UPDATE_RC), BM_SETCHECK as u32, 1, 0);
    }
    if *shared.callout_in_capture.lock().unwrap() {
        SendMessageW(GetDlgItem(hwnd, ID_CALLOUT_CAPTURE), BM_SETCHECK as u32, 1, 0);
    }
    if *shared.ask_in_capture.lock().unwrap() {
        SendMessageW(GetDlgItem(hwnd, ID_ASK_CAPTURE), BM_SETCHECK as u32, 1, 0);
    }
    if *shared.close_to_tray.lock().unwrap() {
        SendMessageW(GetDlgItem(hwnd, ID_CLOSE_TO_TRAY), BM_SETCHECK as u32, 1, 0);
    }
    // F15: ini でオンなら、チェック・資格情報ボタンの
    // 無効化・状態枠の注意書きを初期状態から合わせる
    apply_settings_operation_ui(hwnd);
    sync_operation_ui(hwnd);
    if *shared.show_console.lock().unwrap() {
        SendMessageW(GetDlgItem(hwnd, ID_CONSOLE), BM_SETCHECK as u32, 1, 0);
    }
    refresh_pair_button(hwnd);
    refresh_key_list(hwnd);
    preselect_last_scope(hwnd); // 前回範囲を初期選択にする (apply_tab より先に済ませる: B1)
    apply_tab(hwnd); // 初期タブは「操作」(タブ番号0が既定選択)
    picker_apply_theme(hwnd); // OS テーマを地・タイトルバー・全コントロールへ
}

pub(super) unsafe fn sync_autostart_ui(hwnd: Hwnd, mode: touchcursor_mcp::autostart::Autostart) {
    use touchcursor_mcp::autostart::Autostart;
    let on = mode != Autostart::Off;
    set_check(hwnd, ID_SET_AUTOSTART, on);
    set_check(hwnd, ID_SET_AUTOSTART_USER, mode != Autostart::Admin);
    set_check(hwnd, ID_SET_AUTOSTART_ADMIN, mode == Autostart::Admin);
    EnableWindow(GetDlgItem(hwnd, ID_SET_AUTOSTART_USER), if on { 1 } else { 0 });
    EnableWindow(GetDlgItem(hwnd, ID_SET_AUTOSTART_ADMIN), if on { 1 } else { 0 });
}
