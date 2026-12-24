// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! `rustos-pe-kernel`: run a Windows PE32+ at CPL3 inside a host kernel,
//! without owning the host's GDT, TSS, IDT, page tables or heap.
//!
//! The service maps the PE into user pages supplied by the host, patches its
//! `kernel32.dll` imports to user-mode thunks, routes `int 0x80` through the
//! single IDT the host already installed, validates user pointers and returns
//! to the host continuation when the PE calls `ExitProcess`.
//!
//! The host kernel keeps ownership of:
//!
//! * one GDT and TSS (the service receives the ring 3 selectors and uses
//!   `TSS.rsp0` for privilege transitions),
//! * one IDT (the service only hands over the `int 0x80` gate target),
//! * one page-table root and its frame allocator,
//! * the console and the continuation after the PE exits.
//!
//! No external crates are used; the only dependency is the sibling
//! `rustos-pe-loader` (a `no_std` PE parser) through a path dependency.
//!
//! See `README.md` for the ABI, the host trait, integration steps and
//! limitations.

#![cfg_attr(not(test), no_std)]
#![deny(unsafe_op_in_unsafe_fn)]

mod cell;

pub mod error;
pub mod host;
pub mod imports;
pub mod memory;
pub mod pe_map;
pub mod syscall;
pub mod thunks;
pub mod usermode;
mod win32;

#[cfg(test)]
mod test_support;

pub use error::PeKernelError;
pub use host::{
    ConsoleSink, PeKernelHost, Ring3Setup, SyscallEntry, SyscallEntryFn, UserAccess, UserPageFlags,
};
pub use imports::{
    inspect_imports, ImportIssue, ImportIssueKind, ImportReport, MAX_IMPORT_ISSUES,
};
pub use memory::{PageMap, UserRange, PAGE_SIZE};
pub use pe_map::{prepare_image, PeRunConfig, Prepared, PreparedImage};
pub use syscall::{RegionTable, UserRegion};
pub use usermode::{terminate_user, ExitReason, SYSCALL_VECTOR};
pub use rustos_win_runtime as win32_runtime;

/// Load a compatible Windows console application through the host VM.
pub fn run_program(host: &mut dyn PeKernelHost, image: &[u8]) -> Result<u32, PeKernelError> {
    let parameters = default_launch_parameters();
    run_program_with_config_and_parameters(host, image, &PeRunConfig::DEFAULT, &parameters)
}

/// Legacy API for the standalone harness.
///
/// Returns `Ok(exit_code)` when the PE called `ExitProcess`, or
/// [`PeKernelError::UserFault`] when it faulted in ring 3.
pub fn run_demo(host: &mut dyn PeKernelHost, image: &[u8]) -> Result<u32, PeKernelError> {
    run_program(host, image)
}

/// Default launch parameters for the legacy embedded program path.
pub const fn default_launch_parameters() -> rustos_win_runtime::LaunchParameters<'static> {
    rustos_win_runtime::LaunchParameters {
        executable_path: "program.exe",
        command_line: "program.exe",
        environment: &[],
    }
}

/// Run one PE with explicit Win32 arguments and environment.
pub fn run_program_with_parameters(
    host: &mut dyn PeKernelHost,
    image: &[u8],
    parameters: &rustos_win_runtime::LaunchParameters<'_>,
) -> Result<u32, PeKernelError> {
    run_program_with_config_and_parameters(
        host,
        image,
        &PeRunConfig::DEFAULT,
        parameters,
    )
}

/// Run `image` as a ring 3 PE at the addresses in `config`.
///
/// The host must provide the descriptors, IDT and address space; see
/// [`PeKernelHost`]. This function maps the image, thunks and stack, installs
/// the syscall route, enters CPL3 and returns after `ExitProcess`.
///
/// The service keeps per-run state in statics and processes one PE at a time;
/// do not call it concurrently or recursively.
pub fn run_demo_with_config(
    host: &mut dyn PeKernelHost,
    image: &[u8],
    config: &PeRunConfig,
) -> Result<u32, PeKernelError> {
    let parameters = default_launch_parameters();
    run_program_with_config_and_parameters(host, image, config, &parameters)
}

/// Clear guest window state while preserving the host's screen geometry.
fn reset_win_gui_process() {
    // `on_process_exit` replaces the complete WindowServer, including the
    // screen dimensions configured by the host. Preserve the host geometry
    // while dropping all guest windows, queues, timers and resources.
    let (width, height) = rustos_win_gui::server::with(|s| (s.screen_w, s.screen_h));
    rustos_win_gui::api::on_process_exit();
    rustos_win_gui::api::set_screen_size(width, height);
}

