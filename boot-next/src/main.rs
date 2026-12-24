// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

#![no_std]
#![no_main]

//! rustos-bootmenu-next: the second-generation UEFI boot manager.
//!
//! Shows a menu on both the UEFI console (ConOut) and COM1, counts down for
//! five seconds, and chain-loads either the real RustOS kernel
//! (`\EFI\RustOS\kernel.efi`, the default) or the M0 PE demo
//! (`\EFI\RustOS\rustos-boot.efi`, the fallback) from the same volume.
//! Entries [3] and [4] reset the machine through Runtime Services.

mod loader;
mod serial;
mod uefi;

use core::arch::asm;
use core::panic::PanicInfo;

use uefi::{
    BootServices, EFI_LOAD_ERROR, EFI_RESET_SHUTDOWN, EFI_RESET_WARM, EFI_SUCCESS, EfiHandle,
    EfiStatus, InputKey, SystemTable, is_error,
};

/// Payload paths relative to the root of the boot volume.
const KERNEL_PATH: &str = "\\EFI\\RustOS\\kernel.efi";
const M0_PATH: &str = "\\EFI\\RustOS\\rustos-boot.efi";
const COUNTDOWN_SECONDS: u32 = 5;
/// Poll interval for both the UART and the countdown (10 ms).
const POLL_INTERVAL_US: usize = 10_000;
const TICKS_PER_SECOND: u32 = 1_000_000 / POLL_INTERVAL_US as u32;

const MENU: &str = "\nRustOS Boot Manager (next)\n\
                    [1] Boot RustOS Kernel (\\EFI\\RustOS\\kernel.efi)  [default]\n\
                    [2] Boot M0 PE demo (\\EFI\\RustOS\\rustos-boot.efi)\n\
                    [3] Reboot\n\
                    [4] Shut down\n";

enum Choice {
    Kernel,
    M0,
    Reboot,
    Shutdown,
}

#[unsafe(export_name = "efi_main")]
// The firmware entry point is inherently a raw-pointer ABI; validation of the
// pointer happens below (null check) before the first dereference.
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub extern "efiapi" fn efi_main(
    image_handle: EfiHandle,
    system_table: *mut SystemTable,
) -> EfiStatus {
    serial::init();

    if system_table.is_null() {
        serial::write_str("rustos-bootmenu: FATAL: null system table\n");
        return EFI_LOAD_ERROR;
    }
    // SAFETY: the firmware passes a valid EFI_SYSTEM_TABLE to the entry point.
    let st = unsafe { &*system_table };
    if st.boot_services.is_null() {
        serial::write_str("rustos-bootmenu: FATAL: no boot services\n");
        return EFI_LOAD_ERROR;
    }
    // SAFETY: BootServices is valid until ExitBootServices, which we never call.
    let boot = unsafe { &*st.boot_services };

    console(st, MENU);

    match countdown(st, boot) {
        Choice::Kernel => boot_kernel(st, boot, image_handle),
        Choice::M0 => boot_m0(st, boot, image_handle),
        Choice::Reboot => reset_system(st, EFI_RESET_WARM),
        Choice::Shutdown => reset_system(st, EFI_RESET_SHUTDOWN),
    }
}

/// Wait up to five seconds for a choice; [1] on timeout.
fn countdown(st: &SystemTable, boot: &BootServices) -> Choice {
    let total_ticks = COUNTDOWN_SECONDS * TICKS_PER_SECOND;
    let mut last_shown = u32::MAX;

    for tick in 0..total_ticks {
        if let Some(key) = poll_key(st) {
            match key {
                0x31 | 0x0d | 0x0a => {
                    // '1' or Enter -> kernel (default)
                    console(st, "\n");
                    return Choice::Kernel;
                }
                0x32 => {
                    // '2' -> M0 PE demo
                    console(st, "\n");
                    return Choice::M0;
                }
                0x33 => {
                    // '3' -> reboot
                    console(st, "\n");
                    return Choice::Reboot;
                }
                0x34 => {
                    // '4' -> shut down
                    console(st, "\n");
                    return Choice::Shutdown;
                }
                _ => {}
            }
        }

        let remaining = (total_ticks - tick).div_ceil(TICKS_PER_SECOND);
        if remaining != last_shown {
            last_shown = remaining;
            print_countdown(st, remaining);
        }

        // SAFETY: Stall is a plain boot service call.
        unsafe {
            (boot.stall)(POLL_INTERVAL_US);
        }
    }

    console(st, "\nBooting [1] RustOS kernel ...\n");
    Choice::Kernel
}

/// Read a key from COM1 first; OVMF's terminal driver may already have moved
/// the byte into the UEFI console input queue, so ConIn is checked as well.
fn poll_key(st: &SystemTable) -> Option<u16> {
    if let Some(byte) = serial::try_read_byte() {
        return Some(byte as u16);
    }

    let con_in = st.con_in;
    if !con_in.is_null() {
        let mut key = InputKey {
            scan_code: 0,
            unicode_char: 0,
        };
        // SAFETY: con_in is a valid Simple Text Input protocol; ReadKeyStroke
        // is non-blocking and returns EFI_NOT_READY when no key is queued.
        let status = unsafe { ((*con_in).read_key_stroke)(con_in, &mut key) };
        if status == EFI_SUCCESS && key.unicode_char != 0 {
            return Some(key.unicode_char);
        }
    }
    None
}

