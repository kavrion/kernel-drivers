//! NVMe controller driver: BAR0 reset, admin/I/O queues, Identify, PRP and
//! polled read/write/flush.
//!
//! The controller is transport-agnostic on purpose: registers go through
//! [`MmioAccess`] and every DMA region through [`NvmeDma`], so the same code
//! runs against real [`MmioRegion`](kernel_core::mmio::MmioRegion) +
//! [`DmaBuffer`](kernel_core::dma::DmaBuffer) in the kernel and against host
//! mocks in unit tests. No `unsafe` is needed here.
//!
//! Layout assumptions (validated before the device is touched):
//!
//! - one page-aligned 4 KiB admin SQ and one page-aligned 4 KiB admin CQ;
//! - one page-aligned 4 KiB I/O SQ and one page-aligned 4 KiB I/O CQ;
//! - one contiguous data window: [`DATA_PAGES`] payload pages followed by one
//!   PRP-list page.
//!
//! Transfers are synchronous: one command is in flight and the driver spins on
//! the completion queue with a bounded iteration budget. A poll can race the
//! device writing the CQ slot, so a phase-matching entry with another command
//! id is re-polled until the expected id settles (a persistent mismatch is still
//! reported). MSI-X is optional:
//! [`NvmeController::start_with_irq`] programs entry 0 before the I/O CQ is
//! created, so the CQ is armed with `IEN=1` exactly once. The older
//! [`NvmeController::enable_msix`] entry point is kept for callers that enable
//! interrupts after start; it recreates the I/O queues. In both modes every
//! completion is still polled, so a masked or missing interrupt never stalls
//! the device. There is no SGL and no IOMMU. The data window limits a single
//! I/O to [`MAX_IO_BYTES`]; the kernel block adapter splits larger requests.
//! Only namespace 1 and 512-byte logical blocks are supported; anything else
//! fails with [`NvmeError::NotSupported`] instead of guessing.

use core::fmt;
use core::mem::size_of;
use core::sync::atomic::{Ordering, fence};

use kernel_core::dma::DmaBuffer;
use kernel_core::mem::{PAGE_SIZE, PhysAddr};
use kernel_core::mmio::MmioAccess;
use kernel_core::{KernelError, KernelResult};

use crate::pci::{
    BAR_COUNT, Bar, CAP_ID_MSIX, MsixCapability, MsixTable, PciAddress, PciConfig, find_capability,
    x86_msi_address, x86_msi_data,
};

use super::{
    ADMIN_QUEUE_ID, Completion, CompletionQueue, NvmeCommand, SubmissionQueue, admin_opcode,
    identify_cns, io_opcode,
};

/// Native page size used by every queue, PRP list and payload page.
const PAGE: usize = PAGE_SIZE;
/// Admin queue depth (entries); one page holds 64 commands of 64 bytes.
pub const ADMIN_QUEUE_DEPTH: u32 = 16;
/// I/O queue depth (entries).
pub const IO_QUEUE_DEPTH: u32 = 16;
/// I/O queue identifier created by the driver.
pub const IO_QUEUE_ID: u16 = 1;
/// Payload pages in the data window (16 pages = 64 KiB).
pub const DATA_PAGES: usize = 16;
/// Maximum bytes in one I/O command.
pub const MAX_IO_BYTES: usize = DATA_PAGES * PAGE;
/// Poll iterations before a completion is declared timed out.
///
/// The value is deliberately generous for QEMU/TCG and host-backed images,
/// like the virtio-blk budget. A real timeout is reported as
/// [`NvmeError::Timeout`]; the boot path keeps running without the device.
pub const MAX_POLL_ITERATIONS: u32 = 200_000_000;
/// Polls tolerated while a phase-matching CQ entry still names another command.
///
/// The controller writes a 16-byte completion with a plain DMA store, so a
/// concurrent poll can observe the old command id together with the new phase
/// bit. The entry is overwritten in place, so polling continues until the
/// expected id appears; a mismatch that persists this long is reported as
/// [`NvmeError::UnexpectedCompletion`] instead of spinning forever.
const MISMATCH_POLL_LIMIT: u32 = 1 << 20;
/// NSID of the single namespace exposed by this driver.
pub const NAMESPACE_ID: u32 = 1;
/// Logical block size required by the block adapter.
pub const LOGICAL_BLOCK_SIZE: u32 = 512;

/// Controller register offsets (NVMe 2.x, BAR0).
mod reg {
    pub const CAP: usize = 0x00;
    pub const INTMS: usize = 0x0c;
    pub const INTMC: usize = 0x10;
    pub const CC: usize = 0x14;
    pub const CSTS: usize = 0x1c;
    pub const AQA: usize = 0x24;
    pub const ASQ: usize = 0x28;
    pub const ACQ: usize = 0x30;
    /// First doorbell page.
    pub const DOORBELL_BASE: usize = 0x1000;
}

/// `CC.EN` (controller enable).
const CC_EN: u32 = 1 << 0;
/// `CC.IOSQES = 6` (64-byte submission entries) at bits 19:16.
const CC_IOSQES: u32 = 6 << 16;
/// `CC.IOCQES = 4` (16-byte completion entries) at bits 23:20.
const CC_IOCQES: u32 = 4 << 20;
/// `CSTS.RDY` (controller ready).
const CSTS_RDY: u32 = 1 << 0;
/// `CSTS.CFS` (controller fatal status).
const CSTS_CFS: u32 = 1 << 1;
/// Admin command set identifier (NVM) in `CC.CSS` bits 3:1.
const CC_CSS_NVM: u32 = 0;
/// `CAP.MQES` field mask (zero-based maximum queue entries).
const CAP_MQES_MASK: u64 = 0xffff;
/// `CAP.DSTRD` field shift (doorbell stride, 2^DSTRD dwords).
const CAP_DSTRD_SHIFT: u32 = 32;
/// `CAP.MPSMIN` field shift (minimum memory page size, 2^(12+MPSMIN)).
const CAP_MPSMIN_SHIFT: u32 = 48;

