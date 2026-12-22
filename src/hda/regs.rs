//! HDA register offsets, bit definitions, verb encoding and ABI layouts.
//!
//! Command words follow the HDA 32-bit command format: 4-bit codec address,
//! 8-bit node ID and a 12-bit verb field whose low byte overlaps the payload
//! for 16-bit-payload verbs (`SET_STREAM_FORMAT`, `SET_AMP_GAIN_MUTE`).

use super::codec::StreamFormat;

/// Controller registers.
pub mod reg {
    pub const GCAP: usize = 0x00;
    pub const VMIN: usize = 0x02;
    pub const VMAJ: usize = 0x03;
    pub const OUTPAY: usize = 0x04;
    pub const INPAY: usize = 0x05;
    pub const GCTL: usize = 0x08;
    pub const WAKEEN: usize = 0x0c;
    pub const STATESTS: usize = 0x0e;
    pub const GSTS: usize = 0x10;
    pub const INTCTL: usize = 0x20;
    pub const INTSTS: usize = 0x24;
    pub const WALCLK: usize = 0x30;
    pub const SSYNC: usize = 0x34;
    pub const CORBLBASE: usize = 0x40;
    pub const CORBUBASE: usize = 0x44;
    pub const CORBWP: usize = 0x48;
    pub const CORBRP: usize = 0x4a;
    pub const CORBCTL: usize = 0x4c;
    pub const CORBSTS: usize = 0x4d;
    pub const CORBSIZE: usize = 0x4e;
    pub const RIRBLBASE: usize = 0x50;
    pub const RIRBUBASE: usize = 0x54;
    pub const RIRBWP: usize = 0x58;
    pub const RINTCNT: usize = 0x5a;
    pub const RIRBCTL: usize = 0x5c;
    pub const RIRBSTS: usize = 0x5d;
    pub const RIRBSIZE: usize = 0x5e;
    /// Base of stream descriptors; each descriptor is 0x20 bytes.
    pub const STREAM_BASE: usize = 0x80;
    /// Stream descriptor stride.
    pub const STREAM_STRIDE: usize = 0x20;
}

/// Stream descriptor register offsets relative to the descriptor base.
pub mod stream {
    pub const CTL: usize = 0x00;
    pub const STS: usize = 0x02;
    pub const LPIB: usize = 0x04;
    pub const CBL: usize = 0x08;
    pub const LVI: usize = 0x0c;
    pub const FIFOW: usize = 0x0e;
    pub const FIFOS: usize = 0x10;
    pub const FMT: usize = 0x12;
    pub const BDPL: usize = 0x18;
    pub const BDPU: usize = 0x1c;
}

/// Controller register bits.
pub mod bits {
    pub const GCTL_CRST: u32 = 1 << 0;
    pub const GCTL_FCNTRL: u32 = 1 << 1;
    pub const GCAP_64OK: u32 = 1 << 0;
    pub const CORBCTL_DMA: u32 = 1 << 1;
    pub const RIRBCTL_DMA: u32 = 1 << 1;
    pub const CORBRP_RESET: u16 = 1 << 15;
    pub const RIRBWP_RESET: u16 = 1 << 15;
    pub const CORBCTL_RUN: u32 = 1 << 0;
    pub const SD_CTL_SRST: u32 = 1 << 0;
    pub const SD_CTL_RUN: u32 = 1 << 1;
    pub const SD_CTL_IOCE: u32 = 1 << 2;
    pub const SD_CTL_STREAM_TAG_SHIFT: u32 = 20;
    pub const SD_STS_BCIS: u16 = 1 << 2;
    pub const SD_STS_FIFORDY: u16 = 1 << 5;
    pub const BDL_IOC: u32 = 1 << 31;
}

/// CORB/RIRB entry counts (256 entries).
pub const RING_ENTRIES: usize = 256;
/// CORB size field value selecting 256 entries.
pub const CORBSIZE_256: u8 = 0x01;
/// RIRB size field value selecting 256 entries.
pub const RIRBSIZE_256: u8 = 0x01;

