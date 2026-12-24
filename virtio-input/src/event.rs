//! EVDEV-style event decoding for an absolute pointer.
//!
//! The virtio-input event queue carries fixed 8-byte little-endian records
//! `{ type: u16, code: u16, value: i32 }`.  Absolute coordinates arrive as
//! `EV_ABS`/`ABS_X` and `EV_ABS`/`ABS_Y`; button changes arrive as `EV_KEY`;
//! wheel motion arrives as `EV_REL`/`REL_WHEEL`; and a batch is published only
//! at `EV_SYN`/`SYN_REPORT`.  State is retained independently per axis, so a
//! packet containing only X keeps the previous Y coordinate.

use crate::error::Error;

/// Event type: synchronisation marker.
pub const EV_SYN: u16 = 0;
/// Event type: key/button.
pub const EV_KEY: u16 = 1;
/// Event type: relative axis.
pub const EV_REL: u16 = 2;
/// Event type: absolute axis.
pub const EV_ABS: u16 = 3;

/// Synchronisation code: end of a packet.
pub const SYN_REPORT: u16 = 0;
/// Synchronisation code: events were dropped by the device.
pub const SYN_DROPPED: u16 = 3;

/// Absolute X axis.
pub const ABS_X: u16 = 0;
/// Absolute Y axis.
pub const ABS_Y: u16 = 1;

/// Relative vertical wheel.
pub const REL_WHEEL: u16 = 8;

/// Left mouse button.
pub const BTN_LEFT: u16 = 0x110;
/// Right mouse button.
pub const BTN_RIGHT: u16 = 0x111;
/// Middle mouse button.
pub const BTN_MIDDLE: u16 = 0x112;

/// One raw 8-byte virtio-input event.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RawInputEvent {
    pub kind: u16,
    pub code: u16,
    pub value: i32,
}

impl RawInputEvent {
    /// Decode a little-endian event record.
    pub const fn from_bytes(bytes: [u8; 8]) -> Self {
        Self {
            kind: u16::from_le_bytes([bytes[0], bytes[1]]),
            code: u16::from_le_bytes([bytes[2], bytes[3]]),
            value: i32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
        }
    }

    /// Encode the event as the 8-byte virtio-input wire record.
    pub const fn to_bytes(self) -> [u8; 8] {
        let kind = self.kind.to_le_bytes();
        let code = self.code.to_le_bytes();
        let value = self.value.to_le_bytes();
        [
            kind[0], kind[1], code[0], code[1], value[0], value[1], value[2], value[3],
        ]
    }
}

/// Button state of the pointer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Buttons {
    pub left: bool,
    pub right: bool,
    pub middle: bool,
}

impl Buttons {
    /// Packed bit mask: bit 0 left, bit 1 right, bit 2 middle.
    pub const fn mask(self) -> u8 {
        (self.left as u8) | ((self.right as u8) << 1) | ((self.middle as u8) << 2)
    }
}

/// Inclusive raw axis range advertised by the virtio-input device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AxisCalibration {
    pub min: i32,
    pub max: i32,
}

impl AxisCalibration {
    /// Construct a calibration from the device's signed `min`/`max` values.
    pub const fn new(min: i32, max: i32) -> Self {
        Self { min, max }
    }

    /// Map a raw axis value into `0..=extent` without overflow.
    ///
    /// `extent` is normally `width - 1` or `height - 1`.  A degenerate range
    /// (`max <= min`) collapses to zero rather than dividing by zero.
    pub fn scale(&self, raw: i32, extent: u32) -> u32 {
        if self.max <= self.min || extent == 0 {
            return 0;
        }
        let min = self.min as i64;
        let max = self.max as i64;
        let clamped = (raw as i64).clamp(min, max);
        let offset = (clamped - min) as u64;
        let span = (max - min) as u64;
        // Both factors are at most u32::MAX, so offset * extent < 2^64.
        let scaled = (offset * (extent as u64)) / span;
        scaled as u32
    }
}

