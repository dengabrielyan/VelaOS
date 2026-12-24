//! Global Descriptor Table and Task State Segment.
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
//! [`init`] loads the table with `lgdt`, reloads the segment registers,
//! installs the TSS with `ltr` and leaves `TSS.rsp0` pointing at the kernel
//! stack the CPU switches to on ring 3 -> ring 0 transitions.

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

const ACCESS_KERNEL_CODE: u8 = 0x9A; // P=1, DPL=0, S=1, code, execute/read
const ACCESS_KERNEL_DATA: u8 = 0x92; // P=1, DPL=0, S=1, data, read/write
const ACCESS_USER_DATA: u8 = 0xF2; // P=1, DPL=3, S=1, data, read/write
const ACCESS_USER_CODE: u8 = 0xFA; // P=1, DPL=3, S=1, code, execute/read
const ACCESS_TSS: u8 = 0x89; // P=1, DPL=0, S=0, 64-bit TSS (available)

const FLAGS_LONG_MODE: u8 = 0xA; // G=1, L=1, D/B=0
const FLAGS_DATA: u8 = 0xC; // G=1, L=0, D/B=1
const FLAGS_TSS: u8 = 0x0; // no granularity, 64-bit TSS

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
    /// Offset of the I/O permission bitmap; `size_of::<TSS>()` means "none".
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

impl Default for TaskStateSegment {
    fn default() -> Self {
        Self::new()
    }
}

const _: () = assert!(size_of::<TaskStateSegment>() == 104);
const _: () = assert!(core::mem::offset_of!(TaskStateSegment, rsp0) == 4);
const _: () = assert!(core::mem::offset_of!(TaskStateSegment, ist) == 36);
const _: () = assert!(core::mem::offset_of!(TaskStateSegment, iomap_base) == 102);

/// Operand of `lgdt`/`lidt`: 2-byte limit + 8-byte base.
#[repr(C, packed)]
pub(crate) struct DescriptorTablePointer {
    pub(crate) limit: u16,
    pub(crate) base: u64,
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

/// High half of a 16-byte 64-bit TSS system descriptor (base bits 63:32).
pub const fn tss_descriptor_high(base: u64) -> u64 {
    base >> 32
}

#[repr(C, align(8))]
struct GdtStorage([u64; 7]);

static mut GDT: GdtStorage = GdtStorage([0; 7]);
static mut TSS: TaskStateSegment = TaskStateSegment::new();

/// Segment selectors installed by [`init`].
#[derive(Clone, Copy, Debug)]
pub struct Selectors {
    /// Kernel code selector.
    pub kernel_code: u16,
    /// Kernel data selector.
    pub kernel_data: u16,
    /// User data selector (use `| 3` for ring 3).
    pub user_data: u16,
    /// User code selector (use `| 3` for ring 3).
    pub user_code: u16,
    /// TSS selector.
    pub tss: u16,
}

impl Selectors {
    /// The selector set described by the GDT layout.
    pub const fn standard() -> Self {
        Self {
            kernel_code: KERNEL_CODE_SELECTOR,
            kernel_data: KERNEL_DATA_SELECTOR,
            user_data: USER_DATA_SELECTOR,
            user_code: USER_CODE_SELECTOR,
            tss: TSS_SELECTOR,
        }
    }
}

/// Build, load and activate the GDT and TSS.
///
/// `kernel_stack_top` becomes `TSS.rsp0`: the stack the CPU switches to when
/// ring 3 code enters ring 0 through an interrupt gate.
///
/// # Safety
///
/// Must be called once, in ring 0, with interrupts disabled. The GDT/TSS
/// storage is static and stays valid for the rest of the program.
pub unsafe fn init(kernel_stack_top: u64) -> Selectors {
    let tss = &raw mut TSS;
    let gdt = &raw mut GDT;
    let tss_base = tss as u64;
    let tss_limit = (size_of::<TaskStateSegment>() - 1) as u32;
    // SAFETY: the statics are exclusively owned by this module and this is
    // the single initialization call.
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
        // Reload the data segment registers and far-return into the new
        // kernel code descriptor so CS is also reloaded.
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
        // Load the Task Register with the TSS descriptor.
        asm!("ltr {0:x}", in(reg) TSS_SELECTOR, options(nostack, preserves_flags));
    }
    Selectors::standard()
}

