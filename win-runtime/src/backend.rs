//! Host seams for guest memory, console, files and process termination.

use crate::error::WinResult;
use crate::catalog::ApiFunction;

/// Console stream selected by CRT `fwrite`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsoleStream {
    /// Standard output.
    Output,
    /// Standard error.
    Error,
}

/// Metadata returned by the host for one path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostFileStat {
    /// File size in bytes (zero for a directory).
    pub size: u64,
    /// True for a directory.
    pub is_dir: bool,
    /// Win32 file attributes, if the host knows them.
    pub attributes: u32,
}

/// Guest memory, console and guest-descriptor transport implemented by the
/// kernel-side adapter.
///
/// Every `va` is a guest virtual address validated by the kernel. Backends
/// must never expose a host pointer to guest code. File operations use an
/// opaque guest descriptor number returned by `open_guest_file`; the runtime
/// keeps the per-process Win32 handle table mapping handles to those guest
/// descriptors.
pub trait GuestBackend {
    /// Copy guest memory into `out`.
    fn read(&mut self, va: u64, out: &mut [u8]) -> WinResult<()>;
    /// Copy `data` into writable guest memory.
    fn write(&mut self, va: u64, data: &[u8]) -> WinResult<()>;
    /// Validate a readable guest range before side effects occur.
    fn validate_read(&mut self, va: u64, len: u64) -> WinResult<()>;
    /// Validate a writable guest range before side effects occur.
    fn validate_write(&mut self, va: u64, len: u64) -> WinResult<()>;
    /// Map previously-unmapped zeroed guest pages in the runtime heap window.
    ///
    /// `va` and `len` are page aligned. Existing mappings must not be
    /// replaced. A host that cannot add pages reports `ERROR_NOT_SUPPORTED`.
    fn map_zeroed_pages(&mut self, va: u64, len: u64, writable: bool) -> WinResult<()>;
    /// Write bytes to the host console.
    fn console_write(&mut self, stream: ConsoleStream, bytes: &[u8]) -> WinResult<()>;
    /// Set the process last-error value.
    fn set_last_error(&mut self, code: u32);
    /// Read the process last-error value.
    fn last_error(&self) -> u32;
    /// Record a process exit requested by a CRT termination API.
    fn request_exit(&mut self, code: u32);
    /// Address of the generic thunk for catalog id `id`.
    fn api_thunk_address(&self, id: u16) -> u64;
    /// Optional special thunk for a catalog function. The default uses the
    /// generic catalog thunk; `DispatchMessageW` returns a dedicated guest
    /// thunk in `pe-kernel`.
    fn export_address(&mut self, _function: ApiFunction) -> Option<u64> {
        None
    }
    /// Resolve one legacy (`pe-kernel` hand-written thunk) export in a
    /// built-in module. Used by `GetProcAddress`.
    fn legacy_export_address(&mut self, _module: &str, _name: &str) -> Option<u64> {
        None
    }

    // --- guest-descriptor file operations ---------------------------------
    /// Open a guest file and return an opaque guest descriptor number.
    fn open_guest_file(
        &mut self,
        _path: &str,
        _desired_access: u32,
        _disposition: u32,
    ) -> WinResult<u32> {
        Err(crate::error::ERROR_NOT_SUPPORTED)
    }
    /// Read at an explicit byte offset from a guest descriptor.
    fn read_guest_file(
        &mut self,
        _fd: u32,
        _offset: u64,
        _out: &mut [u8],
    ) -> WinResult<usize> {
        Err(crate::error::ERROR_NOT_SUPPORTED)
    }
    /// Write at an explicit byte offset to a guest descriptor.
    fn write_guest_file(
        &mut self,
        _fd: u32,
        _offset: u64,
        _data: &[u8],
    ) -> WinResult<usize> {
        Err(crate::error::ERROR_NOT_SUPPORTED)
    }
    /// Query the size of a guest file descriptor.
    fn guest_file_size(&mut self, _fd: u32) -> WinResult<u64> {
        Err(crate::error::ERROR_NOT_SUPPORTED)
    }
    /// Close a guest descriptor.
    fn close_guest_file(&mut self, _fd: u32) -> WinResult<()> {
        Err(crate::error::ERROR_NOT_SUPPORTED)
    }
    /// Stat a host path through the guest filesystem namespace.
    fn guest_file_stat(&mut self, _path: &str) -> WinResult<HostFileStat> {
        Err(crate::error::ERROR_NOT_SUPPORTED)
    }
    /// Fill `out` with the UTF-8 current directory, returning its length.
    fn current_directory(&mut self, _out: &mut [u8]) -> WinResult<usize> {
        Err(crate::error::ERROR_NOT_SUPPORTED)
    }
    /// Return the number of bytes in the process exit request, if any.
    fn take_exit_code(&mut self) -> Option<u32> {
        None
    }
}

/// Kernel-side services passed to the PE host adapter.
///
/// Methods have strict defaults so hosts that do not provide a filesystem
/// continue to compile and return `ERROR_NOT_SUPPORTED` instead of a
/// fabricated success.
pub trait HostServices {
    /// Open an existing file (or a writable one where supported).
    fn file_open(
        &mut self,
        _path: &str,
        _desired_access: u32,
        _disposition: u32,
    ) -> WinResult<u32> {
        Err(crate::error::ERROR_NOT_SUPPORTED)
    }
    /// Read at an explicit offset.
    fn file_read(
        &mut self,
        _fd: u32,
        _offset: u64,
        _out: &mut [u8],
    ) -> WinResult<usize> {
        Err(crate::error::ERROR_NOT_SUPPORTED)
    }
    /// Write at an explicit offset.
    fn file_write(&mut self, _fd: u32, _offset: u64, _data: &[u8]) -> WinResult<usize> {
        Err(crate::error::ERROR_NOT_SUPPORTED)
    }
    /// Query a guest file size.
    fn file_size(&mut self, _fd: u32) -> WinResult<u64> {
        Err(crate::error::ERROR_NOT_SUPPORTED)
    }
    /// Close a guest file descriptor.
    fn file_close(&mut self, _fd: u32) -> WinResult<()> {
        Err(crate::error::ERROR_NOT_SUPPORTED)
    }
    /// Stat one path.
    fn file_stat(&mut self, _path: &str) -> WinResult<HostFileStat> {
        Err(crate::error::ERROR_NOT_SUPPORTED)
    }
    /// Copy the current directory into `out` as UTF-8.
    fn current_directory(&mut self, _out: &mut [u8]) -> WinResult<usize> {
        Err(crate::error::ERROR_NOT_SUPPORTED)
    }
}
