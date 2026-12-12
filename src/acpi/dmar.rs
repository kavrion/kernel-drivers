//! DMAR (DMA Remapping Reporting) table parsing.
//!
//! The DMAR table describes the platform VT-d units: DRHD (DMA Remapping
//! Hardware Unit), RMRR (Reserved Memory Region Reporting) and ATSR (Root
//! Port ATS Capability Reporting). This module validates the table and exposes
//! a borrowed, read-only view of those structures.
//!
//! It deliberately does not program the IOMMU: no register writes, context
//! tables, second-level page tables or fault handling live here. Those are
//! follow-up work for the hardware bring-up phase (F5), once `kernel` maps the
//! DRHD register base and creates domain/context state.

use core::iter::FusedIterator;

use kernel_core::{KernelError, KernelResult};

use super::{MAX_ACPI_TABLE_SIZE, TABLE_HEADER_SIZE, TableHeader, read_u8, read_u16, read_u64};

/// DMAR table signature.
pub const DMAR_SIGNATURE: [u8; 4] = *b"DMAR";
/// Minimum DMAR image: header, host address width, flags and 10 reserved bytes.
pub const DMAR_MIN_SIZE: usize = TABLE_HEADER_SIZE + 12;
/// Offset of the first remapping structure.
pub const DMAR_ENTRIES_OFFSET: usize = DMAR_MIN_SIZE;
/// Offset of the host address width byte.
pub const DMAR_HOST_ADDRESS_WIDTH_OFFSET: usize = TABLE_HEADER_SIZE;
/// Offset of the DMAR flags byte.
pub const DMAR_FLAGS_OFFSET: usize = TABLE_HEADER_SIZE + 1;
/// Size of the common remapping structure header (type and length).
pub const DMAR_STRUCTURE_HEADER_SIZE: usize = 4;

/// Remapping structure type: DMA Remapping Hardware Unit Definition.
pub const DMAR_TYPE_DRHD: u16 = 0;
/// Remapping structure type: Reserved Memory Region Reporting.
pub const DMAR_TYPE_RMRR: u16 = 1;
/// Remapping structure type: Root Port ATS Capability Reporting.
pub const DMAR_TYPE_ATSR: u16 = 2;
/// Remapping structure type: Remapping Hardware Static Affinity.
pub const DMAR_TYPE_RHSA: u16 = 3;
/// Remapping structure type: ACPI Name-space Device Declaration.
pub const DMAR_TYPE_ANDD: u16 = 4;

/// Smallest DRHD structure: header, flags, reserved, segment and register base.
pub const DRHD_MIN_SIZE: usize = 16;
/// Smallest RMRR structure: header, reserved, segment, base and limit.
pub const RMRR_MIN_SIZE: usize = 24;
/// Smallest ATSR structure: header, flags, reserved and segment.
pub const ATSR_MIN_SIZE: usize = 8;
/// Smallest device scope: type, length, enumeration ID and start bus.
pub const DEVICE_SCOPE_HEADER_SIZE: usize = 4;

/// Required alignment of a DRHD register base address.
pub const DRHD_BASE_ALIGNMENT: u64 = 0x1000;
/// Maximum host address width accepted by the parser (ACPI limit).
pub const DMAR_MAX_HOST_ADDRESS_WIDTH: u8 = 63;
/// Maximum number of remapping structures validated in one table.
pub const MAX_DMAR_STRUCTURES: usize = 64;

/// DRHD flag: the unit covers all PCI endpoints not claimed by another unit.
pub const DRHD_FLAG_INCLUDE_PCI_ALL: u8 = 1 << 0;
/// DMAR flag: interrupt remapping is supported.
pub const DMAR_FLAG_INTERRUPT_REMAP: u8 = 1 << 0;
/// DMAR flag: platform requests x2APIC opt-out.
pub const DMAR_FLAG_X2APIC_OPT_OUT: u8 = 1 << 1;
/// DMAR flag: platform is DMA control platform opt-in capable.
pub const DMAR_FLAG_DMA_CTRL_PLATFORM_OPT_IN: u8 = 1 << 2;

/// Device scope type: PCI endpoint device.
pub const SCOPE_TYPE_PCI_ENDPOINT: u8 = 0x01;
/// Device scope type: PCI sub-hierarchy.
pub const SCOPE_TYPE_PCI_SUB_HIERARCHY: u8 = 0x02;
/// Device scope type: I/O APIC.
pub const SCOPE_TYPE_IOAPIC: u8 = 0x03;
/// Device scope type: MSI-capable HPET.
pub const SCOPE_TYPE_MSI_HPET: u8 = 0x04;
/// Device scope type: ACPI name-space device.
pub const SCOPE_TYPE_ACPI_NAMESPACE: u8 = 0x05;

