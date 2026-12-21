//! AHCI HBA and port register offsets, bit definitions and ABI layouts.
//!
//! Every helper here is a small pure function or constant so the controller
//! code reads close to the specification. Command list entries (32 bytes),
//! command tables, PRDT entries (16 bytes) and FIS types are defined here and
//! shared with host tests.

/// Generic host control register block size.
pub const HBA_REGISTERS_SIZE: u64 = 0x100;
/// Per-port register stride.
pub const PORT_STRIDE: u64 = 0x80;
/// Maximum number of ports described by `PI`.
pub const MAX_PORTS: u8 = 32;
/// Command list entries per port.
pub const MAX_COMMAND_SLOTS: u8 = 32;
/// Command header size in bytes.
pub const CMD_HEADER_SIZE: usize = 32;
/// FIS receive area size in bytes.
pub const FIS_AREA_SIZE: usize = 256;
/// Command table header size before PRDT entries.
pub const CMD_TABLE_HEADER_SIZE: usize = 0x80;
/// PRDT entry size in bytes.
pub const PRDT_ENTRY_SIZE: usize = 16;
/// Maximum PRDT entries that fit in one 4 KiB command table.
pub const MAX_PRDT_ENTRIES: usize = (4096 - CMD_TABLE_HEADER_SIZE) / PRDT_ENTRY_SIZE;
/// H2D register FIS size in bytes (five dwords).
pub const H2D_FIS_BYTES: usize = 20;
/// H2D register FIS command FIS length field (in dwords).
pub const H2D_FIS_DWORDS: u32 = 5;

/// Generic host control registers (offsets from ABAR).
pub mod hba {
    pub const CAP: usize = 0x00;
    pub const GHC: usize = 0x04;
    pub const IS: usize = 0x08;
    pub const PI: usize = 0x0c;
    pub const VS: usize = 0x10;
    pub const CCC_CTL: usize = 0x14;
    pub const CCC_PORTS: usize = 0x18;
    pub const EM_LOC: usize = 0x1c;
    pub const EM_CTL: usize = 0x20;
    pub const CAP2: usize = 0x24;
    pub const BOHC: usize = 0x28;
}

/// HBA capability register bits.
pub mod cap {
    pub const NCS_MASK: u32 = 0x1f;
    pub const S64A: u32 = 1 << 31;
    pub const SNCQ: u32 = 1 << 15;
    pub const SPM: u32 = 1 << 19;
}

/// Global host control bits.
pub mod ghc {
    pub const HR: u32 = 1 << 0;
    pub const IE: u32 = 1 << 1;
    pub const AE: u32 = 1 << 31;
}

/// Port register offsets relative to the port base.
pub mod port {
    pub const CLB: usize = 0x00;
    pub const CLBU: usize = 0x04;
    pub const FB: usize = 0x08;
    pub const FBU: usize = 0x0c;
    pub const IS: usize = 0x10;
    pub const IE: usize = 0x14;
    pub const CMD: usize = 0x18;
    pub const TFD: usize = 0x20;
    pub const SIG: usize = 0x24;
    pub const SSTS: usize = 0x28;
    pub const SCTL: usize = 0x2c;
    pub const SERR: usize = 0x30;
    pub const SACT: usize = 0x34;
    pub const CI: usize = 0x38;
    pub const SNTF: usize = 0x3c;
    pub const FBS: usize = 0x40;
}

/// Port command/status register bits.
pub mod cmd {
    pub const ST: u32 = 1 << 0;
    pub const SUD: u32 = 1 << 1;
    pub const POD: u32 = 1 << 2;
    pub const CLO: u32 = 1 << 3;
    pub const FRE: u32 = 1 << 4;
    pub const CR: u32 = 1 << 15;
    pub const FR: u32 = 1 << 14;
    pub const MPSS: u32 = 1 << 13;
    pub const HPCP: u32 = 1 << 12;
    pub const PMA: u32 = 1 << 11;
    pub const CPS: u32 = 1 << 10;
    pub const CR_STATUS: u32 = CR;
}

/// Port interrupt status/enable bits.
pub mod is {
    pub const DHRS: u32 = 1 << 0;
    pub const PSS: u32 = 1 << 1;
    pub const DSS: u32 = 1 << 2;
    pub const SDBS: u32 = 1 << 3;
    pub const UFS: u32 = 1 << 4;
    pub const DPS: u32 = 1 << 5;
    pub const PCS: u32 = 1 << 6;
    pub const DMPS: u32 = 1 << 7;
    pub const PRCS: u32 = 1 << 22;
    pub const IPMS: u32 = 1 << 23;
    pub const OFS: u32 = 1 << 24;
    pub const INFS: u32 = 1 << 26;
    pub const IFS: u32 = 1 << 27;
    pub const HBDS: u32 = 1 << 28;
    pub const HBFS: u32 = 1 << 29;
    pub const TFES: u32 = 1 << 30;
    pub const ERROR_MASK: u32 = TFES | HBFS | HBDS | IFS | INFS | OFS;
}

