//! Standalone UEFI/QEMU smoke test for `rustos-process-vm`.
//!
//! The test runs as its own UEFI application with its own frame pool and
//! COM1 output. It exercises the real process VM operations against real
//! page tables, then loads the process PML4 into CR3 under a tiny bridge
//! trampoline to verify:
//!
//! * the live CR3 register equals `ProcessVm::pml4_phys()`;
//! * the mapped data page is zero-initialized and writable through the live
//!   process address space;
//! * a store/load through that live mapping reaches the physical frame;
//! * the old UEFI CR3 is restored, and all frames and tables are returned
//!   through the provider on teardown.
//!
//! Only serial output and QEMU ACPI shutdown are used after boot; no disk,
//! network or host filesystem is touched.

#![no_std]
#![no_main]

use core::arch::{asm, global_asm};
use core::fmt;
use core::panic::PanicInfo;
use core::ptr;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use rustos_kernel_v3::paging::{FrameProvider, PageFlags, PagingError, PAGE_SIZE};
use rustos_process_vm::{
    ProcessVm, Prot, TlbFlush, USER_SPACE_LIMIT, VmConfig, VmError, VmKind, VmState,
};
use rustos_uefi_hal::{
    efi_error, Handle, PhysAddr, Status, SystemTable, Uefi,
};
use rustos_uefi_hal::types::{EFI_ALLOCATE_ANY_PAGES, EFI_LOADER_CODE};

const PAGE_BYTES: usize = PAGE_SIZE as usize;
const POOL_FRAMES: usize = 256;
const BRIDGE_INDEX: usize = 240;
const POISON: u8 = 0xA5;
const MARKER: u64 = 0x5255_5354_4F53_5056; // "RUSTOSPV"
const CYCLE_VA: u64 = 0x0000_0000_4000_0000;

static SMOKE_ALLOCS: AtomicUsize = AtomicUsize::new(0);
static SMOKE_FREES: AtomicUsize = AtomicUsize::new(0);
static FORCE_FRAME: AtomicU64 = AtomicU64::new(0);

// Bridge trampoline executed with the process PML4 loaded. It follows the
// Microsoft x64 / UEFI ABI used by `extern "efiapi"`:
//   rcx = expected PML4, rdx = old CR3, r8 = data VA, r9 = marker
// Returns rax bits: bit0 = CR3 matches, bit8 = marker read back,
// bit16 = data page was zero before the write.
//
// It does not touch the stack while the process CR3 is active (the UEFI stack
// is intentionally not mapped there); `call`/`ret` are executed under the old
// CR3. Interrupts are disabled by the caller around the call.
global_asm!(
    ".globl rustos_pvm_trampoline_start",
    "rustos_pvm_trampoline_start:",
    "mov cr3, rcx",
    "mov r10, cr3",
    "xor eax, eax",
    "cmp r10, rcx",
    "sete al",
    "mov r11, qword ptr [r8]",
    "test r11, r11",
    "sete r11b",
    "movzx r11, r11b",
    "shl r11, 16",
    "or eax, r11d",
    "mov qword ptr [r8], r9",
    "mov r11, qword ptr [r8]",
    "cmp r11, r9",
    "sete r11b",
    "movzx r11, r11b",
    "shl r11, 8",
    "or eax, r11d",
    "mov cr3, rdx",
    "ret",
    ".globl rustos_pvm_trampoline_end",
    "rustos_pvm_trampoline_end:",
);

extern "C" {
    fn rustos_pvm_trampoline_start();
    fn rustos_pvm_trampoline_end();
}

macro_rules! fail {
    ($($arg:tt)*) => {
        fail_args(core::format_args!($($arg)*))
    };
}

struct UefiProvider {
    base: u64,
    frames: usize,
    bitmap: [u8; POOL_FRAMES / 8],
}

impl UefiProvider {
    fn new(base: u64, frames: usize) -> Self {
        Self {
            base,
            frames,
            bitmap: [0; POOL_FRAMES / 8],
        }
    }

