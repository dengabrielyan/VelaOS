// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Local APIC / x2APIC / I/O APIC register definitions and IPI helpers.
//!
//! Pure encoding functions are host-tested. MMIO/MSR functions are real
//! ring-0 hardware operations and are only called by the future AP bring-up
//! adapter after it maps the APIC MMIO page and has a valid MADT topology.

use core::arch::asm;
use core::ptr;

pub const APIC_BASE_MSR: u32 = 0x0000_001B;
pub const APIC_BASE_BSP: u64 = 1 << 8;
pub const APIC_BASE_X2APIC: u64 = 1 << 10;
pub const APIC_BASE_ENABLE: u64 = 1 << 11;
pub const APIC_BASE_ADDR_MASK: u64 = 0x000F_FFFF_F000;
pub const XAPIC_DEFAULT_BASE: u64 = 0xFEE0_0000;

pub const LAPIC_ID: u32 = 0x020;
pub const LAPIC_VERSION: u32 = 0x030;
pub const LAPIC_TPR: u32 = 0x080;
pub const LAPIC_EOI: u32 = 0x0B0;
pub const LAPIC_SVR: u32 = 0x0F0;
pub const LAPIC_ESR: u32 = 0x280;
pub const LAPIC_ICR_LOW: u32 = 0x300;
pub const LAPIC_ICR_HIGH: u32 = 0x310;
pub const LAPIC_LVT_TIMER: u32 = 0x320;
pub const LAPIC_LVT_LINT0: u32 = 0x350;
pub const LAPIC_LVT_LINT1: u32 = 0x360;
pub const LAPIC_LVT_ERROR: u32 = 0x370;
pub const LAPIC_TIMER_INIT: u32 = 0x380;
pub const LAPIC_TIMER_CURRENT: u32 = 0x390;
pub const LAPIC_TIMER_DIV: u32 = 0x3E0;

pub const XAPIC_ICR_PENDING: u32 = 1 << 12;
pub const XAPIC_ICR_ASSERT: u32 = 1 << 14;
pub const XAPIC_ICR_LEVEL_TRIGGER: u32 = 1 << 15;
pub const XAPIC_ICR_DELIVERY_INIT: u32 = 0x0000_0500;
pub const XAPIC_ICR_DELIVERY_STARTUP: u32 = 0x0000_0600;
pub const XAPIC_ICR_DELIVERY_FIXED: u32 = 0x0000_0000;
pub const XAPIC_ICR_DELIVERY_NMI: u32 = 0x0000_0400;

pub const XAPIC_SVR_ENABLE: u32 = 0x100;
pub const XAPIC_SVR_FOCUS_DISABLE: u32 = 0x200;

pub const X2APIC_MSR_ID: u32 = 0x802;
pub const X2APIC_MSR_TPR: u32 = 0x808;
pub const X2APIC_MSR_EOI: u32 = 0x80B;
pub const X2APIC_MSR_SVR: u32 = 0x80F;
pub const X2APIC_MSR_ESR: u32 = 0x828;
pub const X2APIC_MSR_ICR: u32 = 0x830;
pub const X2APIC_MSR_LVT_TIMER: u32 = 0x832;
pub const X2APIC_MSR_LVT_LINT0: u32 = 0x835;
pub const X2APIC_MSR_LVT_LINT1: u32 = 0x836;
pub const X2APIC_MSR_LVT_ERROR: u32 = 0x837;
pub const X2APIC_MSR_TIMER_INIT: u32 = 0x838;
pub const X2APIC_MSR_TIMER_CURRENT: u32 = 0x839;
pub const X2APIC_MSR_TIMER_DIV: u32 = 0x83E;
pub const X2APIC_MSR_SELF_IPI: u32 = 0x83F;