/// A published pointer update, emitted only on `SYN_REPORT`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PointerPacket {
    /// Scaled X coordinate in `0..=width-1`.
    pub x: u32,
    /// Scaled Y coordinate in `0..=height-1`.
    pub y: u32,
    /// Current buttons after applying the packet.
    pub buttons: Buttons,
    /// Accumulated vertical wheel delta for this packet.
    pub wheel: i32,
}

/// Outcome emitted by [`PointerDecoder::feed`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerEvent {
    /// A complete packet at `SYN_REPORT`.
    Packet(PointerPacket),
    /// The device reported `SYN_DROPPED`; accumulated state was reset and
    /// events are discarded through the next `SYN_REPORT`.
    SyncDropped,
}

/// Decoder statistics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DecoderStats {
    pub raw_events: u64,
    pub packets: u64,
    pub dropped: u64,
    pub ignored: u64,
}

/// Stateful absolute-pointer event decoder.
#[derive(Clone, Debug)]
pub struct PointerDecoder {
    width: u32,
    height: u32,
    x_axis: AxisCalibration,
    y_axis: AxisCalibration,

    raw_x: Option<i32>,
    raw_y: Option<i32>,
    buttons: Buttons,

    pending_raw_x: Option<i32>,
    pending_raw_y: Option<i32>,
    pending_buttons: Buttons,
    pending_wheel: i32,
    dirty: bool,
    discard_until_report: bool,

    x: u32,
    y: u32,
    stats: DecoderStats,
}

impl PointerDecoder {
    /// Create a decoder mapping raw axes onto a `width x height` surface.
    ///
    /// Until an axis reports its first absolute value, that axis stays at the
    /// screen centre `width / 2` or `height / 2`.  This keeps a button-only
    /// first packet from jumping the pointer to the top-left corner.
    pub fn new(
        x_axis: AxisCalibration,
        y_axis: AxisCalibration,
        width: u32,
        height: u32,
    ) -> Result<Self, Error> {
        if width == 0 || height == 0 {
            return Err(Error::InvalidDisplaySize);
        }
        Ok(Self {
            width,
            height,
            x_axis,
            y_axis,
            raw_x: None,
            raw_y: None,
            buttons: Buttons::default(),
            pending_raw_x: None,
            pending_raw_y: None,
            pending_buttons: Buttons::default(),
            pending_wheel: 0,
            dirty: false,
            discard_until_report: false,
            x: width / 2,
            y: height / 2,
            stats: DecoderStats::default(),
        })
    }

    /// Re-target the decoder to a new display size without losing the
    /// absolute pointer state.
    ///
    /// The last raw axis values are re-scaled into the new extents so a
    /// mode switch does not jump the pointer. Axes that have not reported an
    /// absolute value yet stay at the centre of the new screen. Buttons and
    /// pending report fields are preserved; a zero dimension is rejected.
    pub fn set_display_size(&mut self, width: u32, height: u32) -> Result<(), Error> {
        if width == 0 || height == 0 {
            return Err(Error::InvalidDisplaySize);
        }
        self.width = width;
        self.height = height;
        self.x = match self.raw_x {
            Some(raw) => self.x_axis.scale(raw, width - 1),
            None => width / 2,
        };
        self.y = match self.raw_y {
            Some(raw) => self.y_axis.scale(raw, height - 1),
            None => height / 2,
        };
        Ok(())
    }

    /// Current display extent used for absolute-axis scaling.
    pub const fn display_size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Current scaled coordinates and button state.
    pub const fn current(&self) -> PointerPacket {
        PointerPacket {
            x: self.x,
            y: self.y,
            buttons: self.buttons,
            wheel: 0,
        }
    }

    /// Current raw axis values, if each axis has been seen since reset.
    pub const fn raw_axes(&self) -> (Option<i32>, Option<i32>) {
        (self.raw_x, self.raw_y)
    }

    /// Decoder counters.
    pub const fn stats(&self) -> DecoderStats {
        self.stats
    }

