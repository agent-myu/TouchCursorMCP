//! wait_for ツールの待ち条件まわりの純粋ロジック (F3)。
//! 実際のポーリングは tools.rs 側が行い、ここは引数の
//! 解釈と上限の丸めだけを担う (テスト可能にするため)。

/// 待機上限の既定値 (ミリ秒)
pub const DEFAULT_TIMEOUT_MS: u64 = 5_000;
/// 待機上限の最大値 (ミリ秒)。HTTP の絶対締切 (H-1) は
/// 本文受信までで、ツール実行には掛からないが、クライアント
/// 側タイムアウト (mcp-call は 120 秒) との整合と、共有停止
/// への即応のため、ここで頭を押さえる
pub const MAX_TIMEOUT_MS: u64 = 15_000;
/// ポーリング間隔 (ミリ秒)
pub const POLL_INTERVAL_MS: u64 = 200;

/// 待ち条件: 窓が現れるまで / 消えるまで
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WaitState {
    Present,
    Gone,
}

/// state 引数を解釈する。省略時は Present (現れるまで)。
/// 知らない値は None (呼び出し側でエラーにする)
pub fn parse_state(s: Option<&str>) -> Option<WaitState> {
    match s {
        None | Some("present") => Some(WaitState::Present),
        Some("gone") => Some(WaitState::Gone),
        Some(_) => None,
    }
}

/// timeout_ms 引数を [0, MAX_TIMEOUT_MS] に丸める。
/// 省略・負値は既定値。0 は「1 回だけ確認して即返す」
pub fn clamp_timeout_ms(v: Option<i64>) -> u64 {
    match v {
        None => DEFAULT_TIMEOUT_MS,
        Some(n) if n < 0 => DEFAULT_TIMEOUT_MS,
        Some(n) => (n as u64).min(MAX_TIMEOUT_MS),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_defaults_to_present() {
        assert_eq!(parse_state(None), Some(WaitState::Present));
        assert_eq!(parse_state(Some("present")), Some(WaitState::Present));
        assert_eq!(parse_state(Some("gone")), Some(WaitState::Gone));
        assert_eq!(parse_state(Some("visible")), None);
        assert_eq!(parse_state(Some("")), None);
    }

    #[test]
    fn timeout_is_clamped() {
        assert_eq!(clamp_timeout_ms(None), DEFAULT_TIMEOUT_MS);
        assert_eq!(clamp_timeout_ms(Some(-1)), DEFAULT_TIMEOUT_MS);
        assert_eq!(clamp_timeout_ms(Some(0)), 0);
        assert_eq!(clamp_timeout_ms(Some(3_000)), 3_000);
        assert_eq!(clamp_timeout_ms(Some(60_000)), MAX_TIMEOUT_MS);
    }
}
