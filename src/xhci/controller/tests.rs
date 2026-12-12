//! Host tests for the xHCI layout, descriptors, contexts and poll path.

use core::sync::atomic::{AtomicU64, Ordering};

use super::*;
use crate::pci::test_support::FakePciConfig;
use crate::pci::{CAP_ID_MSIX, CAPABILITY_POINTER, STATUS_CAPABILITY_LIST, STATUS_REGISTER};
use kernel_core::mmio::MmioRegion;

const MMIO_LEN: usize = 0x4000;
/// Unique physical base per test: `MmioRegion` claims are process-global.
static NEXT_MMIO: AtomicU64 = AtomicU64::new(0x2000_0000_0000);
const DMA_PHYS: u64 = 0x1000_0000;

/// Minimal in-memory DMA window for controller logic tests.
struct MockDma {
    bytes: Vec<u8>,
    phys: PhysAddr,
}

impl MockDma {
    fn new(len: usize) -> Self {
        Self {
            bytes: vec![0; len],
            phys: PhysAddr::new(DMA_PHYS),
        }
    }
}

impl XhciDma for MockDma {
    fn phys(&self) -> PhysAddr {
        self.phys
    }

    fn len(&self) -> usize {
        self.bytes.len()
    }

    fn read(&self, offset: usize, out: &mut [u8]) -> KernelResult<()> {
        let end = offset
            .checked_add(out.len())
            .ok_or(KernelError::InvalidArgument)?;
        if end > self.bytes.len() {
            return Err(KernelError::InvalidArgument);
        }
        out.copy_from_slice(&self.bytes[offset..end]);
        Ok(())
    }

    fn write(&mut self, offset: usize, data: &[u8]) -> KernelResult<()> {
        let end = offset
            .checked_add(data.len())
            .ok_or(KernelError::InvalidArgument)?;
        if end > self.bytes.len() {
            return Err(KernelError::InvalidArgument);
        }
        self.bytes[offset..end].copy_from_slice(data);
        Ok(())
    }
}

fn qemu_like_caps() -> XhciCaps {
    XhciCaps {
        caplength: 0x40,
        hciversion: 0x0100,
        max_slots: 64,
        max_interrupters: 16,
        max_ports: 8,
        scratchpads: 0,
        erst_max: 0,
        context_size: 32,
        db_offset: 0x2000,
        rt_offset: 0x1000,
    }
}

fn controller(regs: MmioRegion, dma: MockDma) -> XhciController<MmioRegion, MockDma> {
    let layout = XhciLayout::new(0).unwrap();
    let phys = dma.phys();
    XhciController {
        regs,
        dma,
        layout,
        caps: qemu_like_caps(),
        command: TrbRing::new(
            PhysAddr::new(phys.get() + layout.command_ring as u64),
            COMMAND_TRBS,
        )
        .unwrap(),
        event: TrbRing::new(
            PhysAddr::new(phys.get() + layout.event_ring as u64),
            EVENT_TRBS,
        )
        .unwrap(),
        ep0: TrbRing::new(
            PhysAddr::new(phys.get() + layout.ep0_ring as u64),
            TRANSFER_TRBS,
        )
        .unwrap(),
        ep1: TrbRing::new(
            PhysAddr::new(phys.get() + layout.ep1_ring as u64),
            TRANSFER_TRBS,
        )
        .unwrap(),
        keyboard: BootKeyboard::new(),
        info: KeyboardInfo {
            vendor: 0x0627,
            product: 0x0001,
            version: 0x0001,
            port: 5,
            speed: 2,
            endpoint: 0x81,
            max_packet: 8,
            interval: 7,
            report_length: 0x3f,
        },
        slot: 1,
        ep1_dci: 3,
        ep1_in_flight: false,
        halted: false,
        poll_limit: 1000,
        interrupts_enabled: false,
    }
}

#[derive(Default)]
struct TestSink {
    events: Vec<(u16, u16, i32)>,
}

