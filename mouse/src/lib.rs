//! `rustos-mouse`: a small, dependency-free PS/2 mouse driver for RustOS.
//!
//! The crate is split into three layers:
//!
//! * [`i8042`] - controller and auxiliary-device bring-up, IntelliMouse
//!   detection and the [`MouseMode`] negotiation result;
//! * [`parser`] - a pure 3/4-byte packet state machine that can be tested on
//!   the host without any hardware;
//! * [`irq`] - an IRQ12 assembly stub, IDT-gate installation, a lock-free
//!   event ring and [`pop_event`].
//!
//! The library is `no_std` outside tests and has no external dependencies.
//! It expects ring 0 and a legacy i8042/8259 platform (what QEMU's q35
//! machine and most PCs expose).
//!
//! Typical use in a kernel:
//!
//! ```ignore
//! let mode = mouse::init()?;
//! unsafe {
//!     mouse::set_packet_mode(mode);
//!     mouse::install_irq12_handler(idt_base, &mouse::LEGACY_PIC)?;
//!     mouse::unmask_irq12();
//!     asm::sti();
//! }
//! while let Some(event) = mouse::pop_event() {
//!     // use event.dx / event.dy / event.buttons / event.wheel
//! }
//! ```

#![cfg_attr(not(test), no_std)]

pub mod i8042;
pub mod irq;
pub mod parser;

mod port;
mod ring;

pub use i8042::{init, init_with, LegacyResponse, MouseError, I8042};
pub use irq::{
    install_irq12_handler, irq_count, mask_irq12, pop_event, set_packet_mode, stats, unmask_irq12,
    IdtEntry, LegacyPic, MouseStats, PicControl, IRQ12, IRQ12_VECTOR, LEGACY_PIC,
};
pub use parser::{MouseButtons, MouseEvent, MouseMode, MouseParser};
