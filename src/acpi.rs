//! ACPI root pointer, table headers and F0.1 static table parsing.
//!
//! This module covers the discovery vocabulary plus the tables needed by the
//! early boot path: RSDP (v1 and v2), the common 36-byte table header, MADT,
//! MCFG and FADT. Parsers validate signatures, lengths and checksums and do
//! not trust firmware-provided sizes. AML interpretation is out of scope.

use core::iter::FusedIterator;

use kernel_core::mem::PhysAddr;
use kernel_core::{KernelError, KernelResult};

pub mod aml;
pub mod dmar;
pub mod ec;
pub mod irq;
pub mod power;
mod tables;
pub mod tpm2;

pub use dmar::{
    Atsr, DMAR_SIGNATURE, DeviceScope, DeviceScopes, Dmar, DmarUnit, DmarUnits, Drhd, Rmrr,
};
pub use ec::{EcController, EcError, EcStatus};
pub use irq::{
    InterruptOverride, IntxRoute, IoApic, IoApicEntry, MadtRouting, PciIntx, PrtEntry, PrtSource,
    parse_prt, route_intx,
};
pub use power::{
    AcAdapter, Backlight, BatteryInfo, BatteryState, CpuFreqTable, CpuGovernor, CpuIdleState,
    DEFAULT_IDLE_STATES, FadtPower, LidState, Pm1Controller, PowerEvent, ThermalLevel, ThermalZone,
    select_idle_state,
};
pub use tables::{AcpiTables, MAX_ROOT_ENTRIES, MAX_SSDT, RootTableKind, SsdtList, TableRef};
pub use tpm2::{TPM2_SIGNATURE, TPM2_START_METHOD_CRB, TPM2_START_METHOD_TIS, Tpm2, Tpm2LogArea};

/// Upper bound applied to any firmware table image accepted by this crate.
///
/// The kernel uses the same limit when it maps an ACPI table, so discovery
/// never validates or walks more memory than the platform layer exposes.
pub const MAX_ACPI_TABLE_SIZE: usize = 1 << 20;

/// RSDP signature, including the trailing space.
pub const RSDP_SIGNATURE: [u8; 8] = *b"RSD PTR ";
/// Size of the ACPI 1.0 RSDP.
pub const RSDP_V1_SIZE: usize = 20;
/// Size of the ACPI 2.0+ RSDP.
pub const RSDP_V2_SIZE: usize = 36;
/// Size of the common ACPI table header.
pub const TABLE_HEADER_SIZE: usize = 36;
/// Wire size of an ACPI Generic Address Structure.
pub const GAS_SIZE: usize = 12;

/// Root System Description Table signature.
pub const RSDT_SIGNATURE: [u8; 4] = *b"RSDT";
/// Extended System Description Table signature.
pub const XSDT_SIGNATURE: [u8; 4] = *b"XSDT";
/// Fixed ACPI Description Table signature (`FACP`).
pub const FADT_SIGNATURE: [u8; 4] = *b"FACP";
/// Differentiated System Description Table signature.
pub const DSDT_SIGNATURE: [u8; 4] = *b"DSDT";
/// Secondary System Description Table signature.
pub const SSDT_SIGNATURE: [u8; 4] = *b"SSDT";
/// Multiple APIC Description Table signature.
pub const MADT_SIGNATURE: [u8; 4] = *b"APIC";
/// Memory Mapped Configuration space Table signature.
pub const MCFG_SIGNATURE: [u8; 4] = *b"MCFG";
/// System Resource Affinity Table signature.
pub const SRAT_SIGNATURE: [u8; 4] = *b"SRAT";
/// System Locality Information Table signature.
pub const SLIT_SIGNATURE: [u8; 4] = *b"SLIT";

/// Size of one MADT entry header (type and length bytes).
pub const MADT_ENTRY_HEADER_SIZE: usize = 2;
/// Offset of the local APIC address word inside a MADT image.
pub const MADT_LOCAL_APIC_ADDRESS_OFFSET: usize = TABLE_HEADER_SIZE;
/// Offset of the MADT flags word.
pub const MADT_FLAGS_OFFSET: usize = TABLE_HEADER_SIZE + 4;
/// Offset of the first MADT entry.
pub const MADT_ENTRIES_OFFSET: usize = TABLE_HEADER_SIZE + 8;

/// MADT entry type: processor local APIC.
pub const MADT_TYPE_LOCAL_APIC: u8 = 0;
/// MADT entry type: I/O APIC.
pub const MADT_TYPE_IO_APIC: u8 = 1;
/// MADT entry type: interrupt source override.
pub const MADT_TYPE_INTERRUPT_SOURCE_OVERRIDE: u8 = 2;
/// MADT entry type: local APIC NMI.
pub const MADT_TYPE_LOCAL_APIC_NMI: u8 = 4;
/// MADT entry type: processor local x2APIC.
pub const MADT_TYPE_X2APIC: u8 = 9;

/// Reserved bytes between the MCFG header and its first allocation entry.
pub const MCFG_RESERVED_SIZE: usize = 8;
/// Size of one MCFG allocation entry.
pub const MCFG_ENTRY_SIZE: usize = 16;
/// Offset of the first MCFG allocation entry.
pub const MCFG_ENTRIES_OFFSET: usize = TABLE_HEADER_SIZE + MCFG_RESERVED_SIZE;
/// Required alignment of an MCFG base address.
pub const MCFG_BASE_ALIGNMENT: u64 = 0x1000;

/// Smallest FADT image that includes the flags word.
pub const FADT_MIN_SIZE: usize = 116;
/// Offset of the 32-bit DSDT address.
pub const FADT_DSDT_OFFSET: usize = 40;
/// Offset of the 64-bit X_DSDT address (ACPI 2.0+ FADT).
pub const FADT_X_DSDT_OFFSET: usize = 140;
/// Offset of the PM1a control block.
pub const FADT_PM1A_CONTROL_OFFSET: usize = 64;
/// Offset of the PM1b control block.
pub const FADT_PM1B_CONTROL_OFFSET: usize = 68;
/// Offset of the FADT flags word.
pub const FADT_FLAGS_OFFSET: usize = 112;
/// Offset of the reset register (a Generic Address Structure).
pub const FADT_RESET_REGISTER_OFFSET: usize = 116;
/// Offset of the reset value byte.
pub const FADT_RESET_VALUE_OFFSET: usize = 128;

