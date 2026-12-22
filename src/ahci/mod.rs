//! AHCI/SATA host bus adapter driver with a polled command engine.
//!
//! [`AhciController`] initializes one SATA port (command list, FIS receive
//! area, command table and a 64 KiB DMA data window), issues IDENTIFY DEVICE,
//! parses model/serial/LBA48 geometry and performs sector-aligned READ DMA EXT
//! / WRITE DMA EXT / FLUSH CACHE EXT transfers through a PRDT. Registers go
//! through [`kernel_core::mmio::MmioAccess`] and DMA through [`AhciDma`], so
//! the same code runs on real hardware, QEMU `ich9-ahci`/`ahci` and host mocks.
//!
//! Scope: one port per controller instance, polling completion with a bounded
//! `PxCI` wait, 512-byte logical sectors, up to 64 KiB per command chunk,
//! 48-bit LBA, legacy single entry per page PRDT, no NCQ/FIS-based switching,
//! no ATAPI, no port multipliers and no hotplug/PM. The kernel block adapter
//! and `/dev/sdX` registration live in `kernel`.

use kernel_core::dma::DmaBuffer;
use kernel_core::mem::PhysAddr;
use kernel_core::{KernelError, KernelResult};

pub mod regs;

mod controller;

pub use controller::{
    AHCI_DMA_FRAMES, AhciController, AhciDma, AhciError, AhciInfo, CMD_LIST_OFFSET,
    CMD_TABLE_OFFSET, DATA_OFFSET, DATA_PAGES, FIS_OFFSET, MAX_CHUNK_BYTES, MAX_POLL_ITERATIONS,
    port_mask_with_atapi, port_mask_with_devices,
};

/// Implement [`AhciDma`] for the kernel's contiguous DMA buffer.
impl AhciDma for DmaBuffer {
    fn phys(&self) -> PhysAddr {
        DmaBuffer::phys(self)
    }

    fn len(&self) -> usize {
        DmaBuffer::len(self)
    }

    fn read(&self, offset: usize, out: &mut [u8]) -> KernelResult<()> {
        self.copy_out(offset, out).ok_or(KernelError::Corrupted)
    }

    fn write(&mut self, offset: usize, data: &[u8]) -> KernelResult<()> {
        self.copy_in(offset, data).ok_or(KernelError::Corrupted)
    }
}

#[cfg(test)]
mod tests;
