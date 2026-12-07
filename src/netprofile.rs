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
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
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
    }
}
