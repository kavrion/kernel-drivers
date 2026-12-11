//! Host tests for the virtio-input codec, config space and polling device.

use super::mock::{MAX_BUFFER_BYTES, MockInput, MockSink};
use super::*;
use crate::virtio::status;

fn push_events(mock: &mut MockInput, events: &[VirtioInputEvent]) {
    assert!(events.len() * EVENT_SIZE <= MAX_BUFFER_BYTES);
    let mut bytes = [0u8; MAX_BUFFER_BYTES];
    for (index, event) in events.iter().enumerate() {
        let start = index * EVENT_SIZE;
        bytes[start..start + EVENT_SIZE].copy_from_slice(&event.encode());
    }
    assert!(mock.push_buffer(&bytes[..events.len() * EVENT_SIZE]));
}

fn ready(repeat: bool) -> VirtioInput {
    let mut input = VirtioInput::new();
    assert_eq!(input.acknowledge().expect("ack"), status::ACKNOWLEDGE);
    let features = if repeat { F_REPEAT } else { 0 };
    assert_eq!(
        input
            .negotiate_features(features, features)
            .expect("features"),
        features
    );
    input
        .confirm_features(status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK)
        .expect("confirm");
    assert_ne!(input.driver_ok().expect("driver ok") & status::DRIVER_OK, 0);
    input
}

#[test]
fn wire_event_is_little_endian_and_eight_bytes() {
    assert_eq!(core::mem::size_of::<VirtioInputEvent>(), 8);
    assert_eq!(core::mem::offset_of!(VirtioInputEvent, type_), 0);
    assert_eq!(core::mem::offset_of!(VirtioInputEvent, code), 2);
    assert_eq!(core::mem::offset_of!(VirtioInputEvent, value), 4);

    let event = VirtioInputEvent::new(ev::KEY, 30, -2);
    let wire = event.encode();
    assert_eq!(wire, [1, 0, 30, 0, 0xfe, 0xff, 0xff, 0xff]);
    assert_eq!(VirtioInputEvent::decode(&wire).expect("decode"), event);
    assert_eq!(
        VirtioInputEvent::decode(&wire[..7]),
        Err(VirtioInputError::TruncatedEvent {
            length: 7,
            minimum: EVENT_SIZE,
        })
    );
}

#[test]
fn buffer_decoding_rejects_truncation_and_short_output() {
    let mut out = [VirtioInputEvent::ZERO; 2];
    assert_eq!(
        decode_events(&[0u8; 12], &mut out),
        Err(VirtioInputError::TruncatedBuffer {
            length: 12,
            event_size: EVENT_SIZE,
        })
    );
    let mut none = [];
    assert_eq!(
        decode_events(&[0u8; EVENT_SIZE], &mut none),
        Err(VirtioInputError::EventBufferTooSmall {
            used: EVENT_SIZE,
            capacity: 0,
        })
    );
}

#[test]
fn malformed_events_are_rejected() {
    assert_eq!(
        VirtioInputEvent::new(0x20, 0, 0).validate(),
        Err(VirtioInputError::InvalidEventType { type_: 0x20 })
    );
    assert!(matches!(
        VirtioInputEvent::new(ev::KEY, 30, 3).validate(),
        Err(VirtioInputError::MalformedEvent { .. })
    ));
    assert!(matches!(
        VirtioInputEvent::new(ev::SYN, ev::SYN_REPORT, 1).validate(),
        Err(VirtioInputError::MalformedEvent { .. })
    ));
    assert!(
        VirtioInputEvent::new(ev::KEY, 30, ev::KEY_PRESS)
            .validate()
            .is_ok()
    );
    assert!(VirtioInputEvent::new(ev::ABS, 0, -100).validate().is_ok());
}

#[test]
fn malformed_buffer_delivers_nothing_and_recycles() {
    let mut input = ready(false);
    let mut mock = MockInput::new();
    let mut sink = MockSink::new();
    let mut bytes = [0u8; EVENT_SIZE + 4];
    bytes[..EVENT_SIZE].copy_from_slice(&VirtioInputEvent::new(ev::KEY, 30, 1).encode());
    assert!(mock.push_buffer(&bytes));

    assert_eq!(
        input.poll_events(&mut mock, &mut sink),
        Err(VirtioInputError::TruncatedBuffer {
            length: EVENT_SIZE + 4,
            event_size: EVENT_SIZE,
        })
    );
    assert!(sink.is_empty());
    assert_eq!(mock.recycled(), 1);
}

