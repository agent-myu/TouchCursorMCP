//! IME 変換モードの復号（純粋ロジック）。
//!
//! TouchCursorMCP本体（win32）が WM_IME_CONTROL で読み取った生の変換
//! モードフラグを、人間可読な状態に直す。ここにあるのは読み取り
//! 結果の解釈だけで、IME の状態を変更する処理は無い（v0.4.3 は
//! 状態の読み取り専用）。

/// IME_CMODE_NATIVE: 母国語入力（日本語 IME では かな入力）が有効
pub const CMODE_NATIVE: u32 = 0x0001;
/// IME_CMODE_KATAKANA: カタカナ入力（NATIVE と併せて立つ）
pub const CMODE_KATAKANA: u32 = 0x0002;
/// IME_CMODE_FULLSHAPE: 全角
pub const CMODE_FULLSHAPE: u32 = 0x0008;

/// 変換モードの復号結果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConversionMode {
    /// かな入力が有効か（IME_CMODE_NATIVE）
    pub native: bool,
    /// カタカナ入力か（IME_CMODE_KATAKANA）
    pub katakana: bool,
    /// 全角か（IME_CMODE_FULLSHAPE）
    pub fullshape: bool,
}

impl ConversionMode {
    /// 代表値の名前: "hiragana" / "katakana" / "alphanumeric"。
    /// NATIVE が立っていなければ英字入力とみなす（MS-IME の
    /// 英字モードは NATIVE が落ちた状態として読める）
    pub fn mode_name(&self) -> &'static str {
        if self.native && self.katakana {
            "katakana"
        } else if self.native {
            "hiragana"
        } else {
            "alphanumeric"
        }
    }
}

/// 生の変換モードフラグ（IME_CMODE_*）を復号する
pub fn decode_conversion_mode(mode: u32) -> ConversionMode {
    ConversionMode {
        native: mode & CMODE_NATIVE != 0,
        katakana: mode & CMODE_KATAKANA != 0,
        fullshape: mode & CMODE_FULLSHAPE != 0,
    }
}

/// アクションログ併記用の短い表記を返す:
/// "open/hiragana" / "open/unknown" / "closed" / "unavailable"
pub fn describe(open: Option<bool>, conversion_mode: Option<u32>) -> String {
    match (open, conversion_mode) {
        (Some(true), Some(cm)) => {
            format!("open/{}", decode_conversion_mode(cm).mode_name())
        }
        (Some(true), None) => "open/unknown".to_string(),
        (Some(false), _) => "closed".to_string(),
        (None, _) => "unavailable".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // MS-IME のひらがなモードの実測値: NATIVE | FULLSHAPE | ROMAN
    const HIRAGANA: u32 = 0x0001 | 0x0008 | 0x0010;
    // カタカナモード: NATIVE | KATAKANA | FULLSHAPE | ROMAN
    const KATAKANA: u32 = 0x0001 | 0x0002 | 0x0008 | 0x0010;

    #[test]
    fn hiragana_mode_decodes() {
        let d = decode_conversion_mode(HIRAGANA);
        assert!(d.native);
        assert!(!d.katakana);
        assert!(d.fullshape);
        assert_eq!(d.mode_name(), "hiragana");
    }

    #[test]
    fn katakana_mode_decodes() {
        let d = decode_conversion_mode(KATAKANA);
        assert!(d.native);
        assert!(d.katakana);
        assert!(d.fullshape);
        assert_eq!(d.mode_name(), "katakana");
    }

    #[test]
    fn alphanumeric_modes_decode() {
        // 英字モード (半角): フラグなし
        let d = decode_conversion_mode(0);
        assert!(!d.native);
        assert!(!d.katakana);
        assert!(!d.fullshape);
        assert_eq!(d.mode_name(), "alphanumeric");
        // 全角英字: FULLSHAPE のみでも NATIVE が無ければ英字
        let d = decode_conversion_mode(CMODE_FULLSHAPE);
        assert!(!d.native);
        assert!(d.fullshape);
        assert_eq!(d.mode_name(), "alphanumeric");
    }

    #[test]
    fn native_without_fullshape_is_hiragana() {
        let d = decode_conversion_mode(CMODE_NATIVE);
        assert!(d.native);
        assert!(!d.fullshape);
        assert_eq!(d.mode_name(), "hiragana");
    }

    #[test]
    fn describe_formats_log_labels() {
        assert_eq!(describe(Some(true), Some(HIRAGANA)), "open/hiragana");
        assert_eq!(describe(Some(true), Some(KATAKANA)), "open/katakana");
        assert_eq!(describe(Some(true), Some(0)), "open/alphanumeric");
        assert_eq!(describe(Some(true), None), "open/unknown");
        assert_eq!(describe(Some(false), Some(HIRAGANA)), "closed");
        assert_eq!(describe(Some(false), None), "closed");
        assert_eq!(describe(None, None), "unavailable");
        assert_eq!(describe(None, Some(HIRAGANA)), "unavailable");
    }
}
