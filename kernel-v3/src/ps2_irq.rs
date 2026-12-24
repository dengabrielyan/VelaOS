// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! IRQ12 (PS/2 mouse) entry stub and packet queue.
//!
//! The single `rustos-cpu` IDT already has a generic IRQ12 gate, but its
//! dispatcher only acknowledges the PIC: it discards the aux byte. kernel-v3
//! replaces exactly that one gate (vector 44) with [`mouse_irq_stub`], which
//! reads the byte from the i8042, acknowledges the slave and master 8259 and
//! assembles whole packets before enqueueing them.

use rustos_gui::input::{MouseMode, MousePacket};
use rustos_kernel_v3::mouse_queue::MouseQueue;
use core::arch::naked_asm;

use rustos_console::port::inb;
use rustos_cpu::pic;
use rustos_cpu::smp::sync::IrqSpinLock;

const DATA: u16 = 0x60;
const STATUS: u16 = 0x64;
const ST_OUTPUT_FULL: u8 = 1 << 0;
const ST_AUX_DATA: u8 = 1 << 5;

/// IRQ12 vector after the 8259 remap (32 + 12).
pub const MOUSE_VECTOR: u8 = 44;
/// IRQ number of the aux port.
pub const MOUSE_IRQ: u8 = 12;

static QUEUE: IrqSpinLock<MouseQueue<256>> = IrqSpinLock::new(MouseQueue::new());

/// Take the next event in arrival order. Checking the software queue and
/// reading status/data must be one critical section, otherwise IRQ12 can
/// enqueue a byte between them and the poller can read its successor first.
pub fn poll(mouse_enabled: bool) -> Option<Result<MousePacket, u8>> {
    // IrqSpinLock disables local interrupts (excluding IRQ12 on this CPU) and
    // also serialises with another CPU if a future SMP input worker calls
    // this poller concurrently.
    let mut queue = QUEUE.lock();
    if let Some(packet) = queue.pop() {
        return Some(Ok(packet));
    }
    for _ in 0..16 {
        // SAFETY: ring 0, fixed i8042 ports, no competing reader.
        let status = unsafe { inb(STATUS) };
        if status == 0xff || status & ST_OUTPUT_FULL == 0 {
            break;
        }
        let byte = unsafe { inb(DATA) };
        if status & ST_AUX_DATA == 0 {
            return Some(Err(byte));
        }
        if mouse_enabled {
            queue.feed(byte);
            if let Some(packet) = queue.pop() {
                return Some(Ok(packet));
            }
        }
    }
    None
}

/// Sleep only if neither IRQ12 nor the controller accumulated input during
/// presentation. STI's interrupt shadow makes the check and sleep atomic.
pub fn idle() {
    // SAFETY: foreground loop on the sole CPU with interrupts enabled.
    unsafe {
        rustos_cpu::asm::cli();
        let status = inb(STATUS);
        let queue_empty = QUEUE
            .try_lock()
            .map(|queue| queue.is_empty())
            .unwrap_or(false);
        if queue_empty && (status == 0xff || status & ST_OUTPUT_FULL == 0) {
            core::arch::asm!("sti", "hlt", options(nostack));
        } else {
            rustos_cpu::asm::sti();
        }
    }
}

/// Install the IRQ12 stub in the existing IDT (no new table, no LIDT).
///
/// The caller still has to unmask IRQ12 in the 8259 and enable interrupts.
pub fn install(mode: MouseMode) -> u64 {
    // SAFETY: one-time init before IRQ12 is unmasked.
    QUEUE.lock().set_mode(mode);
    // SAFETY: vector 44 belongs to IRQ12, the stub preserves every register
    // and iretqs, and it acknowledges the PIC itself.
    unsafe {
        crate::idt::install_gate(
            MOUSE_VECTOR,
            mouse_irq_stub as *const () as usize as u64,
            false,
        ).address()
    }
}

/// Rust half of IRQ12: read the aux byte, acknowledge, queue it.
extern "sysv64" fn mouse_irq_handler() {
    // SAFETY: ring 0; the i8042 ports are fixed and the 8259 pair was
    // remapped by rustos-cpu.
    unsafe {
        // The AP input worker may be draining the controller concurrently.
        // Acquire the same lock before reading status so STATUS and DATA
        // describe the same output-buffer byte on both CPUs.
        let mut queue = QUEUE.lock();
        let status = inb(STATUS);
        if status & ST_OUTPUT_FULL != 0 && status & ST_AUX_DATA != 0 {
            queue.feed(inb(DATA));
        }
        drop(queue);
        // IRQ12 is on the slave: slave EOI first, then master.
        pic::eoi(MOUSE_IRQ);
    }
}

/// IRQ12 entry: save the volatile registers, call Rust, restore, iretq.
#[unsafe(naked)]
unsafe extern "C" fn mouse_irq_stub() {
    naked_asm!(
        "push rax",
        "push rcx",
        "push rdx",
        "push rsi",
        "push rdi",
        "push r8",
        "push r9",
        "push r10",
        "push r11",
        "push rbx",
        // Keep the original stack in a callee-saved register and align the
        // System V call.
        "cld",
        "mov rbx, rsp",
        "and rsp, -16",
        // The compiler may use XMM registers to copy a decoded packet.
        "sub rsp, 512",
        "fxsave64 [rsp]",
        "call {handler}",
        "fxrstor64 [rsp]",
        "mov rsp, rbx",
        "pop rbx",
        "pop r11",
        "pop r10",
        "pop r9",
        "pop r8",
        "pop rdi",
        "pop rsi",
        "pop rdx",
        "pop rcx",
        "pop rax",
        "iretq",
        handler = sym mouse_irq_handler,
    );
}

