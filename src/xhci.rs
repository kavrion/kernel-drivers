//! xHCI transfer request blocks, ring metadata and the polling controller.
//!
//! This module models the 16-byte TRB ABI, the TRB type/completion constants,
//! a software producer/consumer cursor used by host tests ([`Ring`]) and the
//! hardware ring cursor used by the controller ([`TrbRing`]). The controller
//! itself lives in [`controller`]: PCI BAR0 register access, command/event
//! rings, contexts, ports, control transfers and the boot-keyboard interrupt
//! endpoint. [`hid`] holds the boot-report decoder and HID-to-evdev map.
//!
//! Limits: polling only (no MSI-X/IRQ), root-port devices only, one boot
//! keyboard, no streams/isochronous transfers and no hot-unplug handling beyond
//! stopping event delivery.

use kernel_core::mem::PhysAddr;
use kernel_core::{KernelError, KernelResult};

pub mod controller;
pub mod hid;

pub use controller::{
    HostEventSink, KEY_BITS_BYTES, KeyboardInfo, MAX_POLL_ITERATIONS, XhciController, XhciDma,
    XhciError, XhciLayout, XhciPollReport, fill_key_bitmap, probe_layout,
};

/// TRB size in bytes.
pub const TRB_SIZE: usize = 16;
/// Cycle bit (control dword, bit 0).
pub const TRB_CYCLE: u32 = 1 << 0;
/// TRB type shift in the control dword.
pub const TRB_TYPE_SHIFT: u32 = 10;
/// TRB type mask in the control dword.
pub const TRB_TYPE_MASK: u32 = 0x3f << TRB_TYPE_SHIFT;

/// xHCI TRB types (xHCI 1.1, table 6-91).
pub mod trb_type {
    pub const NORMAL: u8 = 1;
    pub const SETUP_STAGE: u8 = 2;
    pub const DATA_STAGE: u8 = 3;
    pub const STATUS_STAGE: u8 = 4;
    pub const ISOCH: u8 = 5;
    pub const LINK: u8 = 6;
    pub const EVENT_DATA: u8 = 7;
    pub const NO_OP: u8 = 8;
    pub const ENABLE_SLOT: u8 = 9;
    pub const DISABLE_SLOT: u8 = 10;
    pub const ADDRESS_DEVICE: u8 = 11;
    pub const CONFIGURE_ENDPOINT: u8 = 12;
    pub const EVALUATE_CONTEXT: u8 = 13;
    pub const RESET_ENDPOINT: u8 = 14;
    pub const STOP_ENDPOINT: u8 = 15;
    pub const SET_TR_DEQUEUE: u8 = 16;
    pub const RESET_DEVICE: u8 = 17;
    pub const FORCE_HEADER: u8 = 18;
    pub const NO_OP_COMMAND: u8 = 23;
    pub const TRANSFER_EVENT: u8 = 32;
    pub const COMMAND_COMPLETION: u8 = 33;
    pub const PORT_STATUS_CHANGE: u8 = 34;
    pub const BANDWIDTH_REQUEST: u8 = 35;
    pub const DOORBELL: u8 = 36;
    pub const HOST_CONTROLLER: u8 = 37;
    pub const DEVICE_NOTIFICATION: u8 = 38;
    pub const MFINDEX_WRAP: u8 = 39;
}

