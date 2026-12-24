//! Interrupt Descriptor Table, exception/IRQ stubs and dispatch.
//!
//! Every vector enters through a small naked stub that normalizes the
//! hardware frame to:
//!
//! ```text
//! r15 r14 r13 r12 r11 r10 r9 r8 rbp rdi rsi rdx rcx rbx rax
//! vector error rip cs rflags [rsp ss]
//! ```
//!
//! `vector`/`error` are pushed by the stub, the rest by the CPU. In 64-bit
//! mode the CPU pushes `rsp`/`ss` on every interrupt, even without a stack
//! switch. [`isr_common`] saves general registers, x87 and XMM state, calls [`dispatch`] and
//! restores the frame the dispatcher returns. The dispatcher returns a
//! *different* frame when the scheduler switches threads - that is how
//! preemption resumes into another thread's context with `iretq`.

use core::arch::{asm, naked_asm};
use core::mem::size_of;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::asm::halt_forever;
use crate::console;
use crate::gdt;
use crate::pic;
use crate::pit;
use crate::sched;
use crate::sync::SyncUnsafeCell;

/// IDT vector of IRQ0 (the PIT) after the PIC remap.
pub const TIMER_VECTOR: u8 = 32;
/// IDT vector used by `sched::yield_now`/`sched::exit` (`int 0x30`).
pub const YIELD_VECTOR: u8 = 0x30;

/// Number of IDT entries (x86_64 defines all 256).
pub const IDT_ENTRIES: usize = 256;

/// One 16-byte x86_64 IDT gate descriptor.
#[repr(C)]
#[derive(Clone, Copy)]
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

    /// The handler address encoded in this gate.
    pub const fn handler(&self) -> u64 {
        self.offset_low as u64 | (self.offset_mid as u64) << 16 | (self.offset_high as u64) << 32
    }
}

/// Encode one IDT gate.
///
/// `type_attr` 0x8E is a present, DPL 0, 64-bit interrupt gate (clears IF).
pub const fn make_entry(handler: u64, selector: u16, ist: u8, type_attr: u8) -> IdtEntry {
    IdtEntry {
        offset_low: handler as u16,
        selector,
        ist: ist & 0x7,
        type_attr,
        offset_mid: (handler >> 16) as u16,
        offset_high: (handler >> 32) as u32,
        reserved: 0,
    }
}

/// Register state saved by the interrupt entry path.
///
/// Field order matches the memory layout on the stack (lowest address
/// first). In 64-bit mode `rsp`/`ss` are part of every interrupt frame: the
/// CPU pushes them even when no privilege change happens.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct InterruptFrame {
    /// r15..rax in the order pushed by [`isr_common`].
    pub regs: [u64; 15],
    pub vector: u64,
    pub error_code: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

impl InterruptFrame {
    /// Number of 8-byte words in a complete 64-bit interrupt frame.
    ///
    /// In 64-bit mode the CPU always pushes SS:RSP, even for interrupts
    /// that stay in ring 0, and `iretq` always pops them again.
    pub const QWORDS: usize = 22;

    /// Register accessor: `index` 0 is r15, 14 is rax.
    pub fn reg(&self, index: usize) -> u64 {
        self.regs[index]
    }
}

/// Per-interrupt x87, MXCSR and XMM0..15 image directly below the
/// 16-byte-aligned general register frame. New threads need an image too.
pub(crate) const FX_BYTES: usize = 512;
const _: () = assert!(size_of::<InterruptFrame>() % 16 == 0);

static IDT: SyncUnsafeCell<[IdtEntry; IDT_ENTRIES]> =
    SyncUnsafeCell::new([IdtEntry::missing(); IDT_ENTRIES]);

/// Load the IDT with all 256 gates (interrupt gates, `#DF` on IST1).
///
/// # Safety
/// Ring 0, interrupts disabled, called once. `gdt::init` must have run.
pub unsafe fn init() {
    // SAFETY: caller guarantees exclusive access during init.
    unsafe {
        // x86-64 has FXSAVE and SSE2. Use eager context switching: clear
        // CR0.EM/TS, enable CR4.OSFXSR and unmasked SIMD exception delivery.
        // This also makes an IRQ safe when the firmware left SSE disabled.
        asm!(
            "mov rax, cr0",
            "and rax, -13",
            "mov cr0, rax",
            "mov rax, cr4",
            "or rax, 0x600",
            "mov cr4, rax",
            out("rax") _,
            options(nostack)
        );
        let idt = &mut *IDT.get();
        for (vector, entry) in idt.iter_mut().enumerate() {
            let handler = ISR_TABLE[vector] as usize as u64;
            // #DF uses IST1 so a corrupt kernel stack still has a stack.
            let ist = if vector == 8 { 1 } else { 0 };
            *entry = make_entry(handler, gdt::KERNEL_CODE, ist, 0x8E);
        }
        let pointer = gdt::DescriptorTablePointer {
            limit: (size_of::<[IdtEntry; IDT_ENTRIES]>() - 1) as u16,
            base: idt.as_ptr() as u64,
        };
        asm!("lidt [{0}]", in(reg) &pointer, options(readonly, nostack));
    }
}

