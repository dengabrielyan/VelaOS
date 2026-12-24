//! Glyph-metric text layout, soft wrapping and deterministic widget geometry.
//!
//! Every horizontal calculation goes through the embedded IBM Plex Mono face
//! advances from `rustos-type`; line heights and gutters are derived from the
//! same face metrics. Nothing here allocates.

use core::cell::{Cell, UnsafeCell};
use core::sync::atomic::{AtomicBool, Ordering};

use rustos_console::Rect;
use rustos_type::{Face, Rgb};

use crate::{ViewerMode, Viewport, FOOTER_H, MAX_FILE_BYTES, TOOLBAR_H};

pub(crate) const MONO: &Face = &rustos_type::MONO_13;
pub(crate) const SANS_12: &Face = &rustos_type::SANS_12;
pub(crate) const SANS_14: &Face = &rustos_type::SANS_14;
pub(crate) const SANS_SEMIBOLD_12: &Face = &rustos_type::SANS_SEMIBOLD_12;
pub(crate) const SANS_SEMIBOLD_14: &Face = &rustos_type::SANS_SEMIBOLD_14;
pub(crate) const SANS_SEMIBOLD_16: &Face = &rustos_type::SANS_SEMIBOLD_16;

/// Horizontal advance of one mono cell, measured from the baked face.
pub(crate) const MONO_ADVANCE: i32 = {
    match MONO.glyphs[0].advance {
        0 => 8,
        advance => advance as i32,
    }
};

/// Text line box: the face line height plus two pixels of breathing room.
pub(crate) const LINE_HEIGHT: usize = MONO.line_height as usize + 2;

pub(crate) const SANS12_LINE_HEIGHT: i32 = SANS_12.line_height as i32;
pub(crate) const SANS14_LINE_HEIGHT: i32 = SANS_14.line_height as i32;

/// Visual-row checkpoints kept for the most recently laid-out width.
///
/// `MAX_FILE_BYTES` bytes can produce at most `MAX_FILE_BYTES` visual rows
/// (one character per row at a very narrow width), so a stride of 64 rows
/// needs at most 512 checkpoints. All offsets and line numbers fit in `u16`
/// because the preview is capped at 32 KiB (`MAX_FILE_BYTES == 32768`).
const CHECKPOINT_STRIDE: usize = 64;
pub(crate) const MAX_CHECKPOINTS: usize = MAX_FILE_BYTES.div_ceil(CHECKPOINT_STRIDE);

/// Advance of one display character, using the same `?` fallback as
/// `rustos-type`.
#[inline]
pub(crate) fn char_advance(ch: char) -> i32 {
    if ch.is_control() {
        return 0;
    }
    MONO
        .glyph(ch)
        .or_else(|| MONO.glyph('?'))
        .map(|glyph| glyph.advance as i32)
        .unwrap_or(MONO_ADVANCE)
}

/// Measured width of `text` in pixels.
pub(crate) fn measure_px(text: &str) -> i32 {
    text.chars().map(char_advance).sum()
}

pub(crate) fn decimal_digits(mut value: usize) -> usize {
    let mut digits = 1;
    while value >= 10 {
        value /= 10;
        digits += 1;
    }
    digits
}

/// Geometry for painting and hit-free navigation inside a caller rectangle.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Metrics {
    pub body: Rect,
    pub content: Rect,
    pub footer: Rect,
    pub scrollbar: Rect,
    pub toolbar_h: usize,
    pub footer_h: usize,
    pub visible_rows: usize,
    pub line_no_w: usize,
    pub line_divider_x: usize,
}

