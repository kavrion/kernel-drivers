//! AHCI controller state machine over safe MMIO and DMA contracts.

use core::fmt;

use kernel_core::mem::{PAGE_SIZE, PhysAddr};
use kernel_core::mmio::MmioAccess;
use kernel_core::{KernelError, KernelResult};

use super::regs::{
    ATAPI_SIGNATURE, CMD_HEADER_SIZE, CMD_TABLE_HEADER_SIZE, FIS_AREA_SIZE, H2D_FIS_BYTES,
    H2D_FIS_DWORDS, MAX_COMMAND_SLOTS, MAX_PORTS, MAX_PRDT_ENTRIES, PORT_STRIDE, PRDT_ENTRY_SIZE,
    SATA_SIGNATURE, SCTL_DET_RESET, SSTS_DET_ESTABLISHED, SSTS_DET_MASK, atapi, ata,
    build_h2d_fis, cap, cmd, encode_cmd_header, encode_prdt_entry, ghc, hba, header, is, port,
    port_base, tfd,
};

/// Frame offset of the command list (one page).
pub const CMD_LIST_OFFSET: usize = 0x0000;
/// Frame offset of the FIS receive area (256 bytes inside the first page).
pub const FIS_OFFSET: usize = 0x0400;
/// Frame offset of the command table (one page).
pub const CMD_TABLE_OFFSET: usize = 0x1000;
/// Frame offset of the DMA data window.
pub const DATA_OFFSET: usize = 0x2000;
/// Data window pages (64 KiB).
pub const DATA_PAGES: usize = 16;
/// Maximum bytes per command chunk.
pub const MAX_CHUNK_BYTES: usize = DATA_PAGES * PAGE_SIZE;
/// Total contiguous frames required by one controller.
pub const AHCI_DMA_FRAMES: usize = (DATA_OFFSET / PAGE_SIZE) + DATA_PAGES;
/// Default poll iterations for command and port-reset waits.
pub const MAX_POLL_ITERATIONS: u32 = 200_000_000;
/// Logical sector size required by the driver.
pub const LOGICAL_SECTOR_SIZE: u32 = 512;

/// DMA contract used by the AHCI controller.
pub trait AhciDma {
    fn phys(&self) -> PhysAddr;
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn read(&self, offset: usize, out: &mut [u8]) -> KernelResult<()>;
    fn write(&mut self, offset: usize, data: &[u8]) -> KernelResult<()>;
}

/// Typed AHCI errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AhciError {
    Timeout,
    NoPort,
    Unsupported,
    InvalidArgument,
    DeviceError { is: u32, tfd: u32 },
    Kernel(KernelError),
}

impl From<KernelError> for AhciError {
    fn from(error: KernelError) -> Self {
        Self::Kernel(error)
    }
}

impl From<AhciError> for KernelError {
    fn from(error: AhciError) -> Self {
        match error {
            AhciError::Timeout => KernelError::Timeout,
            AhciError::NoPort => KernelError::NotFound,
            AhciError::Unsupported => KernelError::NotSupported,
            AhciError::InvalidArgument => KernelError::InvalidArgument,
            AhciError::DeviceError { .. } => KernelError::Io,
            AhciError::Kernel(error) => error,
        }
    }
}

impl fmt::Display for AhciError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout => f.write_str("AHCI command timeout"),
            Self::NoPort => f.write_str("no SATA port with a device"),
            Self::Unsupported => f.write_str("unsupported AHCI configuration"),
            Self::InvalidArgument => f.write_str("invalid AHCI argument"),
            Self::DeviceError { is, tfd } => {
                write!(f, "AHCI device error is={is:#x} tfd={tfd:#x}")
            }
            Self::Kernel(error) => write!(f, "AHCI kernel error: {error:?}"),
        }
    }
}

/// Identify data and parsed geometry for the bound port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AhciInfo {
    pub port: u8,
    pub port_mask: u32,
    pub version: u32,
    pub capabilities: u32,
    pub command_slots: u8,
    pub signature: u32,
    pub sectors: u64,
    pub sector_size: u32,
    pub lba48: bool,
    pub model: [u8; 40],
    pub serial: [u8; 20],
    pub firmware: [u8; 8],
}

