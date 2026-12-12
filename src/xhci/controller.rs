//! xHCI controller: BAR0 reset, rings, contexts, ports, control transfers and
//! the boot-keyboard interrupt endpoint.
//!
//! The controller is transport-agnostic on purpose: registers go through
//! [`MmioAccess`] and every DMA structure through [`XhciDma`], so the same code
//! runs against a real [`MmioRegion`](kernel_core::mmio::MmioRegion) +
//! [`DmaBuffer`](kernel_core::dma::DmaBuffer) in the kernel and against host
//! mocks in unit tests. No `unsafe` is needed here.
//!
//! Bring-up order (xHCI 1.1):
//!
//! 1. validate `CAPLENGTH`, `HCSPARAMS1/2`, `HCCPARAMS`, `DBOFF` and `RTSOFF`;
//! 2. halt and reset the controller (`USBCMD.RST`), wait for `CNR` to clear;
//! 3. program `CONFIG`, `DCBAAP`, `CRCR`, the scratchpad array, the event ring
//!    segment table and interrupter 0, then set `USBCMD.RUN`;
//! 4. reset the first connected root port and run Enable Slot / Address Device
//!    (EP0 max packet 8), read the device and configuration descriptors,
//!    Evaluate Context to the real EP0 packet size, Set Configuration,
//!    select the HID boot protocol and Configure Endpoint for the interrupt IN
//!    endpoint;
//! 5. poll the event ring and submit one Interrupt IN TRB at a time, decoding
//!    eight-byte boot reports into evdev key edges.
//!
//! Limits: polling with an optional MSI-X path ([`XhciController::enable_msix`]
//! sets `IMAN.IE`; [`XhciController::poll_events`] always drains the event ring
//! as the safety net), one boot keyboard on a root port, 32/64-byte contexts,
//! one event ring segment and no streams/isochronous transfers. Command and
//! transfer completion budgets are bounded; every failure is a typed
//! [`XhciError`] and never a panic. The DMA window is never released because
//! `DmaBuffer` has no free path yet.

use core::sync::atomic::{Ordering, fence};

use kernel_core::dma::DmaBuffer;
use kernel_core::mem::{PAGE_SIZE, PhysAddr};
use kernel_core::mmio::MmioAccess;
use kernel_core::{KernelError, KernelResult};

use crate::pci::{
    BAR_COUNT, Bar, CAP_ID_MSIX, MsixCapability, MsixTable, PciAddress, PciConfig, find_capability,
    x86_msi_address, x86_msi_data,
};

use super::hid::{self, BootKeyboard, KEY_BITMAP_BYTES, REPORT_BYTES, ReportEdges};
use super::{Trb, TrbRing, completion_code, trb_type};

/// Native page size used by every ring, context and the ERST.
const PAGE: usize = PAGE_SIZE;
/// TRBs in the command ring (one page).
const COMMAND_TRBS: u16 = 256;
/// TRBs in the event ring (one page).
const EVENT_TRBS: u16 = 256;
/// TRBs in each transfer ring (one page; only a handful are ever used).
const TRANSFER_TRBS: u16 = 256;
/// Upper bound on scratchpad buffers accepted by the layout.
pub const MAX_SCRATCHPADS: u32 = 256;
/// Context index of EP0 (Device Context Index 1).
const DCI_EP0: u8 = 1;

/// Poll iterations before a command or transfer completion is declared
/// timed out. QEMU completes commands inside the doorbell write, so the first
/// read already finds the event; the budget covers slow real controllers.
pub const MAX_POLL_ITERATIONS: u32 = 1_000_000;
/// Poll iterations while waiting for a port reset to finish.
const PORT_RESET_ITERATIONS: u32 = 500_000;
/// Largest configuration descriptor accepted by the boot-keyboard parser.
const MAX_CONFIG_BYTES: usize = 512;

// Capability registers (offsets from BAR0).
const CAP_CAPLENGTH: usize = 0x00;
const CAP_HCSPARAMS1: usize = 0x04;
const CAP_HCSPARAMS2: usize = 0x08;
const CAP_HCCPARAMS1: usize = 0x10;
const CAP_DBOFF: usize = 0x14;
const CAP_RTSOFF: usize = 0x18;

// Operational registers (relative to `CAPLENGTH`).
const OP_USBCMD: usize = 0x00;
const OP_USBSTS: usize = 0x04;
const OP_PAGESIZE: usize = 0x08;
const OP_CRCR: usize = 0x18;
const OP_DCBAAP: usize = 0x30;
const OP_CONFIG: usize = 0x38;
const OP_PORTS: usize = 0x400;

// USBCMD bits.
const USBCMD_RUN: u32 = 1 << 0;
const USBCMD_HCRST: u32 = 1 << 1;
const USBCMD_INTE: u32 = 1 << 2;
// USBSTS bits.
const USBSTS_HCH: u32 = 1 << 0;
const USBSTS_CNR: u32 = 1 << 11;

// PORTSC bits.
const PORTSC_CCS: u32 = 1 << 0;
const PORTSC_PED: u32 = 1 << 1;
const PORTSC_PR: u32 = 1 << 4;
const PORTSC_PP: u32 = 1 << 9;
const PORTSC_SPEED_SHIFT: u32 = 10;
const PORTSC_SPEED_MASK: u32 = 0xf << PORTSC_SPEED_SHIFT;
const PORTSC_PIC_MASK: u32 = 0x3 << 14;
const PORTSC_CSC: u32 = 1 << 17;
const PORTSC_PEC: u32 = 1 << 18;
const PORTSC_WRC: u32 = 1 << 19;
const PORTSC_OCC: u32 = 1 << 20;
const PORTSC_PRC: u32 = 1 << 21;
const PORTSC_PLC: u32 = 1 << 22;
const PORTSC_CEC: u32 = 1 << 23;
const PORTSC_WCE: u32 = 1 << 25;
const PORTSC_WDE: u32 = 1 << 26;
const PORTSC_WOE: u32 = 1 << 27;
/// Read/write bits preserved when writing PORTSC back.
const PORTSC_PRESERVE: u32 = PORTSC_PP | PORTSC_PIC_MASK | PORTSC_WCE | PORTSC_WDE | PORTSC_WOE;
/// Write-1-to-clear change bits.
const PORTSC_CHANGE: u32 =
    PORTSC_CSC | PORTSC_PEC | PORTSC_WRC | PORTSC_OCC | PORTSC_PRC | PORTSC_PLC | PORTSC_CEC;

// Interrupter 0 registers (relative to RTSOFF).
const INTR0: usize = 0x20;
const IMAN_IP: u32 = 1 << 0;
const IMAN_IE: u32 = 1 << 1;
const ERSTSZ: usize = 0x08;
const ERSTBA: usize = 0x10;
const ERDP: usize = 0x18;
/// Event Handler Busy; written with the dequeue pointer to acknowledge events.
const ERDP_EHB: u64 = 1 << 3;

// TRB control bits used by the controller.
const TRB_CHAIN: u32 = 1 << 4;
const TRB_IOC: u32 = 1 << 5;
const TRB_IDT: u32 = 1 << 6;
const TRB_DIR_IN: u32 = 1 << 16;
const TRT_SHIFT: u32 = 16;
const TRT_NO_DATA: u32 = 0;
const TRT_IN: u32 = 3;
const LINK_TC: u32 = 1 << 1;

// Slot context fields.
const SLOT_SPEED_SHIFT: u32 = 20;
const SLOT_LAST_CTX_SHIFT: u32 = 27;
const SLOT_PORT_SHIFT: u32 = 16;

// Endpoint context fields.
const EP_STATE_RUNNING: u32 = 1;
const EP_TYPE_CTRL: u32 = 4;
const EP_TYPE_INT_IN: u32 = 7;
const EP_CERR_3: u32 = 3 << 1;
const EP_DEQ_DCS: u64 = 1;

/// Detailed controller error. No variant panics; the kernel maps it to a
/// [`KernelError`] for syscalls and logs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XhciError {
    /// A command, transfer or register wait exceeded its budget.
    Timeout,
    /// A request or DMA region violates the driver contract.
    InvalidArgument,
    /// The controller or device uses an unsupported configuration.
    NotSupported,
    /// Enable Slot reported that no device slot is free.
    NoSlots,
    /// No connected root port, or no boot keyboard was found.
    NoDevice,
    /// The controller is halted or an endpoint stalled.
    Halted,
    /// A ring has no room for another TRB.
    RingFull,
    /// A command completed with a non-success code.
    Command { trb_type: u8, code: u8 },
    /// A transfer completed with a non-success code.
    Transfer { endpoint: u8, code: u8 },
    /// An event did not match the expected TRB/endpoint.
    UnexpectedEvent { kind: u8 },
    /// An MMIO/DMA access failed below the controller layer.
    Kernel(KernelError),
}

