//! ACPI interrupt routing: MADT I/O APICs, ISA overrides, `_PRT` decoding and
//! I/O APIC redirection-table programming.
//!
//! [`MadtRouting`] extracts the I/O APIC list and interrupt source overrides
//! from a parsed [`Madt`]. [`PrtEntry`] decodes ACPI `_PRT` packages (already
//! evaluated by [`super::aml::AmlMachine`]) and resolves a PCI INTx pin to a
//! GSI or a named link device. [`IoApic`] programs redirection entries through
//! a mapped [`MmioAccess`] window (IOREGSEL at `+0x00`, IOWIN at `+0x10`).

use kernel_core::mmio::MmioAccess;
use kernel_core::{KernelError, KernelResult};

use super::aml::AmlValue;
use super::{Madt, MadtEntry};

/// Maximum number of I/O APIC entries retained.
pub const MAX_IO_APICS: usize = 8;
/// Maximum number of interrupt source overrides retained.
pub const MAX_ISO: usize = 32;

/// One I/O APIC described by an MADT type-1 entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoApicEntry {
    pub id: u8,
    pub address: u32,
    pub gsi_base: u32,
}

/// One MADT interrupt source override (type-2 entry).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InterruptOverride {
    pub bus: u8,
    pub source: u8,
    pub gsi: u32,
    pub flags: u16,
}

/// Routing data extracted from the MADT.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MadtRouting {
    io_apics: [Option<IoApicEntry>; MAX_IO_APICS],
    overrides: [Option<InterruptOverride>; MAX_ISO],
    io_count: usize,
    override_count: usize,
    local_apic_address: u32,
}

impl MadtRouting {
    /// Extract the routing inventory from an MADT image.
    pub fn from_madt(madt: &Madt<'_>) -> Self {
        let mut routing = Self {
            io_apics: [None; MAX_IO_APICS],
            overrides: [None; MAX_ISO],
            io_count: 0,
            override_count: 0,
            local_apic_address: madt.local_apic_address(),
        };
        for entry in madt.entries() {
            match entry {
                MadtEntry::IoApic {
                    id,
                    address,
                    gsi_base,
                } if routing.io_count < MAX_IO_APICS => {
                    routing.io_apics[routing.io_count] = Some(IoApicEntry {
                        id,
                        address,
                        gsi_base,
                    });
                    routing.io_count += 1;
                }
                MadtEntry::InterruptSourceOverride {
                    bus,
                    source,
                    gsi,
                    flags,
                } if routing.override_count < MAX_ISO => {
                    routing.overrides[routing.override_count] = Some(InterruptOverride {
                        bus,
                        source,
                        gsi,
                        flags,
                    });
                    routing.override_count += 1;
                }
                _ => {}
            }
        }
        routing
    }

    /// Local APIC base address reported by the MADT.
    pub const fn local_apic_address(&self) -> u32 {
        self.local_apic_address
    }

    /// Number of I/O APICs retained.
    pub const fn io_apic_count(&self) -> usize {
        self.io_count
    }

    /// Iterate over the retained I/O APICs.
    pub fn io_apics(&self) -> impl Iterator<Item = IoApicEntry> + '_ {
        self.io_apics[..self.io_count]
            .iter()
            .filter_map(|entry| *entry)
    }

    /// Number of interrupt source overrides retained.
    pub const fn override_count(&self) -> usize {
        self.override_count
    }

    /// Iterate over the retained overrides.
    pub fn overrides(&self) -> impl Iterator<Item = InterruptOverride> + '_ {
        self.overrides[..self.override_count]
            .iter()
            .filter_map(|entry| *entry)
    }

    /// Resolve an ISA IRQ to a GSI honoring an interrupt source override.
    pub fn gsi_for_isa(&self, source: u8) -> u32 {
        for entry in self.overrides() {
            if entry.bus == 0 && entry.source == source {
                return entry.gsi;
            }
        }
        u32::from(source)
    }

    /// Find the I/O APIC that owns `gsi`.
    pub fn io_apic_for_gsi(&self, gsi: u32) -> Option<IoApicEntry> {
        self.io_apics()
            .find(|entry| gsi >= entry.gsi_base && gsi - entry.gsi_base < 24)
    }

    /// Polarity and trigger decoded from an override `flags` field.
    pub fn iso_flags(&self, source: u8) -> Option<u16> {
        self.overrides()
            .find(|entry| entry.bus == 0 && entry.source == source)
            .map(|entry| entry.flags)
    }
}