pub const LAPIC_LVT_MASKED: u32 = 1 << 16;
pub const LAPIC_LVT_TIMER_PERIODIC: u32 = 1 << 17;
pub const LAPIC_TIMER_DIV_1: u32 = 0b1011;
pub const LAPIC_TIMER_DIV_2: u32 = 0b0000;
pub const LAPIC_TIMER_DIV_4: u32 = 0b0001;
pub const LAPIC_TIMER_DIV_8: u32 = 0b0010;
pub const LAPIC_TIMER_DIV_16: u32 = 0b0011;
pub const LAPIC_TIMER_DIV_32: u32 = 0b1000;
pub const LAPIC_TIMER_DIV_64: u32 = 0b1001;
pub const LAPIC_TIMER_DIV_128: u32 = 0b1010;

pub const IOAPIC_REGSEL: u32 = 0x00;
pub const IOAPIC_IOWIN: u32 = 0x10;
pub const IOAPIC_ID_REG: u32 = 0x00;
pub const IOAPIC_VER_REG: u32 = 0x01;
pub const IOAPIC_REDTBL_BASE: u32 = 0x10;
pub const IOAPIC_REDIR_MASKED: u64 = 1 << 16;
pub const IOAPIC_REDIR_LEVEL: u64 = 1 << 15;
pub const IOAPIC_REDIR_ACTIVE_LOW: u64 = 1 << 13;

/// Hardware operation failed or the supplied id/mode is invalid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApicError {
    InvalidApicId,
    InvalidVector,
    InvalidPage,
    Timeout,
    UnsupportedMode,
    UnalignedMmio,
    InvalidGsi,
    InvalidTimerDivide,
}

/// LAPIC timer operation mode (TSC-deadline mode is not enabled here).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerMode {
    OneShot,
    Periodic,
}

impl TimerMode {
    const fn bits(self) -> u32 {
        match self {
            Self::OneShot => 0,
            Self::Periodic => LAPIC_LVT_TIMER_PERIODIC,
        }
    }
}

/// Encode the LAPIC LVT timer register (vector, mode and mask bit).
pub fn encode_lvt_timer(vector: u8, mode: TimerMode, masked: bool) -> Result<u32, ApicError> {
    if vector < 16 {
        return Err(ApicError::InvalidVector);
    }
    let mut value = u32::from(vector) | mode.bits();
    if masked {
        value |= LAPIC_LVT_MASKED;
    }
    Ok(value)
}

/// Encode the architectural LAPIC timer divide configuration values.
pub const fn timer_divide_bits(divide: u32) -> Result<u32, ApicError> {
    match divide {
        1 => Ok(LAPIC_TIMER_DIV_1),
        2 => Ok(LAPIC_TIMER_DIV_2),
        4 => Ok(LAPIC_TIMER_DIV_4),
        8 => Ok(LAPIC_TIMER_DIV_8),
        16 => Ok(LAPIC_TIMER_DIV_16),
        32 => Ok(LAPIC_TIMER_DIV_32),
        64 => Ok(LAPIC_TIMER_DIV_64),
        128 => Ok(LAPIC_TIMER_DIV_128),
        _ => Err(ApicError::InvalidTimerDivide),
    }
}

/// CPUID leaf 1 ECX[21] advertises x2APIC support.
pub fn x2apic_supported() -> bool {
    // SAFETY: CPUID is available in ring 0/ring 3 on x86_64.
    let leaf = unsafe { core::arch::x86_64::__cpuid(1) };
    leaf.ecx & (1 << 21) != 0
}

/// Initial APIC id from CPUID leaf 1 EBX[31:24].
pub fn initial_apic_id() -> u32 {
    // SAFETY: CPUID is available on x86_64.
    let leaf = unsafe { core::arch::x86_64::__cpuid(1) };
    leaf.ebx >> 24
}

