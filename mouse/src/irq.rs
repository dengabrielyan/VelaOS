//! IRQ12 support: IDT gate patching, a register-safe assembly stub, the
//! Rust handler, a lock-free event ring and 8259 end-of-interrupt.
//!
//! The library deliberately does **not** build a GDT or IDT of its own. It
//! patches exactly one gate (vector 44, IRQ12) in the host's existing IDT and
//! leaves every other vector untouched.

use core::arch::{asm, naked_asm};
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::i8042::{MouseError, DATA, STATUS};
use crate::parser::{MouseEvent, MouseMode, MouseParser};
use crate::port::{inb, outb};
use crate::ring::{EventRing, CAPACITY};

/// PIC vector of IRQ12 after the standard remap (IRQ0 = 32).
pub const IRQ12_VECTOR: u8 = 44;
/// IRQ number of the PS/2 auxiliary port.
pub const IRQ12: u8 = 12;

const STATUS_OUTPUT_FULL: u8 = 1 << 0;
const STATUS_AUX_DATA: u8 = 1 << 5;
const PIC1_COMMAND: u16 = 0x20;
const PIC1_DATA: u16 = 0x21;
const PIC2_COMMAND: u16 = 0xA0;
const PIC2_DATA: u16 = 0xA1;
const PIC_EOI: u8 = 0x20;

/// Operations the IRQ12 path needs from the 8259 pair.
///
/// Implemented for [`LegacyPic`]; a kernel with a different PIC abstraction
/// can provide its own implementation.
pub trait PicControl: Sync {
    /// Unmask one IRQ line (IRQ12 also unmasks the slave's cascade, IRQ2).
    ///
    /// # Safety
    /// Ring 0, IDT gate for the line installed.
    unsafe fn unmask(&self, irq: u8);

    /// Acknowledge one IRQ (slave first for IRQ8..15, then master).
    ///
    /// # Safety
    /// Ring 0, called from that IRQ's handler.
    unsafe fn eoi(&self, irq: u8);
}

/// The standard 8259A pair at ports `0x20`/`0xA0`.
#[derive(Clone, Copy, Debug, Default)]
pub struct LegacyPic;

impl PicControl for LegacyPic {
    unsafe fn unmask(&self, irq: u8) {
        let (port, line) = if irq < 8 {
            (PIC1_DATA, irq)
        } else {
            (PIC2_DATA, irq - 8)
        };
        // SAFETY: ring 0 is part of the trait contract.
        unsafe {
            let imr = inb(port);
            outb(port, imr & !(1 << (line & 7)));
            if irq >= 8 {
                // The slave reaches the CPU through master IRQ2.
                let master = inb(PIC1_DATA);
                outb(PIC1_DATA, master & !(1 << 2));
            }
        }
    }

    unsafe fn eoi(&self, irq: u8) {
        // SAFETY: ring 0 is part of the trait contract.
        unsafe {
            if irq >= 8 {
                outb(PIC2_COMMAND, PIC_EOI);
            }
            outb(PIC1_COMMAND, PIC_EOI);
        }
    }
}

/// Ready-made controller for the legacy 8259 pair.
pub static LEGACY_PIC: LegacyPic = LegacyPic;

/// One 16-byte x86_64 IDT gate.
///
/// The layout is the architectural one, so a pointer obtained from `SIDT`
/// can be cast to `*mut IdtEntry` regardless of which crate defined the
/// original IDT type.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdtEntry {
    offset_low: u16,
    selector: u16,
    ist: u8,
    type_attr: u8,
    offset_mid: u16,
    offset_high: u32,
    reserved: u32,
}

impl IdtEntry {
    /// A not-present gate (all zeroes).
    pub const fn missing() -> Self {
        Self {
            offset_low: 0,
            selector: 0,
            ist: 0,
            type_attr: 0,
            offset_mid: 0,
            offset_high: 0,
            reserved: 0,
        }
    }

    /// Encode a gate. `type_attr` `0x8E` is a present, DPL 0, 64-bit
    /// interrupt gate (which clears IF on entry).
    pub const fn new(handler: u64, selector: u16, ist: u8, type_attr: u8) -> Self {
        Self {
            offset_low: handler as u16,
            selector,
            ist: ist & 0x7,
            type_attr,
            offset_mid: (handler >> 16) as u16,
            offset_high: (handler >> 32) as u32,
            reserved: 0,
        }
    }

    /// The handler address encoded in this gate.
    pub const fn handler(&self) -> u64 {
        self.offset_low as u64 | (self.offset_mid as u64) << 16 | (self.offset_high as u64) << 32
    }

    /// The code selector encoded in this gate.
    pub const fn selector(&self) -> u16 {
        self.selector
    }

    /// The raw type/attribute byte.
    pub const fn type_attr(&self) -> u8 {
        self.type_attr
    }
}

