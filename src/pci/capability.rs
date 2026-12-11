//! Bounded PCI capability-list walking (F4.1).
//!
//! The capability pointer at `0x34` is an 8-bit offset into the first 256
//! bytes of configuration space. The walker validates the status bit, the
//! first pointer, every `next` pointer, the four-byte alignment and the
//! one-byte header bounds, and detects cycles without allocation. A hard
//! [`MAX_CAPABILITIES`] bound stops a malformed device that points into a long
//! chain of unique offsets.
//!
//! Vendor-specific capabilities (`0x09`) are returned as opaque
//! [`PciCapability`] values; the virtio layout is decoded by
//! `virtio_pci_modern`.

use kernel_core::{KernelError, KernelResult};

use super::{PciAddress, PciConfig};

/// PCI status register.
pub const STATUS_REGISTER: u16 = 0x06;
/// Status bit 4: the device implements a capability list.
pub const STATUS_CAPABILITY_LIST: u16 = 1 << 4;
/// Capability list head pointer in the standard header.
pub const CAPABILITY_POINTER: u16 = 0x34;
/// First offset a capability may occupy (right after the 64-byte header).
pub const FIRST_CAPABILITY: u16 = 0x40;
/// Capability pointers are four-byte aligned.
pub const CAPABILITY_ALIGNMENT: u16 = 4;
/// Exclusive end of the standard 256-byte configuration header.
pub const CAPABILITY_LIMIT: u16 = 0x100;
/// Hard bound on the number of capabilities in one walk.
pub const MAX_CAPABILITIES: usize = 48;
/// Vendor-specific capability ID.
pub const CAP_ID_VENDOR_SPECIFIC: u8 = 0x09;
/// PCI Express capability ID.
pub const CAP_ID_PCI_EXPRESS: u8 = 0x10;
/// MSI-X capability ID.
pub const CAP_ID_MSIX: u8 = 0x11;
/// Reserved capability ID used as a malformed terminator.
pub const CAP_ID_INVALID: u8 = 0xff;

/// One entry of the capability list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PciCapability {
    id: u8,
    offset: u16,
    next: Option<u16>,
}

impl PciCapability {
    /// Build a capability descriptor, primarily for transport tests and
    /// synthetic configuration spaces. The accessors still validate every
    /// offset before touching configuration space.
    pub const fn new(id: u8, offset: u16, next: Option<u16>) -> Self {
        Self { id, offset, next }
    }

    /// Capability ID (`0x09` is vendor-specific).
    pub const fn id(self) -> u8 {
        self.id
    }

    /// Absolute configuration-space offset of the capability header.
    pub const fn offset(self) -> u16 {
        self.offset
    }

    /// Next capability pointer, or `None` when this is the last entry.
    pub const fn next(self) -> Option<u16> {
        self.next
    }

    /// Read a byte at `offset + relative`, validating the absolute offset.
    pub fn read8<C: PciConfig>(
        self,
        config: &C,
        address: PciAddress,
        relative: u16,
    ) -> KernelResult<u8> {
        config.read8(address, self.absolute(relative, 1)?)
    }

    /// Read a little-endian word at `offset + relative`.
    pub fn read16<C: PciConfig>(
        self,
        config: &C,
        address: PciAddress,
        relative: u16,
    ) -> KernelResult<u16> {
        config.read16(address, self.absolute(relative, 2)?)
    }

    /// Read a little-endian dword at `offset + relative`.
    pub fn read32<C: PciConfig>(
        self,
        config: &C,
        address: PciAddress,
        relative: u16,
    ) -> KernelResult<u32> {
        config.read32(address, self.absolute(relative, 4)?)
    }

    fn absolute(self, relative: u16, width: u16) -> KernelResult<u16> {
        let offset = self
            .offset
            .checked_add(relative)
            .ok_or(KernelError::InvalidArgument)?;
        let end = offset
            .checked_add(width)
            .ok_or(KernelError::InvalidArgument)?;
        if end > CAPABILITY_LIMIT {
            return Err(KernelError::InvalidArgument);
        }
        Ok(offset)
    }
}

/// Allocation-free iterator over the capability list.
///
/// [`CapabilityWalker::new`] fails with `NotSupported` when status bit 4 is
/// clear and with `Corrupted` when the head pointer or any chain link is
/// malformed. Iteration yields one `Result` per entry; the first malformed
/// link ends the walk with an error.
pub struct CapabilityWalker<'a, C: PciConfig> {
    config: &'a C,
    address: PciAddress,
    next: Option<u16>,
    visited: [u16; MAX_CAPABILITIES],
    visited_len: usize,
    finished: bool,
}

