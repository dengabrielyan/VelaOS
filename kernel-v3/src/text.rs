//! Small text helpers for the console adapters.

/// Split `bytes` into runs that contain no `\r\n` pair, dropping the `\r` of
/// every pair.
///
/// The `rustos-shell` line editor ends lines with CRLF. The framebuffer
/// console handles both bytes correctly, but the COM1 mirror already expands
/// every `\n` to `\r\n`, so forwarding the pair verbatim would put `\r\r\n`
/// in the serial log. Lone `\r` bytes are kept: the editor uses them to
/// repaint the current line.
pub fn split_crlf(bytes: &[u8], mut emit: impl FnMut(&[u8])) {
    let mut start = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'\r' && bytes.get(index + 1) == Some(&b'\n') {
            if start < index {
                emit(&bytes[start..index]);
            }
            index += 1; // skip the CR of the pair
            start = index;
        }
        index += 1;
    }
    if start < bytes.len() {
        emit(&bytes[start..]);
    }
}

#[cfg(test)]
mod tests {
    use super::split_crlf;
    use std::vec::Vec;

    fn chunks(bytes: &[u8]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        split_crlf(bytes, |chunk| out.push(chunk.to_vec()));
        out
    }

    #[test]
    fn plain_bytes_are_one_chunk() {
        assert_eq!(chunks(b"hello\nworld"), std::vec![b"hello\nworld".to_vec()]);
    }

    #[test]
    fn crlf_pairs_lose_their_cr() {
        assert_eq!(chunks(b"a\r\nb"), std::vec![b"a".to_vec(), b"\nb".to_vec()]);
        assert_eq!(chunks(b"\r\n"), std::vec![b"\n".to_vec()]);
        assert_eq!(chunks(b"\r\n\r\n"), std::vec![b"\n".to_vec(), b"\n".to_vec()]);
    }

    #[test]
    fn lone_cr_is_kept_for_repaints() {
        assert_eq!(chunks(b"\rprompt"), std::vec![b"\rprompt".to_vec()]);
        assert_eq!(chunks(b"a\rb\r\nc"), std::vec![b"a\rb".to_vec(), b"\nc".to_vec()]);
    }

    #[test]
    fn trailing_cr_still_emits() {
        assert_eq!(chunks(b"x\r"), std::vec![b"x\r".to_vec()]);
        assert_eq!(chunks(b""), Vec::<Vec<u8>>::new());
    }
}
