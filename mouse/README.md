# rustos-mouse - PS/2 mouse driver with IRQ12

`no_std`, zero-external-crate PS/2 mouse driver for RustOS, plus a UEFI
selftest that proves events arrive through IRQ12 in QEMU + OVMF. Stable Rust
1.98.1, target `x86_64-unknown-uefi`.

## Layout

```
src/
  i8042.rs   i8042/aux bring-up, IntelliMouse probe, ACK/resend/NAK handling
  parser.rs  3/4-byte packet state machine and MouseEvent decoding
  irq.rs     IRQ12 stub, IDT gate patch, 8259 EOI, lock-free event ring
  ring.rs    single-producer/single-consumer event queue
  port.rs    inb/outb
selftest/
  src/main.rs   UEFI app: rustos-cpu init, gate 44 patch, IRQ12 proof
  src/uefi.rs   minimal UEFI ABI
  drive_qemu.py QEMU monitor driver and serial-log verifier
run.sh          host tests + UEFI check + QEMU selftest
```

## API

### Controller / device

```rust
pub unsafe fn init() -> Result<MouseMode, MouseError>
pub fn init_with(io: &mut impl I8042) -> Result<MouseMode, MouseError>

pub enum MouseMode { ThreeByte, FourByte }
pub enum MouseError {
    ControllerTimeout, DeviceTimeout, UnexpectedResponse(u8),
    RetryLimitExceeded, InvalidIdt,
}

pub trait I8042 {
    fn read_status(&mut self) -> u8;
    fn read_data(&mut self) -> u8;
    fn write_data(&mut self, value: u8);
    fn write_command(&mut self, value: u8);
}
```

`init` performs:

1. disable keyboard and auxiliary ports, flush the output buffer;
2. read the controller config byte and write it back with IRQ12 set and both
   clock-disable bits cleared (`configure_irq12`);
3. re-enable both ports;
4. reset the auxiliary device (`0xFF`; ACK, BAT `0xAA`, device ID);
5. set defaults (`0xF6`);
6. IntelliMouse magic sample rates `200, 100, 80`, then `GET_ID (0xF2)`:
   ID 3 or 4 selects 4-byte wheel packets, anything else keeps 3-byte mode;
7. 1:1 scaling (`0xE6`) and enable data reporting (`0xF4`).

Every device command is bounded: `0xFA` is success, `0xFE` (resend) and
`0xFC` (NAK/error) are retried at most four times, and all waits have a poll
limit. A failed IntelliMouse probe is non-fatal and falls back to 3-byte mode.

### Parser

```rust
pub struct MouseEvent {
    pub dx: i32,
    pub dy: i32,
    pub buttons: MouseButtons,
    pub wheel: i8,
}
pub struct MouseButtons { pub left: bool, pub right: bool, pub middle: bool }

pub struct MouseParser;
impl MouseParser {
    pub const fn new(mode: MouseMode) -> Self;
    pub fn feed(&mut self, byte: u8) -> Option<MouseEvent>;
    pub fn set_mode(&mut self, mode: MouseMode);
    pub fn resync(&mut self);
    // mode(), is_idle(), resyncs()
}
```

`dx`/`dy` are signed PS/2 deltas: **positive X is right, positive Y is up**
(a screen-coordinate consumer negates `dy`). The first packet byte must have
bit 3 set; a byte that cannot start a packet is discarded and counted. Sign
bits in the flags byte extend the 8-bit movement fields. Overflow flags clamp
to -255..=255. The fourth byte's low nibble is sign-extended as the wheel
delta; its upper nibble (extra buttons) is ignored.

### IRQ12

```rust
pub unsafe fn install_irq12_handler(
    idt_base: *mut IdtEntry,
    pic: &'static dyn PicControl,
) -> Result<(), MouseError>;
pub unsafe fn unmask_irq12();
pub unsafe fn mask_irq12();
pub unsafe fn set_packet_mode(mode: MouseMode);
pub fn pop_event() -> Option<MouseEvent>;
pub fn irq_count() -> u64;
pub fn stats() -> MouseStats;

pub trait PicControl: Sync {
    unsafe fn unmask(&self, irq: u8);
    unsafe fn eoi(&self, irq: u8);
}
pub static LEGACY_PIC: LegacyPic;
```

