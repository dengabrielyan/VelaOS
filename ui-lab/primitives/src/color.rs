//! 8-bit RGB/RGBA colours and rounded source-over compositing.

/// An opaque 24-bit RGB colour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rgb {
    /// Red channel.
    pub r: u8,
    /// Green channel.
    pub g: u8,
    /// Blue channel.
    pub b: u8,
}

impl Rgb {
    /// Black (`#000000`).
    pub const BLACK: Self = Self::new(0, 0, 0);
    /// White (`#ffffff`).
    pub const WHITE: Self = Self::new(255, 255, 255);

    /// Build a colour from its channels.
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Build a colour from `0xRRGGBB`.
    pub const fn from_hex(hex: u32) -> Self {
        Self {
            r: (hex >> 16) as u8,
            g: (hex >> 8) as u8,
            b: hex as u8,
        }
    }

    /// Pack into `0x00RRGGBB`, the numeric value of a BGRX word on a
    /// little-endian target (bytes in memory: blue, green, red, zero).
    pub const fn to_bgrx_word(self) -> u32 {
        ((self.r as u32) << 16) | ((self.g as u32) << 8) | self.b as u32
    }

    /// Decode the RGB channels of a little-endian BGRX word.
    pub const fn from_bgrx_word(word: u32) -> Self {
        Self {
            r: (word >> 16) as u8,
            g: (word >> 8) as u8,
            b: word as u8,
        }
    }

    /// Pack into `0xRRGGBB`.
    pub const fn to_u24(self) -> u32 {
        self.to_bgrx_word()
    }

    /// Unpack `0xRRGGBB`.
    pub const fn from_u24(value: u32) -> Self {
        Self::from_hex(value)
    }

    /// Add an alpha channel.
    pub const fn with_alpha(self, alpha: u8) -> Rgba {
        Rgba::new(self.r, self.g, self.b, alpha)
    }

    /// Mix linearly from `self` at `t = 0` to `other` at `t = 255`, rounding
    /// to the nearest channel value.
    pub fn mix(self, other: Self, t: u8) -> Self {
        let t = t as u32;
        let inv = 255 - t;
        let channel =
            |a: u8, b: u8| -> u8 { (((a as u32) * inv + (b as u32) * t + 127) / 255) as u8 };
        Self::new(
            channel(self.r, other.r),
            channel(self.g, other.g),
            channel(self.b, other.b),
        )
    }
}

/// An 8-bit straight-alpha RGBA colour.
///
/// RGB channels are not premultiplied. [`Rgba::blend_over`] performs
/// source-over compositing with nearest-value rounding.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rgba {
    /// Red channel.
    pub r: u8,
    /// Green channel.
    pub g: u8,
    /// Blue channel.
    pub b: u8,
    /// Straight alpha (`0` transparent, `255` opaque).
    pub a: u8,
}

impl Rgba {
    /// Fully transparent black.
    pub const TRANSPARENT: Self = Self::new(0, 0, 0, 0);
    /// Opaque black.
    pub const BLACK: Self = Self::new(0, 0, 0, 255);
    /// Opaque white.
    pub const WHITE: Self = Self::new(255, 255, 255, 255);

    /// Build a colour from its channels.
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Build a colour from `0xRRGGBBAA`.
    pub const fn from_hex(hex: u32) -> Self {
        Self {
            r: (hex >> 24) as u8,
            g: (hex >> 16) as u8,
            b: (hex >> 8) as u8,
            a: hex as u8,
        }
    }

    /// Build a colour from `0xRRGGBB` and a separate alpha value.
    pub const fn from_rgb_hex(hex: u32, a: u8) -> Self {
        let rgb = Rgb::from_hex(hex);
        Self::new(rgb.r, rgb.g, rgb.b, a)
    }

    /// Make `rgb` fully opaque.
    pub const fn opaque(rgb: Rgb) -> Self {
        Self::new(rgb.r, rgb.g, rgb.b, 255)
    }

    /// Drop alpha, returning the RGB channels.
    pub const fn rgb(self) -> Rgb {
        Rgb::new(self.r, self.g, self.b)
    }

    /// Replace the alpha channel.
    pub const fn with_alpha(self, a: u8) -> Self {
        Self::new(self.r, self.g, self.b, a)
    }

    /// Scale the alpha channel by `factor / 255` with nearest rounding.
    pub const fn scale_alpha(self, factor: u8) -> Self {
        self.with_alpha(mul_u8_round(self.a, factor))
    }

    /// Pack into `0xRRGGBBAA`.
    pub const fn to_hex(self) -> u32 {
        ((self.r as u32) << 24) | ((self.g as u32) << 16) | ((self.b as u32) << 8) | self.a as u32
    }

    /// Mix linearly from `self` at `t = 0` to `other` at `t = 255`, rounding
    /// each straight channel to nearest.
    pub fn mix(self, other: Self, t: u8) -> Self {
        let t = t as u32;
        let inv = 255 - t;
        let channel =
            |a: u8, b: u8| -> u8 { (((a as u32) * inv + (b as u32) * t + 127) / 255) as u8 };
        Self::new(
            channel(self.r, other.r),
            channel(self.g, other.g),
            channel(self.b, other.b),
            channel(self.a, other.a),
        )
    }

    /// Composite `self` over opaque `dst` and return the rounded RGB result.
    ///
    /// `out = (src * a + dst * (255 - a) + 127) / 255` per channel.
    pub fn blend_over_rgb(self, dst: Rgb) -> Rgb {
        let a = self.a as u32;
        let inv = 255 - a;
        let channel =
            |s: u8, d: u8| -> u8 { (((s as u32) * a + (d as u32) * inv + 127) / 255) as u8 };
        Rgb::new(
            channel(self.r, dst.r),
            channel(self.g, dst.g),
            channel(self.b, dst.b),
        )
    }

