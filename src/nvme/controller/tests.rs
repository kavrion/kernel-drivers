//! Host tests for the NVMe controller.
//!
//! The tests replace BAR0 with a `MmioRegion::test_buffer` and the queues/data
//! window with in-memory DMA. Completions are preloaded by the test, so command
//! encoding, PRP construction, doorbells and completion decoding are all
//! exercised without a device.

use core::sync::atomic::{AtomicU64, Ordering};

use super::*;
use crate::nvme::{SubmissionQueue, status_code};
use crate::pci::test_support::FakePciConfig;
use crate::pci::{CAP_ID_MSIX, CAPABILITY_POINTER, STATUS_CAPABILITY_LIST, STATUS_REGISTER};
use kernel_core::mmio::{MmioAccess, MmioRegion};

/// Heap-backed DMA region with a fixed physical base.
struct MockDma {
    phys: u64,
    data: std::vec::Vec<u8>,
}

impl MockDma {
    fn new(phys: u64, len: usize) -> Self {
        Self {
            phys,
            data: std::vec![0u8; len],
        }
    }
}

impl NvmeDma for MockDma {
    fn phys(&self) -> PhysAddr {
        PhysAddr::new(self.phys)
    }

    fn len(&self) -> usize {
        self.data.len()
    }

    fn read(&self, offset: usize, out: &mut [u8]) -> KernelResult<()> {
        let end = offset
            .checked_add(out.len())
            .ok_or(KernelError::InvalidArgument)?;
        let source = self
            .data
            .get(offset..end)
            .ok_or(KernelError::InvalidArgument)?;
        out.copy_from_slice(source);
        Ok(())
    }

    fn write(&mut self, offset: usize, data: &[u8]) -> KernelResult<()> {
        let end = offset
            .checked_add(data.len())
            .ok_or(KernelError::InvalidArgument)?;
        let target = self
            .data
            .get_mut(offset..end)
            .ok_or(KernelError::InvalidArgument)?;
        target.copy_from_slice(data);
        Ok(())
    }
}

/// I/O DMA region that returns a stale completion for the first `publish_after`
/// polls, then the expected one, emulating a poll racing the device's DMA store.
struct IntermittentDma {
    phys: u64,
    data: std::cell::RefCell<std::vec::Vec<u8>>,
    stale: [u8; 16],
    fresh: [u8; 16],
    polls: std::cell::Cell<u32>,
    publish_after: u32,
}

impl IntermittentDma {
    fn new(phys: u64, len: usize, stale: [u8; 16], fresh: [u8; 16], publish_after: u32) -> Self {
        Self {
            phys,
            data: std::cell::RefCell::new(std::vec![0u8; len]),
            stale,
            fresh,
            polls: std::cell::Cell::new(0),
            publish_after,
        }
    }
}

impl NvmeDma for IntermittentDma {
    fn phys(&self) -> PhysAddr {
        PhysAddr::new(self.phys)
    }

    fn len(&self) -> usize {
        self.data.borrow().len()
    }

    fn read(&self, offset: usize, out: &mut [u8]) -> KernelResult<()> {
        let end = offset
            .checked_add(out.len())
            .ok_or(KernelError::InvalidArgument)?;
        if offset == PAGE && out.len() == 16 {
            let polls = self.polls.get();
            self.polls.set(polls + 1);
            if polls < self.publish_after {
                out.copy_from_slice(&self.stale);
            } else {
                out.copy_from_slice(&self.fresh);
            }
            return Ok(());
        }
        let data = self.data.borrow();
        let source = data.get(offset..end).ok_or(KernelError::InvalidArgument)?;
        out.copy_from_slice(source);
        Ok(())
    }

    fn write(&mut self, offset: usize, data: &[u8]) -> KernelResult<()> {
        let end = offset
            .checked_add(data.len())
            .ok_or(KernelError::InvalidArgument)?;
        let target = self
            .data
            .get_mut()
            .get_mut(offset..end)
            .ok_or(KernelError::InvalidArgument)?;
        target.copy_from_slice(data);
        Ok(())
    }
}

