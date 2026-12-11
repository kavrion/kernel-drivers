//! Virtio-input protocol, configuration selectors and polling device.
//!
//! The module models the wire protocol, feature negotiation, configuration
//! selectors and the event queue contract. It does not touch MMIO, port I/O or
//! DMA: the transport provides completed event buffers through [`EventQueue`]
//! and receives decoded evdev events through [`EventSink`].
//!
//! Transports:
//! - **Modern virtio-pci** (`1af4:1052`, common/notify/device capabilities):
//!   the usual QEMU `virtio-keyboard-pci`, `virtio-mouse-pci` and
//!   `virtio-tablet-pci` path. QEMU 11.1.3 reports subsystem `1af4:1100`.
//! - **Legacy/transitional virtio-pci** (`1af4:1011`): I/O BAR, 32-bit feature
//!   page, device config at `0x14`. It is kept for transports that expose the
//!   legacy register window; QEMU's virtio-input devices are modern-only
//!   (`info qtree` shows `disable-legacy = "on"`).
//! - **Virtio-mmio / virtio-bus**: `virtio-keyboard-device` and siblings; only
//!   register access differs, the protocol below is identical.
//!
//! Queue 0 delivers device-to-driver events (`virtio_input_event`, 8 bytes
//! each). Queue 1 carries status/LED output and is not implemented. No
//! relation/absolute device semantics, LED handling, repeat timer or evdev
//! ioctl layer live here.
//!
//! Layout: [`wire`] owns the event and configuration payload codec, [`config`]
//! the select/subsel readers, [`device`] the feature negotiation and polling
//! state machine, and [`mock`] a fixed-size host backend.

use core::fmt;

use kernel_core::KernelError;

pub mod device;
pub mod mock;
pub mod reader;
pub mod wire;

pub use device::{EventQueue, EventSink, PollReport, VirtioInput};
pub use reader::{
    ConfigReader, bitmap_supports, read_abs_info, read_devids, read_ev_bits, read_id_name,
    read_id_serial, read_prop_bits, trim_name,
};
pub use wire::{VirtioInputAbsInfo, VirtioInputDevIds, VirtioInputEvent, decode_events};

/// Virtio device id for input devices (`VIRTIO_ID_INPUT`).
pub const DEVICE_ID: u32 = crate::virtio::device_type::INPUT;
/// PCI vendor id for virtio devices.
pub const PCI_VENDOR_ID: u16 = 0x1af4;
/// Legacy PCI device id (`0x1000 + device id - 1`).
pub const PCI_DEVICE_ID_LEGACY: u16 = 0x1011;
/// Modern PCI device id (`0x1040 + device id`), observed on QEMU.
pub const PCI_DEVICE_ID_MODERN: u16 = 0x1052;
/// PCI subsystem device id reported by QEMU for virtio-input.
pub const PCI_SUBSYSTEM_ID: u16 = 0x1100;

/// Event virtqueue index.
pub const QUEUE_EVENT: u16 = 0;
/// Status/LED virtqueue index (not implemented).
pub const QUEUE_STATUS: u16 = 1;

/// Size of one `virtio_input_event` on the wire.
pub const EVENT_SIZE: usize = 8;
/// Feature: the device may emit key autorepeat events (`VIRTIO_INPUT_F_REPEAT`).
pub const F_REPEAT: u64 = 1 << 0;
/// Spec spelling of [`F_REPEAT`].
pub const VIRTIO_INPUT_F_REPEAT: u64 = F_REPEAT;
/// Input-specific features understood by this driver.
pub const SUPPORTED_FEATURES: u64 = F_REPEAT;

/// Maximum event-buffer bytes copied per completed buffer.
pub const MAX_EVENT_BUFFER: usize = 512;
/// Maximum decoded events in [`MAX_EVENT_BUFFER`].
pub const MAX_EVENTS_PER_BUFFER: usize = MAX_EVENT_BUFFER / EVENT_SIZE;

/// Device configuration selectors and sizes.
pub mod config {
    pub const UNSET: u8 = 0x00;
    pub const ID_NAME: u8 = 0x01;
    pub const ID_SERIAL: u8 = 0x02;
    pub const ID_DEVIDS: u8 = 0x03;
    pub const PROP_BITS: u8 = 0x10;
    pub const EV_BITS: u8 = 0x11;
    pub const ABS_INFO: u8 = 0x12;

    /// Spec spellings used by `linux/virtio_input.h`.
    pub const VIRTIO_INPUT_CFG_UNSET: u8 = UNSET;
    pub const VIRTIO_INPUT_CFG_ID_NAME: u8 = ID_NAME;
    pub const VIRTIO_INPUT_CFG_ID_SERIAL: u8 = ID_SERIAL;
    pub const VIRTIO_INPUT_CFG_ID_DEVIDS: u8 = ID_DEVIDS;
    pub const VIRTIO_INPUT_CFG_PROP_BITS: u8 = PROP_BITS;
    pub const VIRTIO_INPUT_CFG_EV_BITS: u8 = EV_BITS;
    pub const VIRTIO_INPUT_CFG_ABS_INFO: u8 = ABS_INFO;

