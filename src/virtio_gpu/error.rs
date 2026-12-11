//! Typed errors for the virtio-gpu 2D protocol and driver.
//!
//! The enum is `Copy`, carry-free of allocation and maps to
//! [`kernel_core::KernelError`] at the kernel boundary.

use core::fmt;

use kernel_core::KernelError;

/// Device error response (`VIRTIO_GPU_RESP_ERR_*`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResponseError {
    /// `VIRTIO_GPU_RESP_ERR_UNSPEC`.
    Unspecified,
    /// `VIRTIO_GPU_RESP_ERR_OUT_OF_MEMORY`.
    OutOfMemory,
    /// `VIRTIO_GPU_RESP_ERR_INVALID_SCANOUT_ID`.
    InvalidScanoutId,
    /// `VIRTIO_GPU_RESP_ERR_INVALID_RESOURCE_ID`.
    InvalidResourceId,
    /// `VIRTIO_GPU_RESP_ERR_INVALID_CONTEXT_ID`.
    InvalidContextId,
    /// `VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER`.
    InvalidParameter,
    /// An unrecognized type inside the 0x1200 error range.
    Unknown(u32),
}

impl ResponseError {
    /// Decode a response type in the error range.
    pub const fn from_raw(type_: u32) -> Self {
        match type_ {
            0x1200 => Self::Unspecified,
            0x1201 => Self::OutOfMemory,
            0x1202 => Self::InvalidScanoutId,
            0x1203 => Self::InvalidResourceId,
            0x1204 => Self::InvalidContextId,
            0x1205 => Self::InvalidParameter,
            other => Self::Unknown(other),
        }
    }

    /// Raw wire type of this error.
    pub const fn raw(self) -> u32 {
        match self {
            Self::Unspecified => 0x1200,
            Self::OutOfMemory => 0x1201,
            Self::InvalidScanoutId => 0x1202,
            Self::InvalidResourceId => 0x1203,
            Self::InvalidContextId => 0x1204,
            Self::InvalidParameter => 0x1205,
            Self::Unknown(type_) => type_,
        }
    }
}

impl fmt::Display for ResponseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unspecified => f.write_str("unspecified device error"),
            Self::OutOfMemory => f.write_str("device out of memory"),
            Self::InvalidScanoutId => f.write_str("invalid scanout id"),
            Self::InvalidResourceId => f.write_str("invalid resource id"),
            Self::InvalidContextId => f.write_str("invalid context id"),
            Self::InvalidParameter => f.write_str("invalid parameter"),
            Self::Unknown(type_) => write!(f, "unknown device error type {type_:#06x}"),
        }
    }
}

/// Errors raised while encoding commands, decoding responses or driving the
/// resource bookkeeping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuError {
    /// The caller-provided buffer cannot hold the encoded command.
    BufferTooSmall { needed: usize, provided: usize },
    /// `nr_entries` does not fit the wire field or the driver limit.
    TooManyEntries { count: usize, max: usize },
    /// A transport submitted a command shorter than the control header.
    TruncatedCommand { length: usize, minimum: usize },
    /// The used length is smaller than the control header.
    TruncatedResponse { used: usize, minimum: usize },
    /// The used length exceeds the writable response buffer.
    OversizedResponse { used: usize, capacity: usize },
    /// The response payload is shorter than the message requires.
    TruncatedPayload { actual: usize, minimum: usize },
    /// The response type is not the one the command expects.
    UnexpectedResponse { expected: u32, actual: u32 },
    /// A fenced command received a response without the fence flag.
    MissingFence,
    /// The device echoed a different fence identifier.
    FenceMismatch { expected: u64, actual: u64 },
    /// The device returned a `VIRTIO_GPU_RESP_ERR_*` response.
    Device(ResponseError),

    /// A command is already in flight.
    Busy,
    /// Polling exhausted the configured budget.
    Timeout,
    /// The poll budget must be greater than zero.
    InvalidPollLimit,
    /// The device advertised zero or more than [`MAX_SCANOUTS`] scanouts.
    ///
    /// [`MAX_SCANOUTS`]: crate::virtio_gpu::protocol::MAX_SCANOUTS
    InvalidScanoutCount(u32),
    /// A scanout index is outside the device-reported range.
    InvalidScanout(u32),
    /// No free resource slot remains.
    NoFreeResource,
    /// The resource id is not tracked by the driver.
    ResourceNotFound(u32),
    /// The resource already has backing memory attached.
    AlreadyAttached(u32),
    /// The resource has no backing memory attached.
    NotAttached(u32),
    /// Width or height is zero.
    ZeroDimension,
    /// Pitch or total byte length does not fit in `u32`.
    DimensionOverflow,
    /// A supplied pitch differs from the 32bpp row size.
    PitchMismatch { expected: u32, actual: u32 },
    /// A backing entry is empty, null or overflows the address space.
    InvalidBacking { index: usize },
    /// Backing memory is smaller than the resource needs.
    BackingTooSmall { required: u64, provided: u64 },
    /// A rectangle is empty or outside the resource.
    InvalidRect,
    /// The transfer offset is not 32bpp aligned.
    InvalidOffset(u64),
    /// The transfer range leaves the backing memory.
    TransferOutOfBounds,
}

