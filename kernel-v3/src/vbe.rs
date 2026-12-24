// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Runtime display-mode backend for QEMU's stdvga / Bochs VBE adapter.
//!
//! The UEFI stub uses GOP before `ExitBootServices`. After that, ring-0
//! port I/O through the Bochs VBE index/data pair (0x1CE/0x1CF) lets the
//! running kernel change modes while keeping the existing linear framebuffer
//! base. Devices without the Bochs VBE interface are rejected before any
//! register is written, so PS/2, virtio-tablet and other systems keep the
//! current firmware mode.

use core::fmt;

use rustos_console::port::{inw, outw};

/// Bochs VBE register selector (16-bit port).
pub const VBE_INDEX_PORT: u16 = 0x01CE;
/// Bochs VBE register data (16-bit port).
pub const VBE_DATA_PORT: u16 = 0x01CF;

pub const VBE_DISPI_INDEX_ID: u16 = 0;
pub const VBE_DISPI_INDEX_XRES: u16 = 1;
pub const VBE_DISPI_INDEX_YRES: u16 = 2;
pub const VBE_DISPI_INDEX_BPP: u16 = 3;
pub const VBE_DISPI_INDEX_ENABLE: u16 = 4;
pub const VBE_DISPI_INDEX_VIRT_WIDTH: u16 = 6;
pub const VBE_DISPI_INDEX_VIRT_HEIGHT: u16 = 7;
pub const VBE_DISPI_INDEX_X_OFFSET: u16 = 8;
pub const VBE_DISPI_INDEX_Y_OFFSET: u16 = 9;

/// VBE_DISPI_ENABLE bit: mode is enabled.
pub const VBE_DISPI_ENABLED: u16 = 0x01;
/// VBE_DISPI_ENABLE bit: use the linear framebuffer.
pub const VBE_DISPI_LFB_ENABLED: u16 = 0x40;
/// VBE_DISPI_ENABLE bit: do not clear VRAM on mode switch.
pub const VBE_DISPI_NOCLEARMEM: u16 = 0x80;
/// 32 bits per pixel; Bochs LFB stores BGRX bytes in little-endian memory.
pub const VBE_DISPI_BPP: u16 = 32;

/// Bochs VBE ID0..ID5 range. QEMU stdvga reports 0xB0C5.
pub const VBE_ID_FIRST: u16 = 0xB0C0;
pub const VBE_ID_LAST: u16 = 0xB0CF;

/// Modes offered by the RustOS Settings window.
pub const SUPPORTED_MODES: [(u16, u16); 3] = [(1280, 800), (1600, 900), (1920, 1080)];

/// Largest supported mode in bytes (1920 * 1080 * 4).
pub const MAX_FRAMEBUFFER_BYTES: usize = 1920 * 1080 * 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VbeError {
    /// No Bochs VBE adapter responded; reported ID is in the payload.
    UnsupportedDevice(u16),
    /// Bochs VBE exists but the current mode is not linear-framebuffer mode.
    NotLinearFramebuffer,
    /// Request is not one of the offered modes.
    UnsupportedMode(u16, u16),
    InvalidMode,
    Overflow,
    FramebufferTooSmall { needed: usize, available: usize },
    BackbufferTooSmall { needed: usize, available: usize },
    /// The adapter did not accept the requested mode; old mode was restored.
    Rejected {
        requested: (u16, u16),
        actual: (u16, u16),
        actual_bpp: u16,
        actual_enable: u16,
    },
    /// Rollback after a rejected mode did not read back the saved mode.
    RestoreFailed,
}

impl fmt::Display for VbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::UnsupportedDevice(id) => write!(f, "Bochs VBE unavailable (id={:#06x})", id),
            Self::NotLinearFramebuffer => f.write_str("current mode is not linear-framebuffer mode"),
            Self::UnsupportedMode(w, h) => write!(f, "mode {}x{} is not offered", w, h),
            Self::InvalidMode => f.write_str("invalid display mode"),
            Self::Overflow => f.write_str("display size overflow"),
            Self::FramebufferTooSmall { needed, available } => write!(
                f,
                "framebuffer too small: need {} bytes, have {}",
                needed, available
            ),
            Self::BackbufferTooSmall { needed, available } => write!(
                f,
                "backbuffer too small: need {} bytes, have {}",
                needed, available
            ),
            Self::Rejected {
                requested,
                actual,
                actual_bpp,
                actual_enable,
            } => write!(
                f,
                "mode {}x{} rejected (readback {}x{} bpp={} enable={:#04x})",
                requested.0, requested.1, actual.0, actual.1, actual_bpp, actual_enable
            ),
            Self::RestoreFailed => f.write_str("old display mode could not be restored"),
        }
    }
}