    /// Feed one raw event.  Returns a packet only on `SYN_REPORT`.
    pub fn feed(&mut self, event: RawInputEvent) -> Option<PointerEvent> {
        self.stats.raw_events = self.stats.raw_events.saturating_add(1);
        match event.kind {
            EV_SYN => match event.code {
                SYN_DROPPED => {
                    self.handle_dropped();
                    Some(PointerEvent::SyncDropped)
                }
                SYN_REPORT => self.handle_report(),
                _ => {
                    self.stats.ignored = self.stats.ignored.saturating_add(1);
                    None
                }
            },
            EV_ABS => {
                if self.discard_until_report {
                    self.stats.ignored = self.stats.ignored.saturating_add(1);
                    return None;
                }
                match event.code {
                    ABS_X => {
                        self.pending_raw_x = Some(event.value);
                        self.dirty = true;
                    }
                    ABS_Y => {
                        self.pending_raw_y = Some(event.value);
                        self.dirty = true;
                    }
                    _ => {
                        self.stats.ignored = self.stats.ignored.saturating_add(1);
                    }
                }
                None
            }
            EV_KEY => {
                if self.discard_until_report {
                    self.stats.ignored = self.stats.ignored.saturating_add(1);
                    return None;
                }
                let pressed = event.value != 0;
                match event.code {
                    BTN_LEFT => self.pending_buttons.left = pressed,
                    BTN_RIGHT => self.pending_buttons.right = pressed,
                    BTN_MIDDLE => self.pending_buttons.middle = pressed,
                    _ => {
                        self.stats.ignored = self.stats.ignored.saturating_add(1);
                        return None;
                    }
                }
                self.dirty = true;
                None
            }
            EV_REL => {
                if self.discard_until_report {
                    self.stats.ignored = self.stats.ignored.saturating_add(1);
                    return None;
                }
                if event.code == REL_WHEEL {
                    self.pending_wheel = self.pending_wheel.saturating_add(event.value);
                    self.dirty = true;
                } else {
                    self.stats.ignored = self.stats.ignored.saturating_add(1);
                }
                None
            }
            _ => {
                self.stats.ignored = self.stats.ignored.saturating_add(1);
                None
            }
        }
    }

    fn handle_dropped(&mut self) {
        self.raw_x = None;
        self.raw_y = None;
        self.buttons = Buttons::default();
        self.pending_raw_x = None;
        self.pending_raw_y = None;
        self.pending_buttons = Buttons::default();
        self.pending_wheel = 0;
        self.dirty = false;
        self.discard_until_report = true;
        self.x = self.width / 2;
        self.y = self.height / 2;
        self.stats.dropped = self.stats.dropped.saturating_add(1);
    }