/// Wrapping byte sum used by ACPI checksums.
pub const fn checksum8(bytes: &[u8]) -> u8 {
    let mut sum = 0u8;
    let mut index = 0;
    while index < bytes.len() {
        sum = sum.wrapping_add(bytes[index]);
        index += 1;
    }
    sum
}

/// True when the ACPI checksum invariant (sum modulo 256 == 0) holds.
pub const fn checksum_ok(bytes: &[u8]) -> bool {
    checksum8(bytes) == 0
}

/// Compare two four-byte table signatures.
pub const fn signature_eq(left: &[u8; 4], right: &[u8; 4]) -> bool {
    left[0] == right[0] && left[1] == right[1] && left[2] == right[2] && left[3] == right[3]
}

/// Check whether a raw table buffer starts with `expected`.
pub fn signature_matches(bytes: &[u8], expected: &[u8; 4]) -> bool {
    match bytes.get(..4) {
        Some(signature) => signature == expected.as_slice(),
        None => false,
    }
}

/// Decode a four-byte signature as ASCII, if it is valid UTF-8.
pub fn signature_str(signature: &[u8; 4]) -> Option<&str> {
    core::str::from_utf8(signature).ok()
}

/// Decoded ACPI Root System Description Pointer.
///
/// This is a semantic view of the firmware image: addresses that are absent
/// (zero) are represented as `None`. The wire encoding is 20 bytes for ACPI
/// 1.0 and 36 bytes for ACPI 2.0 and later.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rsdp {
    pub signature: [u8; 8],
    pub checksum: u8,
    pub oem_id: [u8; 6],
    pub revision: u8,
    pub rsdt_address: Option<u32>,
    pub length: u32,
    pub xsdt_address: Option<u64>,
    pub extended_checksum: u8,
    pub reserved: [u8; 3],
}

impl Rsdp {
    /// Parse and validate an RSDP image.
    ///
    /// Accepts a 20-byte ACPI 1.0 RSDP or a 36-byte (or larger) ACPI 2.0+
    /// RSDP. The first-stage checksum always covers 20 bytes; for revision 2
    /// or later the extended checksum covers `length` bytes.
    pub fn parse(bytes: &[u8]) -> KernelResult<Self> {
        Self::validate_bytes(bytes)?;

        let revision = *bytes.get(15).ok_or(KernelError::InvalidArgument)?;
        let rsdt_raw = read_u32(bytes, 16)?;
        let rsdt_address = if rsdt_raw == 0 { None } else { Some(rsdt_raw) };

        let (length, xsdt_address, extended_checksum, reserved) = if revision >= 2 {
            let length = read_u32(bytes, 20)?;
            let xsdt_raw = read_u64(bytes, 24)?;
            let xsdt_address = if xsdt_raw == 0 { None } else { Some(xsdt_raw) };
            (
                length,
                xsdt_address,
                read_u8(bytes, 32)?,
                read_array::<3>(bytes, 33)?,
            )
        } else {
            (RSDP_V1_SIZE as u32, None, 0, [0u8; 3])
        };

        Ok(Self {
            signature: read_array(bytes, 0)?,
            checksum: read_u8(bytes, 8)?,
            oem_id: read_array(bytes, 9)?,
            revision,
            rsdt_address,
            length,
            xsdt_address,
            extended_checksum,
            reserved,
        })
    }

    /// Alias for [`Rsdp::parse`], kept for the original discovery API.
    pub fn from_bytes(bytes: &[u8]) -> KernelResult<Self> {
        Self::parse(bytes)
    }

    /// Validate an RSDP image without retaining it.
    pub fn validate_bytes(bytes: &[u8]) -> KernelResult<()> {
        if bytes.len() < RSDP_V1_SIZE {
            return Err(KernelError::InvalidArgument);
        }
        if read_array::<8>(bytes, 0)? != RSDP_SIGNATURE {
            return Err(KernelError::Corrupted);
        }
        if !checksum_ok(&bytes[..RSDP_V1_SIZE]) {
            return Err(KernelError::Corrupted);
        }

        let revision = read_u8(bytes, 15)?;
        if revision >= 2 {
            if bytes.len() < RSDP_V2_SIZE {
                return Err(KernelError::Corrupted);
            }
            let length = read_u32(bytes, 20)? as usize;
            if length < RSDP_V2_SIZE || length > bytes.len() {
                return Err(KernelError::Corrupted);
            }
            if !checksum_ok(&bytes[..length]) {
                return Err(KernelError::Corrupted);
            }
        }
        Ok(())
    }

    /// Validate the canonical 36-byte representation held by this value.
    pub fn validate(&self) -> KernelResult<()> {
        Self::validate_bytes(&self.to_bytes())
    }

    /// Rebuild the canonical 36-byte RSDP image.
    pub fn to_bytes(&self) -> [u8; RSDP_V2_SIZE] {
        let mut bytes = [0u8; RSDP_V2_SIZE];
        bytes[0..8].copy_from_slice(&self.signature);
        bytes[8] = self.checksum;
        bytes[9..15].copy_from_slice(&self.oem_id);
        bytes[15] = self.revision;
        bytes[16..20].copy_from_slice(&self.rsdt_address.unwrap_or(0).to_le_bytes());
        bytes[20..24].copy_from_slice(&self.length.to_le_bytes());
        bytes[24..32].copy_from_slice(&self.xsdt_address.unwrap_or(0).to_le_bytes());
        bytes[32] = self.extended_checksum;
        bytes[33..36].copy_from_slice(&self.reserved);
        bytes
    }

    pub const fn is_v2(&self) -> bool {
        self.revision >= 2
    }

    /// RSDT physical address, or zero when the firmware did not provide one.
    pub fn rsdt_phys(&self) -> PhysAddr {
        PhysAddr::new(u64::from(self.rsdt_address.unwrap_or(0)))
    }

    /// XSDT physical address for ACPI 2.0+ images that provide one.
    pub fn xsdt_phys(&self) -> Option<PhysAddr> {
        self.xsdt_address.map(PhysAddr::new)
    }
}

/// Common ACPI table header (`struct acpi_table_header`, 36 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TableHeader {
    pub signature: [u8; 4],
    pub length: u32,
    pub revision: u8,
    pub checksum: u8,
    pub oem_id: [u8; 6],
    pub oem_table_id: [u8; 8],
    pub oem_revision: u32,
    pub creator_id: u32,
    pub creator_revision: u32,
}