/// Detailed controller error. No variant panics; every path returns one of
/// these and the kernel maps it to a [`KernelError`] for syscalls and logs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NvmeError {
    /// The completion queue did not produce the expected phase bit in time.
    Timeout,
    /// The submission queue is full.
    QueueFull,
    /// A request or DMA region violates the driver contract.
    InvalidArgument,
    /// The controller or namespace uses an unsupported configuration.
    NotSupported,
    /// The namespace has no logical blocks.
    NoNamespace,
    /// The controller reported a fatal status (`CSTS.CFS`).
    ControllerFatal,
    /// An MMIO/DMA access failed below the controller layer.
    Kernel(KernelError),
    /// The device completed a command with a non-zero status.
    Completion {
        command_id: u16,
        opcode: u8,
        status: u16,
    },
    /// A completion arrived for a different command than the one in flight.
    UnexpectedCompletion { expected: u16, actual: u16 },
}

impl From<KernelError> for NvmeError {
    fn from(error: KernelError) -> Self {
        Self::Kernel(error)
    }
}

impl From<NvmeError> for KernelError {
    fn from(error: NvmeError) -> Self {
        match error {
            NvmeError::Timeout | NvmeError::ControllerFatal => KernelError::Timeout,
            NvmeError::QueueFull => KernelError::Busy,
            NvmeError::InvalidArgument => KernelError::InvalidArgument,
            NvmeError::NotSupported => KernelError::NotSupported,
            NvmeError::NoNamespace => KernelError::NotFound,
            NvmeError::Kernel(error) => error,
            NvmeError::Completion { .. } | NvmeError::UnexpectedCompletion { .. } => {
                KernelError::Io
            }
        }
    }
}

impl fmt::Display for NvmeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout => write!(f, "completion timeout"),
            Self::QueueFull => write!(f, "submission queue full"),
            Self::InvalidArgument => write!(f, "invalid argument"),
            Self::NotSupported => write!(f, "unsupported controller configuration"),
            Self::NoNamespace => write!(f, "namespace has no blocks"),
            Self::ControllerFatal => write!(f, "controller fatal status"),
            Self::Kernel(error) => write!(f, "kernel error: {error:?}"),
            Self::Completion {
                command_id,
                opcode,
                status,
            } => write!(
                f,
                "command {command_id} opcode {opcode:#04x} failed with status {status:#06x}"
            ),
            Self::UnexpectedCompletion { expected, actual } => {
                write!(f, "completion id {actual} while waiting for {expected}")
            }
        }
    }
}

/// Access to one contiguous DMA region.
///
/// Implementations must expose the physical base and allow volatile byte
/// access inside `0..len`. The controller only asks for page-aligned regions
/// large enough for the queues, PRP list and payload it was given.
pub trait NvmeDma {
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

impl NvmeDma for DmaBuffer {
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

/// Identify Controller text fields plus the active namespace geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NvmeInfo {
    pub serial: [u8; 20],
    pub model: [u8; 40],
    pub firmware: [u8; 8],
    pub nsid: u32,
    /// Logical block size in bytes (always [`LOGICAL_BLOCK_SIZE`] here).
    pub block_size: u32,
    /// Number of logical blocks in the namespace.
    pub blocks: u64,
}

impl NvmeInfo {
    const fn empty() -> Self {
        Self {
            serial: [0; 20],
            model: [0; 40],
            firmware: [0; 8],
            nsid: 0,
            block_size: 0,
            blocks: 0,
        }
    }

    /// Trimmed serial number, or `None` when it is not valid UTF-8.
    pub fn serial_str(&self) -> Option<&str> {
        text(&self.serial)
    }

    /// Trimmed model number, or `None` when it is not valid UTF-8.
    pub fn model_str(&self) -> Option<&str> {
        text(&self.model)
    }

    /// Trimmed firmware revision, or `None` when it is not valid UTF-8.
    pub fn firmware_str(&self) -> Option<&str> {
        text(&self.firmware)
    }

