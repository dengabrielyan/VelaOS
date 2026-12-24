//! `rustos-uefi-hal` — raw UEFI support for `x86_64-unknown-uefi`.
//!
//! The crate is `no_std` and has no external dependencies. It provides:
//!
//! * `#[repr(C)]` definitions of the UEFI system table, Boot Services and
//!   Runtime Services with compile-time offset checks;
//! * EFI status codes, memory/allocate/reset constants and protocol GUIDs;
//! * a safe [`Uefi`] wrapper around the system table (page allocation,
//!   stalling, watchdog control, console output, shutdown/reboot);
//! * a COM1 (16550) serial driver.
//!
//! The entry point of a UEFI image must still be written by the application:
//!
//! ```ignore
//! #[export_name = "efi_main"]
//! pub extern "efiapi" fn efi_main(
//!     _image: rustos_uefi_hal::Handle,
//!     system_table: *mut rustos_uefi_hal::SystemTable,
//! ) -> rustos_uefi_hal::Status {
//!     let uefi = unsafe { rustos_uefi_hal::Uefi::from_system_table(system_table) };
//!     // ...
//!     uefi.shutdown()
//! }
//! ```

#![no_std]
#![deny(unsafe_op_in_unsafe_fn)]

// The test harness needs std even though the library itself is no_std.
#[cfg(test)]
extern crate std;

pub mod protocols;
pub mod serial;
pub mod status;
pub mod tables;
pub mod types;
pub mod uefi;

pub use protocols::{
    FileProtocol, LoadedImage, SimpleFileSystem, SimpleTextInput, SimpleTextOutput,
    SimpleTextOutputMode,
};
pub use serial::{com1, Serial};
pub use status::*;
pub use tables::{BootServices, ConfigurationTable, RuntimeServices, SystemTable, TableHeader};
pub use types::{
    AllocateType, Boolean, Char16, Guid, Handle, MemoryDescriptor, MemoryType, PhysAddr, ResetType,
    Tpl, Uintn, VirtualAddr, EFI_PAGE_SIZE,
};
pub use uefi::{halt, Uefi};