/// xHCI completion codes (xHCI 1.1, table 6-90).
pub mod completion_code {
    pub const INVALID: u8 = 0;
    pub const SUCCESS: u8 = 1;
    pub const DATA_BUFFER_ERROR: u8 = 2;
    pub const BABBLE_DETECTED: u8 = 3;
    pub const USB_TRANSACTION_ERROR: u8 = 4;
    pub const TRB_ERROR: u8 = 5;
    pub const STALL_ERROR: u8 = 6;
    pub const RESOURCE_ERROR: u8 = 7;
    pub const BANDWIDTH_ERROR: u8 = 8;
    pub const NO_SLOTS_AVAILABLE: u8 = 9;
    pub const INVALID_STREAM_TYPE: u8 = 10;
    pub const SLOT_NOT_ENABLED: u8 = 11;
    pub const ENDPOINT_NOT_ENABLED: u8 = 12;
    pub const SHORT_PACKET: u8 = 13;
    pub const RING_UNDERRUN: u8 = 14;
    pub const RING_OVERRUN: u8 = 15;
    pub const VF_EVENT_RING_FULL: u8 = 16;
    pub const PARAMETER_ERROR: u8 = 17;
    pub const BANDWIDTH_OVERRUN: u8 = 18;
    pub const CONTEXT_STATE_ERROR: u8 = 19;
    pub const NO_PING_RESPONSE: u8 = 20;
    pub const EVENT_RING_FULL: u8 = 21;
    pub const INCOMPATIBLE_DEVICE: u8 = 22;
    pub const MISSED_SERVICE: u8 = 23;
    pub const COMMAND_RING_STOPPED: u8 = 24;
    pub const COMMAND_ABORTED: u8 = 25;
    pub const STOPPED: u8 = 26;
    pub const STOPPED_LENGTH_INVALID: u8 = 27;
    pub const MAX_EXIT_LATENCY_TOO_LARGE: u8 = 29;
    pub const ISOCH_BUFFER_OVERRUN: u8 = 31;
    pub const EVENT_LOST: u8 = 32;
    pub const UNDEFINED_ERROR: u8 = 33;
    pub const INVALID_STREAM_ID: u8 = 34;
    pub const SECONDARY_BANDWIDTH_ERROR: u8 = 35;
    pub const SPLIT_TRANSACTION_ERROR: u8 = 36;
}

/// A transfer request block (`struct xhci_trb`, 16 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Trb {
    pub parameter: u64,
    pub status: u32,
    pub control: u32,
}

impl Trb {
    pub const fn new(parameter: u64, status: u32, control: u32) -> Self {
        Self {
            parameter,
            status,
            control,
        }
    }

    /// Build a TRB with a type and cycle bit, leaving other control bits zero.
    pub const fn typed(parameter: u64, status: u32, trb_type: u8, cycle: bool) -> Self {
        Self::new(parameter, status, Self::control_word(trb_type, cycle))
    }

    /// Encode a TRB type and cycle bit into a control dword.
    pub const fn control_word(trb_type: u8, cycle: bool) -> u32 {
        (((trb_type as u32) & 0x3f) << TRB_TYPE_SHIFT) | (cycle as u32)
    }

    pub const fn trb_type(self) -> u8 {
        ((self.control & TRB_TYPE_MASK) >> TRB_TYPE_SHIFT) as u8
    }

    pub const fn cycle(self) -> bool {
        (self.control & TRB_CYCLE) != 0
    }
}

/// A slot handed out by a ring cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrbSlot {
    pub index: u16,
    pub address: PhysAddr,
    pub cycle: bool,
}

/// Bounded producer/consumer cursor for an xHCI ring.
///
/// The ring owns no TRB storage: `base` is the physical address of a
/// contiguous, 16-byte aligned array of `entries` TRBs allocated by the DMA
/// layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ring {
    base: PhysAddr,
    entries: u16,
    producer: u16,
    consumer: u16,
    pending: u16,
    producer_cycle: bool,
    consumer_cycle: bool,
}

impl Ring {
    pub fn new(base: PhysAddr, entries: u16) -> KernelResult<Self> {
        if entries == 0 || base.get() == 0 || (base.get() & (TRB_SIZE as u64 - 1)) != 0 {
            return Err(KernelError::InvalidArgument);
        }
        let bytes = entries as u64 * TRB_SIZE as u64;
        if base.get().checked_add(bytes).is_none() {
            return Err(KernelError::InvalidArgument);
        }
        Ok(Self {
            base,
            entries,
            producer: 0,
            consumer: 0,
            pending: 0,
            producer_cycle: true,
            consumer_cycle: true,
        })
    }

    pub const fn base(&self) -> PhysAddr {
        self.base
    }

    pub const fn entries(&self) -> u16 {
        self.entries
    }

    pub const fn producer_index(&self) -> u16 {
        self.producer
    }

    pub const fn consumer_index(&self) -> u16 {
        self.consumer
    }

    pub const fn producer_cycle(&self) -> bool {
        self.producer_cycle
    }

    pub const fn consumer_cycle(&self) -> bool {
        self.consumer_cycle
    }

    pub const fn len(&self) -> u16 {
        self.pending
    }

