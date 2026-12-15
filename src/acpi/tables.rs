//! XSDT/RSDT walking and the early ACPI table inventory.
//!
//! [`AcpiTables`] discovers the FACP (FADT), DSDT, SSDTs and the optional DMAR
//! and TPM2 tables from a root description table. Only table identities are
//! retained for FACP/DSDT/SSDT: an address plus the validated header length.
//! DSDT/SSDT payloads are AML and are not interpreted here.
//!
//! Discovery runs against a caller-provided reader so the same code can be
//! exercised with synthetic host buffers and later wired to the kernel's
//! identity-mapped physical memory.

use kernel_core::{KernelError, KernelResult};

use super::dmar::{DMAR_SIGNATURE, Dmar};
use super::tpm2::{TPM2_SIGNATURE, Tpm2};
use super::{
    DSDT_SIGNATURE, FADT_SIGNATURE, Fadt, MAX_ACPI_TABLE_SIZE, RSDT_SIGNATURE, Rsdp,
    SSDT_SIGNATURE, TABLE_HEADER_SIZE, TableHeader, XSDT_SIGNATURE,
};

/// Maximum number of root table entries inspected by discovery.
pub const MAX_ROOT_ENTRIES: usize = 128;
/// Maximum number of SSDT references retained by [`SsdtList`].
pub const MAX_SSDT: usize = 64;

/// Root table flavour selected from the RSDP.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootTableKind {
    /// 32-bit RSDT entries (ACPI 1.0).
    Rsdt,
    /// 64-bit XSDT entries (ACPI 2.0+).
    Xsdt,
}

impl RootTableKind {
    /// Required root table signature.
    pub const fn signature(self) -> [u8; 4] {
        match self {
            Self::Rsdt => RSDT_SIGNATURE,
            Self::Xsdt => XSDT_SIGNATURE,
        }
    }

    /// Width of one root table entry in bytes.
    pub const fn entry_size(self) -> usize {
        match self {
            Self::Rsdt => 4,
            Self::Xsdt => 8,
        }
    }
}

/// Identity of a firmware table: physical address and validated length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableRef {
    pub address: u64,
    pub length: u32,
}

impl TableRef {
    /// Exclusive end address, or `None` when the range overflows `u64`.
    pub const fn end(&self) -> Option<u64> {
        self.address.checked_add(self.length as u64)
    }
}

/// Bounded list of SSDT references in discovery order.
///
/// Firmware can publish more SSDTs than are useful during early boot; entries
/// beyond [`MAX_SSDT`] are ignored rather than failing discovery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SsdtList {
    entries: [Option<TableRef>; MAX_SSDT],
    len: usize,
}

impl Default for SsdtList {
    fn default() -> Self {
        Self {
            entries: [None; MAX_SSDT],
            len: 0,
        }
    }
}

impl SsdtList {
    /// Number of SSDT references retained.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// True when no SSDT was found.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// True when the fixed capacity has been reached.
    pub const fn is_full(&self) -> bool {
        self.len == MAX_SSDT
    }

    /// Reference at `index`, in discovery order.
    pub fn get(&self, index: usize) -> Option<TableRef> {
        self.entries.get(index).copied().flatten()
    }

    /// First SSDT reference, when present.
    pub fn first(&self) -> Option<TableRef> {
        self.get(0)
    }

    /// Iterate over the retained SSDT references.
    pub fn iter(&self) -> impl Iterator<Item = TableRef> + '_ {
        self.entries[..self.len].iter().filter_map(|entry| *entry)
    }

    fn push(&mut self, table: TableRef) -> bool {
        if self.len >= MAX_SSDT {
            return false;
        }
        self.entries[self.len] = Some(table);
        self.len += 1;
        true
    }
}

fn copied_entry(entry: &Option<TableRef>) -> Option<TableRef> {
    *entry
}

