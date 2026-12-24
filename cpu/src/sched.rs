//! Kernel threads and a preemptive round-robin scheduler.
//!
//! Each thread has a [`Thread`] control block and its own stack. A thread's
//! saved context is an [`InterruptFrame`] on its stack: the scheduler
//! switches threads by returning a different frame to the interrupt return
//! path (`iretq` restores registers, RIP, CS and RFLAGS in one go).
//!
//! Preemption is driven by the PIT (IRQ0): [`on_timer_tick`] runs every
//! tick and, when the quantum expires, [`schedule`] picks the next ready
//! thread. [`yield_now`] and [`exit`] force a switch through the software
//! interrupt at [`crate::interrupts::YIELD_VECTOR`] (`int 0x30`).
//!
//! All scheduler state is protected by disabling interrupts
//! ([`InterruptGuard`]) on this single-core kernel.

use core::arch::asm;
use core::mem::size_of;

use crate::asm::InterruptGuard;
use crate::gdt;
use crate::interrupts::{InterruptFrame, FX_BYTES};
use crate::sync::SyncUnsafeCell;

/// Maximum number of threads (one slot is the initial kernel context).
pub const MAX_THREADS: usize = 8;
/// Timer ticks a thread runs before it is preempted.
pub const QUANTUM_TICKS: u64 = 1;

/// Entry point of a kernel thread. It must not return; use [`exit`].
pub type ThreadEntry = extern "C" fn() -> !;

/// Handle of a created thread.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ThreadId(pub usize);

impl ThreadId {
    /// Index of the thread in the scheduler table.
    pub fn index(self) -> usize {
        self.0
    }
}

/// Lifecycle of a thread.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ThreadState {
    /// Slot never used.
    Empty,
    /// Runnable, waiting for CPU time.
    Ready,
    /// Currently executing.
    Running,
    /// Finished (or exited); never scheduled again.
    Dead,
}

/// Thread control block.
#[derive(Clone, Copy)]
pub struct Thread {
    /// Saved stack pointer: points at the thread's [`InterruptFrame`].
    pub rsp: u64,
    pub state: ThreadState,
    /// How often this thread was scheduled in.
    pub switches_in: u64,
}

impl Thread {
    const EMPTY: Thread = Thread {
        rsp: 0,
        state: ThreadState::Empty,
        switches_in: 0,
    };
}

/// Scheduler state (single core).
struct Scheduler {
    threads: [Thread; MAX_THREADS],
    current: usize,
    quantum: u64,
    switches: u64,
    enabled: bool,
}

impl Scheduler {
    const fn new() -> Self {
        Self {
            threads: [Thread::EMPTY; MAX_THREADS],
            current: 0,
            quantum: QUANTUM_TICKS,
            switches: 0,
            enabled: false,
        }
    }

    /// Round-robin scan for the next thread in `Ready` state.
    fn next_ready(&self) -> Option<usize> {
        // Offsets 1..MAX_THREADS-1: every other slot exactly once.
        (1..MAX_THREADS)
            .map(|offset| (self.current + offset) % MAX_THREADS)
            .find(|&index| self.threads[index].state == ThreadState::Ready)
    }

    /// Advance the round-robin state machine by one scheduling decision.
    ///
    /// Returns the thread to run next, or `None` when the current thread
    /// should simply continue.
    fn select_next(&mut self) -> Option<usize> {
        let current = self.current;
        if self.threads[current].state == ThreadState::Running {
            self.threads[current].state = ThreadState::Ready;
        }
        match self.next_ready() {
            Some(next) => {
                self.threads[next].state = ThreadState::Running;
                self.threads[next].switches_in += 1;
                self.current = next;
                self.switches += 1;
                Some(next)
            }
            None => {
                if self.threads[current].state == ThreadState::Ready {
                    self.threads[current].state = ThreadState::Running;
                }
                None
            }
        }
    }
}

static SCHEDULER: SyncUnsafeCell<Scheduler> = SyncUnsafeCell::new(Scheduler::new());

/// Make the calling context thread 0 and enable preemption.
///
/// Call after the IDT and PIT are installed and before enabling interrupts.
pub fn init() {
    let _guard = InterruptGuard::new();
    // SAFETY: interrupts disabled on a single core.
    unsafe {
        let scheduler = &mut *SCHEDULER.get();
        *scheduler = Scheduler::new();
        scheduler.threads[0] = Thread {
            rsp: 0,
            state: ThreadState::Running,
            switches_in: 0,
        };
        scheduler.enabled = true;
    }
}

/// Create a thread that starts at `entry` on `stack`.
///
/// The scheduler takes exclusive ownership of the stack for the thread's
/// lifetime. Supply at least 4 KiB, and more for deep calls or large locals.
/// Returns `None` before init, when the table is full or the stack is too small.
pub fn spawn(entry: ThreadEntry, stack: &'static mut [u8]) -> Option<ThreadId> {
    let _guard = InterruptGuard::new();
    // SAFETY: interrupts disabled on a single core.
    unsafe {
        let scheduler = &mut *SCHEDULER.get();
        if !scheduler.enabled || stack.len() < 4096 {
            return None;
        }
        let slot = scheduler
            .threads
            .iter()
            .position(|thread| thread.state == ThreadState::Empty)?;
        let rsp = build_initial_frame(stack, entry)?;
        scheduler.threads[slot] = Thread {
            rsp,
            state: ThreadState::Ready,
            switches_in: 0,
        };
        Some(ThreadId(slot))
    }
}

