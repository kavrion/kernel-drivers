//! Legacy 16-byte descriptor layouts and status/command bits.
//!
//! The 82574L also supports extended RX descriptors and advanced TX
//! descriptors. This driver stays on the legacy format because `RFCTL.EXTEN`
//! is left clear and TX descriptors never set the extension bit.

/// Size of one legacy receive descriptor.
pub const RX_DESC_SIZE: usize = 16;
/// Size of one legacy transmit descriptor.
pub const TX_DESC_SIZE: usize = 16;

/// Legacy RX descriptor status bits.
pub mod rx_status {
    /// Descriptor done: the device wrote this entry.
    pub const DD: u8 = 0x01;
    /// End of packet.
    pub const EOP: u8 = 0x02;
    /// IP checksum calculated.
    pub const IXSM: u8 = 0x04;
    /// VLAN tag present.
    pub const VP: u8 = 0x08;
}

/// Legacy RX descriptor error bits.
pub mod rx_error {
    /// CRC error.
    pub const CE: u8 = 0x01;
    /// Symbol error.
    pub const SE: u8 = 0x02;
    /// Sequence error.
    pub const SEQ: u8 = 0x04;
    /// Carrier extension error.
    pub const CXE: u8 = 0x08;
    /// Receive data error.
    pub const RXE: u8 = 0x10;
    /// TCP/UDP checksum error.
    pub const TCPE: u8 = 0x20;
    /// IP checksum error.
    pub const IPE: u8 = 0x40;
}

/// Legacy TX descriptor command bits.
pub mod tx_cmd {
    /// End of packet.
    pub const EOP: u8 = 0x01;
    /// Insert Ethernet FCS.
    pub const IFCS: u8 = 0x02;
    /// Insert checksum.
    pub const IC: u8 = 0x04;
    /// Report status (the device writes back `DD` and error bits).
    pub const RS: u8 = 0x08;
    /// Report packet sent.
    pub const RPS: u8 = 0x10;
    /// Defer processing.
    pub const DEFER: u8 = 0x20;
    /// TCP segmentation enable.
    pub const TSE: u8 = 0x40;
}

/// Legacy TX descriptor status bits written back by the device.
pub mod tx_status {
    /// Descriptor done.
    pub const DD: u8 = 0x01;
    /// Excess collisions.
    pub const EC: u8 = 0x02;
    /// Late collision.
    pub const LC: u8 = 0x04;
    /// Transmit underrun.
    pub const TU: u8 = 0x08;
}

/// One legacy receive descriptor (`struct e1000_rx_desc`, 16 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RxDescriptor {
    /// DMA address of the data buffer.
    pub buffer_addr: u64,
    /// Number of bytes written by the device.
    pub length: u16,
    /// Checksum value (unused: no RX checksum offload).
    pub checksum: u16,
    /// Status bits ([`rx_status`]).
    pub status: u8,
    /// Error bits ([`rx_error`]).
    pub errors: u8,
    /// VLAN/checksum metadata (unused).
    pub special: u16,
}

impl RxDescriptor {
    /// Zeroed descriptor pointing at `buffer_addr`.
    pub const fn new(buffer_addr: u64) -> Self {
        Self {
            buffer_addr,
            length: 0,
            checksum: 0,
            status: 0,
            errors: 0,
            special: 0,
        }
    }

    /// Whether the device has published this descriptor.
    pub const fn is_done(&self) -> bool {
        self.status & rx_status::DD != 0
    }

    /// Whether this descriptor ends an Ethernet frame.
    pub const fn is_last(&self) -> bool {
        self.status & rx_status::EOP != 0
    }

    /// Whether any hardware error bit is set.
    pub const fn has_error(&self) -> bool {
        self.errors != 0
    }

    /// Encode the descriptor in the little-endian wire layout.
    pub fn encode(self) -> [u8; RX_DESC_SIZE] {
        let mut bytes = [0u8; RX_DESC_SIZE];
        bytes[0..8].copy_from_slice(&self.buffer_addr.to_le_bytes());
        bytes[8..10].copy_from_slice(&self.length.to_le_bytes());
        bytes[10..12].copy_from_slice(&self.checksum.to_le_bytes());
        bytes[12] = self.status;
        bytes[13] = self.errors;
        bytes[14..16].copy_from_slice(&self.special.to_le_bytes());
        bytes
    }

    /// Decode a descriptor written by the device.
    pub fn decode(bytes: &[u8; RX_DESC_SIZE]) -> Self {
        Self {
            buffer_addr: u64::from_le_bytes(
                bytes[0..8].try_into().expect("descriptor address slice"),
            ),
            length: u16::from_le_bytes([bytes[8], bytes[9]]),
            checksum: u16::from_le_bytes([bytes[10], bytes[11]]),
            status: bytes[12],
            errors: bytes[13],
            special: u16::from_le_bytes([bytes[14], bytes[15]]),
        }
    }
}

/// One legacy transmit descriptor (`struct e1000_tx_desc`, 16 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TxDescriptor {
    /// DMA address of the frame buffer.
    pub buffer_addr: u64,
    /// Frame length in bytes.
    pub length: u16,
    /// Checksum offset (unused).
    pub cso: u8,
    /// Command bits ([`tx_cmd`]).
    pub cmd: u8,
    /// Status bits written back by the device ([`tx_status`]).
    pub status: u8,
    /// Checksum start (unused).
    pub css: u8,
    /// Special metadata (unused).
    pub special: u16,
}

impl TxDescriptor {
    /// Legacy frame descriptor with `EOP | IFCS | RS` and no offloads.
    pub const fn frame(buffer_addr: u64, length: u16) -> Self {
        Self {
            buffer_addr,
            length,
            cso: 0,
            cmd: tx_cmd::EOP | tx_cmd::IFCS | tx_cmd::RS,
            status: 0,
            css: 0,
            special: 0,
        }
    }

    /// Whether the device has completed this descriptor.
    pub const fn is_done(&self) -> bool {
        self.status & tx_status::DD != 0
    }

    /// Whether the device reported a transmit error.
    pub const fn has_error(&self) -> bool {
        self.status & (tx_status::EC | tx_status::LC | tx_status::TU) != 0
    }

    /// Encode the descriptor in the little-endian wire layout.
    pub fn encode(self) -> [u8; TX_DESC_SIZE] {
        let mut bytes = [0u8; TX_DESC_SIZE];
        bytes[0..8].copy_from_slice(&self.buffer_addr.to_le_bytes());
        bytes[8..10].copy_from_slice(&self.length.to_le_bytes());
        bytes[10] = self.cso;
        bytes[11] = self.cmd;
        bytes[12] = self.status;
        bytes[13] = self.css;
        bytes[14..16].copy_from_slice(&self.special.to_le_bytes());
        bytes
    }

    /// Decode a descriptor after a device writeback.
    pub fn decode(bytes: &[u8; TX_DESC_SIZE]) -> Self {
        Self {
            buffer_addr: u64::from_le_bytes(
                bytes[0..8].try_into().expect("descriptor address slice"),
            ),
            length: u16::from_le_bytes([bytes[8], bytes[9]]),
            cso: bytes[10],
            cmd: bytes[11],
            status: bytes[12],
            css: bytes[13],
            special: u16::from_le_bytes([bytes[14], bytes[15]]),
        }
    }
}
