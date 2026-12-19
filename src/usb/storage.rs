//! USB mass-storage Bulk-Only Transport (BOT) and SCSI command codecs.
//!
//! [`BotCommand`] describes one SCSI command block with its data direction and
//! transfer length; [`encode_cbw`] builds the 31-byte Command Block Wrapper and
//! [`parse_csw`] validates the 13-byte Command Status Wrapper. [`BotState`]
//! drives the CBW -> data -> CSW phase machine with tag matching. SCSI CDBs
//! for TEST UNIT READY, REQUEST SENSE, INQUIRY, READ CAPACITY(10), READ/WRITE
//! (10) and READ/WRITE (16) are provided, along with parsers for their common
//! responses. UAS (protocol `0x62`) is detected in descriptors but its command
//! IUs are not implemented here.

use super::UsbError;
use super::descriptors::{UsbConfiguration, UsbInterface};

/// Mass-storage class code.
pub const MASS_STORAGE_CLASS: u8 = 0x08;
/// SCSI transparent command set subclass.
pub const SCSI_SCSI_SUBCLASS: u8 = 0x06;
/// Bulk-only transport protocol.
pub const BOT_PROTOCOL: u8 = 0x50;
/// USB Attached SCSI protocol.
pub const UAS_PROTOCOL: u8 = 0x62;
/// CBW signature `USBC`.
pub const CBW_SIGNATURE: u32 = 0x4342_5355;
/// CSW signature `USBS`.
pub const CSW_SIGNATURE: u32 = 0x5342_5355;
/// CBW size in bytes.
pub const CBW_SIZE: usize = 31;
/// CSW size in bytes.
pub const CSW_SIZE: usize = 13;
/// Maximum SCSI CDB length.
pub const MAX_CDB: usize = 16;

/// Data phase direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataDirection {
    /// Device-to-host (IN).
    In,
    /// Host-to-device (OUT).
    Out,
    /// No data phase.
    None,
}

/// One SCSI command block with transfer metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BotCommand {
    pub cb: [u8; MAX_CDB],
    pub cb_length: u8,
    pub direction: DataDirection,
    pub data_len: u32,
}

impl BotCommand {
    /// CDB bytes in use.
    pub fn cdb(&self) -> &[u8] {
        &self.cb[..usize::from(self.cb_length)]
    }
}

/// SCSI TEST UNIT READY (no data).
pub fn encode_test_unit_ready() -> BotCommand {
    BotCommand {
        cb: [0x00; MAX_CDB],
        cb_length: 6,
        direction: DataDirection::None,
        data_len: 0,
    }
}

/// SCSI REQUEST SENSE (fixed format, 18 bytes).
pub fn encode_request_sense(allocation_length: u8) -> BotCommand {
    let mut cb = [0u8; MAX_CDB];
    cb[0] = 0x03;
    cb[4] = allocation_length;
    BotCommand {
        cb,
        cb_length: 6,
        direction: DataDirection::In,
        data_len: u32::from(allocation_length),
    }
}

/// SCSI INQUIRY (standard, 36 bytes or custom allocation length).
pub fn encode_inquiry(allocation_length: u16) -> BotCommand {
    let mut cb = [0u8; MAX_CDB];
    cb[0] = 0x12;
    cb[4] = allocation_length.min(255) as u8;
    BotCommand {
        cb,
        cb_length: 6,
        direction: DataDirection::In,
        data_len: u32::from(allocation_length),
    }
}

/// SCSI READ CAPACITY(10) (8-byte response).
pub fn encode_read_capacity10() -> BotCommand {
    let mut cb = [0u8; MAX_CDB];
    cb[0] = 0x25;
    BotCommand {
        cb,
        cb_length: 10,
        direction: DataDirection::In,
        data_len: 8,
    }
}

/// SCSI READ(10).
pub fn encode_read10(lba: u32, blocks: u16) -> BotCommand {
    let mut cb = [0u8; MAX_CDB];
    cb[0] = 0x28;
    cb[2..6].copy_from_slice(&lba.to_be_bytes());
    cb[7..9].copy_from_slice(&blocks.to_be_bytes());
    BotCommand {
        cb,
        cb_length: 10,
        direction: DataDirection::In,
        data_len: u32::from(blocks) * 512,
    }
}

/// SCSI WRITE(10).
pub fn encode_write10(lba: u32, blocks: u16) -> BotCommand {
    let mut cb = [0u8; MAX_CDB];
    cb[0] = 0x2a;
    cb[2..6].copy_from_slice(&lba.to_be_bytes());
    cb[7..9].copy_from_slice(&blocks.to_be_bytes());
    BotCommand {
        cb,
        cb_length: 10,
        direction: DataDirection::Out,
        data_len: u32::from(blocks) * 512,
    }
}