#[test]
fn config_name_ev_bits_devids_and_absinfo() {
    let mut mock = MockInput::new();
    mock.set_name(b"Kavrion Keyboard\0");
    let mut name = [0u8; config::DATA_BYTES];
    let name_len = read_id_name(&mut mock, &mut name).expect("name");
    assert_eq!(trim_name(&name[..name_len]), b"Kavrion Keyboard");

    mock.set_ev_bits(ev::KEY, &[0, 0, 0, 0x40]);
    let mut bits = [0u8; config::DATA_BYTES];
    let bits_len = read_ev_bits(&mut mock, ev::KEY, &mut bits).expect("bits");
    assert!(bitmap_supports(&bits[..bits_len], 30));
    assert!(!bitmap_supports(&bits[..bits_len], 31));
    assert!(!bitmap_supports(&bits[..bits_len], 4096));

    mock.set_devids(&[0x03, 0x00, 0x34, 0x12, 0x78, 0x56, 0xbc, 0x9a]);
    let ids = read_devids(&mut mock).expect("devids");
    assert_eq!(
        ids,
        VirtioInputDevIds {
            bustype: 3,
            vendor: 0x1234,
            product: 0x5678,
            version: 0x9abc,
        }
    );

    let mut abs = [0u8; config::ABS_INFO_BYTES];
    abs[0..4].copy_from_slice(&(-10i32).to_le_bytes());
    abs[4..8].copy_from_slice(&100i32.to_le_bytes());
    abs[8..12].copy_from_slice(&1i32.to_le_bytes());
    abs[12..16].copy_from_slice(&2i32.to_le_bytes());
    abs[16..20].copy_from_slice(&3i32.to_le_bytes());
    mock.set_abs_info(&abs);
    let info = read_abs_info(&mut mock, ev::ABS as u8).expect("absinfo");
    assert_eq!(
        info,
        VirtioInputAbsInfo {
            min: -10,
            max: 100,
            fuzz: 1,
            flat: 2,
            res: 3,
        }
    );
}

#[test]
fn config_rejects_short_buffers() {
    let mut mock = MockInput::new();
    mock.set_name(b"a name longer than four bytes");
    let mut small = [0u8; 4];
    assert!(matches!(
        read_id_name(&mut mock, &mut small),
        Err(VirtioInputError::ConfigBufferTooSmall { provided: 4, .. })
    ));
    assert_eq!(
        read_ev_bits(&mut mock, 0x100, &mut small),
        Err(VirtioInputError::InvalidConfigSubsel { event_type: 0x100 })
    );
}

#[test]
fn feature_negotiation_and_status_order() {
    let mut input = VirtioInput::new();
    let mut mock = MockInput::new();
    let mut sink = MockSink::new();
    assert_eq!(
        input.poll_events(&mut mock, &mut sink),
        Err(VirtioInputError::NotReady)
    );
    assert!(matches!(
        input.negotiate_features(0, 0),
        Err(VirtioInputError::InvalidStatus { .. })
    ));

    assert_eq!(input.acknowledge().expect("ack"), status::ACKNOWLEDGE);
    assert!(matches!(
        input.acknowledge(),
        Err(VirtioInputError::InvalidStatus { .. })
    ));
    assert_eq!(
        input.negotiate_features(0, F_REPEAT),
        Err(VirtioInputError::FeatureNotOffered { feature: F_REPEAT })
    );
    assert!(matches!(
        input.negotiate_features(u64::MAX, 1 << 40),
        Err(VirtioInputError::UnsupportedFeatures { .. })
    ));

    assert_eq!(
        input
            .negotiate_features(F_REPEAT, F_REPEAT)
            .expect("features"),
        F_REPEAT
    );
    assert!(input.repeat_enabled());
    assert_eq!(
        input.confirm_features(status::ACKNOWLEDGE),
        Err(VirtioInputError::FeaturesRejected)
    );
    assert_ne!(input.status() & status::FAILED, 0);
    assert!(input.driver_ok().is_err());

    input.reset();
    assert_eq!(input.status(), 0);
    assert!(!input.repeat_enabled());
}

#[test]
fn poll_counts_syn_batches_and_recycles() {
    let mut input = ready(false);
    let mut mock = MockInput::new();
    let mut sink = MockSink::new();
    push_events(
        &mut mock,
        &[
            VirtioInputEvent::new(ev::KEY, 30, ev::KEY_PRESS),
            VirtioInputEvent::new(ev::SYN, ev::SYN_REPORT, 0),
            VirtioInputEvent::new(ev::KEY, 30, ev::KEY_RELEASE),
            VirtioInputEvent::new(ev::SYN, ev::SYN_REPORT, 0),
        ],
    );

    let report = input.poll_events(&mut mock, &mut sink).expect("poll");
    assert_eq!(
        report,
        PollReport {
            buffers: 1,
            events: 4,
            batches: 2,
            syn_dropped: 0,
            skipped_repeat: 0,
            sink_dropped: 0,
        }
    );
    assert_eq!(sink.len(), 4);
    assert_eq!(sink.events()[1].code, ev::SYN_REPORT);
    assert_eq!(mock.recycled(), 1);
    assert!(!input.pending_batch());
    assert_eq!(input.batches(), 2);
}

