//! A minimal synchronous interior-mutability cell.
//!
//! The kernel is single-core and every access to these statics happens with
//! interrupts disabled (IRQ context or an [`crate::asm::InterruptGuard`]),
//! which is what makes the `Sync` promise below sound.

use core::cell::UnsafeCell;

/// `UnsafeCell` that can live in a `static`.
///
/// # Safety contract
///
/// Accessors must guarantee exclusive access, e.g. by running with
/// interrupts disabled on a single core.
#[repr(transparent)]
pub struct SyncUnsafeCell<T> {
    value: UnsafeCell<T>,
}

// SAFETY: see the module documentation - the kernel uses this only from
// code paths that run with interrupts disabled on a single core.
unsafe impl<T> Sync for SyncUnsafeCell<T> {}

impl<T> SyncUnsafeCell<T> {
    /// Create a new cell (usable in `static` initializers).
    pub const fn new(value: T) -> Self {
        Self {
            value: UnsafeCell::new(value),
        }
    }

    /// Get a mutable pointer to the contents.
    pub fn get(&self) -> *mut T {
        self.value.get()
    }
}
