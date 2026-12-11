use crate::virtio_gpu::error::GpuError;

/// Little-endian reader shared with the mock device.
pub(crate) struct Reader<'a> {
    data: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    pub(crate) const fn new(data: &'a [u8]) -> Self {
        Self { data, position: 0 }
    }

    fn truncated(&self, size: usize) -> GpuError {
        GpuError::TruncatedPayload {
            actual: self.data.len(),
            minimum: self.position.saturating_add(size),
        }
    }

    pub(crate) fn u8(&mut self) -> Result<u8, GpuError> {
        let end = self.position.saturating_add(1);
        let value = *self
            .data
            .get(self.position)
            .ok_or_else(|| self.truncated(1))?;
        self.position = end;
        Ok(value)
    }

    pub(crate) fn u32(&mut self) -> Result<u32, GpuError> {
        let end = self.position.saturating_add(4);
        let bytes: [u8; 4] = self
            .data
            .get(self.position..end)
            .and_then(|slice| slice.try_into().ok())
            .ok_or_else(|| self.truncated(4))?;
        self.position = end;
        Ok(u32::from_le_bytes(bytes))
    }

    pub(crate) fn u64(&mut self) -> Result<u64, GpuError> {
        let end = self.position.saturating_add(8);
        let bytes: [u8; 8] = self
            .data
            .get(self.position..end)
            .and_then(|slice| slice.try_into().ok())
            .ok_or_else(|| self.truncated(8))?;
        self.position = end;
        Ok(u64::from_le_bytes(bytes))
    }

    pub(crate) fn bytes(&mut self, length: usize) -> Result<&'a [u8], GpuError> {
        let end = self.position.saturating_add(length);
        let bytes = self
            .data
            .get(self.position..end)
            .ok_or_else(|| self.truncated(length))?;
        self.position = end;
        Ok(bytes)
    }
}

/// Little-endian writer shared with the mock device.
pub(crate) struct Writer<'a> {
    data: &'a mut [u8],
    position: usize,
}

impl<'a> Writer<'a> {
    pub(crate) const fn new(data: &'a mut [u8]) -> Self {
        Self { data, position: 0 }
    }

    pub(crate) const fn position(&self) -> usize {
        self.position
    }

    pub(crate) fn u8(&mut self, value: u8) -> Result<(), GpuError> {
        let position = self.position;
        let needed = position.saturating_add(1);
        let provided = self.data.len();
        let slot = self
            .data
            .get_mut(position)
            .ok_or(GpuError::BufferTooSmall { needed, provided })?;
        *slot = value;
        self.position = needed;
        Ok(())
    }

    pub(crate) fn u32(&mut self, value: u32) -> Result<(), GpuError> {
        self.bytes(&value.to_le_bytes())
    }

    pub(crate) fn u64(&mut self, value: u64) -> Result<(), GpuError> {
        self.bytes(&value.to_le_bytes())
    }

    pub(crate) fn bytes(&mut self, value: &[u8]) -> Result<(), GpuError> {
        let position = self.position;
        let end = position.saturating_add(value.len());
        let provided = self.data.len();
        let slot = self
            .data
            .get_mut(position..end)
            .ok_or(GpuError::BufferTooSmall {
                needed: end,
                provided,
            })?;
        slot.copy_from_slice(value);
        self.position = end;
        Ok(())
    }
}