/// 32-bit x2APIC id from CPUID leaf 0xB/0x1F when available.
pub fn x2apic_id() -> Option<u32> {
    // SAFETY: CPUID leaf queries are safe; unsupported leaves return zeros.
    let max_basic = unsafe { core::arch::x86_64::__cpuid(0) }.eax;
    if max_basic >= 0x1F {
        let leaf = unsafe { core::arch::x86_64::__cpuid_count(0x1F, 0) };
        if leaf.ebx != 0 {
            return Some(leaf.edx);
        }
    }
    if max_basic >= 0x0B {
        let leaf = unsafe { core::arch::x86_64::__cpuid_count(0x0B, 0) };
        if leaf.ebx != 0 {
            return Some(leaf.edx);
        }
    }
    None
}

/// Best available id of the current local APIC.
pub fn current_apic_id() -> u32 {
    if x2apic_supported() {
        if let Some(id) = x2apic_id() {
            return id;
        }
    }
    initial_apic_id()
}

/// IPI delivery class accepted by [`encode_xapic_icr_low`] and x2APIC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IpiMode {
    Fixed,
    InitAssert,
    InitDeassert,
    Startup,
    Nmi,
}

impl IpiMode {
    const fn delivery_bits(self) -> u32 {
        match self {
            Self::Fixed => XAPIC_ICR_DELIVERY_FIXED,
            Self::Startup => XAPIC_ICR_DELIVERY_STARTUP,
            Self::Nmi => XAPIC_ICR_DELIVERY_NMI,
            Self::InitAssert | Self::InitDeassert => XAPIC_ICR_DELIVERY_INIT,
        }
    }

    const fn assert_level(self) -> bool {
        matches!(self, Self::InitAssert)
    }
}

/// Pure xAPIC ICR-low composition (destination lives in ICR-high).
pub fn encode_xapic_icr_low(_destination: u8, mode: IpiMode, vector: u8) -> u32 {
    let vector_bits = match mode {
        IpiMode::Fixed | IpiMode::Startup => u32::from(vector),
        IpiMode::InitAssert | IpiMode::InitDeassert | IpiMode::Nmi => 0,
    };
    let mut low = mode.delivery_bits() | vector_bits;
    if mode.assert_level() {
        low |= XAPIC_ICR_ASSERT;
    }
    // INIT is a level-triggered delivery mode.  Assert and deassert both
    // carry Trigger Mode=level; omitting bit 15 makes QEMU treat the sequence
    // as a malformed edge INIT and can leave/reset the AP unexpectedly.
    if matches!(mode, IpiMode::InitAssert | IpiMode::InitDeassert) {
        low |= XAPIC_ICR_LEVEL_TRIGGER;
    }
    // Destination field is bits 24..31 for xAPIC ICR-low on older chips; the
    // canonical 32-bit ICR-low stores destination in ICR-high bits 24..31,
    // so keep it in the high word and only encode flags/vector here.
    low
}

/// Pure xAPIC ICR-high composition (8-bit physical destination).
pub const fn encode_xapic_icr_high(destination: u8) -> u32 {
    (destination as u32) << 24
}

/// Pure x2APIC ICR MSR composition (32-bit destination in bits 32..63).
pub fn encode_x2apic_icr(destination: u32, mode: IpiMode, vector: u8) -> u64 {
    let low = encode_xapic_icr_low(destination as u8, mode, vector) as u64;
    ((destination as u64) << 32) | low
}

/// Physical address → SIPI vector for a page below 1 MiB.
pub fn startup_vector(page_address: u64) -> Result<u8, ApicError> {
    if page_address == 0 || page_address % 4096 != 0 || page_address >= 0x10_0000 {
        return Err(ApicError::InvalidPage);
    }
    let vector = page_address >> 12;
    if vector == 0 || vector > 0xFF {
        return Err(ApicError::InvalidPage);
    }
    Ok(vector as u8)
}