impl TableHeader {
    /// Decode a header without validating its signature, length or checksum.
    pub fn decode(bytes: &[u8]) -> KernelResult<Self> {
        if bytes.len() < TABLE_HEADER_SIZE {
            return Err(KernelError::InvalidArgument);
        }
        Ok(Self {
            signature: read_array(bytes, 0)?,
            length: read_u32(bytes, 4)?,
            revision: read_u8(bytes, 8)?,
            checksum: read_u8(bytes, 9)?,
            oem_id: read_array(bytes, 10)?,
            oem_table_id: read_array(bytes, 16)?,
            oem_revision: read_u32(bytes, 24)?,
            creator_id: read_u32(bytes, 28)?,
            creator_revision: read_u32(bytes, 32)?,
        })
    }

    /// Decode and validate a header against its table image.
    pub fn parse(bytes: &[u8]) -> KernelResult<Self> {
        let header = Self::decode(bytes)?;
        header.validate(bytes)?;
        Ok(header)
    }

    /// Validate signature, length and checksum against a table image.
    pub fn validate(&self, bytes: &[u8]) -> KernelResult<()> {
        let length = self.length as usize;
        if length < TABLE_HEADER_SIZE || bytes.len() < length {
            return Err(KernelError::Corrupted);
        }
        if !self.signature.iter().all(|byte| byte.is_ascii_graphic()) {
            return Err(KernelError::Corrupted);
        }
        if !checksum_ok(&bytes[..length]) {
            return Err(KernelError::Corrupted);
        }
        Ok(())
    }

    pub const fn has_signature(&self, signature: &[u8; 4]) -> bool {
        signature_eq(&self.signature, signature)
    }

    pub fn signature_str(&self) -> Option<&str> {
        signature_str(&self.signature)
    }
}

/// Decoded MADT entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MadtEntry {
    LocalApic {
        acpi_processor_id: u8,
        apic_id: u8,
        flags: u32,
    },
    IoApic {
        id: u8,
        address: u32,
        gsi_base: u32,
    },
    InterruptSourceOverride {
        bus: u8,
        source: u8,
        gsi: u32,
        flags: u16,
    },
    LocalApicNmi {
        acpi_processor_id: u8,
        flags: u16,
        lint: u8,
    },
    X2Apic {
        apic_id: u32,
        flags: u32,
        acpi_id: u32,
    },
    /// Entry type not decoded by this parser.
    ///
    /// `data_offset` is the offset of the entry payload (after its two-byte
    /// header) from the start of the MADT table. `len` is the raw entry length.
    Other {
        entry_type: u8,
        data_offset: usize,
        len: u8,
    },
}

/// Multiple APIC Description Table view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Madt<'a> {
    header: TableHeader,
    entries: &'a [u8],
    local_apic_address: u32,
    flags: u32,
}

impl<'a> Madt<'a> {
    /// Parse and validate an MADT image.
    pub fn parse(bytes: &'a [u8]) -> KernelResult<Self> {
        let header = TableHeader::parse(bytes)?;
        if !header.has_signature(&MADT_SIGNATURE) {
            return Err(KernelError::Corrupted);
        }

        let length = header.length as usize;
        if length < MADT_ENTRIES_OFFSET {
            return Err(KernelError::Corrupted);
        }
        let table = bytes.get(..length).ok_or(KernelError::Corrupted)?;
        let local_apic_address = read_u32(table, MADT_LOCAL_APIC_ADDRESS_OFFSET)?;
        let flags = read_u32(table, MADT_FLAGS_OFFSET)?;
        let entries = table
            .get(MADT_ENTRIES_OFFSET..)
            .ok_or(KernelError::Corrupted)?;

        Ok(Self {
            header,
            entries,
            local_apic_address,
            flags,
        })
    }

    pub const fn header(&self) -> TableHeader {
        self.header
    }

    pub const fn local_apic_address(&self) -> u32 {
        self.local_apic_address
    }

    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// Number of well-formed entries yielded by [`Madt::entries`].
    pub fn entry_count(&self) -> usize {
        self.entries().count()
    }

    /// Number of processor local APIC entries (type 0).
    pub fn local_apic_count(&self) -> usize {
        self.entries()
            .filter(|entry| matches!(entry, MadtEntry::LocalApic { .. }))
            .count()
    }

    /// Iterate over decoded MADT entries.
    ///
    /// Entries whose length is shorter than their type requires, or that
    /// would extend past the table, are skipped. A malformed framing length
    /// stops the iteration because the next entry cannot be located safely.
    pub fn entries(&self) -> MadtEntries<'_> {
        MadtEntries {
            entries: self.entries,
            offset: 0,
        }
    }
}

/// Iterator over MADT entries.
#[derive(Clone, Copy, Debug)]
pub struct MadtEntries<'a> {
    entries: &'a [u8],
    offset: usize,
}

impl Iterator for MadtEntries<'_> {
    type Item = MadtEntry;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let start = self.offset;
            let header_end = start.checked_add(MADT_ENTRY_HEADER_SIZE)?;
            let header = self.entries.get(start..header_end)?;
            let entry_type = *header.first()?;
            let entry_len = *header.get(1)?;
            let len = usize::from(entry_len);

            if len < MADT_ENTRY_HEADER_SIZE {
                self.offset = self.entries.len();
                return None;
            }
            let end = start.checked_add(len)?;
            if end > self.entries.len() {
                self.offset = self.entries.len();
                return None;
            }
            self.offset = end;

            if let Some(entry) = decode_madt_entry(self.entries, start, entry_type, entry_len) {
                return Some(entry);
            }
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.entries.len().saturating_sub(self.offset);
        (0, Some(remaining / MADT_ENTRY_HEADER_SIZE))
    }
}

impl FusedIterator for MadtEntries<'_> {}