/// Lay out a synthetic interrupt frame on `stack` so that the first
/// `iretq` from the scheduler enters `entry`.
///
/// Returns the saved stack pointer (frame address), or `None` when the
/// stack is too small. `iretq` restores RSP/SS from the frame too, so the
/// thread starts with `RSP % 16 == 8` and has 32 bytes of Win64 home
/// space above the synthetic return address. The thread must never return.
pub fn build_initial_frame(stack: &mut [u8], entry: ThreadEntry) -> Option<u64> {
    let bottom = stack.as_mut_ptr() as usize;
    let top = (bottom + stack.len()) & !0xF;
    // Keep the home space and synthetic return address above the complete
    // frame, with an extra 8 bytes of padding to retain FXSAVE alignment.
    let frame_address = top.checked_sub(48 + size_of::<InterruptFrame>())?;
    let fx = frame_address.checked_sub(FX_BYTES)?.checked_sub(bottom)?;
    let saved = &mut stack[fx..top - bottom];
    saved.fill(0);
    // FXSAVE64 image: x87 control word, empty tag word and default MXCSR.
    saved[..2].copy_from_slice(&0x037fu16.to_le_bytes());
    saved[24..28].copy_from_slice(&0x1f80u32.to_le_bytes());
    // SAFETY: the frame is in the checked subslice and aligned to 16.
    unsafe {
        let frame = &mut *saved.as_mut_ptr().add(FX_BYTES).cast::<InterruptFrame>();
        frame.rip = entry as usize as u64;
        frame.cs = gdt::KERNEL_CODE as u64;
        // Bit 1 is reserved-and-one; bit 9 (IF) enables interrupts in the
        // new thread.
        frame.rflags = 0x202;
        frame.rsp = (top - 40) as u64;
        frame.ss = gdt::KERNEL_DATA as u64;
    }
    Some(frame_address as u64)
}

/// Scheduling decision from interrupt context: returns the frame to
/// resume (the current one or another thread's).
///
/// Interrupts are already disabled by the interrupt gate.
pub(crate) fn schedule(frame_address: u64) -> u64 {
    // SAFETY: single core, interrupt context.
    let scheduler = unsafe { &mut *SCHEDULER.get() };
    let current = scheduler.current;
    scheduler.threads[current].rsp = frame_address;
    match scheduler.select_next() {
        Some(next) => scheduler.threads[next].rsp,
        None if scheduler.threads[current].state == ThreadState::Running => frame_address,
        None => {
            // The last thread exited. Subsequent timer interrupts must
            // return to this idle loop instead of nesting a new idle loop
            // and another saved frame on each tick.
            scheduler.enabled = false;
            idle_forever()
        }
    }
}

/// PIT tick hook: preempt the running thread when its quantum is used up.
pub(crate) fn on_timer_tick(frame_address: u64) -> u64 {
    // SAFETY: single core, interrupt context.
    let scheduler = unsafe { &mut *SCHEDULER.get() };
    if !scheduler.enabled {
        return frame_address;
    }
    if scheduler.quantum > 1 {
        scheduler.quantum -= 1;
        return frame_address;
    }
    scheduler.quantum = QUANTUM_TICKS;
    schedule(frame_address)
}

/// Cooperatively give up the CPU; returns when this thread is scheduled
/// again.
pub fn yield_now() {
    let _guard = InterruptGuard::new();
    // SAFETY: the yield stub saves the full register context and the
    // scheduler restores it before this thread runs again. Memory may be
    // changed by other threads, so no `nomem`.
    unsafe { asm!("int 0x30") };
}

/// Terminate the current thread (enters [`ThreadState::Dead`]). Never
/// returns.
pub fn exit() -> ! {
    let _guard = InterruptGuard::new();
    // SAFETY: single core with interrupts disabled. The dead thread's
    // frame is never resumed by the scheduler.
    unsafe {
        let scheduler = &mut *SCHEDULER.get();
        scheduler.threads[scheduler.current].state = ThreadState::Dead;
        asm!("int 0x30");
    }
    // Only reached if the scheduler found nothing else to run.
    idle_forever()
}

/// Halt with interrupts enabled, waiting for something to happen.
fn idle_forever() -> ! {
    loop {
        // SAFETY: ring 0; sti/hlt/cli is the standard idle sequence.
        unsafe { asm!("sti", "hlt", "cli") };
    }
}

/// Snapshot of the scheduler counters.
#[derive(Clone, Copy, Debug)]
pub struct Stats {
    pub switches: u64,
    pub current: usize,
}

/// Read the scheduler counters.
pub fn stats() -> Stats {
    let _guard = InterruptGuard::new();
    // SAFETY: interrupts disabled.
    let scheduler = unsafe { &*SCHEDULER.get() };
    Stats {
        switches: scheduler.switches,
        current: scheduler.current,
    }
}