impl HostEventSink for TestSink {
    fn push_event(&mut self, type_: u16, code: u16, value: i32) -> bool {
        self.events.push((type_, code, value));
        true
    }
}

fn write_event(ctrl: &mut XhciController<MmioRegion, MockDma>, index: u16, trb: Trb) {
    let base = ctrl.layout.event_ring + usize::from(index) * 16;
    ctrl.dma.write(base, &encode_trb(trb)).unwrap();
}

fn transfer_event(endpoint: u8, code: u8, residual: u32, cycle: bool) -> Trb {
    Trb::new(
        0,
        (u32::from(code) << 24) | residual,
        (1 << 24)
            | (u32::from(endpoint) << 16)
            | (u32::from(trb_type::TRANSFER_EVENT) << 10)
            | u32::from(cycle),
    )
}

fn test_mmio() -> MmioRegion {
    let phys = NEXT_MMIO.fetch_add(MMIO_LEN as u64, Ordering::Relaxed);
    MmioRegion::test_buffer(PhysAddr::new(phys), MMIO_LEN).expect("test MMIO")
}

fn seed_mmio(bytes: &[u8]) -> MmioRegion {
    let phys = NEXT_MMIO.fetch_add(MMIO_LEN as u64, Ordering::Relaxed);
    MmioRegion::test_buffer_with(PhysAddr::new(phys), bytes).expect("test MMIO")
}

#[test]
fn layout_is_page_aligned_and_counts_scratchpads() {
    let base = XhciLayout::new(0).unwrap();
    assert_eq!(base.frames(), 10);
    assert_eq!(base.bytes(), 10 * PAGE);
    for offset in [
        base.command_ring,
        base.event_ring,
        base.erst,
        base.dcbaa,
        base.scratchpad_array,
        base.scratchpad_buffers,
        base.input_context,
        base.device_context,
        base.ep0_ring,
        base.ep1_ring,
        base.data,
    ] {
        assert_eq!(offset % PAGE, 0);
    }
    assert_eq!(base.scratchpads(), 0);

    let with_scratch = XhciLayout::new(4).unwrap();
    assert_eq!(with_scratch.frames(), 14);
    assert_eq!(with_scratch.scratchpad_buffers, base.scratchpad_buffers);
    assert_eq!(with_scratch.data, base.data + 4 * PAGE);
    assert_eq!(
        XhciLayout::new(MAX_SCRATCHPADS + 1),
        Err(XhciError::NotSupported)
    );
}

#[test]
fn caps_are_decoded_from_the_qemu_register_map() {
    let mut bytes = vec![0u8; MMIO_LEN];
    let put = |bytes: &mut [u8], offset: usize, value: u32| {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    };
    put(&mut bytes, CAP_CAPLENGTH, 0x0100_0040); // version 1.0, caplength 0x40
    put(&mut bytes, CAP_HCSPARAMS1, (8 << 24) | (16 << 8) | 64);
    put(&mut bytes, CAP_HCSPARAMS2, 0x0000_000f);
    put(&mut bytes, CAP_HCCPARAMS1, 0x0008_0001);
    put(&mut bytes, CAP_DBOFF, 0x2000);
    put(&mut bytes, CAP_RTSOFF, 0x1000);
    let regs = seed_mmio(&bytes);
    let caps = XhciCaps::read(&regs).unwrap();
    assert_eq!(caps.caplength, 0x40);
    assert_eq!(caps.hciversion, 0x0100);
    assert_eq!(caps.max_slots, 64);
    assert_eq!(caps.max_interrupters, 16);
    assert_eq!(caps.max_ports, 8);
    assert_eq!(caps.scratchpads, 0);
    assert_eq!(caps.context_size, 32);
    assert_eq!(caps.db_offset, 0x2000);
    assert_eq!(caps.rt_offset, 0x1000);
}