/// Snapshot of the Bochs VBE registers used for readback and rollback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VbeState {
    pub id: u16,
    pub xres: u16,
    pub yres: u16,
    pub bpp: u16,
    pub enable: u16,
    pub virt_width: u16,
    pub virt_height: u16,
    pub x_offset: u16,
    pub y_offset: u16,
}

impl VbeState {
    pub const fn linear_enabled(&self) -> bool {
        (self.enable & (VBE_DISPI_ENABLED | VBE_DISPI_LFB_ENABLED))
            == (VBE_DISPI_ENABLED | VBE_DISPI_LFB_ENABLED)
    }
}

/// Description of the active linear mode after a successful switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModeInfo {
    pub width: u16,
    pub height: u16,
    pub bpp: u16,
    pub pitch_pixels: u32,
    pub stride_bytes: usize,
    pub framebuffer_bytes: usize,
}

/// Register transport abstraction so the protocol can be host-tested with a
/// fake adapter without touching real x86 I/O ports.
pub trait VbeIo {
    fn read(&mut self, index: u16) -> u16;
    fn write(&mut self, index: u16, value: u16);
}

struct PortIo;

impl VbeIo for PortIo {
    fn read(&mut self, index: u16) -> u16 {
        // SAFETY: ring-0 Bochs VBE index/data ports; only used after the
        // caller checks the Bochs VBE ID.
        unsafe {
            outw(VBE_INDEX_PORT, index);
            inw(VBE_DATA_PORT)
        }
    }

    fn write(&mut self, index: u16, value: u16) {
        // SAFETY: ring-0 Bochs VBE index/data ports; writes are bounded to
        // the registers defined in this module.
        unsafe {
            outw(VBE_INDEX_PORT, index);
            outw(VBE_DATA_PORT, value);
        }
    }
}

pub const fn is_bochs_vbe_id(id: u16) -> bool {
    id >= VBE_ID_FIRST && id <= VBE_ID_LAST
}

pub fn supported_mode(width: u16, height: u16) -> bool {
    SUPPORTED_MODES.contains(&(width, height))
}

/// Bytes needed for a 32-bpp linear mode.
pub fn required_bytes(width: u16, height: u16) -> Option<usize> {
    (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)
}

/// Validate a requested mode against the offered set and available memory.
pub fn validate_request(
    width: u16,
    height: u16,
    framebuffer_size: usize,
    backbuffer_len: usize,
) -> Result<ModeInfo, VbeError> {
    if width == 0 || height == 0 {
        return Err(VbeError::InvalidMode);
    }
    if !supported_mode(width, height) {
        return Err(VbeError::UnsupportedMode(width, height));
    }
    let bytes = required_bytes(width, height).ok_or(VbeError::Overflow)?;
    if bytes > framebuffer_size {
        return Err(VbeError::FramebufferTooSmall {
            needed: bytes,
            available: framebuffer_size,
        });
    }
    if bytes > backbuffer_len {
        return Err(VbeError::BackbufferTooSmall {
            needed: bytes,
            available: backbuffer_len,
        });
    }
    let stride = width as usize * 4;
    Ok(ModeInfo {
        width,
        height,
        bpp: VBE_DISPI_BPP,
        pitch_pixels: u32::from(width),
        stride_bytes: stride,
        framebuffer_bytes: bytes,
    })
}

/// Choose a boot-time GUI backbuffer capacity large enough for the current
/// mode and every offered mode that fits in the firmware-reported VRAM.
pub fn recommended_backbuffer_bytes(current_bytes: usize, framebuffer_size: usize) -> usize {
    let mut best = current_bytes;
    for &(width, height) in &SUPPORTED_MODES {
        if let Some(bytes) = required_bytes(width, height) {
            if bytes <= framebuffer_size {
                best = best.max(bytes);
            }
        }
    }
    best
}