impl<'a, C: PciConfig> CapabilityWalker<'a, C> {
    /// Validate the status bit and the head pointer, then prepare the walk.
    pub fn new(config: &'a C, address: PciAddress) -> KernelResult<Self> {
        let status = config.read16(address, STATUS_REGISTER)?;
        if status & STATUS_CAPABILITY_LIST == 0 {
            return Err(KernelError::NotSupported);
        }
        let first = u16::from(config.read8(address, CAPABILITY_POINTER)?);
        if first == 0 {
            return Err(KernelError::Corrupted);
        }
        validate_pointer(first)?;
        Ok(Self {
            config,
            address,
            next: Some(first),
            visited: [0; MAX_CAPABILITIES],
            visited_len: 0,
            finished: false,
        })
    }

    /// Yield the next capability, or `None` at the end of the list.
    pub fn next_capability(&mut self) -> Option<KernelResult<PciCapability>> {
        if self.finished {
            return None;
        }
        let offset = match self.next {
            Some(offset) => offset,
            None => {
                self.finished = true;
                return None;
            }
        };
        if self.visited_len == MAX_CAPABILITIES
            || self.visited[..self.visited_len].contains(&offset)
        {
            self.finished = true;
            return Some(Err(KernelError::Corrupted));
        }

        let id = match self.config.read8(self.address, offset) {
            Ok(id) => id,
            Err(error) => {
                self.finished = true;
                return Some(Err(error));
            }
        };
        if id == CAP_ID_INVALID {
            self.finished = true;
            return Some(Err(KernelError::Corrupted));
        }
        let next_raw = match self.config.read8(self.address, offset + 1) {
            Ok(next) => next,
            Err(error) => {
                self.finished = true;
                return Some(Err(error));
            }
        };

        self.visited[self.visited_len] = offset;
        self.visited_len += 1;

        let next = if next_raw == 0 {
            None
        } else {
            let pointer = u16::from(next_raw);
            if let Err(error) = validate_pointer(pointer) {
                self.finished = true;
                return Some(Err(error));
            }
            Some(pointer)
        };
        if next.is_none() {
            self.finished = true;
        }
        self.next = next;
        Some(Ok(PciCapability { id, offset, next }))
    }
}

impl<C: PciConfig> Iterator for CapabilityWalker<'_, C> {
    type Item = KernelResult<PciCapability>;

    fn next(&mut self) -> Option<Self::Item> {
        self.next_capability()
    }
}

/// Find the first capability with `id`, or `None` when absent.
pub fn find_capability<C: PciConfig>(
    config: &C,
    address: PciAddress,
    id: u8,
) -> KernelResult<Option<PciCapability>> {
    for capability in CapabilityWalker::new(config, address)? {
        let capability = capability?;
        if capability.id() == id {
            return Ok(Some(capability));
        }
    }
    Ok(None)
}

