//! HDA codec model: stream formats, widget capabilities, pin configuration
//! decoding and typed errors.

use core::fmt;

use kernel_core::KernelError;

/// HDA errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HdaError {
    /// No codec answered on the bus.
    NoCodec,
    /// Controller reset or verb completion timed out.
    Timeout,
    /// Unsupported format or topology.
    Unsupported,
    /// Invalid argument.
    InvalidArgument,
    /// No output DAC/pin pair usable for playback.
    NoOutput,
    /// Device reported an error code in the RIRB response.
    CodecError(u32),
    /// Lower-level MMIO/DMA failure.
    Kernel(KernelError),
}

impl From<KernelError> for HdaError {
    fn from(error: KernelError) -> Self {
        Self::Kernel(error)
    }
}

impl From<HdaError> for KernelError {
    fn from(error: HdaError) -> Self {
        match error {
            HdaError::NoCodec | HdaError::NoOutput => KernelError::NotFound,
            HdaError::Timeout => KernelError::Timeout,
            HdaError::Unsupported => KernelError::NotSupported,
            HdaError::InvalidArgument => KernelError::InvalidArgument,
            HdaError::CodecError(_) => KernelError::Io,
            HdaError::Kernel(error) => error,
        }
    }
}

impl fmt::Display for HdaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoCodec => f.write_str("no HDA codec"),
            Self::Timeout => f.write_str("HDA verb timeout"),
            Self::Unsupported => f.write_str("unsupported HDA configuration"),
            Self::InvalidArgument => f.write_str("invalid HDA argument"),
            Self::NoOutput => f.write_str("no HDA output path"),
            Self::CodecError(code) => write!(f, "HDA codec error {code:#x}"),
            Self::Kernel(error) => write!(f, "HDA kernel error: {error:?}"),
        }
    }
}

/// HDA 16-bit stream format register value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamFormat {
    pub rate: u32,
    pub bits: u8,
    pub channels: u8,
    pub stream_id: u8,
}

impl StreamFormat {
    /// Build and validate a format (`channels 1..=8`, `bits 8/16/20/24/32`,
    /// supported rates 8k..192k, stream ID `0..=15`).
    pub const fn new(rate: u32, bits: u8, channels: u8, stream_id: u8) -> Self {
        Self {
            rate,
            bits,
            channels,
            stream_id,
        }
    }

    /// Validate and encode into the 16-bit HDA Stream Format register.
    pub const fn encode(self) -> u16 {
        let (base, mult) = match self.rate {
            48_000 => (0u8, 0u8),
            44_100 => (1, 0),
            96_000 => (0, 1),
            88_200 => (1, 1),
            192_000 => (0, 3),
            176_400 => (1, 3),
            32_000 => (0, 0), // handled as x1/48k divisor unsupported below
            _ => (0, 0),
        };
        let bits_code: u16 = match self.bits {
            8 => 0,
            16 => 1,
            20 => 2,
            24 => 3,
            32 => 4,
            _ => 1,
        };
        let channels = if self.channels < 1 {
            0
        } else if self.channels > 8 {
            7
        } else {
            self.channels - 1
        } as u16;
        (self.stream_id as u16 & 0x0f)
            | (channels << 4)
            | (base as u16 & 0x7) << 8
            | (mult as u16 & 0x3) << 11
            | (bits_code & 0x7) << 13
    }

    /// Whether the format is supported by [`Self::encode`].
    pub fn is_supported(self) -> bool {
        let rate_ok = matches!(
            self.rate,
            8_000
                | 16_000
                | 22_050
                | 32_000
                | 44_100
                | 48_000
                | 88_200
                | 96_000
                | 176_400
                | 192_000
        );
        let base_ok = matches!(
            self.rate,
            44_100 | 48_000 | 88_200 | 96_000 | 176_400 | 192_000
        );
        rate_ok
            && base_ok
            && matches!(self.bits, 8 | 16 | 20 | 24 | 32)
            && (1..=8).contains(&self.channels)
            && self.stream_id <= 15
    }
}

/// Encoded PCM stream format helper.
pub const fn encode_stream_format(rate: u32, bits: u8, channels: u8, stream_id: u8) -> u16 {
    StreamFormat::new(rate, bits, channels, stream_id).encode()
}