    fn test(&self, index: usize) -> bool {
        self.bitmap[index / 8] & (1 << (index % 8)) != 0
    }

    fn set(&mut self, index: usize) {
        self.bitmap[index / 8] |= 1 << (index % 8);
    }

    fn clear(&mut self, index: usize) {
        self.bitmap[index / 8] &= !(1 << (index % 8));
    }

    fn frame(&self, index: usize) -> u64 {
        self.base + index as u64 * PAGE_SIZE
    }

    fn live(&self) -> usize {
        SMOKE_ALLOCS.load(Ordering::SeqCst) - SMOKE_FREES.load(Ordering::SeqCst)
    }
}

impl FrameProvider for UefiProvider {
    fn alloc_frame(&mut self) -> Option<u64> {
        let forced = FORCE_FRAME.swap(0, Ordering::SeqCst);
        let index = if forced != 0 {
            if forced % PAGE_SIZE != 0 || forced < self.base {
                return None;
            }
            let index = ((forced - self.base) / PAGE_SIZE) as usize;
            if index >= self.frames || self.test(index) {
                return None;
            }
            index
        } else {
            let mut found = None;
            for index in 0..self.frames {
                if !self.test(index) {
                    found = Some(index);
                    break;
                }
            }
            found?
        };
        self.set(index);
        SMOKE_ALLOCS.fetch_add(1, Ordering::SeqCst);
        let frame = self.frame(index);
        // Dirty every frame before handing it out; ProcessVm and
        // AddressSpace must zero whatever they map.
        // SAFETY: frame is a page we allocated from firmware and identity
        // mapped under the current UEFI CR3.
        unsafe { ptr::write_bytes(frame as usize as *mut u8, POISON, PAGE_BYTES) };
        Some(frame)
    }

