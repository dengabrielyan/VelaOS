use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::error::{AbortReason, SinkError};
use crate::url::Url;

/// One HTTP response header. Names are normalized to lowercase ASCII.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    pub name: String,
    pub value: String,
}

/// Metadata for a final (non-redirect, non-informational) HTTP response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResponseMeta {
    pub status: u16,
    pub url: Url,
    pub headers: Vec<Header>,
    pub content_type: Option<String>,
    pub content_length: Option<u64>,
    pub content_encoding: Option<String>,
    /// Number of decoded body bytes delivered to the sink.
    pub bytes: u64,
}

impl ResponseMeta {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|header| header.name.eq_ignore_ascii_case(name))
            .map(|header| header.value.as_str())
    }
}

/// Consumer for a response body streamed in bounded chunks.
///
/// `begin` is called once after a final response header is accepted.
/// `abort` is called at most once if the body does not complete; it must be
/// safe after a failed `begin`.
pub trait BodySink {
    fn begin(&mut self, meta: &ResponseMeta) -> Result<(), SinkError>;
    fn write(&mut self, chunk: &[u8]) -> Result<(), SinkError>;
    fn finish(&mut self, total: u64) -> Result<(), SinkError>;
    fn abort(&mut self, reason: AbortReason);
}

/// Bounded in-memory body sink, useful for HTML pages and host tests.
#[derive(Debug)]
pub struct MemorySink {
    max_bytes: usize,
    meta: Option<ResponseMeta>,
    data: Vec<u8>,
    finished: bool,
    aborted: bool,
}

impl MemorySink {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            meta: None,
            data: Vec::new(),
            finished: false,
            aborted: false,
        }
    }

    pub fn with_default_limit() -> Self {
        Self::new(1024 * 1024)
    }

    pub fn bytes(&self) -> &[u8] {
        &self.data
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.data
    }

    pub fn meta(&self) -> Option<&ResponseMeta> {
        self.meta.as_ref()
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    pub fn is_aborted(&self) -> bool {
        self.aborted
    }
}

impl BodySink for MemorySink {
    fn begin(&mut self, meta: &ResponseMeta) -> Result<(), SinkError> {
        if self.meta.is_some() {
            return Err(SinkError::Rejected("begin called twice".into()));
        }
        self.meta = Some(meta.clone());
        self.data.clear();
        self.finished = false;
        self.aborted = false;
        Ok(())
    }

    fn write(&mut self, chunk: &[u8]) -> Result<(), SinkError> {
        if self.meta.is_none() || self.aborted {
            return Err(SinkError::Rejected("write before begin".into()));
        }
        let new_len = self
            .data
            .len()
            .checked_add(chunk.len())
            .ok_or(SinkError::TooLarge)?;
        if new_len > self.max_bytes {
            return Err(SinkError::TooLarge);
        }
        self.data.extend_from_slice(chunk);
        Ok(())
    }

    fn finish(&mut self, total: u64) -> Result<(), SinkError> {
        if self.meta.is_none() || self.aborted {
            return Err(SinkError::Rejected("finish before begin".into()));
        }
        if let Some(meta) = self.meta.as_mut() {
            meta.bytes = total;
        }
        self.finished = true;
        Ok(())
    }

    fn abort(&mut self, _reason: AbortReason) {
        self.data.clear();
        self.aborted = true;
        self.finished = false;
    }
}

/// Completed download information returned by a [`DownloadFile`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadInfo {
    pub name: String,
    pub path: Option<String>,
    pub bytes: u64,
}

/// A destination file in guest `Downloads`, provided by the OS adapter.
pub trait Downloads {
    type File: DownloadFile;

    /// Create a new file under `Downloads` using `suggested_name`.
    /// The implementation resolves collisions without overwriting existing
    /// files and does not publish a partially written file as complete.
    fn create(
        &mut self,
        suggested_name: &str,
        expected_len: Option<u64>,
    ) -> Result<Self::File, SinkError>;
}

/// Incremental writer for one Downloads file.
pub trait DownloadFile {
    fn write(&mut self, chunk: &[u8]) -> Result<(), SinkError>;
    fn finish(self) -> Result<DownloadInfo, SinkError>
    where
        Self: Sized;
    fn abort(self)
    where
        Self: Sized;
}

