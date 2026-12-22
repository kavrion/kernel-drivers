//! CMOS real-time clock (MC146818 compatible) reader.
//!
//! The RTC keeps civil time in the battery-backed CMOS and is reached through
//! the index/data pair at ports `0x70`/`0x71`. This module reads one stable
//! snapshot at boot and converts it to Unix seconds for the realtime clocks.
//!
//! The driver is generic over [`PortIo`], following the same safe pattern as
//! the legacy virtio transport: the actual `in`/`out` instructions live in
//! `kernel_core::arch::x86_64::port`, while host tests supply a fake CMOS.
//! Every update-in-progress wait is bounded and every field is range-checked,
//! so a broken or absent RTC yields a typed [`RtcError`] instead of hanging.

use crate::driver::PortIo;

/// CMOS index port.
pub const CMOS_INDEX_PORT: u16 = 0x70;
/// CMOS data port.
pub const CMOS_DATA_PORT: u16 = 0x71;

/// CMOS register addresses used by the RTC.
pub mod reg {
    pub const SECONDS: u8 = 0x00;
    pub const ALARM_SECONDS: u8 = 0x01;
    pub const MINUTES: u8 = 0x02;
    pub const ALARM_MINUTES: u8 = 0x03;
    pub const HOURS: u8 = 0x04;
    pub const ALARM_HOURS: u8 = 0x05;
    pub const WEEKDAY: u8 = 0x06;
    pub const DAY: u8 = 0x07;
    pub const MONTH: u8 = 0x08;
    pub const YEAR: u8 = 0x09;
    pub const STATUS_A: u8 = 0x0a;
    pub const STATUS_B: u8 = 0x0b;
    pub const STATUS_C: u8 = 0x0c;
    /// Century register (BCD or binary, depending on status B).
    pub const CENTURY: u8 = 0x32;
}

/// Status register A: update-in-progress.
const STATUS_A_UIP: u8 = 1 << 7;
/// Status register B: values are binary instead of BCD.
const STATUS_B_BINARY: u8 = 1 << 2;
/// Status register B: 24-hour mode instead of 12-hour mode.
const STATUS_B_24_HOUR: u8 = 1 << 1;
/// Status register B: alarm interrupt enable.
const STATUS_B_AIE: u8 = 1 << 5;
/// Status register C: interrupt request flag (cleared by reading).
const STATUS_C_IRQF: u8 = 1 << 7;
/// Alarm register top bits meaning "do not care".
const ALARM_DONT_CARE: u8 = 0xc0;
/// Index-port bit that masks NMIs while the index/data pair is accessed.
const NMI_DISABLE: u8 = 1 << 7;

/// Maximum status-A reads spent waiting for one update to finish.
///
/// The MC146818 update window is about two milliseconds, so this budget is
/// several orders of magnitude above what working hardware needs. A stuck UIP
/// bit always terminates with [`RtcError::UpdateTimeout`].
pub const UIP_POLL_LIMIT: u32 = 100_000;
/// Number of full snapshots attempted before an unstable clock is rejected.
pub const READ_ATTEMPTS: u32 = 4;
/// Two-digit years below this pivot fall in the 2000s when the century
/// register is missing or invalid; the rest fall in the 1900s.
const YEAR_PIVOT: u8 = 70;

/// Errors reported by the CMOS RTC reader.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RtcError {
    /// The update-in-progress bit never cleared within [`UIP_POLL_LIMIT`].
    UpdateTimeout,
    /// The registers changed between two snapshots.
    Unstable,
    /// A BCD digit, field range or calendar date is invalid.
    InvalidDate,
    /// Alarm field is out of range.
    InvalidAlarm,
}

/// A validated civil date and time read from the RTC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RtcDateTime {
    /// Full four-digit year (`1970..=9999`).
    pub year: u32,
    /// Month in `1..=12`.
    pub month: u8,
    /// Day of month in `1..=31`, validated against the month length.
    pub day: u8,
    /// Hour in `0..=23`.
    pub hour: u8,
    /// Minute in `0..=59`.
    pub minute: u8,
    /// Second in `0..=59`.
    pub second: u8,
}

