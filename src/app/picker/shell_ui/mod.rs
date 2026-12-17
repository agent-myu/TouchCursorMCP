//! コマンド設定の独立ウィンドウ (F15 対象外: エージェント操作常時拒否)。
//!
//! 公開タブ・操作タブ・トレイメニューの「コマンド設定...」から開く。
//! 4 タブ構成:
//! - ローカル: ローカルシェル選択・ローカルテスト・権限注意書き
//! - リモート: SSH 接続先 (`user@host:port`)・鍵生成・登録文面コピー・ホスト鍵固定・接続テスト
//! - トークン: 名前付きトークン一覧と実行先割り当て
//! - ログ: `[ローカル]` / `[リモート]` タグ付き時系列ログ

mod actions;
mod sys;

use std::sync::atomic::AtomicU64;

use touchcursor_mcp::shell::{is_local_target, ShellUserEntry};

use self::actions::{
    apply_local_shell_choice, handle_add_user, handle_bind_save, handle_browse_key,
    handle_copy_pubkey, handle_del_user, handle_fetch_known_hosts, handle_keygen,
    handle_local_test, handle_open_keys_dir, handle_open_shell_ini, handle_remote_test,
};
use self::sys::{command_exists_in_path, read_known_hosts_fingerprint_for_host_cached};
use super::*;
use crate::shell_jobs::resolve_exe_relative;

pub(super) static SHELL_HWND: Mutex<Hwnd> = Mutex::new(0);
static SHELL_OPENED_FROM_PICKER: Mutex<bool> = Mutex::new(false);
static SHELL_LOG_LAST_SEQ: Mutex<u64> = Mutex::new(0);
static SHELL_TOKEN_SNAPSHOT: Mutex<Vec<(String, String, String, Option<String>)>> =
    Mutex::new(Vec::new());
static SHELL_TEST_STATUS: Mutex<String> = Mutex::new(String::new());
static SHELL_TEST_STATUS_LAST: Mutex<String> = Mutex::new(String::new());
static SHELL_TEST_SEQ: AtomicU64 = AtomicU64::new(0);
static SHELL_LOCAL_STATUS: Mutex<String> = Mutex::new(String::new());
static SHELL_LOCAL_STATUS_LAST: Mutex<String> = Mutex::new(String::new());
static SHELL_LOCAL_TEST_SEQ: AtomicU64 = AtomicU64::new(0);

const TAB_SH_LOCAL: usize = 0;
const TAB_SH_REMOTE: usize = 1;
const TAB_SH_TOKEN: usize = 2;
const TAB_SH_LOG: usize = 3;

const ID_SH_F15_NOTE: i32 = 703;
const ID_SH_TAB: i32 = 704;

// Tab 0: ローカル
const ID_SH_LOCAL_SHELL_LABEL: i32 = 738;
const ID_SH_LOCAL_SHELL_COMBO: i32 = 740;
const ID_SH_LOCAL_TEST: i32 = 741;
const ID_SH_LOCAL_STATUS: i32 = 743;
const ID_SH_LOCAL_NOTE: i32 = 742;

// Tab 1: リモート
const ID_SH_USER_LIST: i32 = 710;
const ID_SH_USER_LABEL: i32 = 709;
const ID_SH_USER_EDIT: i32 = 711;
const ID_SH_REMOTE_SHELL_COMBO: i32 = 708;
const ID_SH_USER_ADD: i32 = 712;
const ID_SH_USER_DEL: i32 = 713;
const ID_SH_STEP1_NUM: i32 = 761;
const ID_SH_KEYGEN: i32 = 714;
const ID_SH_STEP1_DESC: i32 = 762;
const ID_SH_STEP2_NUM: i32 = 763;
const ID_SH_COPY_PUB: i32 = 715;
const ID_SH_COPY_STATUS: i32 = 717;
const ID_SH_STEP3_NUM: i32 = 764;
const ID_SH_KH_FETCH: i32 = 731;
const ID_SH_STEP3_DESC: i32 = 765;
const ID_SH_KH_STATUS: i32 = 730;
const ID_SH_STEP4_NUM: i32 = 766;
const ID_SH_TEST: i32 = 716;
const ID_SH_TEST_STATUS: i32 = 732;
const ID_SH_OPEN_KEYS: i32 = 767;
const ID_SH_OPEN_INI: i32 = 768;
const ID_SH_KEY_BROWSE: i32 = 769;

// Tab 2: トークン
const ID_SH_TOKEN_HEADING: i32 = 719;
const ID_SH_TOKEN_LIST: i32 = 720;
const ID_SH_TOKEN_EMPTY_NOTE: i32 = 725;
const ID_SH_BIND_LABEL: i32 = 723;
const ID_SH_BIND_COMBO: i32 = 721;
const ID_SH_BIND_SAVE: i32 = 722;
const ID_SH_TOKEN_NOTE: i32 = 724;

// Tab 3: ログ
const ID_SH_LOG_LABEL: i32 = 751;
const ID_SH_LOG_EDIT: i32 = 750;

