//! Standalone UEFI/QEMU smoke for `rustos-net-device`.
//!
//! Uses the real QEMU e1000 NIC attached to user-mode NAT.  The guest sends an
//! ARP request and IPv4 ICMP echo to the slirp gateway 10.0.2.2, verifies the
//! replies, lets the host toggle the emulated link through QMP, verifies that
//! TX is rejected while down, then repeats ARP/ICMP after link recovery.

#![no_std]
#![no_main]

mod io;
mod uefi;

use core::panic::PanicInfo;
use core::ptr::addr_of_mut;

use rustos_net_device::{BarMapper, Dma, Error, FrameDevice, LinkState, NetDevice, MAX_FRAME_LEN};
use uefi::{
    BootServices, Handle, MemoryDescriptor, Status, SystemTable, EFI_ABORTED, EFI_BUFFER_TOO_SMALL,
    EFI_SUCCESS,
};

macro_rules! logln {
    () => {
        io::write_str("\n")
    };
    ($($arg:tt)*) => {{
        io::write_fmt(format_args!($($arg)*));
        io::write_str("\n");
    }};
}

const MMAP_BUFFER_SIZE: usize = 64 * 1024;
const GUEST_IP: [u8; 4] = [10, 0, 2, 15];
const GATEWAY_IP: [u8; 4] = [10, 0, 2, 2];
const ICMP_ID: u16 = 0x4E49;
const ICMP_PAYLOAD: usize = 32;
const POLL_TIMEOUT_SPINS: u64 = 60_000_000;
const LINK_TIMEOUT_SPINS: u64 = 80_000_000;

static mut DMA: Dma = Dma::new();

#[repr(C, align(8))]
struct MmapBuffer([u8; MMAP_BUFFER_SIZE]);

static mut MMAP_BUFFER: MmapBuffer = MmapBuffer([0; MMAP_BUFFER_SIZE]);

struct IdentityBars;

impl BarMapper for IdentityBars {
    unsafe fn map_bar(&self, phys: u64, length: u32) -> Result<*mut u8, Error> {
        if phys == 0 || length == 0 {
            return Err(Error::MmioMapping);
        }
        let end = phys.checked_add(length as u64).ok_or(Error::MmioMapping)?;
        if phys > usize::MAX as u64 || end > usize::MAX as u64 {
            return Err(Error::MmioMapping);
        }
        Ok(phys as usize as *mut u8)
    }
}

fn exit_boot_services(boot: &BootServices, image: Handle) -> Result<(), Status> {
    let mut size: usize = MMAP_BUFFER_SIZE;
    let mut key: usize = 0;
    let mut descriptor_size: usize = 0;
    let mut descriptor_version: u32 = 0;
    let buffer = unsafe { addr_of_mut!(MMAP_BUFFER.0) as *mut MemoryDescriptor };
    for _ in 0..8 {
        let status = (boot.get_memory_map)(
            &mut size,
            buffer,
            &mut key,
            &mut descriptor_size,
            &mut descriptor_version,
        );
        if status == EFI_BUFFER_TOO_SMALL {
            return Err(status);
        }
        if status != EFI_SUCCESS {
            return Err(status);
        }
        let status = (boot.exit_boot_services)(image, key);
        if status == EFI_SUCCESS {
            return Ok(());
        }
        size = MMAP_BUFFER_SIZE;
    }
    Err(EFI_ABORTED)
}

