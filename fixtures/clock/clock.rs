//! Windows PE32+ x86-64 console clock fixture for RustOS.
//!
//! `no_std`, no CRT, imports only the allowed `kernel32.dll` APIs:
//! `GetTickCount`, `GetTickCount64`, `QueryPerformanceCounter`,
//! `QueryPerformanceFrequency`, `GetStdHandle`, `WriteFile`, `ExitProcess`,
//! `GetLastError`.
//!
//! On success prints one line `Uptime ms: <GetTickCount64>\r\n`, then
//! `Clock OK\r\n`, and returns 0 with a normal `ret`. Any failed check calls
//! `ExitProcess` with a documented nonzero code.

#![no_std]
#![no_main]

use core::ffi::c_void;
use core::mem::MaybeUninit;
use core::panic::PanicInfo;
use core::ptr::null_mut;

type Handle = *mut c_void;
type Bool = i32;

/// `STD_OUTPUT_HANDLE` as a 32-bit `DWORD`: `(DWORD)-11`.
const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;
/// Invalid handle value returned by some Win32 APIs.
const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;

// --- exit codes -------------------------------------------------------------

// A failed Win32 API call returns
// `((GetLastError() & 0xFFFF) << 16) | 0x80 | stage`.
// The low byte therefore stays nonzero under Unix/Wine truncation while the
// high half preserves the OS error for diagnosis.
const STAGE_STD_HANDLE: u32 = 1;
const STAGE_QPF: u32 = 2;
const STAGE_QPC: u32 = 3;
const STAGE_WRITE_UPTIME: u32 = 4;
const STAGE_WRITE_CLOCK_OK: u32 = 5;

// Logic/consistency failures use small standalone nonzero codes.
const ERR_QPF_NONPOSITIVE: u32 = 6;
const ERR_QPC_BACKWARDS: u32 = 7;
const ERR_TICK_BACKWARDS: u32 = 8;
const ERR_TICK_MISMATCH: u32 = 9;
const ERR_TICK_DELTA_MISMATCH: u32 = 10;
const ERR_TICK_TIMEOUT: u32 = 11;
const ERR_QPC_MISMATCH: u32 = 12;
const ERR_QPC_STUCK: u32 = 13;
const ERR_WRITE_SHORT: u32 = 14;
const ERR_PANIC: u32 = 15;

// --- timing policy ----------------------------------------------------------

/// Wait for this much GetTickCount64 progress before comparing clocks.
const WAIT_TARGET_MS: u64 = 100;
/// Base tolerance for time comparisons (covers timer granularity/jitter).
const BASE_TOLERANCE_MS: u64 = 60;
/// Give up waiting for GetTickCount64 if the QPC clock says this much passed.
const WAIT_TIMEOUT_MS: u64 = 500;
/// Hard bound on polling iterations if both clocks fail to advance.
const POLL_LIMIT: u32 = 100_000;
/// `pause` iterations between polls to avoid flooding the syscall gate.
const POLL_SPIN: u32 = 256;

// Microsoft x64 (Win64) ABI for all imports.
extern "win64" {
    #[link_name = "GetTickCount"]
    fn get_tick_count() -> u32;

    #[link_name = "GetTickCount64"]
    fn get_tick_count64() -> u64;

    #[link_name = "QueryPerformanceCounter"]
    fn query_performance_counter(performance_count: *mut i64) -> Bool;

    #[link_name = "QueryPerformanceFrequency"]
    fn query_performance_frequency(frequency: *mut i64) -> Bool;

    #[link_name = "GetStdHandle"]
    fn get_std_handle(n_std_handle: u32) -> Handle;

    #[link_name = "WriteFile"]
    fn write_file(
        file: Handle,
        buffer: *const u8,
        bytes_to_write: u32,
        bytes_written: *mut u32,
        overlapped: *mut c_void,
    ) -> Bool;

    #[link_name = "ExitProcess"]
    fn exit_process(exit_code: u32) -> !;

    #[link_name = "GetLastError"]
    fn get_last_error() -> u32;
}

/// Fail with a fixed nonzero logic/consistency code.
#[inline(never)]
unsafe fn fail(code: u32) -> ! {
    exit_process(code)
}

/// Fail after a Win32 API error, folding GetLastError into the exit code.
#[inline(never)]
unsafe fn fail_api(stage: u32) -> ! {
    let last = get_last_error();
    let code = ((last & 0xFFFF) << 16) | 0x80 | (stage & 0x7F);
    exit_process(code)
}

unsafe fn read_qpf() -> u64 {
    let mut raw: i64 = 0;
    if query_performance_frequency(&mut raw) == 0 {
        fail_api(STAGE_QPF);
    }
    if raw <= 0 {
        fail(ERR_QPF_NONPOSITIVE);
    }
    raw as u64
}

