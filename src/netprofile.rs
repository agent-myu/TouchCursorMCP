//! 待ち受け口 (リスナー) のプロファイルと、公開口のゲート。
//!
//! 玄関ごとに「bind 先 / ゲート要否 / ペアリング可否」を宣言的な
//! プロファイルとして持ち、後段の処理 (署名認証・ツール実行) は
//! 全部共通にする、という分割のための部品。プロファイル自体は
//! 起動時に ini から組み立てられ、実行中は変わらない。
//!
//! - 標準口 (tailnet 口): ini の bind / port、ゲートなし、
//!   ペアリング可 (従来どおり)
//! - 公開口: 127.0.0.1 bind (Tailscale Funnel の転送先専用)、
//!   ゲート必須、ペアリング不可

use crate::auth;

/// 1 つの待ち受け口の方針
#[derive(Clone, Debug, PartialEq)]
pub struct ListenerProfile {
    /// ログ表示用の名前 ("main" / "public")
    pub name: &'static str,
    /// bind するアドレス
    pub bind: String,
    /// 待ち受けポート
    pub port: u16,
    /// ゲートトークンの提示を必須にするか (公開口のみ)
    pub gate_required: bool,
    /// この口からペアリング申請 (pair_request / pair_status) を
    /// 受け付けるか
    pub allow_pairing: bool,
}

impl ListenerProfile {
    /// 標準口 (従来の待ち受け)
    pub fn main(bind: &str, port: u16) -> ListenerProfile {
        ListenerProfile {
            name: "main",
            bind: bind.to_string(),
            port,
            gate_required: false,
            allow_pairing: true,
        }
    }

    /// 公開口 (Funnel の転送先。ループバックにだけ bind し、
    /// ゲートを通ったものだけを後段へ進める)
    pub fn public(port: u16) -> ListenerProfile {
        ListenerProfile {
            name: "public",
            bind: "127.0.0.1".to_string(),
            port,
            gate_required: true,
            allow_pairing: false,
        }
    }
}

/// 公開口の既定ポート
pub const DEFAULT_PUBLIC_PORT: u16 = 8378;

/// ini の public_enabled の解釈 ("1" のときだけ有効)
pub fn parse_public_enabled(value: &str) -> bool {
    value.trim() == "1"
}

/// ini の public_port の解釈。1..=65535 に収まらない値は
/// 既定ポートに倒す (0 は「未設定」の意味で使いたいので
/// ここでは既定に寄せる。有効/無効は public_enabled が担う)
pub fn parse_public_port(value: &str) -> u16 {
    match value.trim().parse::<u32>() {
        Ok(n) if (1..=65535).contains(&n) => n as u16,
        _ => DEFAULT_PUBLIC_PORT,
    }
}

/// ゲートトークンの保存形式 (SHA-256 の hex)。ini にはこの
/// ハッシュだけを置き、トークンそのものは保存しない
pub fn hash_gate_token(token: &str) -> String {
    auth::sha256_hex(token.as_bytes())
}

/// 提示されたゲートトークンが保存済みハッシュと合うか。
/// ハッシュ同士を定数時間で比べる (タイミングで桁を
/// 漏らさないため)。保存ハッシュが空 (未発行) なら
/// 何を提示されても合わない
pub fn gate_token_matches(presented: &str, stored_hash: &str) -> bool {
    if stored_hash.is_empty() || presented.is_empty() {
        return false;
    }
    let digest = hash_gate_token(presented);
    let (a, b) = (digest.as_bytes(), stored_hash.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    // subtle の ConstantTimeEq で定数時間比較する (自前の XOR
    // 累積ループだと、コンパイラ最適化で定数時間性が崩れる
    // 余地を排除できないため)
    use subtle::ConstantTimeEq;
    a.ct_eq(b).into()
}

/// ゲートトークンの新規発行 (OS の乱数 24 バイトを hex 化
/// した 48 文字)。乱数が取れなければ None
pub fn generate_gate_token() -> Option<String> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).ok()?;
    let mut out = String::with_capacity(48);
    for b in bytes {
        out.push_str(&format!("{:02x}", b));
    }
    Some(out)
}

