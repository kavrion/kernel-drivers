//! NVMe command, completion and queue ABI plus the polling controller driver.
//!
//! This module defines the controller/admin and I/O queue ABI structures and
//! the controller built on top of them. [`controller::NvmeController`] owns
//! BAR0 access through `MmioAccess`, the admin/I/O queues, Identify, PRP lists
//! and synchronous read/write/flush commands. MSI-X and interrupts are still
//! out of scope: completions are polled with a bounded budget.

use core::fmt;

mod controller;
pub mod sgl;

pub use controller::{
    ADMIN_QUEUE_DEPTH, DATA_PAGES, IO_QUEUE_DEPTH, IO_QUEUE_ID, LOGICAL_BLOCK_SIZE, MAX_IO_BYTES,
    MAX_POLL_ITERATIONS, NAMESPACE_ID, NvmeController, NvmeDma, NvmeError, NvmeInfo,
    decode_completion, encode_command, encode_completion,
};

use kernel_core::mem::{PAGE_SIZE, PhysAddr};
use kernel_core::{KernelError, KernelResult};

/// Minimum queue depth accepted by the skeleton.
pub const MIN_QUEUE_DEPTH: u32 = 2;
/// Maximum queue depth defined by NVMe (16-bit zero-based queue size).
pub const MAX_QUEUE_DEPTH: u32 = 65_536;
/// Admin queue identifier.
pub const ADMIN_QUEUE_ID: u16 = 0;
/// Identify Controller data structure size.
pub const IDENTIFY_CONTROLLER_SIZE: usize = 4096;

/// NVMe admin command opcodes.
pub mod admin_opcode {
    pub const DELETE_IO_SQ: u8 = 0x00;
    pub const CREATE_IO_SQ: u8 = 0x01;
    pub const GET_LOG_PAGE: u8 = 0x02;
    pub const DELETE_IO_CQ: u8 = 0x04;
    pub const CREATE_IO_CQ: u8 = 0x05;
    pub const IDENTIFY: u8 = 0x06;
    pub const ABORT: u8 = 0x08;
    pub const SET_FEATURES: u8 = 0x09;
    pub const GET_FEATURES: u8 = 0x0a;
    pub const ASYNC_EVENT_REQUEST: u8 = 0x0c;
}

/// NVMe I/O command opcodes.
pub mod io_opcode {
    pub const FLUSH: u8 = 0x00;
    pub const WRITE: u8 = 0x01;
    pub const READ: u8 = 0x02;
    pub const WRITE_ZEROES: u8 = 0x08;
    pub const DATASET_MANAGEMENT: u8 = 0x09;
}

/// Identify Controller CNS values (`cdw10[7:0]`).
pub mod identify_cns {
    pub const NAMESPACE: u32 = 0x00;
    pub const CONTROLLER: u32 = 0x01;
    pub const ACTIVE_NAMESPACE_LIST: u32 = 0x02;
    pub const NAMESPACE_DESCRIPTOR_LIST: u32 = 0x03;
}

/// Generic NVMe completion status codes (`status[15:1]`).
pub mod status_code {
    pub const SUCCESS: u16 = 0x00;
    pub const INVALID_COMMAND_OPCODE: u16 = 0x01;
    pub const INVALID_FIELD_IN_COMMAND: u16 = 0x02;
    pub const COMMAND_ID_CONFLICT: u16 = 0x03;
    pub const DATA_TRANSFER_ERROR: u16 = 0x04;
    pub const COMMAND_ABORTED_POWER_LOSS: u16 = 0x05;
    pub const INTERNAL_ERROR: u16 = 0x06;
    pub const COMMAND_ABORT_REQUESTED: u16 = 0x07;
    pub const COMMAND_ABORT_SQ_DELETION: u16 = 0x08;
    pub const COMMAND_ABORT_FAILED_FETCH: u16 = 0x09;
    pub const COMMAND_ABORT_CQ_DELETION: u16 = 0x0a;
    pub const COMMAND_ABORT_SQ_FLUSH: u16 = 0x0b;
    pub const COMMAND_ABORT_INVALID_QUEUE: u16 = 0x0c;
    pub const COMMAND_ABORT_MISSING_ADMIN: u16 = 0x0d;
}

