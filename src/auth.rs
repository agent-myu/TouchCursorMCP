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
            let s = s.trim();
            // 生の公開鍵 (32 バイトの base64)
            if let Ok(raw) = STANDARD.decode(s) {
                if let Ok(bytes) = <[u8; 32]>::try_from(raw.as_slice()) {
                    return VerifyingKey::from_bytes(&bytes).ok();
                }
            }
            // OpenSSH の公開鍵行 "ssh-ed25519 AAAA..." でも受け付ける
            parse_openssh_pubkey(s)
        })
        .collect()
}

// ---------- OpenSSH 形式 (鍵はそのまま使えるように) ----------

/// SSH の wire 形式 (u32 長 + 本体) を読む小さなリーダ
struct SshReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> SshReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        SshReader { buf, pos: 0 }
    }
    fn bytes(&mut self) -> Option<&'a [u8]> {
        if self.pos + 4 > self.buf.len() {
            return None;
        }
        let len = u32::from_be_bytes(self.buf[self.pos..self.pos + 4].try_into().ok()?) as usize;
        self.pos += 4;
        if self.pos + len > self.buf.len() {
            return None;
        }
        let out = &self.buf[self.pos..self.pos + len];
        self.pos += len;
        Some(out)
    }
    fn u32(&mut self) -> Option<u32> {
        if self.pos + 4 > self.buf.len() {
            return None;
        }
        let v = u32::from_be_bytes(self.buf[self.pos..self.pos + 4].try_into().ok()?);
        self.pos += 4;
        Some(v)
    }
}

/// OpenSSH の公開鍵 ("ssh-ed25519 AAAA..." の行、または blob の base64)
/// から Ed25519 公開鍵を取り出す
pub fn parse_openssh_pubkey(text: &str) -> Option<VerifyingKey> {
    let text = text.trim();
    let blob_b64 = if let Some(rest) = text.strip_prefix("ssh-ed25519 ") {
        rest.split_whitespace().next()?
    } else {
        text
    };
    let blob = STANDARD.decode(blob_b64).ok()?;
    let mut r = SshReader::new(&blob);
    if r.bytes()? != b"ssh-ed25519" {
        return None;
    }
    let key = r.bytes()?;
    let bytes: [u8; 32] = key.try_into().ok()?;
    VerifyingKey::from_bytes(&bytes).ok()
}

/// OpenSSH 秘密鍵 (PEM、暗号化なしの ssh-ed25519 のみ) から seed を取り出す。
/// パスフレーズ付き鍵は、鍵そのものに触らない ssh-agent 方式が本筋なので
/// ここでは扱わず、エラーで知らせる
pub fn parse_openssh_private_key(pem: &str) -> Result<[u8; 32], String> {
    let begin = "-----BEGIN OPENSSH PRIVATE KEY-----";
    let end = "-----END OPENSSH PRIVATE KEY-----";
    let start = pem.find(begin).ok_or("not an OpenSSH private key")? + begin.len();
    let stop = pem.find(end).ok_or("not an OpenSSH private key")?;
    let b64: String = pem[start..stop].chars().filter(|c| !c.is_whitespace()).collect();
    let raw = STANDARD.decode(b64).map_err(|_| "invalid base64 in key file")?;
    let magic = b"openssh-key-v1\0";
    if !raw.starts_with(magic) {
        return Err("not an OpenSSH private key".into());
    }
    let mut r = SshReader::new(&raw[magic.len()..]);
    let cipher = r.bytes().ok_or("truncated key file")?;
    if cipher != b"none" {
        return Err("encrypted OpenSSH keys are not supported yet (use an unencrypted key, or ssh-agent in the future)".into());
    }
    let _kdfname = r.bytes().ok_or("truncated key file")?;
    let _kdfoptions = r.bytes().ok_or("truncated key file")?;
    let nkeys = r.u32().ok_or("truncated key file")?;
    if nkeys != 1 {
        return Err("expected exactly one key".into());
    }
    let _pub_section = r.bytes().ok_or("truncated key file")?;
    let priv_section = r.bytes().ok_or("truncated key file")?;
    let mut p = SshReader::new(priv_section);
    let check1 = p.u32().ok_or("truncated key file")?;
    let check2 = p.u32().ok_or("truncated key file")?;
    if check1 != check2 {
        return Err("corrupt key file (checkints differ)".into());
    }
    if p.bytes().ok_or("truncated key file")? != b"ssh-ed25519" {
        return Err("only ssh-ed25519 keys are supported".into());
    }
    let _pub = p.bytes().ok_or("truncated key file")?;
    let privkey = p.bytes().ok_or("truncated key file")?;
    if privkey.len() != 64 {
        return Err("unexpected ed25519 private key length".into());
    }
    let seed: [u8; 32] = privkey[..32].try_into().unwrap();
    Ok(seed)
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

    // テスト専用の使い捨て鍵 (ssh-keygen で生成したもの)
    const TEST_PRIV: &str = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW\nQyNTUxOQAAACAIKWhDfq6GCuvQrvIALYTq/DWbeq5HMHCk2taAsLL8LAAAAJBqvSC5ar0g\nuQAAAAtzc2gtZWQyNTUxOQAAACAIKWhDfq6GCuvQrvIALYTq/DWbeq5HMHCk2taAsLL8LA\nAAAEC+ApogvqhWHSMfHi10eslXh2binyzcledUt+mDans/RAgpaEN+roYK69Cu8gAthOr8\nNZt6rkcwcKTa1oCwsvwsAAAAC3RjLW1jcC10ZXN0AQI=\n-----END OPENSSH PRIVATE KEY-----\n";
    const TEST_PUB_LINE: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAgpaEN+roYK69Cu8gAthOr8NZt6rkcwcKTa1oCwsvws tc-mcp-test";

    #[test]
    fn openssh_pubkey_line_parses() {
        let key = parse_openssh_pubkey(TEST_PUB_LINE).expect("pub line should parse");
        // ini の parse_keys でも同じ行を受け付ける
        let keys = parse_keys(TEST_PUB_LINE);
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].to_bytes(), key.to_bytes());
    }

    #[test]
    fn openssh_private_key_seed_matches_pubkey() {
        let seed = parse_openssh_private_key(TEST_PRIV).expect("priv key should parse");
        let signing = SigningKey::from_bytes(&seed);
        let from_pub = parse_openssh_pubkey(TEST_PUB_LINE).expect("pub");
        assert_eq!(signing.verifying_key().to_bytes(), from_pub.to_bytes());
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
