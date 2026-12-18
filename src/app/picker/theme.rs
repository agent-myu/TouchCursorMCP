// ---------- OS テーマ (ダーク / ライト) 適用 ----------

use super::*;

/// Windows のアプリテーマがダークかどうか
/// (HKCU\...\Themes\Personalize の AppsUseLightTheme、0 = ダーク)。
/// 読めなければライト扱い。TC の設定ウィンドウと同じ読み方で、
/// 両窓のテーマ判定が食い違わないようにする
pub(super) fn system_dark_mode() -> bool {
    unsafe {
        let mut key = HKEY::default();
        let sub = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()), None, KEY_READ, &mut key) != ERROR_SUCCESS {
            return false;
        }
        let name = wide("AppsUseLightTheme");
        let mut typ = REG_VALUE_TYPE::default();
        let mut data: u32 = 1;
        let mut len: u32 = 4;
        let rc = RegQueryValueExW(key, PCWSTR(name.as_ptr()), None, Some(&mut typ), Some(&mut data as *mut u32 as *mut u8), Some(&mut len));
        let _ = RegCloseKey(key);
        rc == ERROR_SUCCESS && data == 0
    }
}

/// テーマ色 (COLORREF)。背景はラベル・窓地・入力欄で共用する
/// 単一色にし、コントロール種別ごとの色帯が出ないようにする
/// のが要 (TC の設定ウィンドウと同じ)
pub(super) fn theme_colors(dark: bool) -> (u32, u32) {
    if dark {
        (0x0020_2020, 0x00FF_FFFF) // 背景 #202020 / 文字 白
    } else {
        unsafe { (GetSysColor(COLOR_WINDOW), GetSysColor(COLOR_WINDOWTEXT)) }
    }
}

/// タイトルバーを OS テーマに合わせる (古い Windows では
/// 失敗するが無視)
pub(super) fn set_dark_titlebar(hwnd: Hwnd, dark: bool) {
    let v: i32 = if dark { 1 } else { 0 };
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd_of(hwnd), DWMWA_USE_IMMERSIVE_DARK_MODE, &v as *const i32 as *const c_void, 4);
    }
}

/// EnumChildWindows のコールバック: 子コントロールを Vec に集める
pub(super) unsafe extern "system" fn theme_collect_child(hwnd: Hwnd, lparam: isize) -> i32 {
    let v = &mut *(lparam as *mut Vec<Hwnd>);
    v.push(hwnd);
    1
}

/// ピッカー全体へ現在のテーマを適用する (生成直後と OS の
/// テーマ変更時)。背景ブラシ・タイトルバー・各コントロールの
/// テーマをまとめて差し替える、TC の settings_apply_theme と
/// 同じ手順。TC はコントロールの HWND 一覧を保持しているが、
/// ピッカーは ID で引く作りなので、対象は子窓の列挙で集める
/// uxtheme.dll の非公開ダークモード API (Windows 10 1903+ / Windows 11) を
/// 動的ロードして安全に呼ぶ。見つからない環境では何もしない (#30)。
pub(super) unsafe fn uxtheme_apply_dark_mode(hwnd: Hwnd, dark: bool, set_app_mode: bool) {
    extern "system" {
        fn LoadLibraryW(lp_lib_file_name: *const u16) -> isize;
        fn GetProcAddress(h_module: isize, lp_proc_name: *const u8) -> *const std::ffi::c_void;
    }
    static UXTHEME_MOD: std::sync::OnceLock<isize> = std::sync::OnceLock::new();
    let hmod = *UXTHEME_MOD.get_or_init(|| {
        let name = wide("uxtheme.dll");
        let h = GetModuleHandleW(name.as_ptr());
        if h != 0 { h } else { LoadLibraryW(name.as_ptr()) }
    });
    if hmod == 0 {
        return;
    }
    if set_app_mode {
        // ordinal 135: SetPreferredAppMode(AllowDark = 1, Default = 0)
        let p = GetProcAddress(hmod, 135usize as *const u8);
        if !p.is_null() {
            let f: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(p);
            let _ = f(if dark { 1 } else { 0 });
        }
        // ordinal 136: FlushMenuThemes()
        let p_flush = GetProcAddress(hmod, 136usize as *const u8);
        if !p_flush.is_null() {
            let f: unsafe extern "system" fn() = std::mem::transmute(p_flush);
            f();
        }
    }
    // ordinal 133: AllowDarkModeForWindow(HWND, BOOL)
    let p = GetProcAddress(hmod, 133usize as *const u8);
    if !p.is_null() {
        let f: unsafe extern "system" fn(Hwnd, i32) -> i32 = std::mem::transmute(p);
        let _ = f(hwnd, if dark { 1 } else { 0 });
    }
}