/// NVMe submission command (`struct nvme_command`, 64 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NvmeCommand {
    pub opcode: u8,
    pub flags: u8,
    pub command_id: u16,
    pub nsid: u32,
    pub cdw2: u32,
    pub cdw3: u32,
    pub metadata: u64,
    pub prp1: u64,
    pub prp2: u64,
    pub cdw10: u32,
    pub cdw11: u32,
    pub cdw12: u32,
    pub cdw13: u32,
    pub cdw14: u32,
    pub cdw15: u32,
}

impl NvmeCommand {
    pub const fn new(opcode: u8) -> Self {
        Self {
            opcode,
            flags: 0,
            command_id: 0,
            nsid: 0,
            cdw2: 0,
            cdw3: 0,
            metadata: 0,
            prp1: 0,
            prp2: 0,
            cdw10: 0,
            cdw11: 0,
            cdw12: 0,
            cdw13: 0,
            cdw14: 0,
            cdw15: 0,
        }
    }

    /// Identify Controller command with `CNS=01h` already encoded.
    pub const fn identify_controller() -> Self {
        let mut command = Self::new(admin_opcode::IDENTIFY);
        command.cdw10 = identify_cns::CONTROLLER;
        command
    }
}

/// Decoded completion status word (phase bit plus 15-bit status field).
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CompletionStatus(pub u16);

impl CompletionStatus {
    pub const PHASE_BIT: u16 = 1;

    pub const fn raw(self) -> u16 {
        self.0
    }

    pub const fn phase(self) -> bool {
        (self.0 & Self::PHASE_BIT) != 0
    }

    pub const fn code(self) -> u16 {
        (self.0 >> 1) & 0x7fff
    }

    pub const fn is_success(self) -> bool {
        self.code() == status_code::SUCCESS
    }

    pub const fn is_error(self) -> bool {
        !self.is_success()
    }
}

/// NVMe completion queue entry (`struct nvme_completion`, 16 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Completion {
    pub result: u32,
    pub reserved: u32,
    pub sq_head: u16,
    pub sq_id: u16,
    pub command_id: u16,
    pub status: u16,
}

impl Completion {
    pub const fn status(self) -> CompletionStatus {
        CompletionStatus(self.status)
    }

    pub const fn is_success(self) -> bool {
        self.status().is_success()
    }
}

/// Submission queue metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubmissionQueue {
    id: u16,
    depth: u32,
    base: PhysAddr,
    head: u32,
    tail: u32,
    pending: u32,
}

impl SubmissionQueue {
    pub const ENTRY_SIZE: usize = size_of::<NvmeCommand>();

    pub fn new(id: u16, depth: u32, base: PhysAddr) -> KernelResult<Self> {
        validate_queue(base, depth, Self::ENTRY_SIZE as u64)?;
        Ok(Self {
            id,
            depth,
            base,
            head: 0,
            tail: 0,
            pending: 0,
        })
    }

    pub const fn id(&self) -> u16 {
        self.id
    }

    pub const fn depth(&self) -> u32 {
        self.depth
    }

    pub const fn base(&self) -> PhysAddr {
        self.base
    }

    pub const fn head(&self) -> u32 {
        self.head
    }

    pub const fn tail(&self) -> u32 {
        self.tail
    }

    pub const fn len(&self) -> u32 {
        self.pending
    }

    pub const fn is_empty(&self) -> bool {
        self.pending == 0
    }

    pub const fn is_full(&self) -> bool {
        self.pending == self.depth
    }

    pub const fn bytes(&self) -> u64 {
        self.depth as u64 * Self::ENTRY_SIZE as u64
    }

    /// Reserve the next SQ slot for a command. The caller writes the command
    /// through the transport mapping and rings the corresponding doorbell.
    pub fn reserve(&mut self) -> KernelResult<u32> {
        if self.is_full() {
            return Err(KernelError::Busy);
        }
        let slot = self.tail;
        self.tail = advance(self.tail, self.depth);
        self.pending += 1;
        Ok(slot)
    }

    /// Reclaim the oldest slot after its completion was observed.
    pub fn complete(&mut self) -> KernelResult<u32> {
        if self.is_empty() {
            return Err(KernelError::WouldBlock);
        }
        let slot = self.head;
        self.head = advance(self.head, self.depth);
        self.pending -= 1;
        Ok(slot)
    }

