use super::regs::*;
use super::*;
use core::cell::RefCell;
use core::mem::size_of;
use kernel_core::mem::PAGE_SIZE;
use kernel_core::mmio::MmioAccess;
use std::rc::Rc;

#[derive(Default, Debug)]
struct Log {
    opcode: Option<u8>,
    lba: u64,
    count: u16,
    write_byte: Option<u8>,
    commands: usize,
}

type SharedBuffer = Rc<RefCell<Vec<u8>>>;
type SharedLog = Rc<RefCell<Log>>;

struct MockDma {
    phys: u64,
    data: SharedBuffer,
}

impl AhciDma for MockDma {
    fn phys(&self) -> PhysAddr {
        PhysAddr::new(self.phys)
    }
    fn len(&self) -> usize {
        self.data.borrow().len()
    }
    fn read(&self, offset: usize, out: &mut [u8]) -> KernelResult<()> {
        let data = self.data.borrow();
        let slice = data
            .get(offset..offset + out.len())
            .ok_or(KernelError::InvalidArgument)?;
        out.copy_from_slice(slice);
        Ok(())
    }
    fn write(&mut self, offset: usize, data: &[u8]) -> KernelResult<()> {
        let mut buffer = self.data.borrow_mut();
        let target = buffer
            .get_mut(offset..offset + data.len())
            .ok_or(KernelError::InvalidArgument)?;
        target.copy_from_slice(data);
        Ok(())
    }
}

struct MockRegs {
    words: Vec<u32>,
    data: SharedBuffer,
    log: SharedLog,
    fail_next: bool,
    never_complete: bool,
    reset_requested: bool,
    atapi: bool,
}

impl MockRegs {
    fn new(active_mask: u32, data: SharedBuffer, log: SharedLog) -> Self {
        let size = port_base(MAX_PORTS - 1) + PORT_STRIDE as usize;
        let mut words = vec![0u32; size / 4];
        let mut set = |offset: usize, value: u32| words[offset / 4] = value;
        set(hba::CAP, 0x1f | cap::S64A);
        set(hba::VS, 0x0001_0000);
        set(hba::PI, 0x3);
        for port_number in 0..2u8 {
            let base = port_base(port_number);
            if active_mask & (1 << port_number) != 0 {
                set(base + port::SSTS, 0x103);
                set(base + port::SIG, SATA_SIGNATURE);
            }
        }
        Self {
            words,
            data,
            log,
            fail_next: false,
            never_complete: false,
            reset_requested: false,
            atapi: false,
        }
    }

    fn with_atapi(mut self, atapi: bool) -> Self {
        self.atapi = atapi;
        if atapi {
            for port_number in 0..2u8 {
                let base = port_base(port_number);
                if self.get(base + port::SSTS) & SSTS_DET_MASK == SSTS_DET_ESTABLISHED {
                    self.set(base + port::SIG, ATAPI_SIGNATURE);
                }
            }
        }
        self
    }

    fn get(&self, offset: usize) -> u32 {
        self.words[offset / 4]
    }

    fn set(&mut self, offset: usize, value: u32) {
        self.words[offset / 4] = value;
    }

