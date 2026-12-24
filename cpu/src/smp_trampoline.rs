// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Low-1MiB real-mode -> 32-bit -> long-mode AP trampoline.
//!
//! The BSP reserves one page below 1 MiB, copies the position-independent
//! trampoline code into page offset 0, writes a temporary GDT/descriptor
//! pointers and an [`ApBootBlock`], then sends INIT/SIPI. The AP starts in
//! 16-bit real mode at `CS = SIPI vector`, `IP = 0`; the copied code computes
//! nothing absolute, enables protected mode and PAE paging with the kernel
//! CR3, enters 64-bit mode at the copied long-mode stub and calls the Rust
//! entry stored in the boot block.
//!
//! Host tests validate layout and generated descriptors without executing
//! privileged trampoline code.

use core::mem::size_of;
use core::ptr;

use super::ap::{ApBootParams, ApStartup};
use super::apic::startup_vector;
use super::percpu::make_descriptor;
use super::MAX_CPUS;

pub const TRAMPOLINE_PAGE_SIZE: usize = 4096;
pub const PROTECTED32_OFFSET: usize = 0x100;
pub const LONG64_OFFSET: usize = 0x180;
pub const GDT_OFFSET: usize = 0xC00;
pub const GDTR_OFFSET: usize = 0xD00;
pub const REAL_FAR_PTR_OFFSET: usize = 0xD10;
pub const LONG_FAR_PTR_OFFSET: usize = 0xD20;
pub const BOOT_BLOCK_OFFSET: usize = 0xE00;
pub const BOOT_BLOCK_MAGIC: u32 = 0x5253_4D50; // "RSMP" in little endian
pub const BOOT_BLOCK_VERSION: u16 = 1;
pub const BOOT_BLOCK_SIZE: usize = 56;

const _: () = assert!(PROTECTED32_OFFSET < LONG64_OFFSET);
const _: () = assert!(LONG64_OFFSET < GDT_OFFSET);
const _: () = assert!(BOOT_BLOCK_OFFSET + BOOT_BLOCK_SIZE <= TRAMPOLINE_PAGE_SIZE);

/// Rust entry called by the long-mode stub after CR3/GDT/stack are ready.
pub type ApEntry = extern "C" fn(*const ApBootBlock) -> !;

/// Fixed ABI block read by the long-mode stub and passed to [`ApEntry`].
///
/// Field offsets are part of the trampoline ABI; keep them in sync with the
/// hard-coded offsets in `global_asm!` below (checked at compile time).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApBootBlock {
    pub magic: u32,
    pub version: u16,
    pub reserved: u16,
    pub cpu_index: u32,
    pub apic_id: u32,
    pub trampoline_page: u64,
    pub kernel_stack_top: u64,
    pub paging_root: u64,
    pub entry: u64,
    pub startup_record: u64,
}

const _: () = assert!(size_of::<ApBootBlock>() == BOOT_BLOCK_SIZE);
const _: () = assert!(core::mem::offset_of!(ApBootBlock, trampoline_page) == 16);
const _: () = assert!(core::mem::offset_of!(ApBootBlock, kernel_stack_top) == 24);
const _: () = assert!(core::mem::offset_of!(ApBootBlock, paging_root) == 32);
const _: () = assert!(core::mem::offset_of!(ApBootBlock, entry) == 40);
const _: () = assert!(core::mem::offset_of!(ApBootBlock, startup_record) == 48);

impl ApBootBlock {
    /// Build a validated boot block from BSP-side AP parameters.
    pub fn from_params(
        params: &ApBootParams,
        entry: ApEntry,
        startup_record: u64,
    ) -> Result<Self, TrampolineError> {
        if params.cpu_index == 0 || params.cpu_index >= MAX_CPUS {
            return Err(TrampolineError::InvalidBootBlock);
        }
        startup_vector(params.trampoline_page).map_err(|_| TrampolineError::InvalidPage)?;
        if params.kernel_stack_top == 0 || params.kernel_stack_top % 16 != 0 {
            return Err(TrampolineError::InvalidBootBlock);
        }
        if params.paging_root == 0
            || params.paging_root % 4096 != 0
            || params.paging_root > u64::from(u32::MAX)
        {
            return Err(TrampolineError::PagingRootAbove4G);
        }
        if entry as usize == 0 {
            return Err(TrampolineError::EntryMissing);
        }
        Ok(Self {
            magic: BOOT_BLOCK_MAGIC,
            version: BOOT_BLOCK_VERSION,
            reserved: 0,
            cpu_index: params.cpu_index as u32,
            apic_id: params.apic_id,
            trampoline_page: params.trampoline_page,
            kernel_stack_top: params.kernel_stack_top,
            paging_root: params.paging_root,
            entry: entry as usize as u64,
            startup_record,
        })
    }

