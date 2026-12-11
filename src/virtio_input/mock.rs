//! Deterministic in-memory queue/device and sink for host tests.

use super::*;

pub const MAX_BUFFERS: usize = 8;
pub const MAX_BUFFER_BYTES: usize = 64;
pub const MAX_SINK_EVENTS: usize = 128;

#[derive(Clone, Copy)]
struct Buffer {
    data: [u8; MAX_BUFFER_BYTES],
    len: usize,
}

const EMPTY_BUFFER: Buffer = Buffer {
    data: [0; MAX_BUFFER_BYTES],
    len: 0,
};

/// Fixed-size fake transport exposing config space and event buffers.
pub struct MockInput {
    buffers: [Buffer; MAX_BUFFERS],
    head: usize,
    len: usize,
    recycled: u32,
    name: [u8; config::DATA_BYTES],
    name_len: usize,
    ev_type: u8,
    ev_bits: [u8; config::DATA_BYTES],
    ev_len: usize,
    devids: [u8; config::DEVIDS_BYTES],
    abs_info: [u8; config::ABS_INFO_BYTES],
}

impl Default for MockInput {
    fn default() -> Self {
        Self::new()
    }
}

impl MockInput {
    pub const fn new() -> Self {
        Self {
            buffers: [EMPTY_BUFFER; MAX_BUFFERS],
            head: 0,
            len: 0,
            recycled: 0,
            name: [0; config::DATA_BYTES],
            name_len: 0,
            ev_type: 0,
            ev_bits: [0; config::DATA_BYTES],
            ev_len: 0,
            devids: [0; config::DEVIDS_BYTES],
            abs_info: [0; config::ABS_INFO_BYTES],
        }
    }

    pub fn set_name(&mut self, name: &[u8]) {
        let len = name.len().min(config::DATA_BYTES);
        self.name[..len].copy_from_slice(&name[..len]);
        self.name_len = len;
    }

    pub fn set_ev_bits(&mut self, event_type: u16, bits: &[u8]) {
        let len = bits.len().min(config::DATA_BYTES);
        self.ev_bits[..len].copy_from_slice(&bits[..len]);
        self.ev_len = len;
        self.ev_type = event_type as u8;
    }

    pub fn set_devids(&mut self, ids: &[u8; config::DEVIDS_BYTES]) {
        self.devids = *ids;
    }

    pub fn set_abs_info(&mut self, info: &[u8; config::ABS_INFO_BYTES]) {
        self.abs_info = *info;
    }

    /// Queue one completed buffer; false when full or too large.
    pub fn push_buffer(&mut self, buffer: &[u8]) -> bool {
        if self.len >= MAX_BUFFERS || buffer.len() > MAX_BUFFER_BYTES {
            return false;
        }
        let tail = (self.head + self.len) % MAX_BUFFERS;
        self.buffers[tail] = Buffer {
            data: [0; MAX_BUFFER_BYTES],
            len: buffer.len(),
        };
        self.buffers[tail].data[..buffer.len()].copy_from_slice(buffer);
        self.len += 1;
        true
    }

    pub const fn recycled(&self) -> u32 {
        self.recycled
    }

    pub const fn pending(&self) -> usize {
        self.len
    }
}

impl ConfigReader for MockInput {
    fn read_config(
        &mut self,
        select: u8,
        subsel: u8,
        out: &mut [u8],
    ) -> Result<u8, VirtioInputError> {
        let (source, len): (&[u8], usize) = match select {
            config::ID_NAME => (&self.name, self.name_len),
            config::EV_BITS if subsel == self.ev_type => (&self.ev_bits, self.ev_len),
            config::ID_DEVIDS => (&self.devids, config::DEVIDS_BYTES),
            config::ABS_INFO if subsel == ev::ABS as u8 => (&self.abs_info, config::ABS_INFO_BYTES),
            _ => (&[], 0),
        };
        let copy = len.min(out.len());
        out[..copy].copy_from_slice(&source[..copy]);
        u8::try_from(len).map_err(|_| VirtioInputError::ConfigBufferTooSmall {
            needed: len,
            provided: out.len(),
        })
    }
}

impl EventQueue for MockInput {
    fn next_buffer(&mut self, out: &mut [u8]) -> Result<Option<usize>, VirtioInputError> {
        if self.len == 0 {
            return Ok(None);
        }
        let buffer = self.buffers[self.head];
        if buffer.len > out.len() {
            return Err(VirtioInputError::EventBufferTooSmall {
                used: buffer.len,
                capacity: out.len(),
            });
        }
        out[..buffer.len].copy_from_slice(&buffer.data[..buffer.len]);
        Ok(Some(buffer.len))
    }

    fn recycle(&mut self) {
        if self.len != 0 {
            self.head = (self.head + 1) % MAX_BUFFERS;
            self.len -= 1;
            self.recycled = self.recycled.saturating_add(1);
        }
    }
}

/// Fixed-size sink that records decoded events.
pub struct MockSink {
    events: [VirtioInputEvent; MAX_SINK_EVENTS],
    len: usize,
    accept_limit: usize,
}

impl Default for MockSink {
    fn default() -> Self {
        Self::new()
    }
}

impl MockSink {
    pub const fn new() -> Self {
        Self {
            events: [VirtioInputEvent::ZERO; MAX_SINK_EVENTS],
            len: 0,
            accept_limit: MAX_SINK_EVENTS,
        }
    }

    pub fn set_accept_limit(&mut self, limit: usize) {
        self.accept_limit = limit.min(MAX_SINK_EVENTS);
    }

    pub fn events(&self) -> &[VirtioInputEvent] {
        &self.events[..self.len]
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl EventSink for MockSink {
    fn push_event(&mut self, event: VirtioInputEvent) -> bool {
        if self.len < self.accept_limit && self.len < MAX_SINK_EVENTS {
            self.events[self.len] = event;
            self.len += 1;
            true
        } else {
            false
        }
    }
}