const SH_LOCAL_TAB_IDS: &[i32] = &[
    ID_SH_LOCAL_SHELL_LABEL,
    ID_SH_LOCAL_SHELL_COMBO,
    ID_SH_LOCAL_TEST,
    ID_SH_LOCAL_STATUS,
    ID_SH_LOCAL_NOTE,
];
const SH_REMOTE_TAB_IDS: &[i32] = &[
    ID_SH_USER_LIST,
    ID_SH_USER_LABEL,
    ID_SH_USER_EDIT,
    ID_SH_REMOTE_SHELL_COMBO,
    ID_SH_USER_ADD,
    ID_SH_USER_DEL,
    ID_SH_STEP1_NUM,
    ID_SH_KEYGEN,
    ID_SH_KEY_BROWSE,
    ID_SH_STEP1_DESC,
    ID_SH_STEP2_NUM,
    ID_SH_COPY_PUB,
    ID_SH_COPY_STATUS,
    ID_SH_STEP3_NUM,
    ID_SH_KH_FETCH,
    ID_SH_STEP3_DESC,
    ID_SH_KH_STATUS,
    ID_SH_STEP4_NUM,
    ID_SH_TEST,
    ID_SH_TEST_STATUS,
    ID_SH_OPEN_KEYS,
    ID_SH_OPEN_INI,
];
const SH_TOKEN_TAB_IDS: &[i32] = &[
    ID_SH_TOKEN_HEADING,
    ID_SH_TOKEN_LIST,
    ID_SH_BIND_LABEL,
    ID_SH_BIND_COMBO,
    ID_SH_BIND_SAVE,
    ID_SH_TOKEN_NOTE,
];
const SH_LOG_TAB_IDS: &[i32] = &[ID_SH_LOG_LABEL, ID_SH_LOG_EDIT];

const SHELL_TIMER_ID: usize = 101;
pub(super) const REMOTE_SHELL_CHOICES: &[&str] = &["powershell", "pwsh", "cmd", "bash", "sh"];
const LOCAL_SHELL_CHOICES: &[&str] = &["powershell", "pwsh", "cmd"];

pub(super) const COPY_DESC_DEFAULT: &str = "authorized_keys に公開鍵を登録してください。";
const TEST_DESC_DEFAULT: &str = "whoami で接続を確認します。";

const CB_ADDSTRING: u32 = 0x0143;
const CB_RESETCONTENT: u32 = 0x014B;
const CB_GETCURSEL: u32 = 0x0147;
const CB_SETCURSEL: u32 = 0x014E;
const CB_GETLBTEXT: u32 = 0x0148;
const CB_GETLBTEXTLEN: u32 = 0x0149;
const CB_SETITEMHEIGHT: u32 = 0x0153;
const CBN_SELCHANGE: u16 = 1;
// CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS | WS_VSCROLL (#35)
const SHELL_COMBO_STYLE: u32 = 0x0003 | 0x0010 | 0x0200 | 0x00200000;

const LVM_SETEXTENDEDLISTVIEWSTYLE: u32 = 0x1036;
const LVM_SETITEMSTATE: u32 = 0x102B;
const LVS_EX_FULLROWSELECT: isize = 0x0020;
const LVIS_FOCUSED: u32 = 0x0001;
const LVIS_SELECTED: u32 = 0x0002;
const LVIF_STATE_FLAG: u32 = 0x0008;
const LVN_ITEMCHANGED: i32 = -101;



unsafe fn lv_init_columns(lv: Hwnd, cols: &[(&str, i32)]) {
    SendMessageW(
        lv,
        LVM_SETEXTENDEDLISTVIEWSTYLE,
        LVS_EX_FULLROWSELECT as usize,
        LVS_EX_FULLROWSELECT,
    );
    for (i, (label, width)) in cols.iter().enumerate() {
        let mut text = wide(label);
        let col = LVCOLUMNW {
            mask: LVCF_TEXT | LVCF_WIDTH | LVCF_SUBITEM,
            cx: px(*width),
            pszText: PWSTR(text.as_mut_ptr()),
            iSubItem: i as i32,
            iOrder: i as i32,
            ..Default::default()
        };
        SendMessageW(lv, LVM_INSERTCOLUMNW as u32, i, &col as *const LVCOLUMNW as isize);
    }
}

unsafe fn lv_insert_row(lv: Hwnd, row: i32, cells: &[&str]) {
    let first = cells.first().copied().unwrap_or("");
    let mut w0 = wide(first);
    let item0 = LVITEMW {
        mask: LVIF_TEXT,
        iItem: row,
        iSubItem: 0,
        pszText: PWSTR(w0.as_mut_ptr()),
        ..Default::default()
    };
    SendMessageW(lv, LVM_INSERTITEMW as u32, 0, &item0 as *const LVITEMW as isize);
    for (col_idx, cell) in cells.iter().enumerate().skip(1) {
        let mut wc = wide(cell);
        let sub = LVITEMW {
            mask: LVIF_TEXT,
            iItem: row,
            iSubItem: col_idx as i32,
            pszText: PWSTR(wc.as_mut_ptr()),
            ..Default::default()
        };
        SendMessageW(
            lv,
            LVM_SETITEMTEXTW as u32,
            row as usize,
            &sub as *const LVITEMW as isize,
        );
    }
}

pub(super) unsafe fn lv_selected_index(lv: Hwnd) -> Option<usize> {
    if lv == 0 {
        return None;
    }
    let idx = SendMessageW(lv, LVM_GETNEXTITEM as u32, usize::MAX, LVNI_SELECTED);
    if idx < 0 {
        None
    } else {
        Some(idx as usize)
    }
}

unsafe fn lv_select_row(lv: Hwnd, idx: usize) {
    let item = LVITEMW {
        stateMask: windows::Win32::UI::Controls::LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED | LVIS_FOCUSED),
        state: windows::Win32::UI::Controls::LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED | LVIS_FOCUSED),
        ..Default::default()
    };
    SendMessageW(lv, LVM_SETITEMSTATE, idx, &item as *const LVITEMW as isize);
}


