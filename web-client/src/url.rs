use alloc::string::{String, ToString};
use core::fmt;
use core::net::Ipv4Addr;
use core::str::FromStr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scheme {
    Http,
    Https,
}

impl Scheme {
    pub const fn default_port(self) -> u16 {
        match self {
            Self::Http => 80,
            Self::Https => 443,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
        }
    }

    pub const fn is_secure(self) -> bool {
        matches!(self, Self::Https)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UrlError {
    Empty,
    TooLong,
    UnsupportedScheme,
    InvalidAuthority,
    UnsupportedIpv6,
    UserInfoUnsupported,
    InvalidHost,
    InvalidPort,
    InvalidCharacter,
}

impl fmt::Display for UrlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Empty => "empty URL",
            Self::TooLong => "URL exceeds length limit",
            Self::UnsupportedScheme => "only http:// and https:// are supported",
            Self::InvalidAuthority => "missing or malformed authority",
            Self::UnsupportedIpv6 => "IPv6 literals are not supported by the IPv4 guest stack",
            Self::UserInfoUnsupported => "userinfo in URLs is not supported",
            Self::InvalidHost => "invalid DNS name or IPv4 address",
            Self::InvalidPort => "invalid port number",
            Self::InvalidCharacter => "URL contains a control character",
        })
    }
}

impl core::error::Error for UrlError {}

/// Parsed and normalized `http`/`https` URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url {
    scheme: Scheme,
    host: String,
    port: u16,
    path: String,
    query: Option<String>,
    fragment: Option<String>,
}

impl Url {
    pub fn parse(input: &str, max_len: usize) -> Result<Self, UrlError> {
        let trimmed = trim_outer_space(input);
        if trimmed.is_empty() {
            return Err(UrlError::Empty);
        }
        if trimmed.len() > max_len {
            return Err(UrlError::TooLong);
        }
        let Some(scheme_end) = trimmed.find("://") else {
            return Err(UrlError::UnsupportedScheme);
        };
        let scheme_text = &trimmed[..scheme_end];
        let scheme = if scheme_text.eq_ignore_ascii_case("http") {
            Scheme::Http
        } else if scheme_text.eq_ignore_ascii_case("https") {
            Scheme::Https
        } else {
            return Err(UrlError::UnsupportedScheme);
        };
        let after_scheme = &trimmed[scheme_end + 3..];
        let auth_end = after_scheme
            .find(['/', '?', '#'])
            .unwrap_or(after_scheme.len());
        let authority = &after_scheme[..auth_end];
        if authority.is_empty() {
            return Err(UrlError::InvalidAuthority);
        }
        let rest = &after_scheme[auth_end..];
        let (host, port) = parse_authority(authority)?;
        let (path, query, fragment) = parse_path_query_fragment(rest)?;
        Ok(Self {
            scheme,
            host,
            port,
            path,
            query,
            fragment,
        })
    }

