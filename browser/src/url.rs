//! Small `http`/`https` URL normalizer, relative-link resolver and download
//! filename sanitizer. No host lookup or percent-encoding library is needed.

use crate::text::Text;
use crate::{MAX_NAME_BYTES, MAX_URL_BYTES};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UrlError {
    Empty,
    UnsupportedScheme,
    Invalid,
    TooLong,
}

fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n')
}

/// Find the scheme in `input`. Returns the lower-case scheme and the rest
/// after `://` when present.
fn split_scheme(input: &str) -> Result<Option<(&'static str, &str)>, UrlError> {
    let bytes = input.as_bytes();
    let Some(colon) = bytes.iter().position(|&b| b == b':') else {
        return Ok(None);
    };
    let before = &bytes[..colon];
    if before.is_empty()
        || !before
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        return Ok(None);
    }
    if colon + 2 < bytes.len() && bytes[colon + 1] == b'/' && bytes[colon + 2] == b'/' {
        let rest = &input[colon + 3..];
        if before.eq_ignore_ascii_case(b"http") {
            return Ok(Some(("http", rest)));
        }
        if before.eq_ignore_ascii_case(b"https") {
            return Ok(Some(("https", rest)));
        }
        return Err(UrlError::UnsupportedScheme);
    }
    // A bare `host:port` (with optional path/query) is an address, not a
    // custom scheme. Without this check `localhost:8080` or
    // `example.com:8080?x` would be rejected as an unsupported scheme.
    let mut port_end = colon + 1;
    while port_end < bytes.len() && bytes[port_end].is_ascii_digit() {
        port_end += 1;
    }
    let has_port = port_end > colon + 1
        && (port_end == bytes.len()
            || matches!(bytes[port_end], b'/' | b'?' | b'#'));
    if has_port {
        let host = &input[..colon];
        let looks_like_host = host.eq_ignore_ascii_case("localhost")
            || host.contains('.')
            || host.bytes().all(|b| b.is_ascii_digit());
        if looks_like_host {
            return Ok(None);
        }
    }
    // Any other colon before a slash looks like an unsupported scheme.
    if !bytes[colon + 1..].contains(&b'/') {
        return Err(UrlError::UnsupportedScheme);
    }
    Ok(None)
}

fn split_path_query_fragment(rest: &str) -> (&str, &str) {
    let bytes = rest.as_bytes();
    let end = bytes
        .iter()
        .position(|&b| b == b'?' || b == b'#' )
        .unwrap_or(bytes.len());
    (&rest[..end], &rest[end..])
}

fn split_authority(rest: &str) -> (&str, &str) {
    let bytes = rest.as_bytes();
    let end = bytes
        .iter()
        .position(|&b| b == b'/' || b == b'?' || b == b'#')
        .unwrap_or(bytes.len());
    (&rest[..end], &rest[end..])
}

fn normalize_authority(authority: &str, out: &mut Text<MAX_URL_BYTES>) -> bool {
    let bytes = authority.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    // Reject whitespace/control and path-like characters in the authority.
    if bytes
        .iter()
        .any(|&b| is_space(b) || b < 0x20 || b == 0x7f || matches!(b, b'\\' | b'/' | b'?' | b'#'))
    {
        return false;
    }
    // Lower-case host and userinfo; leave port digits unchanged.
    let at = bytes.iter().rposition(|&b| b == b'@');
    let host_start = at.map_or(0, |index| index + 1);
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if i >= host_start && b.is_ascii_uppercase() {
            if !out.push_byte(b.to_ascii_lowercase()) {
                return false;
            }
        } else if !out.push_byte(b) {
            return false;
        }
        i += 1;
    }
    // Validate the host/port shape locally. The web client repeats stricter
    // checks, but doing the cheap checks here keeps malformed addresses from
    // reaching the network driver and gives the address bar an immediate
    // InvalidUrl error page.
    let host = &authority[host_start..];
    if host.starts_with('[') {
        return host.contains(']');
    }
    let mut parts = host.split(':');
    let host_part = parts.next().unwrap_or("");
    if host_part.is_empty()
        || host_part.bytes().any(|b| {
            !(b.is_ascii_alphanumeric() || b == b'-' || b == b'.' || b == b'_')
        })
    {
        return false;
    }
    if let Some(port) = parts.next() {
        if parts.next().is_some() || port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        let Ok(value) = port.parse::<u32>() else {
            return false;
        };
        if value == 0 || value > 65_535 {
            return false;
        }
    }
    true
}

