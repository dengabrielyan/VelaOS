//! UEFI selftest for `rustos-uefi-hal`.
//!
//! Prints to COM1, allocates two pages, checks they are zeroed, writes and
//! verifies a marker over the whole allocation, frees the pages and shuts the
//! machine down through `ResetSystem(EfiResetShutdown)`.

#![no_std]
#![no_main]

use core::panic::PanicInfo;

use rustos_uefi_hal::{
    com1, halt, serial_println, tables::SystemTable, types::Handle, Status, Uefi, EFI_PAGE_SIZE,
};

const TEST_PAGES: usize = 2;
const MARKER: u8 = 0xA5;

// This is the firmware entry point: the UEFI loader guarantees that
// `system_table` is valid, so the function itself must stay safe to call.
#[allow(clippy::not_unsafe_ptr_arg_deref)]
#[export_name = "efi_main"]
pub extern "efiapi" fn efi_main(_image: Handle, system_table: *mut SystemTable) -> Status {
    com1().init();
    serial_println!("UEFI-HAL selftest: start");

    // SAFETY: the firmware passes its valid system table to the entry point.
    let uefi = unsafe { Uefi::from_system_table(system_table) };

    let mut passed = true;

    match uefi.allocate_pages(TEST_PAGES) {
        Ok(memory) => {
            serial_println!("AllocatePages({} pages) -> {:p}", TEST_PAGES, memory);
            let size = TEST_PAGES * EFI_PAGE_SIZE;

            let mut zeroed = true;
            for offset in 0..size {
                // SAFETY: `memory` points to `size` allocated bytes.
                if unsafe { memory.add(offset).read() } != 0 {
                    zeroed = false;
                    break;
                }
            }
            serial_println!("fresh pages zeroed: {}", zeroed);

            for offset in 0..size {
                // SAFETY: `memory` points to `size` allocated bytes.
                unsafe { memory.add(offset).write(MARKER) };
            }
            let mut verified = true;
            for offset in 0..size {
                // SAFETY: `memory` points to `size` allocated bytes.
                if unsafe { memory.add(offset).read() } != MARKER {
                    verified = false;
                    break;
                }
            }

            let last = size - 1;
            // SAFETY: page starts and the final byte are inside the allocation.
            unsafe {
                memory.write(0x11);
                memory.add(EFI_PAGE_SIZE).write(0x22);
                memory.add(last).write(0x33);
            }
            // SAFETY: same addresses as above.
            let boundaries = unsafe {
                memory.read() == 0x11
                    && memory.add(EFI_PAGE_SIZE).read() == 0x22
                    && memory.add(last).read() == 0x33
            };

            serial_println!("marker verified over {} bytes: {}", size, verified);
            serial_println!("page-boundary markers: {}", boundaries);

            match uefi.free_pages(memory, TEST_PAGES) {
                Ok(()) => serial_println!("FreePages: ok"),
                Err(status) => {
                    serial_println!("FreePages failed: {:#x}", status);
                    passed = false;
                }
            }

            passed &= zeroed && verified && boundaries;
        }
        Err(status) => {
            serial_println!("AllocatePages failed: {:#x}", status);
            passed = false;
        }
    }

    let _ = uefi.stall(10_000);

    if passed {
        serial_println!("UEFI-HAL OK");
    } else {
        serial_println!("UEFI-HAL FAIL");
    }

    serial_println!("shutdown via ResetSystem(EfiResetShutdown)");
    uefi.shutdown()
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    serial_println!("PANIC: {}", info);
    halt()
}