/// Encode one I/O APIC redirection-table entry (physical destination mode,
/// fixed delivery).
pub const fn encode_ioapic_redirection(
    vector: u8,
    destination_apic_id: u8,
    masked: bool,
    level_triggered: bool,
    active_low: bool,
) -> u64 {
    let mut entry = vector as u64;
    if active_low {
        entry |= IOAPIC_REDIR_ACTIVE_LOW;
    }
    if level_triggered {
        entry |= IOAPIC_REDIR_LEVEL;
    }
    if masked {
        entry |= IOAPIC_REDIR_MASKED;
    }
    entry |= (destination_apic_id as u64) << 56;
    entry
}

/// Read an architectural MSR. Ring 0 and a valid MSR required.
pub unsafe fn read_msr(msr: u32) -> u64 {
    let low: u32;
    let high: u32;
    // SAFETY: forwarded to the caller.
    unsafe {
        asm!(
            "rdmsr",
            in("ecx") msr,
            out("eax") low,
            out("edx") high,
            options(nomem, nostack, preserves_flags)
        );
    }
    ((high as u64) << 32) | low as u64
}

/// Write an architectural MSR. Ring 0 and a valid writable MSR required.
pub unsafe fn write_msr(msr: u32, value: u64) {
    // SAFETY: forwarded to the caller.
    unsafe {
        asm!(
            "wrmsr",
            in("ecx") msr,
            in("eax") value as u32,
            in("edx") (value >> 32) as u32,
            options(nomem, nostack, preserves_flags)
        );
    }
}

/// Read `IA32_APIC_BASE` and decode mode + MMIO base.
pub unsafe fn apic_base() -> (bool, u64) {
    // SAFETY: ring-0 MSR read.
    let value = unsafe { read_msr(APIC_BASE_MSR) };
    let x2apic = value & APIC_BASE_X2APIC != 0;
    let base = value & APIC_BASE_ADDR_MASK;
    (x2apic, if base == 0 { XAPIC_DEFAULT_BASE } else { base })
}

/// Enable xAPIC or switch to x2APIC while preserving BSP/enable bits.
///
/// # Safety
/// Ring 0; a caller switching to x2APIC must have mapped/valid x2APIC MSR
/// support and must not keep xAPIC MMIO accesses afterwards.
pub unsafe fn set_apic_x2apic(enable: bool) -> Result<(), ApicError> {
    // SAFETY: ring-0 MSR read/write.
    let mut value = unsafe { read_msr(APIC_BASE_MSR) };
    value |= APIC_BASE_ENABLE;
    if enable {
        value |= APIC_BASE_X2APIC;
    } else {
        value &= !APIC_BASE_X2APIC;
    }
    // SAFETY: caller guarantees architectural validity.
    unsafe { write_msr(APIC_BASE_MSR, value) };
    Ok(())
}

/// Ensure the legacy xAPIC MMIO interface is enabled and return its base.
///
/// # Safety
/// Ring 0; interrupts should be disabled while changing IA32_APIC_BASE.
pub unsafe fn enable_xapic_base() -> Result<u64, ApicError> {
    // SAFETY: ring-0 MSR access forwarded from caller.
    let mut value = unsafe { read_msr(APIC_BASE_MSR) };
    value |= APIC_BASE_ENABLE;
    value &= !APIC_BASE_X2APIC;
    // SAFETY: ring-0 MSR write; xAPIC is selected.
    unsafe { write_msr(APIC_BASE_MSR, value) };
    let base = value & APIC_BASE_ADDR_MASK;
    Ok(if base == 0 { XAPIC_DEFAULT_BASE } else { base })
}

/// MMIO-mapped xAPIC local APIC.
#[derive(Clone, Copy, Debug)]
pub struct XApic {
    base: u64,
}

impl XApic {
    pub fn new(base: u64) -> Result<Self, ApicError> {
        if base == 0 || base % 4096 != 0 {
            return Err(ApicError::UnalignedMmio);
        }
        Ok(Self { base })
    }

