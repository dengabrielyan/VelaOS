//! Streaming HTML subset parser for the RustOS browser.
//!
//! It produces readable UTF-8 body text, title, inline link spans and simple
//! block/heading style spans. Only script/style/svg/template are skipped:
//! <noscript> content is parsed because JavaScript is never executed. CSS is
//! not applied, scripts never run, and unsupported-script runs collapse to a
//! short ASCII marker instead of a row of fallback question marks.

use core::fmt::Write as _;

use crate::text::Text;
use crate::{
    MAX_LINKS, MAX_LINK_URL_BYTES, MAX_PAGE_TEXT_BYTES, MAX_STYLE_SPANS, MAX_TAG_BYTES,
    MAX_TITLE_BYTES, MAX_URL_BYTES,
};

pub(crate) const STYLE_HEADING: u8 = 1;
/// Style flag for an <hr> rule marker. Heading levels occupy the low nibble
/// (1..=6), so the rule bit is kept outside that mask.
pub(crate) const STYLE_HR: u8 = 0x80;
/// ASCII marker emitted once for a continuous run of unsupported script
/// characters (the baked bitmap faces cover ASCII, Russian Cyrillic and a
/// small punctuation set only).
pub(crate) const OTHER_SCRIPT: &str = "[other script]";
/// Text marker for a decorative horizontal rule. The renderer replaces this
/// row with an actual hairline, while page_text() keeps an inspectable marker.
pub(crate) const HR_LINE: &str = "----------------";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LinkSpan {
    pub text_start: u16,
    pub text_end: u16,
    pub url_start: u16,
    pub url_len: u16,
    pub download: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StyleSpan {
    pub start: u16,
    pub end: u16,
    pub flags: u8,
}

pub(crate) struct Document {
    text: [u8; MAX_PAGE_TEXT_BYTES],
    text_len: usize,
    pub(crate) title: Text<MAX_TITLE_BYTES>,
    links: [LinkSpan; MAX_LINKS],
    link_count: usize,
    link_urls: [u8; MAX_LINK_URL_BYTES],
    link_urls_len: usize,
    styles: [StyleSpan; MAX_STYLE_SPANS],
    style_count: usize,
    pub(crate) truncated: bool,
    skip_utf8: u8,
}

impl Document {
    pub const fn new() -> Self {
        Self {
            text: [0; MAX_PAGE_TEXT_BYTES],
            text_len: 0,
            title: Text::new(),
            links: [LinkSpan {
                text_start: 0,
                text_end: 0,
                url_start: 0,
                url_len: 0,
                download: false,
            }; MAX_LINKS],
            link_count: 0,
            link_urls: [0; MAX_LINK_URL_BYTES],
            link_urls_len: 0,
            styles: [StyleSpan {
                start: 0,
                end: 0,
                flags: 0,
            }; MAX_STYLE_SPANS],
            style_count: 0,
            truncated: false,
            skip_utf8: 0,
        }
    }

    pub fn reset(&mut self) {
        self.text_len = 0;
        self.title.clear();
        self.link_count = 0;
        self.link_urls_len = 0;
        self.style_count = 0;
        self.truncated = false;
        self.skip_utf8 = 0;
    }

    pub fn text(&self) -> &str {
        core::str::from_utf8(&self.text[..self.text_len]).unwrap_or("")
    }

    pub fn text_len(&self) -> usize {
        self.text_len
    }

    pub fn links(&self) -> &[LinkSpan] {
        &self.links[..self.link_count]
    }

    pub fn link_url(&self, link: &LinkSpan) -> &str {
        let start = link.url_start as usize;
        let end = (start + link.url_len as usize).min(self.link_urls_len);
        core::str::from_utf8(self.link_urls.get(start..end).unwrap_or(&[])).unwrap_or("")
    }

    pub fn styles(&self) -> &[StyleSpan] {
        &self.styles[..self.style_count]
    }

    fn emit_byte(&mut self, byte: u8) {
        // The parser hands us complete UTF-8 sequences byte by byte. Never
        // leave a partial multibyte character at the capacity boundary:
        // that would make `text()` return an empty string on `from_utf8`.
        if self.skip_utf8 > 0 {
            if byte & 0xC0 == 0x80 {
                self.skip_utf8 -= 1;
                return;
            }
            self.skip_utf8 = 0;
        }
        let need = match byte {
            0x00..=0x7F => 1usize,
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            _ => 1,
        };
        if self.text_len.saturating_add(need) > MAX_PAGE_TEXT_BYTES {
            self.truncated = true;
            if need > 1 {
                self.skip_utf8 = (need - 1) as u8;
            }
            return;
        }
        self.text[self.text_len] = byte;
        self.text_len += 1;
    }

    fn ends_with(&self, suffix: &[u8]) -> bool {
        self.text_len >= suffix.len()
            && &self.text[self.text_len - suffix.len()..self.text_len] == suffix
    }

    fn trailing_newlines(&self) -> u8 {
        let mut count = 0u8;
        let mut i = self.text_len;
        while i > 0 && self.text[i - 1] == b'\n' && count < 2 {
            count += 1;
            i -= 1;
        }
        count
    }

    fn add_link(&mut self, start: usize, end: usize, url: &str, download: bool) {
        if start >= end || url.is_empty() || self.link_count >= MAX_LINKS {
            return;
        }
        let url_bytes = url.as_bytes();
        if self.link_urls_len + url_bytes.len() > MAX_LINK_URL_BYTES {
            return;
        }
        let url_start = self.link_urls_len;
        self.link_urls[url_start..url_start + url_bytes.len()].copy_from_slice(url_bytes);
        self.link_urls_len += url_bytes.len();
        self.links[self.link_count] = LinkSpan {
            text_start: start.min(u16::MAX as usize) as u16,
            text_end: end.min(u16::MAX as usize) as u16,
            url_start: url_start.min(u16::MAX as usize) as u16,
            url_len: url_bytes.len().min(u16::MAX as usize) as u16,
            download,
        };
        self.link_count += 1;
    }

    fn add_style(&mut self, start: usize, end: usize, flags: u8) {
        if start >= end || self.style_count >= MAX_STYLE_SPANS {
            return;
        }
        self.styles[self.style_count] = StyleSpan {
            start: start.min(u16::MAX as usize) as u16,
            end: end.min(u16::MAX as usize) as u16,
            flags,
        };
        self.style_count += 1;
    }

    fn trim_trailing_space(&mut self) {
        while self.text_len > 0 && matches!(self.text[self.text_len - 1], b' ' | b'\t' | b'\r') {
            self.text_len -= 1;
        }
    }

    fn trim_trailing_whitespace(&mut self) {
        while self.text_len > 0 && matches!(self.text[self.text_len - 1], b' ' | b'\t' | b'\r' | b'\n') {
            self.text_len -= 1;
        }
    }
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy)]
struct Utf8Tail {
    buf: [u8; 4],
    len: u8,
}

impl Utf8Tail {
    const fn new() -> Self {
        Self {
            buf: [0; 4],
            len: 0,
        }
    }

    fn clear(&mut self) {
        self.len = 0;
    }

    fn expected_len(lead: u8) -> Option<u8> {
        match lead {
            0x00..=0x7f => Some(1),
            0xC2..=0xDF => Some(2),
            0xE0..=0xEF => Some(3),
            0xF0..=0xF4 => Some(4),
            _ => None,
        }
    }

    /// Feed one raw byte. Complete valid UTF-8 sequences are delivered to
    /// `out`; invalid bytes become one `?` replacement.
    fn feed(&mut self, byte: u8, out: &mut dyn FnMut(u8)) {
        if self.len == 0 {
            if byte < 0x80 {
                out(byte);
                return;
            }
            match Self::expected_len(byte) {
                Some(_) => {
                    self.buf[0] = byte;
                    self.len = 1;
                }
                None => out(b'?'),
            }
            return;
        }
        let need = Self::expected_len(self.buf[0]).unwrap_or(1) as usize;
        if byte & 0xC0 == 0x80 {
            let index = self.len as usize;
            if index < need {
                self.buf[index] = byte;
                self.len += 1;
            }
            if self.len as usize == need {
                if core::str::from_utf8(&self.buf[..need]).is_ok() {
                    for &b in &self.buf[..need] {
                        out(b);
                    }
                } else {
                    out(b'?');
                }
                self.len = 0;
            }
        } else {
            // The previous sequence was incomplete; replace it and reprocess
            // the current byte as a fresh lead.
            out(b'?');
            self.len = 0;
            self.feed(byte, out);
        }
    }

