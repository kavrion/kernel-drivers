use super::UsbError;
use super::hid::*;

const BOOT_KEYBOARD: &[u8] = &[
    0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0x05, 0x07, 0x19, 0xe0, 0x29, 0xe7, 0x15, 0x00, 0x25, 0x01,
    0x75, 0x01, 0x95, 0x08, 0x81, 0x02, 0x95, 0x01, 0x75, 0x08, 0x81, 0x01, 0x95, 0x05, 0x75, 0x01,
    0x05, 0x08, 0x19, 0x01, 0x29, 0x05, 0x91, 0x02, 0x95, 0x01, 0x75, 0x03, 0x91, 0x01, 0x95, 0x06,
    0x75, 0x08, 0x15, 0x00, 0x25, 0x65, 0x05, 0x07, 0x19, 0x00, 0x29, 0x65, 0x81, 0x00, 0xc0,
];

const MOUSE: &[u8] = &[
    0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x03,
    0x15, 0x00, 0x25, 0x01, 0x95, 0x03, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01, 0x75, 0x05, 0x81, 0x01,
    0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x03,
    0x81, 0x06, 0xc0, 0xc0,
];

const TABLET: &[u8] = &[
    0x05, 0x0d, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x20, 0xa1, 0x00, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31,
    0x15, 0x00, 0x26, 0xff, 0x0f, 0x75, 0x10, 0x95, 0x02, 0x81, 0x02, 0x05, 0x09, 0x19, 0x01, 0x29,
    0x02, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x02, 0x81, 0x02, 0x95, 0x06, 0x75, 0x01, 0x81,
    0x03, 0xc0, 0xc0,
];

#[test]
fn parses_boot_keyboard_descriptor() {
    let descriptor = HidDescriptor::parse(BOOT_KEYBOARD).unwrap();
    assert_eq!(descriptor.kind(), HidDeviceKind::Keyboard);
    assert!(!descriptor.uses_report_ids());
    assert_eq!(descriptor.input_bits(0), Some(64));
    // Modifier field, reserved byte, LED output, key array.
    let modifier = &descriptor.fields[0];
    assert_eq!(modifier.report_type, HidReportType::Input);
    assert_eq!(modifier.report_size, 1);
    assert_eq!(modifier.report_count, 8);
    assert_eq!(modifier.logical_min, 0);
    assert_eq!(modifier.logical_max, 1);
    assert!(modifier.flags.is_variable());
    assert_eq!(modifier.usage_at(0), HidUsage::new(0x07, 0xe0));
    assert_eq!(modifier.usage_at(7), HidUsage::new(0x07, 0xe7));
    let led = descriptor
        .fields
        .iter()
        .find(|field| field.report_type == HidReportType::Output)
        .unwrap();
    assert_eq!(led.usage_page, 0x08);
    assert_eq!(led.usage_min, 1);
    assert_eq!(led.usage_max, 5);
    let keys = descriptor
        .fields
        .iter()
        .find(|field| field.report_type == HidReportType::Input && field.flags.is_array())
        .unwrap();
    assert_eq!(keys.report_size, 8);
    assert_eq!(keys.report_count, 6);
    assert_eq!(keys.logical_max, 0x65);
}

#[test]
fn decodes_keyboard_press_release_and_modifiers() {
    let mut decoder = HidDecoder::new(HidDescriptor::parse(BOOT_KEYBOARD).unwrap());
    let mut events = Vec::new();
    decoder.decode(&[0x02, 0x00, 0x04, 0, 0, 0, 0, 0], &mut events);
    assert!(events.contains(&HidEvent {
        ty: EV_KEY,
        code: 42,
        value: 1
    }));
    assert!(events.contains(&HidEvent {
        ty: EV_KEY,
        code: 30,
        value: 1
    }));
    assert_eq!(events.last().unwrap().ty, EV_SYN);

    events.clear();
    decoder.decode(&[0x02, 0x00, 0x04, 0, 0, 0, 0, 0], &mut events);
    // Same report: no new key edges, only SYN.
    assert_eq!(
        events,
        vec![HidEvent {
            ty: EV_SYN,
            code: SYN_REPORT,
            value: 0
        }]
    );

    events.clear();
    decoder.decode(&[0x00, 0x00, 0x00, 0, 0, 0, 0, 0], &mut events);
    assert!(events.contains(&HidEvent {
        ty: EV_KEY,
        code: 42,
        value: 0
    }));
    assert!(events.contains(&HidEvent {
        ty: EV_KEY,
        code: 30,
        value: 0
    }));
    assert_eq!(events.len(), 3);
}