impl<'a> IntoIterator for &'a SsdtList {
    type Item = TableRef;
    type IntoIter = core::iter::FilterMap<
        core::slice::Iter<'a, Option<TableRef>>,
        fn(&'a Option<TableRef>) -> Option<TableRef>,
    >;

    fn into_iter(self) -> Self::IntoIter {
        self.entries[..self.len].iter().filter_map(copied_entry)
    }
}

/// Discovered ACPI tables.
///
/// `fadt`, `dsdt` and `ssdt` are references only. The DMAR view borrows the
/// table image returned by the reader, so the caller must keep that backing
/// memory alive for the lifetime of this value. The TPM2 table is copied into
/// its own value and remains valid after the reader's buffers go away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AcpiTables<'a> {
    /// FACP table, when present and checksum-valid.
    pub fadt: Option<TableRef>,
    /// DSDT resolved from the FADT (X_DSDT first) or, as a fallback, from the
    /// root table.
    pub dsdt: Option<TableRef>,
    /// SSDT references in root table order.
    pub ssdt: SsdtList,
    /// Parsed DMAR table, when present.
    pub dmar: Option<Dmar<'a>>,
    /// Parsed TPM2 table, when present.
    pub tpm2: Option<Tpm2>,
    root: TableRef,
    root_kind: RootTableKind,
    table_count: usize,
}

impl<'a> AcpiTables<'a> {
    /// Parse an RSDP image and walk its XSDT/RSDT.
    ///
    /// `read` must return the full table image at a physical address, bounded
    /// by [`MAX_ACPI_TABLE_SIZE`]. The kernel passes a reader over its
    /// identity-mapped ACPI window; host tests pass synthetic buffers.
    pub fn parse<F>(rsdp_bytes: &[u8], read: F) -> KernelResult<Self>
    where
        F: Fn(u64) -> Option<&'a [u8]>,
    {
        let rsdp = Rsdp::parse(rsdp_bytes)?;
        Self::from_rsdp(&rsdp, read)
    }

    /// Walk the root table referenced by an already-parsed RSDP.
    pub fn from_rsdp<F>(rsdp: &Rsdp, read: F) -> KernelResult<Self>
    where
        F: Fn(u64) -> Option<&'a [u8]>,
    {
        let (root_address, root_kind) = match (rsdp.xsdt_address, rsdp.rsdt_address) {
            (Some(address), _) => (address, RootTableKind::Xsdt),
            (None, Some(address)) => (u64::from(address), RootTableKind::Rsdt),
            (None, None) => return Err(KernelError::NotFound),
        };

        let root_bytes = read(root_address).ok_or(KernelError::NotFound)?;
        let root_header = TableHeader::parse(root_bytes)?;
        if !root_header.has_signature(&root_kind.signature()) {
            return Err(KernelError::Corrupted);
        }

        let length = root_header.length as usize;
        if !(TABLE_HEADER_SIZE..=MAX_ACPI_TABLE_SIZE).contains(&length) {
            return Err(KernelError::Corrupted);
        }
        let payload_len = length - TABLE_HEADER_SIZE;
        let entry_size = root_kind.entry_size();
        if !payload_len.is_multiple_of(entry_size) {
            return Err(KernelError::Corrupted);
        }
        let entry_count = payload_len / entry_size;
        if entry_count > MAX_ROOT_ENTRIES {
            return Err(KernelError::Corrupted);
        }
        let entries = root_bytes
            .get(TABLE_HEADER_SIZE..length)
            .ok_or(KernelError::Corrupted)?;
        let root = TableRef {
            address: root_address,
            length: root_header.length,
        };

        let mut fadt = None;
        let mut fadt_x_dsdt = None;
        let mut fadt_dsdt = None;
        let mut root_dsdt = None;
        let mut ssdt = SsdtList::default();
        let mut dmar = None;
        let mut tpm2 = None;
        let mut table_count = 0usize;

        for chunk in entries.chunks_exact(entry_size) {
            let address = decode_entry(chunk);
            if address == 0 {
                continue;
            }
            let Some(table) = read(address) else {
                continue;
            };
            let Ok(header) = TableHeader::parse(table) else {
                continue;
            };
            if header.length as usize > MAX_ACPI_TABLE_SIZE {
                continue;
            }
            let reference = TableRef {
                address,
                length: header.length,
            };
            table_count += 1;

            if header.has_signature(&FADT_SIGNATURE) {
                if fadt.is_none() {
                    fadt = Some(reference);
                    if let Ok(parsed) = Fadt::parse(table) {
                        fadt_x_dsdt = parsed.x_dsdt;
                        fadt_dsdt = parsed.dsdt.map(u64::from);
                    }
                }
            } else if header.has_signature(&DSDT_SIGNATURE) {
                if root_dsdt.is_none() {
                    root_dsdt = Some(reference);
                }
            } else if header.has_signature(&SSDT_SIGNATURE) {
                ssdt.push(reference);
            } else if header.has_signature(&DMAR_SIGNATURE) && dmar.is_none() {
                dmar = Some(Dmar::parse(table)?);
            } else if header.has_signature(&TPM2_SIGNATURE) && tpm2.is_none() {
                tpm2 = Some(Tpm2::parse(table)?);
            }
        }

        let dsdt = fadt_x_dsdt
            .and_then(|address| table_ref(&read, address, &DSDT_SIGNATURE))
            .or_else(|| fadt_dsdt.and_then(|address| table_ref(&read, address, &DSDT_SIGNATURE)))
            .or(root_dsdt);

        Ok(Self {
            fadt,
            dsdt,
            ssdt,
            dmar,
            tpm2,
            root,
            root_kind,
            table_count,
        })
    }

