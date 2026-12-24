// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! SMP-safe primitives for the RustOS CPU layer.
//!
//! The existing single-core `sync::SyncUnsafeCell` relied on `cli` on one
//! CPU. These primitives are safe to share between BSP and AP threads:
//! `SpinLock`, `Once`, and a bounded allocation-free multi-producer /
//! multi-consumer `WorkQueue`.

use core::cell::UnsafeCell;
use core::hint::spin_loop;
use core::mem::MaybeUninit;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

/// Simple TAS spinlock with release/acquire ordering.
///
/// On a single CPU the caller must also disable interrupts while holding a
/// lock that can be taken by an interrupt handler; on SMP the lock itself
/// serialises CPUs and the same IRQ rule still applies per CPU.
pub struct SpinLock<T: ?Sized> {
    locked: AtomicBool,
    data: UnsafeCell<T>,
}

// SAFETY: access to `data` is granted only to the unique owner of the
// atomic lock; `T: Send` allows transferring that ownership across CPUs.
unsafe impl<T: ?Sized + Send> Send for SpinLock<T> {}
unsafe impl<T: ?Sized + Send> Sync for SpinLock<T> {}

impl<T> SpinLock<T> {
    /// Create an unlocked spinlock in a `static`/const context.
    pub const fn new(data: T) -> Self {
        Self {
            locked: AtomicBool::new(false),
            data: UnsafeCell::new(data),
        }
    }

    /// Consume the lock and return the protected value.
    pub fn into_inner(self) -> T {
        self.data.into_inner()
    }

    /// Access the value mutably through `&mut self` without locking.
    pub fn get_mut(&mut self) -> &mut T {
        // SAFETY: `&mut self` is exclusive.
        unsafe { &mut *self.data.get() }
    }
}

impl<T: ?Sized> SpinLock<T> {
    /// Acquire the lock, spinning with a CPU pause hint.
    pub fn lock(&self) -> SpinLockGuard<'_, T> {
        while self
            .locked
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            while self.locked.load(Ordering::Relaxed) {
                spin_loop();
            }
        }
        SpinLockGuard { lock: self }
    }

    /// Try to acquire the lock without spinning.
    pub fn try_lock(&self) -> Option<SpinLockGuard<'_, T>> {
        if self
            .locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
        {
            Some(SpinLockGuard { lock: self })
        } else {
            None
        }
    }

    /// True while another caller owns the lock.
    pub fn is_locked(&self) -> bool {
        self.locked.load(Ordering::Acquire)
    }

    /// Borrow the protected value without locking when `&mut self` proves
    /// exclusivity (also `T: ?Sized`).
    fn data_ptr(&self) -> *mut T {
        self.data.get()
    }
}

/// RAII guard returned by [`SpinLock::lock`].
pub struct SpinLockGuard<'a, T: ?Sized> {
    lock: &'a SpinLock<T>,
}

impl<T: ?Sized> Deref for SpinLockGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: this guard owns the lock exclusively.
        unsafe { &*self.lock.data_ptr() }
    }
}

impl<T: ?Sized> DerefMut for SpinLockGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: this guard owns the lock exclusively and `&mut self` is unique.
        unsafe { &mut *self.lock.data_ptr() }
    }
}

impl<T: ?Sized> Drop for SpinLockGuard<'_, T> {
    fn drop(&mut self) {
        self.lock.locked.store(false, Ordering::Release);
    }
}

const FLAGS_IF: u64 = 1 << 9;

/// Saved interrupt-enable state for [`IrqSpinLock`].
///
/// On the bare-metal `x86_64-unknown-uefi` target acquiring the lock disables
/// maskable interrupts and the guard restores the previous RFLAGS.IF state on
/// drop. Host builds keep the same lock ordering without executing privileged
/// `cli`/`sti` instructions, so the type stays host-testable.
struct IrqFlags(u64);

impl IrqFlags {
    fn save_and_disable() -> Self {
        #[cfg(all(target_arch = "x86_64", target_os = "uefi"))]
        {
            let flags: u64;
            // SAFETY: ring 0; pushfq/pop is balanced and cli only clears IF.
            unsafe {
                core::arch::asm!("pushfq", "pop {}", "cli", out(reg) flags);
            }
            Self(flags)
        }
        #[cfg(not(all(target_arch = "x86_64", target_os = "uefi")))]
        {
            Self(0)
        }
    }
}