unsafe fn read_qpc() -> i64 {
    let mut raw: i64 = 0;
    if query_performance_counter(&mut raw) == 0 {
        fail_api(STAGE_QPC);
    }
    raw
}

fn abs_diff(a: u64, b: u64) -> u64 {
    if a >= b {
        a - b
    } else {
        b - a
    }
}

/// `ceil(1000 / freq)` for any positive `freq` without overflow.
fn qpc_tick_ms(freq: u64) -> u64 {
    999u64.checked_div(freq).unwrap_or(0) + 1
}

/// Convert a QPC delta into whole milliseconds for any positive frequency.
///
/// The remainder path avoids `rem * 1000` overflow even for absurdly large
/// frequencies; no particular QPC frequency is assumed beyond `freq > 0`.
fn ticks_to_ms(delta: u64, freq: u64) -> u64 {
    let whole = delta.checked_div(freq).unwrap_or(0);
    let rem = delta.checked_rem(freq).unwrap_or(0);
    let whole_ms = whole.saturating_mul(1000);
    let rem_ms = if freq <= u64::MAX / 1000 {
        rem.saturating_mul(1000).checked_div(freq).unwrap_or(0)
    } else {
        // floor(rem * 1000 / freq) for rem < freq, without overflow.
        let mut acc: u64 = 0;
        let mut wraps: u64 = 0;
        let mut i = 0;
        while i < 1000 {
            if acc >= freq - rem {
                acc -= freq - rem;
                wraps += 1;
            } else {
                acc += rem;
            }
            i += 1;
        }
        wraps
    };
    whole_ms.saturating_add(rem_ms)
}

/// Compare GetTickCount() with the low 32 bits of GetTickCount64(),
/// accounting for a possible 32-bit wrap between the two calls.
unsafe fn check_tick32(t32: u32, t64: u64) {
    let d = t32.wrapping_sub(t64 as u32);
    let abs = if d <= i32::MAX as u32 {
        d
    } else {
        0u32.wrapping_sub(d)
    };
    if abs as u64 > BASE_TOLERANCE_MS {
        fail(ERR_TICK_MISMATCH);
    }
}

#[inline(never)]
fn brief_delay() {
    let mut i: u32 = 0;
    while i < POLL_SPIN {
        core::hint::spin_loop();
        i += 1;
    }
}

/// Wait for GetTickCount64 to leave `initial` (aligns the start sample to a
/// tick boundary). Bails out with ERR_TICK_TIMEOUT if neither clock moves.
unsafe fn wait_tick_change(initial: u64, freq: u64, q_base: i64) -> u64 {
    let mut high = initial;
    let mut polls: u32 = 0;
    loop {
        let now = get_tick_count64();
        if now < high {
            fail(ERR_TICK_BACKWARDS);
        }
        if now != initial {
            return now;
        }
        high = now;
        brief_delay();
        polls = polls.wrapping_add(1);
        if polls >= POLL_LIMIT {
            fail(ERR_TICK_TIMEOUT);
        }
        if (polls & 63) == 0 {
            let q = read_qpc();
            if q < q_base {
                fail(ERR_QPC_BACKWARDS);
            }
            let elapsed = ticks_to_ms((q as u64).wrapping_sub(q_base as u64), freq);
            if elapsed >= WAIT_TIMEOUT_MS {
                fail(ERR_TICK_TIMEOUT);
            }
        }
    }
}

/// Wait until GetTickCount64 reaches `target` (or beyond).
unsafe fn wait_tick_at_least(t0: u64, target: u64, freq: u64, q_base: i64) -> u64 {
    let mut high = t0;
    let mut polls: u32 = 0;
    loop {
        let now = get_tick_count64();
        if now < high {
            fail(ERR_TICK_BACKWARDS);
        }
        if now > high {
            high = now;
        }
        if now >= target {
            return now;
        }
        brief_delay();
        polls = polls.wrapping_add(1);
        if polls >= POLL_LIMIT {
            fail(ERR_TICK_TIMEOUT);
        }
        if (polls & 63) == 0 {
            let q = read_qpc();
            if q < q_base {
                fail(ERR_QPC_BACKWARDS);
            }
            let elapsed = ticks_to_ms((q as u64).wrapping_sub(q_base as u64), freq);
            if elapsed >= WAIT_TIMEOUT_MS {
                fail(ERR_TICK_TIMEOUT);
            }
        }
    }
}

