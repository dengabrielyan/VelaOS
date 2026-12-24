use std::string::String;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::vec::Vec;

use rustos_drivers::{
    AcpiHid, AcpiId, BindSummary, Bus, DRIVER_CONTRACT_VERSION, Driver, DriverDescriptor,
    DriverError, DriverKind, HardwareId, IrqTrigger, MatchRule, PciAddress, PciClass, PciId,
    PlatformId, Registry, Resource, ResourceSet, UsbId,
};

struct Recording {
    desc: DriverDescriptor,
    calls: [&'static AtomicUsize; 4], // probe, start, poll, stop
    trace: &'static Mutex<Vec<&'static str>>,
    probe_result: Result<(), DriverError>,
    start_result: Result<(), DriverError>,
    poll_result: Result<u32, DriverError>,
    stop_result: Result<(), DriverError>,
}

impl Recording {
    const fn new(
        desc: DriverDescriptor,
        calls: [&'static AtomicUsize; 4],
        trace: &'static Mutex<Vec<&'static str>>,
    ) -> Self {
        Self {
            desc,
            calls,
            trace,
            probe_result: Ok(()),
            start_result: Ok(()),
            poll_result: Ok(0),
            stop_result: Ok(()),
        }
    }

    const fn results(
        mut self,
        probe_result: Result<(), DriverError>,
        start_result: Result<(), DriverError>,
        poll_result: Result<u32, DriverError>,
        stop_result: Result<(), DriverError>,
    ) -> Self {
        self.probe_result = probe_result;
        self.start_result = start_result;
        self.poll_result = poll_result;
        self.stop_result = stop_result;
        self
    }
}

impl Driver for Recording {
    fn descriptor(&self) -> DriverDescriptor {
        self.desc
    }

    fn probe(&self, _id: &HardwareId, _resources: &ResourceSet) -> Result<(), DriverError> {
        self.calls[0].fetch_add(1, Ordering::SeqCst);
        self.trace.lock().unwrap().push("probe");
        self.probe_result
    }

    fn start(&self, _id: &HardwareId, _resources: &ResourceSet) -> Result<(), DriverError> {
        self.calls[1].fetch_add(1, Ordering::SeqCst);
        self.trace.lock().unwrap().push("start");
        self.start_result
    }

    fn poll(&self, _id: &HardwareId, _resources: &ResourceSet) -> Result<u32, DriverError> {
        self.calls[2].fetch_add(1, Ordering::SeqCst);
        self.trace.lock().unwrap().push("poll");
        self.poll_result
    }