impl Drop for IrqFlags {
    fn drop(&mut self) {
        #[cfg(all(target_arch = "x86_64", target_os = "uefi"))]
        {
            if self.0 & FLAGS_IF != 0 {
                // SAFETY: the guard observed IF set before disabling it.
                unsafe {
                    core::arch::asm!("sti", options(nostack));
                }
            }
        }
    }
}

/// Interrupt-safe spinlock for locks shared with interrupt handlers.
///
/// Field drop order is intentional: the inner `SpinLockGuard` is released
/// before `IrqFlags` restores interrupts. This prevents a local IRQ from
/// re-entering a just-unlocked critical section on the same CPU. The lock is
/// still a global SMP serialization point.
pub struct IrqSpinLock<T: ?Sized> {
    inner: SpinLock<T>,
}

impl<T> IrqSpinLock<T> {
    pub const fn new(data: T) -> Self {
        Self {
            inner: SpinLock::new(data),
        }
    }

    pub fn into_inner(self) -> T {
        self.inner.into_inner()
    }

    pub fn get_mut(&mut self) -> &mut T {
        self.inner.get_mut()
    }
}

impl<T: ?Sized> IrqSpinLock<T> {
    /// Disable local interrupts, then acquire the spinlock.
    pub fn lock(&self) -> IrqSpinLockGuard<'_, T> {
        let flags = IrqFlags::save_and_disable();
        let guard = self.inner.lock();
        IrqSpinLockGuard {
            guard,
            _flags: flags,
        }
    }

    /// Non-blocking IRQ-safe acquisition. Interrupts are disabled only while
    /// trying; a failed try restores the previous IF state immediately.
    pub fn try_lock(&self) -> Option<IrqSpinLockGuard<'_, T>> {
        let flags = IrqFlags::save_and_disable();
        match self.inner.try_lock() {
            Some(guard) => Some(IrqSpinLockGuard {
                guard,
                _flags: flags,
            }),
            None => {
                drop(flags);
                None
            }
        }
    }
}

/// RAII guard returned by [`IrqSpinLock::lock`].
pub struct IrqSpinLockGuard<'a, T: ?Sized> {
    // Declaration order is the drop order: unlock first, then restore IF.
    guard: SpinLockGuard<'a, T>,
    _flags: IrqFlags,
}

impl<T: ?Sized> Deref for IrqSpinLockGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        &*self.guard
    }
}

impl<T: ?Sized> DerefMut for IrqSpinLockGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut *self.guard
    }
}

const ONCE_UNINIT: u8 = 0;
const ONCE_RUNNING: u8 = 1;
const ONCE_DONE: u8 = 2;

/// One-time initialization cell usable from multiple CPUs.
///
/// A panic inside the initializer aborts the no_std kernel; on the host a
/// panicking initializer leaves the cell poisoned (`Running`) so it cannot
/// be mistaken for initialized.
pub struct Once<T> {
    state: AtomicU8,
    value: UnsafeCell<MaybeUninit<T>>,
}

// SAFETY: only one caller writes before publishing `ONCE_DONE`; all readers
// see the completed value through acquire ordering and only share `&T`.
unsafe impl<T: Send + Sync> Sync for Once<T> {}

impl<T> Once<T> {
    pub const fn new() -> Self {
        Self {
            state: AtomicU8::new(ONCE_UNINIT),
            value: UnsafeCell::new(MaybeUninit::uninit()),
        }
    }

    /// Returns the value only after initialization completed.
    pub fn get(&self) -> Option<&T> {
        if self.state.load(Ordering::Acquire) == ONCE_DONE {
            // SAFETY: state DONE is published only after `value.write`.
            Some(unsafe { (*self.value.get()).assume_init_ref() })
        } else {
            None
        }
    }