/// Register window that models `CSTS.RDY` following `CC.EN`.
///
/// The controller constructor polls `CSTS` after writing `CC`, so a flat test
/// buffer would time out. Everything else is plain little-endian storage.
struct MockRegs {
    bytes: std::vec::Vec<u8>,
}

impl MockRegs {
    fn new() -> Self {
        let mut bytes = std::vec![0u8; 0x4000];
        // CAP: MQES = 0xffff, DSTRD = 0, MPSMIN = 0.
        bytes[..8].copy_from_slice(&0xffffu64.to_le_bytes());
        Self { bytes }
    }

    fn slice(&self, offset: usize, len: usize) -> KernelResult<&[u8]> {
        let end = offset
            .checked_add(len)
            .ok_or(KernelError::InvalidArgument)?;
        self.bytes
            .get(offset..end)
            .ok_or(KernelError::InvalidArgument)
    }

    fn slice_mut(&mut self, offset: usize, len: usize) -> KernelResult<&mut [u8]> {
        let end = offset
            .checked_add(len)
            .ok_or(KernelError::InvalidArgument)?;
        self.bytes
            .get_mut(offset..end)
            .ok_or(KernelError::InvalidArgument)
    }

    fn read_word(&self, offset: usize, width: usize) -> KernelResult<u64> {
        let mut word = [0u8; 8];
        word[..width].copy_from_slice(self.slice(offset, width)?);
        Ok(u64::from_le_bytes(word))
    }

    fn write_word(&mut self, offset: usize, width: usize, value: u64) -> KernelResult<()> {
        self.slice_mut(offset, width)?
            .copy_from_slice(&value.to_le_bytes()[..width]);
        if offset == super::reg::CC {
            // QEMU sets RDY before the driver reads it back; mirror that.
            let rdy = u32::from(value as u32 & CC_EN != 0);
            self.write_word(super::reg::CSTS, 4, u64::from(rdy))?;
        }
        Ok(())
    }
}