/// Task file data register bits.
pub mod tfd {
    pub const ERR: u32 = 1 << 0;
    pub const DRQ: u32 = 1 << 3;
    pub const BSY: u32 = 1 << 7;
}

/// SATA status/control fields.
pub const SSTS_DET_MASK: u32 = 0x0f;
/// Device detected and PHY communication established.
pub const SSTS_DET_ESTABLISHED: u32 = 0x03;
/// SATA disk signature (`ATA_SIG_ATA`).
pub const SATA_SIGNATURE: u32 = 0x0000_0101;
/// ATAPI signature.
pub const ATAPI_SIGNATURE: u32 = 0xeb14_0101;
/// SCTL DET value to request COMRESET.
pub const SCTL_DET_RESET: u32 = 0x01;

/// Command header control word fields.
pub mod header {
    pub const CFL_MASK: u32 = 0x1f;
    pub const ATAPI: u32 = 1 << 5;
    pub const WRITE: u32 = 1 << 6;
    pub const PREFETCH: u32 = 1 << 7;
    pub const PRDTL_SHIFT: u32 = 16;
    pub const PRDTL_MASK: u32 = 0xffff << 16;
}

/// PRDT entry byte count field (`N-1` in the low 22 bits, interrupt bit 31).
pub const PRDT_DBC_MASK: u32 = 0x003f_ffff;
/// PRDT interrupt-on-completion bit.
pub const PRDT_INTERRUPT: u32 = 1 << 31;

/// ATA commands used by the driver.
pub mod ata {
    pub const READ_DMA_EXT: u8 = 0x25;
    pub const WRITE_DMA_EXT: u8 = 0x35;
    pub const FLUSH_CACHE_EXT: u8 = 0xea;
    pub const IDENTIFY_DEVICE: u8 = 0xec;
    pub const PACKET: u8 = 0xa0;
    pub const DEVICE_LBA: u8 = 0x40;
}

/// ATAPI SCSI opcodes and constants used by the packet transport.
pub mod atapi {
    pub const READ_10: u8 = 0x28;
    pub const READ_CAPACITY_10: u8 = 0x25;
    pub const INQUIRY: u8 = 0x12;
    pub const DMA_FEATURE: u16 = 1;
    pub const LOGICAL_BLOCK_BYTES: u32 = 2048;
    pub const ACMD_OFFSET: usize = 64;
}

/// Port base offset from ABAR.
pub const fn port_base(port: u8) -> usize {
    HBA_REGISTERS_SIZE as usize + port as usize * PORT_STRIDE as usize
}

/// Encode one 32-byte command header (little-endian fields).
pub const fn encode_cmd_header(cfl: u32, write: bool, prdtl: u16, ctba: u64) -> [u32; 8] {
    let flags =
        (cfl & header::CFL_MASK) | if write { header::WRITE } else { 0 } | ((prdtl as u32) << 16);
    [flags, 0, ctba as u32, (ctba >> 32) as u32, 0, 0, 0, 0]
}

/// Encode one 16-byte PRDT entry.
pub const fn encode_prdt_entry(address: u64, byte_count: u32) -> [u32; 4] {
    let count_minus_one = byte_count.saturating_sub(1) & PRDT_DBC_MASK;
    [
        address as u32,
        (address >> 32) as u32,
        0,
        count_minus_one | PRDT_INTERRUPT,
    ]
}

/// Build a 20-byte Host-to-Device Register FIS for an ATA command.
///
/// `lba` is a 48-bit logical block address and `count` the sector count.
/// The command bit (`C`, bit 7 of the FIS byte 1) is always set for command
/// register updates; the write direction lives in the command-header `W` bit
/// (`prepare_slot`'s `write` argument). `control` fills byte 15.
pub fn build_h2d_fis(
    command: u8,
    _write: bool,
    lba: u64,
    count: u16,
    features: u16,
    control: u8,
) -> [u8; H2D_FIS_BYTES] {
    let mut fis = [0u8; H2D_FIS_BYTES];
    fis[0] = 0x27;
    fis[1] = 0x80;
    fis[2] = command;
    fis[3] = features as u8;
    fis[4] = lba as u8;
    fis[5] = (lba >> 8) as u8;
    fis[6] = (lba >> 16) as u8;
    fis[7] = ata::DEVICE_LBA;
    fis[8] = (lba >> 24) as u8;
    fis[9] = (lba >> 32) as u8;
    fis[10] = (lba >> 40) as u8;
    fis[11] = (features >> 8) as u8;
    fis[12] = count as u8;
    fis[13] = (count >> 8) as u8;
    fis[14] = 0;
    fis[15] = control;
    fis
}