/// PCI INTx pin (`INTA#`..`INTD#`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PciIntx {
    Inta,
    Intb,
    Intc,
    Intd,
}

impl PciIntx {
    /// Decode an ACPI `_PRT` pin number (`0..=3`).
    pub const fn from_pin(pin: u8) -> Option<Self> {
        match pin {
            0 => Some(Self::Inta),
            1 => Some(Self::Intb),
            2 => Some(Self::Intc),
            3 => Some(Self::Intd),
            _ => None,
        }
    }

    /// Pin number (`0..=3`).
    pub const fn number(self) -> u8 {
        match self {
            Self::Inta => 0,
            Self::Intb => 1,
            Self::Intc => 2,
            Self::Intd => 3,
        }
    }

    /// Rotate a PCI interrupt pin across device functions (`swizzle`).
    pub const fn swizzle(self, function: u8) -> Self {
        match (self.number() + function) % 4 {
            0 => Self::Inta,
            1 => Self::Intb,
            2 => Self::Intc,
            _ => Self::Intd,
        }
    }
}

/// Source encoded in a `_PRT` entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrtSource {
    /// Direct GSI number.
    Gsi(u32),
    /// Named interrupt link device (four-character ACPI name).
    Link([u8; 4]),
}

/// One decoded `_PRT` entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrtEntry {
    /// Raw ACPI address word (`device << 16 | function << 8 | 0xff`).
    pub address: u32,
    /// INTx pin number (`0..=3`).
    pub pin: u8,
    pub source: PrtSource,
    /// Source index: GSI when `source` is zero, or link index.
    pub source_index: u32,
}

impl PrtEntry {
    /// Device number encoded in the `_PRT` address field.
    pub const fn device(&self) -> u8 {
        (self.address >> 16) as u8
    }

    /// Function number encoded in the `_PRT` address field.
    pub const fn function(&self) -> u8 {
        ((self.address >> 8) & 0xff) as u8
    }

    /// True when the entry matches a device function and pin.
    pub const fn matches(&self, device: u8, function: u8, pin: PciIntx) -> bool {
        self.device() == device
            && (self.function() == 0xff || self.function() == function)
            && self.pin == pin.number()
    }
}

/// Decode a `_PRT` package produced by the AML evaluator.
///
/// The value must be a `Package` of four-element packages:
/// `{ address, pin, source, source_index }`. `source` is either an integer
/// (zero means use `source_index` as GSI, a non-zero integer is a GSI) or a
/// four-byte string/buffer naming an interrupt link device. Entries beyond
/// `out.len()` are ignored.
pub fn parse_prt(value: &AmlValue, out: &mut [PrtEntry]) -> KernelResult<usize> {
    let AmlValue::Package(entries) = value else {
        return Err(KernelError::InvalidArgument);
    };
    let mut count = 0usize;
    for entry in entries {
        if count >= out.len() {
            break;
        }
        if let Some(decoded) = parse_prt_entry(entry)? {
            out[count] = decoded;
            count += 1;
        }
    }
    Ok(count)
}