    /// Capacity in 512-byte sectors, the unit used by the block layer.
    pub const fn capacity_sectors(&self) -> u64 {
        if self.block_size == 0 {
            0
        } else {
            self.blocks * (self.block_size as u64 / LOGICAL_BLOCK_SIZE as u64)
        }
    }
}

fn text(bytes: &[u8]) -> Option<&str> {
    core::str::from_utf8(bytes)
        .ok()
        .map(|value| value.trim_end_matches(['\0', ' ']))
}

/// A ready NVMe controller with admin and I/O queues.
pub struct NvmeController<A: MmioAccess, D: NvmeDma> {
    regs: A,
    admin: D,
    io: D,
    data: D,
    admin_sq: SubmissionQueue,
    admin_cq: CompletionQueue,
    io_sq: SubmissionQueue,
    io_cq: CompletionQueue,
    doorbell_stride: u32,
    next_command_id: u16,
    info: NvmeInfo,
    poll_limit: u32,
    msix_active: bool,
    msix_error: Option<NvmeError>,
}

impl<A: MmioAccess, D: NvmeDma> NvmeController<A, D> {
    /// Build the controller state over already-validated DMA regions.
    fn new(regs: A, admin: D, io: D, data: D) -> Result<Self, NvmeError> {
        validate_region(&admin, 2 * PAGE)?;
        validate_region(&io, 2 * PAGE)?;
        validate_region(&data, (DATA_PAGES + 1) * PAGE)?;

        let admin_phys = admin.phys();
        let io_phys = io.phys();
        Ok(Self {
            regs,
            admin,
            io,
            data,
            admin_sq: SubmissionQueue::new(ADMIN_QUEUE_ID, ADMIN_QUEUE_DEPTH, admin_phys)
                .map_err(NvmeError::Kernel)?,
            admin_cq: CompletionQueue::new(
                ADMIN_QUEUE_ID,
                ADMIN_QUEUE_DEPTH,
                PhysAddr::new(admin_phys.get() + PAGE as u64),
            )
            .map_err(NvmeError::Kernel)?,
            io_sq: SubmissionQueue::new(IO_QUEUE_ID, IO_QUEUE_DEPTH, io_phys)
                .map_err(NvmeError::Kernel)?,
            io_cq: CompletionQueue::new(
                IO_QUEUE_ID,
                IO_QUEUE_DEPTH,
                PhysAddr::new(io_phys.get() + PAGE as u64),
            )
            .map_err(NvmeError::Kernel)?,
            doorbell_stride: 0,
            // Command identifiers start at 1; 0 is reserved by convention in
            // this driver so logs can distinguish "unset".
            next_command_id: 1,
            info: NvmeInfo::empty(),
            poll_limit: MAX_POLL_ITERATIONS,
            msix_active: false,
            msix_error: None,
        })
    }

    /// Reset the controller, create the admin queues, identify controller and
    /// namespace 1 and create the polling I/O queues (`IEN=0`).
    ///
    /// The three DMA regions must be page-aligned and at least:
    /// `2 * PAGE` (`admin`), `2 * PAGE` (`io`) and
    /// `(DATA_PAGES + 1) * PAGE` (`data`).
    pub fn start(regs: A, admin: D, io: D, data: D) -> Result<Self, NvmeError> {
        let mut controller = Self::new(regs, admin, io, data)?;
        controller.bring_up()?;
        controller.create_io_queues()?;
        Ok(controller)
    }

    /// Start with MSI-X entry 0 programmed before the I/O CQ exists.
    ///
    /// The table must live in BAR0 (`BIR=0`), the layout used by the QEMU NVMe
    /// function. The vector is programmed and the capability enabled before the
    /// single `CREATE_IO_CQ` call, which uses `IEN=1`; the CQ is never deleted
    /// or recreated. `INTMS` stays asserted until the CQ exists and `INTMC`
    /// then unmasks every vector. Completions remain polled.
    ///
    /// The caller registers the handler for `vector` before calling this.
    /// When the capability is missing the call fails with
    /// [`NvmeError::NotSupported`]. When programming fails after the
    /// controller is up, the driver disables MSI-X, resets and creates a
    /// polling CQ instead; the controller is returned usable and
    /// [`Self::msix_error`] reports the failure.
    #[allow(clippy::too_many_arguments)]
    pub fn start_with_irq<C: PciConfig>(
        regs: A,
        admin: D,
        io: D,
        data: D,
        config: &mut C,
        address: PciAddress,
        bars: &[Bar; BAR_COUNT as usize],
        apic_id: u8,
        vector: u8,
    ) -> Result<Self, NvmeError> {
        let capability = find_capability(config, address, CAP_ID_MSIX)
            .map_err(map_pci_error)?
            .ok_or(NvmeError::NotSupported)?;
        let msix = MsixCapability::parse(config, address, capability)?;
        if msix.table_bar() != 0 {
            return Err(NvmeError::NotSupported);
        }
        let mut controller = Self::new(regs, admin, io, data)?;
        controller.bring_up()?;
        let result = controller.program_msix(config, address, bars, msix, apic_id, vector);
        controller.finish_start(config, address, msix, result)?;
        Ok(controller)
    }

    /// Start with MSI-X entry 0 programmed through an explicitly mapped table
    /// window.
    ///
    /// Used when the capability places the table in a BAR other than BAR0. The
    /// window must cover the table at [`MsixCapability::table_offset`]. The
    /// I/O CQ is created once with `IEN=1` and is never recreated.
    #[allow(clippy::too_many_arguments)]
    pub fn start_with_irq_table<C: PciConfig, W: MmioAccess>(
        regs: A,
        admin: D,
        io: D,
        data: D,
        config: &mut C,
        address: PciAddress,
        bars: &[Bar; BAR_COUNT as usize],
        table_window: &mut W,
        apic_id: u8,
        vector: u8,
    ) -> Result<Self, NvmeError> {
        let capability = find_capability(config, address, CAP_ID_MSIX)
            .map_err(map_pci_error)?
            .ok_or(NvmeError::NotSupported)?;
        let msix = MsixCapability::parse(config, address, capability)?;
        let mut controller = Self::new(regs, admin, io, data)?;
        controller.bring_up()?;
        let result = controller.program_msix_with_table(
            config,
            address,
            bars,
            msix,
            table_window,
            apic_id,
            vector,
        );
        controller.finish_start(config, address, msix, result)?;
        Ok(controller)
    }

    /// Identify data for the active namespace.
    pub const fn info(&self) -> &NvmeInfo {
        &self.info
    }

    /// Whether MSI-X is enabled and the I/O completion queue raises
    /// interrupts (`IEN=1`).
    pub const fn msix_active(&self) -> bool {
        self.msix_active
    }

    /// Failure that forced [`Self::start_with_irq`] or
    /// [`Self::start_with_irq_table`] back to polling, if any.
    pub const fn msix_error(&self) -> Option<NvmeError> {
        self.msix_error
    }

