use core::fmt;

/// Explicit, allocation-free driver error.
///
/// Drivers map their private error types into these variants at the contract
/// boundary. `Unsupported` returned from [`crate::Driver::probe`] is a clean
/// decline (the registry may try the next compatible driver) rather than a
/// hardware failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriverError {
    InvalidArgument,
    ContractMismatch { expected: u32, found: u32 },
    InvalidDescriptor,
    DuplicateDriver,
    DuplicateDevice,
    RegistryFull { max: usize },
    NoMatchingDriver,
    Unsupported,
    ProbeFailed,
    StartFailed,
    PollFailed,
    StopFailed,
    ResourceConflict,
    ResourceInvalid,
    ResourceUnavailable,
    HardwareTimeout,
    HardwareFault,
    IoError,
    DmaError,
    NotImplemented,
    InvalidState,
    NotFound,
}

impl DriverError {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidArgument => "invalid-argument",
            Self::ContractMismatch { .. } => "contract-mismatch",
            Self::InvalidDescriptor => "invalid-descriptor",
            Self::DuplicateDriver => "duplicate-driver",
            Self::DuplicateDevice => "duplicate-device",
            Self::RegistryFull { .. } => "registry-full",
            Self::NoMatchingDriver => "no-matching-driver",
            Self::Unsupported => "unsupported",
            Self::ProbeFailed => "probe-failed",
            Self::StartFailed => "start-failed",
            Self::PollFailed => "poll-failed",
            Self::StopFailed => "stop-failed",
            Self::ResourceConflict => "resource-conflict",
            Self::ResourceInvalid => "resource-invalid",
            Self::ResourceUnavailable => "resource-unavailable",
            Self::HardwareTimeout => "hardware-timeout",
            Self::HardwareFault => "hardware-fault",
            Self::IoError => "io-error",
            Self::DmaError => "dma-error",
            Self::NotImplemented => "not-implemented",
            Self::InvalidState => "invalid-state",
            Self::NotFound => "not-found",
        }
    }
}

impl fmt::Display for DriverError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ContractMismatch { expected, found } => {
                write!(f, "contract-mismatch(expected={}, found={})", expected, found)
            }
            Self::RegistryFull { max } => write!(f, "registry-full(max={})", max),
            other => f.write_str(other.as_str()),
        }
    }
}

/// Lifecycle stage at which a failure happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorStage {
    Contract,
    Discovery,
    Probe,
    Start,
    Poll,
    Stop,
}

impl ErrorStage {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Contract => "contract",
            Self::Discovery => "discovery",
            Self::Probe => "probe",
            Self::Start => "start",
            Self::Poll => "poll",
            Self::Stop => "stop",
        }
    }
}

impl fmt::Display for ErrorStage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Last recorded failure for a device record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure {
    pub stage: ErrorStage,
    pub error: DriverError,
    pub driver: Option<&'static str>,
}

impl Failure {
    pub const fn new(stage: ErrorStage, error: DriverError, driver: Option<&'static str>) -> Self {
        Self {
            stage,
            error,
            driver,
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "stage={} error={}", self.stage, self.error)?;
        if let Some(driver) = self.driver {
            write!(f, " driver={}", driver)?;
        }
        Ok(())
    }
}
