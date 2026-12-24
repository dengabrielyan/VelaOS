//! Host tests for the `rustos_cpu::smp` foundation.
//!
//! Requires the owner of `cpu/src/lib.rs` to export `pub mod smp;` (see
//! `.wave-mvp/pe-memory/patches/smp-cpu-lib-export.patch`). No privileged
//! hardware instructions used by the APIC/GDT/trampoline loaders are executed
//! here; parsing, layouts, atomics, protocol transitions and stub encodings are
//! exercised on the host.

use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::Duration;

use rustos_cpu::smp::ap::{ApBootError, ApBootParams, ApBootStage, ApStartup, IpiSender};
use rustos_cpu::smp::apic::{
    encode_ioapic_redirection, encode_x2apic_icr, encode_xapic_icr_high,
    encode_xapic_icr_low, encode_lvt_timer, startup_vector, timer_divide_bits, IpiMode,
    ApicError, IoApic, LocalApic, TimerMode, X2Apic, XApic,
    IOAPIC_REDIR_ACTIVE_LOW, IOAPIC_REDIR_LEVEL, IOAPIC_REDIR_MASKED,
    XAPIC_ICR_ASSERT, XAPIC_ICR_DELIVERY_INIT, XAPIC_ICR_DELIVERY_STARTUP,
    XAPIC_ICR_LEVEL_TRIGGER,
};
use rustos_cpu::smp::percpu::{
    make_descriptor, CpuGdt, CpuLifecycle, CpuRole, CpuRuntimeInfo, CpuStack, PerCpu, PerCpuIdt,
    PerCpuTables, KERNEL_CODE, KERNEL_DATA, TSS_SELECTOR, USER_CODE, USER_DATA,
};
use rustos_cpu::smp::sched::{
    build_initial_stack, switch_context, SmpScheduler, TaskState, FRAME_BYTES, FXSAVE_BYTES,
    FXSAVE_OFFSET, GPR_SAVE_OFFSET, RETURN_ADDRESS_OFFSET,
};
use rustos_cpu::smp::sync::{IrqSpinLock, Once, SpinLock, WorkItem, WorkQueue};
use rustos_cpu::smp::tlb::{ShootdownError, TlbShootdown};
use rustos_cpu::smp::topology::{
    CpuSet, CpuTopology, Madt, MadtError, TopologyError, MADT_HEADER_LEN,
};
use rustos_cpu::smp::trampoline::{
    install_trampoline, signal_ap_failed, signal_ap_online, trampoline_code, ApBootBlock,
    BOOT_BLOCK_MAGIC, BOOT_BLOCK_OFFSET, GDT_OFFSET,
};
use rustos_cpu::smp::work::SmpCoordinator;

fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn local_apic(uid: u8, apic_id: u8, enabled: bool) -> Vec<u8> {
    let mut entry = vec![0u8; 8];
    entry[0] = 0;
    entry[1] = 8;
    entry[2] = uid;
    entry[3] = apic_id;
    put_u32(&mut entry, 4, u32::from(enabled));
    entry
}

fn x2apic(x2apic_id: u32, uid: u32, enabled: bool) -> Vec<u8> {
    let mut entry = vec![0u8; 16];
    entry[0] = 9;
    entry[1] = 16;
    // ACPI MADT type 9: reserved u16 @2, x2APIC id @4, flags @8, uid @12.
    put_u32(&mut entry, 4, x2apic_id);
    put_u32(&mut entry, 8, u32::from(enabled));
    put_u32(&mut entry, 12, uid);
    entry
}

fn ioapic_entry(id: u8, address: u32, gsi_base: u32) -> Vec<u8> {
    let mut entry = vec![0u8; 12];
    entry[0] = 1;
    entry[1] = 12;
    entry[2] = id;
    put_u32(&mut entry, 4, address);
    put_u32(&mut entry, 8, gsi_base);
    entry
}

fn iso(bus: u8, irq: u8, gsi: u32, flags: u16) -> Vec<u8> {
    let mut entry = vec![0u8; 10];
    entry[0] = 2;
    entry[1] = 10;
    entry[2] = bus;
    entry[3] = irq;
    put_u32(&mut entry, 4, gsi);
    put_u16(&mut entry, 8, flags);
    entry
}

fn lapic_nmi(uid: u8, flags: u16, lint: u8) -> Vec<u8> {
    let mut entry = vec![0u8; 6];
    entry[0] = 4;
    entry[1] = 6;
    entry[2] = uid;
    put_u16(&mut entry, 3, flags);
    entry[5] = lint;
    entry
}

fn lapic_override(address: u64) -> Vec<u8> {
    let mut entry = vec![0u8; 12];
    entry[0] = 5;
    entry[1] = 12;
    put_u64(&mut entry, 4, address);
    entry
}

fn make_madt(local_apic_address: u32, flags: u32, entries: &[Vec<u8>]) -> Vec<u8> {
    let length = MADT_HEADER_LEN + entries.iter().map(Vec::len).sum::<usize>();
    let mut table = vec![0u8; length];
    table[..4].copy_from_slice(b"APIC");
    put_u32(&mut table, 4, length as u32);
    table[8] = 3; // revision
    put_u32(&mut table, 36, local_apic_address);
    put_u32(&mut table, 40, flags);
    let mut offset = MADT_HEADER_LEN;
    for entry in entries {
        table[offset..offset + entry.len()].copy_from_slice(entry);
        offset += entry.len();
    }
    // Byte 9 is the ACPI checksum byte.
    let sum = table.iter().fold(0u8, |acc, byte| acc.wrapping_add(*byte));
    table[9] = 0u8.wrapping_sub(sum);
    table
}