fn validate_pointer(pointer: u16) -> KernelResult<()> {
    if !(FIRST_CAPABILITY..CAPABILITY_LIMIT).contains(&pointer)
        || !pointer.is_multiple_of(CAPABILITY_ALIGNMENT)
        || pointer + 1 >= CAPABILITY_LIMIT
    {
        return Err(KernelError::Corrupted);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pci::test_support::FakePciConfig;

    fn address() -> PciAddress {
        PciAddress::new(0, 1, 0).unwrap()
    }

    fn config_with_chain(links: &[(u16, u8, u8)]) -> FakePciConfig {
        let mut config = FakePciConfig::new();
        config.poke16(STATUS_REGISTER, STATUS_CAPABILITY_LIST);
        if let Some((offset, _, _)) = links.first() {
            config.poke8(CAPABILITY_POINTER, *offset as u8);
        }
        for &(offset, id, next) in links {
            config.set_capability(offset, id, next);
        }
        config
    }

    #[test]
    fn walks_capabilities_in_order() {
        let config = config_with_chain(&[
            (0x40, CAP_ID_VENDOR_SPECIFIC, 0x50),
            (0x50, CAP_ID_MSIX, 0x60),
            (0x60, CAP_ID_PCI_EXPRESS, 0),
        ]);
        let caps: Vec<_> = CapabilityWalker::new(&config, address())
            .unwrap()
            .collect::<KernelResult<Vec<_>>>()
            .unwrap();
        assert_eq!(caps.len(), 3);
        assert_eq!(caps[0].id(), CAP_ID_VENDOR_SPECIFIC);
        assert_eq!(caps[0].offset(), 0x40);
        assert_eq!(caps[0].next(), Some(0x50));
        assert_eq!(caps[1].id(), CAP_ID_MSIX);
        assert_eq!(caps[2].id(), CAP_ID_PCI_EXPRESS);
        assert_eq!(caps[2].next(), None);
    }

    #[test]
    fn accessors_read_relative_fields() {
        let mut config = FakePciConfig::new();
        config.poke8(0x42, 0x20);
        config.poke16(0x44, 0x1234);
        config.poke32(0x48, 0xdead_beef);
        let capability = PciCapability {
            id: CAP_ID_VENDOR_SPECIFIC,
            offset: 0x40,
            next: None,
        };
        assert_eq!(capability.read8(&config, address(), 2), Ok(0x20));
        assert_eq!(capability.read16(&config, address(), 4), Ok(0x1234));
        assert_eq!(capability.read32(&config, address(), 8), Ok(0xdead_beef));
        assert_eq!(
            capability.read32(&config, address(), 0xfc).err(),
            Some(KernelError::InvalidArgument)
        );
    }

    #[test]
    fn rejects_missing_status_bit_and_zero_head() {
        let mut config = FakePciConfig::new();
        assert_eq!(
            CapabilityWalker::new(&config, address()).err(),
            Some(KernelError::NotSupported)
        );
        config.poke16(STATUS_REGISTER, STATUS_CAPABILITY_LIST);
        assert_eq!(
            CapabilityWalker::new(&config, address()).err(),
            Some(KernelError::Corrupted)
        );
    }

    #[test]
    fn rejects_malformed_head_and_links() {
        let mut config = config_with_chain(&[(0x40, CAP_ID_VENDOR_SPECIFIC, 0)]);
        config.poke8(CAPABILITY_POINTER, 0x38);
        assert_eq!(
            CapabilityWalker::new(&config, address()).err(),
            Some(KernelError::Corrupted)
        );

        for pointer in [0x41, 0xfe, 0xff] {
            config.poke8(CAPABILITY_POINTER, pointer);
            assert_eq!(
                CapabilityWalker::new(&config, address()).err(),
                Some(KernelError::Corrupted),
                "accepted first pointer {pointer:#x}"
            );
        }

        let mut config = config_with_chain(&[(0x40, CAP_ID_VENDOR_SPECIFIC, 0x20)]);
        let mut walker = CapabilityWalker::new(&config, address()).unwrap();
        assert_eq!(
            walker.next_capability().and_then(Result::err),
            Some(KernelError::Corrupted)
        );
        assert!(walker.next_capability().is_none());
        config.poke8(0x40 + 1, 0x41);
        assert_eq!(
            CapabilityWalker::new(&config, address())
                .unwrap()
                .next_capability()
                .and_then(Result::err),
            Some(KernelError::Corrupted)
        );
    }

    #[test]
    fn detects_cycles_without_looping() {
        let config = config_with_chain(&[
            (0x40, CAP_ID_VENDOR_SPECIFIC, 0x44),
            (0x44, CAP_ID_MSIX, 0x40),
        ]);
        let mut walker = CapabilityWalker::new(&config, address()).unwrap();
        assert!(
            walker
                .next_capability()
                .is_some_and(|result| result.is_ok())
        );
        assert!(
            walker
                .next_capability()
                .is_some_and(|result| result.is_ok())
        );
        assert_eq!(
            walker.next_capability().and_then(Result::err),
            Some(KernelError::Corrupted)
        );
        assert!(walker.next_capability().is_none());
    }

    #[test]
    fn rejects_the_reserved_id_and_stops_after_errors() {
        let config = config_with_chain(&[(0x40, CAP_ID_INVALID, 0)]);
        let mut walker = CapabilityWalker::new(&config, address()).unwrap();
        assert_eq!(
            walker.next_capability().and_then(Result::err),
            Some(KernelError::Corrupted)
        );
        assert!(walker.next_capability().is_none());
    }

    #[test]
    fn find_capability_returns_the_first_match() {
        let config =
            config_with_chain(&[(0x40, CAP_ID_VENDOR_SPECIFIC, 0x50), (0x50, CAP_ID_MSIX, 0)]);
        assert_eq!(
            find_capability(&config, address(), CAP_ID_MSIX)
                .unwrap()
                .map(PciCapability::offset),
            Some(0x50)
        );
        assert!(find_capability(&config, address(), 0x42).unwrap().is_none());
    }
}