impl From<KernelError> for XhciError {
    fn from(error: KernelError) -> Self {
        Self::Kernel(error)
    }
}

impl From<XhciError> for KernelError {
    fn from(error: XhciError) -> Self {
        match error {
            XhciError::Timeout => KernelError::Timeout,
            XhciError::InvalidArgument => KernelError::InvalidArgument,
            XhciError::NotSupported => KernelError::NotSupported,
            XhciError::NoSlots | XhciError::NoDevice => KernelError::NotFound,
            XhciError::Halted => KernelError::Io,
            XhciError::RingFull => KernelError::Busy,
            XhciError::Command { .. } | XhciError::Transfer { .. } => KernelError::Io,
            XhciError::UnexpectedEvent { .. } => KernelError::Corrupted,
            XhciError::Kernel(error) => error,
        }
    }
}

impl XhciError {
    /// Short stable name for boot logs.
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::InvalidArgument => "invalid-argument",
            Self::NotSupported => "not-supported",
            Self::NoSlots => "no-slots",
            Self::NoDevice => "no-device",
            Self::Halted => "halted",
            Self::RingFull => "ring-full",
            Self::Command { .. } => "command",
            Self::Transfer { .. } => "transfer",
            Self::UnexpectedEvent { .. } => "unexpected-event",
            Self::Kernel(_) => "kernel",
        }
    }
}

impl core::fmt::Display for XhciError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Timeout => write!(f, "completion timeout"),
            Self::InvalidArgument => write!(f, "invalid argument"),
            Self::NotSupported => write!(f, "unsupported controller configuration"),
            Self::NoSlots => write!(f, "no device slots available"),
            Self::NoDevice => write!(f, "no boot keyboard"),
            Self::Halted => write!(f, "controller halted"),
            Self::RingFull => write!(f, "ring full"),
            Self::Command { trb_type, code } => {
                write!(f, "command {trb_type} failed with code {code}")
            }
            Self::Transfer { endpoint, code } => {
                write!(f, "endpoint {endpoint} transfer failed with code {code}")
            }
            Self::UnexpectedEvent { kind } => write!(f, "unexpected event type {kind}"),
            Self::Kernel(error) => write!(f, "kernel error: {error:?}"),
        }
    }
}

/// Access to one contiguous DMA window.
///
/// Implementations must expose the physical base and allow volatile byte
/// access inside `0..len`. The controller only asks for offsets produced by
/// [`XhciLayout`] and never crosses the window end.
pub trait XhciDma {
    fn phys(&self) -> PhysAddr;
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn read(&self, offset: usize, out: &mut [u8]) -> KernelResult<()>;
    fn write(&mut self, offset: usize, data: &[u8]) -> KernelResult<()>;
}

impl XhciDma for DmaBuffer {
    fn phys(&self) -> PhysAddr {
        DmaBuffer::phys(self)
    }

    fn len(&self) -> usize {
        DmaBuffer::len(self)
    }

    fn read(&self, offset: usize, out: &mut [u8]) -> KernelResult<()> {
        self.read_bytes(offset, out).ok_or(KernelError::Corrupted)
    }

    fn write(&mut self, offset: usize, data: &[u8]) -> KernelResult<()> {
        self.write_bytes(offset, data).ok_or(KernelError::Corrupted)
    }
}

/// Byte offsets of every structure inside the contiguous DMA window.
///
/// Every structure starts on a page boundary, which satisfies the xHCI
/// alignment rules for rings (64 B), the ERST (64 B), the DCBAA (64 B) and the
/// contexts (64 B) with room to spare.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct XhciLayout {
    /// Command ring (256 TRBs).
    pub command_ring: usize,
    /// Event ring segment (256 TRBs).
    pub event_ring: usize,
    /// Event Ring Segment Table (one 16-byte entry).
    pub erst: usize,
    /// Device Context Base Address Array (one page, up to 511 slots).
    pub dcbaa: usize,
    /// Scratchpad Buffer Array (one page, up to 512 entries).
    pub scratchpad_array: usize,
    /// First scratchpad buffer page.
    pub scratchpad_buffers: usize,
    /// Input Context (four contexts are used).
    pub input_context: usize,
    /// Device Context (33 contexts).
    pub device_context: usize,
    /// EP0 transfer ring (256 TRBs).
    pub ep0_ring: usize,
    /// Interrupt IN transfer ring (256 TRBs).
    pub ep1_ring: usize,
    /// Descriptor and HID report staging page.
    pub data: usize,
    scratchpads: u32,
    total: usize,
}

impl XhciLayout {
    /// Compute the layout for `scratchpads` scratchpad buffers.
    ///
    /// Rejects more than [`MAX_SCRATCHPADS`] buffers.
    pub fn new(scratchpads: u32) -> Result<Self, XhciError> {
        if scratchpads > MAX_SCRATCHPADS {
            return Err(XhciError::NotSupported);
        }
        let mut next = 0usize;
        let command_ring = take_page(&mut next);
        let event_ring = take_page(&mut next);
        let erst = take_page(&mut next);
        let dcbaa = take_page(&mut next);
        let scratchpad_array = take_page(&mut next);
        let scratchpad_buffers = next;
        next = next
            .checked_add(scratchpads as usize * PAGE)
            .ok_or(XhciError::InvalidArgument)?;
        let input_context = take_page(&mut next);
        let device_context = take_page(&mut next);
        let ep0_ring = take_page(&mut next);
        let ep1_ring = take_page(&mut next);
        let data = take_page(&mut next);
        Ok(Self {
            command_ring,
            event_ring,
            erst,
            dcbaa,
            scratchpad_array,
            scratchpad_buffers,
            input_context,
            device_context,
            ep0_ring,
            ep1_ring,
            data,
            scratchpads,
            total: next,
        })
    }

    /// Total bytes occupied, page aligned.
    pub const fn bytes(&self) -> usize {
        self.total
    }

    /// Number of 4 KiB frames the window needs.
    pub const fn frames(&self) -> usize {
        self.total / PAGE
    }

    /// Scratchpad buffers requested by the controller.
    pub const fn scratchpads(&self) -> u32 {
        self.scratchpads
    }

    fn end(&self) -> usize {
        self.total
    }
}

fn take_page(next: &mut usize) -> usize {
    let offset = *next;
    *next += PAGE;
    offset
}

/// Read-only controller capabilities validated during probe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct XhciCaps {
    pub caplength: u8,
    pub hciversion: u16,
    pub max_slots: u8,
    pub max_interrupters: u16,
    pub max_ports: u8,
    pub scratchpads: u32,
    pub erst_max: u8,
    pub context_size: u8,
    pub db_offset: u32,
    pub rt_offset: u32,
}

impl XhciCaps {
    /// Read and validate the capability registers.
    pub fn read<A: MmioAccess>(regs: &A) -> Result<Self, XhciError> {
        if regs.len() < 0x20 {
            return Err(XhciError::NotSupported);
        }
        let cap = regs.read_u32(CAP_CAPLENGTH)?;
        let caplength = (cap & 0xff) as u8;
        let hciversion = (cap >> 16) as u16;
        if caplength < 0x20 {
            return Err(XhciError::NotSupported);
        }
        let hcs1 = regs.read_u32(CAP_HCSPARAMS1)?;
        let hcs2 = regs.read_u32(CAP_HCSPARAMS2)?;
        let hcc1 = regs.read_u32(CAP_HCCPARAMS1)?;
        let max_slots = (hcs1 & 0xff) as u8;
        if max_slots == 0 {
            return Err(XhciError::NotSupported);
        }
        // HCSPARAMS1: interrupts 18:8 (11 bits), ports 31:24.
        let max_interrupters = ((hcs1 >> 8) & 0x7ff) as u16;
        let max_ports = (hcs1 >> 24) as u8;
        if max_interrupters == 0 || max_ports == 0 {
            return Err(XhciError::NotSupported);
        }
        // HCSPARAMS2: scratchpad count = ((bits 25:21) << 5) | bits 31:27.
        let scratchpads = (((hcs2 >> 21) & 0x1f) << 5) | ((hcs2 >> 27) & 0x1f);
        let erst_max = ((hcs2 >> 4) & 0xf) as u8;
        // HCCPARAMS1 bit 2 selects 64-byte contexts.
        let context_size = if hcc1 & (1 << 2) != 0 { 64 } else { 32 };
        let db_offset = regs.read_u32(CAP_DBOFF)? & !0x3;
        let rt_offset = regs.read_u32(CAP_RTSOFF)? & !0x1f;
        if db_offset == 0 || rt_offset == 0 {
            return Err(XhciError::NotSupported);
        }
        let caps = Self {
            caplength,
            hciversion,
            max_slots,
            max_interrupters,
            max_ports,
            scratchpads,
            erst_max,
            context_size,
            db_offset,
            rt_offset,
        };
        caps.validate_window(regs.len())?;
        Ok(caps)
    }