    /// Header bytes before the data union.
    pub const HEADER_BYTES: usize = 8;
    /// Data union size.
    pub const DATA_BYTES: usize = 128;
    /// `virtio_input_devids` size.
    pub const DEVIDS_BYTES: usize = 8;
    /// `virtio_input_absinfo` size.
    pub const ABS_INFO_BYTES: usize = 20;
}

/// evdev types and values used by virtio-input.
pub mod ev {
    pub const SYN: u16 = 0x00;
    pub const KEY: u16 = 0x01;
    pub const REL: u16 = 0x02;
    pub const ABS: u16 = 0x03;
    pub const MSC: u16 = 0x04;
    pub const SW: u16 = 0x05;
    pub const LED: u16 = 0x11;
    pub const REP: u16 = 0x14;

    pub const MAX_TYPE: u16 = 0x1f;
    pub const MAX_CODE: u16 = 0x2ff;

    pub const SYN_REPORT: u16 = 0;
    pub const SYN_CONFIG: u16 = 1;
    pub const SYN_MT_REPORT: u16 = 2;
    pub const SYN_DROPPED: u16 = 3;
    pub const MAX_SYN_CODE: u16 = 3;

    pub const KEY_RELEASE: i32 = 0;
    pub const KEY_PRESS: i32 = 1;
    pub const KEY_REPEAT: i32 = 2;

    pub const MAX_KEY_CODE: u16 = 0x2ff;
    pub const MAX_REL_CODE: u16 = 0x0f;
    pub const MAX_ABS_CODE: u16 = 0x3f;
    pub const MAX_MSC_CODE: u16 = 0x07;
    pub const MAX_SW_CODE: u16 = 0x10;
    pub const MAX_LED_CODE: u16 = 0x0f;
}

/// Typed protocol, configuration and state-machine errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VirtioInputError {
    /// Polling before `DRIVER_OK`.
    NotReady,
    /// A status transition happened out of order.
    InvalidStatus { expected: u8, actual: u8 },
    /// The driver requested a bit the device did not offer.
    FeatureNotOffered { feature: u64 },
    /// The driver requested a bit outside [`SUPPORTED_FEATURES`].
    UnsupportedFeatures { requested: u64, supported: u64 },
    /// The device cleared `FEATURES_OK` when read back.
    FeaturesRejected,
    /// Fewer than [`EVENT_SIZE`] bytes were supplied.
    TruncatedEvent { length: usize, minimum: usize },
    /// The device produced an out-of-range evdev event.
    MalformedEvent { type_: u16, code: u16, value: i32 },
    /// The type is above `EV_MAX`.
    InvalidEventType { type_: u16 },
    /// The used length is not a multiple of [`EVENT_SIZE`].
    TruncatedBuffer { length: usize, event_size: usize },
    /// The caller/transport buffer cannot hold the used data.
    EventBufferTooSmall { used: usize, capacity: usize },
    /// The configuration result does not fit the caller buffer.
    ConfigBufferTooSmall { needed: usize, provided: usize },
    /// The event type does not fit the one-byte `subsel` field.
    InvalidConfigSubsel { event_type: u16 },
}

impl fmt::Display for VirtioInputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotReady => f.write_str("virtio-input is not ready"),
            Self::InvalidStatus { expected, actual } => write!(
                f,
                "invalid virtio-input status: expected {expected:#04x}, got {actual:#04x}"
            ),
            Self::FeatureNotOffered { feature } => {
                write!(f, "virtio-input feature {feature:#x} not offered")
            }
            Self::UnsupportedFeatures {
                requested,
                supported,
            } => write!(
                f,
                "unsupported feature request {requested:#x} (supported {supported:#x})"
            ),
            Self::FeaturesRejected => f.write_str("device rejected driver features"),
            Self::TruncatedEvent { length, minimum } => {
                write!(f, "truncated event: {length} bytes, need {minimum}")
            }
            Self::MalformedEvent { type_, code, value } => {
                write!(f, "malformed event type={type_} code={code} value={value}")
            }
            Self::InvalidEventType { type_ } => write!(f, "invalid event type {type_}"),
            Self::TruncatedBuffer { length, event_size } => write!(
                f,
                "event buffer length {length} is not a multiple of {event_size}"
            ),
            Self::EventBufferTooSmall { used, capacity } => {
                write!(
                    f,
                    "event buffer too small: {used} bytes, capacity {capacity}"
                )
            }
            Self::ConfigBufferTooSmall { needed, provided } => {
                write!(f, "config buffer too small: need {needed}, have {provided}")
            }
            Self::InvalidConfigSubsel { event_type } => {
                write!(f, "event type {event_type} does not fit the config subsel")
            }
        }
    }
}

impl From<VirtioInputError> for KernelError {
    fn from(value: VirtioInputError) -> Self {
        match value {
            VirtioInputError::NotReady => Self::WouldBlock,
            VirtioInputError::FeaturesRejected => Self::NotSupported,
            _ => Self::InvalidArgument,
        }
    }
}

#[cfg(test)]
#[path = "virtio_input_tests.rs"]
mod tests;
