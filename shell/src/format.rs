//! Output formatting helpers shared by the kernel and user shells.
//!
//! Everything writes into a [`ConsoleSink`] and never allocates:
//!
//! * [`write_dir_table`] - aligned `NAME SIZE TYPE` columns for `dir`;
//! * [`write_text`] - `type` for text bytes: printable ASCII and `\n` are
//!   kept, every other byte becomes `.`;
//! * [`write_hexdump`] - classic 16-bytes-per-line hex + ASCII dump;
//! * [`write_prompt`] - write a prompt string.

use crate::console::ConsoleSink;

/// Maximum width of the name column in [`write_dir_table`].
pub const DIR_NAME_MAX: usize = 32;

const HEX: &[u8; 16] = b"0123456789abcdef";

/// One directory entry for [`write_dir_table`] - the `(name, size, is_dir)`
/// triple the shell needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirEntry<'a> {
    /// File or directory name (any UTF-8; one `char` is treated as one
    /// display column).
    pub name: &'a str,
    /// Size in bytes (ignored for directories).
    pub size: u64,
    /// Whether this is a directory.
    pub is_dir: bool,
}

impl<'a> DirEntry<'a> {
    /// A file entry.
    pub const fn file(name: &'a str, size: u64) -> Self {
        Self {
            name,
            size,
            is_dir: false,
        }
    }

    /// A directory entry.
    pub const fn dir(name: &'a str) -> Self {
        Self {
            name,
            size: 0,
            is_dir: true,
        }
    }
}

impl<'a> From<(&'a str, u64, bool)> for DirEntry<'a> {
    fn from((name, size, is_dir): (&'a str, u64, bool)) -> Self {
        Self { name, size, is_dir }
    }
}