    fn handle_report(&mut self) -> Option<PointerEvent> {
        if self.discard_until_report {
            // Finish discarding the corrupt packet, then resume cleanly.
            self.discard_until_report = false;
            return None;
        }
        if !self.dirty {
            return None;
        }

        if let Some(raw) = self.pending_raw_x {
            self.raw_x = Some(raw);
        }
        if let Some(raw) = self.pending_raw_y {
            self.raw_y = Some(raw);
        }
        if let Some(raw) = self.raw_x {
            self.x = self.x_axis.scale(raw, self.width - 1);
        }
        if let Some(raw) = self.raw_y {
            self.y = self.y_axis.scale(raw, self.height - 1);
        }
        self.buttons = self.pending_buttons;
        let packet = PointerPacket {
            x: self.x,
            y: self.y,
            buttons: self.buttons,
            wheel: self.pending_wheel,
        };

        self.pending_raw_x = None;
        self.pending_raw_y = None;
        self.pending_wheel = 0;
        self.dirty = false;
        self.stats.packets = self.stats.packets.saturating_add(1);
        Some(PointerEvent::Packet(packet))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(kind: u16, code: u16, value: i32) -> RawInputEvent {
        RawInputEvent { kind, code, value }
    }

    fn decoder() -> PointerDecoder {
        PointerDecoder::new(
            AxisCalibration::new(0, 32_767),
            AxisCalibration::new(0, 32_767),
            1024,
            768,
        )
        .unwrap()
    }

    fn centered() -> PointerPacket {
        PointerPacket {
            x: 512,
            y: 384,
            buttons: Buttons::default(),
            wheel: 0,
        }
    }

    #[test]
    fn wire_roundtrip_is_little_endian() {
        let e = RawInputEvent {
            kind: EV_ABS,
            code: ABS_X,
            value: -123_456,
        };
        let bytes = e.to_bytes();
        assert_eq!(bytes, [3, 0, 0, 0, 0xc0, 0x1d, 0xfe, 0xff]);
        assert_eq!(RawInputEvent::from_bytes(bytes), e);
    }

    #[test]
    fn scaling_corners_center_and_clamps() {
        let axis = AxisCalibration::new(0, 32_767);
        assert_eq!(axis.scale(0, 1023), 0);
        assert_eq!(axis.scale(32_767, 1023), 1023);
        assert_eq!(axis.scale(16_384, 1023), 511);
        assert_eq!(axis.scale(-500, 1023), 0);
        assert_eq!(axis.scale(99_999, 1023), 1023);
        assert_eq!(axis.scale(i32::MIN, 1023), 0);
        assert_eq!(axis.scale(i32::MAX, 1023), 1023);
    }

    #[test]
    fn scaling_extremes_do_not_overflow() {
        let full = AxisCalibration::new(i32::MIN, i32::MAX);
        assert_eq!(full.scale(i32::MAX, u32::MAX - 1), u32::MAX - 1);
        assert_eq!(full.scale(i32::MIN, u32::MAX - 1), 0);
        // (2^32-1) * (2^32-2) just fits in u64.
        assert_eq!(AxisCalibration::new(0, i32::MAX).scale(i32::MAX, u32::MAX - 1), u32::MAX - 1);
    }

    #[test]
    fn degenerate_axis_collapses_to_zero() {
        let axis = AxisCalibration::new(10, 10);
        assert_eq!(axis.scale(10, 1023), 0);
        let inverted = AxisCalibration::new(20, 10);
        assert_eq!(inverted.scale(15, 1023), 0);
    }

    #[test]
    fn batches_until_syn_report_and_is_case_one_axis_retains_other() {
        let mut d = decoder();
        assert_eq!(d.feed(ev(EV_ABS, ABS_X, 16_384)), None);
        assert_eq!(d.feed(ev(EV_ABS, ABS_Y, 16_384)), None);
        assert_eq!(
            d.feed(ev(EV_SYN, SYN_REPORT, 0)),
            Some(PointerEvent::Packet(PointerPacket {
                x: 511,
                y: 383,
                buttons: Buttons::default(),
                wheel: 0,
            }))
        );

        // Only X arrives: Y stays at 383, not zero.
        assert_eq!(d.feed(ev(EV_ABS, ABS_X, 32_767)), None);
        assert_eq!(
            d.feed(ev(EV_SYN, SYN_REPORT, 0)),
            Some(PointerEvent::Packet(PointerPacket {
                x: 1023,
                y: 383,
                buttons: Buttons::default(),
                wheel: 0,
            }))
        );

        // Only Y arrives: X stays at 1023.
        assert_eq!(d.feed(ev(EV_ABS, ABS_Y, 0)), None);
        assert_eq!(
            d.feed(ev(EV_SYN, SYN_REPORT, 0)),
            Some(PointerEvent::Packet(PointerPacket {
                x: 1023,
                y: 0,
                buttons: Buttons::default(),
                wheel: 0,
            }))
        );
    }

    #[test]
    fn multiple_axis_events_in_one_packet_last_value_wins() {
        let mut d = decoder();
        d.feed(ev(EV_ABS, ABS_X, 100));
        d.feed(ev(EV_ABS, ABS_X, 0));
        d.feed(ev(EV_ABS, ABS_Y, 32_767));
        assert_eq!(
            d.feed(ev(EV_SYN, SYN_REPORT, 0)),
            Some(PointerEvent::Packet(PointerPacket {
                x: 0,
                y: 767,
                buttons: Buttons::default(),
                wheel: 0,
            }))
        );
    }

    #[test]
    fn starts_at_center_and_button_only_packet_does_not_jump() {
        let mut d = decoder();
        assert_eq!(d.current(), centered());
        assert_eq!(d.raw_axes(), (None, None));

        d.feed(ev(EV_KEY, BTN_LEFT, 1));
        let packet = match d.feed(ev(EV_SYN, SYN_REPORT, 0)) {
            Some(PointerEvent::Packet(p)) => p,
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(
            packet,
            PointerPacket {
                x: 512,
                y: 384,
                buttons: Buttons {
                    left: true,
                    right: false,
                    middle: false,
                },
                wheel: 0,
            }
        );
        assert_eq!(d.raw_axes(), (None, None));
    }

    #[test]
    fn first_single_axis_packet_keeps_center_on_the_other_axis() {
        let mut x_first = decoder();
        x_first.feed(ev(EV_ABS, ABS_X, 32_767));
        let packet = match x_first.feed(ev(EV_SYN, SYN_REPORT, 0)) {
            Some(PointerEvent::Packet(p)) => p,
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!((packet.x, packet.y), (1023, 384));
        assert_eq!(x_first.raw_axes(), (Some(32_767), None));

        let mut y_first = decoder();
        y_first.feed(ev(EV_ABS, ABS_Y, 0));
        let packet = match y_first.feed(ev(EV_SYN, SYN_REPORT, 0)) {
            Some(PointerEvent::Packet(p)) => p,
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!((packet.x, packet.y), (512, 0));
        assert_eq!(y_first.raw_axes(), (None, Some(0)));
    }

    #[test]
    fn buttons_and_wheel_are_published_on_report() {
        let mut d = decoder();
        d.feed(ev(EV_ABS, ABS_X, 0));
        d.feed(ev(EV_ABS, ABS_Y, 0));
        d.feed(ev(EV_KEY, BTN_LEFT, 1));
        d.feed(ev(EV_REL, REL_WHEEL, 2));
        d.feed(ev(EV_REL, REL_WHEEL, -1));
        let packet = match d.feed(ev(EV_SYN, SYN_REPORT, 0)) {
            Some(PointerEvent::Packet(p)) => p,
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(packet.buttons, Buttons { left: true, right: false, middle: false });
        assert_eq!(packet.wheel, 1);

        // Button stays down across movement packets; wheel is per-packet.
        d.feed(ev(EV_ABS, ABS_X, 32_767));
        let packet = match d.feed(ev(EV_SYN, SYN_REPORT, 0)) {
            Some(PointerEvent::Packet(p)) => p,
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(packet.buttons.left, true);
        assert_eq!(packet.wheel, 0);

        // Right/middle are independent.
        d.feed(ev(EV_KEY, BTN_LEFT, 0));
        d.feed(ev(EV_KEY, BTN_RIGHT, 1));
        d.feed(ev(EV_KEY, BTN_MIDDLE, 2));
        let packet = match d.feed(ev(EV_SYN, SYN_REPORT, 0)) {
            Some(PointerEvent::Packet(p)) => p,
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(packet.buttons, Buttons { left: false, right: true, middle: true });
    }

    #[test]
    fn empty_syn_report_is_not_published() {
        let mut d = decoder();
        assert_eq!(d.feed(ev(EV_SYN, SYN_REPORT, 0)), None);
        assert_eq!(d.stats().packets, 0);
    }

    #[test]
    fn syn_dropped_resets_state_and_discards_until_next_report() {
        let mut d = decoder();
        d.feed(ev(EV_ABS, ABS_X, 32_767));
        d.feed(ev(EV_ABS, ABS_Y, 32_767));
        d.feed(ev(EV_KEY, BTN_LEFT, 1));
        let _ = d.feed(ev(EV_SYN, SYN_REPORT, 0));
        assert_eq!(d.current().x, 1023);

        // Staged garbage is discarded and committed state reset.
        d.feed(ev(EV_ABS, ABS_X, 100));
        assert_eq!(
            d.feed(ev(EV_SYN, SYN_DROPPED, 0)),
            Some(PointerEvent::SyncDropped)
        );
        assert_eq!(d.current(), centered());
        assert_eq!(d.raw_axes(), (None, None));

        // Everything up to and including the next SYN_REPORT is ignored.
        d.feed(ev(EV_ABS, ABS_X, 1000));
        d.feed(ev(EV_KEY, BTN_LEFT, 1));
        assert_eq!(d.feed(ev(EV_SYN, SYN_REPORT, 0)), None);
        assert_eq!(d.current(), centered());

        // New packets work again.
        d.feed(ev(EV_ABS, ABS_X, 0));
        let packet = match d.feed(ev(EV_SYN, SYN_REPORT, 0)) {
            Some(PointerEvent::Packet(p)) => p,
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(packet.x, 0);
        assert_eq!(packet.y, 384);
        assert_eq!(packet.buttons, Buttons::default());
    }

    #[test]
    fn wheel_saturates_instead_of_panicking() {
        let mut d = decoder();
        d.feed(ev(EV_REL, REL_WHEEL, i32::MAX));
        d.feed(ev(EV_REL, REL_WHEEL, i32::MAX));
        let packet = match d.feed(ev(EV_SYN, SYN_REPORT, 0)) {
            Some(PointerEvent::Packet(p)) => p,
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(packet.wheel, i32::MAX);
    }

    #[test]
    fn zero_dimensions_are_rejected() {
        let z = AxisCalibration::new(0, 1);
        assert_eq!(
            PointerDecoder::new(z, z, 0, 10).unwrap_err(),
            Error::InvalidDisplaySize
        );
        assert_eq!(
            PointerDecoder::new(z, z, 10, 0).unwrap_err(),
            Error::InvalidDisplaySize
        );
    }

    #[test]
    fn display_resize_rescales_known_position_and_keeps_buttons() {
        let mut d = decoder();
        d.feed(ev(EV_ABS, ABS_X, 16_384));
        d.feed(ev(EV_ABS, ABS_Y, 8_192));
        d.feed(ev(EV_KEY, BTN_LEFT, 1));
        let before = match d.feed(ev(EV_SYN, SYN_REPORT, 0)) {
            Some(PointerEvent::Packet(p)) => p,
            other => panic!("unexpected {other:?}"),
        };
        assert!(before.buttons.left);
        d.set_display_size(1920, 1080).unwrap();
        let after = d.current();
        assert_eq!(d.display_size(), (1920, 1080));
        // ~50% of the old width maps to ~50% of the new width, not to (0,0).
        assert_eq!(after.x, (16_384u64 * 1919 / 32_767) as u32);
        assert_eq!(after.y, (8_192u64 * 1079 / 32_767) as u32);
        assert!(after.buttons.left);
        assert_eq!(d.raw_axes(), (Some(16_384), Some(8_192)));

        // The next single-axis packet keeps the rescaled other axis.
        d.feed(ev(EV_ABS, ABS_X, 32_767));
        let next = match d.feed(ev(EV_SYN, SYN_REPORT, 0)) {
            Some(PointerEvent::Packet(p)) => p,
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(next.x, 1919);
        assert_eq!(next.y, after.y);
        assert!(next.buttons.left);
    }

    #[test]
    fn display_resize_before_first_axis_centers_new_screen() {
        let mut d = decoder();
        d.set_display_size(1920, 1080).unwrap();
        let current = d.current();
        assert_eq!((current.x, current.y), (960, 540));
        assert_eq!(d.raw_axes(), (None, None));

        // A button-only first packet after resizing still uses the centre.
        d.feed(ev(EV_KEY, BTN_LEFT, 1));
        let packet = match d.feed(ev(EV_SYN, SYN_REPORT, 0)) {
            Some(PointerEvent::Packet(p)) => p,
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!((packet.x, packet.y), (960, 540));
        assert!(packet.buttons.left);
    }

    #[test]
    fn display_resize_rejects_zero_and_keeps_old_extent() {
        let mut d = decoder();
        assert_eq!(d.set_display_size(0, 1080), Err(Error::InvalidDisplaySize));
        assert_eq!(d.set_display_size(1920, 0), Err(Error::InvalidDisplaySize));
        assert_eq!(d.display_size(), (1024, 768));
        assert_eq!(d.current(), centered());
    }
}