/// `BodySink` that writes a download incrementally via [`Downloads`].
pub struct DownloadSink<'a, D: Downloads> {
    downloads: &'a mut D,
    preferred_name: Option<String>,
    file: Option<D::File>,
    filename: Option<String>,
    info: Option<DownloadInfo>,
    bytes: u64,
    finished: bool,
    aborted: bool,
}

impl<'a, D: Downloads> DownloadSink<'a, D> {
    pub fn new(downloads: &'a mut D, preferred_name: Option<&str>) -> Self {
        Self {
            downloads,
            preferred_name: preferred_name.map(str::to_string),
            file: None,
            filename: None,
            info: None,
            bytes: 0,
            finished: false,
            aborted: false,
        }
    }

    pub fn info(&self) -> Option<&DownloadInfo> {
        self.info.as_ref()
    }

    pub fn take_info(&mut self) -> Option<DownloadInfo> {
        self.info.take()
    }

    pub fn filename(&self) -> Option<&str> {
        self.filename.as_deref()
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    pub fn is_aborted(&self) -> bool {
        self.aborted
    }
}

impl<D: Downloads> BodySink for DownloadSink<'_, D> {
    fn begin(&mut self, meta: &ResponseMeta) -> Result<(), SinkError> {
        if self.file.is_some() || self.finished {
            return Err(SinkError::Rejected("download begin called twice".into()));
        }
        if !(200..300).contains(&meta.status) {
            return Err(SinkError::Rejected(format!("HTTP status {}", meta.status)));
        }
        let name = choose_download_name(
            self.preferred_name.as_deref(),
            meta.header("content-disposition"),
            &meta.url,
        );
        let file = self.downloads.create(&name, meta.content_length)?;
        self.file = Some(file);
        self.filename = Some(name);
        self.bytes = 0;
        self.info = None;
        self.aborted = false;
        Ok(())
    }

    fn write(&mut self, chunk: &[u8]) -> Result<(), SinkError> {
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| SinkError::Rejected("download write before begin".into()))?;
        file.write(chunk)?;
        self.bytes = self.bytes.saturating_add(chunk.len() as u64);
        Ok(())
    }

    fn finish(&mut self, total: u64) -> Result<(), SinkError> {
        let file = self
            .file
            .take()
            .ok_or_else(|| SinkError::Rejected("download finish before begin".into()))?;
        let mut info = file.finish()?;
        if info.name.is_empty() {
            info.name = self.filename.clone().unwrap_or_else(|| "download.bin".into());
        }
        info.bytes = total;
        self.info = Some(info);
        self.bytes = total;
        self.finished = true;
        Ok(())
    }

    fn abort(&mut self, _reason: AbortReason) {
        if let Some(file) = self.file.take() {
            file.abort();
        }
        self.bytes = 0;
        self.info = None;
        self.aborted = true;
        self.finished = false;
    }
}

/// Choose a sanitized filename from caller preference, Content-Disposition
/// (`filename=` only), or the final URL path.
pub fn choose_download_name(
    preferred: Option<&str>,
    content_disposition: Option<&str>,
    url: &Url,
) -> String {
    if let Some(value) = preferred.and_then(sanitize_filename) {
        return value;
    }
    if let Some(value) = content_disposition
        .and_then(parse_content_disposition_filename)
        .and_then(|name| sanitize_filename(&name))
    {
        return value;
    }
    let path = url.path();
    let last = path.rsplit('/').next().unwrap_or("");
    let decoded = percent_decode_ascii(last);
    if let Some(value) = sanitize_filename(&decoded) {
        return value;
    }
    String::from("download.bin")
}