    /// Program MSI-X entry 0 and enable message delivery.
    ///
    /// The table must live in BAR0 (`BIR=0`), which is the layout used by the
    /// QEMU NVMe function; the window is the controller's own `regs` mapping.
    /// This is the legacy hot path: the I/O CQ is recreated with `IEN=1` after
    /// the table is programmed. Prefer [`Self::start_with_irq`] for new
    /// controllers. Completions remain polled, so a lost interrupt does not
    /// stall the driver.
    ///
    /// The caller registers the handler for `vector` before calling this.
    /// Returns the number of vectors advertised by the capability.
    #[allow(clippy::too_many_arguments)]
    pub fn enable_msix<C: PciConfig>(
        &mut self,
        config: &mut C,
        address: PciAddress,
        bars: &[Bar; BAR_COUNT as usize],
        apic_id: u8,
        vector: u8,
    ) -> Result<usize, NvmeError> {
        let capability = find_capability(config, address, CAP_ID_MSIX)
            .map_err(map_pci_error)?
            .ok_or(NvmeError::NotSupported)?;
        let msix = MsixCapability::parse(config, address, capability)?;
        if msix.table_bar() != 0 {
            return Err(NvmeError::NotSupported);
        }
        self.mask_interrupts()?;
        let vectors =
            program_msix_table(config, address, bars, msix, &mut self.regs, apic_id, vector)?;
        self.finish_msix(vectors)
    }

    /// Program MSI-X entry 0 through an explicitly mapped table window.
    ///
    /// Used when the capability places the table in a BAR other than BAR0.
    /// The window must cover the table at [`MsixCapability::table_offset`].
    #[allow(clippy::too_many_arguments)]
    pub fn enable_msix_with_table<C: PciConfig, W: MmioAccess>(
        &mut self,
        config: &mut C,
        address: PciAddress,
        bars: &[Bar; BAR_COUNT as usize],
        table_window: &mut W,
        apic_id: u8,
        vector: u8,
    ) -> Result<usize, NvmeError> {
        let capability = find_capability(config, address, CAP_ID_MSIX)
            .map_err(map_pci_error)?
            .ok_or(NvmeError::NotSupported)?;
        let msix = MsixCapability::parse(config, address, capability)?;
        self.mask_interrupts()?;
        let vectors =
            program_msix_table(config, address, bars, msix, table_window, apic_id, vector)?;
        self.finish_msix(vectors)
    }

    /// Read the interrupt mask register (`INTMS`).
    ///
    /// NVMe has no separate interrupt-cause register: the MSI-X pending-bit
    /// array in BAR0 carries pending vectors and `INTMS` reports which vectors
    /// are masked. A zero bit means the vector is unmasked.
    pub fn interrupt_cause(&self) -> Result<u32, NvmeError> {
        self.regs.read_u32(reg::INTMS).map_err(NvmeError::Kernel)
    }

    /// Mask every interrupt vector by writing `INTMS` all ones.
    pub fn mask_interrupts(&mut self) -> Result<(), NvmeError> {
        self.regs
            .write_u32(reg::INTMS, u32::MAX)
            .map_err(NvmeError::Kernel)
    }

    /// Unmask every interrupt vector by writing `INTMC` all ones.
    pub fn unmask_interrupts(&mut self) -> Result<(), NvmeError> {
        self.regs
            .write_u32(reg::INTMC, u32::MAX)
            .map_err(NvmeError::Kernel)
    }

    /// Read `buf.len()` bytes starting at byte `offset`.
    ///
    /// `offset` must be a multiple of the logical block size and the range must
    /// fit the namespace; the request is limited to [`MAX_IO_BYTES`].
    pub fn read(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), NvmeError> {
        let command = self.data_command(io_opcode::READ, offset, buf.len())?;
        self.submit_io(command)?;
        self.data.read(0, buf).map_err(NvmeError::Kernel)
    }

    /// Write `data` starting at byte `offset`.
    ///
    /// The same range and alignment rules as [`Self::read`] apply.
    pub fn write(&mut self, offset: u64, data: &[u8]) -> Result<(), NvmeError> {
        let command = self.data_command(io_opcode::WRITE, offset, data.len())?;
        self.data.write(0, data).map_err(NvmeError::Kernel)?;
        fence(Ordering::SeqCst);
        self.submit_io(command).map(|_| ())
    }

    /// Flush the namespace write cache.
    pub fn flush(&mut self) -> Result<(), NvmeError> {
        let mut command = NvmeCommand::new(io_opcode::FLUSH);
        command.nsid = self.info.nsid;
        self.submit_io(command).map(|_| ())
    }

    // -- setup ---------------------------------------------------------

    /// Reset the controller, identify controller/namespace 1 and validate the
    /// geometry. The I/O queues are left to the caller so MSI-X can be
    /// programmed before they exist.
    fn bring_up(&mut self) -> Result<(), NvmeError> {
        self.reset()?;
        self.identify_controller()?;
        self.identify_namespace()?;
        if self.info.block_size != LOGICAL_BLOCK_SIZE {
            return Err(NvmeError::NotSupported);
        }
        if self.info.blocks == 0 {
            return Err(NvmeError::NoNamespace);
        }
        Ok(())
    }

