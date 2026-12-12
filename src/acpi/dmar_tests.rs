//! Host tests for DMAR (VT-d) table parsing.

use super::super::test_support::{build_table, seal_table};
use super::*;

fn dmar_body(width: u8, flags: u8, structures: &[u8]) -> Vec<u8> {
    let mut body = vec![0u8; 12];
    body[0] = width;
    body[1] = flags;
    body.extend_from_slice(structures);
    body
}

fn build_dmar(width: u8, flags: u8, structures: &[u8]) -> Vec<u8> {
    build_table(DMAR_SIGNATURE, 1, &dmar_body(width, flags, structures))
}

fn drhd(flags: u8, segment: u16, base: u64, scopes: &[u8]) -> Vec<u8> {
    let mut raw = vec![0u8; DRHD_MIN_SIZE];
    raw[0..2].copy_from_slice(&DMAR_TYPE_DRHD.to_le_bytes());
    raw[2..4].copy_from_slice(&((DRHD_MIN_SIZE + scopes.len()) as u16).to_le_bytes());
    raw[4] = flags;
    raw[6..8].copy_from_slice(&segment.to_le_bytes());
    raw[8..16].copy_from_slice(&base.to_le_bytes());
    raw.extend_from_slice(scopes);
    raw
}

fn rmrr(segment: u16, base: u64, limit: u64, scopes: &[u8]) -> Vec<u8> {
    let mut raw = vec![0u8; RMRR_MIN_SIZE];
    raw[0..2].copy_from_slice(&DMAR_TYPE_RMRR.to_le_bytes());
    raw[2..4].copy_from_slice(&((RMRR_MIN_SIZE + scopes.len()) as u16).to_le_bytes());
    raw[6..8].copy_from_slice(&segment.to_le_bytes());
    raw[8..16].copy_from_slice(&base.to_le_bytes());
    raw[16..24].copy_from_slice(&limit.to_le_bytes());
    raw.extend_from_slice(scopes);
    raw
}

fn atsr(flags: u8, segment: u16, scopes: &[u8]) -> Vec<u8> {
    let mut raw = vec![0u8; ATSR_MIN_SIZE];
    raw[0..2].copy_from_slice(&DMAR_TYPE_ATSR.to_le_bytes());
    raw[2..4].copy_from_slice(&((ATSR_MIN_SIZE + scopes.len()) as u16).to_le_bytes());
    raw[4] = flags;
    raw[6..8].copy_from_slice(&segment.to_le_bytes());
    raw.extend_from_slice(scopes);
    raw
}

fn scope(scope_type: u8, enumeration_id: u8, start_bus: u8, path: &[u8]) -> Vec<u8> {
    let mut raw = vec![
        scope_type,
        (DEVICE_SCOPE_HEADER_SIZE + path.len()) as u8,
        enumeration_id,
        start_bus,
    ];
    raw.extend_from_slice(path);
    raw
}

fn concatenate(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut output = Vec::new();
    for part in parts {
        output.extend_from_slice(part);
    }
    output
}

#[test]
fn parses_one_drhd_with_device_scope() {
    let scopes = scope(SCOPE_TYPE_PCI_SUB_HIERARCHY, 0, 0, &[0x1F, 0x00]);
    let structures = drhd(DRHD_FLAG_INCLUDE_PCI_ALL, 0, 0xFED9_0000, &scopes);
    let bytes = build_dmar(
        39,
        DMAR_FLAG_INTERRUPT_REMAP | DMAR_FLAG_X2APIC_OPT_OUT,
        &structures,
    );

    let dmar = Dmar::parse(&bytes).unwrap();
    assert!(dmar.header().has_signature(&DMAR_SIGNATURE));
    assert_eq!(dmar.host_address_width(), 39);
    assert_eq!(
        dmar.flags(),
        DMAR_FLAG_INTERRUPT_REMAP | DMAR_FLAG_X2APIC_OPT_OUT
    );
    assert!(dmar.has_iommu());
    assert_eq!(dmar.unit_count(), 1);
    assert_eq!(dmar.drhd_count(), 1);

    let units: Vec<_> = dmar.units().collect();
    assert_eq!(units.len(), 1);
    let DmarUnit::Drhd(unit) = units[0] else {
        panic!("expected DRHD");
    };
    assert_eq!(units[0].structure_type(), DMAR_TYPE_DRHD);
    assert_eq!(units[0].segment(), Some(0));
    assert_eq!(unit.flags, DRHD_FLAG_INCLUDE_PCI_ALL);
    assert!(unit.includes_all());
    assert_eq!(unit.segment, 0);
    assert_eq!(unit.register_base, 0xFED9_0000);
    assert_eq!(unit.device_count(), 1);

    let scopes: Vec<_> = unit.scopes().collect();
    assert_eq!(
        scopes,
        vec![DeviceScope {
            scope_type: SCOPE_TYPE_PCI_SUB_HIERARCHY,
            enumeration_id: 0,
            start_bus: 0,
            path: &[0x1F, 0x00],
        }]
    );
}