    pub const fn is_empty(&self) -> bool {
        self.pending == 0
    }

    pub const fn is_full(&self) -> bool {
        self.pending == self.entries
    }

    /// Physical address of TRB `index`.
    pub fn slot_address(&self, index: u16) -> KernelResult<PhysAddr> {
        if index >= self.entries {
            return Err(KernelError::InvalidArgument);
        }
        let offset = index as u64 * TRB_SIZE as u64;
        let address = self
            .base
            .get()
            .checked_add(offset)
            .ok_or(KernelError::InvalidArgument)?;
        Ok(PhysAddr::new(address))
    }

    /// Reserve the next producer slot and return its address and cycle bit.
    pub fn enqueue_slot(&mut self) -> KernelResult<TrbSlot> {
        if self.is_full() {
            return Err(KernelError::Busy);
        }
        let index = self.producer;
        let address = self.slot_address(index)?;
        let cycle = self.producer_cycle;
        self.producer = advance(index, self.entries);
        if self.producer == 0 {
            self.producer_cycle = !self.producer_cycle;
        }
        self.pending += 1;
        Ok(TrbSlot {
            index,
            address,
            cycle,
        })
    }

    /// Consume the next consumer slot and return its address and cycle bit.
    pub fn dequeue_slot(&mut self) -> KernelResult<TrbSlot> {
        if self.is_empty() {
            return Err(KernelError::WouldBlock);
        }
        let index = self.consumer;
        let address = self.slot_address(index)?;
        let cycle = self.consumer_cycle;
        self.consumer = advance(index, self.entries);
        if self.consumer == 0 {
            self.consumer_cycle = !self.consumer_cycle;
        }
        self.pending -= 1;
        Ok(TrbSlot {
            index,
            address,
            cycle,
        })
    }

    pub fn reset(&mut self) {
        self.producer = 0;
        self.consumer = 0;
        self.pending = 0;
        self.producer_cycle = true;
        self.consumer_cycle = true;
    }
}

fn advance(index: u16, entries: u16) -> u16 {
    if index + 1 >= entries { 0 } else { index + 1 }
}

/// Hardware ring cursor over one contiguous DMA segment.
///
/// Unlike [`Ring`], which models a software producer/consumer pair with a
/// pending count, `TrbRing` only tracks the position and cycle state that the
/// xHCI cycle-bit protocol needs. The controller writes command/normal TRBs
/// and the host controller consumes them; for the event ring the roles are
/// reversed and the controller consumes the TRBs the HC wrote.
///
/// The segment is a contiguous array of `entries` TRBs. Ring wrap toggles the
/// cycle bit, matching xHCI section 4.9.1. Rings with a Link TRB reserve the
/// last entry for it; [`Self::advance`] still reports that slot so callers can
/// (re)write the link with the current cycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrbRing {
    base: PhysAddr,
    entries: u16,
    index: u16,
    cycle: bool,
}

impl TrbRing {
    /// Build a cursor for `entries` TRBs starting at `base`.
    ///
    /// The base must be 16-byte aligned and the byte range must not overflow.
    pub fn new(base: PhysAddr, entries: u16) -> KernelResult<Self> {
        if entries == 0 || base.get() == 0 || !(base.get() as usize).is_multiple_of(TRB_SIZE) {
            return Err(KernelError::InvalidArgument);
        }
        let bytes = u64::from(entries) * TRB_SIZE as u64;
        if base.get().checked_add(bytes).is_none() {
            return Err(KernelError::InvalidArgument);
        }
        Ok(Self {
            base,
            entries,
            index: 0,
            cycle: true,
        })
    }

    pub const fn base(&self) -> PhysAddr {
        self.base
    }

    pub const fn entries(&self) -> u16 {
        self.entries
    }

    pub const fn index(&self) -> u16 {
        self.index
    }

    pub const fn cycle(&self) -> bool {
        self.cycle
    }

    /// Physical address of `index`, or `InvalidArgument` when out of range.
    pub fn slot_address(&self, index: u16) -> KernelResult<PhysAddr> {
        if index >= self.entries {
            return Err(KernelError::InvalidArgument);
        }
        let offset = u64::from(index) * TRB_SIZE as u64;
        self.base
            .get()
            .checked_add(offset)
            .map(PhysAddr::new)
            .ok_or(KernelError::InvalidArgument)
    }