fn parse_prt_entry(value: &AmlValue) -> KernelResult<Option<PrtEntry>> {
    let AmlValue::Package(fields) = value else {
        return Err(KernelError::InvalidArgument);
    };
    if fields.len() < 4 {
        return Err(KernelError::InvalidArgument);
    }
    let address = u32::try_from(fields[0].as_integer()?).map_err(|_| KernelError::Corrupted)?;
    let pin = u8::try_from(fields[1].as_integer()?).map_err(|_| KernelError::Corrupted)?;
    if pin > 3 {
        return Ok(None);
    }
    let source_index =
        u32::try_from(fields[3].as_integer()?).map_err(|_| KernelError::Corrupted)?;
    let source = match &fields[2] {
        AmlValue::Integer(0) => PrtSource::Gsi(source_index),
        AmlValue::Integer(gsi) => {
            PrtSource::Gsi(u32::try_from(*gsi).map_err(|_| KernelError::Corrupted)?)
        }
        AmlValue::String(bytes) | AmlValue::Buffer(bytes) => {
            if bytes.len() < 4 {
                return Err(KernelError::Corrupted);
            }
            let mut name = [0u8; 4];
            name.copy_from_slice(&bytes[..4]);
            PrtSource::Link(name)
        }
        _ => return Err(KernelError::Corrupted),
    };
    Ok(Some(PrtEntry {
        address,
        pin,
        source,
        source_index,
    }))
}

/// Resolved interrupt route for a PCI INTx pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntxRoute {
    /// Direct GSI routed to an I/O APIC redirection entry.
    Gsi(u32),
    /// Unresolved ACPI link device; firmware/AML link routing is needed.
    Link { name: [u8; 4], index: u32 },
    /// No `_PRT` entry matched the device/pin.
    None,
}

/// Resolve a PCI INTx pin using decoded `_PRT` entries.
///
/// `function` selects between an exact function entry and the wildcard
/// `0xff` function used by many firmware tables.
pub fn route_intx(entries: &[PrtEntry], device: u8, function: u8, pin: PciIntx) -> IntxRoute {
    let matched = entries
        .iter()
        .find(|entry| entry.function() != 0xff && entry.matches(device, function, pin))
        .or_else(|| {
            entries
                .iter()
                .find(|entry| entry.function() == 0xff && entry.matches(device, function, pin))
        });
    match matched {
        Some(entry) => match entry.source {
            PrtSource::Gsi(gsi) => IntxRoute::Gsi(gsi),
            PrtSource::Link(name) => IntxRoute::Link {
                name,
                index: entry.source_index,
            },
        },
        None => IntxRoute::None,
    }
}

/// I/O APIC register selectors.
pub const IOAPIC_REG_ID: u32 = 0x00;
/// I/O APIC version register.
pub const IOAPIC_REG_VERSION: u32 = 0x01;
/// First redirection-table register (2 registers per entry).
pub const IOAPIC_REG_REDIRECTION: u32 = 0x10;
/// I/O APIC MMIO length.
pub const IOAPIC_MMIO_LEN: u64 = 0x1000;
/// Selector register offset.
pub const IOAPIC_IOREGSEL: usize = 0x00;
/// Window register offset.
pub const IOAPIC_IOWIN: usize = 0x10;
/// Delivery mode: fixed.
pub const IOAPIC_DELIVERY_FIXED: u32 = 0;
/// Mask bit in the low redirection dword.
pub const IOAPIC_MASK: u32 = 1 << 16;
/// Level-triggered bit in the low redirection dword.
pub const IOAPIC_TRIGGER_LEVEL: u32 = 1 << 15;
/// Remote IRR bit in the low redirection dword.
pub const IOAPIC_REMOTE_IRR: u32 = 1 << 14;
/// Active-low polarity bit in the low redirection dword.
pub const IOAPIC_POLARITY_LOW: u32 = 1 << 13;
/// MMIO-backed I/O APIC redirection-table programmer.
pub struct IoApic<A: MmioAccess> {
    regs: A,
    io_base: u32,
    id: u8,
    gsi_count: u32,
}

impl<A: MmioAccess> IoApic<A> {
    /// Bind a mapped 4 KiB I/O APIC window to its MADT descriptor.
    pub fn new(regs: A, entry: IoApicEntry) -> KernelResult<Self> {
        if entry.address == 0 || regs.len() < IOAPIC_MMIO_LEN {
            return Err(KernelError::InvalidArgument);
        }
        let mut apic = Self {
            regs,
            io_base: entry.gsi_base,
            id: entry.id,
            gsi_count: 0,
        };
        let version = apic.read_reg(IOAPIC_REG_VERSION)?;
        // Version register bits 23:16 hold the maximum redirection entry.
        apic.gsi_count = ((version >> 16) & 0xff) + 1;
        if apic.gsi_count == 0 || apic.gsi_count > 240 {
            return Err(KernelError::Corrupted);
        }
        Ok(apic)
    }