#[test]
fn repeat_is_filtered_unless_negotiated() {
    let events = [
        VirtioInputEvent::new(ev::KEY, 30, ev::KEY_PRESS),
        VirtioInputEvent::new(ev::KEY, 30, ev::KEY_REPEAT),
        VirtioInputEvent::new(ev::SYN, ev::SYN_REPORT, 0),
    ];

    let mut filtered = ready(false);
    let mut mock = MockInput::new();
    let mut sink = MockSink::new();
    push_events(&mut mock, &events);
    let report = filtered.poll_events(&mut mock, &mut sink).expect("poll");
    assert_eq!(report.skipped_repeat, 1);
    assert_eq!(report.events, 2);
    assert_eq!(sink.len(), 2);

    let mut forwarded = ready(true);
    let mut mock = MockInput::new();
    let mut sink = MockSink::new();
    push_events(&mut mock, &events);
    let report = forwarded.poll_events(&mut mock, &mut sink).expect("poll");
    assert_eq!(report.skipped_repeat, 0);
    assert_eq!(report.events, 3);
    assert_eq!(sink.events()[1].value, ev::KEY_REPEAT);
}

#[test]
fn syn_dropped_is_counted_and_closes_the_batch() {
    let mut input = ready(false);
    let mut mock = MockInput::new();
    let mut sink = MockSink::new();
    push_events(
        &mut mock,
        &[
            VirtioInputEvent::new(ev::KEY, 30, ev::KEY_PRESS),
            VirtioInputEvent::new(ev::SYN, ev::SYN_DROPPED, 0),
        ],
    );
    let report = input.poll_events(&mut mock, &mut sink).expect("poll");
    assert_eq!(report.syn_dropped, 1);
    assert_eq!(report.batches, 0);
    assert!(!input.pending_batch());
    assert_eq!(input.syn_dropped(), 1);
}

#[test]
fn incomplete_batch_stays_pending() {
    let mut input = ready(false);
    let mut mock = MockInput::new();
    let mut sink = MockSink::new();
    push_events(
        &mut mock,
        &[VirtioInputEvent::new(ev::KEY, 30, ev::KEY_PRESS)],
    );
    let report = input.poll_events(&mut mock, &mut sink).expect("poll");
    assert_eq!(report.events, 1);
    assert_eq!(report.batches, 0);
    assert!(input.pending_batch());
}

#[test]
fn sink_drop_policy_is_reported() {
    let mut input = ready(false);
    let mut mock = MockInput::new();
    let mut sink = MockSink::new();
    sink.set_accept_limit(1);
    push_events(
        &mut mock,
        &[
            VirtioInputEvent::new(ev::KEY, 30, ev::KEY_PRESS),
            VirtioInputEvent::new(ev::KEY, 31, ev::KEY_PRESS),
        ],
    );
    let report = input.poll_events(&mut mock, &mut sink).expect("poll");
    assert_eq!(report.events, 2);
    assert_eq!(report.sink_dropped, 1);
    assert_eq!(sink.len(), 1);
    assert_eq!(sink.events()[0].code, 30);
}

#[test]
fn qemu_pci_ids_match_the_observations() {
    assert_eq!(DEVICE_ID, 18);
    assert_eq!(PCI_VENDOR_ID, 0x1af4);
    assert_eq!(PCI_DEVICE_ID_LEGACY, 0x1011);
    assert_eq!(PCI_DEVICE_ID_MODERN, 0x1052);
    assert_eq!(PCI_SUBSYSTEM_ID, 0x1100);
    assert_eq!(SUPPORTED_FEATURES, F_REPEAT);
    assert_eq!(VIRTIO_INPUT_F_REPEAT, F_REPEAT);
    assert_eq!(F_REPEAT, 1);
    assert_eq!(config::VIRTIO_INPUT_CFG_ID_NAME, config::ID_NAME);
    assert_eq!(config::VIRTIO_INPUT_CFG_ID_DEVIDS, config::ID_DEVIDS);
    assert_eq!(config::VIRTIO_INPUT_CFG_EV_BITS, config::EV_BITS);
    assert_eq!(config::VIRTIO_INPUT_CFG_ABS_INFO, config::ABS_INFO);
    assert_eq!(config::VIRTIO_INPUT_CFG_PROP_BITS, config::PROP_BITS);
    assert_eq!(MAX_EVENT_BUFFER % EVENT_SIZE, 0);
}