fn basic_madt() -> Vec<u8> {
    make_madt(
        0xFEE0_0000,
        1,
        &[
            local_apic(0, 0, true),
            local_apic(1, 1, true),
            local_apic(2, 2, false),
            ioapic_entry(0, 0xFEC0_0000, 0),
            iso(0, 0, 2, 0x0005),
            lapic_nmi(0xFF, 0x0005, 1),
            lapic_override(0xFEE0_1000),
            x2apic(0x102, 7, true),
        ],
    )
}

#[test]
fn madt_parses_all_supported_entries_and_overrides() {
    let madt = Madt::parse_madt(&basic_madt()).unwrap();
    assert_eq!(madt.local_apic_address, 0xFEE0_1000);
    assert!(madt.is_pcat_compatible());
    assert_eq!(madt.local_apics().len(), 3);
    assert_eq!(madt.local_apics()[0].apic_id, 0);
    assert!(madt.local_apics()[0].enabled());
    assert!(!madt.local_apics()[2].enabled());
    assert_eq!(madt.x2apics().len(), 1);
    assert_eq!(madt.x2apics()[0].x2apic_id, 0x102);
    assert_eq!(madt.x2apics()[0].processor_uid, 7);
    assert!(madt.x2apics()[0].enabled());
    assert_eq!(madt.enabled_cpu_count(), 3);
    assert!(madt.contains_apic_id(1));
    assert!(madt.contains_apic_id(0x102));
    assert!(!madt.contains_apic_id(2)); // MADT entry exists but disabled

    assert_eq!(madt.ioapics().len(), 1);
    assert_eq!(madt.ioapics()[0].address, 0xFEC0_0000);
    assert_eq!(madt.ioapics()[0].gsi_base, 0);
    assert_eq!(madt.overrides().len(), 1);
    assert_eq!(madt.irq_to_gsi(0), 2);
    assert_eq!(madt.irq_to_gsi(5), 5);
    assert_eq!(madt.override_flags(0), Some(0x0005));
    assert_eq!(madt.override_flags(5), None);
    assert_eq!(madt.nmis().len(), 1);
    assert_eq!(madt.nmis()[0].lint, 1);
}

#[test]
fn madt_rejects_malformed_tables_and_bad_lengths() {
    let mut bytes = basic_madt();
    bytes[0] = b'X';
    assert_eq!(Madt::parse_madt(&bytes), Err(MadtError::BadSignature));

    let mut bytes = basic_madt();
    bytes[9] = bytes[9].wrapping_add(1);
    assert_eq!(Madt::parse_madt(&bytes), Err(MadtError::BadChecksum));

    let mut bytes = basic_madt();
    put_u32(&mut bytes, 4, 10);
    assert_eq!(Madt::parse_madt(&bytes), Err(MadtError::BadLength));

    let mut bytes = basic_madt();
    let extended = bytes.len() as u32 + 4;
    put_u32(&mut bytes, 4, extended);
    assert_eq!(Madt::parse_madt(&bytes), Err(MadtError::BadLength));

    let mut bytes = basic_madt();
    let last = bytes.len() - 1;
    bytes[last] = 0; // corrupt final entry length/contents
    let _ = Madt::parse_madt(&bytes); // must return a typed error, never panic

    let mut entry = vec![0u8; 8];
    entry[0] = 0;
    entry[1] = 0; // zero-length entry
    let bad = make_madt(0xFEE0_0000, 0, &[entry]);
    assert_eq!(Madt::parse_madt(&bad), Err(MadtError::MalformedEntry));

    // Header-only table (no entries) is valid and reports zero CPUs.
    let header_only = make_madt(0xFEE0_0000, 0, &[]);
    let madt = Madt::parse_madt(&header_only).unwrap();
    assert_eq!(madt.enabled_cpu_count(), 0);
    assert_eq!(CpuTopology::from_madt(&madt, 0).unwrap_err(), TopologyError::NoEnabledCpu);
}

#[test]
fn topology_pins_bsp_and_orders_aps_deterministically() {
    let bytes = make_madt(
        0xFEE0_0000,
        0,
        &[
            local_apic(10, 4, true),
            local_apic(11, 1, true),
            local_apic(12, 3, true),
            local_apic(13, 2, false),
            x2apic(0x102, 20, true),
        ],
    );
    let madt = Madt::parse_madt(&bytes).unwrap();
    let topology = CpuTopology::from_madt(&madt, 4).unwrap();
    assert_eq!(topology.cpu_count(), 4);
    assert_eq!(topology.ap_count(), 3);
    let bsp = topology.cpu(0).unwrap();
    assert!(bsp.is_bsp);
    assert_eq!(bsp.apic_id, 4);
    assert_eq!(topology.cpus().iter().map(|cpu| cpu.apic_id).collect::<Vec<_>>(), vec![4, 1, 3, 0x102]);
    for (index, cpu) in topology.aps().iter().enumerate() {
        assert_eq!(cpu.index, index + 1);
        assert!(!cpu.is_bsp);
    }
    assert!(topology.cpus()[3].x2apic);
    assert_eq!(topology.index_of_apic_id(0x102), Some(3));
    assert_eq!(topology.find_apic_id(3).unwrap().processor_uid, 12);

    assert_eq!(
        CpuTopology::from_madt(&madt, 9).unwrap_err(),
        TopologyError::BspNotFound
    );
    let duplicate = Madt::parse_madt(&make_madt(
        0xFEE0_0000,
        0,
        &[local_apic(0, 1, true), local_apic(1, 1, true)],
    ))
    .unwrap();
    assert_eq!(
        CpuTopology::from_madt(&duplicate, 1).unwrap_err(),
        TopologyError::DuplicateApicId(1)
    );
}

