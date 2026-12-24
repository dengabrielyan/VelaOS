//! Host services that let the embedded `demo.exe` run inside the kernel.
//!
//! [`rustos_kexec::run_pe`] maps the image, applies relocations and patches the
//! import table; this module supplies the four [`KexecApi`] callbacks from the
//! kernel itself:
//!
//! - image memory comes from the kernel's own physical frame allocator (a
//!   contiguous run of 4 KiB frames, never freed, so the image outlives
//!   `run_pe` for the rest of the kernel);
//! - `WriteFile` output goes to the kernel's COM1 console;
//! - imports resolve to the three `kernel32` stubs in `rustos-kexec`;
//! - `ExitProcess` returns through the kexec trampoline to the kernel.

use rustos_kexec::{
    exit_current_image, kernel32_stub, run_pe, ImportSymbol, KexecApi, KexecError,
};

use crate::frame::FrameAllocator;
use crate::peimage::image_frame_count;
use crate::{kprintln, serial};

/// The demo PE32+ console executable (`x86_64-pc-windows-msvc`, no
/// relocations, imports only `GetStdHandle`, `WriteFile` and `ExitProcess`).
pub const DEMO_EXE: &[u8] = include_bytes!("../../fixtures/demo.exe");

/// Kernel-backed [`KexecApi`] for one PE run.
pub struct KernelPeApi<'a> {
    allocator: &'a mut FrameAllocator<'static>,
}

impl<'a> KernelPeApi<'a> {
    pub fn new(allocator: &'a mut FrameAllocator<'static>) -> Self {
        Self { allocator }
    }
}

impl KexecApi for KernelPeApi<'_> {
    fn allocate_image(
        &mut self,
        size: usize,
        alignment: usize,
    ) -> Result<&'static mut [u8], KexecError> {
        let frames = image_frame_count(size, alignment).ok_or(KexecError::AllocationFailed)?;
        let base = self
            .allocator
            .alloc_contiguous(frames)
            .ok_or(KexecError::AllocationFailed)?;
        kprintln!(
            "[kernel-pe] image: {} bytes in {} frame(s) at {:#x} from the kernel frame allocator",
            size,
            frames,
            base
        );
        // SAFETY: alloc_contiguous handed out these frames exclusively, they
        // are never freed, and the firmware page tables identity-map all
        // conventional RAM. The 'static lifetime is honest because the frames
        // stay allocated for the rest of the kernel's life.
        Ok(unsafe { core::slice::from_raw_parts_mut(base as *mut u8, size) })
    }

    fn write_output(&mut self, bytes: &[u8]) {
        serial::write_bytes(bytes);
    }

    fn resolve_import(
        &mut self,
        dll: &[u8],
        symbol: ImportSymbol<'_>,
    ) -> Result<usize, KexecError> {
        match symbol {
            ImportSymbol::Name(name) => resolve_kernel32(dll, name),
            ImportSymbol::Ordinal(_) => Err(KexecError::OrdinalImportUnsupported),
        }
    }

    fn exit_process(&mut self, exit_code: u32) -> ! {
        kprintln!("[kernel-pe] ExitProcess({}) -> restoring the kernel context", exit_code);
        exit_current_image(exit_code)
    }
}

/// Resolve a named import against the three `kernel32` functions this kernel
/// implements. Every other DLL or function is a typed error, never a panic.
fn resolve_kernel32(dll: &[u8], name: &[u8]) -> Result<usize, KexecError> {
    if !dll.eq_ignore_ascii_case(b"kernel32.dll") {
        return Err(KexecError::UnsupportedImportDll);
    }
    kernel32_stub(name).ok_or(KexecError::UnresolvedImport)
}

/// Run the embedded `demo.exe` with the kernel's frame allocator.
pub fn run(allocator: &mut FrameAllocator<'static>) -> Result<u32, KexecError> {
    let mut api = KernelPeApi::new(allocator);
    run_pe(DEMO_EXE, &mut api)
}
