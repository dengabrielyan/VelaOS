//! Address math, user ranges and the service's view of mapped user pages.

use crate::error::PeKernelError;

/// Size of a 4 KiB page.
pub const PAGE_SIZE: u64 = 4096;
/// Mask of the offset inside a page.
pub const PAGE_OFFSET_MASK: u64 = PAGE_SIZE - 1;
/// Mask selecting the page-aligned part of a physical address.
pub const PAGE_ADDR_MASK: u64 = !PAGE_OFFSET_MASK;
/// Maximum number of user pages one run can map
/// (image + thunks + stack + lazily committed Win32 heap pages).
pub const MAX_USER_PAGES: usize = 512;

/// Round `addr` down to a 4 KiB boundary.
pub const fn align_down(addr: u64) -> u64 {
    addr & PAGE_ADDR_MASK
}

/// Round `addr` up to a 4 KiB boundary; `None` on overflow.
pub const fn align_up(addr: u64) -> Option<u64> {
    match addr.checked_add(PAGE_SIZE - 1) {
        Some(value) => Some(value & PAGE_ADDR_MASK),
        None => None,
    }
}

/// True when `va` is canonical for 48-bit virtual addresses.
pub const fn is_canonical(va: u64) -> bool {
    let sign = (va >> 47) & 1;
    let upper = va >> 48;
    if sign == 0 {
        upper == 0
    } else {
        upper == 0xFFFF
    }
}

/// A half-open user virtual-address range `[start, end)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UserRange {
    start: u64,
    end: u64,
}

impl UserRange {
    /// Create a range, rejecting empty or inverted ranges.
    pub const fn new(start: u64, end: u64) -> Option<Self> {
        if start < end {
            Some(Self { start, end })
        } else {
            None
        }
    }

    /// First address in the range.
    pub const fn start(&self) -> u64 {
        self.start
    }

    /// One past the last address in the range.
    pub const fn end(&self) -> u64 {
        self.end
    }

    /// Length in bytes.
    pub const fn len(&self) -> u64 {
        self.end - self.start
    }

    /// True when the range is empty (never true for values built by
    /// [`UserRange::new`]).
    pub const fn is_empty(&self) -> bool {
        self.start == self.end
    }

    /// True when `[addr, addr + len)` lies completely inside this range.
    /// Overflow of `addr + len` is rejected.
    pub const fn contains(&self, addr: u64, len: u64) -> bool {
        let Some(end) = addr.checked_add(len) else {
            return false;
        };
        addr >= self.start && end <= self.end
    }

    /// True when the two ranges share at least one byte.
    pub const fn overlaps(&self, other: &Self) -> bool {
        self.start < other.end && other.start < self.end
    }
}

/// One mapped 4 KiB user page as the service knows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UserPage {
    /// Page-aligned user virtual address.
    pub va: u64,
    /// Page-aligned physical address.
    pub pa: u64,
    /// The page is writable from ring 3.
    pub writable: bool,
}

/// Fixed-capacity VA -> PA table for the pages of one run.
///
/// It lets the `int 0x80` handler copy user buffers by physical address,
/// without assuming that the kernel can dereference user virtual addresses
/// (SMAP) or that a host object is reachable from the interrupt context.
#[derive(Clone, Copy)]
pub struct PageMap {
    pages: [Option<UserPage>; MAX_USER_PAGES],
    len: usize,
}

impl PageMap {
    /// An empty map.
    pub const fn new() -> Self {
        Self {
            pages: [None; MAX_USER_PAGES],
            len: 0,
        }
    }

    /// Number of mapped pages.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// True when no page is mapped.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Record a mapping. `va` and `pa` must be page aligned.
    pub fn insert(&mut self, va: u64, pa: u64, writable: bool) -> Result<(), PeKernelError> {
        if va & PAGE_OFFSET_MASK != 0 || pa & PAGE_OFFSET_MASK != 0 {
            return Err(PeKernelError::MapFailed(va));
        }
        if self.find(va).is_some() {
            return Err(PeKernelError::MapFailed(va));
        }
        if self.len == MAX_USER_PAGES {
            return Err(PeKernelError::TooManyUserPages {
                needed: self.len as u64 + 1,
                max: MAX_USER_PAGES as u64,
            });
        }
        self.pages[self.len] = Some(UserPage { va, pa, writable });
        self.len += 1;
        Ok(())
    }

