use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::error::HttpError;
use crate::limits::Limits;
use crate::sink::Header;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BodyKind {
    None,
    ContentLength(u64),
    Chunked,
    CloseDelimited,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RedirectTarget {
    pub status: u16,
    pub location: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResponseHead {
    pub status: u16,
    pub headers: Vec<Header>,
    pub framing: BodyKind,
    pub content_type: Option<String>,
    pub content_length: Option<u64>,
    pub content_encoding: Option<String>,
}

enum DecoderState {
    Headers,
    FixedLength { remaining: u64 },
    Chunked(ChunkedState),
    CloseDelimited,
    Redirect,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChunkPhase {
    SizeLine,
    SizeLf,
    Data,
    DataCr,
    DataLf,
    TrailerLine,
    TrailerLf,
    Done,
}

struct ChunkedState {
    phase: ChunkPhase,
    line: Vec<u8>,
    remaining: u64,
    trailers: usize,
    trailer_bytes: usize,
}

impl ChunkedState {
    fn new() -> Self {
        Self {
            phase: ChunkPhase::SizeLine,
            line: Vec::new(),
            remaining: 0,
            trailers: 0,
            trailer_bytes: 0,
        }
    }
}

/// Incremental HTTP/1.x response decoder.
///
/// Header handling is strict (CRLF framing, no obs-fold, bounded header
/// counts/bytes). Body framing supports Content-Length, chunked transfer
/// coding (including trailers) and close-delimited bodies.
pub(crate) struct ResponseParser {
    max_header_bytes: usize,
    max_headers: usize,
    max_body_bytes: u64,
    max_chunk_line_bytes: usize,
    state: DecoderState,
    header_buf: Vec<u8>,
    header_bytes: usize,
    pending_head: Option<ResponseHead>,
    redirect: Option<RedirectTarget>,
    informational: bool,
    pending_body: Vec<u8>,
    body_bytes: u64,
    finished: bool,
}

impl ResponseParser {
    pub(crate) fn new(limits: &Limits) -> Self {
        Self {
            max_header_bytes: limits.max_header_bytes,
            max_headers: limits.max_headers,
            max_body_bytes: limits.max_body_bytes,
            max_chunk_line_bytes: limits.max_chunk_line_bytes,
            state: DecoderState::Headers,
            header_buf: Vec::new(),
            header_bytes: 0,
            pending_head: None,
            redirect: None,
            informational: false,
            pending_body: Vec::new(),
            body_bytes: 0,
            finished: false,
        }
    }

    pub(crate) fn feed(&mut self, input: &[u8]) -> Result<(), HttpError> {
        if self.finished || matches!(self.state, DecoderState::Redirect) {
            return Ok(());
        }
        let mut index = 0usize;
        while index < input.len() {
            let state = core::mem::replace(&mut self.state, DecoderState::Done);
            match state {
                DecoderState::Headers => {
                    self.state = DecoderState::Headers;
                    let byte = input[index];
                    index += 1;
                    self.header_buf.push(byte);
                    self.header_bytes = self
                        .header_bytes
                        .checked_add(1)
                        .ok_or(HttpError::HeaderTooLarge)?;
                    if self.header_bytes > self.max_header_bytes {
                        return Err(HttpError::HeaderTooLarge);
                    }
                    if self.header_buf.ends_with(b"\r\n\r\n") {
                        let block_len = self.header_buf.len() - 4;
                        let block = self.header_buf[..block_len].to_vec();
                        self.header_buf.clear();
                        self.handle_header_block(&block)?;
                    }
                }
                DecoderState::FixedLength { mut remaining } => {
                    let available = input.len() - index;
                    let take = available.min(remaining.min(usize::MAX as u64) as usize);
                    if take == 0 {
                        self.state = DecoderState::FixedLength { remaining };
                        continue;
                    }
                    if let Err(error) = self.append_body(&input[index..index + take]) {
                        self.state = DecoderState::FixedLength { remaining };
                        return Err(error);
                    }
                    index += take;
                    remaining -= take as u64;
                    if remaining == 0 {
                        self.state = DecoderState::Done;
                        self.finished = true;
                    } else {
                        self.state = DecoderState::FixedLength { remaining };
                    }
                }
                DecoderState::CloseDelimited => {
                    let result = self.append_body(&input[index..]);
                    self.state = DecoderState::CloseDelimited;
                    result?;
                    index = input.len();
                }
                DecoderState::Chunked(mut chunked) => {
                    let result = self.feed_chunked(&mut chunked, input, &mut index);
                    if chunked.phase == ChunkPhase::Done {
                        self.state = DecoderState::Done;
                    } else {
                        self.state = DecoderState::Chunked(chunked);
                    }
                    result?;
                }
                DecoderState::Redirect | DecoderState::Done => {
                    self.state = state;
                    break;
                }
            }
        }
        Ok(())
    }

    /// Notify end-of-stream from the transport. Returns an error if the
    /// response was truncated.
    pub(crate) fn eof(&mut self) -> Result<(), HttpError> {
        if self.finished {
            return Ok(());
        }
        match &mut self.state {
            DecoderState::Headers => Err(HttpError::Protocol(
                "connection closed before response headers".into(),
            )),
            DecoderState::FixedLength { remaining } if *remaining > 0 => Err(HttpError::Protocol(
                "connection closed before Content-Length was satisfied".into(),
            )),
            DecoderState::Chunked(chunked) => {
                if chunked.phase == ChunkPhase::Done {
                    self.finished = true;
                    Ok(())
                } else {
                    Err(HttpError::Protocol(
                        "connection closed inside chunked body".into(),
                    ))
                }
            }
            DecoderState::CloseDelimited => {
                self.state = DecoderState::Done;
                self.finished = true;
                Ok(())
            }
            DecoderState::Redirect | DecoderState::Done => Ok(()),
            DecoderState::FixedLength { .. } => Ok(()),
        }
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.finished
    }

    pub(crate) fn take_head(&mut self) -> Option<ResponseHead> {
        self.pending_head.take()
    }

    pub(crate) fn take_redirect(&mut self) -> Option<RedirectTarget> {
        self.redirect.take()
    }

    #[cfg(test)]
    fn is_redirect_state(&self) -> bool {
        matches!(self.state, DecoderState::Redirect)
    }

    pub(crate) fn take_body(&mut self) -> Vec<u8> {
        core::mem::take(&mut self.pending_body)
    }

    pub(crate) fn take_informational(&mut self) -> bool {
        let value = self.informational;
        self.informational = false;
        value
    }

    pub(crate) fn body_bytes(&self) -> u64 {
        self.body_bytes
    }

    fn append_body(&mut self, chunk: &[u8]) -> Result<(), HttpError> {
        let new_total = self
            .body_bytes
            .checked_add(chunk.len() as u64)
            .ok_or(HttpError::BodyTooLarge {
                limit: self.max_body_bytes,
            })?;
        if new_total > self.max_body_bytes {
            return Err(HttpError::BodyTooLarge {
                limit: self.max_body_bytes,
            });
        }
        self.body_bytes = new_total;
        self.pending_body.extend_from_slice(chunk);
        Ok(())
    }

    fn handle_header_block(&mut self, block: &[u8]) -> Result<(), HttpError> {
        let parsed = parse_header_block(block, self.max_headers)?;
        if parsed.status >= 100 && parsed.status < 200 {
            if parsed.status == 101 {
                return Err(HttpError::Protocol(
                    "101 Switching Protocols is not supported".into(),
                ));
            }
            self.informational = true;
            return Ok(());
        }
        if matches!(parsed.status, 301 | 302 | 303 | 307 | 308) {
            if let Some(location) = parsed.header("location") {
                let location = location.trim();
                if !location.is_empty() {
                    self.redirect = Some(RedirectTarget {
                        status: parsed.status,
                        location: location.to_string(),
                    });
                    self.state = DecoderState::Redirect;
                    return Ok(());
                }
            }
        }

        let mut transfer_encoding: Option<&str> = None;
        let mut content_length_values = 0usize;
        let mut content_length: Option<u64> = None;
        for header in &parsed.headers {
            if header.name == "transfer-encoding" {
                if transfer_encoding.is_some() {
                    return Err(HttpError::Protocol(
                        "multiple Transfer-Encoding headers".into(),
                    ));
                }
                transfer_encoding = Some(header.value.as_str());
            } else if header.name == "content-length" {
                content_length_values += 1;
                if content_length_values > 1 {
                    return Err(HttpError::Protocol(
                        "multiple Content-Length headers".into(),
                    ));
                }
                let value = header.value.trim();
                if value.is_empty()
                    || value.contains(',')
                    || !value.bytes().all(|b| b.is_ascii_digit())
                {
                    return Err(HttpError::Protocol("invalid Content-Length".into()));
                }
                let parsed_len: u64 = value
                    .parse()
                    .map_err(|_| HttpError::Protocol("Content-Length overflow".into()))?;
                content_length = Some(parsed_len);
            }
        }

        let no_body_status = parsed.status == 204 || parsed.status == 304;
        let framing = if no_body_status {
            BodyKind::None
        } else if let Some(te) = transfer_encoding {
            if content_length.is_some() {
                return Err(HttpError::Protocol(
                    "both Transfer-Encoding and Content-Length present".into(),
                ));
            }
            let te = te.trim();
            if !te.eq_ignore_ascii_case("chunked") {
                return Err(HttpError::Protocol(
                    "unsupported Transfer-Encoding (only chunked is accepted)".into(),
                ));
            }
            BodyKind::Chunked
        } else if let Some(length) = content_length {
            if length > self.max_body_bytes {
                return Err(HttpError::BodyTooLarge {
                    limit: self.max_body_bytes,
                });
            }
            if length == 0 {
                BodyKind::None
            } else {
                BodyKind::ContentLength(length)
            }
        } else {
            BodyKind::CloseDelimited
        };

        let content_type = parsed.header("content-type").map(str::to_string);
        let content_encoding = parsed.header("content-encoding").map(str::to_string);
        let head = ResponseHead {
            status: parsed.status,
            headers: parsed.headers,
            framing,
            content_type,
            content_length,
            content_encoding,
        };
        self.pending_head = Some(head);
        self.state = match framing {
            BodyKind::None => {
                self.finished = true;
                DecoderState::Done
            }
            BodyKind::ContentLength(length) => DecoderState::FixedLength { remaining: length },
            BodyKind::Chunked => DecoderState::Chunked(ChunkedState::new()),
            BodyKind::CloseDelimited => DecoderState::CloseDelimited,
        };
        Ok(())
    }

    fn feed_chunked(
        &mut self,
        chunked: &mut ChunkedState,
        input: &[u8],
        index: &mut usize,
    ) -> Result<(), HttpError> {
        while *index < input.len() && chunked.phase != ChunkPhase::Done {
            match chunked.phase {
                ChunkPhase::Data => {
                    let available = input.len() - *index;
                    let take = available.min(chunked.remaining.min(usize::MAX as u64) as usize);
                    if take == 0 {
                        break;
                    }
                    self.append_body(&input[*index..*index + take])?;
                    *index += take;
                    chunked.remaining -= take as u64;
                    if chunked.remaining == 0 {
                        chunked.phase = ChunkPhase::DataCr;
                    }
                }
                ChunkPhase::DataCr => {
                    let byte = input[*index];
                    *index += 1;
                    if byte != b'\r' {
                        return Err(HttpError::Protocol(
                            "missing CRLF after chunk data".into(),
                        ));
                    }
                    chunked.phase = ChunkPhase::DataLf;
                }
                ChunkPhase::DataLf => {
                    let byte = input[*index];
                    *index += 1;
                    if byte != b'\n' {
                        return Err(HttpError::Protocol(
                            "missing LF after chunk data".into(),
                        ));
                    }
                    chunked.line.clear();
                    chunked.phase = ChunkPhase::SizeLine;
                }
                ChunkPhase::SizeLf | ChunkPhase::TrailerLf => {
                    let byte = input[*index];
                    *index += 1;
                    if byte != b'\n' {
                        return Err(HttpError::Protocol(
                            "bare CR in chunked framing".into(),
                        ));
                    }
                    let line = core::mem::take(&mut chunked.line);
                    match chunked.phase {
                        ChunkPhase::SizeLf => {
                            let size = parse_chunk_size(&line)?;
                            if self
                                .body_bytes
                                .checked_add(size)
                                .is_none_or(|total| total > self.max_body_bytes)
                            {
                                return Err(HttpError::BodyTooLarge {
                                    limit: self.max_body_bytes,
                                });
                            }
                            if size == 0 {
                                chunked.phase = ChunkPhase::TrailerLine;
                            } else {
                                chunked.remaining = size;
                                chunked.phase = ChunkPhase::Data;
                            }
                        }
                        ChunkPhase::TrailerLf => {
                            if line.is_empty() {
                                chunked.phase = ChunkPhase::Done;
                                self.state = DecoderState::Done;
                                self.finished = true;
                            } else {
                                validate_trailer(
                                    &line,
                                    chunked.trailers,
                                    chunked.trailer_bytes,
                                    self.max_headers,
                                    self.max_header_bytes,
                                )?;
                                chunked.trailers += 1;
                                chunked.trailer_bytes += line.len() + 2;
                                chunked.phase = ChunkPhase::TrailerLine;
                            }
                        }
                        _ => {}
                    }
                }
                ChunkPhase::SizeLine | ChunkPhase::TrailerLine => {
                    let byte = input[*index];
                    *index += 1;
                    if byte == b'\n' {
                        return Err(HttpError::Protocol(
                            "bare LF in chunked framing".into(),
                        ));
                    }
                    if byte == b'\r' {
                        chunked.phase = if chunked.phase == ChunkPhase::SizeLine {
                            ChunkPhase::SizeLf
                        } else {
                            ChunkPhase::TrailerLf
                        };
                        continue;
                    }
                    if byte < 0x20 || byte == 0x7f {
                        return Err(HttpError::Protocol(
                            "control byte in chunk line".into(),
                        ));
                    }
                    let limit = if chunked.phase == ChunkPhase::SizeLine {
                        self.max_chunk_line_bytes
                    } else {
                        self.max_header_bytes
                    };
                    if chunked.line.len() >= limit {
                        return Err(if chunked.phase == ChunkPhase::SizeLine {
                            HttpError::Protocol("chunk-size line too long".into())
                        } else {
                            HttpError::HeaderTooLarge
                        });
                    }
                    chunked.line.push(byte);
                }
                ChunkPhase::Done => break,
            }
        }
        Ok(())
    }
}

struct ParsedHeaderBlock {
    status: u16,
    headers: Vec<Header>,
}

impl ParsedHeaderBlock {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|header| header.name == name)
            .map(|header| header.value.as_str())
    }
}

fn parse_header_block(block: &[u8], max_headers: usize) -> Result<ParsedHeaderBlock, HttpError> {
    if block.is_empty() {
        return Err(HttpError::Protocol("empty response header".into()));
    }
    let mut lines = split_crlf(block)?;
    let status_line = lines
        .next()
        .ok_or_else(|| HttpError::Protocol("missing status line".into()))?;
    let status = parse_status_line(status_line)?;
    let mut headers = Vec::new();
    for line in lines {
        if headers.len() >= max_headers {
            return Err(HttpError::HeaderTooLarge);
        }
        headers.push(parse_header_line(line)?);
    }
    Ok(ParsedHeaderBlock { status, headers })
}

fn split_crlf(block: &[u8]) -> Result<impl Iterator<Item = &[u8]>, HttpError> {
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < block.len() {
        if block[i] == b'\r' {
            if i + 1 >= block.len() || block[i + 1] != b'\n' {
                return Err(HttpError::Protocol("bare CR in header block".into()));
            }
            lines.push(&block[start..i]);
            i += 2;
            start = i;
        } else if block[i] == b'\n' {
            return Err(HttpError::Protocol("bare LF in header block".into()));
        } else {
            i += 1;
        }
    }
    if start < block.len() {
        lines.push(&block[start..]);
    }
    Ok(lines.into_iter())
}

fn parse_status_line(line: &[u8]) -> Result<u16, HttpError> {
    let space = line
        .iter()
        .position(|&byte| byte == b' ')
        .ok_or_else(|| HttpError::Protocol("malformed status line".into()))?;
    let version = &line[..space];
    if version != b"HTTP/1.1" && version != b"HTTP/1.0" {
        return Err(HttpError::Protocol("unsupported HTTP version".into()));
    }
    let rest = &line[space + 1..];
    if rest.len() < 3
        || !rest[..3].iter().all(|b| b.is_ascii_digit())
        || (rest.len() > 3 && rest[3] != b' ')
    {
        return Err(HttpError::Protocol("malformed status code".into()));
    }
    // RFC 9110 allows obs-text (0x80..=0xFF) in the reason phrase; only
    // reject controls. Parsing the version/status bytes first keeps a
    // Latin-1 reason phrase from failing an otherwise valid response.
    if rest.iter().any(|&b| (b < 0x20 && b != b'\t') || b == 0x7f) {
        return Err(HttpError::Protocol(
            "control byte in status line".into(),
        ));
    }
    let status = u16::from(rest[0] - b'0') * 100
        + u16::from(rest[1] - b'0') * 10
        + u16::from(rest[2] - b'0');
    if !(100..=999).contains(&status) {
        return Err(HttpError::Protocol("status code out of range".into()));
    }
    Ok(status)
}

fn parse_header_line(line: &[u8]) -> Result<Header, HttpError> {
    if line.is_empty() {
        return Err(HttpError::Protocol("empty header line".into()));
    }
    if line[0] == b' ' || line[0] == b'\t' {
        return Err(HttpError::Protocol("obsolete header folding is rejected".into()));
    }
    let colon = line
        .iter()
        .position(|&b| b == b':')
        .ok_or_else(|| HttpError::Protocol("header without colon".into()))?;
    let name_bytes = &line[..colon];
    if name_bytes.is_empty() || !name_bytes.iter().all(|&b| is_token_char(b)) {
        return Err(HttpError::Protocol("invalid header name".into()));
    }
    let value_bytes = &line[colon + 1..];
    if value_bytes
        .iter()
        .any(|&b| (b < 0x20 && b != b'\t') || b == 0x7f)
    {
        return Err(HttpError::Protocol("control byte in header value".into()));
    }
    let start = value_bytes
        .iter()
        .position(|&b| b != b' ' && b != b'\t')
        .unwrap_or(value_bytes.len());
    let end = value_bytes
        .iter()
        .rposition(|&b| b != b' ' && b != b'\t')
        .map(|index| index + 1)
        .unwrap_or(start);
    let name = core::str::from_utf8(name_bytes)
        .map_err(|_| HttpError::Protocol("invalid header name".into()))?
        .to_ascii_lowercase();
    let value = decode_header_value(&value_bytes[start..end]);
    Ok(Header { name, value })
}

fn decode_header_value(bytes: &[u8]) -> String {
    match core::str::from_utf8(bytes) {
        Ok(value) => value.to_string(),
        Err(_) => bytes.iter().map(|&b| b as char).collect(),
    }
}

fn is_token_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' | b'^'
                | b'_' | b'`' | b'|' | b'~'
        )
}