    fn simulate_slot0(&mut self) {
        let data = self.data.borrow().clone();
        let table = CMD_TABLE_OFFSET;
        let opcode = data[table + 2];
        let lba = u64::from(data[table + 4])
            | (u64::from(data[table + 5]) << 8)
            | (u64::from(data[table + 6]) << 16)
            | (u64::from(data[table + 8]) << 24)
            | (u64::from(data[table + 9]) << 32)
            | (u64::from(data[table + 10]) << 40);
        let count = u16::from_le_bytes([data[table + 12], data[table + 13]]);
        {
            let mut log = self.log.borrow_mut();
            log.opcode = Some(opcode);
            log.lba = lba;
            log.count = count;
            log.commands += 1;
        }
        if self.fail_next {
            self.fail_next = false;
            self.set(port_base(0) + port::IS, is::TFES);
            self.set(port_base(0) + port::TFD, tfd::ERR);
            return;
        }
        let prdt = table + CMD_TABLE_HEADER_SIZE;
        let dba = u64::from(u32::from_le_bytes(data[prdt..prdt + 4].try_into().unwrap()))
            | (u64::from(u32::from_le_bytes(
                data[prdt + 4..prdt + 8].try_into().unwrap(),
            )) << 32);
        let data_offset = dba.saturating_sub(0x100000) as usize;
        let mut write_byte = None;
        {
            let mut buffer = self.data.borrow_mut();
            match opcode {
                ata::PACKET => {
                    let cdb = &data[table + atapi::ACMD_OFFSET..table + atapi::ACMD_OFFSET + 12];
                    {
                        let mut log = self.log.borrow_mut();
                        log.opcode = Some(cdb[0]);
                    }
                    match cdb[0] {
                        atapi::READ_CAPACITY_10 => {
                            let lba: u32 = 65_535;
                            buffer[data_offset..data_offset + 4]
                                .copy_from_slice(&lba.to_be_bytes());
                            buffer[data_offset + 4..data_offset + 8]
                                .copy_from_slice(&2048u32.to_be_bytes());
                        }
                        atapi::READ_10 => {
                            let lba = u32::from_be_bytes([cdb[2], cdb[3], cdb[4], cdb[5]]) as u64;
                            let blocks = u16::from_be_bytes([cdb[7], cdb[8]]) as usize;
                            let len = blocks * 2048;
                            for index in 0..len {
                                let sector = (index / 2048) as u64 + lba;
                                buffer[data_offset + index] = (sector & 0xff) as u8;
                            }
                        }
                        _ => {}
                    }
                }
                ata::IDENTIFY_DEVICE => {
                    let identify = build_identify(131_072);
                    buffer[data_offset..data_offset + 512].copy_from_slice(&identify);
                }
                ata::READ_DMA_EXT => {
                    let len = usize::from(count) * 512;
                    for index in 0..len {
                        let sector = (index / 512) as u64 + lba;
                        buffer[data_offset + index] = (sector & 0xff) as u8;
                    }
                }
                ata::WRITE_DMA_EXT => {
                    write_byte = Some(buffer[data_offset]);
                }
                ata::FLUSH_CACHE_EXT => {}
                _ => {}
            }
        }
        if let Some(byte) = write_byte {
            self.log.borrow_mut().write_byte = Some(byte);
        }
        self.set(port_base(0) + port::IS, is::DHRS);
        self.set(port_base(0) + port::TFD, 0);
    }
}