#[test]
fn parses_and_decodes_relative_mouse() {
    let descriptor = HidDescriptor::parse(MOUSE).unwrap();
    assert_eq!(descriptor.kind(), HidDeviceKind::Mouse);
    assert_eq!(descriptor.input_bits(0), Some(32));
    let button = &descriptor.fields[0];
    assert!(button.flags.is_variable());
    assert!(!button.flags.is_relative());
    assert_eq!(button.usage_at(0), HidUsage::new(0x09, 1));
    assert_eq!(button.usage_at(2), HidUsage::new(0x09, 3));
    let axes = &descriptor.fields[2];
    assert!(axes.flags.is_relative());
    assert_eq!(axes.logical_min, -127);
    assert_eq!(axes.logical_max, 127);
    assert_eq!(axes.usage_at(0), HidUsage::new(0x01, 0x30));
    assert_eq!(axes.usage_at(1), HidUsage::new(0x01, 0x31));
    assert_eq!(axes.usage_at(2), HidUsage::new(0x01, 0x38));

    let mut decoder = HidDecoder::new(descriptor);
    let mut events = Vec::new();
    decoder.decode(&[0x01, 0x05, 0xfb, 0x01], &mut events);
    assert!(events.contains(&HidEvent {
        ty: EV_KEY,
        code: BTN_LEFT,
        value: 1
    }));
    assert!(events.contains(&HidEvent {
        ty: EV_REL,
        code: REL_X,
        value: 5
    }));
    assert!(events.contains(&HidEvent {
        ty: EV_REL,
        code: REL_Y,
        value: -5
    }));
    assert!(events.contains(&HidEvent {
        ty: EV_REL,
        code: REL_WHEEL,
        value: 1
    }));

    events.clear();
    decoder.decode(&[0x00, 0x00, 0x00, 0xff], &mut events);
    assert!(events.contains(&HidEvent {
        ty: EV_KEY,
        code: BTN_LEFT,
        value: 0
    }));
    assert!(events.contains(&HidEvent {
        ty: EV_REL,
        code: REL_WHEEL,
        value: -1
    }));
}

#[test]
fn parses_and_decodes_absolute_tablet() {
    let descriptor = HidDescriptor::parse(TABLET).unwrap();
    assert_eq!(descriptor.kind(), HidDeviceKind::Tablet);
    let mut decoder = HidDecoder::new(descriptor);
    let mut events = Vec::new();
    decoder.decode(&[0x34, 0x12, 0x78, 0x56, 0x01], &mut events);
    assert!(events.contains(&HidEvent {
        ty: EV_ABS,
        code: ABS_X,
        value: 0x1234
    }));
    assert!(events.contains(&HidEvent {
        ty: EV_ABS,
        code: ABS_Y,
        value: 0x5678
    }));
    assert!(events.contains(&HidEvent {
        ty: EV_KEY,
        code: BTN_LEFT,
        value: 1
    }));
    events.clear();
    decoder.decode(&[0x00, 0x00, 0x00, 0x00, 0x00], &mut events);
    assert!(events.contains(&HidEvent {
        ty: EV_KEY,
        code: BTN_LEFT,
        value: 0
    }));
}

