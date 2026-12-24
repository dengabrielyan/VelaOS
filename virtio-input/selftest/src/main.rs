//! Standalone UEFI selftest for `rustos-virtio-input`.
//!
//! The app leaves UEFI Boot Services, probes for a modern virtio-input
//! absolute tablet, prints `[virtio-input] READY`, and then polls queue 0
//! while the host injects events through QMP `input-send-event`.  Each
//! decoded packet is printed after `poll_once` has recycled its descriptors.
//! The host finishes the run by sending `DONE\n` over COM1.

#![no_std]
#![no_main]

mod io;
mod uefi;

use core::panic::PanicInfo;
use core::ptr::addr_of_mut;

use rustos_virtio_input::{
    DmaRegion, IdentityMmio, PointerEvent, VirtioInput, DMA_REGION_SIZE,
};
use uefi::{
    BootServices, Handle, MemoryDescriptor, Status, SystemTable, EFI_ABORTED,
    EFI_BUFFER_TOO_SMALL, EFI_SUCCESS,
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

const WIDTH: u32 = 1024;
const HEIGHT: u32 = 768;
const QUEUE_SIZE: u16 = 8;
const MAX_BATCH_EVENTS: usize = QUEUE_SIZE as usize;
const MMAP_BUFFER_SIZE: usize = 64 * 1024;
const MAX_POLL_ITERATIONS: u64 = 100_000_000;

#[repr(C, align(4096))]
struct DmaBuffer([u8; DMA_REGION_SIZE]);

static mut DMA_BUFFER: DmaBuffer = DmaBuffer([0; DMA_REGION_SIZE]);

#[repr(C, align(8))]
struct MmapBuffer([u8; MMAP_BUFFER_SIZE]);

static mut MMAP_BUFFER: MmapBuffer = MmapBuffer([0; MMAP_BUFFER_SIZE]);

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
    // SAFETY: q35 ACPI PM1a control port; SLP_TYP=5 | SLP_EN=1 shuts down.
    unsafe { io::outw(0x604, 0x2000) };
    loop {
        // SAFETY: ring 0; nothing else to do if ACPI shutdown is unavailable.
        unsafe {
            core::arch::asm!("cli; hlt", options(nomem, nostack, preserves_flags));
        }
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    logln!("\n[virtio-input-selftest] PANIC: {}", info);
    logln!("VIRTIO INPUT SELFTEST FAILED (panic)");
    shutdown()
}

fn done_received() -> bool {
    // Match the host's ASCII marker across serial bytes; ignore any other
    // stale bytes that may have been left in the UART FIFO by firmware.
    let marker = b"DONE\n";
    let mut matched = 0usize;
    while let Some(byte) = io::try_read_byte() {
        if byte == marker[matched] {
            matched += 1;
            if matched == marker.len() {
                return true;
            }
        } else if byte == marker[0] {
            matched = 1;
        } else {
            matched = 0;
        }
    }
    false
}

#[derive(Default)]
struct Coverage {
    packets: u64,
    dropped_events: u64,
    saw_min_x: bool,
    saw_max_x: bool,
    saw_min_y: bool,
    saw_max_y: bool,
    saw_center: bool,
    left_was_down: bool,
    saw_left_down: bool,
    saw_left_up: bool,
    drag_moved: bool,
    last_left_x: u32,
    last_left_y: u32,
    right_was_down: bool,
    saw_right_down: bool,
    saw_right_up: bool,
    middle_was_down: bool,
    saw_middle_down: bool,
    saw_middle_up: bool,
    saw_wheel: bool,
}

impl Coverage {
    fn observe(&mut self, event: PointerEvent) {
        match event {
            PointerEvent::SyncDropped => {
                self.dropped_events += 1;
                logln!("[pointer] sync_dropped");
            }
            PointerEvent::Packet(packet) => {
                self.packets += 1;
                if packet.x == 0 {
                    self.saw_min_x = true;
                }
                if packet.x == WIDTH - 1 {
                    self.saw_max_x = true;
                }
                if packet.y == 0 {
                    self.saw_min_y = true;
                }
                if packet.y == HEIGHT - 1 {
                    self.saw_max_y = true;
                }
                if packet.x >= (WIDTH * 4 / 10)
                    && packet.x <= (WIDTH * 6 / 10)
                    && packet.y >= (HEIGHT * 4 / 10)
                    && packet.y <= (HEIGHT * 6 / 10)
                {
                    self.saw_center = true;
                }
                if packet.buttons.left {
                    if !self.left_was_down {
                        self.saw_left_down = true;
                        self.last_left_x = packet.x;
                        self.last_left_y = packet.y;
                    } else if packet.x != self.last_left_x || packet.y != self.last_left_y {
                        self.drag_moved = true;
                    }
                    self.last_left_x = packet.x;
                    self.last_left_y = packet.y;
                } else if self.left_was_down {
                    self.saw_left_up = true;
                }
                self.left_was_down = packet.buttons.left;

                if packet.buttons.right {
                    self.saw_right_down = true;
                } else if self.right_was_down {
                    self.saw_right_up = true;
                }
                self.right_was_down = packet.buttons.right;

                if packet.buttons.middle {
                    self.saw_middle_down = true;
                } else if self.middle_was_down {
                    self.saw_middle_up = true;
                }
                self.middle_was_down = packet.buttons.middle;

                if packet.wheel != 0 {
                    self.saw_wheel = true;
                }
                logln!(
                    "[pointer] packet #{} x={} y={} left={} right={} middle={} wheel={}",
                    self.packets,
                    packet.x,
                    packet.y,
                    packet.buttons.left,
                    packet.buttons.right,
                    packet.buttons.middle,
                    packet.wheel
                );
            }
        }
    }
}

#[unsafe(export_name = "efi_main")]
pub extern "efiapi" fn efi_main(image: Handle, system_table: *mut SystemTable) -> Status {
    io::serial_init();
    logln!("[virtio-input-selftest] begin");

    if system_table.is_null() {
        logln!("VIRTIO INPUT SELFTEST FAILED (null system table)");
        shutdown();
    }
    let table = unsafe { &*system_table };
    if table.boot_services.is_null() {
        logln!("VIRTIO INPUT SELFTEST FAILED (null boot services)");
        shutdown();
    }
    let boot = unsafe { &*table.boot_services };
    let _ = (boot.set_watchdog_timer)(0, 0, 0, core::ptr::null_mut());

    logln!("[virtio-input-selftest] exiting Boot Services");
    match exit_boot_services(boot, image) {
        Ok(()) => {}
        Err(status) => {
            logln!(
                "VIRTIO INPUT SELFTEST FAILED (ExitBootServices {:#x})",
                status
            );
            shutdown();
        }
    }
    io::cli();
    logln!("[virtio-input-selftest] ExitBootServices ok");

    let dma_virt = unsafe { addr_of_mut!(DMA_BUFFER.0) as *mut u8 };
    // OVMF identity-maps RAM: the CPU virtual address of the static buffer is
    // its guest-physical DMA address.
    let dma_phys = dma_virt as usize as u64;
    logln!(
        "[virtio-input-selftest] dma virt={:#x} phys={:#x} len={}",
        dma_virt as usize,
        dma_phys,
        DMA_REGION_SIZE
    );
    let dma = unsafe { DmaRegion::new(dma_virt, dma_phys, DMA_REGION_SIZE) };
    let mapper = IdentityMmio;

    let mut tablet = match VirtioInput::probe(&mapper, WIDTH, HEIGHT, QUEUE_SIZE, dma) {
        Ok(Some(device)) => device,
        Ok(None) => {
            logln!("[virtio-input] DEVICE: none (PS/2 fallback preserved)");
            logln!("VIRTIO INPUT SELFTEST NO-DEVICE (PS/2 FALLBACK PRESERVED)");
            shutdown();
        }
        Err(error) => {
            logln!("[virtio-input] PROBE ERROR: {} ({:?})", error, error);
            logln!("VIRTIO INPUT SELFTEST FAILED (probe error)");
            shutdown();
        }
    };

    let info = tablet.info();
    logln!(
        "[virtio-input] DEVICE pci={}:{}.{} vendor={:#06x} device={:#06x}",
        info.pci.bus,
        info.pci.device,
        info.pci.function,
        info.vendor_id,
        info.device_id
    );
    logln!(
        "[virtio-input] READY queue_size={} x_min={} x_max={} y_min={} y_max={} width={} height={}",
        info.queue_size,
        info.x_axis.min,
        info.x_axis.max,
        info.y_axis.min,
        info.y_axis.max,
        info.display_width,
        info.display_height
    );

    let mut coverage = Coverage::default();
    let mut host_done = false;
    let mut poll_failed = false;
    let mut iterations = 0u64;

    while !host_done && iterations < MAX_POLL_ITERATIONS {
        iterations += 1;

        let mut buffered: [Option<PointerEvent>; MAX_BATCH_EVENTS] = [None; MAX_BATCH_EVENTS];
        let mut buffered_len = 0usize;
        let poll_result = tablet.poll_once(|event| {
            if buffered_len < MAX_BATCH_EVENTS {
                buffered[buffered_len] = Some(event);
                buffered_len += 1;
            }
        });
        match poll_result {
            Ok(_) => {}
            Err(error) => {
                logln!("[virtio-input] POLL ERROR: {} ({:?})", error, error);
                poll_failed = true;
                break;
            }
        }

        // Print only after poll_once returned: by this point descriptors have
        // been recycled and the notify was issued, so host synchronization on
        // a serial packet never races a full virtqueue.
        let mut i = 0usize;
        while i < buffered_len {
            if let Some(event) = buffered[i] {
                coverage.observe(event);
            }
            i += 1;
        }

        if done_received() {
            host_done = true;
        }
    }

    if !host_done {
        logln!("[virtio-input] host DONE marker timed out");
        poll_failed = true;
    }

    let driver_stats = tablet.stats();
    let decoder_stats = tablet.decoder_stats();
    logln!(
        "[virtio-input] stats used_descriptors={} malformed_events={} notifications={} max_used_batch={} decoder_raw_events={} decoder_packets={} decoder_dropped={} decoder_ignored={}",
        driver_stats.used_descriptors,
        driver_stats.malformed_events,
        driver_stats.notifications,
        driver_stats.max_used_batch,
        decoder_stats.raw_events,
        decoder_stats.packets,
        decoder_stats.dropped,
        decoder_stats.ignored
    );

    let reused_across_queue =
        driver_stats.used_descriptors >= (QUEUE_SIZE as u64) * 4 && decoder_stats.raw_events >= 40;
    let corners_ok = coverage.saw_min_x
        && coverage.saw_max_x
        && coverage.saw_min_y
        && coverage.saw_max_y;
    let buttons_ok = coverage.saw_left_down
        && coverage.drag_moved
        && coverage.saw_left_up
        && coverage.saw_right_down
        && coverage.saw_right_up
        && coverage.saw_middle_down
        && coverage.saw_middle_up;
    let counters_ok = !poll_failed
        && driver_stats.malformed_events == 0
        && decoder_stats.dropped == 0
        && coverage.dropped_events == 0;
    let ok = reused_across_queue
        && corners_ok
        && coverage.saw_center
        && buttons_ok
        && coverage.saw_wheel
        && counters_ok
        && coverage.packets >= 24;

    logln!(
        "[virtio-input] checks reused={} corners={} center={} buttons={} wheel={} counters={} packets={}",
        reused_across_queue,
        corners_ok,
        coverage.saw_center,
        buttons_ok,
        coverage.saw_wheel,
        counters_ok,
        coverage.packets
    );

    let mut final_ok = ok;
    if let Err(error) = tablet.shutdown() {
        logln!("[virtio-input] SHUTDOWN ERROR: {} ({:?})", error, error);
        final_ok = false;
    }

    if final_ok && host_done {
        logln!("VIRTIO INPUT SELFTEST OK");
    } else {
        logln!(
            "VIRTIO INPUT SELFTEST FAILED (reused={} corners={} center={} buttons={} wheel={} counters={} packets={})",
            reused_across_queue,
            corners_ok,
            coverage.saw_center,
            buttons_ok,
            coverage.saw_wheel,
            counters_ok,
            coverage.packets
        );
    }
    shutdown()
}