#[test]
fn parses_two_drhd_rmrr_and_atsr() {
    let structures = concatenate(&[
        drhd(DRHD_FLAG_INCLUDE_PCI_ALL, 0, 0xFED9_0000, &[]),
        drhd(
            0,
            1,
            0xFEDA_0000,
            &scope(SCOPE_TYPE_PCI_ENDPOINT, 0, 2, &[0x04]),
        ),
        rmrr(0, 0, 0x9_FFFF, &[]),
        atsr(
            1,
            1,
            &scope(SCOPE_TYPE_PCI_SUB_HIERARCHY, 0, 0, &[0x1C, 0x00]),
        ),
    ]);
    let bytes = build_dmar(48, 0, &structures);

    let dmar = Dmar::parse(&bytes).unwrap();
    assert!(dmar.has_iommu());
    assert_eq!(dmar.unit_count(), 4);
    assert_eq!(dmar.drhd_count(), 2);

    let units: Vec<_> = dmar.units().collect();
    assert_eq!(units.len(), 4);
    match units[0] {
        DmarUnit::Drhd(unit) => {
            assert_eq!(unit.segment, 0);
            assert_eq!(unit.register_base, 0xFED9_0000);
            assert_eq!(unit.device_count(), 0);
        }
        other => panic!("unexpected unit: {other:?}"),
    }
    match units[1] {
        DmarUnit::Drhd(unit) => {
            assert_eq!(unit.segment, 1);
            assert_eq!(unit.register_base, 0xFEDA_0000);
            assert!(!unit.includes_all());
            assert_eq!(unit.device_count(), 1);
        }
        other => panic!("unexpected unit: {other:?}"),
    }
    match units[2] {
        DmarUnit::Rmrr(unit) => {
            assert_eq!(unit.segment, 0);
            assert_eq!(unit.base, 0);
            assert_eq!(unit.limit, 0x9_FFFF);
            assert_eq!(unit.device_count(), 0);
        }
        other => panic!("unexpected unit: {other:?}"),
    }
    match units[3] {
        DmarUnit::Atsr(unit) => {
            assert_eq!(unit.flags, 1);
            assert_eq!(unit.segment, 1);
            assert_eq!(unit.device_count(), 1);
        }
        other => panic!("unexpected unit: {other:?}"),
    }
}

#[test]
fn reports_no_iommu_without_drhd() {
    let structures = concatenate(&[rmrr(0, 0, 0x9_FFFF, &[]), atsr(0, 0, &[])]);
    let bytes = build_dmar(39, 0, &structures);

    let dmar = Dmar::parse(&bytes).unwrap();
    assert_eq!(dmar.unit_count(), 2);
    assert_eq!(dmar.drhd_count(), 0);
    assert!(!dmar.has_iommu());
}

#[test]
fn decodes_unknown_structures() {
    let mut raw = vec![0u8; 6];
    raw[0..2].copy_from_slice(&9u16.to_le_bytes());
    raw[2..4].copy_from_slice(&6u16.to_le_bytes());
    raw[4] = 0xAA;
    raw[5] = 0xBB;
    let bytes = build_dmar(39, 0, &raw);

    let dmar = Dmar::parse(&bytes).unwrap();
    let units: Vec<_> = dmar.units().collect();
    assert_eq!(units.len(), 1);
    match units[0] {
        DmarUnit::Other {
            structure_type,
            data,
        } => {
            assert_eq!(structure_type, 9);
            assert_eq!(data, raw.as_slice());
        }
        other => panic!("unexpected unit: {other:?}"),
    }
    assert_eq!(units[0].structure_type(), 9);
    assert_eq!(units[0].segment(), None);
    assert!(!dmar.has_iommu());
}

#[test]
fn rejects_bad_signature_and_checksum() {
    let bytes = build_dmar(39, 0, &drhd(0, 0, 0xFED9_0000, &[]));

    let mut bad_checksum = bytes.clone();
    bad_checksum[10] ^= 1;
    assert_eq!(Dmar::parse(&bad_checksum), Err(KernelError::Corrupted));

    let mut bad_signature = bytes.clone();
    bad_signature[0] = b'X';
    seal_table(&mut bad_signature);
    assert_eq!(Dmar::parse(&bad_signature), Err(KernelError::Corrupted));

    let mut bad_width = bytes;
    bad_width[36] = 64;
    seal_table(&mut bad_width);
    assert_eq!(Dmar::parse(&bad_width), Err(KernelError::Corrupted));
}

