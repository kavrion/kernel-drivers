//! PCI/PCIe configuration-space vocabulary.
//!
//! This module models addresses, BARs, class codes and the configuration
//! space access contract. ECAM (`MCFG`) and legacy `0xCF8/0xCFC` transports
//! implement [`PciConfig`] in the architecture layer.

use core::fmt;
use core::str::FromStr;

use kernel_core::arch::x86_64::port::{inl, outl};
use kernel_core::mem::PhysAddr;
use kernel_core::{KernelError, KernelResult};

use crate::driver::Class;

pub mod bar;
pub mod capability;
pub mod ecam;
pub mod enumerate;
pub mod msi;
pub mod msix;

#[cfg(test)]
pub(crate) mod test_support;

pub use bar::{BAR_COUNT, read_bar, read_bars};
pub use capability::{
    CAP_ID_MSIX, CAP_ID_VENDOR_SPECIFIC, CAPABILITY_POINTER, CapabilityWalker, FIRST_CAPABILITY,
    MAX_CAPABILITIES, PciCapability, STATUS_CAPABILITY_LIST, STATUS_REGISTER, find_capability,
};
pub use ecam::{
    ECAM_BASE_ALIGNMENT, ECAM_BUS_BYTES, ECAM_BUS_SHIFT, ECAM_DEVICE_SHIFT, ECAM_FUNCTION_SHIFT,
    EcamConfig, EcamRegion,
};
pub use enumerate::{
    BAR_ASSIGN_32_MAX, BAR_ASSIGN_64_MAX, HeaderType, MAX_PCI_DEVICES, PCI_COMMAND_BUS_MASTER,
    PCI_COMMAND_IO, PCI_COMMAND_MEMORY, PciBridge, PciDevice, PciEnumerator, PciInventory,
    PciScanConfig, assign_bar, assign_bars, disable_decode, enable_decode,
};
pub use msi::{
    MSI_MASK, MSI_MESSAGE_ADDRESS, MSI_MESSAGE_CONTROL, MSI_MESSAGE_DATA, MSI_PENDING,
    MsiCapability, VectorAllocator,
};
pub use msix::{
    CAP_ID_MSI, MSIX_ENTRY_SIZE, MSIX_MAX_VECTORS, MSIX_VECTOR_MASK, MsixCapability, MsixEntry,
    MsixPba, MsixTable, X86_MSI_ADDRESS_BASE, X86_MSI_DELIVERY_FIXED, X86_MSI_DELIVERY_INIT,
    X86_MSI_DELIVERY_LOWEST, X86_MSI_DELIVERY_NMI, X86_MSI_DELIVERY_SMI, find_vector,
    x86_msi_address, x86_msi_data, x86_msi_data_with,
};

/// Size of the PCI configuration space per function.
pub const CONFIG_SPACE_SIZE: u16 = 4096;

/// Legacy PCI configuration address port (`0xCF8`).
pub const CONFIG_ADDRESS_PORT: u16 = 0xcf8;

/// Legacy PCI configuration data port (`0xCFC`).
pub const CONFIG_DATA_PORT: u16 = 0xcfc;

/// Enable bit (`bit 31`) of the legacy configuration address register.
pub const CONFIG_ADDRESS_ENABLE: u32 = 1 << 31;

/// Largest PCI device number on a bus.
pub const MAX_DEVICE: u8 = 31;

/// Largest PCI function number in a device.
pub const MAX_FUNCTION: u8 = 7;

/// PCI bus/device/function address.
///
/// The textual form is `bb:dd.f`, with exactly two hex digits for the bus,
/// two for the device and one for the function.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PciAddress {
    bus: u8,
    device: u8,
    function: u8,
}

impl PciAddress {
    /// Construct an address, rejecting device/function values that do not
    /// fit in the PCI BDF encoding.
    pub const fn new(bus: u8, device: u8, function: u8) -> KernelResult<Self> {
        if device > MAX_DEVICE || function > MAX_FUNCTION {
            return Err(KernelError::InvalidArgument);
        }
        Ok(Self {
            bus,
            device,
            function,
        })
    }