impl Metrics {
    pub fn new(bounds: Rect, mode: ViewerMode, line_count: usize) -> Self {
        let toolbar_h = TOOLBAR_H.min(bounds.h);
        let body = Rect::new(
            bounds.x,
            bounds.y.saturating_add(toolbar_h),
            bounds.w,
            bounds.h.saturating_sub(toolbar_h),
        );
        let footer_h = if body.h >= 72 {
            FOOTER_H.min(body.h)
        } else {
            0
        };
        let content_y = body.y.saturating_add(8.min(body.h));
        let content_bottom = body
            .bottom()
            .saturating_sub(footer_h)
            .saturating_sub(8.min(body.h.saturating_sub(footer_h)));
        let content_h = content_bottom.saturating_sub(content_y);
        let left = body.x.saturating_add(12.min(body.w));
        let right_limit = body
            .right()
            .saturating_sub(16.min(body.w))
            .max(left);
        let available = right_limit.saturating_sub(left);

        let mut line_no_w = 0;
        if mode == ViewerMode::Text && body.w >= 260 {
            line_no_w = decimal_digits(line_count.max(1)).saturating_mul(MONO_ADVANCE as usize);
            let minimum_text = (MONO_ADVANCE as usize).saturating_mul(12);
            if available < line_no_w.saturating_add(minimum_text).saturating_add(11) {
                line_no_w = 0;
            }
        }
        let line_divider_x = if line_no_w > 0 {
            left.saturating_add(line_no_w).saturating_add(5)
        } else {
            0
        };
        let text_x = if line_no_w > 0 {
            line_divider_x.saturating_add(6)
        } else {
            left
        };
        let content = Rect::new(
            text_x,
            content_y,
            right_limit.saturating_sub(text_x),
            content_h,
        );
        let visible_rows = if content.h >= LINE_HEIGHT {
            content.h / LINE_HEIGHT
        } else {
            0
        };
        let scrollbar_x = body.right().saturating_sub(10.min(body.w));
        let scrollbar = Rect::new(
            scrollbar_x,
            content_y,
            4.min(body.w),
            content_h,
        );
        let footer = Rect::new(
            body.x,
            body.bottom().saturating_sub(footer_h),
            body.w,
            footer_h,
        );

        Self {
            body,
            content,
            footer,
            scrollbar,
            toolbar_h,
            footer_h,
            visible_rows,
            line_no_w,
            line_divider_x,
        }
    }

    /// Search input pill in the toolbar, or an empty rectangle when there is
    /// not enough room for one.
    pub fn search_field(&self, bounds: Rect) -> Rect {
        if self.toolbar_h < 28 || bounds.w < 132 {
            return Rect::default();
        }
        let width = (bounds.w / 3)
            .clamp(112, 224)
            .min(bounds.w.saturating_sub(20));
        if width < 84 {
            return Rect::default();
        }
        Rect::new(
            bounds.right().saturating_sub(width.saturating_add(10)),
            bounds.y.saturating_add(4),
            width,
            28.min(self.toolbar_h.saturating_sub(4)),
        )
    }
}

/// One visual row produced by soft wrapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct VisualRow {
    pub line_no: usize,
    pub line_start: usize,
    pub line_end: usize,
    pub line_next: usize,
    pub seg_start: usize,
    pub seg_end: usize,
    pub first_in_line: bool,
}

/// Cursor state of a [`RowWalker`] before it yields its current row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RowState {
    pub line_no: usize,
    pub line_start: usize,
    pub line_end: usize,
    pub line_next: usize,
    pub seg_start: usize,
}

/// Walking iterator over logical lines split into soft-wrapped visual rows.
pub(crate) struct RowWalker<'a> {
    text: &'a str,
    width_px: i32,
    finished: bool,
    line_no: usize,
    line_start: usize,
    line_end: usize,
    line_next: usize,
    cursor: usize,
}

impl<'a> RowWalker<'a> {
    pub fn new(text: &'a str, width_px: i32) -> Self {
        let width_px = width_px.max(1);
        if text.is_empty() {
            return Self::finished(text, width_px);
        }
        let (line_end, line_next) = find_line(text, 0);
        Self {
            text,
            width_px,
            finished: false,
            line_no: 0,
            line_start: 0,
            line_end,
            line_next,
            cursor: 0,
        }
    }

    /// A walker that yields no rows.
    pub(crate) fn finished(text: &'a str, width_px: i32) -> Self {
        Self {
            text,
            width_px: width_px.max(1),
            finished: true,
            line_no: 0,
            line_start: 0,
            line_end: 0,
            line_next: 0,
            cursor: 0,
        }
    }

    /// Resume a walker at the beginning of a previously captured visual row.
    pub(crate) fn resume(text: &'a str, width_px: i32, state: RowState) -> Self {
        Self {
            text,
            width_px: width_px.max(1),
            finished: false,
            line_no: state.line_no,
            line_start: state.line_start,
            line_end: state.line_end,
            line_next: state.line_next,
            cursor: state.seg_start,
        }
    }

    /// State before the next row is yielded.
    pub(crate) fn state(&self) -> RowState {
        RowState {
            line_no: self.line_no,
            line_start: self.line_start,
            line_end: self.line_end,
            line_next: self.line_next,
            seg_start: self.cursor,
        }
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.finished
    }

    fn advance_line(&mut self) {
        if self.line_next >= self.text.len() {
            self.finished = true;
            return;
        }
        self.line_no += 1;
        self.line_start = self.line_next;
        let (line_end, line_next) = find_line(self.text, self.line_start);
        self.line_end = line_end;
        self.line_next = line_next;
        self.cursor = self.line_start;
    }
}

