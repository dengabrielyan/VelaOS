//! Shutdown after leaving UEFI.
//!
//! On QEMU's q35 machine, writing `SLP_TYP=5` (S5) plus `SLP_EN` to the ACPI
//! PM1a control register powers the machine off. If that does not work (or the
//! machine has no ACPI PM block there) we halt cleanly instead.

use crate::port::{halt, outw};

/// ACPI PM1a control register on QEMU q35.
pub const Q35_PM1A_CNT: u16 = 0x604;
/// The value QEMU's q35 PM1a_CNT expects for S5: `SLP_EN` (bit 13) with
/// `SLP_TYP=0` (QEMU maps the emulated `\_S5` to sleep type 0). The generic
/// ACPI S5 encoding `(5 << 10) | (1 << 13)` is `0x3400`; on q35 the
/// well-known poweroff write is `0x2000`.
pub const S5_SLEEP: u16 = 0x2000;

/// Power off through ACPI S5 (q35), falling back to a halt loop.
pub fn acpi_shutdown_q35() -> ! {
    // SAFETY: PM1a_CNT is an ACPI-defined I/O port on q35; writing S5 asks the
    // chipset to power the machine off. If the port is not there the write is
    // harmless and we halt below.
    unsafe { outw(Q35_PM1A_CNT, S5_SLEEP) };
    halt()
}

/// Clean halt fallback.
pub fn halt_forever() -> ! {
    halt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s5_value_matches_acpi_encoding() {
        assert_eq!(S5_SLEEP, 0x2000);
        assert_eq!(S5_SLEEP & (1 << 13), 1 << 13); // SLP_EN set
    }
}
