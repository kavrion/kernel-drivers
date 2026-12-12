//! Polled Intel 82574L (`e1000e`) controller driver.
//!
//! The controller owns BAR0 through [`MmioAccess`] and one physically
//! contiguous DMA region through [`Dma`]. Both rings, all RX buffers and all TX
//! buffers live in that region:
//!
//! | Offset | Size | Contents |
//! |---|---:|---|
//! | `0x0000` | 256 B | RX descriptors (16 x 16 B) |
//! | `0x0100` | 256 B | TX descriptors (16 x 16 B) |
//! | `0x0800` | 32 KiB | RX frame buffers (16 x 2048 B) |
//! | `0x8800` | 32 KiB | TX frame buffers (16 x 2048 B) |
//! | total | 66 KiB | [`DMA_BYTES`] = `0x10800` |
//!
//! Descriptors use the legacy 16-byte format. Transmits are queued and
//! reclaimed by [`E1000e::service`]; receives are polled one frame at a time.
//! There are no interrupts, MSI-X, EEPROM writes, VLAN insertion/stripping,
//! checksum offloads or scatter/gather.

use core::sync::atomic::{Ordering, fence};

use kernel_core::mmio::MmioAccess;

use crate::pci::{
    BAR_COUNT, Bar, MsixCapability, MsixTable, PciAddress, PciConfig, x86_msi_address, x86_msi_data,
};

use super::dma::Dma;
use super::error::E1000eError;
use super::regs;
use super::rings::{RX_DESC_SIZE, RxDescriptor, TX_DESC_SIZE, TxDescriptor};

/// RX descriptors in the legacy ring.
pub const RX_RING_ENTRIES: usize = 16;
/// TX descriptors in the legacy ring.
pub const TX_RING_ENTRIES: usize = 16;
/// Bytes in every RX DMA buffer (matches `RCTL` buffer size 2048).
pub const RX_BUFFER_BYTES: usize = 2048;
/// Bytes in every TX DMA buffer.
pub const TX_BUFFER_BYTES: usize = 2048;
/// Maximum number of frames in flight in the TX ring.
///
/// One descriptor is kept as the head/tail guard, like the hardware expects.
pub const TX_QUEUE_CAPACITY: usize = TX_RING_ENTRIES - 1;
/// Ethernet MTU exposed by this driver.
pub const MTU: usize = 1500;
/// Largest L2 frame accepted for transmission (MTU plus Ethernet header).
pub const MAX_FRAME_BYTES: usize = MTU + 14;
/// Minimum BAR window covering every register used by the driver.
pub const MIN_BAR_BYTES: u64 = 0x6000;
/// Alignment required for the DMA physical base and ring bases.
pub const DMA_ALIGNMENT: u64 = 128;
/// Poll iterations allowed for `CTRL.RST` to self-clear.
pub const DEFAULT_RESET_POLL_LIMIT: u32 = 1_000_000;

const RX_RING_OFFSET: usize = 0;
const RX_RING_BYTES: usize = RX_RING_ENTRIES * RX_DESC_SIZE;
const TX_RING_OFFSET: usize = align_up(RX_RING_BYTES, DMA_ALIGNMENT as usize);
const TX_RING_BYTES: usize = TX_RING_ENTRIES * TX_DESC_SIZE;
const RX_BUFFERS_OFFSET: usize = align_up(TX_RING_OFFSET + TX_RING_BYTES, RX_BUFFER_BYTES);
const TX_BUFFERS_OFFSET: usize = RX_BUFFERS_OFFSET + RX_RING_ENTRIES * RX_BUFFER_BYTES;
/// Total DMA bytes the controller requires.
pub const DMA_BYTES: usize = TX_BUFFERS_OFFSET + TX_RING_ENTRIES * TX_BUFFER_BYTES;
/// 4 KiB frames needed for a [`DMA_BYTES`] region (17).
pub const DMA_FRAMES: usize = DMA_BYTES.div_ceil(kernel_core::mem::PAGE_SIZE);

const TCTL_VALUE: u32 = regs::TCTL_EN
    | regs::TCTL_PSP
    | (regs::TCTL_CT << regs::TCTL_CT_SHIFT)
    | (regs::TCTL_COLD << regs::TCTL_COLD_SHIFT);
