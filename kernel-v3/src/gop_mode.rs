//! Optional GOP mode selection for the GUI.
//!
//! `rustos-console` captures the firmware's current mode and never calls
//! `SetMode`. The GUI prefers the highest sensible widescreen mode
//! (1920x1080, 1600x900, 1366x768, 1280x800, 1280x720) then falls back to
//! 4:3 1024x768 / 800x600. This module queries the GOP modes and switches
//! before the console captures the framebuffer. If nothing matches, the
//! current mode is kept and the GUI simply uses it.

use core::ffi::c_void;

use rustos_console::gop::{
    GopModeInfo, GraphicsOutput, GOP_GUID, PIXEL_BGRX, PIXEL_BIT_MASK, PIXEL_RGBX,
};
use rustos_console::uefi::{is_error, BootServices, Status};

type QueryModeFn = unsafe extern "efiapi" fn(
    *mut GraphicsOutput,
    u32,
    *mut usize,
    *mut *mut GopModeInfo,
) -> Status;
type SetModeFn = unsafe extern "efiapi" fn(*mut GraphicsOutput, u32) -> Status;

/// A pixel format the console can draw into.
fn supported(format: u32) -> bool {
    format == PIXEL_BGRX || format == PIXEL_RGBX || format == PIXEL_BIT_MASK
}

/// Try every preference in order and switch to the first mode the firmware
/// accepts. Returns the selected resolution, or `None` when the current mode
/// stays.
///
/// # Safety
///
/// `boot_services` must be the valid Boot Services pointer and this must run
/// before `ExitBootServices`.
pub unsafe fn prefer(
    boot_services: *mut BootServices,
    preferences: &[(u32, u32)],
) -> Option<(u32, u32)> {
    if boot_services.is_null() {
        return None;
    }
    // SAFETY: caller guarantees a valid table.
    let bs = unsafe { &*boot_services };
    let mut interface: *mut c_void = core::ptr::null_mut();
    let status = (bs.locate_protocol)(&GOP_GUID, core::ptr::null_mut(), &mut interface);
    if is_error(status) || interface.is_null() {
        return None;
    }
    let gop = interface as *mut GraphicsOutput;
    // SAFETY: LocateProtocol returned a live GOP interface.
    let mode = unsafe { (*gop).mode };
    if mode.is_null() {
        return None;
    }
    // SAFETY: the GOP mode pointer is firmware-owned and valid.
    let max_mode = unsafe { (*mode).max_mode };
    // SAFETY: both function pointers come from the firmware's GOP vtable.
    let query: QueryModeFn = unsafe { core::mem::transmute((*gop).query_mode) };
    // SAFETY: same as above.
    let set: SetModeFn = unsafe { core::mem::transmute((*gop).set_mode) };

    for &(want_w, want_h) in preferences {
        for index in 0..max_mode {
            let mut size = 0usize;
            let mut info: *mut GopModeInfo = core::ptr::null_mut();
            // SAFETY: GOP interface and a valid out-parameter pair.
            let status = unsafe { query(gop, index, &mut size, &mut info) };
            if is_error(status) || info.is_null() {
                continue;
            }
            // SAFETY: QueryMode filled `info` with `size` readable bytes.
            let mode_info = unsafe { &*info };
            let matches = mode_info.horizontal_resolution == want_w
                && mode_info.vertical_resolution == want_h
                && supported(mode_info.pixel_format);
            // The firmware allocated `info` with AllocatePool.
            let _ = (bs.free_pool)(info as *mut c_void);
            if !matches {
                continue;
            }
            // SAFETY: mode index came from this GOP instance.
            let status = unsafe { set(gop, index) };
            if !is_error(status) {
                return Some((want_w, want_h));
            }
        }
    }
    None
}