/// A synchronous CPL3 host can terminate its current process on a user
/// exception or a time limit. Kernel exceptions keep their normal handlers.
pub type UserInterrupt = fn(u8);
static USER_INTERRUPT: AtomicUsize = AtomicUsize::new(0);

/// Exchange callbacks while interrupts are disabled on the sole CPU.
pub fn replace_user_interrupt(hook: Option<UserInterrupt>) -> Option<UserInterrupt> {
    let old = USER_INTERRUPT.swap(hook.map_or(0, |f| f as usize), Ordering::AcqRel);
    if old == 0 {
        None
    } else {
        // SAFETY: only UserInterrupt functions are stored here.
        Some(unsafe { core::mem::transmute::<usize, UserInterrupt>(old) })
    }
}

fn notify_user(frame: &InterruptFrame) {
    if frame.cs & 3 != 3 {
        return;
    }
    let callback = USER_INTERRUPT.load(Ordering::Acquire);
    if callback != 0 {
        // SAFETY: same invariant as replace_user_interrupt.
        let hook = unsafe { core::mem::transmute::<usize, UserInterrupt>(callback) };
        hook(frame.vector as u8);
    }
}

/// A handler that reports a fatal CPU condition and ends the machine.
///
/// Installed by the user (e.g. the selftest uses an ACPI shutdown); without
/// one the CPU halts with interrupts disabled.
static FATAL_HOOK: AtomicUsize = AtomicUsize::new(0);

/// Install the callback invoked after a fatal exception was printed.
pub fn set_fatal_hook(hook: Option<fn() -> !>) {
    let address = match hook {
        Some(function) => function as usize,
        None => 0,
    };
    FATAL_HOOK.store(address, Ordering::Relaxed);
}

fn fatal() -> ! {
    let address = FATAL_HOOK.load(Ordering::Relaxed);
    if address != 0 {
        // SAFETY: `FATAL_HOOK` only ever holds a `fn() -> !` stored by
        // `set_fatal_hook`.
        let hook: fn() -> ! = unsafe { core::mem::transmute::<usize, fn() -> !>(address) };
        hook();
    }
    halt_forever()
}

const EXCEPTION_NAMES: [&str; 32] = [
    "#DE divide error",
    "#DB debug",
    "NMI",
    "#BP breakpoint",
    "#OF overflow",
    "#BR bound range",
    "#UD invalid opcode",
    "#NM device not available",
    "#DF double fault",
    "coprocessor segment overrun",
    "#TS invalid TSS",
    "#NP segment not present",
    "#SS stack segment fault",
    "#GP general protection",
    "#PF page fault",
    "reserved",
    "#MF x87 floating point",
    "#AC alignment check",
    "#MC machine check",
    "#XM SIMD floating point",
    "#VE virtualization",
    "#CP control protection",
    "reserved",
    "reserved",
    "reserved",
    "reserved",
    "reserved",
    "reserved",
    "#VC VMM communication",
    "#SX security exception",
    "reserved",
    "reserved",
];

/// Print everything known about `frame`, then stop the machine.
fn report_exception(frame: &InterruptFrame) -> ! {
    let vector = frame.vector as u8;
    console::print("\r\n*** CPU EXCEPTION: ");
    if frame.vector < 32 {
        console::print(EXCEPTION_NAMES[vector as usize]);
    } else {
        console::print("unexpected interrupt");
    }
    console::print("\r\n    vector=");
    console::print_dec(frame.vector);
    console::print(" error=");
    console::print_hex(frame.error_code);
    console::print(" RIP=");
    console::print_hex(frame.rip);
    console::print("\r\n    CS=");
    console::print_hex(frame.cs);
    console::print(" RFLAGS=");
    console::print_hex(frame.rflags);
    console::print(" RSP=");
    console::print_hex(frame.rsp);
    console::print(" SS=");
    console::print_hex(frame.ss);
    if vector == 14 {
        console::print("\r\n    CR2=");
        // SAFETY: ring 0.
        console::print_hex(unsafe { crate::asm::cr2() });
        console::print(" (page-fault address)");
    }
    if vector == 8 {
        console::print("\r\n    double fault - running on IST1");
    }
    console::print("\r\n");
    fatal()
}

