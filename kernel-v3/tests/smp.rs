//! Host tests for the isolated `kernel-v3/src/smp.rs` discovery/manager
//! foundation. They require the CPU SMP wiring (`cpu/src/lib.rs` exports
//! `smp`) from the next verification phase; no QEMU or hardware is used.

#[path = "../src/smp.rs"]
mod smp;

use std::sync::atomic::{AtomicU64, Ordering};

use rustos_cpu::smp::WorkItem;

static SUM: AtomicU64 = AtomicU64::new(0);

fn add(arg: usize) {
    SUM.fetch_add(arg as u64, Ordering::Relaxed);
}

struct FakePhys {
    bytes: Vec<u8>,
}

impl FakePhys {
    fn new() -> Self {
        Self {
            bytes: vec![0u8; 0x20_0000],
        }
    }

    fn write(&mut self, address: usize, data: &[u8]) {
        self.bytes[address..address + data.len()].copy_from_slice(data);
    }

    fn reader(&self) -> impl FnMut(u64, &mut [u8]) -> bool + '_ {
        move |address, out| {
            let Ok(start) = usize::try_from(address) else {
                return false;
            };
            let Some(end) = start.checked_add(out.len()) else {
                return false;
            };
            let Some(source) = self.bytes.get(start..end) else {
                return false;
            };
            out.copy_from_slice(source);
            true
        }
    }
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn checksum(bytes: &mut [u8]) {
    bytes[9] = 0;
    let sum = bytes.iter().fold(0u8, |acc, byte| acc.wrapping_add(*byte));
    bytes[9] = 0u8.wrapping_sub(sum);
}

fn make_madt() -> Vec<u8> {
    let mut table = vec![0u8; 44 + 8 + 8 + 12];
    table[..4].copy_from_slice(b"APIC");
    let table_len = table.len() as u32;
    put_u32(&mut table, 4, table_len);
    table[8] = 3;
    put_u32(&mut table, 36, 0xFEE0_0000);
    put_u32(&mut table, 40, 1);
    // Processor Local APIC 0 (BSP), enabled.
    table[44..52].copy_from_slice(&[0, 8, 0, 0, 1, 0, 0, 0]);
    // Processor Local APIC 1 (AP), enabled.
    table[52..60].copy_from_slice(&[0, 8, 1, 1, 1, 0, 0, 0]);
    // I/O APIC id 0 at 0xFEC00000, GSI base 0.
    table[60..72].copy_from_slice(&[
        1, 12, 0, 0, 0x00, 0x00, 0xC0, 0xFE, 0, 0, 0, 0,
    ]);
    checksum(&mut table);
    table
}

fn make_rsdp_and_rsdt(madt_address: u32) -> (Vec<u8>, Vec<u8>) {
    let mut rsdt = vec![0u8; 44];
    rsdt[..4].copy_from_slice(b"RSDT");
    let rsdt_len = rsdt.len() as u32;
    put_u32(&mut rsdt, 4, rsdt_len);
    rsdt[8] = 1;
    put_u32(&mut rsdt, 36, madt_address);
    checksum(&mut rsdt);

    let mut rsdp = vec![0u8; 20];
    rsdp[..8].copy_from_slice(b"RSD PTR ");
    rsdp[15] = 0; // ACPI 1.0 RSDP
    put_u32(&mut rsdp, 16, 0x10_0000); // RSDT physical address
    let sum = rsdp[..20].iter().fold(0u8, |acc, byte| acc.wrapping_add(*byte));
    rsdp[8] = 0u8.wrapping_sub(sum);
    (rsdp, rsdt)
}

fn make_rsdp_v2(rsdt_address: u32, xsdt_address: u64) -> Vec<u8> {
    let mut rsdp = vec![0u8; 36];
    rsdp[..8].copy_from_slice(b"RSD PTR ");
    rsdp[15] = 2;
    put_u32(&mut rsdp, 16, rsdt_address);
    put_u32(&mut rsdp, 20, 36);
    put_u64(&mut rsdp, 24, xsdt_address);
    rsdp[8] = 0;
    let sum1 = rsdp[..20]
        .iter()
        .fold(0u8, |acc, byte| acc.wrapping_add(*byte));
    rsdp[8] = 0u8.wrapping_sub(sum1);
    rsdp[32] = 0;
    let sum2 = rsdp[..36]
        .iter()
        .fold(0u8, |acc, byte| acc.wrapping_add(*byte));
    rsdp[32] = 0u8.wrapping_sub(sum2);
    rsdp
}