    /// Find the page containing `va`.
    pub fn find(&self, va: u64) -> Option<UserPage> {
        let page = align_down(va);
        self.pages[..self.len]
            .iter()
            .flatten()
            .copied()
            .find(|entry| entry.va == page)
    }

    /// True when every page of `[va, va + len)` is mapped.
    pub fn covers(&self, va: u64, len: u64) -> bool {
        let Some(end) = va.checked_add(len) else {
            return false;
        };
        if len == 0 {
            return true;
        }
        let mut page = align_down(va);
        while page < end {
            if self.find(page).is_none() {
                return false;
            }
            let Some(next) = page.checked_add(PAGE_SIZE) else {
                return false;
            };
            page = next;
        }
        true
    }

    /// True when every page of `[va, va + len)` is mapped and writable.
    pub fn writable_covers(&self, va: u64, len: u64) -> bool {
        let Some(end) = va.checked_add(len) else {
            return false;
        };
        if len == 0 {
            return true;
        }
        let mut page = align_down(va);
        while page < end {
            match self.find(page) {
                Some(entry) if entry.writable => {}
                _ => return false,
            }
            let Some(next) = page.checked_add(PAGE_SIZE) else {
                return false;
            };
            page = next;
        }
        true
    }

    /// Copy kernel data into user memory.
    ///
    /// This does not check the user-writable bit: it is the kernel's view
    /// used to populate pages that will later be read-only.
    pub fn write(&self, va: u64, data: &[u8]) -> Result<(), PeKernelError> {
        self.copy(va, data, false)
    }

    /// Copy kernel data into user memory, requiring writable pages.
    pub fn write_user(&self, va: u64, data: &[u8]) -> Result<(), PeKernelError> {
        self.copy(va, data, true)
    }

    fn copy(&self, va: u64, data: &[u8], require_writable: bool) -> Result<(), PeKernelError> {
        let mut done = 0usize;
        while done < data.len() {
            let current = va
                .checked_add(done as u64)
                .ok_or(PeKernelError::TranslateFailed(va))?;
            let page = self
                .find(current)
                .ok_or(PeKernelError::TranslateFailed(current))?;
            if require_writable && !page.writable {
                return Err(PeKernelError::PageNotWritable(current));
            }
            let offset = (current - page.va) as usize;
            let chunk = core::cmp::min(PAGE_SIZE as usize - offset, data.len() - done);
            // SAFETY: the host contract says `pa` is kernel-accessible and
            // the frame is exclusively owned by this run; the page map was
            // built from successful mappings.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    data[done..].as_ptr(),
                    (page.pa + offset as u64) as *mut u8,
                    chunk,
                );
            }
            done += chunk;
        }
        Ok(())
    }

    /// Copy user memory into `out`.
    pub fn read(&self, va: u64, out: &mut [u8]) -> Result<(), PeKernelError> {
        let mut done = 0usize;
        while done < out.len() {
            let current = va
                .checked_add(done as u64)
                .ok_or(PeKernelError::TranslateFailed(va))?;
            let page = self
                .find(current)
                .ok_or(PeKernelError::TranslateFailed(current))?;
            let offset = (current - page.va) as usize;
            let chunk = core::cmp::min(PAGE_SIZE as usize - offset, out.len() - done);
            // SAFETY: see `copy`; reads stay inside the mapped frame.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    (page.pa + offset as u64) as *const u8,
                    out[done..].as_mut_ptr(),
                    chunk,
                );
            }
            done += chunk;
        }
        Ok(())
    }

    /// Read a little-endian `u32` from user memory.
    pub fn read_u32(&self, va: u64) -> Result<u32, PeKernelError> {
        let mut bytes = [0u8; 4];
        self.read(va, &mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }

    /// Read a little-endian `u64` from user memory.
    pub fn read_u64(&self, va: u64) -> Result<u64, PeKernelError> {
        let mut bytes = [0u8; 8];
        self.read(va, &mut bytes)?;
        Ok(u64::from_le_bytes(bytes))
    }

    /// Write a little-endian `u32` to user memory (kernel view).
    pub fn write_u32(&self, va: u64, value: u32) -> Result<(), PeKernelError> {
        self.write(va, &value.to_le_bytes())
    }
}