    /// Address of the slot the cursor currently points at.
    pub fn current_address(&self) -> KernelResult<PhysAddr> {
        self.slot_address(self.index)
    }

    /// Address, index and cycle of the current slot, then advance.
    pub fn advance(&mut self) -> KernelResult<TrbSlot> {
        let slot = TrbSlot {
            index: self.index,
            address: self.slot_address(self.index)?,
            cycle: self.cycle,
        };
        self.index = advance(self.index, self.entries);
        if self.index == 0 {
            self.cycle = !self.cycle;
        }
        Ok(slot)
    }

    pub fn reset(&mut self) {
        self.index = 0;
        self.cycle = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::{offset_of, size_of};

    #[test]
    fn trb_is_sixteen_bytes() {
        assert_eq!(size_of::<Trb>(), 16);
        assert_eq!(offset_of!(Trb, parameter), 0);
        assert_eq!(offset_of!(Trb, status), 8);
        assert_eq!(offset_of!(Trb, control), 12);

        let trb = Trb::typed(0x1234, 0, trb_type::NORMAL, true);
        assert_eq!(trb.trb_type(), trb_type::NORMAL);
        assert!(trb.cycle());
        assert_eq!(trb.parameter, 0x1234);
    }

    #[test]
    fn ring_wraps_and_tracks_cycles() {
        let mut ring = Ring::new(PhysAddr::new(0x5000), 2).unwrap();
        let first = ring.enqueue_slot().unwrap();
        assert_eq!(first.index, 0);
        assert_eq!(first.address.get(), 0x5000);
        assert!(first.cycle);

        let second = ring.enqueue_slot().unwrap();
        assert_eq!(second.index, 1);
        assert!(second.cycle);
        assert!(ring.is_full());
        assert_eq!(ring.enqueue_slot(), Err(KernelError::Busy));

        let first = ring.dequeue_slot().unwrap();
        assert_eq!(first.index, 0);
        assert!(first.cycle);
        let second = ring.dequeue_slot().unwrap();
        assert_eq!(second.index, 1);
        assert!(second.cycle);
        assert!(ring.is_empty());
        assert!(!ring.producer_cycle());
        assert!(!ring.consumer_cycle());

        let wrapped = ring.enqueue_slot().unwrap();
        assert_eq!(wrapped.index, 0);
        assert!(!wrapped.cycle);
    }

    #[test]
    fn trb_ring_wraps_cycle_without_pending_state() {
        let mut ring = TrbRing::new(PhysAddr::new(0x8000), 4).unwrap();
        assert_eq!(ring.index(), 0);
        assert!(ring.cycle());

        let first = ring.advance().unwrap();
        assert_eq!(first.index, 0);
        assert_eq!(first.address.get(), 0x8000);
        assert!(first.cycle);

        assert_eq!(ring.advance().unwrap().index, 1);
        assert_eq!(ring.advance().unwrap().index, 2);
        let last = ring.advance().unwrap();
        assert_eq!(last.index, 3);
        assert_eq!(last.address.get(), 0x8030);
        assert!(last.cycle);

        // Wrapping toggles the cycle bit and returns to the base slot.
        assert_eq!(ring.index(), 0);
        assert!(!ring.cycle());
        assert_eq!(ring.advance().unwrap().index, 0);
        assert!(!ring.advance().unwrap().cycle);

        // The cursor can be reset for a fresh ring pass.
        ring.reset();
        assert_eq!(ring.index(), 0);
        assert!(ring.cycle());
        assert!(ring.current_address().is_ok());
    }

    #[test]
    fn trb_ring_rejects_bad_geometry() {
        assert_eq!(
            TrbRing::new(PhysAddr::new(0), 4),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(
            TrbRing::new(PhysAddr::new(0x8001), 4),
            Err(KernelError::InvalidArgument)
        );
        assert_eq!(
            TrbRing::new(PhysAddr::new(0x8000), 0),
            Err(KernelError::InvalidArgument)
        );
        let ring = TrbRing::new(PhysAddr::new(0x8000), 2).unwrap();
        assert_eq!(ring.slot_address(2), Err(KernelError::InvalidArgument));
    }
}