impl Iterator for RowWalker<'_> {
    type Item = VisualRow;

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }
        let row = if self.line_start == self.line_end {
            VisualRow {
                line_no: self.line_no,
                line_start: self.line_start,
                line_end: self.line_end,
                line_next: self.line_next,
                seg_start: self.line_start,
                seg_end: self.line_start,
                first_in_line: true,
            }
        } else {
            let line = &self.text[self.line_start..self.line_end];
            let start_in_line = self.cursor.saturating_sub(self.line_start);
            let (end_in_line, next_in_line) =
                next_segment(line, start_in_line, self.width_px);
            let end = self.line_start + end_in_line;
            let next = self.line_start + next_in_line;
            let row = VisualRow {
                line_no: self.line_no,
                line_start: self.line_start,
                line_end: self.line_end,
                line_next: self.line_next,
                seg_start: self.cursor,
                seg_end: end,
                first_in_line: self.cursor == self.line_start,
            };
            if next_in_line >= line.len() {
                self.advance_line();
            } else {
                self.cursor = next;
            }
            return Some(row);
        };

        self.advance_line();
        Some(row)
    }
}

fn find_line(text: &str, start: usize) -> (usize, usize) {
    match text[start..].find('\n') {
        Some(offset) => {
            let end = start + offset;
            (end, end + 1)
        }
        None => (text.len(), text.len()),
    }
}