/// Update `TSS.rsp0` (the ring 0 stack used on privilege transitions).
///
/// # Safety
///
/// `stack_top` must point to a mapped, writable stack with enough space for
/// an interrupt frame and the kernel code that runs on it. Must be called in
/// ring 0 with the TSS already loaded.
pub unsafe fn set_rsp0(stack_top: u64) {
    let tss = &raw mut TSS;
    // SAFETY: the TSS is static and only initialized in ring 0.
    unsafe { (*tss).rsp0 = stack_top };
}

/// Read back `TSS.rsp0`.
///
/// # Safety
///
/// Ring 0 only; the TSS must have been initialized.
pub unsafe fn rsp0() -> u64 {
    let tss = &raw const TSS;
    // SAFETY: the TSS is static and readable in ring 0.
    unsafe { (*tss).rsp0 }
}

/// Set one Interrupt Stack Table entry (`index` 0 is IST1).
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

/// Read one Interrupt Stack Table entry (`index` 0 is IST1).
///
/// # Safety
///
/// Ring 0 only; the TSS must have been initialized.
pub unsafe fn ist(index: usize) -> u64 {
    if index >= 7 {
        return 0;
    }
    let tss = &raw const TSS;
    // SAFETY: index is checked and the TSS is static.
    unsafe { (*tss).ist[index] }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tss_layout() {
        assert_eq!(size_of::<TaskStateSegment>(), 104);
        assert_eq!(core::mem::offset_of!(TaskStateSegment, rsp0), 4);
        assert_eq!(core::mem::offset_of!(TaskStateSegment, iomap_base), 102);
        let tss = TaskStateSegment::new();
        let iomap_base = tss.iomap_base;
        assert_eq!(iomap_base, 104);
    }

    #[test]
    fn code_descriptor_encoding() {
        // Standard x86-64 kernel code descriptor.
        let d = descriptor(0, 0xFFFFF, ACCESS_KERNEL_CODE, FLAGS_LONG_MODE);
        assert_eq!(d, 0x00AF_9A00_0000_FFFF);
        // User code: DPL 3.
        let d = descriptor(0, 0xFFFFF, ACCESS_USER_CODE, FLAGS_LONG_MODE);
        assert_eq!(d, 0x00AF_FA00_0000_FFFF);
        // Kernel data.
        let d = descriptor(0, 0xFFFFF, ACCESS_KERNEL_DATA, FLAGS_DATA);
        assert_eq!(d, 0x00CF_9200_0000_FFFF);
        // User data.
        let d = descriptor(0, 0xFFFFF, ACCESS_USER_DATA, FLAGS_DATA);
        assert_eq!(d, 0x00CF_F200_0000_FFFF);
    }

    #[test]
    fn tss_descriptor_encoding() {
        let base = 0x1234_5678_9ABC_DEF0u64;
        let low = tss_descriptor_low(base, 103);
        let high = tss_descriptor_high(base);
        // limit 103 = 0x67
        assert_eq!(low & 0xFFFF, 0x0067);
        assert_eq!((low >> 16) & 0xFFFF, 0xDEF0);
        assert_eq!((low >> 32) & 0xFF, 0xBC);
        assert_eq!((low >> 40) & 0xFF, ACCESS_TSS as u64);
        assert_eq!((low >> 48) & 0xF, 0);
        assert_eq!((low >> 56) & 0xFF, 0x9A);
        assert_eq!(high, 0x1234_5678);
    }

    #[test]
    fn selectors_rings() {
        let s = Selectors::standard();
        assert_eq!(s.kernel_code & 3, 0);
        assert_eq!(s.kernel_data & 3, 0);
        assert_eq!(s.user_code | 3, 0x23);
        assert_eq!(s.user_data | 3, 0x1B);
        assert_eq!(s.tss & 3, 0);
    }
}