impl AhciInfo {
    fn trimmed(bytes: &[u8]) -> Option<&str> {
        core::str::from_utf8(bytes)
            .ok()
            .map(|text| text.trim_end_matches(['\0', ' ']))
    }

    pub fn model_str(&self) -> Option<&str> {
        Self::trimmed(&self.model)
    }

    pub fn serial_str(&self) -> Option<&str> {
        Self::trimmed(&self.serial)
    }

    pub fn firmware_str(&self) -> Option<&str> {
        Self::trimmed(&self.firmware)
    }

    /// Capacity in 512-byte sectors for the block layer.
    pub fn capacity_sectors(&self) -> u64 {
        if self.sector_size == 0 {
            0
        } else {
            self.sectors * u64::from(self.sector_size / LOGICAL_SECTOR_SIZE)
        }
    }
}

/// True when this controller is bound to an ATAPI (packet) device.
impl<A: MmioAccess, D: AhciDma> AhciController<A, D> {
    pub fn is_atapi(&self) -> bool {
        self.info.signature == ATAPI_SIGNATURE
    }
}

/// Return a bitmask of active AHCI ports with an attached SATA ATA device.
pub fn port_mask_with_devices<A: MmioAccess>(regs: &A) -> Result<u32, AhciError> {
    // Controllers such as ICH9 expose a 4 KiB ABAR with only six implemented
    // ports even though the HBA register block is larger in the spec. Only
    // inspect ports whose register window actually fits in the mapped BAR.
    if regs.len() < (port_base(0) + PORT_STRIDE as usize) as u64 {
        return Err(AhciError::Unsupported);
    }
    let pi = regs.read_u32(hba::PI)?;
    let mut mask = 0u32;
    for port_number in 0..MAX_PORTS {
        let bit = 1u32 << port_number;
        if pi & bit == 0 {
            continue;
        }
        let base = port_base(port_number);
        if regs.len() < (base + PORT_STRIDE as usize) as u64 {
            continue;
        }
        let ssts = regs.read_u32(base + port::SSTS)?;
        if ssts & SSTS_DET_MASK != SSTS_DET_ESTABLISHED {
            continue;
        }
        let signature = regs.read_u32(base + port::SIG)?;
        if signature == SATA_SIGNATURE {
            mask |= bit;
        }
    }
    Ok(mask)
}

/// Return a bitmask of active AHCI ports with an attached ATAPI device.
pub fn port_mask_with_atapi<A: MmioAccess>(regs: &A) -> Result<u32, AhciError> {
    if regs.len() < (port_base(0) + PORT_STRIDE as usize) as u64 {
        return Err(AhciError::Unsupported);
    }
    let pi = regs.read_u32(hba::PI)?;
    let mut mask = 0u32;
    for port_number in 0..MAX_PORTS {
        let bit = 1u32 << port_number;
        if pi & bit == 0 {
            continue;
        }
        let base = port_base(port_number);
        if regs.len() < (base + PORT_STRIDE as usize) as u64 {
            continue;
        }
        let ssts = regs.read_u32(base + port::SSTS)?;
        if ssts & SSTS_DET_MASK != SSTS_DET_ESTABLISHED {
            continue;
        }
        if regs.read_u32(base + port::SIG)? == ATAPI_SIGNATURE {
            mask |= bit;
        }
    }
    Ok(mask)
}

/// One initialized AHCI port.
pub struct AhciController<A: MmioAccess, D: AhciDma> {
    regs: A,
    dma: D,
    base: usize,
    info: AhciInfo,
    poll_limit: u32,
    reset_limit: u32,
}

impl<A: MmioAccess, D: AhciDma> AhciController<A, D> {
    /// Bind the first SATA port with an attached device.
    pub fn start(regs: A, dma: D) -> Result<Self, AhciError> {
        Self::start_with_limits(regs, dma, MAX_POLL_ITERATIONS, 1_000_000)
    }

    #[cfg(test)]
    pub(crate) fn start_with_poll_limit(
        regs: A,
        dma: D,
        poll_limit: u32,
    ) -> Result<Self, AhciError> {
        Self::start_with_limits(regs, dma, poll_limit, 64)
    }

