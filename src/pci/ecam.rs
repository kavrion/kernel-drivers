//! PCI Express enhanced configuration access mechanism (ECAM).
//!
//! [`EcamRegion`] describes one `MCFG` allocation window: a segment, a bus
//! range and a 4 KiB-aligned physical base. [`EcamConfig`] turns such a window
//! plus a mapped [`MmioAccess`] into a [`PciConfig`] transport that reaches the
//! full 4 KiB extended configuration space of every function in the bus range.
//!
//! The layout follows the PCIe specification: one 4 KiB page per function,
//! one 32 KiB block per device, one 1 MiB block per bus:
//!
//! ```text
//! offset = ((bus - bus_start) << 20) | (device << 15) | (function << 12) | reg
//! ```
//!
//! Offsets are validated before any MMIO access, so a malformed address or a
//! register beyond the 4 KiB space is rejected instead of aliasing memory.

use kernel_core::mem::PhysAddr;
use kernel_core::mmio::MmioAccess;
use kernel_core::{KernelError, KernelResult};

use super::{CONFIG_SPACE_SIZE, PciAddress, PciConfig};
use crate::acpi::McfgEntry;

/// Size of one PCIe configuration region per bus (1 MiB).
pub const ECAM_BUS_BYTES: u64 = 1 << 20;
/// Shift of the bus number in an ECAM offset.
pub const ECAM_BUS_SHIFT: u32 = 20;
/// Shift of the device number in an ECAM offset.
pub const ECAM_DEVICE_SHIFT: u32 = 15;
/// Shift of the function number in an ECAM offset.
pub const ECAM_FUNCTION_SHIFT: u32 = 12;
/// Alignment required of an ECAM base address (4 KiB).
pub const ECAM_BASE_ALIGNMENT: u64 = 0x1000;

/// One ECAM allocation window decoded from an `MCFG` entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EcamRegion {
    pub base: PhysAddr,
    pub segment: u16,
    pub bus_start: u8,
    pub bus_end: u8,
}

impl EcamRegion {
    /// Validate and build an ECAM region.
    pub fn new(base: PhysAddr, segment: u16, bus_start: u8, bus_end: u8) -> KernelResult<Self> {
        if bus_start > bus_end {
            return Err(KernelError::InvalidArgument);
        }
        let base_address = base.get();
        if base_address == 0 || !base_address.is_multiple_of(ECAM_BASE_ALIGNMENT) {
            return Err(KernelError::InvalidArgument);
        }
        let bytes = Self::bytes_for(bus_start, bus_end)?;
        if base_address.checked_add(bytes).is_none() {
            return Err(KernelError::InvalidArgument);
        }
        Ok(Self {
            base,
            segment,
            bus_start,
            bus_end,
        })
    }

    /// Build a region from one `MCFG` allocation entry.
    pub fn from_mcfg(entry: McfgEntry) -> KernelResult<Self> {
        Self::new(
            PhysAddr::new(entry.base_address),
            entry.segment,
            entry.bus_start,
            entry.bus_end,
        )
    }

    /// Number of buses covered by the window.
    pub const fn bus_count(&self) -> u64 {
        (self.bus_end as u64 - self.bus_start as u64) + 1
    }

    /// Byte length of the configuration window.
    pub fn len(&self) -> u64 {
        self.bus_count().saturating_mul(ECAM_BUS_BYTES)
    }

    /// Whether the window covers no bytes (never true for a valid region).
    pub const fn is_empty(&self) -> bool {
        false
    }

    fn bytes_for(bus_start: u8, bus_end: u8) -> KernelResult<u64> {
        if bus_start > bus_end {
            return Err(KernelError::InvalidArgument);
        }
        let buses = u64::from(bus_end) - u64::from(bus_start) + 1;
        buses
            .checked_mul(ECAM_BUS_BYTES)
            .ok_or(KernelError::InvalidArgument)
    }

    /// Whether the region covers `segment` and `bus`.
    pub const fn contains(&self, segment: u16, bus: u8) -> bool {
        self.segment == segment && bus >= self.bus_start && bus <= self.bus_end
    }