/// Run `image` with explicit layout and Win32 launch parameters.
pub fn run_program_with_config_and_parameters(
    host: &mut dyn PeKernelHost,
    image: &[u8],
    config: &PeRunConfig,
    parameters: &rustos_win_runtime::LaunchParameters<'_>,
) -> Result<u32, PeKernelError> {
    reset_win_gui_process();
    let prepared = prepare_image(host, image, config)?;

    let setup = host.prepare_ring3_entry()?;
    setup.validate()?;

    host.install_syscall_gate(SyscallEntry {
        vector: usermode::SYSCALL_VECTOR,
        handler: usermode::syscall_entry(),
    })
    .map_err(|_| PeKernelError::SyscallGateFailed)?;

    syscall::begin(host.console_sink(), prepared.regions, prepared.pages);
    // The erased lifetime is valid only for this synchronous run: syscalls
    // use the pointer while ring 3 executes, `clear_win32_host` drops it
    // before any host method is called again, and `host` is not accessed
    // concurrently.
    let raw_host = host as *mut dyn PeKernelHost;
    let host_ptr: *mut (dyn PeKernelHost + 'static) =
        unsafe { core::mem::transmute(raw_host) };
    if let Err(error) = syscall::configure_win32(
        host_ptr,
        config.image_base,
        config.thunk_base,
        prepared.imported_modules,
        parameters,
    ) {
        syscall::end();
        reset_win_gui_process();
        return Err(error);
    }
    let _ = usermode::take_exit_reason();
    // SAFETY: the host set up its GDT/TSS/IDT and page tables, mapped the user
    // pages, installed the syscall gate and points TSS.rsp0 at a valid stack.
    // We are single-threaded and hold no locks.
    let raw = unsafe {
        usermode::enter_user(
            prepared.info.entry,
            prepared.info.stack_top - pe_map::ENTRY_STACK_BYTES,
            setup.user_code_selector,
            setup.user_data_selector,
            setup.user_rflags,
        )
    };
    syscall::clear_win32_host();
    syscall::end();
    reset_win_gui_process();
    match usermode::take_exit_reason() {
        ExitReason::Process(code) => {
            host.process_exited(code as u32);
            Ok(code as u32)
        }
        ExitReason::Fault(vector) => Err(PeKernelError::UserFault { vector }),
        // The exit trampoline always records a reason first.
        ExitReason::None => Err(PeKernelError::UserFault {
            vector: raw.unsigned_abs(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::MockHost;
    use rustos_pe_loader::PeError;

    const DEMO: &[u8] = include_bytes!("../../fixtures/demo.exe");

    fn valid_setup() -> Ring3Setup {
        Ring3Setup {
            user_code_selector: 0x23,
            user_data_selector: 0x1B,
            user_rflags: 0x202,
            kernel_stack_top: 0x8000,
        }
    }

    #[test]
    fn ring3_setup_validation_accepts_a_normal_setup() {
        assert_eq!(valid_setup().validate(), Ok(()));
    }

    #[test]
    fn ring3_setup_validation_rejects_bad_selectors() {
        let mut setup = valid_setup();
        setup.user_code_selector = 0x20; // RPL 0
        assert_eq!(setup.validate(), Err(PeKernelError::InvalidRing3Setup));

        let mut setup = valid_setup();
        setup.user_data_selector = 0x1B | 4; // LDT selector
        assert_eq!(setup.validate(), Err(PeKernelError::InvalidRing3Setup));

        let mut setup = valid_setup();
        setup.user_code_selector = 0x03; // index 0 is the null descriptor
        assert_eq!(setup.validate(), Err(PeKernelError::InvalidRing3Setup));

        let mut setup = valid_setup();
        setup.user_data_selector = setup.user_code_selector;
        assert_eq!(setup.validate(), Err(PeKernelError::InvalidRing3Setup));
    }

    #[test]
    fn ring3_setup_validation_rejects_bad_rflags() {
        let mut setup = valid_setup();
        setup.user_rflags = 0x200; // reserved bit 1 missing
        assert_eq!(setup.validate(), Err(PeKernelError::InvalidRing3Setup));

        let mut setup = valid_setup();
        setup.user_rflags = 0x3202; // IOPL = 3
        assert_eq!(setup.validate(), Err(PeKernelError::InvalidRing3Setup));

        let mut setup = valid_setup();
        setup.user_rflags = 0x4202; // NT
        assert_eq!(setup.validate(), Err(PeKernelError::InvalidRing3Setup));

        let mut setup = valid_setup();
        setup.user_rflags = 0x2_0202; // VM
        assert_eq!(setup.validate(), Err(PeKernelError::InvalidRing3Setup));
    }

    #[test]
    fn ring3_setup_validation_rejects_bad_kernel_stacks() {
        let mut setup = valid_setup();
        setup.kernel_stack_top = 0;
        assert_eq!(setup.validate(), Err(PeKernelError::InvalidRing3Setup));

        let mut setup = valid_setup();
        setup.kernel_stack_top = 0x8008;
        assert_eq!(setup.validate(), Err(PeKernelError::InvalidRing3Setup));

        let mut setup = valid_setup();
        setup.kernel_stack_top = 0x0001_0000_0000_0000;
        assert_eq!(setup.validate(), Err(PeKernelError::InvalidRing3Setup));
    }

    #[test]
    fn run_demo_rejects_an_invalid_ring3_setup_before_entering_ring3() {
        let mut host = MockHost::new();
        host.ring3.user_code_selector = 0x20;
        assert_eq!(
            run_demo(&mut host, DEMO),
            Err(PeKernelError::InvalidRing3Setup)
        );
        assert!(host.gate.is_none());
        assert!(host.exits.is_empty());
    }

    #[test]
    fn run_demo_propagates_image_errors_before_touching_ring3() {
        let mut host = MockHost::new();
        assert_eq!(
            run_demo(&mut host, &DEMO[..64]),
            Err(PeKernelError::Pe(PeError::InvalidPeOffset))
        );
        assert!(host.mappings.is_empty());
        assert!(host.gate.is_none());
        assert!(host.exits.is_empty());
    }

    #[test]
    fn run_demo_reports_a_syscall_gate_failure() {
        let mut host = MockHost::new();
        host.fail_gate = true;
        assert_eq!(
            run_demo(&mut host, DEMO),
            Err(PeKernelError::SyscallGateFailed)
        );
        assert!(host.gate.is_none());
        assert!(host.exits.is_empty());
    }
}