impl MmioAccess for MockRegs {
    fn len(&self) -> u64 {
        (self.words.len() * 4) as u64
    }
    fn read_u8(&self, offset: usize) -> KernelResult<u8> {
        Ok((self.get(offset & !3) >> ((offset & 3) * 8)) as u8)
    }
    fn read_u16(&self, offset: usize) -> KernelResult<u16> {
        Ok((self.get(offset & !3) >> 16) as u16)
    }
    fn read_u32(&self, offset: usize) -> KernelResult<u32> {
        if offset + 4 > self.words.len() * 4 || !offset.is_multiple_of(4) {
            return Err(KernelError::InvalidArgument);
        }
        Ok(self.get(offset))
    }
    fn read_u64(&self, offset: usize) -> KernelResult<u64> {
        Ok(u64::from(self.read_u32(offset)?) | (u64::from(self.read_u32(offset + 4)?) << 32))
    }
    fn read_slice(&self, offset: usize, out: &mut [u8]) -> KernelResult<()> {
        for (index, byte) in out.iter_mut().enumerate() {
            *byte = self.read_u8(offset + index)?;
        }
        Ok(())
    }
    fn write_u8(&mut self, _: usize, _: u8) -> KernelResult<()> {
        Err(KernelError::NotSupported)
    }
    fn write_u16(&mut self, _: usize, _: u16) -> KernelResult<()> {
        Err(KernelError::NotSupported)
    }
    fn write_u32(&mut self, offset: usize, value: u32) -> KernelResult<()> {
        if offset + 4 > self.words.len() * 4 || !offset.is_multiple_of(4) {
            return Err(KernelError::InvalidArgument);
        }
        if offset == hba::GHC || offset < hba::PI + 4 {
            self.set(offset, value);
            return Ok(());
        }
        let port_offset = offset - 0x100;
        let port_index = port_offset / PORT_STRIDE as usize;
        let register = port_offset % PORT_STRIDE as usize;
        if port_index == 0 && register == port::IS && value == 0xffff_ffff {
            self.set(offset, 0);
            return Ok(());
        }
        if port_index == 0 && register == port::SERR && value == 0xffff_ffff {
            self.set(offset, 0);
            return Ok(());
        }
        if port_index == 0 && register == port::SCTL {
            self.set(offset, value);
            if value & 0x0f == 1 {
                self.reset_requested = true;
            } else if value & 0x0f == 0 && self.reset_requested {
                self.reset_requested = false;
                self.set(port_base(0) + port::SSTS, 0x103);
                self.set(port_base(0) + port::TFD, 0);
            }
            return Ok(());
        }
        if port_index == 0 && register == port::CMD {
            let mut stored = value & !(cmd::FR | cmd::CR);
            if value & cmd::FRE != 0 {
                stored |= cmd::FR;
            }
            if value & cmd::ST != 0 {
                stored |= cmd::CR;
            }
            self.set(offset, stored);
            return Ok(());
        }
        if port_index == 0 && register == port::CI {
            if value & 1 != 0 {
                if self.never_complete {
                    self.set(offset, value);
                    return Ok(());
                }
                self.set(offset, 0);
                self.simulate_slot0();
            } else {
                self.set(offset, value);
            }
            return Ok(());
        }
        self.set(offset, value);
        Ok(())
    }
    fn write_u64(&mut self, offset: usize, value: u64) -> KernelResult<()> {
        self.write_u32(offset, value as u32)?;
        self.write_u32(offset + 4, (value >> 32) as u32)
    }
    fn write_slice(&mut self, _: usize, _: &[u8]) -> KernelResult<()> {
        Err(KernelError::NotSupported)
    }
}

fn encode_string(text: &str, bytes: &mut [u8]) {
    let chars: Vec<u8> = text.bytes().collect();
    let mut index = 0;
    while index + 1 < bytes.len() {
        bytes[index] = chars.get(index + 1).copied().unwrap_or(b' ');
        bytes[index + 1] = chars.get(index).copied().unwrap_or(b' ');
        index += 2;
    }
}

fn build_identify(sectors: u64) -> [u8; 512] {
    let mut bytes = [0u8; 512];
    let put_word = |bytes: &mut [u8; 512], index: usize, value: u16| {
        bytes[index * 2..index * 2 + 2].copy_from_slice(&value.to_le_bytes());
    };
    let mut serial = [0u8; 20];
    encode_string("QM00001", &mut serial);
    bytes[20..40].copy_from_slice(&serial);
    let mut firmware = [0u8; 8];
    encode_string("2.5+", &mut firmware);
    bytes[46..54].copy_from_slice(&firmware);
    let mut model = [0u8; 40];
    encode_string("QEMU HARDDISK", &mut model);
    bytes[54..94].copy_from_slice(&model);
    put_word(&mut bytes, 83, 1 << 10);
    put_word(&mut bytes, 100, (sectors & 0xffff) as u16);
    put_word(&mut bytes, 101, ((sectors >> 16) & 0xffff) as u16);
    put_word(&mut bytes, 102, ((sectors >> 32) & 0xffff) as u16);
    put_word(&mut bytes, 103, ((sectors >> 48) & 0xffff) as u16);
    put_word(&mut bytes, 117, 256);
    bytes
}