impl RtcDateTime {
    /// Convert this civil time to Unix seconds (UTC, leap years honored).
    ///
    /// The conversion is pure and does not touch the clock. Dates before
    /// 1970 or with any out-of-range field fail with [`RtcError::InvalidDate`].
    pub fn unix_seconds(self) -> Result<u64, RtcError> {
        self.validate()?;
        let days = days_from_civil(
            i64::from(self.year),
            i64::from(self.month),
            i64::from(self.day),
        );
        let seconds = days * 86_400
            + i64::from(self.hour) * 3_600
            + i64::from(self.minute) * 60
            + i64::from(self.second);
        u64::try_from(seconds).map_err(|_| RtcError::InvalidDate)
    }

    fn validate(self) -> Result<(), RtcError> {
        if !(1970..=9999).contains(&self.year) {
            return Err(RtcError::InvalidDate);
        }
        if !(1..=12).contains(&self.month) {
            return Err(RtcError::InvalidDate);
        }
        if self.day == 0 || self.day > days_in_month(self.year, self.month) {
            return Err(RtcError::InvalidDate);
        }
        if self.hour > 23 || self.minute > 59 || self.second > 59 {
            return Err(RtcError::InvalidDate);
        }
        Ok(())
    }
}

/// Daily RTC alarm (`hour:minute:second`; `None` matches every value).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RtcAlarm {
    pub hour: Option<u8>,
    pub minute: Option<u8>,
    pub second: Option<u8>,
}

impl RtcAlarm {
    /// Validate the alarm fields (`hour < 24`, `minute/second < 60`).
    pub fn validate(self) -> Result<(), RtcError> {
        if self.hour.is_some_and(|value| value > 23)
            || self.minute.is_some_and(|value| value > 59)
            || self.second.is_some_and(|value| value > 59)
        {
            return Err(RtcError::InvalidAlarm);
        }
        Ok(())
    }
}

/// Raw RTC registers plus the mode byte needed to decode them.
///
/// This type exists for host tests and for callers that obtain the registers
/// elsewhere; normal users should call [`CmosRtc::read_datetime`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RtcRegisters {
    pub seconds: u8,
    pub minutes: u8,
    pub hours: u8,
    pub day: u8,
    pub month: u8,
    pub year: u8,
    pub century: u8,
    pub status_b: u8,
}

impl RtcRegisters {
    /// Decode and validate a raw register snapshot.
    ///
    /// Handles BCD and binary fields, 12/24-hour modes, the PM flag and the
    /// century register; a missing or implausible century falls back to a
    /// two-digit year window (2000-2069 or 1970-1999).
    pub fn decode(self) -> Result<RtcDateTime, RtcError> {
        let binary = self.status_b & STATUS_B_BINARY != 0;
        let hour_24 = self.status_b & STATUS_B_24_HOUR != 0;

        let second = decode_field(self.seconds, binary)?;
        let minute = decode_field(self.minutes, binary)?;
        let day = decode_field(self.day, binary)?;
        let month = decode_field(self.month, binary)?;
        let year_yy = decode_field(self.year, binary)?;

        let raw_hour = decode_field(self.hours & 0x7f, binary)?;
        let hour = if hour_24 {
            raw_hour
        } else {
            if !(1..=12).contains(&raw_hour) {
                return Err(RtcError::InvalidDate);
            }
            let pm = self.hours & 0x80 != 0;
            (raw_hour % 12) + if pm { 12 } else { 0 }
        };

        let year = self.full_year(year_yy, binary);
        let datetime = RtcDateTime {
            year,
            month,
            day,
            hour,
            minute,
            second,
        };
        datetime.validate()?;
        Ok(datetime)
    }

    fn full_year(self, year_yy: u8, binary: bool) -> u32 {
        let century = if binary {
            self.century
        } else {
            decode_bcd(self.century).unwrap_or(0)
        };
        if (19..=99).contains(&century) {
            u32::from(century) * 100 + u32::from(year_yy)
        } else if year_yy < YEAR_PIVOT {
            2000 + u32::from(year_yy)
        } else {
            1900 + u32::from(year_yy)
        }
    }
}

