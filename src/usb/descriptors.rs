//! USB standard descriptors, configuration blobs and control request packets.
//!
//! [`UsbDescriptorIter`] walks the tagged descriptor stream returned by a
//! `GET_DESCRIPTOR(CONFIGURATION)` transfer, validating every length and
//! bounding the walk. [`parse_config_blob`] groups interfaces and endpoints
//! and provides helpers to locate HID, hub and mass-storage interfaces.

use super::UsbError;

/// Descriptor type: device.
pub const DESC_DEVICE: u8 = 0x01;
/// Descriptor type: configuration.
pub const DESC_CONFIGURATION: u8 = 0x02;
/// Descriptor type: string.
pub const DESC_STRING: u8 = 0x03;
/// Descriptor type: interface.
pub const DESC_INTERFACE: u8 = 0x04;
/// Descriptor type: endpoint.
pub const DESC_ENDPOINT: u8 = 0x05;
/// Descriptor type: device qualifier.
pub const DESC_DEVICE_QUALIFIER: u8 = 0x06;
/// Descriptor type: other speed configuration.
pub const DESC_OTHER_SPEED: u8 = 0x07;
/// Descriptor type: interface power.
pub const DESC_INTERFACE_POWER: u8 = 0x08;
/// Descriptor type: HID.
pub const DESC_HID: u8 = 0x21;
/// Descriptor type: HID report.
pub const DESC_HID_REPORT: u8 = 0x22;
/// Descriptor type: hub.
pub const DESC_HUB: u8 = 0x29;
/// Descriptor type: super-speed endpoint companion.
pub const DESC_SS_ENDPOINT_COMPANION: u8 = 0x30;
/// Descriptor type: binary device object store.
pub const DESC_BOS: u8 = 0x0f;

/// Transfer type: control.
pub const ENDPOINT_CONTROL: u8 = 0;
/// Transfer type: isochronous.
pub const ENDPOINT_ISOCHRONOUS: u8 = 1;
/// Transfer type: bulk.
pub const ENDPOINT_BULK: u8 = 2;
/// Transfer type: interrupt.
pub const ENDPOINT_INTERRUPT: u8 = 3;

/// USB class triple (class, subclass, protocol).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InterfaceClass {
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
}

/// Parsed 18-byte standard device descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsbDeviceDescriptor {
    pub usb_version: u16,
    pub class: InterfaceClass,
    pub max_packet0: u8,
    pub vendor: u16,
    pub product: u16,
    pub device_version: u16,
    pub configurations: u8,
}

/// Parse an 18-byte device descriptor.
pub fn parse_device_descriptor(bytes: &[u8]) -> Result<UsbDeviceDescriptor, UsbError> {
    if bytes.len() < 18 || bytes[0] < 18 || bytes[1] != DESC_DEVICE {
        return Err(UsbError::Corrupted);
    }
    let max_packet0 = bytes[7];
    if !matches!(max_packet0, 8 | 16 | 32 | 64) {
        return Err(UsbError::NotSupported);
    }
    Ok(UsbDeviceDescriptor {
        usb_version: u16::from_le_bytes([bytes[2], bytes[3]]),
        class: InterfaceClass {
            class: bytes[4],
            subclass: bytes[5],
            protocol: bytes[6],
        },
        max_packet0,
        vendor: u16::from_le_bytes([bytes[8], bytes[9]]),
        product: u16::from_le_bytes([bytes[10], bytes[11]]),
        device_version: u16::from_le_bytes([bytes[12], bytes[13]]),
        configurations: bytes[17],
    })
}

/// Parsed configuration header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsbConfigDescriptor {
    pub total_length: u16,
    pub interfaces: u8,
    pub configuration_value: u8,
    pub attributes: u8,
    pub max_power_ma: u16,
}

/// Parsed interface descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InterfaceDescriptor {
    pub number: u8,
    pub alternate: u8,
    pub endpoints: u8,
    pub class: InterfaceClass,
    pub string_index: u8,
}

/// Parsed endpoint descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsbEndpointDescriptor {
    pub address: u8,
    pub attributes: u8,
    pub max_packet: u16,
    pub interval: u8,
}

