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
use kernel_core::mmio::MmioRegion;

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

/// Unique physical base per test: `MmioRegion` claims are process-global.
static NEXT_MMIO: AtomicU64 = AtomicU64::new(0x1000);

fn test_controller(poll_limit: u32) -> NvmeController<MmioRegion, MockDma> {
    let mmio_phys = NEXT_MMIO.fetch_add(0x4000, Ordering::Relaxed);
    let regs = MmioRegion::test_buffer(PhysAddr::new(mmio_phys), 0x4000).expect("test MMIO");
    let admin = MockDma::new(0x10_0000, 2 * PAGE);
    let io = MockDma::new(0x20_0000, 2 * PAGE);
    let data = MockDma::new(0x30_0000, (DATA_PAGES + 1) * PAGE);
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
            blocks: 32_768,
        },
        poll_limit,
        msix_active: false,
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
