//! Host tests for the ACPI TPM2 table parser and discovery integration.

use super::super::test_support::{build_rsdp, build_table, seal_table};
use super::*;
use crate::acpi::{AcpiTables, RootTableKind};

fn tpm2_body(
    platform_class: u16,
    control_address: u64,
    start_method: u32,
    trailer: Option<([u8; TPM2_METHOD_PARAMETERS_SIZE], u32, u64)>,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&platform_class.to_le_bytes());
    body.extend_from_slice(&0u16.to_le_bytes());
    body.extend_from_slice(&control_address.to_le_bytes());
    body.extend_from_slice(&start_method.to_le_bytes());
    if let Some((parameters, minimum_log_length, log_area_address)) = trailer {
        body.extend_from_slice(&parameters);
        body.extend_from_slice(&minimum_log_length.to_le_bytes());
        body.extend_from_slice(&log_area_address.to_le_bytes());
    }
    body
}

fn build_tpm2(
    revision: u8,
    platform_class: u16,
    control_address: u64,
    start_method: u32,
    trailer: Option<([u8; TPM2_METHOD_PARAMETERS_SIZE], u32, u64)>,
) -> Vec<u8> {
    build_table(
        TPM2_SIGNATURE,
        revision,
        &tpm2_body(platform_class, control_address, start_method, trailer),
    )
}

fn valid_crb_table() -> Vec<u8> {
    build_tpm2(
        4,
        TPM2_PLATFORM_CLASS_CLIENT,
        0xFED4_0040,
        TPM2_START_METHOD_CRB,
        Some(([0x11; TPM2_METHOD_PARAMETERS_SIZE], 65_536, 0x7FED_3000)),
    )
}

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

fn build_root(addresses: &[u64]) -> Vec<u8> {
    let mut body = Vec::new();
    for address in addresses {
        body.extend_from_slice(&address.to_le_bytes());
    }
    build_table(RootTableKind::Xsdt.signature(), 2, &body)
}

#[test]
fn parses_valid_crb_revision4_table_with_log_area() {
    let bytes = valid_crb_table();
    assert_eq!(bytes.len(), TPM2_REV4_SIZE);
    let tpm2 = Tpm2::parse(&bytes).unwrap();

    assert!(tpm2.header.has_signature(&TPM2_SIGNATURE));
    assert_eq!(tpm2.revision(), 4);
    assert_eq!(tpm2.platform_class, TPM2_PLATFORM_CLASS_CLIENT);
    assert_eq!(tpm2.control_address, 0xFED4_0040);
    assert_eq!(tpm2.start_method, TPM2_START_METHOD_CRB);
    assert_eq!(tpm2.method_parameters, [0x11; TPM2_METHOD_PARAMETERS_SIZE]);
    assert_eq!(tpm2.minimum_log_length, 65_536);
    assert_eq!(tpm2.log_area_address, 0x7FED_3000);
    assert_eq!(
        tpm2.log_area(),
        Some(Tpm2LogArea {
            address: 0x7FED_3000,
            minimum_length: 65_536,
        })
    );
    assert!(tpm2.is_crb());
    assert!(tpm2.is_crb_polling());
    assert_eq!(tpm2.start_method_name(), Some("crb"));
    assert_eq!(
        tpm2.summary_line(),
        "acpi tpm2 rev=4 crb=0xfed40040 sm=7 log=0x7fed3000 len=65536"
    );
}

#[test]
fn revision1_has_no_log_trailer() {
    let bytes = build_tpm2(
        1,
        TPM2_PLATFORM_CLASS_CLIENT,
        0xFED4_0040,
        TPM2_START_METHOD_CRB,
        None,
    );
    assert_eq!(bytes.len(), TPM2_MIN_SIZE);
    let tpm2 = Tpm2::parse(&bytes).unwrap();

    assert_eq!(tpm2.revision(), 1);
    assert_eq!(tpm2.control_address, 0xFED4_0040);
    assert_eq!(tpm2.start_method, TPM2_START_METHOD_CRB);
    assert_eq!(tpm2.method_parameters, [0u8; TPM2_METHOD_PARAMETERS_SIZE]);
    assert_eq!(tpm2.minimum_log_length, 0);
    assert_eq!(tpm2.log_area_address, 0);
    assert_eq!(tpm2.log_area(), None);
    assert_eq!(
        tpm2.summary_line(),
        "acpi tpm2 rev=1 crb=0xfed40040 sm=7 log=0x0 len=0"
    );
}

