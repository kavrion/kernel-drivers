//! USB CDC Ethernet (ECM/NCM) descriptor discovery and class requests.
//!
//! [`find_cdc_ecm`] and [`find_cdc_ncm`] locate the CDC control interface,
//! its union master/slave relationship, the data interface with bulk IN/OUT
//! endpoints and optional Ethernet functional fields (MAC string index,
//! maximum segment size). Class-specific request builders cover the packet
//! filter and NCM NTB input size used by USB tethering.

use super::UsbError;
use super::descriptors::{SetupPacket, UsbConfiguration, UsbInterface};

/// CDC communication interface class.
pub const CDC_CLASS: u8 = 0x02;
/// CDC data interface class.
pub const CDC_DATA_CLASS: u8 = 0x0a;
/// CDC Ethernet Networking Control Model subclass.
pub const CDC_ECM_SUBCLASS: u8 = 0x06;
/// CDC ECM protocol (none).
pub const CDC_ECM_PROTOCOL: u8 = 0x00;
/// CDC NCM subclass.
pub const CDC_NCM_SUBCLASS: u8 = 0x0d;
/// CDC NCM protocol.
pub const CDC_NCM_PROTOCOL: u8 = 0x00;
/// Class-specific interface descriptor type (`CS_INTERFACE`).
pub const DESC_CS_INTERFACE: u8 = 0x24;
/// CDC functional descriptor subtype: header.
pub const CS_HEADER: u8 = 0x00;
/// CDC functional descriptor subtype: union (master/slave interfaces).
pub const CS_UNION: u8 = 0x06;
/// CDC functional descriptor subtype: Ethernet networking.
pub const CS_ETHERNET: u8 = 0x0f;
/// CDC functional descriptor subtype: NCM.
pub const CS_NCM: u8 = 0x1a;
/// CDC class requests.
pub mod request {
    pub const SEND_ENCAPSULATED_COMMAND: u8 = 0x00;
    pub const GET_ENCAPSULATED_RESPONSE: u8 = 0x01;
    pub const SET_ETHERNET_MULTICAST_FILTERS: u8 = 0x40;
    pub const SET_ETHERNET_POWER_MANAGEMENT_PATTERN_FILTER: u8 = 0x41;
    pub const GET_ETHERNET_POWER_MANAGEMENT_PATTERN_FILTER: u8 = 0x42;
    pub const SET_ETHERNET_PACKET_FILTER: u8 = 0x43;
    pub const GET_ETHERNET_STATISTIC: u8 = 0x44;
    pub const SET_NTB_INPUT_SIZE: u8 = 0x86;
    pub const SET_NTB_FORMAT: u8 = 0x87;
}
/// Ethernet packet filter bits for SET_ETHERNET_PACKET_FILTER.
pub mod packet_filter {
    pub const PROMISCUOUS: u16 = 1 << 0;
    pub const ALL_MULTICAST: u16 = 1 << 1;
    pub const DIRECTED: u16 = 1 << 2;
    pub const BROADCAST: u16 = 1 << 3;
    pub const MULTICAST: u16 = 1 << 4;
}

/// Discovered CDC ECM interface set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CdcEcmInfo {
    pub control_interface: u8,
    pub data_interface: u8,
    pub bulk_in: u8,
    pub bulk_out: u8,
    pub max_packet_in: u16,
    pub max_packet_out: u16,
    pub mac_string_index: Option<u8>,
    pub max_segment_size: Option<u16>,
}

/// Discovered CDC NCM interface set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CdcNcmInfo {
    pub control_interface: u8,
    pub data_interface: u8,
    pub bulk_in: u8,
    pub bulk_out: u8,
    pub max_packet_in: u16,
    pub max_packet_out: u16,
    pub mac_string_index: Option<u8>,
    pub max_segment_size: Option<u16>,
}