    /// Run `init` at most once and return a shared reference to its result.
    pub fn call_once(&self, init: impl FnOnce() -> T) -> &T {
        if self.state.load(Ordering::Acquire) == ONCE_DONE {
            // SAFETY: see `get`.
            return unsafe { (*self.value.get()).assume_init_ref() };
        }
        match self.state.compare_exchange(
            ONCE_UNINIT,
            ONCE_RUNNING,
            Ordering::Acquire,
            Ordering::Acquire,
        ) {
            Ok(_) => {
                let value = init();
                // SAFETY: this thread won the UNINIT -> RUNNING election.
                unsafe {
                    (*self.value.get()).write(value);
                }
                self.state.store(ONCE_DONE, Ordering::Release);
                // SAFETY: just initialized and published.
                unsafe { (*self.value.get()).assume_init_ref() }
            }
            Err(_) => loop {
                match self.state.load(Ordering::Acquire) {
                    ONCE_DONE => {
                        // SAFETY: initialization completed.
                        return unsafe { (*self.value.get()).assume_init_ref() };
                    }
                    ONCE_RUNNING => spin_loop(),
                    // A poisoned or foreign state cannot make progress.
                    _ => spin_loop(),
                }
            },
        }
    }

    /// True after `init` completed successfully.
    pub fn is_completed(&self) -> bool {
        self.state.load(Ordering::Acquire) == ONCE_DONE
    }
}

impl<T> Default for Once<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Drop for Once<T> {
    fn drop(&mut self) {
        if self.state.load(Ordering::Relaxed) == ONCE_DONE {
            // SAFETY: only the winning initializer moves a value into the
            // cell, and ONCE_DONE is published after that write. `&mut self`
            // proves no concurrent readers remain during drop.
            unsafe {
                (*self.value.get()).assume_init_drop();
            }
        }
    }
}

/// Function-pointer work item with one `usize` context value.
///
/// This is allocation-free and `Send`: the kernel worker pool stores
/// function pointers and opaque indices/pointers that are valid for the
/// lifetime of the queued job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkItem {
    pub func: fn(usize),
    pub arg: usize,
}

impl WorkItem {
    pub const fn new(func: fn(usize), arg: usize) -> Self {
        Self { func, arg }
    }

    pub fn run(self) {
        (self.func)(self.arg);
    }
}

struct QueueState<const CAP: usize> {
    items: [Option<WorkItem>; CAP],
    head: usize,
    tail: usize,
    len: usize,
}

impl<const CAP: usize> QueueState<CAP> {
    const fn new() -> Self {
        Self {
            items: [None; CAP],
            head: 0,
            tail: 0,
            len: 0,
        }
    }
}

/// Bounded FIFO work queue for AP/worker pools.
///
/// `push` is multi-producer and `pop` is multi-consumer; a single spinlock
/// protects the small ring buffer. No allocation, no busy-wait during pop.
pub struct WorkQueue<const CAP: usize> {
    state: SpinLock<QueueState<CAP>>,
}

impl<const CAP: usize> WorkQueue<CAP> {
    pub const fn new() -> Self {
        Self {
            state: SpinLock::new(QueueState::new()),
        }
    }

    /// Enqueue a job. Returns the item unchanged when the queue is full or
    /// has zero capacity.
    pub fn push(&self, item: WorkItem) -> Result<(), WorkItem> {
        let mut state = self.state.lock();
        let capacity = state.items.len();
        if capacity == 0 || state.len >= capacity {
            return Err(item);
        }
        let tail = state.tail;
        state.items[tail] = Some(item);
        state.tail = (tail + 1) % capacity;
        state.len += 1;
        Ok(())
    }

    /// Pop the oldest job, or `None` when empty.
    pub fn pop(&self) -> Option<WorkItem> {
        let mut state = self.state.lock();
        let capacity = state.items.len();
        if capacity == 0 || state.len == 0 {
            return None;
        }
        let head = state.head;
        let item = state.items[head].take();
        state.head = (head + 1) % capacity;
        state.len -= 1;
        item
    }

    pub fn len(&self) -> usize {
        self.state.lock().len
    }

    pub fn is_empty(&self) -> bool {
        self.state.lock().len == 0
    }

    pub fn capacity(&self) -> usize {
        CAP
    }

    pub fn clear(&self) {
        let mut state = self.state.lock();
        for slot in &mut state.items {
            *slot = None;
        }
        state.head = 0;
        state.tail = 0;
        state.len = 0;
    }
}

impl<const CAP: usize> Default for WorkQueue<CAP> {
    fn default() -> Self {
        Self::new()
    }
}

