//! HID boot-keyboard report decoding and the HID-usage to evdev key map.
//!
//! A boot keyboard sends eight-byte reports: one modifier bitmap, one reserved
//! byte and six simultaneous key usages. The driver keeps the previous report
//! and emits `EV_KEY` press/release edges for the keys that changed, exactly
//! like the Linux `hid-input` keyboard map. Key usages without an evdev
//! translation (error roll-over, vendor usages) are ignored.
//!
//! No LEDs, no repeat timer and no report-protocol descriptors are handled
//! here: the xHCI driver always uses the boot protocol, which every USB HID
//! boot keyboard must support.

/// Bytes in one boot-keyboard input report.
pub const REPORT_BYTES: usize = 8;

/// `EV_SYN`.
pub const EV_SYN: u16 = 0;
/// `EV_KEY`.
pub const EV_KEY: u16 = 1;
/// `SYN_REPORT`.
pub const SYN_REPORT: u16 = 0;
/// Key release value.
pub const KEY_RELEASE: i32 = 0;
/// Key press value.
pub const KEY_PRESS: i32 = 1;

/// Largest evdev key code emitted by the map (`KEY_MAX` is 0x2ff but the boot
/// keyboard map only reaches the consumer-control block).
pub const MAX_KEY_CODE: u16 = 0x2ff;
/// Bytes needed for an `EV_KEY` capability bitmap up to [`MAX_KEY_CODE`].
pub const KEY_BITMAP_BYTES: usize = 96;

/// HID keyboard usage -> evdev key code (Linux `hid_keyboard` table).
///
/// Index zero is `KEY_RESERVED`; indices 4..=0x77 cover the boot keyboard,
/// 0xe0..=0xe7 the modifiers. Unknown usages return `None`.
const HID_KEYBOARD: [u16; 256] = [
    0, 0, 0, 0, 30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, //
    50, 49, 24, 25, 16, 19, 31, 20, 22, 47, 17, 45, 21, 44, 2, 3, //
    4, 5, 6, 7, 8, 9, 10, 11, 28, 1, 14, 15, 57, 12, 13, 26, //
    27, 43, 43, 39, 40, 41, 51, 52, 53, 58, 59, 60, 61, 62, 63, 64, //
    65, 66, 67, 68, 87, 88, 99, 70, 119, 110, 102, 104, 111, 107, 109, 106, //
    105, 108, 103, 69, 98, 55, 74, 78, 96, 79, 80, 81, 75, 76, 77, 71, //
    72, 73, 82, 83, 86, 127, 116, 117, 183, 184, 185, 186, 187, 188, 189, 190, //
    191, 192, 193, 194, 134, 138, 130, 132, 128, 129, 131, 137, 133, 135, 136, 113, //
    115, 114, 0, 0, 0, 121, 0, 89, 93, 124, 92, 94, 95, 0, 0, 0, //
    122, 123, 90, 91, 85, 0, 0, 0, 0, 0, 0, 0, 111, 0, 0, 0, //
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, //
    0, 0, 0, 0, 0, 0, 179, 180, 0, 0, 0, 0, 0, 0, 0, 0, //
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, //
    0, 0, 0, 0, 0, 0, 0, 0, 111, 0, 0, 0, 0, 0, 0, 0, //
    29, 42, 56, 125, 97, 54, 100, 126, 164, 166, 165, 163, 161, 115, 114, 113, //
    150, 158, 159, 128, 136, 177, 178, 176, 142, 152, 173, 140, 0, 0, 0, 0, //
];

/// Modifier usage -> evdev key code (HID usages 0xe0..=0xe7).
const MODIFIERS: [u16; 8] = [
    29,  // KEY_LEFTCTRL
    42,  // KEY_LEFTSHIFT
    56,  // KEY_LEFTALT
    125, // KEY_LEFTMETA
    97,  // KEY_RIGHTCTRL
    54,  // KEY_RIGHTSHIFT
    100, // KEY_RIGHTALT
    126, // KEY_RIGHTMETA
];

/// Translate one HID keyboard usage to an evdev key code.
pub const fn usage_to_keycode(usage: u8) -> Option<u16> {
    let code = HID_KEYBOARD[usage as usize];
    if code == 0 { None } else { Some(code) }
}

