//! FAT-style path normalization and comparison.
//!
//! A [`Path`] is always absolute and canonical: it starts with `/`, uses `/`
//! between components, has no empty components, no `.` and no `..`, and no
//! trailing separator (except for the root `/`). Input may use `/` or `\`,
//! repeated separators, `.` and `..`; `..` at the root stays at the root.
//!
//! Comparison is ASCII case-insensitive, matching FAT's name matching. The
//! stored spelling is preserved (the FAT layer resolves it
//! case-insensitively), so a cwd displays what the user typed.

use core::fmt;
use core::hash::{Hash, Hasher};
use core::str::FromStr;

use crate::error::VfsError;

/// Maximum length of a canonical path in bytes, including the leading `/`.
pub const MAX_PATH_BYTES: usize = 1024;
/// Maximum number of components (files/directories below the root).
pub const MAX_COMPONENTS: usize = 32;
/// Maximum length of one component in bytes.
///
/// This is a VFS policy limit: FAT long names are at most 255 UTF-16 units,
/// which always fit for ASCII and may exceed this for some non-ASCII names.
pub const MAX_COMPONENT_BYTES: usize = 255;

/// A canonical, absolute, case-insensitive FAT-style path.
///
/// The struct is `Copy` and self-contained (no allocation): a 1 KiB byte
/// buffer plus a length and a component count.
#[derive(Clone, Copy)]
pub struct Path {
    buf: [u8; MAX_PATH_BYTES],
    len: u16,
    depth: u8,
}

impl Path {
    /// The root directory `/`.
    pub fn root() -> Self {
        let mut path = Path {
            buf: [0; MAX_PATH_BYTES],
            len: 1,
            depth: 0,
        };
        path.buf[0] = b'/';
        path
    }

    /// Parse `input` as an absolute path (`C:\foo` style drive letters are
    /// rejected: there is a single mounted volume).
    pub fn parse(input: &str) -> Result<Self, VfsError> {
        Self::resolve(&Self::root(), input)
    }

    /// Resolve `input` against `cwd`.
    ///
    /// A leading `/` or `\` makes the path absolute; otherwise it starts at
    /// `cwd`. `.` is dropped and `..` pops one component (at the root it is a
    /// no-op, as in FAT/CMD).
    pub fn resolve(cwd: &Path, input: &str) -> Result<Self, VfsError> {
        let mut path = if input.starts_with('/') || input.starts_with('\\') {
            Path::root()
        } else {
            *cwd
        };
        path.append(input)?;
        Ok(path)
    }

    /// Append the components of `input` to this path, normalizing as above.
    /// An invalid component leaves the original path unchanged.
    pub fn push(&mut self, input: &str) -> Result<(), VfsError> {
        let mut next = *self;
        next.append(input)?;
        *self = next;
        Ok(())
    }

    fn append(&mut self, input: &str) -> Result<(), VfsError> {
        if has_drive_prefix(input) {
            return Err(VfsError::Unsupported(
                "drive letters (a single volume is mounted)",
            ));
        }
        for component in input.split(['/', '\\']) {
            match component {
                "" | "." => {}
                ".." => {
                    self.pop();
                }
                _ => self.push_component(component)?,
            }
        }
        Ok(())
    }

    fn push_component(&mut self, component: &str) -> Result<(), VfsError> {
        if component.as_bytes().contains(&0) {
            return Err(VfsError::InvalidPath("NUL byte in a component"));
        }
        if component.contains(':') {
            return Err(VfsError::InvalidPath("':' in a component"));
        }
        if component.bytes().any(|ch| ch.is_ascii_control()) {
            return Err(VfsError::InvalidPath("control character in a component"));
        }
        if component.len() > MAX_COMPONENT_BYTES {
            return Err(VfsError::NameTooLong {
                len: component.len(),
                max: MAX_COMPONENT_BYTES,
            });
        }
        if self.depth as usize >= MAX_COMPONENTS {
            return Err(VfsError::PathTooDeep {
                depth: self.depth as usize + 1,
                max: MAX_COMPONENTS,
            });
        }
        let separator = usize::from(self.len != 1);
        let needed = self.len as usize + separator + component.len();
        if needed > MAX_PATH_BYTES {
            return Err(VfsError::NameTooLong {
                len: needed,
                max: MAX_PATH_BYTES,
            });
        }
        let mut index = self.len as usize;
        if separator == 1 {
            self.buf[index] = b'/';
            index += 1;
        }
        self.buf[index..index + component.len()].copy_from_slice(component.as_bytes());
        self.len = (index + component.len()) as u16;
        self.depth += 1;
        Ok(())
    }

