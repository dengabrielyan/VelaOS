//! USB HID boot keyboard/mouse decoding and a bounded report-descriptor
//! parser for generic relative/absolute pointer devices.

/// Semantic key matching `rustos_gui::input::Key` without a GUI dependency.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HidKey {
    Char(u8),
    Enter,
    Escape,
    Start,
    Tab,
    Backspace,
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HidEvent {
    Key {
        key: HidKey,
        shift: bool,
        ctrl: bool,
        alt: bool,
    },
    Mouse {
        dx: i32,
        dy: i32,
        wheel: i8,
        buttons: u8,
    },
    Absolute {
        x: i32,
        y: i32,
        min_x: i32,
        max_x: i32,
        min_y: i32,
        max_y: i32,
        buttons: u8,
        wheel: i8,
    },
}

/// Up to two simultaneous key presses may arrive in one keyboard report
/// (the boot report has room for six, extra events are ignored only on overflow).
#[derive(Clone, Copy, Debug)]
pub struct HidEvents {
    events: [Option<HidEvent>; 8],
    len: usize,
}

impl HidEvents {
    pub const fn new() -> Self {
        Self { events: [None; 8], len: 0 }
    }

    fn push(&mut self, event: HidEvent) {
        if self.len < self.events.len() {
            self.events[self.len] = Some(event);
            self.len += 1;
        }
    }

    pub fn as_slice(&self) -> &[Option<HidEvent>] {
        &self.events[..self.len]
    }

    pub fn iter(&self) -> impl Iterator<Item = HidEvent> + '_ {
        self.events[..self.len].iter().flatten().copied()
    }
}

impl Default for HidEvents {
    fn default() -> Self {
        Self::new()
    }
}

/// Boot keyboard: 8-byte report (modifiers, reserved, six HID usages).
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyboardDecoder {
    previous: [u8; 6],
    modifiers: u8,
}

impl KeyboardDecoder {
    pub const fn new() -> Self {
        Self { previous: [0; 6], modifiers: 0 }
    }

    pub fn decode(&mut self, report: &[u8]) -> HidEvents {
        let mut out = HidEvents::new();
        if report.len() < 8 {
            return out;
        }
        let modifiers = report[0];
        self.modifiers = modifiers;
        let rollover = report[2] == 0x01
            && report[3] == 0x01
            && report[4] == 0x01
            && report[5] == 0x01
            && report[6] == 0x01
            && report[7] == 0x01;
        if rollover {
            return out;
        }
        let shift = modifiers & 0x22 != 0;
        let ctrl = modifiers & 0x11 != 0;
        let alt = modifiers & 0x44 != 0;
        let mut next = [0u8; 6];
        next.copy_from_slice(&report[2..8]);
        for usage in next {
            if usage == 0 || self.previous.contains(&usage) {
                continue;
            }
            if let Some(key) = key_from_usage(usage, shift, ctrl) {
                out.push(HidEvent::Key { key, shift, ctrl, alt });
            }
        }
        self.previous = next;
        out
    }
}

