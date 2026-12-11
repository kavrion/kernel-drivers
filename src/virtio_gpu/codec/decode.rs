use crate::virtio_gpu::codec::wire::Reader;
use crate::virtio_gpu::error::{GpuError, ResponseError};
use crate::virtio_gpu::protocol::{
    self, CAPSET_INFO_PAYLOAD_SIZE, CTRL_HDR_SIZE, CtrlHeader, DISPLAY_ONE_SIZE, DisplayOne,
    MAX_SCANOUTS, resp,
};

/// Decoded `GET_DISPLAY_INFO` payload.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DisplayInfo {
    /// One entry per possible scanout, in device order.
    pub scanouts: [DisplayOne; MAX_SCANOUTS],
}

impl DisplayInfo {
    pub fn scanout(&self, index: usize) -> Option<DisplayOne> {
        self.scanouts.get(index).copied()
    }

    pub fn enabled_count(&self) -> usize {
        self.scanouts
            .iter()
            .filter(|scanout| scanout.is_enabled())
            .count()
    }
}

/// Decoded `GET_CAPSET_INFO` payload.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CapsetInfo {
    pub id: u32,
    pub max_version: u32,
    pub max_size: u32,
}

/// A validated response header plus its payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Response<'a> {
    header: CtrlHeader,
    payload: &'a [u8],
    used: usize,
}

impl<'a> Response<'a> {
    /// Validate a device response.
    ///
    /// `used_len` is the value from the used ring. It must fit `buffer` and
    /// cover at least the control header. Error responses are converted to
    /// [`GpuError::Device`] here, before any payload is exposed.
    pub fn parse(buffer: &'a [u8], used_len: usize) -> Result<Self, GpuError> {
        if used_len > buffer.len() {
            return Err(GpuError::OversizedResponse {
                used: used_len,
                capacity: buffer.len(),
            });
        }
        if used_len < CTRL_HDR_SIZE {
            return Err(GpuError::TruncatedResponse {
                used: used_len,
                minimum: CTRL_HDR_SIZE,
            });
        }
        let mut reader = Reader::new(&buffer[..used_len]);
        let header = CtrlHeader {
            type_: reader.u32()?,
            flags: reader.u32()?,
            fence_id: reader.u64()?,
            ctx_id: reader.u32()?,
            ring_idx: reader.u8()?,
            padding: [reader.u8()?, reader.u8()?, reader.u8()?],
        };
        if protocol::is_error_type(header.type_) {
            return Err(GpuError::Device(ResponseError::from_raw(header.type_)));
        }
        Ok(Self {
            header,
            payload: &buffer[CTRL_HDR_SIZE..used_len],
            used: used_len,
        })
    }

    pub const fn header(&self) -> CtrlHeader {
        self.header
    }

    pub const fn used_len(&self) -> usize {
        self.used
    }

    pub const fn payload(&self) -> &'a [u8] {
        self.payload
    }

    /// Require a specific success response type.
    pub fn expect_type(&self, expected: u32) -> Result<(), GpuError> {
        if self.header.type_ != expected {
            return Err(GpuError::UnexpectedResponse {
                expected,
                actual: self.header.type_,
            });
        }
        Ok(())
    }

    /// Require the no-payload success response.
    pub fn expect_nodata(&self) -> Result<(), GpuError> {
        self.expect_type(resp::OK_NODATA)
    }

    /// Require the fence flag and the exact fence echoed by the device.
    pub fn expect_fence(&self, fence_id: u64) -> Result<(), GpuError> {
        if !self.header.has_fence() {
            return Err(GpuError::MissingFence);
        }
        if self.header.fence_id != fence_id {
            return Err(GpuError::FenceMismatch {
                expected: fence_id,
                actual: self.header.fence_id,
            });
        }
        Ok(())
    }

    /// Decode the 16 `pmodes` entries of a `GET_DISPLAY_INFO` response.
    pub fn display_info(&self) -> Result<DisplayInfo, GpuError> {
        self.expect_type(resp::OK_DISPLAY_INFO)?;
        let minimum = MAX_SCANOUTS * DISPLAY_ONE_SIZE;
        if self.payload.len() < minimum {
            return Err(GpuError::TruncatedPayload {
                actual: self.payload.len(),
                minimum,
            });
        }
        let mut reader = Reader::new(self.payload);
        let mut scanouts = [DisplayOne::default(); MAX_SCANOUTS];
        for scanout in &mut scanouts {
            *scanout = DisplayOne {
                rect: protocol::Rect::new(
                    reader.u32()?,
                    reader.u32()?,
                    reader.u32()?,
                    reader.u32()?,
                ),
                enabled: reader.u32()?,
                flags: reader.u32()?,
            };
        }
        Ok(DisplayInfo { scanouts })
    }

    /// Decode a `GET_CAPSET_INFO` response.
    pub fn capset_info(&self) -> Result<CapsetInfo, GpuError> {
        self.expect_type(resp::OK_CAPSET_INFO)?;
        if self.payload.len() < CAPSET_INFO_PAYLOAD_SIZE {
            return Err(GpuError::TruncatedPayload {
                actual: self.payload.len(),
                minimum: CAPSET_INFO_PAYLOAD_SIZE,
            });
        }
        let mut reader = Reader::new(self.payload);
        let id = reader.u32()?;
        let max_version = reader.u32()?;
        let max_size = reader.u32()?;
        let _padding = reader.u32()?;
        Ok(CapsetInfo {
            id,
            max_version,
            max_size,
        })
    }

    /// Raw capset data of a `GET_CAPSET` response.
    pub fn capset_data(&self) -> Result<&'a [u8], GpuError> {
        self.expect_type(resp::OK_CAPSET)?;
        Ok(self.payload)
    }
}