impl UsbEndpointDescriptor {
    /// Endpoint number (`address & 0x0f`).
    pub const fn number(&self) -> u8 {
        self.address & 0x0f
    }

    /// True for IN endpoints (device-to-host).
    pub const fn is_in(&self) -> bool {
        self.address & 0x80 != 0
    }

    /// Transfer type from the attributes field.
    pub const fn transfer_type(&self) -> u8 {
        self.attributes & 0x03
    }

    /// True for bulk endpoints.
    pub const fn is_bulk(&self) -> bool {
        self.transfer_type() == ENDPOINT_BULK
    }

    /// True for interrupt endpoints.
    pub const fn is_interrupt(&self) -> bool {
        self.transfer_type() == ENDPOINT_INTERRUPT
    }

    /// Endpoint data toggle initialization bit (`wMaxPacketSize` bit 0 for
    /// high-speed interrupt/isochronous endpoints).
    pub const fn toggle(&self) -> u8 {
        ((self.max_packet >> 4) & 1) as u8
    }
}

/// Tagged raw descriptor view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsbDescriptor<'a> {
    pub kind: u8,
    pub data: &'a [u8],
}

/// Bounded iterator over a descriptor blob.
#[derive(Clone, Copy, Debug)]
pub struct UsbDescriptorIter<'a> {
    bytes: &'a [u8],
    offset: usize,
    remaining: usize,
}

/// Maximum number of descriptors yielded from one configuration blob.
pub const MAX_DESCRIPTORS: usize = 32;

impl<'a> UsbDescriptorIter<'a> {
    /// Start iterating at `offset` bytes into `bytes`.
    pub fn new(bytes: &'a [u8], offset: usize) -> Result<Self, UsbError> {
        if offset > bytes.len() {
            return Err(UsbError::Corrupted);
        }
        Ok(Self {
            bytes,
            offset,
            remaining: MAX_DESCRIPTORS,
        })
    }
}

impl<'a> Iterator for UsbDescriptorIter<'a> {
    type Item = Result<UsbDescriptor<'a>, UsbError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.offset >= self.bytes.len() || self.remaining == 0 {
            return None;
        }
        self.remaining -= 1;
        let header = self.bytes.get(self.offset..self.offset + 2)?;
        let length = usize::from(header[0]);
        let kind = header[1];
        if length < 2 || self.offset + length > self.bytes.len() {
            self.offset = self.bytes.len();
            return Some(Err(UsbError::Corrupted));
        }
        let data = &self.bytes[self.offset + 2..self.offset + length];
        self.offset += length;
        Some(Ok(UsbDescriptor { kind, data }))
    }
}

/// Interface with its endpoints from a configuration blob.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsbInterface {
    pub descriptor: InterfaceDescriptor,
    pub endpoints: alloc::vec::Vec<UsbEndpointDescriptor>,
    /// Class-specific descriptors seen between this interface and the next.
    pub class_descriptors: alloc::vec::Vec<alloc::vec::Vec<u8>>,
}

/// Parsed configuration blob.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsbConfiguration {
    pub descriptor: UsbConfigDescriptor,
    pub interfaces: alloc::vec::Vec<UsbInterface>,
}