/// HID usage ID to semantic key (US layout).
pub fn key_from_usage(usage: u8, shift: bool, ctrl: bool) -> Option<HidKey> {
    let ch = match usage {
        0x04..=0x1d => {
            let mut c = b'a' + (usage - 0x04);
            if ctrl {
                c = c - b'a' + 1;
            } else if shift {
                c = c.to_ascii_uppercase();
            }
            return Some(HidKey::Char(c));
        }
        0x1e..=0x27 => {
            let (normal, shifted) = match usage {
                0x1e => (b'1', b'!'),
                0x1f => (b'2', b'@'),
                0x20 => (b'3', b'#'),
                0x21 => (b'4', b'$'),
                0x22 => (b'5', b'%'),
                0x23 => (b'6', b'^'),
                0x24 => (b'7', b'&'),
                0x25 => (b'8', b'*'),
                0x26 => (b'9', b'('),
                0x27 => (b'0', b')'),
                _ => unreachable!(),
            };
            if shift { shifted } else { normal }
        }
        0x28 => return Some(HidKey::Enter),
        0x29 => return Some(HidKey::Escape),
        0x2a => return Some(HidKey::Backspace),
        0x2b => return Some(HidKey::Tab),
        0x2c => b' ',
        0x2d => if shift { b'_' } else { b'-' },
        0x2e => if shift { b'+' } else { b'=' },
        0x2f => if shift { b'{' } else { b'[' },
        0x30 => if shift { b'}' } else { b']' },
        0x31 => if shift { b'|' } else { b'\\' },
        0x33 => if shift { b':' } else { b';' },
        0x34 => if shift { b'"' } else { b'\'' },
        0x35 => if shift { b'~' } else { b'`' },
        0x36 => if shift { b'<' } else { b',' },
        0x37 => if shift { b'>' } else { b'.' },
        0x38 => if shift { b'?' } else { b'/' },
        0x3a => return Some(HidKey::Start),
        0x4f => return Some(HidKey::Right),
        0x50 => return Some(HidKey::Left),
        0x51 => return Some(HidKey::Down),
        0x52 => return Some(HidKey::Up),
        0x4a => return Some(HidKey::Home),
        0x4d => return Some(HidKey::End),
        0x4b => return Some(HidKey::PageUp),
        0x4e => return Some(HidKey::PageDown),
        0x4c => return Some(HidKey::Delete),
        _ => return None,
    };
    Some(HidKey::Char(ch))
}

/// Boot mouse: byte 0 buttons, signed X/Y and optional signed wheel.
#[derive(Clone, Copy, Debug, Default)]
pub struct MouseDecoder {
    last_buttons: u8,
}

impl MouseDecoder {
    pub const fn new() -> Self {
        Self { last_buttons: 0 }
    }

    pub fn decode(&mut self, report: &[u8]) -> HidEvents {
        let mut out = HidEvents::new();
        if report.len() < 3 {
            return out;
        }
        let buttons = report[0] & 0x07;
        let dx = report[1] as i8 as i32;
        let dy = report[2] as i8 as i32;
        let wheel = if report.len() >= 4 { report[3] as i8 } else { 0 };
        if dx != 0 || dy != 0 || wheel != 0 || buttons != self.last_buttons {
            out.push(HidEvent::Mouse { dx, dy, wheel, buttons });
            self.last_buttons = buttons;
        }
        out
    }
}

/// Application collection hint from HID report descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HidApplication {
    Other,
    Pointer,
    Mouse,
    Keyboard,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HidField {
    pub usage_page: u16,
    pub usage: u16,
    pub bit_offset: u16,
    pub size: u8,
    pub logical_min: i32,
    pub logical_max: i32,
    pub relative: bool,
}

#[derive(Clone, Copy, Debug)]
struct ReportLayout {
    report_id: u8,
    bit_len: u16,
    fields: [HidField; 12],
    field_count: usize,
}

impl ReportLayout {
    const fn empty(report_id: u8) -> Self {
        Self {
            report_id,
            bit_len: 0,
            fields: [HidField {
                usage_page: 0,
                usage: 0,
                bit_offset: 0,
                size: 0,
                logical_min: 0,
                logical_max: 0,
                relative: false,
            }; 12],
            field_count: 0,
        }
    }
}

/// Bounded parsed HID report descriptor.
#[derive(Clone, Copy, Debug)]
pub struct HidReportDescriptor {
    pub application: HidApplication,
    reports: [ReportLayout; 2],
    report_count: usize,
}

impl HidReportDescriptor {
    pub const fn empty() -> Self {
        Self {
            application: HidApplication::Other,
            reports: [ReportLayout::empty(0), ReportLayout::empty(0)],
            report_count: 0,
        }
    }

