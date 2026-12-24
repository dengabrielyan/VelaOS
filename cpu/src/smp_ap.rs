// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Application-Processor startup protocol (BSP side).
//!
//! The protocol is intentionally independent of MMIO and of the exact
//! trampoline bytes: the caller supplies an [`IpiSender`] (usually an APIC
//! wrapper plus a delay timer) and a trampoline page prepared below 1 MiB.
//! This lets the state machine, SIPI vector validation, duplicate-start
//! protection and timeout path be tested on the host without hardware.

use core::hint::spin_loop;
use core::sync::atomic::{AtomicU32, AtomicU8, Ordering};

use super::apic::{startup_vector, IpiMode, LocalApic};
use super::MAX_CPUS;

/// Delay between INIT and the first SIPI (Intel recommends >=10 ms).
pub const INIT_TO_SIPI_DELAY_US: u32 = 10_000;
/// Delay between the two SIPI messages (Intel recommends >=200 us).
pub const SIPI_RETRY_DELAY_US: u32 = 200;

/// Hardware operation used by the generic AP startup protocol.
pub trait IpiSender {
    fn send_init(&mut self, apic_id: u32) -> Result<(), ()>;
    fn send_startup(&mut self, apic_id: u32, vector: u8) -> Result<(), ()>;
    fn delay_us(&mut self, microseconds: u32);
}

/// Concrete [`IpiSender`] backed by a configured local APIC and a caller's
/// microsecond delay source (TSC/PIT).
///
/// For level-triggered INIT delivery the matching INIT-deassert is sent after
/// the INIT-to-SIPI delay (or before the first SIPI if the caller skipped that
/// delay) so the destination AP is not left with INIT asserted.
pub struct ApicIpiSender<F> {
    apic: LocalApic,
    delay: F,
    init_asserted: Option<u32>,
}

impl<F> ApicIpiSender<F> {
    pub fn new(apic: LocalApic, delay: F) -> Self {
        Self {
            apic,
            delay,
            init_asserted: None,
        }
    }

    fn send_deassert(&mut self) {
        if let Some(apic_id) = self.init_asserted.take() {
            let _ = self.apic.send_ipi(apic_id, IpiMode::InitDeassert, 0);
        }
    }
}

impl<F: FnMut(u32)> IpiSender for ApicIpiSender<F> {
    fn send_init(&mut self, apic_id: u32) -> Result<(), ()> {
        self.apic
            .send_ipi(apic_id, IpiMode::InitAssert, 0)
            .map_err(|_| ())?;
        self.init_asserted = Some(apic_id);
        Ok(())
    }

    fn send_startup(&mut self, apic_id: u32, vector: u8) -> Result<(), ()> {
        self.send_deassert();
        self.apic
            .send_ipi(apic_id, IpiMode::Startup, vector)
            .map_err(|_| ())
    }

    fn delay_us(&mut self, microseconds: u32) {
        (self.delay)(microseconds);
        if microseconds >= INIT_TO_SIPI_DELAY_US {
            self.send_deassert();
        }
    }
}

/// Parameters written into the AP trampoline page before INIT/SIPI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApBootParams {
    /// Logical CPU index (1..MAX_CPUS-1; index 0 is the BSP).
    pub cpu_index: usize,
    /// Destination local APIC id (8-bit xAPIC or 32-bit x2APIC).
    pub apic_id: u32,
    /// Physical page below 1 MiB holding the real-mode/long-mode trampoline.
    pub trampoline_page: u64,
    /// Top of the AP's private kernel stack (16-byte aligned).
    pub kernel_stack_top: u64,
    /// CR3 root the AP must load after entering long mode.
    pub paging_root: u64,
}

impl ApBootParams {
    /// Validate parameters and return the SIPI vector (`page >> 12`).
    pub fn validate(&self) -> Result<u8, ApBootError> {
        if self.cpu_index == 0 || self.cpu_index >= MAX_CPUS {
            return Err(ApBootError::InvalidParams("cpu index"));
        }
        // APIC id 0 is legal on some machines; the caller's BSP-id check in
        // `ApStartup::start` prevents targeting the bootstrap processor.
        if self.kernel_stack_top == 0 || self.kernel_stack_top % 16 != 0 {
            return Err(ApBootError::InvalidParams("kernel stack top"));
        }
        if self.paging_root == 0 || self.paging_root % 4096 != 0 {
            return Err(ApBootError::InvalidParams("paging root"));
        }
        startup_vector(self.trampoline_page).map_err(|_| ApBootError::InvalidParams("trampoline page"))
    }

    /// SIPI vector for this parameter set.
    pub fn sipi_vector(&self) -> Result<u8, ApBootError> {
        self.validate()
    }
}

/// Errors returned by the AP startup protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApBootError {
    InvalidParams(&'static str),
    AlreadyStarted,
    IpiFailed,
    ApFailed(u32),
    Timeout,
    BspTargeted,
}

/// Protocol stages of one AP. Values are stable for atomics/telemetry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ApBootStage {
    Offline = 0,
    InitSent = 1,
    SipiSent = 2,
    WaitingOnline = 3,
    Online = 4,
    Failed = 5,
}

impl ApBootStage {
    const fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::Offline,
            1 => Self::InitSent,
            2 => Self::SipiSent,
            3 => Self::WaitingOnline,
            4 => Self::Online,
            _ => Self::Failed,
        }
    }
}