fn find_cdc_pair(
    config: &UsbConfiguration,
    subclass: u8,
) -> Option<(&UsbInterface, &UsbInterface, Option<u8>, Option<u16>)> {
    for control in &config.interfaces {
        let class = control.descriptor.class;
        if class.class != CDC_CLASS || class.subclass != subclass || class.protocol != 0x00 {
            continue;
        }
        let mut slave_interface = None;
        let mut mac_string_index = None;
        let mut max_segment_size = None;
        for blob in &control.class_descriptors {
            // class_descriptors stores the descriptor payload (without the
            // two-byte bLength/bDescriptorType header).
            match blob.first().copied() {
                Some(CS_UNION) if blob.len() >= 3 => {
                    slave_interface = Some(blob[2]);
                }
                Some(CS_ETHERNET) if blob.len() >= 11 => {
                    mac_string_index = Some(blob[1]);
                    max_segment_size = Some(u16::from_le_bytes([blob[6], blob[7]]));
                }
                _ => {}
            }
        }
        let data_number = slave_interface?;
        let data = config.interfaces.iter().find(|interface| {
            interface.descriptor.number == data_number
                && interface.descriptor.class.class == CDC_DATA_CLASS
        })?;
        if data.endpoints.len() < 2 {
            return None;
        }
        return Some((control, data, mac_string_index, max_segment_size));
    }
    None
}

/// Find a CDC ECM interface set in a parsed configuration.
pub fn find_cdc_ecm(config: &UsbConfiguration) -> Option<CdcEcmInfo> {
    let (control, data, mac_string_index, max_segment_size) =
        find_cdc_pair(config, CDC_ECM_SUBCLASS)?;
    let bulk_in = data
        .endpoints
        .iter()
        .find(|ep| ep.is_bulk() && ep.is_in())?;
    let bulk_out = data
        .endpoints
        .iter()
        .find(|ep| ep.is_bulk() && !ep.is_in())?;
    Some(CdcEcmInfo {
        control_interface: control.descriptor.number,
        data_interface: data.descriptor.number,
        bulk_in: bulk_in.address,
        bulk_out: bulk_out.address,
        max_packet_in: bulk_in.max_packet,
        max_packet_out: bulk_out.max_packet,
        mac_string_index,
        max_segment_size,
    })
}

/// Find a CDC NCM interface set in a parsed configuration.
pub fn find_cdc_ncm(config: &UsbConfiguration) -> Option<CdcNcmInfo> {
    let (control, data, mac_string_index, max_segment_size) =
        find_cdc_pair(config, CDC_NCM_SUBCLASS)?;
    let bulk_in = data
        .endpoints
        .iter()
        .find(|ep| ep.is_bulk() && ep.is_in())?;
    let bulk_out = data
        .endpoints
        .iter()
        .find(|ep| ep.is_bulk() && !ep.is_in())?;
    Some(CdcNcmInfo {
        control_interface: control.descriptor.number,
        data_interface: data.descriptor.number,
        bulk_in: bulk_in.address,
        bulk_out: bulk_out.address,
        max_packet_in: bulk_in.max_packet,
        max_packet_out: bulk_out.max_packet,
        mac_string_index,
        max_segment_size,
    })
}

/// Build SET_ETHERNET_PACKET_FILTER for the control interface.
pub const fn set_packet_filter(interface: u8, filter: u16) -> SetupPacket {
    SetupPacket {
        request_type: 0x21,
        request: request::SET_ETHERNET_PACKET_FILTER,
        value: filter,
        index: interface as u16,
        length: 0,
    }
}

/// Build SET_NTB_INPUT_SIZE for the NCM control interface.
pub const fn set_ntb_input_size(interface: u8, size: u16) -> SetupPacket {
    SetupPacket {
        request_type: 0x21,
        request: request::SET_NTB_INPUT_SIZE,
        value: size & 0x0fff,
        index: interface as u16,
        length: 0,
    }
}

/// Validate a standard CDC Ethernet frame length.
pub fn valid_ethernet_frame(frame: &[u8]) -> Result<(), UsbError> {
    if frame.len() < 14 || frame.len() > 1518 {
        return Err(UsbError::InvalidArgument);
    }
    Ok(())
}