    /// Parse short-item HID report descriptor. Unknown/reserved items are
    /// skipped by their declared length; malformed lengths return `None`.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        #[derive(Clone, Copy)]
        struct Global {
            usage_page: u16,
            logical_min: i32,
            logical_max: i32,
            report_size: u16,
            report_count: u16,
            report_id: u8,
        }
        let mut global = Global {
            usage_page: 0,
            logical_min: 0,
            logical_max: 0,
            report_size: 0,
            report_count: 0,
            report_id: 0,
        };
        let mut stack = [global; 4];
        let mut stack_len = 0usize;
        let mut usages = [0u32; 16];
        let mut usage_len = 0usize;
        let mut usage_min: Option<u32> = None;
        let mut usage_max: Option<u32> = None;
        let mut out = Self::empty();

        let clear_local = |usage_len: &mut usize,
                           usage_min: &mut Option<u32>,
                           usage_max: &mut Option<u32>| {
            *usage_len = 0;
            *usage_min = None;
            *usage_max = None;
        };

        let mut i = 0usize;
        while i < bytes.len() {
            let prefix = bytes[i];
            i += 1;
            if prefix == 0xfe {
                if i + 2 > bytes.len() {
                    return None;
                }
                let len = bytes[i] as usize;
                i += 2 + len;
                if i > bytes.len() {
                    return None;
                }
                continue;
            }
            let size = match prefix & 3 {
                0 => 0usize,
                1 => 1,
                2 => 2,
                _ => 4,
            };
            if i + size > bytes.len() {
                return None;
            }
            let mut raw = 0u32;
            for b in 0..size {
                raw |= (bytes[i + b] as u32) << (8 * b);
            }
            let signed_value = if size == 0 {
                0
            } else {
                let shift = 32 - (size as u32 * 8);
                ((raw << shift) as i32) >> shift
            };
            i += size;

            let item_type = (prefix >> 2) & 0x3;
            let tag = prefix >> 4;
            match item_type {
                1 => {
                    // Global items.
                    match tag {
                        0 => global.usage_page = raw as u16,
                        1 => global.logical_min = signed_value,
                        2 => global.logical_max = signed_value,
                        // Tags 3..6 are Physical Minimum/Maximum, Unit
                        // Exponent and Unit. They do not affect bit layout
                        // and must not be mistaken for Report Size (tag 7).
                        3..=6 => {}
                        7 => global.report_size = raw as u16,
                        8 => global.report_id = raw as u8,
                        9 => global.report_count = raw as u16,
                        10 => {
                            if stack_len >= stack.len() {
                                return None;
                            }
                            stack[stack_len] = global;
                            stack_len += 1;
                        }
                        11 => {
                            if stack_len == 0 {
                                return None;
                            }
                            stack_len -= 1;
                            global = stack[stack_len];
                        }
                        _ => {}
                    }
                }
                2 => {
                    // Local items.
                    match tag {
                        0 => {
                            let usage = if size == 4 {
                                raw
                            } else {
                                ((global.usage_page as u32) << 16) | (raw & 0xffff)
                            };
                            if usage_len < usages.len() {
                                usages[usage_len] = usage;
                                usage_len += 1;
                            }
                        }
                        1 => {
                            usage_min = Some(if size == 4 {
                                raw
                            } else {
                                ((global.usage_page as u32) << 16) | (raw & 0xffff)
                            });
                        }
                        2 => {
                            usage_max = Some(if size == 4 {
                                raw
                            } else {
                                ((global.usage_page as u32) << 16) | (raw & 0xffff)
                            });
                        }
                        _ => {}
                    }
                }
                0 => {
                    // Main items.
                    if tag == 10 {
                        // Collection.
                        if raw & 0xff == 0x01 && out.application == HidApplication::Other {
                            let usage = if usage_len > 0 {
                                Some(usages[0])
                            } else {
                                None
                            };
                            if let Some(encoded) = usage {
                                let page = (encoded >> 16) as u16;
                                let id = encoded as u16;
                                out.application = match (page, id) {
                                    (0x01, 0x01 | 0x02) => HidApplication::Mouse,
                                    (0x01, 0x06) => HidApplication::Keyboard,
                                    _ => HidApplication::Other,
                                };
                            }
                        }
                        clear_local(&mut usage_len, &mut usage_min, &mut usage_max);
                    } else if tag == 12 {
                        // End Collection.
                        clear_local(&mut usage_len, &mut usage_min, &mut usage_max);
                    } else if tag == 8 {
                        // Input.
                        let constant = raw & 0x01 != 0;
                        let variable = raw & 0x02 != 0;
                        let relative = raw & 0x04 != 0;
                        let report_idx = if let Some(pos) =
                            (0..out.report_count).find(|&n| out.reports[n].report_id == global.report_id)
                        {
                            pos
                        } else {
                            if out.report_count >= out.reports.len() {
                                return None;
                            }
                            let pos = out.report_count;
                            out.reports[pos] = ReportLayout::empty(global.report_id);
                            out.report_count += 1;
                            pos
                        };
                        let report = &mut out.reports[report_idx];
                        let count = global.report_count as usize;
                        let size_bits = global.report_size;
                        if size_bits == 0 {
                            continue;
                        }
                        for index in 0..count {
                            if report.bit_len > u16::MAX - size_bits {
                                return None;
                            }
                            if variable && !constant && report.field_count < report.fields.len() {
                                let encoded = if index < usage_len {
                                    Some(usages[index])
                                } else if let (Some(min), Some(max)) = (usage_min, usage_max) {
                                    let min_page = (min >> 16) as u16;
                                    let min_id = min as u16;
                                    let max_id = max as u16;
                                    let id = min_id.saturating_add(index as u16);
                                    if min_page == (max >> 16) as u16 && id <= max_id {
                                        Some(((min_page as u32) << 16) | id as u32)
                                    } else {
                                        None
                                    }
                                } else {
                                    None
                                };
                                if let Some(encoded) = encoded {
                                    let field = HidField {
                                        usage_page: (encoded >> 16) as u16,
                                        usage: encoded as u16,
                                        bit_offset: report.bit_len,
                                        size: size_bits as u8,
                                        logical_min: global.logical_min,
                                        logical_max: global.logical_max,
                                        relative,
                                    };
                                    let pos = report.field_count;
                                    report.fields[pos] = field;
                                    report.field_count += 1;
                                }
                            }
                            report.bit_len = report.bit_len.saturating_add(size_bits);
                        }
                        clear_local(&mut usage_len, &mut usage_min, &mut usage_max);
                    } else if tag == 9 || tag == 11 {
                        // Output / Feature consume local state and bits in
                        // their own report space; no input fields needed.
                        clear_local(&mut usage_len, &mut usage_min, &mut usage_max);
                    }
                }
                _ => {}
            }
        }
        if out.report_count == 0 {
            out.reports[0] = ReportLayout::empty(0);
            out.report_count = 1;
        }
        Some(out)
    }

    fn report_for<'a>(&self, bytes: &'a [u8]) -> Option<(ReportLayout, &'a [u8])> {
        let has_ids = (0..self.report_count).any(|i| self.reports[i].report_id != 0);
        if has_ids {
            let id = *bytes.first()?;
            let report = (0..self.report_count)
                .map(|i| &self.reports[i])
                .find(|r| r.report_id == id)
                .copied()?;
            Some((report, &bytes[1..]))
        } else {
            Some((self.reports[0], bytes))
        }
    }

    fn has_pointer(&self) -> bool {
        (0..self.report_count).any(|r| {
            let report = &self.reports[r];
            (0..report.field_count).any(|f| {
                let field = &report.fields[f];
                field.usage_page == 0x01 && matches!(field.usage, 0x30 | 0x31)
            })
        })
    }

    /// Decode one pointer report, or return `None` when the descriptor does
    /// not describe X/Y coordinates.
    pub fn decode(&self, bytes: &[u8]) -> Option<HidEvent> {
        let (report, payload) = self.report_for(bytes)?;
        let mut x = None;
        let mut y = None;
        let mut wheel = 0i32;
        let mut buttons = 0u8;
        for index in 0..report.field_count {
            let field = report.fields[index];
            if field.usage_page == 0x09 {
                if field.usage >= 1 && field.usage <= 8 {
                    let value = extract_bits(payload, field.bit_offset, field.size)?;
                    if value != 0 {
                        buttons |= 1 << (field.usage - 1);
                    }
                }
                continue;
            }
            if field.usage_page != 0x01 {
                continue;
            }
            match field.usage {
                0x30 => x = Some((field, extract_field(payload, &field)?)),
                0x31 => y = Some((field, extract_field(payload, &field)?)),
                0x38 => wheel = extract_field(payload, &field)?,
                _ => {}
            }
        }
        let (xf, xv) = x?;
        let (yf, yv) = y?;
        if xf.relative || yf.relative {
            Some(HidEvent::Mouse {
                dx: xv,
                dy: yv,
                wheel: wheel.clamp(-127, 127) as i8,
                buttons,
            })
        } else {
            Some(HidEvent::Absolute {
                x: xv,
                y: yv,
                min_x: xf.logical_min,
                max_x: xf.logical_max,
                min_y: yf.logical_min,
                max_y: yf.logical_max,
                buttons,
                wheel: wheel.clamp(-127, 127) as i8,
            })
        }
    }
}

