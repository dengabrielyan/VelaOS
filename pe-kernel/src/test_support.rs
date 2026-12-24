//! Host-side mock of [`crate::host::PeKernelHost`] for unit tests.

use std::boxed::Box;
use std::vec::Vec;

use crate::error::PeKernelError;
use crate::host::{
    ConsoleSink, PeKernelHost, Ring3Setup, SyscallEntry, UserAccess, UserPageFlags,
};
use crate::memory::UserRange;

fn discard(_: &[u8]) {}

/// A 4 KiB frame aligned like a real physical page.
#[repr(C, align(4096))]
pub struct TestFrame(pub [u8; 4096]);

/// In-memory host: frames are boxed arrays, mappings and ranges are vectors.
pub struct MockHost {
    /// Allocated user frames (kept alive so their addresses stay valid).
    pub frames: Vec<Box<TestFrame>>,
    /// `(va, pa, flags)` of every user mapping.
    pub mappings: Vec<(u64, u64, UserPageFlags)>,
    /// Ranges passed to `register_user_range`.
    pub ranges: Vec<(UserRange, UserAccess)>,
    /// Gate installed through `install_syscall_gate`.
    pub gate: Option<SyscallEntry>,
    /// Exit codes reported through `process_exited`.
    pub exits: Vec<u32>,
    /// Descriptors returned by `prepare_ring3_entry`.
    pub ring3: Ring3Setup,
    /// When set, `install_syscall_gate` fails with `SyscallGateFailed`.
    pub fail_gate: bool,
}

impl MockHost {
    /// A host with no mappings and default ring 3 descriptors.
    pub fn new() -> Self {
        Self {
            frames: Vec::new(),
            mappings: Vec::new(),
            ranges: Vec::new(),
            gate: None,
            exits: Vec::new(),
            ring3: Ring3Setup {
                user_code_selector: 0x23,
                user_data_selector: 0x1B,
                user_rflags: 0x202,
                kernel_stack_top: 0x8000,
            },
            fail_gate: false,
        }
    }
}

impl Default for MockHost {
    fn default() -> Self {
        Self::new()
    }
}

impl PeKernelHost for MockHost {
    fn alloc_user_frame(&mut self) -> Result<u64, PeKernelError> {
        let frame = Box::new(TestFrame([0u8; 4096]));
        let address = frame.0.as_ptr() as u64;
        self.frames.push(frame);
        Ok(address)
    }

    fn map_user_page(
        &mut self,
        va: u64,
        pa: u64,
        flags: UserPageFlags,
    ) -> Result<(), PeKernelError> {
        if va & 0xFFF != 0 || pa & 0xFFF != 0 {
            return Err(PeKernelError::MapFailed(va));
        }
        if self.mappings.iter().any(|(mapped, _, _)| *mapped == va) {
            return Err(PeKernelError::MapFailed(va));
        }
        self.mappings.push((va, pa, flags));
        Ok(())
    }

    fn translate_user(&self, va: u64) -> Option<u64> {
        let page = va & !0xFFF;
        self.mappings
            .iter()
            .find(|(mapped, _, _)| *mapped == page)
            .map(|(_, pa, _)| pa + (va - page))
    }

    fn register_user_range(
        &mut self,
        range: UserRange,
        access: UserAccess,
    ) -> Result<(), PeKernelError> {
        self.ranges.push((range, access));
        Ok(())
    }

    fn console_sink(&self) -> ConsoleSink {
        discard
    }

    fn install_syscall_gate(&mut self, entry: SyscallEntry) -> Result<(), PeKernelError> {
        if self.fail_gate {
            return Err(PeKernelError::SyscallGateFailed);
        }
        self.gate = Some(entry);
        Ok(())
    }

    fn prepare_ring3_entry(&mut self) -> Result<Ring3Setup, PeKernelError> {
        Ok(self.ring3)
    }

    fn process_exited(&mut self, code: u32) {
        self.exits.push(code);
    }
}