    /// Validate that every register block used by the driver is mapped.
    fn validate_window(&self, len: u64) -> Result<(), XhciError> {
        let len = usize::try_from(len).map_err(|_| XhciError::NotSupported)?;
        let op_base = self.caplength as usize;
        let port_bytes = 0x10usize
            .checked_mul(self.max_ports as usize)
            .ok_or(XhciError::NotSupported)?;
        let oper_end = op_base
            .checked_add(OP_PORTS)
            .and_then(|value| value.checked_add(port_bytes))
            .ok_or(XhciError::NotSupported)?;
        let db_end = (self.db_offset as usize)
            .checked_add(4)
            .ok_or(XhciError::NotSupported)?;
        let runtime_end = (self.rt_offset as usize)
            .checked_add(INTR0)
            .and_then(|value| value.checked_add(0x20))
            .ok_or(XhciError::NotSupported)?;
        if oper_end > len || db_end > len || runtime_end > len {
            return Err(XhciError::NotSupported);
        }
        if usize::from(self.caplength) > self.db_offset as usize {
            return Err(XhciError::NotSupported);
        }
        Ok(())
    }
}

/// Read the scratchpad count and compute the DMA layout for `regs`.
///
/// The kernel glue calls this before allocating the contiguous window; the
/// controller re-reads the same registers in [`XhciController::start`] and
/// validates the window size.
pub fn probe_layout<A: MmioAccess>(regs: &A) -> Result<XhciLayout, XhciError> {
    let caps = XhciCaps::read(regs)?;
    XhciLayout::new(caps.scratchpads)
}

/// Device descriptor fields needed for enumeration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceDescriptor {
    pub max_packet0: u8,
    pub vendor: u16,
    pub product: u16,
    pub version: u16,
    pub configurations: u8,
}

/// Boot-keyboard interface and interrupt endpoint from a configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyboardConfig {
    pub config_value: u8,
    pub interface: u8,
    pub endpoint: u8,
    pub max_packet: u16,
    pub interval: u8,
    pub report_length: u16,
}

/// Parse an 18-byte device descriptor.
pub fn parse_device_descriptor(bytes: &[u8]) -> Result<DeviceDescriptor, XhciError> {
    if bytes.len() < 18 || bytes[0] != 18 || bytes[1] != 1 {
        return Err(XhciError::NotSupported);
    }
    let max_packet0 = bytes[7];
    if !matches!(max_packet0, 8 | 16 | 32 | 64) {
        return Err(XhciError::NotSupported);
    }
    Ok(DeviceDescriptor {
        max_packet0,
        vendor: u16::from_le_bytes([bytes[8], bytes[9]]),
        product: u16::from_le_bytes([bytes[10], bytes[11]]),
        version: u16::from_le_bytes([bytes[12], bytes[13]]),
        configurations: bytes[17],
    })
}

/// Parse a configuration descriptor blob and locate the boot-keyboard endpoint.
///
/// Accepts the first interface with class HID (3), subclass boot (1), protocol
/// keyboard (1) and one interrupt IN endpoint. Report-protocol-only keyboards
/// and composite devices with a different layout are rejected with
/// [`XhciError::NotSupported`] instead of guessing.
pub fn parse_config_descriptor(bytes: &[u8]) -> Result<KeyboardConfig, XhciError> {
    if bytes.len() < 9 || bytes[0] < 9 || bytes[1] != 2 {
        return Err(XhciError::NotSupported);
    }
    let total = usize::from(u16::from_le_bytes([bytes[2], bytes[3]]));
    if total < 9 || total > bytes.len() {
        return Err(XhciError::NotSupported);
    }
    let config_value = bytes[5];
    let mut offset = bytes[0] as usize;
    let mut boot_interface = None;
    let mut in_boot_interface = false;
    let mut endpoint = 0u8;
    let mut max_packet = 0u16;
    let mut interval = 0u8;
    let mut report_length = 0u16;
    while offset + 2 <= total {
        let length = bytes[offset] as usize;
        let kind = bytes[offset + 1];
        if length < 2 || offset + length > total {
            return Err(XhciError::NotSupported);
        }
        match kind {
            4 if length >= 9 => {
                let class = bytes[offset + 5];
                let subclass = bytes[offset + 6];
                let protocol = bytes[offset + 7];
                in_boot_interface = class == 3 && subclass == 1 && protocol == 1;
                if in_boot_interface {
                    boot_interface = Some(bytes[offset + 2]);
                }
            }
            0x21 if length >= 9 && in_boot_interface => {
                report_length = u16::from_le_bytes([bytes[offset + 7], bytes[offset + 8]]);
            }
            5 if length >= 7 => {
                let address = bytes[offset + 2];
                let attributes = bytes[offset + 3];
                let packet = u16::from_le_bytes([bytes[offset + 4], bytes[offset + 5]]) & 0x7ff;
                if in_boot_interface
                    && endpoint == 0
                    && address & 0x80 != 0
                    && attributes & 0x3 == 0x3
                {
                    endpoint = address;
                    max_packet = packet;
                    interval = bytes[offset + 6];
                }
            }
            _ => {}
        }
        offset += length;
    }
    let interface = boot_interface.ok_or(XhciError::NotSupported)?;
    if endpoint == 0
        || max_packet == 0
        || max_packet > 64
        || config_value == 0
        || report_length == 0
    {
        return Err(XhciError::NotSupported);
    }
    Ok(KeyboardConfig {
        config_value,
        interface,
        endpoint,
        max_packet,
        interval,
        report_length,
    })
}

/// Encode one TRB in the little-endian wire layout.
pub fn encode_trb(trb: Trb) -> [u8; 16] {
    let mut bytes = [0u8; 16];
    bytes[0..8].copy_from_slice(&trb.parameter.to_le_bytes());
    bytes[8..12].copy_from_slice(&trb.status.to_le_bytes());
    bytes[12..16].copy_from_slice(&trb.control.to_le_bytes());
    bytes
}

/// Decode one 16-byte TRB.
pub fn decode_trb(bytes: &[u8; 16]) -> Trb {
    Trb {
        parameter: u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]),
        status: u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
        control: u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]),
    }
}

fn control_word(kind: u8) -> u32 {
    Trb::control_word(kind, false)
}

fn slot_context(speed: u8, port: u8, last_context: u8) -> [u32; 4] {
    [
        (u32::from(speed) << SLOT_SPEED_SHIFT) | (u32::from(last_context) << SLOT_LAST_CTX_SHIFT),
        u32::from(port) << SLOT_PORT_SHIFT,
        0,
        0,
    ]
}

fn endpoint_context(ep_type: u32, max_packet: u16, interval: u8, dequeue: u64) -> [u32; 5] {
    [
        EP_STATE_RUNNING | (u32::from(interval) << 16),
        (ep_type << 3) | ((u32::from(max_packet)) << 16) | EP_CERR_3,
        dequeue as u32,
        (dequeue >> 32) as u32,
        REPORT_BYTES as u32,
    ]
}

fn input_control_context(drop: u32, add: u32) -> [u32; 8] {
    [drop, add, 0, 0, 0, 0, 0, 0]
}

fn setup_packet(request_type: u8, request: u8, value: u16, index: u16, length: u16) -> u64 {
    u64::from(request_type)
        | (u64::from(request) << 8)
        | (u64::from(value) << 16)
        | (u64::from(index) << 32)
        | (u64::from(length) << 48)
}

