//! USB core descriptors, HID report parsing, mass-storage BOT, hub protocol
//! and CDC Ethernet helpers.
//!
//! These modules are transport-independent: the xHCI controller supplies
//! control/bulk/interrupt transfers through [`crate::xhci`] and passes the raw
//! descriptor blobs and report packets to this layer. Every parser validates
//! lengths before slicing so malformed descriptors from a device yield typed
//! [`UsbError`] values instead of panics.

use kernel_core::KernelError;

pub mod cdc;
pub mod descriptors;
pub mod hid;
pub mod hub;
pub mod storage;

pub use cdc::{
    CDC_CLASS, CDC_DATA_CLASS, CDC_ECM_PROTOCOL, CDC_ECM_SUBCLASS, CDC_NCM_SUBCLASS, CdcEcmInfo,
    CdcNcmInfo, find_cdc_ecm, find_cdc_ncm,
};
pub use descriptors::{
    ENDPOINT_BULK, ENDPOINT_CONTROL, ENDPOINT_INTERRUPT, ENDPOINT_ISOCHRONOUS, InterfaceClass,
    InterfaceDescriptor, SetupPacket, UsbConfigDescriptor, UsbConfiguration, UsbDescriptor,
    UsbDescriptorIter, UsbDeviceDescriptor, UsbEndpointDescriptor, UsbInterface,
    find_bot_interface, find_hid_interface, find_hub_interface, parse_config_blob,
    parse_device_descriptor, parse_string_descriptor,
};
pub use hid::{
    HidCollection, HidCollectionType, HidDecoder, HidDescriptor, HidDeviceKind, HidEvent, HidField,
    HidFieldFlags, HidReportType, HidUsage, decode_hid_usage_to_evdev,
};
pub use hub::{
    HUB_CLASS, HubDescriptor, HubPortFeature, HubPortStatus, HubStatus, parse_hub_descriptor,
};
pub use storage::{
    BOT_PROTOCOL, BotCommand, BotCsw, BotState, MASS_STORAGE_CLASS, SCSI_SCSI_SUBCLASS,
    UAS_PROTOCOL, encode_cbw, encode_inquiry, encode_read_capacity10, encode_read10, encode_read16,
    encode_request_sense, encode_test_unit_ready, encode_write10, encode_write16,
    find_storage_interface, parse_csw, parse_inquiry, parse_read_capacity10, parse_sense,
};

/// USB errors reported by descriptor and protocol parsers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsbError {
    /// Descriptor or packet is truncated or inconsistent.
    Corrupted,
    /// Descriptor type or class/protocol is not supported.
    NotSupported,
    /// Invalid request or argument.
    InvalidArgument,
    /// Protocol state machine rejected the operation.
    Protocol,
    /// Buffer or descriptor table is full.
    NoMemory,
    /// Device reported a STALL handshake.
    Stall,
}

impl From<UsbError> for KernelError {
    fn from(error: UsbError) -> Self {
        match error {
            UsbError::Corrupted => KernelError::Corrupted,
            UsbError::NotSupported => KernelError::NotSupported,
            UsbError::InvalidArgument => KernelError::InvalidArgument,
            UsbError::Protocol => KernelError::Io,
            UsbError::NoMemory => KernelError::NoMemory,
            UsbError::Stall => KernelError::Io,
        }
    }
}

impl core::fmt::Display for UsbError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let text = match self {
            Self::Corrupted => "corrupted USB data",
            Self::NotSupported => "unsupported USB descriptor",
            Self::InvalidArgument => "invalid USB argument",
            Self::Protocol => "USB protocol error",
            Self::NoMemory => "USB descriptor table full",
            Self::Stall => "USB device stalled",
        };
        f.write_str(text)
    }
}

#[cfg(test)]
mod descriptor_tests;
#[cfg(test)]
mod hid_tests;
#[cfg(test)]
mod storage_tests;
