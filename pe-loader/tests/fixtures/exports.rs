//! Real PE32+ console fixture exporting a function and data symbol.
//!
//! The symbols exercise the loader's export-directory parser against a
//! linker-generated export table (named entries with distinct ordinals and a
//! data export), not a hand-built synthetic header.

#![no_std]
#![no_main]

use core::panic::PanicInfo;

/// Exported function, ordinal 1.
#[no_mangle]
pub extern "win64" fn rustos_exported_fn() -> u32 {
    7
}

/// Exported read-only data symbol, ordinal 7.
#[no_mangle]
pub static RUSTOS_EXPORTED_DATA: u32 = 0x1234_5678;

/// PE entry point used only to satisfy the linker.
#[no_mangle]
pub extern "win64" fn rustos_exports_entry() -> u32 {
    0
}

#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
