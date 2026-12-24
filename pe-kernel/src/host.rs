//! The host trait a kernel implements to run PEs in its own ring 3.
//!
//! The service never installs a GDT, TSS, IDT or page-table root of its own.
//! Everything the PE needs from the privileged environment goes through
//! [`PeKernelHost`], which the integrating kernel implements on top of the
//! single set of descriptors, interrupt table and address space it already
//! owns.

use crate::error::PeKernelError;
use crate::memory::UserRange;

/// Console sink for bytes written by the PE through `WriteFile`.
///
/// A plain function pointer keeps the sink usable from the `int 0x80`
/// handler, which cannot borrow the host object.
pub type ConsoleSink = fn(&[u8]);

/// The raw `int 0x80` entry stub provided by the service.
///
/// It is an ordinary interrupt-gate target: the CPU has already switched to
/// `TSS.rsp0` and pushed the ring 3 frame. The host only has to point its
/// IDT gate at it.
pub type SyscallEntryFn = unsafe extern "sysv64" fn();

/// Access rights of a user mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserAccess {
    /// The PE may read but not write through pointers into this range.
    ReadOnly,
    /// The PE may read and write through pointers into this range.
    ReadWrite,
}

/// Protection of one user page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UserPageFlags {
    /// The page is writable from ring 3.
    pub writable: bool,
    /// The page is executable from ring 3.
    pub executable: bool,
}

impl UserPageFlags {
    /// Read-only, non-executable.
    pub const READ_ONLY: Self = Self {
        writable: false,
        executable: false,
    };
    /// Read-write, non-executable.
    pub const READ_WRITE: Self = Self {
        writable: true,
        executable: false,
    };
    /// Read-only, executable.
    pub const READ_EXECUTE: Self = Self {
        writable: false,
        executable: true,
    };
}

/// One entry the host must install in its own IDT.
#[derive(Clone, Copy, Debug)]
pub struct SyscallEntry {
    /// Interrupt vector (`0x80`).
    pub vector: u8,
    /// Gate target, provided by the service.
    pub handler: SyscallEntryFn,
}

/// Descriptors and stack the host lends to the ring 3 entry path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ring3Setup {
    /// User code selector (DPL 3, long mode), typically `0x23`.
    pub user_code_selector: u16,
    /// User data selector (DPL 3), typically `0x1B`.
    pub user_data_selector: u16,
    /// RFLAGS for ring 3 (`0x202` enables interrupts).
    pub user_rflags: u64,
    /// Top of the kernel stack the CPU switches to on ring 3 -> ring 0
    /// transitions. `TSS.rsp0` must already point here.
    pub kernel_stack_top: u64,
}

/// True when `selector` can name a nonzero GDT descriptor at ring 3.
const fn is_user_gdt_selector(selector: u16) -> bool {
    selector & 3 == 3 && selector & 4 == 0 && (selector & !7) != 0
}

impl Ring3Setup {
    /// Check the descriptors, RFLAGS and kernel stack before entering ring 3.
    ///
    /// Rejects selectors that are not ring 3 GDT selectors, equal code/data
    /// selectors, RFLAGS without the reserved bit, RFLAGS with IOPL, NT or VM
    /// set, and a zero, misaligned or non-canonical kernel stack.
    pub const fn validate(&self) -> Result<(), PeKernelError> {
        if !is_user_gdt_selector(self.user_code_selector)
            || !is_user_gdt_selector(self.user_data_selector)
            || self.user_code_selector == self.user_data_selector
        {
            return Err(PeKernelError::InvalidRing3Setup);
        }
        // Bit 1 must be one. IOPL (bits 12-13), NT (bit 14) and VM (bit 17)
        // must be zero so ring 3 cannot bypass port I/O or return via a task
        // switch.
        if self.user_rflags & 0x2 == 0 || self.user_rflags & 0x0002_7000 != 0 {
            return Err(PeKernelError::InvalidRing3Setup);
        }
        if self.kernel_stack_top == 0
            || self.kernel_stack_top & 0xF != 0
            || !crate::memory::is_canonical(self.kernel_stack_top - 1)
        {
            return Err(PeKernelError::InvalidRing3Setup);
        }
        Ok(())
    }
}

/// The privileged environment, implemented by the integrating kernel.
///
/// All methods are called from ring 0 on a single CPU. [`PeKernelHost`] is
/// used as a `dyn` object by [`crate::run_demo`].
///
/// # Contract
///
/// * The host keeps its one GDT, TSS, IDT and PML4; the service never loads
///   its own.
/// * [`alloc_user_frame`](Self::alloc_user_frame) returns a zeroed 4 KiB
///   frame that the kernel can read and write through its physical address
///   (identity map or physical window) and that is not mapped elsewhere.
/// * [`map_user_page`](Self::map_user_page) installs a 4 KiB user-accessible
///   (`U/S = 1` on every level) mapping in the current address space. The
///   kernel's own view of the frame stays writable so the service can fill
///   read-only user pages through the physical address.
/// * During a run, exceptions taken from CPL 3 must end the run by calling
///   [`crate::terminate_user`] with the CPU vector; the host's ring 0
///   handler must never simply `iretq` back to a faulting user instruction.
/// * Calls must be serialized: the service keeps per-run state in statics
///   and supports one PE run at a time on one CPU, with no preemption into
///   another `run_demo` while a PE is active.
pub trait PeKernelHost {
    // --- user memory -----------------------------------------------------

