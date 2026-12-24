use core::fmt;

use crate::error::DriverError;

pub const MAX_RESOURCES: usize = 12;

/// IRQ trigger mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IrqTrigger {
    LevelHigh,
    LevelLow,
    EdgeRising,
    EdgeFalling,
}

impl IrqTrigger {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LevelHigh => "level-high",
            Self::LevelLow => "level-low",
            Self::EdgeRising => "edge-rising",
            Self::EdgeFalling => "edge-falling",
        }
    }
}

/// Typed device resource.
///
/// * `Mmio` is a physical, non-cacheable device window that the platform
///   adapter maps before `start`.
/// * `IoPort` is an x86 port-I/O window.
/// * `Irq` describes a line and whether sharing is allowed (PCI INTx lines
///   are shareable; dedicated lines are exclusive).
/// * `Dma` either describes an allocated coherent region (`addr != 0 &&
///   len != 0`) or a constraint/request (`addr == 0 && len == 0`). A zero
///   `max_addr` in a constraint means the addressing limit is not known at
///   discovery time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resource {
    Mmio {
        base: u64,
        len: u64,
    },
    IoPort {
        base: u16,
        len: u16,
    },
    Irq {
        line: u16,
        trigger: IrqTrigger,
        shareable: bool,
    },
    Dma {
        addr: u64,
        len: u64,
        max_addr: u64,
        coherent: bool,
    },
}

impl Resource {
    pub const fn mmio(base: u64, len: u64) -> Self {
        Self::Mmio { base, len }
    }

    pub const fn io_port(base: u16, len: u16) -> Self {
        Self::IoPort { base, len }
    }

    pub const fn irq(line: u16, trigger: IrqTrigger, shareable: bool) -> Self {
        Self::Irq {
            line,
            trigger,
            shareable,
        }
    }

    pub const fn dma_region(addr: u64, len: u64, max_addr: u64, coherent: bool) -> Self {
        Self::Dma {
            addr,
            len,
            max_addr,
            coherent,
        }
    }

    pub const fn dma_constraint(max_addr: u64, coherent: bool) -> Self {
        Self::Dma {
            addr: 0,
            len: 0,
            max_addr,
            coherent,
        }
    }

    pub fn validate(self) -> Result<(), DriverError> {
        match self {
            Self::Mmio { base, len } => {
                if base == 0 || len == 0 || base.checked_add(len).is_none() {
                    return Err(DriverError::ResourceInvalid);
                }
            }
            Self::IoPort { base, len } => {
                let end = (base as u32).checked_add(len as u32);
                if len == 0 || end.is_none() || end.unwrap_or(0) > 0x1_0000 {
                    return Err(DriverError::ResourceInvalid);
                }
            }
            Self::Irq { .. } => {}
            Self::Dma {
                addr,
                len,
                max_addr,
                ..
            } => {
                if addr == 0 && len == 0 {
                    return Ok(());
                }
                if addr == 0 || len == 0 {
                    return Err(DriverError::ResourceInvalid);
                }
                let Some(end) = addr.checked_add(len) else {
                    return Err(DriverError::ResourceInvalid);
                };
                if max_addr != 0 && end > max_addr {
                    return Err(DriverError::ResourceInvalid);
                }
            }
        }
        Ok(())
    }

    fn overlaps(self, other: Self) -> bool {
        match (self, other) {
            (
                Self::Mmio {
                    base: a,
                    len: al,
                },
                Self::Mmio {
                    base: b,
                    len: bl,
                },
            ) => {
                let Some(ae) = a.checked_add(al) else {
                    return true;
                };
                let Some(be) = b.checked_add(bl) else {
                    return true;
                };
                a < be && b < ae
            }
            (
                Self::IoPort {
                    base: a,
                    len: al,
                },
                Self::IoPort {
                    base: b,
                    len: bl,
                },
            ) => {
                let a = a as u32;
                let b = b as u32;
                a < b + bl as u32 && b < a + al as u32
            }
            (
                Self::Irq {
                    line: a,
                    shareable: sa,
                    ..
                },
                Self::Irq {
                    line: b,
                    shareable: sb,
                    ..
                },
            ) => a == b && (!sa || !sb),
            (
                Self::Dma {
                    addr: aa,
                    len: al,
                    ..
                },
                Self::Dma {
                    addr: ab,
                    len: bl,
                    ..
                },
            ) => {
                if aa == 0 || ab == 0 || al == 0 || bl == 0 {
                    return false;
                }
                let Some(ae) = aa.checked_add(al) else {
                    return true;
                };
                let Some(be) = ab.checked_add(bl) else {
                    return true;
                };
                aa < be && ab < ae
            }
            _ => false,
        }
    }
}