/// Print a vector we have no dedicated stub for, then stop the machine.
fn report_unexpected(frame: &InterruptFrame) -> ! {
    console::print("\r\n*** UNEXPECTED INTERRUPT (default stub)");
    console::print("\r\n    vector=");
    console::print_hex(frame.vector);
    console::print(" error=");
    console::print_hex(frame.error_code);
    console::print(" RIP=");
    console::print_hex(frame.rip);
    console::print(" CS=");
    console::print_hex(frame.cs);
    console::print("\r\n");
    fatal()
}

/// Rust half of the interrupt entry path.
///
/// Returns the frame to resume: the same one for a normal return, or the
/// frame of the thread the scheduler selected.
///
/// `sysv64`, not `C`: the UEFI target's C ABI is Microsoft x64, but
/// [`isr_common`] passes the frame pointer in RDI (System V).
extern "sysv64" fn dispatch(frame_address: u64) -> u64 {
    // SAFETY: `isr_common` laid out a complete `InterruptFrame` at
    // `frame_address` and the pointer stays valid for this call.
    let frame = unsafe { &mut *(frame_address as *mut InterruptFrame) };
    match frame.vector as u8 {
        TIMER_VECTOR => {
            pit::on_timer_interrupt();
            // SAFETY: we are inside the IRQ0 handler.
            unsafe { pic::eoi(0) };
            notify_user(frame);
            sched::on_timer_tick(frame_address)
        }
        vector @ 33..=47 => {
            let irq = vector - pic::IRQ_BASE;
            // SAFETY: we are inside the handler of this IRQ.
            unsafe { pic::eoi(irq) };
            frame_address
        }
        YIELD_VECTOR => sched::schedule(frame_address),
        0..=31 => {
            // NMI, double fault and machine check belong to the machine.
            if !matches!(frame.vector, 2 | 8 | 18) {
                notify_user(frame);
            }
            report_exception(frame)
        }
        _ => report_unexpected(frame),
    }
}

/// One IDT stub: normalize the hardware frame, then jump to [`isr_common`].
macro_rules! isr_stub {
    ($name:ident, $vector:literal, err) => {
        #[unsafe(naked)]
        unsafe extern "C" fn $name() {
            // The CPU already pushed an error code for this vector.
            naked_asm!("push {0}", "jmp {common}", const $vector, common = sym isr_common);
        }
    };
    ($name:ident, $vector:literal, noerr) => {
        #[unsafe(naked)]
        unsafe extern "C" fn $name() {
            naked_asm!("push 0", "push {0}", "jmp {common}", const $vector, common = sym isr_common);
        }
    };
}

/// Hand-written generator for the stub list and the vector -> stub table.
macro_rules! isr_table {
    ($($name:ident = $vector:literal : $kind:ident ;)*) => {
        $( isr_stub!($name, $vector, $kind); )*

        /// Stub address for every vector. Vectors not listed explicitly
        /// use `default_stub` (which reports an unknown vector).
        static ISR_TABLE: [unsafe extern "C" fn(); IDT_ENTRIES] = {
            let mut table: [unsafe extern "C" fn(); IDT_ENTRIES] = [default_stub; IDT_ENTRIES];
            $( table[$vector] = $name; )*
            table
        };
    };
}