fn fixture(
    active_mask: u32,
) -> (
    SharedBuffer,
    SharedLog,
    Result<AhciController<MockRegs, MockDma>, AhciError>,
) {
    let data: SharedBuffer = Rc::new(RefCell::new(vec![0u8; AHCI_DMA_FRAMES * PAGE_SIZE]));
    let log: SharedLog = Rc::new(RefCell::new(Log::default()));
    let regs = MockRegs::new(active_mask, data.clone(), log.clone());
    let dma = MockDma {
        phys: 0x100000,
        data: data.clone(),
    };
    let controller = AhciController::start(regs, dma);
    (data, log, controller)
}

#[test]
fn identifies_first_sata_port() {
    let (_data, log, controller) = fixture(0b11);
    let controller = controller.unwrap();
    let info = controller.info();
    assert_eq!(info.port, 0);
    assert_eq!(info.port_mask, 0x3);
    assert_eq!(info.signature, SATA_SIGNATURE);
    assert_eq!(info.version, 0x0001_0000);
    assert_eq!(info.command_slots, 32);
    assert!(info.lba48);
    assert_eq!(info.sectors, 131_072);
    assert_eq!(info.sector_size, 512);
    assert_eq!(info.capacity_sectors(), 131_072);
    assert_eq!(info.model_str(), Some("QEMU HARDDISK"));
    assert_eq!(info.serial_str(), Some("QM00001"));
    assert_eq!(info.firmware_str(), Some("2.5+"));
    assert_eq!(log.borrow().opcode, Some(ata::IDENTIFY_DEVICE));
    assert_eq!(log.borrow().commands, 1);
    assert_eq!(controller.port_is().unwrap(), 0);
    // Port 0 command engine was started with FRE/ST.
    let command = controller.regs().get(port_base(0) + port::CMD);
    assert_ne!(command & cmd::ST, 0);
    assert_ne!(command & cmd::FRE, 0);
}

#[test]
fn port_mask_with_devices_skips_empty_ports() {
    let data: SharedBuffer = Rc::new(RefCell::new(vec![0u8; 0x1000]));
    let log: SharedLog = Rc::new(RefCell::new(Log::default()));
    let regs = MockRegs::new(0b01, data, log);
    assert_eq!(port_mask_with_devices(&regs).unwrap(), 0b01);
    let regs = MockRegs::new(
        0,
        Rc::new(RefCell::new(vec![0u8; 0x1000])),
        Rc::new(RefCell::new(Log::default())),
    );
    assert_eq!(port_mask_with_devices(&regs).unwrap(), 0);
}

#[test]
fn reads_writes_and_flushes() {
    let (_data, log, controller) = fixture(0b01);
    let mut controller = controller.unwrap();

    let mut buffer = vec![0u8; 1024];
    controller.read(4 * 512, &mut buffer).unwrap();
    assert_eq!(buffer[0], 4);
    assert_eq!(buffer[512], 5);
    assert_eq!(log.borrow().opcode, Some(ata::READ_DMA_EXT));
    assert_eq!(log.borrow().lba, 4);
    assert_eq!(log.borrow().count, 2);

    controller.write(8 * 512, &[0xab; 1024]).unwrap();
    let log_ref = log.borrow();
    assert_eq!(log_ref.opcode, Some(ata::WRITE_DMA_EXT));
    assert_eq!(log_ref.lba, 8);
    assert_eq!(log_ref.count, 2);
    assert_eq!(log_ref.write_byte, Some(0xab));
    drop(log_ref);

    controller.flush().unwrap();
    assert_eq!(log.borrow().opcode, Some(ata::FLUSH_CACHE_EXT));
    assert_eq!(log.borrow().count, 0);
}

#[test]
fn chunks_reads_larger_than_data_window() {
    let (_data, log, controller) = fixture(0b01);
    let mut controller = controller.unwrap();
    let mut buffer = vec![0u8; MAX_CHUNK_BYTES + 512];
    controller.read(0, &mut buffer).unwrap();
    assert_eq!(log.borrow().commands, 3);
    assert_eq!(buffer[0], 0);
    assert_eq!(buffer[MAX_CHUNK_BYTES], 128);
}

