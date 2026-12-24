//! Safe wrapper around the UEFI system table.

use core::arch::asm;
use core::ptr;

use crate::protocols::SimpleTextOutput;
use crate::status::{efi_error, Status, EFI_INVALID_PARAMETER, EFI_LOAD_ERROR, EFI_NOT_FOUND};
use crate::tables::{BootServices, RuntimeServices, SystemTable};
use crate::types::{
    Char16, PhysAddr, ResetType, EFI_ALLOCATE_ANY_PAGES, EFI_LOADER_DATA, EFI_PAGE_SIZE,
    EFI_RESET_COLD, EFI_RESET_SHUTDOWN,
};

/// Stop the CPU forever.
///
/// Halts in a loop; an interrupt may wake the CPU but execution returns to
/// the loop immediately.
pub fn halt() -> ! {
    loop {
        // SAFETY: HLT is a privileged x86 instruction and we run in ring 0
        // under UEFI. `options(nomem, nostack)` describes its semantics.
        unsafe { asm!("hlt", options(nomem, nostack, preserves_flags)) };
    }
}

/// A handle to the UEFI environment.
///
/// Constructed from the `EFI_SYSTEM_TABLE *` passed to the image entry point:
///
/// ```ignore
/// let uefi = unsafe { Uefi::from_system_table(system_table) };
/// ```
pub struct Uefi {
    system_table: *mut SystemTable,
}

impl Uefi {
    /// Wrap a firmware system table pointer.
    ///
    /// # Safety
    ///
    /// `system_table` must be the valid `EFI_SYSTEM_TABLE *` supplied by the
    /// firmware to the image entry point, and it must stay valid for the
    /// lifetime of the returned value (i.e. until the image exits).
    #[inline]
    pub unsafe fn from_system_table(system_table: *mut SystemTable) -> Self {
        Self { system_table }
    }

    /// The raw firmware system table.
    #[inline]
    pub fn system_table_ptr(&self) -> *mut SystemTable {
        self.system_table
    }

    /// The firmware system table.
    #[inline]
    pub fn system_table(&self) -> &SystemTable {
        // SAFETY: guaranteed by `from_system_table`.
        unsafe { &*self.system_table }
    }

    /// The UEFI Boot Services table.
    #[inline]
    pub fn boot_services(&self) -> &BootServices {
        // SAFETY: firmware always provides a valid Boot Services table.
        unsafe { &*self.system_table().boot_services }
    }

    /// The UEFI Runtime Services table.
    #[inline]
    pub fn runtime_services(&self) -> &RuntimeServices {
        // SAFETY: firmware always provides a valid Runtime Services table.
        unsafe { &*self.system_table().runtime_services }
    }

    /// Allocate `pages` 4 KiB pages of `EfiLoaderData` memory.
    ///
    /// Uses `AllocateAnyPages` and zeroes the returned memory (UEFI does not
    /// guarantee zeroed pages).
    pub fn allocate_pages(&self, pages: usize) -> Result<*mut u8, Status> {
        if pages == 0 {
            return Err(EFI_INVALID_PARAMETER);
        }
        let Some(size) = pages.checked_mul(EFI_PAGE_SIZE) else {
            return Err(EFI_INVALID_PARAMETER);
        };
        let mut address: PhysAddr = 0;
        let status = (self.boot_services().allocate_pages)(
            EFI_ALLOCATE_ANY_PAGES,
            EFI_LOADER_DATA,
            pages,
            &mut address,
        );
        if efi_error(status) {
            return Err(status);
        }
        let memory = address as usize as *mut u8;
        if memory.is_null() {
            return Err(EFI_LOAD_ERROR);
        }
        // SAFETY: the firmware returned `pages` writable pages at `memory`.
        unsafe { ptr::write_bytes(memory, 0, size) };
        Ok(memory)
    }

    /// Free pages previously returned by [`Uefi::allocate_pages`].
    pub fn free_pages(&self, memory: *mut u8, pages: usize) -> Result<(), Status> {
        if memory.is_null() || pages == 0 {
            return Err(EFI_INVALID_PARAMETER);
        }
        let status = (self.boot_services().free_pages)(memory as PhysAddr, pages);
        if efi_error(status) {
            Err(status)
        } else {
            Ok(())
        }
    }

    /// Busy-wait for `microseconds` using the firmware timer.
    pub fn stall(&self, microseconds: usize) -> Result<(), Status> {
        let status = (self.boot_services().stall)(microseconds);
        if efi_error(status) {
            Err(status)
        } else {
            Ok(())
        }
    }

    /// Disable the firmware's 5-minute watchdog timer.
    pub fn disable_watchdog(&self) -> Result<(), Status> {
        let status = (self.boot_services().set_watchdog_timer)(0, 0, 0, ptr::null_mut());
        if efi_error(status) {
            Err(status)
        } else {
            Ok(())
        }
    }

    /// Write a string to the firmware console (`ConOut`), converting to
    /// UCS-2/UTF-16 and translating `\n` to `\r\n`.
    pub fn console_write(&self, text: &str) -> Result<(), Status> {
        let con_out = self.system_table().con_out;
        if con_out.is_null() {
            return Err(EFI_NOT_FOUND);
        }
        let mut buffer = [0u16; 128];
        let mut len = 0usize;
        for ch in text.chars() {
            if ch == '\n' {
                console_push(con_out, &mut buffer, &mut len, b'\r' as Char16)?;
                console_push(con_out, &mut buffer, &mut len, b'\n' as Char16)?;
            } else {
                let mut encoded = [0u16; 2];
                for &unit in ch.encode_utf16(&mut encoded).iter() {
                    console_push(con_out, &mut buffer, &mut len, unit)?;
                }
            }
        }
        console_flush(con_out, &mut buffer, &mut len)
    }

    /// Shut the machine down with `ResetSystem(EfiResetShutdown)`.
    ///
    /// Never returns: halts if the firmware returns from `ResetSystem`.
    pub fn shutdown(&self) -> ! {
        (self.runtime_services().reset_system)(
            EFI_RESET_SHUTDOWN as ResetType,
            0,
            0,
            ptr::null_mut(),
        );
        halt()
    }

    /// Reboot with `ResetSystem(EfiResetCold)`.
    ///
    /// Never returns: halts if the firmware returns from `ResetSystem`.
    pub fn reboot(&self) -> ! {
        (self.runtime_services().reset_system)(EFI_RESET_COLD as ResetType, 0, 0, ptr::null_mut());
        halt()
    }
}

/// Append one UTF-16 unit to the console buffer, flushing when full.
fn console_push(
    con_out: *mut SimpleTextOutput,
    buffer: &mut [u16; 128],
    len: &mut usize,
    unit: Char16,
) -> Result<(), Status> {
    if *len >= buffer.len() - 1 {
        console_flush(con_out, buffer, len)?;
    }
    buffer[*len] = unit;
    *len += 1;
    Ok(())
}

/// NUL-terminate and send the buffered text to `ConOut`.
fn console_flush(
    con_out: *mut SimpleTextOutput,
    buffer: &mut [u16; 128],
    len: &mut usize,
) -> Result<(), Status> {
    if *len == 0 {
        return Ok(());
    }
    buffer[*len] = 0;
    *len = 0;
    // SAFETY: `con_out` is the firmware console protocol and the buffer is a
    // NUL-terminated UCS-2 string that lives for the duration of the call.
    let status = unsafe { ((*con_out).output_string)(con_out, buffer.as_ptr()) };
    if efi_error(status) {
        Err(status)
    } else {
        Ok(())
    }
}
