//! Adapter from the host-independent `win-runtime` to `pe-kernel` memory,
//! console and `PeKernelHost` services.

use rustos_win_runtime::{
    ConsoleStream, GuestBackend, HostFileStat, HostServices, WinResult, ERROR_INVALID_ADDRESS,
    ERROR_INVALID_PARAMETER, ERROR_NOACCESS, ERROR_NOT_ENOUGH_MEMORY, ERROR_NOT_SUPPORTED,
    HEAP_BASE, HEAP_END, HEAP_SIZE,
};

use crate::error::PeKernelError;
use crate::host::{ConsoleSink, PeKernelHost, UserAccess, UserPageFlags};
use crate::memory::{PageMap, UserRange, PAGE_ADDR_MASK, PAGE_SIZE};
use crate::syscall::{
    buffer_is_user_accessible, buffer_is_user_writable, RegionTable, UserRegion,
    MAX_USER_REGIONS,
};
use crate::thunks;

/// Kernel-side implementation of [`GuestBackend`] for one syscall.
pub(crate) struct GuestAdapter<'a> {
    pub host: *mut (dyn PeKernelHost + 'static),
    pub regions: &'a mut RegionTable,
    pub pages: &'a mut PageMap,
    pub console: Option<ConsoleSink>,
    pub thunk_base: u64,
    pub exit_code: Option<u32>,
}

impl GuestAdapter<'_> {
    fn map_error(error: PeKernelError) -> u32 {
        match error {
            PeKernelError::OutOfMemory | PeKernelError::TooManyUserPages { .. } => {
                ERROR_NOT_ENOUGH_MEMORY
            }
            PeKernelError::NotSupported => ERROR_NOT_SUPPORTED,
            _ => ERROR_NOACCESS,
        }
    }

    fn services(&mut self) -> WinResult<&mut dyn HostServices> {
        // SAFETY: the raw pointer is installed for the synchronous duration
        // of one user run and cleared before the host is used again. Syscalls
        // are serialized on one CPU.
        let host = unsafe { &mut *self.host };
        host.win32_host().ok_or(ERROR_NOT_SUPPORTED)
    }
}