    pub fn scheme(&self) -> Scheme {
        self.scheme
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn effective_port(&self) -> u16 {
        if self.port == 0 {
            self.scheme.default_port()
        } else {
            self.port
        }
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn query(&self) -> Option<&str> {
        self.query.as_deref()
    }

    pub fn fragment(&self) -> Option<&str> {
        self.fragment.as_deref()
    }

    /// Absolute-origin-form target sent on the HTTP request line.
    pub fn request_target(&self) -> String {
        let mut out = String::with_capacity(self.path.len() + 1 + self.query.as_ref().map_or(0, String::len));
        out.push_str(&self.path);
        if let Some(query) = &self.query {
            out.push('?');
            out.push_str(query);
        }
        out
    }

    /// Value for the `Host` request header (port omitted when default).
    pub fn host_header(&self) -> String {
        if self.port == 0 || self.port == self.scheme.default_port() {
            self.host.clone()
        } else {
            let mut out = self.host.clone();
            out.push(':');
            push_u16(&mut out, self.port);
            out
        }
    }

    pub fn as_string(&self) -> String {
        self.to_string()
    }

    /// Resolve an HTTP `Location` value against this URL (RFC 3986 subset
    /// covering http/https, absolute, scheme-relative, absolute-path,
    /// relative-path, query-only and fragment-only references).
    pub fn resolve(&self, reference: &str, max_len: usize) -> Result<Self, UrlError> {
        let reference = trim_outer_space(reference);
        if reference.is_empty() {
            return Ok(self.clone());
        }
        if reference.bytes().any(|b| b == 0 || b == b'\r' || b == b'\n' || b == 0x7f) {
            return Err(UrlError::InvalidCharacter);
        }

        if let Some(colon) = scheme_colon(reference) {
            let scheme = &reference[..colon];
            if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") {
                return Self::parse(reference, max_len);
            }
            return Err(UrlError::UnsupportedScheme);
        }

        let prefix = {
            let mut p = String::new();
            p.push_str(self.scheme.as_str());
            p.push_str("://");
            p.push_str(&self.host);
            if self.port != 0 && self.port != self.scheme.default_port() {
                p.push(':');
                push_u16(&mut p, self.port);
            }
            p
        };

        if let Some(rest) = reference.strip_prefix("//") {
            let mut absolute = String::with_capacity(self.scheme.as_str().len() + 3 + rest.len());
            absolute.push_str(self.scheme.as_str());
            absolute.push_str("://");
            absolute.push_str(rest);
            return Self::parse(&absolute, max_len);
        }

        let (without_fragment, fragment) = split_once_opt(reference, '#');
        let (ref_path, ref_query) = split_once_opt(without_fragment, '?');
        let path = if ref_path.is_empty() {
            self.path.clone()
        } else if ref_path.starts_with('/') {
            normalize_path(ref_path)
        } else {
            let base_dir = match self.path.rfind('/') {
                Some(index) => &self.path[..=index],
                None => "/",
            };
            let mut merged = String::with_capacity(base_dir.len() + ref_path.len());
            merged.push_str(base_dir);
            merged.push_str(ref_path);
            normalize_path(&merged)
        };
        let query = if ref_path.is_empty() && ref_query.is_none() {
            self.query.clone()
        } else {
            ref_query.map(|q| encode_component(q, Component::Query))
        };
        let fragment = fragment.map(|f| encode_component(f, Component::Fragment));
        let mut result = String::with_capacity(max_len.min(prefix.len() + path.len() + 16));
        result.push_str(&prefix);
        result.push_str(&path);
        if let Some(query) = &query {
            result.push('?');
            result.push_str(query);
        }
        if let Some(fragment) = &fragment {
            result.push('#');
            result.push_str(fragment);
        }
        Self::parse(&result, max_len)
    }
}

impl fmt::Display for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.scheme.as_str())?;
        f.write_str("://")?;
        f.write_str(&self.host)?;
        if self.port != 0 && self.port != self.scheme.default_port() {
            write!(f, ":{}", self.port)?;
        }
        f.write_str(&self.path)?;
        if let Some(query) = &self.query {
            write!(f, "?{query}")?;
        }
        if let Some(fragment) = &self.fragment {
            write!(f, "#{fragment}")?;
        }
        Ok(())
    }
}

fn trim_outer_space(input: &str) -> &str {
    input.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\r' | '\n'))
}

fn scheme_colon(reference: &str) -> Option<usize> {
    let bytes = reference.as_bytes();
    let first = *bytes.first()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    for (index, byte) in bytes.iter().enumerate() {
        match *byte {
            b':' => return Some(index),
            b if b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.') => {}
            _ => return None,
        }
    }
    None
}

fn split_once_opt(input: &str, delimiter: char) -> (&str, Option<&str>) {
    match input.find(delimiter) {
        Some(index) => (&input[..index], Some(&input[index + delimiter.len_utf8()..])),
        None => (input, None),
    }
}

