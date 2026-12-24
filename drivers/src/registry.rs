use core::fmt;

use crate::driver::{DRIVER_CONTRACT_VERSION, Driver, DriverKind};
use crate::error::{DriverError, ErrorStage, Failure};
use crate::ids::HardwareId;
use crate::matching::best_match_score;
use crate::resource::ResourceSet;

pub const MAX_DEVICES: usize = 64;
pub const MAX_DRIVERS: usize = 24;

/// Observable device state. `Matched`/`Probed` are transient callback phases
/// recorded in diagnostics through failures; after a bind call a record is
/// `Active`, `Unbound` or `Failed`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceState {
    Discovered,
    Unbound,
    Active,
    Stopped,
    Failed,
    Removed,
}

impl DeviceState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Discovered => "discovered",
            Self::Unbound => "unbound",
            Self::Active => "active",
            Self::Stopped => "stopped",
            Self::Failed => "failed",
            Self::Removed => "removed",
        }
    }
}

impl fmt::Display for DeviceState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One discovered device and its registry diagnostics.
#[derive(Clone, Copy)]
pub struct DeviceRecord {
    pub id: HardwareId,
    pub resources: ResourceSet,
    /// Discovery source, for example `"pci-cfg1"`, `"acpi-dsdt"` or `"adapter"`.
    pub source: &'static str,
    pub state: DeviceState,
    driver_index: Option<u8>,
    /// Bitmask of drivers already tried for this device (indexed registration
    /// order).
    attempted: u32,
    pub failed_attempts: u8,
    pub last_failure: Option<Failure>,
    pub declined_by: Option<&'static str>,
    pub poll_count: u32,
    pub last_poll_work: u32,
}

