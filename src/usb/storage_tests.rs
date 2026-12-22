use super::descriptors::parse_config_blob;
use super::storage::*;

fn sample_bot_config() -> Vec<u8> {
    let mut body = vec![9, 2];
    body.extend_from_slice(&0u16.to_le_bytes());
    body.push(1);
    body.push(1);
    body.push(0);
    body.push(0x80);
    body.push(25);
    body.extend_from_slice(&[
        9,
        4,
        0,
        0,
        2,
        MASS_STORAGE_CLASS,
        SCSI_SCSI_SUBCLASS,
        BOT_PROTOCOL,
        0,
    ]);
    body.extend_from_slice(&[7, 5, 0x81, 2, 0x00, 0x02, 0]);
    body.extend_from_slice(&[7, 5, 0x02, 2, 0x00, 0x02, 0]);
    let len = body.len() as u16;
    body[2..4].copy_from_slice(&len.to_le_bytes());
    body
}

#[test]
fn finds_bot_interface() {
    let blob = sample_bot_config();
    let config = parse_config_blob(&blob).unwrap();
    let interface = find_storage_interface(&config).unwrap();
    assert_eq!(interface.descriptor.class.class, MASS_STORAGE_CLASS);
    assert_eq!(interface.endpoints.len(), 2);
    assert!(super::descriptors::find_bot_interface(&config).is_some());
}

#[test]
fn scsi_cdbs_and_cbw_encoding() {
    let cmd = encode_read10(0x1234, 8);
    assert_eq!(cmd.direction, DataDirection::In);
    assert_eq!(cmd.data_len, 8 * 512);
    assert_eq!(cmd.cdb()[0], 0x28);
    assert_eq!(cmd.cdb()[2..6], 0x1234u32.to_be_bytes());
    assert_eq!(cmd.cdb()[7..9], 8u16.to_be_bytes());

    let cbw = encode_cbw(0xdead_beef, 0, &cmd).unwrap();
    assert_eq!(&cbw[0..4], b"USBC");
    assert_eq!(
        u32::from_le_bytes(cbw[4..8].try_into().unwrap()),
        0xdead_beef
    );
    assert_eq!(u32::from_le_bytes(cbw[8..12].try_into().unwrap()), 4096);
    assert_eq!(cbw[12], 0x80);
    assert_eq!(cbw[13], 0);
    assert_eq!(cbw[14], 10);
    assert_eq!(cbw[15], 0x28);
    let parsed = parse_cbw(&cbw).unwrap();
    assert_eq!(parsed.tag, 0xdead_beef);
    assert_eq!(parsed.data_len, 4096);
    assert_eq!(parsed.direction, DataDirection::In);
    assert_eq!(parsed.cb[..10], cmd.cdb()[..10]);

    let write = encode_write16(0x1_0000_0000, 1);
    assert_eq!(write.direction, DataDirection::Out);
    assert_eq!(write.cb_length, 16);
    let cbw = encode_cbw(1, 1, &write).unwrap();
    assert_eq!(cbw[12], 0x00);
    assert_eq!(cbw[13], 1);
    let parsed = parse_cbw(&cbw).unwrap();
    assert_eq!(parsed.direction, DataDirection::Out);
    assert_eq!(parsed.cb[0], 0x8a);
    assert_eq!(parsed.cb[10..14], 1u32.to_be_bytes());

    let ready = encode_test_unit_ready();
    assert_eq!(ready.direction, DataDirection::None);
    let cbw = encode_cbw(2, 0, &ready).unwrap();
    assert_eq!(parse_cbw(&cbw).unwrap().direction, DataDirection::None);
    assert_eq!(encode_read16(0, 0xffff_ffff).data_len, u32::MAX);
    assert_eq!(
        encode_cbw(1, 0x10, &ready),
        Err(super::UsbError::InvalidArgument)
    );
    assert_eq!(parse_cbw(&cbw[..30]), Err(super::UsbError::Corrupted));
    let mut bad = cbw;
    bad[0] = 0;
    assert_eq!(parse_cbw(&bad), Err(super::UsbError::Corrupted));
}

fn csw(tag: u32, residue: u32, status: u8) -> [u8; CSW_SIZE] {
    let mut bytes = [0u8; CSW_SIZE];
    bytes[0..4].copy_from_slice(&CSW_SIGNATURE.to_le_bytes());
    bytes[4..8].copy_from_slice(&tag.to_le_bytes());
    bytes[8..12].copy_from_slice(&residue.to_le_bytes());
    bytes[12] = status;
    bytes
}

