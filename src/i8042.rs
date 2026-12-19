//! PS/2 controller (i8042), scancode set 1 keyboard and PS/2 mouse decoding.
//!
//! [`I8042`] drives the legacy controller through [`PortIo`] ports `0x60`
//! (data) and `0x64` (status/command): bounded waits on the input/output buffer
//! flags, controller self-test, port tests, configuration byte update and
//! keyboard/mouse enabling. [`Ps2Keyboard`] translates scancode set 1
//! (including `0xE0` extended and `0xE1` pause prefixes) into evdev key
//! press/release edges. [`Ps2Mouse`] decodes 3-byte (or IntelliMouse 4-byte
//! wheel) packets into button edges and relative motion events.
//!
//! The kernel adapter publishes the generated events through the existing
//! evdev input queue; this module has no dependency on `kernel` or `kernel-gfx`.

use crate::driver::PortIo;

/// PS/2 data port.
pub const PS2_DATA_PORT: u16 = 0x60;
/// PS/2 status/command port.
pub const PS2_STATUS_PORT: u16 = 0x64;
/// Maximum status polls for one controller transfer.
pub const PS2_TIMEOUT_POLLS: u32 = 100_000;

/// Controller status register bits.
pub mod status {
    pub const OUTPUT_FULL: u8 = 1 << 0;
    pub const INPUT_FULL: u8 = 1 << 1;
    pub const SYSTEM_FLAG: u8 = 1 << 2;
    pub const COMMAND: u8 = 1 << 3;
    pub const INHIBIT: u8 = 1 << 4;
    pub const AUX_DATA: u8 = 1 << 5;
    pub const TIMEOUT: u8 = 1 << 6;
    pub const PARITY: u8 = 1 << 7;
}

/// Controller commands written to [`PS2_STATUS_PORT`].
pub mod command {
    pub const READ_CONFIG: u8 = 0x20;
    pub const WRITE_CONFIG: u8 = 0x60;
    pub const DISABLE_AUX: u8 = 0xa7;
    pub const ENABLE_AUX: u8 = 0xa8;
    pub const SELF_TEST: u8 = 0xaa;
    pub const TEST_AUX: u8 = 0xa9;
    pub const TEST_PORT1: u8 = 0xab;
    pub const DISABLE_PORT1: u8 = 0xad;
    pub const ENABLE_PORT1: u8 = 0xae;
    pub const WRITE_AUX: u8 = 0xd4;
}

/// Configuration byte bits.
pub mod config {
    pub const PORT1_IRQ: u8 = 1 << 0;
    pub const PORT2_IRQ: u8 = 1 << 1;
    pub const SYSTEM_POST: u8 = 1 << 2;
    pub const PORT1_CLOCK_DISABLE: u8 = 1 << 4;
    pub const PORT2_CLOCK_DISABLE: u8 = 1 << 5;
    pub const TRANSLATE: u8 = 1 << 6;
}

/// Controller self-test success byte.
pub const SELF_TEST_OK: u8 = 0x55;
/// Device commands.
pub const DEVICE_ENABLE_STREAMING: u8 = 0xf4;
pub const DEVICE_DISABLE_STREAMING: u8 = 0xf5;
pub const DEVICE_RESET: u8 = 0xff;
pub const DEVICE_SET_SAMPLE_RATE: u8 = 0xf3;
pub const DEVICE_GET_DEVICE_ID: u8 = 0xf2;

/// Errors reported by the i8042 driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ps2Error {
    /// Controller buffer handshake timed out.
    Timeout,
    /// Controller self-test or port test failed.
    SelfTestFailed,
    /// Unexpected status flag (timeout/parity) or invalid response.
    Protocol,
}

impl From<Ps2Error> for kernel_core::KernelError {
    fn from(error: Ps2Error) -> Self {
        match error {
            Ps2Error::Timeout => kernel_core::KernelError::Timeout,
            Ps2Error::SelfTestFailed => kernel_core::KernelError::Io,
            Ps2Error::Protocol => kernel_core::KernelError::Io,
        }
    }
}