/// Characters that continue the previous grapheme cluster rather than
/// starting a new one. This covers combining marks (including Cyrillic
/// combining marks), variation selectors, emoji modifiers, ZWNJ/ZWJ and the
/// common Indic/Thai/Tibetan combining ranges without external dependencies.
fn is_grapheme_extend(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x0300..=0x036F
            | 0x0483..=0x0489
            | 0x0591..=0x05BD
            | 0x05BF
            | 0x05C1..=0x05C2
            | 0x05C4..=0x05C5
            | 0x05C7
            | 0x0610..=0x061A
            | 0x064B..=0x065F
            | 0x0670
            | 0x06D6..=0x06DC
            | 0x06DF..=0x06E4
            | 0x06E7..=0x06E8
            | 0x06EA..=0x06ED
            | 0x0711
            | 0x0730..=0x074A
            | 0x07A6..=0x07B0
            | 0x07EB..=0x07F3
            | 0x0816..=0x0819
            | 0x081B..=0x0823
            | 0x0825..=0x0827
            | 0x0829..=0x082D
            | 0x0859..=0x085B
            | 0x08D3..=0x08E1
            | 0x08E3..=0x0902
            | 0x093A
            | 0x093C
            | 0x0941..=0x0948
            | 0x094D
            | 0x0951..=0x0957
            | 0x0962..=0x0963
            | 0x0981
            | 0x09BC
            | 0x09C1..=0x09C4
            | 0x09CD
            | 0x09E2..=0x09E3
            | 0x09FE
            | 0x0A01..=0x0A02
            | 0x0A3C
            | 0x0A41..=0x0A42
            | 0x0A47..=0x0A48
            | 0x0A4B..=0x0A4D
            | 0x0A51
            | 0x0A70..=0x0A71
            | 0x0A75
            | 0x0A81..=0x0A82
            | 0x0ABC
            | 0x0AC1..=0x0AC5
            | 0x0AC7..=0x0AC8
            | 0x0ACD
            | 0x0AE2..=0x0AE3
            | 0x0AFA..=0x0AFF
            | 0x0B01
            | 0x0B3C
            | 0x0B3F
            | 0x0B41..=0x0B44
            | 0x0B4D
            | 0x0B56
            | 0x0B62..=0x0B63
            | 0x0B82
            | 0x0BC0
            | 0x0BCD
            | 0x0C00
            | 0x0C04
            | 0x0C3E..=0x0C40
            | 0x0C46..=0x0C48
            | 0x0C4A..=0x0C4D
            | 0x0C55..=0x0C56
            | 0x0C62..=0x0C63
            | 0x0C81
            | 0x0CBC
            | 0x0CBF
            | 0x0CC6
            | 0x0CCC..=0x0CCD
            | 0x0CE2..=0x0CE3
            | 0x0D00..=0x0D01
            | 0x0D3B..=0x0D3C
            | 0x0D41..=0x0D44
            | 0x0D4D
            | 0x0D62..=0x0D63
            | 0x0DCA
            | 0x0DD2..=0x0DD4
            | 0x0DD6
            | 0x0E31
            | 0x0E34..=0x0E3A
            | 0x0E47..=0x0E4E
            | 0x0EB1
            | 0x0EB4..=0x0EBC
            | 0x0EC8..=0x0ECD
            | 0x0F18..=0x0F19
            | 0x0F35
            | 0x0F37
            | 0x0F39
            | 0x0F71..=0x0F7E
            | 0x0F80..=0x0F84
            | 0x0F86..=0x0F87
            | 0x0F8D..=0x0F97
            | 0x0F99..=0x0FBC
            | 0x0FC6
            | 0x102D..=0x1030
            | 0x1032..=0x1037
            | 0x1039..=0x103A
            | 0x103D..=0x103E
            | 0x1058..=0x1059
            | 0x105E..=0x1060
            | 0x1071..=0x1074
            | 0x1082
            | 0x1085..=0x1086
            | 0x108D
            | 0x109D
            | 0x135D..=0x135F
            | 0x1712..=0x1714
            | 0x1732..=0x1734
            | 0x1752..=0x1753
            | 0x1772..=0x1773
            | 0x17B4..=0x17B5
            | 0x17B7..=0x17BD
            | 0x17C6
            | 0x17C9..=0x17D3
            | 0x17DD
            | 0x180B..=0x180D
            | 0x1885..=0x1886
            | 0x18A9
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x200C..=0x200D
            | 0x20D0..=0x20FF
            | 0x2DE0..=0x2DFF
            | 0x302A..=0x302F
            | 0x3099..=0x309A
            | 0xA66F..=0xA672
            | 0xA674..=0xA67D
            | 0xA69E..=0xA69F
            | 0xA6F0..=0xA6F1
            | 0xA802
            | 0xA806
            | 0xA80B
            | 0xA825..=0xA826
            | 0xA8C4..=0xA8C5
            | 0xA8E0..=0xA8F1
            | 0xA926..=0xA92D
            | 0xA947..=0xA951
            | 0xA980..=0xA982
            | 0xA9B3
            | 0xA9B6..=0xA9B9
            | 0xA9BC..=0xA9BD
            | 0xA9E5
            | 0xAA29..=0xAA2E
            | 0xAA31..=0xAA32
            | 0xAA35..=0xAA36
            | 0xAA43
            | 0xAA4C
            | 0xAA7C
            | 0xAAB0
            | 0xAAB2..=0xAAB4
            | 0xAAB7..=0xAAB8
            | 0xAABE..=0xAABF
            | 0xAAC1
            | 0xAAEC..=0xAAED
            | 0xAAF6
            | 0xABE5
            | 0xABE8
            | 0xABED
            | 0xFB1E
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0x101FD
            | 0x102E0
            | 0x10376..=0x1037A
            | 0x10A01..=0x10A03
            | 0x10A05..=0x10A06
            | 0x10A0C..=0x10A0F
            | 0x10A38..=0x10A3A
            | 0x10A3F
            | 0x10AE5..=0x10AE6
            | 0x11001
            | 0x11038..=0x11046
            | 0x1107F..=0x11081
            | 0x110B3..=0x110B6
            | 0x110B9..=0x110BA
            | 0x11100..=0x11102
            | 0x11127..=0x1112B
            | 0x1112D..=0x11134
            | 0x11173
            | 0x11180..=0x11181
            | 0x111B6..=0x111BE
            | 0x111CA..=0x111CC
            | 0x1122F..=0x11231
            | 0x11234
            | 0x11236..=0x11237
            | 0x1123E
            | 0x112DF
            | 0x112E3..=0x112EA
            | 0x11300..=0x11301
            | 0x1133B..=0x1133C
            | 0x11340
            | 0x11366..=0x1136C
            | 0x11370..=0x11374
            | 0x11438..=0x1143F
            | 0x11442..=0x11444
            | 0x11446
            | 0x114B3..=0x114B8
            | 0x114BA
            | 0x114BF..=0x114C0
            | 0x114C2..=0x114C3
            | 0x115B2..=0x115B5
            | 0x115BC..=0x115BD
            | 0x115BF..=0x115C0
            | 0x115DC..=0x115DD
            | 0x11633..=0x1163A
            | 0x1163D
            | 0x1163F..=0x11640
            | 0x116AB
            | 0x116AD
            | 0x116B0..=0x116B5
            | 0x116B7
            | 0x1171D..=0x1171F
            | 0x11722..=0x11725
            | 0x11727..=0x1172B
            | 0x11C30..=0x11C36
            | 0x11C38..=0x11C3D
            | 0x11C3F
            | 0x11C92..=0x11CA7
            | 0x11CAA..=0x11CB0
            | 0x11CB2..=0x11CB3
            | 0x11CB5..=0x11CB6
            | 0x11D31..=0x11D36
            | 0x11D3A
            | 0x11D3C..=0x11D3D
            | 0x11D3F..=0x11D45
            | 0x11D47
            | 0x16AF0..=0x16AF4
            | 0x16B30..=0x16B36
            | 0x16F8F..=0x16F92
            | 0x1BC9D..=0x1BC9E
            | 0x1D167..=0x1D169
            | 0x1D17B..=0x1D182
            | 0x1D185..=0x1D18B
            | 0x1D1AA..=0x1D1AD
            | 0x1D242..=0x1D244
            | 0x1DA00..=0x1DA36
            | 0x1DA3B..=0x1DA6C
            | 0x1DA75
            | 0x1DA84
            | 0x1DA9B..=0x1DA9F
            | 0x1DAA1..=0x1DAAF
            | 0x1E000..=0x1E006
            | 0x1E008..=0x1E018
            | 0x1E01B..=0x1E021
            | 0x1E023..=0x1E024
            | 0x1E026..=0x1E02A
            | 0x1E8D0..=0x1E8D6
            | 0x1E944..=0x1E94A
            | 0x1F3FB..=0x1F3FF
            | 0xE0100..=0xE01EF
    )
}