    pub const fn bus(self) -> u8 {
        self.bus
    }

    pub const fn device(self) -> u8 {
        self.device
    }

    pub const fn function(self) -> u8 {
        self.function
    }

    /// Device and function packed as `device << 3 | function`.
    pub const fn device_function(self) -> u8 {
        (self.device << 3) | self.function
    }

    /// 32-bit address used by legacy `0xCF8` configuration accesses.
    ///
    /// `offset` is truncated to its low two bits; callers that need strict
    /// checking should validate the offset themselves.
    pub const fn config_address(self, offset: u8) -> u32 {
        ((self.bus as u32) << 16)
            | ((self.device as u32) << 11)
            | ((self.function as u32) << 8)
            | ((offset as u32) & 0xfc)
    }

    /// Decode a legacy configuration address (the low 24 bits are the BDF).
    pub const fn from_config_address(raw: u32) -> Self {
        Self {
            bus: (raw >> 16) as u8,
            device: ((raw >> 11) & 0x1f) as u8,
            function: ((raw >> 8) & 0x07) as u8,
        }
    }

    /// Pack the BDF into a 16-bit value (`bus << 8 | device << 3 | function`).
    pub const fn bdf(self) -> u16 {
        ((self.bus as u16) << 8) | ((self.device as u16) << 3) | self.function as u16
    }
}

impl fmt::Display for PciAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02x}:{:02x}.{}", self.bus, self.device, self.function)
    }
}

impl FromStr for PciAddress {
    type Err = KernelError;

    fn from_str(s: &str) -> KernelResult<Self> {
        let (bus, rest) = s.split_once(':').ok_or(KernelError::InvalidArgument)?;
        let (device, function) = rest.split_once('.').ok_or(KernelError::InvalidArgument)?;
        if bus.len() != 2 || device.len() != 2 || function.len() != 1 {
            return Err(KernelError::InvalidArgument);
        }
        let bus = parse_hex(bus)?;
        let device = parse_hex(device)?;
        let function = parse_hex(function)?;
        Self::new(bus, device, function)
    }
}

fn parse_hex(text: &str) -> KernelResult<u8> {
    let mut value = 0u8;
    for byte in text.bytes() {
        let digit = match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            b'A'..=b'F' => byte - b'A' + 10,
            _ => return Err(KernelError::InvalidArgument),
        };
        value = (value << 4) | digit;
    }
    Ok(value)
}

/// PCI class code: base class, subclass and programming interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PciClass {
    pub base: u8,
    pub subclass: u8,
    pub interface: u8,
}

impl PciClass {
    pub const fn new(base: u8, subclass: u8, interface: u8) -> Self {
        Self {
            base,
            subclass,
            interface,
        }
    }

    /// Decode the class dword read at configuration offset `0x08`.
    pub const fn from_config(raw: u32) -> Self {
        Self {
            base: (raw >> 24) as u8,
            subclass: (raw >> 16) as u8,
            interface: (raw >> 8) as u8,
        }
    }

    /// Encode the class fields in the layout found at offset `0x08`.
    pub const fn to_config_bits(self) -> u32 {
        ((self.base as u32) << 24) | ((self.subclass as u32) << 16) | ((self.interface as u32) << 8)
    }

    /// Map the PCI class to the device class used by the driver model.
    pub const fn class(self) -> Class {
        if self.base == 0x01 {
            Class::Block
        } else if self.base == 0x02 {
            Class::Network
        } else if self.base == 0x03 {
            Class::Display
        } else if self.base == 0x07 {
            Class::Serial
        } else if self.base == 0x09 {
            Class::Input
        } else if self.base == 0x0c && self.subclass == 0x03 {
            Class::Usb
        } else {
            Class::Other
        }
    }
}

