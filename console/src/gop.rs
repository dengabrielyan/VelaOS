//! `EFI_GRAPHICS_OUTPUT_PROTOCOL` capture.
//!
//! [`GopInfo::capture`] must run **before** `ExitBootServices` (it calls Boot
//! Services `LocateProtocol`), but the returned [`GopInfo`] - resolution,
//! stride, pixel layout and linear framebuffer address - stays valid
//! afterwards, so the kernel can keep drawing on it.

use core::ffi::c_void;
use core::fmt;
use core::ptr;

use crate::text::Color;
use crate::uefi::{is_error, BootServices, Guid, Status, SystemTable, SYSTEM_TABLE_SIGNATURE};

/// `EFI_GRAPHICS_OUTPUT_PROTOCOL_GUID`:
/// `9042a9de-23dc-4a38-96fb-7aded080516a`.
pub const GOP_GUID: Guid = Guid::new(
    0x9042_a9de,
    0x23dc,
    0x4a38,
    [0x96, 0xfb, 0x7a, 0xde, 0xd0, 0x80, 0x51, 0x6a],
);

/// `EFI_GRAPHICS_OUTPUT_PROTOCOL_MODE`.
#[repr(C)]
pub struct GopMode {
    pub max_mode: u32,
    pub mode: u32,
    pub info: *mut GopModeInfo,
    pub size_of_info: usize,
    pub frame_buffer_base: u64,
    pub frame_buffer_size: usize,
}

/// `EFI_PIXEL_BITMASK`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PixelBitmask {
    pub red: u32,
    pub green: u32,
    pub blue: u32,
    pub reserved: u32,
}

/// `EFI_GRAPHICS_OUTPUT_MODE_INFORMATION`.
#[repr(C)]
pub struct GopModeInfo {
    pub version: u32,
    pub horizontal_resolution: u32,
    pub vertical_resolution: u32,
    pub pixel_format: u32,
    pub pixel_information: PixelBitmask,
    pub pixels_per_scan_line: u32,
}

/// `EFI_GRAPHICS_OUTPUT_PROTOCOL`.
///
/// The three function pointers are only kept so `mode` lands at the
/// specification's offset; this crate never calls them.
#[repr(C)]
pub struct GraphicsOutput {
    pub query_mode: usize,
    pub set_mode: usize,
    pub blt: usize,
    pub mode: *mut GopMode,
}

// EFI_GRAPHICS_OUTPUT_PIXEL_FORMAT
/// `PixelRedGreenBlueReserved8BitPerColor`.
pub const PIXEL_RGBX: u32 = 0;
/// `PixelBlueGreenRedReserved8BitPerColor`.
pub const PIXEL_BGRX: u32 = 1;
/// `PixelBitMask`.
pub const PIXEL_BIT_MASK: u32 = 2;
/// `PixelBltOnly` - no linear framebuffer.
pub const PIXEL_BLT_ONLY: u32 = 3;

/// How a pixel is stored in the linear framebuffer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PixelLayout {
    /// 32-bit, bytes in memory: blue, green, red, unused (QEMU/OVMF default).
    Bgrx32,
    /// 32-bit, bytes in memory: red, green, blue, unused.
    Rgbx32,
    /// 32-bit with explicit channel masks.
    Mask32 { red: u32, green: u32, blue: u32 },
    /// 24-bit packed, bytes in memory: blue, green, red.
    Bgr24,
    /// 24-bit packed, bytes in memory: red, green, blue.
    Rgb24,
}

impl PixelLayout {
    /// Bytes used per pixel.
    pub const fn bytes_per_pixel(&self) -> usize {
        match self {
            PixelLayout::Bgr24 | PixelLayout::Rgb24 => 3,
            _ => 4,
        }
    }