/// HDA verb IDs (12-bit constants; long-payload verbs keep their low byte 0).
pub mod verb {
    pub const GET_PARAMETER: u16 = 0x0f00;
    pub const GET_CONNECTION_LIST: u16 = 0x0f02;
    pub const GET_CONFIG_DEFAULT: u16 = 0x0f1c;
    pub const GET_PIN_WIDGET_CONTROL: u16 = 0x0f07;
    pub const GET_CONVERTER_FORMAT: u16 = 0x0a00;
    pub const GET_STREAM_FORMAT: u16 = 0x0a00;
    pub const SET_STREAM_FORMAT: u16 = 0x0200;
    pub const SET_AMP_GAIN_MUTE: u16 = 0x0300;
    pub const GET_AMP_GAIN_MUTE: u16 = 0x0b00;
    pub const SET_CONNECT_SEL: u16 = 0x0701;
    pub const SET_POWER_STATE: u16 = 0x0705;
    pub const SET_CONVERTER_STREAM_CHANNEL: u16 = 0x0706;
    pub const SET_PIN_WIDGET_CONTROL: u16 = 0x0707;
    pub const SET_CONVERTER_FORMAT: u16 = 0x0200;
}

/// Codec parameter IDs used by `GET_PARAMETER`.
pub mod codec_param {
    pub const VENDOR_ID: u8 = 0x00;
    pub const REVISION_ID: u8 = 0x02;
    pub const NODE_COUNT: u8 = 0x04;
    pub const FUNCTION_TYPE: u8 = 0x05;
    pub const AUDIO_FG_CAP: u8 = 0x08;
    pub const AUDIO_WIDGET_CAP: u8 = 0x09;
    pub const PCM_RATE: u8 = 0x0a;
    pub const STREAM_FORMAT: u8 = 0x0b;
    pub const PIN_CAPABILITIES: u8 = 0x0c;
    pub const AMP_CAPABILITIES: u8 = 0x12;
    pub const CONN_LIST_LEN: u8 = 0x0e;
    pub const POWER_STATE: u8 = 0x0f;
}

/// Function type for an audio function group.
pub const FUNCTION_TYPE_AUDIO: u8 = 0x01;

/// One decoded HDA command word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HdaVerb {
    pub codec: u8,
    pub node: u8,
    pub verb: u16,
    pub payload: u16,
}

impl HdaVerb {
    /// Encode into the 32-bit CORB command word.
    pub const fn encode(self) -> u32 {
        ((self.codec as u32 & 0xf) << 28)
            | ((self.node as u32 & 0xff) << 20)
            | ((self.verb as u32 & 0xfff) << 8)
            | (self.payload as u32 & 0xffff)
    }

    /// Decode a 32-bit CORB command word.
    ///
    /// Long-payload verbs (`0x2xx`, `0x3xx`, `0xBxx`) carry their 16-bit
    /// payload across bits 15:0, overlapping the low byte of the verb field;
    /// the canonical verb keeps only the upper nibble in bits 11:8.
    pub const fn decode(word: u32) -> Self {
        let verb_field = ((word >> 8) & 0xfff) as u16;
        let long = matches!(verb_field & 0x0f00, 0x0200 | 0x0300 | 0x0b00);
        let (verb, payload) = if long {
            (verb_field & 0x0f00, (word & 0xffff) as u16)
        } else {
            (verb_field, (word & 0xff) as u16)
        };
        Self {
            codec: ((word >> 28) & 0xf) as u8,
            node: ((word >> 20) & 0xff) as u8,
            verb,
            payload,
        }
    }
}

/// Encode a command word from codec, node, verb and payload.
pub const fn encode_verb(codec: u8, node: u8, verb: u16, payload: u16) -> u32 {
    ((codec as u32 & 0xf) << 28)
        | ((node as u32 & 0xff) << 20)
        | ((verb as u32 & 0xfff) << 8)
        | (payload as u32 & 0xffff)
}

/// Encode a long-payload (16-bit) verb with a 4-bit verb code at bits 19:16.
pub const fn encode_verb_long(codec: u8, node: u8, verb: u8, payload: u16) -> u32 {
    encode_verb(codec, node, (verb as u16) << 8, payload)
}

/// Encoded `GET_PARAMETER` command word.
pub const fn hda_verb(codec: u8, node: u8, verb: u16, payload: u16) -> u32 {
    encode_verb(codec, node, verb, payload)
}

/// Encode `SET_STREAM_FORMAT` for a formatted stream.
pub const fn set_stream_format_verb(codec: u8, node: u8, format: StreamFormat) -> u32 {
    encode_verb(codec, node, verb::SET_STREAM_FORMAT, format.encode())
}

/// Returned decoder state placeholder for future unsolicited responses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Acquired;

/// Byte/word helpers for HDA's 16-bit and 32-bit registers.
pub const fn default_pcm_format() -> StreamFormat {
    StreamFormat::new(48_000, 16, 2, 0)
}
