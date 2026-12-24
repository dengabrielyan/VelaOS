//! Pure helpers for hosting a PE image in the kernel.
//!
//! Nothing here touches hardware, so the host tests exercise exactly the code
//! the kernel runs.

/// Kernel frame size. Must match [`crate::frame::FRAME_SIZE`].
pub const FRAME_SIZE: usize = 4096;

/// Number of 4 KiB frames needed for a `size`-byte PE image that must be
/// `alignment`-aligned.
///
/// The kernel frame allocator returns whole 4 KiB frames, so alignments up to
/// one frame are satisfiable; zero, non-power-of-two and larger alignments are
/// not. Returns `None` for an empty image or on arithmetic overflow.
pub fn image_frame_count(size: usize, alignment: usize) -> Option<usize> {
    if size == 0 || alignment == 0 || !alignment.is_power_of_two() || alignment > FRAME_SIZE {
        return None;
    }
    size.checked_add(FRAME_SIZE - 1).map(|rounded| rounded / FRAME_SIZE)
}

/// Absolute tick value to wait for when `delta` more ticks should elapse after
/// `now`. Returns `None` on counter overflow.
pub fn tick_deadline(now: u64, delta: u64) -> Option<u64> {
    now.checked_add(delta)
}

/// The demo PE is expected to exit with code 0.
pub fn exit_ok(code: u32) -> bool {
    code == 0
}

/// True when `byte` is a bare LF that should be preceded by a CR.
///
/// PE `WriteFile` output is arbitrary bytes and Windows programs normally
/// send CRLF, so an LF already preceded by CR must not get a second CR.
pub fn needs_carriage_return(previous: u8, byte: u8) -> bool {
    byte == b'\n' && previous != b'\r'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_count_rounds_up_to_whole_frames() {
        assert_eq!(image_frame_count(1, 4096), Some(1));
        assert_eq!(image_frame_count(4096, 4096), Some(1));
        assert_eq!(image_frame_count(4097, 4096), Some(2));
        // demo.exe: SizeOfImage 0x4000.
        assert_eq!(image_frame_count(0x4000, 4096), Some(4));
    }

    #[test]
    fn frame_count_rejects_unusable_requests() {
        assert_eq!(image_frame_count(0, 4096), None);
        assert_eq!(image_frame_count(4096, 0), None);
        assert_eq!(image_frame_count(4096, 3), None); // not a power of two
        assert_eq!(image_frame_count(4096, 8192), None); // beyond a frame
        assert_eq!(image_frame_count(usize::MAX, 4096), None); // overflow
    }

    #[test]
    fn tick_deadline_checks_overflow() {
        assert_eq!(tick_deadline(100, 20), Some(120));
        assert_eq!(tick_deadline(u64::MAX - 1, 1), Some(u64::MAX));
        assert_eq!(tick_deadline(u64::MAX, 1), None);
    }

    #[test]
    fn only_exit_code_zero_is_success() {
        assert!(exit_ok(0));
        assert!(!exit_ok(1));
        assert!(!exit_ok(0xffff_ffff));
    }

    #[test]
    fn newline_expansion_is_idempotent_for_crlf() {
        assert!(needs_carriage_return(0, b'\n'));
        assert!(needs_carriage_return(b'!', b'\n'));
        assert!(!needs_carriage_return(b'\r', b'\n'));
        assert!(!needs_carriage_return(0, b'\r'));
        assert!(!needs_carriage_return(0, b'a'));
    }
}