impl MmioAccess for MockRegs {
    fn len(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn read_u8(&self, offset: usize) -> KernelResult<u8> {
        Ok(self.slice(offset, 1)?[0])
    }

    fn read_u16(&self, offset: usize) -> KernelResult<u16> {
        Ok(self.read_word(offset, 2)? as u16)
    }

    fn read_u32(&self, offset: usize) -> KernelResult<u32> {
        Ok(self.read_word(offset, 4)? as u32)
    }

    fn read_u64(&self, offset: usize) -> KernelResult<u64> {
        self.read_word(offset, 8)
    }

    fn read_slice(&self, offset: usize, out: &mut [u8]) -> KernelResult<()> {
        out.copy_from_slice(self.slice(offset, out.len())?);
        Ok(())
    }

    fn write_u8(&mut self, offset: usize, value: u8) -> KernelResult<()> {
        self.slice_mut(offset, 1)?.copy_from_slice(&[value]);
        Ok(())
    }

    fn write_u16(&mut self, offset: usize, value: u16) -> KernelResult<()> {
        self.write_word(offset, 2, u64::from(value))
    }

    fn write_u32(&mut self, offset: usize, value: u32) -> KernelResult<()> {
        self.write_word(offset, 4, u64::from(value))
    }

    fn write_u64(&mut self, offset: usize, value: u64) -> KernelResult<()> {
        self.write_word(offset, 8, value)
    }

    fn write_slice(&mut self, offset: usize, data: &[u8]) -> KernelResult<()> {
        self.slice_mut(offset, data.len())?.copy_from_slice(data);
        Ok(())
    }
}

/// Unique physical base per test: `MmioRegion` claims are process-global.
static NEXT_MMIO: AtomicU64 = AtomicU64::new(0x1000);

const ADMIN_PHYS: u64 = 0x10_0000;
const IO_PHYS: u64 = 0x20_0000;
const DATA_PHYS: u64 = 0x30_0000;
const TEST_BLOCKS: u64 = 32_768;

/// Admin region with four successful completions preloaded (identify x2 and
/// the two CREATE_IO_QUEUE commands).
fn start_admin() -> MockDma {
    let mut admin = MockDma::new(ADMIN_PHYS, 2 * PAGE);
    for id in 1..=4 {
        push_success(&mut admin, usize::from(id - 1), id);
    }
    admin
}

/// Identify payload shared by controller and namespace queries.
fn start_data() -> MockDma {
    let mut data = MockDma::new(DATA_PHYS, (DATA_PAGES + 1) * PAGE);
    data.write(0, &TEST_BLOCKS.to_le_bytes()).expect("nsze");
    data.write(4, b"TESTSERIAL0000000000").expect("serial");
    data.write(24, b"Test NVMe controller model 0000000000000")
        .expect("model");
    data.write(64, b"1.0.0000").expect("firmware");
    data.write(25, &[3]).expect("nlbaf");
    data.write(26, &[0]).expect("flbas");
    data.write(128 + 2, &[9]).expect("lbads");
    data
}

fn admin_commands(controller: &NvmeController<MockRegs, MockDma>) -> &[u8] {
    &controller.admin.data
}

fn assert_no_queue_deletes(commands: &[u8]) {
    for slot in 0..4 {
        let opcode = commands[slot * 64];
        assert_ne!(opcode, admin_opcode::DELETE_IO_SQ, "slot {slot}");
        assert_ne!(opcode, admin_opcode::DELETE_IO_CQ, "slot {slot}");
    }
}

fn test_controller(poll_limit: u32) -> NvmeController<MmioRegion, MockDma> {
    test_controller_with_dma(
        MockDma::new(ADMIN_PHYS, 2 * PAGE),
        MockDma::new(IO_PHYS, 2 * PAGE),
        MockDma::new(DATA_PHYS, (DATA_PAGES + 1) * PAGE),
        poll_limit,
    )
}

fn test_controller_with_dma<D: NvmeDma>(
    admin: D,
    io: D,
    data: D,
    poll_limit: u32,
) -> NvmeController<MmioRegion, D> {
    let mmio_phys = NEXT_MMIO.fetch_add(0x4000, Ordering::Relaxed);
    let regs = MmioRegion::test_buffer(PhysAddr::new(mmio_phys), 0x4000).expect("test MMIO");
    let admin_phys = admin.phys();
    let io_phys = io.phys();
    NvmeController {
        regs,
        admin,
        io,
        data,
        admin_sq: SubmissionQueue::new(ADMIN_QUEUE_ID, ADMIN_QUEUE_DEPTH, admin_phys)
            .expect("admin SQ"),
        admin_cq: CompletionQueue::new(
            ADMIN_QUEUE_ID,
            ADMIN_QUEUE_DEPTH,
            PhysAddr::new(admin_phys.get() + PAGE as u64),
        )
        .expect("admin CQ"),
        io_sq: SubmissionQueue::new(IO_QUEUE_ID, IO_QUEUE_DEPTH, io_phys).expect("I/O SQ"),
        io_cq: CompletionQueue::new(
            IO_QUEUE_ID,
            IO_QUEUE_DEPTH,
            PhysAddr::new(io_phys.get() + PAGE as u64),
        )
        .expect("I/O CQ"),
        doorbell_stride: 0,
        next_command_id: 1,
        info: NvmeInfo {
            serial: *b"TESTSERIAL0000000000",
            model: *b"Test NVMe controller model 0000000000000",
            firmware: *b"1.0.0000",
            nsid: NAMESPACE_ID,
            block_size: LOGICAL_BLOCK_SIZE,
            blocks: TEST_BLOCKS,
        },
        poll_limit,
        msix_active: false,
        msix_error: None,
    }
}

/// Preload one successful completion in an I/O completion slot.
fn push_success(dma: &mut MockDma, slot: usize, command_id: u16) {
    let completion = Completion {
        result: 0,
        reserved: 0,
        sq_head: 0,
        sq_id: IO_QUEUE_ID,
        command_id,
        status: (status_code::SUCCESS << 1) | 1,
    };
    dma.write(
        PAGE + slot * size_of::<Completion>(),
        &encode_completion(&completion),
    )
    .expect("completion write");
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("u32 slice"))
}