/// Parse a configuration descriptor blob (starting with the configuration
/// descriptor at offset 0).
pub fn parse_config_blob(bytes: &[u8]) -> Result<UsbConfiguration, UsbError> {
    if bytes.len() < 9 || bytes[0] < 9 || bytes[1] != DESC_CONFIGURATION {
        return Err(UsbError::Corrupted);
    }
    let total = usize::from(u16::from_le_bytes([bytes[2], bytes[3]]));
    if total < 9 || total > bytes.len() || total < usize::from(bytes[0]) {
        return Err(UsbError::Corrupted);
    }
    let max_power = u16::from(bytes[8]);
    let descriptor = UsbConfigDescriptor {
        total_length: total as u16,
        interfaces: bytes[4],
        configuration_value: bytes[5],
        attributes: bytes[7],
        max_power_ma: if max_power <= 250 {
            max_power * 2
        } else {
            max_power * 8
        },
    };
    let mut interfaces: alloc::vec::Vec<UsbInterface> = alloc::vec::Vec::new();
    let iter = UsbDescriptorIter::new(&bytes[..total], usize::from(bytes[0]))?;
    for item in iter {
        let descriptor = item?;
        match descriptor.kind {
            DESC_INTERFACE => {
                if descriptor.data.len() < 7 {
                    return Err(UsbError::Corrupted);
                }
                interfaces.push(UsbInterface {
                    descriptor: InterfaceDescriptor {
                        number: descriptor.data[0],
                        alternate: descriptor.data[1],
                        endpoints: descriptor.data[2],
                        class: InterfaceClass {
                            class: descriptor.data[3],
                            subclass: descriptor.data[4],
                            protocol: descriptor.data[5],
                        },
                        string_index: descriptor.data[6],
                    },
                    endpoints: alloc::vec::Vec::new(),
                    class_descriptors: alloc::vec::Vec::new(),
                });
            }
            DESC_ENDPOINT => {
                let interface = interfaces.last_mut().ok_or(UsbError::Corrupted)?;
                if descriptor.data.len() < 5 {
                    return Err(UsbError::Corrupted);
                }
                let max_packet =
                    u16::from_le_bytes([descriptor.data[2], descriptor.data[3]]) & 0x7ff;
                if max_packet == 0 {
                    return Err(UsbError::Corrupted);
                }
                interface.endpoints.push(UsbEndpointDescriptor {
                    address: descriptor.data[0],
                    attributes: descriptor.data[1],
                    max_packet,
                    interval: descriptor.data[4],
                });
            }
            DESC_HID | DESC_SS_ENDPOINT_COMPANION | DESC_INTERFACE_POWER => {
                if let Some(interface) = interfaces.last_mut() {
                    interface.class_descriptors.push(descriptor.data.to_vec());
                }
            }
            kind if (0x20..=0x2f).contains(&kind) => {
                if let Some(interface) = interfaces.last_mut() {
                    interface.class_descriptors.push(descriptor.data.to_vec());
                }
            }
            _ => {}
        }
    }
    Ok(UsbConfiguration {
        descriptor,
        interfaces,
    })
}

/// Parse a UTF-16LE string descriptor (returns `None` for unsupported langs).
pub fn parse_string_descriptor(bytes: &[u8]) -> Result<alloc::string::String, UsbError> {
    if bytes.len() < 2 || bytes[0] < 2 || bytes[1] != DESC_STRING {
        return Err(UsbError::Corrupted);
    }
    let length = usize::from(bytes[0]).min(bytes.len());
    let payload = &bytes[2..length];
    if !payload.len().is_multiple_of(2) {
        return Err(UsbError::Corrupted);
    }
    let mut output = alloc::string::String::new();
    for chunk in payload.as_chunks::<2>().0 {
        let code = u16::from_le_bytes([chunk[0], chunk[1]]);
        let ch = char::from_u32(u32::from(code)).ok_or(UsbError::Corrupted)?;
        output.push(ch);
    }
    Ok(output)
}

/// Standard and class setup packet (8 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetupPacket {
    pub request_type: u8,
    pub request: u8,
    pub value: u16,
    pub index: u16,
    pub length: u16,
}

impl SetupPacket {
    /// Encode as the 8-byte USB setup packet in little-endian fields.
    pub const fn to_bytes(self) -> [u8; 8] {
        let value = self.value.to_le_bytes();
        let index = self.index.to_le_bytes();
        let length = self.length.to_le_bytes();
        [
            self.request_type,
            self.request,
            value[0],
            value[1],
            index[0],
            index[1],
            length[0],
            length[1],
        ]
    }

    /// Decode an 8-byte setup packet.
    pub fn from_bytes(bytes: &[u8; 8]) -> Self {
        Self {
            request_type: bytes[0],
            request: bytes[1],
            value: u16::from_le_bytes([bytes[2], bytes[3]]),
            index: u16::from_le_bytes([bytes[4], bytes[5]]),
            length: u16::from_le_bytes([bytes[6], bytes[7]]),
        }
    }

