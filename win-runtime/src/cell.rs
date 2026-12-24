//! Minimal single-threaded interior mutability for the window registry.

use core::cell::UnsafeCell;

pub struct SyncCell<T> {
    value: UnsafeCell<T>,
}

// SAFETY: RustOS runs one user process at a time on one CPU; the generic
// syscall gate and window registration calls are serialized.
unsafe impl<T> Sync for SyncCell<T> {}

impl<T> SyncCell<T> {
    pub const fn new(value: T) -> Self {
        Self {
            value: UnsafeCell::new(value),
        }
    }

    pub fn get_copy(&self) -> T
    where
        T: Copy,
    {
        // SAFETY: see the type-level serialization contract.
        unsafe { *self.value.get() }
    }

    pub fn set(&self, value: T) {
        // SAFETY: see the type-level serialization contract.
        unsafe { *self.value.get() = value }
    }
}