    /// Root table selected from the RSDP.
    pub const fn root(&self) -> TableRef {
        self.root
    }

    /// Root table flavour.
    pub const fn root_kind(&self) -> RootTableKind {
        self.root_kind
    }

    /// Number of root entries whose table header validated.
    pub const fn table_count(&self) -> usize {
        self.table_count
    }

    /// True when a DMAR table with at least one DRHD unit was found.
    pub fn has_iommu(&self) -> bool {
        self.dmar.as_ref().is_some_and(Dmar::has_iommu)
    }

    /// Parsed TPM2 table, when present.
    pub const fn tpm2(&self) -> Option<Tpm2> {
        self.tpm2
    }
}

fn decode_entry(chunk: &[u8]) -> u64 {
    if chunk.len() == 8 {
        let mut word = [0u8; 8];
        word.copy_from_slice(chunk);
        u64::from_le_bytes(word)
    } else {
        let mut word = [0u8; 4];
        word.copy_from_slice(&chunk[..4]);
        u64::from(u32::from_le_bytes(word))
    }
}

fn table_ref<'a, F>(read: &F, address: u64, signature: &[u8; 4]) -> Option<TableRef>
where
    F: Fn(u64) -> Option<&'a [u8]>,
{
    let bytes = read(address)?;
    let header = TableHeader::parse(bytes).ok()?;
    if !header.has_signature(signature) {
        return None;
    }
    Some(TableRef {
        address,
        length: header.length,
    })
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{build_rsdp, build_table};
    use super::super::{
        DMAR_SIGNATURE, DSDT_SIGNATURE, DmarUnit, Drhd, FADT_SIGNATURE, SSDT_SIGNATURE,
    };
    use super::*;

    const ROOT: u64 = 0x1000;
    const FADT: u64 = 0x2000;
    const DSDT: u64 = 0x3000;
    const SSDT_A: u64 = 0x4000;
    const SSDT_B: u64 = 0x5000;
    const DMAR: u64 = 0x6000;
    const X_DSDT: u64 = 0x7000;

    struct TableSet {
        tables: Vec<(u64, Vec<u8>)>,
    }

    impl TableSet {
        fn new() -> Self {
            Self { tables: Vec::new() }
        }

        fn add(&mut self, address: u64, table: Vec<u8>) {
            self.tables.push((address, table));
        }

        fn read(&self, address: u64) -> Option<&[u8]> {
            self.tables
                .iter()
                .find_map(|(candidate, table)| (*candidate == address).then_some(table.as_slice()))
        }
    }

    fn build_root(kind: RootTableKind, addresses: &[u64]) -> Vec<u8> {
        let mut body = Vec::new();
        for address in addresses {
            match kind {
                RootTableKind::Xsdt => body.extend_from_slice(&address.to_le_bytes()),
                RootTableKind::Rsdt => {
                    body.extend_from_slice(&(*address as u32).to_le_bytes());
                }
            }
        }
        build_table(kind.signature(), 2, &body)
    }

    fn fadt_body(dsdt: Option<u32>, x_dsdt: Option<u64>) -> Vec<u8> {
        let mut body = vec![0u8; 112];
        body[4..8].copy_from_slice(&dsdt.unwrap_or(0).to_le_bytes());
        body[104..112].copy_from_slice(&x_dsdt.unwrap_or(0).to_le_bytes());
        body
    }

    fn dmar_table() -> Vec<u8> {
        let mut body = vec![0u8; 12];
        body[0] = 39;
        let mut drhd = vec![0u8; 16];
        drhd[0..2].copy_from_slice(&0u16.to_le_bytes());
        drhd[2..4].copy_from_slice(&16u16.to_le_bytes());
        drhd[4] = 1;
        drhd[8..16].copy_from_slice(&0xFED9_0000u64.to_le_bytes());
        body.extend_from_slice(&drhd);
        build_table(DMAR_SIGNATURE, 1, &body)
    }

    fn dmar_malformed() -> Vec<u8> {
        let mut body = vec![0u8; 12];
        body[0] = 39;
        body.extend_from_slice(&[0, 0, 24, 0]);
        build_table(DMAR_SIGNATURE, 1, &body)
    }

    #[test]
    fn discovers_fadt_dsdt_ssdt_and_dmar_from_xsdt() {
        let mut set = TableSet::new();
        set.add(
            ROOT,
            build_root(RootTableKind::Xsdt, &[FADT, SSDT_A, SSDT_B, DMAR]),
        );
        set.add(
            FADT,
            build_table(FADT_SIGNATURE, 6, &fadt_body(None, Some(X_DSDT))),
        );
        set.add(X_DSDT, build_table(DSDT_SIGNATURE, 2, &[0u8; 8]));
        set.add(SSDT_A, build_table(SSDT_SIGNATURE, 2, &[1u8; 4]));
        set.add(SSDT_B, build_table(SSDT_SIGNATURE, 2, &[2u8; 4]));
        set.add(DMAR, dmar_table());

        let rsdp = build_rsdp(Some(ROOT), None);
        let tables = AcpiTables::parse(&rsdp, |address| set.read(address)).unwrap();

        assert_eq!(tables.root_kind(), RootTableKind::Xsdt);
        assert_eq!(tables.root().address, ROOT);
        assert_eq!(tables.table_count(), 4);
        assert_eq!(
            tables.fadt,
            Some(TableRef {
                address: FADT,
                length: 36 + 112,
            })
        );
        assert_eq!(
            tables.dsdt,
            Some(TableRef {
                address: X_DSDT,
                length: 44,
            })
        );
        assert_eq!(tables.ssdt.len(), 2);
        assert_eq!(
            tables.ssdt.first(),
            Some(TableRef {
                address: SSDT_A,
                length: 40,
            })
        );
        assert_eq!(tables.ssdt.get(1).map(|table| table.address), Some(SSDT_B));
        assert_eq!(tables.ssdt.get(2), None);
        assert!(!tables.ssdt.is_empty());
        assert!(!tables.ssdt.is_full());
        assert_eq!(tables.ssdt.iter().count(), 2);

        let dmar = tables.dmar.unwrap();
        assert!(dmar.has_iommu());
        assert_eq!(dmar.drhd_count(), 1);
        let units: Vec<_> = dmar.units().collect();
        match units[0] {
            DmarUnit::Drhd(Drhd {
                segment,
                register_base,
                ..
            }) => {
                assert_eq!(segment, 0);
                assert_eq!(register_base, 0xFED9_0000);
            }
            other => panic!("unexpected unit: {other:?}"),
        }
        assert!(tables.has_iommu());
    }

    #[test]
    fn walks_rsdt_and_reads_legacy_dsdt() {
        let mut set = TableSet::new();
        set.add(ROOT, build_root(RootTableKind::Rsdt, &[FADT]));
        set.add(
            FADT,
            build_table(FADT_SIGNATURE, 6, &fadt_body(Some(DSDT as u32), None)),
        );
        set.add(DSDT, build_table(DSDT_SIGNATURE, 1, &[0u8; 4]));

        let rsdp = build_rsdp(None, Some(ROOT as u32));
        let tables = AcpiTables::parse(&rsdp, |address| set.read(address)).unwrap();

        assert_eq!(tables.root_kind(), RootTableKind::Rsdt);
        assert_eq!(tables.dsdt.map(|table| table.address), Some(DSDT));
        assert!(tables.dmar.is_none());
        assert!(!tables.has_iommu());
    }

    #[test]
    fn falls_back_to_legacy_dsdt_and_root_dsdt() {
        // X_DSDT is missing, the legacy FADT field is valid.
        let mut set = TableSet::new();
        set.add(ROOT, build_root(RootTableKind::Xsdt, &[FADT]));
        set.add(
            FADT,
            build_table(
                FADT_SIGNATURE,
                6,
                &fadt_body(Some(DSDT as u32), Some(X_DSDT)),
            ),
        );
        set.add(DSDT, build_table(DSDT_SIGNATURE, 2, &[0u8; 4]));

        let rsdp = build_rsdp(Some(ROOT), None);
        let tables = AcpiTables::parse(&rsdp, |address| set.read(address)).unwrap();
        assert_eq!(tables.dsdt.map(|table| table.address), Some(DSDT));

        // No DSDT in the FADT; a root-level DSDT is used instead.
        let mut set = TableSet::new();
        set.add(ROOT, build_root(RootTableKind::Xsdt, &[FADT, DSDT]));
        set.add(FADT, build_table(FADT_SIGNATURE, 6, &fadt_body(None, None)));
        set.add(DSDT, build_table(DSDT_SIGNATURE, 2, &[0u8; 4]));

        let tables = AcpiTables::parse(&rsdp, |address| set.read(address)).unwrap();
        assert_eq!(tables.dsdt.map(|table| table.address), Some(DSDT));
    }

    #[test]
    fn skips_missing_and_corrupt_tables() {
        let mut set = TableSet::new();
        set.add(
            ROOT,
            build_root(RootTableKind::Xsdt, &[0, FADT, DMAR, SSDT_A]),
        );
        let mut corrupt = build_table(FADT_SIGNATURE, 6, &fadt_body(None, None));
        corrupt[10] ^= 1;
        set.add(FADT, corrupt);
        set.add(SSDT_A, build_table(SSDT_SIGNATURE, 2, &[1u8; 4]));

        let rsdp = build_rsdp(Some(ROOT), None);
        let tables = AcpiTables::parse(&rsdp, |address| set.read(address)).unwrap();

        assert!(tables.fadt.is_none());
        assert!(tables.dsdt.is_none());
        assert!(tables.dmar.is_none());
        assert_eq!(tables.ssdt.len(), 1);
        assert_eq!(tables.table_count(), 1);
    }

    #[test]
    fn malformed_dmar_is_reported() {
        let mut set = TableSet::new();
        set.add(ROOT, build_root(RootTableKind::Xsdt, &[DMAR]));
        set.add(DMAR, dmar_malformed());

        let rsdp = build_rsdp(Some(ROOT), None);
        assert_eq!(
            AcpiTables::parse(&rsdp, |address| set.read(address)),
            Err(KernelError::Corrupted)
        );
    }

    #[test]
    fn rejects_bad_roots_and_missing_root() {
        let rsdp = build_rsdp(Some(ROOT), None);

        let mut set = TableSet::new();
        let mut corrupt = build_root(RootTableKind::Xsdt, &[FADT]);
        corrupt[10] ^= 1;
        set.add(ROOT, corrupt);
        assert_eq!(
            AcpiTables::parse(&rsdp, |address| set.read(address)),
            Err(KernelError::Corrupted)
        );

        let mut set = TableSet::new();
        set.add(ROOT, build_table(XSDT_SIGNATURE, 2, &[0u8; 3]));
        assert_eq!(
            AcpiTables::parse(&rsdp, |address| set.read(address)),
            Err(KernelError::Corrupted)
        );

        let mut set = TableSet::new();
        set.add(
            ROOT,
            build_root(RootTableKind::Xsdt, &[0; MAX_ROOT_ENTRIES + 1]),
        );
        assert_eq!(
            AcpiTables::parse(&rsdp, |address| set.read(address)),
            Err(KernelError::Corrupted)
        );

        let empty = TableSet::new();
        assert_eq!(
            AcpiTables::parse(&rsdp, |address| empty.read(address)),
            Err(KernelError::NotFound)
        );

        let no_root = build_rsdp(None, None);
        assert_eq!(
            AcpiTables::parse(&no_root, |address| empty.read(address)),
            Err(KernelError::NotFound)
        );
    }

    #[test]
    fn ssdt_list_is_capped() {
        let mut ssdt = SsdtList::default();
        for address in 0..MAX_SSDT as u64 {
            assert!(ssdt.push(TableRef {
                address,
                length: 36,
            }));
        }
        assert!(ssdt.is_full());
        assert_eq!(ssdt.len(), MAX_SSDT);
        assert!(!ssdt.push(TableRef {
            address: 0xFFFF,
            length: 36,
        }));
        assert_eq!(ssdt.len(), MAX_SSDT);

        let count = (&ssdt).into_iter().count();
        assert_eq!(count, MAX_SSDT);
    }

    #[test]
    fn table_ref_end_is_checked() {
        assert_eq!(
            TableRef {
                address: 0x1000,
                length: 0x100,
            }
            .end(),
            Some(0x1100)
        );
        assert_eq!(
            TableRef {
                address: u64::MAX,
                length: 1,
            }
            .end(),
            None
        );
    }
}
