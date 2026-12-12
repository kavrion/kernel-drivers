//! DMA contract used by the e1000e controller.
//!
//! The driver never dereferences physical memory: it only knows a physical
//! base, a length and byte reads/writes through this trait. The kernel plugs in
//! [`DmaBuffer`]; host tests plug in an in-memory buffer.

use kernel_core::dma::DmaBuffer;
use kernel_core::mem::PhysAddr;
use kernel_core::{KernelError, KernelResult};

/// One physically contiguous DMA region.
///
/// Implementations must expose the physical base and allow volatile byte
/// access inside `0..len`. The e1000e driver uses the region for both rings,
/// all RX buffers and all TX buffers, so it must be at least
/// [`DMA_BYTES`](super::DMA_BYTES) long and aligned to
/// [`DMA_ALIGNMENT`](super::DMA_ALIGNMENT).
pub trait Dma {
    /// Physical base address of byte zero.
    fn phys(&self) -> PhysAddr;

    /// Region length in bytes.
    fn len(&self) -> usize;

    /// Whether the region has no accessible bytes.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Read `out.len()` bytes at `offset`.
    fn read(&self, offset: usize, out: &mut [u8]) -> KernelResult<()>;

    /// Write `data` at `offset`.
    fn write(&mut self, offset: usize, data: &[u8]) -> KernelResult<()>;
}

impl Dma for DmaBuffer {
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
