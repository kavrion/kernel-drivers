//! USB hub class requests, hub descriptor and port status decoding.
//!
//! [`parse_hub_descriptor`] validates the hub class descriptor returned by
//! `GET_DESCRIPTOR(HUB)`. [`HubPortStatus`] decodes the four-byte `GET_STATUS`
//! port response into connection/enable/reset/speed flags and change bits.
//! [`hub_set_port_feature`] and friends build the class-specific setup packets
//! used to power, reset and clear changes on downstream ports.

use super::UsbError;
use super::descriptors::SetupPacket;

/// Hub class code.
pub const HUB_CLASS: u8 = 9;
/// Hub class descriptor type.
pub const DESC_HUB: u8 = 0x29;
/// Hub class request codes.
pub mod request {
    pub const GET_STATUS: u8 = 0x00;
    pub const CLEAR_FEATURE: u8 = 0x01;
    pub const SET_FEATURE: u8 = 0x03;
    pub const GET_DESCRIPTOR: u8 = 0x06;
    pub const SET_DESCRIPTOR: u8 = 0x07;
    pub const CLEAR_TT_BUFFER: u8 = 0x08;
    pub const RESET_TT: u8 = 0x09;
    pub const GET_TT_STATE: u8 = 0x0a;
    pub const STOP_TT: u8 = 0x0b;
}

/// Hub/port feature selectors.
pub mod feature {
    pub const HUB_LOCAL_POWER: u8 = 0;
    pub const HUB_OVER_CURRENT: u8 = 1;
    pub const PORT_CONNECTION: u8 = 0;
    pub const PORT_ENABLE: u8 = 1;
    pub const PORT_SUSPEND: u8 = 2;
    pub const PORT_OVER_CURRENT: u8 = 3;
    pub const PORT_RESET: u8 = 4;
    pub const PORT_POWER: u8 = 8;
    pub const PORT_LOW_SPEED: u8 = 9;
    pub const C_PORT_CONNECTION: u8 = 16;
    pub const C_PORT_ENABLE: u8 = 17;
    pub const C_PORT_SUSPEND: u8 = 18;
    pub const C_PORT_OVER_CURRENT: u8 = 19;
    pub const C_PORT_RESET: u8 = 20;
    pub const PORT_TEST: u8 = 21;
    pub const PORT_INDICATOR: u8 = 22;
}

/// Hub/port feature selector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HubPortFeature(pub u8);

/// Parsed hub class descriptor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HubDescriptor {
    pub ports: u8,
    pub characteristics: u16,
    pub power_on_delay_ms: u8,
    pub current_ma: u8,
    pub removable_mask: alloc::vec::Vec<u8>,
    pub port_power_mask: alloc::vec::Vec<u8>,
}

impl HubDescriptor {
    /// Logical power switching mode (bits 1:0).
    pub const fn power_mode(&self) -> u8 {
        (self.characteristics & 0x03) as u8
    }

    /// True when each port has individual power switching.
    pub const fn individual_power(&self) -> bool {
        self.power_mode() == 1
    }

    /// True when power is always on (no switching).
    pub const fn no_power_switching(&self) -> bool {
        self.power_mode() == 2
    }

    /// True when the hub is part of a compound device.
    pub const fn compound(&self) -> bool {
        self.characteristics & 0x04 != 0
    }

    /// True when the hub supports port indicators.
    pub const fn port_indicators(&self) -> bool {
        self.characteristics & 0x80 != 0
    }

    /// Whether downstream port `port` (1-based) is removable.
    pub fn port_removable(&self, port: u8) -> bool {
        if port == 0 || port > self.ports {
            return false;
        }
        let index = usize::from((port - 1) / 8);
        let bit = (port - 1) % 8;
        self.removable_mask
            .get(index)
            .is_some_and(|byte| byte & (1 << bit) != 0)
    }
}

/// Parse a hub class descriptor (type `0x29`).
pub fn parse_hub_descriptor(bytes: &[u8]) -> Result<HubDescriptor, UsbError> {
    if bytes.len() < 7 || usize::from(bytes[0]) < 7 || bytes[1] != DESC_HUB {
        return Err(UsbError::Corrupted);
    }
    let length = usize::from(bytes[0]).min(bytes.len());
    let ports = bytes[2];
    if ports == 0 {
        return Err(UsbError::Corrupted);
    }
    let characteristics = u16::from_le_bytes([bytes[3], bytes[4]]);
    let mask_bytes = usize::from(ports).div_ceil(8);
    let mut offset = 7usize;
    let removable_end = offset.checked_add(mask_bytes).ok_or(UsbError::Corrupted)?;
    if removable_end > length {
        return Err(UsbError::Corrupted);
    }
    let removable_mask = bytes[offset..removable_end].to_vec();
    offset = removable_end;
    let port_power_mask = if characteristics & 0x10 != 0 || length >= offset + mask_bytes {
        let end = offset.checked_add(mask_bytes).ok_or(UsbError::Corrupted)?;
        if end <= length {
            offset = end;
            bytes[offset - mask_bytes..end].to_vec()
        } else {
            alloc::vec::Vec::new()
        }
    } else {
        alloc::vec::Vec::new()
    };
    let _ = offset;
    Ok(HubDescriptor {
        ports,
        characteristics,
        power_on_delay_ms: bytes[5].saturating_mul(2),
        current_ma: bytes[6],
        removable_mask,
        port_power_mask,
    })
}

