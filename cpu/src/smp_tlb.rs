// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Cross-CPU TLB shootdown protocol (bounded, allocation-free).
//!
//! A CPU that changes a page table and is about to free/reuse a frame must
//! invalidate stale translations on every other CPU that may have cached them.
//! This module provides the serialized request/generation/ack protocol and the
//! real `invlpg` flush; the IDT/IPI entry point still has to call
//! [`TlbShootdown::handle_ipi`] on vector [`TLB_SHOOTDOWN_VECTOR`].

use core::sync::atomic::{AtomicU64, Ordering};

use super::apic::{ApicError, IpiMode, LocalApic};
use super::sync::{IrqSpinLock, SpinLock, SpinLockGuard};
use super::topology::{CpuSet, CpuTopology};
use super::MAX_CPUS;

/// Fixed vector reserved for TLB shootdown IPIs (must be added to every AP's
/// IDT by the integration layer).
pub const TLB_SHOOTDOWN_VECTOR: u8 = 0xFD;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShootdownError {
    InvalidRange,
    InvalidTarget,
    Busy,
    IpiFailed,
    Timeout,
}

/// Minimal fixed-IPI sender required by [`TlbShootdown::shoot`].
pub trait FixedIpiSender {
    fn send_fixed_ipi(&mut self, destination_apic_id: u32, vector: u8) -> Result<(), ApicError>;
}

impl FixedIpiSender for LocalApic {
    fn send_fixed_ipi(&mut self, destination_apic_id: u32, vector: u8) -> Result<(), ApicError> {
        self.send_ipi(destination_apic_id, IpiMode::Fixed, vector)
    }
}

#[derive(Clone, Copy)]
struct TlbRequest {
    generation: u64,
    addr: u64,
    len: u64,
    targets: u64,
}

/// Serialized TLB shootdown state shared by all CPUs.
pub struct TlbShootdown {
    active: SpinLock<()>,
    // May be taken by the IPI handler on the same CPU; keep IRQ disabled.
    request: IrqSpinLock<TlbRequest>,
    acks: [AtomicU64; MAX_CPUS],
}

impl TlbShootdown {
    pub const fn new() -> Self {
        Self {
            active: SpinLock::new(()),
            request: IrqSpinLock::new(TlbRequest {
                generation: 0,
                addr: 0,
                len: 0,
                targets: 0,
            }),
            acks: [const { AtomicU64::new(0) }; MAX_CPUS],
        }
    }

    /// Validate and begin one shootdown request. The returned guard keeps
    /// other initiators out until it is dropped (normally after `wait`).
    pub fn begin<'a>(
        &'a self,
        addr: u64,
        len: u64,
        targets: CpuSet,
    ) -> Result<ActiveShootdown<'a>, ShootdownError> {
        validate_range(addr, len)?;
        let active = self.active.try_lock().ok_or(ShootdownError::Busy)?;
        let generation = {
            let mut request = self.request.lock();
            let next = request.generation.wrapping_add(1);
            let generation = if next == 0 { 1 } else { next };
            let bits = targets.bits();
            for cpu in 0..MAX_CPUS {
                if bits & (1u64 << cpu) != 0 {
                    self.acks[cpu].store(0, Ordering::Relaxed);
                }
            }
            *request = TlbRequest {
                generation,
                addr,
                len,
                targets: bits,
            };
            generation
        };
        Ok(ActiveShootdown {
            shootdown: self,
            _active: active,
            generation,
            targets,
        })
    }

    /// IPI handler body: if `cpu_index` is a target of the current request,
    /// execute `flush(addr, len)` once and publish the generation ack.
    ///
    /// The closure form is host-testable without executing privileged code.
    pub fn handle_with<F: FnOnce(u64, u64)>(&self, cpu_index: usize, flush: F) -> bool {
        if cpu_index >= MAX_CPUS {
            return false;
        }
        let request = {
            let guard = self.request.lock();
            *guard
        };
        if request.generation == 0 {
            return false;
        }
        let bit = 1u64 << cpu_index;
        if request.targets & bit == 0 {
            return false;
        }
        if self.acks[cpu_index].load(Ordering::Acquire) == request.generation {
            return false;
        }
        flush(request.addr, request.len);
        // Do not publish an old generation if a newer request superseded it
        // while this handler was flushing (possible after an initiator
        // timeout). The interrupting CPU serializes handlers for the same
        // target, so a plain release store is enough within this generation.
        let still_current = {
            let current = self.request.lock();
            current.generation == request.generation
        };
        if still_current {
            self.acks[cpu_index].store(request.generation, Ordering::Release);
        }
        true
    }

    /// Real IPI handler called from the per-CPU interrupt entry.
    pub fn handle_ipi(&self, cpu_index: usize) -> bool {
        if cpu_index >= MAX_CPUS {
            return false;
        }
        self.handle_with(cpu_index, |addr, len| {
            // SAFETY: interrupt context, ring 0; range was validated by begin.
            unsafe { flush_tlb_range(addr, len) };
        })
    }

    /// Flush locally and IPI all other CPUs in `targets`, then wait for their
    /// acknowledgements. Must be called on `origin_cpu` in ring 0.
    ///
    /// # Safety
    /// The caller owns the page-table serialization for the range and must not
    /// free/reuse the backing frames on `Timeout`/`IpiFailed` (returning an
    /// error means the shootdown is not guaranteed complete).
    pub unsafe fn shoot(
        &self,
        origin_cpu: usize,
        addr: u64,
        len: u64,
        mut targets: CpuSet,
        topology: &CpuTopology,
        ipi: &mut dyn FixedIpiSender,
        expired: impl FnMut() -> bool,
    ) -> Result<(), ShootdownError> {
        validate_range(addr, len)?;
        let cpu_count = topology.cpu_count();
        if origin_cpu >= cpu_count {
            return Err(ShootdownError::InvalidTarget);
        }
        if cpu_count < 64 && (targets.bits() >> cpu_count) != 0 {
            return Err(ShootdownError::InvalidTarget);
        }
        targets.remove(origin_cpu);
        // SAFETY: forwarded from caller; local CPU must invalidate as well.
        unsafe { flush_tlb_range(addr, len) };
        if targets.is_empty() {
            return Ok(());
        }
        let active = self.begin(addr, len, targets)?;
        for cpu in 0..cpu_count {
            if !targets.contains(cpu) {
                continue;
            }
            let apic_id = topology.cpu(cpu).map(|cpu| cpu.apic_id).ok_or(ShootdownError::InvalidTarget)?;
            ipi.send_fixed_ipi(apic_id, TLB_SHOOTDOWN_VECTOR)
                .map_err(|_| ShootdownError::IpiFailed)?;
        }
        active.wait(expired)
    }
}

