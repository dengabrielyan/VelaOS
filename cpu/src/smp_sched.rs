// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Per-CPU round-robin task scheduler foundation.
//!
//! Tasks are pinned to one logical CPU, have a fixed table slot and a
//! caller-provided kernel stack. [`SmpScheduler::schedule`] updates the
//! per-CPU run queue and returns the next saved stack pointer; the actual
//! register/stack switch is [`switch_context`].
//!
//! Each saved task context owns a 576-byte frame with a 16-byte aligned
//! FXSAVE64 image (x87, MXCSR and XMM0..XMM15), six callee-saved general
//! registers, padding and the resume return address. A fresh task returns
//! through an internal trampoline which calls the task entry point with the
//! SysV stack alignment normally produced by `call`.
//!
//! This module deliberately does not touch the legacy global single-core
//! `sched.rs` state. The integration layer owns timer/IPI entry points and
//! calls `schedule` + `switch_context` from the per-CPU interrupt/worker path.

use core::arch::naked_asm;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use super::sync::IrqSpinLock;
use super::MAX_CPUS;

pub const MAX_TASKS: usize = 64;
pub const DEFAULT_QUANTUM_TICKS: u64 = 4;
/// Total saved context frame in bytes.
pub const FRAME_BYTES: usize = 576;
/// Offset of the 16-byte aligned FXSAVE64 image inside a saved frame.
pub const FXSAVE_OFFSET: usize = 0;
/// Size of the FXSAVE64 image.
pub const FXSAVE_BYTES: usize = 512;
/// Offset of the six saved SysV callee-saved GPRs (r15,r14,r13,r12,rbx,rbp).
pub const GPR_SAVE_OFFSET: usize = 512;
/// Offset of the saved return address.
pub const RETURN_ADDRESS_OFFSET: usize = 568;