    fn start_with_limits(
        regs: A,
        dma: D,
        poll_limit: u32,
        reset_limit: u32,
    ) -> Result<Self, AhciError> {
        let mask = port_mask_with_devices(&regs)?;
        if mask == 0 {
            return Err(AhciError::NoPort);
        }
        let port_number = mask.trailing_zeros() as u8;
        Self::start_port_with_limits(regs, dma, port_number, poll_limit, reset_limit)
    }

    /// Bind a specific port number.
    pub fn start_port(regs: A, dma: D, port_number: u8) -> Result<Self, AhciError> {
        Self::start_port_with_limits(regs, dma, port_number, MAX_POLL_ITERATIONS, 1_000_000)
    }

    /// Bind the first AHCI port holding an ATAPI device (CD-ROM/DVD).
    pub fn start_atapi(regs: A, dma: D) -> Result<Self, AhciError> {
        Self::start_atapi_with_limits(regs, dma, MAX_POLL_ITERATIONS, 1_000_000)
    }

    fn start_atapi_with_limits(
        regs: A,
        dma: D,
        poll_limit: u32,
        reset_limit: u32,
    ) -> Result<Self, AhciError> {
        let mask = port_mask_with_atapi(&regs)?;
        if mask == 0 {
            return Err(AhciError::NoPort);
        }
        let port_number = mask.trailing_zeros() as u8;
        let controller =
            Self::start_port_with_limits(regs, dma, port_number, poll_limit, reset_limit)?;
        if !controller.is_atapi() {
            return Err(AhciError::Unsupported);
        }
        Ok(controller)
    }

    fn start_port_with_limits(
        mut regs: A,
        dma: D,
        port_number: u8,
        poll_limit: u32,
        reset_limit: u32,
    ) -> Result<Self, AhciError> {
        if port_number >= MAX_PORTS {
            return Err(AhciError::InvalidArgument);
        }
        let expected = port_base(port_number) + PORT_STRIDE as usize;
        if regs.len() < u64::from(expected as u32) {
            return Err(AhciError::Unsupported);
        }
        if dma.len() < AHCI_DMA_FRAMES * PAGE_SIZE {
            return Err(AhciError::InvalidArgument);
        }
        let phys = dma.phys().get();
        if phys == 0 || !phys.is_multiple_of(PAGE_SIZE as u64) {
            return Err(AhciError::InvalidArgument);
        }

        let capabilities = regs.read_u32(hba::CAP)?;
        let version = regs.read_u32(hba::VS)?;
        let port_mask = regs.read_u32(hba::PI)?;
        if port_mask & (1u32 << port_number) == 0 {
            return Err(AhciError::NoPort);
        }
        let slot_count = ((capabilities & cap::NCS_MASK) as u8 + 1).min(MAX_COMMAND_SLOTS);

        let ghc_value = regs.read_u32(hba::GHC)?;
        if ghc_value & ghc::AE == 0 {
            regs.write_u32(hba::GHC, ghc_value | ghc::AE)?;
        }
        // Leave interrupts masked; completion is polled through PxCI/PxIS.
        regs.write_u32(hba::GHC, regs.read_u32(hba::GHC)? & !ghc::IE)?;

        let mut controller = Self {
            regs,
            dma,
            base: port_base(port_number),
            info: AhciInfo {
                port: port_number,
                port_mask,
                version,
                capabilities,
                command_slots: slot_count,
                signature: SATA_SIGNATURE,
                sectors: 0,
                sector_size: LOGICAL_SECTOR_SIZE,
                lba48: false,
                model: [0; 40],
                serial: [0; 20],
                firmware: [0; 8],
            },
            poll_limit,
            reset_limit,
        };
        controller.bring_up()?;
        Ok(controller)
    }

    /// Override the command completion poll budget (host tests).
    pub fn with_poll_limit(mut self, limit: u32) -> Self {
        self.poll_limit = limit;
        self
    }

    /// Override the port-reset poll budget (host tests).
    pub fn with_reset_limit(mut self, limit: u32) -> Self {
        self.reset_limit = limit;
        self
    }

    /// Parsed device information.
    pub const fn info(&self) -> &AhciInfo {
        &self.info
    }