    /// Allocate one zeroed 4 KiB physical frame for a user page.
    ///
    /// The returned address is a physical address the kernel can read and
    /// write directly (identity map or physical window). The frame must not
    /// be mapped anywhere else.
    fn alloc_user_frame(&mut self) -> Result<u64, PeKernelError> {
        Err(PeKernelError::NotSupported)
    }

    /// Map `va` to `pa` with user access (`U/S = 1` on every level).
    ///
    /// The kernel mapping of `pa` stays supervisor-writable regardless of
    /// the user protection, so the service can populate a read-only user
    /// page through its physical address.
    fn map_user_page(
        &mut self,
        _va: u64,
        _pa: u64,
        _flags: UserPageFlags,
    ) -> Result<(), PeKernelError> {
        Err(PeKernelError::NotSupported)
    }

    /// Commit a zero-initialized page and return its physical frame.
    /// VM-backed hosts override this operation. The default preserves
    /// the separate allocator and mapper used by existing hosts.
    fn commit_user_page(&mut self, va: u64, flags: UserPageFlags) -> Result<u64, PeKernelError> {
        let pa = self.alloc_user_frame()?;
        if pa & !crate::memory::PAGE_ADDR_MASK != 0 {
            return Err(PeKernelError::MisalignedFrame(pa));
        }
        self.map_user_page(va, pa, flags)?;
        Ok(pa)
    }

    /// Translate a user virtual address through the host page tables.
    ///
    /// Returns the physical address plus the page offset, or `None` when
    /// `va` is not mapped.
    fn translate_user(&self, va: u64) -> Option<u64>;

    /// Unmap one user page. Optional: the default reports
    /// [`PeKernelError::NotSupported`].
    fn unmap_user_page(&mut self, _va: u64) -> Result<(), PeKernelError> {
        Err(PeKernelError::NotSupported)
    }

    // --- pointer validation ----------------------------------------------

    /// Register `range` as a user range the PE may pass to syscalls.
    ///
    /// The service calls this once per mapped region (image, thunks, stack)
    /// and keeps the same table for validation inside `int 0x80`. A host
    /// that tracks VMAs should record the range; `access` says whether
    /// `WriteFile` may write through pointers into it.
    fn register_user_range(
        &mut self,
        range: UserRange,
        access: UserAccess,
    ) -> Result<(), PeKernelError>;

    // --- console ----------------------------------------------------------

    /// The sink that receives bytes written by the PE's `WriteFile`.
    fn console_sink(&self) -> ConsoleSink;

    // --- interrupt routing ------------------------------------------------

    /// Install [`SyscallEntry`] in the host's single IDT.
    ///
    /// The gate must be a DPL 3 interrupt gate using the host's kernel code
    /// selector. The service's stub takes over from there and returns with
    /// `iretq`.
    fn install_syscall_gate(&mut self, entry: SyscallEntry) -> Result<(), PeKernelError>;

    // --- ring 3 entry contract -------------------------------------------

    /// Prepare the host for a ring 3 entry and describe the descriptors.
    ///
    /// The host must install [`Ring3Setup::kernel_stack_top`] as
    /// `TSS.rsp0` (the stack for `int 0x80` and exceptions coming from
    /// CPL 3) before returning.
    fn prepare_ring3_entry(&mut self) -> Result<Ring3Setup, PeKernelError>;

    // --- process exit -----------------------------------------------------

    /// Called on the host continuation stack in ring 0 after the PE called
    /// `ExitProcess`, with its code.
    ///
    /// The service has already abandoned ring 3 and restored the kernel stack
    /// saved by `enter_user`; this is the host's continuation point inside
    /// `run_demo`. [`crate::run_demo`] returns the same code to its caller
    /// right after this returns. A faulting PE does not call this method;
    /// `run_demo` returns [`PeKernelError::UserFault`] instead.
    fn process_exited(&mut self, code: u32);

    // --- optional Win32 user-runtime services ----------------------------

    /// Optional filesystem/current-directory provider for the Win32 runtime.
    ///
    /// Returning `None` is valid: file APIs then fail with
    /// `ERROR_NOT_SUPPORTED` instead of fabricating success. The returned
    /// reference remains valid for the synchronous duration of one run.
    fn win32_host(&mut self) -> Option<&mut dyn rustos_win_runtime::HostServices> {
        None
    }
}