    /// Human-readable name for logs.
    pub const fn name(&self) -> &'static str {
        match self {
            PixelLayout::Bgrx32 => "BGRX32",
            PixelLayout::Rgbx32 => "RGBX32",
            PixelLayout::Mask32 { .. } => "MASK32",
            PixelLayout::Bgr24 => "BGR24",
            PixelLayout::Rgb24 => "RGB24",
        }
    }

    /// Encode a colour into the bytes this layout stores. Only the first
    /// [`PixelLayout::bytes_per_pixel`] entries are meaningful.
    pub fn encode(&self, color: Color) -> [u8; 4] {
        match *self {
            PixelLayout::Bgrx32 => [color.b, color.g, color.r, 0],
            PixelLayout::Rgbx32 => [color.r, color.g, color.b, 0],
            PixelLayout::Bgr24 => [color.b, color.g, color.r, 0],
            PixelLayout::Rgb24 => [color.r, color.g, color.b, 0],
            PixelLayout::Mask32 { red, green, blue } => {
                let value = channel(color.r, red)
                    | channel(color.g, green)
                    | channel(color.b, blue);
                value.to_le_bytes()
            }
        }
    }

    /// Decode bytes back into an opaque `u32` word (used to save/restore the
    /// pixels under the cursor).
    pub fn decode_word(&self, bytes: [u8; 4]) -> u32 {
        u32::from_le_bytes(bytes)
    }
}

impl fmt::Debug for PixelLayout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PixelLayout::Mask32 { red, green, blue } => write!(
                f,
                "Mask32 {{ red: {:#010x}, green: {:#010x}, blue: {:#010x} }}",
                red, green, blue
            ),
            other => f.write_str(other.name()),
        }
    }
}

/// Scale an 8-bit channel value into a (possibly narrower) hardware mask.
fn channel(value: u8, mask: u32) -> u32 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let bits = mask.count_ones().min(8);
    let scaled = (value as u32) >> (8 - bits);
    (scaled << shift) & mask
}

/// Everything needed to draw pixels directly after `ExitBootServices`.
#[derive(Clone, Copy)]
pub struct GopInfo {
    /// Horizontal resolution in pixels.
    pub width: u32,
    /// Vertical resolution in pixels.
    pub height: u32,
    /// Pixels per scan line (the stride; may exceed `width`).
    pub pitch: u32,
    /// Physical address of the linear framebuffer.
    pub base: *mut u8,
    /// Size of the framebuffer mapping as reported by the firmware.
    pub size: usize,
    /// Pixel storage format.
    pub layout: PixelLayout,
}

impl GopInfo {
    /// Locate GOP through Boot Services and read the current mode.
    ///
    /// # Safety
    ///
    /// `boot_services` must be the valid `EFI_BOOT_SERVICES *` from the
    /// system table, and this must be called before `ExitBootServices`.
    pub unsafe fn capture(boot_services: *mut BootServices) -> Result<Self, GopError> {
        if boot_services.is_null() {
            return Err(GopError::NullBootServices);
        }
        // SAFETY: caller guarantees a valid Boot Services table.
        let bs = unsafe { &*boot_services };
        let mut interface: *mut c_void = ptr::null_mut();
        let status: Status = (bs.locate_protocol)(
            &GOP_GUID,
            ptr::null_mut(),
            &mut interface as *mut *mut c_void,
        );
        if is_error(status) {
            return Err(GopError::Locate(status));
        }
        if interface.is_null() {
            return Err(GopError::NullProtocol);
        }
        // SAFETY: LocateProtocol returned a valid GOP interface pointer.
        let gop = unsafe { &*(interface as *const GraphicsOutput) };
        if gop.mode.is_null() {
            return Err(GopError::NullMode);
        }
        // SAFETY: the protocol's Mode pointer is firmware-owned and valid.
        let mode = unsafe { &*gop.mode };
        if mode.info.is_null() {
            return Err(GopError::NullInfo);
        }
        // SAFETY: Mode->Info points to size_of_info readable bytes.
        let info = unsafe { &*mode.info };

        let width = info.horizontal_resolution;
        let height = info.vertical_resolution;
        let pitch = info.pixels_per_scan_line;
        if width == 0 || height == 0 || pitch < width {
            return Err(GopError::BadDimensions {
                width,
                height,
                pitch,
            });
        }
        if mode.frame_buffer_base == 0 {
            return Err(GopError::NullFrameBuffer);
        }
        if info.pixel_format == PIXEL_BLT_ONLY {
            return Err(GopError::BltOnly);
        }

        let row_pixels = pitch as usize;
        let rows = height as usize;
        let size = mode.frame_buffer_size;
        let needed32 = row_pixels
            .checked_mul(rows)
            .and_then(|v| v.checked_mul(4))
            .ok_or(GopError::FrameBufferTooSmall { size, needed: usize::MAX })?;
        let needed24 = row_pixels
            .checked_mul(rows)
            .and_then(|v| v.checked_mul(3))
            .ok_or(GopError::FrameBufferTooSmall { size, needed: usize::MAX })?;

        // Prefer 32-bit; only fall back to 24-bit when the mapping really is
        // too small for 32-bit pixels (the UEFI spec says 32-bit, but real
        // firmware with 24-bit modes exists).
        let layout = if size >= needed32 {
            let layout = match info.pixel_format {
                PIXEL_BGRX => PixelLayout::Bgrx32,
                PIXEL_RGBX => PixelLayout::Rgbx32,
                PIXEL_BIT_MASK => {
                    let mask = info.pixel_information;
                    if mask.red == 0 && mask.green == 0 && mask.blue == 0 {
                        return Err(GopError::InvalidBitmask);
                    }
                    PixelLayout::Mask32 {
                        red: mask.red,
                        green: mask.green,
                        blue: mask.blue,
                    }
                }
                other => return Err(GopError::UnsupportedPixelFormat(other)),
            };
            layout
        } else if size >= needed24 {
            let layout = match info.pixel_format {
                PIXEL_BGRX => PixelLayout::Bgr24,
                PIXEL_RGBX => PixelLayout::Rgb24,
                other => return Err(GopError::UnsupportedPixelFormat(other)),
            };
            layout
        } else {
            return Err(GopError::FrameBufferTooSmall {
                size,
                needed: needed32,
            });
        };

        Ok(Self {
            width,
            height,
            pitch,
            base: mode.frame_buffer_base as usize as *mut u8,
            size,
            layout,
        })
    }

