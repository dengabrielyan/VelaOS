//! The selftest's implementation of `PeKernelHost`.
//!
//! It owns the single GDT/TSS/IDT/page-table root of the harness and lends
//! them to `rustos-pe-kernel` through the trait, exactly as kernel-v3 will.

use rustos_pe_kernel::{
    ConsoleSink, PeKernelError, PeKernelHost, Ring3Setup, SyscallEntry, UserAccess,
    UserPageFlags, UserRange,
};
use rustos_pe_kernel::win32_runtime::{
    HostFileStat, HostServices, WinResult, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND,
    ERROR_NOT_SUPPORTED,
};

use crate::paging::FrameAllocator;
use crate::{gdt, idt, paging, serial, serial_println};

/// Maximum number of user ranges the harness records.
pub const MAX_REGIONS: usize = 32;

/// Host-side kernel state for one PE run.
pub struct Host {
    allocator: paging::BumpAllocator,
    tables: paging::PageTables,
    rsp0_top: u64,
    nx: bool,
    /// Registered user ranges `(start, end, access)`.
    pub regions: [(u64, u64, UserAccess); MAX_REGIONS],
    /// Number of valid entries in `regions`.
    pub region_count: usize,
    /// Exit code reported by `process_exited`.
    pub exit_code: Option<u32>,
}

impl Host {
    /// Wrap the harness's page tables, frame allocator and syscall stack.
    pub fn new(
        allocator: paging::BumpAllocator,
        tables: paging::PageTables,
        rsp0_top: u64,
        nx: bool,
    ) -> Self {
        Self {
            allocator,
            tables,
            rsp0_top,
            nx,
            regions: [(0, 0, UserAccess::ReadOnly); MAX_REGIONS],
            region_count: 0,
            exit_code: None,
        }
    }

    /// Return the shared frame allocator for the next isolated program run.
    pub fn into_allocator(self) -> paging::BumpAllocator {
        self.allocator
    }
}

impl PeKernelHost for Host {
    fn alloc_user_frame(&mut self) -> Result<u64, PeKernelError> {
        let frame = match self.allocator.alloc_frame() {
            Some(frame) => frame,
            None => {
                serial_println!("[host] alloc_user_frame: out of frames");
                return Err(PeKernelError::OutOfMemory);
            }
        };
        // The service requires zeroed frames.
        // SAFETY: the allocation is exclusively ours and one page long.
        unsafe {
            core::ptr::write_bytes(frame as *mut u8, 0, paging::PAGE_SIZE as usize);
        }
        Ok(frame)
    }

    fn map_user_page(
        &mut self,
        va: u64,
        pa: u64,
        flags: UserPageFlags,
    ) -> Result<(), PeKernelError> {
        let mut pte = paging::PRESENT | paging::USER;
        if flags.writable {
            pte |= paging::WRITABLE;
        }
        if !flags.executable && self.nx {
            pte |= paging::NO_EXECUTE;
        }
        // SAFETY: the frames come from our exclusive allocation and the user
        // VA range is free in PML4 slot 255.
        if let Err(error) =
            unsafe { self.tables.map_page(&mut self.allocator, va, pa, pte) }
        {
            serial_println!(
                "[host] map_user_page({:#x}, {:#x}) failed: {:?}",
                va,
                pa,
                error
            );
            return Err(PeKernelError::MapFailed(va));
        }
        paging::invalidate(va);
        Ok(())
    }

    fn translate_user(&self, va: u64) -> Option<u64> {
        // SAFETY: the page tables are live and readable.
        unsafe { self.tables.translate(va) }
    }

    fn register_user_range(
        &mut self,
        range: UserRange,
        access: UserAccess,
    ) -> Result<(), PeKernelError> {
        if self.region_count == self.regions.len() {
            return Err(PeKernelError::TooManyRegions);
        }
        self.regions[self.region_count] = (range.start(), range.end(), access);
        self.region_count += 1;
        serial_println!(
            "[host] registered user range {:#x}..{:#x} ({} bytes, {:?})",
            range.start(),
            range.end(),
            range.len(),
            access
        );
        Ok(())
    }

    fn console_sink(&self) -> ConsoleSink {
        serial::write_serial
    }