/// ダークテーマでの選択中項目「白地に白文字」と白帯を防ぐため、
/// コマンド設定窓の 3 つのコンボボックスをオーナードローで描く (#35)。
unsafe fn draw_shell_combobox_item(dis: &DrawItemStruct) {
    if dis.item_id == u32::MAX {
        return;
    }
    let dark = system_dark_mode();
    let (theme_bg, theme_text) = *THEME_COLORS.lock().unwrap();
    let selected = (dis.item_state & 0x0001) != 0; // ODS_SELECTED
    let disabled = (dis.item_state & 0x0004) != 0; // ODS_DISABLED
    let bg = if dark {
        if selected { 0x0058_5858 } else { theme_bg }
    } else if selected {
        0x00D7_7800 // #0078D7 (BGR)
    } else {
        theme_bg
    };
    let fg = if disabled {
        if dark { 0x0088_8888 } else { 0x0080_8080 }
    } else if !dark && selected {
        0x00FF_FFFF
    } else {
        theme_text
    };
    let brush = CreateSolidBrush(bg);
    FillRect(dis.hdc, &dis.rc_item, brush);
    DeleteObject(brush);

    let len = SendMessageW(dis.hwnd_item, CB_GETLBTEXTLEN, dis.item_id as usize, 0);
    if len > 0 && len < 1024 {
        let mut buf = vec![0u16; len as usize + 1];
        let got = SendMessageW(
            dis.hwnd_item,
            CB_GETLBTEXT,
            dis.item_id as usize,
            buf.as_mut_ptr() as isize,
        );
        if got > 0 {
            use windows::Win32::Foundation::RECT;
            use windows::Win32::Graphics::Gdi::{
                DrawTextW, SetBkMode, DT_END_ELLIPSIS, DT_LEFT, DT_SINGLELINE, DT_VCENTER, HDC,
                TRANSPARENT,
            };
            let hdc = HDC(dis.hdc as *mut std::ffi::c_void);
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(dis.hdc, fg);
            let mut rc = RECT {
                left: dis.rc_item.left + px(6),
                top: dis.rc_item.top,
                right: dis.rc_item.right - px(4),
                bottom: dis.rc_item.bottom,
            };
            DrawTextW(
                hdc,
                &mut buf[..got as usize],
                &mut rc,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        }
    }
}

pub(super) fn get_edit_text(hwnd: Hwnd, id: i32) -> String {
    unsafe {
        let ctl = GetDlgItem(hwnd, id);
        if ctl == 0 {
            return String::new();
        }
        let mut buf = vec![0u16; 512];
        let n = GetWindowTextW(ctl, buf.as_mut_ptr(), buf.len() as i32);
        if n <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..n as usize]).trim().to_string()
    }
}

pub(super) fn format_bound_target(target: Option<&str>) -> String {
    match target {
        None => "なし".to_string(),
        Some(t) if is_local_target(t) => "ローカル".to_string(),
        Some(t) => t.to_string(),
    }
}

/// 開いているコマンド設定窓があれば表示を最新化する (F15 切替時など)
pub(super) unsafe fn refresh_shell_window_if_open() {
    let sh = *SHELL_HWND.lock().unwrap();
    if sh != 0 {
        refresh_shell_window(sh);
    }
}

/// 設定窓（公開タブ／操作盤）経由で開かれていた場合のみコマンド設定窓を閉じる (#9)
pub(super) unsafe fn close_shell_window_if_from_picker() {
    if !*SHELL_OPENED_FROM_PICKER.lock().unwrap() {
        return;
    }
    let sh_dlg = *SHELL_HWND.lock().unwrap();
    if sh_dlg != 0 {
        DestroyWindow(sh_dlg);
    }
}