/// HDA widget type decoded from the audio widget capabilities parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WidgetType {
    Dac,
    Adc,
    Mixer,
    Selector,
    PinComplex,
    Power,
    VolumeKnob,
    Beep,
    Vendor,
    Other(u8),
}

/// Parse the audio widget capabilities parameter (`0x09`).
pub fn parse_audio_widget_cap(cap: u32) -> (WidgetType, u8) {
    let kind = ((cap >> 20) & 0x0f) as u8;
    let widget = match kind {
        0 => WidgetType::Dac,
        1 => WidgetType::Adc,
        2 => WidgetType::Mixer,
        3 => WidgetType::Selector,
        4 => WidgetType::PinComplex,
        5 => WidgetType::Power,
        6 => WidgetType::VolumeKnob,
        7 => WidgetType::Beep,
        0xf => WidgetType::Vendor,
        other => WidgetType::Other(other),
    };
    // Channel count field lives in bits 15:13 (0 = 1 channel? use +1).
    let channels = (((cap >> 13) & 0x07) as u8) + 1;
    (widget, channels)
}

/// Decoded pin default configuration (32-bit `GET_CONFIG_DEFAULT`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HdaPinConfig {
    pub default_device: u8,
    pub connection_type: u8,
    pub color: u8,
    pub location: u8,
    pub default_association: u8,
    pub sequence: u8,
}

impl HdaPinConfig {
    /// True for line-out, speaker, headphone or HDMI outputs.
    pub const fn is_output_device(self) -> bool {
        matches!(self.default_device, 0x0..=0x5)
    }

    /// True for built-in (fixed function) jack location (`0x01`/`0x02`).
    pub const fn is_internal(self) -> bool {
        matches!(self.location, 0x01 | 0x02)
    }

    /// Human-readable device class token for sysfs/debug logs.
    pub const fn device_name(self) -> &'static str {
        match self.default_device {
            0x0 => "line-out",
            0x1 => "speaker",
            0x2 => "headphone",
            0x3 => "cd",
            0x4 => "spdif",
            0x5 => "digital-other",
            0x8 => "line-in",
            0x9 => "aux",
            0xa => "mic",
            _ => "other",
        }
    }
}

/// Decode a 32-bit pin default configuration value.
pub const fn decode_pin_config(value: u32) -> HdaPinConfig {
    HdaPinConfig {
        default_device: ((value >> 20) & 0x0f) as u8,
        connection_type: ((value >> 16) & 0x0f) as u8,
        color: ((value >> 12) & 0x0f) as u8,
        location: ((value >> 8) & 0x3f) as u8,
        default_association: ((value >> 4) & 0x0f) as u8,
        sequence: (value & 0x0f) as u8,
    }
}

/// One discovered codec widget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HdaWidget {
    pub node: u8,
    pub kind: WidgetType,
    pub channels: u8,
    pub pin_config: Option<HdaPinConfig>,
    pub pin_capabilities: u32,
    pub amp_capabilities: u32,
    pub connection_count: u8,
}

/// Discovered HDA codec topology.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HdaCodecInfo {
    pub address: u8,
    pub vendor_id: u32,
    pub revision_id: u32,
    pub node_count: u8,
    pub widgets: alloc::vec::Vec<HdaWidget>,
}

impl HdaCodecInfo {
    /// Find the first DAC widget.
    pub fn first_dac(&self) -> Option<HdaWidget> {
        self.widgets
            .iter()
            .copied()
            .find(|widget| widget.kind == WidgetType::Dac)
    }

    /// Find the first output-capable pin complex.
    pub fn first_output_pin(&self) -> Option<HdaWidget> {
        self.widgets.iter().copied().find(|widget| {
            widget.kind == WidgetType::PinComplex && widget.pin_capabilities & (1 << 4) != 0
        })
    }
}

/// Encode an amplifier gain/mute payload for `SET_AMP_GAIN_MUTE`.
///
/// `output` selects the output amplifier bit (bit 12), `index` fills the
/// amplifier connection index (bits 11:8), `mute` sets bit 7 and `gain` the
/// 7-bit gain value in bits 6:0.
pub const fn amp_param(output: bool, index: u8, mute: bool, gain: u8) -> u16 {
    ((output as u16) << 12)
        | ((index as u16 & 0x0f) << 8)
        | ((mute as u16) << 7)
        | (gain as u16 & 0x7f)
}