fn decode_madt_entry(
    entries: &[u8],
    start: usize,
    entry_type: u8,
    entry_len: u8,
) -> Option<MadtEntry> {
    let payload = start.checked_add(MADT_ENTRY_HEADER_SIZE)?;
    let len = usize::from(entry_len);
    let payload_len = len.checked_sub(MADT_ENTRY_HEADER_SIZE)?;

    match entry_type {
        MADT_TYPE_LOCAL_APIC => {
            if payload_len < 6 {
                return None;
            }
            Some(MadtEntry::LocalApic {
                acpi_processor_id: *entries.get(payload)?,
                apic_id: *entries.get(payload + 1)?,
                flags: read_u32(entries, payload + 2).ok()?,
            })
        }
        MADT_TYPE_IO_APIC => {
            if payload_len < 10 {
                return None;
            }
            Some(MadtEntry::IoApic {
                id: *entries.get(payload)?,
                address: read_u32(entries, payload + 2).ok()?,
                gsi_base: read_u32(entries, payload + 6).ok()?,
            })
        }
        MADT_TYPE_INTERRUPT_SOURCE_OVERRIDE => {
            if payload_len < 8 {
                return None;
            }
            Some(MadtEntry::InterruptSourceOverride {
                bus: *entries.get(payload)?,
                source: *entries.get(payload + 1)?,
                gsi: read_u32(entries, payload + 2).ok()?,
                flags: read_u16(entries, payload + 6).ok()?,
            })
        }
        MADT_TYPE_LOCAL_APIC_NMI => {
            if payload_len < 4 {
                return None;
            }
            Some(MadtEntry::LocalApicNmi {
                acpi_processor_id: *entries.get(payload)?,
                flags: read_u16(entries, payload + 1).ok()?,
                lint: *entries.get(payload + 3)?,
            })
        }
        MADT_TYPE_X2APIC => {
            if payload_len < 14 {
                return None;
            }
            Some(MadtEntry::X2Apic {
                apic_id: read_u32(entries, payload + 2).ok()?,
                flags: read_u32(entries, payload + 6).ok()?,
                acpi_id: read_u32(entries, payload + 10).ok()?,
            })
        }
        _ => Some(MadtEntry::Other {
            entry_type,
            data_offset: MADT_ENTRIES_OFFSET.checked_add(payload)?,
            len: entry_len,
        }),
    }
}

/// One 16-byte MCFG allocation entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct McfgEntry {
    pub base_address: u64,
    pub segment: u16,
    pub bus_start: u8,
    pub bus_end: u8,
}

/// Memory Mapped Configuration space Table view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mcfg<'a> {
    header: TableHeader,
    entries: &'a [u8],
}

impl<'a> Mcfg<'a> {
    /// Parse and validate an MCFG image.
    ///
    /// The table must contain the eight reserved bytes and a whole number of
    /// 16-byte allocation entries. Each base address must be 4 KiB aligned.
    pub fn parse(bytes: &'a [u8]) -> KernelResult<Self> {
        let header = TableHeader::parse(bytes)?;
        if !header.has_signature(&MCFG_SIGNATURE) {
            return Err(KernelError::Corrupted);
        }

        let length = header.length as usize;
        if length < MCFG_ENTRIES_OFFSET {
            return Err(KernelError::Corrupted);
        }
        let payload_len = length - MCFG_ENTRIES_OFFSET;
        if !payload_len.is_multiple_of(MCFG_ENTRY_SIZE) {
            return Err(KernelError::Corrupted);
        }

        let table = bytes.get(..length).ok_or(KernelError::Corrupted)?;
        let entries = table
            .get(MCFG_ENTRIES_OFFSET..)
            .ok_or(KernelError::Corrupted)?;
        for chunk in entries.as_chunks::<MCFG_ENTRY_SIZE>().0 {
            let base_address = read_u64(chunk, 0)?;
            if !base_address.is_multiple_of(MCFG_BASE_ALIGNMENT) {
                return Err(KernelError::Corrupted);
            }
        }

        Ok(Self { header, entries })
    }

    pub const fn header(&self) -> TableHeader {
        self.header
    }

    /// Number of allocation entries in the table.
    pub const fn entry_count(&self) -> usize {
        self.entries.len() / MCFG_ENTRY_SIZE
    }

    /// Iterate over MCFG allocation entries.
    pub fn entries(&self) -> McfgEntries<'_> {
        McfgEntries {
            entries: self.entries,
            offset: 0,
        }
    }
}

/// Iterator over MCFG allocation entries.
#[derive(Clone, Copy, Debug)]
pub struct McfgEntries<'a> {
    entries: &'a [u8],
    offset: usize,
}

impl Iterator for McfgEntries<'_> {
    type Item = McfgEntry;

    fn next(&mut self) -> Option<Self::Item> {
        let end = self.offset.checked_add(MCFG_ENTRY_SIZE)?;
        let chunk = self.entries.get(self.offset..end)?;
        self.offset = end;
        Some(McfgEntry {
            base_address: read_u64(chunk, 0).ok()?,
            segment: read_u16(chunk, 8).ok()?,
            bus_start: read_u8(chunk, 10).ok()?,
            bus_end: read_u8(chunk, 11).ok()?,
        })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.entries.len().saturating_sub(self.offset);
        let count = remaining / MCFG_ENTRY_SIZE;
        (count, Some(count))
    }
}

impl ExactSizeIterator for McfgEntries<'_> {}
impl FusedIterator for McfgEntries<'_> {}

/// Decoded ACPI Generic Address Structure (12 wire bytes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GenericAddress {
    pub address_space: u8,
    pub bit_width: u8,
    pub bit_offset: u8,
    pub access_width: u8,
    pub address: u64,
}

impl GenericAddress {
    /// Wire size of the structure.
    pub const SIZE: usize = GAS_SIZE;

    /// Decode a Generic Address Structure from its first 12 bytes.
    pub fn parse(bytes: &[u8]) -> KernelResult<Self> {
        if bytes.len() < GAS_SIZE {
            return Err(KernelError::InvalidArgument);
        }
        Ok(Self {
            address_space: read_u8(bytes, 0)?,
            bit_width: read_u8(bytes, 1)?,
            bit_offset: read_u8(bytes, 2)?,
            access_width: read_u8(bytes, 3)?,
            address: read_u64(bytes, 4)?,
        })
    }

    /// Encode the structure back to its 12-byte wire form.
    pub fn to_bytes(&self) -> [u8; GAS_SIZE] {
        let mut bytes = [0u8; GAS_SIZE];
        bytes[0] = self.address_space;
        bytes[1] = self.bit_width;
        bytes[2] = self.bit_offset;
        bytes[3] = self.access_width;
        bytes[4..12].copy_from_slice(&self.address.to_le_bytes());
        bytes
    }

    /// True when no register is described.
    pub const fn is_empty(&self) -> bool {
        self.address_space == 0
            && self.bit_width == 0
            && self.bit_offset == 0
            && self.access_width == 0
            && self.address == 0
    }
}