/// コマンド設定ウィンドウを開く (既に開いていれば経路を変えず前面化のみ)
pub(super) unsafe fn open_shell_settings_window(owner: Hwnd, from_picker: bool) {
    let existing = *SHELL_HWND.lock().unwrap();
    if existing != 0 {
        shared().shell_manager.reload_config_if_changed();
        win32::bring_to_front(existing);
        refresh_shell_window(existing);
        return;
    }
    shared().shell_manager.reload_config_if_changed();
    // クライアント領域 560x474 (全タブ中身は x=24..536 に収め、左右余白を確保)
    let mut want = win32::Rect {
        left: 0,
        top: 0,
        right: px(560),
        bottom: px(516),
    };
    AdjustWindowRectEx(&mut want, 0x00CA0000, 0, 0);
    let win_w = want.right - want.left;
    let win_h = want.bottom - want.top;
    let (mut pos_x, mut pos_y) = (150, 100);
    let rc = win32::Rect {
        left: pos_x,
        top: pos_y,
        right: pos_x + win_w,
        bottom: pos_y + win_h,
    };
    if let Some(work) = win32::work_area_for_rect(&rc) {
        if pos_x + win_w > work.right {
            pos_x = (work.right - win_w).max(work.left);
        }
        if pos_y + win_h > work.bottom {
            pos_y = (work.bottom - win_h).max(work.top);
        }
    }
    let dlg = CreateWindowExW(
        0,
        wide("TouchCursorMCPShellDlg").as_ptr(),
        wide("TouchCursorMCP - コマンド設定").as_ptr(),
        0x00CA0000, // WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX
        pos_x,
        pos_y,
        win_w,
        win_h,
        if from_picker { owner } else { 0 },
        0,
        GetModuleHandleW(std::ptr::null()),
        std::ptr::null_mut(),
    );
    if dlg == 0 {
        win32::error_box(owner, "コマンド設定ウィンドウの作成に失敗しました", "TouchCursorMCP");
        return;
    }
    *SHELL_HWND.lock().unwrap() = dlg;
    *SHELL_OPENED_FROM_PICKER.lock().unwrap() = from_picker;
    *SHELL_LOG_LAST_SEQ.lock().unwrap() = 0;
    *SHELL_TEST_STATUS_LAST.lock().unwrap() = String::new();
    *SHELL_LOCAL_STATUS_LAST.lock().unwrap() = String::new();

    // タブ帯 (メイン窓と同方式: ツマミ帯のみ。ページ枠線は WM_ERASEBKGND で描く)
    let tab = child(dlg, "SysTabControl32", "", 0, 10, 10, 540, 30, ID_SH_TAB);
    for (i, label) in ["ローカル", "リモート", "トークン", "ログ"].iter().enumerate() {
        let mut wlabel = wide(label);
        let item = TcItemW {
            mask: 0x0001,
            state: 0,
            state_mask: 0,
            text: wlabel.as_mut_ptr(),
            text_max: 0,
            image: -1,
            lparam: 0,
        };
        SendMessageW(tab, TCM_INSERTITEMW as u32, i, &item as *const _ as isize);
    }

    // --- タブ 0: ローカル ---
    child(dlg, "STATIC", "ローカルシェル:", 0, 24, 62, 110, 20, ID_SH_LOCAL_SHELL_LABEL);
    let lsh_combo = child(dlg, "COMBOBOX", "", SHELL_COMBO_STYLE, 140, 59, 130, 140, ID_SH_LOCAL_SHELL_COMBO);
    SendMessageW(lsh_combo, CB_SETITEMHEIGHT, 0, px(20) as isize);
    for ch in LOCAL_SHELL_CHOICES {
        SendMessageW(lsh_combo, CB_ADDSTRING, 0, wide(ch).as_ptr() as isize);
    }
    child(dlg, "BUTTON", "ローカルテスト (whoami)", 0, 282, 58, 174, 26, ID_SH_LOCAL_TEST);
    child(dlg, "STATIC", "", 0, 24, 98, 512, 38, ID_SH_LOCAL_STATUS);
    child(dlg, "STATIC", "", 0, 24, 146, 512, 40, ID_SH_LOCAL_NOTE);

    // --- タブ 1: リモート (#32 番号＋説明付き4行 / #33 表化) ---
    let ulist = child(
        dlg,
        "SysListView32",
        "",
        0x0001 | 0x0004 | 0x0008 | 0x00800000, // LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS | WS_BORDER
        24,
        52,
        512,
        116,
        ID_SH_USER_LIST,
    );
    lv_init_columns(
        ulist,
        &[
            ("状態", 62),
            ("ユーザー", 110),
            ("ホスト", 174),
            ("ポート", 58),
            ("シェル", 88),
        ],
    );
    child(dlg, "STATIC", "接続先:", 0, 24, 180, 52, 20, ID_SH_USER_LABEL);
    let user_edit = child(dlg, "EDIT", "", 0x00000080 | 0x00800000, 80, 177, 230, 24, ID_SH_USER_EDIT);
    SendMessageW(
        user_edit,
        0x1501,
        1,
        wide("user@host:port（省略時 127.0.0.1:22）").as_ptr() as isize,
    );
    let rsh_combo = child(dlg, "COMBOBOX", "", SHELL_COMBO_STYLE, 318, 177, 96, 160, ID_SH_REMOTE_SHELL_COMBO);
    SendMessageW(rsh_combo, CB_SETITEMHEIGHT, 0, px(20) as isize);
    for ch in REMOTE_SHELL_CHOICES {
        SendMessageW(rsh_combo, CB_ADDSTRING, 0, wide(ch).as_ptr() as isize);
    }
    SendMessageW(rsh_combo, CB_SETCURSEL, 0, 0);
    child(dlg, "BUTTON", "追加", 0, 422, 176, 54, 26, ID_SH_USER_ADD);
    child(dlg, "BUTTON", "削除", 0, 482, 176, 54, 26, ID_SH_USER_DEL);

    // ① 鍵を生成 / 既存の鍵を選ぶ (#38 ゆったり行間 / #43)
    child(dlg, "STATIC", "①", 0, 24, 224, 18, 20, ID_SH_STEP1_NUM);
    child(dlg, "BUTTON", "鍵を生成", 0, 44, 219, 92, 28, ID_SH_KEYGEN);
    child(dlg, "BUTTON", "既存の鍵を選ぶ", 0, 140, 219, 116, 28, ID_SH_KEY_BROWSE);
    child(
        dlg,
        "STATIC",
        "新規は shell_keys に生成します。\r\n自前の鍵を使う場合は「既存の鍵を選ぶ」で指定。",
        0,
        264,
        217,
        272,
        36,
        ID_SH_STEP1_DESC,
    );

    // ② エージェント向け文面
    child(dlg, "STATIC", "②", 0, 24, 274, 18, 20, ID_SH_STEP2_NUM);
    child(dlg, "BUTTON", "エージェント向け文面", 0, 44, 269, 146, 28, ID_SH_COPY_PUB);
    child(dlg, "STATIC", COPY_DESC_DEFAULT, 0, 198, 267, 338, 36, ID_SH_COPY_STATUS);

    // ③ ホスト鍵を取得 (+ 直下にホスト鍵固定状態)
    child(dlg, "STATIC", "③", 0, 24, 324, 18, 20, ID_SH_STEP3_NUM);
    child(dlg, "BUTTON", "ホスト鍵を取得", 0, 44, 319, 146, 28, ID_SH_KH_FETCH);
    child(
        dlg,
        "STATIC",
        "ホストの公開鍵を known_hosts に登録します。",
        0,
        198,
        324,
        338,
        20,
        ID_SH_STEP3_DESC,
    );
    child(dlg, "STATIC", "", 0, 44, 353, 492, 38, ID_SH_KH_STATUS);

    // ④ 接続テスト
    child(dlg, "STATIC", "④", 0, 24, 412, 18, 20, ID_SH_STEP4_NUM);
    child(dlg, "BUTTON", "接続テスト", 0, 44, 407, 146, 28, ID_SH_TEST);
    child(dlg, "STATIC", TEST_DESC_DEFAULT, 0, 198, 405, 338, 40, ID_SH_TEST_STATUS);

    // 補助リンクボタン: shell_keys フォルダ / mcp-shell.ini を開く
    child(dlg, "BUTTON", "shell_keys を開く", 0, 44, 452, 136, 24, ID_SH_OPEN_KEYS);
    child(dlg, "BUTTON", "mcp-shell.ini を開く", 0, 188, 452, 146, 24, ID_SH_OPEN_INI);

    // --- タブ 2: トークン (#33 表化) ---
    child(
        dlg,
        "STATIC",
        "名前付きトークンと実行先の割り当て:",
        0,
        24,
        54,
        512,
        18,
        ID_SH_TOKEN_HEADING,
    );
    let tlist = child(
        dlg,
        "SysListView32",
        "",
        0x0001 | 0x0004 | 0x0008 | 0x00800000,
        24,
        78,
        512,
        242,
        ID_SH_TOKEN_LIST,
    );
    lv_init_columns(
        tlist,
        &[("種別", 66), ("トークン名", 180), ("割り当て先", 246)],
    );
    child(
        dlg,
        "STATIC",
        "（名前付きトークンが未発行です）\r\n本体「公開」タブで発行してください\r\n※設定画面のエージェント操作を許すはオフ",
        0,
        36,
        128,
        488,
        64,
        ID_SH_TOKEN_EMPTY_NOTE,
    );
    child(dlg, "STATIC", "割り当てる実行先:", 0, 24, 334, 120, 20, ID_SH_BIND_LABEL);
    let bind_combo = child(dlg, "COMBOBOX", "", SHELL_COMBO_STYLE, 150, 331, 296, 180, ID_SH_BIND_COMBO);
    SendMessageW(bind_combo, CB_SETITEMHEIGHT, 0, px(20) as isize);
    child(dlg, "BUTTON", "保存", 0, 456, 330, 80, 26, ID_SH_BIND_SAVE);
    child(
        dlg,
        "STATIC",
        "※実行先が割り当てられたトークンだけがコマンド実行 (exec) を利用できます。",
        0,
        24,
        372,
        512,
        20,
        ID_SH_TOKEN_NOTE,
    );

    // --- タブ 3: ログ ---
    child(
        dlg,
        "STATIC",
        "実行ログ（[ローカル] / [リモート] の実行結果・失敗 stderr 先頭・テスト結果）:",
        0,
        24,
        54,
        512,
        18,
        ID_SH_LOG_LABEL,
    );
    child(
        dlg,
        "EDIT",
        "",
        0x0004 | 0x0040 | 0x0800 | 0x00200000 | 0x00800000,
        24,
        78,
        512,
        396,
        ID_SH_LOG_EDIT,
    );

    // タブ枠外の下部固定: F15 ガード通知 (通常は空)
    child(dlg, "STATIC", "", 0, 12, 492, 536, 18, ID_SH_F15_NOTE);

    picker_apply_theme(dlg);
    let init_tab = initial_shell_tab();
    SendMessageW(tab, 0x130C, init_tab, 0); // TCM_SETCURSEL
    apply_shell_tab(dlg);
    refresh_shell_window(dlg);
    SetTimer(dlg, SHELL_TIMER_ID, 400, 0);
    ShowWindow(dlg, 5);
    UpdateWindow(dlg);
    win32::bring_to_front(dlg);
}