#[test]
fn rejects_unaligned_and_out_of_range_requests() {
    let (_data, _log, controller) = fixture(0b01);
    let mut controller = controller.unwrap();
    let mut buffer = [0u8; 512];
    assert_eq!(
        controller.read(1, &mut buffer),
        Err(AhciError::InvalidArgument)
    );
    assert_eq!(
        controller.read(0, &mut buffer[..511]),
        Err(AhciError::InvalidArgument)
    );
    assert_eq!(
        controller.read(131_072 * 512, &mut buffer),
        Err(AhciError::InvalidArgument)
    );
    assert_eq!(controller.write(0, &[]), Err(AhciError::InvalidArgument));
}

#[test]
fn reports_device_errors_and_timeouts() {
    let data: SharedBuffer = Rc::new(RefCell::new(vec![0u8; AHCI_DMA_FRAMES * PAGE_SIZE]));
    let log: SharedLog = Rc::new(RefCell::new(Log::default()));
    let mut regs = MockRegs::new(0b01, data.clone(), log.clone());
    regs.fail_next = true;
    let dma = MockDma {
        phys: 0x100000,
        data: data.clone(),
    };
    let error = AhciController::start(regs, dma).err().unwrap();
    assert!(
        matches!(error, AhciError::DeviceError { is, tfd } if is & is::TFES != 0 && tfd & tfd::ERR != 0)
    );

    let data: SharedBuffer = Rc::new(RefCell::new(vec![0u8; AHCI_DMA_FRAMES * PAGE_SIZE]));
    let log: SharedLog = Rc::new(RefCell::new(Log::default()));
    let mut regs = MockRegs::new(0b01, data.clone(), log);
    regs.never_complete = true;
    let dma = MockDma {
        phys: 0x100000,
        data,
    };
    // Identify will time out after the small poll budget.
    let error = AhciController::start_with_poll_limit(regs, dma, 8)
        .err()
        .unwrap();
    assert_eq!(error, AhciError::Timeout);
}

#[test]
fn resets_a_port_whose_phy_is_not_established() {
    let data: SharedBuffer = Rc::new(RefCell::new(vec![0u8; AHCI_DMA_FRAMES * PAGE_SIZE]));
    let log: SharedLog = Rc::new(RefCell::new(Log::default()));
    let mut regs = MockRegs::new(0b01, data.clone(), log.clone());
    regs.set(port_base(0) + port::SSTS, 0);
    let dma = MockDma {
        phys: 0x100000,
        data,
    };
    let controller = AhciController::start_port(regs, dma, 0).unwrap();
    assert_eq!(controller.info().model_str(), Some("QEMU HARDDISK"));
    assert_eq!(log.borrow().opcode, Some(ata::IDENTIFY_DEVICE));
}

#[test]
fn no_active_port_and_bad_geometry_are_rejected() {
    let data: SharedBuffer = Rc::new(RefCell::new(vec![0u8; AHCI_DMA_FRAMES * PAGE_SIZE]));
    let log: SharedLog = Rc::new(RefCell::new(Log::default()));
    let regs = MockRegs::new(0, data.clone(), log);
    let dma = MockDma {
        phys: 0x100000,
        data,
    };
    assert_eq!(
        AhciController::start(regs, dma).err(),
        Some(AhciError::NoPort)
    );

    // Unaligned DMA physical base.
    let data: SharedBuffer = Rc::new(RefCell::new(vec![0u8; AHCI_DMA_FRAMES * PAGE_SIZE]));
    let log: SharedLog = Rc::new(RefCell::new(Log::default()));
    let regs = MockRegs::new(0b01, data.clone(), log);
    let dma = MockDma {
        phys: 0x100001,
        data,
    };
    assert_eq!(
        AhciController::start(regs, dma).err(),
        Some(AhciError::InvalidArgument)
    );
}