/// Discovered controller state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct I8042Info {
    pub config: u8,
    pub keyboard: bool,
    pub mouse: bool,
}

/// Legacy i8042 controller driver.
pub struct I8042<P: PortIo> {
    io: P,
    timeout_polls: u32,
}

impl<P: PortIo> I8042<P> {
    /// Bind the controller driver to a port backend.
    pub const fn new(io: P) -> Self {
        Self {
            io,
            timeout_polls: PS2_TIMEOUT_POLLS,
        }
    }

    /// Override the handshake poll budget (host tests use a small bound).
    pub const fn with_timeout(mut self, polls: u32) -> Self {
        self.timeout_polls = polls;
        self
    }

    /// Borrow the underlying port backend.
    pub const fn io(&self) -> &P {
        &self.io
    }

    /// Release the port backend.
    pub fn into_io(self) -> P {
        self.io
    }

    /// Read the controller status byte.
    pub fn status(&mut self) -> u8 {
        self.io.inb(PS2_STATUS_PORT)
    }

    fn wait_input_empty(&mut self) -> Result<(), Ps2Error> {
        for _ in 0..self.timeout_polls {
            if self.status() & status::INPUT_FULL == 0 {
                return Ok(());
            }
        }
        Err(Ps2Error::Timeout)
    }

    fn wait_output_full(&mut self) -> Result<u8, Ps2Error> {
        for _ in 0..self.timeout_polls {
            let status = self.status();
            if status & (status::TIMEOUT | status::PARITY) != 0 {
                return Err(Ps2Error::Protocol);
            }
            if status & status::OUTPUT_FULL != 0 {
                return Ok(self.io.inb(PS2_DATA_PORT));
            }
        }
        Err(Ps2Error::Timeout)
    }

    fn write_command(&mut self, byte: u8) -> Result<(), Ps2Error> {
        self.wait_input_empty()?;
        self.io.outb(PS2_STATUS_PORT, byte);
        Ok(())
    }

    fn write_data(&mut self, byte: u8) -> Result<(), Ps2Error> {
        self.wait_input_empty()?;
        self.io.outb(PS2_DATA_PORT, byte);
        Ok(())
    }

    /// Discard any pending controller output bytes.
    pub fn flush_output(&mut self) -> u8 {
        let mut count = 0u8;
        while self.status() & status::OUTPUT_FULL != 0 && count < 32 {
            let _ = self.io.inb(PS2_DATA_PORT);
            count += 1;
        }
        count
    }

    /// Pop one completed controller output byte if present.
    ///
    /// Returns `(from_aux_port, byte)`. Timed-out or parity-errored bytes are
    /// discarded. Used by the kernel polling adapter for keyboard and mouse.
    pub fn read_output(&mut self) -> Option<(bool, u8)> {
        let status = self.status();
        if status & status::OUTPUT_FULL == 0 {
            return None;
        }
        let aux = status & status::AUX_DATA != 0;
        let bad = status & (status::TIMEOUT | status::PARITY) != 0;
        let byte = self.io.inb(PS2_DATA_PORT);
        if bad { None } else { Some((aux, byte)) }
    }

    /// Send one byte to the auxiliary (mouse) device.
    pub fn write_aux(&mut self, byte: u8) -> Result<(), Ps2Error> {
        self.write_command(command::WRITE_AUX)?;
        self.write_data(byte)
    }

    /// Send one byte to the keyboard device.
    pub fn write_keyboard(&mut self, byte: u8) -> Result<(), Ps2Error> {
        self.write_data(byte)
    }

    /// Read the controller configuration byte.
    pub fn read_config(&mut self) -> Result<u8, Ps2Error> {
        self.write_command(command::READ_CONFIG)?;
        self.wait_output_full()
    }

    /// Write the controller configuration byte.
    pub fn write_config(&mut self, value: u8) -> Result<(), Ps2Error> {
        self.write_command(command::WRITE_CONFIG)?;
        self.write_data(value)
    }