/// 初期表示タブ: 割り当て済みトークンがあれば「ログ」、未完了なら「トークン」
fn initial_shell_tab() -> usize {
    let sh = shared();
    let tokens = sh.tokens.lock().unwrap();
    if tokens.iter().any(|t| t.shell_user.is_some()) {
        TAB_SH_LOG
    } else {
        TAB_SH_TOKEN
    }
}

unsafe fn current_shell_tab(hwnd: Hwnd) -> usize {
    match SendMessageW(GetDlgItem(hwnd, ID_SH_TAB), TCM_GETCURSEL as u32, 0, 0) {
        0 => TAB_SH_LOCAL,
        1 => TAB_SH_REMOTE,
        2 => TAB_SH_TOKEN,
        3 => TAB_SH_LOG,
        _ => TAB_SH_LOCAL,
    }
}

/// トークンタブ表示中、0 件なら ListView を隠して 3 行案内を表示、1 件以上なら表を表示する。
/// 両方を重ねて表示すると WS_CLIPSIBLINGS で案内文が ListView の下に隠れるため排他制御する。
unsafe fn sync_token_empty_note_visibility(hwnd: Hwnd) {
    let on_token_tab = current_shell_tab(hwnd) == TAB_SH_TOKEN;
    let is_empty = shared().tokens.lock().unwrap().is_empty();
    let empty_note = GetDlgItem(hwnd, ID_SH_TOKEN_EMPTY_NOTE);
    let tlist = GetDlgItem(hwnd, ID_SH_TOKEN_LIST);
    if empty_note != 0 {
        ShowWindow(empty_note, if on_token_tab && is_empty { 5 } else { 0 });
    }
    if tlist != 0 {
        ShowWindow(tlist, if on_token_tab && !is_empty { 5 } else { 0 });
    }
}

