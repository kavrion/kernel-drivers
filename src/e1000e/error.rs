//! Typed errors for the 82574L (`e1000e`) controller.
//!
//! Every public operation returns one of these variants; the kernel adapter
//! maps them to [`KernelError`] for syscalls and logs.

use core::fmt;

use kernel_core::KernelError;

/// Detailed error raised while validating, configuring or driving the NIC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum E1000eError {
    /// The mapped BAR window does not cover the registers used by the driver.
    BarTooSmall { len: u64, minimum: usize },
    /// The DMA region is smaller than [`DMA_BYTES`](super::DMA_BYTES).
    DmaTooSmall { len: usize, minimum: usize },
    /// The DMA physical base is not aligned to
    /// [`DMA_ALIGNMENT`](super::DMA_ALIGNMENT) bytes.
    DmaMisaligned { phys: u64, alignment: u64 },
    /// The MAC in RAL0/RAH0 is missing (`RAH.AV == 0`) or unusable.
    InvalidMac { mac: [u8; 6] },
    /// `CTRL.RST` did not self-clear inside the polling budget.
    ResetTimeout,
    /// The link is down and the caller required it during init.
    LinkDown,
    /// A register did not read back the value the driver programmed.
    Configuration {
        register: &'static str,
        expected: u32,
        actual: u32,
    },
    /// The TX ring has no free descriptor.
    QueueFull,
    /// The frame is empty or larger than [`MAX_FRAME_BYTES`](super::MAX_FRAME_BYTES).
    FrameTooLarge { length: usize, maximum: usize },
    /// A request or registration violates the driver contract.
    InvalidArgument,
    /// The device reported a receive error in the descriptor.
    RxDescriptor { status: u8, errors: u8 },
    /// A received frame spans more than one descriptor; unsupported here.
    RxFragmented { status: u8 },
    /// The descriptor carries a zero or impossible length.
    RxInvalidLength { length: usize },
    /// The received frame does not fit in the caller's buffer.
    RxOverflow { frame_len: usize, capacity: usize },
    /// An MMIO/DMA access failed below the controller layer.
    Kernel(KernelError),
}

impl From<KernelError> for E1000eError {
    fn from(error: KernelError) -> Self {
        Self::Kernel(error)
    }
}

impl From<E1000eError> for KernelError {
    fn from(error: E1000eError) -> Self {
        match error {
            E1000eError::BarTooSmall { .. }
            | E1000eError::DmaTooSmall { .. }
            | E1000eError::DmaMisaligned { .. }
            | E1000eError::FrameTooLarge { .. }
            | E1000eError::RxOverflow { .. }
            | E1000eError::InvalidArgument => KernelError::InvalidArgument,
            E1000eError::ResetTimeout => KernelError::Timeout,
            E1000eError::LinkDown => KernelError::WouldBlock,
            E1000eError::QueueFull => KernelError::Busy,
            E1000eError::InvalidMac { .. }
            | E1000eError::RxFragmented { .. }
            | E1000eError::RxInvalidLength { .. } => KernelError::Corrupted,
            E1000eError::Configuration { .. } | E1000eError::RxDescriptor { .. } => KernelError::Io,
            E1000eError::Kernel(error) => error,
        }
    }
}

impl fmt::Display for E1000eError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BarTooSmall { len, minimum } => {
                write!(f, "BAR window is {len} bytes, need at least {minimum}")
            }
            Self::DmaTooSmall { len, minimum } => {
                write!(f, "DMA region is {len} bytes, need at least {minimum}")
            }
            Self::DmaMisaligned { phys, alignment } => {
                write!(f, "DMA base {phys:#x} is not {alignment}-byte aligned")
            }
            Self::InvalidMac { mac } => write!(
                f,
                "invalid MAC {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
            ),
            Self::ResetTimeout => write!(f, "CTRL.RST did not self-clear"),
            Self::LinkDown => write!(f, "link is down"),
            Self::Configuration {
                register,
                expected,
                actual,
            } => write!(
                f,
                "{register} reads {actual:#010x}, expected {expected:#010x}"
            ),
            Self::QueueFull => write!(f, "transmit ring is full"),
            Self::FrameTooLarge { length, maximum } => {
                write!(f, "frame of {length} bytes exceeds {maximum}")
            }
            Self::InvalidArgument => write!(f, "invalid argument"),
            Self::RxDescriptor { status, errors } => {
                write!(f, "RX descriptor status {status:#04x} errors {errors:#04x}")
            }
            Self::RxFragmented { status } => {
                write!(f, "RX descriptor status {status:#04x} is not EOP")
            }
            Self::RxInvalidLength { length } => {
                write!(f, "RX descriptor length {length} is invalid")
            }
            Self::RxOverflow {
                frame_len,
                capacity,
            } => write!(f, "RX frame of {frame_len} bytes exceeds buffer {capacity}"),
            Self::Kernel(error) => write!(f, "kernel error: {error:?}"),
        }
    }
}