fn extract_bits(bytes: &[u8], bit_offset: u16, size: u8) -> Option<u32> {
    let offset = bit_offset as usize;
    let width = size as usize;
    if width == 0 || width > 32 || offset.checked_add(width)? > bytes.len().checked_mul(8)? {
        return None;
    }
    let mut value = 0u32;
    for bit in 0..width {
        let pos = offset + bit;
        let source = (bytes[pos / 8] >> (pos % 8)) & 1;
        value |= (source as u32) << bit;
    }
    Some(value)
}

fn extract_field(bytes: &[u8], field: &HidField) -> Option<i32> {
    let raw = extract_bits(bytes, field.bit_offset, field.size)?;
    let value = if field.logical_min < 0 && field.size < 32 {
        let shift = 32 - field.size as u32;
        ((raw << shift) as i32) >> shift
    } else {
        raw as i32
    };
    Some(value)
}

/// Active class-level HID decoder used per interrupt-IN endpoint.
#[derive(Clone, Copy, Debug)]
pub enum HidDecoder {
    Keyboard(KeyboardDecoder),
    Mouse(MouseDecoder),
    GenericPointer { layout: HidReportDescriptor, last_buttons: u8 },
}

impl HidDecoder {
    pub fn keyboard() -> Self {
        Self::Keyboard(KeyboardDecoder::new())
    }