    /// Convenience wrapper: validate the system table and capture GOP.
    ///
    /// # Safety
    ///
    /// `system_table` must be the valid pointer passed to `efi_main`, and
    /// this must be called before `ExitBootServices`.
    pub unsafe fn capture_from_system_table(
        system_table: *mut SystemTable,
    ) -> Result<Self, GopError> {
        if system_table.is_null() {
            return Err(GopError::BadSystemTable);
        }
        // SAFETY: caller guarantees the firmware system table pointer.
        let table = unsafe { &*system_table };
        if table.hdr.signature != SYSTEM_TABLE_SIGNATURE || table.boot_services.is_null() {
            return Err(GopError::BadSystemTable);
        }
        // SAFETY: signature checked and Boot Services pointer is non-null.
        unsafe { Self::capture(table.boot_services) }
    }

    /// Bytes per scan line.
    pub const fn stride_bytes(&self) -> usize {
        self.pitch as usize * self.layout.bytes_per_pixel()
    }
}

impl fmt::Debug for GopInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GopInfo")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("pitch", &self.pitch)
            .field("base", &format_args!("{:#x}", self.base as usize))
            .field("size", &self.size)
            .field("layout", &self.layout)
            .finish()
    }
}

/// Why GOP capture failed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GopError {
    /// The system table pointer was null or had a bad signature.
    BadSystemTable,
    /// No Boot Services table was supplied.
    NullBootServices,
    /// `LocateProtocol` failed with this `EFI_STATUS`.
    Locate(Status),
    /// `LocateProtocol` succeeded but returned no interface.
    NullProtocol,
    /// `GraphicsOutput.Mode` was null.
    NullMode,
    /// `Mode->Info` was null.
    NullInfo,
    /// The mode has no linear framebuffer (`PixelBltOnly`).
    BltOnly,
    /// The pixel format is not one this console can draw.
    UnsupportedPixelFormat(u32),
    /// `PixelBitMask` mode with all-zero masks.
    InvalidBitmask,
    /// Zero resolution or a stride smaller than the width.
    BadDimensions { width: u32, height: u32, pitch: u32 },
    /// The frame buffer address was zero.
    NullFrameBuffer,
    /// The mapping is smaller than the mode needs.
    FrameBufferTooSmall { size: usize, needed: usize },
}

