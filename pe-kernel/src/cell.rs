//! A cell usable in `static`s of a single-threaded kernel.

use core::cell::UnsafeCell;

/// Interior mutability for statics without a lock.
///
/// The PE service is explicitly single-threaded and processes one PE at a
/// time, so a lock would only add code. Every access is documented as
/// requiring that no other access is live.
pub struct SyncCell<T> {
    value: UnsafeCell<T>,
}

// SAFETY: the service contract is one CPU and one PE at a time; all accesses
// happen on the same thread of execution, with interrupt gates serializing
// syscall entry.
unsafe impl<T> Sync for SyncCell<T> {}

impl<T> SyncCell<T> {
    /// Create a cell holding `value`.
    pub const fn new(value: T) -> Self {
        Self {
            value: UnsafeCell::new(value),
        }
    }

    /// Raw pointer to the value.
    ///
    /// # Safety
    ///
    /// The caller must ensure that no other reference to the value is live
    /// for the duration of the returned pointer's use.
    pub unsafe fn get(&self) -> *mut T {
        self.value.get()
    }
}

impl<T: Copy> SyncCell<T> {
    /// Copy the value out.
    pub fn get_copy(&self) -> T {
        // SAFETY: a Copy read cannot observe a partially written value, and
        // the single-threaded contract excludes concurrent writers.
        unsafe { *self.value.get() }
    }

    /// Replace the value.
    pub fn set(&self, value: T) {
        // SAFETY: see `get_copy`; single-threaded access.
        unsafe { *self.value.get() = value }
    }
}