`install_irq12_handler` writes exactly one 16-byte gate (vector 44) in the
host's existing IDT. It does not create a GDT or IDT. The stub saves
`RAX, RCX, RDX, RSI, RDI, R8-R11, RBP`, clears DF, aligns the stack, reserves
the Microsoft x64 shadow space, calls the Rust handler, restores every saved
register and executes `iretq` (the CPU's saved RFLAGS restore DF).

The Rust handler drains `0x60` while `0x64` bit 0 (output full) is set,
routes auxiliary bytes to the parser, queues completed events in a 64-slot
SPSC ring, counts keyboard bytes as unexpected, and sends EOI to the slave
8259 first, then the master. `pop_event` is lock-free on the consumer side.

## Build and test

```sh
cd outputs/rustos/mouse
cargo test                                   # 17 host tests
cargo check --target x86_64-unknown-uefi
./run.sh                                     # all three, including QEMU
```

`./run.sh` builds the selftest, stages it as `EFI/BOOT/BOOTX64.EFI` on a FAT
directory, and runs the QEMU driver. The driver's exact QEMU invocation is:

```sh
qemu-system-x86_64 -machine q35 -m 256M -bios /usr/share/ovmf/OVMF.fd \
  -drive format=raw,file=fat:rw:selftest/esp,if=ide,index=0 -net none \
  -display none \
  -serial unix:/tmp/rustos-mouse-serial-<pid>.sock,server,nowait \
  -monitor unix:/tmp/rustos-mouse-monitor-<pid>.sock,server,nowait \
  -no-reboot
```

After `[mouse] IRQ12 ready` the driver sends:

```
mouse_move 40 -20
mouse_button 1
mouse_move 15 25
mouse_button 0
mouse_move -10 5
```

and requires at least four decoded events, non-zero movement, a left-button
event, IRQ12 count > 0, and `MOUSE IRQ12 SELFTEST OK`.

## Observed serial output

From `artifacts/serial.log` (OVMF's ANSI screen-control prefix and boot
messages omitted):

```
[mouse-selftest] rustos-mouse IRQ12 selftest
[mouse-selftest] exiting Boot Services
[mouse-selftest] ExitBootServices: done
[mouse-selftest] installing GDT/TSS/IDT/PIC/PIT
[mouse] patched IDT vector 44 at 0xe6ff150
[mouse] i8042 aux ready, packets: 4-byte (wheel)
[mouse] IRQ12 ready
[mouse] event #1 dx=40 dy=20 wheel=0 left=false right=false middle=false irqs=3
[mouse] event #2 dx=0 dy=0 wheel=0 left=true right=false middle=false irqs=5
[mouse] event #3 dx=15 dy=-25 wheel=0 left=true right=false middle=false irqs=7
[mouse] event #4 dx=0 dy=0 wheel=0 left=false right=false middle=false irqs=9
[mouse] event #5 dx=-10 dy=-5 wheel=0 left=false right=false middle=false irqs=11
[mouse] irqs=11 bytes=20 events=5 dropped=0 unexpected=0 spurious=6
MOUSE IRQ12 SELFTEST OK
[mouse-selftest] shutdown: ACPI S5 (port 0x604)
```

The IRQ count (11) and five decoded packets prove the events were delivered
by IRQ12, not by polling. QEMU exited with status 0 after the ACPI S5 write.
The six "spurious" entries are IRQ12 entries that found the i8042 output
buffer already empty; the real data IRQs still drained all 20 bytes.

## Verified

- Host: 17 unit tests pass (`cargo test`).
- UEFI target: `cargo check --target x86_64-unknown-uefi` passes.
- QEMU + OVMF: i8042 aux bring-up negotiated 4-byte wheel packets; IRQ12
  handler decoded 5 events (movement, left press, movement with press,
  release, movement); IRQ12 count 11; ACPI poweroff; QEMU exit 0.

## Limitations / not verified

- Legacy i8042 + 8259 only. No USB HID, no PCI/APIC/MSI, no hotplug.
- Single core. The ring is SPSC and the parser is IRQ-exclusive.
- The IRQ stub preserves integer caller-clobbered registers, not XMM/FPU
  state. The handler is integer-only; a kernel that uses SSE in handlers
  must save/restore FPU state (or use `fxsave`).
- IntelliMouse detection assumes the standard magic sample-rate sequence.
  Non-IntelliMouse devices stay in 3-byte mode; the wheel is only present in
  4-byte mode.
- The fourth byte is treated as a signed low nibble; devices that use a full
  signed byte for the wheel still decode the same way for -8..=7.
- Keyboard bytes sharing the i8042 are discarded and counted as unexpected;
  a combined keyboard+mouse driver should route them to the keyboard first.
- No polling helper is integrated: IRQ12 is the only transport. `MouseParser`
  can still be fed manually by a platform that polls the controller.
- No suspend/resume, reconnect or device re-initialisation after a reset.
- `init` is `unsafe` because it performs privileged port I/O; ring 0 and a
  legacy i8042 are required.