/// Format `Uptime ms: <decimal>\r\n` into `out` (at most 33 bytes).
unsafe fn format_uptime_line(value: u64, out: *mut u8) -> u32 {
    *out.add(0) = b'U';
    *out.add(1) = b'p';
    *out.add(2) = b't';
    *out.add(3) = b'i';
    *out.add(4) = b'm';
    *out.add(5) = b'e';
    *out.add(6) = b' ';
    *out.add(7) = b'm';
    *out.add(8) = b's';
    *out.add(9) = b':';
    *out.add(10) = b' ';
    let len: usize = 11;

    // Build the decimal digits right-to-left using only constant division
    // by 10, then place CRLF after the digit field.
    let mut n = value;
    let mut digits: usize = 1;
    while n >= 10 {
        n /= 10;
        digits += 1;
    }
    let end = len + digits;
    *out.add(end) = b'\r';
    *out.add(end + 1) = b'\n';

    let mut rem = value;
    let mut i = digits;
    while i > 0 {
        let digit = (rem % 10) as u8;
        rem /= 10;
        i -= 1;
        *out.add(len + i) = b'0' + digit;
    }
    (end + 2) as u32
}

unsafe fn write_all(handle: Handle, buf: *const u8, len: u32, api_stage: u32) {
    let mut written: u32 = 0;
    let ok = write_file(handle, buf, len, &mut written, null_mut());
    if ok == 0 {
        fail_api(api_stage);
    }
    if written != len {
        fail(ERR_WRITE_SHORT);
    }
}

/// PE entry point (`AddressOfEntryPoint` -> `rustos_clock_entry`).
#[no_mangle]
pub unsafe extern "win64" fn rustos_clock_entry() -> u32 {
    let stdout = get_std_handle(STD_OUTPUT_HANDLE);
    if stdout.is_null() || stdout == INVALID_HANDLE_VALUE {
        fail_api(STAGE_STD_HANDLE);
    }

    // QueryPerformanceFrequency must succeed and report a positive rate.
    let freq = read_qpf();

    // Align the first sample to a GetTickCount64 tick boundary so the
    // tick-vs-QPC comparison is not skewed by an arbitrary phase offset.
    let initial_tick = get_tick_count64();
    let first_q = read_qpc();
    let t0_64 = wait_tick_change(initial_tick, freq, first_q);
    let t0_32 = get_tick_count();
    check_tick32(t0_32, t0_64);
    let q0 = read_qpc();

    // Wait at least WAIT_TARGET_MS of uptime.
    let target = t0_64.saturating_add(WAIT_TARGET_MS);
    let t_seen = wait_tick_at_least(t0_64, target, freq, q0);

    // Sample the end of the QPC interval right after the tick boundary, then
    // read both tick APIs for the consistency checks.
    let q1 = read_qpc();
    let t1_32 = get_tick_count();
    let t1_64 = get_tick_count64();

    if t1_64 < t0_64 || t1_64 < t_seen {
        fail(ERR_TICK_BACKWARDS);
    }
    let tick_delta = t1_64 - t0_64;
    if tick_delta < WAIT_TARGET_MS {
        fail(ERR_TICK_BACKWARDS);
    }

    if q1 < q0 {
        fail(ERR_QPC_BACKWARDS);
    }

    // GetTickCount must agree with GetTickCount64, both at the samples and
    // in the elapsed delta (with 32-bit wrap allowed).
    check_tick32(t1_32, t1_64);
    let tick32_delta = t1_32.wrapping_sub(t0_32) as u64;
    if abs_diff(tick32_delta, tick_delta) > BASE_TOLERANCE_MS {
        fail(ERR_TICK_DELTA_MISMATCH);
    }

    // QPC elapsed, converted with the reported positive frequency, must
    // match GetTickCount64 elapsed within tolerance. The extra one-QPC-tick
    // allowance covers quantization for any positive frequency.
    let qpc_delta = (q1 as u64).wrapping_sub(q0 as u64);
    let qpc_ms = ticks_to_ms(qpc_delta, freq);
    let one_qpc_tick_ms = qpc_tick_ms(freq);
    let qpc_tolerance = BASE_TOLERANCE_MS.saturating_add(one_qpc_tick_ms);
    if tick_delta >= one_qpc_tick_ms.saturating_mul(2) && qpc_delta == 0 {
        fail(ERR_QPC_STUCK);
    }
    if abs_diff(qpc_ms, tick_delta) > qpc_tolerance {
        fail(ERR_QPC_MISMATCH);
    }

    // Report the current 64-bit uptime in decimal milliseconds.
    let uptime = get_tick_count64();
    if uptime < t1_64 {
        fail(ERR_TICK_BACKWARDS);
    }
    let mut out = MaybeUninit::<[u8; 64]>::uninit();
    let out_ptr = out.as_mut_ptr() as *mut u8;
    let len = format_uptime_line(uptime, out_ptr);
    write_all(stdout, out_ptr as *const u8, len, STAGE_WRITE_UPTIME);

    // "Clock OK" is printed only after every clock check passed.
    let ok_msg: &[u8; 10] = b"Clock OK\r\n";
    write_all(
        stdout,
        ok_msg.as_ptr(),
        ok_msg.len() as u32,
        STAGE_WRITE_CLOCK_OK,
    );

    0
}

#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    unsafe { fail(ERR_PANIC) }
}