#[test]
fn caps_decode_scratchpad_high_and_low_fields() {
    let mut bytes = vec![0u8; MMIO_LEN];
    let put = |bytes: &mut [u8], offset: usize, value: u32| {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    };
    put(&mut bytes, CAP_CAPLENGTH, 0x0100_0040);
    put(&mut bytes, CAP_HCSPARAMS1, (8 << 24) | (16 << 8) | 64);
    // HI = 1 (bits 25:21), LO = 2 (bits 31:27): count = 0x22.
    put(&mut bytes, CAP_HCSPARAMS2, (1 << 21) | (2 << 27));
    put(&mut bytes, CAP_HCCPARAMS1, 0x0008_0005); // 64-byte contexts
    put(&mut bytes, CAP_DBOFF, 0x2000);
    put(&mut bytes, CAP_RTSOFF, 0x1000);
    let regs = seed_mmio(&bytes);
    let caps = XhciCaps::read(&regs).unwrap();
    assert_eq!(caps.scratchpads, 0x22);
    assert_eq!(caps.context_size, 64);
    let layout = XhciLayout::new(caps.scratchpads).unwrap();
    assert_eq!(layout.scratchpads(), 0x22);
    assert_eq!(layout.frames(), 10 + 0x22);
}

#[test]
fn caps_reject_truncated_and_inconsistent_windows() {
    let regs = MmioRegion::test_buffer(PhysAddr::new(0x3000_0000_0000), 0x10).unwrap();
    assert_eq!(XhciCaps::read(&regs), Err(XhciError::NotSupported));

    let mut bytes = vec![0u8; 0x100];
    bytes[0..4].copy_from_slice(&0x0100_0040u32.to_le_bytes());
    bytes[4..8].copy_from_slice(&((1u32 << 24) | (1 << 8) | 1).to_le_bytes());
    bytes[0x14..0x18].copy_from_slice(&0x2000u32.to_le_bytes());
    bytes[0x18..0x1c].copy_from_slice(&0x1000u32.to_le_bytes());
    let regs = seed_mmio(&bytes);
    assert_eq!(XhciCaps::read(&regs), Err(XhciError::NotSupported));
}

#[test]
fn device_descriptor_matches_qemu_boot_keyboard() {
    let mut bytes = [0u8; 18];
    bytes[0] = 18;
    bytes[1] = 1;
    bytes[2] = 0x00;
    bytes[3] = 0x02;
    bytes[7] = 64;
    bytes[8] = 0x27;
    bytes[9] = 0x06;
    bytes[10] = 0x01;
    bytes[11] = 0x00;
    bytes[12] = 0x00;
    bytes[13] = 0x01;
    bytes[17] = 1;
    let device = parse_device_descriptor(&bytes).unwrap();
    assert_eq!(device.max_packet0, 64);
    assert_eq!(device.vendor, 0x0627);
    assert_eq!(device.product, 0x0001);
    assert_eq!(device.version, 0x0100);
    assert_eq!(device.configurations, 1);

    bytes[7] = 7;
    assert_eq!(
        parse_device_descriptor(&bytes),
        Err(XhciError::NotSupported)
    );
}

#[test]
fn configuration_descriptor_finds_the_boot_keyboard_endpoint() {
    let config: [u8; 34] = [
        9, 2, 34, 0, 1, 1, 0, 0x80, 50, // configuration
        9, 4, 0, 0, 1, 3, 1, 1, 0, // HID boot keyboard interface
        9, 0x21, 0x11, 0x01, 0, 1, 0x22, 0x3f, 0, // HID descriptor
        7, 5, 0x81, 3, 8, 0, 7, // interrupt IN endpoint
    ];
    let keyboard = parse_config_descriptor(&config).unwrap();
    assert_eq!(keyboard.config_value, 1);
    assert_eq!(keyboard.interface, 0);
    assert_eq!(keyboard.endpoint, 0x81);
    assert_eq!(keyboard.max_packet, 8);
    assert_eq!(keyboard.interval, 7);
    assert_eq!(keyboard.report_length, 0x3f);
    assert_eq!(
        KeyboardInfo {
            endpoint: keyboard.endpoint,
            ..KeyboardInfo::default()
        }
        .endpoint_dci(),
        3
    );
}