unsafe fn apply_shell_tab(hwnd: Hwnd) {
    let tab = current_shell_tab(hwnd);
    let groups: [(usize, &[i32]); 4] = [
        (TAB_SH_LOCAL, SH_LOCAL_TAB_IDS),
        (TAB_SH_REMOTE, SH_REMOTE_TAB_IDS),
        (TAB_SH_TOKEN, SH_TOKEN_TAB_IDS),
        (TAB_SH_LOG, SH_LOG_TAB_IDS),
    ];
    for (idx, ids) in groups {
        let cmd = if tab == idx { 5 } else { 0 };
        for &id in ids {
            let ctl = GetDlgItem(hwnd, id);
            if ctl != 0 {
                ShowWindow(ctl, cmd);
            }
        }
    }
    sync_token_empty_note_visibility(hwnd);
    if tab == TAB_SH_LOG {
        refresh_shell_log_if_needed(hwnd, true);
    }
    // 非表示タブのコントロール残像 (特に EDIT のスクロールバー・枠線) を確実に消す (#26)
    InvalidateRect(hwnd, std::ptr::null(), 1);
    UpdateWindow(hwnd);
}

pub(super) unsafe fn selected_remote_target(hwnd: Hwnd) -> Option<ShellUserEntry> {
    let sel = lv_selected_index(GetDlgItem(hwnd, ID_SH_USER_LIST))?;
    let cfg = shared().shell_manager.get_config();
    cfg.users.get(sel).cloned()
}

pub(super) unsafe fn refresh_kh_status(hwnd: Hwnd) {
    let cfg = shared().shell_manager.get_config();
    let kh_path = resolve_exe_relative(&cfg.known_hosts_file);
    let kh_text = match selected_remote_target(hwnd) {
        Some(entry) => {
            match read_known_hosts_fingerprint_for_host_cached(&kh_path, &entry.host, entry.port) {
                Some(fp) => format!(
                    "ホスト鍵 ({}:{}): 固定済み\r\n{}",
                    entry.host, entry.port, fp
                ),
                None => format!(
                    "ホスト鍵 ({}:{}): 未固定（上の「ホスト鍵を取得」を実行してください）",
                    entry.host, entry.port
                ),
            }
        }
        None => "ホスト鍵: リモート接続先を追加・選択すると固定状態を表示します".to_string(),
    };
    SetWindowTextW(GetDlgItem(hwnd, ID_SH_KH_STATUS), wide(&kh_text).as_ptr());
}

unsafe fn refresh_bind_combo_selection(hwnd: Hwnd) {
    let sel = lv_selected_index(GetDlgItem(hwnd, ID_SH_TOKEN_LIST));
    let combo = GetDlgItem(hwnd, ID_SH_BIND_COMBO);
    let Some(sel) = sel else {
        SendMessageW(combo, CB_SETCURSEL, 0, 0);
        return;
    };
    let tokens = shared().tokens.lock().unwrap().clone();
    let cfg = shared().shell_manager.get_config();
    let Some(entry) = tokens.get(sel) else {
        SendMessageW(combo, CB_SETCURSEL, 0, 0);
        return;
    };
    let idx = match entry.shell_user.as_deref() {
        None => 0,
        Some(t) if is_local_target(t) => 1,
        Some(t) => cfg
            .users
            .iter()
            .position(|u| u.matches_target(t, &cfg.ssh_host, cfg.ssh_port))
            .map(|i| i + 2)
            .unwrap_or(0),
    };
    SendMessageW(combo, CB_SETCURSEL, idx, 0);
}

unsafe fn refresh_local_note(hwnd: Hwnd, local_shell: &str) {
    let note = if local_shell == "pwsh" && !command_exists_in_path("pwsh.exe") {
        "警告: pwsh.exe が PATH に見つかりません。Windows 標準の powershell へ切り替えてください。"
    } else {
        "鍵・SSH不要。TouchCursorMCP 本体と同じユーザー権限で直接実行されます。"
    };
    SetWindowTextW(GetDlgItem(hwnd, ID_SH_LOCAL_NOTE), wide(note).as_ptr());
}

/// ログタブ表示中のみ EDIT コントロールを更新する。
/// 非表示の EDIT へ EM_SCROLLCARET 等を送ると他タブ上に描画が漏れ出すため (#26)。
unsafe fn refresh_shell_log_if_needed(hwnd: Hwnd, force: bool) {
    if current_shell_tab(hwnd) != TAB_SH_LOG {
        return;
    }
    let mgr = &shared().shell_manager;
    let seq = mgr.shell_log_seq();
    let mut last = SHELL_LOG_LAST_SEQ.lock().unwrap();
    if !force && *last == seq {
        return;
    }
    *last = seq;
    drop(last);
    let text = mgr.shell_log_text();
    let edit = GetDlgItem(hwnd, ID_SH_LOG_EDIT);
    SetWindowTextW(edit, wide(&text).as_ptr());
    let len = text.encode_utf16().count();
    SendMessageW(edit, 0x00B1, len, len as isize); // EM_SETSEL
    SendMessageW(edit, 0x00B7, 0, 0); // EM_SCROLLCARET
}

pub(super) unsafe fn sync_test_status_label(hwnd: Hwnd, force: bool) {
    let cur = SHELL_TEST_STATUS.lock().unwrap().clone();
    let mut last = SHELL_TEST_STATUS_LAST.lock().unwrap();
    if !force && *last == cur {
        return;
    }
    *last = cur.clone();
    drop(last);
    let display = if cur.is_empty() {
        TEST_DESC_DEFAULT
    } else {
        cur.as_str()
    };
    SetWindowTextW(GetDlgItem(hwnd, ID_SH_TEST_STATUS), wide(display).as_ptr());
}

pub(super) unsafe fn sync_local_status_label(hwnd: Hwnd, force: bool) {
    let cur = SHELL_LOCAL_STATUS.lock().unwrap().clone();
    let mut last = SHELL_LOCAL_STATUS_LAST.lock().unwrap();
    if !force && *last == cur {
        return;
    }
    *last = cur.clone();
    drop(last);
    SetWindowTextW(GetDlgItem(hwnd, ID_SH_LOCAL_STATUS), wide(&cur).as_ptr());
}