    pub fn mouse() -> Self {
        Self::Mouse(MouseDecoder::new())
    }

    pub fn pointer(layout: HidReportDescriptor) -> Self {
        Self::GenericPointer { layout, last_buttons: 0 }
    }

    pub fn feed(&mut self, report: &[u8]) -> HidEvents {
        match self {
            HidDecoder::Keyboard(decoder) => decoder.decode(report),
            HidDecoder::Mouse(decoder) => decoder.decode(report),
            HidDecoder::GenericPointer { layout, last_buttons } => {
                let mut out = HidEvents::new();
                if let Some(event) = layout.decode(report) {
                    match event {
                        HidEvent::Mouse { dx, dy, wheel, buttons } => {
                            if dx != 0 || dy != 0 || wheel != 0 || buttons != *last_buttons {
                                out.push(event);
                                *last_buttons = buttons;
                            }
                        }
                        HidEvent::Absolute { buttons, .. } => {
                            out.push(event);
                            *last_buttons = buttons;
                        }
                        other => out.push(other),
                    }
                }
                out
            }
        }
    }
}

impl HidReportDescriptor {
    pub fn is_pointer(&self) -> bool {
        self.has_pointer()
    }

    pub fn is_absolute_pointer(&self) -> bool {
        for report_index in 0..self.report_count {
            let report = &self.reports[report_index];
            for field_index in 0..report.field_count {
                let field = report.fields[field_index];
                if field.usage_page == 0x01
                    && field.usage == 0x30
                    && !field.relative
                {
                    return true;
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boot_keyboard_emits_pressed_keys_once() {
        let mut decoder = KeyboardDecoder::new();
        let press = [0x02, 0, 0x04, 0x28, 0, 0, 0, 0]; // Shift + a + Enter
        let events = decoder.decode(&press);
        let collected: std::vec::Vec<_> = events.iter().collect();
        assert!(collected.contains(&HidEvent::Key {
            key: HidKey::Char(b'A'),
            shift: true,
            ctrl: false,
            alt: false
        }));
        assert!(collected.contains(&HidEvent::Key {
            key: HidKey::Enter,
            shift: true,
            ctrl: false,
            alt: false
        }));
        // Repeat report keeps keys in previous[]; no duplicate press.
        assert_eq!(decoder.decode(&press).iter().count(), 0);
        // Release then re-press produces a new event.
        decoder.decode(&[0; 8]);
        assert_eq!(decoder.decode(&press).iter().count(), 2);
    }

    #[test]
    fn keyboard_ctrl_maps_to_control_codes_and_arrows() {
        let mut decoder = KeyboardDecoder::new();
        let report = [0x01, 0, 0x14, 0x52, 0x4f, 0, 0, 0]; // Ctrl+Q, Up, Right
        let events: std::vec::Vec<_> = decoder.decode(&report).iter().collect();
        assert!(events.contains(&HidEvent::Key {
            key: HidKey::Char(0x11),
            shift: false,
            ctrl: true,
            alt: false
        }));
        assert!(events.iter().any(|e| matches!(
            e,
            HidEvent::Key { key: HidKey::Up, ctrl: true, .. }
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            HidEvent::Key { key: HidKey::Right, ctrl: true, .. }
        )));
    }

    #[test]
    fn boot_mouse_signed_motion_wheel_and_buttons() {
        let mut decoder = MouseDecoder::new();
        let events = decoder.decode(&[0x01, 0xfe, 0x05, 0xff]);
        let values: std::vec::Vec<_> = events.iter().collect();
        assert_eq!(
            values,
            std::vec![HidEvent::Mouse {
                dx: -2,
                dy: 5,
                wheel: -1,
                buttons: 1
            }]
        );
        // Button release is emitted.
        let release: std::vec::Vec<_> = decoder.decode(&[0, 0, 0, 0]).iter().collect();
        assert_eq!(
            release,
            std::vec![HidEvent::Mouse { dx: 0, dy: 0, wheel: 0, buttons: 0 }]
        );
        // Repeating the released state is ignored.
        assert_eq!(decoder.decode(&[0, 0, 0, 0]).iter().count(), 0);
    }

    fn absolute_tablet_descriptor() -> &'static [u8] {
        // Generic Desktop / Mouse, 3 variable buttons, 16-bit absolute X/Y.
        &[
            0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01,
            0x29, 0x03, 0x15, 0x00, 0x25, 0x01, 0x95, 0x03, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01,
            0x75, 0x05, 0x81, 0x03, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x15, 0x00, 0x26, 0xff,
            0x7f, 0x95, 0x02, 0x75, 0x10, 0x81, 0x02, 0xc0, 0xc0,
        ]
    }

    #[test]
    fn report_descriptor_parses_absolute_pointer_layout() {
        let layout = HidReportDescriptor::parse(absolute_tablet_descriptor()).unwrap();
        assert_eq!(layout.application, HidApplication::Mouse);
        assert!(layout.is_pointer());
        // buttons=3 (left+right), padding 5, X=0x4000, Y=0x7fff
        let report = [0x03, 0x00, 0x40, 0xff, 0x7f];
        match layout.decode(&report).unwrap() {
            HidEvent::Absolute {
                x,
                y,
                min_x,
                max_x,
                min_y,
                max_y,
                buttons,
                ..
            } => {
                assert_eq!((x, y), (0x4000, 0x7fff));
                assert_eq!((min_x, max_x, min_y, max_y), (0, 0x7fff, 0, 0x7fff));
                assert_eq!(buttons, 3);
            }
            other => panic!("unexpected event {other:?}"),
        }
    }

    #[test]
    fn report_descriptor_parses_relative_pointer() {
        // Generic Desktop Mouse with relative 8-bit X/Y and wheel.
        let desc = [
            0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01,
            0x29, 0x03, 0x15, 0x00, 0x25, 0x01, 0x95, 0x03, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01,
            0x75, 0x05, 0x81, 0x03, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x09, 0x38, 0x15, 0x81,
            0x25, 0x7f, 0x75, 0x08, 0x95, 0x03, 0x81, 0x06, 0xc0, 0xc0,
        ];
        let layout = HidReportDescriptor::parse(&desc).unwrap();
        assert!(layout.is_pointer());
        let event = layout.decode(&[0x02, 0x05, 0xfd, 0x01]).unwrap();
        assert_eq!(
            event,
            HidEvent::Mouse { dx: 5, dy: -3, wheel: 1, buttons: 2 }
        );
    }

    #[test]
    fn qemu_usb_tablet_descriptor_with_physical_min_max_parses() {
        // Exact 74-byte report descriptor exposed by QEMU's usb-tablet:
        // 5 buttons, 3-bit padding, absolute 16-bit X/Y and relative wheel.
        // Physical Minimum/Maximum globals (0x35/0x46) used to be mistaken
        // for Report Size and made the whole descriptor fail to parse.
        let desc = [
            0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09,
            0x19, 0x01, 0x29, 0x05, 0x15, 0x00, 0x25, 0x01, 0x95, 0x05, 0x75, 0x01,
            0x81, 0x02, 0x95, 0x01, 0x75, 0x03, 0x81, 0x01, 0x05, 0x01, 0x09, 0x30,
            0x09, 0x31, 0x15, 0x00, 0x26, 0xff, 0x7f, 0x35, 0x00, 0x46, 0xff, 0x7f,
            0x75, 0x10, 0x95, 0x02, 0x81, 0x02, 0x05, 0x01, 0x09, 0x38, 0x15, 0x81,
            0x25, 0x7f, 0x35, 0x00, 0x45, 0x00, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06,
            0xc0, 0xc0,
        ];
        let layout = HidReportDescriptor::parse(&desc).expect("tablet descriptor parses");
        assert_eq!(layout.application, HidApplication::Mouse);
        assert!(layout.is_pointer());
        assert!(layout.is_absolute_pointer());
        // 6-byte report: buttons=3 (left+right), X=0x4000, Y=0x7fff, wheel=-2.
        let report = [0x03, 0x00, 0x40, 0xff, 0x7f, 0xfe];
        assert_eq!(
            layout.decode(&report),
            Some(HidEvent::Absolute {
                x: 0x4000,
                y: 0x7fff,
                min_x: 0,
                max_x: 0x7fff,
                min_y: 0,
                max_y: 0x7fff,
                buttons: 3,
                wheel: -2,
            })
        );
        let mut decoder = HidDecoder::pointer(layout);
        let events: std::vec::Vec<_> = decoder.feed(&report).iter().collect();
        assert_eq!(events.len(), 1);
        assert!(matches!(events[0], HidEvent::Absolute { .. }));
    }

    #[test]
    fn malformed_descriptor_rejected() {
        assert!(HidReportDescriptor::parse(&[0x05]).is_none());
        assert!(HidReportDescriptor::parse(&[0x26, 0xff]).is_none());
        assert_eq!(HidKey::Char(b'!'), key_from_usage(0x1e, true, false).unwrap());
        assert!(key_from_usage(0xff, false, false).is_none());
    }
}