    /// Remove the last component. Returns false at the root.
    pub fn pop(&mut self) -> bool {
        if self.depth == 0 {
            return false;
        }
        let mut index = self.len as usize;
        while index > 1 {
            index -= 1;
            if self.buf[index] == b'/' {
                self.len = index as u16;
                self.depth -= 1;
                return true;
            }
        }
        self.len = 1;
        self.depth = 0;
        true
    }

    /// The canonical path text, always valid UTF-8.
    pub fn as_str(&self) -> &str {
        // Only ASCII separators are cut and all components came from a &str,
        // so the prefix is valid UTF-8 by construction.
        core::str::from_utf8(&self.buf[..self.len as usize]).unwrap_or("")
    }

    /// The canonical path bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len as usize]
    }

    /// True for `/`.
    pub fn is_root(&self) -> bool {
        self.depth == 0
    }

    /// Number of components below the root.
    pub fn depth(&self) -> usize {
        self.depth as usize
    }

    /// Iterate over the components below the root.
    pub fn components(&self) -> Components<'_> {
        Components {
            rest: self.as_str(),
        }
    }

    /// The parent directory, or `None` at the root.
    pub fn parent(&self) -> Option<Path> {
        if self.is_root() {
            return None;
        }
        let mut parent = *self;
        parent.pop();
        Some(parent)
    }

    /// The last component, or `None` at the root.
    pub fn file_name(&self) -> Option<&str> {
        if self.is_root() {
            return None;
        }
        self.components().last()
    }
}

fn has_drive_prefix(input: &str) -> bool {
    let bytes = input.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

impl Default for Path {
    fn default() -> Self {
        Self::root()
    }
}

/// Iterator over a [`Path`]'s components.
pub struct Components<'a> {
    rest: &'a str,
}

impl<'a> Iterator for Components<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<Self::Item> {
        let rest = self.rest.strip_prefix('/').unwrap_or(self.rest);
        if rest.is_empty() {
            self.rest = "";
            return None;
        }
        match rest.find('/') {
            Some(index) => {
                self.rest = &rest[index..];
                Some(&rest[..index])
            }
            None => {
                self.rest = "";
                Some(rest)
            }
        }
    }
}

impl FromStr for Path {
    type Err = VfsError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        Self::parse(input)
    }
}

impl PartialEq for Path {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len
            && self
                .as_bytes()
                .iter()
                .zip(other.as_bytes())
                .all(|(a, b)| a.eq_ignore_ascii_case(b))
    }
}

impl Eq for Path {}

impl Hash for Path {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.len.hash(state);
        for byte in self.as_bytes() {
            byte.to_ascii_uppercase().hash(state);
        }
    }
}

impl fmt::Display for Path {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Debug for Path {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Path").field(&self.as_str()).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::ToString;

    fn parse(input: &str) -> Path {
        Path::parse(input).unwrap()
    }

    #[test]
    fn normalizes_separators_and_dots() {
        assert_eq!(parse("/").as_str(), "/");
        assert_eq!(parse("").as_str(), "/");
        assert_eq!(parse("///").as_str(), "/");
        assert_eq!(parse("\\").as_str(), "/");
        assert_eq!(parse("a//b\\\\c/").as_str(), "/a/b/c");
        assert_eq!(parse("/a/./b/").as_str(), "/a/b");
        assert_eq!(parse("/a/b/../c").as_str(), "/a/c");
        assert_eq!(parse("/../..").as_str(), "/");
        assert_eq!(parse("..\\..").as_str(), "/");
        assert_eq!(parse("EFI/RustOS/../..").as_str(), "/");
        assert_eq!(parse("/EFI/RustOS/../../DATA").as_str(), "/DATA");
    }

    #[test]
    fn resolves_against_cwd() {
        let cwd = parse("/EFI/RustOS");
        assert_eq!(Path::resolve(&cwd, ".").unwrap().as_str(), "/EFI/RustOS");
        assert_eq!(Path::resolve(&cwd, "..").unwrap().as_str(), "/EFI");
        assert_eq!(
            Path::resolve(&cwd, "../DATA").unwrap().as_str(),
            "/EFI/DATA"
        );
        assert_eq!(Path::resolve(&cwd, "\\DATA").unwrap().as_str(), "/DATA");
        assert_eq!(Path::resolve(&cwd, "").unwrap().as_str(), "/EFI/RustOS");
        assert_eq!(
            Path::resolve(&cwd, "sub/./x/..").unwrap().as_str(),
            "/EFI/RustOS/sub"
        );
    }