    fn stop(&self, _id: &HardwareId, _resources: &ResourceSet) -> Result<(), DriverError> {
        self.calls[3].fetch_add(1, Ordering::SeqCst);
        self.trace.lock().unwrap().push("stop");
        self.stop_result
    }
}

fn pci_device(bus: u8, device: u8, function: u8, vendor: u16, product: u16, class: PciClass) -> HardwareId {
    HardwareId::Pci(PciId::new(
        PciAddress::new(bus, device, function),
        vendor,
        product,
        class,
        2,
        0,
    ))
}

#[test]
fn contract_version_and_descriptor_validation() {
    static CALLS: [AtomicUsize; 4] = [
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
    ];
    static TRACE: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    const MATCH: &[MatchRule] = &[MatchRule::pci_class(0x02)];
    static BAD_VERSION: Recording = Recording::new(
        DriverDescriptor {
            contract_version: DRIVER_CONTRACT_VERSION + 1,
            name: "future-driver",
            owner: "test",
            description: "future contract",
            kind: DriverKind::Native,
            matches: MATCH,
        },
        [&CALLS[0], &CALLS[1], &CALLS[2], &CALLS[3]],
        &TRACE,
    );
    static GOOD: Recording = Recording::new(
        DriverDescriptor {
            contract_version: DRIVER_CONTRACT_VERSION,
            name: "good-driver",
            owner: "test",
            description: "valid contract",
            kind: DriverKind::Native,
            matches: MATCH,
        },
        [&CALLS[0], &CALLS[1], &CALLS[2], &CALLS[3]],
        &TRACE,
    );
    static BAD_EMPTY: Recording = Recording::new(
        DriverDescriptor {
            contract_version: DRIVER_CONTRACT_VERSION,
            name: "",
            owner: "test",
            description: "empty name",
            kind: DriverKind::Native,
            matches: MATCH,
        },
        [&CALLS[0], &CALLS[1], &CALLS[2], &CALLS[3]],
        &TRACE,
    );
    let mut registry = Registry::new();
    assert_eq!(
        registry.register_driver(&BAD_VERSION),
        Err(DriverError::ContractMismatch {
            expected: DRIVER_CONTRACT_VERSION,
            found: DRIVER_CONTRACT_VERSION + 1
        })
    );
    assert_eq!(registry.register_driver(&BAD_EMPTY), Err(DriverError::InvalidDescriptor));
    assert_eq!(registry.register_driver(&GOOD), Ok(()));
    assert_eq!(registry.register_driver(&GOOD), Err(DriverError::DuplicateDriver));
    assert_eq!(registry.driver_count(), 1);
    assert_eq!(CALLS[0].load(Ordering::SeqCst), 0);
}

#[test]
fn matching_is_cpu_vendor_independent_and_class_or_id_based() {
    let intel = pci_device(0, 0x1f, 2, 0x8086, 0xa102, PciClass::AHCI);
    let amd = pci_device(0, 0x14, 0, 0x1022, 0x7901, PciClass::AHCI);
    let rule_class = MatchRule::pci_class_full(0x01, 0x06, 0x01);
    assert!(rule_class.matches(&intel));
    assert!(rule_class.matches(&amd));
    let rule_id = MatchRule::pci_id(0x8086, 0xa102);
    assert!(rule_id.matches(&intel));
    assert!(!rule_id.matches(&amd));
    assert!(rule_id.specificity() > rule_class.specificity());

    let acpi = HardwareId::Acpi(AcpiId::new(AcpiHid::PNP0303, 0));
    assert!(MatchRule::AcpiHid(AcpiHid::PNP0303).matches(&acpi));
    assert!(!MatchRule::AcpiHid(AcpiHid::PNP0F13).matches(&acpi));
    let usb = HardwareId::Usb(UsbId::new(1, 2, 0x046d, 0x0825, 0x0e, 0x01, 0x00));
    assert!(MatchRule::UsbClass {
        base: 0x0e,
        subclass: Some(0x01),
        protocol: None
    }
    .matches(&usb));
    assert!(MatchRule::UsbId {
        vendor: 0x046d,
        product: Some(0x0825)
    }
    .matches(&usb));
    assert!(MatchRule::Bus(Bus::Usb).matches(&usb));
    assert!(MatchRule::PlatformName("i8042").matches(&HardwareId::Platform(PlatformId::new("i8042"))));
}

#[test]
fn lifecycle_order_is_probe_start_poll_stop() {
    static CALLS: [AtomicUsize; 4] = [
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
    ];
    static TRACE: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    const MATCH: &[MatchRule] = &[MatchRule::pci_class(0x02)];
    static DRIVER: Recording = Recording::new(
        DriverDescriptor {
            contract_version: DRIVER_CONTRACT_VERSION,
            name: "order-driver",
            owner: "test",
            description: "records lifecycle order",
            kind: DriverKind::Native,
            matches: MATCH,
        },
        [&CALLS[0], &CALLS[1], &CALLS[2], &CALLS[3]],
        &TRACE,
    );
    let mut registry = Registry::new();
    registry.register_driver(&DRIVER).unwrap();
    let mut resources = ResourceSet::new();
    resources
        .push(Resource::mmio(0xfe00_0000, 0x1000))
        .unwrap();
    let index = registry
        .add_device(
            pci_device(0, 3, 0, 0x8086, 0x100e, PciClass::ETHERNET),
            resources,
            "test",
        )
        .unwrap();
    let bind = registry.bind_all();
    assert_eq!(bind.bound, 1);
    let record = registry.device(index).unwrap();
    assert_eq!(record.state.as_str(), "active");
    assert_eq!(record.poll_count, 0);
    let poll = registry.poll_all();
    assert_eq!(poll.polled, 1);
    assert_eq!(poll.failed, 0);
    assert_eq!(registry.device(index).unwrap().poll_count, 1);
    let stop = registry.stop_all();
    assert_eq!(stop.stopped, 1);
    assert_eq!(registry.device(index).unwrap().state.as_str(), "stopped");
    assert_eq!(*TRACE.lock().unwrap(), std::vec!["probe", "start", "poll", "stop"]);
    assert_eq!(CALLS[0].load(Ordering::SeqCst), 1);
    assert_eq!(CALLS[1].load(Ordering::SeqCst), 1);
    assert_eq!(CALLS[2].load(Ordering::SeqCst), 1);
    assert_eq!(CALLS[3].load(Ordering::SeqCst), 1);
}

#[test]
fn probe_failure_falls_back_and_start_failure_cleans_up() {
    static CALLS_A: [AtomicUsize; 4] = [
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
    ];
    static CALLS_B: [AtomicUsize; 4] = [
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
    ];
    static CALLS_C: [AtomicUsize; 4] = [
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
    ];
    static TRACE: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    const MATCH: &[MatchRule] = &[MatchRule::pci_class(0x02)];
    static EXACT: Recording = Recording::new(
        DriverDescriptor {
            contract_version: DRIVER_CONTRACT_VERSION,
            name: "exact-probe-fail",
            owner: "test",
            description: "exact match fails probe",
            kind: DriverKind::Native,
            matches: &[MatchRule::pci_id(0x8086, 0x100e)],
        },
        [&CALLS_A[0], &CALLS_A[1], &CALLS_A[2], &CALLS_A[3]],
        &TRACE,
    )
    .results(Err(DriverError::ProbeFailed), Ok(()), Ok(0), Ok(()));
    static START_FAIL: Recording = Recording::new(
        DriverDescriptor {
            contract_version: DRIVER_CONTRACT_VERSION,
            name: "class-start-fail",
            owner: "test",
            description: "class match fails start",
            kind: DriverKind::Native,
            matches: MATCH,
        },
        [&CALLS_B[0], &CALLS_B[1], &CALLS_B[2], &CALLS_B[3]],
        &TRACE,
    )
    .results(Ok(()), Err(DriverError::StartFailed), Ok(0), Ok(()));
    static FALLBACK: Recording = Recording::new(
        DriverDescriptor {
            contract_version: DRIVER_CONTRACT_VERSION,
            name: "generic-fallback",
            owner: "test",
            description: "generic fallback binds",
            kind: DriverKind::Native,
            matches: &[MatchRule::Bus(Bus::Pci)],
        },
        [&CALLS_C[0], &CALLS_C[1], &CALLS_C[2], &CALLS_C[3]],
        &TRACE,
    );
    let mut registry = Registry::new();
    // Register in an order different from specificity to prove scoring.
    registry.register_driver(&FALLBACK).unwrap();
    registry.register_driver(&START_FAIL).unwrap();
    registry.register_driver(&EXACT).unwrap();
    let index = registry
        .add_device(
            pci_device(0, 3, 0, 0x8086, 0x100e, PciClass::ETHERNET),
            ResourceSet::new(),
            "test",
        )
        .unwrap();
    assert_eq!(registry.bind_all().bound, 1);
    let record = registry.device(index).unwrap();
    assert_eq!(record.state.as_str(), "active");
    assert_eq!(
        registry.active_driver_descriptor(index).unwrap().name,
        "generic-fallback"
    );
    let trace = TRACE.lock().unwrap().clone();
    assert_eq!(
        trace,
        std::vec![
            "probe",
            "probe",
            "start",
            "stop",
            "probe",
            "start"
        ]
    );
    assert_eq!(CALLS_A[0].load(Ordering::SeqCst), 1);
    assert_eq!(CALLS_A[1].load(Ordering::SeqCst), 0);
    assert_eq!(CALLS_B[0].load(Ordering::SeqCst), 1);
    assert_eq!(CALLS_B[1].load(Ordering::SeqCst), 1);
    assert_eq!(CALLS_B[3].load(Ordering::SeqCst), 1);
    assert_eq!(CALLS_C[0].load(Ordering::SeqCst), 1);
    assert_eq!(CALLS_C[1].load(Ordering::SeqCst), 1);
}

#[test]
fn unsupported_decline_and_missing_devices_are_safe() {
    static CALLS: [AtomicUsize; 4] = [
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
    ];
    static TRACE: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    static EMPTY: Recording = Recording::new(
        DriverDescriptor {
            contract_version: DRIVER_CONTRACT_VERSION,
            name: "owner-not-attached",
            owner: "owner",
            description: "declines until owner ready",
            kind: DriverKind::Adapter,
            matches: &[MatchRule::pci_class(0x02)],
        },
        [&CALLS[0], &CALLS[1], &CALLS[2], &CALLS[3]],
        &TRACE,
    )
    .results(Err(DriverError::Unsupported), Ok(()), Ok(0), Ok(()));

    // Completely absent hardware: every action is a safe no-op.
    let mut empty_registry = Registry::new();
    assert_eq!(empty_registry.bind_all(), BindSummary::default());
    assert_eq!(empty_registry.poll_all().polled, 0);
    assert_eq!(empty_registry.stop_all().stopped, 0);
    let mut report = String::new();
    empty_registry.write_report(&mut report).unwrap();
    assert!(report.contains("devices=0"));
    assert!(report.contains("devices: none (registry idle, safe)"));

    let mut registry = Registry::new();
    registry.register_driver(&EMPTY).unwrap();
    let index = registry
        .add_device(
            pci_device(0, 4, 0, 0x1af4, 0x1000, PciClass::OTHER_NETWORK),
            ResourceSet::new(),
            "test",
        )
        .unwrap();
    let summary = registry.bind_all();
    assert_eq!(summary.unbound, 1);
    assert_eq!(summary.failed, 0);
    let record = registry.device(index).unwrap();
    assert_eq!(record.state.as_str(), "unbound");
    assert_eq!(record.declined_by, Some("owner-not-attached"));
    assert_eq!(record.failed_attempts, 0);
    assert_eq!(CALLS[0].load(Ordering::SeqCst), 1);
    assert_eq!(CALLS[1].load(Ordering::SeqCst), 0);
    let mut report = String::new();
    registry.write_report(&mut report).unwrap();
    assert!(report.contains("state=unbound"));
    assert!(report.contains("declined_by=owner-not-attached error=unsupported"));
    assert_eq!(registry.poll_all().polled, 0);
    assert_eq!(registry.stop_all().stopped, 0);
    assert_eq!(registry.device(index).unwrap().state.as_str(), "stopped");
}

#[test]
fn resource_conflicts_are_reported_and_shared_irq_is_allowed() {
    static CALLS_A: [AtomicUsize; 4] = [
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
    ];
    static CALLS_B: [AtomicUsize; 4] = [
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
    ];
    static TRACE: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    const MATCH: &[MatchRule] = &[MatchRule::Bus(Bus::Pci)];
    static DRIVER_A: Recording = Recording::new(
        DriverDescriptor {
            contract_version: DRIVER_CONTRACT_VERSION,
            name: "resource-a",
            owner: "test",
            description: "first",
            kind: DriverKind::Native,
            matches: MATCH,
        },
        [&CALLS_A[0], &CALLS_A[1], &CALLS_A[2], &CALLS_A[3]],
        &TRACE,
    );
    static DRIVER_B: Recording = Recording::new(
        DriverDescriptor {
            contract_version: DRIVER_CONTRACT_VERSION,
            name: "resource-b",
            owner: "test",
            description: "second",
            kind: DriverKind::Native,
            matches: MATCH,
        },
        [&CALLS_B[0], &CALLS_B[1], &CALLS_B[2], &CALLS_B[3]],
        &TRACE,
    );
    let mut registry = Registry::new();
    registry.register_driver(&DRIVER_A).unwrap();
    let mut first = ResourceSet::new();
    first.push(Resource::mmio(0xfe00_0000, 0x1000)).unwrap();
    first
        .push(Resource::irq(11, IrqTrigger::LevelHigh, true))
        .unwrap();
    first.push(Resource::dma_constraint(0xffff_ffff, true)).unwrap();
    registry
        .add_device(
            pci_device(0, 1, 0, 0x8086, 0x100e, PciClass::ETHERNET),
            first,
            "test",
        )
        .unwrap();
    assert_eq!(registry.bind_all().bound, 1);

    // Another driver on overlapping MMIO conflicts.
    registry.register_driver(&DRIVER_B).unwrap();
    let mut second = ResourceSet::new();
    second.push(Resource::mmio(0xfe00_0800, 0x1000)).unwrap();
    let conflict_index = registry
        .add_device(
            pci_device(0, 2, 0, 0x1af4, 0x1000, PciClass::OTHER_NETWORK),
            second,
            "test",
        )
        .unwrap();
    let bind = registry.bind_all();
    assert_eq!(bind.failed, 1);
    let conflict = registry.device(conflict_index).unwrap();
    assert_eq!(conflict.state.as_str(), "failed");
    assert_eq!(
        conflict.last_failure.unwrap().error,
        DriverError::ResourceConflict
    );
    assert_eq!(CALLS_B[0].load(Ordering::SeqCst), 1); // probed
    assert_eq!(CALLS_B[1].load(Ordering::SeqCst), 0); // start not called

    // Shared PCI IRQ + different MMIO is fine.
    let mut shared = ResourceSet::new();
    shared.push(Resource::mmio(0xfe01_0000, 0x1000)).unwrap();
    shared
        .push(Resource::irq(11, IrqTrigger::LevelHigh, true))
        .unwrap();
    let shared_index = registry
        .add_device(
            pci_device(0, 5, 0, 0x1af4, 0x1042, PciClass::OTHER_NETWORK),
            shared,
            "test",
        )
        .unwrap();
    assert_eq!(registry.bind_device(shared_index), Ok(()));

    // Exclusive IRQ on the same line conflicts.
    let mut exclusive = ResourceSet::new();
    exclusive.push(Resource::mmio(0xfe02_0000, 0x1000)).unwrap();
    exclusive
        .push(Resource::irq(11, IrqTrigger::EdgeRising, false))
        .unwrap();
    let exclusive_index = registry
        .add_device(
            pci_device(0, 6, 0, 0x10ec, 0x8139, PciClass::ETHERNET),
            exclusive,
            "test",
        )
        .unwrap();
    assert_eq!(
        registry.bind_device(exclusive_index),
        Err(DriverError::ResourceConflict)
    );
    assert_eq!(
        registry.device(exclusive_index).unwrap().last_failure.unwrap().error,
        DriverError::ResourceConflict
    );
}

#[test]
fn poll_failure_is_isolated_and_stop_runs_for_active_devices() {
    static CALLS_A: [AtomicUsize; 4] = [
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
    ];
    static CALLS_B: [AtomicUsize; 4] = [
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
    ];
    static TRACE: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    static FAILING: Recording = Recording::new(
        DriverDescriptor {
            contract_version: DRIVER_CONTRACT_VERSION,
            name: "poll-failing",
            owner: "test",
            description: "poll fails",
            kind: DriverKind::Native,
            matches: &[MatchRule::pci_id(0x8086, 0x100e)],
        },
        [&CALLS_A[0], &CALLS_A[1], &CALLS_A[2], &CALLS_A[3]],
        &TRACE,
    )
    .results(Ok(()), Ok(()), Err(DriverError::PollFailed), Ok(()));
    static HEALTHY: Recording = Recording::new(
        DriverDescriptor {
            contract_version: DRIVER_CONTRACT_VERSION,
            name: "poll-healthy",
            owner: "test",
            description: "poll returns work",
            kind: DriverKind::Native,
            matches: &[MatchRule::pci_id(0x1af4, 0x1000)],
        },
        [&CALLS_B[0], &CALLS_B[1], &CALLS_B[2], &CALLS_B[3]],
        &TRACE,
    )
    .results(Ok(()), Ok(()), Ok(7), Ok(()));
    let mut registry = Registry::new();
    registry.register_driver(&FAILING).unwrap();
    registry.register_driver(&HEALTHY).unwrap();
    let failing_index = registry
        .add_device(
            pci_device(0, 1, 0, 0x8086, 0x100e, PciClass::ETHERNET),
            ResourceSet::new(),
            "test",
        )
        .unwrap();
    let healthy_index = registry
        .add_device(
            pci_device(0, 2, 0, 0x1af4, 0x1000, PciClass::OTHER_NETWORK),
            ResourceSet::new(),
            "test",
        )
        .unwrap();
    assert_eq!(registry.bind_all().bound, 2);
    let summary = registry.poll_all();
    assert_eq!(summary.polled, 2);
    assert_eq!(summary.failed, 1);
    assert_eq!(summary.work, 7);
    assert_eq!(registry.device(failing_index).unwrap().state.as_str(), "failed");
    assert_eq!(
        registry.device(failing_index).unwrap().last_failure.unwrap().error,
        DriverError::PollFailed
    );
    let healthy = registry.device(healthy_index).unwrap();
    assert_eq!(healthy.state.as_str(), "active");
    assert_eq!(healthy.poll_count, 1);
    assert_eq!(healthy.last_poll_work, 7);
    let stop = registry.stop_all();
    assert_eq!(stop.stopped, 2);
    assert_eq!(registry.device(failing_index).unwrap().state.as_str(), "stopped");
    assert_eq!(registry.device(healthy_index).unwrap().state.as_str(), "stopped");
    assert_eq!(CALLS_A[3].load(Ordering::SeqCst), 1);
    assert_eq!(CALLS_B[3].load(Ordering::SeqCst), 1);
}

#[test]
fn restart_remove_and_duplicates() {
    static CALLS: [AtomicUsize; 4] = [
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
    ];
    static TRACE: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    static DRIVER: Recording = Recording::new(
        DriverDescriptor {
            contract_version: DRIVER_CONTRACT_VERSION,
            name: "restartable",
            owner: "test",
            description: "supports restart",
            kind: DriverKind::Native,
            matches: &[MatchRule::Bus(Bus::Pci)],
        },
        [&CALLS[0], &CALLS[1], &CALLS[2], &CALLS[3]],
        &TRACE,
    );
    let mut registry = Registry::new();
    registry.register_driver(&DRIVER).unwrap();
    let id = pci_device(0, 7, 0, 0x8086, 0x100e, PciClass::ETHERNET);
    let index = registry.add_device(id, ResourceSet::new(), "test").unwrap();
    assert_eq!(
        registry.add_device(id, ResourceSet::new(), "test"),
        Err(DriverError::DuplicateDevice)
    );
    assert_eq!(registry.bind_device(index), Ok(()));
    assert_eq!(registry.bind_device(index), Err(DriverError::InvalidState));
    assert_eq!(registry.restart_device(index), Ok(()));
    assert_eq!(CALLS[0].load(Ordering::SeqCst), 2);
    assert_eq!(CALLS[1].load(Ordering::SeqCst), 2);
    assert_eq!(CALLS[3].load(Ordering::SeqCst), 1);
    assert_eq!(registry.remove_device(index), Ok(()));
    assert_eq!(registry.device(index).unwrap().state.as_str(), "removed");
    assert_eq!(registry.remove_device(index), Ok(()));
    assert_eq!(registry.restart_device(index), Err(DriverError::InvalidState));
    assert_eq!(CALLS[3].load(Ordering::SeqCst), 2);
    assert_eq!(registry.live_device_count(), 0);
}

#[test]
fn registry_capacity_and_diagnostic_report() {
    static CALLS: [AtomicUsize; 4] = [
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
    ];
    static TRACE: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    static ADAPTER: Recording = Recording::new(
        DriverDescriptor {
            contract_version: DRIVER_CONTRACT_VERSION,
            name: "class-adapter",
            owner: "subsystem",
            description: "facade over owner path",
            kind: DriverKind::Adapter,
            matches: &[MatchRule::pci_class(0x01)],
        },
        [&CALLS[0], &CALLS[1], &CALLS[2], &CALLS[3]],
        &TRACE,
    );
    let mut registry = Registry::new();
    registry.register_driver(&ADAPTER).unwrap();
    let mut resources = ResourceSet::new();
    resources.push(Resource::mmio(0xfe00_0000, 0x2000)).unwrap();
    resources
        .push(Resource::irq(10, IrqTrigger::LevelHigh, true))
        .unwrap();
    resources.push(Resource::dma_constraint(0, true)).unwrap();
    let index = registry
        .add_device(
            pci_device(0, 0x1f, 2, 0x8086, 0xa102, PciClass::AHCI),
            resources,
            "pci-cfg1",
        )
        .unwrap();
    registry.bind_all();
    let mut report = String::new();
    registry.write_report(&mut report).unwrap();
    assert!(report.contains("rustos-driver-contract v1:"));
    assert!(report.contains("devices=1 active=1 (adapters=1)"));
    assert!(report.contains("[00] pci 0000:00:1f.2 ven=8086 dev=a102"));
    assert!(report.contains("source=pci-cfg1 state=active"));
    assert!(report.contains("driver=class-adapter owner=subsystem kind=adapter"));
    assert!(report.contains("resources=mmio:0xfe000000:0x2000,irq:10:level-high,shared,dma-request(max=unspecified,coherent=true)"));
    assert_eq!(registry.counts().adapters_active, 1);
    assert_eq!(registry.counts().active, 1);
    let _ = index;
}

#[test]
fn resource_validation_and_overlap() {
    let mut set = ResourceSet::new();
    assert_eq!(set.push(Resource::mmio(0, 0x1000)), Err(DriverError::ResourceInvalid));
    assert_eq!(set.push(Resource::mmio(0x1000, 0)), Err(DriverError::ResourceInvalid));
    assert_eq!(
        set.push(Resource::mmio(u64::MAX - 4, 0x100)),
        Err(DriverError::ResourceInvalid)
    );
    assert_eq!(
        set.push(Resource::io_port(0xfff0, 0x20)),
        Err(DriverError::ResourceInvalid)
    );
    assert_eq!(
        set.push(Resource::dma_region(0, 0x1000, 0xffff_ffff, true)),
        Err(DriverError::ResourceInvalid)
    );
    set.push(Resource::mmio(0x1000, 0x1000)).unwrap();
    set.push(Resource::io_port(0x60, 4)).unwrap();
    set.push(Resource::irq(12, IrqTrigger::EdgeRising, false)).unwrap();
    let mut other = ResourceSet::new();
    other.push(Resource::mmio(0x1800, 0x100)).unwrap();
    assert!(set.conflicts_with(&other));
    let mut disjoint = ResourceSet::new();
    disjoint.push(Resource::mmio(0x3000, 0x100)).unwrap();
    disjoint.push(Resource::io_port(0x64, 1)).unwrap();
    assert!(!set.conflicts_with(&disjoint));
    let mut port_overlap = ResourceSet::new();
    port_overlap.push(Resource::io_port(0x63, 2)).unwrap();
    assert!(set.conflicts_with(&port_overlap));
}

struct ReadinessDriver {
    ready: &'static std::sync::atomic::AtomicBool,
}

const READINESS_MATCHES: &[MatchRule] = &[MatchRule::pci_id(0x8086, 0x100e)];

impl Driver for ReadinessDriver {
    fn descriptor(&self) -> DriverDescriptor {
        DriverDescriptor {
            contract_version: DRIVER_CONTRACT_VERSION,
            name: "readiness-facade",
            owner: "owner",
            description: "declines until the owner reports readiness",
            kind: DriverKind::Adapter,
            matches: READINESS_MATCHES,
        }
    }