/// Fixed ACPI Description Table view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fadt {
    pub header: TableHeader,
    pub reset_register: GenericAddress,
    pub reset_value: u8,
    pub flags: u32,
    pub pm1a_control: u32,
    pub pm1b_control: u32,
    /// Legacy 32-bit DSDT address, when the field is present and non-zero.
    pub dsdt: Option<u32>,
    /// 64-bit X_DSDT address (ACPI 2.0+), when present and non-zero.
    pub x_dsdt: Option<u64>,
}

impl Fadt {
    /// Parse and validate a FADT (`FACP`) image.
    ///
    /// ACPI 1.0 tables are accepted; fields that only exist in later
    /// revisions are reported as zero when the table is too short.
    pub fn parse(bytes: &[u8]) -> KernelResult<Self> {
        let header = TableHeader::parse(bytes)?;
        if !header.has_signature(&FADT_SIGNATURE) {
            return Err(KernelError::Corrupted);
        }

        let length = header.length as usize;
        if length < FADT_MIN_SIZE {
            return Err(KernelError::Corrupted);
        }
        let table = bytes.get(..length).ok_or(KernelError::Corrupted)?;

        let pm1a_control = read_u32(table, FADT_PM1A_CONTROL_OFFSET)?;
        let pm1b_control = read_u32(table, FADT_PM1B_CONTROL_OFFSET)?;
        let flags = read_u32(table, FADT_FLAGS_OFFSET)?;

        let (reset_register, reset_value) = if length > FADT_RESET_VALUE_OFFSET {
            let end = FADT_RESET_REGISTER_OFFSET + GAS_SIZE;
            let gas = table
                .get(FADT_RESET_REGISTER_OFFSET..end)
                .ok_or(KernelError::Corrupted)?;
            (
                GenericAddress::parse(gas)?,
                read_u8(table, FADT_RESET_VALUE_OFFSET)?,
            )
        } else {
            (GenericAddress::default(), 0)
        };

        let dsdt = if length >= FADT_DSDT_OFFSET + 4 {
            let address = read_u32(table, FADT_DSDT_OFFSET)?;
            (address != 0).then_some(address)
        } else {
            None
        };
        let x_dsdt = if length >= FADT_X_DSDT_OFFSET + 8 {
            let address = read_u64(table, FADT_X_DSDT_OFFSET)?;
            (address != 0).then_some(address)
        } else {
            None
        };

        Ok(Self {
            header,
            reset_register,
            reset_value,
            flags,
            pm1a_control,
            pm1b_control,
            dsdt,
            x_dsdt,
        })
    }

    /// Published DSDT address, preferring the 64-bit X_DSDT field.
    pub fn dsdt_address(&self) -> Option<u64> {
        self.x_dsdt.or(self.dsdt.map(u64::from))
    }

    /// PM1a control block I/O port.
    pub const fn pm1a_control_block(&self) -> u32 {
        self.pm1a_control
    }

    /// PM1b control block I/O port.
    pub const fn pm1b_control_block(&self) -> u32 {
        self.pm1b_control
    }
}

fn read_array<const N: usize>(bytes: &[u8], offset: usize) -> KernelResult<[u8; N]> {
    let end = offset.checked_add(N).ok_or(KernelError::InvalidArgument)?;
    let slice = bytes.get(offset..end).ok_or(KernelError::InvalidArgument)?;
    let mut output = [0u8; N];
    output.copy_from_slice(slice);
    Ok(output)
}

fn read_u8(bytes: &[u8], offset: usize) -> KernelResult<u8> {
    bytes
        .get(offset)
        .copied()
        .ok_or(KernelError::InvalidArgument)
}

fn read_u16(bytes: &[u8], offset: usize) -> KernelResult<u16> {
    Ok(u16::from_le_bytes(read_array(bytes, offset)?))
}

fn read_u32(bytes: &[u8], offset: usize) -> KernelResult<u32> {
    Ok(u32::from_le_bytes(read_array(bytes, offset)?))
}