    /// Initialize the controller and both PS/2 ports.
    ///
    /// Follows the conventional bring-up sequence: disable ports, flush the
    /// output buffer, run the controller self-test (`0x55`), test port 1,
    /// write a configuration byte with translation and IRQs enabled for the
    /// detected ports, then enable them. A missing port 1 is reported but not
    /// fatal when the auxiliary port responds.
    pub fn initialize(&mut self) -> Result<I8042Info, Ps2Error> {
        self.write_command(command::DISABLE_PORT1)?;
        self.write_command(command::DISABLE_AUX)?;
        self.flush_output();

        self.write_command(command::SELF_TEST)?;
        if self.wait_output_full()? != SELF_TEST_OK {
            return Err(Ps2Error::SelfTestFailed);
        }

        self.write_command(command::TEST_PORT1)?;
        let keyboard = self.wait_output_full()? == 0x00;

        self.write_command(command::TEST_AUX)?;
        let aux_test = self.wait_output_full().ok();
        let mouse =
            matches!(aux_test, Some(value) if value == 0x00 || value == 0x01 || value == 0x03);

        let mut cfg = self.read_config()?;
        cfg &= !(config::PORT1_CLOCK_DISABLE
            | config::PORT2_CLOCK_DISABLE
            | config::PORT1_IRQ
            | config::PORT2_IRQ);
        cfg |= config::TRANSLATE;
        if keyboard {
            cfg |= config::PORT1_IRQ;
        }
        if mouse {
            cfg |= config::PORT2_IRQ;
        } else {
            cfg |= config::PORT2_CLOCK_DISABLE;
        }
        self.write_config(cfg)?;
        if keyboard {
            self.write_command(command::ENABLE_PORT1)?;
        }
        if mouse {
            self.write_command(command::ENABLE_AUX)?;
        }
        Ok(I8042Info {
            config: cfg,
            keyboard,
            mouse,
        })
    }

    /// Enable mouse data reporting (stream mode) and 3-byte packets.
    pub fn enable_mouse(&mut self) -> Result<(), Ps2Error> {
        self.write_aux(DEVICE_ENABLE_STREAMING)
    }
}

/// Evdev key/relative event produced by PS/2 decoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ps2Event {
    pub kind: Ps2EventKind,
    pub code: u16,
    pub value: i32,
}

/// Event category.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ps2EventKind {
    Key,
    Rel,
}

/// Small fixed-capacity event buffer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ps2Events {
    events: [Option<Ps2Event>; 8],
    len: usize,
}