/// Fill an `EV_KEY` capability bitmap with every key the boot map can emit.
pub fn fill_key_bitmap(bitmap: &mut [u8; KEY_BITMAP_BYTES]) {
    bitmap.fill(0);
    let mut usage = 0u16;
    while usage < 256 {
        if let Some(code) = usage_to_keycode(usage as u8) {
            let code = code as usize;
            bitmap[code / 8] |= 1 << (code % 8);
        }
        usage += 1;
    }
}

/// One key edge produced by a report diff.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyEdge {
    pub code: u16,
    pub value: i32,
}

/// Pending edges for one report (at most eight modifiers and eight keys).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReportEdges {
    edges: [KeyEdge; 16],
    count: usize,
}

impl ReportEdges {
    pub const fn count(&self) -> usize {
        self.count
    }

    pub fn as_slice(&self) -> &[KeyEdge] {
        &self.edges[..self.count]
    }

    fn push(&mut self, code: u16, value: i32) {
        if self.count < self.edges.len() {
            self.edges[self.count] = KeyEdge { code, value };
            self.count += 1;
        }
    }
}

/// Diff two boot-keyboard reports and return press/release edges.
///
/// A report with no changes yields zero edges, so idle reports (the common
/// case) never reach the evdev queue.
pub fn diff_reports(previous: &[u8; REPORT_BYTES], report: &[u8; REPORT_BYTES]) -> ReportEdges {
    let mut edges = ReportEdges::default();
    let previous_modifiers = previous[0];
    let modifiers = report[0];
    let changed = previous_modifiers ^ modifiers;
    if changed != 0 {
        for (bit, code) in MODIFIERS.iter().enumerate() {
            if changed & (1 << bit) != 0 {
                let value = if modifiers & (1 << bit) != 0 {
                    KEY_PRESS
                } else {
                    KEY_RELEASE
                };
                edges.push(*code, value);
            }
        }
    }
    let previous_keys = &previous[2..REPORT_BYTES];
    let keys = &report[2..REPORT_BYTES];
    for usage in previous_keys {
        if *usage != 0
            && !keys.contains(usage)
            && let Some(code) = usage_to_keycode(*usage)
        {
            edges.push(code, KEY_RELEASE);
        }
    }
    for usage in keys {
        if *usage != 0
            && !previous_keys.contains(usage)
            && let Some(code) = usage_to_keycode(*usage)
        {
            edges.push(code, KEY_PRESS);
        }
    }
    edges
}

/// Boot-keyboard state machine: previous report plus decoded device identity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BootKeyboard {
    previous: [u8; REPORT_BYTES],
}

impl BootKeyboard {
    pub const fn new() -> Self {
        Self {
            previous: [0; REPORT_BYTES],
        }
    }

    pub const fn previous(&self) -> &[u8; REPORT_BYTES] {
        &self.previous
    }

    pub fn reset(&mut self) {
        self.previous = [0; REPORT_BYTES];
    }