    /// Build a standard GET_DESCRIPTOR request.
    pub const fn get_descriptor(kind: u8, index: u8, language: u16, length: u16) -> Self {
        Self {
            request_type: 0x80,
            request: 0x06,
            value: ((kind as u16) << 8) | index as u16,
            index: language,
            length,
        }
    }

    /// Build a standard GET_DESCRIPTOR request with an interface index.
    pub const fn get_descriptor_interface(kind: u8, interface: u16, length: u16) -> Self {
        Self {
            request_type: 0x81,
            request: 0x06,
            value: (kind as u16) << 8,
            index: interface,
            length,
        }
    }

    /// Build a standard SET_CONFIGURATION request.
    pub const fn set_configuration(value: u8) -> Self {
        Self {
            request_type: 0x00,
            request: 0x09,
            value: value as u16,
            index: 0,
            length: 0,
        }
    }

    /// Build a standard SET_INTERFACE request.
    pub const fn set_interface(interface: u8, alternate: u8) -> Self {
        Self {
            request_type: 0x01,
            request: 0x0b,
            value: alternate as u16,
            index: interface as u16,
            length: 0,
        }
    }

    /// Build a standard GET_STATUS request for an interface/endpoint.
    pub const fn get_status(recipient: u8, index: u16) -> Self {
        Self {
            request_type: 0x80 | (recipient & 0x1f),
            request: 0x00,
            value: 0,
            index,
            length: 2,
        }
    }

    /// Build a HID class SET_PROTOCOL request (0 boot, 1 report).
    pub const fn hid_set_protocol(interface: u8, protocol: u8) -> Self {
        Self {
            request_type: 0x21,
            request: 0x0b,
            value: protocol as u16,
            index: interface as u16,
            length: 0,
        }
    }

    /// Build a HID class SET_IDLE request.
    pub const fn hid_set_idle(interface: u8, duration: u8) -> Self {
        Self {
            request_type: 0x21,
            request: 0x0a,
            value: (duration as u16) << 8,
            index: interface as u16,
            length: 0,
        }
    }

    /// Build a HID class GET_REPORT request.
    pub const fn hid_get_report(interface: u8, kind: u8, report_id: u8, length: u16) -> Self {
        Self {
            request_type: 0xa1,
            request: 0x01,
            value: ((kind as u16) << 8) | report_id as u16,
            index: interface as u16,
            length,
        }
    }

    /// Build a bulk-only mass-storage class request (reset/recovery or get max
    /// LUN), where `request` uses the class request code.
    pub const fn class_request(request: u8, value: u16, interface: u8, length: u16) -> Self {
        Self {
            request_type: 0x21,
            request,
            value,
            index: interface as u16,
            length,
        }
    }
}

/// Find a bulk-only mass-storage interface (`08:06:50`) with bulk IN/OUT.
pub fn find_bot_interface(config: &UsbConfiguration) -> Option<&UsbInterface> {
    config.interfaces.iter().find(|interface| {
        interface.descriptor.class.class == super::storage::MASS_STORAGE_CLASS
            && interface.descriptor.class.subclass == super::storage::SCSI_SCSI_SUBCLASS
            && interface.descriptor.class.protocol == super::storage::BOT_PROTOCOL
            && interface
                .endpoints
                .iter()
                .any(|ep| ep.is_bulk() && ep.is_in())
            && interface
                .endpoints
                .iter()
                .any(|ep| ep.is_bulk() && !ep.is_in())
    })
}

/// Find a HID interface (class 3) with an interrupt IN endpoint.
pub fn find_hid_interface(config: &UsbConfiguration) -> Option<&UsbInterface> {
    config.interfaces.iter().find(|interface| {
        interface.descriptor.class.class == 3
            && interface
                .endpoints
                .iter()
                .any(|ep| ep.is_interrupt() && ep.is_in())
    })
}