#[test]
fn command_encoding_matches_the_abi_layout() {
    let mut command = NvmeCommand::new(io_opcode::WRITE);
    command.command_id = 0x1234;
    command.nsid = 1;
    command.prp1 = 0x1122_3344_5566_7788;
    command.prp2 = 0x99aa_bbcc_ddee_ff00;
    command.cdw10 = 0x0102_0304;
    command.cdw12 = 0x0a0b_0c0d;
    let bytes = encode_command(&command);
    assert_eq!(bytes[0], io_opcode::WRITE);
    assert_eq!(u16::from_le_bytes([bytes[2], bytes[3]]), 0x1234);
    assert_eq!(u32_at(&bytes, 4), 1);
    assert_eq!(
        u64::from_le_bytes(bytes[24..32].try_into().expect("prp1")),
        0x1122_3344_5566_7788
    );
    assert_eq!(
        u64::from_le_bytes(bytes[32..40].try_into().expect("prp2")),
        0x99aa_bbcc_ddee_ff00
    );
    assert_eq!(u32_at(&bytes, 40), 0x0102_0304);
    assert_eq!(u32_at(&bytes, 48), 0x0a0b_0c0d);
}

#[test]
fn completion_codec_roundtrips_status_bits() {
    let completion = Completion {
        result: 7,
        reserved: 0,
        sq_head: 3,
        sq_id: IO_QUEUE_ID,
        command_id: 42,
        status: (status_code::INTERNAL_ERROR << 1) | 1,
    };
    let decoded = decode_completion(&encode_completion(&completion));
    assert_eq!(decoded, completion);
    assert!(decoded.status().phase());
    assert_eq!(decoded.status().code(), status_code::INTERNAL_ERROR);
    assert!(!decoded.is_success());
}

#[test]
fn prps_cover_one_two_and_many_pages() {
    let mut controller = test_controller(64);
    let base = controller.data.phys().get();

    assert_eq!(controller.prepare_prps(PAGE).expect("one page"), (base, 0));
    assert_eq!(
        controller.prepare_prps(2 * PAGE).expect("two pages"),
        (base, base + PAGE as u64)
    );

    let (prp1, prp2) = controller.prepare_prps(3 * PAGE).expect("PRP list");
    assert_eq!(prp1, base);
    assert_eq!(prp2, base + (DATA_PAGES * PAGE) as u64);
    let list = &controller.data.data[DATA_PAGES * PAGE..];
    assert_eq!(
        u64::from_le_bytes(list[0..8].try_into().expect("entry 0")),
        base + PAGE as u64
    );
    assert_eq!(
        u64::from_le_bytes(list[8..16].try_into().expect("entry 1")),
        base + 2 * PAGE as u64
    );
}

#[test]
fn read_builds_a_read_command_and_copies_the_payload() {
    let mut controller = test_controller(1024);
    let payload = [0x5au8; LOGICAL_BLOCK_SIZE as usize];
    controller.data.write(0, &payload).expect("payload");
    push_success(&mut controller.io, 0, 1);

    let mut out = [0u8; LOGICAL_BLOCK_SIZE as usize];
    controller
        .read(2 * u64::from(LOGICAL_BLOCK_SIZE), &mut out)
        .expect("read");

    assert_eq!(out, payload);
    let command = &controller.io.data[..64];
    assert_eq!(command[0], io_opcode::READ);
    assert_eq!(u32_at(command, 4), NAMESPACE_ID);
    assert_eq!(u32_at(command, 40), 2);
    assert_eq!(u32_at(command, 48), 0);
    assert_eq!(
        u64::from_le_bytes(command[24..32].try_into().expect("prp1")),
        controller.data.phys().get()
    );
    let doorbells = controller.regs.test_bytes();
    assert_eq!(u32_at(doorbells, 0x1008), 1, "I/O SQ doorbell");
    assert_eq!(u32_at(doorbells, 0x100c), 1, "I/O CQ head doorbell");
}

