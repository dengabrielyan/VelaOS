//! The host's single GDT and TSS for the selftest.
//!
//! Layout (index, selector):
//!
//! | index | selector | descriptor                                  |
//! |-------|----------|---------------------------------------------|
//! | 0     | 0x00     | null                                        |
//! | 1     | 0x08     | kernel code, DPL 0, 64-bit                  |
//! | 2     | 0x10     | kernel data, DPL 0                          |
//! | 3     | 0x18     | user data,   DPL 3                          |
//! | 4     | 0x20     | user code,   DPL 3, 64-bit                  |
//! | 5-6   | 0x28     | 64-bit TSS (16-byte system descriptor)      |
//!
//! `rustos-pe-kernel` does not see any of this: it receives the user
//! selectors through the host trait and relies on `TSS.rsp0` being set.
//!
//! Adapted from the sibling `pe-user` selftest kernel.

use core::arch::asm;
use core::mem::size_of;

/// Kernel code selector (DPL 0).
pub const KERNEL_CODE_SELECTOR: u16 = 0x08;
/// Kernel data selector (DPL 0).
pub const KERNEL_DATA_SELECTOR: u16 = 0x10;
/// User data selector (DPL 3).
pub const USER_DATA_SELECTOR: u16 = 0x18;
/// User code selector (DPL 3).
pub const USER_CODE_SELECTOR: u16 = 0x20;
/// TSS selector.
pub const TSS_SELECTOR: u16 = 0x28;

const ACCESS_KERNEL_CODE: u8 = 0x9A;
const ACCESS_KERNEL_DATA: u8 = 0x92;
const ACCESS_USER_DATA: u8 = 0xF2;
const ACCESS_USER_CODE: u8 = 0xFA;
const ACCESS_TSS: u8 = 0x89;

const FLAGS_LONG_MODE: u8 = 0xA;
const FLAGS_DATA: u8 = 0xC;
const FLAGS_TSS: u8 = 0x0;

/// x86-64 Task State Segment (104 bytes).
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct TaskStateSegment {
    reserved0: u32,
    /// Kernel stack pointer loaded by the CPU on ring 3 -> ring 0 entry.
    pub rsp0: u64,
    rsp1: u64,
    rsp2: u64,
    reserved1: u64,
    /// Interrupt Stack Table entries.
    pub ist: [u64; 7],
    reserved2: u64,
    reserved3: u16,
    /// Offset of the I/O permission bitmap.
    pub iomap_base: u16,
}

impl TaskStateSegment {
    /// A zeroed TSS with no I/O bitmap.
    pub const fn new() -> Self {
        Self {
            reserved0: 0,
            rsp0: 0,
            rsp1: 0,
            rsp2: 0,
            reserved1: 0,
            ist: [0; 7],
            reserved2: 0,
            reserved3: 0,
            iomap_base: size_of::<Self>() as u16,
        }
    }
}

/// Operand of `lgdt`/`lidt`: 2-byte limit + 8-byte base.
#[repr(C, packed)]
pub struct DescriptorTablePointer {
    pub limit: u16,
    pub base: u64,
}

/// Encode one 8-byte code/data descriptor.
pub const fn descriptor(base: u64, limit: u32, access: u8, flags: u8) -> u64 {
    let limit = limit as u64;
    (limit & 0xFFFF)
        | ((base & 0xFFFF) << 16)
        | ((access as u64) << 40)
        | (((limit >> 16) & 0xF) << 48)
        | (((flags as u64) & 0xF) << 52)
        | (((base >> 16) & 0xFF) << 32)
        | (((base >> 24) & 0xFF) << 56)
}

/// Low half of a 16-byte 64-bit TSS system descriptor.
pub const fn tss_descriptor_low(base: u64, limit: u32) -> u64 {
    descriptor(base, limit, ACCESS_TSS, FLAGS_TSS)
}

/// High half of a 16-byte 64-bit TSS system descriptor.
pub const fn tss_descriptor_high(base: u64) -> u64 {
    base >> 32
}