    pub fn reset(&mut self) {
        self.head = 0;
        self.tail = 0;
        self.pending = 0;
    }
}

/// Completion queue metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompletionQueue {
    id: u16,
    depth: u32,
    base: PhysAddr,
    head: u32,
    tail: u32,
    pending: u32,
    phase: bool,
}

impl CompletionQueue {
    pub const ENTRY_SIZE: usize = size_of::<Completion>();

    pub fn new(id: u16, depth: u32, base: PhysAddr) -> KernelResult<Self> {
        validate_queue(base, depth, Self::ENTRY_SIZE as u64)?;
        Ok(Self {
            id,
            depth,
            base,
            head: 0,
            tail: 0,
            pending: 0,
            phase: true,
        })
    }

    pub const fn id(&self) -> u16 {
        self.id
    }

    pub const fn depth(&self) -> u32 {
        self.depth
    }

    pub const fn base(&self) -> PhysAddr {
        self.base
    }

    pub const fn head(&self) -> u32 {
        self.head
    }

    pub const fn tail(&self) -> u32 {
        self.tail
    }

    pub const fn len(&self) -> u32 {
        self.pending
    }

    pub const fn is_empty(&self) -> bool {
        self.pending == 0
    }

    pub const fn is_full(&self) -> bool {
        self.pending == self.depth
    }

    pub const fn bytes(&self) -> u64 {
        self.depth as u64 * Self::ENTRY_SIZE as u64
    }

    /// Expected phase bit for the next completion entry.
    pub const fn phase(&self) -> bool {
        self.phase
    }

    /// Publish the next CQ slot (controller side skeleton).
    pub fn push(&mut self) -> KernelResult<u32> {
        if self.is_full() {
            return Err(KernelError::Busy);
        }
        let slot = self.tail;
        self.tail = advance(self.tail, self.depth);
        self.pending += 1;
        Ok(slot)
    }

    /// Consume the oldest CQ slot (driver side).
    ///
    /// The phase flips every time the consumer index wraps.
    pub fn pop(&mut self) -> KernelResult<u32> {
        if self.is_empty() {
            return Err(KernelError::WouldBlock);
        }
        let slot = self.head;
        self.head = advance(self.head, self.depth);
        if self.head == 0 {
            self.phase = !self.phase;
        }
        self.pending -= 1;
        Ok(slot)
    }

    pub fn reset(&mut self) {
        self.head = 0;
        self.tail = 0;
        self.pending = 0;
        self.phase = true;
    }
}

fn advance(index: u32, depth: u32) -> u32 {
    if index + 1 >= depth { 0 } else { index + 1 }
}

fn validate_queue(base: PhysAddr, depth: u32, entry_size: u64) -> KernelResult<()> {
    if !(MIN_QUEUE_DEPTH..=MAX_QUEUE_DEPTH).contains(&depth) {
        return Err(KernelError::InvalidArgument);
    }
    if base.get() == 0 || (base.get() & (PAGE_SIZE as u64 - 1)) != 0 {
        return Err(KernelError::InvalidArgument);
    }
    let bytes = depth as u64 * entry_size;
    if base.get().checked_add(bytes).is_none() {
        return Err(KernelError::InvalidArgument);
    }
    Ok(())
}

/// Identify Controller data structure, fixed 4096-byte stub.
///
/// The prefix follows the NVMe 2.x layout through `CTRATT`; the remaining
/// bytes are reserved in this skeleton and will be named as features land.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdentifyController {
    pub vid: u16,
    pub ssvid: u16,
    pub serial_number: [u8; 20],
    pub model_number: [u8; 40],
    pub firmware_revision: [u8; 8],
    pub recommended_arbitration_burst: u8,
    pub ieee: [u8; 3],
    pub controller_multi_path_io: u8,
    pub max_data_transfer_size: u8,
    pub controller_id: u16,
    pub version: u32,
    pub rtd3_resume_latency: u32,
    pub rtd3_entry_latency: u32,
    pub optional_admin_commands: u32,
    pub controller_attributes: u32,
    pub reserved: [u8; IDENTIFY_CONTROLLER_SIZE - 100],
}