#[test]
fn write_and_flush_use_the_io_queue() {
    let mut controller = test_controller(1024);
    let payload = [0xa5u8; 2 * LOGICAL_BLOCK_SIZE as usize];
    push_success(&mut controller.io, 0, 1);
    controller
        .write(u64::from(LOGICAL_BLOCK_SIZE), &payload)
        .expect("write");
    let command = &controller.io.data[..64];
    assert_eq!(command[0], io_opcode::WRITE);
    assert_eq!(u32_at(command, 40), 1);
    assert_eq!(u32_at(command, 48), 1, "two blocks use NLB = 1");
    assert_eq!(&controller.data.data[..payload.len()], &payload);

    push_success(&mut controller.io, 1, 2);
    controller.flush().expect("flush");
    let command = &controller.io.data[64..128];
    assert_eq!(command[0], io_opcode::FLUSH);
    assert_eq!(u32_at(command, 4), NAMESPACE_ID);
    assert_eq!(
        u64::from_le_bytes(command[24..32].try_into().expect("prp1")),
        0
    );
}

#[test]
fn missing_completion_times_out_without_panicking() {
    let mut controller = test_controller(8);
    let mut out = [0u8; LOGICAL_BLOCK_SIZE as usize];
    assert_eq!(controller.read(0, &mut out), Err(NvmeError::Timeout));
}

#[test]
fn range_and_alignment_validation_rejects_bad_requests() {
    let mut controller = test_controller(64);
    let mut out = [0u8; 512];
    assert_eq!(controller.read(0, &mut []), Err(NvmeError::InvalidArgument));
    assert_eq!(
        controller.read(1, &mut out),
        Err(NvmeError::InvalidArgument)
    );
    assert_eq!(
        controller.read(0, &mut [0u8; 513]),
        Err(NvmeError::InvalidArgument)
    );
    assert_eq!(
        controller.read(u64::MAX - 511, &mut out),
        Err(NvmeError::InvalidArgument)
    );
    let too_large = std::vec![0u8; MAX_IO_BYTES + LOGICAL_BLOCK_SIZE as usize];
    assert_eq!(
        controller.write(0, &too_large),
        Err(NvmeError::InvalidArgument)
    );
    assert_eq!(
        controller.write(controller.info.blocks * u64::from(LOGICAL_BLOCK_SIZE), &out),
        Err(NvmeError::InvalidArgument)
    );
}

#[test]
fn identify_text_and_capacity_are_reported() {
    let controller = test_controller(64);
    assert_eq!(controller.info().serial_str(), Some("TESTSERIAL0000000000"));
    assert_eq!(
        controller.info().model_str(),
        Some("Test NVMe controller model 0000000000000")
    );
    assert_eq!(controller.info().firmware_str(), Some("1.0.0000"));
    assert_eq!(
        controller.info().capacity_sectors(),
        32_768 * u64::from(LOGICAL_BLOCK_SIZE / 512)
    );
}

#[test]
fn error_mapping_is_typed() {
    assert_eq!(KernelError::from(NvmeError::Timeout), KernelError::Timeout);
    assert_eq!(KernelError::from(NvmeError::QueueFull), KernelError::Busy);
    assert_eq!(
        KernelError::from(NvmeError::NoNamespace),
        KernelError::NotFound
    );
    assert_eq!(
        KernelError::from(NvmeError::Completion {
            command_id: 1,
            opcode: io_opcode::READ,
            status: status_code::INTERNAL_ERROR,
        }),
        KernelError::Io
    );
    assert_eq!(
        NvmeError::from(KernelError::NoMemory),
        NvmeError::Kernel(KernelError::NoMemory)
    );
}

const MSIX_CAP: u16 = 0x60;
const MSIX_TABLE: u32 = 0x2000;
const MSIX_PBA: u32 = 0x3000;
const MSIX_VECTOR: u8 = 0x51;
const MSIX_APIC_ID: u8 = 0x20;

fn msix_config(vectors: u16, table_bar: u32) -> FakePciConfig {
    let mut config = FakePciConfig::new();
    config.poke16(STATUS_REGISTER, STATUS_CAPABILITY_LIST);
    config.poke8(CAPABILITY_POINTER, MSIX_CAP as u8);
    config.set_capability(MSIX_CAP, CAP_ID_MSIX, 0);
    config.poke16(MSIX_CAP + 2, vectors - 1);
    config.poke32(MSIX_CAP + 4, MSIX_TABLE | table_bar);
    config.poke32(MSIX_CAP + 8, MSIX_PBA | table_bar);
    config
}