#[repr(C, align(8))]
struct GdtStorage([u64; 7]);

static mut GDT: GdtStorage = GdtStorage([0; 7]);
static mut TSS: TaskStateSegment = TaskStateSegment::new();

/// Build, load and activate the GDT and TSS.
///
/// `kernel_stack_top` becomes `TSS.rsp0`: the stack the CPU switches to when
/// ring 3 enters ring 0 through an interrupt gate.
///
/// # Safety
///
/// Must be called once, in ring 0, with interrupts disabled.
pub unsafe fn init(kernel_stack_top: u64) {
    let tss = &raw mut TSS;
    let gdt = &raw mut GDT;
    let tss_base = tss as u64;
    let tss_limit = (size_of::<TaskStateSegment>() - 1) as u32;
    // SAFETY: the statics are exclusively owned here and this is the single
    // initialization call.
    unsafe {
        (*tss).rsp0 = kernel_stack_top;
        (*tss).iomap_base = size_of::<TaskStateSegment>() as u16;
        (*gdt).0 = [
            0,
            descriptor(0, 0xFFFFF, ACCESS_KERNEL_CODE, FLAGS_LONG_MODE),
            descriptor(0, 0xFFFFF, ACCESS_KERNEL_DATA, FLAGS_DATA),
            descriptor(0, 0xFFFFF, ACCESS_USER_DATA, FLAGS_DATA),
            descriptor(0, 0xFFFFF, ACCESS_USER_CODE, FLAGS_LONG_MODE),
            tss_descriptor_low(tss_base, tss_limit),
            tss_descriptor_high(tss_base),
        ];
    }

    let gdtr = DescriptorTablePointer {
        limit: (7 * 8) - 1,
        base: gdt as u64,
    };
    // SAFETY: `gdtr` points at our static GDT; we run in ring 0.
    unsafe {
        asm!("lgdt [{}]", in(reg) &gdtr, options(readonly, nostack, preserves_flags));
        asm!(
            "mov ds, {data:x}",
            "mov es, {data:x}",
            "mov ss, {data:x}",
            "mov fs, {data:x}",
            "mov gs, {data:x}",
            "push {code}",
            "lea {tmp}, [rip + 2f]",
            "push {tmp}",
            "retfq",
            "2:",
            data = in(reg) KERNEL_DATA_SELECTOR,
            code = in(reg) KERNEL_CODE_SELECTOR as u64,
            tmp = lateout(reg) _,
            options(preserves_flags),
        );
        asm!("ltr {0:x}", in(reg) TSS_SELECTOR, options(nostack, preserves_flags));
    }
}

/// Update `TSS.rsp0`.
///
/// # Safety
///
/// `stack_top` must be a mapped writable stack; ring 0 only.
pub unsafe fn set_rsp0(stack_top: u64) {
    let tss = &raw mut TSS;
    // SAFETY: the TSS is static and only accessed in ring 0.
    unsafe { (*tss).rsp0 = stack_top };
}

/// Read `TSS.rsp0`.
///
/// # Safety
///
/// Ring 0 only; the TSS must be initialized.
pub unsafe fn rsp0() -> u64 {
    let tss = &raw const TSS;
    // SAFETY: the TSS is static and readable in ring 0.
    unsafe { (*tss).rsp0 }
}

/// Set one IST entry (`index` 0 is IST1).
///
/// # Safety
///
/// `stack_top` must be a valid mapped stack top; ring 0 only.
pub unsafe fn set_ist(index: usize, stack_top: u64) {
    if index >= 7 {
        return;
    }
    let tss = &raw mut TSS;
    // SAFETY: index is checked and the TSS is static.
    unsafe { (*tss).ist[index] = stack_top };
}

/// Read one IST entry (`index` 0 is IST1).
///
/// # Safety
///
/// Ring 0 only; the TSS must be initialized.
pub unsafe fn ist(index: usize) -> u64 {
    if index >= 7 {
        return 0;
    }
    let tss = &raw const TSS;
    // SAFETY: index is checked and the TSS is static.
    unsafe { (*tss).ist[index] }
}