const TIPG_VALUE: u32 = regs::TIPG_IPGT | (regs::TIPG_IPGR1 << 10) | (regs::TIPG_IPGR2 << 20);
const RCTL_VALUE: u32 = regs::RCTL_EN | regs::RCTL_BAM | regs::RCTL_MPE | regs::RCTL_SECRC;

/// Init-time policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InitOptions {
    /// Fail with [`E1000eError::LinkDown`] when `STATUS.LU` is clear.
    pub require_link: bool,
    /// Poll iterations allowed for the software reset to complete.
    pub reset_poll_limit: u32,
}

impl Default for InitOptions {
    fn default() -> Self {
        Self {
            require_link: true,
            reset_poll_limit: DEFAULT_RESET_POLL_LIMIT,
        }
    }
}

impl InitOptions {
    /// Accept a device whose link is still down; [`E1000e::link_up`] reports
    /// the observed state and [`E1000e::service`] keeps it current.
    pub const fn allow_link_down(mut self) -> Self {
        self.require_link = false;
        self
    }

    /// Override the bounded reset poll budget (useful for host tests).
    pub const fn with_reset_poll_limit(mut self, limit: u32) -> Self {
        self.reset_poll_limit = limit;
        self
    }
}

/// Counters maintained by the driver.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct E1000eStats {
    pub tx_frames: u64,
    pub tx_bytes: u64,
    pub tx_errors: u64,
    pub tx_queue_full: u64,
    pub rx_frames: u64,
    pub rx_bytes: u64,
    pub rx_errors: u64,
    pub rx_overflow: u64,
    pub link_changes: u64,
}

/// Result of one [`E1000e::service`] pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ServiceReport {
    /// TX descriptors reclaimed this pass.
    pub tx_reclaimed: usize,
    /// Reclaimed descriptors that carried `EC`, `LC` or `TU`.
    pub tx_errors: usize,
    /// Link state after the pass.
    pub link_up: bool,
    /// Whether the link state changed during the pass.
    pub link_changed: bool,
}

/// A configured 82574L controller.
///
/// `A` is the BAR0 accessor (normally `MmioRegion`) and `D` the DMA region
/// (normally `DmaBuffer`). Construction validates both, resets the MAC, reads
/// the MAC address and programs the legacy rings.
pub struct E1000e<A: MmioAccess, D: Dma> {
    regs: A,
    dma: D,
    mac: [u8; 6],
    link_up: bool,
    rx_next: usize,
    tx_next: usize,
    tx_clean: usize,
    tx_pending: usize,
    reset_poll_limit: u32,
    stats: E1000eStats,
    last_tx_error: Option<u8>,
    interrupts_enabled: bool,
}

impl<A: MmioAccess, D: Dma> E1000e<A, D> {
    /// Reset and configure the controller, requiring the link to be up.
    ///
    /// The BAR window must cover [`MIN_BAR_BYTES`] and the DMA region must be
    /// at least [`DMA_BYTES`] long with a non-zero
    /// [`DMA_ALIGNMENT`]-aligned physical base.
    pub fn init(regs: A, dma: D) -> Result<Self, E1000eError> {
        Self::init_with_options(regs, dma, InitOptions::default())
    }

    /// Reset and configure the controller with explicit policy.
    pub fn init_with_options(regs: A, dma: D, options: InitOptions) -> Result<Self, E1000eError> {
        let bar_len = regs.len();
        if bar_len < MIN_BAR_BYTES {
            return Err(E1000eError::BarTooSmall {
                len: bar_len,
                minimum: MIN_BAR_BYTES as usize,
            });
        }
        let dma_len = dma.len();
        if dma_len < DMA_BYTES {
            return Err(E1000eError::DmaTooSmall {
                len: dma_len,
                minimum: DMA_BYTES,
            });
        }
        let phys = dma.phys().get();
        if phys == 0 {
            return Err(E1000eError::InvalidArgument);
        }
        if !phys.is_multiple_of(DMA_ALIGNMENT) {
            return Err(E1000eError::DmaMisaligned {
                phys,
                alignment: DMA_ALIGNMENT,
            });
        }
        if phys.checked_add(dma_len as u64).is_none() {
            return Err(E1000eError::InvalidArgument);
        }

        let mut device = Self {
            regs,
            dma,
            mac: [0; 6],
            link_up: false,
            rx_next: 0,
            tx_next: 0,
            tx_clean: 0,
            tx_pending: 0,
            reset_poll_limit: options.reset_poll_limit,
            stats: E1000eStats::default(),
            last_tx_error: None,
            interrupts_enabled: false,
        };

        device.reset()?;
        device.mask_interrupts()?;
        device.mac = device.read_mac()?;
        device.configure_tx()?;
        device.configure_rx()?;
        device.set_link_up()?;
        device.verify_configuration()?;
        device.link_up = device.read_link()?;
        if options.require_link && !device.link_up {
            return Err(E1000eError::LinkDown);
        }
        Ok(device)
    }