#[test]
fn cpu_set_handles_full_mask_and_wraparound() {
    let mut set = CpuSet::empty();
    assert!(set.is_empty());
    assert!(set.insert(0));
    assert!(!set.insert(0));
    assert!(set.insert(5));
    assert!(set.insert(63));
    assert_eq!(set.count(), 3);
    assert!(set.contains(5));
    assert!(!set.contains(64));
    assert_eq!(set.first(), Some(0));
    assert_eq!(set.next_after(0), Some(5));
    assert_eq!(set.next_after(5), Some(63));
    assert_eq!(set.next_after(63), Some(0));
    assert_eq!(set.next_after(usize::MAX), Some(0));
    assert!(set.remove(5));
    assert!(!set.remove(5));
    let union = set.union(CpuSet::all());
    assert_eq!(union.count(), 64);
    assert!(union.contains(63));
    assert_eq!(CpuSet::all().count(), 64);
}

#[test]
fn spinlock_once_and_workqueue_are_smp_safe() {
    static COUNTER: SpinLock<u64> = SpinLock::new(0);
    static ONCE: Once<u64> = Once::new();
    static INIT_CALLS: AtomicUsize = AtomicUsize::new(0);
    const WORKERS: usize = 8;
    const ITERATIONS: usize = 2_000;
    let barrier = Arc::new(Barrier::new(WORKERS));
    let mut handles = Vec::new();
    for _ in 0..WORKERS {
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            barrier.wait();
            for _ in 0..ITERATIONS {
                *COUNTER.lock() += 1;
            }
            let value = *ONCE.call_once(|| {
                INIT_CALLS.fetch_add(1, Ordering::SeqCst);
                42
            });
            assert_eq!(value, 42);
        }));
    }
    for handle in handles {
        handle.join().unwrap();
    }
    assert_eq!(*COUNTER.lock(), (WORKERS * ITERATIONS) as u64);
    assert_eq!(INIT_CALLS.load(Ordering::SeqCst), 1);
    assert!(ONCE.is_completed());
    assert_eq!(ONCE.get(), Some(&42));
    assert!(COUNTER.try_lock().is_some());

    fn noop(_: usize) {}
    let queue = WorkQueue::<4>::new();
    assert!(queue.is_empty());
    for index in 0..4 {
        queue.push(WorkItem::new(noop, index)).unwrap();
    }
    let rejected = queue.push(WorkItem::new(noop, 99)).unwrap_err();
    assert_eq!(rejected.arg, 99);
    for index in 0..4 {
        assert_eq!(queue.pop().unwrap().arg, index);
    }
    assert!(queue.pop().is_none());
    let zero = WorkQueue::<0>::new();
    assert!(zero.push(WorkItem::new(noop, 1)).is_err());
    assert!(zero.pop().is_none());
}

#[test]
fn per_cpu_slots_keep_values_isolated_and_drop_cleanly() {
    let slots: PerCpu<u32> = PerCpu::new();
    assert_eq!(slots.count(), 0);
    assert_eq!(slots.set(0, 10), Ok(()));
    assert_eq!(slots.set(1, 20), Ok(()));
    assert_eq!(slots.set(0, 99), Err(99));
    assert_eq!(slots.set(64, 7), Err(7));
    assert_eq!(slots.count(), 2);
    assert!(slots.is_installed(0));
    assert!(!slots.is_installed(2));
    assert_eq!(slots.with(1, |value| value.map(|v| *v)), Some(20));
    assert_eq!(slots.with(2, |value| value.is_some()), false);
    assert_eq!(slots.with(0, |value| { *value.unwrap() = 11; }), ());
    assert_eq!(slots.with(0, |value| value.map(|v| *v)), Some(11));
    assert_eq!(slots.replace(1, 21), Ok(Some(20)));
    assert_eq!(slots.remove(0), Some(11));
    assert_eq!(slots.remove(0), None);
    assert_eq!(slots.count(), 1);

    let info = CpuRuntimeInfo::new(3, 0x33, CpuRole::Application);
    assert_eq!(info.state(), CpuLifecycle::Offline);
    info.set_state(CpuLifecycle::Starting);
    assert_eq!(info.state(), CpuLifecycle::Starting);
    info.mark_started(1234);
    assert_eq!(info.state(), CpuLifecycle::Online);
    assert_eq!(info.started_ns.load(Ordering::Relaxed), 1234);
    info.record_work();
    info.record_work();
    assert_eq!(info.work_done.load(Ordering::Relaxed), 2);
}