impl Ps2Events {
    pub const fn new() -> Self {
        Self {
            events: [None; 8],
            len: 0,
        }
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn as_slice(&self) -> &[Option<Ps2Event>] {
        &self.events[..self.len]
    }

    fn push(&mut self, event: Ps2Event) {
        if self.len < self.events.len() {
            self.events[self.len] = Some(event);
            self.len += 1;
        }
    }

    fn key(&mut self, code: u16, pressed: bool) {
        self.push(Ps2Event {
            kind: Ps2EventKind::Key,
            code,
            value: i32::from(pressed),
        });
    }

    fn rel(&mut self, code: u16, value: i32) {
        if value != 0 {
            self.push(Ps2Event {
                kind: Ps2EventKind::Rel,
                code,
                value,
            });
        }
    }
}

/// `EV_REL` axis codes.
pub const REL_X: u16 = 0;
pub const REL_Y: u16 = 1;
pub const REL_WHEEL: u16 = 8;

/// Translate a set 1 make code (without break bit) to an evdev keycode.
pub const fn set1_keycode(code: u8, extended: bool) -> Option<u16> {
    if extended {
        return match code {
            0x1c => Some(96),
            0x1d => Some(97),
            0x35 => Some(98),
            0x38 => Some(100),
            0x47 => Some(102),
            0x48 => Some(103),
            0x49 => Some(104),
            0x4b => Some(105),
            0x4d => Some(106),
            0x4f => Some(107),
            0x50 => Some(108),
            0x51 => Some(109),
            0x52 => Some(110),
            0x53 => Some(111),
            0x5b => Some(125),
            0x5c => Some(126),
            0x5d => Some(127),
            _ => None,
        };
    }
    match code {
        0x01 => Some(1),
        0x02 => Some(2),
        0x03 => Some(3),
        0x04 => Some(4),
        0x05 => Some(5),
        0x06 => Some(6),
        0x07 => Some(7),
        0x08 => Some(8),
        0x09 => Some(9),
        0x0a => Some(10),
        0x0b => Some(11),
        0x0c => Some(12),
        0x0d => Some(13),
        0x0e => Some(14),
        0x0f => Some(15),
        0x10 => Some(16),
        0x11 => Some(17),
        0x12 => Some(18),
        0x13 => Some(19),
        0x14 => Some(20),
        0x15 => Some(21),
        0x16 => Some(22),
        0x17 => Some(23),
        0x18 => Some(24),
        0x19 => Some(25),
        0x1a => Some(26),
        0x1b => Some(27),
        0x1c => Some(28),
        0x1d => Some(29),
        0x1e => Some(30),
        0x1f => Some(31),
        0x20 => Some(32),
        0x21 => Some(33),
        0x22 => Some(34),
        0x23 => Some(35),
        0x24 => Some(36),
        0x25 => Some(37),
        0x26 => Some(38),
        0x27 => Some(39),
        0x28 => Some(40),
        0x29 => Some(41),
        0x2a => Some(42),
        0x2b => Some(43),
        0x2c => Some(44),
        0x2d => Some(45),
        0x2e => Some(46),
        0x2f => Some(47),
        0x30 => Some(48),
        0x31 => Some(49),
        0x32 => Some(50),
        0x33 => Some(51),
        0x34 => Some(52),
        0x35 => Some(53),
        0x36 => Some(54),
        0x37 => Some(55),
        0x38 => Some(56),
        0x39 => Some(57),
        0x3a => Some(58),
        0x3b => Some(59),
        0x3c => Some(60),
        0x3d => Some(61),
        0x3e => Some(62),
        0x3f => Some(63),
        0x40 => Some(64),
        0x41 => Some(65),
        0x42 => Some(66),
        0x43 => Some(67),
        0x44 => Some(68),
        0x45 => Some(69),
        0x46 => Some(70),
        0x47 => Some(71),
        0x48 => Some(72),
        0x49 => Some(73),
        0x4a => Some(74),
        0x4b => Some(75),
        0x4c => Some(76),
        0x4d => Some(77),
        0x4e => Some(78),
        0x4f => Some(79),
        0x50 => Some(80),
        0x51 => Some(81),
        0x52 => Some(82),
        0x53 => Some(83),
        0x56 => Some(86),
        0x57 => Some(87),
        0x58 => Some(88),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Prefix {
    None,
    Extended,
    Pause(u8),
}

/// PS/2 keyboard scancode set 1 decoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ps2Keyboard {
    prefix: Prefix,
}

impl Ps2Keyboard {
    pub const fn new() -> Self {
        Self {
            prefix: Prefix::None,
        }
    }

    /// Decode one scancode byte into an optional key event.
    pub fn decode(&mut self, byte: u8) -> Option<Ps2Event> {
        match self.prefix {
            Prefix::Pause(remaining) => {
                if remaining <= 1 {
                    self.prefix = Prefix::None;
                } else {
                    self.prefix = Prefix::Pause(remaining - 1);
                }
                return None;
            }
            Prefix::Extended => {
                self.prefix = Prefix::None;
                if byte == 0xe0 {
                    self.prefix = Prefix::Extended;
                    return None;
                }
                if byte == 0xf0 {
                    // Set 2 prefix leaked despite translation; ignore.
                    return None;
                }
                let pressed = byte & 0x80 == 0;
                let code = byte & 0x7f;
                let key = set1_keycode(code, true)?;
                return Some(Ps2Event {
                    kind: Ps2EventKind::Key,
                    code: key,
                    value: i32::from(pressed),
                });
            }
            Prefix::None => {}
        }
        match byte {
            0xe0 => {
                self.prefix = Prefix::Extended;
                None
            }
            0xe1 => {
                self.prefix = Prefix::Pause(2);
                None
            }
            0x80..=0xff => {
                let key = set1_keycode(byte & 0x7f, false)?;
                Some(Ps2Event {
                    kind: Ps2EventKind::Key,
                    code: key,
                    value: 0,
                })
            }
            _ => {
                if byte == 0x00 || byte == 0xff || byte == 0xaa || byte == 0xee {
                    return None;
                }
                let key = set1_keycode(byte, false)?;
                Some(Ps2Event {
                    kind: Ps2EventKind::Key,
                    code: key,
                    value: 1,
                })
            }
        }
    }
}

impl Default for Ps2Keyboard {
    fn default() -> Self {
        Self::new()
    }
}

/// One decoded PS/2 mouse packet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MouseReport {
    pub buttons: u8,
    pub dx: i16,
    pub dy: i16,
    pub wheel: i8,
    pub x_overflow: bool,
    pub y_overflow: bool,
}

/// PS/2 mouse packet decoder and button-edge state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ps2Mouse {
    packet: [u8; 4],
    len: usize,
    wheel: bool,
    previous_buttons: u8,
}

