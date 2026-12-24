//! Fakes shared by the unit tests (compiled only under `cfg(test)`).

use crate::console::{ConsoleSink, KeyInput};

/// A console sink that records everything in a `Vec<u8>`.
#[derive(Default)]
pub struct VecSink {
    pub bytes: Vec<u8>,
    pub clears: usize,
}

impl VecSink {
    /// Recorded output as UTF-8 text.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }
}

impl ConsoleSink for VecSink {
    fn write_bytes(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    fn clear(&mut self) {
        self.clears += 1;
        self.bytes.clear();
    }
}

/// A key source that hands out a byte slice and then reports "no key".
pub struct SliceKeys<'a> {
    keys: &'a [u8],
    pub pos: usize,
}

impl<'a> SliceKeys<'a> {
    pub fn new(keys: &'a [u8]) -> Self {
        Self { keys, pos: 0 }
    }
}

impl KeyInput for SliceKeys<'_> {
    fn read_key(&mut self) -> Option<u8> {
        let key = self.keys.get(self.pos).copied();
        if key.is_some() {
            self.pos += 1;
        }
        key
    }
}