    fn install_syscall_gate(&mut self, entry: SyscallEntry) -> Result<(), PeKernelError> {
        serial_println!(
            "[host] installing int {:#x} gate -> {:#x} (DPL 3, kernel CS {:#x})",
            entry.vector,
            entry.handler as usize,
            gdt::KERNEL_CODE_SELECTOR
        );
        idt::set_syscall_gate(entry.handler as usize as u64);
        Ok(())
    }

    fn prepare_ring3_entry(&mut self) -> Result<Ring3Setup, PeKernelError> {
        // The host owns the TSS: point rsp0 at its syscall stack.
        // SAFETY: ring 0 with the TSS already loaded.
        unsafe { gdt::set_rsp0(self.rsp0_top) };
        // SAFETY: ring 0 with the TSS loaded; read it back to prove the
        // host's single TSS now points at the stack we are lending.
        if unsafe { gdt::rsp0() } != self.rsp0_top {
            return Err(PeKernelError::InvalidRing3Setup);
        }
        Ok(Ring3Setup {
            user_code_selector: gdt::USER_CODE_SELECTOR | 3,
            user_data_selector: gdt::USER_DATA_SELECTOR | 3,
            user_rflags: 0x202,
            kernel_stack_top: self.rsp0_top,
        })
    }

    fn process_exited(&mut self, code: u32) {
        self.exit_code = Some(code);
        serial_println!("[host] PE exited with code {}", code);
    }

    fn win32_host(&mut self) -> Option<&mut dyn HostServices> {
        Some(self)
    }
}

const HELLO_WORLD: &[u8] = b"Hello world";

impl HostServices for Host {
    fn file_open(
        &mut self,
        path: &str,
        desired_access: u32,
        _disposition: u32,
    ) -> WinResult<u32> {
        if desired_access & 0x4000_0000 != 0 || desired_access & 0x0000_0002 != 0 {
            return Err(ERROR_ACCESS_DENIED);
        }
        if path.eq_ignore_ascii_case("HELLO.TXT")
            || path.eq_ignore_ascii_case("C:\\DATA\\HELLO.TXT")
        {
            serial_println!("[host-fs] open read-only '{}' -> guest fd 1", path);
            Ok(1)
        } else {
            Err(ERROR_FILE_NOT_FOUND)
        }
    }

    fn file_read(
        &mut self,
        fd: u32,
        offset: u64,
        out: &mut [u8],
    ) -> WinResult<usize> {
        if fd != 1 {
            return Err(ERROR_FILE_NOT_FOUND);
        }
        let offset = offset as usize;
        if offset >= HELLO_WORLD.len() {
            return Ok(0);
        }
        let count = core::cmp::min(out.len(), HELLO_WORLD.len() - offset);
        out[..count].copy_from_slice(&HELLO_WORLD[offset..offset + count]);
        Ok(count)
    }

    fn file_write(&mut self, _fd: u32, _offset: u64, _data: &[u8]) -> WinResult<usize> {
        Err(ERROR_ACCESS_DENIED)
    }

    fn file_size(&mut self, fd: u32) -> WinResult<u64> {
        if fd == 1 {
            Ok(HELLO_WORLD.len() as u64)
        } else {
            Err(ERROR_FILE_NOT_FOUND)
        }
    }

    fn file_close(&mut self, fd: u32) -> WinResult<()> {
        if fd == 1 {
            Ok(())
        } else {
            Err(ERROR_FILE_NOT_FOUND)
        }
    }

    fn file_stat(&mut self, path: &str) -> WinResult<HostFileStat> {
        if path.eq_ignore_ascii_case("HELLO.TXT")
            || path.eq_ignore_ascii_case("C:\\DATA\\HELLO.TXT")
        {
            Ok(HostFileStat {
                size: HELLO_WORLD.len() as u64,
                is_dir: false,
                attributes: 0x0001,
            })
        } else {
            Err(ERROR_FILE_NOT_FOUND)
        }
    }

    fn current_directory(&mut self, out: &mut [u8]) -> WinResult<usize> {
        let path = b"\\EFI\\RUSTOS";
        if out.len() < path.len() {
            return Err(ERROR_NOT_SUPPORTED);
        }
        out[..path.len()].copy_from_slice(path);
        Ok(path.len())
    }
}