#[inline]
fn is_regional_indicator(ch: char) -> bool {
    matches!(ch as u32, 0x1F1E6..=0x1F1FF)
}

#[inline]
fn is_non_breaking_space(ch: char) -> bool {
    matches!(ch as u32, 0x00A0 | 0x2007 | 0x202F)
}

#[inline]
fn is_break_after(ch: char) -> bool {
    matches!(ch, '-' | '/' | ',' | ';' | '\u{2013}' | '\u{2014}')
        || (ch.is_whitespace() && !is_non_breaking_space(ch))
}

/// Split one logical line at a word boundary when possible, otherwise at a
/// grapheme-cluster boundary. Returns `(end_byte, next_start_byte)` relative
/// to `line`.
///
/// Combining marks, variation selectors, emoji modifiers, ZWJ sequences and
/// regional-indicator pairs stay attached to their base character even when
/// the resulting cluster is wider than `max_px`. Non-breaking spaces are not
/// treated as break opportunities.
fn next_segment(line: &str, start: usize, max_px: i32) -> (usize, usize) {
    if start >= line.len() {
        return (line.len(), line.len());
    }
    let max_px = max_px.max(1);
    let mut width = 0i32;
    let mut end = start;
    let mut last_break: Option<(usize, usize)> = None;
    let mut pending_break: Option<(usize, usize)> = None;
    let mut join_next = false;
    let mut prev_regional = false;

    for (offset, ch) in line[start..].char_indices() {
        let regional = is_regional_indicator(ch);
        let pairs_regional = regional && prev_regional;
        let extend = join_next || pairs_regional || is_grapheme_extend(ch);
        if !extend {
            // The previous cluster is complete, so a break opportunity after
            // it (for example after a space) becomes usable.
            if let Some(break_at) = pending_break {
                last_break = Some(break_at);
            }
            let advance = char_advance(ch);
            if width > 0 && width.saturating_add(advance) > max_px {
                break;
            }
        }
        let advance = char_advance(ch);
        width = width.saturating_add(advance);
        let char_end = start + offset + ch.len_utf8();
        end = char_end;
        join_next = ch == '\u{200D}';
        if regional {
            prev_regional = !pairs_regional;
        } else {
            prev_regional = false;
        }
        if extend || join_next {
            pending_break = None;
        } else if is_break_after(ch) {
            pending_break = Some((char_end, char_end));
        } else {
            pending_break = None;
        }
    }

    if end >= line.len() {
        return (line.len(), line.len());
    }
    if let Some((break_end, break_next)) = last_break {
        if break_end > start {
            return (break_end, break_next);
        }
    }
    if end == start {
        if let Some(ch) = line[start..].chars().next() {
            end = start + ch.len_utf8();
        }
    }
    (end, end)
}

/// Cached wrapping layout for one content width.
///
/// Building the cache performs one full `RowWalker` pass and records a
/// checkpoint every [`CHECKPOINT_STRIDE`] rows. Subsequent total-row counts,
/// byte-to-row lookups, row starts, viewports and paint iterators reuse the
/// checkpoints and take at most [`CHECKPOINT_STRIDE`] row steps instead of
/// scanning the whole file.
///
/// The public `&self` methods (`viewport`, `paint`, `search_rect`) can refresh
/// the cache on width changes and repeated calls. A tiny spin lock guards the
/// interior-mutable state so `Viewer` keeps its `Send + Sync` and `const fn
/// new()` contract without any allocator. No references to the guarded state
/// escape: every operation returns a copied value (or a walker that borrows
/// only the immutable text).
pub(crate) struct LayoutCache {
    locked: AtomicBool,
    state: UnsafeCell<LayoutState>,
}