#[test]
fn configuration_without_a_boot_keyboard_is_rejected() {
    // Report-protocol-only interface (protocol 0).
    let config: [u8; 25] = [
        9, 2, 25, 0, 1, 1, 0, 0x80, 50, 9, 4, 0, 0, 1, 3, 1, 0, 0, 7, 5, 0x81, 3, 8, 0, 7,
    ];
    assert_eq!(
        parse_config_descriptor(&config),
        Err(XhciError::NotSupported)
    );
}

#[test]
fn context_encoders_set_xhci_fields() {
    let slot = slot_context(2, 5, 3);
    assert_eq!(slot[0], (2 << 20) | (3 << 27));
    assert_eq!(slot[1], 5 << 16);
    assert_eq!(slot[2], 0);
    assert_eq!(slot[3], 0);

    let deq = 0x1234_5000;
    let ep = endpoint_context(EP_TYPE_INT_IN, 8, 6, deq);
    assert_eq!(ep[0], EP_STATE_RUNNING | (6 << 16));
    assert_eq!(ep[1], (EP_TYPE_INT_IN << 3) | (8 << 16) | EP_CERR_3);
    assert_eq!(ep[2], deq as u32);
    assert_eq!(ep[3], (deq >> 32) as u32);
    assert_eq!(ep[4], REPORT_BYTES as u32);

    assert_eq!(input_control_context(0, 0x9), [0, 0x9, 0, 0, 0, 0, 0, 0]);
    assert_eq!(
        setup_packet(0x80, GET_DESCRIPTOR, 0x0100, 0, 18),
        0x0012_0000_0100_0680
    );
    assert_eq!(event_endpoint_id(transfer_event(3, 1, 0, true)), 3);
    assert_eq!(event_completion_code(transfer_event(3, 1, 0, true)), 1);
}

#[test]
fn poll_decodes_press_idle_and_release_reports() {
    let regs = test_mmio();
    let dma = MockDma::new(XhciLayout::new(0).unwrap().bytes());
    let mut ctrl = controller(regs, dma);

    // The first poll arms the interrupt endpoint.
    let mut sink = TestSink::default();
    let report = ctrl.poll_events(&mut sink).unwrap();
    assert_eq!(report.events, 0);
    assert!(ctrl.ep1_in_flight);

    // Press KEY_A ("a" = HID usage 4) and complete the transfer.
    ctrl.dma
        .write(ctrl.layout.data, &[0, 0, 4, 0, 0, 0, 0, 0])
        .unwrap();
    write_event(
        &mut ctrl,
        0,
        transfer_event(3, completion_code::SUCCESS, 0, true),
    );
    let report = ctrl.poll_events(&mut sink).unwrap();
    assert_eq!(report.reports, 1);
    assert_eq!(report.batches, 1);
    assert_eq!(report.events, 2);
    assert_eq!(
        sink.events,
        vec![
            (hid::EV_KEY, 30, hid::KEY_PRESS),
            (hid::EV_SYN, hid::SYN_REPORT, 0)
        ]
    );
    assert!(ctrl.ep1_in_flight, "a new interrupt TRB is armed");

    // An all-zero report after a release produces KEY_A release + SYN.
    sink.events.clear();
    ctrl.dma.write(ctrl.layout.data, &[0; 8]).unwrap();
    write_event(
        &mut ctrl,
        1,
        transfer_event(3, completion_code::SUCCESS, 0, true),
    );
    let report = ctrl.poll_events(&mut sink).unwrap();
    assert_eq!(report.events, 2);
    assert_eq!(
        sink.events,
        vec![
            (hid::EV_KEY, 30, hid::KEY_RELEASE),
            (hid::EV_SYN, hid::SYN_REPORT, 0)
        ]
    );

    // A repeated idle report does not touch the evdev queue nor timer.
    sink.events.clear();
    write_event(
        &mut ctrl,
        2,
        transfer_event(3, completion_code::SUCCESS, 0, true),
    );
    let report = ctrl.poll_events(&mut sink).unwrap();
    assert_eq!(report.reports, 0);
    assert_eq!(report.events, 0);
    assert!(sink.events.is_empty());
}