fn read_state<IO: VbeIo + ?Sized>(io: &mut IO) -> VbeState {
    VbeState {
        id: io.read(VBE_DISPI_INDEX_ID),
        xres: io.read(VBE_DISPI_INDEX_XRES),
        yres: io.read(VBE_DISPI_INDEX_YRES),
        bpp: io.read(VBE_DISPI_INDEX_BPP),
        enable: io.read(VBE_DISPI_INDEX_ENABLE),
        virt_width: io.read(VBE_DISPI_INDEX_VIRT_WIDTH),
        virt_height: io.read(VBE_DISPI_INDEX_VIRT_HEIGHT),
        x_offset: io.read(VBE_DISPI_INDEX_X_OFFSET),
        y_offset: io.read(VBE_DISPI_INDEX_Y_OFFSET),
    }
}

fn verify_mode(state: &VbeState, width: u16, height: u16) -> bool {
    is_bochs_vbe_id(state.id)
        && state.xres == width
        && state.yres == height
        && state.bpp == VBE_DISPI_BPP
        && state.linear_enabled()
}

fn restore_state<IO: VbeIo + ?Sized>(io: &mut IO, old: &VbeState) {
    io.write(VBE_DISPI_INDEX_ENABLE, 0);
    io.write(VBE_DISPI_INDEX_XRES, old.xres);
    io.write(VBE_DISPI_INDEX_YRES, old.yres);
    io.write(VBE_DISPI_INDEX_BPP, old.bpp);
    io.write(VBE_DISPI_INDEX_ENABLE, old.enable);
}

fn state_matches(old: &VbeState, restored: &VbeState) -> bool {
    restored.xres == old.xres
        && restored.yres == old.yres
        && restored.bpp == old.bpp
        && restored.enable == old.enable
}

/// Program a mode on an abstract Bochs VBE register transport.
///
/// No writes happen for unsupported modes or devices without a Bochs VBE ID
/// and an already-enabled linear framebuffer. A rejected enable is rolled
/// back to the exact old XRES/YRES/BPP/ENABLE state.
pub fn program_mode<IO: VbeIo + ?Sized>(
    io: &mut IO,
    width: u16,
    height: u16,
    framebuffer_size: usize,
    backbuffer_len: usize,
) -> Result<ModeInfo, VbeError> {
    let mode = validate_request(width, height, framebuffer_size, backbuffer_len)?;
    let old = read_state(io);
    if !is_bochs_vbe_id(old.id) {
        return Err(VbeError::UnsupportedDevice(old.id));
    }
    if (old.enable & VBE_DISPI_LFB_ENABLED) == 0 {
        return Err(VbeError::NotLinearFramebuffer);
    }
    if old.xres == width && old.yres == height && old.bpp == VBE_DISPI_BPP && old.linear_enabled() {
        // Already in the requested linear mode: do not disturb VRAM or the
        // adapter timing.
        return Ok(mode);
    }

    // Canonical Bochs VBE sequence, matching the one used by firmware:
    // disable, set XRES/YRES/BPP, enable with LFB.
    io.write(VBE_DISPI_INDEX_ENABLE, 0);
    io.write(VBE_DISPI_INDEX_XRES, width);
    io.write(VBE_DISPI_INDEX_YRES, height);
    io.write(VBE_DISPI_INDEX_BPP, VBE_DISPI_BPP);
    io.write(
        VBE_DISPI_INDEX_ENABLE,
        VBE_DISPI_ENABLED | VBE_DISPI_LFB_ENABLED,
    );

    let new = read_state(io);
    if verify_mode(&new, width, height) {
        return Ok(mode);
    }

    restore_state(io, &old);
    let restored = read_state(io);
    if !state_matches(&old, &restored) {
        return Err(VbeError::RestoreFailed);
    }
    Err(VbeError::Rejected {
        requested: (width, height),
        actual: (new.xres, new.yres),
        actual_bpp: new.bpp,
        actual_enable: new.enable,
    })
}