/// `GET_DESCRIPTOR` device-to-host request.
const GET_DESCRIPTOR: u8 = 0x06;
/// `SET_CONFIGURATION` host-to-device request.
const SET_CONFIGURATION: u8 = 0x09;
/// HID class `SET_PROTOCOL` request.
const SET_PROTOCOL: u8 = 0x0b;
/// HID class request type: host-to-device, class, interface.
const HID_INTERFACE_REQUEST: u8 = 0x21;
/// Descriptor type: device.
const DESCRIPTOR_DEVICE: u8 = 0x01;
/// Descriptor type: configuration.
const DESCRIPTOR_CONFIGURATION: u8 = 0x02;

fn event_completion_code(trb: Trb) -> u8 {
    (trb.status >> 24) as u8
}

fn event_slot_id(trb: Trb) -> u8 {
    (trb.control >> 24) as u8
}

fn event_endpoint_id(trb: Trb) -> u8 {
    ((trb.control >> 16) & 0x1f) as u8
}

fn event_residual(trb: Trb) -> u32 {
    trb.status & 0x00ff_ffff
}

fn is_transfer_success(code: u8) -> bool {
    code == completion_code::SUCCESS || code == completion_code::SHORT_PACKET
}

/// Sink for decoded evdev key edges; the kernel adapter feeds the shared
/// [`EventQueue`](kernel_gfx::input::EventQueue) and injects timestamps.
pub trait HostEventSink {
    fn push_event(&mut self, type_: u16, code: u16, value: i32) -> bool;
}

/// Summary of one [`XhciController::poll_events`] call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct XhciPollReport {
    pub reports: u32,
    pub events: u32,
    pub batches: u32,
    pub dropped: u32,
    pub port_events: u32,
    pub spurious: u32,
}

/// Keyboard identity exposed to the evdev node.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyboardInfo {
    pub vendor: u16,
    pub product: u16,
    pub version: u16,
    pub port: u8,
    pub speed: u8,
    pub endpoint: u8,
    pub max_packet: u16,
    pub interval: u8,
    pub report_length: u16,
}

impl KeyboardInfo {
    /// USB device context index (DCI) for the interrupt IN endpoint.
    ///
    /// DCI 1 is EP0; IN endpoints are odd (`2 * endpoint + 1`).
    pub const fn endpoint_dci(&self) -> u8 {
        ((self.endpoint & 0x0f) << 1) | 1
    }

    /// `EVIOCGID` bus type: `BUS_USB`.
    pub const fn bustype(&self) -> u16 {
        3
    }
}

/// A ready xHCI controller with one enumerated boot keyboard.
pub struct XhciController<A: MmioAccess, D: XhciDma> {
    regs: A,
    dma: D,
    layout: XhciLayout,
    caps: XhciCaps,
    command: TrbRing,
    event: TrbRing,
    ep0: TrbRing,
    ep1: TrbRing,
    keyboard: BootKeyboard,
    info: KeyboardInfo,
    slot: u8,
    ep1_dci: u8,
    ep1_in_flight: bool,
    halted: bool,
    poll_limit: u32,
    interrupts_enabled: bool,
}

impl<A: MmioAccess, D: XhciDma> XhciController<A, D> {
    /// Reset, program and enumerate the controller.
    ///
    /// The DMA window must be at least
    /// [`probe_layout`]`(regs)?.frames()` frames. On success the controller
    /// is running and the interrupt endpoint has been configured; the first
    /// Interrupt IN TRB is submitted by the first [`Self::poll_events`].
    pub fn start(regs: A, dma: D) -> Result<Self, XhciError> {
        let caps = XhciCaps::read(&regs)?;
        let layout = XhciLayout::new(caps.scratchpads)?;
        if dma.phys().get() == 0
            || !dma.phys().get().is_multiple_of(64)
            || dma.len() < layout.bytes()
        {
            return Err(XhciError::InvalidArgument);
        }
        let command = TrbRing::new(dma_address(&dma, layout.command_ring)?, COMMAND_TRBS)?;
        let event = TrbRing::new(dma_address(&dma, layout.event_ring)?, EVENT_TRBS)?;
        let ep0 = TrbRing::new(dma_address(&dma, layout.ep0_ring)?, TRANSFER_TRBS)?;
        let ep1 = TrbRing::new(dma_address(&dma, layout.ep1_ring)?, TRANSFER_TRBS)?;
        let mut controller = Self {
            regs,
            dma,
            layout,
            caps,
            command,
            event,
            ep0,
            ep1,
            keyboard: BootKeyboard::new(),
            info: KeyboardInfo::default(),
            slot: 0,
            ep1_dci: 0,
            ep1_in_flight: false,
            halted: false,
            poll_limit: MAX_POLL_ITERATIONS,
            interrupts_enabled: false,
        };
        controller.reset()?;
        controller.program()?;
        controller.run()?;
        controller.no_op()?;
        controller.enumerate()?;
        Ok(controller)
    }

    /// Enumerated keyboard identity.
    pub const fn info(&self) -> &KeyboardInfo {
        &self.info
    }

    /// Validated capability registers.
    pub const fn caps(&self) -> &XhciCaps {
        &self.caps
    }

    /// DMA layout in use.
    pub const fn layout(&self) -> &XhciLayout {
        &self.layout
    }

    /// Whether MSI-X is enabled and interrupter 0 asserts `IMAN.IE`.
    pub const fn interrupts_enabled(&self) -> bool {
        self.interrupts_enabled
    }

    /// Program MSI-X entry 0, enable the capability and set `IMAN.IE`.
    ///
    /// The table must live in BAR0 (`BIR=0`), the layout used by the QEMU
    /// xHCI function; the controller's `regs` mapping is used as the table
    /// window. The caller registers the handler for `vector` first. Polling
    /// remains active, so an interrupt lost while masked is still drained.
    #[allow(clippy::too_many_arguments)]
    pub fn enable_msix<C: PciConfig>(
        &mut self,
        config: &mut C,
        address: PciAddress,
        bars: &[Bar; BAR_COUNT as usize],
        apic_id: u8,
        vector: u8,
    ) -> Result<usize, XhciError> {
        let capability = find_capability(config, address, CAP_ID_MSIX)
            .map_err(map_pci_error)?
            .ok_or(XhciError::NotSupported)?;
        let msix = MsixCapability::parse(config, address, capability)?;
        if msix.table_bar() != 0 {
            return Err(XhciError::NotSupported);
        }
        let vectors =
            program_msix_table(config, address, bars, msix, &mut self.regs, apic_id, vector)?;
        self.enable_interrupter(vectors)
    }

    /// Program MSI-X entry 0 through an explicitly mapped table window.
    ///
    /// Used when the capability places the table in a BAR other than BAR0.
    #[allow(clippy::too_many_arguments)]
    pub fn enable_msix_with_table<C: PciConfig, W: MmioAccess>(
        &mut self,
        config: &mut C,
        address: PciAddress,
        bars: &[Bar; BAR_COUNT as usize],
        table_window: &mut W,
        apic_id: u8,
        vector: u8,
    ) -> Result<usize, XhciError> {
        let capability = find_capability(config, address, CAP_ID_MSIX)
            .map_err(map_pci_error)?
            .ok_or(XhciError::NotSupported)?;
        let msix = MsixCapability::parse(config, address, capability)?;
        let vectors =
            program_msix_table(config, address, bars, msix, table_window, apic_id, vector)?;
        self.enable_interrupter(vectors)
    }

    /// Clear `IMAN.IP`, enable `USBCMD.INTE` and set `IMAN.IE`.
    ///
    /// `USBCMD.INTE` gates every interrupter: without it the host controller
    /// never raises a message even when `IMAN.IE` and `IMAN.IP` are set.
    /// Polling still drains the ring.
    fn enable_interrupter(&mut self, vectors: usize) -> Result<usize, XhciError> {
        let command = self.op_read(OP_USBCMD)?;
        self.op_write(OP_USBCMD, command | USBCMD_INTE)?;
        self.intr_write(0x00, IMAN_IE)?;
        self.interrupts_enabled = true;
        Ok(vectors)
    }

    /// Slot id assigned to the keyboard (0 before enumeration).
    pub const fn slot_id(&self) -> u8 {
        self.slot
    }

    /// True while the keyboard is expected to deliver events.
    pub const fn is_ready(&self) -> bool {
        self.slot != 0 && !self.halted
    }