const _: () = assert!(FXSAVE_OFFSET == 0);
const _: () = assert!(FXSAVE_BYTES == 512);
const _: () = assert!(GPR_SAVE_OFFSET == FXSAVE_OFFSET + FXSAVE_BYTES);
const _: () = assert!(RETURN_ADDRESS_OFFSET == GPR_SAVE_OFFSET + 48 + 8);
const _: () = assert!(FRAME_BYTES == RETURN_ADDRESS_OFFSET + 8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskState {
    Empty,
    Ready,
    Running,
    Blocked,
    Dead,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SchedError {
    InvalidCpu,
    InvalidTask,
    StackTooSmall,
    TableFull,
    QueueFull,
}

#[derive(Clone, Copy)]
struct TaskSlot {
    used: bool,
    cpu: u16,
    state: TaskState,
    saved_rsp: u64,
}

impl TaskSlot {
    const EMPTY: Self = Self {
        used: false,
        cpu: 0,
        state: TaskState::Empty,
        saved_rsp: 0,
    };
}

struct TaskTable {
    slots: [TaskSlot; MAX_TASKS],
}

impl TaskTable {
    const fn new() -> Self {
        Self {
            slots: [TaskSlot::EMPTY; MAX_TASKS],
        }
    }
}

struct QueueState<const CAP: usize> {
    items: [u32; CAP],
    head: usize,
    tail: usize,
    len: usize,
}

impl<const CAP: usize> QueueState<CAP> {
    const fn new() -> Self {
        Self {
            items: [0; CAP],
            head: 0,
            tail: 0,
            len: 0,
        }
    }
}

/// Fixed-capacity per-CPU FIFO run queue.
pub struct RunQueue<const CAP: usize> {
    // Scheduler entry points may be called from timer interrupt context.
    state: IrqSpinLock<QueueState<CAP>>,
}

impl<const CAP: usize> RunQueue<CAP> {
    pub const fn new() -> Self {
        Self {
            state: IrqSpinLock::new(QueueState::new()),
        }
    }

    fn push(&self, id: u32) -> Result<(), ()> {
        let mut state = self.state.lock();
        let capacity = state.items.len();
        if capacity == 0 || state.len >= capacity {
            return Err(());
        }
        let tail = state.tail;
        state.items[tail] = id;
        state.tail = (tail + 1) % capacity;
        state.len += 1;
        Ok(())
    }

    fn pop(&self) -> Option<u32> {
        let mut state = self.state.lock();
        let capacity = state.items.len();
        if capacity == 0 || state.len == 0 {
            return None;
        }
        let id = state.items[state.head];
        state.head = (state.head + 1) % capacity;
        state.len -= 1;
        Some(id)
    }

    pub fn len(&self) -> usize {
        self.state.lock().len
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl<const CAP: usize> Default for RunQueue<CAP> {
    fn default() -> Self {
        Self::new()
    }
}

/// Internal entry used for freshly created tasks.
///
/// The context restore returns here with a 16-byte aligned stack pointer.
/// Calling the actual task entry gives it the System V entry alignment
/// (`RSP % 16 == 8`) exactly as if it had been reached by `call`.
#[unsafe(naked)]
unsafe extern "sysv64" fn task_entry_trampoline() -> ! {
    naked_asm!("call r15", "ud2");
}

/// Build an initial task stack for [`switch_context`].
///
/// Returns the saved RSP to hand to the first context switch. The synthetic
/// frame is laid out as:
///
/// * `[0..512]` — valid initial FXSAVE64 image (default x87 control word and
///   MXCSR, all XMM registers cleared);
/// * `[512..560]` — callee-saved GPR restore slots, with `r15` holding the
///   task entry address;
/// * `[560..568]` — padding;
/// * `[568..576]` — return address of the internal entry trampoline.
///
/// The frame base is 16-byte aligned. After the restore and `ret`, the
/// trampoline executes `call r15`, so the task entry observes `RSP % 16 == 8`.
pub fn build_initial_stack(stack: &mut [u8], entry: fn() -> !) -> Option<u64> {
    if entry as usize == 0 {
        return None;
    }
    let bottom = stack.as_mut_ptr() as usize;
    let top = (bottom.checked_add(stack.len())?) & !0xF;
    let rsp_init = top.checked_sub(FRAME_BYTES)?;
    if rsp_init < bottom || rsp_init % 16 != 0 {
        return None;
    }
    let start = rsp_init - bottom;
    let frame = &mut stack[start..start + FRAME_BYTES];
    frame.fill(0);
    // FXSAVE64 image: x87 control word and default MXCSR. The all-zero
    // remainder clears the x87 tags and XMM0..XMM15.
    frame[FXSAVE_OFFSET..FXSAVE_OFFSET + 2].copy_from_slice(&0x037fu16.to_le_bytes());
    frame[FXSAVE_OFFSET + 24..FXSAVE_OFFSET + 28].copy_from_slice(&0x1f80u32.to_le_bytes());
    // `r15` is consumed by `task_entry_trampoline`.
    frame[GPR_SAVE_OFFSET..GPR_SAVE_OFFSET + 8]
        .copy_from_slice(&(entry as usize as u64).to_le_bytes());
    frame[RETURN_ADDRESS_OFFSET..RETURN_ADDRESS_OFFSET + 8]
        .copy_from_slice(&(task_entry_trampoline as usize as u64).to_le_bytes());
    Some(rsp_init as u64)
}

/// Save the current callee-saved GPR/FPU/SIMD context and switch stacks.
///
/// # Safety
/// `old_rsp` must point at a writable 64-bit slot; `new_rsp` must be a stack
/// pointer created by [`build_initial_stack`] or a previous switch. Caller
/// must be in ring 0 with the target stack mapped/exclusively owned, SSE
/// state enabled (`CR4.OSFXSR`/`CR4.OSXMMEXCPT`), and the frame base aligned
/// to 16 bytes. The explicit `sysv64` ABI keeps `old_rsp`/`new_rsp` in
/// `rdi`/`rsi` on UEFI targets as well, where plain `extern "C"` is Win64.
/// Interrupts must be disabled (or otherwise exclude a reentrant switch on
/// the same CPU) while the context frame is being written/restored.
#[unsafe(naked)]
pub unsafe extern "sysv64" fn switch_context(old_rsp: *mut u64, new_rsp: u64) {
    naked_asm!(
        // Entry RSP is 8 mod 16 (a normal `call` return address is at [rsp]).
        // Subtract 568 (8 mod 16) so the new RSP is 16-byte aligned for
        // FXSAVE64 and the original return address lands at offset 568.
        "sub rsp, 568",
        "fxsave64 [rsp]",
        "mov [rsp + 512], r15",
        "mov [rsp + 520], r14",
        "mov [rsp + 528], r13",
        "mov [rsp + 536], r12",
        "mov [rsp + 544], rbx",
        "mov [rsp + 552], rbp",
        "mov [rdi], rsp",
        "mov rsp, rsi",
        "fxrstor64 [rsp]",
        "add rsp, 512",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "add rsp, 8",
        "ret"
    );
}

/// Per-CPU scheduler with fixed task table and run queues.
pub struct SmpScheduler<const QUEUE_CAP: usize> {
    queues: [RunQueue<QUEUE_CAP>; MAX_CPUS],
    tasks: IrqSpinLock<TaskTable>,
    current: [AtomicU32; MAX_CPUS],
    ticks: [AtomicU64; MAX_CPUS],
    switches: [AtomicU64; MAX_CPUS],
    enabled: [AtomicBool; MAX_CPUS],
    quantum: u64,
}

impl<const QUEUE_CAP: usize> SmpScheduler<QUEUE_CAP> {
    pub const fn new() -> Self {
        Self {
            queues: [const { RunQueue::new() }; MAX_CPUS],
            tasks: IrqSpinLock::new(TaskTable::new()),
            current: [const { AtomicU32::new(0) }; MAX_CPUS],
            ticks: [const { AtomicU64::new(0) }; MAX_CPUS],
            switches: [const { AtomicU64::new(0) }; MAX_CPUS],
            enabled: [const { AtomicBool::new(false) }; MAX_CPUS],
            quantum: DEFAULT_QUANTUM_TICKS,
        }
    }

    pub fn with_quantum(mut self, quantum: u64) -> Self {
        self.quantum = quantum.max(1);
        self
    }

    /// Mark one CPU ready to run scheduled tasks.
    pub fn init_cpu(&self, cpu: usize) -> bool {
        if cpu >= MAX_CPUS {
            return false;
        }
        self.current[cpu].store(0, Ordering::Release);
        self.enabled[cpu].store(true, Ordering::Release);
        true
    }

    /// Add a task pinned to `cpu`. The stack is not copied; it must remain
    /// allocated and exclusive for the lifetime of the task.
    pub fn spawn(
        &self,
        cpu: usize,
        stack: &mut [u8],
        entry: fn() -> !,
    ) -> Result<TaskId, SchedError> {
        if cpu >= MAX_CPUS {
            return Err(SchedError::InvalidCpu);
        }
        let saved_rsp = build_initial_stack(stack, entry).ok_or(SchedError::StackTooSmall)?;
        let mut table = self.tasks.lock();
        let Some(slot) = (1..MAX_TASKS).find(|slot| !table.slots[*slot].used) else {
            return Err(SchedError::TableFull);
        };
        table.slots[slot] = TaskSlot {
            used: true,
            cpu: cpu as u16,
            state: TaskState::Ready,
            saved_rsp,
        };
        let id = TaskId(slot as u32);
        if self.queues[cpu].push(id.0).is_err() {
            table.slots[slot] = TaskSlot::EMPTY;
            return Err(SchedError::QueueFull);
        }
        Ok(id)
    }

    fn pop_ready_locked(&self, cpu: usize, table: &mut TaskTable) -> Option<TaskId> {
        while let Some(raw) = self.queues[cpu].pop() {
            let index = raw as usize;
            if index == 0 || index >= MAX_TASKS {
                continue;
            }
            let slot = &mut table.slots[index];
            if !slot.used || slot.cpu as usize != cpu || slot.state != TaskState::Ready {
                continue;
            }
            slot.state = TaskState::Running;
            return Some(TaskId(raw));
        }
        None
    }

    /// Select the first task for a freshly initialized CPU (boot/idle context
    /// is not saved). Returns its initial stack pointer.
    pub fn start_cpu(&self, cpu: usize, _old_rsp: u64) -> Option<u64> {
        if cpu >= MAX_CPUS || !self.enabled[cpu].load(Ordering::Acquire) {
            return None;
        }
        let mut table = self.tasks.lock();
        if self.current[cpu].load(Ordering::Acquire) != 0 {
            return None;
        }
        let next = self.pop_ready_locked(cpu, &mut table)?;
        let rsp = table.slots[next.0 as usize].saved_rsp;
        self.current[cpu].store(next.0, Ordering::Release);
        self.switches[cpu].fetch_add(1, Ordering::Relaxed);
        Some(rsp)
    }

    /// Round-robin schedule: save `old_rsp` for the current task, put it at
    /// the tail if it is still runnable, and return the next task's saved RSP
    /// (or `None` to continue the current task).
    pub fn schedule(&self, cpu: usize, old_rsp: u64) -> Option<u64> {
        if cpu >= MAX_CPUS || !self.enabled[cpu].load(Ordering::Acquire) {
            return None;
        }
        let mut table = self.tasks.lock();
        let current_raw = self.current[cpu].load(Ordering::Acquire);
        let current_index = current_raw as usize;
        if current_raw == 0 || current_index >= MAX_TASKS {
            return None;
        }
        if !table.slots[current_index].used || table.slots[current_index].cpu as usize != cpu {
            return None;
        }
        table.slots[current_index].saved_rsp = old_rsp;
        if table.slots[current_index].state == TaskState::Running {
            table.slots[current_index].state = TaskState::Ready;
            if self.queues[cpu].push(current_raw).is_err() {
                table.slots[current_index].state = TaskState::Running;
                return None;
            }
        }
        let Some(next) = self.pop_ready_locked(cpu, &mut table) else {
            if table.slots[current_index].state == TaskState::Ready {
                table.slots[current_index].state = TaskState::Running;
            } else {
                self.current[cpu].store(0, Ordering::Release);
            }
            return None;
        };
        if next.0 == current_raw {
            // Only the current task was runnable; it was popped back as
            // Running by pop_ready_locked.
            return None;
        }
        let rsp = table.slots[next.0 as usize].saved_rsp;
        self.current[cpu].store(next.0, Ordering::Release);
        self.switches[cpu].fetch_add(1, Ordering::Relaxed);
        Some(rsp)
    }

    /// Block the current task and switch to the next ready one, if any.
    pub fn block_current(&self, cpu: usize, old_rsp: u64) -> Option<u64> {
        if cpu >= MAX_CPUS || !self.enabled[cpu].load(Ordering::Acquire) {
            return None;
        }
        let mut table = self.tasks.lock();
        let current_raw = self.current[cpu].load(Ordering::Acquire);
        let current_index = current_raw as usize;
        if current_raw != 0 && current_index < MAX_TASKS {
            let slot = &mut table.slots[current_index];
            if slot.used && slot.cpu as usize == cpu {
                slot.saved_rsp = old_rsp;
                slot.state = TaskState::Blocked;
            }
        }
        let next = self.pop_ready_locked(cpu, &mut table);
        match next {
            Some(next) => {
                let rsp = table.slots[next.0 as usize].saved_rsp;
                self.current[cpu].store(next.0, Ordering::Release);
                self.switches[cpu].fetch_add(1, Ordering::Relaxed);
                Some(rsp)
            }
            None => {
                self.current[cpu].store(0, Ordering::Release);
                None
            }
        }
    }

    /// Mark a blocked task ready and enqueue it on its pinned CPU.
    pub fn wake(&self, id: TaskId) -> bool {
        let index = id.0 as usize;
        if index == 0 || index >= MAX_TASKS {
            return false;
        }
        let mut table = self.tasks.lock();
        let slot = table.slots[index];
        if !slot.used || slot.state != TaskState::Blocked || slot.cpu as usize >= MAX_CPUS {
            return false;
        }
        let cpu = slot.cpu as usize;
        table.slots[index].state = TaskState::Ready;
        if self.queues[cpu].push(id.0).is_err() {
            table.slots[index].state = TaskState::Blocked;
            return false;
        }
        true
    }

    /// Timer tick hook: returns true when the caller should call `schedule`.
    pub fn on_tick(&self, cpu: usize) -> bool {
        if cpu >= MAX_CPUS {
            return false;
        }
        let tick = self.ticks[cpu].fetch_add(1, Ordering::Relaxed) + 1;
        tick % self.quantum == 0
    }

    pub fn current(&self, cpu: usize) -> Option<TaskId> {
        if cpu >= MAX_CPUS {
            return None;
        }
        let id = self.current[cpu].load(Ordering::Acquire);
        (id != 0).then_some(TaskId(id))
    }

    pub fn task_state(&self, id: TaskId) -> Option<TaskState> {
        let index = id.0 as usize;
        if index == 0 || index >= MAX_TASKS {
            return None;
        }
        let table = self.tasks.lock();
        let slot = table.slots[index];
        slot.used.then_some(slot.state)
    }

    pub fn queue_len(&self, cpu: usize) -> usize {
        if cpu >= MAX_CPUS {
            0
        } else {
            self.queues[cpu].len()
        }
    }

    pub fn ticks(&self, cpu: usize) -> u64 {
        if cpu >= MAX_CPUS {
            0
        } else {
            self.ticks[cpu].load(Ordering::Relaxed)
        }
    }

    pub fn switches(&self, cpu: usize) -> u64 {
        if cpu >= MAX_CPUS {
            0
        } else {
            self.switches[cpu].load(Ordering::Relaxed)
        }
    }
}

impl<const QUEUE_CAP: usize> Default for SmpScheduler<QUEUE_CAP> {
    fn default() -> Self {
        Self::new()
    }
}