pub(super) unsafe fn window_class_name(hwnd: Hwnd) -> String {
    extern "system" {
        fn GetClassNameW(hwnd: Hwnd, lp_class_name: *mut u16, n_max_count: i32) -> i32;
    }
    let mut buf = [0u16; 64];
    let n = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    if n <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

pub(super) unsafe fn picker_apply_theme(hwnd: Hwnd) {
    let dark = system_dark_mode();
    let (bg, text) = theme_colors(dark);
    uxtheme_apply_dark_mode(hwnd, dark, true);
    set_dark_titlebar(hwnd, dark);
    {
        let mut colors = THEME_COLORS.lock().unwrap();
        let mut b = THEME_BRUSH.lock().unwrap();
        if *b == 0 || *colors != (bg, text) {
            let new_brush = CreateSolidBrush(bg);
            if *b != 0 {
                DeleteObject(*b);
            }
            *b = new_brush;
            *colors = (bg, text);
        }
    }
    // バナーは地より一段明るい (ライトでは薄黄) 色で目立たせる
    let (banner_bg, banner_text) = if dark {
        (0x0038_3838, 0x00FF_FFFF)
    } else {
        (0x00CC_F2FF, 0x0000_0000) // #FFF2CC / 黒
    };
    {
        let mut colors = BANNER_COLORS.lock().unwrap();
        let mut b = BANNER_BRUSH.lock().unwrap();
        if *b == 0 || *colors != (banner_bg, banner_text) {
            let banner_brush = CreateSolidBrush(banner_bg);
            if *b != 0 {
                DeleteObject(*b);
            }
            *b = banner_brush;
            *colors = (banner_bg, banner_text);
        }
    }
    let theme_explorer = if dark { wide("DarkMode_Explorer") } else { wide("") };
    let theme_cfd = if dark { wide("DarkMode_CFD") } else { wide("") };
    let theme_items = if dark { wide("DarkMode_ItemsView") } else { wide("") };
    let mut all: Vec<Hwnd> = Vec::new();
    EnumChildWindows(hwnd, theme_collect_child as *const () as usize, &mut all as *mut Vec<Hwnd> as isize);
    for h in all {
        let id = GetDlgCtrlID(h);
        let cls = window_class_name(h);
        // ラジオボタンは DarkMode_Explorer で文字が黒くなるため除外 (#31)
        if dark
            && [
                ID_RADIO_SCREEN,
                ID_RADIO_WINDOW,
                ID_RADIO_REGION,
                ID_RADIO_MONITOR,
                ID_SET_AUTOSTART_USER,
                ID_SET_AUTOSTART_ADMIN,
            ]
            .contains(&id)
        {
            let empty = wide("");
            let _ = SetWindowTheme(hwnd_of(h), PCWSTR(empty.as_ptr()), PCWSTR(empty.as_ptr()));
        } else if cls.eq_ignore_ascii_case("ComboBox") {
            // ComboBox 本体は DarkMode_CFD、ドロップダウン (ComboLBox) は DarkMode_Explorer (#30)
            uxtheme_apply_dark_mode(h, dark, false);
            let _ = SetWindowTheme(hwnd_of(h), PCWSTR(theme_cfd.as_ptr()), PCWSTR::null());
            let mut cbi = windows::Win32::UI::Controls::COMBOBOXINFO {
                cbSize: std::mem::size_of::<windows::Win32::UI::Controls::COMBOBOXINFO>() as u32,
                ..Default::default()
            };
            if windows::Win32::UI::Controls::GetComboBoxInfo(hwnd_of(h), &mut cbi).is_ok() {
                let lb = cbi.hwndList.0 as Hwnd;
                if lb != 0 {
                    uxtheme_apply_dark_mode(lb, dark, false);
                    let _ = SetWindowTheme(hwnd_of(lb), PCWSTR(theme_explorer.as_ptr()), PCWSTR::null());
                }
            }
        } else if cls.eq_ignore_ascii_case("SysListView32") {
            // ListView は WM_CTLCOLOR* を見ないので色とヘッダーテーマを直接送る (#30, #33)
            uxtheme_apply_dark_mode(h, dark, false);
            let _ = SetWindowTheme(hwnd_of(h), PCWSTR(theme_explorer.as_ptr()), PCWSTR::null());
            SendMessageW(h, 0x1001, 0, bg as isize); // LVM_SETBKCOLOR
            SendMessageW(h, 0x1026, 0, bg as isize); // LVM_SETTEXTBKCOLOR
            SendMessageW(h, 0x1024, 0, text as isize); // LVM_SETTEXTCOLOR
            let hdr = SendMessageW(h, 0x101F, 0, 0); // LVM_GETHEADER
            if hdr != 0 {
                uxtheme_apply_dark_mode(hdr, dark, false);
                let _ = SetWindowTheme(hwnd_of(hdr), PCWSTR(theme_items.as_ptr()), PCWSTR::null());
            }
        } else {
            uxtheme_apply_dark_mode(h, dark, false);
            let _ = SetWindowTheme(hwnd_of(h), PCWSTR(theme_explorer.as_ptr()), PCWSTR::null());
        }
        InvalidateRect(h, std::ptr::null(), 1);
    }
    for id in [ID_NAMED_TOKEN_COPY] {
        let h = GetDlgItem(hwnd, id);
        if h != 0 {
            apply_icon_font(h, 16);
        }
    }
    InvalidateRect(hwnd, std::ptr::null(), 1);
}

/// 指定コントロールに Segoe Fluent Icons フォントを設定する。
pub(super) unsafe fn apply_icon_font(ctrl: Hwnd, size_px: i32) {
    let f = CreateFontW(
        -px(size_px),
        0,
        0,
        0,
        400,
        0,
        0,
        0,
        1,
        0,
        0,
        0,
        0,
        wide("Segoe Fluent Icons").as_ptr(),
    );
    SendMessageW(ctrl, WM_SETFONT, f as usize, 1);
}

pub(super) const CB_GETLBTEXT: u32 = 0x0148;
pub(super) const CB_GETLBTEXTLEN: u32 = 0x0149;
pub(super) const CB_SETITEMHEIGHT: u32 = 0x0153;
pub(super) const CBS_OWNERDRAWFIXED: u32 = 0x0010;
pub(super) const CBS_HASSTRINGS: u32 = 0x0200;

pub(super) const LB_GETTEXT: u32 = 0x0189;
pub(super) const LB_GETTEXTLEN: u32 = 0x018A;
pub(super) const LB_SETITEMHEIGHT: u32 = 0x01A0;
pub(super) const LBS_OWNERDRAWFIXED: u32 = 0x0010;
pub(super) const LBS_HASSTRINGS: u32 = 0x0040;

/// ダークテーマでの選択中項目「白地に白文字」と白帯を防ぐため、
/// ComboBox / ListBox の項目をオーナードローで描く共通ヘルパー (#35)。
unsafe fn draw_ownerdraw_list_item(dis: &DrawItemStruct, msg_get_len: u32, msg_get_text: u32) {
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

    let len = SendMessageW(dis.hwnd_item, msg_get_len, dis.item_id as usize, 0);
    if len > 0 && len < 1024 {
        let mut buf = vec![0u16; len as usize + 1];
        let got = SendMessageW(
            dis.hwnd_item,
            msg_get_text,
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

/// オーナードロー ComboBox (`CBS_OWNERDRAWFIXED | CBS_HASSTRINGS`) の項目を描画する。
pub(super) unsafe fn draw_combobox_item(dis: &DrawItemStruct) {
    draw_ownerdraw_list_item(dis, CB_GETLBTEXTLEN, CB_GETLBTEXT);
}

/// オーナードロー ListBox (`LBS_OWNERDRAWFIXED | LBS_HASSTRINGS`) の項目を描画する。
pub(super) unsafe fn draw_listbox_item(dis: &DrawItemStruct) {
    draw_ownerdraw_list_item(dis, LB_GETTEXTLEN, LB_GETTEXT);
}