    fn reset(&mut self) -> Result<(), NvmeError> {
        let cap = self.regs.read_u64(reg::CAP).map_err(NvmeError::Kernel)?;
        let max_entries = (cap & CAP_MQES_MASK) as u32 + 1;
        if max_entries < ADMIN_QUEUE_DEPTH.max(IO_QUEUE_DEPTH) {
            return Err(NvmeError::NotSupported);
        }
        let mpsmin = ((cap >> CAP_MPSMIN_SHIFT) & 0xf) as u32;
        if mpsmin != 0 {
            // The driver works with 4 KiB pages only; MPSMIN > 0 requires
            // larger queues and PRP granularity.
            return Err(NvmeError::NotSupported);
        }
        self.doorbell_stride = ((cap >> CAP_DSTRD_SHIFT) & 0xf) as u32;

        // The device forgets queue state on reset; restart every cursor so a
        // fallback reset in the middle of bring-up starts from a clean queue.
        self.admin_sq.reset();
        self.admin_cq.reset();
        self.io_sq.reset();
        self.io_cq.reset();

        let cc = self.regs.read_u32(reg::CC).map_err(NvmeError::Kernel)?;
        self.regs
            .write_u32(reg::CC, cc & !CC_EN)
            .map_err(NvmeError::Kernel)?;
        self.wait_ready(false)?;

        let aqa = ((ADMIN_QUEUE_DEPTH - 1) << 16) | (ADMIN_QUEUE_DEPTH - 1);
        self.regs
            .write_u32(reg::AQA, aqa)
            .map_err(NvmeError::Kernel)?;
        self.regs
            .write_u64(reg::ASQ, self.admin_sq.base().get())
            .map_err(NvmeError::Kernel)?;
        self.regs
            .write_u64(reg::ACQ, self.admin_cq.base().get())
            .map_err(NvmeError::Kernel)?;

        let cc = CC_EN | CC_CSS_NVM | CC_IOSQES | CC_IOCQES;
        self.regs
            .write_u32(reg::CC, cc)
            .map_err(NvmeError::Kernel)?;
        self.wait_ready(true)
    }

    fn wait_ready(&self, enabled: bool) -> Result<(), NvmeError> {
        for _ in 0..self.poll_limit {
            let csts = self.regs.read_u32(reg::CSTS).map_err(NvmeError::Kernel)?;
            if (csts & CSTS_RDY != 0) == enabled {
                return Ok(());
            }
            if csts & CSTS_CFS != 0 {
                return Err(NvmeError::ControllerFatal);
            }
            core::hint::spin_loop();
        }
        Err(NvmeError::Timeout)
    }

    fn identify_controller(&mut self) -> Result<(), NvmeError> {
        let mut command = NvmeCommand::identify_controller();
        command.nsid = 0;
        command.prp1 = self.data.phys().get();
        self.submit_admin(command)?;

        self.data
            .read(4, &mut self.info.serial)
            .map_err(NvmeError::Kernel)?;
        self.data
            .read(24, &mut self.info.model)
            .map_err(NvmeError::Kernel)?;
        self.data
            .read(64, &mut self.info.firmware)
            .map_err(NvmeError::Kernel)?;
        Ok(())
    }

    fn identify_namespace(&mut self) -> Result<(), NvmeError> {
        let mut command = NvmeCommand::new(admin_opcode::IDENTIFY);
        command.nsid = NAMESPACE_ID;
        command.cdw10 = identify_cns::NAMESPACE;
        command.prp1 = self.data.phys().get();
        self.submit_admin(command)?;

        let mut nsze = [0u8; 8];
        self.data.read(0, &mut nsze).map_err(NvmeError::Kernel)?;
        let blocks = u64::from_le_bytes(nsze);

        let mut flbas = [0u8; 1];
        let mut nlbaf = [0u8; 1];
        self.data.read(26, &mut flbas).map_err(NvmeError::Kernel)?;
        self.data.read(25, &mut nlbaf).map_err(NvmeError::Kernel)?;
        let format_index = usize::from(flbas[0] & 0x0f);
        if format_index > usize::from(nlbaf[0]) {
            return Err(NvmeError::Kernel(KernelError::Corrupted));
        }
        let mut format = [0u8; 4];
        self.data
            .read(128 + format_index * 4, &mut format)
            .map_err(NvmeError::Kernel)?;
        let lbads = format[2];
        if lbads == 0 || lbads > 12 {
            return Err(NvmeError::Kernel(KernelError::Corrupted));
        }

        self.info.nsid = NAMESPACE_ID;
        self.info.block_size = 1 << lbads;
        self.info.blocks = blocks;
        Ok(())
    }

    fn create_io_queues(&mut self) -> Result<(), NvmeError> {
        let mut command = NvmeCommand::new(admin_opcode::CREATE_IO_CQ);
        command.cdw10 = ((IO_QUEUE_DEPTH - 1) << 16) | u32::from(IO_QUEUE_ID);
        // Physically contiguous CQ. `IEN` (cdw11 bit 1) is only set when
        // MSI-X is active; polling remains the completion path either way.
        command.cdw11 = 1 | if self.msix_active { 1 << 1 } else { 0 };
        command.prp1 = self.io_cq.base().get();
        self.submit_admin(command)?;

        let mut command = NvmeCommand::new(admin_opcode::CREATE_IO_SQ);
        command.cdw10 = ((IO_QUEUE_DEPTH - 1) << 16) | u32::from(IO_QUEUE_ID);
        command.cdw11 = (u32::from(IO_QUEUE_ID) << 16) | 1;
        command.prp1 = self.io_sq.base().get();
        self.submit_admin(command)?;
        Ok(())
    }