/// SCSI READ(16).
pub fn encode_read16(lba: u64, blocks: u32) -> BotCommand {
    let mut cb = [0u8; MAX_CDB];
    cb[0] = 0x88;
    cb[2..10].copy_from_slice(&lba.to_be_bytes());
    cb[10..14].copy_from_slice(&blocks.to_be_bytes());
    BotCommand {
        cb,
        cb_length: 16,
        direction: DataDirection::In,
        data_len: blocks.saturating_mul(512),
    }
}

/// SCSI WRITE(16).
pub fn encode_write16(lba: u64, blocks: u32) -> BotCommand {
    let mut cb = [0u8; MAX_CDB];
    cb[0] = 0x8a;
    cb[2..10].copy_from_slice(&lba.to_be_bytes());
    cb[10..14].copy_from_slice(&blocks.to_be_bytes());
    BotCommand {
        cb,
        cb_length: 16,
        direction: DataDirection::Out,
        data_len: blocks.saturating_mul(512),
    }
}

/// Encode a Command Block Wrapper for `tag` and logical unit `lun`.
pub fn encode_cbw(tag: u32, lun: u8, command: &BotCommand) -> Result<[u8; CBW_SIZE], UsbError> {
    if command.cb_length == 0 || usize::from(command.cb_length) > MAX_CDB || lun > 0x0f {
        return Err(UsbError::InvalidArgument);
    }
    let mut cbw = [0u8; CBW_SIZE];
    cbw[0..4].copy_from_slice(&CBW_SIGNATURE.to_le_bytes());
    cbw[4..8].copy_from_slice(&tag.to_le_bytes());
    cbw[8..12].copy_from_slice(&command.data_len.to_le_bytes());
    cbw[12] = match command.direction {
        DataDirection::In => 0x80,
        DataDirection::Out | DataDirection::None => 0x00,
    };
    cbw[13] = lun & 0x0f;
    cbw[14] = command.cb_length;
    cbw[15..15 + usize::from(command.cb_length)]
        .copy_from_slice(&command.cb[..usize::from(command.cb_length)]);
    Ok(cbw)
}

/// Decoded Command Block Wrapper (host-test / device-side convenience).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BotCbw {
    pub signature: u32,
    pub tag: u32,
    pub data_len: u32,
    pub direction: DataDirection,
    pub lun: u8,
    pub cb: [u8; MAX_CDB],
    pub cb_length: u8,
}

/// Parse a 31-byte CBW.
pub fn parse_cbw(bytes: &[u8]) -> Result<BotCbw, UsbError> {
    if bytes.len() != CBW_SIZE {
        return Err(UsbError::Corrupted);
    }
    let signature = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    if signature != CBW_SIGNATURE {
        return Err(UsbError::Corrupted);
    }
    let cb_length = bytes[14];
    if cb_length == 0 || usize::from(cb_length) > MAX_CDB {
        return Err(UsbError::Corrupted);
    }
    let mut cb = [0u8; MAX_CDB];
    cb[..usize::from(cb_length)].copy_from_slice(&bytes[15..15 + usize::from(cb_length)]);
    Ok(BotCbw {
        signature,
        tag: u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
        data_len: u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
        direction: if bytes[12] & 0x80 != 0 {
            DataDirection::In
        } else if u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) == 0 {
            DataDirection::None
        } else {
            DataDirection::Out
        },
        lun: bytes[13] & 0x0f,
        cb,
        cb_length,
    })
}

/// CSW status codes.
pub mod csw_status {
    pub const PASSED: u8 = 0;
    pub const FAILED: u8 = 1;
    pub const PHASE_ERROR: u8 = 2;
}

/// Decoded Command Status Wrapper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BotCsw {
    pub tag: u32,
    pub residue: u32,
    pub status: u8,
}

/// Parse and validate a 13-byte CSW.
pub fn parse_csw(bytes: &[u8]) -> Result<BotCsw, UsbError> {
    if bytes.len() != CSW_SIZE {
        return Err(UsbError::Corrupted);
    }
    let signature = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    if signature != CSW_SIGNATURE {
        return Err(UsbError::Corrupted);
    }
    let status = bytes[12];
    if status > csw_status::PHASE_ERROR {
        return Err(UsbError::Protocol);
    }
    Ok(BotCsw {
        tag: u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
        residue: u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
        status,
    })
}

/// Bulk-only transport phase state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotState {
    Ready,
    Data {
        tag: u32,
        dir: DataDirection,
        remaining: u32,
    },
    Status {
        tag: u32,
        transferred: u32,
        expected: u32,
    },
    Complete {
        tag: u32,
    },
    Failed,
}

impl BotState {
    pub const fn new() -> Self {
        Self::Ready
    }

    /// Start a command with `tag`; returns state after CBW and data phases.
    pub fn submit(&mut self, tag: u32, command: &BotCommand) -> Result<(), UsbError> {
        if !matches!(self, Self::Ready) {
            return Err(UsbError::Protocol);
        }
        if command.direction == DataDirection::None || command.data_len == 0 {
            *self = Self::Status {
                tag,
                transferred: 0,
                expected: command.data_len,
            };
        } else {
            *self = Self::Data {
                tag,
                dir: command.direction,
                remaining: command.data_len,
            };
        }
        Ok(())
    }