impl DeviceRecord {
    const fn new(id: HardwareId, resources: ResourceSet, source: &'static str) -> Self {
        Self {
            id,
            resources,
            source,
            state: DeviceState::Discovered,
            driver_index: None,
            attempted: 0,
            failed_attempts: 0,
            last_failure: None,
            declined_by: None,
            poll_count: 0,
            last_poll_work: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BindSummary {
    pub bound: usize,
    pub active_existing: usize,
    pub unbound: usize,
    pub failed: usize,
    pub stopped: usize,
    pub removed: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PollSummary {
    pub polled: usize,
    pub failed: usize,
    pub work: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StopSummary {
    pub stopped: usize,
    pub failed: usize,
    pub already_inactive: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeviceCounts {
    pub total: usize,
    pub discovered: usize,
    pub active: usize,
    pub failed: usize,
    pub unbound: usize,
    pub stopped: usize,
    pub removed: usize,
    pub adapters_active: usize,
}

/// Bounded driver/device registry.
///
/// The registry owns all bookkeeping and policy; drivers own hardware state.
/// Matching is deterministic: highest match specificity wins, ties are broken
/// by registration order. A failing probe/start is non-fatal and the registry
/// tries the next compatible driver.
pub struct Registry {
    devices: [Option<DeviceRecord>; MAX_DEVICES],
    drivers: [Option<&'static dyn Driver>; MAX_DRIVERS],
    driver_count: usize,
    device_count: usize,
}

impl Registry {
    pub const fn new() -> Self {
        Self {
            devices: [None; MAX_DEVICES],
            drivers: [None; MAX_DRIVERS],
            driver_count: 0,
            device_count: 0,
        }
    }

    pub fn driver_count(&self) -> usize {
        self.driver_count
    }

    pub fn device_count(&self) -> usize {
        self.device_count
    }

    pub fn register_driver(&mut self, driver: &'static dyn Driver) -> Result<(), DriverError> {
        let descriptor = driver.descriptor();
        if descriptor.contract_version != DRIVER_CONTRACT_VERSION {
            return Err(DriverError::ContractMismatch {
                expected: DRIVER_CONTRACT_VERSION,
                found: descriptor.contract_version,
            });
        }
        if descriptor.name.is_empty()
            || descriptor.owner.is_empty()
            || descriptor.description.is_empty()
            || descriptor.matches.is_empty()
        {
            return Err(DriverError::InvalidDescriptor);
        }
        for existing in self.drivers[..self.driver_count].iter().flatten() {
            if existing.descriptor().name == descriptor.name {
                return Err(DriverError::DuplicateDriver);
            }
        }
        if self.driver_count >= MAX_DRIVERS {
            return Err(DriverError::RegistryFull { max: MAX_DRIVERS });
        }
        self.drivers[self.driver_count] = Some(driver);
        self.driver_count += 1;
        Ok(())
    }

    pub fn add_device(
        &mut self,
        id: HardwareId,
        resources: ResourceSet,
        source: &'static str,
    ) -> Result<usize, DriverError> {
        if source.is_empty() {
            return Err(DriverError::InvalidArgument);
        }
        if self
            .devices()
            .any(|record| record.id == id && record.state != DeviceState::Removed)
        {
            return Err(DriverError::DuplicateDevice);
        }
        if self.device_count >= MAX_DEVICES {
            return Err(DriverError::RegistryFull { max: MAX_DEVICES });
        }
        let index = self.device_count;
        self.devices[index] = Some(DeviceRecord::new(id, resources, source));
        self.device_count += 1;
        Ok(index)
    }

    pub fn device(&self, index: usize) -> Option<&DeviceRecord> {
        if index < self.device_count {
            self.devices[index].as_ref()
        } else {
            None
        }
    }

    pub fn devices(&self) -> impl Iterator<Item = &DeviceRecord> {
        self.devices[..self.device_count]
            .iter()
            .filter_map(|slot| slot.as_ref())
    }

    pub fn live_device_count(&self) -> usize {
        self.devices()
            .filter(|record| record.state != DeviceState::Removed)
            .count()
    }

    fn driver_at(&self, index: u8) -> Option<&'static dyn Driver> {
        self.drivers
            .get(index as usize)
            .and_then(|slot| *slot)
    }

    pub fn active_driver_descriptor(
        &self,
        index: usize,
    ) -> Option<crate::driver::DriverDescriptor> {
        let record = self.device(index)?;
        self.driver_at(record.driver_index?).map(|driver| driver.descriptor())
    }

    fn best_candidate(&self, id: &HardwareId, attempted: u32) -> Option<(u8, u16)> {
        let mut best: Option<(u8, u16)> = None;
        for index in 0..self.driver_count {
            if attempted & (1u32 << index) != 0 {
                continue;
            }
            let Some(driver) = self.drivers[index] else {
                continue;
            };
            let Some(score) = best_match_score(driver.descriptor().matches, id) else {
                continue;
            };
            match best {
                Some((_, best_score)) if score <= best_score => {}
                _ => best = Some((index as u8, score)),
            }
        }
        best
    }

    fn conflicts_with_active(&self, index: usize, resources: &ResourceSet) -> bool {
        for (other_index, slot) in self.devices[..self.device_count].iter().enumerate() {
            if other_index == index {
                continue;
            }
            let Some(other) = slot else {
                continue;
            };
            if other.state == DeviceState::Active && other.resources.conflicts_with(resources) {
                return true;
            }
        }
        false
    }

    /// Probe and start the best currently untried driver for one device.
    ///
    /// Usable for `Discovered`, `Unbound` and `Failed` records (for example
    /// after a new driver is registered). Active/stopped/removed records are
    /// rejected; use [`Registry::restart_device`] for an explicit restart.
    pub fn bind_device(&mut self, index: usize) -> Result<(), DriverError> {
        let Some(record) = self.device(index).copied() else {
            return Err(DriverError::NotFound);
        };
        match record.state {
            DeviceState::Discovered | DeviceState::Unbound | DeviceState::Failed => {}
            _ => return Err(DriverError::InvalidState),
        }

        let id = record.id;
        let resources = record.resources;
        // A clean `Unsupported` decline is not a permanent failure: readiness
        // of a facade or the availability of an owner path can change later.
        // Re-probe those candidates on every new bind pass. Real probe/start
        // failures stay latched until an explicit restart, while newly
        // registered drivers are still tried through their unattempted bit.
        let (mut attempted, mut failed_attempts, mut last_failure, mut declined_by) =
            if record.state == DeviceState::Unbound {
                (0, 0, None, None)
            } else {
                (
                    record.attempted,
                    record.failed_attempts,
                    record.last_failure,
                    record.declined_by,
                )
            };

        loop {
            let Some((candidate, _score)) = self.best_candidate(&id, attempted) else {
                let state = if failed_attempts > 0 {
                    DeviceState::Failed
                } else {
                    DeviceState::Unbound
                };
                if let Some(slot) = self.devices[index].as_mut() {
                    slot.state = state;
                    slot.driver_index = None;
                    slot.attempted = attempted;
                    slot.failed_attempts = failed_attempts;
                    slot.last_failure = last_failure;
                    slot.declined_by = declined_by;
                }
                return Err(if failed_attempts > 0 {
                    last_failure.map(|failure| failure.error).unwrap_or(DriverError::ProbeFailed)
                } else {
                    DriverError::NoMatchingDriver
                });
            };

            attempted |= 1u32 << candidate;
            let Some(driver) = self.drivers[candidate as usize] else {
                continue;
            };
            let descriptor = driver.descriptor();

            match driver.probe(&id, &resources) {
                Ok(()) => {}
                Err(DriverError::Unsupported) => {
                    declined_by = Some(descriptor.name);
                    continue;
                }
                Err(error) => {
                    failed_attempts = failed_attempts.saturating_add(1);
                    last_failure = Some(Failure::new(
                        ErrorStage::Probe,
                        error,
                        Some(descriptor.name),
                    ));
                    continue;
                }
            }

            if self.conflicts_with_active(index, &resources) {
                failed_attempts = failed_attempts.saturating_add(1);
                last_failure = Some(Failure::new(
                    ErrorStage::Start,
                    DriverError::ResourceConflict,
                    Some(descriptor.name),
                ));
                continue;
            }

            match driver.start(&id, &resources) {
                Ok(()) => {
                    if let Some(slot) = self.devices[index].as_mut() {
                        slot.state = DeviceState::Active;
                        slot.driver_index = Some(candidate);
                        slot.attempted = attempted;
                        slot.failed_attempts = failed_attempts;
                        slot.last_failure = None;
                        slot.declined_by = None;
                        slot.poll_count = 0;
                        slot.last_poll_work = 0;
                    }
                    return Ok(());
                }
                Err(error) => {
                    let _ = driver.stop(&id, &resources);
                    failed_attempts = failed_attempts.saturating_add(1);
                    last_failure = Some(Failure::new(
                        ErrorStage::Start,
                        error,
                        Some(descriptor.name),
                    ));
                }
            }
        }
    }

    /// Bind every device that is not active, stopped or removed. Existing
    /// active devices are left untouched. Never fails for absent devices.
    pub fn bind_all(&mut self) -> BindSummary {
        let mut summary = BindSummary::default();
        for index in 0..self.device_count {
            let state = match self.devices[index] {
                Some(record) => record.state,
                None => continue,
            };
            match state {
                DeviceState::Active => summary.active_existing += 1,
                DeviceState::Stopped => summary.stopped += 1,
                DeviceState::Removed => summary.removed += 1,
                DeviceState::Discovered | DeviceState::Unbound | DeviceState::Failed => {
                    match self.bind_device(index) {
                        Ok(()) => summary.bound += 1,
                        Err(_) => match self.device(index).map(|record| record.state) {
                            Some(DeviceState::Unbound) => summary.unbound += 1,
                            Some(DeviceState::Failed) => summary.failed += 1,
                            _ => {}
                        },
                    }
                }
            }
        }
        summary
    }

    /// Poll every active device once. Errors are confined to the failing
    /// device: it becomes `Failed` with stage `Poll`, other devices continue.
    pub fn poll_all(&mut self) -> PollSummary {
        let mut summary = PollSummary::default();
        for index in 0..self.device_count {
            let Some(record) = self.devices[index] else {
                continue;
            };
            if record.state != DeviceState::Active {
                continue;
            }
            let Some(driver) = record.driver_index.and_then(|di| self.driver_at(di)) else {
                continue;
            };
            let id = record.id;
            let resources = record.resources;
            let name = driver.descriptor().name;
            match driver.poll(&id, &resources) {
                Ok(work) => {
                    if let Some(slot) = self.devices[index].as_mut() {
                        slot.poll_count = slot.poll_count.saturating_add(1);
                        slot.last_poll_work = work;
                    }
                    summary.polled += 1;
                    summary.work = summary.work.saturating_add(work);
                }
                Err(error) => {
                    if let Some(slot) = self.devices[index].as_mut() {
                        slot.state = DeviceState::Failed;
                        slot.last_failure =
                            Some(Failure::new(ErrorStage::Poll, error, Some(name)));
                    }
                    summary.polled += 1;
                    summary.failed += 1;
                }
            }
        }
        summary
    }

    /// Stop one device. Calling this for an already inactive/unbound device is
    /// a safe state transition; an active or failed-with-driver device gets
    /// its driver's `stop` callback.
    pub fn stop_device(&mut self, index: usize) -> Result<(), DriverError> {
        let Some(record) = self.device(index).copied() else {
            return Err(DriverError::NotFound);
        };
        if record.state == DeviceState::Removed {
            return Err(DriverError::InvalidState);
        }
        if record.state == DeviceState::Stopped || record.state == DeviceState::Unbound {
            if let Some(slot) = self.devices[index].as_mut() {
                slot.state = DeviceState::Stopped;
                slot.last_failure = None;
            }
            return Ok(());
        }
        let driver = record.driver_index.and_then(|di| self.driver_at(di));
        if let Some(driver) = driver {
            let name = driver.descriptor().name;
            match driver.stop(&record.id, &record.resources) {
                Ok(()) => {
                    if let Some(slot) = self.devices[index].as_mut() {
                        slot.state = DeviceState::Stopped;
                        slot.last_failure = None;
                    }
                    Ok(())
                }
                Err(error) => {
                    if let Some(slot) = self.devices[index].as_mut() {
                        slot.state = DeviceState::Failed;
                        slot.last_failure =
                            Some(Failure::new(ErrorStage::Stop, error, Some(name)));
                    }
                    Err(error)
                }
            }
        } else {
            if let Some(slot) = self.devices[index].as_mut() {
                slot.state = DeviceState::Stopped;
                slot.last_failure = None;
            }
            Ok(())
        }
    }

    /// Stop all active or failed-bound devices. Unbound/never-started records
    /// simply become `Stopped`; failures are counted and do not abort the loop.
    pub fn stop_all(&mut self) -> StopSummary {
        let mut summary = StopSummary::default();
        for index in 0..self.device_count {
            let Some(record) = self.devices[index] else {
                continue;
            };
            match record.state {
                DeviceState::Active | DeviceState::Failed => {
                    if record.driver_index.is_some() {
                        match self.stop_device(index) {
                            Ok(()) => summary.stopped += 1,
                            Err(_) => summary.failed += 1,
                        }
                    } else if record.state == DeviceState::Failed {
                        if let Some(slot) = self.devices[index].as_mut() {
                            slot.state = DeviceState::Stopped;
                            slot.last_failure = None;
                        }
                        summary.stopped += 1;
                    } else {
                        summary.already_inactive += 1;
                    }
                }
                DeviceState::Discovered | DeviceState::Unbound | DeviceState::Stopped => {
                    if record.state != DeviceState::Stopped {
                        if let Some(slot) = self.devices[index].as_mut() {
                            slot.state = DeviceState::Stopped;
                            slot.last_failure = None;
                        }
                    }
                    summary.already_inactive += 1;
                }
                DeviceState::Removed => {}
            }
        }
        summary
    }

    /// Remove a device after stopping it when necessary. The slot remains as
    /// `Removed` for stable indices and diagnostic history.
    pub fn remove_device(&mut self, index: usize) -> Result<(), DriverError> {
        let Some(record) = self.device(index).copied() else {
            return Err(DriverError::NotFound);
        };
        if record.state == DeviceState::Removed {
            return Ok(());
        }
        if record.state == DeviceState::Active || record.driver_index.is_some() {
            self.stop_device(index)?;
        }
        if let Some(slot) = self.devices[index].as_mut() {
            slot.state = DeviceState::Removed;
            slot.driver_index = None;
        }
        Ok(())
    }

    /// Explicit unbind alias for [`Registry::stop_device`].
    ///
    /// `stop` is the lifecycle callback; `unbind_device` makes the
    /// registry-level action clear for hotplug/owner-withdraw paths.
    pub fn unbind_device(&mut self, index: usize) -> Result<(), DriverError> {
        self.stop_device(index)
    }

    /// Explicit unbind alias for [`Registry::stop_all`].
    pub fn unbind_all(&mut self) -> StopSummary {
        self.stop_all()
    }

    /// Reset one non-removed device and run the full bind lifecycle again.
    pub fn restart_device(&mut self, index: usize) -> Result<(), DriverError> {
        let Some(record) = self.device(index).copied() else {
            return Err(DriverError::NotFound);
        };
        if record.state == DeviceState::Removed {
            return Err(DriverError::InvalidState);
        }
        if record.state == DeviceState::Active || record.driver_index.is_some() {
            self.stop_device(index)?;
        }
        if let Some(slot) = self.devices[index].as_mut() {
            slot.state = DeviceState::Discovered;
            slot.driver_index = None;
            slot.attempted = 0;
            slot.failed_attempts = 0;
            slot.last_failure = None;
            slot.declined_by = None;
            slot.poll_count = 0;
            slot.last_poll_work = 0;
        }
        self.bind_device(index)
    }

    pub fn counts(&self) -> DeviceCounts {
        let mut counts = DeviceCounts::default();
        for index in 0..self.device_count {
            let Some(record) = self.devices[index] else {
                continue;
            };
            counts.total += 1;
            match record.state {
                DeviceState::Discovered => counts.discovered += 1,
                DeviceState::Active => {
                    counts.active += 1;
                    if self
                        .active_driver_descriptor(index)
                        .is_some_and(|descriptor| descriptor.kind == DriverKind::Adapter)
                    {
                        counts.adapters_active += 1;
                    }
                }
                DeviceState::Failed => counts.failed += 1,
                DeviceState::Unbound => counts.unbound += 1,
                DeviceState::Stopped => counts.stopped += 1,
                DeviceState::Removed => counts.removed += 1,
            }
        }
        counts
    }

    /// Write the allocation-free diagnostic registry report.
    pub fn write_report(&self, out: &mut dyn fmt::Write) -> fmt::Result {
        let counts = self.counts();
        writeln!(
            out,
            "{} v{}: devices={} active={} (adapters={}) failed={} unbound={} stopped={} removed={} drivers={}",
            crate::DRIVER_CONTRACT_NAME,
            DRIVER_CONTRACT_VERSION,
            counts.total,
            counts.active,
            counts.adapters_active,
            counts.failed,
            counts.unbound,
            counts.stopped,
            counts.removed,
            self.driver_count
        )?;
        if counts.total == 0 {
            out.write_str("devices: none (registry idle, safe)\n")?;
            return Ok(());
        }
        for index in 0..self.device_count {
            let Some(record) = self.devices[index] else {
                continue;
            };
            write!(
                out,
                "[{:02}] {} source={} state={}",
                index, record.id, record.source, record.state
            )?;
            if let Some(descriptor) = self.active_driver_descriptor(index) {
                write!(
                    out,
                    " driver={} owner={} kind={}",
                    descriptor.name,
                    descriptor.owner,
                    descriptor.kind.as_str()
                )?;
                if record.state == DeviceState::Active {
                    write!(
                        out,
                        " polls={} work={}",
                        record.poll_count, record.last_poll_work
                    )?;
                }
            }
            out.write_str(" resources=")?;
            record.resources.write_to(out)?;
            out.write_str("\n")?;
            if record.failed_attempts > 0 {
                write!(out, "     failed_attempts={}", record.failed_attempts)?;
                if let Some(failure) = record.last_failure {
                    write!(out, " last_failure: {}\n", failure)?;
                } else {
                    out.write_str("\n")?;
                }
            } else if let Some(failure) = record.last_failure {
                write!(out, "     last_failure: {}\n", failure)?;
            }
            if let Some(declined) = record.declined_by {
                write!(out, "     declined_by={} error=unsupported\n", declined)?;
            }
        }
        Ok(())
    }
}

impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}