    /// Drain completed events and keep one Interrupt IN TRB armed.
    ///
    /// Non-blocking: the event ring is inspected once, and at most one new
    /// transfer is submitted per call. Errors mark the endpoint halted so a
    /// broken/stalled keyboard stops consuming poll time; the boot path and
    /// the evdev node remain valid.
    pub fn poll_events<S: HostEventSink>(
        &mut self,
        sink: &mut S,
    ) -> Result<XhciPollReport, XhciError> {
        if !self.is_ready() {
            return Err(XhciError::NoDevice);
        }
        let mut report = XhciPollReport::default();
        for _ in 0..EVENT_TRBS {
            let Some(trb) = self.pop_event()? else {
                break;
            };
            match trb.trb_type() {
                trb_type::TRANSFER_EVENT => {
                    let endpoint = event_endpoint_id(trb);
                    let code = event_completion_code(trb);
                    if endpoint == self.ep1_dci {
                        self.ep1_in_flight = false;
                        if !is_transfer_success(code) {
                            self.halted = true;
                            return Err(XhciError::Transfer { endpoint, code });
                        }
                        let residual = event_residual(trb) as usize;
                        if residual <= REPORT_BYTES {
                            let received = REPORT_BYTES - residual;
                            if received == REPORT_BYTES {
                                let mut bytes = [0u8; REPORT_BYTES];
                                self.dma.read(self.layout.data, &mut bytes)?;
                                self.decode_report(&bytes, sink, &mut report);
                            }
                        }
                    } else {
                        report.spurious = report.spurious.saturating_add(1);
                    }
                }
                trb_type::PORT_STATUS_CHANGE => {
                    report.port_events = report.port_events.saturating_add(1);
                }
                _ => {
                    report.spurious = report.spurious.saturating_add(1);
                }
            }
        }
        if !self.ep1_in_flight && !self.halted {
            self.submit_interrupt_in()?;
        }
        Ok(report)
    }

    fn decode_report<S: HostEventSink>(
        &mut self,
        bytes: &[u8; REPORT_BYTES],
        sink: &mut S,
        report: &mut XhciPollReport,
    ) {
        let mut edges = ReportEdges::default();
        let count = self.keyboard.update(bytes, &mut edges);
        if count == 0 {
            return;
        }
        report.reports = report.reports.saturating_add(1);
        for edge in edges.as_slice() {
            if sink.push_event(hid::EV_KEY, edge.code, edge.value) {
                report.events = report.events.saturating_add(1);
            } else {
                report.dropped = report.dropped.saturating_add(1);
            }
        }
        if sink.push_event(hid::EV_SYN, hid::SYN_REPORT, 0) {
            report.events = report.events.saturating_add(1);
        } else {
            report.dropped = report.dropped.saturating_add(1);
        }
        report.batches = report.batches.saturating_add(1);
    }

    // -- register access ---------------------------------------------------

    fn op_read(&self, offset: usize) -> Result<u32, XhciError> {
        let offset = usize::from(self.caps.caplength)
            .checked_add(offset)
            .ok_or(XhciError::InvalidArgument)?;
        Ok(self.regs.read_u32(offset)?)
    }

    fn op_write(&mut self, offset: usize, value: u32) -> Result<(), XhciError> {
        let offset = usize::from(self.caps.caplength)
            .checked_add(offset)
            .ok_or(XhciError::InvalidArgument)?;
        self.regs.write_u32(offset, value)?;
        Ok(())
    }

    fn write_u64_split(&mut self, offset: usize, value: u64) -> Result<(), XhciError> {
        self.regs.write_u32(offset, value as u32)?;
        self.regs.write_u32(offset + 4, (value >> 32) as u32)?;
        fence(Ordering::SeqCst);
        Ok(())
    }

    fn port_offset(&self, port: u8) -> Result<usize, XhciError> {
        if port == 0 || port > self.caps.max_ports {
            return Err(XhciError::InvalidArgument);
        }
        Ok(OP_PORTS + 0x10 * (usize::from(port) - 1))
    }

    fn port_read(&self, port: u8) -> Result<u32, XhciError> {
        self.op_read(self.port_offset(port)?)
    }

    fn port_write(&mut self, port: u8, value: u32) -> Result<(), XhciError> {
        self.op_write(self.port_offset(port)?, value)
    }

    fn doorbell(&mut self, slot: u8, value: u32) -> Result<(), XhciError> {
        let offset = (self.caps.db_offset as usize)
            .checked_add(4 * usize::from(slot))
            .ok_or(XhciError::InvalidArgument)?;
        fence(Ordering::SeqCst);
        self.regs.write_u32(offset, value)?;
        Ok(())
    }

    fn intr_write(&mut self, offset: usize, value: u32) -> Result<(), XhciError> {
        let offset = (self.caps.rt_offset as usize)
            .checked_add(INTR0)
            .and_then(|base| base.checked_add(offset))
            .ok_or(XhciError::InvalidArgument)?;
        self.regs.write_u32(offset, value)?;
        Ok(())
    }

    fn intr_write_u64(&mut self, offset: usize, value: u64) -> Result<(), XhciError> {
        let base = (self.caps.rt_offset as usize)
            .checked_add(INTR0)
            .and_then(|base| base.checked_add(offset))
            .ok_or(XhciError::InvalidArgument)?;
        self.regs.write_u32(base, value as u32)?;
        self.regs.write_u32(base + 4, (value >> 32) as u32)?;
        fence(Ordering::SeqCst);
        Ok(())
    }

    // -- DMA helpers -------------------------------------------------------

    fn dma_address(&self, offset: usize) -> Result<PhysAddr, XhciError> {
        let end = offset.checked_add(16).ok_or(XhciError::InvalidArgument)?;
        if end > self.layout.end() || end > self.dma.len() {
            return Err(XhciError::InvalidArgument);
        }
        self.dma
            .phys()
            .get()
            .checked_add(offset as u64)
            .map(PhysAddr::new)
            .ok_or(XhciError::InvalidArgument)
    }

    fn dma_offset(&self, address: PhysAddr) -> Result<usize, XhciError> {
        let offset = address
            .get()
            .checked_sub(self.dma.phys().get())
            .ok_or(XhciError::InvalidArgument)?;
        let offset = usize::try_from(offset).map_err(|_| XhciError::InvalidArgument)?;
        if offset
            .checked_add(16)
            .is_none_or(|end| end > self.dma.len() || end > self.layout.end())
        {
            return Err(XhciError::InvalidArgument);
        }
        Ok(offset)
    }

    fn read_trb(&self, address: PhysAddr) -> Result<Trb, XhciError> {
        let offset = self.dma_offset(address)?;
        let mut bytes = [0u8; 16];
        self.dma.read(offset, &mut bytes)?;
        Ok(decode_trb(&bytes))
    }

    fn write_trb(&mut self, address: PhysAddr, trb: Trb) -> Result<(), XhciError> {
        let offset = self.dma_offset(address)?;
        self.dma.write(offset, &encode_trb(trb))?;
        fence(Ordering::SeqCst);
        Ok(())
    }

    fn write_dwords(&mut self, offset: usize, dwords: &[u32]) -> Result<(), XhciError> {
        let mut bytes = [0u8; 32];
        if dwords.len() * 4 > bytes.len() {
            return Err(XhciError::InvalidArgument);
        }
        for (index, dword) in dwords.iter().enumerate() {
            bytes[index * 4..index * 4 + 4].copy_from_slice(&dword.to_le_bytes());
        }
        if offset
            .checked_add(dwords.len() * 4)
            .is_none_or(|end| end > self.layout.end() || end > self.dma.len())
        {
            return Err(XhciError::InvalidArgument);
        }
        self.dma.write(offset, &bytes[..dwords.len() * 4])?;
        Ok(())
    }

    fn zero_range(&mut self, offset: usize, len: usize) -> Result<(), XhciError> {
        let zeroes = [0u8; 64];
        let end = offset.checked_add(len).ok_or(XhciError::InvalidArgument)?;
        if end > self.layout.end() || end > self.dma.len() {
            return Err(XhciError::InvalidArgument);
        }
        let mut cursor = offset;
        while cursor < end {
            let chunk = (end - cursor).min(zeroes.len());
            self.dma.write(cursor, &zeroes[..chunk])?;
            cursor += chunk;
        }
        Ok(())
    }

    // -- reset and programming --------------------------------------------