    /// Diff `report` against the previous one and update the state.
    ///
    /// Returns the number of edges; the caller decides how to forward them,
    /// which keeps this type independent from the kernel event queue.
    pub fn update(&mut self, report: &[u8; REPORT_BYTES], edges: &mut ReportEdges) -> usize {
        *edges = diff_reports(&self.previous, report);
        self.previous = *report;
        edges.count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(modifiers: u8, keys: [u8; 6]) -> [u8; REPORT_BYTES] {
        let mut report = [0u8; REPORT_BYTES];
        report[0] = modifiers;
        report[2..].copy_from_slice(&keys);
        report
    }

    #[test]
    fn hid_usage_table_matches_linux_keyboard_map() {
        assert_eq!(usage_to_keycode(4), Some(30)); // a -> KEY_A
        assert_eq!(usage_to_keycode(5), Some(48)); // b -> KEY_B
        assert_eq!(usage_to_keycode(0x1e), Some(2)); // 1 -> KEY_1
        assert_eq!(usage_to_keycode(0x27), Some(11)); // 0 -> KEY_0
        assert_eq!(usage_to_keycode(0x28), Some(28)); // Enter
        assert_eq!(usage_to_keycode(0x29), Some(1)); // Esc
        assert_eq!(usage_to_keycode(0x2c), Some(57)); // Space
        assert_eq!(usage_to_keycode(0x4f), Some(106)); // Right
        assert_eq!(usage_to_keycode(0x52), Some(103)); // Up
        assert_eq!(usage_to_keycode(0xe0), Some(29)); // LeftCtrl
        assert_eq!(usage_to_keycode(0xe7), Some(126)); // RightMeta
        assert_eq!(usage_to_keycode(0), None);
        assert_eq!(usage_to_keycode(1), None);
    }

    #[test]
    fn idle_report_has_no_edges() {
        let mut keyboard = BootKeyboard::new();
        let mut edges = ReportEdges::default();
        assert_eq!(keyboard.update(&[0; REPORT_BYTES], &mut edges), 0);
        assert_eq!(keyboard.update(&[0; REPORT_BYTES], &mut edges), 0);
        assert_eq!(edges.count(), 0);
    }

    #[test]
    fn press_and_release_of_a_single_key() {
        let mut keyboard = BootKeyboard::new();
        let mut edges = ReportEdges::default();

        let pressed = report(0, [4, 0, 0, 0, 0, 0]);
        assert_eq!(keyboard.update(&pressed, &mut edges), 1);
        assert_eq!(
            edges.as_slice(),
            &[KeyEdge {
                code: 30,
                value: KEY_PRESS
            }]
        );

        assert_eq!(keyboard.update(&pressed, &mut edges), 0);

        let released = report(0, [0; 6]);
        assert_eq!(keyboard.update(&released, &mut edges), 1);
        assert_eq!(
            edges.as_slice(),
            &[KeyEdge {
                code: 30,
                value: KEY_RELEASE
            }]
        );
    }

    #[test]
    fn simultaneous_keys_and_modifiers_are_diffed() {
        let mut keyboard = BootKeyboard::new();
        let mut edges = ReportEdges::default();

        // Shift+A+B pressed at once.
        let next = report(0x02, [4, 5, 0, 0, 0, 0]);
        assert_eq!(keyboard.update(&next, &mut edges), 3);
        assert!(edges.as_slice().contains(&KeyEdge {
            code: 42,
            value: KEY_PRESS
        }));
        assert!(edges.as_slice().contains(&KeyEdge {
            code: 30,
            value: KEY_PRESS
        }));
        assert!(edges.as_slice().contains(&KeyEdge {
            code: 48,
            value: KEY_PRESS
        }));

        // Release A only; Shift and B stay pressed.
        let next = report(0x02, [5, 0, 0, 0, 0, 0]);
        assert_eq!(keyboard.update(&next, &mut edges), 1);
        assert_eq!(
            edges.as_slice(),
            &[KeyEdge {
                code: 30,
                value: KEY_RELEASE
            }]
        );
    }

    #[test]
    fn rollover_and_unmapped_usages_are_ignored() {
        let mut keyboard = BootKeyboard::new();
        let mut edges = ReportEdges::default();
        let rollover = report(0, [1, 2, 3, 0, 0, 0]);
        assert_eq!(keyboard.update(&rollover, &mut edges), 0);
        assert_eq!(edges.count(), 0);
        // Usage 0x9a has no evdev translation in the Linux map.
        let vendor = report(0, [0x9a, 0, 0, 0, 0, 0]);
        assert_eq!(keyboard.update(&vendor, &mut edges), 0);
    }

    #[test]
    fn key_bitmap_advertises_key_a_and_modifiers() {
        let mut bitmap = [0u8; KEY_BITMAP_BYTES];
        fill_key_bitmap(&mut bitmap);
        assert_ne!(bitmap[30 / 8] & (1 << (30 % 8)), 0);
        assert_ne!(bitmap[42 / 8] & (1 << (42 % 8)), 0);
        assert_ne!(bitmap[126 / 8] & (1 << (126 % 8)), 0);
        assert_eq!(bitmap[0] & 1, 0); // KEY_RESERVED is not advertised
    }
}
