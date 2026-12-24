//! Statically allocated, 16-byte aligned stacks for the TSS and threads.

use core::cell::UnsafeCell;

/// A statically allocated stack of `N` bytes.
#[repr(align(16))]
pub struct Stack<const N: usize> {
    memory: UnsafeCell<[u8; N]>,
}

// SAFETY: `bytes` is unsafe and the caller promises exclusive access
// (single core + interrupts disabled).
unsafe impl<const N: usize> Sync for Stack<N> {}

impl<const N: usize> Stack<N> {
    /// Create a zeroed stack (usable in `static` initializers).
    pub const fn new() -> Self {
        Self {
            memory: UnsafeCell::new([0; N]),
        }
    }

    /// Size of the stack in bytes.
    pub const fn len(&self) -> usize {
        N
    }

    /// True when the stack has no bytes at all.
    pub const fn is_empty(&self) -> bool {
        N == 0
    }

    /// Top (highest address) of the stack, 16-byte aligned.
    pub fn top(&self) -> u64 {
        let base = self.memory.get() as usize;
        ((base + N) & !0xF) as u64
    }

    /// Mutable view of the stack memory.
    ///
    /// # Safety
    ///
    /// The caller must ensure no other code uses this stack at the same
    /// time: on this single-core kernel that means interrupts disabled.
    pub unsafe fn bytes(&self) -> &mut [u8] {
        // SAFETY: the caller guarantees exclusivity.
        unsafe { &mut *self.memory.get() }
    }
}

impl<const N: usize> Default for Stack<N> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn top_is_aligned_and_inside() {
        let stack: Stack<4096> = Stack::new();
        let base = stack.memory.get() as u64;
        let top = stack.top();
        assert_eq!(top % 16, 0);
        assert!(top >= base + 4096);
        assert!(top <= base + 4096 + 15);
        assert_eq!(stack.len(), 4096);
        assert!(!stack.is_empty());
    }
}