#[test]
fn rejects_short_truncated_and_malformed_tables() {
    // Shorter than the 16-byte fixed payload.
    let short = build_table(TPM2_SIGNATURE, 4, &[0u8; 15]);
    assert_eq!(Tpm2::parse(&short), Err(KernelError::Corrupted));

    // Revision 4 requires the complete 24-byte trailer.
    let short_trailer = build_tpm2(
        4,
        TPM2_PLATFORM_CLASS_CLIENT,
        0xFED4_0040,
        TPM2_START_METHOD_CRB,
        None,
    );
    assert_eq!(Tpm2::parse(&short_trailer), Err(KernelError::Corrupted));

    // Header length larger than the provided image.
    let mut truncated = valid_crb_table();
    truncated.truncate(TPM2_REV4_SIZE - 1);
    assert_eq!(Tpm2::parse(&truncated), Err(KernelError::Corrupted));

    // Wrong signature.
    let mut wrong_signature = valid_crb_table();
    wrong_signature[0..4].copy_from_slice(b"TPM1");
    seal_table(&mut wrong_signature);
    assert_eq!(Tpm2::parse(&wrong_signature), Err(KernelError::Corrupted));

    // Checksum mismatch.
    let mut corrupt = valid_crb_table();
    corrupt[10] ^= 1;
    assert_eq!(Tpm2::parse(&corrupt), Err(KernelError::Corrupted));

    // Image shorter than the common header.
    assert_eq!(Tpm2::parse(&[0u8; 20]), Err(KernelError::InvalidArgument));
}

#[test]
fn rejects_zero_and_misaligned_control_addresses() {
    let zero = build_tpm2(
        1,
        TPM2_PLATFORM_CLASS_CLIENT,
        0,
        TPM2_START_METHOD_CRB,
        None,
    );
    assert_eq!(Tpm2::parse(&zero), Err(KernelError::Corrupted));

    let misaligned = build_tpm2(
        1,
        TPM2_PLATFORM_CLASS_CLIENT,
        0xFED4_0041,
        TPM2_START_METHOD_CRB,
        None,
    );
    assert_eq!(Tpm2::parse(&misaligned), Err(KernelError::Corrupted));
}

#[test]
fn reports_unknown_start_method_and_platform_verbatim() {
    let raw_method = 0x99u32;
    let bytes = build_tpm2(1, TPM2_PLATFORM_CLASS_SERVER, 0xFED4_0040, raw_method, None);
    let tpm2 = Tpm2::parse(&bytes).unwrap();

    assert_eq!(tpm2.platform_class, TPM2_PLATFORM_CLASS_SERVER);
    assert_eq!(tpm2.start_method, raw_method);
    assert!(!tpm2.is_crb());
    assert!(!tpm2.is_crb_polling());
    assert_eq!(tpm2.start_method_name(), None);
    assert!(tpm2.summary_line().contains(&format!("sm={raw_method} ")));
}

#[test]
fn classifies_tis_and_arm_start_methods() {
    let tis = build_tpm2(
        1,
        TPM2_PLATFORM_CLASS_CLIENT,
        0xFED4_0000,
        TPM2_START_METHOD_TIS,
        None,
    );
    let tpm2 = Tpm2::parse(&tis).unwrap();
    assert_eq!(tpm2.start_method_name(), Some("memory-mapped-tis"));
    assert!(!tpm2.is_crb());

    let acpi_crb = build_tpm2(
        1,
        TPM2_PLATFORM_CLASS_CLIENT,
        0xFED4_0040,
        TPM2_START_METHOD_CRB_ACPI,
        None,
    );
    let tpm2 = Tpm2::parse(&acpi_crb).unwrap();
    assert_eq!(tpm2.start_method_name(), Some("crb-acpi-start"));
    assert!(tpm2.is_crb());
    assert!(!tpm2.is_crb_polling());
}

#[test]
fn acpi_tables_discovers_tpm2_from_xsdt() {
    const ROOT: u64 = 0x1000;
    const TPM2_ADDR: u64 = 0x5000;
    const FADT: u64 = 0x2000;

    let mut set = TableSet::new();
    set.add(ROOT, build_root(&[FADT, TPM2_ADDR]));
    let mut fadt_body = vec![0u8; 112];
    fadt_body[4..8].copy_from_slice(&0u32.to_le_bytes());
    set.add(FADT, build_table(*b"FACP", 6, &fadt_body));
    set.add(TPM2_ADDR, valid_crb_table());

    let rsdp = build_rsdp(Some(ROOT), None);
    let tables = AcpiTables::parse(&rsdp, |address| set.read(address)).unwrap();

    let tpm2 = tables.tpm2().expect("TPM2 table");
    assert_eq!(Some(tpm2), tables.tpm2);
    assert_eq!(tpm2.control_address, 0xFED4_0040);
    assert_eq!(tpm2.start_method, TPM2_START_METHOD_CRB);
    assert_eq!(tpm2.log_area_address, 0x7FED_3000);
    assert_eq!(tables.table_count(), 2);
}

#[test]
fn acpi_tables_absent_or_malformed_tpm2_is_honest() {
    const ROOT: u64 = 0x1000;
    const TPM2_ADDR: u64 = 0x5000;

    let mut set = TableSet::new();
    set.add(ROOT, build_root(&[TPM2_ADDR]));
    set.add(TPM2_ADDR, build_tpm2(1, 0, 0, TPM2_START_METHOD_CRB, None));
    let rsdp = build_rsdp(Some(ROOT), None);
    assert_eq!(
        AcpiTables::parse(&rsdp, |address| set.read(address)),
        Err(KernelError::Corrupted)
    );

    let mut empty = TableSet::new();
    empty.add(ROOT, build_root(&[]));
    let tables = AcpiTables::parse(&rsdp, |address| empty.read(address)).unwrap();
    assert_eq!(tables.tpm2(), None);
}