    pub fn base(&self) -> u64 {
        self.base
    }

    pub fn read(&self, offset: u32) -> u32 {
        // SAFETY: caller maps the local APIC page uncached supervisor-only.
        unsafe { ptr::read_volatile((self.base + u64::from(offset)) as *const u32) }
    }

    pub fn write(&self, offset: u32, value: u32) {
        // SAFETY: same as `read`.
        unsafe { ptr::write_volatile((self.base + u64::from(offset)) as *mut u32, value) }
    }

    pub fn id(&self) -> u32 {
        self.read(LAPIC_ID) >> 24
    }

    pub fn version(&self) -> u32 {
        self.read(LAPIC_VERSION) & 0xFF
    }

    pub fn enable(&self, spurious_vector: u8) -> Result<(), ApicError> {
        if spurious_vector < 16 {
            return Err(ApicError::InvalidVector);
        }
        // Software-enable bit + spurious vector; focus processor disabled.
        self.write(
            LAPIC_SVR,
            XAPIC_SVR_ENABLE | XAPIC_SVR_FOCUS_DISABLE | u32::from(spurious_vector),
        );
        self.write(LAPIC_TPR, 0);
        Ok(())
    }

    /// Program and start the LAPIC timer on this xAPIC.
    pub fn start_timer(
        &self,
        vector: u8,
        divide: u32,
        mode: TimerMode,
        initial_count: u32,
    ) -> Result<(), ApicError> {
        let lvt = encode_lvt_timer(vector, mode, false)?;
        let divide_bits = timer_divide_bits(divide)?;
        self.write(LAPIC_TIMER_DIV, divide_bits);
        self.write(LAPIC_LVT_TIMER, lvt);
        self.write(LAPIC_TIMER_INIT, initial_count);
        Ok(())
    }

    /// Stop and mask this CPU's LAPIC timer.
    pub fn stop_timer(&self) {
        self.write(LAPIC_TIMER_INIT, 0);
        let lvt = self.read(LAPIC_LVT_TIMER) | LAPIC_LVT_MASKED;
        self.write(LAPIC_LVT_TIMER, lvt);
    }

    pub fn timer_current(&self) -> u32 {
        self.read(LAPIC_TIMER_CURRENT)
    }

    pub fn eoi(&self) {
        self.write(LAPIC_EOI, 0);
    }

    /// Send one IPI and wait for the delivery-pending bit to clear.
    pub fn send_ipi(&self, destination: u32, mode: IpiMode, vector: u8) -> Result<(), ApicError> {
        if destination > 0xFF {
            return Err(ApicError::InvalidApicId);
        }
        let valid_vector = match mode {
            IpiMode::Fixed => vector >= 16,
            // NMI, INIT and INIT-deassert ignore the vector field; SIPI
            // requires a non-zero 8-bit page vector.
            IpiMode::Nmi => true,
            IpiMode::Startup => vector >= 1,
            IpiMode::InitAssert | IpiMode::InitDeassert => true,
        };
        if !valid_vector {
            return Err(ApicError::InvalidVector);
        }
        self.write(LAPIC_ICR_HIGH, encode_xapic_icr_high(destination as u8));
        self.write(
            LAPIC_ICR_LOW,
            encode_xapic_icr_low(destination as u8, mode, vector),
        );
        for _ in 0..1_000_000u32 {
            if self.read(LAPIC_ICR_LOW) & XAPIC_ICR_PENDING == 0 {
                return Ok(());
            }
            core::hint::spin_loop();
        }
        Err(ApicError::Timeout)
    }
}

/// x2APIC MSR interface (32-bit APIC IDs; MSR ICR has no pending bit).
#[derive(Clone, Copy, Debug)]
pub struct X2Apic {
    _private: (),
}

impl X2Apic {
    /// # Safety
    /// The CPU must have x2APIC enabled in `IA32_APIC_BASE`.
    pub unsafe fn new() -> Self {
        Self { _private: () }
    }