    /// Compute the offset of `(address, register)` inside the window.
    pub fn offset(&self, address: PciAddress, register: u16) -> KernelResult<u64> {
        if address.bus() < self.bus_start || address.bus() > self.bus_end {
            return Err(KernelError::InvalidArgument);
        }
        if register >= CONFIG_SPACE_SIZE {
            return Err(KernelError::InvalidArgument);
        }
        let bus = u64::from(address.bus() - self.bus_start) << ECAM_BUS_SHIFT;
        let device = u64::from(address.device()) << ECAM_DEVICE_SHIFT;
        let function = u64::from(address.function()) << ECAM_FUNCTION_SHIFT;
        Ok(bus | device | function | u64::from(register))
    }

    /// Compute the window offset for a raw BDF, used by callers that hold
    /// packed segment/bus/device/function values.
    pub fn offset_parts(
        &self,
        segment: u16,
        bus: u8,
        device: u8,
        function: u8,
        register: u16,
    ) -> KernelResult<u64> {
        if segment != self.segment {
            return Err(KernelError::InvalidArgument);
        }
        let address = PciAddress::new(bus, device, function)?;
        self.offset(address, register)
    }
}

/// ECAM configuration transport over one mapped window.
#[derive(Debug)]
pub struct EcamConfig<M: MmioAccess> {
    region: EcamRegion,
    window: M,
}

impl<M: MmioAccess> EcamConfig<M> {
    /// Bind a mapped window to a validated ECAM region.
    ///
    /// The window must cover at least [`EcamRegion::len`] bytes.
    pub fn new(region: EcamRegion, window: M) -> KernelResult<Self> {
        if window.len() < region.len() {
            return Err(KernelError::InvalidArgument);
        }
        Ok(Self { region, window })
    }

    /// Window descriptor covered by this transport.
    pub const fn region(&self) -> EcamRegion {
        self.region
    }

    /// Borrow the underlying MMIO window.
    pub const fn window(&self) -> &M {
        &self.window
    }

    /// Mutably borrow the underlying MMIO window.
    pub const fn window_mut(&mut self) -> &mut M {
        &mut self.window
    }

    /// Give the mapped window back to the caller.
    pub fn into_window(self) -> M {
        self.window
    }

    fn offset(&self, address: PciAddress, register: u16, width: u16) -> KernelResult<usize> {
        let end = register
            .checked_add(width)
            .ok_or(KernelError::InvalidArgument)?;
        if end > CONFIG_SPACE_SIZE || !register.is_multiple_of(width) {
            return Err(KernelError::InvalidArgument);
        }
        let offset = self.region.offset(address, register)?;
        usize::try_from(offset).map_err(|_| KernelError::InvalidArgument)
    }
}

impl<M: MmioAccess> PciConfig for EcamConfig<M> {
    fn read8(&self, address: PciAddress, offset: u16) -> KernelResult<u8> {
        let offset = self.offset(address, offset, 1)?;
        self.window.read_u8(offset)
    }

    fn read16(&self, address: PciAddress, offset: u16) -> KernelResult<u16> {
        let offset = self.offset(address, offset, 2)?;
        self.window.read_u16(offset)
    }

    fn read32(&self, address: PciAddress, offset: u16) -> KernelResult<u32> {
        let offset = self.offset(address, offset, 4)?;
        self.window.read_u32(offset)
    }

    fn write8(&mut self, address: PciAddress, offset: u16, value: u8) -> KernelResult<()> {
        let offset = self.offset(address, offset, 1)?;
        self.window.write_u8(offset, value)
    }

    fn write16(&mut self, address: PciAddress, offset: u16, value: u16) -> KernelResult<()> {
        let offset = self.offset(address, offset, 2)?;
        self.window.write_u16(offset, value)
    }