impl Default for IdentifyController {
    fn default() -> Self {
        Self {
            vid: 0,
            ssvid: 0,
            serial_number: [0; 20],
            model_number: [0; 40],
            firmware_revision: [0; 8],
            recommended_arbitration_burst: 0,
            ieee: [0; 3],
            controller_multi_path_io: 0,
            max_data_transfer_size: 0,
            controller_id: 0,
            version: 0,
            rtd3_resume_latency: 0,
            rtd3_entry_latency: 0,
            optional_admin_commands: 0,
            controller_attributes: 0,
            reserved: [0; IDENTIFY_CONTROLLER_SIZE - 100],
        }
    }
}

impl IdentifyController {
    pub fn serial_number_str(&self) -> Option<&str> {
        text_field(&self.serial_number)
    }

    pub fn model_number_str(&self) -> Option<&str> {
        text_field(&self.model_number)
    }

    pub fn firmware_revision_str(&self) -> Option<&str> {
        text_field(&self.firmware_revision)
    }
}

fn text_field(bytes: &[u8]) -> Option<&str> {
    let text = core::str::from_utf8(bytes).ok()?;
    Some(text.trim_end_matches(['\0', ' ']))
}

impl fmt::Display for CompletionStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "status {:#06x} (phase {}, code {:#04x})",
            self.0,
            self.phase() as u8,
            self.code()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::{offset_of, size_of};

    #[test]
    fn command_is_sixty_four_bytes() {
        assert_eq!(size_of::<NvmeCommand>(), 64);
        assert_eq!(offset_of!(NvmeCommand, opcode), 0);
        assert_eq!(offset_of!(NvmeCommand, command_id), 2);
        assert_eq!(offset_of!(NvmeCommand, nsid), 4);
        assert_eq!(offset_of!(NvmeCommand, metadata), 16);
        assert_eq!(offset_of!(NvmeCommand, prp1), 24);
        assert_eq!(offset_of!(NvmeCommand, prp2), 32);
        assert_eq!(offset_of!(NvmeCommand, cdw10), 40);
        assert_eq!(offset_of!(NvmeCommand, cdw15), 60);

        let command = NvmeCommand::identify_controller();
        assert_eq!(command.opcode, admin_opcode::IDENTIFY);
        assert_eq!(command.cdw10, identify_cns::CONTROLLER);
    }

    #[test]
    fn completion_layout_and_status_decode() {
        assert_eq!(size_of::<Completion>(), 16);
        assert_eq!(offset_of!(Completion, result), 0);
        assert_eq!(offset_of!(Completion, sq_head), 8);
        assert_eq!(offset_of!(Completion, command_id), 12);
        assert_eq!(offset_of!(Completion, status), 14);

        let success = CompletionStatus(1);
        assert!(success.phase());
        assert!(success.is_success());
        assert!(!success.is_error());

        let failed = CompletionStatus((status_code::INTERNAL_ERROR << 1) | 1);
        assert_eq!(failed.code(), status_code::INTERNAL_ERROR);
        assert!(failed.is_error());
    }

    #[test]
    fn identify_controller_is_four_kib() {
        assert_eq!(size_of::<IdentifyController>(), 4096);
        let identify = IdentifyController::default();
        assert_eq!(identify.serial_number_str(), Some(""));
    }

    #[test]
    fn queue_skeletons_track_wrap_around() {
        let mut sq = SubmissionQueue::new(1, 2, PhysAddr::new(0x4000)).unwrap();
        assert_eq!(sq.reserve().unwrap(), 0);
        assert_eq!(sq.reserve().unwrap(), 1);
        assert_eq!(sq.reserve(), Err(KernelError::Busy));
        assert_eq!(sq.complete().unwrap(), 0);
        assert_eq!(sq.reserve().unwrap(), 0);
        assert_eq!(sq.len(), 2);

        let mut cq = CompletionQueue::new(1, 2, PhysAddr::new(0x8000)).unwrap();
        assert!(cq.phase());
        assert_eq!(cq.push().unwrap(), 0);
        assert_eq!(cq.push().unwrap(), 1);
        assert_eq!(cq.pop().unwrap(), 0);
        assert_eq!(cq.pop().unwrap(), 1);
        assert!(!cq.phase());
    }
}