fn normalize_path(path: &str, out: &mut Text<MAX_URL_BYTES>) -> bool {
    // RFC 3986 remove_dot_segments, preserving a leading slash when present
    // and a trailing slash for directory-like paths.
    let mut segments = [""; 32];
    let mut count = 0usize;
    let absolute = path.starts_with('/');
    let trailing = path.ends_with('/') || path.ends_with("/.") || path.ends_with("/..");
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if count > 0 {
                    count -= 1;
                }
            }
            other => {
                if count < segments.len() {
                    segments[count] = other;
                    count += 1;
                } else {
                    return false;
                }
            }
        }
    }
    if absolute && !out.push_byte(b'/') {
        return false;
    }
    for (index, segment) in segments[..count].iter().enumerate() {
        if index > 0 && !out.push_byte(b'/') {
            return false;
        }
        if !out.push_str(segment) {
            return false;
        }
    }
    if trailing && !out.as_bytes().ends_with(b"/") {
        if !out.push_byte(b'/') {
            return false;
        }
    }
    if out.is_empty() {
        out.push_byte(b'/')
    } else {
        true
    }
}

fn append_suffix(out: &mut Text<MAX_URL_BYTES>, suffix: &str) -> bool {
    if suffix.is_empty() {
        return true;
    }
    out.push_str(suffix)
}

/// Validate a host/address or resolve a relative reference against `base`.
pub(crate) fn normalize(input: &str, base: Option<&str>) -> Result<Text<MAX_URL_BYTES>, UrlError> {
    let trimmed = input.trim_matches(|ch: char| ch.is_ascii_whitespace() || ch.is_control());
    if trimmed.is_empty() {
        return Err(UrlError::Empty);
    }
    if trimmed
        .bytes()
        .any(|b| b < 0x20 || b == 0x7f || is_space(b))
    {
        return Err(UrlError::Invalid);
    }

    // Explicit http/https URL.
    if let Some((scheme, rest)) = split_scheme(trimmed)? {
        let (authority, tail) = split_authority(rest);
        let mut out = Text::new();
        if !out.push_str(scheme) || !out.push_str("://") {
            return Err(UrlError::TooLong);
        }
        if !normalize_authority(authority, &mut out) {
            return Err(UrlError::Invalid);
        }
        let (path, suffix) = split_path_query_fragment(tail);
        let path = if path.is_empty() { "/" } else { path };
        if !normalize_path(path, &mut out) || !append_suffix(&mut out, suffix) {
            return Err(UrlError::TooLong);
        }
        return Ok(out);
    }

    // Protocol-relative URL or a relative reference needs a base.
    if trimmed.starts_with("//") {
        let scheme = base
            .and_then(|b| split_scheme(b).ok().flatten().map(|(s, _)| s))
            .unwrap_or("http");
        let mut combined = Text::<MAX_URL_BYTES>::new();
        if !combined.push_str(scheme) || !combined.push_byte(b':') {
            return Err(UrlError::TooLong);
        }
        combined.push_str(trimmed);
        return normalize(combined.as_str(), None);
    }

    if let Some(base) = base {
        let base = trim_base(base)?;
        return resolve_relative(trimmed, base);
    }

    // A bare host such as `example.com/path` defaults to http.
    if trimmed.starts_with('/') || trimmed.starts_with('?') || trimmed.starts_with('#') {
        return Err(UrlError::Invalid);
    }
    let mut combined = Text::<MAX_URL_BYTES>::new();
    if !combined.push_str("http://") || !combined.push_str(trimmed) {
        return Err(UrlError::TooLong);
    }
    normalize(combined.as_str(), None)
}

fn trim_base(base: &str) -> Result<Text<MAX_URL_BYTES>, UrlError> {
    let mut out = Text::new();
    if !out.push_str(base) {
        return Err(UrlError::TooLong);
    }
    Ok(out)
}