    fn write32(&mut self, address: PciAddress, offset: u16, value: u32) -> KernelResult<()> {
        let offset = self.offset(address, offset, 4)?;
        self.window.write_u32(offset, value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acpi::{Mcfg, test_support::build_table};
    use core::sync::atomic::{AtomicU64, Ordering};
    use kernel_core::mmio::MmioRegion;

    static NEXT_BASE: AtomicU64 = AtomicU64::new(0x3000_0000);

    fn unique_base() -> PhysAddr {
        PhysAddr::new(NEXT_BASE.fetch_add(0x400000, Ordering::Relaxed))
    }

    fn address(bus: u8, device: u8, function: u8) -> PciAddress {
        PciAddress::new(bus, device, function).unwrap()
    }

    #[test]
    fn region_layout_matches_pcie_encoding() {
        let base = unique_base();
        let region = EcamRegion::new(base, 0, 0, 15).unwrap();
        assert_eq!(region.len(), 16 * ECAM_BUS_BYTES);
        assert_eq!(region.bus_count(), 16);
        assert!(region.contains(0, 0));
        assert!(region.contains(0, 15));
        assert!(!region.contains(0, 16));
        assert!(!region.contains(1, 0));

        let bus3 = address(3, 0x1f, 7);
        assert_eq!(
            region.offset(bus3, 0x00).unwrap(),
            3 * 0x10_0000 + 0x1f * 0x8000 + 0x7000
        );
        assert_eq!(region.offset(bus3, 0x40).unwrap() & 0xfff, 0x40);
        assert_eq!(region.offset(address(0, 0, 0), 0xffc).unwrap(), 0xffc);
        assert_eq!(
            region.offset(address(0, 0, 0), 0x1000),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(
            region.offset(address(16, 0, 0), 0),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(
            region.offset_parts(0, 2, 1, 2, 0x10).unwrap(),
            2 * 0x10_0000 + 0x8000 + 0x2000 + 0x10
        );
        assert_eq!(
            region.offset_parts(1, 2, 1, 2, 0x10),
            Err(KernelError::InvalidArgument)
        );
    }

    #[test]
    fn region_validation_and_mcfg_conversion() {
        let base = unique_base();
        assert!(EcamRegion::new(base, 0, 0, 15).is_ok());
        assert!(EcamRegion::new(PhysAddr::new(base.get() + 4), 0, 0, 15).is_err());
        assert!(EcamRegion::new(PhysAddr::new(0), 0, 0, 15).is_err());
        assert!(EcamRegion::new(base, 0, 4, 2).is_err());
        assert!(EcamRegion::new(PhysAddr::new(!0xfff), 0, 0, 15).is_err());

        let entry = McfgEntry {
            base_address: base.get(),
            segment: 2,
            bus_start: 0,
            bus_end: 1,
        };
        let region = EcamRegion::from_mcfg(entry).unwrap();
        assert_eq!(region.segment, 2);
        assert_eq!(region.len(), 2 * ECAM_BUS_BYTES);
    }

    #[test]
    fn parses_mcfg_and_serves_extended_config() {
        let base = unique_base();
        let mut body = [0u8; 8 + 16];
        body[8..16].copy_from_slice(&base.get().to_le_bytes());
        body[16..18].copy_from_slice(&1u16.to_le_bytes());
        body[18] = 0;
        body[19] = 1;
        let table = build_table(crate::acpi::MCFG_SIGNATURE, 1, &body);
        let mcfg = Mcfg::parse(&table).unwrap();
        let region = EcamRegion::from_mcfg(mcfg.entries().next().unwrap()).unwrap();
        assert_eq!(region.segment, 1);

        let window = MmioRegion::test_buffer(base, region.len() as usize).unwrap();
        let mut config = EcamConfig::new(region, window).unwrap();

        // Extended capability at 0x200 on bus 1 device 2 function 3.
        let dev = address(1, 2, 3);
        let offset = region.offset(dev, 0x200).unwrap() as usize;
        config.window_mut().write_u32(offset, 0xdead_beef).unwrap();
        assert_eq!(config.read32(dev, 0x200).unwrap(), 0xdead_beef);

        config.write16(dev, 0x204, 0x1234).unwrap();
        assert_eq!(config.read16(dev, 0x206).unwrap(), 0);
        assert_eq!(config.read16(dev, 0x204).unwrap(), 0x1234);

        config.write8(dev, 0x208, 0xab).unwrap();
        assert_eq!(config.read8(dev, 0x208).unwrap(), 0xab);

        // Natural alignment and 4 KiB bound are enforced before MMIO.
        assert_eq!(config.read32(dev, 0x202), Err(KernelError::InvalidArgument));
        assert_eq!(config.read8(dev, 0x1000), Err(KernelError::InvalidArgument));
        assert_eq!(
            config.read8(address(2, 0, 0), 0),
            Err(KernelError::InvalidArgument)
        );
    }

    #[test]
    fn rejects_window_smaller_than_region() {
        let base = unique_base();
        let region = EcamRegion::new(base, 0, 0, 1).unwrap();
        let window = MmioRegion::test_buffer(base, 0x1000).unwrap();
        assert_eq!(
            EcamConfig::new(region, window).err(),
            Some(KernelError::InvalidArgument)
        );
    }
}