#[test]
fn cpu_gdt_tss_and_idt_are_per_cpu_layouts() {
    let mut gdt = CpuGdt::new();
    gdt.prepare(0x9000, 0x8000);
    let entries = gdt.entries();
    assert_eq!(entries[1], make_descriptor(0, 0xF_FFFF, 0x9A, 0xA));
    assert_eq!(entries[2], make_descriptor(0, 0xF_FFFF, 0x92, 0xC));
    assert_eq!(entries[3], make_descriptor(0, 0xF_FFFF, 0xFA, 0xA));
    assert_eq!(entries[4], make_descriptor(0, 0xF_FFFF, 0xF2, 0xC));
    let tss_addr = gdt.tss_address();
    assert_eq!(entries[5] & 0xFFFF, 103);
    assert_eq!((entries[5] >> 40) as u8, 0x89);
    let reassembled = ((entries[5] >> 16) & 0xFFFF)
        | (((entries[5] >> 32) & 0xFF) << 16)
        | (((entries[5] >> 56) & 0xFF) << 24)
        | (entries[6] << 32);
    assert_eq!(reassembled, tss_addr);
    assert_eq!(gdt.rsp0(), 0x9000);
    assert_eq!(gdt.ist(0), 0x8000);
    assert_eq!(gdt.ist(1), 0);
    gdt.set_rsp0(0xA000);
    assert_eq!(gdt.rsp0(), 0xA000);
    assert_eq!(KERNEL_CODE, 0x08);
    assert_eq!(KERNEL_DATA, 0x10);
    assert_eq!(USER_CODE, 0x18);
    assert_eq!(USER_DATA, 0x20);
    assert_eq!(TSS_SELECTOR, 0x28);

    let idt = PerCpuIdt::new();
    assert_eq!(idt.bytes().len(), 4096);
    assert!(idt.bytes().iter().all(|byte| *byte == 0));
    let tables = PerCpuTables::new();
    assert_eq!(tables.idt.bytes().len(), 4096);
    assert_eq!(std::mem::size_of::<PerCpuTables>() >= 4096, true);
    let stack: CpuStack<4096> = CpuStack::new();
    assert_eq!(stack.len(), 4096);
    assert_eq!(stack.bottom() % 16, 0);
    assert_eq!(stack.top() % 16, 0);
    assert_eq!(stack.top(), stack.bottom() + 4096);
    // SAFETY: this test owns the stack exclusively.
    unsafe { assert_eq!(stack.bytes().len(), 4096); }
}

#[test]
fn apic_ipi_encoders_and_ioapic_redirection_are_exact() {
    assert_eq!(startup_vector(0x9000), Ok(0x9));
    assert_eq!(startup_vector(0xFF000), Ok(0xFF));
    assert!(startup_vector(0).is_err());
    assert!(startup_vector(0x9001).is_err());
    assert!(startup_vector(0x100000).is_err());

    assert_eq!(
        encode_xapic_icr_high(0x12),
        0x12 << 24
    );
    assert_eq!(
        encode_xapic_icr_low(0x12, IpiMode::InitAssert, 0),
        XAPIC_ICR_DELIVERY_INIT | XAPIC_ICR_ASSERT | XAPIC_ICR_LEVEL_TRIGGER
    );
    assert_eq!(
        encode_xapic_icr_low(0x12, IpiMode::InitDeassert, 0),
        XAPIC_ICR_DELIVERY_INIT | XAPIC_ICR_LEVEL_TRIGGER
    );
    assert_eq!(encode_xapic_icr_low(0x12, IpiMode::Startup, 0x90), XAPIC_ICR_DELIVERY_STARTUP | 0x90);
    assert_eq!(encode_xapic_icr_low(0x12, IpiMode::Fixed, 0x40), 0x40);
    assert_eq!(encode_xapic_icr_low(0x12, IpiMode::Nmi, 0x40), 0x400);
    assert_eq!(encode_x2apic_icr(0x1234_5678, IpiMode::Startup, 0x90), (0x1234_5678u64 << 32) | 0x690);

    assert_eq!(encode_ioapic_redirection(0x21, 0, false, false, false), 0x21);
    let full = encode_ioapic_redirection(0x21, 3, true, true, true);
    assert_eq!(full & 0xFF, 0x21);
    assert_ne!(full & IOAPIC_REDIR_ACTIVE_LOW, 0);
    assert_ne!(full & IOAPIC_REDIR_LEVEL, 0);
    assert_ne!(full & IOAPIC_REDIR_MASKED, 0);
    assert_eq!(full >> 56, 3);

    assert!(XApic::new(0).is_err());
    assert!(XApic::new(0xFEE0_0100).is_err());
    let lapic = XApic::new(0xFEE0_0000).unwrap();
    assert_eq!(lapic.base(), 0xFEE0_0000);
    assert!(IoApic::new(0).is_err());
    assert!(IoApic::new(0xFEC0_0000).is_ok());
    assert_eq!(std::mem::size_of::<X2Apic>(), 0); // zero-sized MSR handle
    // SAFETY: an invalid spurious vector is rejected before any hardware I/O.
    assert_eq!(unsafe { LocalApic::init_xapic(1) }.err(), Some(ApicError::InvalidVector));
}

#[derive(Debug, PartialEq, Eq)]
enum IpiEvent {
    Init(u32),
    Startup(u32, u8),
    Delay(u32),
}

struct MockIpi<'a> {
    events: Vec<IpiEvent>,
    startup: Option<&'a ApStartup>,
    online_on_startup: Option<usize>,
    startup_count: usize,
    fail_init: bool,
}

impl IpiSender for MockIpi<'_> {
    fn send_init(&mut self, apic_id: u32) -> Result<(), ()> {
        self.events.push(IpiEvent::Init(apic_id));
        if self.fail_init {
            Err(())
        } else {
            Ok(())
        }
    }

    fn send_startup(&mut self, apic_id: u32, vector: u8) -> Result<(), ()> {
        self.startup_count += 1;
        self.events.push(IpiEvent::Startup(apic_id, vector));
        if self.online_on_startup == Some(self.startup_count) {
            if let Some(startup) = self.startup {
                startup.mark_online();
            }
        }
        Ok(())
    }

    fn delay_us(&mut self, microseconds: u32) {
        self.events.push(IpiEvent::Delay(microseconds));
    }
}