    /// Borrow the register window.
    pub const fn regs(&self) -> &A {
        &self.regs
    }

    /// Borrow the DMA region.
    pub const fn dma(&self) -> &D {
        &self.dma
    }

    fn port_u32(&self, offset: usize) -> Result<u32, AhciError> {
        self.regs
            .read_u32(self.base + offset)
            .map_err(AhciError::Kernel)
    }

    fn write_port_u32(&mut self, offset: usize, value: u32) -> Result<(), AhciError> {
        self.regs
            .write_u32(self.base + offset, value)
            .map_err(AhciError::Kernel)
    }

    fn zero_dma(&mut self, offset: usize, length: usize) -> Result<(), AhciError> {
        let zeros = [0u8; 256];
        let mut done = 0usize;
        while done < length {
            let chunk = (length - done).min(zeros.len());
            self.dma.write(offset + done, &zeros[..chunk])?;
            done += chunk;
        }
        Ok(())
    }

    fn stop_engine(&mut self) -> Result<(), AhciError> {
        let command = self.port_u32(port::CMD)?;
        self.write_port_u32(port::CMD, command & !cmd::ST)?;
        for _ in 0..self.reset_limit {
            if self.port_u32(port::CMD)? & cmd::CR == 0 {
                break;
            }
            core::hint::spin_loop();
        }
        let command = self.port_u32(port::CMD)?;
        self.write_port_u32(port::CMD, command & !cmd::FRE)?;
        for _ in 0..self.reset_limit {
            if self.port_u32(port::CMD)? & cmd::FR == 0 {
                break;
            }
            core::hint::spin_loop();
        }
        Ok(())
    }

    fn reset_port_if_needed(&mut self) -> Result<(), AhciError> {
        let ssts = self.port_u32(port::SSTS)?;
        if ssts & SSTS_DET_MASK == SSTS_DET_ESTABLISHED {
            return Ok(());
        }
        self.stop_engine()?;
        self.write_port_u32(port::SCTL, SCTL_DET_RESET)?;
        for _ in 0..self.reset_limit {
            core::hint::spin_loop();
        }
        self.write_port_u32(port::SCTL, 0)?;
        let limit = self.reset_limit;
        let mut ready = false;
        for _ in 0..limit {
            let ssts = self.port_u32(port::SSTS)?;
            let tfd = self.port_u32(port::TFD)?;
            if ssts & SSTS_DET_MASK == SSTS_DET_ESTABLISHED && tfd & (tfd::BSY | tfd::DRQ) == 0 {
                ready = true;
                break;
            }
            core::hint::spin_loop();
        }
        if !ready {
            return Err(AhciError::Timeout);
        }
        self.write_port_u32(port::SERR, 0xffff_ffff)?;
        Ok(())
    }

    fn bring_up(&mut self) -> Result<(), AhciError> {
        self.reset_port_if_needed()?;
        let signature = self.port_u32(port::SIG)?;
        if signature != SATA_SIGNATURE && signature != ATAPI_SIGNATURE {
            return Err(AhciError::Unsupported);
        }
        self.info.signature = signature;
        self.stop_engine()?;
        self.write_port_u32(port::IS, 0xffff_ffff)?;
        self.write_port_u32(port::IE, 0)?;
        self.write_port_u32(port::SERR, 0xffff_ffff)?;

        let phys = self.dma.phys().get();
        self.write_port_u32(port::CLB, phys as u32)?;
        self.write_port_u32(port::CLBU, (phys >> 32) as u32)?;
        let fis = phys + FIS_OFFSET as u64;
        self.write_port_u32(port::FB, fis as u32)?;
        self.write_port_u32(port::FBU, (fis >> 32) as u32)?;
        self.zero_dma(CMD_LIST_OFFSET, 1024)?;
        self.zero_dma(FIS_OFFSET, FIS_AREA_SIZE)?;
        self.zero_dma(CMD_TABLE_OFFSET, CMD_TABLE_HEADER_SIZE)?;

        let command = self.port_u32(port::CMD)?;
        let base_cmd = (command & !(cmd::ST | cmd::FRE)) | cmd::POD | cmd::SUD;
        // Start FIS receive first and wait for PxCMD.FR to report it running;
        // AHCI controllers (including QEMU's ich9-ahci) refuse ST until then.
        self.write_port_u32(port::CMD, base_cmd | cmd::FRE)?;
        let mut fis_running = false;
        for _ in 0..self.reset_limit {
            if self.port_u32(port::CMD)? & cmd::FR != 0 {
                fis_running = true;
                break;
            }
            core::hint::spin_loop();
        }
        if !fis_running {
            return Err(AhciError::Timeout);
        }
        let running_cmd = self.port_u32(port::CMD)?;
        self.write_port_u32(port::CMD, running_cmd | cmd::ST)?;
        let mut command_running = false;
        for _ in 0..self.reset_limit {
            if self.port_u32(port::CMD)? & cmd::CR != 0 {
                command_running = true;
                break;
            }
            core::hint::spin_loop();
        }
        if !command_running {
            return Err(AhciError::Timeout);
        }
        if signature == ATAPI_SIGNATURE {
            self.atapi_identify()?;
        } else {
            self.identify()?;
        }
        Ok(())
    }