    /// MAC address read from RAL0/RAH0 during init.
    pub const fn mac(&self) -> [u8; 6] {
        self.mac
    }

    /// Program MSI-X vector 0 and enable the receiver/transmit interrupts.
    ///
    /// The MSI-X table must live in BAR0. The caller installs the handler for
    /// `vector` before calling this method. Returns the number of vectors
    /// advertised by the device.
    #[allow(clippy::too_many_arguments)]
    pub fn enable_msix<C: PciConfig, W: MmioAccess>(
        &mut self,
        config: &mut C,
        address: PciAddress,
        bars: &[Bar; BAR_COUNT as usize],
        mut msix: MsixCapability,
        table_window: &mut W,
        apic_id: u8,
        vector: u8,
    ) -> Result<usize, E1000eError> {
        msix.validate_bars(bars)?;
        msix.set_function_mask(config, address, true)?;
        let vectors = {
            let mut table = MsixTable::new(table_window, &msix)?;
            table.mask_all()?;
            table.program(0, u64::from(x86_msi_address(apic_id)), x86_msi_data(vector))?;
            table.len()
        };
        msix.set_function_mask(config, address, false)?;
        msix.set_enabled(config, address, true)?;
        let ctrl_ext = self.read32(regs::CTRL_EXT)?;
        self.write32(regs::CTRL_EXT, ctrl_ext | regs::CTRL_EXT_IAME)?;
        self.write32(regs::IVAR, regs::IVAR_ALL_VECTOR0)?;
        self.write32(regs::EIAC, regs::EIAC_MSIX)?;
        self.write32(
            regs::IMS,
            regs::IMS_RXQ0
                | regs::IMS_TXQ0
                | regs::IMS_OTHER
                | regs::IMS_RXT0
                | regs::IMS_RXDMT0
                | regs::IMS_TXDW,
        )?;
        self.interrupts_enabled = true;
        Ok(vectors)
    }

    /// Read and clear the interrupt cause register.
    pub fn interrupt_cause(&mut self) -> Result<u32, E1000eError> {
        self.read32(regs::ICR)
    }

    /// Cached link state, refreshed by [`Self::service`].
    pub const fn link_up(&self) -> bool {
        self.link_up
    }

    /// Ethernet MTU.
    pub const fn mtu(&self) -> usize {
        MTU
    }

    /// Largest accepted L2 frame.
    pub const fn max_frame_bytes(&self) -> usize {
        MAX_FRAME_BYTES
    }

    /// Frames waiting for TX completion.
    pub const fn pending_tx(&self) -> usize {
        self.tx_pending
    }

    /// Counters snapshot.
    pub const fn stats(&self) -> E1000eStats {
        self.stats
    }

    /// Status byte of the most recent failed TX completion, if any.
    pub const fn last_tx_error(&self) -> Option<u8> {
        self.last_tx_error
    }

    /// Re-read `STATUS.LU`, update the cache and count transitions.
    pub fn refresh_link(&mut self) -> Result<bool, E1000eError> {
        let link = self.read_link()?;
        if link != self.link_up {
            self.stats.link_changes += 1;
        }
        self.link_up = link;
        Ok(link)
    }