fn ap_params() -> ApBootParams {
    ApBootParams {
        cpu_index: 1,
        apic_id: 0x12,
        trampoline_page: 0x9000,
        kernel_stack_top: 0x20_0000,
        paging_root: 0x30_0000,
    }
}

#[test]
fn ap_startup_protocol_sends_init_then_two_sipis_and_recovers_online() {
    let startup = ApStartup::new(1, 0x12, 0);
    let params = ap_params();
    assert_eq!(params.sipi_vector(), Ok(0x9));
    let mut sender = MockIpi {
        events: Vec::new(),
        startup: Some(&startup),
        online_on_startup: Some(2),
        startup_count: 0,
        fail_init: false,
    };
    assert_eq!(startup.start(&params, &mut sender), Ok(()));
    assert_eq!(
        sender.events,
        vec![
            IpiEvent::Init(0x12),
            IpiEvent::Delay(10_000),
            IpiEvent::Startup(0x12, 0x9),
            IpiEvent::Delay(200),
            IpiEvent::Startup(0x12, 0x9),
        ]
    );
    assert_eq!(startup.stage(), ApBootStage::Online);
    assert_eq!(startup.wait_online_bounded(0), Ok(()));
    assert_eq!(startup.start(&params, &mut sender), Err(ApBootError::AlreadyStarted));
    assert_eq!((params.cpu_index, params.apic_id), (1, 0x12));
}

#[test]
fn ap_startup_protocol_reports_timeout_and_invalid_parameters() {
    let startup = ApStartup::new(1, 0x12, 0);
    let params = ap_params();
    let mut sender = MockIpi {
        events: Vec::new(),
        startup: Some(&startup),
        online_on_startup: None,
        startup_count: 0,
        fail_init: false,
    };
    assert_eq!(startup.start(&params, &mut sender), Ok(()));
    assert_eq!(startup.stage(), ApBootStage::WaitingOnline);
    assert_eq!(startup.wait_online_bounded(0), Err(ApBootError::Timeout));
    assert_eq!(startup.stage(), ApBootStage::Failed);
    assert_eq!(startup.error(), 0xFFFF_FFFE);

    let bsp = ApStartup::new(1, 0, 0);
    let bad = ApBootParams { apic_id: 1, ..params };
    let mut sender = MockIpi { events: Vec::new(), startup: None, online_on_startup: None, startup_count: 0, fail_init: false };
    assert_eq!(bsp.start(&bad, &mut sender), Err(ApBootError::BspTargeted));
    let bad_stack = ApStartup::new(1, 0x12, 0);
    let invalid = ApBootParams { kernel_stack_top: 0x20_0008, ..params };
    assert!(matches!(bad_stack.start(&invalid, &mut sender), Err(ApBootError::InvalidParams(_))));
    let bad_page = ApBootParams { trampoline_page: 0x10_0000, ..params };
    let invalid_page = ApStartup::new(1, 0x12, 0);
    assert!(matches!(invalid_page.start(&bad_page, &mut sender), Err(ApBootError::InvalidParams("trampoline page"))));
    let failed = ApStartup::new(1, 0x12, 0);
    let mut failing_sender = MockIpi { events: Vec::new(), startup: None, online_on_startup: None, startup_count: 0, fail_init: true };
    assert_eq!(failed.start(&params, &mut failing_sender), Err(ApBootError::IpiFailed));
    assert_eq!(failed.stage(), ApBootStage::Failed);
}

#[test]
fn ap_startup_does_not_send_retry_sipi_after_online() {
    let startup = ApStartup::new(1, 0x12, 0);
    let params = ap_params();
    let mut sender = MockIpi {
        events: Vec::new(),
        startup: Some(&startup),
        online_on_startup: Some(1),
        startup_count: 0,
        fail_init: false,
    };
    assert_eq!(startup.start(&params, &mut sender), Ok(()));
    assert_eq!(
        sender.events,
        vec![
            IpiEvent::Init(0x12),
            IpiEvent::Delay(10_000),
            IpiEvent::Startup(0x12, 0x9),
            IpiEvent::Delay(200),
        ]
    );
    assert_eq!(startup.stage(), ApBootStage::Online);
}

static JOB_SUM: AtomicU64 = AtomicU64::new(0);

fn record_job(arg: usize) {
    JOB_SUM.fetch_add(arg as u64, Ordering::Relaxed);
}