impl fmt::Display for GpuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BufferTooSmall { needed, provided } => {
                write!(f, "buffer too small: need {needed} bytes, have {provided}")
            }
            Self::TooManyEntries { count, max } => {
                write!(f, "too many entries: {count}, maximum {max}")
            }
            Self::TruncatedCommand { length, minimum } => write!(
                f,
                "truncated command: {length} bytes, need at least {minimum}"
            ),
            Self::TruncatedResponse { used, minimum } => write!(
                f,
                "truncated response: used {used} bytes, need at least {minimum}"
            ),
            Self::OversizedResponse { used, capacity } => write!(
                f,
                "oversized response: used {used} bytes, capacity {capacity}"
            ),
            Self::TruncatedPayload { actual, minimum } => write!(
                f,
                "truncated payload: {actual} bytes, need at least {minimum}"
            ),
            Self::UnexpectedResponse { expected, actual } => write!(
                f,
                "unexpected response type {actual:#06x}, expected {expected:#06x}"
            ),
            Self::MissingFence => f.write_str("response lost the fence flag"),
            Self::FenceMismatch { expected, actual } => {
                write!(f, "fence mismatch: expected {expected}, got {actual}")
            }
            Self::Device(error) => write!(f, "device error: {error}"),

            Self::Busy => f.write_str("a virtio-gpu command is already in flight"),
            Self::Timeout => f.write_str("virtio-gpu command timed out"),
            Self::InvalidPollLimit => f.write_str("poll limit must be greater than zero"),
            Self::InvalidScanoutCount(count) => {
                write!(f, "invalid scanout count {count}")
            }
            Self::InvalidScanout(id) => write!(f, "invalid scanout {id}"),
            Self::NoFreeResource => f.write_str("no free virtio-gpu resource slot"),
            Self::ResourceNotFound(id) => write!(f, "resource {id} is not tracked"),
            Self::AlreadyAttached(id) => write!(f, "resource {id} already has backing"),
            Self::NotAttached(id) => write!(f, "resource {id} has no backing"),
            Self::ZeroDimension => f.write_str("width and height must be non-zero"),
            Self::DimensionOverflow => f.write_str("resource dimensions overflow u32"),
            Self::PitchMismatch { expected, actual } => {
                write!(f, "pitch mismatch: expected {expected}, got {actual}")
            }
            Self::InvalidBacking { index } => {
                write!(f, "invalid backing entry at index {index}")
            }
            Self::BackingTooSmall { required, provided } => {
                write!(
                    f,
                    "backing too small: need {required} bytes, have {provided}"
                )
            }
            Self::InvalidRect => f.write_str("rectangle is empty or outside the resource"),
            Self::InvalidOffset(offset) => {
                write!(f, "transfer offset {offset:#x} is not 32bpp aligned")
            }
            Self::TransferOutOfBounds => f.write_str("transfer range leaves the backing"),
        }
    }
}

impl From<GpuError> for KernelError {
    fn from(error: GpuError) -> Self {
        match error {
            GpuError::Busy => Self::Busy,
            GpuError::Timeout => Self::Timeout,
            GpuError::NoFreeResource => Self::NoMemory,
            GpuError::ResourceNotFound(_)
            | GpuError::InvalidScanout(_)
            | GpuError::Device(ResponseError::InvalidResourceId)
            | GpuError::Device(ResponseError::InvalidScanoutId) => Self::NotFound,
            GpuError::Device(ResponseError::OutOfMemory) => Self::NoMemory,
            GpuError::Device(ResponseError::InvalidParameter)
            | GpuError::Device(ResponseError::InvalidContextId) => Self::InvalidArgument,
            GpuError::Device(ResponseError::Unspecified)
            | GpuError::Device(ResponseError::Unknown(_)) => Self::Io,
            GpuError::TruncatedCommand { .. }
            | GpuError::TruncatedResponse { .. }
            | GpuError::OversizedResponse { .. }
            | GpuError::TruncatedPayload { .. }
            | GpuError::UnexpectedResponse { .. }
            | GpuError::MissingFence
            | GpuError::FenceMismatch { .. } => Self::Corrupted,
            GpuError::BufferTooSmall { .. }
            | GpuError::TooManyEntries { .. }
            | GpuError::InvalidPollLimit
            | GpuError::InvalidScanoutCount(_)
            | GpuError::AlreadyAttached(_)
            | GpuError::NotAttached(_)
            | GpuError::ZeroDimension
            | GpuError::DimensionOverflow
            | GpuError::PitchMismatch { .. }
            | GpuError::InvalidBacking { .. }
            | GpuError::BackingTooSmall { .. }
            | GpuError::InvalidRect
            | GpuError::InvalidOffset(_)
            | GpuError::TransferOutOfBounds => Self::InvalidArgument,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_errors_round_trip_their_wire_value() {
        let known = [
            ResponseError::Unspecified,
            ResponseError::OutOfMemory,
            ResponseError::InvalidScanoutId,
            ResponseError::InvalidResourceId,
            ResponseError::InvalidContextId,
            ResponseError::InvalidParameter,
        ];
        for error in known {
            assert_eq!(ResponseError::from_raw(error.raw()), error);
        }
        assert_eq!(
            ResponseError::from_raw(0x12fe),
            ResponseError::Unknown(0x12fe)
        );
        assert_eq!(ResponseError::Unknown(0x12fe).raw(), 0x12fe);
    }

    #[test]
    fn kernel_error_mapping_is_stable() {
        assert_eq!(KernelError::from(GpuError::Timeout), KernelError::Timeout);
        assert_eq!(
            KernelError::from(GpuError::TruncatedResponse {
                used: 0,
                minimum: 24
            }),
            KernelError::Corrupted
        );
        assert_eq!(
            KernelError::from(GpuError::Device(ResponseError::OutOfMemory)),
            KernelError::NoMemory
        );
        assert_eq!(
            KernelError::from(GpuError::InvalidRect),
            KernelError::InvalidArgument
        );
    }
}
