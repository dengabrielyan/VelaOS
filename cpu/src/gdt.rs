//! Global Descriptor Table, Task State Segment and their loading.
//!
//! Layout of the GDT:
//!
//! | index | selector | descriptor                          |
//! |-------|----------|-------------------------------------|
//! | 0     | 0x00     | null                                |
//! | 1     | 0x08     | kernel code, DPL 0, long mode       |
//! | 2     | 0x10     | kernel data, DPL 0                  |
//! | 3     | 0x18     | user code, DPL 3, long mode         |
//! | 4     | 0x20     | user data, DPL 3                    |
//! | 5-6   | 0x28     | 64-bit TSS (16-byte system entry)    |

use core::arch::asm;
use core::mem::size_of;

use crate::stack::Stack;
use crate::sync::SyncUnsafeCell;

/// Kernel code selector.
pub const KERNEL_CODE: u16 = 0x08;
/// Kernel data selector.
pub const KERNEL_DATA: u16 = 0x10;
/// User code selector (ring 3).
pub const USER_CODE: u16 = 0x18;
/// User data selector (ring 3).
pub const USER_DATA: u16 = 0x20;
/// TSS selector.
pub const TSS_SELECTOR: u16 = 0x28;

/// Number of 8-byte GDT slots (the TSS descriptor spans two).
pub const GDT_ENTRIES: usize = 7;

/// Stack used for ring 3 -> ring 0 transitions (`TSS.rsp0`).
static RSP0_STACK: Stack<4096> = Stack::new();
/// Stack used for `#DF` (`IST1`).
static DOUBLE_FAULT_STACK: Stack<4096> = Stack::new();

/// The 10-byte operand of `lgdt`/`lidt`.
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct DescriptorTablePointer {
    /// Size of the table in bytes minus one.
    pub limit: u16,
    /// Linear address of the table.
    pub base: u64,
}

/// 64-bit Task State Segment (104 bytes, per the x86_64 ABI).
#[repr(C, packed)]
pub struct Tss {
    reserved0: u32,
    /// Ring 0 stack pointer used on privilege transitions.
    pub rsp0: u64,
    pub rsp1: u64,
    pub rsp2: u64,
    reserved1: u64,
    /// Interrupt Stack Table, `ist[0]` is IST1.
    pub ist: [u64; 7],
    reserved2: u64,
    reserved3: u16,
    /// Offset of the I/O permission bitmap (none: end of segment).
    pub iomap_base: u16,
}

impl Tss {
    /// An all-zero TSS with no I/O bitmap.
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
            iomap_base: size_of::<Tss>() as u16,
        }
    }

    /// Point `rsp0` at the top of a stack (used when entering the kernel
    /// from ring 3).
    pub fn set_rsp0(&mut self, stack_top: u64) {
        self.rsp0 = stack_top;
    }

    /// Point `IST[index]` (1-based) at the top of a stack.
    pub fn set_ist(&mut self, index: usize, stack_top: u64) {
        if (1..=7).contains(&index) {
            self.ist[index - 1] = stack_top;
        }
    }
}

impl Default for Tss {
    fn default() -> Self {
        Self::new()
    }
}

static TSS: SyncUnsafeCell<Tss> = SyncUnsafeCell::new(Tss::new());
static GDT: SyncUnsafeCell<[u64; GDT_ENTRIES]> = SyncUnsafeCell::new([0; GDT_ENTRIES]);

/// Encode one 8-byte GDT descriptor.
pub const fn make_descriptor(base: u32, limit: u32, access: u8, flags: u8) -> u64 {
    let mut descriptor = 0u64;
    descriptor |= (limit & 0xFFFF) as u64;
    descriptor |= ((base & 0xFFFF) as u64) << 16;
    descriptor |= (((base >> 16) & 0xFF) as u64) << 32;
    descriptor |= (access as u64) << 40;
    descriptor |= (((limit >> 16) & 0xF) as u64) << 48;
    descriptor |= ((flags as u64) & 0xF) << 52;
    descriptor |= (((base >> 24) & 0xFF) as u64) << 56;
    descriptor
}

/// Encode the two GDT slots of a 64-bit TSS descriptor.
pub const fn tss_descriptor(base: u64, limit: u32) -> (u64, u64) {
    let low = make_descriptor(base as u32, limit, 0x89, 0x0);
    let high = base >> 32;
    (low, high)
}

/// Access to the live TSS (with interrupts disabled).
///
/// # Safety
/// The caller must have exclusive access (single core, interrupts off).
pub unsafe fn tss() -> &'static mut Tss {
    // SAFETY: caller guarantees exclusivity.
    unsafe { &mut *TSS.get() }
}