#[test]
fn smp_coordinator_tracks_online_aps_and_worker_jobs() {
    JOB_SUM.store(0, Ordering::Relaxed);
    let bytes = make_madt(
        0xFEE0_0000,
        0,
        &[local_apic(0, 0, true), local_apic(1, 1, true), local_apic(2, 2, true)],
    );
    let madt = Madt::parse_madt(&bytes).unwrap();
    let topology = CpuTopology::from_madt(&madt, 0).unwrap();
    let coordinator: SmpCoordinator<4> = SmpCoordinator::new(topology);
    assert_eq!(coordinator.topology().cpu_count(), 3);
    assert_eq!(coordinator.online_count(), 0);
    assert!(coordinator.register_bsp(100).is_ok());
    assert!(coordinator.register_bsp(101).is_err());
    assert!(coordinator.register_online_ap(1, 200).is_ok());
    assert!(coordinator.register_online_ap(3, 300).is_err());
    assert_eq!(coordinator.online_count(), 2);
    assert!(coordinator.is_online(0));
    assert!(coordinator.is_online(1));
    assert!(!coordinator.is_online(2));
    assert_eq!(coordinator.work_done(1), Some(0));

    for arg in 1..=4usize {
        coordinator.submit(WorkItem::new(record_job, arg)).unwrap();
    }
    assert!(coordinator.submit(WorkItem::new(record_job, 99)).is_err());
    assert_eq!(coordinator.pending_jobs(), 4);
    assert_eq!(coordinator.submitted_jobs(), 4);
    assert!(!coordinator.record_completion(2)); // offline AP cannot claim work
    for _ in 0..4 {
        let item = coordinator.take_job().expect("queued job");
        item.run();
        assert!(coordinator.record_completion(1));
    }
    assert_eq!(JOB_SUM.load(Ordering::Relaxed), 10);
    assert_eq!(coordinator.pending_jobs(), 0);
    assert_eq!(coordinator.completed_jobs(), 4);
    assert_eq!(coordinator.work_done(1), Some(4));
    assert!(coordinator.take_job().is_none());
    assert!(coordinator.set_state(1, CpuLifecycle::Failed));
    assert_eq!(coordinator.online_count(), 1);
    assert!(!coordinator.record_completion(1));
    assert!(!coordinator.is_running());
    coordinator.set_running(true);
    assert!(coordinator.is_running());
    let _ = thread::sleep(Duration::from_millis(1));
}

#[repr(align(4096))]
struct AlignedPage([u8; 4096]);

extern "C" fn dummy_ap_entry(_: *const ApBootBlock) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

fn dummy_task() -> ! {
    loop {
        core::hint::spin_loop();
    }
}

#[test]
fn irq_spinlock_and_lapic_timer_encoders_work() {
    static COUNTER: IrqSpinLock<u32> = IrqSpinLock::new(0);
    {
        let mut guard = COUNTER.lock();
        *guard += 1;
    }
    assert_eq!(*COUNTER.lock(), 1);
    assert!(COUNTER.try_lock().is_some());
    assert_eq!(
        encode_lvt_timer(0x40, TimerMode::Periodic, true),
        Ok(0x40 | (1 << 17) | (1 << 16))
    );
    assert_eq!(
        encode_lvt_timer(0x20, TimerMode::OneShot, false),
        Ok(0x20)
    );
    assert_eq!(
        encode_lvt_timer(0x0F, TimerMode::OneShot, false),
        Err(ApicError::InvalidVector)
    );
    assert_eq!(timer_divide_bits(16), Ok(0b0011));
    assert_eq!(timer_divide_bits(3), Err(ApicError::InvalidTimerDivide));
}

#[test]
fn trampoline_installer_lays_out_gdt_pointers_and_boot_block() {
    let mut startup = ApStartup::new(1, 2, 0);
    let params = ApBootParams {
        cpu_index: 1,
        apic_id: 2,
        trampoline_page: 0x9000,
        kernel_stack_top: 0x20_0000,
        paging_root: 0x30_0000,
    };
    let block = ApBootBlock::from_params(
        &params,
        dummy_ap_entry,
        &startup as *const ApStartup as usize as u64,
    )
    .unwrap();
    assert_eq!(block.magic, BOOT_BLOCK_MAGIC);
    let code = trampoline_code();
    assert!(code.len() > 0x180);
    assert!(code.len() <= GDT_OFFSET);

    let mut page = AlignedPage([0u8; 4096]);
    install_trampoline(&mut page.0, 0x9000, &block).unwrap();
    assert_eq!(&page.0[..code.len()], code);
    assert_eq!(page.0[0], 0xFA); // cli
    assert_eq!(page.0[1], 0xFC); // cld
    assert_eq!(u16::from_le_bytes(page.0[0xD00..0xD02].try_into().unwrap()), 39);
    assert_eq!(u32::from_le_bytes(page.0[0xD02..0xD06].try_into().unwrap()), 0x9C00);
    let code32 = u64::from_le_bytes(
        page.0[GDT_OFFSET + 8..GDT_OFFSET + 16]
            .try_into()
            .unwrap(),
    );
    assert_eq!((code32 >> 40) as u8, 0x9A);
    assert_eq!((code32 >> 16) & 0xFFFF, 0x9000);
    let data32 = u64::from_le_bytes(
        page.0[GDT_OFFSET + 16..GDT_OFFSET + 24]
            .try_into()
            .unwrap(),
    );
    assert_eq!((data32 >> 40) as u8, 0x92);
    assert_eq!(u32::from_le_bytes(page.0[0xD10..0xD14].try_into().unwrap()), 0x100);
    assert_eq!(u16::from_le_bytes(page.0[0xD14..0xD16].try_into().unwrap()), 0x08);
    assert_eq!(u32::from_le_bytes(page.0[0xD20..0xD24].try_into().unwrap()), 0x9180);
    assert_eq!(u16::from_le_bytes(page.0[0xD24..0xD26].try_into().unwrap()), 0x18);
    let block_bytes = &page.0[BOOT_BLOCK_OFFSET..BOOT_BLOCK_OFFSET + std::mem::size_of::<ApBootBlock>()];
    let stored_stack = u64::from_le_bytes(block_bytes[24..32].try_into().unwrap());
    let stored_root = u64::from_le_bytes(block_bytes[32..40].try_into().unwrap());
    let stored_entry = u64::from_le_bytes(block_bytes[40..48].try_into().unwrap());
    assert_eq!(stored_stack, params.kernel_stack_top);
    assert_eq!(stored_root, params.paging_root);
    assert_eq!(stored_entry, dummy_ap_entry as *const () as usize as u64);

    // SAFETY: `startup` outlives both calls and the block points at it.
    unsafe { signal_ap_failed(&block, 7) };
    assert_eq!(startup.stage(), ApBootStage::Failed);
    assert_eq!(startup.error(), 7);
    // SAFETY: same live record; the helper may transition Failed -> Online.
    unsafe { signal_ap_online(&block) };
    assert!(startup.is_online());

    let bad_root = ApBootParams {
        paging_root: 0x1_0000_0000,
        ..params
    };
    assert!(ApBootBlock::from_params(&bad_root, dummy_ap_entry, 0).is_err());
    assert!(install_trampoline(&mut page.0, 0x10_0000, &block).is_err());
}

