//! Errors returned by the PE service and the host trait.

use core::fmt;

use rustos_pe_loader::PeError;

use crate::thunks::ThunkError;

/// Every failure mode of `rustos-pe-kernel`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeKernelError {
    /// The PE parser rejected the image.
    Pe(PeError),
    /// The image is not PE32+.
    NotPe32Plus,
    /// The image is not x86-64.
    UnsupportedMachine(u16),
    /// `SizeOfImage` is zero or the entry point is outside the image.
    InvalidEntryPoint(u32),
    /// `SizeOfImage` overflows the address space or is not page aligned.
    InvalidImageSize,
    /// The host runs only Windows console executables.
    NotConsoleExe,
    /// Writable image page aliasing executable code.
    WritableCode,
    /// `SizeOfImage` needs more pages than the configuration reserves.
    ImageTooLarge { pages: u64, max: u64 },
    /// A configured base address is not page aligned or not canonical.
    InvalidLayoutAddress(u64),
    /// The configured image, thunk and stack regions overlap.
    OverlappingLayout,
    /// Image plus thunk plus stack pages exceed the service's page table.
    TooManyUserPages { needed: u64, max: u64 },
    /// The thunk page is too small for the thunk table.
    Thunk(ThunkError),
    /// An import descriptor names a DLL other than `kernel32.dll`.
    UnsupportedDll,
    /// An ordinal import, which this service does not resolve.
    OrdinalImport,
    /// A `kernel32` function outside the implemented subset.
    UnsupportedFunction,
    /// An import descriptor has no import address table slot.
    MissingIat,
    /// An import slot lies outside the mapped image.
    IatOutOfImage(u32),
    /// The image has no relocations but contains an absolute pointer into
    /// its preferred image range at this RVA.
    ImageNotRelocatable { rva: u32 },
    /// A base relocation kind other than `ABSOLUTE`, `DIR64` or `HIGHLOW`.
    UnsupportedRelocation,
    /// The host frame allocator is out of frames.
    OutOfMemory,
    /// The host frame allocator returned a misaligned frame.
    MisalignedFrame(u64),
    /// The host could not map a user page.
    MapFailed(u64),
    /// The host page tables do not translate a user address the service
    /// just mapped.
    TranslateFailed(u64),
    /// The host rejected a user range registration.
    RangeRejected,
    /// More user ranges than the service can validate.
    TooManyRegions,
    /// The host's ring 3 selectors or kernel stack are unusable.
    InvalidRing3Setup,
    /// The host could not install the `int 0x80` gate.
    SyscallGateFailed,
    /// The host does not implement this optional operation.
    NotSupported,
    /// Launch arguments/environment could not be copied into the Win32
    /// runtime's bounded per-process storage.
    InvalidProgramParameters(u32),
    /// A user write target is not marked writable.
    PageNotWritable(u64),
    /// The PE faulted in ring 3; the vector is the CPU exception vector.
    UserFault { vector: u32 },
}

impl From<PeError> for PeKernelError {
    fn from(error: PeError) -> Self {
        Self::Pe(error)
    }
}

impl From<ThunkError> for PeKernelError {
    fn from(error: ThunkError) -> Self {
        Self::Thunk(error)
    }
}

impl fmt::Display for PeKernelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pe(error) => write!(f, "PE error: {}", error),
            Self::NotPe32Plus => f.write_str("not a PE32+ image"),
            Self::UnsupportedMachine(machine) => {
                write!(f, "unsupported machine {:#x}", machine)
            }
            Self::InvalidEntryPoint(entry) => {
                write!(f, "invalid entry point RVA {:#x}", entry)
            }
            Self::NotConsoleExe => f.write_str("expected a Windows console executable"),
            Self::WritableCode => f.write_str("writable executable pages are unsupported"),
            Self::InvalidImageSize => f.write_str("invalid image size"),
            Self::ImageTooLarge { pages, max } => {
                write!(f, "image needs {} pages, only {} reserved", pages, max)
            }
            Self::InvalidLayoutAddress(addr) => {
                write!(f, "invalid user layout address {:#x}", addr)
            }
            Self::OverlappingLayout => f.write_str("user layout regions overlap"),
            Self::TooManyUserPages { needed, max } => {
                write!(f, "need {} user pages, at most {} supported", needed, max)
            }
            Self::Thunk(error) => write!(f, "thunk error: {:?}", error),
            Self::UnsupportedDll => f.write_str("import from an unsupported DLL"),
            Self::OrdinalImport => f.write_str("ordinal imports are not supported"),
            Self::UnsupportedFunction => f.write_str("unsupported kernel32 function"),
            Self::MissingIat => f.write_str("import descriptor has no IAT slot"),
            Self::IatOutOfImage(rva) => {
                write!(f, "IAT slot at RVA {:#x} is outside the image", rva)
            }
            Self::ImageNotRelocatable { rva } => write!(
                f,
                "image has no relocations but an absolute pointer at RVA {:#x}",
                rva
            ),
            Self::UnsupportedRelocation => f.write_str("unsupported base relocation"),
            Self::OutOfMemory => f.write_str("out of frames"),
            Self::MisalignedFrame(pa) => write!(f, "host returned misaligned frame {:#x}", pa),
            Self::MapFailed(va) => write!(f, "host failed to map user page {:#x}", va),
            Self::TranslateFailed(va) => {
                write!(f, "host page tables do not translate {:#x}", va)
            }
            Self::RangeRejected => f.write_str("host rejected the user range"),
            Self::TooManyRegions => f.write_str("too many user regions"),
            Self::InvalidRing3Setup => f.write_str("host ring 3 setup is invalid"),
            Self::SyscallGateFailed => f.write_str("host failed to install the int 0x80 gate"),
            Self::NotSupported => f.write_str("operation not supported by the host"),
            Self::InvalidProgramParameters(code) => {
                write!(f, "invalid program parameters (Win32 error {})", code)
            }
            Self::PageNotWritable(va) => write!(f, "user page {:#x} is not writable", va),
            Self::UserFault { vector } => write!(f, "user program faulted: vector {}", vector),
        }
    }
}