#[test]
fn poll_reports_a_stalled_endpoint_once() {
    let regs = test_mmio();
    let dma = MockDma::new(XhciLayout::new(0).unwrap().bytes());
    let mut ctrl = controller(regs, dma);
    let mut sink = TestSink::default();
    ctrl.poll_events(&mut sink).unwrap();

    write_event(
        &mut ctrl,
        0,
        transfer_event(3, completion_code::STALL_ERROR, 0, true),
    );
    assert_eq!(
        ctrl.poll_events(&mut sink),
        Err(XhciError::Transfer {
            endpoint: 3,
            code: completion_code::STALL_ERROR
        })
    );
    assert!(!ctrl.is_ready());
    assert_eq!(ctrl.poll_events(&mut sink), Err(XhciError::NoDevice));
}

#[test]
fn push_trb_rearms_the_link_on_wrap() {
    let regs = test_mmio();
    let layout = XhciLayout::new(0).unwrap();
    let dma = MockDma::new(layout.bytes());
    let mut ctrl = controller(regs, dma);

    let normal = Trb::new(0, 8, control_word(trb_type::NORMAL) | TRB_IOC);
    for _ in 0..=(TRANSFER_TRBS as usize) {
        ctrl.push_trb(RingKind::Ep1, normal).unwrap();
    }
    // The last slot is a Link TRB pointing back to the ring base with the
    // cycle of the pass in which it was rewritten.
    let link_index = TRANSFER_TRBS - 1;
    let link_offset = ctrl.layout.ep1_ring + usize::from(link_index) * 16;
    let mut bytes = [0u8; 16];
    ctrl.dma.read(link_offset, &mut bytes).unwrap();
    let link = decode_trb(&bytes);
    assert_eq!(link.trb_type(), trb_type::LINK);
    assert_eq!(
        link.parameter,
        ctrl.dma.phys().get() + ctrl.layout.ep1_ring as u64
    );
    assert_ne!(link.control & LINK_TC, 0);
    assert_ne!(link.control & super::super::TRB_CYCLE, 0);
}

#[test]
fn event_ring_cycle_bit_stops_empty_polls() {
    let regs = test_mmio();
    let dma = MockDma::new(XhciLayout::new(0).unwrap().bytes());
    let mut ctrl = controller(regs, dma);
    assert_eq!(ctrl.pop_event().unwrap(), None);
    assert_eq!(ctrl.event.index(), 0);
    assert!(ctrl.event.cycle());

    write_event(&mut ctrl, 0, transfer_event(3, 1, 0, true));
    assert!(ctrl.pop_event().unwrap().is_some());
    assert_eq!(ctrl.event.index(), 1);
    // The next slot still has cycle 0, so it is not consumed.
    assert_eq!(ctrl.pop_event().unwrap(), None);
    assert_eq!(ctrl.event.index(), 1);
}

const MSIX_CAP: u16 = 0x60;
const MSIX_TABLE: u32 = 0x3000;
const MSIX_PBA: u32 = 0x3800;
const MSIX_VECTOR: u8 = 0x52;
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