// SAFETY: all access to `state` goes through `LayoutCache::with`, which holds
// `locked` for the whole operation. `LayoutState` contains only `Cell`s and
// plain data; no reference into the `UnsafeCell` is handed out.
unsafe impl Sync for LayoutCache {}

struct CacheGuard<'a>(&'a AtomicBool);

impl Drop for CacheGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl LayoutCache {
    pub const fn new() -> Self {
        Self {
            locked: AtomicBool::new(false),
            state: UnsafeCell::new(LayoutState::new()),
        }
    }

    fn with<R>(&self, f: impl FnOnce(&LayoutState) -> R) -> R {
        while self
            .locked
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        let guard = CacheGuard(&self.locked);
        // SAFETY: the lock is held until `guard` is dropped after `f` returns;
        // `LayoutState` only mutates through its `Cell`s and no borrow of it
        // escapes the closure.
        let state = unsafe { &*self.state.get() };
        let result = f(state);
        drop(guard);
        result
    }

    /// Drop all cached layout information (used when the file changes).
    pub fn invalidate(&self) {
        self.with(|state| state.invalidate());
    }

    /// Ensure checkpoints exist for `width_px` and return the total row count.
    #[cfg(test)]
    pub fn ensure(&self, text: &str, width_px: i32) -> usize {
        self.with(|state| state.ensure(text, width_px))
    }

    /// Cached viewport for `(text at width_px, visible_rows, anchor_byte)`.
    pub fn viewport(
        &self,
        text: &str,
        width_px: i32,
        visible_rows: usize,
        anchor_byte: usize,
    ) -> Viewport {
        self.with(|state| state.viewport(text, width_px, visible_rows, anchor_byte))
    }

    /// Row containing `byte`, clamped to the final row.
    pub fn row_for_byte(&self, text: &str, width_px: i32, byte: usize) -> usize {
        self.with(|state| state.row_for_byte(text, width_px, byte))
    }

    /// First byte of visual row `wanted` (`text.len()` past the end).
    pub fn row_start_byte(&self, text: &str, width_px: i32, wanted: usize) -> usize {
        self.with(|state| state.row_start_byte(text, width_px, wanted))
    }

    /// A `RowWalker` positioned at absolute visual row `row`.
    pub fn walker_at_row<'a>(&self, text: &'a str, width_px: i32, row: usize) -> RowWalker<'a> {
        self.with(|state| state.walker_at_row(text, width_px, row))
    }

    #[cfg(test)]
    pub(crate) fn build_count(&self) -> u32 {
        self.with(|state| state.build_count())
    }

    #[cfg(test)]
    pub(crate) fn row_resume_count(&self) -> u32 {
        self.with(|state| state.row_resume_count())
    }
}

struct LayoutState {
    valid: Cell<bool>,
    width: Cell<i32>,
    total_rows: Cell<usize>,
    cp_count: Cell<usize>,
    cp_seg: [Cell<u16>; MAX_CHECKPOINTS],
    cp_line_start: [Cell<u16>; MAX_CHECKPOINTS],
    cp_line_no: [Cell<u16>; MAX_CHECKPOINTS],

    vp_valid: Cell<bool>,
    vp_width: Cell<i32>,
    vp_visible: Cell<usize>,
    vp_anchor: Cell<usize>,
    vp: Cell<Viewport>,

    row_valid: Cell<bool>,
    row_width: Cell<i32>,
    row_index: Cell<usize>,
    row_state: Cell<RowState>,

    #[cfg(test)]
    builds: Cell<u32>,
    #[cfg(test)]
    row_resumes: Cell<u32>,
}

impl LayoutState {
    pub const fn new() -> Self {
        Self {
            valid: Cell::new(false),
            width: Cell::new(0),
            total_rows: Cell::new(0),
            cp_count: Cell::new(0),
            cp_seg: [const { Cell::new(0) }; MAX_CHECKPOINTS],
            cp_line_start: [const { Cell::new(0) }; MAX_CHECKPOINTS],
            cp_line_no: [const { Cell::new(0) }; MAX_CHECKPOINTS],
            vp_valid: Cell::new(false),
            vp_width: Cell::new(0),
            vp_visible: Cell::new(0),
            vp_anchor: Cell::new(0),
            vp: Cell::new(Viewport {
                top_row: 0,
                total_rows: 0,
                visible_rows: 0,
            }),
            row_valid: Cell::new(false),
            row_width: Cell::new(0),
            row_index: Cell::new(0),
            row_state: Cell::new(RowState {
                line_no: 0,
                line_start: 0,
                line_end: 0,
                line_next: 0,
                seg_start: 0,
            }),
            #[cfg(test)]
            builds: Cell::new(0),
            #[cfg(test)]
            row_resumes: Cell::new(0),
        }
    }