/// State of a thread.
pub fn thread_state(id: ThreadId) -> Option<ThreadState> {
    let _guard = InterruptGuard::new();
    // SAFETY: interrupts disabled.
    let scheduler = unsafe { &*SCHEDULER.get() };
    scheduler.threads.get(id.0).map(|thread| thread.state)
}

/// True when at least one thread is ready to run.
pub fn has_ready_threads() -> bool {
    let _guard = InterruptGuard::new();
    // SAFETY: interrupts disabled.
    let scheduler = unsafe { &*SCHEDULER.get() };
    scheduler
        .threads
        .iter()
        .any(|thread| thread.state == ThreadState::Ready)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_scheduler(threads: usize) -> Scheduler {
        let mut scheduler = Scheduler::new();
        for index in 1..threads {
            scheduler.threads[index] = Thread {
                rsp: 0,
                state: ThreadState::Ready,
                switches_in: 0,
            };
        }
        scheduler.threads[0] = Thread {
            rsp: 0,
            state: ThreadState::Running,
            switches_in: 0,
        };
        scheduler
    }

    #[test]
    fn round_robin_fair() {
        let mut scheduler = test_scheduler(4);
        let mut turns = [0u32; 4];
        for _ in 0..12 {
            let next = scheduler.select_next().unwrap();
            turns[next] += 1;
        }
        // Three ready threads and the running one rotate evenly.
        assert_eq!(turns, [3, 3, 3, 3]);
        assert_eq!(scheduler.switches, 12);
    }

    #[test]
    fn dead_threads_are_skipped() {
        let mut scheduler = test_scheduler(3);
        scheduler.threads[1].state = ThreadState::Dead;
        let first = scheduler.select_next().unwrap();
        assert_eq!(first, 2);
        let second = scheduler.select_next().unwrap();
        assert_eq!(second, 0);
        assert_eq!(scheduler.threads[1].state, ThreadState::Dead);
    }

    #[test]
    fn single_thread_keeps_running() {
        let mut scheduler = test_scheduler(1);
        assert_eq!(scheduler.select_next(), None);
        assert_eq!(scheduler.threads[0].state, ThreadState::Running);
        assert_eq!(scheduler.switches, 0);
    }

    #[test]
    fn exiting_thread_is_not_reselected() {
        let mut scheduler = test_scheduler(2);
        assert_eq!(scheduler.select_next(), Some(1));
        scheduler.threads[1].state = ThreadState::Dead; // thread 1 exits
        assert_eq!(scheduler.select_next(), Some(0));
        assert_eq!(scheduler.threads[0].state, ThreadState::Running);
        assert_eq!(scheduler.threads[1].state, ThreadState::Dead);
    }

    #[test]
    fn initial_frame_is_well_formed() {
        let mut stack = [0u8; 4096];
        let frame_address = build_initial_frame(&mut stack, test_entry).unwrap();
        // Leave space for the Win64 home area and return slot.
        let top = (stack.as_ptr() as u64 + 4096) & !0xF;
        assert_eq!(frame_address % 16, 0);
        assert!(frame_address >= stack.as_ptr() as u64);
        // SAFETY: the frame was just built inside `stack`.
        let frame = unsafe { &*(frame_address as *const InterruptFrame) };
        let entry: ThreadEntry = test_entry;
        assert_eq!(frame.rip, entry as usize as u64);
        assert_eq!(frame.cs, gdt::KERNEL_CODE as u64);
        assert_eq!(frame.rflags & 0x200, 0x200);
        assert_eq!(frame.rsp % 16, 8);
        assert_eq!(frame.rsp, top - 40);
        assert_eq!(frame.ss, gdt::KERNEL_DATA as u64);
        assert_eq!(frame.vector, 0);
        assert_eq!(frame.error_code, 0);
        assert!(frame.regs.iter().all(|&reg| reg == 0));
    }

    #[test]
    fn initial_fx_image_is_aligned_and_initialized_on_a_dirty_stack() {
        let mut storage = [0xAA; 4096];
        let stack = &mut storage[1..4095];
        let frame = build_initial_frame(stack, test_entry).unwrap() as usize;
        let fx = frame - FX_BYTES;
        assert_eq!(fx % 16, 0);
        let offset = fx - stack.as_ptr() as usize;
        let mut expected = [0; FX_BYTES];
        expected[..2].copy_from_slice(&[0x7f, 0x03]);
        expected[24..28].copy_from_slice(&[0x80, 0x1f, 0, 0]);
        assert_eq!(stack[offset..offset + FX_BYTES], expected);
        assert_eq!(storage[0], 0xAA);
        assert_eq!(storage[4095], 0xAA);
    }

    #[test]
    fn tiny_stack_is_rejected() {
        let mut stack = [0u8; 128];
        assert_eq!(build_initial_frame(&mut stack, test_entry), None);
    }

    extern "C" fn test_entry() -> ! {
        loop {
            core::hint::spin_loop();
        }
    }
}