impl Default for TlbShootdown {
    fn default() -> Self {
        Self::new()
    }
}

/// RAII participation in one active shootdown request.
pub struct ActiveShootdown<'a> {
    shootdown: &'a TlbShootdown,
    _active: SpinLockGuard<'a, ()>,
    generation: u64,
    targets: CpuSet,
}

impl ActiveShootdown<'_> {
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn targets(&self) -> CpuSet {
        self.targets
    }

    pub fn is_complete(&self) -> bool {
        let bits = self.targets.bits();
        for cpu in 0..MAX_CPUS {
            if bits & (1u64 << cpu) != 0
                && self.shootdown.acks[cpu].load(Ordering::Acquire) != self.generation
            {
                return false;
            }
        }
        true
    }

    pub fn wait(&self, mut expired: impl FnMut() -> bool) -> Result<(), ShootdownError> {
        loop {
            if self.is_complete() {
                return Ok(());
            }
            if expired() {
                return Err(ShootdownError::Timeout);
            }
            core::hint::spin_loop();
        }
    }
}

fn is_canonical(address: u64) -> bool {
    let upper = address >> 48;
    upper == 0 || upper == 0xFFFF
}

fn validate_range(addr: u64, len: u64) -> Result<(), ShootdownError> {
    if len == 0 {
        return Err(ShootdownError::InvalidRange);
    }
    let end = addr.checked_add(len).ok_or(ShootdownError::InvalidRange)?;
    if !is_canonical(addr) || !is_canonical(end - 1) {
        return Err(ShootdownError::InvalidRange);
    }
    Ok(())
}

/// Invalidate every 4-KiB page intersecting `[addr, addr + len)` on this CPU.
///
/// # Safety
/// Ring 0 x86-64; `invlpg` is privileged. On host builds this is a no-op so
/// protocol tests never execute privileged instructions.
pub unsafe fn flush_tlb_range(addr: u64, len: u64) {
    if len == 0 {
        return;
    }
    let start = addr & !0xFFF;
    let Some(raw_end) = addr.checked_add(len) else {
        return;
    };
    let end = match raw_end.checked_add(0xFFF) {
        Some(value) => value & !0xFFF,
        None => return,
    };
    let mut page = start;
    while page < end {
        #[cfg(all(target_arch = "x86_64", target_os = "uefi"))]
        {
            // SAFETY: ring-0 invalidation of one translated page.
            unsafe {
                core::arch::asm!("invlpg [{}]", in(reg) page, options(nostack, preserves_flags));
            }
        }
        #[cfg(not(all(target_arch = "x86_64", target_os = "uefi")))]
        {
            let _ = page;
        }
        let Some(next) = page.checked_add(0x1000) else {
            break;
        };
        page = next;
    }
}