fn resolve_relative(input: &str, base: Text<MAX_URL_BYTES>) -> Result<Text<MAX_URL_BYTES>, UrlError> {
    let base_str = base.as_str();
    let Some((scheme, rest)) = split_scheme(base_str)? else {
        return Err(UrlError::Invalid);
    };
    let (authority, base_tail) = split_authority(rest);
    let (base_path, _base_suffix) = split_path_query_fragment(base_tail);
    if authority.is_empty() {
        return Err(UrlError::Invalid);
    }

    if input.starts_with('#') {
        // Same document fragment: replace only the fragment.
        let without_fragment = base_str.split('#').next().unwrap_or(base_str);
        let mut out = Text::new();
        if !out.push_str(without_fragment) || !out.push_str(input) {
            return Err(UrlError::TooLong);
        }
        return Ok(out);
    }

    let (input_path, suffix) = split_path_query_fragment(input);
    let combined_path = if input_path.is_empty() {
        // Query-only reference keeps the base path.
        Text::<MAX_URL_BYTES>::new()
    } else if input_path.starts_with('/') {
        let mut p = Text::new();
        p.push_str(input_path);
        p
    } else {
        let dir_end = base_path.rfind('/').map_or(0, |i| i + 1);
        let mut p = Text::new();
        if !p.push_str(&base_path[..dir_end]) || !p.push_str(input_path) {
            return Err(UrlError::TooLong);
        }
        p
    };

    let mut out = Text::new();
    if !out.push_str(scheme) || !out.push_str("://") {
        return Err(UrlError::TooLong);
    }
    if !normalize_authority(authority, &mut out) {
        return Err(UrlError::Invalid);
    }
    if input_path.is_empty() {
        // Preserve base path for `?query`.
        if !out.push_str(base_path) {
            return Err(UrlError::TooLong);
        }
    } else if !normalize_path(combined_path.as_str(), &mut out) {
        return Err(UrlError::TooLong);
    }
    if !append_suffix(&mut out, suffix) {
        return Err(UrlError::TooLong);
    }
    Ok(out)
}

/// URL without its `#fragment`, suitable for the HTTP request.
pub(crate) fn request_url(url: &str) -> &str {
    url.split('#').next().unwrap_or(url)
}

/// Path component used to derive a download filename.
pub(crate) fn url_path(url: &str) -> &str {
    let no_fragment = url.split('#').next().unwrap_or(url);
    let no_query = no_fragment.split('?').next().unwrap_or(no_fragment);
    let Some(scheme_end) = no_query.find("://") else {
        return no_query;
    };
    let rest = &no_query[scheme_end + 3..];
    match rest.find('/') {
        Some(index) => &rest[index..],
        None => "/",
    }
}

fn percent_decode_name(input: &str) -> Text<MAX_NAME_BYTES> {
    let mut out = Text::new();
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let mut byte = bytes[i];
        if byte == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                byte = ((hi << 4) | lo) as u8;
                i += 3;
            } else {
                i += 1;
            }
        } else {
            i += 1;
        }
        if byte < 0x80 {
            let ch = byte as char;
            let safe = ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_');
            let mapped = if safe { ch } else { '_' };
            out.push_char(mapped);
        } else {
            // Keep a conservative placeholder for non-ASCII path bytes.
            out.push_byte(b'_');
        }
    }
    out
}