impl Default for PageMap {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alignment_and_canonicality() {
        assert_eq!(align_down(0x1234), 0x1000);
        assert_eq!(align_up(0x1234), Some(0x2000));
        assert_eq!(align_up(u64::MAX), None);
        assert!(is_canonical(0));
        assert!(is_canonical(0x0000_7FFF_FFFF_FFFF));
        assert!(is_canonical(0xFFFF_8000_0000_0000));
        assert!(!is_canonical(0x0000_8000_0000_0000));
    }

    #[test]
    fn user_range_validation() {
        let range = UserRange::new(0x1000, 0x2000).unwrap();
        assert!(range.contains(0x1000, 0));
        assert!(range.contains(0x1000, 0x1000));
        assert!(range.contains(0x1FFF, 1));
        assert!(!range.contains(0x1000, 0x1001));
        assert!(!range.contains(0xFFF, 1));
        assert!(!range.contains(0x2000, 1));
        assert!(!range.contains(u64::MAX, 2));
        assert!(UserRange::new(0x2000, 0x1000).is_none());
        assert!(UserRange::new(0x1000, 0x1000).is_none());
        let other = UserRange::new(0x1FFF, 0x3000).unwrap();
        assert!(range.overlaps(&other));
        let disjoint = UserRange::new(0x2000, 0x3000).unwrap();
        assert!(!range.overlaps(&disjoint));
    }

    fn test_map() -> (PageMap, [std::boxed::Box<crate::test_support::TestFrame>; 2]) {
        let frames = [
            std::boxed::Box::new(crate::test_support::TestFrame([0u8; 4096])),
            std::boxed::Box::new(crate::test_support::TestFrame([0u8; 4096])),
        ];
        let mut map = PageMap::new();
        map.insert(0x1000_0000, frames[0].0.as_ptr() as u64, false)
            .unwrap();
        map.insert(0x1000_1000, frames[1].0.as_ptr() as u64, true)
            .unwrap();
        (map, frames)
    }

    #[test]
    fn page_map_copies_across_pages() {
        let (map, _frames) = test_map();
        let data: [u8; 32] = core::array::from_fn(|i| i as u8);
        // Spans the boundary between the two pages.
        map.write(0x1000_0FF0, &data).unwrap();
        let mut out = [0u8; 32];
        map.read(0x1000_0FF0, &mut out).unwrap();
        assert_eq!(out, data);
        // The second page is writable, the first is not.
        assert_eq!(
            map.write_user(0x1000_0000, &[1]),
            Err(PeKernelError::PageNotWritable(0x1000_0000))
        );
        map.write_user(0x1000_1000, &[1]).unwrap();
    }

    #[test]
    fn page_map_rejects_unmapped_and_duplicate_pages() {
        let (mut map, _frames) = test_map();
        assert_eq!(
            map.read(0x2000_0000, &mut [0u8; 4]),
            Err(PeKernelError::TranslateFailed(0x2000_0000))
        );
        assert_eq!(
            map.insert(0x1000_0000, 0x2000, false),
            Err(PeKernelError::MapFailed(0x1000_0000))
        );
        assert_eq!(
            map.insert(0x1000_3000, 0x2001, false),
            Err(PeKernelError::MapFailed(0x1000_3000))
        );
        assert!(map.covers(0x1000_0FF0, 0x20));
        assert!(!map.covers(0x1000_0FF0, 0x1020));
        assert!(map.writable_covers(0x1000_1000, 0x1000));
        assert!(!map.writable_covers(0x1000_0FFF, 0x10));
        assert!(!map.writable_covers(0x1000_2000, 1));
    }
}