#[test]
fn msix_programs_entry_zero_and_sets_iman_ie() {
    use crate::pci::msix::{MSIX_CONTROL_ENABLE, MSIX_MESSAGE_CONTROL};

    let regs = test_mmio();
    let dma = MockDma::new(XhciLayout::new(0).unwrap().bytes());
    let mut ctrl = controller(regs, dma);
    let mut config = msix_config(1, 0);
    let address = PciAddress::new(0, 0, 0).expect("address");

    let vectors = ctrl
        .enable_msix(
            &mut config,
            address,
            &msix_bars(0x4000_0000, 0),
            MSIX_APIC_ID,
            MSIX_VECTOR,
        )
        .expect("enable MSI-X");
    assert_eq!(vectors, 1);
    assert!(ctrl.interrupts_enabled());

    let bytes = ctrl.regs.test_bytes();
    let table = MSIX_TABLE as usize;
    assert_eq!(
        u32::from_le_bytes(bytes[table..table + 4].try_into().expect("addr")),
        0xfee2_0000
    );
    assert_eq!(
        u32::from_le_bytes(bytes[table + 8..table + 12].try_into().expect("data")),
        u32::from(MSIX_VECTOR)
    );
    assert_eq!(
        u32::from_le_bytes(bytes[table + 12..table + 16].try_into().expect("control")),
        0
    );

    let iman = ctrl.caps.rt_offset as usize + INTR0;
    assert_eq!(
        u32::from_le_bytes(bytes[iman..iman + 4].try_into().expect("IMAN")),
        IMAN_IE
    );
    let usbcmd = usize::from(ctrl.caps.caplength) + OP_USBCMD;
    assert_ne!(
        u32::from_le_bytes(bytes[usbcmd..usbcmd + 4].try_into().expect("USBCMD")) & USBCMD_INTE,
        0
    );

    let control = config
        .read16(address, MSIX_CAP + MSIX_MESSAGE_CONTROL)
        .expect("message control");
    assert_eq!(control & MSIX_CONTROL_ENABLE, MSIX_CONTROL_ENABLE);
}

#[test]
fn msix_without_capability_keeps_polling() {
    let regs = test_mmio();
    let dma = MockDma::new(XhciLayout::new(0).unwrap().bytes());
    let mut ctrl = controller(regs, dma);
    let mut config = FakePciConfig::new();
    let address = PciAddress::new(0, 0, 0).expect("address");

    assert_eq!(
        ctrl.enable_msix(
            &mut config,
            address,
            &msix_bars(0x4000_0000, 0),
            MSIX_APIC_ID,
            MSIX_VECTOR
        ),
        Err(XhciError::NotSupported)
    );
    assert!(!ctrl.interrupts_enabled());
}

#[test]
fn msix_table_outside_bar0_uses_the_mapped_window() {
    use crate::pci::msix::{MSIX_CONTROL_ENABLE, MSIX_MESSAGE_CONTROL};

    let regs = test_mmio();
    let dma = MockDma::new(XhciLayout::new(0).unwrap().bytes());
    let mut ctrl = controller(regs, dma);
    let mut config = msix_config(1, 3);
    let address = PciAddress::new(0, 0, 0).expect("address");

    assert_eq!(
        ctrl.enable_msix(
            &mut config,
            address,
            &msix_bars(0x4000_0000, 3),
            MSIX_APIC_ID,
            MSIX_VECTOR
        ),
        Err(XhciError::NotSupported)
    );

    let window_phys = NEXT_MMIO.fetch_add(MMIO_LEN as u64, Ordering::Relaxed);
    let mut window =
        MmioRegion::test_buffer(PhysAddr::new(window_phys), MMIO_LEN).expect("table window");
    let vectors = ctrl
        .enable_msix_with_table(
            &mut config,
            address,
            &msix_bars(0x4000_0000, 3),
            &mut window,
            MSIX_APIC_ID,
            MSIX_VECTOR,
        )
        .expect("enable MSI-X with window");
    assert_eq!(vectors, 1);
    assert!(ctrl.interrupts_enabled());
    let table = MSIX_TABLE as usize;
    assert_eq!(
        u32::from_le_bytes(
            window.test_bytes()[table..table + 4]
                .try_into()
                .expect("addr")
        ),
        0xfee2_0000
    );
    let control = config
        .read16(address, MSIX_CAP + MSIX_MESSAGE_CONTROL)
        .expect("message control");
    assert_eq!(control & MSIX_CONTROL_ENABLE, MSIX_CONTROL_ENABLE);
}