fn read_u64(bytes: &[u8], offset: usize) -> KernelResult<u64> {
    Ok(u64::from_le_bytes(read_array(bytes, offset)?))
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::{RSDP_SIGNATURE, RSDP_V1_SIZE, RSDP_V2_SIZE, TABLE_HEADER_SIZE, checksum8};

    /// Recompute the table checksum byte at offset 9.
    pub(crate) fn seal_table(table: &mut [u8]) {
        table[9] = 0;
        let sum = checksum8(table);
        table[9] = 0u8.wrapping_sub(sum);
    }

    /// Build a checksum-valid table with a synthetic header and `body`.
    pub(crate) fn build_table(signature: [u8; 4], revision: u8, body: &[u8]) -> Vec<u8> {
        let mut table = vec![0u8; TABLE_HEADER_SIZE + body.len()];
        let length = table.len() as u32;
        table[0..4].copy_from_slice(&signature);
        table[4..8].copy_from_slice(&length.to_le_bytes());
        table[8] = revision;
        table[10..16].copy_from_slice(b"KERNEL");
        table[16..24].copy_from_slice(b"KERNEL  ");
        table[24..28].copy_from_slice(&1u32.to_le_bytes());
        table[28..32].copy_from_slice(b"KRNL");
        table[32..36].copy_from_slice(&1u32.to_le_bytes());
        table[TABLE_HEADER_SIZE..].copy_from_slice(body);
        seal_table(&mut table);
        table
    }

    /// Build an ACPI 2.0 RSDP pointing at a synthetic XSDT and/or RSDT.
    pub(crate) fn build_rsdp(xsdt: Option<u64>, rsdt: Option<u32>) -> Vec<u8> {
        let mut bytes = vec![0u8; RSDP_V2_SIZE];
        bytes[0..8].copy_from_slice(&RSDP_SIGNATURE);
        bytes[9..15].copy_from_slice(b"KERNEL");
        bytes[15] = 2;
        bytes[16..20].copy_from_slice(&rsdt.unwrap_or(0).to_le_bytes());
        bytes[20..24].copy_from_slice(&(RSDP_V2_SIZE as u32).to_le_bytes());
        bytes[24..32].copy_from_slice(&xsdt.unwrap_or(0).to_le_bytes());
        bytes[8] = 0;
        let sum = checksum8(&bytes[..RSDP_V1_SIZE]);
        bytes[8] = 0u8.wrapping_sub(sum);
        bytes[32] = 0;
        let sum = checksum8(&bytes);
        bytes[32] = 0u8.wrapping_sub(sum);
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::size_of;

    fn valid_rsdp() -> [u8; RSDP_V2_SIZE] {
        let mut bytes = [0u8; RSDP_V2_SIZE];
        bytes[0..8].copy_from_slice(&RSDP_SIGNATURE);
        bytes[9..15].copy_from_slice(b"KERNEL");
        bytes[15] = 2;
        bytes[16..20].copy_from_slice(&0x1000u32.to_le_bytes());
        bytes[20..24].copy_from_slice(&(RSDP_V2_SIZE as u32).to_le_bytes());
        bytes[24..32].copy_from_slice(&0x2000u64.to_le_bytes());
        bytes[8] = 0;
        bytes[32] = 0;

        let sum = checksum8(&bytes[..RSDP_V1_SIZE]);
        bytes[8] = 0u8.wrapping_sub(sum);
        let sum = checksum8(&bytes);
        bytes[32] = 0u8.wrapping_sub(sum);
        bytes
    }

    fn valid_rsdp_v1() -> [u8; RSDP_V1_SIZE] {
        let mut bytes = [0u8; RSDP_V1_SIZE];
        bytes[0..8].copy_from_slice(&RSDP_SIGNATURE);
        bytes[9..15].copy_from_slice(b"KERNEL");
        bytes[15] = 0;
        bytes[16..20].copy_from_slice(&0x1000u32.to_le_bytes());

        let sum = checksum8(&bytes);
        bytes[8] = 0u8.wrapping_sub(sum);
        bytes
    }

    fn valid_table_header() -> [u8; TABLE_HEADER_SIZE] {
        let mut bytes = [0u8; TABLE_HEADER_SIZE];
        bytes[0..4].copy_from_slice(&FADT_SIGNATURE);
        bytes[4..8].copy_from_slice(&(TABLE_HEADER_SIZE as u32).to_le_bytes());
        bytes[8] = 6;
        bytes[10..16].copy_from_slice(b"KERNEL");
        bytes[16..24].copy_from_slice(b"KERNEL  ");
        bytes[24..28].copy_from_slice(&1u32.to_le_bytes());
        bytes[28..32].copy_from_slice(b"KRNL");
        bytes[32..36].copy_from_slice(&1u32.to_le_bytes());

        let sum = checksum8(&bytes);
        bytes[9] = 0u8.wrapping_sub(sum);
        bytes
    }

    fn seal_table(bytes: &mut [u8]) {
        bytes[9] = 0;
        let sum = checksum8(bytes);
        bytes[9] = 0u8.wrapping_sub(sum);
    }

    fn build_table(signature: [u8; 4], revision: u8, body: &[u8]) -> Vec<u8> {
        let mut table = vec![0u8; TABLE_HEADER_SIZE + body.len()];
        let length = table.len() as u32;
        table[0..4].copy_from_slice(&signature);
        table[4..8].copy_from_slice(&length.to_le_bytes());
        table[8] = revision;
        table[10..16].copy_from_slice(b"KERNEL");
        table[16..24].copy_from_slice(b"KERNEL  ");
        table[24..28].copy_from_slice(&1u32.to_le_bytes());
        table[28..32].copy_from_slice(b"KRNL");
        table[32..36].copy_from_slice(&1u32.to_le_bytes());
        table[TABLE_HEADER_SIZE..].copy_from_slice(body);
        seal_table(&mut table);
        table
    }

    fn mcfg_entry(base: u64, segment: u16, bus_start: u8, bus_end: u8) -> [u8; MCFG_ENTRY_SIZE] {
        let mut bytes = [0u8; MCFG_ENTRY_SIZE];
        bytes[0..8].copy_from_slice(&base.to_le_bytes());
        bytes[8..10].copy_from_slice(&segment.to_le_bytes());
        bytes[10] = bus_start;
        bytes[11] = bus_end;
        bytes
    }

    #[test]
    fn checksum_detects_corruption() {
        let mut framed = [1u8, 2, 3, 4, 0];
        framed[4] = 0u8.wrapping_sub(checksum8(&framed[..4]));
        assert!(checksum_ok(&framed));

        framed[0] ^= 0x80;
        assert!(!checksum_ok(&framed));

        assert_eq!(checksum8(&[1, 2, 3]), 6);
        assert_eq!(checksum8(&[]), 0);
    }

    #[test]
    fn rsdp_v2_validates_and_parses() {
        let bytes = valid_rsdp();
        assert!(Rsdp::validate_bytes(&bytes).is_ok());

        let rsdp = Rsdp::from_bytes(&bytes).unwrap();
        assert!(rsdp.is_v2());
        assert_eq!(rsdp.revision, 2);
        assert_eq!(rsdp.length, RSDP_V2_SIZE as u32);
        assert_eq!(rsdp.rsdt_address, Some(0x1000));
        assert_eq!(rsdp.xsdt_address, Some(0x2000));
        assert_eq!(rsdp.rsdt_phys().get(), 0x1000);
        assert_eq!(rsdp.xsdt_phys().map(PhysAddr::get), Some(0x2000));
        assert!(rsdp.validate().is_ok());

        let parsed = Rsdp::parse(&bytes).unwrap();
        assert_eq!(parsed, rsdp);
    }

    #[test]
    fn rsdp_v1_parses_without_xsdt() {
        let bytes = valid_rsdp_v1();
        assert!(Rsdp::validate_bytes(&bytes).is_ok());

        let rsdp = Rsdp::parse(&bytes).unwrap();
        assert!(!rsdp.is_v2());
        assert_eq!(rsdp.revision, 0);
        assert_eq!(rsdp.length, RSDP_V1_SIZE as u32);
        assert_eq!(rsdp.rsdt_address, Some(0x1000));
        assert_eq!(rsdp.xsdt_address, None);
        assert_eq!(rsdp.xsdt_phys(), None);
        assert_eq!(rsdp.rsdt_phys().get(), 0x1000);
        assert!(rsdp.validate().is_ok());
    }

    #[test]
    fn rsdp_rejects_bad_signature_and_checksums() {
        let bytes = valid_rsdp();

        let mut bad_signature = bytes;
        bad_signature[0] = b'X';
        assert_eq!(
            Rsdp::from_bytes(&bad_signature),
            Err(KernelError::Corrupted)
        );

        let mut bad_v1 = bytes;
        bad_v1[9] ^= 1;
        assert_eq!(Rsdp::from_bytes(&bad_v1), Err(KernelError::Corrupted));

        let mut bad_v2 = bytes;
        bad_v2[33] ^= 1;
        assert_eq!(Rsdp::from_bytes(&bad_v2), Err(KernelError::Corrupted));

        assert_eq!(
            Rsdp::validate_bytes(&[0u8; 8]),
            Err(KernelError::InvalidArgument)
        );
    }

    #[test]
    fn rsdp_rejects_bad_v2_length() {
        let mut bytes = valid_rsdp();
        bytes[20..24].copy_from_slice(&(RSDP_V2_SIZE as u32 - 1).to_le_bytes());
        assert_eq!(Rsdp::parse(&bytes), Err(KernelError::Corrupted));

        let mut bytes = valid_rsdp();
        bytes[20..24].copy_from_slice(&((RSDP_V2_SIZE + 1) as u32).to_le_bytes());
        assert_eq!(Rsdp::parse(&bytes), Err(KernelError::Corrupted));
    }

    #[test]
    fn table_header_validates_signature_and_checksum() {
        assert_eq!(size_of::<TableHeader>(), TABLE_HEADER_SIZE);
        let bytes = valid_table_header();
        let header = TableHeader::parse(&bytes).unwrap();
        assert!(header.has_signature(&FADT_SIGNATURE));
        assert_eq!(header.signature_str(), Some("FACP"));
        assert!(signature_matches(&bytes, &FADT_SIGNATURE));
        assert!(header.validate(&bytes).is_ok());

        let mut bad = bytes;
        bad[10] ^= 1;
        assert_eq!(header.validate(&bad), Err(KernelError::Corrupted));
        assert_eq!(TableHeader::parse(&bad), Err(KernelError::Corrupted));

        let mut bad_signature = bytes;
        bad_signature[0] = 0;
        assert_eq!(
            TableHeader::parse(&bad_signature),
            Err(KernelError::Corrupted)
        );

        let mut bad_length = bytes;
        bad_length[4..8].copy_from_slice(&0u32.to_le_bytes());
        let decoded = TableHeader::decode(&bad_length).unwrap();
        assert_eq!(decoded.validate(&bad_length), Err(KernelError::Corrupted));
        assert_eq!(TableHeader::parse(&bad_length), Err(KernelError::Corrupted));

        assert_eq!(
            TableHeader::parse(&[0u8; 4]),
            Err(KernelError::InvalidArgument)
        );
    }

    #[test]
    fn signature_helpers_are_exact() {
        assert!(signature_eq(&RSDT_SIGNATURE, b"RSDT"));
        assert!(!signature_eq(&RSDT_SIGNATURE, b"XSDT"));
        assert!(signature_matches(b"XSDT....", &XSDT_SIGNATURE));
        assert!(!signature_matches(b"XSD", &XSDT_SIGNATURE));
        assert_eq!(signature_str(&MCFG_SIGNATURE), Some("MCFG"));
    }

    #[test]
    fn madt_parses_entries_and_skips_malformed() {
        let mut body = vec![0u8; 8];
        body[0..4].copy_from_slice(&0xFEE0_0000u32.to_le_bytes());
        body[4..8].copy_from_slice(&1u32.to_le_bytes());

        body.extend_from_slice(&[MADT_TYPE_LOCAL_APIC, 8, 1, 2]);
        body.extend_from_slice(&3u32.to_le_bytes());

        // Type 0 requires eight bytes; this entry is skipped.
        body.extend_from_slice(&[MADT_TYPE_LOCAL_APIC, 4, 9, 9]);

        body.extend_from_slice(&[MADT_TYPE_IO_APIC, 12, 0, 0]);
        body.extend_from_slice(&0xFEC0_0000u32.to_le_bytes());
        body.extend_from_slice(&0u32.to_le_bytes());

        body.extend_from_slice(&[MADT_TYPE_INTERRUPT_SOURCE_OVERRIDE, 10, 0, 2]);
        body.extend_from_slice(&9u32.to_le_bytes());
        body.extend_from_slice(&0x000Fu16.to_le_bytes());

        body.extend_from_slice(&[MADT_TYPE_LOCAL_APIC_NMI, 6, 0xFF, 0x05, 0x00, 0x07]);

        body.extend_from_slice(&[MADT_TYPE_X2APIC, 16, 0, 0]);
        body.extend_from_slice(&0x10u32.to_le_bytes());
        body.extend_from_slice(&1u32.to_le_bytes());
        body.extend_from_slice(&2u32.to_le_bytes());

        body.extend_from_slice(&[0x80, 4, 0xAA, 0xBB]);

        let bytes = build_table(MADT_SIGNATURE, 5, &body);
        let madt = Madt::parse(&bytes).unwrap();
        assert!(madt.header().has_signature(&MADT_SIGNATURE));
        assert_eq!(madt.local_apic_address(), 0xFEE0_0000);
        assert_eq!(madt.flags(), 1);
        assert_eq!(madt.entry_count(), 6);
        assert_eq!(madt.local_apic_count(), 1);

        let entries: Vec<_> = madt.entries().collect();
        assert_eq!(entries.len(), 6);
        assert_eq!(
            entries[0],
            MadtEntry::LocalApic {
                acpi_processor_id: 1,
                apic_id: 2,
                flags: 3,
            }
        );
        assert_eq!(
            entries[1],
            MadtEntry::IoApic {
                id: 0,
                address: 0xFEC0_0000,
                gsi_base: 0,
            }
        );
        assert_eq!(
            entries[2],
            MadtEntry::InterruptSourceOverride {
                bus: 0,
                source: 2,
                gsi: 9,
                flags: 0x000F,
            }
        );
        assert_eq!(
            entries[3],
            MadtEntry::LocalApicNmi {
                acpi_processor_id: 0xFF,
                flags: 5,
                lint: 7,
            }
        );
        assert_eq!(
            entries[4],
            MadtEntry::X2Apic {
                apic_id: 0x10,
                flags: 1,
                acpi_id: 2,
            }
        );
        match entries[5] {
            MadtEntry::Other {
                entry_type,
                data_offset,
                len,
            } => {
                assert_eq!(entry_type, 0x80);
                assert_eq!(len, 4);
                assert_eq!(data_offset, TABLE_HEADER_SIZE + 64 + MADT_ENTRY_HEADER_SIZE);
            }
            other => panic!("unexpected entry: {other:?}"),
        }
    }

    #[test]
    fn madt_rejects_bad_signature_checksum_and_short_table() {
        let body = [0u8; 8];

        let mut bad_signature = build_table(MADT_SIGNATURE, 5, &body);
        bad_signature[0] = b'X';
        assert_eq!(Madt::parse(&bad_signature), Err(KernelError::Corrupted));

        let mut bad_checksum = build_table(MADT_SIGNATURE, 5, &body);
        bad_checksum[10] ^= 1;
        assert_eq!(Madt::parse(&bad_checksum), Err(KernelError::Corrupted));

        let short = build_table(MADT_SIGNATURE, 5, &[0u8; 4]);
        assert_eq!(Madt::parse(&short), Err(KernelError::Corrupted));
    }

    #[test]
    fn mcfg_parses_two_allocations() {
        let mut body = vec![0u8; MCFG_RESERVED_SIZE];
        body.extend_from_slice(&mcfg_entry(0xE000_0000, 0, 0, 0xFF));
        body.extend_from_slice(&mcfg_entry(0xE100_0000, 1, 0, 0x1F));

        let bytes = build_table(MCFG_SIGNATURE, 1, &body);
        let mcfg = Mcfg::parse(&bytes).unwrap();
        assert!(mcfg.header().has_signature(&MCFG_SIGNATURE));
        assert_eq!(mcfg.entry_count(), 2);

        let entries: Vec<_> = mcfg.entries().collect();
        assert_eq!(
            entries,
            vec![
                McfgEntry {
                    base_address: 0xE000_0000,
                    segment: 0,
                    bus_start: 0,
                    bus_end: 0xFF,
                },
                McfgEntry {
                    base_address: 0xE100_0000,
                    segment: 1,
                    bus_start: 0,
                    bus_end: 0x1F,
                },
            ]
        );
    }

    #[test]
    fn mcfg_rejects_bad_length_and_unaligned_base() {
        let mut body = vec![0u8; MCFG_RESERVED_SIZE];
        body.extend_from_slice(&[0u8; MCFG_ENTRY_SIZE - 4]);
        let bad_length = build_table(MCFG_SIGNATURE, 1, &body);
        assert_eq!(Mcfg::parse(&bad_length), Err(KernelError::Corrupted));

        let mut body = vec![0u8; MCFG_RESERVED_SIZE];
        body.extend_from_slice(&mcfg_entry(0x1001, 0, 0, 1));
        let bad_alignment = build_table(MCFG_SIGNATURE, 1, &body);
        assert_eq!(Mcfg::parse(&bad_alignment), Err(KernelError::Corrupted));
    }

    #[test]
    fn fadt_parses_reset_and_power_fields() {
        let mut body = vec![0u8; 240];
        body[28..32].copy_from_slice(&0x0800u32.to_le_bytes());
        body[32..36].copy_from_slice(&0x0804u32.to_le_bytes());
        body[76..80].copy_from_slice(&1u32.to_le_bytes());
        body[80] = 0;
        body[81] = 8;
        body[82] = 0;
        body[83] = 1;
        body[84..92].copy_from_slice(&0xCF9u64.to_le_bytes());
        body[92] = 0x0E;

        let bytes = build_table(FADT_SIGNATURE, 6, &body);
        let fadt = Fadt::parse(&bytes).unwrap();
        assert!(fadt.header.has_signature(&FADT_SIGNATURE));
        assert_eq!(fadt.pm1a_control, 0x0800);
        assert_eq!(fadt.pm1b_control, 0x0804);
        assert_eq!(fadt.pm1a_control_block(), 0x0800);
        assert_eq!(fadt.pm1b_control_block(), 0x0804);
        assert_eq!(fadt.flags, 1);
        assert_eq!(fadt.reset_register.address_space, 0);
        assert_eq!(fadt.reset_register.bit_width, 8);
        assert_eq!(fadt.reset_register.address, 0xCF9);
        assert_eq!(fadt.reset_value, 0x0E);
        assert!(fadt.reset_register.to_bytes().len() == GAS_SIZE);
    }

    #[test]
    fn fadt_accepts_acpi_1_0_size_and_rejects_short_tables() {
        let bytes = build_table(FADT_SIGNATURE, 1, &[0u8; FADT_MIN_SIZE - TABLE_HEADER_SIZE]);
        let fadt = Fadt::parse(&bytes).unwrap();
        assert!(fadt.reset_register.is_empty());
        assert_eq!(fadt.reset_value, 0);

        let short = build_table(FADT_SIGNATURE, 1, &[0u8; 40]);
        assert_eq!(Fadt::parse(&short), Err(KernelError::Corrupted));
    }

    #[test]
    fn fadt_rejects_other_table_signatures() {
        let bytes = build_table(MADT_SIGNATURE, 5, &[0u8; FADT_MIN_SIZE]);
        assert_eq!(Fadt::parse(&bytes), Err(KernelError::Corrupted));
    }

    #[test]
    fn fadt_extracts_legacy_and_extended_dsdt_addresses() {
        let mut body = vec![0u8; FADT_X_DSDT_OFFSET + 8 - TABLE_HEADER_SIZE];
        body[FADT_DSDT_OFFSET - TABLE_HEADER_SIZE..][..4].copy_from_slice(&0x3000u32.to_le_bytes());
        body[FADT_X_DSDT_OFFSET - TABLE_HEADER_SIZE..][..8]
            .copy_from_slice(&0x1_0000_3000u64.to_le_bytes());

        let bytes = build_table(FADT_SIGNATURE, 6, &body);
        let fadt = Fadt::parse(&bytes).unwrap();
        assert_eq!(fadt.dsdt, Some(0x3000));
        assert_eq!(fadt.x_dsdt, Some(0x1_0000_3000));
        assert_eq!(fadt.dsdt_address(), Some(0x1_0000_3000));

        let mut legacy = vec![0u8; FADT_MIN_SIZE - TABLE_HEADER_SIZE];
        legacy[FADT_DSDT_OFFSET - TABLE_HEADER_SIZE..][..4]
            .copy_from_slice(&0x4000u32.to_le_bytes());
        let bytes = build_table(FADT_SIGNATURE, 1, &legacy);
        let fadt = Fadt::parse(&bytes).unwrap();
        assert_eq!(fadt.dsdt, Some(0x4000));
        assert_eq!(fadt.x_dsdt, None);
        assert_eq!(fadt.dsdt_address(), Some(0x4000));
    }
}