/// A decoded base address register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bar {
    None,
    Io {
        base: u16,
        size: u32,
    },
    Memory {
        base: PhysAddr,
        size: u64,
        prefetchable: bool,
    },
}

impl Bar {
    /// Validate and build an MMIO BAR.
    pub const fn memory(base: PhysAddr, size: u64, prefetchable: bool) -> KernelResult<Self> {
        if size < 16 || !size.is_power_of_two() || (base.get() & (size - 1)) != 0 {
            return Err(KernelError::InvalidArgument);
        }
        Ok(Self::Memory {
            base,
            size,
            prefetchable,
        })
    }

    /// Validate and build an I/O BAR.
    pub const fn io(base: u16, size: u32) -> KernelResult<Self> {
        if size < 4 || !size.is_power_of_two() || ((base as u32) & (size - 1)) != 0 {
            return Err(KernelError::InvalidArgument);
        }
        Ok(Self::Io { base, size })
    }

    pub const fn is_none(self) -> bool {
        matches!(self, Self::None)
    }

    pub const fn is_memory(self) -> bool {
        matches!(self, Self::Memory { .. })
    }

    pub const fn is_io(self) -> bool {
        matches!(self, Self::Io { .. })
    }

    pub const fn base(self) -> u64 {
        match self {
            Self::None => 0,
            Self::Io { base, .. } => base as u64,
            Self::Memory { base, .. } => base.get(),
        }
    }

    pub const fn size(self) -> u64 {
        match self {
            Self::None => 0,
            Self::Io { size, .. } => size as u64,
            Self::Memory { size, .. } => size,
        }
    }
}

/// Configuration-space access contract.
///
/// Implementors must reject offsets outside `0..CONFIG_SPACE_SIZE` and
/// unaligned accesses with `InvalidArgument`. The trait is safe; the
/// architecture layer provides the MMIO/port I/O implementation behind it.
pub trait PciConfig {
    fn read8(&self, address: PciAddress, offset: u16) -> KernelResult<u8>;
    fn read16(&self, address: PciAddress, offset: u16) -> KernelResult<u16>;
    fn read32(&self, address: PciAddress, offset: u16) -> KernelResult<u32>;
    fn write8(&mut self, address: PciAddress, offset: u16, value: u8) -> KernelResult<()>;
    fn write16(&mut self, address: PciAddress, offset: u16, value: u16) -> KernelResult<()>;
    fn write32(&mut self, address: PciAddress, offset: u16, value: u32) -> KernelResult<()>;

    fn vendor_id(&self, address: PciAddress) -> KernelResult<u16> {
        self.read16(address, 0x00)
    }

    fn device_id(&self, address: PciAddress) -> KernelResult<u16> {
        self.read16(address, 0x02)
    }

    fn class(&self, address: PciAddress) -> KernelResult<PciClass> {
        Ok(PciClass::from_config(self.read32(address, 0x08)?))
    }

    fn header_type(&self, address: PciAddress) -> KernelResult<u8> {
        self.read8(address, 0x0e)
    }

    /// Status register (`0x06`), including the capability-list bit.
    fn status(&self, address: PciAddress) -> KernelResult<u16> {
        self.read16(address, STATUS_REGISTER)
    }

    /// Whether the status register advertises a capability list.
    fn has_capability_list(&self, address: PciAddress) -> KernelResult<bool> {
        Ok(self.status(address)? & STATUS_CAPABILITY_LIST != 0)
    }
}

/// Check that a configuration access is inside the space and naturally
/// aligned. `alignment` must be a power of two.
const fn check_access(offset: u16, alignment: u16) -> KernelResult<()> {
    if offset >= CONFIG_SPACE_SIZE || offset & (alignment - 1) != 0 {
        return Err(KernelError::InvalidArgument);
    }
    Ok(())
}

