//! JSONL and MCP share framing. A malformed line affects only that request.
use super::MAX_REQUEST;
use serde_json::Value;
use std::io::{self, BufRead, Read};

pub enum RequestLine {
    Message(Value),
    Invalid(serde_json::Error),
    TooLarge,
}

pub fn request_lines(input: impl BufRead) -> impl Iterator<Item = io::Result<RequestLine>> {
    bounded_lines(input, MAX_REQUEST)
}

fn bounded_lines(
    mut input: impl BufRead,
    limit: usize,
) -> impl Iterator<Item = io::Result<RequestLine>> {
    let mut bytes = Vec::new();
    std::iter::from_fn(move || {
        loop {
            // Allow a CRLF terminator even at the exact byte limit. Discard any
            // excess directly from the reader without growing the allocation.
            bytes.clear();
            let mut frame = Read::by_ref(&mut input).take(limit as u64 + 2);
            match frame.read_until(b'\n', &mut bytes) {
                Ok(0) => return None,
                Err(e) => return Some(Err(e)),
                Ok(_) => {}
            }
            if bytes.last() == Some(&b'\n') {
                bytes.pop();
                if bytes.last() == Some(&b'\r') {
                    bytes.pop();
                }
            } else if bytes.len() > limit
                && let Err(e) = input.skip_until(b'\n')
            {
                return Some(Err(e));
            }
            if bytes.len() > limit {
                return Some(Ok(RequestLine::TooLarge));
            }
            let body = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
            if body.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            return Some(Ok(match serde_json::from_slice(body) {
                Ok(request) => RequestLine::Message(request),
                Err(err) => RequestLine::Invalid(err),
            }));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufReader;

    #[test]
    fn framing_survives_oversize_and_non_utf8_lines() {
        let input = b" \n\xef\xbb\xbf{}\r\n123456789012345\n\xff\n[1]\n123456";
        let mut lines = bounded_lines(BufReader::with_capacity(2, &input[..]), 5);
        assert!(matches!(lines.next(), Some(Ok(RequestLine::Message(v))) if v.is_object()));
        assert!(matches!(lines.next(), Some(Ok(RequestLine::TooLarge))));
        assert!(matches!(lines.next(), Some(Ok(RequestLine::Invalid(_)))));
        assert!(matches!(lines.next(), Some(Ok(RequestLine::Message(v))) if v.is_array()));
        assert!(matches!(lines.next(), Some(Ok(RequestLine::TooLarge))));
        assert!(lines.next().is_none());
    }
}
