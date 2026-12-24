// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Kernel-neutral SMP coordinator: CPU online table plus a bounded work queue.
//!
//! This is the policy skeleton the kernel adapter uses to hand independent
//! jobs (network polling, browser/HTTP work, storage housekeeping) to AP
//! worker loops. Hardware bring-up and the actual service-thread ownership
//! migration are integration steps tracked in the SMP plan.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::percpu::{CpuLifecycle, CpuRole, CpuRuntimeInfo, PerCpu};
use super::sync::{WorkItem, WorkQueue};
use super::topology::CpuTopology;

/// Bounded coordinator shared between BSP producers and AP consumers.
pub struct SmpCoordinator<const CAP: usize> {
    topology: CpuTopology,
    online: PerCpu<CpuRuntimeInfo>,
    queue: WorkQueue<CAP>,
    running: AtomicBool,
    submitted: AtomicU64,
    completed: AtomicU64,
}

impl<const CAP: usize> SmpCoordinator<CAP> {
    pub const fn new(topology: CpuTopology) -> Self {
        Self {
            topology,
            online: PerCpu::new(),
            queue: WorkQueue::new(),
            running: AtomicBool::new(false),
            submitted: AtomicU64::new(0),
            completed: AtomicU64::new(0),
        }
    }

    pub fn topology(&self) -> &CpuTopology {
        &self.topology
    }

    /// Mark the BSP online (logical CPU 0). Idempotence is intentionally
    /// rejected so accidental double initialization is visible.
    pub fn register_bsp(&self, now_ns: u64) -> Result<(), ()> {
        let Some(bsp) = self.topology.cpu(0) else {
            return Err(());
        };
        let info = CpuRuntimeInfo::new(0, bsp.apic_id, CpuRole::Bootstrap);
        info.mark_started(now_ns);
        self.online.set(0, info).map_err(|_| ())
    }

    /// Publish an AP online after its per-CPU tables/trampoline handshake.
    pub fn register_online_ap(&self, cpu_index: usize, now_ns: u64) -> Result<(), ()> {
        if cpu_index == 0 || cpu_index >= self.topology.cpu_count() {
            return Err(());
        }
        let Some(cpu) = self.topology.cpu(cpu_index) else {
            return Err(());
        };
        let info = CpuRuntimeInfo::new(cpu_index, cpu.apic_id, CpuRole::Application);
        info.mark_started(now_ns);
        self.online.set(cpu_index, info).map_err(|_| ())
    }

    pub fn online_count(&self) -> usize {
        // Count actually-online CPUs, not merely installed records: a CPU
        // explicitly marked Failed/Offline must not inflate active_cpus().
        (0..self.topology.cpu_count())
            .filter(|cpu| self.is_online(*cpu))
            .count()
    }

    pub fn is_online(&self, cpu_index: usize) -> bool {
        self.online.with(cpu_index, |slot| {
            slot.map(|info| info.state() == CpuLifecycle::Online)
                .unwrap_or(false)
        })
    }

    pub fn set_state(&self, cpu_index: usize, state: CpuLifecycle) -> bool {
        self.online.with(cpu_index, |slot| {
            if let Some(info) = slot {
                info.set_state(state);
                true
            } else {
                false
            }
        })
    }

    /// Enqueue a job from any CPU. Returns the item unchanged when full.
    pub fn submit(&self, item: WorkItem) -> Result<(), WorkItem> {
        self.queue.push(item)?;
        self.submitted.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Pop one job for an AP worker loop.
    pub fn take_job(&self) -> Option<WorkItem> {
        self.queue.pop()
    }

    /// Record that an online CPU executed one job.
    pub fn record_completion(&self, cpu_index: usize) -> bool {
        let credited = self.online.with(cpu_index, |slot| {
            if let Some(info) = slot {
                if info.state() == CpuLifecycle::Online {
                    info.record_work();
                    return true;
                }
            }
            false
        });
        if credited {
            self.completed.fetch_add(1, Ordering::Relaxed);
        }
        credited
    }

    pub fn pending_jobs(&self) -> usize {
        self.queue.len()
    }

    pub fn submitted_jobs(&self) -> u64 {
        self.submitted.load(Ordering::Relaxed)
    }

    pub fn completed_jobs(&self) -> u64 {
        self.completed.load(Ordering::Relaxed)
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    pub fn set_running(&self, running: bool) {
        self.running.store(running, Ordering::Release);
    }

    pub fn work_done(&self, cpu_index: usize) -> Option<u64> {
        self.online.with(cpu_index, |slot| {
            slot.map(|info| info.work_done.load(Ordering::Relaxed))
        })
    }
}

impl<const CAP: usize> Default for SmpCoordinator<CAP> {
    fn default() -> Self {
        Self::new(CpuTopology::default())
    }
}