#[test]
fn report_ids_push_pop_and_consumer_page() {
    // Report ID 1: 8 bits consumer usage array; Report ID 2: 2 bits buttons.
    let bytes = [
        0x05, 0x0c, 0x09, 0x01, 0xa1, 0x01, // consumer control application
        0x85, 0x01, // report id 1
        0x19, 0x00, 0x2a, 0xff, 0x00, // usage min 0 max 255
        0x15, 0x00, 0x26, 0xff, 0x00, // logical 0..255
        0x75, 0x08, 0x95, 0x01, // 8 bits, count 1
        0x81, 0x00, // input array
        0x85, 0x02, // report id 2
        0x05, 0x09, 0x19, 0x01, 0x29, 0x02, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x02, 0x81,
        0x02, // input variable 2 bits
        0x75, 0x06, 0x81, 0x03, // padding
        0xa4, // push
        0x05, 0x01, 0x09, 0x30, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x01, 0x81,
        0x06, // input rel X
        0xb4, // pop
        0xc0,
    ];
    // The pop restores report id 1; the descriptor is intentionally unusual
    // but must still parse without panicking.
    let descriptor = HidDescriptor::parse(&bytes).unwrap();
    assert!(descriptor.uses_report_ids());
    let mut decoder = HidDecoder::new(descriptor);
    let mut events = Vec::new();
    decoder.decode(&[0x01, 0xcd], &mut events);
    assert!(events.contains(&HidEvent {
        ty: EV_KEY,
        code: 164,
        value: 1
    }));
    events.clear();
    decoder.decode(&[0x01, 0x00], &mut events);
    assert!(events.contains(&HidEvent {
        ty: EV_KEY,
        code: 164,
        value: 0
    }));

    // Report ID 2: buttons 1..2 with 6-bit padding.
    events.clear();
    decoder.decode(&[0x02, 0x01], &mut events);
    assert!(events.contains(&HidEvent {
        ty: EV_KEY,
        code: BTN_LEFT,
        value: 1
    }));
    // Relative X on report id 2 (restored by pop? report id remained 2).
    events.clear();
    decoder.decode(&[0x02, 0x00], &mut events);
    assert!(events.contains(&HidEvent {
        ty: EV_KEY,
        code: BTN_LEFT,
        value: 0
    }));
}

#[test]
fn rejects_bad_descriptor_items() {
    // Truncated item payload.
    assert_eq!(HidDescriptor::parse(&[0x05]), Err(UsbError::Corrupted));
    // Missing byte for a 4-byte item.
    assert_eq!(
        HidDescriptor::parse(&[0x07, 0x01, 0x02]),
        Err(UsbError::Corrupted)
    );
    // Report ID zero is invalid.
    assert_eq!(
        HidDescriptor::parse(&[0x85, 0x00]),
        Err(UsbError::Corrupted)
    );
    // Unknown item type.
    assert_eq!(HidDescriptor::parse(&[0x0c]), Err(UsbError::NotSupported));
    // Pop without push.
    assert_eq!(HidDescriptor::parse(&[0xb4]), Err(UsbError::Corrupted));
    // Long item bounds.
    assert_eq!(
        HidDescriptor::parse(&[0xfe, 0x02, 0x00, 0x01]),
        Err(UsbError::Corrupted)
    );
    // Too many fields.
    let mut flood = vec![0x75, 0x08, 0x95, 0x01, 0x81, 0x02];
    for _ in 0..200 {
        flood.extend_from_slice(&[0x75, 0x08, 0x95, 0x01, 0x81, 0x02]);
    }
    assert_eq!(HidDescriptor::parse(&flood), Err(UsbError::NoMemory));
}

#[test]
fn truncated_report_yields_no_panic() {
    let mut decoder = HidDecoder::new(HidDescriptor::parse(MOUSE).unwrap());
    let mut events = Vec::new();
    decoder.decode(&[0x00], &mut events);
    // Incomplete report only emits SYN when it has payload.
    assert!(events.iter().all(|event| event.ty == EV_SYN));
}