    pub fn id(&self) -> u32 {
        // SAFETY: x2APIC enabled by the constructor contract.
        unsafe { read_msr(X2APIC_MSR_ID) as u32 }
    }

    /// Read one x2APIC register MSR.
    pub fn read_reg(&self, msr: u32) -> u64 {
        // SAFETY: x2APIC enabled by constructor contract.
        unsafe { read_msr(msr) }
    }

    /// Write one x2APIC register MSR.
    pub fn write_reg(&self, msr: u32, value: u64) {
        // SAFETY: x2APIC enabled by constructor contract.
        unsafe { write_msr(msr, value) };
    }

    /// Enable the x2APIC and set the spurious interrupt vector.
    pub fn enable(&self, spurious_vector: u8) -> Result<(), ApicError> {
        if spurious_vector < 16 {
            return Err(ApicError::InvalidVector);
        }
        self.write_reg(
            X2APIC_MSR_SVR,
            u64::from(XAPIC_SVR_ENABLE | XAPIC_SVR_FOCUS_DISABLE | u32::from(spurious_vector)),
        );
        self.write_reg(X2APIC_MSR_TPR, 0);
        Ok(())
    }

    pub fn start_timer(
        &self,
        vector: u8,
        divide: u32,
        mode: TimerMode,
        initial_count: u32,
    ) -> Result<(), ApicError> {
        let lvt = encode_lvt_timer(vector, mode, false)?;
        let divide_bits = timer_divide_bits(divide)?;
        self.write_reg(X2APIC_MSR_TIMER_DIV, u64::from(divide_bits));
        self.write_reg(X2APIC_MSR_LVT_TIMER, u64::from(lvt));
        self.write_reg(X2APIC_MSR_TIMER_INIT, u64::from(initial_count));
        Ok(())
    }

    pub fn stop_timer(&self) {
        self.write_reg(X2APIC_MSR_TIMER_INIT, 0);
        let lvt = (self.read_reg(X2APIC_MSR_LVT_TIMER) as u32) | LAPIC_LVT_MASKED;
        self.write_reg(X2APIC_MSR_LVT_TIMER, u64::from(lvt));
    }

    pub fn timer_current(&self) -> u32 {
        self.read_reg(X2APIC_MSR_TIMER_CURRENT) as u32
    }

    pub fn eoi(&self) {
        // SAFETY: x2APIC enabled.
        unsafe { write_msr(X2APIC_MSR_EOI, 0) };
    }

    pub fn send_ipi(&self, destination: u32, mode: IpiMode, vector: u8) -> Result<(), ApicError> {
        let valid_vector = match mode {
            IpiMode::Fixed => vector >= 16,
            IpiMode::Nmi => true,
            IpiMode::Startup => vector >= 1,
            IpiMode::InitAssert | IpiMode::InitDeassert => true,
        };
        if !valid_vector {
            return Err(ApicError::InvalidVector);
        }
        // SAFETY: x2APIC enabled; ICR MSR performs the IPI.
        unsafe { write_msr(X2APIC_MSR_ICR, encode_x2apic_icr(destination, mode, vector)) };
        Ok(())
    }
}

/// Unified local-APIC handle selected from CPUID/IA32_APIC_BASE.
#[derive(Clone, Copy, Debug)]
pub enum LocalApic {
    XApic(XApic),
    X2Apic(X2Apic),
}