    #[test]
    fn compares_case_insensitively() {
        assert_eq!(parse("/EFI/RustOS"), parse("/efi/rustos"));
        assert_eq!(parse("/EFI/RustOS"), parse("\\efi\\RUSTOS"));
        assert_ne!(parse("/EFI/RustOS"), parse("/EFI/RustOS2"));
        assert_ne!(parse("/EFI"), parse("/EFI/RustOS"));

        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        let hash = |path: &Path| {
            let mut hasher = DefaultHasher::new();
            path.hash(&mut hasher);
            hasher.finish()
        };
        assert_eq!(hash(&parse("/EFI/RustOS")), hash(&parse("/efi/rustos")));
    }

    #[test]
    fn keeps_spelling_but_normalizes_structure() {
        assert_eq!(parse("Efi//RustOS/.").to_string(), "/Efi/RustOS");
        assert_eq!(parse("Efi/RustOS").depth(), 2);
        assert!(parse("/").is_root());
        assert!(!parse("/A").is_root());
    }

    #[test]
    fn parent_and_file_name() {
        let path = parse("/EFI/RustOS/HELLO.TXT");
        assert_eq!(path.file_name(), Some("HELLO.TXT"));
        assert_eq!(path.parent().unwrap().as_str(), "/EFI/RustOS");
        assert_eq!(path.parent().unwrap().parent().unwrap().as_str(), "/EFI");
        assert_eq!(
            path.parent()
                .unwrap()
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .as_str(),
            "/"
        );
        assert!(path
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .is_none());
        assert_eq!(parse("/").file_name(), None);
    }

    #[test]
    fn pops_to_root() {
        let mut path = parse("/A/B");
        assert!(path.pop());
        assert_eq!(path.as_str(), "/A");
        assert!(path.pop());
        assert_eq!(path.as_str(), "/");
        assert!(!path.pop());
        assert_eq!(path.as_str(), "/");
    }

    #[test]
    fn rejects_malformed_paths() {
        assert_eq!(
            Path::parse("C:\\EFI"),
            Err(VfsError::Unsupported(
                "drive letters (a single volume is mounted)"
            ))
        );
        assert_eq!(
            Path::parse("c:foo"),
            Err(VfsError::Unsupported(
                "drive letters (a single volume is mounted)"
            ))
        );
        assert_eq!(
            Path::parse("/a\0b"),
            Err(VfsError::InvalidPath("NUL byte in a component"))
        );
        assert_eq!(
            Path::parse("/a:b"),
            Err(VfsError::InvalidPath("':' in a component"))
        );
    }

    #[test]
    fn failed_append_keeps_the_entire_original_path() {
        let mut path = parse("/EFI/RustOS");
        assert!(path.push("../Other/invalid:component").is_err());
        assert_eq!(path.as_str(), "/EFI/RustOS");
        assert!(path.push("invisible\nname").is_err());
        assert_eq!(path.depth(), 2);
        path.push("Shared Folder/Read me.txt").unwrap();
        assert_eq!(path.file_name(), Some("Read me.txt"));
    }

    #[test]
    fn enforces_length_limits() {
        let long_component = "a".repeat(MAX_COMPONENT_BYTES + 1);
        assert_eq!(
            Path::parse(&long_component),
            Err(VfsError::NameTooLong {
                len: MAX_COMPONENT_BYTES + 1,
                max: MAX_COMPONENT_BYTES
            })
        );

        let mut many = std::string::String::new();
        for _ in 0..=MAX_COMPONENTS {
            many.push_str("/a");
        }
        assert_eq!(
            Path::parse(&many),
            Err(VfsError::PathTooDeep {
                depth: MAX_COMPONENTS + 1,
                max: MAX_COMPONENTS
            })
        );

        // Five 250-byte components: each fits, the whole path does not.
        let huge = std::vec!["a".repeat(250); 5].join("/");
        match Path::parse(&huge) {
            Err(VfsError::NameTooLong { max, .. }) => assert_eq!(max, MAX_PATH_BYTES),
            other => panic!("unexpected {:?}", other),
        }
    }

    #[test]
    fn components_iterator() {
        let path = parse("/EFI/RustOS/HELLO.TXT");
        let parts: std::vec::Vec<&str> = path.components().collect();
        assert_eq!(parts, std::vec!["EFI", "RustOS", "HELLO.TXT"]);
        assert_eq!(parse("/").components().count(), 0);
    }
}