/// ペアリング要求の表示名 (クライアント申告) のサニタイズ
/// (M-5)。承認ダイアログとログに出るため、制御文字・改行と
/// Unicode BiDi 制御文字 (表示順を偽装して承認を誤らせる
/// 手口) を取り除く。日本語などの通常の文字は残す
pub fn sanitize_display_name(s: &str, max_chars: usize) -> String {
    s.chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(
                    c,
                    '\u{200E}' | '\u{200F}' // LRM / RLM
                    | '\u{202A}'..='\u{202E}' // 埋め込み・上書き
                    | '\u{2066}'..='\u{2069}' // 分離
                )
        })
        .take(max_chars)
        .collect()
}

/// 未検証の文字列をログへ出す前のサニタイズ。印字可能 ASCII
/// (0x20..=0x7E) 以外は '?' に置き換え、`max_chars` 文字で
/// 切る。制御文字によるログ汚染と、巨大な入力による
/// ログフラッドを防ぐためのもの
pub fn sanitize_for_log(s: &str, max_chars: usize) -> String {
    s.chars()
        .take(max_chars)
        .map(|c| {
            if (' '..='~').contains(&c) {
                c
            } else {
                '?'
            }
        })
        .collect()
}

/// リクエスト全体の絶対締切までの残り時間 (H-1: Slowloris
/// 対策)。締切を過ぎている、または残りが 0 なら None で、
/// 呼び出し側は接続を打ち切る。残りがある場合はそれを
/// 次の read のタイムアウトに設定することで、少しずつ
/// 送り続ける接続でも総受信時間が締切を超えない
pub fn deadline_remaining(
    deadline: std::time::Instant,
    now: std::time::Instant,
) -> Option<std::time::Duration> {
    match deadline.checked_duration_since(now) {
        Some(remain) if !remain.is_zero() => Some(remain),
        _ => None,
    }
}

/// ゲート拒否ログのレート制限の窓 (秒)
pub const GATE_LOG_WINDOW_SECS: u64 = 60;

/// ゲート拒否 1 件に対するログ方針
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GateLogEvent {
    /// 窓の最初の 1 件: 詳細をそのまま出す
    First,
    /// 窓の中の 2 件目以降: 出さずに数だけ増やす
    Suppressed,
    /// 窓が切り替わった: 前の窓で抑えた件数 (この値に今回の
    /// 1 件を足したものが窓内の総数になる)
    Summary(u32),
}

/// ゲート拒否ログのレート制限。インターネット側からの
/// 連続アクセスでログが埋まらないよう、窓ごとに詳細は
/// 最初の 1 件だけ出し、残りは件数サマリにまとめる
pub struct GateRefusalLog {
    window_start: Option<u64>,
    suppressed: u32,
}

impl GateRefusalLog {
    pub const fn new() -> Self {
        GateRefusalLog {
            window_start: None,
            suppressed: 0,
        }
    }

    /// 拒否が 1 件起きたことを記録し、ログ方針を返す。
    /// `now_secs` は UNIX 時刻 (秒)
    pub fn on_refusal(&mut self, now_secs: u64) -> GateLogEvent {
        match self.window_start {
            Some(start) if now_secs < start + GATE_LOG_WINDOW_SECS => {
                self.suppressed += 1;
                GateLogEvent::Suppressed
            }
            Some(_) => {
                // 窓が切り替わる。抑えた件数を返して新しい窓を始める
                let n = self.suppressed;
                self.window_start = Some(now_secs);
                self.suppressed = 0;
                if n == 0 {
                    GateLogEvent::First
                } else {
                    GateLogEvent::Summary(n)
                }
            }
            None => {
                self.window_start = Some(now_secs);
                self.suppressed = 0;
                GateLogEvent::First
            }
        }
    }
}

impl Default for GateRefusalLog {
    fn default() -> Self {
        Self::new()
    }
}