impl LocalApic {
    /// Bring up this CPU's local APIC, selecting x2APIC when advertised.
    ///
    /// # Safety
    /// Ring 0, interrupts disabled, APIC MMIO (xAPIC) or x2APIC MSR support
    /// available; must be called once per logical CPU.
    pub unsafe fn init(spurious_vector: u8) -> Result<Self, ApicError> {
        if spurious_vector < 16 {
            return Err(ApicError::InvalidVector);
        }
        if x2apic_supported() {
            // SAFETY: CPUID advertised x2APIC; caller is ring 0.
            unsafe { set_apic_x2apic(true)? };
            // SAFETY: x2APIC is now enabled in IA32_APIC_BASE.
            let apic = unsafe { X2Apic::new() };
            apic.enable(spurious_vector)?;
            return Ok(Self::X2Apic(apic));
        }
        let (x2_active, _) = unsafe { apic_base() };
        if x2_active {
            return Err(ApicError::UnsupportedMode);
        }
        // SAFETY: ring 0 and Intel xAPIC mode selected.
        let base = unsafe { enable_xapic_base()? };
        let apic = XApic::new(base)?;
        apic.enable(spurious_vector)?;
        // Keep legacy 8259 IRQs routable through LINT0 while the BSP PIT/PIC
        // path remains active for the first multicore slice.
        apic.write(LAPIC_LVT_LINT0, 0x0000_0700);
        Ok(Self::XApic(apic))
    }

    /// Bring up this CPU explicitly in legacy xAPIC MMIO mode, keeping the
    /// legacy PIC/PIT path intact for the first multicore slice.
    ///
    /// # Safety
    /// Ring 0, interrupts disabled, the xAPIC MMIO page must be mapped
    /// supervisor-only with caching disabled.
    pub unsafe fn init_xapic(spurious_vector: u8) -> Result<Self, ApicError> {
        if spurious_vector < 16 {
            return Err(ApicError::InvalidVector);
        }
        // SAFETY: ring 0; caller mapped/permits the xAPIC MMIO page.
        let base = unsafe { enable_xapic_base()? };
        let apic = XApic::new(base)?;
        apic.enable(spurious_vector)?;
        apic.write(LAPIC_LVT_LINT0, 0x0000_0700);
        Ok(Self::XApic(apic))
    }

    pub fn id(&self) -> u32 {
        match self {
            Self::XApic(apic) => apic.id(),
            Self::X2Apic(apic) => apic.id(),
        }
    }

    pub fn eoi(&self) {
        match self {
            Self::XApic(apic) => apic.eoi(),
            Self::X2Apic(apic) => apic.eoi(),
        }
    }

    pub fn send_ipi(&self, destination: u32, mode: IpiMode, vector: u8) -> Result<(), ApicError> {
        match self {
            Self::XApic(apic) => apic.send_ipi(destination, mode, vector),
            Self::X2Apic(apic) => apic.send_ipi(destination, mode, vector),
        }
    }

    pub fn start_timer(
        &self,
        vector: u8,
        divide: u32,
        mode: TimerMode,
        initial_count: u32,
    ) -> Result<(), ApicError> {
        match self {
            Self::XApic(apic) => apic.start_timer(vector, divide, mode, initial_count),
            Self::X2Apic(apic) => apic.start_timer(vector, divide, mode, initial_count),
        }
    }

    pub fn stop_timer(&self) {
        match self {
            Self::XApic(apic) => apic.stop_timer(),
            Self::X2Apic(apic) => apic.stop_timer(),
        }
    }

    pub fn timer_current(&self) -> u32 {
        match self {
            Self::XApic(apic) => apic.timer_current(),
            Self::X2Apic(apic) => apic.timer_current(),
        }
    }
}

/// Memory-mapped I/O APIC controller.
#[derive(Clone, Copy, Debug)]
pub struct IoApic {
    base: u64,
    gsi_base: u32,
}

impl IoApic {
    pub fn new(base: u64) -> Result<Self, ApicError> {
        if base == 0 || base % 4096 != 0 {
            return Err(ApicError::UnalignedMmio);
        }
        Ok(Self { base, gsi_base: 0 })
    }

    /// Create an I/O APIC with its MADT global-system-interrupt base.
    pub fn new_with_gsi_base(base: u64, gsi_base: u32) -> Result<Self, ApicError> {
        if base == 0 || base % 4096 != 0 {
            return Err(ApicError::UnalignedMmio);
        }
        Ok(Self { base, gsi_base })
    }