/// DMAR table view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dmar<'a> {
    header: TableHeader,
    host_address_width: u8,
    flags: u8,
    entries: &'a [u8],
}

impl<'a> Dmar<'a> {
    /// Parse and validate a DMAR image.
    ///
    /// The table checksum, minimum length, host address width and every
    /// remapping structure are validated before this value is returned. A
    /// malformed structure is reported as [`KernelError::Corrupted`] instead
    /// of being skipped, because a broken DMAR means the IOMMU description is
    /// untrustworthy.
    pub fn parse(bytes: &'a [u8]) -> KernelResult<Self> {
        let header = TableHeader::parse(bytes)?;
        if !header.has_signature(&DMAR_SIGNATURE) {
            return Err(KernelError::Corrupted);
        }

        let length = header.length as usize;
        if !(DMAR_ENTRIES_OFFSET..=MAX_ACPI_TABLE_SIZE).contains(&length) {
            return Err(KernelError::Corrupted);
        }
        let table = bytes.get(..length).ok_or(KernelError::Corrupted)?;

        let host_address_width = read_u8(table, DMAR_HOST_ADDRESS_WIDTH_OFFSET)?;
        if host_address_width > DMAR_MAX_HOST_ADDRESS_WIDTH {
            return Err(KernelError::Corrupted);
        }
        let flags = read_u8(table, DMAR_FLAGS_OFFSET)?;
        let entries = table
            .get(DMAR_ENTRIES_OFFSET..)
            .ok_or(KernelError::Corrupted)?;
        validate_structures(entries)?;

        Ok(Self {
            header,
            host_address_width,
            flags,
            entries,
        })
    }

    pub const fn header(&self) -> TableHeader {
        self.header
    }

    /// Maximum DMA physical address width reported by the firmware.
    pub const fn host_address_width(&self) -> u8 {
        self.host_address_width
    }

    /// Raw DMAR flags byte; see the `DMAR_FLAG_*` constants.
    pub const fn flags(&self) -> u8 {
        self.flags
    }

    /// Iterate over every remapping structure in table order.
    pub fn units(&self) -> DmarUnits<'a> {
        DmarUnits {
            entries: self.entries,
            offset: 0,
        }
    }

    /// Number of remapping structures (DRHD, RMRR, ATSR and others).
    pub fn unit_count(&self) -> usize {
        self.units().count()
    }

    /// Number of DRHD units.
    pub fn drhd_count(&self) -> usize {
        self.units()
            .filter(|unit| matches!(unit, DmarUnit::Drhd(_)))
            .count()
    }

    /// True when the table describes at least one DMA remapping unit.
    pub fn has_iommu(&self) -> bool {
        self.units().any(|unit| matches!(unit, DmarUnit::Drhd(_)))
    }
}

/// One decoded DMAR remapping structure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DmarUnit<'a> {
    /// DMA Remapping Hardware Unit Definition (type 0).
    Drhd(Drhd<'a>),
    /// Reserved Memory Region Reporting structure (type 1).
    Rmrr(Rmrr<'a>),
    /// Root Port ATS Capability Reporting structure (type 2).
    Atsr(Atsr<'a>),
    /// Structure type not decoded by this parser.
    Other {
        structure_type: u16,
        /// Raw structure bytes, including its four-byte header.
        data: &'a [u8],
    },
}

impl DmarUnit<'_> {
    /// Raw remapping structure type.
    pub const fn structure_type(&self) -> u16 {
        match self {
            Self::Drhd(_) => DMAR_TYPE_DRHD,
            Self::Rmrr(_) => DMAR_TYPE_RMRR,
            Self::Atsr(_) => DMAR_TYPE_ATSR,
            Self::Other { structure_type, .. } => *structure_type,
        }
    }

    /// PCI segment associated with the structure, when it has one.
    pub const fn segment(&self) -> Option<u16> {
        match self {
            Self::Drhd(drhd) => Some(drhd.segment),
            Self::Rmrr(rmrr) => Some(rmrr.segment),
            Self::Atsr(atsr) => Some(atsr.segment),
            Self::Other { .. } => None,
        }
    }
}

/// DRHD structure view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Drhd<'a> {
    /// Raw DRHD flags byte.
    pub flags: u8,
    /// PCI segment group.
    pub segment: u16,
    /// MMIO base address of the remapping unit registers.
    pub register_base: u64,
    scopes: &'a [u8],
}

impl<'a> Drhd<'a> {
    /// True when this unit covers all PCI endpoints not claimed by another one.
    pub const fn includes_all(&self) -> bool {
        self.flags & DRHD_FLAG_INCLUDE_PCI_ALL != 0
    }