/// Build and load the GDT, then load the TSS.
///
/// # Safety
/// Ring 0, interrupts disabled, called once, and no firmware/other code
/// still depends on the previous GDT.
pub unsafe fn init() {
    // SAFETY: caller guarantees exclusive access during init.
    unsafe {
        let tss = &mut *TSS.get();
        tss.set_rsp0(RSP0_STACK.top());
        tss.set_ist(1, DOUBLE_FAULT_STACK.top());

        let gdt = &mut *GDT.get();
        gdt[0] = 0;
        // Kernel code: present, DPL 0, S=1, execute/read, long mode.
        gdt[1] = make_descriptor(0, 0xF_FFFF, 0x9A, 0xA);
        // Kernel data: present, DPL 0, S=1, read/write.
        gdt[2] = make_descriptor(0, 0xF_FFFF, 0x92, 0xC);
        // User code: present, DPL 3, execute/read, long mode.
        gdt[3] = make_descriptor(0, 0xF_FFFF, 0xFA, 0xA);
        // User data: present, DPL 3, read/write.
        gdt[4] = make_descriptor(0, 0xF_FFFF, 0xF2, 0xC);
        // TSS: available 64-bit TSS, byte granularity.
        let (low, high) = tss_descriptor(tss as *mut Tss as u64, (size_of::<Tss>() - 1) as u32);
        gdt[5] = low;
        gdt[6] = high;

        let pointer = DescriptorTablePointer {
            limit: (size_of::<[u64; GDT_ENTRIES]>() - 1) as u16,
            base: gdt.as_ptr() as u64,
        };
        load(&pointer);

        // Load the task register with the TSS selector.
        asm!("ltr ax", in("ax") TSS_SELECTOR, options(nomem, nostack, preserves_flags));
    }
}

/// `lgdt` + reload of every segment register.
///
/// # Safety
/// `pointer` must describe a valid GDT whose 0x08 entry is a 64-bit kernel
/// code segment and 0x10 a flat data segment.
unsafe fn load(pointer: &DescriptorTablePointer) {
    // SAFETY: caller guarantees a valid GDT. The far return reloads CS with
    // the new code selector (a plain `jmp` cannot change CS).
    unsafe {
        asm!(
            "lgdt ({gdtr})",
            "mov $0x10, %ax",
            "mov %ax, %ds",
            "mov %ax, %es",
            "mov %ax, %fs",
            "mov %ax, %gs",
            "mov %ax, %ss",
            // A far return reloads CS (a near jump cannot change the code
            // selector). Unlike iretq - which in 64-bit mode always pops a
            // full SS:RSP:RFLAGS:CS:RIP frame - lretq only pops RIP and CS.
            "pushq $0x08",
            "leaq 2f(%rip), %rax",
            "pushq %rax",
            "lretq",
            "2:",
            gdtr = in(reg) pointer,
            out("rax") _,
            options(att_syntax),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tss_layout() {
        assert_eq!(size_of::<Tss>(), 104);
        assert_eq!(core::mem::offset_of!(Tss, rsp0), 4);
        assert_eq!(core::mem::offset_of!(Tss, ist), 36);
        assert_eq!(core::mem::offset_of!(Tss, iomap_base), 102);
        let tss = Tss::new();
        let iomap_base = tss.iomap_base;
        assert_eq!(iomap_base, 104);
    }

    #[test]
    fn descriptor_encoding() {
        let code = make_descriptor(0, 0xF_FFFF, 0x9A, 0xA);
        assert_eq!(code, 0x00AF_9A00_0000_FFFF);
        let data = make_descriptor(0, 0xF_FFFF, 0x92, 0xC);
        assert_eq!(data, 0x00CF_9200_0000_FFFF);
        let user_code = make_descriptor(0, 0xF_FFFF, 0xFA, 0xA);
        assert_eq!(user_code, 0x00AF_FA00_0000_FFFF);
        let user_data = make_descriptor(0, 0xF_FFFF, 0xF2, 0xC);
        assert_eq!(user_data, 0x00CF_F200_0000_FFFF);
        // Access byte lands in bits 40..48, present bit is set.
        assert_eq!((code >> 40) as u8, 0x9A);
        assert_eq!((code >> 47) & 1, 1);
    }

    #[test]
    fn tss_descriptor_splits_base() {
        let base = 0x1234_5678_9ABC_DEF0u64;
        let (low, high) = tss_descriptor(base, 103);
        assert_eq!(high, base >> 32);
        assert_eq!((low >> 40) as u8, 0x89); // available 64-bit TSS, present
        assert_eq!(low & 0xFFFF, 103);
        // Reassemble the base from the descriptor halves.
        let reassembled = ((low >> 16) & 0xFFFF)
            | (((low >> 32) & 0xFF) << 16)
            | (((low >> 56) & 0xFF) << 24)
            | (high << 32);
        assert_eq!(reassembled, base);
    }
}