pub(super) unsafe fn refresh_shell_window(hwnd: Hwnd) {
    let s = shared();
    let f15 = *s.allow_settings_operation.lock().unwrap();
    let cfg = s.shell_manager.get_config();
    let tokens = s.tokens.lock().unwrap().clone();

    SetWindowTextW(
        GetDlgItem(hwnd, ID_SH_F15_NOTE),
        wide(if f15 { SETTINGS_OP_NOTICE } else { "" }).as_ptr(),
    );

    // F15 ガード: F15 オン中は変更系・テスト系コントロールをすべて無効化
    for id in [
        ID_SH_USER_EDIT,
        ID_SH_REMOTE_SHELL_COMBO,
        ID_SH_USER_ADD,
        ID_SH_USER_DEL,
        ID_SH_KEYGEN,
        ID_SH_KEY_BROWSE,
        ID_SH_COPY_PUB,
        ID_SH_KH_FETCH,
        ID_SH_TEST,
        ID_SH_LOCAL_SHELL_COMBO,
        ID_SH_LOCAL_TEST,
        ID_SH_BIND_COMBO,
        ID_SH_BIND_SAVE,
        ID_SH_OPEN_KEYS,
        ID_SH_OPEN_INI,
    ] {
        EnableWindow(GetDlgItem(hwnd, id), if f15 { 0 } else { 1 });
    }

    // リモート接続先一覧 (#33 表表示)
    let ulist = GetDlgItem(hwnd, ID_SH_USER_LIST);
    let prev_usel = lv_selected_index(ulist);
    SendMessageW(ulist, LVM_DELETEALLITEMS as u32, 0, 0);
    for (row_idx, u) in cfg.users.iter().enumerate() {
        let has_key = resolve_exe_relative(&u.key_file).exists();
        let status = if has_key { "鍵あり" } else { "鍵なし" };
        let port_s = u.port.to_string();
        let sh = u.effective_shell(&cfg.default_shell);
        lv_insert_row(
            ulist,
            row_idx as i32,
            &[status, &u.user, &u.host, &port_s, &sh],
        );
    }
    if !cfg.users.is_empty() {
        let idx = prev_usel.filter(|&i| i < cfg.users.len()).unwrap_or(0);
        lv_select_row(ulist, idx);
    }
    refresh_kh_status(hwnd);

    // ローカル実行シェル
    let lsh_combo = GetDlgItem(hwnd, ID_SH_LOCAL_SHELL_COMBO);
    let lsh_idx = LOCAL_SHELL_CHOICES
        .iter()
        .position(|c| *c == cfg.local_shell)
        .unwrap_or(0);
    SendMessageW(lsh_combo, CB_SETCURSEL, lsh_idx, 0);
    refresh_local_note(hwnd, &cfg.local_shell);

    // 名前付きトークン一覧 (#33 表表示) と実行先選択コンボ
    let tlist = GetDlgItem(hwnd, ID_SH_TOKEN_LIST);
    let prev_tsel = lv_selected_index(tlist);
    SendMessageW(tlist, LVM_DELETEALLITEMS as u32, 0, 0);
    for (row_idx, t) in tokens.iter().enumerate() {
        let name = if t.name.is_empty() { "(無名)" } else { &t.name };
        let kind = if t.source == "oauth" { "OAuth" } else { "手動" };
        let bound = format_bound_target(t.shell_user.as_deref());
        lv_insert_row(tlist, row_idx as i32, &[kind, name, &bound]);
    }
    let combo = GetDlgItem(hwnd, ID_SH_BIND_COMBO);
    SendMessageW(combo, CB_RESETCONTENT, 0, 0);
    SendMessageW(combo, CB_ADDSTRING, 0, wide("（なし / 実行不可）").as_ptr() as isize);
    SendMessageW(combo, CB_ADDSTRING, 0, wide("ローカル").as_ptr() as isize);
    for u in &cfg.users {
        SendMessageW(combo, CB_ADDSTRING, 0, wide(&u.target_id()).as_ptr() as isize);
    }
    if !tokens.is_empty() {
        EnableWindow(tlist, 1);
        let idx = prev_tsel.filter(|&i| i < tokens.len()).unwrap_or(0);
        lv_select_row(tlist, idx);
    } else {
        EnableWindow(tlist, 0);
        EnableWindow(GetDlgItem(hwnd, ID_SH_BIND_COMBO), 0);
        EnableWindow(GetDlgItem(hwnd, ID_SH_BIND_SAVE), 0);
    }
    sync_token_empty_note_visibility(hwnd);
    *SHELL_TOKEN_SNAPSHOT.lock().unwrap() = tokens
        .iter()
        .map(|t| {
            (
                t.name.clone(),
                t.token_hash.clone(),
                t.source.clone(),
                t.shell_user.clone(),
            )
        })
        .collect();
    refresh_bind_combo_selection(hwnd);
    let token_note = if cfg.enabled {
        "※実行先が割り当てられたトークンだけがコマンド実行 (exec) を利用できます。"
    } else {
        "※本体「公開」タブの「コマンド実行を許可する」がオフのため、現在は全実行が停止中です。"
    };
    SetWindowTextW(GetDlgItem(hwnd, ID_SH_TOKEN_NOTE), wide(token_note).as_ptr());

    refresh_shell_log_if_needed(hwnd, true);
    sync_test_status_label(hwnd, true);
    sync_local_status_label(hwnd, true);
}

