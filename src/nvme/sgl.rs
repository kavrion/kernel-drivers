//! NVMe Scatter/Gather List (SGL) descriptor ABI codec.
//!
//! This module defines the 16-byte SGL descriptor wire format and builders for
//! data-block, bit-bucket and segment descriptors. The current controller
//! still submits PRP commands exclusively; the codec gives future SGL support
//! a validated layout without touching the live I/O path.

use kernel_core::{KernelError, KernelResult};

/// SGL descriptor size in bytes.
pub const SGL_DESCRIPTOR_SIZE: usize = 16;
/// Maximum bytes in one SGL descriptor length field.
pub const SGL_MAX_LENGTH: u32 = 0x00ff_ffff;
/// Data block descriptor type (`0x0`).
pub const SGL_TYPE_DATA_BLOCK: u8 = 0x0;
/// Bit bucket descriptor type (`0x1`).
pub const SGL_TYPE_BIT_BUCKET: u8 = 0x1;
/// Segment descriptor type (`0x2`).
pub const SGL_TYPE_SEGMENT: u8 = 0x2;
/// Last segment descriptor type (`0x3`).
pub const SGL_TYPE_LAST_SEGMENT: u8 = 0x3;

/// One 16-byte SGL descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SglDescriptor {
    pub address: u64,
    pub length: u32,
    pub descriptor_type: u8,
    pub subtype: u8,
}

impl SglDescriptor {
    /// Generic data block descriptor.
    pub const fn data_block(address: u64, length: u32) -> Self {
        Self {
            address,
            length,
            descriptor_type: SGL_TYPE_DATA_BLOCK,
            subtype: 0,
        }
    }

    /// Segment or last-segment descriptor for a scatter/gather list.
    pub const fn segment(address: u64, length: u32, last: bool) -> Self {
        Self {
            address,
            length,
            descriptor_type: if last {
                SGL_TYPE_LAST_SEGMENT
            } else {
                SGL_TYPE_SEGMENT
            },
            subtype: 0,
        }
    }

    /// Bit-bucket descriptor that discards `length` bytes.
    pub const fn bit_bucket(length: u32) -> Self {
        Self {
            address: 0,
            length,
            descriptor_type: SGL_TYPE_BIT_BUCKET,
            subtype: 0,
        }
    }

    /// Whether this descriptor terminates an SGL chain.
    pub const fn is_last(self) -> bool {
        matches!(
            self.descriptor_type,
            SGL_TYPE_DATA_BLOCK | SGL_TYPE_LAST_SEGMENT
        )
    }

    /// Whether this descriptor is a segment/last-segment entry.
    pub const fn is_segment(self) -> bool {
        matches!(
            self.descriptor_type,
            SGL_TYPE_SEGMENT | SGL_TYPE_LAST_SEGMENT
        )
    }

    /// Validate length and alignment constraints.
    pub fn validate(self) -> KernelResult<()> {
        if self.length > SGL_MAX_LENGTH {
            return Err(KernelError::InvalidArgument);
        }
        match self.descriptor_type {
            SGL_TYPE_BIT_BUCKET => Ok(()),
            SGL_TYPE_DATA_BLOCK => {
                if self.address == 0 && self.length != 0 {
                    Err(KernelError::InvalidArgument)
                } else {
                    Ok(())
                }
            }
            SGL_TYPE_SEGMENT | SGL_TYPE_LAST_SEGMENT => {
                if self.address == 0
                    || self.length == 0
                    || !self.address.is_multiple_of(8)
                    || !self.length.is_multiple_of(8)
                {
                    Err(KernelError::InvalidArgument)
                } else {
                    Ok(())
                }
            }
            _ => Err(KernelError::NotSupported),
        }
    }

    /// Encode to sixteen little-endian bytes.
    pub fn encode(self) -> [u8; SGL_DESCRIPTOR_SIZE] {
        let mut out = [0u8; SGL_DESCRIPTOR_SIZE];
        out[0..8].copy_from_slice(&self.address.to_le_bytes());
        out[8..12].copy_from_slice(&self.length.to_le_bytes());
        out[15] = (self.descriptor_type << 4) | (self.subtype & 0x0f);
        out
    }

    /// Decode from sixteen little-endian bytes.
    pub fn decode(bytes: &[u8; SGL_DESCRIPTOR_SIZE]) -> Self {
        let address = u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]);
        let length = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        Self {
            address,
            length,
            descriptor_type: bytes[15] >> 4,
            subtype: bytes[15] & 0x0f,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::size_of;

    #[test]
    fn sgl_descriptor_layout_and_roundtrip() {
        assert_eq!(size_of::<[u8; SGL_DESCRIPTOR_SIZE]>(), 16);
        let block = SglDescriptor::data_block(0x1_0000_2000, 4096);
        assert!(block.is_last());
        assert!(!block.is_segment());
        assert_eq!(block.validate(), Ok(()));
        let bytes = block.encode();
        assert_eq!(&bytes[0..8], &0x1_0000_2000u64.to_le_bytes());
        assert_eq!(&bytes[8..12], &4096u32.to_le_bytes());
        assert_eq!(bytes[15] >> 4, SGL_TYPE_DATA_BLOCK);
        assert_eq!(SglDescriptor::decode(&bytes), block);

        let segment = SglDescriptor::segment(0x2000, 512, false);
        assert!(!segment.is_last());
        assert!(segment.is_segment());
        assert_eq!(segment.validate(), Ok(()));
        let last = SglDescriptor::segment(0x4000, 1024, true);
        assert!(last.is_last());
        assert!(last.is_segment());
        assert_eq!(last.encode()[15] >> 4, SGL_TYPE_LAST_SEGMENT);
    }

    #[test]
    fn sgl_validation_rejects_bad_descriptors() {
        let bucket = SglDescriptor::bit_bucket(SGL_MAX_LENGTH + 1);
        assert_eq!(bucket.validate(), Err(KernelError::InvalidArgument));
        let unaligned = SglDescriptor::segment(0x1002, 512, false);
        assert_eq!(unaligned.validate(), Err(KernelError::InvalidArgument));
        let zero = SglDescriptor::segment(0x2000, 0, true);
        assert_eq!(zero.validate(), Err(KernelError::InvalidArgument));
        let null_block = SglDescriptor::data_block(0, 512);
        assert_eq!(null_block.validate(), Err(KernelError::InvalidArgument));
        let unknown = SglDescriptor {
            address: 0,
            length: 0,
            descriptor_type: 0xf,
            subtype: 0,
        };
        assert_eq!(unknown.validate(), Err(KernelError::NotSupported));
        let bit_bucket = SglDescriptor::bit_bucket(128);
        assert_eq!(bit_bucket.validate(), Ok(()));
    }
}