fn parse_authority(authority: &str) -> Result<(String, u16), UrlError> {
    if authority.contains('@') {
        return Err(UrlError::UserInfoUnsupported);
    }
    if authority.starts_with('[') {
        return Err(UrlError::UnsupportedIpv6);
    }
    let mut host_part = authority;
    let mut port = 0u16;
    if let Some(colon) = authority.find(':') {
        if authority[colon + 1..].contains(':') {
            return Err(UrlError::UnsupportedIpv6);
        }
        host_part = &authority[..colon];
        let port_text = &authority[colon + 1..];
        if port_text.is_empty() || !port_text.bytes().all(|b| b.is_ascii_digit()) {
            return Err(UrlError::InvalidPort);
        }
        let value: u32 = port_text.parse().map_err(|_| UrlError::InvalidPort)?;
        if value == 0 || value > 65_535 {
            return Err(UrlError::InvalidPort);
        }
        port = value as u16;
    }
    if host_part.is_empty() {
        return Err(UrlError::InvalidAuthority);
    }
    let host = normalize_host(host_part)?;
    Ok((host, port))
}

fn normalize_host(host: &str) -> Result<String, UrlError> {
    if host.is_empty() || !host.is_ascii() {
        return Err(UrlError::InvalidHost);
    }
    if host.bytes().any(|b| b <= 0x20 || b >= 0x7f) {
        return Err(UrlError::InvalidHost);
    }
    let mut host = host.to_ascii_lowercase();
    while host.len() > 1 && host.ends_with('.') {
        host.pop();
    }
    if Ipv4Addr::from_str(&host).is_ok() {
        return Ok(host);
    }
    if host.len() > 253 || host.contains("..") {
        return Err(UrlError::InvalidHost);
    }
    let mut labels = 0usize;
    for label in host.split('.') {
        labels += 1;
        if label.is_empty() || label.len() > 63 {
            return Err(UrlError::InvalidHost);
        }
        if label.starts_with('-') || label.ends_with('-') {
            return Err(UrlError::InvalidHost);
        }
        if !label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(UrlError::InvalidHost);
        }
    }
    if labels == 0 {
        return Err(UrlError::InvalidHost);
    }
    Ok(host)
}

fn parse_path_query_fragment(
    rest: &str,
) -> Result<(String, Option<String>, Option<String>), UrlError> {
    if rest.bytes().any(|b| (b < 0x20 && b != b'\t') || b == 0x7f) {
        return Err(UrlError::InvalidCharacter);
    }
    let (without_fragment, fragment) = split_once_opt(rest, '#');
    let (raw_path, raw_query) = split_once_opt(without_fragment, '?');
    let path = if raw_path.is_empty() {
        String::from("/")
    } else if raw_path.starts_with('/') {
        normalize_path(&encode_component(raw_path, Component::Path))
    } else {
        return Err(UrlError::InvalidAuthority);
    };
    let query = raw_query.map(|q| encode_component(q, Component::Query));
    let fragment = fragment.map(|f| encode_component(f, Component::Fragment));
    Ok((path, query, fragment))
}

#[derive(Clone, Copy)]
enum Component {
    Path,
    Query,
    Fragment,
}

fn encode_component(input: &str, component: Component) -> String {
    let mut out = String::with_capacity(input.len());
    for &byte in input.as_bytes() {
        let safe = match component {
            Component::Path => is_pchar(byte) || matches!(byte, b'/' | b'%'),
            Component::Query | Component::Fragment => {
                is_pchar(byte) || matches!(byte, b'/' | b'?' | b'%')
            }
        };
        if safe {
            out.push(byte as char);
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    out
}

fn is_pchar(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'-' | b'.' | b'_' | b'~' | b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*'
                | b'+' | b',' | b';' | b'=' | b':' | b'@'
        )
}

fn normalize_path(path: &str) -> String {
    let trailing = path.ends_with('/')
        || path.ends_with("/.")
        || path.ends_with("/..")
        || path == "."
        || path == "..";
    let mut segments: alloc::vec::Vec<&str> = alloc::vec::Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            value => segments.push(value),
        }
    }
    let mut out = String::from("/");
    for (index, segment) in segments.iter().enumerate() {
        if index > 0 {
            out.push('/');
        }
        out.push_str(segment);
    }
    if trailing && !out.ends_with('/') {
        out.push('/');
    }
    out
}