/// A CMOS RTC bound to one [`PortIo`] backend.
///
/// Methods take `&mut self` because port I/O has side effects and must be
/// serialized. One instance should be reused for the whole boot.
pub struct CmosRtc<P: PortIo> {
    io: P,
}

impl<P: PortIo> CmosRtc<P> {
    /// Build a reader over `io` (normally [`crate::X86PortIo`]).
    pub const fn new(io: P) -> Self {
        Self { io }
    }

    /// Borrow the underlying port backend.
    pub const fn io(&self) -> &P {
        &self.io
    }

    /// Mutably borrow the underlying port backend.
    pub const fn io_mut(&mut self) -> &mut P {
        &mut self.io
    }

    /// Read one validated civil time from the RTC.
    ///
    /// Each snapshot waits for the update-in-progress bit to clear and is read
    /// twice; the two snapshots must match. At most [`READ_ATTEMPTS`] pairs are
    /// tried, so an unstable clock can never stall the boot path.
    pub fn read_datetime(&mut self) -> Result<RtcDateTime, RtcError> {
        for _ in 0..READ_ATTEMPTS {
            let first = self.read_snapshot()?;
            let second = self.read_snapshot()?;
            if first != second {
                continue;
            }
            return first.decode();
        }
        Err(RtcError::Unstable)
    }

    /// Read the RTC and convert it to Unix seconds.
    pub fn read_unix(&mut self) -> Result<u64, RtcError> {
        self.read_datetime()?.unix_seconds()
    }

    /// Read the daily alarm registers, decoding BCD/binary and 12/24h modes.
    pub fn read_alarm(&mut self) -> Result<RtcAlarm, RtcError> {
        let status_b = self.read_register(reg::STATUS_B);
        let binary = status_b & STATUS_B_BINARY != 0;
        let hour_24 = status_b & STATUS_B_24_HOUR != 0;

        let decode_hour = |raw: u8| -> Result<Option<u8>, RtcError> {
            if raw & ALARM_DONT_CARE == ALARM_DONT_CARE {
                return Ok(None);
            }
            let value = decode_field(raw & 0x7f, binary)?;
            let hour = if hour_24 {
                value
            } else {
                if !(1..=12).contains(&value) {
                    return Err(RtcError::InvalidAlarm);
                }
                let pm = raw & 0x80 != 0;
                (value % 12) + if pm { 12 } else { 0 }
            };
            if hour > 23 {
                return Err(RtcError::InvalidAlarm);
            }
            Ok(Some(hour))
        };
        let decode_simple = |raw: u8, max: u8| -> Result<Option<u8>, RtcError> {
            if raw & ALARM_DONT_CARE == ALARM_DONT_CARE {
                return Ok(None);
            }
            let value = decode_field(raw & 0x7f, binary)?;
            if value > max {
                return Err(RtcError::InvalidAlarm);
            }
            Ok(Some(value))
        };

        let alarm = RtcAlarm {
            hour: decode_hour(self.read_register(reg::ALARM_HOURS))?,
            minute: decode_simple(self.read_register(reg::ALARM_MINUTES), 59)?,
            second: decode_simple(self.read_register(reg::ALARM_SECONDS), 59)?,
        };
        Ok(alarm)
    }