fn msix_bars(table_base: u64, table_bar: usize) -> [Bar; 6] {
    let mut bars = [Bar::None; 6];
    bars[table_bar] = Bar::memory(PhysAddr::new(table_base), 0x4000, false).expect("table BAR");
    bars
}

fn preload_admin(controller: &mut NvmeController<MmioRegion, MockDma>, count: u16) {
    for id in 1..=count {
        push_success(&mut controller.admin, usize::from(id - 1), id);
    }
}

#[test]
fn msix_programs_entry_zero_and_arms_io_interrupts() {
    use crate::pci::msix::{MSIX_CONTROL_ENABLE, MSIX_MESSAGE_CONTROL};

    let mut controller = test_controller(4096);
    let mut config = msix_config(4, 0);
    let address = PciAddress::new(0, 0, 0).expect("address");
    preload_admin(&mut controller, 4);

    let vectors = controller
        .enable_msix(
            &mut config,
            address,
            &msix_bars(0x4000_0000, 0),
            MSIX_APIC_ID,
            MSIX_VECTOR,
        )
        .expect("enable MSI-X");
    assert_eq!(vectors, 4);
    assert!(controller.msix_active());
    // The flat test buffer does not model INTMC clearing INTMS: both writes
    // are visible as all-ones dwords in their own registers.
    assert_eq!(controller.interrupt_cause().expect("INTMS"), u32::MAX);

    let regs = controller.regs.test_bytes();
    assert_eq!(
        u32_at(regs, MSIX_TABLE as usize),
        0xfee2_0000,
        "message address"
    );
    assert_eq!(u32_at(regs, MSIX_TABLE as usize + 4), 0, "address high");
    assert_eq!(
        u32_at(regs, MSIX_TABLE as usize + 8),
        u32::from(MSIX_VECTOR),
        "message data"
    );
    assert_eq!(u32_at(regs, MSIX_TABLE as usize + 12), 0, "unmasked entry");
    assert_eq!(u32_at(regs, 0x10), u32::MAX, "INTMC unmasks every vector");

    let control = config
        .read16(address, MSIX_CAP + MSIX_MESSAGE_CONTROL)
        .expect("message control");
    assert_eq!(control & MSIX_CONTROL_ENABLE, MSIX_CONTROL_ENABLE);
    assert_eq!(control & 0x07ff, 3, "table size preserved");

    let admin = &controller.admin.data;
    assert_eq!(admin[0], admin_opcode::DELETE_IO_SQ);
    assert_eq!(admin[64], admin_opcode::DELETE_IO_CQ);
    assert_eq!(admin[128], admin_opcode::CREATE_IO_CQ);
    assert_eq!(admin[192], admin_opcode::CREATE_IO_SQ);
    assert_eq!(
        u32_at(admin, 128 + 44) & (1 << 1),
        1 << 1,
        "Create I/O CQ sets IEN"
    );
}

#[test]
fn msix_without_capability_leaves_polling_active() {
    let mut controller = test_controller(64);
    let mut config = FakePciConfig::new();
    let address = PciAddress::new(0, 0, 0).expect("address");

    assert_eq!(
        controller.enable_msix(
            &mut config,
            address,
            &msix_bars(0x4000_0000, 0),
            MSIX_APIC_ID,
            MSIX_VECTOR
        ),
        Err(NvmeError::NotSupported)
    );
    assert!(!controller.msix_active());
}