    /// Iterate over the device scopes attached to this unit.
    pub fn scopes(&self) -> DeviceScopes<'a> {
        DeviceScopes {
            scopes: self.scopes,
            offset: 0,
        }
    }

    /// Number of device scopes attached to this unit.
    pub fn device_count(&self) -> usize {
        self.scopes().count()
    }
}

/// RMRR structure view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rmrr<'a> {
    /// PCI segment group.
    pub segment: u16,
    /// First reserved physical address (inclusive).
    pub base: u64,
    /// Last reserved physical address (inclusive).
    pub limit: u64,
    scopes: &'a [u8],
}

impl<'a> Rmrr<'a> {
    /// Iterate over the device scopes attached to this region.
    pub fn scopes(&self) -> DeviceScopes<'a> {
        DeviceScopes {
            scopes: self.scopes,
            offset: 0,
        }
    }

    /// Number of device scopes attached to this region.
    pub fn device_count(&self) -> usize {
        self.scopes().count()
    }
}

/// ATSR structure view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Atsr<'a> {
    /// Raw ATSR flags byte.
    pub flags: u8,
    /// PCI segment group.
    pub segment: u16,
    scopes: &'a [u8],
}

impl<'a> Atsr<'a> {
    /// Iterate over the root-port device scopes.
    pub fn scopes(&self) -> DeviceScopes<'a> {
        DeviceScopes {
            scopes: self.scopes,
            offset: 0,
        }
    }

    /// Number of root-port scopes attached to this structure.
    pub fn device_count(&self) -> usize {
        self.scopes().count()
    }
}

/// A device scope entry (`struct acpi_dmar_device_scope` plus its path).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceScope<'a> {
    /// Scope type; see the `SCOPE_TYPE_*` constants.
    pub scope_type: u8,
    /// Enumeration ID (I/O APIC, HPET or ACPI device).
    pub enumeration_id: u8,
    /// First PCI bus covered by the scope.
    pub start_bus: u8,
    /// Raw device/function path bytes.
    pub path: &'a [u8],
}

/// Iterator over DMAR remapping structures.
#[derive(Clone, Copy, Debug)]
pub struct DmarUnits<'a> {
    entries: &'a [u8],
    offset: usize,
}

impl<'a> Iterator for DmarUnits<'a> {
    type Item = DmarUnit<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.offset >= self.entries.len() {
            return None;
        }
        let header_end = self.offset.checked_add(DMAR_STRUCTURE_HEADER_SIZE)?;
        let header = self.entries.get(self.offset..header_end)?;
        let structure_type = u16::from_le_bytes([*header.first()?, *header.get(1)?]);
        let length = usize::from(u16::from_le_bytes([*header.get(2)?, *header.get(3)?]));
        if length < DMAR_STRUCTURE_HEADER_SIZE {
            self.offset = self.entries.len();
            return None;
        }
        let end = self.offset.checked_add(length)?;
        let raw = self.entries.get(self.offset..end)?;
        self.offset = end;
        decode_unit(structure_type, raw)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.entries.len().saturating_sub(self.offset);
        (0, Some(remaining / DMAR_STRUCTURE_HEADER_SIZE))
    }
}

impl FusedIterator for DmarUnits<'_> {}

/// Iterator over device scope entries.
#[derive(Clone, Copy, Debug)]
pub struct DeviceScopes<'a> {
    scopes: &'a [u8],
    offset: usize,
}

impl<'a> Iterator for DeviceScopes<'a> {
    type Item = DeviceScope<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.offset >= self.scopes.len() {
            return None;
        }
        let header_end = self.offset.checked_add(2)?;
        let header = self.scopes.get(self.offset..header_end)?;
        let length = usize::from(*header.get(1)?);
        if length < DEVICE_SCOPE_HEADER_SIZE {
            self.offset = self.scopes.len();
            return None;
        }
        let end = self.offset.checked_add(length)?;
        let raw = self.scopes.get(self.offset..end)?;
        self.offset = end;
        Some(DeviceScope {
            scope_type: *raw.first()?,
            enumeration_id: *raw.get(2)?,
            start_bus: *raw.get(3)?,
            path: raw.get(DEVICE_SCOPE_HEADER_SIZE..)?,
        })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.scopes.len().saturating_sub(self.offset);
        (0, Some(remaining / DEVICE_SCOPE_HEADER_SIZE))
    }
}

impl FusedIterator for DeviceScopes<'_> {}

