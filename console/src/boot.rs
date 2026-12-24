//! Leaving UEFI Boot Services.
//!
//! [`exit_boot_services`] grabs a fresh memory map, disables the firmware
//! watchdog and calls `ExitBootServices`, retrying with a refreshed map key if
//! the firmware reports that the map changed underneath us. After it returns
//! `Ok`, no Boot Services call is legal any more - the framebuffer, serial
//! port and i8042 keep working because they are plain memory / I/O ports.

use core::ptr;

use crate::uefi::{
    is_error, BootServices, Handle, MemoryDescriptor, Status, EFI_BUFFER_TOO_SMALL,
    EFI_INVALID_PARAMETER, EFI_LOADER_DATA, EFI_LOAD_ERROR, EFI_SUCCESS,
};

/// Details of the memory map captured on the successful exit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExitInfo {
    /// Size of the memory map in bytes.
    pub memory_map_len: usize,
    /// Stride between descriptors.
    pub descriptor_size: usize,
    /// Descriptor version reported by the firmware.
    pub descriptor_version: u32,
}

/// Space for the firmware memory map (OVMF on q35 needs a few KiB).
const MAP_CAPACITY: usize = 64 * 1024;

#[repr(C, align(8))]
struct MemoryMapBuffer([u8; MAP_CAPACITY]);

static mut MEMORY_MAP_BUFFER: MemoryMapBuffer = MemoryMapBuffer([0; MAP_CAPACITY]);

fn map_ptr() -> *mut MemoryDescriptor {
    // `addr_of_mut!` avoids creating a reference to a `static mut`.
    // SAFETY: single-threaded UEFI application; the buffer is only used by
    // `exit_boot_services`, which is called once during boot.
    unsafe { core::ptr::addr_of_mut!(MEMORY_MAP_BUFFER.0) as *mut MemoryDescriptor }
}

/// Turn off the firmware's 5-minute watchdog. Returns the `EFI_STATUS`.
///
/// # Safety
///
/// `boot_services` must be valid and this must run before
/// `ExitBootServices`.
pub unsafe fn disable_watchdog(boot_services: *mut BootServices) -> Status {
    if boot_services.is_null() {
        return crate::uefi::EFI_NOT_FOUND;
    }
    // SAFETY: caller guarantees a valid Boot Services table.
    let bs = unsafe { &*boot_services };
    (bs.set_watchdog_timer)(0, 0, 0, ptr::null_mut())
}

/// Allocate `size` bytes of `EfiLoaderData` pool memory through Boot Services.
///
/// Pool memory stays mapped and usable after `ExitBootServices`; the caller
/// owns it (there is no `free_pool` wrapper on purpose - consoles and kernel
/// structures live for the rest of the machine's life).
///
/// # Safety
///
/// `boot_services` must be valid and this must run before
/// `ExitBootServices`.
pub unsafe fn allocate_pool(
    boot_services: *mut BootServices,
    size: usize,
) -> Result<*mut u8, Status> {
    if boot_services.is_null() || size == 0 {
        return Err(EFI_INVALID_PARAMETER);
    }
    let mut memory: *mut core::ffi::c_void = ptr::null_mut();
    // SAFETY: caller guarantees a valid Boot Services table.
    let status = unsafe { ((*boot_services).allocate_pool)(EFI_LOADER_DATA, size, &mut memory) };
    if is_error(status) {
        return Err(status);
    }
    if memory.is_null() {
        return Err(EFI_LOAD_ERROR);
    }
    Ok(memory as *mut u8)
}

/// Capture the memory map and call `ExitBootServices`.
///
/// # Safety
///
/// `boot_services` must be valid, `image` must be the handle passed to
/// `efi_main`, and no Boot Services call may happen after this returns `Ok`.
pub unsafe fn exit_boot_services(
    image: Handle,
    boot_services: *mut BootServices,
) -> Result<ExitInfo, Status> {
    if boot_services.is_null() {
        return Err(crate::uefi::EFI_NOT_FOUND);
    }
    // SAFETY: caller guarantees a valid Boot Services table.
    let bs = unsafe { &*boot_services };
    let map = map_ptr();
    let mut last_status = crate::uefi::EFI_LOAD_ERROR;

    // The firmware may change the map between GetMemoryMap and
    // ExitBootServices; retry with a fresh key a bounded number of times.
    for _ in 0..8 {
        let mut size = MAP_CAPACITY;
        let mut map_key = 0usize;
        let mut descriptor_size = 0usize;
        let mut descriptor_version = 0u32;
        let status = (bs.get_memory_map)(
            &mut size,
            map,
            &mut map_key,
            &mut descriptor_size,
            &mut descriptor_version,
        );
        if status != EFI_SUCCESS {
            last_status = status;
            if status == EFI_BUFFER_TOO_SMALL && size > MAP_CAPACITY {
                return Err(status);
            }
            continue;
        }
        let status = (bs.exit_boot_services)(image, map_key);
        if status == EFI_SUCCESS {
            return Ok(ExitInfo {
                memory_map_len: size,
                descriptor_size,
                descriptor_version,
            });
        }
        last_status = status;
    }
    Err(last_status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_info_is_copy() {
        let info = ExitInfo {
            memory_map_len: 4096,
            descriptor_size: 48,
            descriptor_version: 1,
        };
        let copy = info;
        assert_eq!(info, copy);
    }
}