    /// Hardware APIC ID from the ID register.
    pub fn hardware_id(&mut self) -> KernelResult<u8> {
        Ok((self.read_reg(IOAPIC_REG_ID)? >> 24) as u8)
    }

    /// MADT ID provided by firmware.
    pub const fn id(&self) -> u8 {
        self.id
    }

    /// Base GSI served by this I/O APIC.
    pub const fn gsi_base(&self) -> u32 {
        self.io_base
    }

    /// Number of redirection entries.
    pub const fn gsi_count(&self) -> u32 {
        self.gsi_count
    }

    /// Read one I/O APIC register.
    pub fn read_reg(&mut self, reg: u32) -> KernelResult<u32> {
        self.regs.write_u32(IOAPIC_IOREGSEL, reg)?;
        self.regs.read_u32(IOAPIC_IOWIN)
    }

    /// Write one I/O APIC register.
    pub fn write_reg(&mut self, reg: u32, value: u32) -> KernelResult<()> {
        self.regs.write_u32(IOAPIC_IOREGSEL, reg)?;
        self.regs.write_u32(IOAPIC_IOWIN, value)
    }

    fn entry_offset(&self, gsi: u32) -> KernelResult<u32> {
        if gsi < self.io_base {
            return Err(KernelError::InvalidArgument);
        }
        let index = gsi - self.io_base;
        if index >= self.gsi_count {
            return Err(KernelError::InvalidArgument);
        }
        Ok(IOAPIC_REG_REDIRECTION + index * 2)
    }

    /// Read a redirection entry as the raw 64-bit value.
    pub fn read_redirection(&mut self, gsi: u32) -> KernelResult<u64> {
        let reg = self.entry_offset(gsi)?;
        let low = self.read_reg(reg)?;
        let high = self.read_reg(reg + 1)?;
        Ok(u64::from(low) | (u64::from(high) << 32))
    }

    /// Program a redirection entry for fixed-delivery edge/level interrupt.
    pub fn set_redirection(
        &mut self,
        gsi: u32,
        vector: u8,
        dest_apic_id: u8,
        masked: bool,
        level: bool,
        active_low: bool,
    ) -> KernelResult<()> {
        let reg = self.entry_offset(gsi)?;
        let mut low = u32::from(vector) | (IOAPIC_DELIVERY_FIXED << 8);
        if level {
            low |= IOAPIC_TRIGGER_LEVEL;
        }
        if active_low {
            low |= IOAPIC_POLARITY_LOW;
        }
        if masked {
            low |= IOAPIC_MASK;
        }
        let high = u32::from(dest_apic_id) << 24;
        self.write_reg(reg, low)?;
        self.write_reg(reg + 1, high)
    }

    /// Mask a redirection entry while preserving its vector and destination.
    pub fn set_masked(&mut self, gsi: u32, masked: bool) -> KernelResult<()> {
        let reg = self.entry_offset(gsi)?;
        let mut low = self.read_reg(reg)?;
        if masked {
            low |= IOAPIC_MASK;
        } else {
            low &= !IOAPIC_MASK;
        }
        self.write_reg(reg, low)
    }

    /// Convert ISA override flags (`2 = active high edge`, `0 = conforms`).
    pub const fn decode_iso_flags(flags: u16) -> (bool, bool) {
        // Returns (active_low, level). Bits 0-1 polarity, bits 2-3 trigger.
        let polarity_low = matches!(flags & 0x3, 3);
        let trigger_level = matches!((flags >> 2) & 0x3, 3);
        (polarity_low, trigger_level)
    }

