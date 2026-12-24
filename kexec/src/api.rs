//! Callbacks supplied by the kernel or by the UEFI selftest.

use crate::KexecError;

/// One imported symbol, either by name or by ordinal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportSymbol<'a> {
    /// A named import (the hint byte has already been skipped).
    Name(&'a [u8]),
    /// An ordinal import.
    Ordinal(u16),
}

/// Services the PE image needs from its host.
///
/// The callbacks are invoked synchronously from [`crate::run_pe`] and from the
/// Win32 stubs while the PE is running. Implementations must be single-threaded
/// for the duration of a run.
pub trait KexecApi {
    /// Reserve at least `size` bytes aligned to `alignment` for the mapped
    /// image.
    ///
    /// The memory must remain valid (and must not be reused for anything else)
    /// until `run_pe` returns. Returning a `'static` slice expresses that
    /// lifetime; a kernel can satisfy it with a bump allocator over permanent
    /// kernel memory.
    fn allocate_image(
        &mut self,
        size: usize,
        alignment: usize,
    ) -> Result<&'static mut [u8], KexecError>;

    /// Write bytes produced by the PE image (the `WriteFile` stub).
    fn write_output(&mut self, bytes: &[u8]);

    /// Resolve a DLL/function pair to an absolute address for the IAT.
    fn resolve_import(&mut self, dll: &[u8], symbol: ImportSymbol<'_>)
        -> Result<usize, KexecError>;

    /// Handle `ExitProcess`.
    ///
    /// To return control to `run_pe` with an exit code, call
    /// [`crate::exit_current_image`]. This method must diverge; an
    /// implementation may also halt the machine.
    fn exit_process(&mut self, exit_code: u32) -> !;
}

#[derive(Clone, Copy)]
pub(crate) struct ApiVtable {
    context: usize,
    write: fn(usize, &[u8]),
    exit: fn(usize, u32) -> !,
}

static mut ACTIVE_API: Option<ApiVtable> = None;

pub(crate) fn install_api<A: KexecApi>(api: &mut A) {
    let vtable = ApiVtable {
        context: api as *mut A as usize,
        write: write_callback::<A>,
        exit: exit_callback::<A>,
    };
    // SAFETY: kexec is a single-threaded facility; `run_pe` installs one
    // vtable and its guard removes it before the run ends. The pointed-to
    // `api` lives for the whole run.
    unsafe { ACTIVE_API = Some(vtable) };
}

pub(crate) fn clear_api() {
    // SAFETY: see `install_api`; called by the run guard on the same thread.
    unsafe { ACTIVE_API = None };
}

fn active_api() -> Option<ApiVtable> {
    // SAFETY: see `install_api`.
    unsafe { ACTIVE_API }
}

fn write_callback<A: KexecApi>(context: usize, bytes: &[u8]) {
    // SAFETY: the context was produced from a live `&mut A` in `install_api`
    // and remains valid until `run_pe` returns.
    let api = unsafe { &mut *(context as *mut A) };
    api.write_output(bytes);
}

fn exit_callback<A: KexecApi>(context: usize, code: u32) -> ! {
    // SAFETY: see `write_callback`.
    let api = unsafe { &mut *(context as *mut A) };
    api.exit_process(code)
}

pub(crate) fn write_active(bytes: &[u8]) {
    if let Some(vtable) = active_api() {
        (vtable.write)(vtable.context, bytes);
    }
}

pub(crate) fn exit_active(code: u32) -> ! {
    match active_api() {
        Some(vtable) => (vtable.exit)(vtable.context, code),
        None => crate::kernel32::halt_forever(),
    }
}