    fn free_frame(&mut self, frame: u64) -> Result<(), PagingError> {
        if frame % PAGE_SIZE != 0 {
            return Err(PagingError::NotAligned);
        }
        if frame < self.base {
            return Err(PagingError::OutOfRange);
        }
        let offset = frame - self.base;
        if offset % PAGE_SIZE != 0 {
            return Err(PagingError::NotAligned);
        }
        let index = (offset / PAGE_SIZE) as usize;
        if index >= self.frames {
            return Err(PagingError::OutOfRange);
        }
        if !self.test(index) {
            return Err(PagingError::DoubleFree);
        }
        self.clear(index);
        SMOKE_FREES.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

struct X86Tlb;

impl TlbFlush for X86Tlb {
    fn flush_page(&mut self, virt: u64) {
        // SAFETY: ring 0 UEFI, canonical address; invlpg is valid.
        unsafe {
            asm!(
                "invlpg [{}]",
                in(reg) virt,
                options(nostack, preserves_flags)
            );
        }
    }

    fn flush_all(&mut self) {
        let cr3 = read_cr3();
        // SAFETY: reloading the current CR3 in ring 0.
        unsafe {
            asm!("mov cr3, {}", in(reg) cr3, options(nostack));
        }
    }
}

fn read_cr3() -> u64 {
    let value: u64;
    // SAFETY: reading CR3 in ring 0.
    unsafe {
        asm!(
            "mov {}, cr3",
            out(reg) value,
            options(nomem, nostack, preserves_flags)
        );
    }
    value
}

fn read_cr4() -> u64 {
    let value: u64;
    // SAFETY: reading CR4 in ring 0.
    unsafe {
        asm!(
            "mov {}, cr4",
            out(reg) value,
            options(nomem, nostack, preserves_flags)
        );
    }
    value
}

unsafe fn write_cr4(value: u64) {
    // SAFETY: caller is ring 0 and preserves required CR4 bits.
    unsafe {
        asm!("mov cr4, {}", in(reg) value, options(nostack));
    }
}

fn enable_nxe() -> (u64, u64) {
    const EFER: u32 = 0xC000_0080;
    const NXE: u64 = 1 << 11;
    let low: u32;
    let high: u32;
    // SAFETY: RDMSR is ring-0; EFER is an architectural MSR.
    unsafe {
        asm!(
            "rdmsr",
            in("ecx") EFER,
            out("eax") low,
            out("edx") high,
            options(nomem, nostack, preserves_flags)
        );
    }
    let before = ((high as u64) << 32) | low as u64;
    let after = before | NXE;
    if after != before {
        // SAFETY: setting EFER.NXE is architecturally valid in long mode.
        unsafe {
            asm!(
                "wrmsr",
                in("ecx") EFER,
                in("eax") after as u32,
                in("edx") (after >> 32) as u32,
                options(nomem, nostack, preserves_flags)
            );
        }
    }
    (before, after)
}

fn trampoline_bytes() -> &'static [u8] {
    let start = rustos_pvm_trampoline_start as *const () as *const u8;
    let end = rustos_pvm_trampoline_end as *const () as *const u8;
    let len = (end as usize)
        .checked_sub(start as usize)
        .expect("trampoline end after start");
    // SAFETY: both labels are in our linked text section and ordered.
    unsafe { core::slice::from_raw_parts(start, len) }
}

fn frame_all_zero(phys: u64) -> bool {
    // SAFETY: phys is a live pool frame identity mapped under old UEFI CR3.
    let bytes = unsafe { core::slice::from_raw_parts(phys as usize as *const u8, PAGE_BYTES) };
    bytes.iter().all(|byte| *byte == 0)
}

unsafe fn read_u64_phys(phys: u64) -> u64 {
    // SAFETY: phys is a live, aligned pool frame.
    unsafe { ptr::read_volatile(phys as usize as *const u64) }
}

fn check_translation<const N: usize>(
    vm: &ProcessVm<UefiProvider, N>,
    virt: u64,
    prot: Prot,
) -> u64 {
    let Some(translation) = vm.translate_full(virt) else {
        fail!("no translation at {virt:#x}");
    };
    if !translation.flags.contains(PageFlags::PRESENT) || !translation.flags.contains(PageFlags::USER) {
        fail!("translation at {virt:#x} is not present user: {:?}", translation.flags);
    }
    if translation.flags.contains(PageFlags::WRITABLE) != prot.is_writable() {
        fail!("WRITABLE mismatch at {virt:#x} for {prot:?}");
    }
    if translation.flags.contains(PageFlags::NO_EXECUTE) != !prot.is_executable() {
        fail!("NO_EXECUTE mismatch at {virt:#x} for {prot:?}");
    }
    if translation.flags.contains(PageFlags::WRITABLE)
        && !translation.flags.contains(PageFlags::NO_EXECUTE)
    {
        fail!("W^X violated at {virt:#x}: {:?}", translation.flags);
    }
    if !frame_all_zero(translation.phys) {
        fail!("frame {:#x} at {virt:#x} is not zero-initialized", translation.phys);
    }
    translation.phys
}

fn fail_args(args: fmt::Arguments<'_>) -> ! {
    rustos_uefi_hal::serial::_print(core::format_args!("PROCESS-VM UEFI SMOKE FAIL: "));
    rustos_uefi_hal::serial::_print(args);
    rustos_uefi_hal::serial::_print(core::format_args!("\r\n"));
    shutdown()
}

unsafe fn outw(port: u16, value: u16) {
    // SAFETY: caller uses well-known QEMU q35 shutdown ports.
    unsafe {
        asm!(
            "out dx, ax",
            in("dx") port,
            in("ax") value,
            options(nomem, nostack, preserves_flags)
        );
    }
}

fn shutdown() -> ! {
    // SAFETY: standard QEMU q35 ACPI S5 port and fallback reset port.
    unsafe {
        outw(0x604, 0x2000);
        outw(0xB004, 0x2000);
        outw(0xCF9, 0x06);
    }
    loop {
        // SAFETY: HLT in ring 0.
        unsafe { asm!("hlt", options(nomem, nostack, preserves_flags)) };
    }
}

fn run(_image: Handle, system_table: *mut SystemTable) -> Result<(), ()> {
    rustos_uefi_hal::com1().init();
    rustos_uefi_hal::serial_println!("PROCESS-VM UEFI SMOKE: start");

    // SAFETY: firmware passes a valid system table pointer.
    let uefi = unsafe { Uefi::from_system_table(system_table) };
    let _ = uefi.disable_watchdog();

    SMOKE_ALLOCS.store(0, Ordering::SeqCst);
    SMOKE_FREES.store(0, Ordering::SeqCst);
    FORCE_FRAME.store(0, Ordering::SeqCst);

    // Allocate the whole frame pool as EfiLoaderCode so the bridge page is
    // executable under the firmware CR3 as well as under the process CR3.
    let mut pool_phys: PhysAddr = 0;
    let status = (uefi.boot_services().allocate_pages)(
        EFI_ALLOCATE_ANY_PAGES,
        EFI_LOADER_CODE,
        POOL_FRAMES,
        &mut pool_phys,
    );
    if efi_error(status) || pool_phys == 0 || pool_phys % PAGE_SIZE != 0 {
        fail!("AllocatePages({} frames) -> status {:#x}, base {:#x}", POOL_FRAMES, status, pool_phys);
    }
    let pool_base = pool_phys;
    if pool_base < PAGE_SIZE || pool_base + (POOL_FRAMES as u64) * PAGE_SIZE > USER_SPACE_LIMIT {
        fail!("pool {:#x} cannot serve as bridge virtual range", pool_base);
    }
    // SAFETY: firmware returned POOL_FRAMES writable identity-mapped pages.
    unsafe {
        ptr::write_bytes(pool_base as usize as *mut u8, 0, POOL_FRAMES * PAGE_BYTES);
    }
    rustos_uefi_hal::serial_println!(
        "pool: base {:#x}, {} frames ({} KiB EfiLoaderCode)",
        pool_base,
        POOL_FRAMES,
        POOL_FRAMES * PAGE_BYTES / 1024
    );

    let (efer_before, efer_after) = enable_nxe();
    rustos_uefi_hal::serial_println!(
        "EFER.NXE: {:#x} -> {:#x}",
        efer_before,
        efer_after
    );
    let old_cr3 = read_cr3();
    rustos_uefi_hal::serial_println!("old CR3: {:#x}", old_cr3);

    let config = VmConfig::new(PAGE_SIZE, USER_SPACE_LIMIT);
    let provider = UefiProvider::new(pool_base, POOL_FRAMES);
    let mut vm: ProcessVm<UefiProvider, 32> = match ProcessVm::with_config(provider, config) {
        Ok(vm) => vm,
        Err(err) => fail!("ProcessVm::with_config: {}", err),
    };
    let mut tlb = X86Tlb;
    let pml4 = vm.pml4_phys();
    if pml4 % PAGE_SIZE != 0 || pml4 < pool_base || pml4 >= pool_base + (POOL_FRAMES as u64) * PAGE_SIZE {
        fail!("PML4 {:#x} not from our pool {:#x}", pml4, pool_base);
    }
    rustos_uefi_hal::serial_println!("PML4 physical: {:#x} (live frames {})", pml4, vm.frames().live());

    let bridge_phys = pool_base + (BRIDGE_INDEX as u64) * PAGE_SIZE;
    let bridge = match vm.reserve(bridge_phys, PAGE_SIZE, VmKind::Image) {
        Ok(range) => range,
        Err(err) => fail!("reserve bridge at {:#x}: {}", bridge_phys, err),
    };
    if bridge.start != bridge_phys {
        fail!("bridge reservation moved to {:#x}", bridge.start);
    }

    // W^X rejection allocates nothing and installs no PTE.
    let temp = match vm.reserve(0, PAGE_SIZE, VmKind::Private) {
        Ok(range) => range,
        Err(err) => fail!("reserve temp: {}", err),
    };
    let live_before = vm.frames().live();
    match vm.commit(temp.start, temp.len, Prot::WRITE | Prot::EXECUTE, &mut tlb) {
        Err(VmError::WxViolation) => {}
        other => fail!("W^X commit returned {:?}", other.map(|_| ())),
    }
    if vm.is_mapped(temp.start) || vm.frames().live() != live_before {
        fail!("W^X rejection had side effects");
    }
    if let Err(err) = vm.release(temp.start, temp.len) {
        fail!("release temp: {}", err);
    }
    rustos_uefi_hal::serial_println!("W^X rejection: OK");

    // Image reservation split into adjacent RO/RW/RX pages.
    let image = match vm.reserve(0, 3 * PAGE_SIZE, VmKind::Image) {
        Ok(range) => range,
        Err(err) => fail!("reserve image: {}", err),
    };
    if image.len != 3 * PAGE_SIZE {
        fail!("unexpected image range {:?}", image);
    }
    let protos = [Prot::READ, Prot::READ_WRITE, Prot::READ_EXECUTE];
    for (page, prot) in protos.iter().enumerate() {
        let virt = image.start + page as u64 * PAGE_SIZE;
        if let Err(err) = vm.commit(virt, PAGE_SIZE, *prot, &mut tlb) {
            fail!("commit image page {} {:#x}: {}", page, virt, err);
        }
    }
    let mut image_frames = [0u64; 3];
    for (page, prot) in protos.iter().enumerate() {
        let virt = image.start + page as u64 * PAGE_SIZE;
        image_frames[page] = check_translation(&vm, virt, *prot);
    }
    if image_frames[0] == image_frames[1] || image_frames[1] == image_frames[2] || image_frames[0] == image_frames[2] {
        fail!("image pages alias frames: {:?}", image_frames);
    }
    let data_va = image.start + PAGE_SIZE;
    let data_phys = image_frames[1];
    rustos_uefi_hal::serial_println!(
        "image: {:#x}..{:#x}, RO/RW/RX frames {:?}",
        image.start,
        image.end(),
        image_frames
    );

    // Stack reservation with a dedicated guard page.
    let stack = match vm.reserve_stack(0, 2) {
        Ok(stack) => stack,
        Err(err) => fail!("reserve_stack: {}", err),
    };
    if stack.guard.end() != stack.usable.start
        || stack.reservation.start != stack.guard.start
        || stack.reservation.len != stack.guard.len + stack.usable.len
    {
        fail!("bad stack layout {:?}", stack);
    }
    let whole_stack = match vm.commit(
        stack.reservation.start,
        stack.reservation.len,
        Prot::READ_WRITE,
        &mut tlb,
    ) {
        Err(VmError::GuardPage) => true,
        other => {
            fail!("committing stack+guard returned {:?}", other.map(|_| ()));
        }
    };
    if !whole_stack || vm.is_mapped(stack.guard.start) {
        fail!("guard page was mapped or error missing");
    }
    if let Err(err) = vm.commit_stack(&stack, &mut tlb) {
        fail!("commit_stack: {}", err);
    }
    for page in 0..2u64 {
        check_translation(&vm, stack.usable.start + page * PAGE_SIZE, Prot::READ_WRITE);
    }
    if vm.translate(stack.guard.start).is_some() {
        fail!("guard page translated after commit_stack");
    }
    match vm.find_vma(stack.guard.start) {
        Some(vma) if vma.state == VmState::Guard && vma.kind == VmKind::Stack => {}
        other => fail!("guard VMA mismatch: {:?}", other),
    }
    rustos_uefi_hal::serial_println!(
        "stack: guard {:#x}, usable {:#x}..{:#x} (RW+NX), guard unmapped",
        stack.guard.start,
        stack.usable.start,
        stack.usable.end()
    );

    // A few full reserve/commit/decommit/release cycles against real tables.
    let cycle_baseline = vm.frames().live();
    for round in 0..3u64 {
        let range = match vm.reserve(CYCLE_VA + round * 16 * PAGE_SIZE, 2 * PAGE_SIZE, VmKind::Private) {
            Ok(range) => range,
            Err(err) => fail!("cycle reserve: {}", err),
        };
        if let Err(err) = vm.commit(range.start, range.len, Prot::READ_WRITE, &mut tlb) {
            fail!("cycle commit: {}", err);
        }
        let f0 = check_translation(&vm, range.start, Prot::READ_WRITE);
        let f1 = check_translation(&vm, range.start + PAGE_SIZE, Prot::READ_WRITE);
        if f0 == f1 {
            fail!("cycle data pages alias");
        }
        if let Err(err) = vm.decommit(range.start, range.len, &mut tlb) {
            fail!("cycle decommit: {}", err);
        }
        if vm.is_mapped(range.start) || vm.is_mapped(range.start + PAGE_SIZE) {
            fail!("cycle decommit left mappings");
        }
        if let Err(err) = vm.release(range.start, range.len) {
            fail!("cycle release: {}", err);
        }
        if vm.frames().live() != cycle_baseline {
            fail!(
                "cycle {} frame imbalance: live {} != baseline {}",
                round,
                vm.frames().live(),
                cycle_baseline
            );
        }
    }
    rustos_uefi_hal::serial_println!("3 table cycles: frame balance preserved");

    // Commit the identity-mapped bridge page (virt == phys) so it is mapped
    // RX under the process CR3 and executable under both CR3s.
    FORCE_FRAME.store(bridge_phys, Ordering::SeqCst);
    if let Err(err) = vm.commit(bridge_phys, PAGE_SIZE, Prot::READ_EXECUTE, &mut tlb) {
        fail!("commit bridge: {}", err);
    }
    let bridge_frame = check_translation(&vm, bridge_phys, Prot::READ_EXECUTE);
    if bridge_frame != bridge_phys {
        fail!(
            "bridge mapping is not identity: phys {:#x}, virt {:#x}",
            bridge_frame,
            bridge_phys
        );
    }

    // Prove the bridge page is writable and executable under the firmware CR3.
    let probe = [0xB8u8, 0x2A, 0x00, 0x00, 0x00, 0xC3]; // mov eax, 42; ret
    // SAFETY: bridge_phys is a writable identity-mapped pool page.
    unsafe {
        ptr::copy_nonoverlapping(probe.as_ptr(), bridge_phys as usize as *mut u8, probe.len());
        let probe_fn: unsafe extern "efiapi" fn() -> u32 =
            core::mem::transmute(bridge_phys as usize as *const ());
        if probe_fn() != 42 {
            fail!("bridge execute probe failed");
        }
    }
    rustos_uefi_hal::serial_println!("bridge page under old CR3: executable, probe OK");

    // Copy the real CR3-switching trampoline into the bridge page.
    let code = trampoline_bytes();
    if code.is_empty() || code.len() > PAGE_BYTES {
        fail!("bad trampoline length {}", code.len());
    }
    // SAFETY: bridge page is writable and large enough for the trampoline.
    unsafe {
        ptr::copy_nonoverlapping(code.as_ptr(), bridge_phys as usize as *mut u8, code.len());
    }
    rustos_uefi_hal::serial_println!("trampoline: {} bytes copied to {:#x}", code.len(), bridge_phys);

    // Live CR3 proof. Disable interrupts while the process CR3 is active;
    // the UEFI stack/IDT are deliberately not mapped there.
    let cr4_before = read_cr4();
    let user_access_mask = (1u64 << 20) | (1u64 << 21); // SMEP | SMAP
    if cr4_before & user_access_mask != 0 {
        // SAFETY: temporarily clear SMEP/SMAP so ring-0 test code may execute
        // and write the USER mappings created by ProcessVm.
        unsafe { write_cr4(cr4_before & !user_access_mask) };
    }
    let cr4_active = read_cr4();
    // SAFETY: interrupts stay off until the machine shuts down at the end.
    unsafe {
        asm!("cli", options(nomem, nostack, preserves_flags));
    }

    let trampoline: unsafe extern "efiapi" fn(u64, u64, u64, u64) -> u64 =
        // SAFETY: bridge_phys holds the copied trampoline bytes.
        unsafe { core::mem::transmute(bridge_phys as usize as *const ()) };
    // SAFETY: CR4 SMEP/SMAP are clear, interrupts are off, and the bridge page
    // maps the trampoline under both CR3s.
    let live_result = unsafe { trampoline(pml4, old_cr3, data_va, MARKER) };
    let cr3_after = read_cr3();
    if cr4_active != read_cr4() {
        fail!("CR4 changed unexpectedly inside trampoline");
    }
    if cr4_before & user_access_mask != 0 {
        // SAFETY: restore the firmware CR4 value we captured.
        unsafe { write_cr4(cr4_before) };
    }
    rustos_uefi_hal::serial_println!(
        "live CR3 test: CR4 {:#x} -> {:#x} (mask {:#x}), result {:#x}",
        cr4_before,
        cr4_active,
        user_access_mask,
        live_result
    );
    if cr3_after != old_cr3 {
        fail!("CR3 not restored: {:#x} != old {:#x}", cr3_after, old_cr3);
    }
    if live_result != 0x1_0101 {
        fail!(
            "live CR3 checks failed: expected 0x10101 (CR3 match, marker readback, zero init), got {:#x}",
            live_result
        );
    }
    // SAFETY: data_phys is the pool frame backing data_va.
    let seen = unsafe { read_u64_phys(data_phys) };
    if seen != MARKER {
        fail!("physical view mismatch after live CR3 store: {:#x}", seen);
    }
    if vm.translate(data_va) != Some(data_phys) {
        fail!("translation changed after live CR3 test");
    }
    rustos_uefi_hal::serial_println!(
        "live CR3: loaded {:#x}, verified CR3, zero page and marker {:#x} via {:#x}->{:#x}, restored {:#x}",
        pml4,
        MARKER,
        data_va,
        data_phys,
        old_cr3
    );

    // Teardown with real invlpg/CR3-reload TLB hook.
    if let Err(err) = vm.decommit(image.start, image.len, &mut tlb) {
        fail!("decommit image: {}", err);
    }
    if let Err(err) = vm.decommit(stack.usable.start, stack.usable.len, &mut tlb) {
        fail!("decommit stack: {}", err);
    }
    if let Err(err) = vm.decommit(bridge_phys, PAGE_SIZE, &mut tlb) {
        fail!("decommit bridge: {}", err);
    }
    if vm.is_mapped(image.start)
        || vm.is_mapped(stack.usable.start)
        || vm.is_mapped(stack.guard.start)
        || vm.is_mapped(bridge_phys)
    {
        fail!("translations remain after decommit");
    }
    if vm.frames().live() != 1 {
        fail!(
            "data/tables not fully reclaimed after decommit: live {}",
            vm.frames().live()
        );
    }
    for (addr, len) in [
        (image.start, image.len),
        (stack.reservation.start, stack.reservation.len),
        (bridge.start, bridge.len),
    ] {
        if let Err(err) = vm.release(addr, len) {
            fail!("release {:#x}+{:#x}: {}", addr, len, err);
        }
    }
    if vm.vma_count() != 0 {
        fail!("VMAs remain after release: {}", vm.vma_count());
    }
    if let Err(err) = vm.destroy(&mut tlb) {
        fail!("destroy: {}", err);
    }
    let allocs = SMOKE_ALLOCS.load(Ordering::SeqCst);
    let frees = SMOKE_FREES.load(Ordering::SeqCst);
    if allocs == 0 || allocs != frees {
        fail!("frame balance after destroy: allocs {} frees {}", allocs, frees);
    }
    rustos_uefi_hal::serial_println!(
        "destroy: {} allocations, {} frees, 0 live frames (PML4 included)",
        allocs,
        frees
    );
    Ok(())
}

#[export_name = "efi_main"]
pub extern "efiapi" fn efi_main(image: Handle, system_table: *mut SystemTable) -> Status {
    match run(image, system_table) {
        Ok(()) => {
            rustos_uefi_hal::serial_println!("PROCESS-VM UEFI SMOKE OK");
            shutdown()
        }
        Err(()) => shutdown(),
    }
}

#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    fail!("panic: {}", info)
}