/// Per-AP startup record shared between the BSP driver and the AP entry.
pub struct ApStartup {
    pub cpu_index: usize,
    pub apic_id: u32,
    pub bsp_apic_id: u32,
    stage: AtomicU8,
    error: AtomicU32,
}

impl ApStartup {
    pub const fn new(cpu_index: usize, apic_id: u32, bsp_apic_id: u32) -> Self {
        Self {
            cpu_index,
            apic_id,
            bsp_apic_id,
            stage: AtomicU8::new(ApBootStage::Offline as u8),
            error: AtomicU32::new(0),
        }
    }

    pub fn stage(&self) -> ApBootStage {
        ApBootStage::from_u8(self.stage.load(Ordering::Acquire))
    }

    pub fn error(&self) -> u32 {
        self.error.load(Ordering::Acquire)
    }

    pub fn is_online(&self) -> bool {
        self.stage() == ApBootStage::Online
    }

    /// Called by the AP entry once its page tables, GDT/TSS/IDT and stack
    /// are usable. Safe to call from the AP after it observes the trampoline
    /// parameters.
    pub fn mark_online(&self) {
        self.error.store(0, Ordering::Release);
        self.stage.store(ApBootStage::Online as u8, Ordering::Release);
    }

    /// Record an AP-side failure code (0 is success and is normalized to 1).
    pub fn fail(&self, code: u32) {
        self.error.store(if code == 0 { 1 } else { code }, Ordering::Release);
        self.stage.store(ApBootStage::Failed as u8, Ordering::Release);
    }

    /// Drive INIT -> first SIPI -> optional retry SIPI. Returns once the AP
    /// is online or the protocol has finished submitting SIPIs; the caller
    /// then polls [`Self::wait_online`] (or observes `mark_online` from the AP
    /// entry).
    pub fn start(
        &self,
        params: &ApBootParams,
        sender: &mut dyn IpiSender,
    ) -> Result<(), ApBootError> {
        if self.apic_id == self.bsp_apic_id || params.cpu_index == 0 {
            return Err(ApBootError::BspTargeted);
        }
        if params.cpu_index != self.cpu_index || params.apic_id != self.apic_id {
            return Err(ApBootError::InvalidParams("record mismatch"));
        }
        let vector = params.validate()?;
        if self
            .stage
            .compare_exchange(
                ApBootStage::Offline as u8,
                ApBootStage::InitSent as u8,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            return Err(ApBootError::AlreadyStarted);
        }
        if sender.send_init(self.apic_id).is_err() {
            self.fail(1);
            return Err(ApBootError::IpiFailed);
        }
        sender.delay_us(INIT_TO_SIPI_DELAY_US);
        match self.stage.compare_exchange(
            ApBootStage::InitSent as u8,
            ApBootStage::SipiSent as u8,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => {}
            Err(stage) if stage == ApBootStage::Online as u8 => return Ok(()),
            Err(stage) if stage == ApBootStage::Failed as u8 => {
                return Err(ApBootError::ApFailed(self.error()));
            }
            Err(_) => return Err(ApBootError::AlreadyStarted),
        }
        if sender.send_startup(self.apic_id, vector).is_err() {
            self.fail(2);
            return Err(ApBootError::IpiFailed);
        }
        sender.delay_us(SIPI_RETRY_DELAY_US);
        // Do not restart an AP that already reached our entry point (or
        // reported a failure) with the retry SIPI.
        match self.stage() {
            ApBootStage::Online => return Ok(()),
            ApBootStage::Failed => return Err(ApBootError::ApFailed(self.error())),
            _ => {}
        }
        if sender.send_startup(self.apic_id, vector).is_err() {
            match self.stage() {
                ApBootStage::Online => return Ok(()),
                ApBootStage::Failed => return Err(ApBootError::ApFailed(self.error())),
                _ => {}
            }
            self.fail(3);
            return Err(ApBootError::IpiFailed);
        }
        // The AP may already have called mark_online/fail from the first
        // SIPI; never overwrite Online/Failed with WaitingOnline.
        let _ = self.stage.compare_exchange(
            ApBootStage::SipiSent as u8,
            ApBootStage::WaitingOnline as u8,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        match self.stage() {
            ApBootStage::Online => Ok(()),
            ApBootStage::Failed => Err(ApBootError::ApFailed(self.error())),
            _ => Ok(()),
        }
    }

    /// Bounded wait for the AP to publish Online. `expired` is polled while
    /// the AP is not online; it is supplied by the caller (TSC/PIT/watchdog)
    /// so this module remains free of timer hardware dependencies.
    pub fn wait_online(&self, mut expired: impl FnMut() -> bool) -> Result<(), ApBootError> {
        loop {
            match self.stage() {
                ApBootStage::Online => return Ok(()),
                ApBootStage::Failed => return Err(ApBootError::ApFailed(self.error())),
                _ => {
                    if expired() {
                        self.fail(0xFFFF_FFFE);
                        return Err(ApBootError::Timeout);
                    }
                    spin_loop();
                }
            }
        }
    }

    /// Wait with an explicit iteration budget (useful for host tests and a
    /// conservative fallback before a timer is available).
    pub fn wait_online_bounded(&self, max_spins: u32) -> Result<(), ApBootError> {
        let mut spins = 0u32;
        self.wait_online(|| {
            if spins >= max_spins {
                true
            } else {
                spins += 1;
                false
            }
        })
    }
}