    fn reset(&mut self) -> Result<(), XhciError> {
        let command = self.op_read(OP_USBCMD)?;
        if command & USBCMD_RUN != 0 {
            self.op_write(OP_USBCMD, command & !USBCMD_RUN)?;
            self.wait_halted()?;
        }
        self.op_write(OP_USBCMD, USBCMD_HCRST)?;
        let mut spins = 0u32;
        loop {
            let command = self.op_read(OP_USBCMD)?;
            if command & USBCMD_HCRST == 0 {
                break;
            }
            spins += 1;
            if spins >= self.poll_limit {
                return Err(XhciError::Timeout);
            }
            core::hint::spin_loop();
        }
        spins = 0;
        loop {
            let status = self.op_read(OP_USBSTS)?;
            if status & USBSTS_CNR == 0 {
                return Ok(());
            }
            spins += 1;
            if spins >= self.poll_limit {
                return Err(XhciError::Timeout);
            }
            core::hint::spin_loop();
        }
    }

    fn wait_halted(&mut self) -> Result<(), XhciError> {
        for _ in 0..self.poll_limit {
            if self.op_read(OP_USBSTS)? & USBSTS_HCH != 0 {
                return Ok(());
            }
            core::hint::spin_loop();
        }
        Err(XhciError::Timeout)
    }

    fn program(&mut self) -> Result<(), XhciError> {
        let page_size = self.op_read(OP_PAGESIZE)?;
        if page_size & 1 == 0 {
            // Scratchpad buffers are one 4 KiB page each; without 4 KiB pages
            // the layout cannot be described.
            return Err(XhciError::NotSupported);
        }
        self.zero_range(self.layout.command_ring, PAGE)?;
        self.zero_range(self.layout.event_ring, PAGE)?;
        self.zero_range(self.layout.erst, PAGE)?;
        self.zero_range(self.layout.dcbaa, PAGE)?;
        self.zero_range(self.layout.scratchpad_array, PAGE)?;
        self.zero_range(
            self.layout.input_context,
            4 * usize::from(self.caps.context_size),
        )?;
        self.zero_range(
            self.layout.device_context,
            33 * usize::from(self.caps.context_size),
        )?;
        self.zero_range(self.layout.ep0_ring, PAGE)?;
        self.zero_range(self.layout.ep1_ring, PAGE)?;
        self.zero_range(self.layout.data, PAGE)?;

        // Per-ring link TRBs; the producer rewrites them with the current
        // cycle when it wraps (Linux `inc_enq_past_link` behaviour).
        self.write_ring_link(self.layout.command_ring, COMMAND_TRBS)?;
        self.write_ring_link(self.layout.ep0_ring, TRANSFER_TRBS)?;
        self.write_ring_link(self.layout.ep1_ring, TRANSFER_TRBS)?;

        // DCBAA: entry 0 is the scratchpad array, slots 1..N the device
        // contexts (written per Address Device).
        if self.caps.scratchpads != 0 {
            let array = self.dma_address(self.layout.scratchpad_array)?;
            self.write_dcb_entry(0, array.get())?;
            for index in 0..self.caps.scratchpads as usize {
                let buffer = self.dma_address(self.layout.scratchpad_buffers + index * PAGE)?;
                let offset = self.layout.scratchpad_array + index * 8;
                self.dma.write(offset, &buffer.get().to_le_bytes())?;
            }
        }

        // Event Ring Segment Table: one segment of EVENT_TRBS TRBs.
        let event = self.dma_address(self.layout.event_ring)?;
        let mut erst = [0u8; 16];
        erst[0..8].copy_from_slice(&event.get().to_le_bytes());
        erst[8..12].copy_from_slice(&(EVENT_TRBS as u32).to_le_bytes());
        self.dma.write(self.layout.erst, &erst)?;

        let command = self.dma_address(self.layout.command_ring)?;
        let dcbaa = self.dma_address(self.layout.dcbaa)?;
        let erst_base = self.dma_address(self.layout.erst)?;

        self.op_write(OP_CONFIG, u32::from(self.caps.max_slots))?;
        self.write_u64_split(usize::from(self.caps.caplength) + OP_DCBAAP, dcbaa.get())?;
        self.write_u64_split(
            usize::from(self.caps.caplength) + OP_CRCR,
            command.get() | 1, // Ring Cycle State
        )?;

        // Interrupter 0: one ERST entry, interrupts masked, dequeue at base.
        self.intr_write(0x00, IMAN_IP)?; // clear a stale pending bit, IE=0
        self.intr_write(0x04, 0)?; // IMOD
        self.intr_write(ERSTSZ, 1)?;
        self.intr_write_u64(ERSTBA, erst_base.get())?;
        self.intr_write_u64(ERDP, event.get() | ERDP_EHB)?;
        fence(Ordering::SeqCst);
        Ok(())
    }

    fn write_ring_link(&mut self, offset: usize, entries: u16) -> Result<(), XhciError> {
        let link_offset = offset
            .checked_add(usize::from(entries - 1) * 16)
            .ok_or(XhciError::InvalidArgument)?;
        let address = self.dma_address(link_offset)?;
        let base = self.dma_address(offset)?;
        self.write_trb(
            address,
            Trb::new(
                base.get(),
                0,
                control_word(trb_type::LINK) | LINK_TC | super::TRB_CYCLE,
            ),
        )
    }

    fn write_dcb_entry(&mut self, slot: u32, address: u64) -> Result<(), XhciError> {
        let offset = self.layout.dcbaa + slot as usize * 8;
        self.dma.write(offset, &address.to_le_bytes())?;
        Ok(())
    }

    fn run(&mut self) -> Result<(), XhciError> {
        self.op_write(OP_USBCMD, USBCMD_RUN)?;
        for _ in 0..self.poll_limit {
            if self.op_read(OP_USBSTS)? & USBSTS_HCH == 0 {
                return Ok(());
            }
            core::hint::spin_loop();
        }
        Err(XhciError::Timeout)
    }

    fn no_op(&mut self) -> Result<(), XhciError> {
        let address = self.push_trb(
            RingKind::Command,
            Trb::new(0, 0, control_word(trb_type::NO_OP_COMMAND)),
        )?;
        self.doorbell(0, 0)?;
        let event = self.wait_event(trb_type::COMMAND_COMPLETION, None)?;
        if event.parameter != address.get() {
            return Err(XhciError::UnexpectedEvent {
                kind: trb_type::COMMAND_COMPLETION,
            });
        }
        let code = event_completion_code(event);
        if code != completion_code::SUCCESS {
            return Err(XhciError::Command {
                trb_type: trb_type::NO_OP_COMMAND,
                code,
            });
        }
        Ok(())
    }

    // -- rings -------------------------------------------------------------

    fn ring(&mut self, ring: RingKind) -> &mut TrbRing {
        match ring {
            RingKind::Command => &mut self.command,
            RingKind::Ep0 => &mut self.ep0,
            RingKind::Ep1 => &mut self.ep1,
        }
    }

    fn push_trb(&mut self, ring: RingKind, trb: Trb) -> Result<PhysAddr, XhciError> {
        let mut cursor = *self.ring(ring);
        let entries = cursor.entries();
        let result = loop {
            let slot = cursor.advance()?;
            if slot.index + 1 == entries {
                // Re-arm the link TRB with the cycle of this pass.
                let block = *self.ring(ring);
                self.write_trb(
                    slot.address,
                    Trb::new(
                        block.base().get(),
                        0,
                        control_word(trb_type::LINK) | LINK_TC | u32::from(slot.cycle),
                    ),
                )?;
                continue;
            }
            let mut trb = trb;
            trb.control = (trb.control & !super::TRB_CYCLE) | u32::from(slot.cycle);
            self.write_trb(slot.address, trb)?;
            break slot.address;
        };
        *self.ring(ring) = cursor;
        Ok(result)
    }

    fn pop_event(&mut self) -> Result<Option<Trb>, XhciError> {
        let address = self.event.current_address()?;
        let trb = self.read_trb(address)?;
        if trb.cycle() != self.event.cycle() {
            return Ok(None);
        }
        self.event.advance()?;
        let next = self.event.current_address()?;
        self.intr_write_u64(ERDP, next.get() | ERDP_EHB)?;
        Ok(Some(trb))
    }

    fn wait_event(&mut self, kind: u8, endpoint: Option<u8>) -> Result<Trb, XhciError> {
        for _ in 0..self.poll_limit {
            if let Some(trb) = self.pop_event()? {
                let matches = trb.trb_type() == kind
                    && endpoint.is_none_or(|expected| event_endpoint_id(trb) == expected);
                if matches {
                    return Ok(trb);
                }
            }
            core::hint::spin_loop();
        }
        Err(XhciError::Timeout)
    }