#[test]
fn rejects_short_and_truncated_tables() {
    let mut short = vec![0u8; DMAR_MIN_SIZE - 1];
    let short_len = short.len() as u32;
    short[0..4].copy_from_slice(&DMAR_SIGNATURE);
    short[4..8].copy_from_slice(&short_len.to_le_bytes());
    seal_table(&mut short);
    assert_eq!(Dmar::parse(&short), Err(KernelError::Corrupted));

    // The structure header advertises 24 bytes but only 8 are present.
    let mut truncated = vec![0u8; 8];
    truncated[0..2].copy_from_slice(&DMAR_TYPE_DRHD.to_le_bytes());
    truncated[2..4].copy_from_slice(&24u16.to_le_bytes());
    let bytes = build_dmar(39, 0, &truncated);
    assert_eq!(Dmar::parse(&bytes), Err(KernelError::Corrupted));

    // A structure length below the common header is invalid.
    let mut bad_length = vec![0u8; 4];
    bad_length[0..2].copy_from_slice(&DMAR_TYPE_ATSR.to_le_bytes());
    bad_length[2..4].copy_from_slice(&3u16.to_le_bytes());
    let bytes = build_dmar(39, 0, &bad_length);
    assert_eq!(Dmar::parse(&bytes), Err(KernelError::Corrupted));

    // u16::MAX cannot fit in the table.
    let mut overflow = vec![0u8; 8];
    overflow[0..2].copy_from_slice(&DMAR_TYPE_RMRR.to_le_bytes());
    overflow[2..4].copy_from_slice(&u16::MAX.to_le_bytes());
    let bytes = build_dmar(39, 0, &overflow);
    assert_eq!(Dmar::parse(&bytes), Err(KernelError::Corrupted));
}

#[test]
fn rejects_structures_shorter_than_their_type() {
    for (structure_type, length) in [
        (DMAR_TYPE_DRHD, DRHD_MIN_SIZE - 1),
        (DMAR_TYPE_RMRR, RMRR_MIN_SIZE - 1),
        (DMAR_TYPE_ATSR, ATSR_MIN_SIZE - 1),
    ] {
        let mut raw = vec![0u8; length];
        raw[0..2].copy_from_slice(&structure_type.to_le_bytes());
        raw[2..4].copy_from_slice(&(length as u16).to_le_bytes());
        if length >= 16 {
            raw[8..16].copy_from_slice(&0xFED9_0000u64.to_le_bytes());
        }
        let bytes = build_dmar(39, 0, &raw);
        assert_eq!(Dmar::parse(&bytes), Err(KernelError::Corrupted));
    }
}

#[test]
fn rejects_invalid_drhd_and_rmrr_fields() {
    let bytes = build_dmar(39, 0, &drhd(0, 0, 0, &[]));
    assert_eq!(Dmar::parse(&bytes), Err(KernelError::Corrupted));

    let bytes = build_dmar(39, 0, &drhd(0, 0, 0xFED9_0001, &[]));
    assert_eq!(Dmar::parse(&bytes), Err(KernelError::Corrupted));

    let bytes = build_dmar(39, 0, &rmrr(0, 0x2000, 0x1000, &[]));
    assert_eq!(Dmar::parse(&bytes), Err(KernelError::Corrupted));
}

#[test]
fn rejects_bad_device_scopes() {
    // Scope length below the four-byte minimum.
    let bytes = build_dmar(39, 0, &drhd(0, 0, 0xFED9_0000, &[1, 3, 0, 0]));
    assert_eq!(Dmar::parse(&bytes), Err(KernelError::Corrupted));

    // Scope length runs past its parent structure.
    let bytes = build_dmar(39, 0, &drhd(0, 0, 0xFED9_0000, &[1, 8, 0, 0]));
    assert_eq!(Dmar::parse(&bytes), Err(KernelError::Corrupted));

    // A truncated scope header is rejected.
    let bytes = build_dmar(39, 0, &drhd(0, 0, 0xFED9_0000, &[1]));
    assert_eq!(Dmar::parse(&bytes), Err(KernelError::Corrupted));
}

#[test]
fn rejects_too_many_structures() {
    let unit = atsr(0, 0, &[]);
    let mut structures = Vec::new();
    for _ in 0..=MAX_DMAR_STRUCTURES {
        structures.extend_from_slice(&unit);
    }
    let bytes = build_dmar(39, 0, &structures);
    assert_eq!(Dmar::parse(&bytes), Err(KernelError::Corrupted));
}