/// Legacy `0xCF8/0xCFC` configuration-space transport.
///
/// Only the first 256 bytes of configuration space are reachable through this
/// mechanism: [`PciAddress::config_address`] truncates the offset to the
/// register's 6-bit dword index, so offsets `>= 0x100` alias the first page.
/// The [`PciConfig`] contract still validates offsets against
/// [`CONFIG_SPACE_SIZE`] and rejects unaligned accesses before touching the
/// ports.
#[derive(Clone, Copy, Debug, Default)]
pub struct LegacyPciConfig;

impl LegacyPciConfig {
    /// Value written to [`CONFIG_ADDRESS_PORT`] for one dword access.
    const fn address(address: PciAddress, offset: u16) -> u32 {
        address.config_address((offset & 0xfc) as u8) | CONFIG_ADDRESS_ENABLE
    }

    fn read_dword(address: PciAddress, offset: u16) -> u32 {
        outl(CONFIG_ADDRESS_PORT, Self::address(address, offset));
        inl(CONFIG_DATA_PORT)
    }

    fn write_dword(address: PciAddress, offset: u16, value: u32) {
        outl(CONFIG_ADDRESS_PORT, Self::address(address, offset));
        outl(CONFIG_DATA_PORT, value);
    }
}

impl PciConfig for LegacyPciConfig {
    fn read8(&self, address: PciAddress, offset: u16) -> KernelResult<u8> {
        check_access(offset, 1)?;
        let base = offset & !0x03;
        let shift = u32::from(offset & 0x03) * 8;
        Ok((Self::read_dword(address, base) >> shift) as u8)
    }

    fn read16(&self, address: PciAddress, offset: u16) -> KernelResult<u16> {
        check_access(offset, 2)?;
        let base = offset & !0x03;
        let shift = u32::from(offset & 0x02) * 8;
        Ok((Self::read_dword(address, base) >> shift) as u16)
    }

    fn read32(&self, address: PciAddress, offset: u16) -> KernelResult<u32> {
        check_access(offset, 4)?;
        Ok(Self::read_dword(address, offset))
    }

    fn write8(&mut self, address: PciAddress, offset: u16, value: u8) -> KernelResult<()> {
        check_access(offset, 1)?;
        let base = offset & !0x03;
        let shift = u32::from(offset & 0x03) * 8;
        let mask = 0xffu32 << shift;
        let old = Self::read_dword(address, base);
        Self::write_dword(address, base, (old & !mask) | (u32::from(value) << shift));
        Ok(())
    }

    fn write16(&mut self, address: PciAddress, offset: u16, value: u16) -> KernelResult<()> {
        check_access(offset, 2)?;
        let base = offset & !0x03;
        let shift = u32::from(offset & 0x02) * 8;
        let mask = 0xffffu32 << shift;
        let old = Self::read_dword(address, base);
        Self::write_dword(address, base, (old & !mask) | (u32::from(value) << shift));
        Ok(())
    }