pub(super) unsafe extern "system" fn shell_dialog_proc(
    hwnd: Hwnd,
    msg: u32,
    w: usize,
    l: isize,
) -> isize {
    match msg {
        WM_ERASEBKGND => {
            let brush = *THEME_BRUSH.lock().unwrap();
            if brush != 0 {
                let mut rc = win32::Rect::default();
                GetClientRect(hwnd, &mut rc);
                FillRect(w as isize, &rc, brush);
                // タブページの 1px 枠線 (メイン設定窓と同方式)
                let dark = system_dark_mode();
                let line = CreateSolidBrush(if dark { 0x0040_4040 } else { 0x00C8_C8C8 });
                let page = win32::Rect {
                    left: px(10),
                    top: px(39),
                    right: px(550),
                    bottom: px(486),
                };
                FrameRect(w as isize, &page, line);
                DeleteObject(line);
                1
            } else {
                DefWindowProcW(hwnd, msg, w, l)
            }
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            let (bg, text) = *THEME_COLORS.lock().unwrap();
            SetTextColor(w as isize, text);
            SetBkColor(w as isize, bg);
            *THEME_BRUSH.lock().unwrap()
        }
        WM_DRAWITEM => {
            if l != 0 {
                let dis = &*(l as *const DrawItemStruct);
                let id = dis.ctl_id as i32;
                if matches!(
                    id,
                    ID_SH_LOCAL_SHELL_COMBO | ID_SH_REMOTE_SHELL_COMBO | ID_SH_BIND_COMBO
                ) {
                    draw_shell_combobox_item(dis);
                    return 1;
                }
            }
            0
        }
        WM_SETTINGCHANGE => {
            if l != 0 {
                let mut s = Vec::new();
                let mut p = l as *const u16;
                while *p != 0 && s.len() < 64 {
                    s.push(*p);
                    p = p.add(1);
                }
                if String::from_utf16_lossy(&s) == "ImmersiveColorSet" {
                    picker_apply_theme(hwnd);
                }
            }
            0
        }
        WM_TIMER => {
            if w == SHELL_TIMER_ID {
                let ini_reloaded = shared().shell_manager.reload_config_if_changed();
                if ini_reloaded {
                    refresh_shell_window(hwnd);
                    let main = *MAIN_HWND.lock().unwrap();
                    if main != 0 {
                        set_check(main, ID_PUB_SHELL_ENABLED, shared().shell_manager.is_enabled());
                    }
                }
                refresh_shell_log_if_needed(hwnd, false);
                sync_test_status_label(hwnd, false);
                sync_local_status_label(hwnd, false);
                let cur_snap: Vec<(String, String, String, Option<String>)> = shared()
                    .tokens
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|t| {
                        (
                            t.name.clone(),
                            t.token_hash.clone(),
                            t.source.clone(),
                            t.shell_user.clone(),
                        )
                    })
                    .collect();
                if *SHELL_TOKEN_SNAPSHOT.lock().unwrap() != cur_snap {
                    refresh_shell_window(hwnd);
                }
            }
            0
        }
        WM_NOTIFY => {
            if l != 0 {
                let hdr = &*(l as *const NmHdr);
                if hdr.id == ID_SH_TAB as usize && hdr.code == TCN_SELCHANGE {
                    apply_shell_tab(hwnd);
                } else if hdr.code == LVN_ITEMCHANGED {
                    let nmlv = &*(l as *const windows::Win32::UI::Controls::NMLISTVIEW);
                    if (nmlv.uChanged.0 & LVIF_STATE_FLAG) != 0
                        && (nmlv.uNewState & LVIS_SELECTED) != 0
                    {
                        if hdr.id == ID_SH_USER_LIST as usize {
                            refresh_kh_status(hwnd);
                            SetWindowTextW(
                                GetDlgItem(hwnd, ID_SH_COPY_STATUS),
                                wide(COPY_DESC_DEFAULT).as_ptr(),
                            );
                        } else if hdr.id == ID_SH_TOKEN_LIST as usize {
                            refresh_bind_combo_selection(hwnd);
                        }
                    }
                }
            }
            0
        }
        WM_COMMAND => {
            let id = (w & 0xFFFF) as i32;
            let code = ((w >> 16) & 0xFFFF) as u16;
            match id {
                ID_SH_USER_ADD => handle_add_user(hwnd),
                ID_SH_USER_DEL => handle_del_user(hwnd),
                ID_SH_KEYGEN => handle_keygen(hwnd),
                ID_SH_KEY_BROWSE => handle_browse_key(hwnd),
                ID_SH_COPY_PUB => handle_copy_pubkey(hwnd),
                ID_SH_KH_FETCH => handle_fetch_known_hosts(hwnd),
                ID_SH_TEST => handle_remote_test(hwnd),
                ID_SH_LOCAL_TEST => handle_local_test(hwnd),
                ID_SH_LOCAL_SHELL_COMBO if code == CBN_SELCHANGE => {
                    let sel = SendMessageW(GetDlgItem(hwnd, ID_SH_LOCAL_SHELL_COMBO), CB_GETCURSEL, 0, 0);
                    if let Some(&choice) = LOCAL_SHELL_CHOICES.get(sel as usize) {
                        apply_local_shell_choice(hwnd, choice);
                    }
                }
                ID_SH_BIND_SAVE => handle_bind_save(hwnd),
                ID_SH_OPEN_KEYS => handle_open_keys_dir(hwnd),
                ID_SH_OPEN_INI => handle_open_shell_ini(hwnd),
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, SHELL_TIMER_ID);
            *SHELL_HWND.lock().unwrap() = 0;
            *SHELL_OPENED_FROM_PICKER.lock().unwrap() = false;
            *SHELL_TEST_STATUS.lock().unwrap() = String::new();
            *SHELL_TEST_STATUS_LAST.lock().unwrap() = String::new();
            *SHELL_LOCAL_STATUS.lock().unwrap() = String::new();
            *SHELL_LOCAL_STATUS_LAST.lock().unwrap() = String::new();
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}
