// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! rustos-boot: a UEFI application that loads and runs an embedded Windows
//! PE32+ executable on bare metal, with a minimal kernel32 shim written in
//! Rust. No Windows, no external crates.
//!
//! Build: `cargo build --release`
//! Run:   `./run.sh` (QEMU + OVMF)

#![no_std]
#![no_main]

/// Print one line to COM1 (CRLF terminated, as UEFI/Windows expects).
macro_rules! sprintln {
    () => {{
        $crate::serial::print(format_args!("\r\n"));
    }};
    ($($arg:tt)*) => {{
        $crate::serial::print(format_args!($($arg)*));
        $crate::serial::print(format_args!("\r\n"));
    }};
}

mod loader;
mod pe;
mod serial;
mod uefi;
mod win32;

use core::panic::PanicInfo;

use uefi::{EfiHandle, SystemTable};

/// The Windows PE32+ demo program, embedded at compile time.
static DEMO_EXE: &[u8] = include_bytes!("../../fixtures/demo.exe");

// The UEFI firmware calls this with a valid SystemTable, so it is not an
// `unsafe fn` from the caller's point of view even though it dereferences the
// raw pointer UEFI hands over.
#[allow(clippy::not_unsafe_ptr_arg_deref)]
#[unsafe(export_name = "efi_main")]
pub extern "efiapi" fn efi_main(
    _image_handle: EfiHandle,
    system_table: *mut SystemTable,
) -> usize {
    serial::init();
    sprintln!("[rustos-boot] RustOS UEFI PE32+ loader (no_std, no external crates)");

    if system_table.is_null() {
        sprintln!("[rustos-boot] FAIL: UEFI SystemTable is null");
        win32::shutdown();
    }
    // SAFETY: UEFI passes a valid SystemTable pointer, which stays valid for
    // the lifetime of the application.
    let st = unsafe { &*system_table };
    if st.hdr.signature != uefi::SYSTEM_TABLE_SIGNATURE {
        sprintln!(
            "[rustos-boot] FAIL: bad SystemTable signature 0x{:x}",
            st.hdr.signature
        );
        win32::shutdown();
    }
    sprintln!(
        "[rustos-boot] SystemTable at {:p}, UEFI revision 0x{:x}",
        system_table,
        st.hdr.revision
    );
    if st.boot_services.is_null() || st.runtime_services.is_null() {
        sprintln!("[rustos-boot] FAIL: UEFI services tables are null");
        win32::shutdown();
    }
    // SAFETY: checked non-null above; UEFI keeps both tables alive.
    let boot = unsafe { &*st.boot_services };
    let runtime = unsafe { &*st.runtime_services };

    // The loader is short-lived; make sure OVMF's watchdog cannot fire.
    let _ = (boot.set_watchdog_timer)(0, 0, 0, core::ptr::null());

    // `ExitProcess` and the final shutdown need ResetSystem long after this
    // function's locals are gone, so hand its address to the shim.
    win32::init(runtime.reset_system as usize);

    sprintln!(
        "[rustos-boot] embedded demo.exe: {} bytes",
        DEMO_EXE.len()
    );
    let image = match pe::PeImage::parse(DEMO_EXE) {
        Ok(image) => image,
        Err(error) => {
            sprintln!("[rustos-boot] FAIL: invalid PE image: {error}");
            win32::shutdown();
        }
    };
    sprintln!(
        "[rustos-boot] PE32+ x86-64: ImageBase 0x{:x}, entry RVA 0x{:x}, SizeOfImage 0x{:x}, SizeOfHeaders 0x{:x}",
        image.image_base,
        image.entry_rva,
        image.size_of_image,
        image.size_of_headers
    );
    sprintln!(
        "[rustos-boot] {} section(s), SectionAlignment 0x{:x}, FileAlignment 0x{:x}, subsystem {}, DllCharacteristics 0x{:x}",
        image.sections().len(),
        image.section_alignment,
        image.file_alignment,
        image.subsystem,
        image.dll_characteristics
    );
    let reloc = image.dir(pe::DIR_BASERELOC);
    sprintln!(
        "[rustos-boot] import directory RVA 0x{:x} (size 0x{:x}), base relocation directory RVA 0x{:x} (size 0x{:x})",
        image.dir(pe::DIR_IMPORT).rva,
        image.dir(pe::DIR_IMPORT).size,
        reloc.rva,
        reloc.size
    );

    match loader::run(&image, boot) {
        Ok(loader::Outcome::EntryReturned(code)) => {
            sprintln!("[rustos-boot] PE entry point returned {code}");
            sprintln!("[rustos-boot] RESULT: SUCCESS (exit code {code})");
        }
        Err(error) => {
            sprintln!("[rustos-boot] FAIL: {error}");
            sprintln!("[rustos-boot] RESULT: FAILURE");
        }
    }
    win32::shutdown();
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    match info.location() {
        Some(location) => sprintln!(
            "[rustos-boot] PANIC at {}:{}: {}",
            location.file(),
            location.line(),
            info.message()
        ),
        None => sprintln!("[rustos-boot] PANIC: {}", info.message()),
    }
    win32::shutdown()
}