const _: () = assert!(core::mem::size_of::<IdtEntry>() == 16);

struct ParserCell(UnsafeCell<MouseParser>);

// SAFETY: the parser is written before IRQ12 is unmasked and afterwards is
// touched only from the IRQ12 handler (single core, interrupt gate means the
// handler cannot nest).
unsafe impl Sync for ParserCell {}

static PARSER: ParserCell = ParserCell(UnsafeCell::new(MouseParser::new(MouseMode::ThreeByte)));

static EVENTS: EventRing = EventRing::new();

struct PicCell(UnsafeCell<Option<&'static dyn PicControl>>);

// SAFETY: written once during installation before IRQ12 is unmasked, read
// afterwards from the handler/main loop. The atomic `PIC_INSTALLED` release
// store makes the write visible to readers.
unsafe impl Sync for PicCell {}

static PIC_OBJECT: PicCell = PicCell(UnsafeCell::new(None));
static PIC_INSTALLED: AtomicBool = AtomicBool::new(false);

static IRQ_COUNT: AtomicU64 = AtomicU64::new(0);
static BYTE_COUNT: AtomicU64 = AtomicU64::new(0);
static EVENT_COUNT: AtomicU64 = AtomicU64::new(0);
static DROPPED_EVENTS: AtomicU64 = AtomicU64::new(0);
static UNEXPECTED_BYTES: AtomicU64 = AtomicU64::new(0);
static SPURIOUS_IRQS: AtomicU64 = AtomicU64::new(0);

/// Counters for one driver session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MouseStats {
    pub irqs: u64,
    pub bytes: u64,
    pub events: u64,
    pub dropped_events: u64,
    pub unexpected_bytes: u64,
    pub spurious_irqs: u64,
}

/// Snapshot the IRQ/parser counters.
pub fn stats() -> MouseStats {
    MouseStats {
        irqs: IRQ_COUNT.load(Ordering::Relaxed),
        bytes: BYTE_COUNT.load(Ordering::Relaxed),
        events: EVENT_COUNT.load(Ordering::Relaxed),
        dropped_events: DROPPED_EVENTS.load(Ordering::Relaxed),
        unexpected_bytes: UNEXPECTED_BYTES.load(Ordering::Relaxed),
        spurious_irqs: SPURIOUS_IRQS.load(Ordering::Relaxed),
    }
}

/// Number of IRQ12 entries observed (including spurious ones).
pub fn irq_count() -> u64 {
    IRQ_COUNT.load(Ordering::Relaxed)
}

/// Pop one decoded event from the IRQ ring.
pub fn pop_event() -> Option<MouseEvent> {
    EVENTS.pop()
}

/// Set the packet format used by the IRQ handler's parser.
///
/// # Safety
/// Must run before IRQ12 is unmasked, or with IRQ12 masked/interrupts off.
pub unsafe fn set_packet_mode(mode: MouseMode) {
    // SAFETY: caller guarantees no concurrent IRQ12 access.
    unsafe {
        (*PARSER.0.get()).set_mode(mode);
    }
}

fn installed_pic() -> Option<&'static dyn PicControl> {
    if PIC_INSTALLED.load(Ordering::Acquire) {
        // SAFETY: the object was stored before the release store observed
        // above and is never written again.
        unsafe { *PIC_OBJECT.0.get() }
    } else {
        None
    }
}

/// Patch IDT vector 44 with the IRQ12 stub.
///
/// The gate uses the current code selector and an interrupt-gate type, so
/// IF is cleared on entry and `iretq` restores the interrupted flags.
///
/// # Safety
/// * `idt_base` must point at a live, writable IDT with at least 45 entries,
///   and interrupts must be disabled while patching.
/// * `pic` must remain valid for the lifetime of the program and control the
///   8259 pair that delivers IRQ12.
pub unsafe fn install_irq12_handler(
    idt_base: *mut IdtEntry,
    pic: &'static dyn PicControl,
) -> Result<(), MouseError> {
    if idt_base.is_null() {
        return Err(MouseError::InvalidIdt);
    }
    let handler = irq12_stub as *const () as usize as u64;
    let entry = IdtEntry::new(handler, current_cs(), 0, 0x8E);
    // SAFETY: the caller guarantees the IDT is live and has vector 44;
    // interrupts are disabled, so the 16-byte write is not observed torn.
    unsafe {
        idt_base.add(IRQ12_VECTOR as usize).write(entry);
    }
    // Publish the PIC object before any IRQ12 can be unmasked.
    // SAFETY: written once, before the release store below; the caller has
    // interrupts disabled.
    unsafe {
        *PIC_OBJECT.0.get() = Some(pic);
    }
    PIC_INSTALLED.store(true, Ordering::Release);
    Ok(())
}