    /// Drop all cached layout information (used when the file changes).
    pub fn invalidate(&self) {
        self.valid.set(false);
        self.vp_valid.set(false);
        self.row_valid.set(false);
    }

    /// Ensure checkpoints exist for `width_px` and return the total row count.
    pub fn ensure(&self, text: &str, width_px: i32) -> usize {
        let width_px = width_px.max(1);
        if self.valid.get() && self.width.get() == width_px {
            return self.total_rows.get();
        }
        #[cfg(test)]
        self.builds.set(self.builds.get().saturating_add(1));
        let mut count = 0usize;
        let mut cp_count = 0usize;
        for (index, row) in RowWalker::new(text, width_px).enumerate() {
            if index % CHECKPOINT_STRIDE == 0 && cp_count < MAX_CHECKPOINTS {
                debug_assert!(row.seg_start <= u16::MAX as usize);
                debug_assert!(row.line_start <= u16::MAX as usize);
                debug_assert!(row.line_no <= u16::MAX as usize);
                self.cp_seg[cp_count].set(row.seg_start as u16);
                self.cp_line_start[cp_count].set(row.line_start as u16);
                self.cp_line_no[cp_count].set(row.line_no as u16);
                cp_count += 1;
            }
            count += 1;
        }
        self.total_rows.set(count);
        self.cp_count.set(cp_count);
        self.width.set(width_px);
        self.valid.set(true);
        self.vp_valid.set(false);
        self.row_valid.set(false);
        count
    }