    // -- commands ----------------------------------------------------------

    fn command(
        &mut self,
        kind: u8,
        parameter: u64,
        status: u32,
        slot: u8,
    ) -> Result<u8, XhciError> {
        let control = control_word(kind) | (u32::from(slot) << 24);
        let address = self.push_trb(RingKind::Command, Trb::new(parameter, status, control))?;
        self.doorbell(0, 0)?;
        let event = self.wait_event(trb_type::COMMAND_COMPLETION, None)?;
        if event.parameter != address.get() {
            return Err(XhciError::UnexpectedEvent { kind });
        }
        let code = event_completion_code(event);
        if code != completion_code::SUCCESS {
            return Err(XhciError::Command {
                trb_type: kind,
                code,
            });
        }
        Ok(event_slot_id(event))
    }

    fn enable_slot(&mut self) -> Result<u8, XhciError> {
        match self.command(trb_type::ENABLE_SLOT, 0, 0, 0) {
            Ok(slot) if slot != 0 => Ok(slot),
            Ok(_) => Err(XhciError::UnexpectedEvent {
                kind: trb_type::ENABLE_SLOT,
            }),
            Err(XhciError::Command { code, .. }) if code == completion_code::NO_SLOTS_AVAILABLE => {
                Err(XhciError::NoSlots)
            }
            Err(error) => Err(error),
        }
    }

    fn address_device(&mut self, input: PhysAddr, slot: u8) -> Result<(), XhciError> {
        self.command(trb_type::ADDRESS_DEVICE, input.get(), 0, slot)
            .map(|_| ())
    }

    fn evaluate_context(&mut self, input: PhysAddr, slot: u8) -> Result<(), XhciError> {
        self.command(trb_type::EVALUATE_CONTEXT, input.get(), 0, slot)
            .map(|_| ())
    }

    fn configure_endpoint(&mut self, input: PhysAddr, slot: u8) -> Result<(), XhciError> {
        self.command(trb_type::CONFIGURE_ENDPOINT, input.get(), 0, slot)
            .map(|_| ())
    }

    fn disable_slot(&mut self, slot: u8) {
        let _ = self.command(trb_type::DISABLE_SLOT, 0, 0, slot);
    }

    // -- ports and enumeration --------------------------------------------

    fn reset_port(&mut self, port: u8) -> Result<u32, XhciError> {
        let portsc = self.port_read(port)?;
        if portsc & PORTSC_PR != 0 {
            return Err(XhciError::Halted);
        }
        // Preserve PP/PIC/WCE/WDE/WOE, signal a reset, clear stale changes.
        self.port_write(port, (portsc & PORTSC_PRESERVE) | PORTSC_PR | PORTSC_CHANGE)?;
        let mut spins = 0u32;
        loop {
            let status = self.port_read(port)?;
            if status & PORTSC_PR == 0 {
                if status & PORTSC_PRC != 0 {
                    self.port_write(port, (status & PORTSC_PRESERVE) | PORTSC_PRC)?;
                }
                return self.port_read(port);
            }
            spins += 1;
            if spins >= PORT_RESET_ITERATIONS {
                return Err(XhciError::Timeout);
            }
            core::hint::spin_loop();
        }
    }

    fn enumerate(&mut self) -> Result<(), XhciError> {
        let mut last_error = XhciError::NoDevice;
        for port in 1..=self.caps.max_ports {
            let portsc = self.port_read(port)?;
            if portsc & PORTSC_CCS == 0 {
                continue;
            }
            let speed = ((portsc & PORTSC_SPEED_MASK) >> PORTSC_SPEED_SHIFT) as u8;
            if speed == 0 {
                last_error = XhciError::NotSupported;
                continue;
            }
            let portsc = if portsc & PORTSC_PED != 0 {
                portsc
            } else {
                match self.reset_port(port) {
                    Ok(status) => status,
                    Err(error) => {
                        last_error = error;
                        continue;
                    }
                }
            };
            if portsc & PORTSC_CCS == 0 || portsc & PORTSC_PED == 0 {
                last_error = XhciError::NoDevice;
                continue;
            }
            match self.enumerate_keyboard(port, speed) {
                Ok(()) => return Ok(()),
                Err(error) => {
                    if self.slot != 0 {
                        self.disable_slot(self.slot);
                        self.slot = 0;
                    }
                    last_error = error;
                }
            }
        }
        Err(last_error)
    }

    fn enumerate_keyboard(&mut self, port: u8, speed: u8) -> Result<(), XhciError> {
        let ctx_size = usize::from(self.caps.context_size);
        let slot = self.enable_slot()?;
        self.slot = slot;
        let device_context = self.dma_address(self.layout.device_context)?;
        self.write_dcb_entry(u32::from(slot), device_context.get())?;

        // Address Device with the default control pipe and an 8-byte packet.
        self.zero_range(self.layout.input_context, 4 * ctx_size)?;
        self.write_input_context(
            &input_control_context(0, 0x3),
            &slot_context(speed, port, DCI_EP0),
            Some(&endpoint_context(EP_TYPE_CTRL, 8, 0, self.ep0_address()?)),
        )?;
        self.address_device(self.dma_address(self.layout.input_context)?, slot)?;

        // Boot devices start with an 8-byte EP0 packet; read the descriptor
        // prefix and update the context to the reported size.
        let mut device = [0u8; 18];
        let received = self.control_in(
            setup_packet(
                0x80,
                GET_DESCRIPTOR,
                u16::from(DESCRIPTOR_DEVICE) << 8,
                0,
                8,
            ),
            8,
        )?;
        if received < 8 {
            return Err(XhciError::NotSupported);
        }
        self.dma.read(self.layout.data, &mut device[..8])?;
        let max_packet0 = device[7];
        if !matches!(max_packet0, 8 | 16 | 32 | 64) {
            return Err(XhciError::NotSupported);
        }
        if max_packet0 != 8 {
            self.zero_range(self.layout.input_context, 4 * ctx_size)?;
            self.write_input_context(
                &input_control_context(0, 0x3),
                &slot_context(speed, port, DCI_EP0),
                Some(&endpoint_context(
                    EP_TYPE_CTRL,
                    u16::from(max_packet0),
                    0,
                    self.ep0_address()?,
                )),
            )?;
            self.evaluate_context(self.dma_address(self.layout.input_context)?, slot)?;
        }

        let received = self.control_in(
            setup_packet(
                0x80,
                GET_DESCRIPTOR,
                u16::from(DESCRIPTOR_DEVICE) << 8,
                0,
                18,
            ),
            18,
        )?;
        if received < 18 {
            return Err(XhciError::NotSupported);
        }
        self.dma.read(self.layout.data, &mut device)?;
        let device = parse_device_descriptor(&device)?;
        if device.configurations == 0 {
            return Err(XhciError::NotSupported);
        }

        // Configuration header, then the full blob, then locate the boot
        // keyboard interface and its interrupt IN endpoint.
        let received = self.control_in(
            setup_packet(
                0x80,
                GET_DESCRIPTOR,
                u16::from(DESCRIPTOR_CONFIGURATION) << 8,
                0,
                9,
            ),
            9,
        )?;
        if received < 9 {
            return Err(XhciError::NotSupported);
        }
        let mut header = [0u8; 9];
        self.dma.read(self.layout.data, &mut header)?;
        let total = usize::from(u16::from_le_bytes([header[2], header[3]]));
        if !(9..=MAX_CONFIG_BYTES).contains(&total) {
            return Err(XhciError::NotSupported);
        }
        let received = self.control_in(
            setup_packet(
                0x80,
                GET_DESCRIPTOR,
                u16::from(DESCRIPTOR_CONFIGURATION) << 8,
                0,
                total as u16,
            ),
            total,
        )?;
        if received < total {
            return Err(XhciError::NotSupported);
        }
        let mut config = [0u8; MAX_CONFIG_BYTES];
        self.dma.read(self.layout.data, &mut config[..total])?;
        let keyboard = parse_config_descriptor(&config[..total])?;

        // Set Configuration (no data stage, status IN), select the HID boot
        // protocol (8-byte reports), fetch the HID report descriptor for
        // validation and add the interrupt endpoint with Configure Endpoint.
        self.control_out_no_data(setup_packet(
            0x00,
            SET_CONFIGURATION,
            u16::from(keyboard.config_value),
            0,
            0,
        ))?;
        self.control_out_no_data(setup_packet(
            HID_INTERFACE_REQUEST,
            SET_PROTOCOL,
            0, // boot protocol
            u16::from(keyboard.interface),
            0,
        ))?;

        let report_length = usize::from(keyboard.report_length);
        if report_length > MAX_CONFIG_BYTES {
            return Err(XhciError::NotSupported);
        }
        let received = self.control_in(
            setup_packet(
                0x81,
                GET_DESCRIPTOR,
                0x22u16 << 8,
                u16::from(keyboard.interface),
                report_length as u16,
            ),
            report_length,
        )?;
        if received == 0 {
            return Err(XhciError::NotSupported);
        }

        let dci = ((keyboard.endpoint & 0x0f) << 1) | 1;
        if !(3..=31).contains(&dci) {
            return Err(XhciError::NotSupported);
        }
        let interval = keyboard.interval.saturating_sub(1).min(15);
        self.zero_range(self.layout.input_context, 4 * ctx_size)?;
        self.write_input_context(
            &input_control_context(0, 0x1 | (1 << dci)),
            &slot_context(speed, port, dci),
            None,
        )?;
        self.write_context(
            self.ep_context_offset(dci)?,
            &endpoint_context(
                EP_TYPE_INT_IN,
                keyboard.max_packet,
                interval,
                self.ep1_address()?,
            ),
        )?;
        self.configure_endpoint(self.dma_address(self.layout.input_context)?, slot)?;

        self.ep1_dci = dci;
        self.ep1_in_flight = false;
        self.keyboard.reset();
        self.halted = false;
        self.info = KeyboardInfo {
            vendor: device.vendor,
            product: device.product,
            version: device.version,
            port,
            speed,
            endpoint: keyboard.endpoint,
            max_packet: keyboard.max_packet,
            interval: keyboard.interval,
            report_length: keyboard.report_length,
        };
        Ok(())
    }

