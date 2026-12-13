//! HTTP リクエストヘッダのパース (httparse ベースの純粋関数)。
//!
//! server.rs がソケットから読み足しながら呼ぶ前提:
//! 入力がまだ揃っていない場合は `HeadParse::Partial` を返し、
//! 呼び出し側が上限の範囲で読み足して再パースする。
//! `Complete` の `consumed` はヘッダ部分のバイト数で、入力の
//! それ以降は本文の先頭として呼び出し側が引き継ぐ (捨てない)。

/// ヘッダ数の上限 (server.rs 側の行数上限 MAX_HEADER_LINES と
/// 一致させること。server.rs 側に const assert がある)
pub const MAX_HEADERS: usize = 100;

/// パース済みのリクエストヘッダ
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestHead {
    pub method: String,
    pub path: String,
    /// (名前は小文字化、値は前後の空白を除去済み)
    pub headers: Vec<(String, String)>,
    pub content_length: usize,
}

/// パース失敗の理由
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeadError {
    /// 構文エラー (不正なリクエスト行・ヘッダ行、数値でない
    /// Content-Length など)
    BadRequest,
    /// ヘッダ数が上限を超えた
    TooManyHeaders,
    /// Transfer-Encoding が付いている (対応しないので拒否)
    TransferEncoding,
    /// Content-Length が複数あり、値が食い違う
    ConflictingContentLength,
}

/// パース結果
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeadParse {
    /// ヘッダが揃った。`consumed` はヘッダ部分のバイト数で、
    /// 入力の `consumed` 以降は本文の先頭
    Complete { head: RequestHead, consumed: usize },
    /// まだ入力が足りない (呼び出し側が読み足して再試行する)
    Partial,
}

/// バッファ内の HTTP リクエストヘッダをパースする。
/// バッファにはヘッダ以降 (本文の先頭) が含まれていてもよく、
/// その分は `consumed` で切り分けて返す
pub fn parse_request_head(raw: &[u8]) -> Result<HeadParse, HeadError> {
    let mut slots: [httparse::Header; MAX_HEADERS] = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut req = httparse::Request::new(&mut slots);
    let consumed = match req.parse(raw) {
        Ok(httparse::Status::Complete(n)) => n,
        Ok(httparse::Status::Partial) => return Ok(HeadParse::Partial),
        Err(httparse::Error::TooManyHeaders) => return Err(HeadError::TooManyHeaders),
        Err(_) => return Err(HeadError::BadRequest),
    };
    let method = req.method.unwrap_or("").to_string();
    let path = req.path.unwrap_or("").to_string();
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut content_length: Option<usize> = None;
    for h in req.headers.iter() {
        let name = h.name.to_ascii_lowercase();
        let value = String::from_utf8_lossy(h.value).trim().to_string();
        if name == "transfer-encoding" {
            return Err(HeadError::TransferEncoding);
        }
        if name == "content-length" {
            // RFC 9110 の Content-Length は数字のみ (1*DIGIT)。
            // usize::parse は先頭の '+' も通してしまうので、
            // パース前に数字だけの並びかを確認する
            if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err(HeadError::BadRequest);
            }
            let n: usize = value.parse().map_err(|_| HeadError::BadRequest)?;
            match content_length {
                None => content_length = Some(n),
                Some(prev) if prev == n => {}
                Some(_) => return Err(HeadError::ConflictingContentLength),
            }
        }
        headers.push((name, value));
    }
    Ok(HeadParse::Complete {
        head: RequestHead {
            method,
            path,
            headers,
            content_length: content_length.unwrap_or(0),
        },
        consumed,
    })
}

