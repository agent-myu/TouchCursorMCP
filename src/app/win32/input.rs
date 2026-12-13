//! 入力注入 (マウス・キーボード・IME 一時クローズ)。

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::Input::Ime::{ImmGetDefaultIMEWnd, IMC_SETOPENSTATUS};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC, MOUSEEVENTF_ABSOLUTE,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEEVENTF_WHEEL, MOUSEINPUT, MOUSE_EVENT_FLAGS, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetSystemMetrics, SendMessageTimeoutW, SM_CXSCREEN,
    SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    SMTO_ABORTIFHUNG, WHEEL_DELTA, WM_IME_CONTROL,
};

use super::window::{foreground_window, is_own_window};
use super::{hwnd_of, hwnd_value, Hwnd, Rect};

// ---------- 入力注入 ----------
// INPUT / MOUSEINPUT / KEYBDINPUT と MOUSEEVENTF_* / KEYEVENTF_*
// 定数は windows クレートのものを使う (INPUT 系はレイアウトが
// 厳密に決まっているため、手書き union の置き換え効果が大きい)

/// SendInput で全部のイベントを挿入する。戻り値 (実際に挿入された
/// 件数) を確認し、部分挿入なら残りを bounded にリトライする。
/// それでも全部入らなければ Err (呼び出し側のツールが失敗として
/// 応答できるように)。部分挿入に気づけないと、type_text の末尾の
/// 文字が黙って落ちるようなことが起きる (v0.4.2)
fn send(inputs: &[INPUT]) -> Result<(), String> {
    let size = std::mem::size_of::<INPUT>() as i32;
    let total = inputs.len();
    let mut rest = inputs;
    let mut retries = 0;
    while !rest.is_empty() {
        let inserted = unsafe { SendInput(rest, size) } as usize;
        if inserted >= rest.len() {
            return Ok(());
        }
        rest = &rest[inserted.min(rest.len())..];
        retries += 1;
        if retries > 3 {
            return Err(format!(
                "SendInput inserted only {} of {} events",
                total - rest.len(),
                total
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    Ok(())
}

fn mouse(flags: MOUSE_EVENT_FLAGS, x: i32, y: i32, data: u32) -> INPUT {
    // 絶対座標は仮想デスクトップ全体 (全モニタを包含する矩形)
    // を基準に正規化し、MOUSEEVENTF_VIRTUALDESK を付ける。
    // プライマリ画面基準だと、左・上に置いたサブモニタ
    // (負座標) へのクリックやドラッグがずれる。単一モニタ
    // では仮想画面 = プライマリ画面なので従来と一致する。
    // 演算は i64 (x * 65535 が i32 では溢れるため)
    let vs = virtual_screen_rect();
    let (vw, vh) = (vs.width() as i64, vs.height() as i64);
    let ax = if vw > 1 {
        (((x as i64 - vs.left as i64) * 65535 + vw / 2) / (vw - 1)) as i32
    } else {
        0
    };
    let ay = if vh > 1 {
        (((y as i64 - vs.top as i64) * 65535 + vh / 2) / (vh - 1)) as i32
    } else {
        0
    };
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: ax,
                dy: ay,
                mouseData: data,
                dwFlags: flags | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

pub fn screen_size() -> (i32, i32) {
    unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
}

/// 仮想画面全体の矩形 (全モニタを包含する矩形、物理ピクセル)。
/// 矩形選択オーバーレイを全モニタに広げるために使う
pub fn virtual_screen_rect() -> Rect {
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        Rect {
            left: x,
            top: y,
            right: x + GetSystemMetrics(SM_CXVIRTUALSCREEN),
            bottom: y + GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    }
}


pub fn mouse_move(x: i32, y: i32) -> Result<(), String> {
    send(&[mouse(MOUSEEVENTF_MOVE, x, y, 0)])
}

/// ボタン名から (押下, 離す) のマウスイベントフラグを引く
fn button_flags(button: &str) -> (MOUSE_EVENT_FLAGS, MOUSE_EVENT_FLAGS) {
    match button {
        "right" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        "middle" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        _ => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
    }
}

pub fn click(x: i32, y: i32, button: &str, double: bool) -> Result<(), String> {
    let (down, up) = button_flags(button);
    let once = [
        mouse(MOUSEEVENTF_MOVE, x, y, 0),
        mouse(down, x, y, 0),
        mouse(up, x, y, 0),
    ];
    send(&once)?;
    if double {
        std::thread::sleep(std::time::Duration::from_millis(60));
        send(&once)?;
    }
    Ok(())
}

/// ボタンを押したままにする (離すのは mouse_up)
pub fn mouse_down(x: i32, y: i32, button: &str) -> Result<(), String> {
    let (down, _) = button_flags(button);
    send(&[mouse(MOUSEEVENTF_MOVE, x, y, 0), mouse(down, x, y, 0)])
}

/// mouse_down で押したボタンを離す
pub fn mouse_up(x: i32, y: i32, button: &str) -> Result<(), String> {
    let (_, up) = button_flags(button);
    send(&[mouse(MOUSEEVENTF_MOVE, x, y, 0), mouse(up, x, y, 0)])
}

/// カーソルを動かさず、現在位置でボタンを離す (M-3)。
/// MOUSEEVENTF_MOVE も絶対座標フラグも付けないので、離す
/// 操作が範囲外へのカーソル移動を伴わない。共有停止時の
/// 自動解放と、範囲外 mouse_up の例外経路で使う
pub fn mouse_up_in_place(button: &str) -> Result<(), String> {
    let (_, up) = button_flags(button);
    send(&[INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: up,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }])
}

/// ドラッグ: 始点で押して、途中を刻みながら終点まで動かして離す。
/// 窓の移動・テキスト選択・ドラッグ&ドロップに使う。
/// 途中で失敗しても、押したボタンは必ず離す試みをしてから
/// エラーを返す (押されたまま残さない)
pub fn drag(x1: i32, y1: i32, x2: i32, y2: i32, button: &str) -> Result<(), String> {
    let (down, up) = button_flags(button);
    send(&[mouse(MOUSEEVENTF_MOVE, x1, y1, 0), mouse(down, x1, y1, 0)])?;
    // 補間は i64 で計算する (座標差 × steps が i32 で溢れない)
    let dist = ((x2 as i64 - x1 as i64).abs()).max((y2 as i64 - y1 as i64).abs());
    let steps = (dist / 24).clamp(4, 32);
    let mut result = Ok(());
    for i in 1..=steps {
        let x = (x1 as i64 + (x2 as i64 - x1 as i64) * i / steps) as i32;
        let y = (y1 as i64 + (y2 as i64 - y1 as i64) * i / steps) as i32;
        std::thread::sleep(std::time::Duration::from_millis(12));
        if let Err(e) = send(&[mouse(MOUSEEVENTF_MOVE, x, y, 0)]) {
            result = Err(e);
            break;
        }
    }
    let up_result = send(&[mouse(up, x2, y2, 0)]);
    result.and(up_result)
}

pub fn scroll(x: i32, y: i32, notches: i32) -> Result<(), String> {
    send(&[
        mouse(MOUSEEVENTF_MOVE, x, y, 0),
        mouse(
            MOUSEEVENTF_WHEEL,
            x,
            y,
            notches.saturating_mul(WHEEL_DELTA as i32) as u32,
        ),
    ])
}

fn key_event(vk: u16, scan: u16, up: bool, unicode: bool) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    if unicode {
        flags |= KEYEVENTF_UNICODE;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

// ---------- IME の一時クローズ (type_text 用) ----------

// IMC_GET* は windows クレートに収録がない (SET 系のみ) ため自前で持つ
const IMC_GETCONVERSIONMODE: usize = 0x0001;
const IMC_GETOPENSTATUS: usize = 0x0005;

/// IME 窓へ WM_IME_CONTROL を送り、応答値を返す。相手が応答しない
/// 場合に備えて SendMessageTimeoutW (2 秒) で送り、タイムアウトや
/// 失敗なら None (呼び出し側は「分からなかった」として続行する)
fn ime_control(ime_wnd: Hwnd, wparam: usize, lparam: isize) -> Option<isize> {
    unsafe {
        let mut result: usize = 0;
        let ok = SendMessageTimeoutW(
            hwnd_of(ime_wnd),
            WM_IME_CONTROL,
            WPARAM(wparam),
            LPARAM(lparam),
            SMTO_ABORTIFHUNG,
            2000,
            Some(&mut result),
        );
        if ok.0 == 0 {
            None
        } else {
            Some(result as isize)
        }
    }
}

/// フォアグラウンド窓に属する IME 窓。フォアグラウンド窓が無い、
/// または IME 窓が無い (IME を持たない窓) なら 0
fn foreground_ime_wnd() -> Hwnd {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return 0;
        }
        hwnd_value(ImmGetDefaultIMEWnd(fg))
    }
}

/// IME の状態の読み取り結果 (スナップショット)。読めなかった
/// 項目は None で、note に理由が入る。これは読み取り専用で、
/// IME の状態は一切変更しない (v0.4.3)
pub struct ImeStatus {
    /// IME が開いているか (IMC_GETOPENSTATUS)
    pub open: Option<bool>,
    /// 変換モードの生フラグ (IME_CMODE_*、IMC_GETCONVERSIONMODE)
    pub conversion_mode: Option<u32>,
    /// 読めなかった理由 (全部読めた場合は None)
    pub note: Option<String>,
}

/// フォアグラウンド窓の IME の状態を読む。IME 窓が無い窓
/// (コンソール窓など) や、IME 窓が応答しない場合は、エラーに
/// せず「読めなかった」として返す
pub fn ime_status() -> ImeStatus {
    let ime_wnd = foreground_ime_wnd();
    if ime_wnd == 0 {
        return ImeStatus {
            open: None,
            conversion_mode: None,
            note: Some("no IME window for the foreground window".into()),
        };
    }
    let open = ime_control(ime_wnd, IMC_GETOPENSTATUS, 0).map(|v| v != 0);
    let conversion_mode =
        ime_control(ime_wnd, IMC_GETCONVERSIONMODE, 0).map(|v| v as u32);
    let note = if open.is_none() || conversion_mode.is_none() {
        Some("the IME window did not respond".into())
    } else {
        None
    };
    ImeStatus {
        open,
        conversion_mode,
        note,
    }
}

/// Unicode 文字列をそのまま入力する。
///
/// 注入の前に対象窓の IME が開いていたら一時的に閉じ、注入後に
/// 元の開閉状態へ戻す。新しいメモ帳のような TSF 経由の窓では、
/// IME がひらがなモードで開いていると注入したカタカナが IME の
/// 未確定文字列として取り込まれ、ひらがなに変換されてしまう
/// (実機確認、v0.4.2)。IME の状態取得・変更に失敗しても注入は
/// 続行し、失敗の旨は note コールバックで呼び出し側 (ログ) へ
/// 伝える。自分が閉じた IME の復帰は、注入が失敗しても必ず試みる。
/// still_allowed が false になったら (共有停止) 即中断する
pub fn type_text(
    text: &str,
    note: &dyn Fn(&str),
    still_allowed: &dyn Fn() -> bool,
    own_foreground_allowed: &dyn Fn(i64) -> bool,
) -> Result<(), String> {
    // 自窓ガード (F14): 呼び出し側の確定チェック後に承認
    // ダイアログ等が前面へ出た場合も、自分の GUI へは打たない。
    // F15 の許可対象 (設定窓等) が前景のときだけ例外
    let fg = foreground_window();
    if is_own_window(fg) && !own_foreground_allowed(fg) {
        return Err(
            "the foreground window is the TouchCursorMCP window itself; no input was sent".into(),
        );
    }
    // --- IME を一時的に閉じる ---
    let ime_wnd = foreground_ime_wnd();
    let mut closed_by_us = false;
    if ime_wnd != 0 {
        match ime_control(ime_wnd, IMC_GETOPENSTATUS, 0) {
            Some(status) if status != 0 => {
                // 開いている: 閉じて、閉じたことを再確認できた場合
                // だけ「自分が閉じた」と記録する
                if ime_control(ime_wnd, IMC_SETOPENSTATUS as usize, 0).is_some() {
                    match ime_control(ime_wnd, IMC_GETOPENSTATUS, 0) {
                        Some(0) => closed_by_us = true,
                        Some(_) => {
                            note("type_text: IME is still open after the close attempt; typing anyway")
                        }
                        None => {
                            note("type_text: could not confirm the IME closed; typing anyway")
                        }
                    }
                } else {
                    note("type_text: could not close the IME; typing anyway");
                }
            }
            Some(_) => {} // 閉じている: 何もしない
            None => note("type_text: could not query the IME state; typing anyway"),
        }
    }

    // --- 1 文字ずつ (down+up の組) 送る ---
    // 全文を 1 回の SendInput にまとめると、受け側 (TSF/IME) が
    // 末尾を取りこぼすことがあった (実機で 9 文字中 8 文字に
    // なった)。文字間に 3ms 空ける: 75 文字でも 1 秒に収まる
    let mut result = Ok(());
    let mut first = true;
    let total = text.chars().count();
    let mut typed = 0usize;
    for ch in text.chars() {
        // 共有が止まったら即中断する (M-2)。IME の復帰は
        // 下の共通経路で必ず行われる
        if !still_allowed() {
            result = Err(format!(
                "type_text aborted: sharing stopped ({} of {} chars typed)",
                typed, total
            ));
            break;
        }
        // 入力中に自窓が前面へ出たら、残りを自分の GUI へ
        // 打ち込まないよう即中断する (F14。F15 の許可対象は例外)
        let fg = foreground_window();
        if is_own_window(fg) && !own_foreground_allowed(fg) {
            result = Err(format!(
                "type_text aborted: the TouchCursorMCP window came to the foreground ({} of {} chars typed)",
                typed, total
            ));
            break;
        }
        if !first {
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
        first = false;
        let mut buf = [0u16; 2];
        let mut inputs = Vec::with_capacity(4);
        for &unit in ch.encode_utf16(&mut buf).iter() {
            inputs.push(key_event(0, unit, false, true));
            inputs.push(key_event(0, unit, true, true));
        }
        if let Err(e) = send(&inputs) {
            result = Err(e);
            break;
        }
        typed += 1;
    }

    // --- 自分が閉じた IME を元に戻す (注入の成否によらず必ず) ---
    if closed_by_us {
        match ime_control(ime_wnd, IMC_SETOPENSTATUS as usize, 1) {
            Some(_) => {
                if let Some(0) = ime_control(ime_wnd, IMC_GETOPENSTATUS, 0) {
                    note("type_text: the IME did not reopen after typing");
                }
            }
            None => note("type_text: could not restore the IME state after typing"),
        }
    }
    result
}

const VK_KANJI: u16 = 0x19;

/// key_combo でスキャンコードを付けるのは半角/全角
/// (VK_KANJI) だけ。このキーは TSF／キーボードレイアウト層が
/// スキャンコードで処理するため、scan=0 では IME が切り替わ
/// らないことがある。それ以外のキーは従来どおり scan=0 で
/// 送る (挙動を変えない)
fn scan_code_of(vk: u16) -> u16 {
    if vk == VK_KANJI {
        unsafe { MapVirtualKeyW(VK_KANJI as u32, MAPVK_VK_TO_VSC) as u16 }
    } else {
        0
    }
}

/// "ctrl+l" "enter" "alt+tab" のような指定を押す
pub fn key_combo(
    spec: &str,
    own_foreground_allowed: &dyn Fn(i64) -> bool,
) -> Result<(), String> {
    // 自窓ガード (F14): 確定チェック後に自窓が前面へ出た
    // 場合も、自分の GUI へはキーを送らない
    // (F15 の許可対象が前景のときだけ例外)
    let fg = foreground_window();
    if is_own_window(fg) && !own_foreground_allowed(fg) {
        return Err(
            "the foreground window is the TouchCursorMCP window itself; no input was sent".into(),
        );
    }
    let parts: Vec<&str> = spec.split('+').map(|p| p.trim()).collect();
    let (mods, main) = parts.split_at(parts.len().saturating_sub(1));
    let mut vks: Vec<u16> = Vec::new();
    for m in mods {
        vks.push(vk_of(m).ok_or_else(|| format!("unknown key: {}", m))?);
    }
    let main_vk = vk_of(main[0]).ok_or_else(|| format!("unknown key: {}", main[0]))?;
    let mut inputs: Vec<INPUT> = vks
        .iter()
        .map(|&vk| key_event(vk, scan_code_of(vk), false, false))
        .collect();
    inputs.push(key_event(main_vk, scan_code_of(main_vk), false, false));
    inputs.push(key_event(main_vk, scan_code_of(main_vk), true, false));
    for &vk in vks.iter().rev() {
        inputs.push(key_event(vk, scan_code_of(vk), true, false));
    }
    send(&inputs)
}

fn vk_of(name: &str) -> Option<u16> {
    let n = name.to_ascii_lowercase();
    let vk = match n.as_str() {
        "ctrl" | "control" => 0x11,
        "alt" => 0x12,
        "shift" => 0x10,
        "win" | "meta" | "cmd" => 0x5B,
        "enter" | "return" => 0x0D,
        "tab" => 0x09,
        "esc" | "escape" => 0x1B,
        "space" => 0x20,
        "backspace" | "back" => 0x08,
        "delete" | "del" => 0x2E,
        "insert" => 0x2D,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" => 0x21,
        "pagedown" => 0x22,
        "up" => 0x26,
        "down" => 0x28,
        "left" => 0x25,
        "right" => 0x27,
        "kanji" | "hankaku" | "ime" => 0x19,
        _ => {
            if n.len() == 1 {
                let c = n.as_bytes()[0];
                if c.is_ascii_alphanumeric() {
                    return Some(c.to_ascii_uppercase() as u16);
                }
                return None;
            }
            if let Some(rest) = n.strip_prefix('f') {
                if let Ok(num) = rest.parse::<u16>() {
                    if (1..=12).contains(&num) {
                        return Some(0x70 + num - 1);
                    }
                }
            }
            return None;
        }
    };
    Some(vk)
}