    /// Program the daily alarm registers.
    pub fn write_alarm(&mut self, alarm: RtcAlarm) -> Result<(), RtcError> {
        alarm.validate()?;
        let status_b = self.read_register(reg::STATUS_B);
        let binary = status_b & STATUS_B_BINARY != 0;
        let hour_24 = status_b & STATUS_B_24_HOUR != 0;
        self.write_register(reg::STATUS_B, status_b & !STATUS_B_AIE);
        let encode_field = |value: u8| -> u8 { if binary { value } else { bcd(value) } };
        let hour = match alarm.hour {
            None => ALARM_DONT_CARE,
            Some(hour) if hour_24 => encode_field(hour),
            Some(hour) => {
                let mut value = encode_field(if hour % 12 == 0 { 12 } else { hour % 12 });
                if hour >= 12 {
                    value |= 0x80;
                }
                value
            }
        };
        self.write_register(reg::ALARM_HOURS, hour);
        self.write_register(
            reg::ALARM_MINUTES,
            alarm.minute.map(encode_field).unwrap_or(ALARM_DONT_CARE),
        );
        self.write_register(
            reg::ALARM_SECONDS,
            alarm.second.map(encode_field).unwrap_or(ALARM_DONT_CARE),
        );
        self.write_register(reg::STATUS_B, status_b);
        Ok(())
    }

    /// Enable or disable the RTC alarm interrupt (`STATUS_B.AIE`).
    pub fn set_alarm_interrupt(&mut self, enabled: bool) -> Result<(), RtcError> {
        let status_b = self.read_register(reg::STATUS_B);
        let updated = if enabled {
            status_b | STATUS_B_AIE
        } else {
            status_b & !STATUS_B_AIE
        };
        self.write_register(reg::STATUS_B, updated);
        Ok(())
    }

    /// Read and clear the RTC interrupt request flag (`STATUS_C.IRQF`).
    pub fn alarm_pending(&mut self) -> bool {
        self.read_register(reg::STATUS_C) & STATUS_C_IRQF != 0
    }

    fn read_snapshot(&mut self) -> Result<RtcRegisters, RtcError> {
        self.wait_not_updating()?;
        let status_b = self.read_register(reg::STATUS_B);
        let registers = RtcRegisters {
            seconds: self.read_register(reg::SECONDS),
            minutes: self.read_register(reg::MINUTES),
            hours: self.read_register(reg::HOURS),
            day: self.read_register(reg::DAY),
            month: self.read_register(reg::MONTH),
            year: self.read_register(reg::YEAR),
            century: self.read_register(reg::CENTURY),
            status_b,
        };
        if self.read_register(reg::STATUS_A) & STATUS_A_UIP != 0 {
            return Err(RtcError::Unstable);
        }
        Ok(registers)
    }

    fn wait_not_updating(&mut self) -> Result<(), RtcError> {
        for _ in 0..UIP_POLL_LIMIT {
            if self.read_register(reg::STATUS_A) & STATUS_A_UIP == 0 {
                return Ok(());
            }
        }
        Err(RtcError::UpdateTimeout)
    }

    fn read_register(&mut self, register: u8) -> u8 {
        // Keep the index/data pair atomic with respect to NMIs: an NMI handler
        // that touched the CMOS in between could change the selected register.
        self.io.outb(CMOS_INDEX_PORT, NMI_DISABLE | register);
        let value = self.io.inb(CMOS_DATA_PORT);
        // Selecting register 0 with bit 7 clear re-enables NMI; the data port
        // is not read, so RTC register 0 is left untouched.
        self.io.outb(CMOS_INDEX_PORT, 0);
        value
    }

    fn write_register(&mut self, register: u8, value: u8) {
        self.io.outb(CMOS_INDEX_PORT, NMI_DISABLE | register);
        self.io.outb(CMOS_DATA_PORT, value);
        self.io.outb(CMOS_INDEX_PORT, 0);
    }
}

fn bcd(value: u8) -> u8 {
    ((value / 10) << 4) | (value % 10)
}

fn decode_field(value: u8, binary: bool) -> Result<u8, RtcError> {
    if binary { Ok(value) } else { decode_bcd(value) }
}

fn decode_bcd(value: u8) -> Result<u8, RtcError> {
    let high = value >> 4;
    let low = value & 0x0f;
    if high > 9 || low > 9 {
        return Err(RtcError::InvalidDate);
    }
    Ok(high * 10 + low)
}

const fn is_leap_year(year: u32) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

