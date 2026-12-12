//! Host tests for the e1000e controller.
//!
//! BAR0 is a `MmioRegion::test_buffer` wrapped by a mock that clears
//! `CTRL.RST` and reports link status. DMA is a heap buffer with a fixed
//! physical base above 4 GiB. Tests preload descriptors to emulate the device,
//! so reset, MAC parsing, ring programming, ownership and wrap-around are all
//! exercised without QEMU.

use core::sync::atomic::{AtomicU64, Ordering};

use kernel_core::mem::PhysAddr;
use kernel_core::mmio::{MmioAccess, MmioRegion};
use kernel_core::{KernelError, KernelResult};

use super::*;
use crate::e1000e::{Dma, pci_ids, regs, rx_error, rx_status, tx_cmd, tx_status};

const TEST_MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];
const DMA_PHYS: u64 = 0x1_2345_6000;

static NEXT_MMIO: AtomicU64 = AtomicU64::new(0xE100_0000);

/// In-memory BAR0 with a self-clearing reset and a synthetic `STATUS.LU`.
struct MockMmio {
    regs: MmioRegion,
    link_up: bool,
    reset_clears: bool,
}

impl MockMmio {
    fn new(len: usize, link_up: bool) -> Self {
        let phys = NEXT_MMIO.fetch_add(0x20_000, Ordering::Relaxed);
        Self {
            regs: MmioRegion::test_buffer(PhysAddr::new(phys), len).expect("test MMIO"),
            link_up,
            reset_clears: true,
        }
    }

    fn seed_mac(&mut self, mac: [u8; 6], valid: bool) {
        let low = u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]);
        let mut high = u32::from_le_bytes([mac[4], mac[5], 0, 0]);
        if valid {
            high |= regs::RAH_AV;
        }
        self.regs.write_u32(regs::RAL0, low).expect("seed RAL0");
        self.regs.write_u32(regs::RAH0, high).expect("seed RAH0");
    }

    fn reg32(&self, offset: usize) -> u32 {
        self.regs.read_u32(offset).expect("register read")
    }

    fn set_link(&mut self, up: bool) {
        self.link_up = up;
    }
}

impl MmioAccess for MockMmio {
    fn len(&self) -> u64 {
        self.regs.len()
    }

    fn read_u8(&self, offset: usize) -> KernelResult<u8> {
        self.regs.read_u8(offset)
    }

    fn read_u16(&self, offset: usize) -> KernelResult<u16> {
        self.regs.read_u16(offset)
    }

    fn read_u32(&self, offset: usize) -> KernelResult<u32> {
        if offset == regs::STATUS {
            return Ok(if self.link_up { regs::STATUS_LU } else { 0 });
        }
        self.regs.read_u32(offset)
    }

    fn read_u64(&self, offset: usize) -> KernelResult<u64> {
        self.regs.read_u64(offset)
    }

    fn read_slice(&self, offset: usize, out: &mut [u8]) -> KernelResult<()> {
        self.regs.read_slice(offset, out)
    }

    fn write_u8(&mut self, offset: usize, value: u8) -> KernelResult<()> {
        self.regs.write_u8(offset, value)
    }

    fn write_u16(&mut self, offset: usize, value: u16) -> KernelResult<()> {
        self.regs.write_u16(offset, value)
    }

    fn write_u32(&mut self, offset: usize, value: u32) -> KernelResult<()> {
        if offset == regs::CTRL && self.reset_clears && value & regs::CTRL_RST != 0 {
            self.regs.write_u32(offset, value & !regs::CTRL_RST)
        } else {
            self.regs.write_u32(offset, value)
        }
    }

    fn write_u64(&mut self, offset: usize, value: u64) -> KernelResult<()> {
        self.regs.write_u64(offset, value)
    }

    fn write_slice(&mut self, offset: usize, data: &[u8]) -> KernelResult<()> {
        self.regs.write_slice(offset, data)
    }
}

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