/// Hub status word flags (`GET_STATUS` device response).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HubStatus(pub u32);

impl HubStatus {
    pub const fn local_power(self) -> bool {
        self.0 & 1 != 0
    }
    pub const fn over_current(self) -> bool {
        self.0 & 2 != 0
    }
    pub const fn local_power_change(self) -> bool {
        self.0 & (1 << 16) != 0
    }
    pub const fn over_current_change(self) -> bool {
        self.0 & (1 << 17) != 0
    }
}

/// Port status/change word decoded from `GET_STATUS(port)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HubPortStatus(pub u32);

impl HubPortStatus {
    /// Parse the four-byte little-endian hub port status response.
    pub fn parse(bytes: &[u8]) -> Result<Self, UsbError> {
        if bytes.len() < 4 {
            return Err(UsbError::Corrupted);
        }
        Ok(Self(u32::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3],
        ])))
    }

    pub const fn connection(self) -> bool {
        self.0 & (1 << 0) != 0
    }
    pub const fn enabled(self) -> bool {
        self.0 & (1 << 1) != 0
    }
    pub const fn suspended(self) -> bool {
        self.0 & (1 << 2) != 0
    }
    pub const fn over_current(self) -> bool {
        self.0 & (1 << 3) != 0
    }
    pub const fn reset(self) -> bool {
        self.0 & (1 << 4) != 0
    }
    pub const fn power(self) -> bool {
        self.0 & (1 << 8) != 0
    }
    pub const fn low_speed(self) -> bool {
        self.0 & (1 << 9) != 0
    }
    pub const fn high_speed(self) -> bool {
        self.0 & (1 << 10) != 0
    }
    pub const fn test_mode(self) -> bool {
        self.0 & (1 << 11) != 0
    }
    pub const fn indicator(self) -> bool {
        self.0 & (1 << 12) != 0
    }
    pub const fn connection_change(self) -> bool {
        self.0 & (1 << 16) != 0
    }
    pub const fn enable_change(self) -> bool {
        self.0 & (1 << 17) != 0
    }
    pub const fn reset_change(self) -> bool {
        self.0 & (1 << 20) != 0
    }
}

/// Hub class GET_DESCRIPTOR request.
pub const fn hub_get_descriptor(length: u16) -> SetupPacket {
    SetupPacket {
        request_type: 0xa0,
        request: request::GET_DESCRIPTOR,
        value: ((DESC_HUB as u16) << 8),
        index: 0,
        length,
    }
}

/// Hub class GET_STATUS request (device if `port == 0`, port otherwise).
pub const fn hub_get_status(port: u8) -> SetupPacket {
    SetupPacket {
        request_type: 0xa3,
        request: request::GET_STATUS,
        value: 0,
        index: port as u16,
        length: 4,
    }
}

/// Hub class SET_FEATURE request for a hub/port feature.
pub const fn hub_set_feature(feature_selector: u8, port: u8) -> SetupPacket {
    SetupPacket {
        request_type: 0x23,
        request: request::SET_FEATURE,
        value: feature_selector as u16,
        index: port as u16,
        length: 0,
    }
}

/// Hub class CLEAR_FEATURE request for a hub/port feature.
pub const fn hub_clear_feature(feature_selector: u8, port: u8) -> SetupPacket {
    SetupPacket {
        request_type: 0x23,
        request: request::CLEAR_FEATURE,
        value: feature_selector as u16,
        index: port as u16,
        length: 0,
    }
}

/// Convenience: SET_FEATURE(PORT_POWER) for a port.
pub const fn hub_set_port_power(port: u8) -> SetupPacket {
    hub_set_feature(feature::PORT_POWER, port)
}

/// Convenience: SET_FEATURE(PORT_RESET) for a port.
pub const fn hub_set_port_reset(port: u8) -> SetupPacket {
    hub_set_feature(feature::PORT_RESET, port)
}

/// Convenience: CLEAR_FEATURE(C_PORT_CONNECTION) for a port.
pub const fn hub_clear_connection_change(port: u8) -> SetupPacket {
    hub_clear_feature(feature::C_PORT_CONNECTION, port)
}