/// Left mouse button evdev code (`BTN_LEFT`).
pub const BTN_LEFT: u16 = 0x110;
/// Right mouse button evdev code (`BTN_RIGHT`).
pub const BTN_RIGHT: u16 = 0x111;
/// Middle mouse button evdev code (`BTN_MIDDLE`).
pub const BTN_MIDDLE: u16 = 0x112;

impl Ps2Mouse {
    /// Create a mouse decoder; `wheel` enables 4-byte IntelliMouse packets.
    pub const fn new(wheel: bool) -> Self {
        Self {
            packet: [0; 4],
            len: 0,
            wheel,
            previous_buttons: 0,
        }
    }

    /// Reset partial packet state without clearing button state.
    pub fn reset_packet(&mut self) {
        self.len = 0;
    }

    /// Feed one byte; returns a full report when the packet completes.
    pub fn feed(&mut self, byte: u8) -> Option<MouseReport> {
        // Packet boundaries are delimited by bit 3 of the first byte.
        if self.len == 0 && byte & 0x08 == 0 {
            return None;
        }
        self.packet[self.len] = byte;
        self.len += 1;
        let needed = if self.wheel { 4 } else { 3 };
        if self.len < needed {
            return None;
        }
        self.len = 0;
        let first = self.packet[0];
        let dx = i16::from(self.packet[1]) - if first & 0x10 != 0 { 256 } else { 0 };
        let dy = i16::from(self.packet[2]) - if first & 0x20 != 0 { 256 } else { 0 };
        let wheel = if self.wheel {
            let raw = self.packet[3] & 0x0f;
            ((raw << 4) as i8) >> 4
        } else {
            0
        };
        Some(MouseReport {
            buttons: first & 0x07,
            dx,
            dy,
            wheel,
            x_overflow: first & 0x40 != 0,
            y_overflow: first & 0x80 != 0,
        })
    }

    /// Convert a report into button-edge and relative-motion events.
    pub fn events(&mut self, report: MouseReport) -> Ps2Events {
        let mut events = Ps2Events::new();
        let changed = self.previous_buttons ^ report.buttons;
        for (bit, code) in [(0u8, BTN_LEFT), (1, BTN_RIGHT), (2, BTN_MIDDLE)] {
            if changed & (1 << bit) != 0 {
                events.key(code, report.buttons & (1 << bit) != 0);
            }
        }
        self.previous_buttons = report.buttons;
        if !report.x_overflow {
            events.rel(REL_X, i32::from(report.dx));
        }
        if !report.y_overflow {
            // PS/2 Y grows upward; evdev REL_Y grows downward.
            events.rel(REL_Y, -i32::from(report.dy));
        }
        events.rel(REL_WHEEL, i32::from(report.wheel));
        events
    }
}