    /// Composite `self` over `dst` using exact 8-bit source-over compositing
    /// and nearest rounding for both alpha and straight colour channels.
    pub fn blend_over(self, dst: Self) -> Self {
        if self.a == 0 {
            return dst;
        }
        if self.a == 255 {
            return self;
        }
        if dst.a == 0 {
            return self;
        }

        let sa = self.a as u32;
        let da = dst.a as u32;
        let dst_weight = 255 - sa;

        // All quantities use 255 as the alpha scale. `den` is the output
        // alpha multiplied by 255; the numerator of each colour channel is
        // scaled by the same factor, so the division is exact before rounding.
        let den = sa * 255 + da * dst_weight;
        let a = ((den + 127) / 255) as u8;
        let channel = |sc: u8, dc: u8| -> u8 {
            let num = (sc as u32) * sa * 255 + (dc as u32) * da * dst_weight;
            ((num + den / 2) / den) as u8
        };

        Self::new(
            channel(self.r, dst.r),
            channel(self.g, dst.g),
            channel(self.b, dst.b),
            a,
        )
    }
}

/// Multiply two 8-bit values as fractions of 255, rounding to nearest.
pub(crate) const fn mul_u8_round(a: u8, b: u8) -> u8 {
    (((a as u16) * (b as u16) + 127) / 255) as u8
}

pub(crate) fn lerp_u8_q16(a: u8, b: u8, t_q16: u64) -> u8 {
    let t = t_q16.min(65536);
    let inv = 65536 - t;
    (((a as u64) * inv + (b as u64) * t + 32768) >> 16) as u8
}

pub(crate) fn lerp_rgba_q16(from: Rgba, to: Rgba, t_q16: u64) -> Rgba {
    Rgba::new(
        lerp_u8_q16(from.r, to.r, t_q16),
        lerp_u8_q16(from.g, to.g, t_q16),
        lerp_u8_q16(from.b, to.b, t_q16),
        lerp_u8_q16(from.a, to.a, t_q16),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgrx_round_trip_and_byte_order_value() {
        let rgb = Rgb::new(0x12, 0x34, 0x56);
        assert_eq!(rgb.to_bgrx_word(), 0x0012_3456);
        assert_eq!(Rgb::from_bgrx_word(0x0012_3456), rgb);
        // Pure blue is in the low byte, matching [B, G, R, 0] in memory.
        assert_eq!(Rgb::new(0, 0, 255).to_bgrx_word(), 0x0000_00ff);
    }

    #[test]
    fn opaque_blend_rounds_to_nearest() {
        let black = Rgba::opaque(Rgb::BLACK);
        let white = Rgba::WHITE;
        // 255 * 128 / 255 = 128 and 255 * 127 / 255 = 127.
        assert_eq!(white.with_alpha(128).blend_over(black).r, 128);
        assert_eq!(white.with_alpha(127).blend_over(black).r, 127);

        let src = Rgba::new(200, 100, 50, 100);
        let dst = Rgba::new(50, 150, 250, 255);
        assert_eq!(src.blend_over(dst), Rgba::new(109, 130, 172, 255));
        assert_eq!(
            src.blend_over_rgb(dst.rgb()),
            Rgb::new(109, 130, 172),
            "RGB and RGBA paths must agree on opaque destinations"
        );
    }

    #[test]
    fn transparent_and_opaque_endpoints_are_exact() {
        let src = Rgba::new(12, 34, 56, 0);
        let dst = Rgba::new(200, 150, 100, 222);
        assert_eq!(src.blend_over(dst), dst);
        assert_eq!(src.with_alpha(255).blend_over(dst), src.with_alpha(255));
        assert_eq!(
            src.with_alpha(128).blend_over(Rgba::TRANSPARENT),
            src.with_alpha(128)
        );
    }

    #[test]
    fn translucent_over_translucent_has_correct_alpha_and_colour() {
        let src = Rgba::new(255, 0, 0, 128);
        let dst = Rgba::new(0, 0, 255, 128);
        let out = src.blend_over(dst);
        // D = 128*255 + 128*127 = 48896 => alpha = round(48896/255) = 192.
        // R = round(255*128*255 / D) = 170, B = round(255*128*127 / D) = 85.
        assert_eq!(out, Rgba::new(170, 0, 85, 192));
    }

    #[test]
    fn hex_mix_scale_and_helpers() {
        assert_eq!(
            Rgba::from_hex(0x1122_33ff),
            Rgba::new(0x11, 0x22, 0x33, 255)
        );
        assert_eq!(
            Rgba::from_rgb_hex(0xabcdef, 0x40),
            Rgba::new(0xab, 0xcd, 0xef, 0x40)
        );
        assert_eq!(Rgba::new(1, 2, 3, 4).to_hex(), 0x0102_0304);
        assert_eq!(
            Rgb::new(0, 100, 200).mix(Rgb::new(200, 200, 0), 0),
            Rgb::new(0, 100, 200)
        );
        assert_eq!(
            Rgb::new(0, 100, 200).mix(Rgb::new(200, 200, 0), 255),
            Rgb::new(200, 200, 0)
        );
        assert_eq!(Rgba::new(100, 100, 100, 200).scale_alpha(128).a, 100);
        assert_eq!(Rgba::new(1, 2, 3, 4).rgb(), Rgb::new(1, 2, 3));
    }
}