#[test]
fn msix_table_outside_bar0_uses_the_mapped_window() {
    use crate::pci::msix::{MSIX_CONTROL_ENABLE, MSIX_MESSAGE_CONTROL};

    let mut controller = test_controller(4096);
    let mut config = msix_config(2, 3);
    let address = PciAddress::new(0, 0, 0).expect("address");
    preload_admin(&mut controller, 4);

    assert_eq!(
        controller.enable_msix(
            &mut config,
            address,
            &msix_bars(0x4000_0000, 3),
            MSIX_APIC_ID,
            MSIX_VECTOR
        ),
        Err(NvmeError::NotSupported)
    );

    let window_phys = NEXT_MMIO.fetch_add(0x4000, Ordering::Relaxed);
    let mut window = MmioRegion::test_buffer(PhysAddr::new(window_phys), 0x4000).expect("window");
    let vectors = controller
        .enable_msix_with_table(
            &mut config,
            address,
            &msix_bars(0x4000_0000, 3),
            &mut window,
            MSIX_APIC_ID,
            MSIX_VECTOR,
        )
        .expect("enable MSI-X with window");
    assert_eq!(vectors, 2);
    assert!(controller.msix_active());
    assert_eq!(
        u32_at(window.test_bytes(), MSIX_TABLE as usize),
        0xfee2_0000
    );
    let control = config
        .read16(address, MSIX_CAP + MSIX_MESSAGE_CONTROL)
        .expect("message control");
    assert_eq!(control & MSIX_CONTROL_ENABLE, MSIX_CONTROL_ENABLE);
}

#[test]
fn mask_and_unmask_use_intms_and_intmc() {
    let mut controller = test_controller(64);
    controller.mask_interrupts().expect("mask");
    assert_eq!(controller.interrupt_cause().expect("INTMS"), u32::MAX);
    controller.unmask_interrupts().expect("unmask");
    let regs = controller.regs.test_bytes();
    assert_eq!(u32_at(regs, 0x0c), u32::MAX, "INTMS write");
    assert_eq!(u32_at(regs, 0x10), u32::MAX, "INTMC write");
}

#[test]
fn start_creates_the_polling_cq_once_with_ien_clear() {
    let controller = NvmeController::start(
        MockRegs::new(),
        start_admin(),
        MockDma::new(IO_PHYS, 2 * PAGE),
        start_data(),
    )
    .expect("polling start");

    assert!(!controller.msix_active());
    assert_eq!(controller.msix_error(), None);
    assert_eq!(controller.info().serial_str(), Some("TESTSERIAL0000000000"));

    let commands = admin_commands(&controller);
    assert_eq!(commands[0], admin_opcode::IDENTIFY);
    assert_eq!(commands[64], admin_opcode::IDENTIFY);
    assert_eq!(commands[128], admin_opcode::CREATE_IO_CQ);
    assert_eq!(commands[192], admin_opcode::CREATE_IO_SQ);
    assert_eq!(
        u32_at(commands, 128 + 44) & (1 << 1),
        0,
        "polling CQ clears IEN"
    );
    assert_no_queue_deletes(commands);
}

#[test]
fn start_with_irq_arms_one_ien_cq_without_recreating_queues() {
    use crate::pci::msix::{MSIX_CONTROL_ENABLE, MSIX_MESSAGE_CONTROL};

    let mut config = msix_config(4, 0);
    let address = PciAddress::new(0, 0, 0).expect("address");
    let controller = NvmeController::start_with_irq(
        MockRegs::new(),
        start_admin(),
        MockDma::new(IO_PHYS, 2 * PAGE),
        start_data(),
        &mut config,
        address,
        &msix_bars(0x4000_0000, 0),
        MSIX_APIC_ID,
        MSIX_VECTOR,
    )
    .expect("MSI-X start");

    assert!(controller.msix_active());
    assert_eq!(controller.msix_error(), None);

    let regs = &controller.regs.bytes;
    assert_eq!(
        u32_at(regs, MSIX_TABLE as usize),
        0xfee2_0000,
        "message address"
    );
    assert_eq!(
        u32_at(regs, MSIX_TABLE as usize + 8),
        u32::from(MSIX_VECTOR),
        "message data"
    );
    assert_eq!(u32_at(regs, 0x10), u32::MAX, "INTMC unmasks every vector");
    let control = config
        .read16(address, MSIX_CAP + MSIX_MESSAGE_CONTROL)
        .expect("message control");
    assert_eq!(control & MSIX_CONTROL_ENABLE, MSIX_CONTROL_ENABLE);

    let commands = admin_commands(&controller);
    assert_eq!(commands[0], admin_opcode::IDENTIFY);
    assert_eq!(commands[64], admin_opcode::IDENTIFY);
    assert_eq!(commands[128], admin_opcode::CREATE_IO_CQ);
    assert_eq!(commands[192], admin_opcode::CREATE_IO_SQ);
    assert_eq!(
        u32_at(commands, 128 + 44) & (1 << 1),
        1 << 1,
        "the only Create I/O CQ call sets IEN"
    );
    assert_no_queue_deletes(commands);
}

