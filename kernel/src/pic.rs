//! 8259A PIC and 8254 PIT programming.

use crate::port::{inb, io_wait, outb};

pub const PIC1_COMMAND: u16 = 0x20;
pub const PIC1_DATA: u16 = 0x21;
pub const PIC2_COMMAND: u16 = 0xa0;
pub const PIC2_DATA: u16 = 0xa1;

/// Vector the master PIC's IRQ0 is remapped to.
pub const IRQ_BASE: u8 = 32;
/// Vector the slave PIC's IRQ8 is remapped to.
pub const IRQ_SLAVE_BASE: u8 = 40;

/// The 8254 input clock.
pub const PIT_INPUT_HZ: u32 = 1_193_182;

/// Remap the PIC to vectors 32..47 and mask every IRQ except IRQ0.
///
/// Interrupts must be disabled by the caller.
pub fn init() {
    // SAFETY: these are the standard PIC ports; the sequence is the
    // documented 8259A initialization (ICW1..ICW4).
    unsafe {
        // Mask everything first so no old interrupt escapes during remap.
        outb(PIC1_DATA, 0xff);
        outb(PIC2_DATA, 0xff);

        outb(PIC1_COMMAND, 0x11); // ICW1: init + ICW4 needed
        io_wait();
        outb(PIC2_COMMAND, 0x11);
        io_wait();
        outb(PIC1_DATA, IRQ_BASE); // ICW2: master vector offset
        io_wait();
        outb(PIC2_DATA, IRQ_SLAVE_BASE); // ICW2: slave vector offset
        io_wait();
        outb(PIC1_DATA, 4); // ICW3: slave on master IRQ2
        io_wait();
        outb(PIC2_DATA, 2); // ICW3: slave cascade identity
        io_wait();
        outb(PIC1_DATA, 0x01); // ICW4: 8086 mode
        io_wait();
        outb(PIC2_DATA, 0x01);
        io_wait();

        // Unmask only IRQ0 (timer) on the master; slave stays fully masked.
        outb(PIC1_DATA, 0xfe);
        outb(PIC2_DATA, 0xff);
    }
}

/// Read the current interrupt masks (master, slave).
pub fn masks() -> (u8, u8) {
    // SAFETY: reading the PIC data registers returns the IMR.
    unsafe { (inb(PIC1_DATA), inb(PIC2_DATA)) }
}

/// Send End-Of-Interrupt for `irq` (0..15).
pub fn eoi(irq: u8) {
    // SAFETY: the standard PIC EOI sequence.
    unsafe {
        if irq >= 8 {
            outb(PIC2_COMMAND, 0x20);
        }
        outb(PIC1_COMMAND, 0x20);
    }
}

/// Program PIT channel 0 in mode 3 (square wave) for roughly `hz`.
///
/// Returns the actual frequency after integer division of the 1.193182 MHz
/// input clock.
pub fn pit_init(hz: u32) -> u32 {
    assert!(hz > 0 && hz <= PIT_INPUT_HZ);
    let divisor = (PIT_INPUT_HZ / hz) as u16;
    let divisor = divisor.max(1);
    // SAFETY: channel 0 command/data ports are fixed on the PC.
    unsafe {
        outb(0x43, 0x36); // channel 0, lo/hi byte, mode 3, binary
        outb(0x40, (divisor & 0xff) as u8);
        outb(0x40, (divisor >> 8) as u8);
    }
    PIT_INPUT_HZ / divisor as u32
}
