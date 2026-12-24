//! `rustos-console` - a real visible text console for RustOS.
//!
//! The crate is `no_std` (the host test build uses `std`), has no external
//! dependencies and covers the path from UEFI to a usable screen + keyboard:
//!
//! * [`gop`] - capture `EFI_GRAPHICS_OUTPUT_PROTOCOL` (resolution, pixel
//!   format, framebuffer) *before* `ExitBootServices`.
//! * [`framebuffer`] - draw an 8x16 bitmap font into a linear framebuffer
//!   (32-bit BGRX/RGBX/bit-mask, 24-bit BGR/RGB) with colours and scrolling.
//!   Drawing goes to a cached RAM backbuffer; only dirty rectangles are blitted
//!   to GOP VRAM ([`surface`] holds that reusable part).
//! * [`text`] - the character-handling console (newline, CR, backspace, tab,
//!   wrapping, UTF-8 aware `write_str`), independent of the display and unit
//!   tested on the host.
//! * [`keyboard`] - PS/2 keyboard through the i8042 controller (scan code
//!   set 1 translation, Shift/Caps/Ctrl, non-blocking `read_char`).
//! * [`boot`] - `ExitBootServices` with memory-map retries and watchdog off.
//! * [`serial`] - COM1 mirror, so a headless QEMU run can verify what the
//!   screen shows.
//!
//! # Kernel integration
//!
//! The typical kernel stub does this before leaving UEFI:
//!
//! ```ignore
//! let gop = GopInfo::capture(system_table.boot_services)?;
//! exit_boot_services(image_handle, system_table.boot_services)?;
//! let mut console = FramebufferConsole::from_gop(gop);
//! console.set_mirror(Some(serial::console_mirror));
//! console.write_str("RustOS kernel console\n");
//! let mut keyboard = Keyboard::init()?;
//! if let Some(ch) = keyboard.read_char() { /* echo ch */ }
//! ```

#![cfg_attr(not(test), no_std)]
#![deny(unsafe_op_in_unsafe_fn)]

pub mod boot;
pub mod font;
pub mod framebuffer;
pub mod gop;
pub mod keyboard;
pub mod port;
pub mod power;
pub mod serial;
pub mod surface;
pub mod text;
pub mod uefi;

pub use framebuffer::{FramebufferConsole, FrameBuffer};
pub use gop::{GopError, GopInfo, PixelLayout};
pub use keyboard::{Keyboard, KeyboardError, KeyState};
pub use surface::{DirtyRegion, Rect, Surface};
pub use text::{Color, Console, Style, TextSink};
pub use uefi::{BootServices, Handle, Status, SystemTable};