impl fmt::Display for GopError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GopError::BadSystemTable => f.write_str("invalid UEFI system table"),
            GopError::NullBootServices => f.write_str("no UEFI boot services"),
            GopError::Locate(status) => {
                write!(f, "LocateProtocol(EFI_GRAPHICS_OUTPUT_PROTOCOL) failed: {:#x}", status)
            }
            GopError::NullProtocol => f.write_str("GOP interface is null"),
            GopError::NullMode => f.write_str("GOP Mode is null"),
            GopError::NullInfo => f.write_str("GOP Mode->Info is null"),
            GopError::BltOnly => f.write_str("GOP mode is BltOnly (no linear framebuffer)"),
            GopError::UnsupportedPixelFormat(format) => {
                write!(f, "unsupported GOP pixel format {}", format)
            }
            GopError::InvalidBitmask => f.write_str("GOP PixelBitMask has no channel masks"),
            GopError::BadDimensions { width, height, pitch } => {
                write!(f, "bad GOP dimensions {}x{} pitch {}", width, height, pitch)
            }
            GopError::NullFrameBuffer => f.write_str("GOP framebuffer address is null"),
            GopError::FrameBufferTooSmall { size, needed } => {
                write!(f, "GOP framebuffer too small: {} bytes, need {}", size, needed)
            }
        }
    }
}

impl fmt::Debug for GopError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guid_matches_spec_string() {
        assert_eq!(GOP_GUID.data1, 0x9042_a9de);
        assert_eq!(GOP_GUID.data2, 0x23dc);
        assert_eq!(GOP_GUID.data3, 0x4a38);
        assert_eq!(
            GOP_GUID.data4,
            [0x96, 0xfb, 0x7a, 0xde, 0xd0, 0x80, 0x51, 0x6a]
        );
    }

    #[test]
    fn bgrx_and_rgbx_encoding() {
        let c = Color::new(0x11, 0x22, 0x33);
        assert_eq!(PixelLayout::Bgrx32.encode(c), [0x33, 0x22, 0x11, 0x00]);
        assert_eq!(PixelLayout::Rgbx32.encode(c), [0x11, 0x22, 0x33, 0x00]);
        assert_eq!(PixelLayout::Bgr24.encode(c), [0x33, 0x22, 0x11, 0x00]);
        assert_eq!(PixelLayout::Rgb24.encode(c), [0x11, 0x22, 0x33, 0x00]);
    }

    #[test]
    fn mask32_standard_masks_match_bgrx_bytes() {
        let layout = PixelLayout::Mask32 {
            red: 0x00ff_0000,
            green: 0x0000_ff00,
            blue: 0x0000_00ff,
        };
        let c = Color::new(0x11, 0x22, 0x33);
        assert_eq!(layout.encode(c), [0x33, 0x22, 0x11, 0x00]);
    }

    #[test]
    fn mask32_narrow_channels_are_scaled() {
        // 5-6-5 RGB.
        let layout = PixelLayout::Mask32 {
            red: 0xf800,
            green: 0x07e0,
            blue: 0x001f,
        };
        let encoded = u32::from_le_bytes(layout.encode(Color::new(0xff, 0xff, 0xff)));
        assert_eq!(encoded, 0xffff);
        let encoded = u32::from_le_bytes(layout.encode(Color::new(0, 0, 0)));
        assert_eq!(encoded, 0);
    }

    #[test]
    fn bytes_per_pixel_and_names() {
        assert_eq!(PixelLayout::Bgrx32.bytes_per_pixel(), 4);
        assert_eq!(PixelLayout::Bgr24.bytes_per_pixel(), 3);
        assert_eq!(PixelLayout::Bgrx32.name(), "BGRX32");
    }

    #[test]
    fn stride_uses_pitch_and_layout() {
        let info = GopInfo {
            width: 800,
            height: 600,
            pitch: 832,
            base: core::ptr::null_mut(),
            size: 832 * 600 * 4,
            layout: PixelLayout::Bgrx32,
        };
        assert_eq!(info.stride_bytes(), 832 * 4);
    }
}