    /// Delete the I/O queues before recreating them with new interrupt state.
    ///
    /// NVMe requires the SQ to be deleted before its CQ; both queues must be
    /// empty, which holds because transfers are synchronous.
    fn delete_io_queues(&mut self) -> Result<(), NvmeError> {
        let mut command = NvmeCommand::new(admin_opcode::DELETE_IO_SQ);
        command.cdw10 = u32::from(IO_QUEUE_ID);
        self.submit_admin(command)?;
        let mut command = NvmeCommand::new(admin_opcode::DELETE_IO_CQ);
        command.cdw10 = u32::from(IO_QUEUE_ID);
        self.submit_admin(command)?;
        self.io_sq.reset();
        self.io_cq.reset();
        Ok(())
    }

    /// Recreate the I/O queues with the current [`Self::msix_active`] state.
    fn recreate_io_queues(&mut self) -> Result<(), NvmeError> {
        self.delete_io_queues()?;
        self.create_io_queues()
    }

    /// Finish MSI-X bring-up: arm `IEN=1` on the I/O CQ and unmask.
    ///
    /// If the interrupt-mode queues cannot be recreated, the driver falls back
    /// to a polling-only CQ and reports the original error; the device stays
    /// usable instead of leaving the block layer without a queue.
    fn finish_msix(&mut self, vectors: usize) -> Result<usize, NvmeError> {
        self.msix_active = true;
        if let Err(error) = self.recreate_io_queues() {
            self.msix_active = false;
            let _ = self.delete_io_queues();
            return match self.create_io_queues() {
                Ok(()) => Err(error),
                Err(fallback) => Err(fallback),
            };
        }
        self.unmask_interrupts()?;
        Ok(vectors)
    }

    /// Program MSI-X entry 0 through the controller's BAR0 mapping.
    fn program_msix<C: PciConfig>(
        &mut self,
        config: &mut C,
        address: PciAddress,
        bars: &[Bar; BAR_COUNT as usize],
        msix: MsixCapability,
        apic_id: u8,
        vector: u8,
    ) -> Result<usize, NvmeError> {
        self.mask_interrupts()?;
        program_msix_table(config, address, bars, msix, &mut self.regs, apic_id, vector)
    }

    /// Program MSI-X entry 0 through an explicitly mapped table window.
    #[allow(clippy::too_many_arguments)]
    fn program_msix_with_table<C: PciConfig, W: MmioAccess>(
        &mut self,
        config: &mut C,
        address: PciAddress,
        bars: &[Bar; BAR_COUNT as usize],
        msix: MsixCapability,
        table_window: &mut W,
        apic_id: u8,
        vector: u8,
    ) -> Result<usize, NvmeError> {
        self.mask_interrupts()?;
        program_msix_table(config, address, bars, msix, table_window, apic_id, vector)
    }

    /// Create the I/O queues once with the interrupt state from
    /// [`Self::msix_active`] and unmask after MSI-X is armed.
    ///
    /// A failure after MSI-X was enabled (the CQ cannot be created with
    /// `IEN=1`) disables the capability, resets the controller and retries the
    /// queues in polling mode. The original error is kept in
    /// [`Self::msix_error`] so the adapter can log it without losing the
    /// device.
    fn finish_start<C: PciConfig>(
        &mut self,
        config: &mut C,
        address: PciAddress,
        mut msix: MsixCapability,
        result: Result<usize, NvmeError>,
    ) -> Result<(), NvmeError> {
        match result {
            Ok(_vectors) => {
                self.msix_active = true;
                if let Err(error) = self.create_io_queues() {
                    self.msix_active = false;
                    self.msix_error = Some(error);
                    let _ = msix.set_enabled(config, address, false);
                    self.reset()?;
                    self.create_io_queues()?;
                    return Ok(());
                }
                self.unmask_interrupts()
            }
            Err(error) => {
                self.msix_active = false;
                self.msix_error = Some(error);
                let _ = msix.set_enabled(config, address, false);
                self.create_io_queues()
            }
        }
    }

    // -- command submission --------------------------------------------

    fn submit_admin(&mut self, mut command: NvmeCommand) -> Result<Completion, NvmeError> {
        let command_id = self.next_command_id();
        command.command_id = command_id;
        let slot = self.admin_sq.reserve().map_err(map_queue_error)?;
        let offset = queue_offset(
            self.admin.phys(),
            self.admin_sq.base(),
            slot as usize * size_of::<NvmeCommand>(),
        )?;
        self.admin
            .write(offset, &encode_command(&command))
            .map_err(NvmeError::Kernel)?;
        fence(Ordering::SeqCst);
        let tail = self.admin_sq.tail();
        self.ring_sq(ADMIN_QUEUE_ID, tail)?;
        let completion =
            self.poll_completion(&self.admin, &self.admin_cq, command_id, command.opcode)?;
        self.admin_sq.complete().map_err(map_queue_error)?;
        // The device published an entry; account for it before consuming the
        // consumer index. `push`/`pop` keep the phase bit in sync.
        self.admin_cq.push().map_err(map_queue_error)?;
        self.admin_cq.pop().map_err(map_queue_error)?;
        self.ring_cq(ADMIN_QUEUE_ID, self.admin_cq.head())?;
        Ok(completion)
    }

    fn submit_io(&mut self, mut command: NvmeCommand) -> Result<Completion, NvmeError> {
        let command_id = self.next_command_id();
        command.command_id = command_id;
        let slot = self.io_sq.reserve().map_err(map_queue_error)?;
        let offset = queue_offset(
            self.io.phys(),
            self.io_sq.base(),
            slot as usize * size_of::<NvmeCommand>(),
        )?;
        self.io
            .write(offset, &encode_command(&command))
            .map_err(NvmeError::Kernel)?;
        fence(Ordering::SeqCst);
        let tail = self.io_sq.tail();
        self.ring_sq(IO_QUEUE_ID, tail)?;
        let completion = self.poll_completion(&self.io, &self.io_cq, command_id, command.opcode)?;
        self.io_sq.complete().map_err(map_queue_error)?;
        self.io_cq.push().map_err(map_queue_error)?;
        self.io_cq.pop().map_err(map_queue_error)?;
        self.ring_cq(IO_QUEUE_ID, self.io_cq.head())?;
        Ok(completion)
    }