#[test]
fn layout_constants_and_fis_encoding() {
    assert_eq!(size_of::<[u32; 8]>(), CMD_HEADER_SIZE);
    assert_eq!(size_of::<[u32; 4]>(), PRDT_ENTRY_SIZE);
    assert_eq!(AHCI_DMA_FRAMES, 18);
    const {
        assert!(MAX_PRDT_ENTRIES > DATA_PAGES);
    }
    let fis = build_h2d_fis(ata::READ_DMA_EXT, false, 0x1234_5678_9abc, 8, 0, 0);
    assert_eq!(fis[0], 0x27);
    assert_eq!(fis[1], 0x80);
    assert_eq!(fis[2], ata::READ_DMA_EXT);
    assert_eq!(fis[4], 0xbc);
    assert_eq!(fis[5], 0x9a);
    assert_eq!(fis[6], 0x78);
    assert_eq!(fis[7], ata::DEVICE_LBA);
    assert_eq!(fis[8], 0x56);
    assert_eq!(fis[9], 0x34);
    assert_eq!(fis[10], 0x12);
    assert_eq!(fis[12], 8);
    assert_eq!(fis[13], 0);
    let write = build_h2d_fis(ata::WRITE_DMA_EXT, true, 0, 1, 0, 0);
    assert_eq!(write[1], 0x80);
    let header = encode_cmd_header(H2D_FIS_DWORDS, true, 2, 0x1_0000_2000);
    assert_eq!(header[0] & 0x1f, 5);
    assert_ne!(header[0] & header::WRITE, 0);
    assert_eq!(header[0] >> 16, 2);
    assert_eq!(header[2], 0x0000_2000);
    assert_eq!(header[3], 1);
    let prdt = encode_prdt_entry(0x1_0000_4000, 4096);
    assert_eq!(prdt[0], 0x0000_4000);
    assert_eq!(prdt[1], 1);
    assert_eq!(prdt[3] & PRDT_DBC_MASK, 4095);
    assert_ne!(prdt[3] & PRDT_INTERRUPT, 0);
    assert_eq!(port_base(0), 0x100);
    assert_eq!(port_base(1), 0x180);
}

#[test]
fn identifies_atapi_cd_and_reads_blocks() {
    let data: SharedBuffer = Rc::new(RefCell::new(vec![0u8; AHCI_DMA_FRAMES * PAGE_SIZE]));
    let log: SharedLog = Rc::new(RefCell::new(Log::default()));
    let regs = MockRegs::new(0b01, data.clone(), log.clone()).with_atapi(true);
    let dma = MockDma {
        phys: 0x100000,
        data: data.clone(),
    };
    let mut controller = AhciController::start_atapi(regs, dma).unwrap();
    assert!(controller.is_atapi());
    assert_eq!(controller.info().signature, ATAPI_SIGNATURE);
    assert_eq!(controller.info().sectors, 65_536);
    assert_eq!(controller.info().sector_size, 2048);
    assert_eq!(log.borrow().opcode, Some(atapi::READ_CAPACITY_10));

    let mut buffer = vec![0u8; 4096];
    controller.read(2048, &mut buffer).unwrap();
    assert_eq!(log.borrow().opcode, Some(atapi::READ_10));
    assert_eq!(buffer[0], 1);
    assert_eq!(buffer[2048], 2);
    assert_eq!(
        controller.read(1, &mut buffer),
        Err(AhciError::InvalidArgument)
    );
    assert_eq!(
        controller.write(0, &[0u8; 2048]),
        Err(AhciError::Unsupported)
    );
    assert!(controller.flush().is_ok());
}

#[test]
fn atapi_port_mask_is_separate_from_sata() {
    let data: SharedBuffer = Rc::new(RefCell::new(vec![0u8; 0x1000]));
    let log: SharedLog = Rc::new(RefCell::new(Log::default()));
    let regs = MockRegs::new(0b11, data, log).with_atapi(true);
    assert_eq!(port_mask_with_devices(&regs).unwrap(), 0);
    assert_eq!(port_mask_with_atapi(&regs).unwrap(), 0b11);
}