#[test]
fn madt_is_discovered_through_rsdp_rsdt_and_checked() {
    let madt = make_madt();
    let (rsdp, rsdt) = make_rsdp_and_rsdt(0x11_0000);
    let mut phys = FakePhys::new();
    phys.write(0xE_0000, &rsdp);
    phys.write(0x10_0000, &rsdt);
    phys.write(0x11_0000, &madt);

    let parsed = smp::discover_madt(phys.reader(), 0xE_0000).unwrap();
    assert_eq!(parsed.local_apic_address, 0xFEE0_0000);
    assert_eq!(parsed.enabled_cpu_count(), 2);
    assert_eq!(parsed.local_apics().len(), 2);
    assert_eq!(parsed.ioapics().len(), 1);

    let manager = smp::SmpManager::discover(phys.reader(), 0xE_0000, 0).unwrap();
    assert_eq!(manager.cpu_count(), 2);
    assert_eq!(manager.ap_count(), 1);
    assert_eq!(manager.online_count(), 0);
    assert!(manager.mark_bsp_online(10).is_ok());
    assert!(manager.mark_ap_online(1, 20).is_ok());
    assert_eq!(manager.online_count(), 2);
    assert_eq!(manager.first_online_ap(), Some(1));
    assert_eq!(manager.active_cpus(), 2);

    manager.submit(WorkItem::new(add, 7)).unwrap();
    manager.submit(WorkItem::new(add, 9)).unwrap();
    assert_eq!(manager.pending_jobs(), 2);
    assert!(manager.run_one_job(1));
    assert!(manager.run_one_job(1));
    assert!(!manager.run_one_job(1));
    assert_eq!(SUM.load(Ordering::Relaxed), 16);
    assert_eq!(manager.work_done(1), Some(2));
}

#[test]
fn discovery_reports_missing_and_malformed_acpi_tables() {
    let empty = FakePhys::new();
    assert_eq!(smp::discover_madt(empty.reader(), 0), Err(smp::SmpError::NoRsdp));

    let madt = make_madt();
    let (rsdp, mut rsdt) = make_rsdp_and_rsdt(0x11_0000);
    let mut phys = FakePhys::new();
    phys.write(0xE_0000, &rsdp);
    phys.write(0x10_0000, &rsdt);
    phys.write(0x11_0000, &madt);
    assert!(smp::discover_madt(phys.reader(), 0xE_0000).is_ok());

    // Corrupt RSDT pointer: no MADT must be found, never a panic.
    rsdt[36..40].copy_from_slice(&0x12_0000u32.to_le_bytes());
    checksum(&mut rsdt);
    phys.write(0x10_0000, &rsdt);
    assert_eq!(smp::discover_madt(phys.reader(), 0xE_0000), Err(smp::SmpError::NoMadt));

    let mut bad_madt = madt.clone();
    bad_madt[9] ^= 0x80;
    phys.write(0x11_0000, &bad_madt);
    let (rsdp, rsdt) = make_rsdp_and_rsdt(0x11_0000);
    phys.write(0xE_0000, &rsdp);
    phys.write(0x10_0000, &rsdt);
    assert!(matches!(
        smp::discover_madt(phys.reader(), 0xE_0000),
        Err(smp::SmpError::Madt(_))
    ));
}

#[test]
fn discovery_falls_back_to_rsdt_when_xsdt_is_unreadable() {
    let madt = make_madt();
    let (_, rsdt) = make_rsdp_and_rsdt(0x11_0000);
    let rsdp = make_rsdp_v2(0x10_0000, 0x12_0000);
    let mut phys = FakePhys::new();
    phys.write(0xE_0000, &rsdp);
    phys.write(0x10_0000, &rsdt);
    phys.write(0x11_0000, &madt);
    let parsed = smp::discover_madt(phys.reader(), 0xE_0000).unwrap();
    assert_eq!(parsed.enabled_cpu_count(), 2);
    assert_eq!(parsed.local_apic_address, 0xFEE0_0000);
}

#[test]
fn ap_table_registration_and_global_tlb_handler_are_usable() {
    let tables = rustos_cpu::smp::percpu::PerCpuTables::new();
    assert!(smp::register_ap_tables(0, &tables).is_err());
    assert!(smp::register_ap_tables(1, &tables).is_ok());
    assert_eq!(
        smp::ap_tables(1),
        Some(&tables as *const rustos_cpu::smp::percpu::PerCpuTables)
    );
    assert_eq!(
        smp::clear_ap_tables(1),
        Some(&tables as *const rustos_cpu::smp::percpu::PerCpuTables)
    );
    assert!(smp::ap_tables(1).is_none());

    let mut targets = rustos_cpu::smp::CpuSet::empty();
    targets.insert(1);
    let active = smp::tlb_shootdown()
        .begin(0x1000, 0x1000, targets)
        .unwrap();
    assert!(smp::handle_tlb_ipi(1));
    assert!(active.is_complete());
    drop(active);
}

#[test]
fn smp_irq_gate_handlers_cover_distinct_reserved_vectors() {
    let gates = smp::gate_handlers();
    assert_eq!(gates.len(), 4);
    for (index, (vector, handler)) in gates.iter().enumerate() {
        assert!(*handler != 0);
        assert!(*vector >= 0xFC);
        for (other_vector, _) in gates.iter().skip(index + 1) {
            assert_ne!(*vector, *other_vector);
        }
    }
    assert_eq!(smp::SMP_TLB_VECTOR, rustos_cpu::smp::TLB_SHOOTDOWN_VECTOR);
    assert_eq!(smp::SMP_SPURIOUS_VECTOR, 0xFF);
}