#[test]
fn start_with_irq_table_programs_a_non_bar0_window() {
    let mut config = msix_config(2, 3);
    let address = PciAddress::new(0, 0, 0).expect("address");
    let window_phys = NEXT_MMIO.fetch_add(0x4000, Ordering::Relaxed);
    let mut window = MmioRegion::test_buffer(PhysAddr::new(window_phys), 0x4000).expect("window");

    let controller = NvmeController::start_with_irq_table(
        MockRegs::new(),
        start_admin(),
        MockDma::new(IO_PHYS, 2 * PAGE),
        start_data(),
        &mut config,
        address,
        &msix_bars(0x4000_0000, 3),
        &mut window,
        MSIX_APIC_ID,
        MSIX_VECTOR,
    )
    .expect("MSI-X start with table window");

    assert!(controller.msix_active());
    assert_eq!(
        u32_at(window.test_bytes(), MSIX_TABLE as usize),
        0xfee2_0000
    );
    assert_eq!(
        u32_at(admin_commands(&controller), 128 + 44) & (1 << 1),
        1 << 1
    );
}

#[test]
fn start_with_irq_falls_back_to_polling_when_the_table_does_not_fit() {
    let mut config = msix_config(4, 0);
    let address = PciAddress::new(0, 0, 0).expect("address");
    let mut bars = [Bar::None; 6];
    bars[0] = Bar::memory(PhysAddr::new(0x4000_0000), 0x1000, false).expect("small BAR");

    let controller = NvmeController::start_with_irq(
        MockRegs::new(),
        start_admin(),
        MockDma::new(IO_PHYS, 2 * PAGE),
        start_data(),
        &mut config,
        address,
        &bars,
        MSIX_APIC_ID,
        MSIX_VECTOR,
    )
    .expect("fallback start");

    assert!(!controller.msix_active());
    assert_eq!(
        controller.msix_error(),
        Some(NvmeError::Kernel(KernelError::Corrupted))
    );
    let commands = admin_commands(&controller);
    assert_eq!(commands[128], admin_opcode::CREATE_IO_CQ);
    assert_eq!(
        u32_at(commands, 128 + 44) & (1 << 1),
        0,
        "fallback CQ stays in polling mode"
    );
    assert_no_queue_deletes(commands);
}

#[test]
fn start_with_irq_without_capability_reports_not_supported() {
    let mut config = FakePciConfig::new();
    let address = PciAddress::new(0, 0, 0).expect("address");
    let result = NvmeController::start_with_irq(
        MockRegs::new(),
        start_admin(),
        MockDma::new(IO_PHYS, 2 * PAGE),
        start_data(),
        &mut config,
        address,
        &msix_bars(0x4000_0000, 0),
        MSIX_APIC_ID,
        MSIX_VECTOR,
    );
    assert_eq!(result.err(), Some(NvmeError::NotSupported));
}

#[test]
fn poll_retries_a_completion_torn_by_the_device_write() {
    let stale = Completion {
        command_id: 0x1234,
        status: 1,
        ..Completion::default()
    };
    let fresh = Completion {
        command_id: 1,
        status: 1,
        ..Completion::default()
    };
    let admin = IntermittentDma::new(ADMIN_PHYS, 2 * PAGE, [0; 16], [0; 16], 0);
    let io = IntermittentDma::new(
        IO_PHYS,
        2 * PAGE,
        encode_completion(&stale),
        encode_completion(&fresh),
        4,
    );
    let data = IntermittentDma::new(DATA_PHYS, (DATA_PAGES + 1) * PAGE, [0; 16], [0; 16], 0);
    let mut controller = test_controller_with_dma(admin, io, data, 1024);
    let mut out = [0u8; LOGICAL_BLOCK_SIZE as usize];

    controller
        .read(0, &mut out)
        .expect("poll must retry through the torn entry");
    assert!(controller.io.polls.get() > 4);
}