const fn days_in_month(year: u32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    const BCD_24H: u8 = STATUS_B_24_HOUR;
    const BINARY_24H: u8 = STATUS_B_BINARY | STATUS_B_24_HOUR;

    fn bcd(value: u8) -> u8 {
        ((value / 10) << 4) | (value % 10)
    }

    fn registers(status_b: u8, year: u8, month: u8, day: u8, century: u8) -> RtcRegisters {
        RtcRegisters {
            seconds: 0,
            minutes: 0,
            hours: 0,
            day,
            month,
            year,
            century,
            status_b,
        }
    }

    fn with_time(mut registers: RtcRegisters, hour: u8, minute: u8, second: u8) -> RtcRegisters {
        registers.hours = hour;
        registers.minutes = minute;
        registers.seconds = second;
        registers
    }

    #[test]
    fn decodes_bcd_24_hour_fields() {
        let date = with_time(
            registers(BCD_24H, bcd(26), bcd(12), bcd(10), bcd(20)),
            bcd(23),
            bcd(59),
            bcd(58),
        )
        .decode()
        .expect("valid BCD date");
        assert_eq!(
            date,
            RtcDateTime {
                year: 2026,
                month: 12,
                day: 10,
                hour: 23,
                minute: 59,
                second: 58,
            }
        );
        assert_eq!(date.unix_seconds(), Ok(1_796_947_198));
    }

    #[test]
    fn decodes_binary_24_hour_fields() {
        let date = with_time(registers(BINARY_24H, 26, 12, 10, 20), 23, 59, 58)
            .decode()
            .expect("valid binary date");
        assert_eq!(date.year, 2026);
        assert_eq!(date.hour, 23);
        assert_eq!(date.unix_seconds(), Ok(1_796_947_198));
    }

    #[test]
    fn converts_known_unix_dates() {
        let epoch = registers(BCD_24H, bcd(70), bcd(1), bcd(1), bcd(19));
        assert_eq!(epoch.decode().unwrap().year, 1970);
        assert_eq!(epoch.decode().unwrap().unix_seconds(), Ok(0));

        let y2k = registers(BCD_24H, bcd(0), bcd(1), bcd(1), bcd(20));
        assert_eq!(y2k.decode().unwrap().unix_seconds(), Ok(946_684_800));

        let leap = registers(BCD_24H, bcd(24), bcd(2), bcd(29), bcd(20));
        assert_eq!(leap.decode().unwrap().unix_seconds(), Ok(1_709_164_800));

        let last = with_time(
            registers(BCD_24H, bcd(99), bcd(12), bcd(31), bcd(19)),
            bcd(23),
            bcd(59),
            bcd(59),
        );
        assert_eq!(last.decode().unwrap().unix_seconds(), Ok(946_684_799));
    }

    #[test]
    fn handles_12_hour_am_pm() {
        let pm = with_time(
            registers(0, bcd(26), bcd(12), bcd(10), bcd(20)),
            0x80 | bcd(11),
            bcd(30),
            bcd(5),
        );
        let date = pm.decode().expect("11 PM is valid");
        assert_eq!(date.hour, 23);
        assert_eq!(date.unix_seconds(), Ok(1_796_945_405));

        let noon = with_time(
            registers(0, bcd(26), bcd(12), bcd(10), bcd(20)),
            0x80 | bcd(12),
            0,
            0,
        );
        assert_eq!(noon.decode().unwrap().hour, 12);

        let midnight = with_time(
            registers(0, bcd(26), bcd(12), bcd(10), bcd(20)),
            bcd(12),
            0,
            0,
        );
        assert_eq!(midnight.decode().unwrap().hour, 0);
    }

    #[test]
    fn century_falls_back_when_the_register_is_missing() {
        let missing = registers(BCD_24H, bcd(26), bcd(1), bcd(1), 0);
        assert_eq!(missing.decode().unwrap().year, 2026);

        let old = registers(BCD_24H, bcd(99), bcd(1), bcd(1), 0);
        assert_eq!(old.decode().unwrap().year, 1999);

        let garbage = registers(BCD_24H, bcd(26), bcd(1), bcd(1), 0xfa);
        assert_eq!(garbage.decode().unwrap().year, 2026);

        let binary = registers(BINARY_24H, 26, 1, 1, 20);
        assert_eq!(binary.decode().unwrap().year, 2026);
    }

    #[test]
    fn validates_calendar_ranges_and_leap_years() {
        let leap_2000 = registers(BCD_24H, bcd(0), bcd(2), bcd(29), bcd(20));
        assert!(leap_2000.decode().is_ok());

        let leap_2024 = registers(BCD_24H, bcd(24), bcd(2), bcd(29), bcd(20));
        assert!(leap_2024.decode().is_ok());

        let not_leap_2023 = registers(BCD_24H, bcd(23), bcd(2), bcd(29), bcd(20));
        assert_eq!(not_leap_2023.decode(), Err(RtcError::InvalidDate));

        let not_leap_2100 = registers(BCD_24H, bcd(0), bcd(2), bcd(29), bcd(21));
        assert_eq!(not_leap_2100.decode(), Err(RtcError::InvalidDate));

        let bad_month = registers(BCD_24H, bcd(26), bcd(13), bcd(1), bcd(20));
        assert_eq!(bad_month.decode(), Err(RtcError::InvalidDate));

        let bad_day = registers(BCD_24H, bcd(26), bcd(12), bcd(0), bcd(20));
        assert_eq!(bad_day.decode(), Err(RtcError::InvalidDate));

        let bad_hour = with_time(
            registers(BCD_24H, bcd(26), bcd(12), bcd(10), bcd(20)),
            bcd(24),
            0,
            0,
        );
        assert_eq!(bad_hour.decode(), Err(RtcError::InvalidDate));

        let bad_second = with_time(
            registers(BCD_24H, bcd(26), bcd(12), bcd(10), bcd(20)),
            0,
            0,
            0x1a,
        );
        assert_eq!(bad_second.decode(), Err(RtcError::InvalidDate));

        let before_epoch = registers(BCD_24H, bcd(69), bcd(12), bcd(31), bcd(19));
        assert_eq!(before_epoch.decode(), Err(RtcError::InvalidDate));
    }

    /// Byte-addressed fake CMOS with a configurable index register.
    #[derive(Default)]
    struct MockCmos {
        registers: BTreeMap<u8, u8>,
        index: u8,
        data_reads: u32,
    }

    impl MockCmos {
        fn with(registers: &[(u8, u8)]) -> Self {
            let mut cmos = Self::default();
            for (register, value) in registers {
                cmos.registers.insert(*register, *value);
            }
            cmos
        }
    }

    impl PortIo for MockCmos {
        fn inb(&mut self, port: u16) -> u8 {
            assert_eq!(port, CMOS_DATA_PORT);
            self.data_reads = self.data_reads.saturating_add(1);
            self.registers
                .get(&(self.index & 0x7f))
                .copied()
                .unwrap_or(0)
        }

        fn inw(&mut self, _port: u16) -> u16 {
            0
        }

        fn inl(&mut self, _port: u16) -> u32 {
            0
        }

        fn outb(&mut self, port: u16, value: u8) {
            if port == CMOS_DATA_PORT {
                self.registers.insert(self.index & 0x7f, value);
                return;
            }
            assert_eq!(port, CMOS_INDEX_PORT);
            // Every register selection masks NMI; the trailing zero re-enables
            // it without reading the data port.
            assert!(value == 0 || value & NMI_DISABLE != 0);
            self.index = value;
        }

        fn outw(&mut self, _port: u16, _value: u16) {}

        fn outl(&mut self, _port: u16, _value: u32) {}
    }

    #[test]
    fn reads_a_stable_snapshot_through_port_io() {
        let cmos = MockCmos::with(&[
            (reg::STATUS_A, 0),
            (reg::STATUS_B, BCD_24H),
            (reg::SECONDS, bcd(58)),
            (reg::MINUTES, bcd(59)),
            (reg::HOURS, bcd(23)),
            (reg::DAY, bcd(10)),
            (reg::MONTH, bcd(12)),
            (reg::YEAR, bcd(26)),
            (reg::CENTURY, bcd(20)),
        ]);
        let mut rtc = CmosRtc::new(cmos);
        let date = rtc.read_datetime().expect("stable RTC");
        assert_eq!(date.year, 2026);
        assert_eq!(date.hour, 23);
        assert_eq!(date.unix_seconds(), Ok(1_796_947_198));
    }

    #[test]
    fn stuck_update_in_progress_is_bounded() {
        let cmos = MockCmos::with(&[(reg::STATUS_A, STATUS_A_UIP)]);
        let mut rtc = CmosRtc::new(cmos);
        assert_eq!(rtc.read_datetime(), Err(RtcError::UpdateTimeout));
        assert_eq!(rtc.io().data_reads, UIP_POLL_LIMIT);
    }

    #[test]
    fn alarm_registers_decode_and_program() {
        let cmos = MockCmos::with(&[
            (reg::STATUS_B, 0),
            (reg::ALARM_HOURS, 0x80 | bcd(7)),
            (reg::ALARM_MINUTES, ALARM_DONT_CARE),
            (reg::ALARM_SECONDS, bcd(30)),
        ]);
        let mut rtc = CmosRtc::new(cmos);
        assert_eq!(
            rtc.read_alarm().unwrap(),
            RtcAlarm {
                hour: Some(19),
                minute: None,
                second: Some(30)
            }
        );
        let alarm = RtcAlarm {
            hour: Some(13),
            minute: Some(45),
            second: None,
        };
        rtc.write_alarm(alarm).unwrap();
        let cmos = rtc.io();
        assert_eq!(
            cmos.registers.get(&reg::ALARM_HOURS),
            Some(&(0x80 | bcd(1)))
        );
        assert_eq!(cmos.registers.get(&reg::ALARM_MINUTES), Some(&bcd(45)));
        assert_eq!(
            cmos.registers.get(&reg::ALARM_SECONDS),
            Some(&ALARM_DONT_CARE)
        );
        assert_eq!(
            rtc.read_alarm().unwrap(),
            RtcAlarm {
                hour: Some(13),
                minute: Some(45),
                second: None
            }
        );
        assert_eq!(
            rtc.write_alarm(RtcAlarm {
                hour: Some(24),
                minute: None,
                second: None
            }),
            Err(RtcError::InvalidAlarm)
        );
    }

    #[test]
    fn alarm_binary_12_hour_and_interrupt_controls() {
        let cmos = MockCmos::with(&[
            (reg::STATUS_B, STATUS_B_BINARY),
            (reg::ALARM_HOURS, ALARM_DONT_CARE),
            (reg::ALARM_MINUTES, 15),
            (reg::ALARM_SECONDS, ALARM_DONT_CARE),
            (reg::STATUS_C, STATUS_C_IRQF),
        ]);
        let mut rtc = CmosRtc::new(cmos);
        assert_eq!(
            rtc.read_alarm().unwrap(),
            RtcAlarm {
                hour: None,
                minute: Some(15),
                second: None
            }
        );
        rtc.write_alarm(RtcAlarm {
            hour: Some(0),
            minute: Some(5),
            second: Some(0),
        })
        .unwrap();
        let cmos = rtc.io();
        assert_eq!(cmos.registers.get(&reg::ALARM_HOURS), Some(&12));
        assert_eq!(cmos.registers.get(&reg::ALARM_MINUTES), Some(&5));
        rtc.set_alarm_interrupt(true).unwrap();
        assert_ne!(rtc.io().registers[&reg::STATUS_B] & STATUS_B_AIE, 0);
        rtc.set_alarm_interrupt(false).unwrap();
        assert_eq!(rtc.io().registers[&reg::STATUS_B] & STATUS_B_AIE, 0);
        assert!(rtc.alarm_pending());
        assert_eq!(rtc.read_alarm().unwrap().hour, Some(0));
        assert_eq!(rtc.read_alarm().err(), None);
    }
}