#[test]
fn bot_state_machine_phases_and_errors() {
    let mut state = BotState::new();
    assert!(state.is_ready());
    let command = encode_read10(2, 1);
    state.submit(7, &command).unwrap();
    assert_eq!(
        state,
        BotState::Data {
            tag: 7,
            dir: DataDirection::In,
            remaining: 512
        }
    );
    assert_eq!(state.submit(8, &command), Err(super::UsbError::Protocol));
    state.data_complete(512).unwrap();
    assert!(matches!(state, BotState::Status { tag: 7, .. }));
    let passed = csw(7, 0, csw_status::PASSED);
    let result = state.receive_csw(&passed).unwrap();
    assert_eq!(result.tag, 7);
    assert_eq!(result.residue, 0);
    assert_eq!(state, BotState::Complete { tag: 7 });
    assert!(!state.is_ready());
    state.reset();
    assert!(state.is_ready());

    // No-data command goes straight to status.
    let ready = encode_test_unit_ready();
    state.submit(9, &ready).unwrap();
    assert!(matches!(state, BotState::Status { tag: 9, .. }));
    // Tag mismatch fails and resets to Failed.
    let wrong_tag = csw(10, 0, csw_status::PASSED);
    assert_eq!(
        state.receive_csw(&wrong_tag),
        Err(super::UsbError::Protocol)
    );
    assert_eq!(state, BotState::Failed);
    state.reset();

    // Failed CSW status.
    state.submit(11, &ready).unwrap();
    let failed = csw(11, 0, csw_status::FAILED);
    assert_eq!(state.receive_csw(&failed), Err(super::UsbError::Protocol));
    assert_eq!(state, BotState::Failed);
    state.reset();

    // Bad signature and status byte.
    state.submit(12, &ready).unwrap();
    let mut bad_sig = csw(12, 0, 0);
    bad_sig[0] ^= 0xff;
    assert_eq!(state.receive_csw(&bad_sig), Err(super::UsbError::Corrupted));
    assert_eq!(parse_csw(&csw(1, 0, 3)), Err(super::UsbError::Protocol));
    assert_eq!(
        parse_csw(&csw(1, 0, 0)[..12]),
        Err(super::UsbError::Corrupted)
    );
    // Data completion is only valid in Data phase.
    assert_eq!(state.data_complete(1), Err(super::UsbError::Protocol));
}

#[test]
fn parses_inquiry_capacity_and_sense() {
    let mut inquiry = [0u8; 36];
    inquiry[0] = 0x00;
    inquiry[1] = 0x80;
    inquiry[2] = 0x05;
    inquiry[8..16].copy_from_slice(b"Samsung ");
    inquiry[16..32].copy_from_slice(b"Flash Drive     ");
    inquiry[32..36].copy_from_slice(b"0100");
    let parsed = parse_inquiry(&inquiry).unwrap();
    assert_eq!(parsed.scsi_version, 5);
    assert!(parsed.removable);
    assert_eq!(&parsed.vendor, b"Samsung ");
    assert_eq!(&parsed.revision, b"0100");
    assert_eq!(
        parse_inquiry(&inquiry[..35]),
        Err(super::UsbError::Corrupted)
    );

    let mut capacity = [0u8; 8];
    capacity[0..4].copy_from_slice(&2047u32.to_be_bytes());
    capacity[4..8].copy_from_slice(&512u32.to_be_bytes());
    let cap = parse_read_capacity10(&capacity).unwrap();
    assert_eq!(cap.last_lba, 2047);
    assert_eq!(cap.blocks(), 2048);
    assert_eq!(cap.bytes(), 2048 * 512);
    capacity[4..8].copy_from_slice(&513u32.to_be_bytes());
    assert_eq!(
        parse_read_capacity10(&capacity),
        Err(super::UsbError::Corrupted)
    );

    let mut sense = [0u8; 18];
    sense[0] = 0x70;
    sense[2] = 0x05; // illegal request
    sense[12] = 0x24;
    sense[13] = 0x00;
    let info = parse_sense(&sense).unwrap();
    assert_eq!(info.sense_key, 5);
    assert_eq!(info.asc, 0x24);
    assert_eq!(info.response_code, 0x70);
    assert_eq!(parse_sense(&sense[..13]), Err(super::UsbError::Corrupted));
    sense[0] = 0x72;
    assert_eq!(parse_sense(&sense), Err(super::UsbError::NotSupported));
}