impl GuestBackend for GuestAdapter<'_> {
    fn read(&mut self, va: u64, out: &mut [u8]) -> WinResult<()> {
        self.validate_read(va, out.len() as u64)?;
        self.pages
            .read(va, out)
            .map_err(|_| ERROR_NOACCESS)
    }

    fn write(&mut self, va: u64, data: &[u8]) -> WinResult<()> {
        self.validate_write(va, data.len() as u64)?;
        self.pages
            .write_user(va, data)
            .map_err(|_| ERROR_NOACCESS)
    }

    fn validate_read(&mut self, va: u64, len: u64) -> WinResult<()> {
        if len == 0 {
            return Ok(());
        }
        if va == 0
            || !buffer_is_user_accessible(self.regions, va, len)
            || !self.pages.covers(va, len)
        {
            return Err(ERROR_NOACCESS);
        }
        Ok(())
    }

    fn validate_write(&mut self, va: u64, len: u64) -> WinResult<()> {
        if len == 0 {
            return Ok(());
        }
        if va == 0
            || !buffer_is_user_writable(self.regions, va, len)
            || !self.pages.writable_covers(va, len)
        {
            return Err(ERROR_NOACCESS);
        }
        Ok(())
    }

    fn map_zeroed_pages(&mut self, va: u64, len: u64, writable: bool) -> WinResult<()> {
        if len == 0 {
            return Ok(());
        }
        if va & (PAGE_SIZE - 1) != 0 || len & (PAGE_SIZE - 1) != 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let end = va.checked_add(len).ok_or(ERROR_INVALID_ADDRESS)?;
        if va < HEAP_BASE || end > HEAP_END {
            return Err(ERROR_INVALID_ADDRESS);
        }

        // Register the guest heap window once, lazily. All page writes still
        // require a backing entry in PageMap.
        if !buffer_is_user_writable(self.regions, HEAP_BASE, HEAP_SIZE) {
            let range = UserRange::new(HEAP_BASE, HEAP_END).ok_or(ERROR_INVALID_ADDRESS)?;
            if self.regions.len() >= MAX_USER_REGIONS {
                return Err(ERROR_NOT_ENOUGH_MEMORY);
            }
            // SAFETY: see `services`.
            let host = unsafe { &mut *self.host };
            host.register_user_range(range, UserAccess::ReadWrite)
                .map_err(Self::map_error)?;
            self.regions
                .push(UserRegion::writable(range))
                .map_err(Self::map_error)?;
        }

        let flags = if writable {
            UserPageFlags::READ_WRITE
        } else {
            UserPageFlags::READ_ONLY
        };
        let mut page = va;
        while page < end {
            if self.pages.find(page).is_none() {
                // SAFETY: see `services`.
                let host = unsafe { &mut *self.host };
                let pa = host
                    .commit_user_page(page, flags)
                    .map_err(Self::map_error)?;
                if pa & !PAGE_ADDR_MASK != 0 {
                    return Err(ERROR_NOACCESS);
                }
                match host.translate_user(page) {
                    Some(mapped) if mapped & PAGE_ADDR_MASK == pa => {}
                    _ => return Err(ERROR_NOACCESS),
                }
                self.pages
                    .insert(page, pa, writable)
                    .map_err(Self::map_error)?;
            }
            page = page.checked_add(PAGE_SIZE).ok_or(ERROR_INVALID_ADDRESS)?;
        }
        Ok(())
    }

    fn console_write(&mut self, _stream: ConsoleStream, bytes: &[u8]) -> WinResult<()> {
        let sink = self.console.ok_or(ERROR_NOT_SUPPORTED)?;
        sink(bytes);
        Ok(())
    }

    fn set_last_error(&mut self, code: u32) {
        crate::syscall::set_last_error(code);
    }

    fn last_error(&self) -> u32 {
        crate::syscall::get_last_error()
    }

    fn request_exit(&mut self, code: u32) {
        self.exit_code = Some(code);
    }

    fn take_exit_code(&mut self) -> Option<u32> {
        self.exit_code.take()
    }

    fn api_thunk_address(&self, id: u16) -> u64 {
        if id as usize >= rustos_win_runtime::API_SPECS.len() {
            0
        } else {
            thunks::api_thunk_address(self.thunk_base, id)
        }
    }

    fn export_address(&mut self, function: rustos_win_runtime::ApiFunction) -> Option<u64> {
        if function == rustos_win_runtime::ApiFunction::UserDispatchMessageW {
            Some(thunks::dispatch_message_w_address(self.thunk_base))
        } else {
            None
        }
    }

    fn legacy_export_address(&mut self, module: &str, name: &str) -> Option<u64> {
        thunks::legacy_export_address(module.as_bytes(), name.as_bytes(), self.thunk_base)
    }

    fn open_guest_file(
        &mut self,
        path: &str,
        desired_access: u32,
        disposition: u32,
    ) -> WinResult<u32> {
        self.services()?
            .file_open(path, desired_access, disposition)
    }

    fn read_guest_file(
        &mut self,
        fd: u32,
        offset: u64,
        out: &mut [u8],
    ) -> WinResult<usize> {
        self.services()?.file_read(fd, offset, out)
    }

    fn write_guest_file(
        &mut self,
        fd: u32,
        offset: u64,
        data: &[u8],
    ) -> WinResult<usize> {
        self.services()?.file_write(fd, offset, data)
    }

    fn guest_file_size(&mut self, fd: u32) -> WinResult<u64> {
        self.services()?.file_size(fd)
    }

    fn close_guest_file(&mut self, fd: u32) -> WinResult<()> {
        self.services()?.file_close(fd)
    }

    fn guest_file_stat(&mut self, path: &str) -> WinResult<HostFileStat> {
        self.services()?.file_stat(path)
    }

    fn current_directory(&mut self, out: &mut [u8]) -> WinResult<usize> {
        self.services()?.current_directory(out)
    }
}