/// Extract a `filename=` parameter from a simple Content-Disposition header.
pub fn parse_content_disposition_filename(value: &str) -> Option<String> {
    let mut start = 0usize;
    let bytes = value.as_bytes();
    let mut in_quotes = false;
    let mut parts: Vec<&str> = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => in_quotes = !in_quotes,
            b'\\' if in_quotes && i + 1 < bytes.len() => i += 1,
            b';' if !in_quotes => {
                parts.push(&value[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    parts.push(&value[start..]);
    for part in parts.into_iter().skip(1) {
        let part = part.trim();
        let Some((key, raw_value)) = part.split_once('=') else {
            continue;
        };
        if !key.trim().eq_ignore_ascii_case("filename") {
            continue;
        }
        let raw_value = raw_value.trim();
        let unquoted = if raw_value.len() >= 2
            && raw_value.starts_with('"')
            && raw_value.ends_with('"')
        {
            let inner = &raw_value[1..raw_value.len() - 1];
            let mut out = String::with_capacity(inner.len());
            let mut chars = inner.chars();
            while let Some(ch) = chars.next() {
                if ch == '\\' {
                    if let Some(next) = chars.next() {
                        out.push(next);
                    }
                } else {
                    out.push(ch);
                }
            }
            out
        } else {
            raw_value.to_string()
        };
        if !unquoted.is_empty() {
            return Some(unquoted);
        }
    }
    None
}

/// Make a FAT32/Downloads-safe ASCII name (<= 96 bytes).
pub fn sanitize_filename(input: &str) -> Option<String> {
    let mut base = input
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim()
        .trim_end_matches(['.', ' ']);
    if base.is_empty() || base == "." || base == ".." {
        return None;
    }
    let mut cleaned = String::with_capacity(base.len());
    for ch in base.chars() {
        let replace = if ch.is_ascii() {
            let byte = ch as u8;
            byte < 0x20 || matches!(byte, b'<' | b'>' | b':' | b'"' | b'/' | b'\\' | b'|' | b'?' | b'*' | 0x7f)
        } else {
            true
        };
        cleaned.push(if replace { '_' } else { ch });
    }
    let cleaned = cleaned.trim_matches(['.', ' ']).trim();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        return None;
    }
    let mut cleaned = cleaned.to_string();
    if cleaned.len() > 96 {
        let extension = cleaned
            .rfind('.')
            .map(|index| &cleaned[index..])
            .filter(|ext| ext.len() <= 20)
            .unwrap_or("")
            .to_string();
        let keep = 96usize.saturating_sub(extension.len());
        let mut prefix = String::with_capacity(keep + extension.len());
        for ch in cleaned.chars() {
            if prefix.len() + ch.len_utf8() > keep {
                break;
            }
            prefix.push(ch);
        }
        prefix.push_str(&extension);
        cleaned = prefix;
    }
    if is_reserved_dos_name(&cleaned) {
        cleaned.insert(0, '_');
    }
    base = "";
    let _ = base;
    Some(cleaned)
}

fn is_reserved_dos_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL"
            | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9"
            | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
    )
}

fn percent_decode_ascii(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_value(bytes[i + 1]), hex_value(bytes[i + 2])) {
                let value = (hi << 4) | lo;
                if value < 0x80 {
                    out.push(value as char);
                } else {
                    out.push('_');
                }
                i += 3;
                continue;
            }
        }
        let byte = bytes[i];
        out.push(if byte < 0x80 { byte as char } else { '_' });
        i += 1;
    }
    out
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_download_names() {
        assert_eq!(sanitize_filename("report 2026.pdf").as_deref(), Some("report 2026.pdf"));
        assert_eq!(sanitize_filename("../../etc/passwd").as_deref(), Some("passwd"));
        assert_eq!(sanitize_filename("bad<>:\"|?*name.txt").as_deref(), Some("bad_______name.txt"));
        assert_eq!(sanitize_filename("CON.txt").as_deref(), Some("_CON.txt"));
        assert_eq!(sanitize_filename("\u{0444}\u{0430}\u{0439}\u{043b}.bin").as_deref(), Some("____.bin"));
        assert_eq!(sanitize_filename("..."), None);
        assert!(sanitize_filename(&"x".repeat(200)).unwrap().len() <= 96);
    }

    #[test]
    fn parses_content_disposition_filename() {
        assert_eq!(
            parse_content_disposition_filename("attachment; filename=\"two words.txt\""),
            Some("two words.txt".into())
        );
        assert_eq!(
            parse_content_disposition_filename("attachment; filename=plain.bin"),
            Some("plain.bin".into())
        );
        assert_eq!(
            parse_content_disposition_filename("attachment; filename*=UTF-8''ignored.bin"),
            None
        );
    }

    #[test]
    fn chooses_filename_with_fallbacks() {
        let url = Url::parse("https://example.com/files/hello%20world.txt", 2048).unwrap();
        assert_eq!(
            choose_download_name(Some("../preferred.bin"), Some("attachment; filename=\"x.txt\""), &url),
            "preferred.bin"
        );
        assert_eq!(
            choose_download_name(None, Some("attachment; filename=\"x.txt\""), &url),
            "x.txt"
        );
        assert_eq!(choose_download_name(None, None, &url), "hello world.txt");
        let root = Url::parse("https://example.com/", 2048).unwrap();
        assert_eq!(choose_download_name(None, None, &root), "download.bin");
    }
}