    /// Return the underlying MMIO window.
    pub fn into_inner(self) -> A {
        self.regs
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acpi::test_support::build_table;
    use alloc::string::String;
    use alloc::vec;
    use kernel_core::mmio::MmioRegion;

    fn madt_bytes() -> alloc::vec::Vec<u8> {
        let mut body = vec![0u8; 8];
        body[0..4].copy_from_slice(&0xfee0_0000u32.to_le_bytes());
        // IOAPIC entry: type 1, len 12, id 2, address 0xfec00000, gsi base 0.
        body.extend_from_slice(&[1, 12, 2, 0]);
        body.extend_from_slice(&0xfec0_0000u32.to_le_bytes());
        body.extend_from_slice(&0u32.to_le_bytes());
        // ISO entry: bus 0, source 0 -> gsi 2, flags 0 (conforms).
        body.extend_from_slice(&[2, 10, 0, 0]);
        body.extend_from_slice(&2u32.to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes());
        build_table(crate::acpi::MADT_SIGNATURE, 3, &body)
    }

    #[test]
    fn extracts_ioapic_and_override_from_madt() {
        let bytes = madt_bytes();
        let madt = Madt::parse(&bytes).unwrap();
        let routing = MadtRouting::from_madt(&madt);
        assert_eq!(routing.local_apic_address(), 0xfee0_0000);
        assert_eq!(routing.io_apic_count(), 1);
        let ioapic = routing.io_apics().next().unwrap();
        assert_eq!(ioapic.id, 2);
        assert_eq!(ioapic.address, 0xfec0_0000);
        assert_eq!(routing.override_count(), 1);
        assert_eq!(routing.gsi_for_isa(0), 2);
        assert_eq!(routing.gsi_for_isa(4), 4);
        let owner = routing.io_apic_for_gsi(10).unwrap();
        assert_eq!(owner.address, 0xfec0_0000);
        assert!(routing.io_apic_for_gsi(30).is_none());
    }

    #[test]
    fn intx_swizzle_and_prt_resolution() {
        assert_eq!(PciIntx::Inta.swizzle(0), PciIntx::Inta);
        assert_eq!(PciIntx::Inta.swizzle(1), PciIntx::Intb);
        assert_eq!(PciIntx::Intd.swizzle(1), PciIntx::Inta);
        assert_eq!(PciIntx::from_pin(4), None);

        let entry = PrtEntry {
            address: (0x02 << 16) | 0xff,
            pin: 0,
            source: PrtSource::Gsi(10),
            source_index: 10,
        };
        assert_eq!(
            route_intx(&[entry], 2, 0, PciIntx::Inta),
            IntxRoute::Gsi(10)
        );
        assert_eq!(route_intx(&[entry], 2, 0, PciIntx::Intb), IntxRoute::None);
        assert_eq!(route_intx(&[entry], 3, 0, PciIntx::Inta), IntxRoute::None);

        let link = PrtEntry {
            address: (0x1f << 16) | (0xff << 8),
            pin: 3,
            source: PrtSource::Link(*b"LNKB"),
            source_index: 0,
        };
        assert_eq!(
            route_intx(&[link], 0x1f, 2, PciIntx::Intd),
            IntxRoute::Link {
                name: *b"LNKB",
                index: 0
            }
        );
    }

    #[test]
    fn parses_prt_packages() {
        let entry = AmlValue::Package(vec![
            AmlValue::Integer((1 << 16) | 0xff00),
            AmlValue::Integer(2),
            AmlValue::Integer(0),
            AmlValue::Integer(11),
        ]);
        let prt = AmlValue::Package(vec![entry.clone()]);
        let mut out = [PrtEntry {
            address: 0,
            pin: 0,
            source: PrtSource::Gsi(0),
            source_index: 0,
        }; 4];
        assert_eq!(parse_prt(&prt, &mut out).unwrap(), 1);
        assert_eq!(out[0].address, (1 << 16) | 0xff00);
        assert_eq!(out[0].pin, 2);
        assert_eq!(out[0].source, PrtSource::Gsi(11));
        assert_eq!(out[0].source_index, 11);

        let link = AmlValue::Package(vec![
            AmlValue::Integer(0x1f_ffff),
            AmlValue::Integer(0),
            AmlValue::String(String::from("LNKA").into_bytes()),
            AmlValue::Integer(0),
        ]);
        let prt = AmlValue::Package(vec![link]);
        assert_eq!(parse_prt(&prt, &mut out).unwrap(), 1);
        assert_eq!(out[0].source, PrtSource::Link(*b"LNKA"));
        assert_eq!(
            parse_prt(&AmlValue::Integer(0), &mut out),
            Err(KernelError::InvalidArgument)
        );
    }

    #[test]
    fn ioapic_programs_redirection_entries() {
        let base = kernel_core::mem::PhysAddr::new(0x5000_0000);
        let window = MmioRegion::test_buffer(base, IOAPIC_MMIO_LEN as usize).unwrap();
        // Preload version register response through a wrapper because the
        // select window is write-then-read. We use a small stateful mock.
        struct MockIoApic {
            selector: u32,
            regs: [u32; 0x40],
        }
        impl MmioAccess for MockIoApic {
            fn len(&self) -> u64 {
                IOAPIC_MMIO_LEN
            }
            fn read_u8(&self, _: usize) -> KernelResult<u8> {
                Err(KernelError::NotSupported)
            }
            fn read_u16(&self, _: usize) -> KernelResult<u16> {
                Err(KernelError::NotSupported)
            }
            fn read_u32(&self, offset: usize) -> KernelResult<u32> {
                if offset == IOAPIC_IOWIN {
                    Ok(self.regs[(self.selector as usize) & 0x3f])
                } else {
                    Ok(self.selector)
                }
            }
            fn read_u64(&self, _: usize) -> KernelResult<u64> {
                Err(KernelError::NotSupported)
            }
            fn read_slice(&self, _: usize, _: &mut [u8]) -> KernelResult<()> {
                Err(KernelError::NotSupported)
            }
            fn write_u8(&mut self, _: usize, _: u8) -> KernelResult<()> {
                Err(KernelError::NotSupported)
            }
            fn write_u16(&mut self, _: usize, _: u16) -> KernelResult<()> {
                Err(KernelError::NotSupported)
            }
            fn write_u32(&mut self, offset: usize, value: u32) -> KernelResult<()> {
                if offset == IOAPIC_IOREGSEL {
                    self.selector = value;
                    Ok(())
                } else if offset == IOAPIC_IOWIN {
                    self.regs[(self.selector as usize) & 0x3f] = value;
                    Ok(())
                } else {
                    Err(KernelError::InvalidArgument)
                }
            }
            fn write_u64(&mut self, _: usize, _: u64) -> KernelResult<()> {
                Err(KernelError::NotSupported)
            }
            fn write_slice(&mut self, _: usize, _: &[u8]) -> KernelResult<()> {
                Err(KernelError::NotSupported)
            }
        }
        let mut regs = MockIoApic {
            selector: 0,
            regs: [0; 0x40],
        };
        regs.regs[1] = 0x0017_0011; // version, max entry 0x17 (24 entries)
        regs.regs[0] = 0x0200_0000; // id 2
        drop(window);
        let entry = IoApicEntry {
            id: 2,
            address: 0xfec0_0000,
            gsi_base: 0,
        };
        let mut ioapic = IoApic::new(regs, entry).unwrap();
        assert_eq!(ioapic.gsi_count(), 24);
        assert_eq!(ioapic.hardware_id().unwrap(), 2);
        ioapic
            .set_redirection(10, 0x31, 0x04, false, true, true)
            .unwrap();
        let value = ioapic.read_redirection(10).unwrap();
        let low = value as u32;
        let high = (value >> 32) as u32;
        assert_eq!(low & 0xff, 0x31);
        assert_ne!(low & IOAPIC_TRIGGER_LEVEL, 0);
        assert_ne!(low & IOAPIC_POLARITY_LOW, 0);
        assert_eq!(low & IOAPIC_MASK, 0);
        assert_eq!(high >> 24, 0x04);
        ioapic.set_masked(10, true).unwrap();
        assert_ne!(ioapic.read_redirection(10).unwrap() as u32 & IOAPIC_MASK, 0);
        assert_eq!(
            ioapic.read_redirection(24),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(IoApic::<MmioRegion>::decode_iso_flags(0x3), (true, false));
        assert_eq!(IoApic::<MmioRegion>::decode_iso_flags(0xd), (false, true));
    }
}