fn shutdown() -> ! {
    io::cli();
    // q35 ACPI PM1a_CNT: SLP_TYP=5, SLP_EN=1.
    unsafe { io::outw(0x604, 0x2000) };
    loop {
        // SAFETY: ring-0 halt loop if ACPI poweroff is unavailable.
        unsafe {
            core::arch::asm!("cli; hlt", options(nomem, nostack, preserves_flags));
        }
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    logln!("[net-selftest] PANIC: {}", info);
    logln!("NET DEVICE SELFTEST FAILED (panic)");
    shutdown()
}

fn checksum(data: &[u8]) -> u16 {
    let mut sum = 0u32;
    let mut index = 0usize;
    while index + 1 < data.len() {
        sum += u16::from_be_bytes([data[index], data[index + 1]]) as u32;
        index += 2;
    }
    if index < data.len() {
        sum += (data[index] as u32) << 8;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

fn put_u16_be(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset] = (value >> 8) as u8;
    bytes[offset + 1] = value as u8;
}

fn read_u16_be(bytes: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes([bytes[offset], bytes[offset + 1]])
}

fn wait_link(device: &mut NetDevice, wanted: LinkState, spins: u64) -> bool {
    for _ in 0..spins {
        if device.link() == wanted {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

fn send_frame(device: &mut NetDevice, frame: &[u8]) -> Result<(), Error> {
    device.transmit(frame)
}

fn resolve_gateway(
    device: &mut NetDevice,
    gateway_mac: &mut [u8; 6],
    rx: &mut [u8; MAX_FRAME_LEN],
) -> Result<(), &'static str> {
    let our_mac = device.mac().octets();
    let mut frame = [0u8; 60];
    frame[0..6].copy_from_slice(&[0xFF; 6]);
    frame[6..12].copy_from_slice(&our_mac);
    frame[12..14].copy_from_slice(&0x0806u16.to_be_bytes());
    put_u16_be(&mut frame, 14, 1); // Ethernet
    put_u16_be(&mut frame, 16, 0x0800); // IPv4
    frame[18] = 6;
    frame[19] = 4;
    put_u16_be(&mut frame, 20, 1); // request
    frame[22..28].copy_from_slice(&our_mac);
    frame[28..32].copy_from_slice(&GUEST_IP);
    // target MAC stays zero
    frame[38..42].copy_from_slice(&GATEWAY_IP);
    match send_frame(device, &frame) {
        Ok(()) => {}
        Err(Error::LinkDown) => return Err("link down during ARP"),
        Err(_) => return Err("ARP transmit failed"),
    }

    for _ in 0..POLL_TIMEOUT_SPINS {
        match device.receive(rx) {
            Ok(Some(length)) => {
                let frame = &rx[..length];
                if length >= 42
                    && frame[12..14] == [0x08, 0x06]
                    && read_u16_be(frame, 14) == 1
                    && read_u16_be(frame, 16) == 0x0800
                    && frame[18] == 6
                    && frame[19] == 4
                    && read_u16_be(frame, 20) == 2
                    && frame[28..32] == GATEWAY_IP
                    && frame[38..42] == GUEST_IP
                    && frame[0..6] == our_mac
                {
                    gateway_mac.copy_from_slice(&frame[22..28]);
                    return Ok(());
                }
            }
            Ok(None) => {}
            Err(Error::BufferTooSmall) => return Err("ARP reply too large"),
            Err(_) => return Err("ARP receive failed"),
        }
        core::hint::spin_loop();
    }
    Err("ARP reply timeout")
}

fn ping_gateway(
    device: &mut NetDevice,
    gateway_mac: &[u8; 6],
    sequence: u16,
    rx: &mut [u8; MAX_FRAME_LEN],
) -> Result<(), &'static str> {
    let our_mac = device.mac().octets();
    let ip_len = 20 + 8 + ICMP_PAYLOAD;
    let frame_len = 14 + ip_len;
    let mut frame = [0u8; 128];
    if frame_len > frame.len() {
        return Err("internal ICMP length");
    }
    frame[0..6].copy_from_slice(gateway_mac);
    frame[6..12].copy_from_slice(&our_mac);
    frame[12..14].copy_from_slice(&0x0800u16.to_be_bytes());

    let ip = 14;
    frame[ip] = 0x45;
    frame[ip + 1] = 0;
    put_u16_be(&mut frame, ip + 2, ip_len as u16);
    put_u16_be(&mut frame, ip + 4, 0x1234);
    put_u16_be(&mut frame, ip + 6, 0x4000); // DF
    frame[ip + 8] = 64;
    frame[ip + 9] = 1; // ICMP
    frame[ip + 12..ip + 16].copy_from_slice(&GUEST_IP);
    frame[ip + 16..ip + 20].copy_from_slice(&GATEWAY_IP);
    let ip_sum = checksum(&frame[ip..ip + 20]);
    put_u16_be(&mut frame, ip + 10, ip_sum);

    let icmp = ip + 20;
    frame[icmp] = 8; // echo request
    frame[icmp + 1] = 0;
    put_u16_be(&mut frame, icmp + 4, ICMP_ID);
    put_u16_be(&mut frame, icmp + 6, sequence);
    for index in 0..ICMP_PAYLOAD {
        frame[icmp + 8 + index] = (index as u8).wrapping_mul(7) ^ 0x5A;
    }
    let icmp_sum = checksum(&frame[icmp..icmp + 8 + ICMP_PAYLOAD]);
    put_u16_be(&mut frame, icmp + 2, icmp_sum);

    match send_frame(device, &frame[..frame_len]) {
        Ok(()) => {}
        Err(Error::LinkDown) => return Err("link down during ICMP"),
        Err(_) => return Err("ICMP transmit failed"),
    }

    for _ in 0..POLL_TIMEOUT_SPINS {
        match device.receive(rx) {
            Ok(Some(length)) => {
                let received = &rx[..length];
                if length < frame_len || received[12..14] != [0x08, 0x00] {
                    continue;
                }
                let ip = 14usize;
                if received[ip] & 0xF0 != 0x40
                    || received[ip + 9] != 1
                    || received[ip + 12..ip + 16] != GATEWAY_IP
                    || received[ip + 16..ip + 20] != GUEST_IP
                    || read_u16_be(received, ip + 2) as usize != ip_len
                {
                    continue;
                }
                let icmp = ip + 20;
                if received[icmp] != 0
                    || received[icmp + 1] != 0
                    || read_u16_be(received, icmp + 4) != ICMP_ID
                    || read_u16_be(received, icmp + 6) != sequence
                {
                    continue;
                }
                let mut payload_ok = true;
                for index in 0..ICMP_PAYLOAD {
                    let expected = (index as u8).wrapping_mul(7) ^ 0x5A;
                    if received[icmp + 8 + index] != expected {
                        payload_ok = false;
                        break;
                    }
                }
                if payload_ok && checksum(&received[icmp..icmp + 8 + ICMP_PAYLOAD]) == 0 {
                    return Ok(());
                }
            }
            Ok(None) => {}
            Err(Error::BufferTooSmall) => return Err("ICMP reply too large"),
            Err(_) => return Err("ICMP receive failed"),
        }
        core::hint::spin_loop();
    }
    Err("ICMP echo reply timeout")
}

fn ping_round(
    device: &mut NetDevice,
    sequence: u16,
    rx: &mut [u8; MAX_FRAME_LEN],
) -> Result<[u8; 6], &'static str> {
    let mut gateway_mac = [0u8; 6];
    resolve_gateway(device, &mut gateway_mac, rx)?;
    ping_gateway(device, &gateway_mac, sequence, rx)?;
    Ok(gateway_mac)
}

#[unsafe(export_name = "efi_main")]
pub extern "efiapi" fn efi_main(image: Handle, system_table: *mut SystemTable) -> Status {
    io::serial_init();
    logln!("[net-selftest] begin");

    if system_table.is_null() {
        logln!("NET DEVICE SELFTEST FAILED (null system table)");
        shutdown();
    }
    let table = unsafe { &*system_table };
    if table.boot_services.is_null() {
        logln!("NET DEVICE SELFTEST FAILED (null boot services)");
        shutdown();
    }
    let boot = unsafe { &*table.boot_services };
    let _ = (boot.set_watchdog_timer)(0, 0, 0, core::ptr::null_mut());

    if let Err(status) = exit_boot_services(boot, image) {
        logln!(
            "NET DEVICE SELFTEST FAILED (ExitBootServices {:#x})",
            status
        );
        shutdown();
    }
    io::cli();
    logln!("[net-selftest] ExitBootServices ok");

    let dma_ptr = addr_of_mut!(DMA);
    let dma: &'static mut Dma = unsafe { &mut *dma_ptr };
    let mut device = match NetDevice::probe(&IdentityBars, dma) {
        Ok(Some(device)) => device,
        Ok(None) => {
            logln!("[net] PROBE: no supported e1000 device");
            logln!("NET DEVICE SELFTEST FAILED (no NIC)");
            shutdown();
        }
        Err(error) => {
            logln!("[net] PROBE ERROR: {} ({:?})", error, error);
            logln!("NET DEVICE SELFTEST FAILED (probe)");
            shutdown();
        }
    };
    logln!("[net] READY mac={} link={:?}", device.mac(), device.link());

    if !wait_link(&mut device, LinkState::Up, LINK_TIMEOUT_SPINS) {
        logln!("NET DEVICE SELFTEST FAILED (initial link down)");
        shutdown();
    }
    logln!("[net-selftest] LINK INITIAL UP");

    let mut rx = [0u8; MAX_FRAME_LEN];
    if let Err(reason) = ping_round(&mut device, 1, &mut rx) {
        logln!("NET DEVICE SELFTEST FAILED (initial {})", reason);
        shutdown();
    }
    let stats = device.stats();
    logln!(
        "[net-selftest] PHASE1 OK arp+icmp rx_frames={} tx_frames={}",
        stats.rx_frames,
        stats.tx_frames
    );
    let invalid_sizes_rejected = matches!(device.transmit(&[0u8; 13]), Err(Error::InvalidFrame))
        && matches!(
            device.transmit(&[0u8; MAX_FRAME_LEN + 1]),
            Err(Error::InvalidFrame)
        );
    if !invalid_sizes_rejected {
        logln!("NET DEVICE SELFTEST FAILED (invalid frame length was accepted)");
        shutdown();
    }

    if !wait_link(&mut device, LinkState::Down, LINK_TIMEOUT_SPINS) {
        logln!("NET DEVICE SELFTEST FAILED (host did not drop link)");
        shutdown();
    }
    logln!("[net-selftest] LINK DOWN");

    let mut rejected_frame = [0u8; 60];
    rejected_frame[0..6].copy_from_slice(&[0xFF; 6]);
    rejected_frame[6..12].copy_from_slice(&device.mac().octets());
    rejected_frame[12..14].copy_from_slice(&0x0806u16.to_be_bytes());
    let tx_rejected = matches!(device.transmit(&rejected_frame), Err(Error::LinkDown));
    if !tx_rejected {
        logln!("NET DEVICE SELFTEST FAILED (TX was not rejected while link down)");
        shutdown();
    }
    logln!("[net-selftest] TX_LINK_DOWN_REJECTED");

    if !wait_link(&mut device, LinkState::Up, LINK_TIMEOUT_SPINS) {
        logln!("NET DEVICE SELFTEST FAILED (host did not restore link)");
        shutdown();
    }
    logln!("[net-selftest] LINK UP");

    let gateway_mac = match ping_round(&mut device, 2, &mut rx) {
        Ok(mac) => mac,
        Err(reason) => {
            logln!("NET DEVICE SELFTEST FAILED (recovered {})", reason);
            shutdown();
        }
    };

    // 40 more request/reply pairs recycle both rings (RX=32, TX=16) several
    // times through the same initialized controller, without re-probing.
    let mut sequence = 10u16;
    while sequence < 50 {
        if let Err(reason) = ping_gateway(&mut device, &gateway_mac, sequence, &mut rx) {
            logln!(
                "NET DEVICE SELFTEST FAILED (ring wrap seq {} {})",
                sequence,
                reason
            );
            shutdown();
        }
        sequence += 1;
    }
    let stats = device.stats();
    logln!(
        "[net-selftest] RECOVERED arp+icmp+ring41 rx_frames={} tx_frames={} rx_dropped={} tx_errors={}",
        stats.rx_frames,
        stats.tx_frames,
        stats.rx_dropped,
        stats.tx_errors
    );
    if stats.rx_frames != 44 || stats.tx_frames != 44 || stats.tx_errors != 0 {
        logln!("NET DEVICE SELFTEST FAILED (unexpected counters)");
        shutdown();
    }

    drop(device);
    logln!("[net-selftest] dropped (reset + PCI command restored)");
    logln!("NET DEVICE SELFTEST OK");
    shutdown()
}
