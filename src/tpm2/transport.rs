//! TPM transport contract, typed errors and the deferred TIS stub.
//!
//! The transport exposes a safe view of one 4 KiB MMIO window. Register and
//! buffer offsets are byte offsets from the window base; the CRB driver checks
//! them against [`MMIO_WINDOW_SIZE`] before calling the backend. The kernel
//! crate provides the real adapter over its TCB MMIO mapper; host tests use an
//! in-memory backend.

use kernel_core::KernelError;

/// Size of the CRB MMIO window mapped by the transport.
pub const MMIO_WINDOW_SIZE: usize = 0x1000;

/// Result type used by the TPM2 driver.
pub type TpmResult<T> = core::result::Result<T, TpmError>;

/// Typed TPM2 driver errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TpmError {
    /// Caller supplied an unusable argument or buffer.
    InvalidArgument,
    /// The requested transport or feature is not implemented yet.
    NotSupported,
    /// Low-level I/O failure reported by a backend.
    Io,
    /// Deadline expired while polling a TPM register.
    Timeout,
    /// Error reported by a transport backend.
    Transport(KernelError),
    /// Command bytes do not form a valid TPM2 request header.
    MalformedCommand,
    /// TPM2 response is truncated, oversized or structurally invalid.
    MalformedResponse,
    /// Response tag does not match the command's session mode.
    UnexpectedTag,
    /// TPM2 response code is non-zero; carries the raw `TPM_RC` value.
    ResponseCode(u32),
    /// Command does not fit in the CRB command buffer.
    CommandTooLarge,
    /// Response header size exceeds the CRB response buffer capacity.
    ResponseSizeInvalid,
    /// Caller response buffer is smaller than the TPM2 response.
    ResponseBufferTooSmall,
    /// Access outside the mapped 4 KiB MMIO window.
    Bounds,
    /// `CRB_LOC_STATE.tpmRegValidSts` is clear.
    RegisterInvalid,
    /// Locality 0 was not granted before the deadline.
    LocalityDenied,
    /// TPM is idle after `cmdReady` or reported an error state.
    TpmNotReady,
    /// CRB reported a fatal device error (`CRB_CTRL_STS.tpmSts`).
    DeviceError,
}

impl From<KernelError> for TpmError {
    fn from(error: KernelError) -> Self {
        match error {
            KernelError::Timeout => Self::Timeout,
            KernelError::NotSupported => Self::NotSupported,
            KernelError::InvalidArgument => Self::InvalidArgument,
            KernelError::Io => Self::Io,
            other => Self::Transport(other),
        }
    }
}

impl From<TpmError> for KernelError {
    fn from(error: TpmError) -> Self {
        match error {
            TpmError::InvalidArgument
            | TpmError::MalformedCommand
            | TpmError::CommandTooLarge
            | TpmError::Bounds => Self::InvalidArgument,
            TpmError::NotSupported => Self::NotSupported,
            TpmError::Io | TpmError::DeviceError | TpmError::ResponseCode(_) => Self::Io,
            TpmError::Timeout => Self::Timeout,
            TpmError::MalformedResponse
            | TpmError::UnexpectedTag
            | TpmError::ResponseSizeInvalid
            | TpmError::ResponseBufferTooSmall
            | TpmError::RegisterInvalid => Self::Corrupted,
            TpmError::LocalityDenied | TpmError::TpmNotReady => Self::Busy,
            TpmError::Transport(error) => error,
        }
    }
}

/// Safe register and buffer access to one mapped TPM MMIO window.
///
/// Implementations must be side-effect free on read, little-endian on 32-bit
/// registers and bounds-checked like the kernel `MmioAccess` contract. The
/// 32-bit methods use byte offsets that are multiples of four.
pub trait TpmTransport {
    /// Read a 32-bit register at `offset`.
    fn read32(&self, offset: usize) -> TpmResult<u32>;

    /// Write a 32-bit register at `offset`.
    fn write32(&mut self, offset: usize, value: u32) -> TpmResult<()>;

    /// Copy `out.len()` bytes starting at `offset`.
    fn read_bytes(&self, offset: usize, out: &mut [u8]) -> TpmResult<()>;

    /// Copy `data` starting at `offset`.
    fn write_bytes(&mut self, offset: usize, data: &[u8]) -> TpmResult<()>;
}

/// Bounds check for an access inside the mapped 4 KiB transport window.
pub(crate) fn check_window(offset: usize, len: usize) -> TpmResult<()> {
    let end = offset.checked_add(len).ok_or(TpmError::Bounds)?;
    if end > MMIO_WINDOW_SIZE {
        return Err(TpmError::Bounds);
    }
    Ok(())
}

/// Placeholder for the TIS (start method 6) register protocol.
///
/// Physical machines often expose the memory-mapped TIS/FIFO interface with
/// `TPM_ACCESS`, `TPM_STS`, `TPM_DATA_FIFO`, `TPM_INTF_CAPABILITY` and
/// `TPM_DID_VID` registers. That backend is deferred to the hardware phase:
/// calling [`TisTransport::execute`] returns [`TpmError::NotSupported`] rather
/// than misinterpreting TIS registers as CRB.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TisTransport {
    control_address: u64,
}

impl TisTransport {
    /// Record the ACPI control address for a future TIS implementation.
    pub const fn new(control_address: u64) -> Self {
        Self { control_address }
    }

    /// ACPI control address supplied by the platform.
    pub const fn control_address(&self) -> u64 {
        self.control_address
    }

    /// TIS command execution is not implemented in this phase.
    pub fn execute(
        &mut self,
        _command: &[u8],
        _response: &mut [u8],
        _deadline_ns: u64,
        _now_ns: &mut dyn FnMut() -> u64,
    ) -> TpmResult<usize> {
        Err(TpmError::NotSupported)
    }
}
