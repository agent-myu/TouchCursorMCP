//! SSH の公開鍵方式と同じ発想の認証。
//! リクエストは X-Key-Id (公開鍵の base64) と X-Signature ヘッダで署名する。
//! 署名対象は "UNIX時刻 \n メソッド \n パス \n 本文のSHA-256(hex)"。

use base64::{engine::general_purpose::STANDARD, Engine};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use sha2::{Digest, Sha256};

pub fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    let mut out = String::with_capacity(64);
    for b in digest.iter() {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

pub fn parse_keys(list: &str) -> Vec<VerifyingKey> {
    list.split(',')
        .filter_map(|s| {
            let raw = STANDARD.decode(s.trim()).ok()?;
            let bytes: [u8; 32] = raw.try_into().ok()?;
            VerifyingKey::from_bytes(&bytes).ok()
        })
        .collect()
}

/// 署名を検証する。鍵が authorized_keys の中にあり、署名が正しく、
/// 時刻が ±120 秒以内なら true
pub fn verify(
    keys: &[VerifyingKey],
    key_b64: &str,
    sig_b64: &str,
    timestamp: i64,
    method: &str,
    path: &str,
    body: &[u8],
    now: i64,
) -> bool {
    if (now - timestamp).abs() > 120 {
        return false;
    }
    let Ok(key_raw) = STANDARD.decode(key_b64.trim()) else {
        return false;
    };
    let Ok(key_bytes): Result<[u8; 32], _> = key_raw.try_into() else {
        return false;
    };
    let Some(key) = keys.iter().find(|k| k.to_bytes() == key_bytes) else {
        return false;
    };
    let Ok(sig_raw) = STANDARD.decode(sig_b64.trim()) else {
        return false;
    };
    let Ok(sig_bytes): Result<[u8; 64], _> = sig_raw.try_into() else {
        return false;
    };
    let payload = format!("{}\n{}\n{}\n{}", timestamp, method, path, sha256_hex(body));
    key.verify(payload.as_bytes(), &Signature::from_bytes(&sig_bytes))
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    #[test]
    fn sign_and_verify_roundtrip() {
        let signing = SigningKey::from_bytes(&[7u8; 32]);
        let key_b64 = STANDARD.encode(signing.verifying_key().to_bytes());
        let keys = parse_keys(&key_b64);
        assert_eq!(keys.len(), 1);
        let body = b"{\"hello\":1}";
        let ts = 1_700_000_000i64;
        let payload = format!("{}\nPOST\n/mcp\n{}", ts, sha256_hex(body));
        let sig = signing.sign(payload.as_bytes());
        let sig_b64 = STANDARD.encode(sig.to_bytes());
        assert!(verify(&keys, &key_b64, &sig_b64, ts, "POST", "/mcp", body, ts + 10));
        // 時刻が古いと拒否
        assert!(!verify(&keys, &key_b64, &sig_b64, ts, "POST", "/mcp", body, ts + 1000));
        // 違う本文は拒否
        assert!(!verify(&keys, &key_b64, &sig_b64, ts, "POST", "/mcp", b"{}", ts));
    }

    #[test]
    fn sign_helper_roundtrip() {
        let seed = [3u8; 32];
        let body = b"{\"x\":2}";
        let ts = 1_700_000_100i64;
        let (pub_b64, sig_b64) = sign(&seed, ts, "POST", "/mcp", body);
        let keys = parse_keys(&pub_b64);
        assert!(verify(&keys, &pub_b64, &sig_b64, ts, "POST", "/mcp", body, ts + 5));
    }
}

/// 秘密の seed から署名を作る (mcp-call クライアント用)。
/// 戻り値は (公開鍵の base64, 署名の base64)
pub fn sign(seed: &[u8; 32], timestamp: i64, method: &str, path: &str, body: &[u8]) -> (String, String) {
    let signing = SigningKey::from_bytes(seed);
    let pub_b64 = STANDARD.encode(signing.verifying_key().to_bytes());
    let payload = format!("{}\n{}\n{}\n{}", timestamp, method, path, sha256_hex(body));
    let sig = signing.sign(payload.as_bytes());
    (pub_b64, STANDARD.encode(sig.to_bytes()))
}