fn print_countdown(st: &SystemTable, seconds: u32) {
    // One complete line per update: ConOut mirrors to the same serial port
    // under OVMF, and an identical `\r`-prefixed copy simply overwrites this
    // one instead of interleaving with it.
    let mut line = Line::new();
    line.push_str("\rBooting [1] in ");
    line.push_u32(seconds);
    line.push_str("s (press 1/2/3/4 or Enter) ...");
    console(st, line.as_str());
}

/// Load and start one payload, printing a clear error on failure.
fn boot_entry(
    st: &SystemTable,
    boot: &BootServices,
    image_handle: EfiHandle,
    path: &str,
    label: &str,
) -> Result<(), EfiStatus> {
    let mut line = Line::new();
    line.push_str("\nLoading ");
    line.push_str(label);
    line.push_str(" (");
    line.push_str(path);
    line.push_str(") ...\n");
    console(st, line.as_str());

    // SAFETY: boot services are live and image_handle is this image.
    match unsafe { loader::load_and_start(boot, image_handle, path) } {
        Ok(()) => {
            console(st, "Payload returned successfully.\n");
            Ok(())
        }
        Err(error) => {
            let mut line = Line::new();
            line.push_str("ERROR: cannot boot ");
            line.push_str(label);
            line.push_str(": ");
            line.push_str(error.stage);
            line.push_str(" failed, status=0x");
            line.push_hex(error.status as u64);
            line.push_str("\n");
            console(st, line.as_str());
            if is_error(error.status) {
                Err(error.status)
            } else {
                Err(EFI_LOAD_ERROR)
            }
        }
    }
}

/// Default entry [1]: the real RustOS kernel. If it cannot be loaded or
/// started, report it and fall back to the working M0 demo instead of
/// crashing.
fn boot_kernel(st: &SystemTable, boot: &BootServices, image_handle: EfiHandle) -> EfiStatus {
    match boot_entry(st, boot, image_handle, KERNEL_PATH, "RustOS kernel") {
        Ok(()) => EFI_SUCCESS,
        Err(kernel_status) => {
            console(
                st,
                "Kernel boot failed; falling back to the M0 PE demo [2] ...\n",
            );
            match boot_entry(st, boot, image_handle, M0_PATH, "M0 PE demo") {
                Ok(()) => EFI_SUCCESS,
                Err(m0_status) => {
                    let mut line = Line::new();
                    line.push_str("ERROR: M0 fallback also failed, status=0x");
                    line.push_hex(m0_status as u64);
                    line.push_str(" (kernel status=0x");
                    line.push_hex(kernel_status as u64);
                    line.push_str(")\nReturning to firmware.\n");
                    console(st, line.as_str());
                    m0_status
                }
            }
        }
    }
}

/// Explicit M0 entry [2].
fn boot_m0(st: &SystemTable, boot: &BootServices, image_handle: EfiHandle) -> EfiStatus {
    match boot_entry(st, boot, image_handle, M0_PATH, "M0 PE demo") {
        Ok(()) => EFI_SUCCESS,
        Err(status) => {
            console(st, "Returning to firmware.\n");
            status
        }
    }
}

/// Reset or power off through Runtime Services. Does not return on success.
fn reset_system(st: &SystemTable, reset_type: u32) -> ! {
    let runtime = st.runtime_services;
    if !runtime.is_null() {
        // SAFETY: RuntimeServices is valid for the lifetime of the image.
        unsafe {
            let reset = (*runtime).reset_system;
            reset(reset_type, EFI_SUCCESS, 0, core::ptr::null_mut());
        }
    }
    console(st, "ResetSystem returned; halting.\n");
    halt()
}

/// Write text to COM1 and to the UEFI console.
fn console(st: &SystemTable, text: &str) {
    serial::write_str(text);
    // SAFETY: con_out is null or a valid Simple Text Output protocol.
    unsafe {
        uefi::conout_write(st.con_out, text);
    }
}

/// Tiny fixed-buffer ASCII formatter (no allocation, no `core::fmt` machinery).
struct Line {
    buf: [u8; 160],
    len: usize,
}

impl Line {
    fn new() -> Self {
        Self {
            buf: [0; 160],
            len: 0,
        }
    }

    fn push_str(&mut self, text: &str) {
        for byte in text.bytes() {
            if self.len < self.buf.len() {
                self.buf[self.len] = byte;
                self.len += 1;
            }
        }
    }

    fn push_u32(&mut self, mut value: u32) {
        let mut digits = [0u8; 10];
        let mut index = digits.len();
        if value == 0 {
            index -= 1;
            digits[index] = b'0';
        }
        while value > 0 {
            index -= 1;
            digits[index] = b'0' + (value % 10) as u8;
            value /= 10;
        }
        for &digit in &digits[index..] {
            if self.len < self.buf.len() {
                self.buf[self.len] = digit;
                self.len += 1;
            }
        }
    }

    fn push_hex(&mut self, value: u64) {
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        for shift in (0..16).rev() {
            let digit = HEX[((value >> (shift * 4)) & 0xf) as usize];
            if self.len < self.buf.len() {
                self.buf[self.len] = digit;
                self.len += 1;
            }
        }
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
}

fn halt() -> ! {
    loop {
        // SAFETY: hlt is always valid in ring 0.
        unsafe {
            asm!("hlt");
        }
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    serial::init();
    serial::write_str("PANIC in rustos-bootmenu\n");
    halt()
}