/// Find a hub interface (class 9).
pub fn find_hub_interface(config: &UsbConfiguration) -> Option<&UsbInterface> {
    config
        .interfaces
        .iter()
        .find(|interface| interface.descriptor.class.class == super::hub::HUB_CLASS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn descriptor(kind: u8, data: &[u8]) -> alloc::vec::Vec<u8> {
        let mut out = alloc::vec![(data.len() + 2) as u8, kind];
        out.extend_from_slice(data);
        out
    }

    fn sample_config() -> alloc::vec::Vec<u8> {
        let mut body = alloc::vec![9, DESC_CONFIGURATION];
        body.extend_from_slice(&0x0020u16.to_le_bytes());
        body.push(2); // interfaces
        body.push(1); // config value
        body.push(0); // string
        body.push(0x80 | 0x40); // self powered
        body.push(50); // 100 mA

        let mut hid = descriptor(DESC_INTERFACE, &[0, 0, 1, 3, 1, 1, 0]);
        hid.extend_from_slice(&descriptor(DESC_HID, &[0x11, 0x01, 0, 1, 0x22, 0x3f, 0]));
        hid.extend_from_slice(&descriptor(DESC_ENDPOINT, &[0x81, 0x03, 0x08, 0x00, 10]));
        body.extend_from_slice(&hid);

        let mut storage = descriptor(DESC_INTERFACE, &[1, 0, 2, 8, 6, 0x50, 0]);
        storage.extend_from_slice(&descriptor(DESC_ENDPOINT, &[0x82, 0x02, 0x00, 0x02, 0]));
        storage.extend_from_slice(&descriptor(DESC_ENDPOINT, &[0x02, 0x02, 0x00, 0x02, 0]));
        body.extend_from_slice(&storage);
        let body_len = body.len() as u16;
        body[2..4].copy_from_slice(&body_len.to_le_bytes());
        body
    }

    #[test]
    fn parses_device_descriptor() {
        let mut bytes = alloc::vec![0u8; 18];
        bytes[0] = 18;
        bytes[1] = DESC_DEVICE;
        bytes[2..4].copy_from_slice(&0x0200u16.to_le_bytes());
        bytes[4..7].copy_from_slice(&[0, 0, 0]);
        bytes[7] = 64;
        bytes[8..10].copy_from_slice(&0x8086u16.to_le_bytes());
        bytes[10..12].copy_from_slice(&0x1234u16.to_le_bytes());
        bytes[12..14].copy_from_slice(&0x0100u16.to_le_bytes());
        bytes[17] = 1;
        let device = parse_device_descriptor(&bytes).unwrap();
        assert_eq!(device.vendor, 0x8086);
        assert_eq!(device.product, 0x1234);
        assert_eq!(device.max_packet0, 64);
        assert_eq!(device.usb_version, 0x0200);
        assert_eq!(
            parse_device_descriptor(&bytes[..17]),
            Err(UsbError::Corrupted)
        );
        bytes[7] = 10;
        assert_eq!(parse_device_descriptor(&bytes), Err(UsbError::NotSupported));
    }

    #[test]
    fn iterates_and_parses_configuration_blob() {
        let blob = sample_config();
        let parsed = parse_config_blob(&blob).unwrap();
        assert_eq!(parsed.descriptor.configuration_value, 1);
        assert_eq!(parsed.descriptor.interfaces, 2);
        assert_eq!(parsed.descriptor.max_power_ma, 100);
        assert_eq!(parsed.interfaces.len(), 2);
        assert_eq!(parsed.interfaces[0].descriptor.class.class, 3);
        assert_eq!(parsed.interfaces[0].endpoints.len(), 1);
        assert!(parsed.interfaces[0].endpoints[0].is_in());
        assert!(parsed.interfaces[0].endpoints[0].is_interrupt());
        assert_eq!(parsed.interfaces[0].endpoints[0].max_packet, 8);
        assert_eq!(parsed.interfaces[1].endpoints.len(), 2);

        let hid = find_hid_interface(&parsed).unwrap();
        assert_eq!(hid.descriptor.number, 0);
        let bot = find_bot_interface(&parsed).unwrap();
        assert_eq!(bot.descriptor.number, 1);
        assert_eq!(bot.endpoints.len(), 2);
        assert!(find_hub_interface(&parsed).is_none());

        let mut iter = UsbDescriptorIter::new(&blob, 9).unwrap();
        let kinds: alloc::vec::Vec<u8> = iter.by_ref().map(|item| item.unwrap().kind).collect();
        assert_eq!(
            kinds,
            alloc::vec![
                DESC_INTERFACE,
                DESC_HID,
                DESC_ENDPOINT,
                DESC_INTERFACE,
                DESC_ENDPOINT,
                DESC_ENDPOINT
            ]
        );
    }

    #[test]
    fn rejects_malformed_configuration_blobs() {
        let mut blob = sample_config();
        assert_eq!(parse_config_blob(&blob[..8]), Err(UsbError::Corrupted));
        // Descriptor length zero loops: iterator stops with error.
        blob[9] = 0;
        assert_eq!(parse_config_blob(&blob), Err(UsbError::Corrupted));
        let mut truncated = sample_config();
        truncated.pop();
        truncated[2..4].copy_from_slice(&(sample_config().len() as u16).to_le_bytes());
        assert_eq!(parse_config_blob(&truncated), Err(UsbError::Corrupted));
        let mut wrong = sample_config();
        wrong[1] = DESC_INTERFACE;
        assert_eq!(parse_config_blob(&wrong), Err(UsbError::Corrupted));
    }

    #[test]
    fn endpoint_helpers_address_direction_and_companion() {
        let ep = UsbEndpointDescriptor {
            address: 0x82,
            attributes: ENDPOINT_BULK,
            max_packet: 512,
            interval: 0,
        };
        assert_eq!(ep.number(), 2);
        assert!(ep.is_in());
        assert!(ep.is_bulk());
        assert!(!ep.is_interrupt());

        // Super-speed companion descriptor is attached to the interface.
        let mut body = descriptor(DESC_INTERFACE, &[0, 0, 1, 0, 0, 0, 0]);
        body.extend_from_slice(&descriptor(DESC_ENDPOINT, &[0x81, 0x02, 0x00, 0x02, 0]));
        body.extend_from_slice(&descriptor(DESC_SS_ENDPOINT_COMPANION, &[0x00, 1]));
        let mut blob = alloc::vec![9, DESC_CONFIGURATION];
        blob.extend_from_slice(&0u16.to_le_bytes());
        blob.extend_from_slice(&[1, 1, 0, 0x80, 0]);
        blob.extend_from_slice(&body);
        let blob_len = blob.len() as u16;
        blob[2..4].copy_from_slice(&blob_len.to_le_bytes());
        let config = parse_config_blob(&blob).unwrap();
        assert_eq!(config.interfaces[0].class_descriptors.len(), 1);
    }

    #[test]
    fn strings_and_setup_packets_roundtrip() {
        let mut string = alloc::vec![14, DESC_STRING];
        for unit in "Kav".encode_utf16() {
            string.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(parse_string_descriptor(&string).unwrap(), "Kav");
        assert_eq!(
            parse_string_descriptor(&[2, DESC_STRING]),
            Ok(alloc::string::String::new())
        );
        assert_eq!(
            parse_string_descriptor(&[3, DESC_STRING, 0]),
            Err(UsbError::Corrupted)
        );

        let setup = SetupPacket::get_descriptor(DESC_HID_REPORT, 0, 0, 63);
        let bytes = setup.to_bytes();
        assert_eq!(bytes[0], 0x80);
        assert_eq!(bytes[1], 0x06);
        assert_eq!(bytes[3], DESC_HID_REPORT);
        assert_eq!(SetupPacket::from_bytes(&bytes), setup);
        assert_eq!(SetupPacket::set_configuration(1).value, 1);
        assert_eq!(SetupPacket::set_interface(1, 2).index, 1);
        assert_eq!(SetupPacket::hid_set_protocol(0, 0).request, 0x0b);
        assert_eq!(SetupPacket::hid_set_idle(0, 0).value, 0);
        assert_eq!(
            SetupPacket::hid_get_report(0, 0x22, 2, 32).request_type,
            0xa1
        );
        assert_eq!(SetupPacket::get_status(1, 0).length, 2);
        assert_eq!(SetupPacket::class_request(0xff, 0, 1, 0).index, 1);
    }
}
