use crate::error::DriverError;
use crate::ids::HardwareId;
use crate::matching::MatchRule;
use crate::resource::ResourceSet;

/// Version of the Rust interface/contract described by this crate.
///
/// Any incompatible change to [`Driver`], [`DriverDescriptor`], resource
/// semantics or registry callback order increments this value. A driver whose
/// descriptor carries another version is rejected with
/// [`DriverError::ContractMismatch`] instead of being called.
pub const DRIVER_CONTRACT_VERSION: u32 = 1;
pub const DRIVER_CONTRACT_NAME: &str = "rustos-driver-contract";

/// Whether a binding is a native hardware driver or a facade over an existing
/// kernel data path. Adapters never pretend to implement I/O themselves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriverKind {
    Native,
    Adapter,
}

impl DriverKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Adapter => "adapter",
        }
    }
}

/// Static driver declaration returned by [`Driver::descriptor`].
#[derive(Clone, Copy, Debug)]
pub struct DriverDescriptor {
    pub contract_version: u32,
    /// Unique, stable driver name used in diagnostics.
    pub name: &'static str,
    /// Owning subsystem/team, for example `"nic"`, `"audio"`, `"storage"`.
    pub owner: &'static str,
    /// What is actually implemented; adapters state the owner of real I/O.
    pub description: &'static str,
    pub kind: DriverKind,
    pub matches: &'static [MatchRule],
}

/// Versioned driver lifecycle callbacks.
///
/// The registry invokes:
/// 1. `probe` — decide whether the driver claims the device. It must not
///    acquire exclusive hardware state or allocate DMA permanently.
/// 2. `start` — map/use resources and bring the device to an operational
///    state. If it fails, the registry invokes `stop` for best-effort cleanup.
/// 3. `poll` — optional non-blocking progress/event pump for active devices.
/// 4. `stop` — quiesce and release resources; called by `stop_all`,
///    `remove_device` and shutdown paths.
///
/// Callbacks must not re-enter the registry (the kernel adapter holds a
/// non-recursive lock around them). Implementations keep their private state
/// in their own module/static storage, exactly as the existing RustOS drivers
/// do; this table stays stateless and `Sync`.
pub trait Driver: Sync {
    fn descriptor(&self) -> DriverDescriptor;

    fn probe(&self, id: &HardwareId, resources: &ResourceSet) -> Result<(), DriverError>;

    fn start(&self, id: &HardwareId, resources: &ResourceSet) -> Result<(), DriverError>;

    fn poll(&self, _id: &HardwareId, _resources: &ResourceSet) -> Result<u32, DriverError> {
        Ok(0)
    }

    fn stop(&self, _id: &HardwareId, _resources: &ResourceSet) -> Result<(), DriverError> {
        Ok(())
    }
}