/// 改行で終わっている行の中に `max_line_bytes` を超える行が
/// あるか。分割受信の途中判定用: 末尾の未完成の断片はまだ
/// 伸びる可能性があるので対象にせず、総量キャップ側で抑える
pub fn has_overlong_line(buf: &[u8], max_line_bytes: usize) -> bool {
    let mut start = 0usize;
    for (i, &b) in buf.iter().enumerate() {
        if b == b'\n' {
            if i + 1 - start > max_line_bytes {
                return true;
            }
            start = i + 1;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn complete(raw: &[u8]) -> (RequestHead, usize) {
        match parse_request_head(raw) {
            Ok(HeadParse::Complete { head, consumed }) => (head, consumed),
            other => panic!("expected Complete, got {:?}", other),
        }
    }

    #[test]
    fn normal_request_with_body_prefix() {
        // ヘッダ直後に本文が同じバッファに続いているケース:
        // consumed で切り分けられ、残りが本文の先頭として残る
        let raw = b"POST /mcp HTTP/1.1\r\nHost: example\r\nContent-Length: 5\r\nX-Test: a\r\n\r\nhello";
        let (head, consumed) = complete(raw);
        assert_eq!(head.method, "POST");
        assert_eq!(head.path, "/mcp");
        assert_eq!(head.content_length, 5);
        assert_eq!(&raw[consumed..], b"hello");
        assert!(head
            .headers
            .iter()
            .any(|(k, v)| k == "x-test" && v == "a"));
    }

    #[test]
    fn split_input_is_partial_until_complete() {
        // ヘッダが途中で分割されて届くケース: 揃うまでは
        // Partial、最後まで来たら Complete になる
        let full = b"GET /health HTTP/1.1\r\nHost: example\r\n\r\n";
        for cut in [1, 10, 20, full.len() - 1] {
            assert_eq!(
                parse_request_head(&full[..cut]),
                Ok(HeadParse::Partial),
                "cut={}",
                cut
            );
        }
        let (head, consumed) = complete(full);
        assert_eq!(head.method, "GET");
        assert_eq!(head.path, "/health");
        assert_eq!(head.content_length, 0);
        assert_eq!(consumed, full.len());
    }

    #[test]
    fn duplicate_content_length_same_value_is_ok() {
        let raw = b"POST /mcp HTTP/1.1\r\nContent-Length: 5\r\nContent-Length: 5\r\n\r\n";
        let (head, _) = complete(raw);
        assert_eq!(head.content_length, 5);
    }

    #[test]
    fn duplicate_content_length_conflict_is_rejected() {
        let raw = b"POST /mcp HTTP/1.1\r\nContent-Length: 5\r\nContent-Length: 7\r\n\r\n";
        assert_eq!(
            parse_request_head(raw),
            Err(HeadError::ConflictingContentLength)
        );
    }

    #[test]
    fn transfer_encoding_is_rejected() {
        let raw = b"POST /mcp HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n";
        assert_eq!(
            parse_request_head(raw),
            Err(HeadError::TransferEncoding)
        );
    }

    #[test]
    fn too_many_headers_is_rejected() {
        let mut raw = b"POST /mcp HTTP/1.1\r\n".to_vec();
        for i in 0..=MAX_HEADERS {
            raw.extend_from_slice(format!("X-H{}: v\r\n", i).as_bytes());
        }
        raw.extend_from_slice(b"\r\n");
        assert_eq!(parse_request_head(&raw), Err(HeadError::TooManyHeaders));
    }

    #[test]
    fn invalid_content_length_is_bad_request() {
        let raw = b"POST /mcp HTTP/1.1\r\nContent-Length: abc\r\n\r\n";
        assert_eq!(parse_request_head(raw), Err(HeadError::BadRequest));
    }

    #[test]
    fn content_length_with_plus_sign_is_rejected() {
        // usize::parse は "+5" を通すが、RFC 9110 は数字のみ
        let raw = b"POST /mcp HTTP/1.1\r\nContent-Length: +5\r\n\r\n";
        assert_eq!(parse_request_head(raw), Err(HeadError::BadRequest));
    }

    #[test]
    fn exactly_max_headers_is_ok() {
        // 上限ちょうど (100 件) は通ること。超過の拒否は
        // too_many_headers_is_rejected 側で確認している
        let mut raw = b"POST /mcp HTTP/1.1\r\n".to_vec();
        for i in 0..MAX_HEADERS {
            raw.extend_from_slice(format!("X-H{}: v\r\n", i).as_bytes());
        }
        raw.extend_from_slice(b"\r\n");
        let (head, _) = complete(&raw);
        assert_eq!(head.headers.len(), MAX_HEADERS);
    }

    #[test]
    fn empty_input_is_partial() {
        assert_eq!(parse_request_head(b""), Ok(HeadParse::Partial));
    }

    #[test]
    fn garbage_request_line_is_bad_request() {
        let raw = b"\xff\xfe\x00garbage\r\n\r\n";
        assert_eq!(parse_request_head(raw), Err(HeadError::BadRequest));
    }

    #[test]
    fn overlong_line_detection() {
        let long = vec![b'a'; 9000];
        let mut with_nl = long.clone();
        with_nl.push(b'\n');
        assert!(has_overlong_line(&with_nl, 8192));
        // 改行が来ていない断片は未完成として判定しない
        assert!(!has_overlong_line(&long, 8192));
        assert!(!has_overlong_line(b"short\r\nlines\r\n", 8192));
    }
}