    fn ep0_address(&self) -> Result<u64, XhciError> {
        Ok(self.dma_address(self.layout.ep0_ring)?.get() | EP_DEQ_DCS)
    }

    fn ep1_address(&self) -> Result<u64, XhciError> {
        Ok(self.dma_address(self.layout.ep1_ring)?.get() | EP_DEQ_DCS)
    }

    fn ep_context_offset(&self, dci: u8) -> Result<usize, XhciError> {
        let size = usize::from(self.caps.context_size);
        self.layout
            .input_context
            .checked_add(size * (usize::from(dci) + 1))
            .ok_or(XhciError::InvalidArgument)
    }

    fn write_input_context(
        &mut self,
        control: &[u32; 8],
        slot: &[u32; 4],
        ep0: Option<&[u32; 5]>,
    ) -> Result<(), XhciError> {
        let size = usize::from(self.caps.context_size);
        let base = self.layout.input_context;
        self.write_dwords(base, control)?;
        self.write_dwords(base + size, slot)?;
        if let Some(ep0) = ep0 {
            self.write_dwords(base + 2 * size, ep0)?;
        }
        Ok(())
    }

    fn write_context(&mut self, offset: usize, dwords: &[u32]) -> Result<(), XhciError> {
        self.write_dwords(offset, dwords)
    }

    // -- transfers ---------------------------------------------------------

    fn control_in(&mut self, setup: u64, length: usize) -> Result<usize, XhciError> {
        if length == 0 || length > PAGE {
            return Err(XhciError::InvalidArgument);
        }
        self.control_transfer(setup, Some(true), length, TRT_IN)
    }

    fn control_out_no_data(&mut self, setup: u64) -> Result<usize, XhciError> {
        self.control_transfer(setup, None, 0, TRT_NO_DATA)
    }

    fn control_transfer(
        &mut self,
        setup: u64,
        data_in: Option<bool>,
        length: usize,
        trt: u32,
    ) -> Result<usize, XhciError> {
        let data_phys = self.dma_address(self.layout.data)?;
        let mut setup_control = control_word(trb_type::SETUP_STAGE) | TRB_IDT | TRB_CHAIN;
        setup_control |= trt << TRT_SHIFT;
        self.push_trb(RingKind::Ep0, Trb::new(setup, 8, setup_control))?;
        if let Some(inbound) = data_in {
            let mut control = control_word(trb_type::DATA_STAGE) | TRB_CHAIN;
            if inbound {
                control |= TRB_DIR_IN;
            }
            self.push_trb(
                RingKind::Ep0,
                Trb::new(data_phys.get(), length as u32, control),
            )?;
        }
        let mut status_control = control_word(trb_type::STATUS_STAGE) | TRB_IOC;
        // The status stage is opposite the data stage; no-data control
        // transfers use an IN status stage.
        if !data_in.unwrap_or(false) {
            status_control |= TRB_DIR_IN;
        }
        self.push_trb(RingKind::Ep0, Trb::new(0, 0, status_control))?;
        self.doorbell(self.slot, u32::from(DCI_EP0))?;

        let event = self.wait_event(trb_type::TRANSFER_EVENT, Some(DCI_EP0))?;
        let code = event_completion_code(event);
        if !is_transfer_success(code) {
            return Err(XhciError::Transfer {
                endpoint: DCI_EP0,
                code,
            });
        }
        let residual = event_residual(event) as usize;
        if residual > length {
            return Err(XhciError::Transfer {
                endpoint: DCI_EP0,
                code,
            });
        }
        Ok(length - residual)
    }

    fn submit_interrupt_in(&mut self) -> Result<(), XhciError> {
        let data = self.dma_address(self.layout.data)?;
        let control = control_word(trb_type::NORMAL) | TRB_IOC;
        self.push_trb(
            RingKind::Ep1,
            Trb::new(data.get(), REPORT_BYTES as u32, control),
        )?;
        self.doorbell(self.slot, u32::from(self.ep1_dci))?;
        self.ep1_in_flight = true;
        Ok(())
    }
}

fn dma_address<D: XhciDma>(dma: &D, offset: usize) -> Result<PhysAddr, XhciError> {
    if offset.checked_add(16).is_none_or(|end| end > dma.len()) {
        return Err(XhciError::InvalidArgument);
    }
    dma.phys()
        .get()
        .checked_add(offset as u64)
        .map(PhysAddr::new)
        .ok_or(XhciError::InvalidArgument)
}

/// Keep a missing or unusable PCI capability typed as `NotSupported`.
fn map_pci_error(error: KernelError) -> XhciError {
    match error {
        KernelError::NotSupported => XhciError::NotSupported,
        other => XhciError::Kernel(other),
    }
}

/// Validate and program MSI-X entry 0, then enable the capability.
///
/// The function mask is asserted while the table is written and the
/// capability is disabled again on failure.
#[allow(clippy::too_many_arguments)]
fn program_msix_table<C: PciConfig, W: MmioAccess>(
    config: &mut C,
    address: PciAddress,
    bars: &[Bar; BAR_COUNT as usize],
    mut msix: MsixCapability,
    table_window: &mut W,
    apic_id: u8,
    vector: u8,
) -> Result<usize, XhciError> {
    msix.validate_bars(bars)?;
    msix.set_function_mask(config, address, true)?;
    let result: KernelResult<usize> = (|| {
        let mut table = MsixTable::new(table_window, &msix)?;
        table.mask_all()?;
        table.program(0, u64::from(x86_msi_address(apic_id)), x86_msi_data(vector))?;
        Ok(table.len())
    })();
    match result {
        Ok(vectors) => {
            msix.set_function_mask(config, address, false)?;
            msix.set_enabled(config, address, true)?;
            Ok(vectors)
        }
        Err(error) => {
            let _ = msix.set_enabled(config, address, false);
            Err(XhciError::Kernel(error))
        }
    }
}

/// Which ring a TRB is queued on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RingKind {
    Command,
    Ep0,
    Ep1,
}

/// Number of key-bitmap bytes exported for the evdev capability ioctl.
pub const KEY_BITS_BYTES: usize = KEY_BITMAP_BYTES;

/// Fill the evdev `EV_KEY` capability bitmap.
pub fn fill_key_bitmap(bitmap: &mut [u8; KEY_BITS_BYTES]) {
    hid::fill_key_bitmap(bitmap);
}

#[cfg(test)]
mod tests;