#[test]
fn tlb_shootdown_protocol_tracks_generations_and_acks() {
    let tlb = TlbShootdown::new();
    let mut targets = CpuSet::empty();
    targets.insert(1);
    targets.insert(2);
    let active = tlb.begin(0x1000, 0x2000, targets).unwrap();
    assert_eq!(active.generation(), 1);
    assert_eq!(active.targets(), targets);
    assert!(!active.is_complete());
    assert_eq!(
        tlb.begin(0x1000, 0x1000, targets).err(),
        Some(ShootdownError::Busy)
    );
    assert!(!tlb.handle_with(0, |_, _| panic!("cpu 0 is not a target")));
    let mut flushed = Vec::new();
    assert!(tlb.handle_with(1, |addr, len| flushed.push((addr, len))));
    assert_eq!(flushed, vec![(0x1000u64, 0x2000u64)]);
    assert!(!tlb.handle_with(1, |_, _| panic!("duplicate IPI must be ignored")));
    assert!(!active.is_complete());
    assert!(tlb.handle_with(2, |_, _| {}));
    assert!(active.is_complete());
    assert_eq!(active.wait(|| true), Ok(()));
    drop(active);

    let second = tlb.begin(0x3000, 0x1000, targets).unwrap();
    assert_eq!(second.generation(), 2);
    assert!(!second.is_complete());
    assert_eq!(second.wait(|| true), Err(ShootdownError::Timeout));
    drop(second);
    assert_eq!(
        tlb.begin(0x1000, 0, targets).err(),
        Some(ShootdownError::InvalidRange)
    );
    assert_eq!(
        tlb.begin(u64::MAX, 2, targets).err(),
        Some(ShootdownError::InvalidRange)
    );
    assert_eq!(
        tlb.begin(0x0001_0000_0000_0000, 1, targets).err(),
        Some(ShootdownError::InvalidRange)
    );
}

#[test]
fn per_cpu_scheduler_round_robins_stacks_and_ticks() {
    let sched: SmpScheduler<8> = SmpScheduler::<8>::new().with_quantum(2);
    assert!(sched.init_cpu(1));
    let mut stack1 = [0u8; 1024];
    let mut stack2 = [0u8; 1024];
    let rsp = build_initial_stack(&mut stack1, dummy_task).unwrap();
    assert_eq!(rsp % 16, 0);
    let offset = rsp as usize - stack1.as_ptr() as usize;
    let frame = &stack1[offset..offset + FRAME_BYTES];
    let entry = u64::from_le_bytes(
        frame[GPR_SAVE_OFFSET..GPR_SAVE_OFFSET + 8]
            .try_into()
            .unwrap(),
    );
    assert_eq!(entry, dummy_task as *const () as usize as u64);
    let return_address = u64::from_le_bytes(
        frame[RETURN_ADDRESS_OFFSET..RETURN_ADDRESS_OFFSET + 8]
            .try_into()
            .unwrap(),
    );
    assert_ne!(return_address, 0);
    assert_ne!(return_address, entry);
    assert_eq!(
        &frame[FXSAVE_OFFSET..FXSAVE_OFFSET + 2],
        &0x037fu16.to_le_bytes()
    );
    assert_eq!(
        &frame[FXSAVE_OFFSET + 24..FXSAVE_OFFSET + 28],
        &0x1f80u32.to_le_bytes()
    );
    assert_eq!(
        &frame[GPR_SAVE_OFFSET + 8..RETURN_ADDRESS_OFFSET - 8],
        &[0u8; 40]
    );
    assert_eq!(
        &frame[RETURN_ADDRESS_OFFSET - 8..RETURN_ADDRESS_OFFSET],
        &[0u8; 8]
    );

    let first = sched.spawn(1, &mut stack1, dummy_task).unwrap();
    let second = sched.spawn(1, &mut stack2, dummy_task).unwrap();
    assert!(sched.start_cpu(1, 0).is_some());
    assert_eq!(sched.current(1), Some(first));
    assert_eq!(sched.task_state(first), Some(TaskState::Running));
    assert!(sched.schedule(1, 0x1111).is_some());
    assert_eq!(sched.current(1), Some(second));
    assert_eq!(sched.task_state(first), Some(TaskState::Ready));
    assert_eq!(sched.task_state(second), Some(TaskState::Running));
    assert_eq!(sched.schedule(1, 0x2222), Some(0x1111));
    assert_eq!(sched.current(1), Some(first));
    assert_eq!(sched.schedule(1, 0x3333), Some(0x2222));
    assert_eq!(sched.current(1), Some(second));
    assert!(!sched.on_tick(1));
    assert!(sched.on_tick(1));
    assert_eq!(sched.ticks(1), 2);
}