/// Write an aligned directory table:
///
/// ```text
/// NAME        SIZE  TYPE
/// ----------  ----  ----
/// EFI         <DIR>  DIR
/// kernel.efi  393216  FILE
/// ```
///
/// Names longer than [`DIR_NAME_MAX`] characters are truncated at a `char`
/// boundary. An empty slice produces only the header and separator.
pub fn write_dir_table(out: &mut dyn ConsoleSink, entries: &[DirEntry<'_>]) {
    let mut name_width = 4; // "NAME"
    let mut size_width = 4; // "SIZE"
    for entry in entries {
        name_width = name_width.max(entry.name.chars().count());
        size_width = size_width.max(size_text_len(*entry));
    }
    let name_width = name_width.min(DIR_NAME_MAX);

    write_name(out, "NAME", name_width);
    out.write_bytes(b"  ");
    write_size(out, "SIZE", size_width);
    out.write_bytes(b"  TYPE\n");

    write_repeat(out, b'-', name_width);
    out.write_bytes(b"  ");
    write_repeat(out, b'-', size_width);
    out.write_bytes(b"  ----\n");

    for entry in entries {
        write_name(out, entry.name, name_width);
        out.write_bytes(b"  ");
        let text_len = size_text_len(*entry);
        write_padding(out, size_width.saturating_sub(text_len));
        if entry.is_dir {
            out.write_bytes(b"<DIR>");
        } else {
            write_u64(out, entry.size);
        }
        out.write_bytes(if entry.is_dir {
            b"  DIR\n"
        } else {
            b"  FILE\n"
        });
    }
}

/// Write text bytes for `type`: printable ASCII and `\n` pass through, every
/// other byte (including `\r` and `\t`) is shown as `.`.
///
/// No trailing newline is added - the caller decides.
pub fn write_text(out: &mut dyn ConsoleSink, bytes: &[u8]) {
    let mut buffer = [0u8; 64];
    let mut len = 0;
    for &byte in bytes {
        buffer[len] = if byte == b'\n' || (0x20..=0x7e).contains(&byte) {
            byte
        } else {
            b'.'
        };
        len += 1;
        if len == buffer.len() {
            out.write_bytes(&buffer);
            len = 0;
        }
    }
    if len > 0 {
        out.write_bytes(&buffer[..len]);
    }
}

/// Write a classic hexdump: 8-digit offset, 16 hex bytes per line (a gap
/// after the 8th), then the ASCII column with `.` for non-printable bytes.
pub fn write_hexdump(out: &mut dyn ConsoleSink, bytes: &[u8]) {
    for (index, chunk) in bytes.chunks(16).enumerate() {
        write_hex_u64(out, (index * 16) as u64, 8);
        out.write_bytes(b"  ");
        for column in 0..16 {
            match chunk.get(column) {
                Some(byte) => write_hex_byte(out, *byte),
                None => out.write_bytes(b"  "),
            }
            if column == 7 || column == 15 {
                out.write_bytes(b"  ");
            } else {
                out.write_byte(b' ');
            }
        }
        out.write_byte(b'|');
        for &byte in chunk {
            out.write_byte(if (0x20..=0x7e).contains(&byte) {
                byte
            } else {
                b'.'
            });
        }
        out.write_bytes(b"|\n");
    }
}

/// Write a prompt exactly as given.
pub fn write_prompt(out: &mut dyn ConsoleSink, prompt: &str) {
    out.write_bytes(prompt.as_bytes());
}

fn write_repeat(out: &mut dyn ConsoleSink, byte: u8, count: usize) {
    let chunk = [byte; 16];
    let mut left = count;
    while left > 0 {
        let n = left.min(chunk.len());
        out.write_bytes(&chunk[..n]);
        left -= n;
    }
}

fn write_padding(out: &mut dyn ConsoleSink, count: usize) {
    write_repeat(out, b' ', count);
}

fn write_name(out: &mut dyn ConsoleSink, name: &str, width: usize) {
    let mut used = 0;
    for ch in name.chars() {
        if used == width {
            break;
        }
        let mut buffer = [0u8; 4];
        out.write_bytes(ch.encode_utf8(&mut buffer).as_bytes());
        used += 1;
    }
    write_padding(out, width - used);
}

fn write_size(out: &mut dyn ConsoleSink, text: &str, width: usize) {
    write_padding(out, width.saturating_sub(text.len()));
    out.write_bytes(text.as_bytes());
}

fn size_text_len(entry: DirEntry<'_>) -> usize {
    if entry.is_dir {
        5 // "<DIR>"
    } else {
        decimal_digits(entry.size)
    }
}

fn decimal_digits(mut value: u64) -> usize {
    let mut digits = 1;
    while value >= 10 {
        value /= 10;
        digits += 1;
    }
    digits
}

fn write_u64(out: &mut dyn ConsoleSink, mut value: u64) {
    let mut buffer = [0u8; 20];
    let mut index = buffer.len();
    loop {
        index -= 1;
        buffer[index] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    out.write_bytes(&buffer[index..]);
}

fn write_hex_byte(out: &mut dyn ConsoleSink, byte: u8) {
    out.write_byte(HEX[(byte >> 4) as usize]);
    out.write_byte(HEX[(byte & 0xf) as usize]);
}

fn write_hex_u64(out: &mut dyn ConsoleSink, value: u64, min_digits: usize) {
    let mut digits = 1;
    let mut rest = value;
    while rest >= 16 {
        rest >>= 4;
        digits += 1;
    }
    let digits = digits.max(min_digits).min(16);
    for index in (0..digits).rev() {
        out.write_byte(HEX[((value >> (index * 4)) & 0xf) as usize]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::VecSink;

    fn render(f: impl FnOnce(&mut VecSink)) -> String {
        let mut sink = VecSink::default();
        f(&mut sink);
        sink.text()
    }

    #[test]
    fn dir_table_aligns_columns() {
        let entries = [DirEntry::dir("EFI"), DirEntry::file("kernel.efi", 393_216)];
        assert_eq!(
            render(|out| write_dir_table(out, &entries)),
            "NAME          SIZE  TYPE\n\
             ----------  ------  ----\n\
             EFI          <DIR>  DIR\n\
             kernel.efi  393216  FILE\n"
        );
    }

    #[test]
    fn dir_table_is_empty_safe() {
        assert_eq!(
            render(|out| write_dir_table(out, &[])),
            "NAME  SIZE  TYPE\n----  ----  ----\n"
        );
    }

    #[test]
    fn dir_table_handles_huge_sizes() {
        let entries = [DirEntry::file("big", u64::MAX)];
        let text = render(|out| write_dir_table(out, &entries));
        let row = text.lines().nth(2).unwrap();
        assert!(row.contains("18446744073709551615"), "{row}");
        assert!(row.ends_with("  FILE"), "{row}");
    }

    #[test]
    fn dir_table_truncates_long_names_on_char_boundaries() {
        let ascii = "a".repeat(40);
        let utf8 = "ж".repeat(40);
        let entries = [DirEntry::file(&ascii, 1), DirEntry::file(&utf8, 2)];
        let text = render(|out| write_dir_table(out, &entries));
        let mut lines = text.lines();
        lines.next();
        lines.next();
        let first = lines.next().unwrap();
        let second = lines.next().unwrap();
        assert_eq!(first.chars().take(32).collect::<String>(), "a".repeat(32));
        assert_eq!(second.chars().take(32).collect::<String>(), "ж".repeat(32));
        // The size column still lines up after the capped name column.
        assert!(first.ends_with("  1  FILE"), "{first}");
        assert!(second.ends_with("  2  FILE"), "{second}");
        assert_eq!(first.chars().count(), second.chars().count());
    }

    #[test]
    fn dir_entry_from_tuple() {
        let entry = DirEntry::from(("readme.txt", 12, false));
        assert_eq!(entry, DirEntry::file("readme.txt", 12));
        let entry = DirEntry::from(("src", 0, true));
        assert_eq!(entry, DirEntry::dir("src"));
    }

    #[test]
    fn text_keeps_printables_and_newlines() {
        assert_eq!(
            render(|out| write_text(out, b"Hello, world!\nSecond line")),
            "Hello, world!\nSecond line"
        );
    }

    #[test]
    fn text_replaces_non_printables() {
        assert_eq!(
            render(|out| write_text(out, b"Hi\n\x01\xff\r\t\x7f")),
            "Hi\n....."
        );
    }

    #[test]
    fn text_keeps_every_printable_byte() {
        let bytes: Vec<u8> = (0x20..=0x7e).collect();
        assert_eq!(
            render(|out| write_text(out, &bytes)),
            String::from_utf8(bytes).unwrap()
        );
    }

    #[test]
    fn text_is_empty_safe() {
        assert_eq!(render(|out| write_text(out, b"")), "");
    }

    #[test]
    fn hexdump_one_byte() {
        assert_eq!(
            render(|out| write_hexdump(out, &[0x41])),
            "00000000  41                                                |A|\n"
        );
    }

    #[test]
    fn hexdump_full_line() {
        let bytes: Vec<u8> = (0..16).collect();
        assert_eq!(
            render(|out| write_hexdump(out, &bytes)),
            "00000000  00 01 02 03 04 05 06 07  08 09 0a 0b 0c 0d 0e 0f  |................|\n"
        );
    }

    #[test]
    fn hexdump_second_line_and_ascii_column() {
        let mut bytes: Vec<u8> = (0..16).collect();
        bytes.push(b'Z');
        let text = render(|out| write_hexdump(out, &bytes));
        let mut lines = text.lines();
        lines.next();
        assert_eq!(
            lines.next().unwrap(),
            "00000010  5a                                                |Z|"
        );
    }

    #[test]
    fn hexdump_is_empty_safe() {
        assert_eq!(render(|out| write_hexdump(out, b"")), "");
    }

    #[test]
    fn prompt_is_written_verbatim() {
        assert_eq!(render(|out| write_prompt(out, "C:\\> ")), "C:\\> ");
    }
}