    fn flush(&mut self, out: &mut dyn FnMut(u8)) {
        if self.len > 0 {
            out(b'?');
            self.len = 0;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParserState {
    Data,
    Tag,
    Comment { dashes: u8 },
    SkipTag,
    Entity,
}

pub(crate) struct HtmlParser {
    state: ParserState,
    tag_buf: [u8; MAX_TAG_BYTES],
    tag_len: usize,
    /// Active quote delimiter while scanning a start/end tag. A `>` inside a
    /// quoted attribute value is data, not the end of the tag.
    tag_quote: u8,
    entity_buf: [u8; 16],
    entity_len: usize,
    skip_name: [u8; 16],
    skip_name_len: usize,
    skip_in_tag: bool,
    body_tail: Utf8Tail,
    title_tail: Utf8Tail,
    pending_space: bool,
    pending_break: u8,
    title_space: bool,
    in_title: bool,
    pre_depth: u8,
    heading_level: u8,
    heading_pending_start: bool,
    heading_start: usize,
    link_active: bool,
    link_pending_start: bool,
    link_text_start: usize,
    link_href: Text<MAX_URL_BYTES>,
    link_download: bool,
    /// A closed <a> needs a separator if the very next token is another <a>.
    link_sep_pending: bool,
    pending_indent: u8,
    pending_quote_prefix: bool,
    blockquote_depth: u8,
    list_depth: u8,
    list_ordered: [bool; 8],
    list_counters: [u32; 8],
    /// True while consecutive unsupported-script codepoints are being
    /// collapsed into a single OTHER_SCRIPT marker.
    other_script_run: bool,
    title_other_script_run: bool,
}

impl HtmlParser {
    pub const fn new() -> Self {
        Self {
            state: ParserState::Data,
            tag_buf: [0; MAX_TAG_BYTES],
            tag_len: 0,
            tag_quote: 0,
            entity_buf: [0; 16],
            entity_len: 0,
            skip_name: [0; 16],
            skip_name_len: 0,
            skip_in_tag: false,
            body_tail: Utf8Tail::new(),
            title_tail: Utf8Tail::new(),
            pending_space: false,
            pending_break: 0,
            title_space: false,
            in_title: false,
            pre_depth: 0,
            heading_level: 0,
            heading_pending_start: false,
            heading_start: 0,
            link_active: false,
            link_pending_start: false,
            link_text_start: 0,
            link_href: Text::new(),
            link_download: false,
            link_sep_pending: false,
            pending_indent: 0,
            pending_quote_prefix: false,
            blockquote_depth: 0,
            list_depth: 0,
            list_ordered: [false; 8],
            list_counters: [0; 8],
            other_script_run: false,
            title_other_script_run: false,
        }
    }

    pub fn reset(&mut self) {
        self.state = ParserState::Data;
        self.tag_len = 0;
        self.tag_quote = 0;
        self.entity_len = 0;
        self.skip_name_len = 0;
        self.skip_in_tag = false;
        self.body_tail.clear();
        self.title_tail.clear();
        self.pending_space = false;
        self.pending_break = 0;
        self.title_space = false;
        self.in_title = false;
        self.pre_depth = 0;
        self.heading_level = 0;
        self.heading_pending_start = false;
        self.heading_start = 0;
        self.link_active = false;
        self.link_pending_start = false;
        self.link_text_start = 0;
        self.link_href.clear();
        self.link_download = false;
        self.link_sep_pending = false;
        self.pending_indent = 0;
        self.pending_quote_prefix = false;
        self.blockquote_depth = 0;
        self.list_depth = 0;
        self.list_ordered = [false; 8];
        self.list_counters = [0; 8];
        self.other_script_run = false;
        self.title_other_script_run = false;
    }

    pub fn feed(&mut self, doc: &mut Document, bytes: &[u8]) {
        let mut i = 0usize;
        while i < bytes.len() {
            let byte = bytes[i];
            let mut consumed = true;
            match self.state {
                ParserState::Data => {
                    if byte == b'<' {
                        self.tag_len = 0;
                        self.state = ParserState::Tag;
                    } else if byte == b'&' {
                        self.entity_len = 0;
                        self.state = ParserState::Entity;
                    } else if self.in_title {
                        self.feed_title_byte(doc, byte);
                    } else if self.pre_depth > 0 {
                        if byte == b'\r' {
                            // normalized away
                        } else if byte == b'\n' {
                            self.newline(doc);
                        } else if byte == b'\t' {
                            self.emit_raw_ascii(doc, b' ');
                        } else if byte < 0x80 {
                            if byte >= 0x20 && byte != 0x7f {
                                self.emit_raw_ascii(doc, byte);
                            }
                        } else {
                            self.emit_body_tail(doc, byte);
                        }
                    } else if matches!(byte, b' ' | b'\t' | b'\r' | b'\n' | 0x0c) {
                        self.pending_space = true;
                        self.other_script_run = false;
                        self.link_sep_pending = false;
                    } else if byte < 0x20 || byte == 0x7f {
                        // Drop remaining control characters.
                    } else if byte < 0x80 {
                        self.emit_visible_char(doc, byte as char);
                    } else {
                        self.emit_body_tail(doc, byte);
                    }
                }
                ParserState::Tag => {
                    if self.tag_quote != 0 {
                        if self.tag_len < MAX_TAG_BYTES {
                            self.tag_buf[self.tag_len] = byte;
                            self.tag_len += 1;
                        }
                        if byte == self.tag_quote {
                            self.tag_quote = 0;
                        }
                    } else if self.tag_len == 0
                        && !(byte.is_ascii_alphabetic()
                            || matches!(byte, b'!' | b'/' | b'?'))
                    {
                        // A `<` in ordinary text ("1 < 2", "a <- b") is not
                        // markup. Emit it literally and re-process this byte
                        // in Data instead of hiding the rest of the stream.
                        self.state = ParserState::Data;
                        self.emit_literal_lt(doc);
                        consumed = false;
                    } else if byte == b'>' {
                        let len = self.tag_len;
                        let mut raw = [0u8; MAX_TAG_BYTES];
                        raw[..len].copy_from_slice(&self.tag_buf[..len]);
                        self.state = ParserState::Data;
                        self.tag_len = 0;
                        self.tag_quote = 0;
                        self.process_tag(doc, &raw[..len]);
                    } else {
                        if self.tag_len < MAX_TAG_BYTES {
                            self.tag_buf[self.tag_len] = byte;
                            self.tag_len += 1;
                        }
                        if byte == b'"' || byte == b'\'' {
                            self.tag_quote = byte;
                        }
                        if self.tag_len >= 3
                            && self.tag_buf[..3] == [b'!', b'-', b'-']
                        {
                            self.state = ParserState::Comment { dashes: 2 };
                            self.tag_len = 0;
                            self.tag_quote = 0;
                        }
                    }
                }
                ParserState::Comment { dashes } => {
                    if byte == b'>' && dashes >= 2 {
                        self.state = ParserState::Data;
                    } else {
                        let next = if byte == b'-' { (dashes + 1).min(2) } else { 0 };
                        self.state = ParserState::Comment { dashes: next };
                    }
                }
                ParserState::SkipTag => {
                    if self.skip_in_tag {
                        if self.tag_len == 0 && byte != b'/' {
                            // A '<' inside script/style text that is not the
                            // start of a closing tag; keep scanning raw text.
                            self.skip_in_tag = false;
                        } else if byte == b'>' {
                            let raw = &self.tag_buf[..self.tag_len];
                            if is_close_tag(raw, &self.skip_name[..self.skip_name_len]) {
                                self.state = ParserState::Data;
                            }
                            self.tag_len = 0;
                            self.skip_in_tag = false;
                        } else if self.tag_len < MAX_TAG_BYTES {
                            self.tag_buf[self.tag_len] = byte;
                            self.tag_len += 1;
                        }
                    } else if byte == b'<' {
                        self.tag_len = 0;
                        self.skip_in_tag = true;
                    }
                }
                ParserState::Entity => {
                    if self.entity_len < self.entity_buf.len() && byte != b';' && byte != b'<' && byte != b'&' {
                        let valid = byte.is_ascii_alphanumeric() || byte == b'#' || byte == b'x' || byte == b'X';
                        if valid {
                            self.entity_buf[self.entity_len] = byte;
                            self.entity_len += 1;
                            consumed = true;
                        } else {
                            self.flush_entity_literal(doc);
                            self.state = ParserState::Data;
                            consumed = false;
                        }
                    } else if byte == b';' {
                        let len = self.entity_len;
                        let mut buf = [0u8; 16];
                        buf[..len].copy_from_slice(&self.entity_buf[..len]);
                        self.entity_len = 0;
                        self.state = ParserState::Data;
                        if !self.emit_entity(doc, &buf[..len]) {
                            self.emit_literal_bytes(doc, b"&");
                            self.emit_literal_bytes(doc, &buf[..len]);
                            self.emit_literal_bytes(doc, b";");
                        }
                    } else {
                        self.flush_entity_literal(doc);
                        self.state = ParserState::Data;
                        consumed = false;
                    }
                }
            }
            if consumed {
                i += 1;
            }
        }
    }

    pub fn finish(&mut self, doc: &mut Document) {
        if self.state == ParserState::Entity {
            self.flush_entity_literal(doc);
            self.state = ParserState::Data;
        }
        if self.state == ParserState::Tag && self.tag_len == 0 {
            // The stream ended immediately after a bare '<'. Preserve it
            // instead of silently losing the final character of the page.
            self.emit_literal_lt(doc);
            self.state = ParserState::Data;
        }
        self.tag_quote = 0;
        let mut body_incomplete = false;
        self.body_tail.flush(&mut |_b| {
            body_incomplete = true;
        });
        if body_incomplete {
            self.emit_visible_char(doc, '?');
        }
        let mut title_incomplete = false;
        self.title_tail.flush(&mut |b| {
            let _ = b;
            title_incomplete = true;
        });
        if title_incomplete {
            self.push_title_char(doc, '?');
        }
        if self.link_active {
            self.finish_link(doc);
        }
        if self.heading_level > 0 {
            self.finish_heading(doc);
        }
        doc.trim_trailing_space();
        doc.trim_trailing_whitespace();
        self.link_sep_pending = false;
        self.pending_indent = 0;
        self.pending_quote_prefix = false;
        self.blockquote_depth = 0;
        self.list_depth = 0;
        self.other_script_run = false;
        self.title_other_script_run = false;
    }

    fn begin_visible(&mut self, doc: &mut Document) {
        if self.pending_break > 0 {
            let desired = self.pending_break;
            let have = doc.trailing_newlines();
            if doc.text_len > 0 {
                for _ in have..desired {
                    doc.emit_byte(b'\n');
                }
            }
            self.pending_break = 0;
            self.pending_space = false;
            self.other_script_run = false;
            self.link_sep_pending = false;
        }
        if self.pending_space {
            if doc.text_len > 0 && !doc.ends_with(b"\n") && !doc.ends_with(b" ") {
                doc.emit_byte(b' ');
            }
            self.pending_space = false;
            self.other_script_run = false;
            self.link_sep_pending = false;
        }
        if self.pending_quote_prefix {
            if self.blockquote_depth > 0 {
                for _ in 0..self.blockquote_depth {
                    doc.emit_byte(b'>');
                    doc.emit_byte(b' ');
                }
                self.other_script_run = false;
                self.link_sep_pending = false;
            }
            self.pending_quote_prefix = false;
        }
        if self.pending_indent > 0 {
            // Every paragraph starts with a visible two-column indent.
            for _ in 0..self.pending_indent {
                doc.emit_byte(b' ');
            }
            self.other_script_run = false;
            self.link_sep_pending = false;
            self.pending_indent = 0;
        }
        if self.heading_level > 0 && self.heading_pending_start {
            self.heading_start = doc.text_len;
            self.heading_pending_start = false;
        }
        if self.link_active && self.link_pending_start {
            self.link_text_start = doc.text_len;
            self.link_pending_start = false;
        }
    }

    fn request_break(&mut self, lines: u8) {
        self.pending_space = false;
        if self.pending_break < lines {
            self.pending_break = lines;
        }
        self.pending_indent = 0;
        self.pending_quote_prefix = self.blockquote_depth > 0;
        self.other_script_run = false;
        self.link_sep_pending = false;
    }

    fn newline(&mut self, doc: &mut Document) {
        self.pending_space = false;
        self.pending_break = 0;
        self.pending_indent = 0;
        self.pending_quote_prefix = false;
        self.other_script_run = false;
        self.link_sep_pending = false;
        if doc.text_len > 0 {
            doc.emit_byte(b'\n');
        }
    }

    fn emit_raw_ascii(&mut self, doc: &mut Document, byte: u8) {
        self.begin_visible(doc);
        doc.emit_byte(byte);
        self.other_script_run = false;
        self.link_sep_pending = false;
    }

    /// Emit a literal `<` that was not followed by a valid tag opener.
    fn emit_literal_lt(&mut self, doc: &mut Document) {
        if self.in_title {
            self.push_title_char(doc, '<');
        } else if self.pre_depth > 0 {
            self.emit_raw_ascii(doc, b'<');
        } else {
            self.emit_visible_char(doc, '<');
        }
    }

    fn emit_body_tail(&mut self, doc: &mut Document, byte: u8) {
        let mut out = [0u8; 4];
        let mut len = 0usize;
        self.body_tail.feed(byte, &mut |b| {
            if len < out.len() {
                out[len] = b;
                len += 1;
            }
        });
        if len == 0 {
            return;
        }
        if let Ok(s) = core::str::from_utf8(&out[..len]) {
            for ch in s.chars() {
                self.emit_visible_char(doc, ch);
            }
        } else {
            self.emit_visible_char(doc, '?');
        }
    }

    fn emit_char(&mut self, doc: &mut Document, ch: char) {
        self.emit_visible_char(doc, ch);
    }

    /// Emit one decoded character with the bitmap-font fallback rules.
    /// Supported ASCII/Russian Cyrillic and the baked punctuation set are
    /// written verbatim; unsupported scripts collapse a continuous run into
    /// one readable ASCII marker instead of a wall of question marks.
    fn emit_visible_char(&mut self, doc: &mut Document, ch: char) {
        if ch == ' ' || ch == '\t' {
            self.pending_space = true;
            self.other_script_run = false;
            self.link_sep_pending = false;
            return;
        }
        if ch == '\n' || ch == '\r' {
            self.request_break(1);
            return;
        }
        if (ch as u32) < 0x20 || ch == '\u{7f}' {
            return;
        }
        if let Some(ascii) = ascii_fallback(ch) {
            if ascii.is_empty() {
                self.link_sep_pending = false;
                return;
            }
            self.begin_visible(doc);
            for &b in ascii.as_bytes() {
                doc.emit_byte(b);
            }
            self.other_script_run = false;
            self.link_sep_pending = false;
            return;
        }
        if is_supported_char(ch) {
            self.begin_visible(doc);
            let mut buf = [0u8; 4];
            for &b in ch.encode_utf8(&mut buf).as_bytes() {
                doc.emit_byte(b);
            }
            self.other_script_run = false;
            self.link_sep_pending = false;
            return;
        }
        if !self.other_script_run {
            self.begin_visible(doc);
            for &b in OTHER_SCRIPT.as_bytes() {
                doc.emit_byte(b);
            }
            self.other_script_run = true;
        }
        self.link_sep_pending = false;
    }

    fn emit_inline_str(&mut self, doc: &mut Document, s: &str) {
        for ch in s.chars() {
            self.emit_char(doc, ch);
        }
    }

    fn emit_literal_bytes(&mut self, doc: &mut Document, bytes: &[u8]) {
        for &b in bytes {
            if self.in_title {
                // Unknown/malformed entities inside <title> are title text,
                // never body text. Previously they leaked into the page.
                self.feed_title_byte(doc, b);
            } else if b < 0x80 {
                if self.pre_depth > 0 {
                    if b == b'\n' {
                        self.newline(doc);
                    } else if b == b'\t' {
                        self.emit_raw_ascii(doc, b' ');
                    } else if b >= 0x20 && b != 0x7f {
                        self.emit_raw_ascii(doc, b);
                    }
                } else {
                    self.emit_char(doc, b as char);
                }
            } else {
                self.emit_body_tail(doc, b);
            }
        }
    }

    fn flush_entity_literal(&mut self, doc: &mut Document) {
        let len = self.entity_len;
        let mut buf = [0u8; 16];
        buf[..len].copy_from_slice(&self.entity_buf[..len]);
        self.entity_len = 0;
        self.emit_literal_bytes(doc, b"&");
        self.emit_literal_bytes(doc, &buf[..len]);
    }

    fn emit_entity(&mut self, doc: &mut Document, name: &[u8]) -> bool {
        let Some(ch) = entity_char(name) else {
            return false;
        };
        if self.in_title {
            if ch == ' ' {
                self.title_space = true;
                self.title_other_script_run = false;
            } else {
                self.push_title_char(doc, ch);
            }
        } else if ch == '\n' || ch == '\r' {
            self.request_break(1);
        } else {
            self.emit_char(doc, ch);
        }
        true
    }

    fn feed_title_byte(&mut self, doc: &mut Document, byte: u8) {
        if matches!(byte, b' ' | b'\t' | b'\r' | b'\n' | 0x0c) {
            if self.title_tail.len > 0 {
                let mut flush = [0u8; 4];
                let mut flush_len = 0usize;
                self.title_tail.flush(&mut |b| {
                    if flush_len < flush.len() {
                        flush[flush_len] = b;
                        flush_len += 1;
                    }
                });
                for &b in &flush[..flush_len] {
                    if b == b'?' {
                        self.push_title_char(doc, '?');
                    }
                }
            }
            self.title_space = true;
            self.title_other_script_run = false;
            return;
        }
        if byte < 0x20 || byte == 0x7f {
            return;
        }
        if byte < 0x80 {
            if self.title_tail.len > 0 {
                let mut flush = [0u8; 4];
                let mut flush_len = 0usize;
                self.title_tail.flush(&mut |b| {
                    if flush_len < flush.len() {
                        flush[flush_len] = b;
                        flush_len += 1;
                    }
                });
                for &b in &flush[..flush_len] {
                    if b == b'?' {
                        self.push_title_char(doc, '?');
                    }
                }
            }
            self.push_title_char(doc, byte as char);
        } else {
            let mut out = [0u8; 4];
            let mut len = 0usize;
            self.title_tail.feed(byte, &mut |b| {
                if len < 4 {
                    out[len] = b;
                    len += 1;
                }
            });
            if len > 0 {
                if let Ok(s) = core::str::from_utf8(&out[..len]) {
                    for ch in s.chars() {
                        self.push_title_char(doc, ch);
                    }
                } else {
                    self.push_title_char(doc, '?');
                }
            }
        }
    }

    fn push_title_char(&mut self, doc: &mut Document, ch: char) {
        if ch == ' ' || ch == '\t' {
            self.title_space = true;
            self.title_other_script_run = false;
            return;
        }
        if (ch as u32) < 0x20 || ch == '\u{7f}' {
            return;
        }
        if let Some(ascii) = ascii_fallback(ch) {
            if ascii.is_empty() {
                return;
            }
            if self.title_space && !doc.title.is_empty() {
                doc.title.push_char(' ');
            }
            self.title_space = false;
            for c in ascii.chars() {
                doc.title.push_char(c);
            }
            self.title_other_script_run = false;
            return;
        }
        if is_supported_char(ch) {
            if self.title_space && !doc.title.is_empty() {
                doc.title.push_char(' ');
            }
            self.title_space = false;
            doc.title.push_char(ch);
            self.title_other_script_run = false;
            return;
        }
        if !self.title_other_script_run {
            if self.title_space && !doc.title.is_empty() {
                doc.title.push_char(' ');
            }
            self.title_space = false;
            doc.title.push_str(OTHER_SCRIPT);
            self.title_other_script_run = true;
        }
    }

    fn process_tag(&mut self, doc: &mut Document, raw: &[u8]) {
        if raw.is_empty() {
            return;
        }
        let mut i = 0usize;
        let closing = raw[0] == b'/';
        if closing {
            i = 1;
        }
        while i < raw.len() && raw[i].is_ascii_whitespace() {
            i += 1;
        }
        let name_start = i;
        while i < raw.len()
            && (raw[i].is_ascii_alphanumeric() || raw[i] == b'-' || raw[i] == b'_')
        {
            i += 1;
        }
        let name = &raw[name_start..i];
        if name.is_empty() {
            return;
        }
        let self_closing = tag_self_closing(raw);

        if self.in_title {
            if closing && name.eq_ignore_ascii_case(b"title") {
                if self.title_tail.len > 0 {
                    let mut flush = [0u8; 4];
                    let mut flush_len = 0usize;
                    self.title_tail.flush(&mut |b| {
                        if flush_len < flush.len() {
                            flush[flush_len] = b;
                            flush_len += 1;
                        }
                    });
                    for &b in &flush[..flush_len] {
                        if b == b'?' {
                            self.push_title_char(doc, '?');
                        }
                    }
                }
                self.in_title = false;
                self.title_space = false;
                self.title_other_script_run = false;
            } else if !closing && name.eq_ignore_ascii_case(b"br") {
                self.title_space = true;
                self.title_other_script_run = false;
            }
            return;
        }

        if closing {
            self.handle_close(doc, name);
            return;
        }

        if name.eq_ignore_ascii_case(b"title") {
            self.in_title = true;
            self.title_space = false;
            return;
        }
        if name.eq_ignore_ascii_case(b"script")
            || name.eq_ignore_ascii_case(b"style")
            || name.eq_ignore_ascii_case(b"template")
        {
            // HTML raw-text elements are not XML: `<script/>` and
            // `<style/>` still open raw text until the matching close tag.
            self.skip_name_len = name.len().min(self.skip_name.len());
            self.skip_name[..self.skip_name_len]
                .copy_from_slice(&name[..self.skip_name_len]);
            self.state = ParserState::SkipTag;
            self.skip_in_tag = false;
            return;
        }
        if name.eq_ignore_ascii_case(b"svg") {
            if !self_closing {
                self.skip_name_len = name.len().min(self.skip_name.len());
                self.skip_name[..self.skip_name_len]
                    .copy_from_slice(&name[..self.skip_name_len]);
                self.state = ParserState::SkipTag;
                self.skip_in_tag = false;
            }
            return;
        }
        if name.eq_ignore_ascii_case(b"meta")
            || name.eq_ignore_ascii_case(b"link")
            || name.eq_ignore_ascii_case(b"base")
            || name.eq_ignore_ascii_case(b"input")
            || name.eq_ignore_ascii_case(b"source")
            || name.eq_ignore_ascii_case(b"param")
            || name.eq_ignore_ascii_case(b"embed")
        {
            return;
        }

        let mut attrs = AttrValues::new();
        if name.eq_ignore_ascii_case(b"a") || name.eq_ignore_ascii_case(b"img") {
            parse_attrs(&raw[i..], &mut attrs);
        }

        if name.eq_ignore_ascii_case(b"a") {
            // A new <a> start tag implicitly closes an open anchor, matching
            // browser recovery for nested/accidental anchors.
            if self.link_active {
                self.finish_link(doc);
            }
            if !attrs.href.is_empty() {
                if self.link_sep_pending {
                    if self.pending_break == 0 {
                        self.pending_space = true;
                    }
                    self.link_sep_pending = false;
                }
                self.link_active = true;
                self.link_pending_start = true;
                self.link_text_start = doc.text_len;
                self.link_href.set(attrs.href.as_str());
                self.link_download = attrs.download;
                // A link boundary starts a fresh text run so a marker emitted
                // inside this anchor cannot be swallowed by an earlier run.
                self.other_script_run = false;
            }
        } else if name.eq_ignore_ascii_case(b"img") {
            if !attrs.alt.is_empty() {
                self.pending_space = true;
                self.emit_inline_str(doc, "[");
                let alt = attrs.alt;
                self.pending_space = false;
                self.emit_inline_str(doc, alt.as_str());
                self.emit_inline_str(doc, "]");
                self.pending_space = false;
            }
        } else if name.eq_ignore_ascii_case(b"br") {
            self.pending_space = false;
            self.pending_break = self.pending_break.saturating_add(1).min(2);
            self.other_script_run = false;
            self.link_sep_pending = false;
        } else if name.eq_ignore_ascii_case(b"hr") {
            self.request_break(1);
            self.begin_visible(doc);
            let start = doc.text_len;
            for &b in HR_LINE.as_bytes() {
                doc.emit_byte(b);
            }
            let end = doc.text_len;
            doc.add_style(start, end, STYLE_HR);
            self.other_script_run = false;
            self.link_sep_pending = false;
            self.request_break(2);
        } else if is_heading(name) {
            self.request_break(2);
            self.finish_heading_if_different(doc, name);
            self.heading_level = heading_level(name);
            self.heading_pending_start = true;
        } else if name.eq_ignore_ascii_case(b"blockquote") {
            self.request_break(2);
            self.blockquote_depth = self.blockquote_depth.saturating_add(1).min(8);
            self.pending_quote_prefix = true;
        } else if name.eq_ignore_ascii_case(b"p") {
            self.request_break(2);
            self.pending_indent = 2;
        } else if name.eq_ignore_ascii_case(b"ul")
            || name.eq_ignore_ascii_case(b"ol")
            || name.eq_ignore_ascii_case(b"menu")
            || name.eq_ignore_ascii_case(b"dir")
        {
            self.request_break(2);
            let depth = self.list_depth as usize;
            let ordered = name.eq_ignore_ascii_case(b"ol");
            if depth < self.list_ordered.len() {
                self.list_ordered[depth] = ordered;
                self.list_counters[depth] = 0;
            }
            self.list_depth = self.list_depth.saturating_add(1).min(8);
        } else if name.eq_ignore_ascii_case(b"li") {
            self.request_break(1);
            let depth = self.list_depth.saturating_sub(1) as usize;
            let ordered = self.list_depth > 0
                && self.list_ordered.get(depth).copied().unwrap_or(false);
            let indent = (self.list_depth.saturating_sub(1).min(4) as usize) * 2;
            if indent > 0 {
                self.begin_visible(doc);
                for _ in 0..indent {
                    doc.emit_byte(b' ');
                }
                self.other_script_run = false;
            }
            let mut marker = Text::<16>::new();
            if ordered {
                let count = if let Some(counter) = self.list_counters.get_mut(depth) {
                    *counter = counter.saturating_add(1);
                    *counter
                } else {
                    1
                };
                let _ = write!(marker, "{}. ", count);
            } else {
                marker.push_str("- ");
            }
            self.emit_inline_str(doc, marker.as_str());
        } else if name.eq_ignore_ascii_case(b"pre") {
            self.request_break(2);
            self.pre_depth = self.pre_depth.saturating_add(1);
        } else if name.eq_ignore_ascii_case(b"td") || name.eq_ignore_ascii_case(b"th") {
            if !doc.ends_with(b"\n") && doc.text_len > 0 {
                self.pending_space = true;
            }
        } else if name.eq_ignore_ascii_case(b"tr") {
            self.request_break(1);
            self.pending_space = false;
        } else if name.eq_ignore_ascii_case(b"option") {
            self.request_break(1);
        } else if name.eq_ignore_ascii_case(b"optgroup")
            || name.eq_ignore_ascii_case(b"select")
        {
            self.request_break(2);
        } else if name.eq_ignore_ascii_case(b"caption")
            || name.eq_ignore_ascii_case(b"summary")
            || name.eq_ignore_ascii_case(b"legend")
        {
            self.request_break(1);
        } else if name.eq_ignore_ascii_case(b"address")
            || name.eq_ignore_ascii_case(b"center")
            || name.eq_ignore_ascii_case(b"dialog")
            || name.eq_ignore_ascii_case(b"details")
            || name.eq_ignore_ascii_case(b"hgroup")
            || name.eq_ignore_ascii_case(b"search")
        {
            self.request_break(2);
        } else if name.eq_ignore_ascii_case(b"div")
            || name.eq_ignore_ascii_case(b"section")
            || name.eq_ignore_ascii_case(b"article")
            || name.eq_ignore_ascii_case(b"header")
            || name.eq_ignore_ascii_case(b"footer")
            || name.eq_ignore_ascii_case(b"main")
            || name.eq_ignore_ascii_case(b"nav")
            || name.eq_ignore_ascii_case(b"aside")
            || name.eq_ignore_ascii_case(b"table")
            || name.eq_ignore_ascii_case(b"noscript")
            || name.eq_ignore_ascii_case(b"dl")
            || name.eq_ignore_ascii_case(b"dt")
            || name.eq_ignore_ascii_case(b"dd")
            || name.eq_ignore_ascii_case(b"figure")
            || name.eq_ignore_ascii_case(b"figcaption")
            || name.eq_ignore_ascii_case(b"form")
            || name.eq_ignore_ascii_case(b"fieldset")
        {
            self.request_break(2);
        }
    }

    fn handle_close(&mut self, doc: &mut Document, name: &[u8]) {
        if name.eq_ignore_ascii_case(b"a") {
            self.finish_link(doc);
        } else if name.eq_ignore_ascii_case(b"h1")
            || name.eq_ignore_ascii_case(b"h2")
            || name.eq_ignore_ascii_case(b"h3")
            || name.eq_ignore_ascii_case(b"h4")
            || name.eq_ignore_ascii_case(b"h5")
            || name.eq_ignore_ascii_case(b"h6")
        {
            self.finish_heading(doc);
            self.request_break(2);
        } else if name.eq_ignore_ascii_case(b"li") {
            self.request_break(1);
        } else if name.eq_ignore_ascii_case(b"pre") {
            self.pre_depth = self.pre_depth.saturating_sub(1);
            self.request_break(2);
        } else if name.eq_ignore_ascii_case(b"td") || name.eq_ignore_ascii_case(b"th") {
            self.pending_space = true;
        } else if name.eq_ignore_ascii_case(b"blockquote") {
            self.blockquote_depth = self.blockquote_depth.saturating_sub(1);
            self.request_break(2);
        } else if name.eq_ignore_ascii_case(b"p") {
            self.pending_indent = 0;
            self.request_break(2);
        } else if name.eq_ignore_ascii_case(b"ul")
            || name.eq_ignore_ascii_case(b"ol")
            || name.eq_ignore_ascii_case(b"menu")
            || name.eq_ignore_ascii_case(b"dir")
        {
            self.list_depth = self.list_depth.saturating_sub(1);
            self.request_break(2);
        } else if name.eq_ignore_ascii_case(b"tr") {
            self.request_break(1);
            self.pending_space = false;
        } else if name.eq_ignore_ascii_case(b"option") {
            self.request_break(1);
        } else if name.eq_ignore_ascii_case(b"optgroup")
            || name.eq_ignore_ascii_case(b"select")
        {
            self.request_break(2);
        } else if name.eq_ignore_ascii_case(b"caption")
            || name.eq_ignore_ascii_case(b"summary")
            || name.eq_ignore_ascii_case(b"legend")
        {
            self.request_break(1);
        } else if name.eq_ignore_ascii_case(b"address")
            || name.eq_ignore_ascii_case(b"center")
            || name.eq_ignore_ascii_case(b"dialog")
            || name.eq_ignore_ascii_case(b"details")
            || name.eq_ignore_ascii_case(b"hgroup")
            || name.eq_ignore_ascii_case(b"search")
        {
            self.request_break(2);
        } else if name.eq_ignore_ascii_case(b"div")
            || name.eq_ignore_ascii_case(b"section")
            || name.eq_ignore_ascii_case(b"article")
            || name.eq_ignore_ascii_case(b"header")
            || name.eq_ignore_ascii_case(b"footer")
            || name.eq_ignore_ascii_case(b"main")
            || name.eq_ignore_ascii_case(b"nav")
            || name.eq_ignore_ascii_case(b"aside")
            || name.eq_ignore_ascii_case(b"table")
            || name.eq_ignore_ascii_case(b"noscript")
            || name.eq_ignore_ascii_case(b"dl")
            || name.eq_ignore_ascii_case(b"dt")
            || name.eq_ignore_ascii_case(b"dd")
            || name.eq_ignore_ascii_case(b"figure")
            || name.eq_ignore_ascii_case(b"figcaption")
            || name.eq_ignore_ascii_case(b"form")
            || name.eq_ignore_ascii_case(b"fieldset")
        {
            self.request_break(2);
        } else if name.eq_ignore_ascii_case(b"title") {
            self.in_title = false;
        }
    }

    fn finish_link(&mut self, doc: &mut Document) {
        if !self.link_active {
            return;
        }
        if !self.link_pending_start && doc.text_len > self.link_text_start {
            let href = self.link_href;
            doc.add_link(
                self.link_text_start,
                doc.text_len,
                href.as_str(),
                self.link_download,
            );
        }
        self.link_active = false;
        self.link_pending_start = false;
        self.link_href.clear();
        self.link_download = false;
        self.link_sep_pending = true;
    }

    fn finish_heading_if_different(&mut self, doc: &mut Document, name: &[u8]) {
        if self.heading_level > 0 && heading_level(name) != self.heading_level {
            self.finish_heading(doc);
        }
    }

    fn finish_heading(&mut self, doc: &mut Document) {
        if self.heading_level > 0 {
            if !self.heading_pending_start && doc.text_len > self.heading_start {
                let flags = if self.heading_level == 1 {
                    STYLE_HEADING
                } else {
                    self.heading_level
                };
                doc.add_style(self.heading_start, doc.text_len, flags);
            }
            self.heading_level = 0;
            self.heading_pending_start = false;
        }
    }
}

impl Default for HtmlParser {
    fn default() -> Self {
        Self::new()
    }
}

struct AttrValues {
    href: Text<MAX_URL_BYTES>,
    alt: Text<256>,
    download: bool,
}

impl AttrValues {
    const fn new() -> Self {
        Self {
            href: Text::new(),
            alt: Text::new(),
            download: false,
        }
    }
}

fn is_heading(name: &[u8]) -> bool {
    heading_level(name) != 0
}

fn heading_level(name: &[u8]) -> u8 {
    if name.len() == 2 && (name[0] == b'h' || name[0] == b'H') && (b'1'..=b'6').contains(&name[1]) {
        name[1] - b'0'
    } else {
        0
    }
}

fn is_close_tag(raw: &[u8], name: &[u8]) -> bool {
    if raw.len() < 2 || raw[0] != b'/' {
        return false;
    }
    let mut i = 1usize;
    while i < raw.len() && raw[i].is_ascii_whitespace() {
        i += 1;
    }
    let end = i + name.len();
    end <= raw.len()
        && raw[i..end].eq_ignore_ascii_case(name)
        && (end == raw.len() || raw[end].is_ascii_whitespace() || raw[end] == b'/')
}

/// True only when the final non-whitespace byte is `/` outside quoted
/// attributes. A slash inside `href="https://..."` is not self-closing.
fn tag_self_closing(raw: &[u8]) -> bool {
    let mut quote = 0u8;
    let mut last = 0u8;
    let mut any = false;
    for &byte in raw {
        if quote != 0 {
            if byte == quote {
                quote = 0;
            }
        } else if byte == b'"' || byte == b'\'' {
            quote = byte;
            last = byte;
            any = true;
        } else if !byte.is_ascii_whitespace() {
            last = byte;
            any = true;
        }
    }
    quote == 0 && any && last == b'/'
}

/// Characters covered by the baked SANS/MONO bitmap faces used by the browser.
/// This mirrors rustos-type's ASCII + Russian Cyrillic + UI punctuation set;
/// anything else is collapsed by the parser into OTHER_SCRIPT.
fn is_supported_char(ch: char) -> bool {
    let cp = ch as u32;
    if (0x20..=0x7e).contains(&cp) {
        return true;
    }
    if cp == 0x0401 || (0x0410..=0x044f).contains(&cp) || cp == 0x0451 {
        return true;
    }
    matches!(
        cp,
        0x00ab
            | 0x00b0
            | 0x00b7
            | 0x00bb
            | 0x00d7
            | 0x2013
            | 0x2014
            | 0x2022
            | 0x2026
            | 0x20bd
            | 0x2116
            | 0x2190..=0x2193
            | 0x2713
            | 0x276f
    )
}

/// Readable ASCII replacements for common punctuation/symbols that are not
/// present in the baked bitmap faces. Returning an empty string drops a
/// zero-width/invisible formatting character.
fn ascii_fallback(ch: char) -> Option<&'static str> {
    match ch {
        '\u{00a9}' => Some("(c)"),
        '\u{00ae}' => Some("(R)"),
        '\u{2122}' => Some("(TM)"),
        '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}' | '\u{2032}' => Some("'"),
        '\u{201c}' | '\u{201d}' | '\u{201e}' | '\u{2033}' => Some("\""),
        '\u{00a0}' | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}' => Some(" "),
        '\u{00ad}' | '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{feff}' => Some(""),
        '\u{2010}' | '\u{2011}' | '\u{2212}' => Some("-"),
        '\u{00b1}' => Some("+/-"),
        '\u{20ac}' => Some("EUR"),
        '\u{00a3}' => Some("GBP"),
        '\u{00a5}' => Some("JPY"),
        '\u{00a2}' => Some("c"),
        '\u{00a4}' => Some("CUR"),
        '\u{00a6}' => Some("|"),
        '\u{00a7}' => Some("Sec."),
        '\u{00a8}' => Some("\""),
        '\u{00ac}' => Some("not"),
        '\u{00af}' => Some("-"),
        '\u{00b4}' => Some("'"),
        '\u{00b6}' => Some("P."),
        '\u{00b8}' => Some(","),
        '\u{00b2}' => Some("2"),
        '\u{00b3}' => Some("3"),
        '\u{00b9}' => Some("1"),
        '\u{00bc}' => Some("1/4"),
        '\u{00bd}' => Some("1/2"),
        '\u{00be}' => Some("3/4"),
        '\u{00aa}' => Some("a"),
        '\u{00ba}' => Some("o"),
        '\u{00b5}' => Some("u"),
        '\u{00f7}' => Some("/"),
        '\u{00bf}' => Some("?"),
        '\u{00a1}' => Some("!"),
        '\u{2039}' => Some("<"),
        '\u{203a}' => Some(">"),
        '\u{2194}' => Some("<->"),
        '\u{21b5}' => Some("<enter>"),
        '\u{2217}' => Some("*"),
        '\u{221a}' => Some("sqrt"),
        '\u{221d}' => Some("prop"),
        '\u{221e}' => Some("inf"),
        '\u{2220}' => Some("angle"),
        '\u{2227}' => Some("and"),
        '\u{2228}' => Some("or"),
        '\u{2229}' => Some("cap"),
        '\u{222a}' => Some("cup"),
        '\u{222b}' => Some("int"),
        '\u{2234}' => Some("therefore"),
        '\u{223c}' => Some("~"),
        '\u{2245}' => Some("~="),
        '\u{2248}' => Some("~"),
        '\u{2260}' => Some("!="),
        '\u{2261}' => Some("==="),
        '\u{2264}' => Some("<="),
        '\u{2265}' => Some(">="),
        '\u{2282}' => Some("subset"),
        '\u{2283}' => Some("superset"),
        '\u{2286}' => Some("subset-or-eq"),
        '\u{2287}' => Some("superset-or-eq"),
        '\u{2295}' => Some("(+)"),
        '\u{2297}' => Some("(x)"),
        '\u{22a5}' => Some("perp"),
        '\u{22c5}' => Some("*"),
        // Latin-1 diacritics are not in the baked faces; keep Latin names
        // readable with an ASCII base-letter fallback preserving case.
        '\u{00c0}'..='\u{00c5}' => Some("A"),
        '\u{00e0}'..='\u{00e5}' => Some("a"),
        '\u{00c6}' => Some("AE"),
        '\u{00e6}' => Some("ae"),
        '\u{00c7}' => Some("C"),
        '\u{00e7}' => Some("c"),
        '\u{00c8}'..='\u{00cb}' => Some("E"),
        '\u{00e8}'..='\u{00eb}' => Some("e"),
        '\u{00cc}'..='\u{00cf}' => Some("I"),
        '\u{00ec}'..='\u{00ef}' => Some("i"),
        '\u{00d1}' => Some("N"),
        '\u{00f1}' => Some("n"),
        '\u{00d2}'..='\u{00d6}' | '\u{00d8}' => Some("O"),
        '\u{00f2}'..='\u{00f6}' | '\u{00f8}' => Some("o"),
        '\u{00d9}'..='\u{00dc}' => Some("U"),
        '\u{00f9}'..='\u{00fc}' => Some("u"),
        '\u{00dd}' | '\u{0178}' => Some("Y"),
        '\u{00fd}' | '\u{00ff}' => Some("y"),
        '\u{00df}' => Some("ss"),
        _ => None,
    }
}

fn decode_entities_into(raw: &[u8], out: &mut Text<MAX_URL_BYTES>) {
    let mut i = 0usize;
    while i < raw.len() {
        let b = raw[i];
        if b == b'&' {
            if let Some(semi) = raw[i + 1..].iter().position(|&c| c == b';') {
                if semi <= 10 {
                    let name = &raw[i + 1..i + 1 + semi];
                    let ch = entity_char(name);
                    if let Some(ch) = ch {
                        out.push_char(ch);
                        i += semi + 2;
                        continue;
                    }
                }
            }
            out.push_char('&');
            i += 1;
        } else if b < 0x80 {
            out.push_char(b as char);
            i += 1;
        } else {
            let need = Utf8Tail::expected_len(b).unwrap_or(1) as usize;
            if i + need <= raw.len() {
                if let Ok(s) = core::str::from_utf8(&raw[i..i + need]) {
                    if let Some(ch) = s.chars().next() {
                        out.push_char(ch);
                        i += need;
                        continue;
                    }
                }
            }
            out.push_char('?');
            i += 1;
        }
    }
}

fn entity_char(name: &[u8]) -> Option<char> {
    if let Some(ch) = named_entity(name) {
        return Some(ch);
    }
    let digits_and_radix = match name {
        [b'#', b'x' | b'X', rest @ ..] => (16u32, rest),
        [b'#', rest @ ..] => (10u32, rest),
        _ => return None,
    };
    let (radix, digits) = digits_and_radix;
    if digits.is_empty() {
        return None;
    }
    let mut value = 0u32;
    for &byte in digits {
        let digit = (byte as char).to_digit(radix)?;
        value = value.checked_mul(radix)?.checked_add(digit)?;
        if value > 0x10FFFF {
            return None;
        }
    }
    char::from_u32(value)
}

fn named_entity(name: &[u8]) -> Option<char> {
    const NAMED: &[(&[u8], char)] = &[
        (b"amp", '&'),
        (b"lt", '<'),
        (b"gt", '>'),
        (b"quot", '"'),
        (b"apos", '\''),
        (b"nbsp", ' '),
        (b"ensp", ' '),
        (b"emsp", ' '),
        (b"thinsp", ' '),
        (b"ndash", '\u{2013}'),
        (b"mdash", '\u{2014}'),
        (b"hellip", '\u{2026}'),
        (b"bull", '\u{2022}'),
        (b"bullet", '\u{2022}'),
        (b"middot", '\u{00b7}'),
        (b"copy", '\u{00a9}'),
        (b"reg", '\u{00ae}'),
        (b"trade", '\u{2122}'),
        (b"laquo", '\u{00ab}'),
        (b"raquo", '\u{00bb}'),
        (b"lsaquo", '\u{2039}'),
        (b"rsaquo", '\u{203a}'),
        (b"lsquo", '\u{2018}'),
        (b"rsquo", '\u{2019}'),
        (b"sbquo", '\u{201a}'),
        (b"ldquo", '\u{201c}'),
        (b"rdquo", '\u{201d}'),
        (b"bdquo", '\u{201e}'),
        (b"prime", '\u{2032}'),
        (b"Prime", '\u{2033}'),
        (b"cent", '\u{00a2}'),
        (b"pound", '\u{00a3}'),
        (b"yen", '\u{00a5}'),
        (b"euro", '\u{20ac}'),
        (b"curren", '\u{00a4}'),
        (b"brvbar", '\u{00a6}'),
        (b"sect", '\u{00a7}'),
        (b"uml", '\u{00a8}'),
        (b"ordf", '\u{00aa}'),
        (b"not", '\u{00ac}'),
        (b"shy", '\u{00ad}'),
        (b"macr", '\u{00af}'),
        (b"deg", '\u{00b0}'),
        (b"plusmn", '\u{00b1}'),
        (b"sup1", '\u{00b9}'),
        (b"sup2", '\u{00b2}'),
        (b"sup3", '\u{00b3}'),
        (b"acute", '\u{00b4}'),
        (b"micro", '\u{00b5}'),
        (b"para", '\u{00b6}'),
        (b"cedil", '\u{00b8}'),
        (b"ordm", '\u{00ba}'),
        (b"frac14", '\u{00bc}'),
        (b"frac12", '\u{00bd}'),
        (b"frac34", '\u{00be}'),
        (b"iquest", '\u{00bf}'),
        (b"times", '\u{00d7}'),
        (b"divide", '\u{00f7}'),
        (b"Agrave", '\u{00c0}'),
        (b"Aacute", '\u{00c1}'),
        (b"Acirc", '\u{00c2}'),
        (b"Atilde", '\u{00c3}'),
        (b"Auml", '\u{00c4}'),
        (b"Aring", '\u{00c5}'),
        (b"AElig", '\u{00c6}'),
        (b"Ccedil", '\u{00c7}'),
        (b"Egrave", '\u{00c8}'),
        (b"Eacute", '\u{00c9}'),
        (b"Ecirc", '\u{00ca}'),
        (b"Euml", '\u{00cb}'),
        (b"Igrave", '\u{00cc}'),
        (b"Iacute", '\u{00cd}'),
        (b"Icirc", '\u{00ce}'),
        (b"Iuml", '\u{00cf}'),
        (b"Ntilde", '\u{00d1}'),
        (b"Ograve", '\u{00d2}'),
        (b"Oacute", '\u{00d3}'),
        (b"Ocirc", '\u{00d4}'),
        (b"Otilde", '\u{00d5}'),
        (b"Ouml", '\u{00d6}'),
        (b"Oslash", '\u{00d8}'),
        (b"Ugrave", '\u{00d9}'),
        (b"Uacute", '\u{00da}'),
        (b"Ucirc", '\u{00db}'),
        (b"Uuml", '\u{00dc}'),
        (b"Yacute", '\u{00dd}'),
        (b"agrave", '\u{00e0}'),
        (b"aacute", '\u{00e1}'),
        (b"acirc", '\u{00e2}'),
        (b"atilde", '\u{00e3}'),
        (b"auml", '\u{00e4}'),
        (b"aring", '\u{00e5}'),
        (b"aelig", '\u{00e6}'),
        (b"ccedil", '\u{00e7}'),
        (b"egrave", '\u{00e8}'),
        (b"eacute", '\u{00e9}'),
        (b"ecirc", '\u{00ea}'),
        (b"euml", '\u{00eb}'),
        (b"igrave", '\u{00ec}'),
        (b"iacute", '\u{00ed}'),
        (b"icirc", '\u{00ee}'),
        (b"iuml", '\u{00ef}'),
        (b"ntilde", '\u{00f1}'),
        (b"ograve", '\u{00f2}'),
        (b"oacute", '\u{00f3}'),
        (b"ocirc", '\u{00f4}'),
        (b"otilde", '\u{00f5}'),
        (b"ouml", '\u{00f6}'),
        (b"oslash", '\u{00f8}'),
        (b"ugrave", '\u{00f9}'),
        (b"uacute", '\u{00fa}'),
        (b"ucirc", '\u{00fb}'),
        (b"uuml", '\u{00fc}'),
        (b"yacute", '\u{00fd}'),
        (b"yuml", '\u{00ff}'),
        (b"szlig", '\u{00df}'),
        (b"minus", '\u{2212}'),
        (b"lowast", '\u{2217}'),
        (b"radic", '\u{221a}'),
        (b"prop", '\u{221d}'),
        (b"infin", '\u{221e}'),
        (b"ang", '\u{2220}'),
        (b"and", '\u{2227}'),
        (b"or", '\u{2228}'),
        (b"cap", '\u{2229}'),
        (b"cup", '\u{222a}'),
        (b"int", '\u{222b}'),
        (b"there4", '\u{2234}'),
        (b"sim", '\u{223c}'),
        (b"cong", '\u{2245}'),
        (b"asymp", '\u{2248}'),
        (b"ne", '\u{2260}'),
        (b"equiv", '\u{2261}'),
        (b"le", '\u{2264}'),
        (b"ge", '\u{2265}'),
        (b"sub", '\u{2282}'),
        (b"sup", '\u{2283}'),
        (b"sube", '\u{2286}'),
        (b"supe", '\u{2287}'),
        (b"oplus", '\u{2295}'),
        (b"otimes", '\u{2297}'),
        (b"perp", '\u{22a5}'),
        (b"sdot", '\u{22c5}'),
        (b"larr", '\u{2190}'),
        (b"uarr", '\u{2191}'),
        (b"rarr", '\u{2192}'),
        (b"darr", '\u{2193}'),
        (b"harr", '\u{2194}'),
        (b"crarr", '\u{21b5}'),
    ];
    // HTML named references are case-sensitive (`&Aacute;` is `Á`, while
    // `&aacute;` is `á`). Check the exact spelling first, then accept legacy
    // all-caps aliases (`&AMP;`, `&MDASH;`, ...) only when the folded name is
    // unambiguous.
    let mut folded = None;
    for &(entity, ch) in NAMED {
        if entity == name {
            return Some(ch);
        }
        if entity.eq_ignore_ascii_case(name) {
            match folded {
                None => folded = Some(ch),
                Some(previous) if previous != ch => return None,
                _ => {}
            }
        }
    }
    folded
}

fn parse_attrs(raw: &[u8], out: &mut AttrValues) {
    let mut i = 0usize;
    while i < raw.len() {
        while i < raw.len() && (raw[i].is_ascii_whitespace() || raw[i] == b'/') {
            i += 1;
        }
        let name_start = i;
        while i < raw.len()
            && !raw[i].is_ascii_whitespace()
            && raw[i] != b'='
            && raw[i] != b'/'
            && raw[i] != b'>'
        {
            i += 1;
        }
        let name = &raw[name_start..i];
        if name.is_empty() {
            i += 1;
            continue;
        }
        while i < raw.len() && raw[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut has_value = false;
        let mut value_start = 0usize;
        let mut value_end = 0usize;
        if i < raw.len() && raw[i] == b'=' {
            has_value = true;
            i += 1;
            while i < raw.len() && raw[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < raw.len() && (raw[i] == b'"' || raw[i] == b'\'') {
                let quote = raw[i];
                i += 1;
                value_start = i;
                while i < raw.len() && raw[i] != quote {
                    i += 1;
                }
                value_end = i;
                if i < raw.len() {
                    i += 1;
                }
            } else {
                value_start = i;
                while i < raw.len() && !raw[i].is_ascii_whitespace() && raw[i] != b'>' {
                    i += 1;
                }
                value_end = i;
            }
        }
        if name.eq_ignore_ascii_case(b"href") && has_value {
            let mut value = Text::<MAX_URL_BYTES>::new();
            decode_entities_into(&raw[value_start..value_end], &mut value);
            out.href.set(value.as_str());
        } else if name.eq_ignore_ascii_case(b"alt") && has_value {
            let mut value = Text::<256>::new();
            decode_entities_small(&raw[value_start..value_end], &mut value);
            out.alt.set(value.as_str());
        } else if name.eq_ignore_ascii_case(b"download") {
            out.download = true;
        }
    }
}

fn decode_entities_small(raw: &[u8], out: &mut Text<256>) {
    let mut i = 0usize;
    while i < raw.len() {
        let b = raw[i];
        if b == b'&' {
            if let Some(semi) = raw[i + 1..].iter().position(|&c| c == b';') {
                if semi <= 10 {
                    if let Some(ch) = entity_char(&raw[i + 1..i + 1 + semi]) {
                        out.push_char(ch);
                        i += semi + 2;
                        continue;
                    }
                }
            }
            out.push_char('&');
            i += 1;
        } else if b < 0x80 {
            out.push_char(b as char);
            i += 1;
        } else {
            let need = Utf8Tail::expected_len(b).unwrap_or(1) as usize;
            if i + need <= raw.len() {
                if let Ok(s) = core::str::from_utf8(&raw[i..i + need]) {
                    if let Some(ch) = s.chars().next() {
                        out.push_char(ch);
                        i += need;
                        continue;
                    }
                }
            }
            out.push_char('?');
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(html: &[u8]) -> Document {
        let mut doc = Document::new();
        let mut parser = HtmlParser::new();
        for chunk in html.chunks(7) {
            parser.feed(&mut doc, chunk);
        }
        parser.finish(&mut doc);
        doc
    }

    #[test]
    fn extracts_title_text_headings_links_and_entities() {
        let html = b"<!doctype html><html><head><title>Test &amp; Page</title>\
            <style>body { color: red; }</style></head><body>\
            <h1>Hello &laquo;world&raquo;</h1><p>First <b>bold</b> line with \
            <a href=\"/docs?a=1&amp;b=2\">a link</a> and an image \
            <img alt=\"picture\">.</p><script>alert('<hi>')</script>\
            <p>Second&nbsp;paragraph.</p></body></html>";
        let doc = parse(html);
        assert_eq!(doc.title.as_str(), "Test & Page");
        let text = doc.text();
        assert!(text.contains("Hello «world»"), "{text:?}");
        assert!(text.contains("First bold line with a link and an image [picture]."));
        assert!(text.contains("Second paragraph."), "{text:?}");
        assert!(!text.contains("color: red"));
        assert!(!text.contains("alert"));
        assert_eq!(doc.links().len(), 1);
        let link = &doc.links()[0];
        assert_eq!(doc.link_url(link), "/docs?a=1&b=2");
        assert_eq!(
            &text[link.text_start as usize..link.text_end as usize],
            "a link"
        );
        assert_eq!(doc.styles().len(), 1);
        assert_eq!(
            &text[doc.styles()[0].start as usize..doc.styles()[0].end as usize],
            "Hello «world»"
        );
    }

    #[test]
    fn chunk_splits_entities_tags_and_utf8_safely() {
        let html = "<p>Привет, <a href=\"/файл\">ссылка</a> &mdash; ok &amp; done</p>".as_bytes();
        let doc = parse(html);
        assert_eq!(doc.text(), "  Привет, ссылка — ok & done");
        assert_eq!(doc.links().len(), 1);
        let link = &doc.links()[0];
        assert_eq!(doc.link_url(link), "/файл");
    }

    #[test]
    fn truncates_large_utf8_without_splitting_a_character_or_losing_text() {
        let mut html = b"<p>".to_vec();
        // 17-byte repeated Russian word + ASCII suffix; 24576 % 17 = 11, so
        // the capacity falls between the two bytes of the next Cyrillic char.
        let word = "Привет ".as_bytes();
        while html.len() < MAX_PAGE_TEXT_BYTES + 300 {
            html.extend_from_slice(word);
        }
        html.extend_from_slice(b"</p>");
        let doc = parse(&html);
        assert!(doc.truncated);
        assert!(doc.text_len() <= MAX_PAGE_TEXT_BYTES);
        assert!(doc.text_len() >= MAX_PAGE_TEXT_BYTES - 4);
        let text = doc.text();
        assert!(!text.is_empty());
        assert!(
            text.starts_with("  Привет Привет"),
            "unexpected prefix: {:?}",
            &text[..text.len().min(48)]
        );
        assert!(core::str::from_utf8(text.as_bytes()).is_ok());
        // Byte length is not fixed for a UTF-8 word; the invariant is a valid
        // character boundary and a bounded loss, not a particular suffix.
        let last = text.chars().last().expect("non-empty truncated text");
        assert!(last != '\u{fffd}');
    }

    #[test]
    fn arbitrary_binary_bytes_stay_bounded_and_utf8_valid() {
        let mut data = Vec::new();
        for round in 0..16u16 {
            data.extend((0..=255u8).map(|b| b.wrapping_add(round as u8)));
        }
        let doc = parse(&data);
        assert!(doc.text_len() <= MAX_PAGE_TEXT_BYTES);
        assert!(core::str::from_utf8(doc.text().as_bytes()).is_ok());
        assert!(doc.text().len() <= doc.text_len());
    }

    #[test]
    fn skips_comments_and_handles_download_attr_and_pre() {
        let html = b"<!-- hidden <p>no</p> --><pre>line 1\n  line 2</pre>\
            <a href=\"file.bin\" download>get file</a>";
        let doc = parse(html);
        assert!(!doc.text().contains("hidden"));
        assert!(doc.text().contains("line 1\n  line 2"), "{:?}", doc.text());
        assert_eq!(doc.links().len(), 1);
        assert!(doc.links()[0].download);
    }

    #[test]
    fn noscript_is_visible_but_script_style_svg_template_stay_hidden() {
        let html = b"<div>Before<script>var hidden_script = 1;</script><style>.hidden_style { color: red; }</style><noscript><p>Enable <a href=\"/enable\">JavaScript</a></p></noscript><svg><text>hidden_svg</text></svg><template><p>hidden_template</p></template>After</div>";
        let doc = parse(html);
        let text = doc.text();
        assert!(text.contains("Before"), "{text:?}");
        assert!(text.contains("Enable JavaScript"), "{text:?}");
        assert!(text.contains("After"), "{text:?}");
        assert!(!text.contains("hidden_script"));
        assert!(!text.contains("hidden_style"));
        assert!(!text.contains("hidden_svg"));
        assert!(!text.contains("hidden_template"));
        assert_eq!(doc.links().len(), 1);
        let link = &doc.links()[0];
        assert_eq!(doc.link_url(link), "/enable");
        assert_eq!(
            &text[link.text_start as usize..link.text_end as usize],
            "JavaScript"
        );
    }

    #[test]
    fn adjacent_anchors_and_blocks_do_not_glue_together() {
        let html = b"<h1>Heading One</h1>\
            <a href=\"/ad\">Advertising</a><a href=\"/about\">About Google</a>\
            <a href=\"/geo\">Google.ge</a><p>Tail</p><h2>Heading Two</h2>";
        let doc = parse(html);
        let text = doc.text();
        assert!(
            text.contains("Advertising About Google Google.ge"),
            "links glued: {text:?}"
        );
        assert!(!text.contains("AdvertisingAbout"));
        assert!(text.contains("Heading One"));
        assert!(text.contains("Heading Two"));
        assert!(text.contains("Tail"));
        let first = text.find("Heading One").unwrap();
        let links = text.find("Advertising About Google Google.ge").unwrap();
        let second = text.find("Heading Two").unwrap();
        assert!(first < links && links < second, "{text:?}");
        assert!(text[links..second].contains("Google.ge\n\n"), "{text:?}");
        assert_eq!(doc.links().len(), 3);
        assert_eq!(
            &text[doc.links()[0].text_start as usize..doc.links()[0].text_end as usize],
            "Advertising"
        );
        assert_eq!(
            &text[doc.links()[1].text_start as usize..doc.links()[1].text_end as usize],
            "About Google"
        );
        assert_eq!(
            &text[doc.links()[2].text_start as usize..doc.links()[2].text_end as usize],
            "Google.ge"
        );
    }

    #[test]
    fn unsupported_scripts_collapse_while_latin_russian_and_punctuation_survive() {
        let html = "<p>Hello Привет — ქართული العربية 日本語 Москва! © 2026</p>".as_bytes();
        let doc = parse(html);
        let text = doc.text();
        assert!(text.contains("Hello Привет —"), "{text:?}");
        assert!(text.contains("Москва! (c) 2026"), "{text:?}");
        assert_eq!(text.matches(OTHER_SCRIPT).count(), 3, "{text:?}");
        assert!(!text.contains('?'), "{text:?}");
        assert!(!text.contains("ქართული"), "{text:?}");

        let title_doc = parse("<title>Привет 日本</title><p>ok</p>".as_bytes());
        assert_eq!(title_doc.title.as_str(), "Привет [other script]");
        let latin_doc = parse("<p>café</p>".as_bytes());
        assert_eq!(latin_doc.text(), "  cafe");
    }

    #[test]
    fn headings_lists_rules_quotes_images_and_table_rows_are_formatted() {
        let html = b"<h1>Title</h1><h2>Subtitle</h2><h3>Section</h3>\
            <p>First paragraph<br>second line.</p>\
            <p>Indented paragraph.</p>\
            <ul><li>b-one</li><li>b-two</li></ul>\
            <ol><li>o-one</li><li>o-two</li></ol>\
            <blockquote>Quoted text</blockquote>\
            <hr>\
            <p><img alt=\"diagram\"> table:</p>\
            <table><tr><td>A</td><td>B</td></tr><tr><td>C</td><td>D</td></tr></table>";
        let doc = parse(html);
        let text = doc.text();
        assert!(text.contains("Title\n\nSubtitle\n\nSection"), "{text:?}");
        assert!(
            text.contains("  First paragraph\nsecond line."),
            "{text:?}"
        );
        assert!(
            text.contains("\n\n  Indented paragraph."),
            "{text:?}"
        );
        assert!(text.contains("- b-one\n- b-two"), "{text:?}");
        assert!(text.contains("1. o-one\n2. o-two"), "{text:?}");
        assert!(text.contains("> Quoted text"), "{text:?}");
        assert!(text.contains(HR_LINE), "{text:?}");
        assert!(text.contains("[diagram] table:"), "{text:?}");
        assert!(text.contains("A B\nC D"), "{text:?}");

        let styles = doc.styles();
        for (level, expected) in [(1u8, "Title"), (2, "Subtitle"), (3, "Section")] {
            let style = styles
                .iter()
                .find(|style| style.flags & STYLE_HR == 0 && (style.flags & 0x0f) == level)
                .expect("heading style");
            assert_eq!(
                &text[style.start as usize..style.end as usize],
                expected
            );
        }
        assert!(styles.iter().any(|style| style.flags & STYLE_HR != 0));
    }

    #[test]
    fn literal_less_than_and_quoted_greater_attributes_stay_readable() {
        let html = b"<p>1 < 2 and 3 > 2; a <- b; final <</p>\
            <p><a title=\"1 > 0\" href=\"/ok?x=1&amp;y=2\">works</a> after.</p>";
        let doc = parse(html);
        let text = doc.text();
        assert!(text.contains("1 < 2 and 3 > 2; a <- b; final <"), "{text:?}");
        assert!(text.contains("works after."), "{text:?}");
        assert!(!text.contains("title="), "{text:?}");
        assert_eq!(doc.links().len(), 1);
        assert_eq!(doc.link_url(&doc.links()[0]), "/ok?x=1&y=2");
        assert_eq!(
            &text[doc.links()[0].text_start as usize..doc.links()[0].text_end as usize],
            "works"
        );

        // A bare '<' at EOF is data as well; finish() must not drop it.
        let tail = parse(b"<p>tail <");
        assert!(tail.text().ends_with("tail <"), "{:?}", tail.text());
    }

    #[test]
    fn title_entities_and_unknown_entities_never_leak_into_body() {
        let doc = parse(
            b"<title>R&D &custom; A &amp; B &frac12; &Aacute;</title><p>body</p>",
        );
        assert_eq!(doc.title.as_str(), "R&D &custom; A & B 1/2 A");
        assert_eq!(doc.text(), "  body");
        assert!(!doc.text().contains("custom"));
        assert!(!doc.text().contains('&'));
    }

    #[test]
    fn raw_text_elements_ignore_xml_self_closing_syntax() {
        let html = b"<script src=\"x.js\"/>hidden_script()</script><p>shown</p>\
            <style/>.hidden_style { color: red }</style>\
            <template/><p>hidden_template</p></template>\
            <svg/>shown_svg";
        let doc = parse(html);
        let text = doc.text();
        assert!(text.contains("shown"), "{text:?}");
        assert!(text.contains("shown_svg"), "{text:?}");
        assert!(!text.contains("hidden_script"), "{text:?}");
        assert!(!text.contains("hidden_style"), "{text:?}");
        assert!(!text.contains("hidden_template"), "{text:?}");
    }

    #[test]
    fn nested_anchor_start_closes_previous_anchor_without_gluing_links() {
        let doc = parse(
            b"<p>alpha <a href=\"/one\">one <a href=\"/two\">two</a> tail</a> omega</p>",
        );
        let text = doc.text();
        assert_eq!(doc.links().len(), 2, "{text:?}");
        assert_eq!(doc.link_url(&doc.links()[0]), "/one");
        assert_eq!(doc.link_url(&doc.links()[1]), "/two");
        assert_eq!(
            &text[doc.links()[0].text_start as usize..doc.links()[0].text_end as usize],
            "one"
        );
        assert_eq!(
            &text[doc.links()[1].text_start as usize..doc.links()[1].text_end as usize],
            "two"
        );
        assert!(text.contains("one two tail omega"), "{text:?}");
        assert!(!text.contains("onetwo"), "{text:?}");
    }

    #[test]
    fn forms_options_math_symbols_and_case_sensitive_entities_are_readable() {
        let html = b"<form><label>Name</label><select><option>One</option>\
            <option>Two</option></select><details><summary>More</summary>\
            <p>Info</p></details><address>Street 1</address></form>\
            <p>&Aacute;&aacute; &le; &ge; &ne; &trade; &rarr; &harr; \
            &minus; &frac34; &#65;&#x42; &unknown;</p>";
        let doc = parse(html);
        let text = doc.text();
        assert!(text.contains("One\nTwo"), "{text:?}");
        assert!(text.contains("More"), "{text:?}");
        assert!(text.contains("Info"), "{text:?}");
        assert!(text.contains("Street 1"), "{text:?}");
        assert!(
            text.contains("Aa <= >= != (TM) → <-> - 3/4 AB &unknown;"),
            "{text:?}"
        );
    }

    #[test]
    fn invalid_numeric_entities_are_preserved_literally() {
        let doc = parse(b"<p>&#x110000; &#xD800; &#0; &#x41;</p>");
        let text = doc.text();
        assert!(text.contains("&#x110000;"), "{text:?}");
        assert!(text.contains("&#xD800;"), "{text:?}");
        assert!(text.contains("A"), "{text:?}");
        assert!(!text.contains('\u{fffd}'), "{text:?}");
    }
}