impl fmt::Display for Resource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Mmio { base, len } => write!(f, "mmio:0x{:x}:0x{:x}", base, len),
            Self::IoPort { base, len } => write!(f, "io:0x{:x}:0x{:x}", base, len),
            Self::Irq {
                line,
                trigger,
                shareable,
            } => write!(
                f,
                "irq:{}:{}{}",
                line,
                trigger.as_str(),
                if *shareable { ",shared" } else { "" }
            ),
            Self::Dma {
                addr,
                len,
                max_addr,
                coherent,
            } => {
                if *addr == 0 && *len == 0 {
                    if *max_addr == 0 {
                        write!(
                            f,
                            "dma-request(max=unspecified,coherent={})",
                            coherent
                        )
                    } else {
                        write!(
                            f,
                            "dma-request(max=0x{:x},coherent={})",
                            max_addr, coherent
                        )
                    }
                } else {
                    write!(
                        f,
                        "dma:0x{:x}:0x{:x}(max=0x{:x},coherent={})",
                        addr, len, max_addr, coherent
                    )
                }
            }
        }
    }
}

/// Bounded, allocation-free resource list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResourceSet {
    items: [Option<Resource>; MAX_RESOURCES],
    len: usize,
}

impl ResourceSet {
    pub const fn new() -> Self {
        Self {
            items: [None; MAX_RESOURCES],
            len: 0,
        }
    }

    pub fn push(&mut self, resource: Resource) -> Result<(), DriverError> {
        resource.validate()?;
        if self.len >= MAX_RESOURCES {
            return Err(DriverError::ResourceUnavailable);
        }
        self.items[self.len] = Some(resource);
        self.len += 1;
        Ok(())
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn iter(&self) -> impl Iterator<Item = Resource> + '_ {
        self.items[..self.len].iter().filter_map(|item| *item)
    }

    pub fn get(&self, index: usize) -> Option<Resource> {
        if index < self.len {
            self.items[index]
        } else {
            None
        }
    }

    pub fn first_mmio(&self) -> Option<(u64, u64)> {
        self.iter().find_map(|resource| match resource {
            Resource::Mmio { base, len } => Some((base, len)),
            _ => None,
        })
    }

    pub fn mmio_count(&self) -> usize {
        self.iter()
            .filter(|resource| matches!(resource, Resource::Mmio { .. }))
            .count()
    }

    pub fn first_irq(&self) -> Option<u16> {
        self.iter().find_map(|resource| match resource {
            Resource::Irq { line, .. } => Some(line),
            _ => None,
        })
    }

    pub fn has_io_port(&self) -> bool {
        self.iter()
            .any(|resource| matches!(resource, Resource::IoPort { .. }))
    }

    pub fn has_dma_constraint(&self) -> bool {
        self.iter().any(|resource| {
            matches!(
                resource,
                Resource::Dma { addr: 0, len: 0, .. }
            )
        })
    }

    pub fn conflicts_with(&self, other: &Self) -> bool {
        for left in self.iter() {
            for right in other.iter() {
                if left.overlaps(right) {
                    return true;
                }
            }
        }
        false
    }

    pub fn write_to(&self, out: &mut dyn fmt::Write) -> fmt::Result {
        if self.is_empty() {
            return out.write_str("none");
        }
        let mut first = true;
        for resource in self.iter() {
            if !first {
                out.write_str(",")?;
            }
            first = false;
            write!(out, "{}", resource)?;
        }
        Ok(())
    }
}

impl Default for ResourceSet {
    fn default() -> Self {
        Self::new()
    }
}