/// 待ち受け IP プルダウンの候補。0.0.0.0 (全インターフェース) と
/// 127.0.0.1 (ローカルのみ) を先頭に置き、この PC の実 IPv4
/// (LAN / Tailscale の 100.x 等) を続ける。現在値が候補に無ければ
/// 末尾へ足して、選択表示が空にならないようにする。
pub fn bind_candidates(current: &str) -> Vec<String> {
    let mut found: Vec<std::net::Ipv4Addr> = Vec::new();
    if let Ok(host) = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")) {
        use std::net::ToSocketAddrs;
        if let Ok(addrs) = (host.as_str(), 0).to_socket_addrs() {
            for a in addrs {
                if let std::net::IpAddr::V4(v4) = a.ip() {
                    found.push(v4);
                }
            }
        }
    }
    filter_bind_candidates(found.into_iter(), current)
}

/// 候補の整形 (純粋関数): ループバックとリンクローカルを除き、
/// 重複を消して既定2件の後ろへ並べる。
pub fn filter_bind_candidates(
    found: impl Iterator<Item = std::net::Ipv4Addr>,
    current: &str,
) -> Vec<String> {
    let mut out: Vec<String> = vec!["0.0.0.0".to_string(), "127.0.0.1".to_string()];
    for ip in found {
        if ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() {
            continue;
        }
        let s = ip.to_string();
        if !out.contains(&s) {
            out.push(s);
        }
    }
    let cur = current.trim();
    if !cur.is_empty() && !out.iter().any(|s| s == cur) {
        out.push(cur.to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_carry_the_port_policy() {
        let m = ListenerProfile::main("0.0.0.0", 8377);
        assert_eq!(m.bind, "0.0.0.0");
        assert_eq!(m.port, 8377);
        assert!(!m.gate_required);
        assert!(m.allow_pairing);
        let p = ListenerProfile::public(8378);
        assert_eq!(p.bind, "127.0.0.1");
        assert!(p.gate_required);
        assert!(!p.allow_pairing);
    }

    #[test]
    fn public_port_parsing() {
        assert_eq!(parse_public_port("8378"), 8378);
        assert_eq!(parse_public_port(" 443 "), 443);
        assert_eq!(parse_public_port("0"), DEFAULT_PUBLIC_PORT);
        assert_eq!(parse_public_port("65536"), DEFAULT_PUBLIC_PORT);
        assert_eq!(parse_public_port("abc"), DEFAULT_PUBLIC_PORT);
        assert_eq!(parse_public_port(""), DEFAULT_PUBLIC_PORT);
        assert!(parse_public_enabled("1"));
        assert!(!parse_public_enabled("0"));
        assert!(!parse_public_enabled(""));
    }

    #[test]
    fn sanitize_display_name_strips_controls_and_bidi() {
        assert_eq!(sanitize_display_name("myu の PC", 64), "myu の PC");
        assert_eq!(sanitize_display_name("a\r\nb\tc", 64), "abc");
        assert_eq!(
            sanitize_display_name("evil\u{202E}gpj.exe\u{2066}x\u{200F}", 64),
            "evilgpj.exex"
        );
        assert_eq!(sanitize_display_name("abcdef", 3), "abc");
        assert_eq!(sanitize_display_name("", 64), "");
    }

    #[test]
    fn sanitize_for_log_filters_and_truncates() {
        assert_eq!(sanitize_for_log("GET", 16), "GET");
        assert_eq!(sanitize_for_log("/mcp", 64), "/mcp");
        // 制御文字や非 ASCII は '?' になる
        assert_eq!(sanitize_for_log("a\r\nb\tc", 16), "a??b?c");
        assert_eq!(sanitize_for_log("あ", 16), "?");
        // 長さ上限で切れる
        assert_eq!(sanitize_for_log("abcdefghij", 4), "abcd");
        assert_eq!(sanitize_for_log("", 64), "");
    }

    #[test]
    fn gate_refusal_log_rate_limits_per_window() {
        let mut log = GateRefusalLog::new();
        // 窓の最初は詳細を出す
        assert_eq!(log.on_refusal(1000), GateLogEvent::First);
        // 窓の中は数えるだけ
        assert_eq!(log.on_refusal(1001), GateLogEvent::Suppressed);
        assert_eq!(log.on_refusal(1059), GateLogEvent::Suppressed);
        // 窓が切り替わると、抑えた 2 件がサマリで返る
        assert_eq!(log.on_refusal(1060), GateLogEvent::Summary(2));
        // 新しい窓も同じ動き
        assert_eq!(log.on_refusal(1061), GateLogEvent::Suppressed);
        assert_eq!(log.on_refusal(1120), GateLogEvent::Summary(1));
        // 抑えた件数が無い窓の切り替わりは First
        assert_eq!(log.on_refusal(1180), GateLogEvent::First);
    }

    #[test]
    fn gate_refusal_log_clock_rollback_stays_suppressed() {
        let mut log = GateRefusalLog::new();
        assert_eq!(log.on_refusal(1000), GateLogEvent::First);
        // 時刻が巻き戻っても (NTP 補正など) 窓内として抑え、
        // ログが噴き出さない。窓の起点も動かない
        assert_eq!(log.on_refusal(500), GateLogEvent::Suppressed);
        assert_eq!(log.on_refusal(0), GateLogEvent::Suppressed);
        // 起点 + 窓幅を過ぎれば通常どおりサマリで切り替わる
        assert_eq!(log.on_refusal(1060), GateLogEvent::Summary(2));
    }

    #[test]
    fn deadline_remaining_counts_down_to_none() {
        use std::time::{Duration, Instant};
        let start = Instant::now();
        let deadline = start + Duration::from_secs(10);
        assert_eq!(
            deadline_remaining(deadline, start),
            Some(Duration::from_secs(10))
        );
        assert_eq!(
            deadline_remaining(deadline, start + Duration::from_secs(9)),
            Some(Duration::from_secs(1))
        );
        // 締切ちょうど・過ぎた場合は None (打ち切り)
        assert_eq!(deadline_remaining(deadline, deadline), None);
        assert_eq!(
            deadline_remaining(deadline, deadline + Duration::from_secs(1)),
            None
        );
    }

    #[test]
    fn gate_token_round_trip() {
        let token = generate_gate_token().expect("random source");
        assert_eq!(token.len(), 48);
        let hash = hash_gate_token(&token);
        assert!(gate_token_matches(&token, &hash));
        assert!(!gate_token_matches("wrong-token", &hash));
        assert!(!gate_token_matches(&token, ""));
        assert!(!gate_token_matches("", &hash));
        // 別のトークンのハッシュとは合わない
        let other = generate_gate_token().expect("random source");
        assert!(!gate_token_matches(&token, &hash_gate_token(&other)));
        // 保存ハッシュの長さが不正 (切り詰め・伸長・非 hex)
        // なら、内容によらず合わない (フェイルクローズ)
        assert!(!gate_token_matches(&token, &hash[..63]));
        assert!(!gate_token_matches(&token, &format!("{}0", hash)));
        assert!(!gate_token_matches(&token, &"z".repeat(64)));
        assert!(!gate_token_matches(&token, "not-a-hash"));
    }

    #[test]
    fn bind_candidates_filter() {
        use std::net::Ipv4Addr;
        let found = [
            Ipv4Addr::new(192, 168, 1, 10),
            Ipv4Addr::new(127, 0, 0, 1),
            Ipv4Addr::new(169, 254, 1, 2),
            Ipv4Addr::new(100, 84, 222, 58),
            Ipv4Addr::new(192, 168, 1, 10),
        ];
        assert_eq!(
            filter_bind_candidates(found.into_iter(), "192.168.1.10"),
            vec!["0.0.0.0", "127.0.0.1", "192.168.1.10", "100.84.222.58"]
        );
        // 現在値が候補に無ければ末尾へ
        assert_eq!(
            filter_bind_candidates(std::iter::empty(), "10.0.0.5"),
            vec!["0.0.0.0", "127.0.0.1", "10.0.0.5"]
        );
    }
}