fn push_u16(out: &mut String, value: u16) {
    let mut digits = [0u8; 5];
    let mut n = value;
    let mut len = 0usize;
    loop {
        digits[len] = b'0' + (n % 10) as u8;
        len += 1;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    while len > 0 {
        len -= 1;
        out.push(digits[len] as char);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_normalizes_http_url() {
        let url = Url::parse("  HTTPS://Example.COM:8443/a/./b/../c?q=hello world#Top  ", 2048).unwrap();
        assert_eq!(url.scheme(), Scheme::Https);
        assert_eq!(url.host(), "example.com");
        assert_eq!(url.port(), 8443);
        assert_eq!(url.path(), "/a/c");
        assert_eq!(url.query(), Some("q=hello%20world"));
        assert_eq!(url.fragment(), Some("Top"));
        assert_eq!(url.request_target(), "/a/c?q=hello%20world");
        assert_eq!(url.host_header(), "example.com:8443");
        assert_eq!(
            url.to_string(),
            "https://example.com:8443/a/c?q=hello%20world#Top"
        );
    }

    #[test]
    fn default_ports_and_ipv4_literals() {
        let url = Url::parse("http://127.0.0.1:80", 2048).unwrap();
        assert_eq!(url.host(), "127.0.0.1");
        assert_eq!(url.request_target(), "/");
        assert_eq!(url.host_header(), "127.0.0.1");
        assert_eq!(url.to_string(), "http://127.0.0.1/");
    }

    #[test]
    fn rejects_unsafe_or_unsupported_urls() {
        assert_eq!(Url::parse("ftp://example.com", 2048).unwrap_err(), UrlError::UnsupportedScheme);
        assert_eq!(Url::parse("http://[::1]/", 2048).unwrap_err(), UrlError::UnsupportedIpv6);
        assert_eq!(Url::parse("http://user:pass@example.com/", 2048).unwrap_err(), UrlError::UserInfoUnsupported);
        assert_eq!(Url::parse("http://example.com:0/", 2048).unwrap_err(), UrlError::InvalidPort);
        assert_eq!(Url::parse("http://-bad.example/", 2048).unwrap_err(), UrlError::InvalidHost);
        assert_eq!(Url::parse("http://example.com/a\r\nX: y", 2048).unwrap_err(), UrlError::InvalidCharacter);
        assert_eq!(Url::parse("http://example.com/", 10).unwrap_err(), UrlError::TooLong);
    }

    #[test]
    fn resolves_relative_redirects() {
        let base = Url::parse("https://example.com/a/b/page.html?x=1", 2048).unwrap();
        assert_eq!(
            base.resolve("next.html", 2048).unwrap().to_string(),
            "https://example.com/a/b/next.html"
        );
        assert_eq!(
            base.resolve("../up?q=2#f", 2048).unwrap().to_string(),
            "https://example.com/a/up?q=2#f"
        );
        assert_eq!(
            base.resolve("/root", 2048).unwrap().to_string(),
            "https://example.com/root"
        );
        assert_eq!(
            base.resolve("//other.test/p", 2048).unwrap().to_string(),
            "https://other.test/p"
        );
        assert_eq!(
            base.resolve("?y=2", 2048).unwrap().to_string(),
            "https://example.com/a/b/page.html?y=2"
        );
        assert_eq!(
            base.resolve("#frag", 2048).unwrap().to_string(),
            "https://example.com/a/b/page.html?x=1#frag"
        );
    }
}
