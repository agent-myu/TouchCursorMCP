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

/// 既定のピン留めホットキー (逆コールアウト)。キルスイッチ
/// (Shift+F1) の隣で覚えやすく、通常操作と被りにくい。
/// ini で変えられる (空にすれば無効)
pub const DEFAULT_PIN_HOTKEY: &str = "shift+f2";

/// 既定の範囲選択ホットキー。キルスイッチ／ピンの隣
/// (Shift+F3)。共有中は囲い直し、未共有時は選択して開始
pub const DEFAULT_REGION_HOTKEY: &str = "shift+f3";

/// 既定の「吹き出しをキャプチャに含める」切替ホットキー
/// (Shift+F4)
pub const DEFAULT_CAPTURE_HOTKEY: &str = "shift+f4";

/// 既定の「共有の設定を開く」ホットキー (Shift+F5)。
/// トレイ常駐で隠れた設定窓を呼び戻す
pub const DEFAULT_OPEN_HOTKEY: &str = "shift+f5";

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

/// (modifiers, vk) を ini 形式の文字列 ("shift+f1") へ戻す。
/// キー設定 UI で拾った組み合わせの保存用。名前の分からない
/// vk は None
pub fn format_hotkey(modifiers: u32, vk: u32) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    if modifiers & MOD_CONTROL != 0 {
        parts.push("ctrl");
    }
    if modifiers & MOD_ALT != 0 {
        parts.push("alt");
    }
    if modifiers & MOD_SHIFT != 0 {
        parts.push("shift");
    }
    if modifiers & MOD_WIN != 0 {
        parts.push("win");
    }
    if parts.is_empty() {
        return None;
    }
    let key = key_name(vk)?;
    parts.push(&key);
    Some(parts.join("+"))
}

/// ini 形式の文字列を表示用 ("Shift+F1") に整える。
/// 空・不正なら "（無効）"
pub fn display_hotkey(spec: &str) -> String {
    if parse_hotkey(spec).is_none() {
        return "（無効）".to_string();
    }
    spec.split('+')
        .map(|p| {
            let p = p.trim();
            match p {
                "ctrl" | "control" => "Ctrl".to_string(),
                "alt" => "Alt".to_string(),
                "shift" => "Shift".to_string(),
                "win" | "super" => "Win".to_string(),
                other => other.to_ascii_uppercase(),
            }
        })
        .collect::<Vec<_>>()
        .join("+")
}

fn key_name(vk: u32) -> Option<String> {
    if (0x41..=0x5A).contains(&vk) || (0x30..=0x39).contains(&vk) {
        return Some((vk as u8 as char).to_ascii_lowercase().to_string());
    }
    if (0x70..=0x87).contains(&vk) {
        return Some(format!("f{}", vk - 0x70 + 1));
    }
    Some(
        match vk {
            0x13 => "pause",
            0x1B => "esc",
            0x20 => "space",
            0x09 => "tab",
            0x0D => "enter",
            0x08 => "backspace",
            0x2E => "delete",
            0x2D => "insert",
            0x24 => "home",
            0x23 => "end",
            0x21 => "pageup",
            0x22 => "pagedown",
            0x25 => "left",
            0x26 => "up",
            0x27 => "right",
            0x28 => "down",
            0x91 => "scrolllock",
            0x90 => "numlock",
            0x14 => "capslock",
            _ => return None,
        }
        .to_string(),
    )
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
        assert_eq!(
            parse_hotkey(DEFAULT_PIN_HOTKEY),
            Some((MOD_NOREPEAT | MOD_SHIFT, 0x71))
        );
        assert_eq!(
            parse_hotkey(DEFAULT_REGION_HOTKEY),
            Some((MOD_NOREPEAT | MOD_SHIFT, 0x72))
        );
        assert_eq!(
            parse_hotkey(DEFAULT_CAPTURE_HOTKEY),
            Some((MOD_NOREPEAT | MOD_SHIFT, 0x73))
        );
        assert_eq!(
            parse_hotkey(DEFAULT_OPEN_HOTKEY),
            Some((MOD_NOREPEAT | MOD_SHIFT, 0x74))
        );
    }

    #[test]
    fn operation_center_defaults_are_distinct() {
        // 操作盤の既定キー (F1〜F5) は互いに競合しない
        let specs = [
            DEFAULT_KILL_HOTKEY,
            DEFAULT_PIN_HOTKEY,
            DEFAULT_REGION_HOTKEY,
            DEFAULT_CAPTURE_HOTKEY,
            DEFAULT_OPEN_HOTKEY,
        ];
        for (i, a) in specs.iter().enumerate() {
            for b in &specs[i + 1..] {
                assert_ne!(parse_hotkey(a), parse_hotkey(b));
            }
        }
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
    fn format_and_display_round_trip() {
        assert_eq!(
            format_hotkey(MOD_SHIFT, 0x70),
            Some("shift+f1".to_string())
        );
        assert_eq!(
            format_hotkey(MOD_CONTROL | MOD_ALT, 0x13),
            Some("ctrl+alt+pause".to_string())
        );
        assert_eq!(format_hotkey(0, 0x70), None);
        assert_eq!(format_hotkey(MOD_SHIFT, 0xFF), None);
        assert_eq!(display_hotkey("shift+f1"), "Shift+F1");
        assert_eq!(display_hotkey("ctrl+alt+pause"), "Ctrl+Alt+PAUSE");
        assert_eq!(display_hotkey(""), "（無効）");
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