/// Switch the real QEMU stdvga / Bochs VBE adapter to a 32-bpp linear mode.
///
/// # Safety
///
/// Must run in ring 0 on x86_64. The function checks the Bochs VBE ID and
/// LFB state before writing; on non-Bochs hardware it performs no writes.
pub unsafe fn set_mode(
    width: u16,
    height: u16,
    framebuffer_size: usize,
    backbuffer_len: usize,
) -> Result<ModeInfo, VbeError> {
    let mut io = PortIo;
    program_mode(&mut io, width, height, framebuffer_size, backbuffer_len)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockVbe {
        state: VbeState,
        vram_limit: usize,
        writes: [(u16, u16); 32],
        write_len: usize,
    }

    impl MockVbe {
        fn new(xres: u16, yres: u16) -> Self {
            Self {
                state: VbeState {
                    id: 0xB0C5,
                    xres,
                    yres,
                    bpp: 32,
                    enable: VBE_DISPI_ENABLED | VBE_DISPI_LFB_ENABLED,
                    virt_width: 0,
                    virt_height: 0,
                    x_offset: 0,
                    y_offset: 0,
                },
                vram_limit: 16 * 1024 * 1024,
                writes: [(0, 0); 32],
                write_len: 0,
            }
        }

        fn writes(&self) -> &[(u16, u16)] {
            &self.writes[..self.write_len]
        }
    }

    impl VbeIo for MockVbe {
        fn read(&mut self, index: u16) -> u16 {
            match index {
                VBE_DISPI_INDEX_ID => self.state.id,
                VBE_DISPI_INDEX_XRES => self.state.xres,
                VBE_DISPI_INDEX_YRES => self.state.yres,
                VBE_DISPI_INDEX_BPP => self.state.bpp,
                VBE_DISPI_INDEX_ENABLE => self.state.enable,
                VBE_DISPI_INDEX_VIRT_WIDTH => self.state.virt_width,
                VBE_DISPI_INDEX_VIRT_HEIGHT => self.state.virt_height,
                VBE_DISPI_INDEX_X_OFFSET => self.state.x_offset,
                VBE_DISPI_INDEX_Y_OFFSET => self.state.y_offset,
                _ => 0,
            }
        }

        fn write(&mut self, index: u16, value: u16) {
            if self.write_len < self.writes.len() {
                self.writes[self.write_len] = (index, value);
                self.write_len += 1;
            }
            match index {
                VBE_DISPI_INDEX_XRES => self.state.xres = value,
                VBE_DISPI_INDEX_YRES => self.state.yres = value,
                VBE_DISPI_INDEX_BPP => self.state.bpp = value,
                VBE_DISPI_INDEX_ENABLE => {
                    if value & VBE_DISPI_ENABLED != 0 {
                        let needed = required_bytes(self.state.xres, self.state.yres).unwrap_or(usize::MAX);
                        let valid = self.state.bpp == 32
                            && needed <= self.vram_limit
                            && self.state.xres > 0
                            && self.state.yres > 0;
                        self.state.enable = if valid {
                            value
                        } else {
                            0
                        };
                    } else {
                        self.state.enable = 0;
                    }
                }
                _ => {}
            }
        }
    }

    #[test]
    fn validates_modes_and_memory_limits() {
        let m = validate_request(1280, 800, 4 * 1024 * 1024, 4 * 1024 * 1024).unwrap();
        assert_eq!(m.width, 1280);
        assert_eq!(m.pitch_pixels, 1280);
        assert_eq!(m.stride_bytes, 1280 * 4);
        assert_eq!(m.framebuffer_bytes, 1280 * 800 * 4);
        assert!(validate_request(1600, 900, 8 * 1024 * 1024, 8 * 1024 * 1024).is_ok());
        assert!(validate_request(1920, 1080, 8 * 1024 * 1024 + 1, 8 * 1024 * 1024 + 1).is_ok());
        assert_eq!(validate_request(1366, 768, 8 * 1024 * 1024, 8 * 1024 * 1024), Err(VbeError::UnsupportedMode(1366, 768)));
        assert_eq!(validate_request(0, 800, 8 * 1024 * 1024, 8 * 1024 * 1024), Err(VbeError::InvalidMode));
        assert_eq!(validate_request(1280, 800, 1024, 8 * 1024 * 1024), Err(VbeError::FramebufferTooSmall { needed: 1280 * 800 * 4, available: 1024 }));
        assert_eq!(validate_request(1280, 800, 8 * 1024 * 1024, 1024), Err(VbeError::BackbufferTooSmall { needed: 1280 * 800 * 4, available: 1024 }));
    }

    #[test]
    fn programs_canonical_sequence_and_preserves_lfb() {
        let mut io = MockVbe::new(1920, 1080);
        let mode = program_mode(&mut io, 1280, 800, 8 * 1024 * 1024, 8 * 1024 * 1024).unwrap();
        assert_eq!(mode.width, 1280);
        assert_eq!(io.state.xres, 1280);
        assert_eq!(io.state.yres, 800);
        assert_eq!(io.state.bpp, 32);
        assert_eq!(io.state.enable, VBE_DISPI_ENABLED | VBE_DISPI_LFB_ENABLED);
        assert_eq!(
            io.writes(),
            &[
                (VBE_DISPI_INDEX_ENABLE, 0),
                (VBE_DISPI_INDEX_XRES, 1280),
                (VBE_DISPI_INDEX_YRES, 800),
                (VBE_DISPI_INDEX_BPP, 32),
                (VBE_DISPI_INDEX_ENABLE, VBE_DISPI_ENABLED | VBE_DISPI_LFB_ENABLED),
            ][..]
        );
    }

    #[test]
    fn rejects_non_bochs_and_non_linear_devices_without_writes() {
        let mut io = MockVbe::new(1280, 800);
        io.state.id = 0xFFFF;
        assert_eq!(program_mode(&mut io, 1600, 900, 8 * 1024 * 1024, 8 * 1024 * 1024), Err(VbeError::UnsupportedDevice(0xFFFF)));
        assert!(io.writes().is_empty());

        let mut io = MockVbe::new(1280, 800);
        io.state.enable = VBE_DISPI_ENABLED;
        assert_eq!(program_mode(&mut io, 1600, 900, 8 * 1024 * 1024, 8 * 1024 * 1024), Err(VbeError::NotLinearFramebuffer));
        assert!(io.writes().is_empty());
    }

    #[test]
    fn same_mode_is_noop() {
        let mut io = MockVbe::new(1600, 900);
        let mode = program_mode(&mut io, 1600, 900, 8 * 1024 * 1024, 8 * 1024 * 1024).unwrap();
        assert_eq!(mode.width, 1600);
        assert!(io.writes().is_empty());
    }

    #[test]
    fn rejected_enable_rolls_back_to_old_mode() {
        let mut io = MockVbe::new(1280, 800);
        io.vram_limit = 4 * 1024 * 1024;
        let old = io.state;
        // Preflight sees a large mapping (like a firmware BAR report), but the
        // adapter rejects the 1920x1080 enable because its real VRAM is 4 MiB.
        let result = program_mode(&mut io, 1920, 1080, 8 * 1024 * 1024, 8 * 1024 * 1024);
        assert!(matches!(result, Err(VbeError::Rejected { requested: (1920, 1080), actual: (1920, 1080), actual_enable: 0, .. })));
        assert_eq!(io.state.xres, old.xres);
        assert_eq!(io.state.yres, old.yres);
        assert_eq!(io.state.bpp, old.bpp);
        assert_eq!(io.state.enable, old.enable);
        assert!(io.writes().iter().rev().take(5).any(|&(index, value)| index == VBE_DISPI_INDEX_ENABLE && value == old.enable));
    }

    #[test]
    fn backbuffer_capacity_covers_only_modes_that_fit_vram() {
        let small = 1024 * 768 * 4;
        assert_eq!(recommended_backbuffer_bytes(small, 2 * 1024 * 1024), small);
        assert_eq!(
            recommended_backbuffer_bytes(small, 4 * 1024 * 1024),
            1280 * 800 * 4
        );
        assert_eq!(
            recommended_backbuffer_bytes(small, 8 * 1024 * 1024),
            1920 * 1080 * 4
        );
        assert_eq!(MAX_FRAMEBUFFER_BYTES, 1920 * 1080 * 4);
    }
}