    /// Copy one frame into the next TX buffer and ring the tail pointer.
    ///
    /// The call is asynchronous: completion is observed by [`Self::service`].
    /// Frames are validated against [`MAX_FRAME_BYTES`]; the ring holds at most
    /// [`TX_QUEUE_CAPACITY`] frames.
    pub fn transmit(&mut self, frame: &[u8]) -> Result<(), E1000eError> {
        if frame.is_empty() {
            return Err(E1000eError::InvalidArgument);
        }
        if frame.len() > MAX_FRAME_BYTES {
            return Err(E1000eError::FrameTooLarge {
                length: frame.len(),
                maximum: MAX_FRAME_BYTES,
            });
        }
        let _ = self.reclaim_tx()?;
        if self.tx_pending >= TX_QUEUE_CAPACITY {
            self.stats.tx_queue_full += 1;
            return Err(E1000eError::QueueFull);
        }

        let slot = self.tx_next;
        let buffer_offset = TX_BUFFERS_OFFSET + slot * TX_BUFFER_BYTES;
        self.dma.write(buffer_offset, frame)?;
        let descriptor = TxDescriptor::frame(self.tx_buffer_phys(slot), frame.len() as u16);
        self.dma
            .write(TX_RING_OFFSET + slot * TX_DESC_SIZE, &descriptor.encode())?;
        fence(Ordering::SeqCst);

        let next = advance(slot, TX_RING_ENTRIES);
        self.write32(regs::TDT0, next as u32)?;
        self.tx_next = next;
        self.tx_pending += 1;
        self.stats.tx_frames += 1;
        self.stats.tx_bytes += frame.len() as u64;
        Ok(())
    }

    /// Poll one received frame without copying it anywhere else.
    ///
    /// `Ok(None)` means the next descriptor is not done yet. On success the
    /// length is returned and `buf[..length]` holds the frame. The descriptor
    /// is always recycled, including on error, so the ring keeps moving.
    pub fn receive(&mut self, buf: &mut [u8]) -> Result<Option<usize>, E1000eError> {
        let slot = self.rx_next;
        let descriptor_offset = RX_RING_OFFSET + slot * RX_DESC_SIZE;
        let mut bytes = [0u8; RX_DESC_SIZE];
        self.dma.read(descriptor_offset, &mut bytes)?;
        let descriptor = RxDescriptor::decode(&bytes);
        if !descriptor.is_done() {
            return Ok(None);
        }
        fence(Ordering::SeqCst);

        let length = usize::from(descriptor.length);
        let status = descriptor.status;
        let errors = descriptor.errors;
        let outcome = if errors != 0 {
            Err(E1000eError::RxDescriptor { status, errors })
        } else if !descriptor.is_last() {
            Err(E1000eError::RxFragmented { status })
        } else if length == 0 || length > RX_BUFFER_BYTES {
            Err(E1000eError::RxInvalidLength { length })
        } else if length > buf.len() {
            Err(E1000eError::RxOverflow {
                frame_len: length,
                capacity: buf.len(),
            })
        } else {
            match self.dma.read(
                RX_BUFFERS_OFFSET + slot * RX_BUFFER_BYTES,
                &mut buf[..length],
            ) {
                Ok(()) => Ok(Some(length)),
                Err(error) => Err(E1000eError::Kernel(error)),
            }
        };

        // Hand the descriptor back even when the frame was dropped or
        // truncated; the device must never keep a buffer we already read.
        let reset = RxDescriptor::new(self.rx_buffer_phys(slot));
        self.dma.write(descriptor_offset, &reset.encode())?;
        fence(Ordering::SeqCst);
        self.rx_next = advance(slot, RX_RING_ENTRIES);
        self.write32(regs::RDT0, slot as u32)?;

        match outcome {
            Ok(Some(frame_len)) => {
                self.stats.rx_frames += 1;
                self.stats.rx_bytes += frame_len as u64;
            }
            Err(E1000eError::RxOverflow { .. }) => {
                self.stats.rx_overflow += 1;
                self.stats.rx_errors += 1;
            }
            Err(_) => self.stats.rx_errors += 1,
            Ok(None) => {}
        }
        outcome
    }

    /// Alias for [`Self::receive`], matching the polling vocabulary used by
    /// the rest of the drivers.
    pub fn poll(&mut self, buf: &mut [u8]) -> Result<Option<usize>, E1000eError> {
        self.receive(buf)
    }