impl Dma for MockDma {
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

fn options() -> InitOptions {
    InitOptions::default().with_reset_poll_limit(64)
}

fn test_mmio(link_up: bool) -> MockMmio {
    let mut mmio = MockMmio::new(MIN_BAR_BYTES as usize, link_up);
    mmio.seed_mac(TEST_MAC, true);
    // Some platforms leave EXTEN set; init must force legacy descriptors.
    mmio.regs
        .write_u32(regs::RFCTL, regs::RFCTL_EXTEN)
        .expect("seed RFCTL");
    mmio
}

fn test_device() -> E1000e<MockMmio, MockDma> {
    E1000e::init_with_options(
        test_mmio(true),
        MockDma::new(DMA_PHYS, DMA_BYTES),
        options(),
    )
    .expect("controller init")
}

fn frame(len: usize, seed: u8) -> std::vec::Vec<u8> {
    (0..len)
        .map(|index| seed.wrapping_add(index as u8))
        .collect()
}

fn read_tx_desc(device: &E1000e<MockMmio, MockDma>, slot: usize) -> TxDescriptor {
    let mut bytes = [0u8; TX_DESC_SIZE];
    device
        .dma
        .read(TX_RING_OFFSET + slot * TX_DESC_SIZE, &mut bytes)
        .expect("TX descriptor read");
    TxDescriptor::decode(&bytes)
}

fn write_tx_status(device: &mut E1000e<MockMmio, MockDma>, slot: usize, status: u8) {
    let mut descriptor = read_tx_desc(device, slot);
    descriptor.status = status;
    device
        .dma
        .write(TX_RING_OFFSET + slot * TX_DESC_SIZE, &descriptor.encode())
        .expect("TX descriptor writeback");
}

fn read_rx_desc(device: &E1000e<MockMmio, MockDma>, slot: usize) -> RxDescriptor {
    let mut bytes = [0u8; RX_DESC_SIZE];
    device
        .dma
        .read(RX_RING_OFFSET + slot * RX_DESC_SIZE, &mut bytes)
        .expect("RX descriptor read");
    RxDescriptor::decode(&bytes)
}

fn push_rx_raw(
    device: &mut E1000e<MockMmio, MockDma>,
    slot: usize,
    length: u16,
    status: u8,
    errors: u8,
) {
    let descriptor = RxDescriptor {
        buffer_addr: device.rx_buffer_phys(slot),
        length,
        checksum: 0,
        status,
        errors,
        special: 0,
    };
    device
        .dma
        .write(RX_RING_OFFSET + slot * RX_DESC_SIZE, &descriptor.encode())
        .expect("RX descriptor write");
}

fn push_rx(device: &mut E1000e<MockMmio, MockDma>, slot: usize, frame: &[u8]) {
    device
        .dma
        .write(RX_BUFFERS_OFFSET + slot * RX_BUFFER_BYTES, frame)
        .expect("RX frame write");
    push_rx_raw(
        device,
        slot,
        frame.len() as u16,
        rx_status::DD | rx_status::EOP,
        0,
    );
}

#[test]
fn descriptor_layout_matches_the_82574_legacy_abi() {
    use core::mem::{offset_of, size_of};

    assert_eq!(size_of::<RxDescriptor>(), 16);
    assert_eq!(offset_of!(RxDescriptor, buffer_addr), 0);
    assert_eq!(offset_of!(RxDescriptor, length), 8);
    assert_eq!(offset_of!(RxDescriptor, checksum), 10);
    assert_eq!(offset_of!(RxDescriptor, status), 12);
    assert_eq!(offset_of!(RxDescriptor, errors), 13);
    assert_eq!(offset_of!(RxDescriptor, special), 14);

    assert_eq!(size_of::<TxDescriptor>(), 16);
    assert_eq!(offset_of!(TxDescriptor, buffer_addr), 0);
    assert_eq!(offset_of!(TxDescriptor, length), 8);
    assert_eq!(offset_of!(TxDescriptor, cso), 10);
    assert_eq!(offset_of!(TxDescriptor, cmd), 11);
    assert_eq!(offset_of!(TxDescriptor, status), 12);
    assert_eq!(offset_of!(TxDescriptor, css), 13);
    assert_eq!(offset_of!(TxDescriptor, special), 14);

    let rx = RxDescriptor {
        buffer_addr: 0x1122_3344_5566_7788,
        length: 0x3344,
        checksum: 0x5566,
        status: rx_status::DD | rx_status::EOP,
        errors: rx_error::RXE,
        special: 0x7788,
    };
    let encoded = rx.encode();
    assert_eq!(
        u64::from_le_bytes(encoded[0..8].try_into().expect("address")),
        0x1122_3344_5566_7788
    );
    assert_eq!(u16::from_le_bytes([encoded[8], encoded[9]]), 0x3344);
    assert_eq!(encoded[12], rx_status::DD | rx_status::EOP);
    assert_eq!(encoded[13], rx_error::RXE);
    assert_eq!(RxDescriptor::decode(&encoded), rx);

    let tx = TxDescriptor::frame(0x99aa_bbcc_ddee_ff00, 0x1234);
    assert_eq!(tx.cmd, tx_cmd::EOP | tx_cmd::IFCS | tx_cmd::RS);
    assert_eq!(tx.length, 0x1234);
    assert_eq!(TxDescriptor::decode(&tx.encode()), tx);
}

#[test]
fn dma_layout_is_aligned_and_bounded() {
    assert_eq!(RX_RING_OFFSET, 0);
    assert_eq!(RX_RING_BYTES, 0x100);
    assert_eq!(TX_RING_OFFSET, 0x100);
    assert_eq!(TX_RING_BYTES, 0x100);
    assert_eq!(RX_BUFFERS_OFFSET, 0x800);
    assert_eq!(TX_BUFFERS_OFFSET, 0x8800);
    assert_eq!(DMA_BYTES, 0x10800);
    assert_eq!(DMA_FRAMES, 17);
    assert_eq!(TX_QUEUE_CAPACITY, 15);
    assert_eq!(DMA_ALIGNMENT, 128);
    assert_eq!(DMA_BYTES.div_ceil(4096), 17);

    for offset in [RX_RING_OFFSET, TX_RING_OFFSET] {
        assert!(offset.is_multiple_of(DMA_ALIGNMENT as usize));
    }
    for offset in [RX_BUFFERS_OFFSET, TX_BUFFERS_OFFSET] {
        assert!(offset.is_multiple_of(RX_BUFFER_BYTES));
    }
}

#[test]
fn pci_identity_matches_the_82574_family() {
    assert_eq!(pci_ids::VENDOR_INTEL, 0x8086);
    assert!(pci_ids::is_supported(0x8086, 0x10d3));
    assert!(pci_ids::is_supported(0x8086, 0x10f6));
    assert!(pci_ids::is_supported(0x8086, 0x150c));
    assert!(!pci_ids::is_supported(0x8086, 0x100e));
    assert!(!pci_ids::is_supported(0x1af4, 0x1000));
    assert_eq!(pci_ids::CLASS_CODE, 0x0002_0000);
    assert_eq!(pci_ids::SUPPORTED_DEVICES.len(), 3);
}

#[test]
fn status_bits_match_the_82574_layout() {
    // Integration regression: QEMU reports link up with STATUS 0x80283 and
    // the driver must test bit 1, not bit 2 (LSC).
    assert_eq!(regs::STATUS_FD, 0x1);
    assert_eq!(regs::STATUS_LU, 0x2);
    assert_eq!(regs::STATUS_LSC, 0x4);
    assert_ne!(0x80283 & regs::STATUS_LU, 0);
}

#[test]
fn init_resets_masks_interrupts_and_programs_both_rings() {
    let device = test_device();
    assert_eq!(device.mac(), TEST_MAC);
    assert!(device.link_up());

    let ctrl = device.regs.reg32(regs::CTRL);
    assert_eq!(ctrl & regs::CTRL_RST, 0, "reset bit self-clears");
    assert_ne!(ctrl & regs::CTRL_SLU, 0, "link is forced up");
    assert_eq!(device.regs.reg32(regs::IMS), 0);
    assert_eq!(device.regs.reg32(regs::IMC), u32::MAX);

    assert_eq!(device.regs.reg32(regs::TDLEN0), TX_RING_BYTES as u32);
    assert_eq!(device.regs.reg32(regs::RDLEN0), RX_RING_BYTES as u32);
    assert_eq!(
        device.regs.reg32(regs::TDBAL0),
        (device.dma.phys().get() + TX_RING_OFFSET as u64) as u32
    );
    assert_eq!(
        device.regs.reg32(regs::TDBAH0),
        ((device.dma.phys().get() + TX_RING_OFFSET as u64) >> 32) as u32
    );
    assert_eq!(
        device.regs.reg32(regs::RDBAL0),
        device.dma.phys().get() as u32
    );
    assert_eq!(
        device.regs.reg32(regs::RDBAH0),
        (device.dma.phys().get() >> 32) as u32
    );
    assert_eq!(device.regs.reg32(regs::TDT0), 0);
    assert_eq!(device.regs.reg32(regs::RDT0), (RX_RING_ENTRIES - 1) as u32);

    let tctl = device.regs.reg32(regs::TCTL);
    assert_eq!(
        tctl & (regs::TCTL_EN | regs::TCTL_PSP),
        regs::TCTL_EN | regs::TCTL_PSP
    );
    let rctl = device.regs.reg32(regs::RCTL);
    let required = regs::RCTL_EN | regs::RCTL_BAM | regs::RCTL_MPE | regs::RCTL_SECRC;
    assert_eq!(rctl & required, required);
    assert_eq!(
        device.regs.reg32(regs::RFCTL) & regs::RFCTL_EXTEN,
        0,
        "legacy RX descriptors forced"
    );

    for slot in 0..RX_RING_ENTRIES {
        let descriptor = read_rx_desc(&device, slot);
        assert_eq!(descriptor.buffer_addr, device.rx_buffer_phys(slot));
        assert_eq!(descriptor.status, 0);
        assert_eq!(descriptor.length, 0);
    }
}

#[test]
fn init_rejects_short_bar_and_bad_dma() {
    let mut mmio = MockMmio::new(MIN_BAR_BYTES as usize - 4, true);
    mmio.seed_mac(TEST_MAC, true);
    let short = E1000e::init_with_options(mmio, MockDma::new(DMA_PHYS, DMA_BYTES), options());
    assert_eq!(
        short.err(),
        Some(E1000eError::BarTooSmall {
            len: MIN_BAR_BYTES - 4,
            minimum: MIN_BAR_BYTES as usize,
        })
    );

    let small = E1000e::init_with_options(
        test_mmio(true),
        MockDma::new(DMA_PHYS, DMA_BYTES - 1),
        options(),
    );
    assert_eq!(
        small.err(),
        Some(E1000eError::DmaTooSmall {
            len: DMA_BYTES - 1,
            minimum: DMA_BYTES,
        })
    );

    let misaligned = E1000e::init_with_options(
        test_mmio(true),
        MockDma::new(DMA_PHYS + 64, DMA_BYTES),
        options(),
    );
    assert_eq!(
        misaligned.err(),
        Some(E1000eError::DmaMisaligned {
            phys: DMA_PHYS + 64,
            alignment: DMA_ALIGNMENT,
        })
    );

    let zero = E1000e::init_with_options(test_mmio(true), MockDma::new(0, DMA_BYTES), options());
    assert_eq!(zero.err(), Some(E1000eError::InvalidArgument));

    let huge = E1000e::init_with_options(
        test_mmio(true),
        MockDma::new(u64::MAX - (DMA_ALIGNMENT - 1), DMA_BYTES),
        options(),
    );
    assert_eq!(huge.err(), Some(E1000eError::InvalidArgument));
}

#[test]
fn init_reports_reset_timeouts() {
    let mut mmio = test_mmio(true);
    mmio.reset_clears = false;
    let result = E1000e::init_with_options(
        mmio,
        MockDma::new(DMA_PHYS, DMA_BYTES),
        InitOptions::default().with_reset_poll_limit(4),
    );
    assert_eq!(result.err(), Some(E1000eError::ResetTimeout));
}

#[test]
fn init_reads_the_mac_and_rejects_invalid_addresses() {
    let device = test_device();
    assert_eq!(device.mac(), TEST_MAC);

    let mut missing_av = MockMmio::new(MIN_BAR_BYTES as usize, true);
    missing_av.seed_mac(TEST_MAC, false);
    let result =
        E1000e::init_with_options(missing_av, MockDma::new(DMA_PHYS, DMA_BYTES), options());
    assert_eq!(
        result.err(),
        Some(E1000eError::InvalidMac { mac: TEST_MAC })
    );

    let mut zero = MockMmio::new(MIN_BAR_BYTES as usize, true);
    zero.seed_mac([0; 6], true);
    let result = E1000e::init_with_options(zero, MockDma::new(DMA_PHYS, DMA_BYTES), options());
    assert_eq!(result.err(), Some(E1000eError::InvalidMac { mac: [0; 6] }));

    let mut broadcast = MockMmio::new(MIN_BAR_BYTES as usize, true);
    broadcast.seed_mac([0xff; 6], true);
    let result = E1000e::init_with_options(broadcast, MockDma::new(DMA_PHYS, DMA_BYTES), options());
    assert_eq!(
        result.err(),
        Some(E1000eError::InvalidMac { mac: [0xff; 6] })
    );
}

#[test]
fn init_requires_link_unless_allowed() {
    let down = E1000e::init_with_options(
        test_mmio(false),
        MockDma::new(DMA_PHYS, DMA_BYTES),
        options(),
    );
    assert_eq!(down.err(), Some(E1000eError::LinkDown));

    let mut device = E1000e::init_with_options(
        test_mmio(false),
        MockDma::new(DMA_PHYS, DMA_BYTES),
        options().allow_link_down(),
    )
    .expect("init without link");
    assert!(!device.link_up());
    assert!(!device.refresh_link().expect("refresh"));
    assert_eq!(device.stats().link_changes, 0);

    device.regs.set_link(true);
    assert!(device.refresh_link().expect("refresh"));
    assert_eq!(device.stats().link_changes, 1);

    device.regs.set_link(false);
    let report = device.service().expect("service");
    assert!(!report.link_up);
    assert!(report.link_changed);
    assert_eq!(device.stats().link_changes, 2);
}

#[test]
fn tx_descriptor_ownership_and_writeback() {
    let mut device = test_device();
    let payload = frame(60, 0x42);
    device.transmit(&payload).expect("transmit");

    let descriptor = read_tx_desc(&device, 0);
    assert_eq!(descriptor.buffer_addr, device.tx_buffer_phys(0));
    assert_eq!(descriptor.length, 60);
    assert_eq!(
        descriptor.cmd,
        tx_cmd::EOP | tx_cmd::IFCS | tx_cmd::RS,
        "legacy frame command"
    );
    assert_eq!(descriptor.status & tx_status::DD, 0, "driver owns the slot");
    assert_eq!(device.regs.reg32(regs::TDT0), 1);
    assert_eq!(device.pending_tx(), 1);
    assert_eq!(device.stats().tx_frames, 1);
    assert_eq!(device.stats().tx_bytes, 60);
    assert_eq!(
        &device.dma.data[TX_BUFFERS_OFFSET..TX_BUFFERS_OFFSET + 60],
        payload.as_slice()
    );

    write_tx_status(&mut device, 0, tx_status::DD);
    let report = device.service().expect("service");
    assert_eq!(report.tx_reclaimed, 1);
    assert_eq!(report.tx_errors, 0);
    assert_eq!(device.pending_tx(), 0);
    assert_eq!(device.regs.reg32(regs::TDT0), 1);
    assert_eq!(
        read_tx_desc(&device, 0).status,
        0,
        "status cleared on recycle"
    );

    device.transmit(&payload).expect("second transmit");
    assert_eq!(read_tx_desc(&device, 1).length, 60);
    assert_eq!(device.regs.reg32(regs::TDT0), 2);
}

#[test]
fn tx_ring_wraps_and_recycles_descriptors() {
    let mut device = test_device();
    let payload = frame(64, 0x11);
    for slot in 0..TX_QUEUE_CAPACITY {
        device.transmit(&payload).expect("queued frame");
        assert_eq!(read_tx_desc(&device, slot).length, 64);
    }
    assert_eq!(device.regs.reg32(regs::TDT0), TX_QUEUE_CAPACITY as u32);
    assert_eq!(device.transmit(&payload), Err(E1000eError::QueueFull));
    assert_eq!(device.stats().tx_queue_full, 1);
    assert_eq!(device.pending_tx(), TX_QUEUE_CAPACITY);

    for slot in 0..TX_QUEUE_CAPACITY {
        write_tx_status(&mut device, slot, tx_status::DD);
    }
    let report = device.service().expect("reclaim");
    assert_eq!(report.tx_reclaimed, TX_QUEUE_CAPACITY);
    assert_eq!(device.pending_tx(), 0);

    device.transmit(&payload).expect("slot 15");
    assert_eq!(device.regs.reg32(regs::TDT0), 0, "tail wraps");
    assert_eq!(read_tx_desc(&device, 15).length, 64);
    write_tx_status(&mut device, 15, tx_status::DD);
    device.service().expect("reclaim slot 15");

    device.transmit(&payload).expect("slot 0 again");
    assert_eq!(read_tx_desc(&device, 0).length, 64);
    assert_eq!(device.regs.reg32(regs::TDT0), 1);
}

#[test]
fn tx_rejects_bad_lengths_and_reports_completion_errors() {
    let mut device = test_device();
    assert_eq!(device.transmit(&[]), Err(E1000eError::InvalidArgument));
    let oversized = std::vec![0u8; MAX_FRAME_BYTES + 1];
    assert_eq!(
        device.transmit(&oversized),
        Err(E1000eError::FrameTooLarge {
            length: MAX_FRAME_BYTES + 1,
            maximum: MAX_FRAME_BYTES,
        })
    );
    assert_eq!(device.regs.reg32(regs::TDT0), 0);

    device.transmit(&frame(60, 0x22)).expect("transmit");
    let failed_status = tx_status::DD | tx_status::EC;
    write_tx_status(&mut device, 0, failed_status);
    let report = device.service().expect("service");
    assert_eq!(report.tx_reclaimed, 1);
    assert_eq!(report.tx_errors, 1);
    assert_eq!(device.stats().tx_errors, 1);
    assert_eq!(device.last_tx_error(), Some(failed_status));
    assert_eq!(device.stats().tx_frames, 1);
}

#[test]
fn rx_delivers_a_minimum_frame_and_recycles_the_descriptor() {
    let mut device = test_device();
    let payload = frame(60, 0x80);
    push_rx(&mut device, 0, &payload);

    let mut buffer = [0u8; MAX_FRAME_BYTES];
    assert_eq!(device.receive(&mut buffer).expect("receive"), Some(60));
    assert_eq!(&buffer[..60], payload.as_slice());
    assert_eq!(device.regs.reg32(regs::RDT0), 0);
    assert_eq!(device.stats().rx_frames, 1);
    assert_eq!(device.stats().rx_bytes, 60);

    let descriptor = read_rx_desc(&device, 0);
    assert_eq!(descriptor.status, 0, "status cleared before RDT");
    assert_eq!(descriptor.length, 0);
    assert_eq!(descriptor.buffer_addr, device.rx_buffer_phys(0));

    assert_eq!(device.receive(&mut buffer).expect("empty"), None);
}

#[test]
fn rx_ring_wraps_after_every_descriptor() {
    let mut device = test_device();
    for index in 0..RX_RING_ENTRIES + 2 {
        let slot = index % RX_RING_ENTRIES;
        let payload = frame(60, index as u8);
        push_rx(&mut device, slot, &payload);

        let mut buffer = [0u8; 64];
        assert_eq!(
            device.receive(&mut buffer).expect("receive"),
            Some(60),
            "frame {index}"
        );
        assert_eq!(&buffer[..60], payload.as_slice());
        assert_eq!(device.regs.reg32(regs::RDT0), slot as u32);
        assert_eq!(read_rx_desc(&device, slot).status, 0);
    }
    assert_eq!(
        device.rx_next,
        (RX_RING_ENTRIES + 2) % RX_RING_ENTRIES,
        "software index wrapped"
    );
    assert_eq!(device.stats().rx_frames, (RX_RING_ENTRIES + 2) as u64);
}

#[test]
fn rx_reports_hardware_errors_and_fragments_then_recovers() {
    let mut device = test_device();
    let payload = frame(60, 0x33);
    let status = rx_status::DD | rx_status::EOP;
    push_rx_raw(&mut device, 0, 60, status, rx_error::RXE);

    let mut buffer = [0u8; MAX_FRAME_BYTES];
    assert_eq!(
        device.receive(&mut buffer),
        Err(E1000eError::RxDescriptor {
            status,
            errors: rx_error::RXE,
        })
    );
    assert_eq!(read_rx_desc(&device, 0).status, 0);
    assert_eq!(device.regs.reg32(regs::RDT0), 0);
    assert_eq!(device.stats().rx_errors, 1);

    push_rx(&mut device, 1, &payload);
    assert_eq!(device.receive(&mut buffer).expect("recover"), Some(60));
    assert_eq!(&buffer[..60], payload.as_slice());

    push_rx_raw(&mut device, 2, 60, rx_status::DD, 0);
    assert_eq!(
        device.receive(&mut buffer),
        Err(E1000eError::RxFragmented {
            status: rx_status::DD,
        })
    );
    assert_eq!(read_rx_desc(&device, 2).status, 0);
    assert_eq!(device.regs.reg32(regs::RDT0), 2);
}

#[test]
fn rx_reports_overflow_and_invalid_lengths() {
    let mut device = test_device();
    let payload = frame(1600, 0x44);
    push_rx(&mut device, 0, &payload);

    let mut small = [0u8; 64];
    assert_eq!(
        device.receive(&mut small),
        Err(E1000eError::RxOverflow {
            frame_len: 1600,
            capacity: 64,
        })
    );
    assert_eq!(device.stats().rx_overflow, 1);
    assert_eq!(device.stats().rx_errors, 1);
    assert_eq!(read_rx_desc(&device, 0).status, 0);

    push_rx_raw(&mut device, 1, 0, rx_status::DD | rx_status::EOP, 0);
    assert_eq!(
        device.receive(&mut small),
        Err(E1000eError::RxInvalidLength { length: 0 })
    );

    push_rx_raw(
        &mut device,
        2,
        (RX_BUFFER_BYTES + 1) as u16,
        rx_status::DD | rx_status::EOP,
        0,
    );
    assert_eq!(
        device.receive(&mut small),
        Err(E1000eError::RxInvalidLength {
            length: RX_BUFFER_BYTES + 1,
        })
    );
    assert_eq!(device.regs.reg32(regs::RDT0), 2);
}

#[test]
fn error_mapping_is_typed() {
    assert_eq!(
        KernelError::from(E1000eError::ResetTimeout),
        KernelError::Timeout
    );
    assert_eq!(KernelError::from(E1000eError::QueueFull), KernelError::Busy);
    assert_eq!(
        KernelError::from(E1000eError::LinkDown),
        KernelError::WouldBlock
    );
    assert_eq!(
        KernelError::from(E1000eError::FrameTooLarge {
            length: 2000,
            maximum: MAX_FRAME_BYTES,
        }),
        KernelError::InvalidArgument
    );
    assert_eq!(
        KernelError::from(E1000eError::RxDescriptor {
            status: 3,
            errors: 1,
        }),
        KernelError::Io
    );
    assert_eq!(
        E1000eError::from(KernelError::NoMemory),
        E1000eError::Kernel(KernelError::NoMemory)
    );
}