    fn prepare_slot(
        &mut self,
        fis: &[u8; H2D_FIS_BYTES],
        write: bool,
        prdt: &[(u64, u32)],
    ) -> Result<(), AhciError> {
        if prdt.len() > MAX_PRDT_ENTRIES {
            return Err(AhciError::InvalidArgument);
        }
        let slot_area = CMD_LIST_OFFSET;
        self.zero_dma(slot_area, CMD_HEADER_SIZE)?;
        // Command table: 64-byte CFIS, zero rest of the header, then PRDT.
        self.zero_dma(CMD_TABLE_OFFSET, CMD_TABLE_HEADER_SIZE)?;
        let mut cfis = [0u8; 64];
        cfis[..H2D_FIS_BYTES].copy_from_slice(fis);
        self.dma.write(CMD_TABLE_OFFSET, &cfis)?;
        for (index, &(address, count)) in prdt.iter().enumerate() {
            let entry = encode_prdt_entry(address, count);
            let mut bytes = [0u8; PRDT_ENTRY_SIZE];
            for (word_index, word) in entry.iter().enumerate() {
                bytes[word_index * 4..word_index * 4 + 4].copy_from_slice(&word.to_le_bytes());
            }
            self.dma.write(
                CMD_TABLE_OFFSET + CMD_TABLE_HEADER_SIZE + index * PRDT_ENTRY_SIZE,
                &bytes,
            )?;
        }
        let header = encode_cmd_header(
            H2D_FIS_DWORDS,
            write,
            prdt.len() as u16,
            self.dma.phys().get() + CMD_TABLE_OFFSET as u64,
        );
        let mut header_bytes = [0u8; CMD_HEADER_SIZE];
        for (word_index, word) in header.iter().enumerate() {
            header_bytes[word_index * 4..word_index * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
        self.dma.write(slot_area, &header_bytes)?;
        Ok(())
    }

    fn submit_slot(&mut self) -> Result<(), AhciError> {
        let slot_bit = 1u32;
        self.write_port_u32(port::IS, 0xffff_ffff)?;
        self.write_port_u32(port::CI, slot_bit)?;
        let limit = self.poll_limit;
        let mut completed = false;
        for _ in 0..limit {
            if self.port_u32(port::CI)? & slot_bit == 0 {
                completed = true;
                break;
            }
            core::hint::spin_loop();
        }
        if !completed {
            return Err(AhciError::Timeout);
        }
        let status = self.port_u32(port::IS)?;
        let task = self.port_u32(port::TFD)?;
        self.write_port_u32(port::IS, 0xffff_ffff)?;
        if status & is::ERROR_MASK != 0 || task & tfd::ERR != 0 {
            return Err(AhciError::DeviceError {
                is: status,
                tfd: task,
            });
        }
        Ok(())
    }

    fn identify(&mut self) -> Result<(), AhciError> {
        let fis = build_h2d_fis(ata::IDENTIFY_DEVICE, false, 0, 1, 0, 0);
        let data_phys = self.dma.phys().get() + DATA_OFFSET as u64;
        self.prepare_slot(&fis, false, &[(data_phys, 512)])?;
        self.submit_slot()?;
        let mut bytes = [0u8; 512];
        self.dma.read(DATA_OFFSET, &mut bytes)?;
        self.parse_identify(&bytes)?;
        Ok(())
    }

    /// Issue one ATAPI PACKET command with the 12-byte SCSI CDB.
    fn atapi_packet(
        &mut self,
        cdb: &[u8; 12],
        write: bool,
        prdt: &[(u64, u32)],
    ) -> Result<(), AhciError> {
        if prdt.len() > MAX_PRDT_ENTRIES {
            return Err(AhciError::InvalidArgument);
        }
        let fis = build_h2d_fis(ata::PACKET, write, 0, 0, atapi::DMA_FEATURE, 0);
        self.zero_dma(CMD_LIST_OFFSET, CMD_HEADER_SIZE)?;
        self.zero_dma(CMD_TABLE_OFFSET, CMD_TABLE_HEADER_SIZE)?;
        let mut cfis = [0u8; 64];
        cfis[..H2D_FIS_BYTES].copy_from_slice(&fis);
        self.dma.write(CMD_TABLE_OFFSET, &cfis)?;
        let mut acmd = [0u8; 16];
        acmd[..12].copy_from_slice(cdb);
        self.dma
            .write(CMD_TABLE_OFFSET + atapi::ACMD_OFFSET, &acmd)?;
        for (index, &(address, count)) in prdt.iter().enumerate() {
            let entry = encode_prdt_entry(address, count);
            let mut bytes = [0u8; PRDT_ENTRY_SIZE];
            for (word_index, word) in entry.iter().enumerate() {
                bytes[word_index * 4..word_index * 4 + 4]
                    .copy_from_slice(&word.to_le_bytes());
            }
            self.dma.write(
                CMD_TABLE_OFFSET + CMD_TABLE_HEADER_SIZE + index * PRDT_ENTRY_SIZE,
                &bytes,
            )?;
        }
        let mut header_words = encode_cmd_header(
            H2D_FIS_DWORDS,
            write,
            prdt.len() as u16,
            self.dma.phys().get() + CMD_TABLE_OFFSET as u64,
        );
        header_words[0] |= header::ATAPI;
        let mut header_bytes = [0u8; CMD_HEADER_SIZE];
        for (word_index, word) in header_words.iter().enumerate() {
            header_bytes[word_index * 4..word_index * 4 + 4]
                .copy_from_slice(&word.to_le_bytes());
        }
        self.dma.write(CMD_LIST_OFFSET, &header_bytes)?;
        self.submit_slot()
    }

    fn atapi_identify(&mut self) -> Result<(), AhciError> {
        let mut cdb = [0u8; 12];
        cdb[0] = atapi::READ_CAPACITY_10;
        let data_phys = self.dma.phys().get() + DATA_OFFSET as u64;
        self.atapi_packet(&cdb, false, &[(data_phys, 8)])?;
        let mut bytes = [0u8; 8];
        self.dma.read(DATA_OFFSET, &mut bytes)?;
        let last_lba = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        let block_bytes = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        if block_bytes != atapi::LOGICAL_BLOCK_BYTES && block_bytes != LOGICAL_SECTOR_SIZE {
            return Err(AhciError::Unsupported);
        }
        if last_lba == u32::MAX {
            return Err(AhciError::Unsupported);
        }
        let blocks = u64::from(last_lba) + 1;
        self.info.sectors = blocks;
        self.info.sector_size = block_bytes;
        self.info.lba48 = false;
        Ok(())
    }

    fn parse_identify(&mut self, bytes: &[u8; 512]) -> Result<(), AhciError> {
        let word =
            |index: usize| -> u16 { u16::from_le_bytes([bytes[index * 2], bytes[index * 2 + 1]]) };
        let lba48 = word(83) & (1 << 10) != 0;
        let sectors = if lba48 {
            let words = [word(100), word(101), word(102), word(103)];
            let low = u64::from(words[0]) | (u64::from(words[1]) << 16);
            let high = u64::from(words[2]) | (u64::from(words[3]) << 16);
            low | (high << 32)
        } else {
            u64::from(word(60)) | (u64::from(word(61)) << 16)
        };
        let sector_words = if word(106) & (1 << 14) != 0 && word(117) != 0 {
            u32::from(word(117))
        } else {
            256
        };
        let sector_size = sector_words * 2;
        if sector_size != LOGICAL_SECTOR_SIZE {
            return Err(AhciError::Unsupported);
        }
        if sectors == 0 {
            return Err(AhciError::Unsupported);
        }
        let mut model = [0u8; 40];
        let mut serial = [0u8; 20];
        let mut firmware = [0u8; 8];
        decode_ata_string(&bytes[54..94], &mut model);
        decode_ata_string(&bytes[20..40], &mut serial);
        decode_ata_string(&bytes[46..54], &mut firmware);
        self.info.sectors = sectors;
        self.info.sector_size = sector_size;
        self.info.lba48 = lba48;
        self.info.model = model;
        self.info.serial = serial;
        self.info.firmware = firmware;
        Ok(())
    }

    /// Read `buf.len()` bytes at byte offset `offset` (512-byte aligned).
    pub fn read(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), AhciError> {
        if self.is_atapi() {
            return self.atapi_read(offset, buf);
        }
        if buf.is_empty()
            || !offset.is_multiple_of(LOGICAL_SECTOR_SIZE as u64)
            || !buf.len().is_multiple_of(LOGICAL_SECTOR_SIZE as usize)
        {
            return Err(AhciError::InvalidArgument);
        }
        let capacity = self
            .info
            .sectors
            .saturating_mul(u64::from(LOGICAL_SECTOR_SIZE));
        if offset
            .checked_add(buf.len() as u64)
            .is_none_or(|end| end > capacity)
        {
            return Err(AhciError::InvalidArgument);
        }
        let mut done = 0usize;
        let data_phys = self.dma.phys().get() + DATA_OFFSET as u64;
        while done < buf.len() {
            let chunk_len = (buf.len() - done).min(MAX_CHUNK_BYTES);
            let sector_count = (chunk_len / LOGICAL_SECTOR_SIZE as usize) as u16;
            let lba = (offset + done as u64) / u64::from(LOGICAL_SECTOR_SIZE);
            let fis = build_h2d_fis(ata::READ_DMA_EXT, false, lba, sector_count, 0, 0);
            let mut prdt = [(0u64, 0u32); DATA_PAGES];
            let count = build_prdt(&mut prdt, data_phys, chunk_len);
            self.prepare_slot(&fis, false, &prdt[..count])?;
            self.submit_slot()?;
            self.dma
                .read(DATA_OFFSET, &mut buf[done..done + chunk_len])?;
            done += chunk_len;
        }
        Ok(())
    }

    fn atapi_read(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), AhciError> {
        let block_size = u64::from(self.info.sector_size);
        if block_size == 0
            || buf.is_empty()
            || !offset.is_multiple_of(block_size)
            || !(buf.len() as u64).is_multiple_of(block_size)
        {
            return Err(AhciError::InvalidArgument);
        }
        let capacity = self
            .info
            .sectors
            .saturating_mul(u64::from(self.info.sector_size));
        if offset
            .checked_add(buf.len() as u64)
            .is_none_or(|end| end > capacity)
        {
            return Err(AhciError::InvalidArgument);
        }
        let blocks_per_chunk = (MAX_CHUNK_BYTES as u64 / block_size).max(1);
        let chunk_bytes = usize::try_from(blocks_per_chunk * block_size)
            .map_err(|_| AhciError::InvalidArgument)?;
        let data_phys = self.dma.phys().get() + DATA_OFFSET as u64;
        let mut done = 0usize;
        while done < buf.len() {
            let chunk_len = (buf.len() - done).min(chunk_bytes);
            let blocks = chunk_len as u64 / block_size;
            let lba = (offset + done as u64) / block_size;
            if lba > u64::from(u32::MAX) || blocks > u16::MAX as u64 {
                return Err(AhciError::InvalidArgument);
            }
            let lba32 = lba as u32;
            let count16 = blocks as u16;
            let mut cdb = [0u8; 12];
            cdb[0] = atapi::READ_10;
            cdb[2] = (lba32 >> 24) as u8;
            cdb[3] = (lba32 >> 16) as u8;
            cdb[4] = (lba32 >> 8) as u8;
            cdb[5] = lba32 as u8;
            cdb[7] = (count16 >> 8) as u8;
            cdb[8] = count16 as u8;
            let mut prdt = [(0u64, 0u32); DATA_PAGES];
            let count = build_prdt(&mut prdt, data_phys, chunk_len);
            self.atapi_packet(&cdb, false, &prdt[..count])?;
            self.dma
                .read(DATA_OFFSET, &mut buf[done..done + chunk_len])?;
            done += chunk_len;
        }
        Ok(())
    }

    /// Write `data` at byte offset `offset` (512-byte aligned).
    pub fn write(&mut self, offset: u64, data: &[u8]) -> Result<(), AhciError> {
        if self.is_atapi() {
            return Err(AhciError::Unsupported);
        }
        if data.is_empty()
            || !offset.is_multiple_of(LOGICAL_SECTOR_SIZE as u64)
            || !data.len().is_multiple_of(LOGICAL_SECTOR_SIZE as usize)
        {
            return Err(AhciError::InvalidArgument);
        }
        let capacity = self
            .info
            .sectors
            .saturating_mul(u64::from(LOGICAL_SECTOR_SIZE));
        if offset
            .checked_add(data.len() as u64)
            .is_none_or(|end| end > capacity)
        {
            return Err(AhciError::InvalidArgument);
        }
        let mut done = 0usize;
        let data_phys = self.dma.phys().get() + DATA_OFFSET as u64;
        while done < data.len() {
            let chunk_len = (data.len() - done).min(MAX_CHUNK_BYTES);
            let sector_count = (chunk_len / LOGICAL_SECTOR_SIZE as usize) as u16;
            let lba = (offset + done as u64) / u64::from(LOGICAL_SECTOR_SIZE);
            let fis = build_h2d_fis(ata::WRITE_DMA_EXT, true, lba, sector_count, 0, 0);
            let mut prdt = [(0u64, 0u32); DATA_PAGES];
            let count = build_prdt(&mut prdt, data_phys, chunk_len);
            self.dma.write(DATA_OFFSET, &data[done..done + chunk_len])?;
            self.prepare_slot(&fis, true, &prdt[..count])?;
            self.submit_slot()?;
            done += chunk_len;
        }
        Ok(())
    }

    /// Flush the device write cache (`FLUSH CACHE EXT`).
    pub fn flush(&mut self) -> Result<(), AhciError> {
        if self.is_atapi() {
            return Ok(());
        }
        let fis = build_h2d_fis(ata::FLUSH_CACHE_EXT, false, 0, 0, 0, 0);
        self.prepare_slot(&fis, false, &[])?;
        self.submit_slot()
    }

    /// Current port interrupt status.
    pub fn port_is(&self) -> Result<u32, AhciError> {
        self.port_u32(port::IS)
    }

    /// Mask all port interrupts (polling mode).
    pub fn mask_interrupts(&mut self) -> Result<(), AhciError> {
        self.write_port_u32(port::IE, 0)
    }

    /// Recover from a failed command by stopping and restarting the engine.
    pub fn reset(&mut self) -> Result<(), AhciError> {
        self.stop_engine()?;
        self.bring_up()
    }
}

fn build_prdt(prdt: &mut [(u64, u32)], base: u64, length: usize) -> usize {
    let mut offset = 0usize;
    let mut count = 0usize;
    while offset < length && count < prdt.len() {
        let chunk = (length - offset).min(PAGE_SIZE);
        prdt[count] = (base + offset as u64, chunk as u32);
        count += 1;
        offset += chunk;
    }
    count
}

fn decode_ata_string(source: &[u8], out: &mut [u8]) {
    let bytes = out.len().min(source.len());
    let mut index = 0usize;
    while index + 1 < bytes {
        out[index] = source[index + 1];
        out[index + 1] = source[index];
        index += 2;
    }
    while index < out.len() {
        out[index] = source.get(index).copied().unwrap_or(b' ');
        index += 1;
    }
}
