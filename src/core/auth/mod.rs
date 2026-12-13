//! SSH の公開鍵方式と同じ発想の認証。
//! リクエストは X-Key-Id (公開鍵の base64) と X-Signature ヘッダで署名する。
//! 署名対象は "UNIX時刻 \n メソッド \n パス \n 本文のSHA-256(hex)"。

pub mod authledger;

use base64::{engine::general_purpose::STANDARD, Engine};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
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

/// 公開鍵 1 つ分 (生 base64 / OpenSSH 行) を正規化して取り出す。
/// ペアリング要求の public_key の解釈に使う
pub fn parse_one_key(text: &str) -> Option<VerifyingKey> {
    parse_keys(text).into_iter().next()
}

/// 公開鍵のフィンガープリント (SHA-256 の先頭 8 バイトを hex 化した
/// 16 文字)。ペアリングダイアログや登録鍵一覧で、持ち主が「どの鍵か」を
/// 人の目で見分けるための短い識別子
pub fn fingerprint(key: &VerifyingKey) -> String {
    let digest = Sha256::digest(key.to_bytes());
    digest[..8].iter().map(|b| format!("{:02x}", b)).collect()
}

/// ペアリングコード (Bluetooth の numeric comparison と同じ発想)。
/// SHA-256(クライアント公開鍵 || クライアント nonce || サーバ nonce) の
/// 先頭 4 バイトをビッグエンディアンの u32 とし、1,000,000 で割った余りを
/// 6 桁ゼロ詰めで返す。両側が同じ入力から同じコードを出すので、持ち主は
/// 画面同士を見比べて「本当にその相手か」を確認できる
pub fn pairing_code(client_pub: &[u8; 32], client_nonce: &[u8; 16], server_nonce: &[u8; 16]) -> String {
    let mut h = Sha256::new();
    h.update(client_pub);
    h.update(client_nonce);
    h.update(server_nonce);
    let digest = h.finalize();
    let v = u32::from_be_bytes(digest[..4].try_into().unwrap());
    format!("{:06}", v % 1_000_000)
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
    // 終端マーカーが開始マーカーより前にあったら切り出し範囲が
    // 逆転してパニックするので、先に弾く
    if stop < start {
        return Err("not an OpenSSH private key".into());
    }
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
    // abs_diff を使う: (now - timestamp).abs() は timestamp が
    // i64::MIN 級の値だと減算がオーバーフローする (未認証の
    // 入力ヘッダなので、極端な値がそのまま届きうる)
    if now.abs_diff(timestamp) > 120 {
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
    // verify_strict: 小さい位数点や非正規な S を弾く厳格検証
    key.verify_strict(payload.as_bytes(), &Signature::from_bytes(&sig_bytes))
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
    fn openssh_private_key_with_reversed_markers_is_rejected() {
        // 終端マーカーが開始マーカーより前にある壊れた入力は、
        // パニックせずエラーで返ること
        let bad = "-----END OPENSSH PRIVATE KEY-----\nAAAA\n-----BEGIN OPENSSH PRIVATE KEY-----\n";
        assert!(parse_openssh_private_key(bad).is_err());
    }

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

    #[test]
    fn pairing_code_matches_reference() {
        // 参照実装 (Python hashlib) で計算した既知の値と一致すること。
        // 入力: 公開鍵 = 0..32, client nonce = [1;16], server nonce = [2;16]
        let mut pub_bytes = [0u8; 32];
        for (i, b) in pub_bytes.iter_mut().enumerate() {
            *b = i as u8;
        }
        let code = pairing_code(&pub_bytes, &[1u8; 16], &[2u8; 16]);
        assert_eq!(code, "460878");
        // 入力が変わればコードも変わる (順序も効く)
        assert_ne!(pairing_code(&pub_bytes, &[2u8; 16], &[1u8; 16]), code);
        assert_eq!(code.len(), 6);
    }

    #[test]
    fn fingerprint_is_stable_hex16() {
        let signing = SigningKey::from_bytes(&[7u8; 32]);
        let fp = fingerprint(&signing.verifying_key());
        assert_eq!(fp.len(), 16);
        assert!(fp.chars().all(|c| c.is_ascii_hexdigit()));
        // 同じ鍵なら同じ値、違う鍵なら違う値
        assert_eq!(fp, fingerprint(&signing.verifying_key()));
        let other = SigningKey::from_bytes(&[8u8; 32]);
        assert_ne!(fp, fingerprint(&other.verifying_key()));
    }

    #[test]
    fn parse_one_key_accepts_raw_and_openssh() {
        let signing = SigningKey::from_bytes(&[9u8; 32]);
        let raw = STANDARD.encode(signing.verifying_key().to_bytes());
        assert_eq!(parse_one_key(&raw).unwrap().to_bytes(), signing.verifying_key().to_bytes());
        assert_eq!(parse_one_key(TEST_PUB_LINE).unwrap().to_bytes(), parse_openssh_pubkey(TEST_PUB_LINE).unwrap().to_bytes());
        assert!(parse_one_key("not a key").is_none());
        assert!(parse_one_key("").is_none());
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