    fn next_command_id(&mut self) -> u16 {
        let id = self.next_command_id;
        self.next_command_id = self.next_command_id.wrapping_add(1);
        if self.next_command_id == 0 {
            self.next_command_id = 1;
        }
        id
    }

    fn ring_sq(&mut self, queue: u16, tail: u32) -> Result<(), NvmeError> {
        let stride = 4u64 << self.doorbell_stride;
        let offset = reg::DOORBELL_BASE as u64 + u64::from(queue) * 2 * stride;
        self.regs
            .write_u32(
                usize::try_from(offset).map_err(|_| NvmeError::InvalidArgument)?,
                tail,
            )
            .map_err(NvmeError::Kernel)
    }

    fn ring_cq(&mut self, queue: u16, head: u32) -> Result<(), NvmeError> {
        let stride = 4u64 << self.doorbell_stride;
        let offset = reg::DOORBELL_BASE as u64 + (u64::from(queue) * 2 + 1) * stride;
        self.regs
            .write_u32(
                usize::try_from(offset).map_err(|_| NvmeError::InvalidArgument)?,
                head,
            )
            .map_err(NvmeError::Kernel)
    }

    fn poll_completion(
        &self,
        dma: &D,
        queue: &CompletionQueue,
        expected_id: u16,
        opcode: u8,
    ) -> Result<Completion, NvmeError> {
        let head = queue.head();
        let phase = queue.phase();
        let offset = queue_offset(
            dma.phys(),
            queue.base(),
            head as usize * size_of::<Completion>(),
        )?;
        let mut spins = 0u32;
        let mut mismatches = 0u32;
        let mut unexpected = None;
        loop {
            let mut bytes = [0u8; size_of::<Completion>()];
            dma.read(offset, &mut bytes).map_err(NvmeError::Kernel)?;
            let completion = decode_completion(&bytes);
            if completion.status().phase() == phase {
                if completion.command_id == expected_id {
                    if !completion.is_success() {
                        return Err(NvmeError::Completion {
                            command_id: completion.command_id,
                            opcode,
                            status: completion.status().code(),
                        });
                    }
                    return Ok(completion);
                }
                // The device overwrites the CQ slot in place. A poll racing
                // with that DMA store can see the previous id with the new
                // phase bit, so keep looking instead of failing on the first
                // mismatch; a real surprise still surfaces below.
                unexpected = Some(completion.command_id);
                mismatches += 1;
                if mismatches >= MISMATCH_POLL_LIMIT {
                    return Err(NvmeError::UnexpectedCompletion {
                        expected: expected_id,
                        actual: completion.command_id,
                    });
                }
            }
            spins += 1;
            if spins >= self.poll_limit {
                return match unexpected {
                    Some(actual) => Err(NvmeError::UnexpectedCompletion {
                        expected: expected_id,
                        actual,
                    }),
                    None => Err(NvmeError::Timeout),
                };
            }
            if spins & 0x3fff == 0 {
                let csts = self.regs.read_u32(reg::CSTS).map_err(NvmeError::Kernel)?;
                if csts & CSTS_CFS != 0 {
                    return Err(NvmeError::ControllerFatal);
                }
            }
            core::hint::spin_loop();
        }
    }

    // -- data commands -------------------------------------------------

    fn data_command(
        &mut self,
        opcode: u8,
        offset: u64,
        len: usize,
    ) -> Result<NvmeCommand, NvmeError> {
        self.validate_range(offset, len)?;
        let blocks = len / LOGICAL_BLOCK_SIZE as usize;
        if blocks == 0 || blocks > u16::MAX as usize {
            return Err(NvmeError::InvalidArgument);
        }
        let lba = offset / u64::from(LOGICAL_BLOCK_SIZE);
        let (prp1, prp2) = self.prepare_prps(len)?;
        let mut command = NvmeCommand::new(opcode);
        command.nsid = self.info.nsid;
        command.prp1 = prp1;
        command.prp2 = prp2;
        command.cdw10 = lba as u32;
        command.cdw11 = (lba >> 32) as u32;
        command.cdw12 = (blocks - 1) as u32;
        Ok(command)
    }

    fn validate_range(&self, offset: u64, len: usize) -> Result<(), NvmeError> {
        if len == 0
            || len > MAX_IO_BYTES
            || !len.is_multiple_of(LOGICAL_BLOCK_SIZE as usize)
            || !offset.is_multiple_of(u64::from(LOGICAL_BLOCK_SIZE))
        {
            return Err(NvmeError::InvalidArgument);
        }
        let capacity = self
            .info
            .blocks
            .checked_mul(u64::from(LOGICAL_BLOCK_SIZE))
            .ok_or(NvmeError::InvalidArgument)?;
        let end = offset
            .checked_add(len as u64)
            .ok_or(NvmeError::InvalidArgument)?;
        if end > capacity {
            return Err(NvmeError::InvalidArgument);
        }
        Ok(())
    }