fn validate_structures(entries: &[u8]) -> KernelResult<()> {
    let mut offset = 0usize;
    let mut count = 0usize;

    while offset < entries.len() {
        let header_end = offset
            .checked_add(DMAR_STRUCTURE_HEADER_SIZE)
            .ok_or(KernelError::Corrupted)?;
        let header = entries
            .get(offset..header_end)
            .ok_or(KernelError::Corrupted)?;
        let structure_type = u16::from_le_bytes([header[0], header[1]]);
        let length = usize::from(u16::from_le_bytes([header[2], header[3]]));
        if length < DMAR_STRUCTURE_HEADER_SIZE {
            return Err(KernelError::Corrupted);
        }
        let end = offset.checked_add(length).ok_or(KernelError::Corrupted)?;
        let raw = entries.get(offset..end).ok_or(KernelError::Corrupted)?;

        match structure_type {
            DMAR_TYPE_DRHD => validate_drhd(raw)?,
            DMAR_TYPE_RMRR => validate_rmrr(raw)?,
            DMAR_TYPE_ATSR => validate_atsr(raw)?,
            _ => {}
        }

        count += 1;
        if count > MAX_DMAR_STRUCTURES {
            return Err(KernelError::Corrupted);
        }
        offset = end;
    }

    Ok(())
}

fn validate_drhd(raw: &[u8]) -> KernelResult<()> {
    if raw.len() < DRHD_MIN_SIZE {
        return Err(KernelError::Corrupted);
    }
    let register_base = read_u64(raw, 8)?;
    if register_base == 0 || !register_base.is_multiple_of(DRHD_BASE_ALIGNMENT) {
        return Err(KernelError::Corrupted);
    }
    validate_scopes(&raw[DRHD_MIN_SIZE..])
}

fn validate_rmrr(raw: &[u8]) -> KernelResult<()> {
    if raw.len() < RMRR_MIN_SIZE {
        return Err(KernelError::Corrupted);
    }
    let base = read_u64(raw, 8)?;
    let limit = read_u64(raw, 16)?;
    if limit < base {
        return Err(KernelError::Corrupted);
    }
    validate_scopes(&raw[RMRR_MIN_SIZE..])
}

fn validate_atsr(raw: &[u8]) -> KernelResult<()> {
    if raw.len() < ATSR_MIN_SIZE {
        return Err(KernelError::Corrupted);
    }
    validate_scopes(&raw[ATSR_MIN_SIZE..])
}

fn validate_scopes(scopes: &[u8]) -> KernelResult<()> {
    let mut offset = 0usize;

    while offset < scopes.len() {
        let header_end = offset.checked_add(2).ok_or(KernelError::Corrupted)?;
        let header = scopes
            .get(offset..header_end)
            .ok_or(KernelError::Corrupted)?;
        let length = usize::from(*header.get(1).ok_or(KernelError::Corrupted)?);
        if length < DEVICE_SCOPE_HEADER_SIZE {
            return Err(KernelError::Corrupted);
        }
        let end = offset.checked_add(length).ok_or(KernelError::Corrupted)?;
        if end > scopes.len() {
            return Err(KernelError::Corrupted);
        }
        offset = end;
    }

    Ok(())
}

fn decode_unit<'a>(structure_type: u16, raw: &'a [u8]) -> Option<DmarUnit<'a>> {
    match structure_type {
        DMAR_TYPE_DRHD => {
            if raw.len() < DRHD_MIN_SIZE {
                return None;
            }
            Some(DmarUnit::Drhd(Drhd {
                flags: *raw.get(4)?,
                segment: read_u16(raw, 6).ok()?,
                register_base: read_u64(raw, 8).ok()?,
                scopes: raw.get(DRHD_MIN_SIZE..)?,
            }))
        }
        DMAR_TYPE_RMRR => {
            if raw.len() < RMRR_MIN_SIZE {
                return None;
            }
            Some(DmarUnit::Rmrr(Rmrr {
                segment: read_u16(raw, 6).ok()?,
                base: read_u64(raw, 8).ok()?,
                limit: read_u64(raw, 16).ok()?,
                scopes: raw.get(RMRR_MIN_SIZE..)?,
            }))
        }
        DMAR_TYPE_ATSR => {
            if raw.len() < ATSR_MIN_SIZE {
                return None;
            }
            Some(DmarUnit::Atsr(Atsr {
                flags: *raw.get(4)?,
                segment: read_u16(raw, 6).ok()?,
                scopes: raw.get(ATSR_MIN_SIZE..)?,
            }))
        }
        _ => Some(DmarUnit::Other {
            structure_type,
            data: raw,
        }),
    }
}

#[cfg(test)]
#[path = "dmar_tests.rs"]
mod tests;