    pub fn gsi_base(&self) -> u32 {
        self.gsi_base
    }

    fn read_reg(&self, reg: u32) -> u32 {
        // SAFETY: caller maps the I/O APIC MMIO region supervisor-only.
        unsafe {
            ptr::write_volatile((self.base + u64::from(IOAPIC_REGSEL)) as *mut u32, reg);
            ptr::read_volatile((self.base + u64::from(IOAPIC_IOWIN)) as *const u32)
        }
    }

    fn write_reg(&self, reg: u32, value: u32) {
        // SAFETY: same as `read_reg`.
        unsafe {
            ptr::write_volatile((self.base + u64::from(IOAPIC_REGSEL)) as *mut u32, reg);
            ptr::write_volatile((self.base + u64::from(IOAPIC_IOWIN)) as *mut u32, value);
        }
    }

    pub fn id(&self) -> u8 {
        (self.read_reg(IOAPIC_ID_REG) >> 24) as u8
    }

    pub fn max_redirection_entry(&self) -> u8 {
        ((self.read_reg(IOAPIC_VER_REG) >> 16) & 0xFF) as u8
    }

    pub fn write_redirection(&self, gsi_offset: u8, entry: u64) {
        let reg = IOAPIC_REDTBL_BASE + u32::from(gsi_offset) * 2;
        self.write_reg(reg, entry as u32);
        self.write_reg(reg + 1, (entry >> 32) as u32);
    }

    fn gsi_offset(&self, gsi: u32) -> Result<u8, ApicError> {
        let offset = gsi.checked_sub(self.gsi_base).ok_or(ApicError::InvalidGsi)?;
        if offset > u32::from(self.max_redirection_entry()) {
            return Err(ApicError::InvalidGsi);
        }
        Ok(offset as u8)
    }

    /// Program one GSI redirection entry with fixed-delivery flags.
    pub fn route_gsi(
        &self,
        gsi: u32,
        vector: u8,
        destination_apic_id: u8,
        masked: bool,
        level_triggered: bool,
        active_low: bool,
    ) -> Result<(), ApicError> {
        if vector < 16 {
            return Err(ApicError::InvalidVector);
        }
        let offset = self.gsi_offset(gsi)?;
        let entry = encode_ioapic_redirection(
            vector,
            destination_apic_id,
            masked,
            level_triggered,
            active_low,
        );
        self.write_redirection(offset, entry);
        Ok(())
    }

    pub fn redirection(&self, gsi: u32) -> Result<u64, ApicError> {
        let offset = self.gsi_offset(gsi)?;
        let reg = IOAPIC_REDTBL_BASE + u32::from(offset) * 2;
        let low = self.read_reg(reg);
        let high = self.read_reg(reg + 1);
        Ok((u64::from(high) << 32) | u64::from(low))
    }

    /// Mask or unmask a GSI while preserving its vector/destination flags.
    pub fn set_gsi_mask(&self, gsi: u32, masked: bool) -> Result<(), ApicError> {
        let offset = self.gsi_offset(gsi)?;
        let reg = IOAPIC_REDTBL_BASE + u32::from(offset) * 2;
        let low = self.read_reg(reg);
        let entry = if masked {
            low | IOAPIC_REDIR_MASKED as u32
        } else {
            low & !(IOAPIC_REDIR_MASKED as u32)
        };
        self.write_reg(reg, entry);
        Ok(())
    }

    pub fn mask_all(&self) {
        for entry in 0..=self.max_redirection_entry() {
            let reg = IOAPIC_REDTBL_BASE + u32::from(entry) * 2;
            let low = self.read_reg(reg) | IOAPIC_REDIR_MASKED as u32;
            self.write_reg(reg, low);
        }
    }
}
