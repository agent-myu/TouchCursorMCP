//! 物理キルスイッチ (F2) のホットキー文字列の解釈。
//! ini の kill_hotkey (例 "shift+f1") を
//! RegisterHotKey の (修飾キー, 仮想キーコード) へ変換する
//! 純粋ロジック。登録自体は picker 側が行う。

/// MOD_ALT
pub const MOD_ALT: u32 = 0x0001;
/// MOD_CONTROL
pub const MOD_CONTROL: u32 = 0x0002;
/// MOD_SHIFT
pub const MOD_SHIFT: u32 = 0x0004;
/// MOD_WIN
pub const MOD_WIN: u32 = 0x0008;
/// MOD_NOREPEAT (押しっぱなしで連発させない)
pub const MOD_NOREPEAT: u32 = 0x4000;

/// 既定のキルスイッチ。Shift+F1 はどのキーボードにもあり、
/// 通常の操作で押されることがほぼ無い (当初案の
/// Ctrl+Alt+Pause はノート PC に Pause キーが無くて没)。
/// ini で変えられる (空にすれば無効)
pub const DEFAULT_KILL_HOTKEY: &str = "shift+f1";

/// "shift+f1" 形式を (modifiers, vk) へ。空文字列は
/// None (無効)。修飾キーなしの単独キーや未知のキー名も
/// None (誤爆防止のため、最低 1 つの修飾キーを要求する)
pub fn parse_hotkey(s: &str) -> Option<(u32, u32)> {
    let s = s.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    let mut modifiers = MOD_NOREPEAT;
    let mut vk: Option<u32> = None;
    for part in s.split('+') {
        let part = part.trim();
        match part {
            "ctrl" | "control" => modifiers |= MOD_CONTROL,
            "alt" => modifiers |= MOD_ALT,
            "shift" => modifiers |= MOD_SHIFT,
            "win" | "super" => modifiers |= MOD_WIN,
            "" => return None,
            key => {
                if vk.is_some() {
                    return None;
                }
                vk = Some(vk_of(key)?);
            }
        }
    }
    // 修飾キーが 1 つも無い単独キーは受け付けない
    if modifiers == MOD_NOREPEAT {
        return None;
    }
    vk.map(|vk| (modifiers, vk))
}

fn vk_of(key: &str) -> Option<u32> {
    // 1 文字の英数字はそのまま VK コード
    let bytes = key.as_bytes();
    if bytes.len() == 1 && bytes[0].is_ascii_alphanumeric() {
        return Some(bytes[0].to_ascii_uppercase() as u32);
    }
    // F1..F24
    if let Some(n) = key.strip_prefix('f') {
        if let Ok(n) = n.parse::<u32>() {
            if (1..=24).contains(&n) {
                return Some(0x70 + n - 1); // VK_F1 = 0x70
            }
        }
        return None;
    }
    Some(match key {
        "pause" => 0x13,       // VK_PAUSE
        "esc" | "escape" => 0x1B,
        "space" => 0x20,
        "tab" => 0x09,
        "enter" | "return" => 0x0D,
        "backspace" => 0x08,
        "delete" | "del" => 0x2E,
        "insert" | "ins" => 0x2D,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" | "pgup" => 0x21,
        "pagedown" | "pgdn" => 0x22,
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        "scrolllock" => 0x91,
        "numlock" => 0x90,
        "capslock" => 0x14,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_default() {
        assert_eq!(
            parse_hotkey(DEFAULT_KILL_HOTKEY),
            Some((MOD_NOREPEAT | MOD_SHIFT, 0x70))
        );
    }

    #[test]
    fn parses_variants() {
        assert_eq!(
            parse_hotkey(" Ctrl + Shift + F9 "),
            Some((MOD_NOREPEAT | MOD_CONTROL | MOD_SHIFT, 0x78))
        );
        assert_eq!(
            parse_hotkey("win+q"),
            Some((MOD_NOREPEAT | MOD_WIN, b'Q' as u32))
        );
    }

    #[test]
    fn rejects_unsafe_or_unknown() {
        assert_eq!(parse_hotkey(""), None);
        assert_eq!(parse_hotkey("pause"), None); // 修飾キーなし
        assert_eq!(parse_hotkey("ctrl+alt"), None); // 本キーなし
        assert_eq!(parse_hotkey("ctrl+alt+banana"), None);
        assert_eq!(parse_hotkey("ctrl+a+b"), None);
        assert_eq!(parse_hotkey("ctrl++a"), None);
    }
}
