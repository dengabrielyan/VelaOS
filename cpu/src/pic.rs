//! 8259A programmable interrupt controller pair.
//!
//! Both chips are remapped to vectors 32..47 (IRQ0..7 -> 32..39,
//! IRQ8..15 -> 40..47) so they no longer collide with CPU exceptions, then
//! every line is masked. Interrupt service routines acknowledge with
//! [`eoi`].

use crate::asm::{inb, io_wait, outb};

/// Vector of the first IRQ (IRQ0).
pub const IRQ_BASE: u8 = 32;
/// Number of IRQ lines.
pub const IRQ_COUNT: u8 = 16;

const PIC1_COMMAND: u16 = 0x20;
const PIC1_DATA: u16 = 0x21;
const PIC2_COMMAND: u16 = 0xA0;
const PIC2_DATA: u16 = 0xA1;

const ICW1_INIT: u8 = 0x10;
const ICW1_ICW4: u8 = 0x01;
const ICW4_8086: u8 = 0x01;

/// End of interrupt.
const EOI: u8 = 0x20;

/// Vector for IRQ `irq` (0..15).
pub const fn vector(irq: u8) -> u8 {
    IRQ_BASE + irq
}

/// IRQ number for an interrupt `vector`, if it belongs to the PIC range.
pub const fn irq_of(vector: u8) -> Option<u8> {
    if vector >= IRQ_BASE && vector < IRQ_BASE + IRQ_COUNT {
        Some(vector - IRQ_BASE)
    } else {
        None
    }
}

/// The exact byte sequence used to remap both PICs.
///
/// Split out from [`remap`] so host tests can verify the protocol without
/// hardware.
pub fn remap_with(mut write: impl FnMut(u16, u8)) {
    // ICW1: edge triggered, cascade, ICW4 needed.
    write(PIC1_COMMAND, ICW1_INIT | ICW1_ICW4);
    write(PIC2_COMMAND, ICW1_INIT | ICW1_ICW4);
    // ICW2: vector offsets.
    write(PIC1_DATA, IRQ_BASE);
    write(PIC2_DATA, IRQ_BASE + 8);
    // ICW3: slave is cascaded through master IRQ2.
    write(PIC1_DATA, 0x04);
    write(PIC2_DATA, 0x02);
    // ICW4: 8086/88 mode.
    write(PIC1_DATA, ICW4_8086);
    write(PIC2_DATA, ICW4_8086);
    // OCW1: mask everything; lines get unmasked explicitly later.
    write(PIC1_DATA, 0xFF);
    write(PIC2_DATA, 0xFF);
}

/// Remap both PICs to 32..47 and mask all lines.
///
/// # Safety
/// Ring 0, interrupts disabled.
pub unsafe fn remap() {
    // SAFETY: caller guarantees ring 0 with interrupts disabled.
    unsafe {
        remap_with(|port, value| {
            outb(port, value);
            io_wait();
        });
    }
}

/// Mask every IRQ line.
///
/// # Safety
/// Ring 0.
pub unsafe fn mask_all() {
    // SAFETY: caller is ring 0.
    unsafe {
        outb(PIC1_DATA, 0xFF);
        outb(PIC2_DATA, 0xFF);
    }
}

/// Compute a new interrupt mask register value with `irq` masked.
pub const fn mask_bit(imr: u8, irq: u8) -> u8 {
    imr | (1 << (irq & 7))
}

/// Compute a new interrupt mask register value with `irq` unmasked.
pub const fn unmask_bit(imr: u8, irq: u8) -> u8 {
    imr & !(1 << (irq & 7))
}

/// Mask (disable) one IRQ line.
///
/// # Safety
/// Ring 0.
pub unsafe fn mask(irq: u8) {
    let (port, line) = if irq < 8 {
        (PIC1_DATA, irq)
    } else {
        (PIC2_DATA, irq - 8)
    };
    // SAFETY: caller is ring 0; reading the IMR from the data port is the
    // documented way to read OCW1.
    unsafe {
        let imr = inb(port);
        outb(port, mask_bit(imr, line));
    }
}

/// Unmask (enable) one IRQ line.
///
/// # Safety
/// Ring 0; the corresponding IDT entry must be installed.
pub unsafe fn unmask(irq: u8) {
    let (port, line) = if irq < 8 {
        (PIC1_DATA, irq)
    } else {
        (PIC2_DATA, irq - 8)
    };
    // SAFETY: caller is ring 0.
    unsafe {
        let imr = inb(port);
        outb(port, unmask_bit(imr, line));
    }
    if irq >= 8 {
        // The slave reaches the CPU through master IRQ2.
        // SAFETY: caller is ring 0.
        unsafe { unmask(2) };
    }
}

/// Send end-of-interrupt for `irq`, acknowledging the slave first.
///
/// # Safety
/// Ring 0 and only from the handler of that IRQ.
pub unsafe fn eoi(irq: u8) {
    // SAFETY: caller is ring 0, inside the IRQ handler.
    unsafe {
        if irq >= 8 {
            outb(PIC2_COMMAND, EOI);
        }
        outb(PIC1_COMMAND, EOI);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    #[test]
    fn remap_sequence() {
        let mut writes: Vec<(u16, u8)> = Vec::new();
        remap_with(|port, value| writes.push((port, value)));
        assert_eq!(
            writes,
            [
                (0x20, 0x11),
                (0xA0, 0x11),
                (0x21, 32),
                (0xA1, 40),
                (0x21, 0x04),
                (0xA1, 0x02),
                (0x21, 0x01),
                (0xA1, 0x01),
                (0x21, 0xFF),
                (0xA1, 0xFF),
            ]
        );
    }

    #[test]
    fn vector_mapping() {
        assert_eq!(vector(0), 32);
        assert_eq!(vector(15), 47);
        assert_eq!(irq_of(32), Some(0));
        assert_eq!(irq_of(47), Some(15));
        assert_eq!(irq_of(31), None);
        assert_eq!(irq_of(48), None);
    }

    #[test]
    fn mask_math() {
        assert_eq!(mask_bit(0, 0), 1);
        assert_eq!(mask_bit(0, 8), 1);
        assert_eq!(unmask_bit(0xFF, 0), 0xFE);
        assert_eq!(unmask_bit(0xFF, 15), 0x7F);
        assert_eq!(unmask_bit(mask_bit(0x00, 3), 3), 0);
    }
}