    fn probe(&self, _id: &HardwareId, _resources: &ResourceSet) -> Result<(), DriverError> {
        if self.ready.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err(DriverError::Unsupported)
        }
    }

    fn start(&self, _id: &HardwareId, _resources: &ResourceSet) -> Result<(), DriverError> {
        Ok(())
    }
}

#[test]
fn unsupported_decline_is_retried_when_owner_becomes_ready() {
    static READY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    static DRIVER: ReadinessDriver = ReadinessDriver { ready: &READY };
    let mut registry = Registry::new();
    registry.register_driver(&DRIVER).unwrap();
    let index = registry
        .add_device(
            pci_device(0, 2, 0, 0x8086, 0x100e, PciClass::ETHERNET),
            ResourceSet::new(),
            "test",
        )
        .unwrap();
    let first = registry.bind_all();
    assert_eq!(first.unbound, 1);
    assert_eq!(registry.device(index).unwrap().state, rustos_drivers::DeviceState::Unbound);

    // Owner readiness changes later (for example net_device::init completes
    // after drivers::init). The clean decline must be retried.
    READY.store(true, Ordering::SeqCst);
    let second = registry.bind_all();
    assert_eq!(second.bound, 1);
    assert_eq!(registry.device(index).unwrap().state, rustos_drivers::DeviceState::Active);
    assert_eq!(registry.device(index).unwrap().declined_by, None);
    assert_eq!(
        registry.active_driver_descriptor(index).unwrap().name,
        "readiness-facade"
    );
}

#[test]
fn unbind_aliases_stop_and_restart_a_device() {
    static CALLS: [AtomicUsize; 4] = [
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
    ];
    static TRACE: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    const MATCH: &[MatchRule] = &[MatchRule::UsbId {
        vendor: 0x1af4,
        product: Some(0x1000),
    }];
    static DRIVER: Recording = Recording::new(
        DriverDescriptor {
            contract_version: DRIVER_CONTRACT_VERSION,
            name: "unbindable",
            owner: "test",
            description: "supports explicit unbind",
            kind: DriverKind::Native,
            matches: MATCH,
        },
        [&CALLS[0], &CALLS[1], &CALLS[2], &CALLS[3]],
        &TRACE,
    );
    let mut registry = Registry::new();
    registry.register_driver(&DRIVER).unwrap();
    let index = registry
        .add_device(
            HardwareId::Usb(UsbId::new(1, 2, 0x1af4, 0x1000, 0x02, 0x00, 0x00)),
            ResourceSet::new(),
            "test",
        )
        .unwrap();
    assert_eq!(registry.bind_all().bound, 1);
    assert_eq!(registry.unbind_device(index), Ok(()));
    assert_eq!(registry.device(index).unwrap().state.as_str(), "stopped");
    assert_eq!(registry.unbind_device(index), Ok(()));
    assert_eq!(registry.device(index).unwrap().state.as_str(), "stopped");
    assert_eq!(registry.restart_device(index), Ok(()));
    assert_eq!(registry.device(index).unwrap().state.as_str(), "active");
    let stop = registry.unbind_all();
    assert_eq!(stop.stopped, 1);
    assert_eq!(registry.device(index).unwrap().state.as_str(), "stopped");
    assert_eq!(CALLS[1].load(Ordering::SeqCst), 2);
    assert_eq!(CALLS[3].load(Ordering::SeqCst), 2);
}