isr_table! {
    isr_0 = 0: noerr;
    isr_1 = 1: noerr;
    isr_2 = 2: noerr;
    isr_3 = 3: noerr;
    isr_4 = 4: noerr;
    isr_5 = 5: noerr;
    isr_6 = 6: noerr;
    isr_7 = 7: noerr;
    isr_8 = 8: err;
    isr_9 = 9: noerr;
    isr_10 = 10: err;
    isr_11 = 11: err;
    isr_12 = 12: err;
    isr_13 = 13: err;
    isr_14 = 14: err;
    isr_15 = 15: noerr;
    isr_16 = 16: noerr;
    isr_17 = 17: err;
    isr_18 = 18: noerr;
    isr_19 = 19: noerr;
    isr_20 = 20: noerr;
    isr_21 = 21: err;
    isr_22 = 22: noerr;
    isr_23 = 23: noerr;
    isr_24 = 24: noerr;
    isr_25 = 25: noerr;
    isr_26 = 26: noerr;
    isr_27 = 27: noerr;
    isr_28 = 28: noerr;
    isr_29 = 29: err;
    isr_30 = 30: err;
    isr_31 = 31: noerr;
    irq_0 = 32: noerr;
    irq_1 = 33: noerr;
    irq_2 = 34: noerr;
    irq_3 = 35: noerr;
    irq_4 = 36: noerr;
    irq_5 = 37: noerr;
    irq_6 = 38: noerr;
    irq_7 = 39: noerr;
    irq_8 = 40: noerr;
    irq_9 = 41: noerr;
    irq_10 = 42: noerr;
    irq_11 = 43: noerr;
    irq_12 = 44: noerr;
    irq_13 = 45: noerr;
    irq_14 = 46: noerr;
    irq_15 = 47: noerr;
    yield_ipi = 48: noerr;
}

/// Stub for every remaining vector: report the sentinel as unknown.
#[unsafe(naked)]
unsafe extern "C" fn default_stub() {
    naked_asm!("push 0", "push 0xFFFF", "jmp {common}", common = sym isr_common);
}

/// Common entry: save registers, dispatch, restore the returned frame.
#[unsafe(naked)]
unsafe extern "C" fn isr_common() {
    naked_asm!(
        // Save all general purpose registers. The resulting memory layout
        // is the `regs` array of `InterruptFrame` (r15 at the lowest
        // address).
        "push rax",
        "push rbx",
        "push rcx",
        "push rdx",
        "push rsi",
        "push rdi",
        "push rbp",
        "push r8",
        "push r9",
        "push r10",
        "push r11",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        // The CPU aligns the interrupted stack to 16 bytes before
        // pushing its frame. The normalized frame is 22 qwords total.
        // Save even caller-saved SIMD registers before entering Rust:
        // interrupted code has no opportunity to spill them. Clear DF
        // for the SysV call, iretq restores it from the saved RFLAGS.
        "cld",
        "mov rdi, rsp",
        "sub rsp, {fx_bytes}",
        "fxsave64 [rsp]",
        "call {dispatch}",
        // RAX may point to another thread. Switch stacks first so an NMI
        // cannot overwrite the selected thread's saved register image.
        "lea rsp, [rax - {fx_bytes}]",
        "fxrstor64 [rsp]",
        "add rsp, {fx_bytes}",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop r11",
        "pop r10",
        "pop r9",
        "pop r8",
        "pop rbp",
        "pop rdi",
        "pop rsi",
        "pop rdx",
        "pop rcx",
        "pop rbx",
        "pop rax",
        // Drop the vector and error code pushed by the stub.
        "add rsp, 16",
        "iretq",
        fx_bytes = const FX_BYTES,
        dispatch = sym dispatch,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idt_entry_layout() {
        assert_eq!(size_of::<IdtEntry>(), 16);
        let entry = make_entry(0x1122_3344_5566_7788, gdt::KERNEL_CODE, 1, 0x8E);
        assert_eq!(entry.handler(), 0x1122_3344_5566_7788);
        assert_eq!(entry.offset_low, 0x7788);
        assert_eq!(entry.offset_mid, 0x5566);
        assert_eq!(entry.offset_high, 0x1122_3344);
        assert_eq!(entry.selector, 0x08);
        assert_eq!(entry.ist, 1);
        assert_eq!(entry.type_attr, 0x8E);
        // IST is only three bits wide.
        assert_eq!(make_entry(0, 0, 0xFF, 0x8E).ist, 7);
    }

    #[test]
    fn frame_layout() {
        assert_eq!(size_of::<InterruptFrame>(), InterruptFrame::QWORDS * 8);
        assert_eq!(InterruptFrame::QWORDS, 22);
        // The fields iretq consumes end right after rflags.
        assert_eq!(core::mem::offset_of!(InterruptFrame, rip), 17 * 8);
        assert_eq!(core::mem::offset_of!(InterruptFrame, cs), 18 * 8);
        assert_eq!(core::mem::offset_of!(InterruptFrame, rflags), 19 * 8);
        assert_eq!(core::mem::offset_of!(InterruptFrame, rsp), 20 * 8);
    }
}