#[test]
fn initial_smp_stack_has_a_clean_aligned_fxsave_image() {
    let mut storage = [0xAAu8; 4096];
    let stack = &mut storage[1..4095];
    let rsp = build_initial_stack(stack, dummy_task).unwrap();
    assert_eq!(rsp % 16, 0);
    let offset = rsp as usize - stack.as_ptr() as usize;
    assert!(offset + FRAME_BYTES <= stack.len());
    let frame = &stack[offset..offset + FRAME_BYTES];
    let mut expected_fx = [0u8; FXSAVE_BYTES];
    expected_fx[..2].copy_from_slice(&0x037fu16.to_le_bytes());
    expected_fx[24..28].copy_from_slice(&0x1f80u32.to_le_bytes());
    assert_eq!(
        &frame[FXSAVE_OFFSET..FXSAVE_OFFSET + FXSAVE_BYTES],
        &expected_fx
    );
    assert_eq!(
        &frame[GPR_SAVE_OFFSET..GPR_SAVE_OFFSET + 8],
        &(dummy_task as usize as u64).to_le_bytes()
    );
    assert_eq!(storage[0], 0xAA);
    assert_eq!(storage[4095], 0xAA);
}

#[test]
fn tiny_smp_stack_is_rejected() {
    let mut tiny = [0u8; 128];
    assert_eq!(build_initial_stack(&mut tiny, dummy_task), None);
    let mut ample = [0u8; FRAME_BYTES + 256];
    assert!(build_initial_stack(&mut ample, dummy_task).is_some());
}

#[cfg(target_arch = "x86_64")]
struct XmmRspSlot(core::cell::UnsafeCell<u64>);

#[cfg(target_arch = "x86_64")]
unsafe impl Sync for XmmRspSlot {}

#[cfg(target_arch = "x86_64")]
impl XmmRspSlot {
    const fn new() -> Self {
        Self(core::cell::UnsafeCell::new(0))
    }
}

#[cfg(target_arch = "x86_64")]
static XMM_MAIN_RSP: XmmRspSlot = XmmRspSlot::new();
#[cfg(target_arch = "x86_64")]
static XMM_TASK_RSP: XmmRspSlot = XmmRspSlot::new();
#[cfg(target_arch = "x86_64")]
static XMM_PHASE: AtomicU32 = AtomicU32::new(0);

#[cfg(target_arch = "x86_64")]
const MAIN_XMM_1: u64 = 0x1122_3344_5566_7788;
#[cfg(target_arch = "x86_64")]
const MAIN_XMM_2: u64 = 0x8877_6655_4433_2211;
#[cfg(target_arch = "x86_64")]
const TASK_XMM_1: u64 = 0xdead_beef_cafe_babe;
#[cfg(target_arch = "x86_64")]
const TASK_XMM_2: u64 = 0x0123_4567_89ab_cdef;

#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
unsafe extern "sysv64" fn switch_with_xmm0(old_rsp: *mut u64, new_rsp: u64, value: u64) -> u64 {
    core::arch::naked_asm!(
        "movq xmm0, rdx",
        "sub rsp, 8",
        "call {switch}",
        "add rsp, 8",
        "movq rax, xmm0",
        "ret",
        switch = sym switch_context,
    );
}

#[cfg(target_arch = "x86_64")]
fn xmm_task_entry() -> ! {
    assert_eq!(XMM_PHASE.load(Ordering::Acquire), 0);
    XMM_PHASE.store(1, Ordering::Release);
    let main_rsp = unsafe { *XMM_MAIN_RSP.0.get() };
    let restored = unsafe { switch_with_xmm0(XMM_TASK_RSP.0.get(), main_rsp, TASK_XMM_1) };
    assert_eq!(restored, TASK_XMM_1);
    assert_eq!(XMM_PHASE.load(Ordering::Acquire), 1);
    XMM_PHASE.store(2, Ordering::Release);
    let main_rsp = unsafe { *XMM_MAIN_RSP.0.get() };
    let _ = unsafe { switch_with_xmm0(XMM_TASK_RSP.0.get(), main_rsp, TASK_XMM_2) };
    loop {
        core::hint::spin_loop();
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn switch_context_preserves_xmm_across_tasks() {
    XMM_PHASE.store(0, Ordering::Release);
    let mut task_stack = [0u8; 4096];
    let task_rsp = build_initial_stack(&mut task_stack, xmm_task_entry).unwrap();
    let restored_main = unsafe { switch_with_xmm0(XMM_MAIN_RSP.0.get(), task_rsp, MAIN_XMM_1) };
    assert_eq!(restored_main, MAIN_XMM_1);
    assert_eq!(XMM_PHASE.load(Ordering::Acquire), 1);

    let task_resume = unsafe { *XMM_TASK_RSP.0.get() };
    assert_ne!(task_resume, 0);
    assert_eq!(task_resume % 16, 0);
    let restored_main2 = unsafe { switch_with_xmm0(XMM_MAIN_RSP.0.get(), task_resume, MAIN_XMM_2) };
    assert_eq!(restored_main2, MAIN_XMM_2);
    assert_eq!(XMM_PHASE.load(Ordering::Acquire), 2);
}