    /// Report bytes transferred during the data phase.
    pub fn data_complete(&mut self, transferred: u32) -> Result<(), UsbError> {
        let Self::Data { tag, remaining, .. } = *self else {
            return Err(UsbError::Protocol);
        };
        let transferred = transferred.min(remaining);
        *self = Self::Status {
            tag,
            transferred,
            expected: remaining,
        };
        Ok(())
    }

    /// Feed the CSW bytes and finish the command.
    pub fn receive_csw(&mut self, bytes: &[u8]) -> Result<BotCsw, UsbError> {
        let Self::Status { tag, .. } = *self else {
            return Err(UsbError::Protocol);
        };
        let csw = parse_csw(bytes)?;
        if csw.tag != tag {
            *self = Self::Failed;
            return Err(UsbError::Protocol);
        }
        match csw.status {
            csw_status::PASSED => {
                *self = Self::Complete { tag };
                Ok(csw)
            }
            csw_status::FAILED | csw_status::PHASE_ERROR => {
                *self = Self::Failed;
                Err(UsbError::Protocol)
            }
            _ => {
                *self = Self::Failed;
                Err(UsbError::Protocol)
            }
        }
    }

    /// Clear state after a reset or error recovery.
    pub fn reset(&mut self) {
        *self = Self::Ready;
    }

    /// Whether the state machine is ready for the next command.
    pub const fn is_ready(&self) -> bool {
        matches!(self, Self::Ready)
    }
}

impl Default for BotState {
    fn default() -> Self {
        Self::new()
    }
}

/// Parsed SCSI INQUIRY response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InquiryInfo {
    pub peripheral_type: u8,
    pub removable: bool,
    pub scsi_version: u8,
    pub vendor: [u8; 8],
    pub product: [u8; 16],
    pub revision: [u8; 4],
}

/// Parse a standard INQUIRY response (at least 36 bytes).
pub fn parse_inquiry(bytes: &[u8]) -> Result<InquiryInfo, UsbError> {
    if bytes.len() < 36 {
        return Err(UsbError::Corrupted);
    }
    let mut vendor = [0u8; 8];
    let mut product = [0u8; 16];
    let mut revision = [0u8; 4];
    vendor.copy_from_slice(&bytes[8..16]);
    product.copy_from_slice(&bytes[16..32]);
    revision.copy_from_slice(&bytes[32..36]);
    Ok(InquiryInfo {
        peripheral_type: bytes[0] & 0x1f,
        removable: bytes[1] & 0x80 != 0,
        scsi_version: bytes[2] & 0x07,
        vendor,
        product,
        revision,
    })
}

/// Parsed READ CAPACITY(10) response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadCapacity10 {
    pub last_lba: u32,
    pub block_bytes: u32,
}

impl ReadCapacity10 {
    /// Total logical blocks.
    pub const fn blocks(&self) -> u64 {
        self.last_lba as u64 + 1
    }

    /// Total capacity in bytes.
    pub const fn bytes(&self) -> u64 {
        self.blocks().saturating_mul(self.block_bytes as u64)
    }
}

/// Parse an 8-byte READ CAPACITY(10) response (big-endian fields).
pub fn parse_read_capacity10(bytes: &[u8]) -> Result<ReadCapacity10, UsbError> {
    if bytes.len() < 8 {
        return Err(UsbError::Corrupted);
    }
    let last_lba = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let block_bytes = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    if block_bytes == 0 || !block_bytes.is_multiple_of(512) {
        return Err(UsbError::Corrupted);
    }
    Ok(ReadCapacity10 {
        last_lba,
        block_bytes,
    })
}

/// Parsed fixed-format SCSI sense data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SenseInfo {
    pub response_code: u8,
    pub sense_key: u8,
    pub asc: u8,
    pub ascq: u8,
}

/// Parse fixed-format sense data (response code `0x70`/`0x71`).
pub fn parse_sense(bytes: &[u8]) -> Result<SenseInfo, UsbError> {
    if bytes.len() < 14 {
        return Err(UsbError::Corrupted);
    }
    let response_code = bytes[0] & 0x7f;
    if response_code != 0x70 && response_code != 0x71 {
        return Err(UsbError::NotSupported);
    }
    Ok(SenseInfo {
        response_code: bytes[0],
        sense_key: bytes[2] & 0x0f,
        asc: bytes[12],
        ascq: bytes[13],
    })
}

/// Find a bulk-only mass-storage interface (`08:06:50`) with bulk IN/OUT.
pub fn find_storage_interface(config: &UsbConfiguration) -> Option<&UsbInterface> {
    config.interfaces.iter().find(|interface| {
        interface.descriptor.class.class == MASS_STORAGE_CLASS
            && interface.descriptor.class.subclass == SCSI_SCSI_SUBCLASS
            && interface.descriptor.class.protocol == BOT_PROTOCOL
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