impl Default for Ps2Mouse {
    fn default() -> Self {
        Self::new(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    struct Fake8042 {
        status: u8,
        output: VecDeque<u8>,
        config: u8,
        expect_config: bool,
        self_test_result: u8,
        log: Vec<(u8, u8)>,
    }

    impl Fake8042 {
        fn new() -> Self {
            Self {
                status: 0,
                output: VecDeque::new(),
                config: config::TRANSLATE | config::PORT2_CLOCK_DISABLE,
                expect_config: false,
                self_test_result: SELF_TEST_OK,
                log: Vec::new(),
            }
        }

        fn push_output(&mut self, byte: u8) {
            self.output.push_back(byte);
            self.status |= status::OUTPUT_FULL;
        }
    }

    impl PortIo for Fake8042 {
        fn inb(&mut self, port: u16) -> u8 {
            if port == PS2_STATUS_PORT {
                self.status
            } else if port == PS2_DATA_PORT {
                let byte = self.output.pop_front().unwrap_or(0);
                if self.output.is_empty() {
                    self.status &= !status::OUTPUT_FULL;
                }
                byte
            } else {
                0xff
            }
        }
        fn inw(&mut self, _: u16) -> u16 {
            0
        }
        fn inl(&mut self, _: u16) -> u32 {
            0
        }
        fn outb(&mut self, port: u16, value: u8) {
            self.log.push((port as u8, value));
            if port == PS2_STATUS_PORT {
                match value {
                    command::SELF_TEST => self.push_output(self.self_test_result),
                    command::TEST_PORT1 => self.push_output(0x00),
                    command::TEST_AUX => self.push_output(0x00),
                    command::READ_CONFIG => self.push_output(self.config),
                    command::WRITE_CONFIG => self.expect_config = true,
                    _ => {}
                }
            } else if port == PS2_DATA_PORT && self.expect_config {
                self.config = value;
                self.expect_config = false;
            }
        }
        fn outw(&mut self, _: u16, _: u16) {}
        fn outl(&mut self, _: u16, _: u32) {}
    }

    #[test]
    fn initializes_controller_and_both_ports() {
        let mut controller = I8042::new(Fake8042::new());
        let info = controller.initialize().unwrap();
        assert!(info.keyboard);
        assert!(info.mouse);
        assert_ne!(info.config & config::TRANSLATE, 0);
        assert_ne!(info.config & config::PORT1_IRQ, 0);
        assert_ne!(info.config & config::PORT2_IRQ, 0);
        assert_eq!(info.config & config::PORT1_CLOCK_DISABLE, 0);
        assert_eq!(info.config & config::PORT2_CLOCK_DISABLE, 0);
        let log = &controller.io().log;
        assert!(log.contains(&(PS2_STATUS_PORT as u8, command::SELF_TEST)));
        assert!(log.contains(&(PS2_STATUS_PORT as u8, command::ENABLE_PORT1)));
        assert!(log.contains(&(PS2_STATUS_PORT as u8, command::ENABLE_AUX)));
    }

    #[test]
    fn self_test_failure_is_reported() {
        let mut io = Fake8042::new();
        io.self_test_result = 0x00;
        let mut controller = I8042::new(io).with_timeout(10);
        assert_eq!(controller.initialize(), Err(Ps2Error::SelfTestFailed));
    }

    #[test]
    fn keyboard_decodes_make_break_and_extended_keys() {
        let mut keyboard = Ps2Keyboard::new();
        assert_eq!(
            keyboard.decode(0x1e),
            Some(Ps2Event {
                kind: Ps2EventKind::Key,
                code: 30,
                value: 1
            })
        );
        assert_eq!(
            keyboard.decode(0x9e),
            Some(Ps2Event {
                kind: Ps2EventKind::Key,
                code: 30,
                value: 0
            })
        );
        assert_eq!(keyboard.decode(0xe0), None);
        assert_eq!(
            keyboard.decode(0x48),
            Some(Ps2Event {
                kind: Ps2EventKind::Key,
                code: 103,
                value: 1
            })
        );
        assert_eq!(keyboard.decode(0xe0), None);
        assert_eq!(
            keyboard.decode(0xc8),
            Some(Ps2Event {
                kind: Ps2EventKind::Key,
                code: 103,
                value: 0
            })
        );
        // Pause sequence prefix + bytes are ignored.
        assert_eq!(keyboard.decode(0xe1), None);
        assert_eq!(keyboard.decode(0x1d), None);
        assert_eq!(keyboard.decode(0x45), None);
        assert_eq!(
            keyboard.decode(0x1c),
            Some(Ps2Event {
                kind: Ps2EventKind::Key,
                code: 28,
                value: 1
            })
        );
        assert_eq!(keyboard.decode(0x00), None);
        assert_eq!(keyboard.decode(0xff), None);
    }

    #[test]
    fn mouse_decodes_buttons_motion_and_overflow() {
        let mut mouse = Ps2Mouse::new(false);
        // Left button, dx = +5, dy = +3 (up) -> REL_Y negative.
        assert_eq!(mouse.feed(0x09), None);
        assert_eq!(mouse.feed(0x05), None);
        let report = mouse.feed(0x03).unwrap();
        assert_eq!(
            report,
            MouseReport {
                buttons: 1,
                dx: 5,
                dy: 3,
                wheel: 0,
                x_overflow: false,
                y_overflow: false
            }
        );
        let events = mouse.events(report);
        assert_eq!(events.len(), 3);
        assert_eq!(
            events.as_slice()[0],
            Some(Ps2Event {
                kind: Ps2EventKind::Key,
                code: BTN_LEFT,
                value: 1
            })
        );
        assert_eq!(
            events.as_slice()[1],
            Some(Ps2Event {
                kind: Ps2EventKind::Rel,
                code: REL_X,
                value: 5
            })
        );
        assert_eq!(
            events.as_slice()[2],
            Some(Ps2Event {
                kind: Ps2EventKind::Rel,
                code: REL_Y,
                value: -3
            })
        );

        // Negative deltas and release edge.
        assert_eq!(mouse.feed(0x08 | 0x10 | 0x20), None);
        assert_eq!(mouse.feed(0xfe), None); // -2 (sign extended from bit4)
        let report = mouse.feed(0xff).unwrap(); // dy = -1
        assert_eq!(report.dx, -2);
        assert_eq!(report.dy, -1);
        let events = mouse.events(report);
        assert_eq!(
            events.as_slice()[0],
            Some(Ps2Event {
                kind: Ps2EventKind::Key,
                code: BTN_LEFT,
                value: 0
            })
        );
    }

    #[test]
    fn intellimouse_wheel_is_sign_extended() {
        let mut mouse = Ps2Mouse::new(true);
        assert_eq!(mouse.feed(0x08), None);
        assert_eq!(mouse.feed(0), None);
        assert_eq!(mouse.feed(0), None);
        let report = mouse.feed(0xff).unwrap();
        assert_eq!(report.wheel, -1);
        let events = mouse.events(report);
        assert!(events.as_slice().contains(&Some(Ps2Event {
            kind: Ps2EventKind::Rel,
            code: REL_WHEEL,
            value: -1
        })));
        // Overflow suppresses the affected axis.
        let mut mouse = Ps2Mouse::new(false);
        mouse.feed(0x08 | 0x40 | 0x80);
        mouse.feed(0x10);
        let report = mouse.feed(0x10).unwrap();
        assert!(report.x_overflow && report.y_overflow);
        let events = mouse.events(report);
        assert!(
            !events
                .as_slice()
                .iter()
                .any(|event| matches!(event, Some(e) if e.kind == Ps2EventKind::Rel))
        );
    }

    #[test]
    fn invalid_first_byte_is_resynchronized() {
        let mut mouse = Ps2Mouse::new(false);
        assert_eq!(mouse.feed(0x00), None);
        assert_eq!(mouse.feed(0x08), None);
        assert_eq!(mouse.feed(0), None);
        assert!(mouse.feed(0).is_some());
    }
}