/// Unmask IRQ12 (and the slave cascade IRQ2).
///
/// # Safety
/// Ring 0 and vector 44 must already contain a valid handler.
pub unsafe fn unmask_irq12() {
    match installed_pic() {
        // SAFETY: caller guarantees ring 0 and an installed gate.
        Some(pic) => unsafe { pic.unmask(IRQ12) },
        // SAFETY: caller guarantees ring 0 and an installed gate.
        None => unsafe { LEGACY_PIC.unmask(IRQ12) },
    }
}

/// Mask IRQ12.
///
/// # Safety
/// Ring 0.
pub unsafe fn mask_irq12() {
    // SAFETY: ring 0 is the caller's contract.
    unsafe {
        let imr = inb(PIC2_DATA);
        outb(PIC2_DATA, imr | (1 << (IRQ12 - 8)));
    }
}

fn current_cs() -> u16 {
    let cs: u16;
    // SAFETY: reading CS is unprivileged and has no side effects.
    unsafe {
        asm!(
            "mov {0:x}, cs",
            out(reg) cs,
            options(nomem, nostack, preserves_flags)
        )
    };
    cs
}

/// IRQ12 assembly entry: preserve all caller-clobbered registers, align the
/// stack for the ABI, call the Rust handler and `iretq`.
#[unsafe(naked)]
unsafe extern "C" fn irq12_stub() {
    naked_asm!(
        // Caller-clobbered under both SysV and Microsoft x64, plus RSI/RDI
        // (caller-clobbered under SysV) and RBP (used as the frame pointer).
        "push rax",
        "push rcx",
        "push rdx",
        "push rsi",
        "push rdi",
        "push r8",
        "push r9",
        "push r10",
        "push r11",
        "push rbp",
        "cld",
        // The interrupted stack can be at any alignment. Save the real frame
        // pointer in RBP (callee-saved by the Rust function), align for the
        // call, reserve the Microsoft x64 shadow space (the UEFI target uses
        // that C ABI), then restore the frame afterwards.
        "mov rbp, rsp",
        "and rsp, -16",
        "sub rsp, 32",
        "call {handler}",
        "mov rsp, rbp",
        "pop rbp",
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
        handler = sym irq12_handler,
    );
}

/// Rust half of IRQ12: drain the controller, parse packets, queue events and
/// acknowledge the PIC.
extern "C" fn irq12_handler() {
    IRQ_COUNT.fetch_add(1, Ordering::Relaxed);

    let mut serviced = 0usize;
    loop {
        // SAFETY: reading the fixed i8042 status port is ring-0 I/O.
        let status = unsafe { inb(STATUS) };
        if status & STATUS_OUTPUT_FULL == 0 {
            break;
        }
        // SAFETY: output buffer full, so reading the data port is valid.
        let byte = unsafe { inb(DATA) };
        if status & STATUS_AUX_DATA != 0 {
            BYTE_COUNT.fetch_add(1, Ordering::Relaxed);
            // SAFETY: IRQ12 is running; parser access is exclusive on this
            // single core (interrupt gate prevents nesting).
            let parser = unsafe { &mut *PARSER.0.get() };
            if let Some(event) = parser.feed(byte) {
                EVENT_COUNT.fetch_add(1, Ordering::Relaxed);
                if EVENTS.push(event).is_err() {
                    DROPPED_EVENTS.fetch_add(1, Ordering::Relaxed);
                }
            }
        } else {
            // A keyboard byte arrived on the shared controller. It cannot be
            // put back; count it rather than feeding it to the mouse parser.
            UNEXPECTED_BYTES.fetch_add(1, Ordering::Relaxed);
        }
        serviced += 1;
        if serviced >= CAPACITY {
            break;
        }
    }
    if serviced == 0 {
        SPURIOUS_IRQS.fetch_add(1, Ordering::Relaxed);
    }

    // SAFETY: we are inside IRQ12; the PIC object (if any) is static.
    unsafe {
        match installed_pic() {
            Some(pic) => pic.eoi(IRQ12),
            None => LEGACY_PIC.eoi(IRQ12),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idt_entry_layout_and_encoding() {
        assert_eq!(core::mem::size_of::<IdtEntry>(), 16);
        let entry = IdtEntry::new(0x1122_3344_5566_7788, 0x08, 1, 0x8E);
        assert_eq!(entry.handler(), 0x1122_3344_5566_7788);
        assert_eq!(entry.selector(), 0x08);
        assert_eq!(entry.type_attr(), 0x8E);
        // IST is only three bits wide.
        assert_eq!(IdtEntry::new(0, 0, 0xFF, 0x8E).ist, 7);
    }

    #[test]
    fn irq12_vector_matches_remapped_pic() {
        assert_eq!(IRQ12_VECTOR, 32 + IRQ12);
    }
}