    fn write32(&mut self, address: PciAddress, offset: u16, value: u32) -> KernelResult<()> {
        check_access(offset, 4)?;
        Self::write_dword(address, offset, value);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats_bdf() {
        let address: PciAddress = "00:1f.2".parse().unwrap();
        assert_eq!(address.bus(), 0);
        assert_eq!(address.device(), 0x1f);
        assert_eq!(address.function(), 2);
        assert_eq!(address.to_string(), "00:1f.2");

        let upper: PciAddress = "0A:1B.7".parse().unwrap();
        assert_eq!(upper.to_string(), "0a:1b.7");
        assert_eq!(
            PciAddress::from_config_address(upper.config_address(0x10)),
            upper
        );
        assert_eq!(upper.device_function(), (0x1b << 3) | 7);
    }

    #[test]
    fn rejects_malformed_bdf() {
        let malformed = [
            "", "00", "00:1f", "00:1f.", "00:1f.8", "00:20.0", "100:00.0", "gg:00.0", "00:1f.22",
            "00-1f.2", "00:1f.2x", "00:1f:2",
        ];
        for text in malformed {
            assert!(
                text.parse::<PciAddress>().is_err(),
                "accepted malformed BDF {text:?}"
            );
        }
        assert!(PciAddress::new(0, 32, 0).is_err());
        assert!(PciAddress::new(0, 0, 8).is_err());
    }

    #[test]
    fn class_codes_map_to_device_classes() {
        let storage = PciClass::new(0x01, 0x08, 0x02);
        assert_eq!(storage.class(), Class::Block);
        assert_eq!(PciClass::from_config(storage.to_config_bits()), storage);

        let usb = PciClass::new(0x0c, 0x03, 0x30);
        assert_eq!(usb.class(), Class::Usb);
        assert_eq!(PciClass::new(0x02, 0x00, 0x00).class(), Class::Network);
        assert_eq!(PciClass::new(0xff, 0x00, 0x00).class(), Class::Other);
    }

    #[test]
    fn bars_validate_alignment_and_size() {
        let bar = Bar::memory(PhysAddr::new(0x8000_0000), 0x1000, true).unwrap();
        assert_eq!(bar.base(), 0x8000_0000);
        assert_eq!(bar.size(), 0x1000);
        assert!(bar.is_memory());

        assert!(Bar::memory(PhysAddr::new(0x8000_0001), 0x1000, false).is_err());
        assert!(Bar::memory(PhysAddr::new(0x8000_0000), 0x8, false).is_err());
        assert!(Bar::memory(PhysAddr::new(0x8000_0000), 0x900, false).is_err());
        assert!(Bar::io(0x10, 0x10).is_ok());
        assert!(Bar::io(0x11, 0x10).is_err());
        assert!(Bar::io(0x10, 0x3).is_err());
        assert!(Bar::None.is_none());
    }

    #[test]
    fn legacy_config_address_sets_enable_and_truncates_offset() {
        let address = PciAddress::new(0x0a, 0x1b, 7).unwrap();
        let encoded = LegacyPciConfig::address(address, 0x10);
        assert_eq!(encoded & CONFIG_ADDRESS_ENABLE, CONFIG_ADDRESS_ENABLE);
        assert_eq!(encoded & 0x0000_00fc, 0x10);
        assert_eq!((encoded >> 16) & 0xff, 0x0a);
        assert_eq!((encoded >> 11) & 0x1f, 0x1b);
        assert_eq!((encoded >> 8) & 0x07, 7);

        // The legacy register only has six offset bits; 0x104 aliases 0x04.
        let truncated = LegacyPciConfig::address(address, 0x104);
        assert_eq!(truncated & CONFIG_ADDRESS_ENABLE, CONFIG_ADDRESS_ENABLE);
        assert_eq!(truncated & 0xfc, 0x04);
        assert_eq!(truncated & !0xff, encoded & !0xff);
    }

    #[test]
    fn legacy_transport_rejects_bad_offsets_and_alignment() {
        let mut config = LegacyPciConfig;
        let address = PciAddress::new(0, 0, 0).unwrap();
        assert_eq!(
            config.read8(address, CONFIG_SPACE_SIZE),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(
            config.read16(address, CONFIG_SPACE_SIZE),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(
            config.read32(address, CONFIG_SPACE_SIZE),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(config.read16(address, 1), Err(KernelError::InvalidArgument));
        assert_eq!(
            config.read16(address, 0x1ff),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(config.read32(address, 1), Err(KernelError::InvalidArgument));
        assert_eq!(config.read32(address, 2), Err(KernelError::InvalidArgument));
        assert_eq!(
            config.read32(address, 0x1fe),
            Err(KernelError::InvalidArgument)
        );

        assert_eq!(
            config.write8(address, CONFIG_SPACE_SIZE, 0),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(
            config.write16(address, CONFIG_SPACE_SIZE, 0),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(
            config.write32(address, CONFIG_SPACE_SIZE, 0),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(
            config.write16(address, 3, 0),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(
            config.write32(address, 2, 0),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(
            config.write32(address, 0x1fe, 0),
            Err(KernelError::InvalidArgument)
        );
    }
}