    /// Reclaim completed TX descriptors and refresh the link state.
    ///
    /// The network adapter calls this before/after [`Self::receive`] so the TX
    /// ring does not fill up while the stack polls for input.
    pub fn service(&mut self) -> Result<ServiceReport, E1000eError> {
        let _ = self.read32(regs::ICR)?;
        if self.interrupts_enabled {
            self.write32(
                regs::IMS,
                regs::IMS_RXQ0
                    | regs::IMS_TXQ0
                    | regs::IMS_OTHER
                    | regs::IMS_RXT0
                    | regs::IMS_RXDMT0
                    | regs::IMS_TXDW,
            )?;
        }
        let reclaimed = self.reclaim_tx()?;
        let previous = self.link_up;
        self.link_up = self.read_link()?;
        if self.link_up != previous {
            self.stats.link_changes += 1;
        }
        Ok(ServiceReport {
            tx_reclaimed: reclaimed.reclaimed,
            tx_errors: reclaimed.errors,
            link_up: self.link_up,
            link_changed: self.link_up != previous,
        })
    }

    // -- setup ---------------------------------------------------------

    fn reset(&mut self) -> Result<(), E1000eError> {
        self.mask_interrupts()?;
        let ctrl = self.read32(regs::CTRL)?;
        self.write32(regs::CTRL, ctrl | regs::CTRL_RST)?;
        for _ in 0..self.reset_poll_limit {
            if self.read32(regs::CTRL)? & regs::CTRL_RST == 0 {
                return Ok(());
            }
            core::hint::spin_loop();
        }
        Err(E1000eError::ResetTimeout)
    }

    fn mask_interrupts(&mut self) -> Result<(), E1000eError> {
        self.interrupts_enabled = false;
        self.write32(regs::IMS, 0)?;
        self.write32(regs::IMC, u32::MAX)?;
        let _ = self.read32(regs::ICR)?;
        Ok(())
    }

    fn read_mac(&self) -> Result<[u8; 6], E1000eError> {
        let low = self.read32(regs::RAL0)?;
        let high = self.read32(regs::RAH0)?;
        let mac = [
            low as u8,
            (low >> 8) as u8,
            (low >> 16) as u8,
            (low >> 24) as u8,
            high as u8,
            (high >> 8) as u8,
        ];
        let valid = high & regs::RAH_AV != 0 && mac != [0x00; 6] && mac != [0xff; 6];
        if valid {
            Ok(mac)
        } else {
            Err(E1000eError::InvalidMac { mac })
        }
    }

    fn configure_tx(&mut self) -> Result<(), E1000eError> {
        // The TX ring starts after the RX descriptors in the shared DMA
        // region; programming the region base here would make the device
        // interpret RX descriptors as TX work items.
        let base = self.dma.phys().get() + TX_RING_OFFSET as u64;
        self.write32(regs::TDBAL0, base as u32)?;
        self.write32(regs::TDBAH0, (base >> 32) as u32)?;
        self.write32(regs::TDLEN0, TX_RING_BYTES as u32)?;
        self.write32(regs::TDH0, 0)?;
        self.write32(regs::TDT0, 0)?;
        self.write32(regs::TIPG, TIPG_VALUE)?;
        self.write32(regs::TCTL, TCTL_VALUE)?;
        Ok(())
    }

    fn configure_rx(&mut self) -> Result<(), E1000eError> {
        for slot in 0..RX_RING_ENTRIES {
            let descriptor = RxDescriptor::new(self.rx_buffer_phys(slot));
            self.dma
                .write(RX_RING_OFFSET + slot * RX_DESC_SIZE, &descriptor.encode())?;
        }
        fence(Ordering::SeqCst);

        // Force legacy 16-byte RX descriptors: with `RFCTL.EXTEN` set the
        // device would write extended descriptors and the ring would desync.
        let rfctl = self.read32(regs::RFCTL)?;
        self.write32(regs::RFCTL, rfctl & !regs::RFCTL_EXTEN)?;

        let base = self.dma.phys().get();
        self.write32(regs::RDBAL0, base as u32)?;
        self.write32(regs::RDBAH0, (base >> 32) as u32)?;
        self.write32(regs::RDLEN0, RX_RING_BYTES as u32)?;
        self.write32(regs::RDH0, 0)?;
        self.write32(regs::RCTL, RCTL_VALUE)?;
        // The tail write is what makes the descriptors visible to the device.
        self.write32(regs::RDT0, (RX_RING_ENTRIES - 1) as u32)?;
        Ok(())
    }

