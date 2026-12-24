//! The kernel's own Global Descriptor Table and TSS.
//!
//! Long mode mostly ignores the segment registers, but a valid GDT and a
//! reloaded CS/SS are required before taking interrupts with our own IDT. The
//! TSS exists only to give #DF an IST stack, so a double fault caused by a bad
//! kernel stack still has somewhere to run and report. The UEFI GDT is
//! firmware state and is abandoned here.

use core::arch::asm;

pub const KERNEL_CODE_SELECTOR: u16 = 0x08;
pub const KERNEL_DATA_SELECTOR: u16 = 0x10;
pub const TSS_SELECTOR: u16 = 0x18;
pub const GDT_ENTRIES: usize = 5;

/// 64-bit Task State Segment. Only `ist[0]` (IST1) is used.
#[repr(C, packed)]
struct Tss {
    reserved0: u32,
    rsp0: u64,
    rsp1: u64,
    rsp2: u64,
    reserved1: u64,
    ist: [u64; 7],
    reserved2: u64,
    reserved3: u16,
    iomap_base: u16,
}

impl Tss {
    const fn new() -> Self {
        Self {
            reserved0: 0,
            rsp0: 0,
            rsp1: 0,
            rsp2: 0,
            reserved1: 0,
            ist: [0; 7],
            reserved2: 0,
            reserved3: 0,
            iomap_base: core::mem::size_of::<Self>() as u16,
        }
    }
}

const _: () = assert!(core::mem::size_of::<Tss>() == 104);
const _: () = assert!(core::mem::offset_of!(Tss, ist) == 36);

#[repr(C, align(16))]
struct DoubleFaultStack([u8; 8192]);

static mut TSS: Tss = Tss::new();
static mut DOUBLE_FAULT_STACK: DoubleFaultStack = DoubleFaultStack([0; 8192]);

/// null | kernel code (0x08) | kernel data (0x10) | TSS (0x18, two slots)
static mut GDT: [u64; GDT_ENTRIES] = [
    0,
    // Present, DPL0, code, non-conforming, long mode; execute/read.
    0x00AF_9A00_0000_FFFF,
    // Present, DPL0, data, read/write.
    0x00CF_9200_0000_FFFF,
    0,
    0,
];

#[repr(C, packed)]
struct DescriptorTablePointer {
    limit: u16,
    base: u64,
}

/// Load the GDT and reload every segment register, including CS (via a far
/// return) and SS.
pub fn init() {
    // SAFETY: the stack is a static array; using its top for IST1 is valid.
    let stack_top = unsafe {
        (core::ptr::addr_of_mut!(DOUBLE_FAULT_STACK) as *mut DoubleFaultStack as *mut u8)
            .add(core::mem::size_of::<DoubleFaultStack>()) as u64
    };
    let tss_ptr = core::ptr::addr_of_mut!(TSS);
    // SAFETY: single-threaded boot code; `ist` is a packed field, so write it
    // through a raw pointer instead of forming a reference.
    unsafe {
        core::ptr::write_unaligned(core::ptr::addr_of_mut!((*tss_ptr).ist) as *mut u64, stack_top);
    }

    let tss_base = tss_ptr as u64;
    let tss_limit = (core::mem::size_of::<Tss>() - 1) as u64;
    // 64-bit TSS descriptor: type 0x9 (available 64-bit TSS), present, DPL0,
    // byte granularity, no limit scaling.
    let low = (tss_limit & 0xffff)
        | ((tss_base & 0xff_ffff) << 16)
        | (0x89 << 40)
        | (((tss_limit >> 16) & 0xf) << 48)
        | (((tss_base >> 24) & 0xff) << 56);
    let high = tss_base >> 32;
    // SAFETY: single-threaded write of the GDT slots for the TSS descriptor.
    unsafe {
        let gdt = &mut *core::ptr::addr_of_mut!(GDT);
        gdt[3] = low;
        gdt[4] = high;
    }

    let pointer = DescriptorTablePointer {
        limit: (GDT_ENTRIES * 8 - 1) as u16,
        base: core::ptr::addr_of!(GDT) as u64,
    };

    // SAFETY: the GDT and pointer are valid for 'static; `lgdt` only reads
    // them. The far return reloads CS with the kernel code selector, and the
    // data selector matches the kernel data descriptor.
    unsafe {
        asm!(
            "lgdt [{pointer}]",
            "lea rax, [rip + 2f]",
            "push {code}",
            "push rax",
            "retfq",
            "2:",
            "mov ds, {data:x}",
            "mov es, {data:x}",
            "mov ss, {data:x}",
            "mov fs, {data:x}",
            "mov gs, {data:x}",
            pointer = in(reg) &pointer,
            code = in(reg) KERNEL_CODE_SELECTOR as u64,
            data = in(reg) KERNEL_DATA_SELECTOR,
            out("rax") _,
        );
        // Load the TSS so the CPU knows the IST1 stack.
        asm!("ltr {0:x}", in(reg) TSS_SELECTOR, options(nomem, nostack, preserves_flags));
    }
}

/// Current CS (for status printing).
pub fn current_cs() -> u16 {
    let value: u16;
    // SAFETY: reading a segment register is unprivileged.
    unsafe { asm!("mov {0:x}, cs", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value
}

/// Current SS (for status printing).
pub fn current_ss() -> u16 {
    let value: u16;
    // SAFETY: reading a segment register is unprivileged.
    unsafe { asm!("mov {0:x}, ss", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value
}

/// Current task register (the loaded TSS selector).
pub fn current_tr() -> u16 {
    let value: u16;
    // SAFETY: `str` is unprivileged.
    unsafe { asm!("str {0:x}", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value
}