    pub fn validate(&self) -> Result<(), TrampolineError> {
        if self.magic != BOOT_BLOCK_MAGIC || self.version != BOOT_BLOCK_VERSION {
            return Err(TrampolineError::InvalidBootBlock);
        }
        if self.cpu_index == 0 || self.cpu_index as usize >= MAX_CPUS {
            return Err(TrampolineError::InvalidBootBlock);
        }
        startup_vector(self.trampoline_page).map_err(|_| TrampolineError::InvalidPage)?;
        if self.kernel_stack_top == 0 || self.kernel_stack_top % 16 != 0 {
            return Err(TrampolineError::InvalidBootBlock);
        }
        if self.paging_root == 0
            || self.paging_root % 4096 != 0
            || self.paging_root > u64::from(u32::MAX)
        {
            return Err(TrampolineError::PagingRootAbove4G);
        }
        if self.entry == 0 {
            return Err(TrampolineError::EntryMissing);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrampolineError {
    PageTooSmall,
    InvalidPage,
    InvalidBootBlock,
    PagingRootAbove4G,
    EntryMissing,
    CodeTooLarge,
    InvalidCode,
}

/// Install the trampoline code, temporary GDT, far pointers and boot block
/// into a caller-provided low page (`page_address` must be page aligned and
/// below 1 MiB).
///
/// `page` is zeroed first. The page must remain mapped at the same physical
/// address in the kernel PML4 (identity mapping) before INIT/SIPI is sent.
pub fn install_trampoline(
    page: &mut [u8],
    page_address: u64,
    block: &ApBootBlock,
) -> Result<(), TrampolineError> {
    if page.len() < TRAMPOLINE_PAGE_SIZE {
        return Err(TrampolineError::PageTooSmall);
    }
    let page = &mut page[..TRAMPOLINE_PAGE_SIZE];
    startup_vector(page_address).map_err(|_| TrampolineError::InvalidPage)?;
    block.validate()?;
    if block.trampoline_page != page_address {
        return Err(TrampolineError::InvalidBootBlock);
    }
    let code = trampoline_code();
    if code.len() <= LONG64_OFFSET {
        return Err(TrampolineError::InvalidCode);
    }
    if code.len() > GDT_OFFSET {
        return Err(TrampolineError::CodeTooLarge);
    }

    page.fill(0);
    page[..code.len()].copy_from_slice(code);

    let base32 = page_address as u32;
    let gdt = [
        0u64,
        make_descriptor(base32, 0xF_FFFF, 0x9A, 0xC), // 32-bit code, base=page
        make_descriptor(base32, 0xF_FFFF, 0x92, 0xC), // 32-bit data, base=page
        make_descriptor(0, 0xF_FFFF, 0x9A, 0xA),     // 64-bit code
        make_descriptor(0, 0xF_FFFF, 0x92, 0xC),     // 64-bit data
    ];
    for (index, descriptor) in gdt.iter().enumerate() {
        let offset = GDT_OFFSET + index * 8;
        page[offset..offset + 8].copy_from_slice(&descriptor.to_le_bytes());
    }

    // 16-bit-mode LGDT operand (limit + 24/32-bit base) and far pointers.
    write_u16(page, GDTR_OFFSET, 39);
    write_u32(page, GDTR_OFFSET + 2, (page_address + GDT_OFFSET as u64) as u32);
    write_u32(page, REAL_FAR_PTR_OFFSET, PROTECTED32_OFFSET as u32);
    write_u16(page, REAL_FAR_PTR_OFFSET + 4, 0x08);
    write_u32(
        page,
        LONG_FAR_PTR_OFFSET,
        (page_address + LONG64_OFFSET as u64) as u32,
    );
    write_u16(page, LONG_FAR_PTR_OFFSET + 4, 0x18);

    let bytes = unsafe {
        core::slice::from_raw_parts(block as *const ApBootBlock as *const u8, BOOT_BLOCK_SIZE)
    };
    page[BOOT_BLOCK_OFFSET..BOOT_BLOCK_OFFSET + BOOT_BLOCK_SIZE].copy_from_slice(bytes);
    Ok(())
}

fn write_u16(page: &mut [u8], offset: usize, value: u16) {
    page[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn write_u32(page: &mut [u8], offset: usize, value: u32) {
    page[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

/// Signal online/failure through the optional `ApStartup` pointer stored in
/// the boot block (called by the Rust AP entry after its tables are usable).
///
/// # Safety
/// If non-zero, `startup_record` must point at a live `ApStartup` that stays
/// valid for the lifetime of the AP handshake.
pub unsafe fn signal_ap_online(block: *const ApBootBlock) {
    if block.is_null() {
        return;
    }
    let record = unsafe { (*block).startup_record };
    if record != 0 {
        // SAFETY: caller contract above.
        unsafe { (*(record as *const ApStartup)).mark_online() };
    }
}

/// Record an AP-side failure through the optional `ApStartup` pointer.
///
/// # Safety
/// Same pointer contract as [`signal_ap_online`].
pub unsafe fn signal_ap_failed(block: *const ApBootBlock, code: u32) {
    if block.is_null() {
        return;
    }
    let record = unsafe { (*block).startup_record };
    if record != 0 {
        // SAFETY: caller contract above.
        unsafe { (*(record as *const ApStartup)).fail(code) };
    }
}

/// Start/end symbols of the linked trampoline blob (in `.text`).
extern "C" {
    static rustos_smp_trampoline_start: u8;
    static rustos_smp_trampoline_end: u8;
}

/// Return the linked trampoline bytes, primarily for layout tests/inspection.
pub fn trampoline_code() -> &'static [u8] {
    let start = ptr::addr_of!(rustos_smp_trampoline_start) as usize;
    let end = ptr::addr_of!(rustos_smp_trampoline_end) as usize;
    let len = end.saturating_sub(start);
    // SAFETY: both symbols delimit a static `.text` range.
    unsafe { core::slice::from_raw_parts(start as *const u8, len) }
}

core::arch::global_asm!(
    r#"
    .section .text
    .globl rustos_smp_trampoline_start
rustos_smp_trampoline_start:
    .code16
    cli
    cld
    mov ax, cs
    mov ds, ax
    mov es, ax
    mov ss, ax
    /* LGDT fword ptr [0xD00]: 0F 01 /2, modrm [disp16] */
    .byte 0x0F, 0x01, 0x16, 0x00, 0x0D
    mov eax, cr0
    or eax, 1
    mov cr0, eax
    /* jmp far ptr16:32 [0xD10] (operand-size prefix selects offset32) */
    .byte 0x66, 0xFF, 0x2E, 0x10, 0x0D
    .fill (0x100 - (. - rustos_smp_trampoline_start)), 1, 0x90

    .code32
    .globl rustos_smp_trampoline_protected32
rustos_smp_trampoline_protected32:
    mov ax, 0x10
    mov ds, ax
    mov es, ax
    mov ss, ax
    mov fs, ax
    mov gs, ax
    mov eax, cr4
    or eax, 0x620                /* CR4.PAE | OSFXSR | OSXMMEXCPT */
    mov cr4, eax
    mov eax, dword ptr [0xE20]   /* ApBootBlock.paging_root (low 32 bits) */
    mov cr3, eax
    mov ecx, 0xC0000080          /* IA32_EFER */
    rdmsr
    or eax, 0x900                /* EFER.LME | EFER.NXE */
    wrmsr
    mov eax, cr0
    or eax, 0x80000001           /* CR0.PG | CR0.PE */
    mov cr0, eax
    /* Far jump ptr16:32 [0xD20] to copied long-mode stub */
    .byte 0xFF, 0x2D, 0x20, 0x0D, 0x00, 0x00
    .fill (0x180 - (. - rustos_smp_trampoline_start)), 1, 0x90

    .code64
    .globl rustos_smp_trampoline_long64
rustos_smp_trampoline_long64:
    mov ax, 0x20
    mov ds, ax
    mov es, ax
    mov ss, ax
    mov fs, ax
    mov gs, ax
    cld
    lea rax, [rip + 0]
    and rax, -4096
    add rax, 0xE00
    /* The UEFI target uses the Windows x64 ABI: the first argument is in
       RCX, and the caller reserves 32 bytes of shadow space.  Also populate
       RDI so the same trampoline remains valid for SysV host-side layouts. */
    mov rdi, rax
    mov rcx, rax
    mov rsp, qword ptr [rax + 24]  /* kernel_stack_top */
    sub rsp, 32
    call qword ptr [rax + 40]      /* entry(ApBootBlock*) */
3:  cli
    hlt
    jmp 3b
    .globl rustos_smp_trampoline_end
rustos_smp_trampoline_end:
    .code64
"#
);