    fn set_link_up(&mut self) -> Result<(), E1000eError> {
        let ctrl = self.read32(regs::CTRL)?;
        self.write32(regs::CTRL, (ctrl | regs::CTRL_SLU) & !regs::CTRL_RST)?;
        Ok(())
    }

    fn verify_configuration(&self) -> Result<(), E1000eError> {
        let tdl = self.read32(regs::TDLEN0)?;
        if tdl != TX_RING_BYTES as u32 {
            return Err(E1000eError::Configuration {
                register: "TDLEN0",
                expected: TX_RING_BYTES as u32,
                actual: tdl,
            });
        }
        let rdl = self.read32(regs::RDLEN0)?;
        if rdl != RX_RING_BYTES as u32 {
            return Err(E1000eError::Configuration {
                register: "RDLEN0",
                expected: RX_RING_BYTES as u32,
                actual: rdl,
            });
        }
        let rctl = self.read32(regs::RCTL)?;
        let required_rctl = regs::RCTL_EN | regs::RCTL_BAM | regs::RCTL_SECRC;
        if rctl & required_rctl != required_rctl {
            return Err(E1000eError::Configuration {
                register: "RCTL",
                expected: required_rctl,
                actual: rctl,
            });
        }
        let tctl = self.read32(regs::TCTL)?;
        let required_tctl = regs::TCTL_EN | regs::TCTL_PSP;
        if tctl & required_tctl != required_tctl {
            return Err(E1000eError::Configuration {
                register: "TCTL",
                expected: required_tctl,
                actual: tctl,
            });
        }
        let rfctl = self.read32(regs::RFCTL)?;
        if rfctl & regs::RFCTL_EXTEN != 0 {
            return Err(E1000eError::Configuration {
                register: "RFCTL",
                expected: rfctl & !regs::RFCTL_EXTEN,
                actual: rfctl,
            });
        }
        Ok(())
    }

    fn read_link(&self) -> Result<bool, E1000eError> {
        Ok(self.read32(regs::STATUS)? & regs::STATUS_LU != 0)
    }

    // -- completion ----------------------------------------------------

    fn reclaim_tx(&mut self) -> Result<TxReclaim, E1000eError> {
        let mut reclaimed = 0usize;
        let mut errors = 0usize;
        while self.tx_pending > 0 {
            let slot = self.tx_clean;
            let offset = TX_RING_OFFSET + slot * TX_DESC_SIZE;
            let mut bytes = [0u8; TX_DESC_SIZE];
            self.dma.read(offset, &mut bytes)?;
            let mut descriptor = TxDescriptor::decode(&bytes);
            if !descriptor.is_done() {
                break;
            }
            fence(Ordering::SeqCst);
            if descriptor.has_error() {
                errors += 1;
                self.stats.tx_errors += 1;
                self.last_tx_error = Some(descriptor.status);
            }
            descriptor.status = 0;
            self.dma.write(offset, &descriptor.encode())?;
            self.tx_clean = advance(slot, TX_RING_ENTRIES);
            self.tx_pending -= 1;
            reclaimed += 1;
        }
        Ok(TxReclaim { reclaimed, errors })
    }

    // -- address helpers ----------------------------------------------

    fn rx_buffer_phys(&self, slot: usize) -> u64 {
        self.dma.phys().get() + (RX_BUFFERS_OFFSET + slot * RX_BUFFER_BYTES) as u64
    }

    fn tx_buffer_phys(&self, slot: usize) -> u64 {
        self.dma.phys().get() + (TX_BUFFERS_OFFSET + slot * TX_BUFFER_BYTES) as u64
    }

    // -- register helpers ---------------------------------------------

    fn read32(&self, offset: usize) -> Result<u32, E1000eError> {
        Ok(self.regs.read_u32(offset)?)
    }

    fn write32(&mut self, offset: usize, value: u32) -> Result<(), E1000eError> {
        Ok(self.regs.write_u32(offset, value)?)
    }
}

struct TxReclaim {
    reclaimed: usize,
    errors: usize,
}

const fn advance(index: usize, count: usize) -> usize {
    if index + 1 == count { 0 } else { index + 1 }
}

const fn align_up(value: usize, alignment: usize) -> usize {
    (value + alignment - 1) & !(alignment - 1)
}

#[cfg(test)]
mod tests;