    /// Build PRP1/PRP2 for a page-aligned, physically contiguous payload.
    ///
    /// One page uses PRP1 only, two pages use PRP2 as the second page and more
    /// pages use PRP2 as a PRP list. The list is written into the reserved
    /// page after the payload.
    fn prepare_prps(&mut self, len: usize) -> Result<(u64, u64), NvmeError> {
        if len == 0 || len > MAX_IO_BYTES {
            return Err(NvmeError::InvalidArgument);
        }
        let base = self.data.phys().get();
        let pages = len.div_ceil(PAGE);
        match pages {
            0 => Err(NvmeError::InvalidArgument),
            1 => Ok((base, 0)),
            2 => Ok((base, base + PAGE as u64)),
            _ => {
                let list_offset = DATA_PAGES * PAGE;
                for index in 1..pages {
                    let entry = base + (index * PAGE) as u64;
                    self.data
                        .write(list_offset + (index - 1) * 8, &entry.to_le_bytes())
                        .map_err(NvmeError::Kernel)?;
                }
                fence(Ordering::SeqCst);
                Ok((base, base + list_offset as u64))
            }
        }
    }
}

/// Offset of `queue_base + offset` inside a DMA region starting at `dma_phys`.
fn queue_offset(
    dma_phys: PhysAddr,
    queue_base: PhysAddr,
    offset: usize,
) -> Result<usize, NvmeError> {
    let start = queue_base
        .get()
        .checked_sub(dma_phys.get())
        .ok_or(NvmeError::InvalidArgument)?;
    let start = usize::try_from(start).map_err(|_| NvmeError::InvalidArgument)?;
    start.checked_add(offset).ok_or(NvmeError::InvalidArgument)
}

/// Validate and program MSI-X entry 0, then enable the capability.
///
/// The function mask stays asserted while the table is written, so no
/// interrupt can escape for an entry that has not been configured yet. On
/// failure the capability is left disabled.
#[allow(clippy::too_many_arguments)]
fn program_msix_table<C: PciConfig, W: MmioAccess>(
    config: &mut C,
    address: PciAddress,
    bars: &[Bar; BAR_COUNT as usize],
    mut msix: MsixCapability,
    table_window: &mut W,
    apic_id: u8,
    vector: u8,
) -> Result<usize, NvmeError> {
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
            Err(NvmeError::Kernel(error))
        }
    }
}

fn validate_region<D: NvmeDma>(region: &D, minimum: usize) -> Result<(), NvmeError> {
    if region.len() < minimum || !region.len().is_multiple_of(PAGE) {
        return Err(NvmeError::InvalidArgument);
    }
    let phys = region.phys().get();
    if phys == 0 || !phys.is_multiple_of(PAGE as u64) {
        return Err(NvmeError::InvalidArgument);
    }
    Ok(())
}

fn map_queue_error(error: KernelError) -> NvmeError {
    match error {
        KernelError::Busy | KernelError::WouldBlock => NvmeError::QueueFull,
        other => NvmeError::Kernel(other),
    }
}

/// Keep a missing or unusable PCI capability typed as `NotSupported`.
fn map_pci_error(error: KernelError) -> NvmeError {
    match error {
        KernelError::NotSupported => NvmeError::NotSupported,
        other => NvmeError::Kernel(other),
    }
}

/// Encode one 64-byte submission entry in little-endian form.
pub fn encode_command(command: &NvmeCommand) -> [u8; 64] {
    let mut bytes = [0u8; 64];
    bytes[0] = command.opcode;
    bytes[1] = command.flags;
    bytes[2..4].copy_from_slice(&command.command_id.to_le_bytes());
    bytes[4..8].copy_from_slice(&command.nsid.to_le_bytes());
    bytes[8..12].copy_from_slice(&command.cdw2.to_le_bytes());
    bytes[12..16].copy_from_slice(&command.cdw3.to_le_bytes());
    bytes[16..24].copy_from_slice(&command.metadata.to_le_bytes());
    bytes[24..32].copy_from_slice(&command.prp1.to_le_bytes());
    bytes[32..40].copy_from_slice(&command.prp2.to_le_bytes());
    bytes[40..44].copy_from_slice(&command.cdw10.to_le_bytes());
    bytes[44..48].copy_from_slice(&command.cdw11.to_le_bytes());
    bytes[48..52].copy_from_slice(&command.cdw12.to_le_bytes());
    bytes[52..56].copy_from_slice(&command.cdw13.to_le_bytes());
    bytes[56..60].copy_from_slice(&command.cdw14.to_le_bytes());
    bytes[60..64].copy_from_slice(&command.cdw15.to_le_bytes());
    bytes
}

/// Decode one 16-byte completion entry in little-endian form.
pub fn decode_completion(bytes: &[u8; 16]) -> Completion {
    Completion {
        result: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        reserved: u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
        sq_head: u16::from_le_bytes([bytes[8], bytes[9]]),
        sq_id: u16::from_le_bytes([bytes[10], bytes[11]]),
        command_id: u16::from_le_bytes([bytes[12], bytes[13]]),
        status: u16::from_le_bytes([bytes[14], bytes[15]]),
    }
}

/// Encode one completion entry; used by host tests and future backends.
pub fn encode_completion(completion: &Completion) -> [u8; 16] {
    let mut bytes = [0u8; 16];
    bytes[0..4].copy_from_slice(&completion.result.to_le_bytes());
    bytes[4..8].copy_from_slice(&completion.reserved.to_le_bytes());
    bytes[8..10].copy_from_slice(&completion.sq_head.to_le_bytes());
    bytes[10..12].copy_from_slice(&completion.sq_id.to_le_bytes());
    bytes[12..14].copy_from_slice(&completion.command_id.to_le_bytes());
    bytes[14..16].copy_from_slice(&completion.status.to_le_bytes());
    bytes
}

#[cfg(test)]
mod tests;
