//! 入力系ツールの 1 回あたり上限 (M-2)。
//!
//! type_text は 1 文字 3ms 空けて送るため、無制限だと 1 回の
//! 呼び出しが長時間 (1MB なら約 50 分) 入力し続ける。持ち主が
//! 共有を止めても止まらない、という状態を防ぐため、文字数
//! 上限と、共有停止時の即中断 (win32::type_text 側) を組み
//! 合わせる。batch も同様に op 数を縛る

/// type_text 1 回の最大文字数 (4000 文字で約 12 秒)
pub const TYPE_TEXT_MAX_CHARS: usize = 4000;

/// batch 1 回の最大 op 数
pub const BATCH_MAX_OPS: usize = 64;

/// type_text の文字数が上限内か。超えていればエラー文面を返す
pub fn check_type_text_len(text: &str) -> Result<(), String> {
    let n = text.chars().count();
    if n > TYPE_TEXT_MAX_CHARS {
        Err(format!(
            "type_text: text is too long ({} chars, limit {}); split it into smaller calls",
            n, TYPE_TEXT_MAX_CHARS
        ))
    } else {
        Ok(())
    }
}

/// batch の op 数が上限内か。超えていればエラー文面を返す
pub fn check_batch_len(ops_len: usize) -> Result<(), String> {
    if ops_len > BATCH_MAX_OPS {
        Err(format!(
            "batch: too many ops ({}, limit {}); split it into smaller calls",
            ops_len, BATCH_MAX_OPS
        ))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_text_len_boundary() {
        assert!(check_type_text_len("").is_ok());
        assert!(check_type_text_len(&"あ".repeat(TYPE_TEXT_MAX_CHARS)).is_ok());
        assert!(check_type_text_len(&"あ".repeat(TYPE_TEXT_MAX_CHARS + 1)).is_err());
        // 文字数で数える (バイト数ではない)
        assert!(check_type_text_len(&"a".repeat(TYPE_TEXT_MAX_CHARS)).is_ok());
    }

    #[test]
    fn batch_len_boundary() {
        assert!(check_batch_len(0).is_ok());
        assert!(check_batch_len(BATCH_MAX_OPS).is_ok());
        assert!(check_batch_len(BATCH_MAX_OPS + 1).is_err());
    }
}