    fn walker_from_checkpoint<'a>(
        &self,
        text: &'a str,
        width_px: i32,
        cp_index: usize,
    ) -> RowWalker<'a> {
        let seg_start = self.cp_seg[cp_index].get() as usize;
        let line_start = self.cp_line_start[cp_index].get() as usize;
        let line_no = self.cp_line_no[cp_index].get() as usize;
        let (line_end, line_next) = find_line(text, line_start);
        RowWalker::resume(
            text,
            width_px,
            RowState {
                line_no,
                line_start,
                line_end,
                line_next,
                seg_start,
            },
        )
    }

    /// Cached viewport for `(text at width_px, visible_rows, anchor_byte)`.
    pub fn viewport(
        &self,
        text: &str,
        width_px: i32,
        visible_rows: usize,
        anchor_byte: usize,
    ) -> Viewport {
        if text.is_empty() {
            return Viewport::default();
        }
        let width = width_px.max(1);
        let anchor = anchor_byte.min(text.len().saturating_sub(1));
        if self.vp_valid.get()
            && self.vp_width.get() == width
            && self.vp_visible.get() == visible_rows
            && self.vp_anchor.get() == anchor
        {
            return self.vp.get();
        }
        let total = self.ensure(text, width);
        let capacity = visible_rows.max(1);
        let max_top = total.saturating_sub(capacity);
        let row = if self.row_valid.get()
            && self.row_width.get() == width
            && self.row_index.get() < total
            && self.row_state.get().seg_start == anchor
        {
            self.row_index.get()
        } else {
            self.row_for_byte(text, width, anchor)
        };
        let top = row.min(max_top);
        let vp = Viewport {
            top_row: top,
            total_rows: total,
            visible_rows: visible_rows.min(total),
        };
        self.vp_width.set(width);
        self.vp_visible.set(visible_rows);
        self.vp_anchor.set(anchor);
        self.vp.set(vp);
        self.vp_valid.set(true);
        vp
    }

    /// Row containing `byte`, clamped to the final row.
    pub fn row_for_byte(&self, text: &str, width_px: i32, byte: usize) -> usize {
        if text.is_empty() {
            return 0;
        }
        let width = width_px.max(1);
        let total = self.ensure(text, width);
        if total == 0 {
            return 0;
        }
        let byte = byte.min(text.len());
        let cp_count = self.cp_count.get();
        let mut lo = 0usize;
        let mut hi = cp_count;
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.cp_seg[mid].get() as usize <= byte {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let cp_index = lo.saturating_sub(1).min(cp_count.saturating_sub(1));
        let mut walker = self.walker_from_checkpoint(text, width, cp_index);
        let mut index = cp_index * CHECKPOINT_STRIDE;
        while index < total {
            let Some(row) = walker.next() else {
                break;
            };
            if row.seg_start == row.seg_end {
                if byte <= row.line_start {
                    return index;
                }
            } else if (byte >= row.seg_start && byte < row.seg_end)
                || (byte == row.line_end && row.seg_end == row.line_end)
            {
                return index;
            }
            if byte < row.line_start {
                return index.saturating_sub(1);
            }
            index += 1;
        }
        total.saturating_sub(1)
    }

    /// First byte of visual row `wanted` (`text.len()` past the end).
    pub fn row_start_byte(&self, text: &str, width_px: i32, wanted: usize) -> usize {
        let width = width_px.max(1);
        let total = self.ensure(text, width);
        if total == 0 || wanted >= total {
            return text.len();
        }
        let mut walker = self.walker_at_row(text, width, wanted);
        walker.next().map(|row| row.seg_start).unwrap_or(text.len())
    }

    /// A `RowWalker` positioned at absolute visual row `row`.
    ///
    /// Reuses the last requested row state when possible; otherwise resumes
    /// from the nearest checkpoint and advances at most
    /// [`CHECKPOINT_STRIDE`] rows.
    pub fn walker_at_row<'a>(&self, text: &'a str, width_px: i32, row: usize) -> RowWalker<'a> {
        let width = width_px.max(1);
        let total = self.ensure(text, width);
        if total == 0 || row >= total {
            return RowWalker::finished(text, width);
        }
        if self.row_valid.get()
            && self.row_width.get() == width
            && self.row_index.get() == row
        {
            return RowWalker::resume(text, width, self.row_state.get());
        }
        #[cfg(test)]
        self.row_resumes.set(self.row_resumes.get().saturating_add(1));
        let cp_count = self.cp_count.get();
        if cp_count == 0 {
            return RowWalker::finished(text, width);
        }
        let cp_index = (row / CHECKPOINT_STRIDE).min(cp_count - 1);
        let mut walker = self.walker_from_checkpoint(text, width, cp_index);
        let mut index = cp_index * CHECKPOINT_STRIDE;
        while index < row {
            if walker.next().is_none() {
                return RowWalker::finished(text, width);
            }
            index += 1;
        }
        if walker.is_finished() {
            return walker;
        }
        self.row_index.set(row);
        self.row_state.set(walker.state());
        self.row_width.set(width);
        self.row_valid.set(true);
        walker
    }

    #[cfg(test)]
    pub(crate) fn build_count(&self) -> u32 {
        self.builds.get()
    }

    #[cfg(test)]
    pub(crate) fn row_resume_count(&self) -> u32 {
        self.row_resumes.get()
    }
}

#[cfg(test)]
pub(crate) fn total_rows(text: &str, width_px: i32) -> usize {
    RowWalker::new(text, width_px).count()
}

#[cfg(test)]
pub(crate) fn row_for_byte(text: &str, width_px: i32, byte: usize) -> usize {
    let byte = byte.min(text.len());
    let mut last = 0usize;
    for (index, row) in RowWalker::new(text, width_px).enumerate() {
        last = index;
        if row.seg_start == row.seg_end {
            if byte <= row.line_start {
                return index;
            }
        } else if (byte >= row.seg_start && byte < row.seg_end)
            || (byte == row.line_end && row.seg_end == row.line_end)
        {
            return index;
        }
        if byte < row.line_start {
            return index.saturating_sub(1);
        }
    }
    last
}

#[cfg(test)]
pub(crate) fn row_start_byte(text: &str, width_px: i32, wanted: usize) -> usize {
    RowWalker::new(text, width_px)
        .nth(wanted)
        .map(|row| row.seg_start)
        .unwrap_or(text.len())
}

/// Dynamic number of bytes shown per hex row for the available text width.
pub(crate) fn binary_bytes_per_row(width_px: i32) -> usize {
    let advance = MONO_ADVANCE.max(1);
    let cells = (width_px.max(1) / advance) as usize;
    for &bytes in &[16usize, 8, 4, 2, 1] {
        // 8 offset cells + two spaces + 3 cells per byte + one gap + ASCII.
        let required = 8 + 2 + bytes * 3 + 1 + bytes;
        if cells >= required {
            return bytes;
        }
    }
    1
}

pub(crate) fn rgb(color: rustos_console::text::Color) -> Rgb {
    Rgb::new(color.r, color.g, color.b)
}