/// Sanitised, collision-friendly default filename for a download URL.
pub(crate) fn suggested_filename(url: &str) -> Text<MAX_NAME_BYTES> {
    let path = url_path(url);
    let last = path.rsplit('/').next().unwrap_or("");
    if last.is_empty() || last == "." || last == ".." {
        return percent_decode_name("download.bin");
    }
    let (stem_raw, ext_raw) = match last.rfind('.') {
        Some(dot)
            if dot > 0
                && last.len() - dot <= 12
                && last[dot + 1..].bytes().all(|b| b.is_ascii_alphanumeric()) =>
        {
            (&last[..dot], &last[dot..])
        }
        _ => (last, ""),
    };
    let mut stem = percent_decode_name(stem_raw);
    if stem.is_empty() || stem.as_str() == "." || stem.as_str() == ".." {
        stem.set("download");
    }
    let mut ext = Text::<MAX_NAME_BYTES>::new();
    if !ext_raw.is_empty() {
        ext.push_char('.');
        for b in ext_raw[1..].bytes() {
            ext.push_char(b as char);
        }
    }
    if stem.is_empty() && ext.is_empty() {
        return percent_decode_name("download.bin");
    }
    // Keep room for the exchange collision suffix (`-NN`) and extension.
    const MAX_STEM: usize = 64;
    let stem_limit = MAX_STEM.min(MAX_NAME_BYTES.saturating_sub(ext.len()));
    let mut name = Text::new();
    for ch in stem.as_str().chars() {
        if name.len() + ch.len_utf8() > stem_limit {
            break;
        }
        name.push_char(ch);
    }
    if name.is_empty() {
        name.push_str("download");
    }
    name.push_str(ext.as_str());
    if name.is_empty() {
        name.set("download.bin");
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_absolute_and_bare_hosts() {
        assert_eq!(
            normalize("HTTP://Example.COM", None).unwrap().as_str(),
            "http://example.com/"
        );
        assert_eq!(
            normalize("example.com/a/../b?q=1#frag", None).unwrap().as_str(),
            "http://example.com/b?q=1#frag"
        );
        assert_eq!(
            normalize("https://example.com", None).unwrap().as_str(),
            "https://example.com/"
        );
        assert_eq!(
            normalize("http://10.0.2.2:46837/page.html", None).unwrap().as_str(),
            "http://10.0.2.2:46837/page.html"
        );
        assert_eq!(
            normalize("http://10.0.2.2:46837", None).unwrap().as_str(),
            "http://10.0.2.2:46837/"
        );
        assert_eq!(
            normalize("localhost:8080", None).unwrap().as_str(),
            "http://localhost:8080/"
        );
        assert_eq!(
            normalize("example.com:8080?q=1", None).unwrap().as_str(),
            "http://example.com:8080/?q=1"
        );
        assert_eq!(normalize("ftp://example.com/x", None), Err(UrlError::UnsupportedScheme));
        assert_eq!(normalize("   ", None), Err(UrlError::Empty));
        assert_eq!(normalize("http:///x", None), Err(UrlError::Invalid));
        assert_eq!(normalize("http://host:abc/x", None), Err(UrlError::Invalid));
        assert_eq!(normalize("http://host:70000/x", None), Err(UrlError::Invalid));
    }

    #[test]
    fn resolves_relative_links() {
        let base = "https://example.com/docs/index.html?x=1#top";
        assert_eq!(
            normalize("page.html", Some(base)).unwrap().as_str(),
            "https://example.com/docs/page.html"
        );
        assert_eq!(
            normalize("../img/a.png", Some(base)).unwrap().as_str(),
            "https://example.com/img/a.png"
        );
        assert_eq!(
            normalize("/root?q=2", Some(base)).unwrap().as_str(),
            "https://example.com/root?q=2"
        );
        assert_eq!(
            normalize("#section", Some(base)).unwrap().as_str(),
            "https://example.com/docs/index.html?x=1#section"
        );
        assert_eq!(
            normalize("//cdn.example.com/a.js", Some(base)).unwrap().as_str(),
            "https://cdn.example.com/a.js"
        );
        assert_eq!(
            normalize("?only=query", Some(base)).unwrap().as_str(),
            "https://example.com/docs/index.html?only=query"
        );
    }

    #[test]
    fn strips_fragments_and_sanitizes_download_names() {
        assert_eq!(request_url("http://a/b#frag"), "http://a/b");
        assert_eq!(
            suggested_filename("http://example.com/files/hello%20world.txt?x=1").as_str(),
            "hello_world.txt"
        );
        assert_eq!(suggested_filename("http://example.com/").as_str(), "download.bin");
        assert_eq!(suggested_filename("http://example.com/..").as_str(), "download.bin");
        let long = format!("http://example.com/{}.bin", "a".repeat(300));
        let name = suggested_filename(&long);
        assert!(name.len() <= MAX_NAME_BYTES);
        assert!(name.as_str().ends_with(".bin"));
    }
}