fn parse_chunk_size(line: &[u8]) -> Result<u64, HttpError> {
    if line.is_empty() {
        return Err(HttpError::Protocol("empty chunk size".into()));
    }
    let size_part = line
        .split(|&b| b == b';')
        .next()
        .ok_or_else(|| HttpError::Protocol("empty chunk size".into()))?;
    if size_part.is_empty() || size_part.len() > 16 {
        return Err(HttpError::Protocol("invalid chunk size".into()));
    }
    let mut value = 0u64;
    for &byte in size_part {
        let digit = match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            b'A'..=b'F' => byte - b'A' + 10,
            _ => return Err(HttpError::Protocol("invalid hex in chunk size".into())),
        };
        value = value
            .checked_mul(16)
            .and_then(|v| v.checked_add(digit as u64))
            .ok_or_else(|| HttpError::Protocol("chunk size overflow".into()))?;
    }
    Ok(value)
}

fn validate_trailer(
    line: &[u8],
    trailers: usize,
    trailer_bytes: usize,
    max_headers: usize,
    max_header_bytes: usize,
) -> Result<(), HttpError> {
    if trailers >= max_headers {
        return Err(HttpError::HeaderTooLarge);
    }
    if trailer_bytes.saturating_add(line.len() + 2) > max_header_bytes {
        return Err(HttpError::HeaderTooLarge);
    }
    let header = parse_header_line(line)?;
    if header.name == "content-length" || header.name == "transfer-encoding" || header.name == "host" {
        return Err(HttpError::Protocol("forbidden trailer header".into()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::Limits;

    fn test_limits() -> Limits {
        Limits {
            max_body_bytes: 32,
            max_header_bytes: 256,
            max_headers: 8,
            ..Limits::default()
        }
        .clamped()
    }

    #[test]
    fn parses_content_length_in_pieces() {
        let mut parser = ResponseParser::new(&test_limits());
        parser
            .feed(b"HTTP/1.1 200 OK\r\nContent-Le")
            .unwrap();
        assert!(parser.take_head().is_none());
        parser
            .feed(b"ngth: 5\r\nContent-Type: text/plain\r\n\r\nhel")
            .unwrap();
        let head = parser.take_head().unwrap();
        assert_eq!(head.status, 200);
        assert_eq!(head.framing, BodyKind::ContentLength(5));
        assert_eq!(head.content_type.as_deref(), Some("text/plain"));
        assert_eq!(parser.take_body(), b"hel");
        assert!(!parser.is_finished());
        parser.feed(b"lo").unwrap();
        assert_eq!(parser.take_body(), b"lo");
        assert!(parser.is_finished());
    }

    #[test]
    fn decodes_chunked_body_and_trailers_byte_by_byte() {
        let mut parser = ResponseParser::new(&test_limits());
        let response = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4;ext=1\r\nWiki\r\n5\r\npedia\r\n0\r\nX-Check: yes\r\n\r\n";
        for byte in response {
            parser.feed(core::slice::from_ref(byte)).unwrap();
        }
        let head = parser.take_head().unwrap();
        assert_eq!(head.framing, BodyKind::Chunked);
        assert_eq!(parser.take_body(), b"Wikipedia");
        assert!(parser.is_finished());
    }

    #[test]
    fn close_delimited_finishes_at_eof() {
        let mut parser = ResponseParser::new(&test_limits());
        parser
            .feed(b"HTTP/1.0 200 OK\r\n\r\nhello")
            .unwrap();
        assert_eq!(parser.take_body(), b"hello");
        assert!(!parser.is_finished());
        parser.eof().unwrap();
        assert!(parser.is_finished());
    }

    #[test]
    fn tolerates_obs_text_in_reason_phrase_without_losing_strict_framing() {
        let mut parser = ResponseParser::new(&test_limits());
        parser
            .feed(b"HTTP/1.1 200 OK\xe9\r\nContent-Length: 0\r\n\r\n")
            .unwrap();
        let head = parser.take_head().expect("final response head");
        assert_eq!(head.status, 200);
        assert_eq!(head.framing, BodyKind::None);
        assert!(parser.is_finished());

        let mut malformed = ResponseParser::new(&test_limits());
        assert_eq!(
            malformed.feed(b"HTTP/1.1 20\x00 OK\r\nContent-Length: 0\r\n\r\n"),
            Err(HttpError::Protocol("malformed status code".into()))
        );
        let mut bare_lf = ResponseParser::new(&test_limits());
        assert_eq!(
            bare_lf.feed(b"HTTP/1.1 200 OK\nX-Test: y\r\n\r\n"),
            Err(HttpError::Protocol("bare LF in header block".into()))
        );
    }

    #[test]
    fn reports_redirect_location() {
        let mut parser = ResponseParser::new(&test_limits());
        parser
            .feed(b"HTTP/1.1 302 Found\r\nLocation: /next\r\nContent-Length: 5\r\n\r\njunk")
            .unwrap();
        assert!(parser.is_redirect_state());
        let redirect = parser.take_redirect().unwrap();
        assert_eq!(redirect.status, 302);
        assert_eq!(redirect.location, "/next");
    }

    #[test]
    fn skips_informational_response() {
        let mut parser = ResponseParser::new(&test_limits());
        parser
            .feed(b"HTTP/1.1 103 Early Hints\r\nLink: </a.css>\r\n\r\n")
            .unwrap();
        assert!(parser.take_informational());
        assert!(parser.take_head().is_none());
        parser
            .feed(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
            .unwrap();
        assert_eq!(parser.take_head().unwrap().status, 200);
        assert!(parser.is_finished());
    }

    #[test]
    fn rejects_smuggling_and_oversize_inputs() {
        let mut p = ResponseParser::new(&test_limits());
        assert_eq!(
            p.feed(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"),
            Err(HttpError::Protocol(
                "both Transfer-Encoding and Content-Length present".into()
            ))
        );
        let mut p = ResponseParser::new(&test_limits());
        assert_eq!(
            p.feed(b"HTTP/1.1 200 OK\r\nContent-Length: 99\r\n\r\n"),
            Err(HttpError::BodyTooLarge { limit: 32 })
        );
        let mut p = ResponseParser::new(&test_limits());
        assert_eq!(
            p.feed(b"HTTP/1.1 200 OK\r\nBad Header: value\r\n\r\n"),
            Err(HttpError::Protocol("invalid header name".into()))
        );
        let mut p = ResponseParser::new(&test_limits());
        assert_eq!(
            p.feed(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n"),
            Err(HttpError::Protocol(
                "unsupported Transfer-Encoding (only chunked is accepted)".into()
            ))
        );
        let mut p = ResponseParser::new(&test_limits());
        assert_eq!(
            p.feed(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nabc"),
            Ok(())
        );
        assert!(p.eof().is_err());
    }

    #[test]
    fn enforces_chunk_limits() {
        let mut p = ResponseParser::new(&test_limits());
        assert_eq!(
            p.feed(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n40\r\n"),
            Err(HttpError::BodyTooLarge { limit: 32 })
        );
        let mut p = ResponseParser::new(&test_limits());
        assert!(p
            .feed(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWikiXTRA\r\n")
            .is_err());
    }
}
