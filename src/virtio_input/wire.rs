//! Little-endian `virtio_input_event` and configuration payload codecs.

use super::*;

/// Decoded `virtio_input_event` (type/code/value little-endian on the wire).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VirtioInputEvent {
    pub type_: u16,
    pub code: u16,
    pub value: i32,
}

impl VirtioInputEvent {
    pub const ZERO: Self = Self {
        type_: 0,
        code: 0,
        value: 0,
    };

    pub const fn new(type_: u16, code: u16, value: i32) -> Self {
        Self { type_, code, value }
    }

    /// Decode one little-endian wire event.
    pub fn decode(bytes: &[u8]) -> Result<Self, VirtioInputError> {
        let Some(chunk) = bytes.get(..EVENT_SIZE) else {
            return Err(VirtioInputError::TruncatedEvent {
                length: bytes.len(),
                minimum: EVENT_SIZE,
            });
        };
        let chunk: &[u8; EVENT_SIZE] =
            chunk
                .try_into()
                .map_err(|_| VirtioInputError::TruncatedEvent {
                    length: bytes.len(),
                    minimum: EVENT_SIZE,
                })?;
        Ok(Self {
            type_: u16::from_le_bytes([chunk[0], chunk[1]]),
            code: u16::from_le_bytes([chunk[2], chunk[3]]),
            value: i32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]),
        })
    }

    /// Encode to the little-endian wire representation.
    pub fn encode(self) -> [u8; EVENT_SIZE] {
        let mut bytes = [0u8; EVENT_SIZE];
        bytes[..2].copy_from_slice(&self.type_.to_le_bytes());
        bytes[2..4].copy_from_slice(&self.code.to_le_bytes());
        bytes[4..].copy_from_slice(&self.value.to_le_bytes());
        bytes
    }

    /// Validate evdev type/code/value bounds.
    pub fn validate(self) -> Result<(), VirtioInputError> {
        if self.type_ > ev::MAX_TYPE {
            return Err(VirtioInputError::InvalidEventType { type_: self.type_ });
        }
        let valid = match self.type_ {
            ev::SYN => self.code <= ev::MAX_SYN_CODE && self.value == 0,
            ev::KEY => self.code <= ev::MAX_KEY_CODE && (0..=2).contains(&self.value),
            ev::REL => self.code <= ev::MAX_REL_CODE,
            ev::ABS => self.code <= ev::MAX_ABS_CODE,
            ev::MSC => self.code <= ev::MAX_MSC_CODE,
            ev::SW => self.code <= ev::MAX_SW_CODE && (0..=1).contains(&self.value),
            ev::LED => self.code <= ev::MAX_LED_CODE && (0..=1).contains(&self.value),
            _ => self.code <= ev::MAX_CODE,
        };
        if valid {
            Ok(())
        } else {
            Err(VirtioInputError::MalformedEvent {
                type_: self.type_,
                code: self.code,
                value: self.value,
            })
        }
    }
}

/// Decode and validate a whole buffer of wire events.
pub fn decode_events(
    buffer: &[u8],
    out: &mut [VirtioInputEvent],
) -> Result<usize, VirtioInputError> {
    if !buffer.len().is_multiple_of(EVENT_SIZE) {
        return Err(VirtioInputError::TruncatedBuffer {
            length: buffer.len(),
            event_size: EVENT_SIZE,
        });
    }
    let count = buffer.len() / EVENT_SIZE;
    if count > out.len() {
        return Err(VirtioInputError::EventBufferTooSmall {
            used: buffer.len(),
            capacity: out.len() * EVENT_SIZE,
        });
    }
    let (chunks, _) = buffer.as_chunks::<EVENT_SIZE>();
    for (slot, chunk) in out.iter_mut().zip(chunks) {
        let event = VirtioInputEvent::decode(chunk)?;
        event.validate()?;
        *slot = event;
    }
    Ok(count)
}

/// `virtio_input_devids` payload.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VirtioInputDevIds {
    pub bustype: u16,
    pub vendor: u16,
    pub product: u16,
    pub version: u16,
}

impl VirtioInputDevIds {
    pub fn decode(bytes: &[u8]) -> Result<Self, VirtioInputError> {
        let Some(chunk) = bytes.get(..config::DEVIDS_BYTES) else {
            return Err(VirtioInputError::ConfigBufferTooSmall {
                needed: config::DEVIDS_BYTES,
                provided: bytes.len(),
            });
        };
        Ok(Self {
            bustype: u16::from_le_bytes([chunk[0], chunk[1]]),
            vendor: u16::from_le_bytes([chunk[2], chunk[3]]),
            product: u16::from_le_bytes([chunk[4], chunk[5]]),
            version: u16::from_le_bytes([chunk[6], chunk[7]]),
        })
    }
}

/// `virtio_input_absinfo` payload (decoded, not consumed by the driver yet).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VirtioInputAbsInfo {
    pub min: i32,
    pub max: i32,
    pub fuzz: i32,
    pub flat: i32,
    pub res: i32,
}

impl VirtioInputAbsInfo {
    pub fn decode(bytes: &[u8]) -> Result<Self, VirtioInputError> {
        let Some(chunk) = bytes.get(..config::ABS_INFO_BYTES) else {
            return Err(VirtioInputError::ConfigBufferTooSmall {
                needed: config::ABS_INFO_BYTES,
                provided: bytes.len(),
            });
        };
        let field = |index: usize| {
            let start = index * 4;
            i32::from_le_bytes([
                chunk[start],
                chunk[start + 1],
                chunk[start + 2],
                chunk[start + 3],
            ])
        };
        Ok(Self {
            min: field(0),
            max: field(1),
            fuzz: field(2),
            flat: field(3),
            res: field(4),
        })
    }
}
