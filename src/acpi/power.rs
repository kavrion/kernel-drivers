//! ACPI power, battery, backlight, thermal, frequency and idle models.
//!
//! [`FadtPower`] decodes the power-management fields of the FADT (PM1 event
//! and control blocks, SCI IRQ, SMI command and ACPI enable/disable values)
//! beyond the reset/sleep fields in [`super::Fadt`]. [`Pm1Controller`] reads
//! and acknowledges PM1 status bits through a [`PortIo`] backend so power
//! button, sleep button and RTC alarm events can be polled or driven by SCI.
//!
//! The remaining types are transport-independent state used to expose
//! `power_supply`, `backlight`, `thermal`/`hwmon`, `cpufreq` and `cpuidle`
//! information to userspace. They contain no policy side effects: the kernel
//! adapter reads hardware counters and publishes these values.

use kernel_core::{KernelError, KernelResult};

use super::{Fadt, TableHeader};
use crate::driver::PortIo;

/// FADT field offsets used by power management (ACPI 6.x).
pub mod fadt_offset {
    pub const SCI_INT: usize = 46;
    pub const SMI_CMD: usize = 48;
    pub const ACPI_ENABLE: usize = 52;
    pub const ACPI_DISABLE: usize = 53;
    pub const PM1A_EVENT_BLOCK: usize = 56;
    pub const PM1B_EVENT_BLOCK: usize = 60;
    pub const PM1A_CONTROL_BLOCK: usize = 64;
    pub const PM1B_CONTROL_BLOCK: usize = 68;
    pub const PM_TIMER_BLOCK: usize = 76;
    pub const GPE0_BLOCK: usize = 80;
    pub const GPE1_BLOCK: usize = 84;
    pub const FLAGS: usize = 112;
    pub const X_PM1A_EVENT_BLOCK: usize = 148;
    pub const X_PM1B_EVENT_BLOCK: usize = 152;
    pub const X_PM1A_CONTROL_BLOCK: usize = 156;
    pub const X_PM1B_CONTROL_BLOCK: usize = 160;
    pub const X_PM_TIMER_BLOCK: usize = 168;
}

/// PM1 status register bits.
pub mod pm1_status {
    pub const TIMER: u16 = 1 << 0;
    pub const BUS_MASTER: u16 = 1 << 1;
    pub const GLOBAL: u16 = 1 << 2;
    pub const POWER_BUTTON: u16 = 1 << 8;
    pub const SLEEP_BUTTON: u16 = 1 << 9;
    pub const RTC: u16 = 1 << 10;
    pub const PCI_EXP_WAKE: u16 = 1 << 14;
    pub const WAKE: u16 = 1 << 15;
}

/// PM1 enable register bits.
pub mod pm1_enable {
    pub const TIMER: u16 = 1 << 0;
    pub const GLOBAL: u16 = 1 << 2;
    pub const POWER_BUTTON: u16 = 1 << 8;
    pub const SLEEP_BUTTON: u16 = 1 << 9;
    pub const RTC: u16 = 1 << 10;
    pub const PCI_EXP_WAKE: u16 = 1 << 14;
}

/// Power-management portion of the FADT.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FadtPower {
    pub sci_interrupt: u16,
    pub smi_command: u32,
    pub acpi_enable: u8,
    pub acpi_disable: u8,
    pub pm1a_event_block: u32,
    pub pm1b_event_block: u32,
    pub pm1a_control_block: u32,
    pub pm1b_control_block: u32,
    pub pm_timer_block: u32,
    pub gpe0_block: u32,
    pub gpe1_block: u32,
    pub flags: u32,
    pub header: TableHeader,
}

impl FadtPower {
    /// Parse the power fields from an FADT (`FACP`) image.
    pub fn parse(bytes: &[u8]) -> KernelResult<Self> {
        let fadt = Fadt::parse(bytes)?;
        let length = fadt.header.length as usize;
        let table = bytes.get(..length).ok_or(KernelError::Corrupted)?;
        if length < 116 {
            return Err(KernelError::Corrupted);
        }
        let sci_interrupt = read_u16(table, fadt_offset::SCI_INT)?;
        let smi_command = read_u32(table, fadt_offset::SMI_CMD)?;
        let acpi_enable = read_u8(table, fadt_offset::ACPI_ENABLE)?;
        let acpi_disable = read_u8(table, fadt_offset::ACPI_DISABLE)?;
        let mut pm1a_event_block = read_u32(table, fadt_offset::PM1A_EVENT_BLOCK)?;
        let mut pm1b_event_block = read_u32(table, fadt_offset::PM1B_EVENT_BLOCK)?;
        let mut pm1a_control_block = fadt.pm1a_control;
        let mut pm1b_control_block = fadt.pm1b_control;
        let mut pm_timer_block = read_u32(table, fadt_offset::PM_TIMER_BLOCK)?;
        let gpe0_block = read_u32(table, fadt_offset::GPE0_BLOCK)?;
        let gpe1_block = read_u32(table, fadt_offset::GPE1_BLOCK)?;

        // Prefer the 64-bit X_ fields when they fit in the 32-bit I/O port
        // space and are non-zero; otherwise keep the legacy fields.
        if length >= fadt_offset::X_PM1B_EVENT_BLOCK + 4 {
            let x_a_event = read_u32(table, fadt_offset::X_PM1A_EVENT_BLOCK)?;
            let x_b_event = read_u32(table, fadt_offset::X_PM1B_EVENT_BLOCK)?;
            if x_a_event != 0 {
                pm1a_event_block = x_a_event;
            }
            if x_b_event != 0 {
                pm1b_event_block = x_b_event;
            }
        }
        if length >= fadt_offset::X_PM1B_CONTROL_BLOCK + 4 {
            let x_a_control = read_u32(table, fadt_offset::X_PM1A_CONTROL_BLOCK)?;
            let x_b_control = read_u32(table, fadt_offset::X_PM1B_CONTROL_BLOCK)?;
            if x_a_control != 0 {
                pm1a_control_block = x_a_control;
            }
            if x_b_control != 0 {
                pm1b_control_block = x_b_control;
            }
        }
        if length >= fadt_offset::X_PM_TIMER_BLOCK + 4 {
            let x_timer = read_u32(table, fadt_offset::X_PM_TIMER_BLOCK)?;
            if x_timer != 0 {
                pm_timer_block = x_timer;
            }
        }

        Ok(Self {
            sci_interrupt,
            smi_command,
            acpi_enable,
            acpi_disable,
            pm1a_event_block,
            pm1b_event_block,
            pm1a_control_block,
            pm1b_control_block,
            pm_timer_block,
            gpe0_block,
            gpe1_block,
            flags: fadt.flags,
            header: fadt.header,
        })
    }

    /// True when the platform advertises ACPI mode through the SMI command.
    pub const fn has_acpi_enable(&self) -> bool {
        self.smi_command != 0 && self.acpi_enable != 0
    }
}

fn read_u8(bytes: &[u8], offset: usize) -> KernelResult<u8> {
    bytes.get(offset).copied().ok_or(KernelError::Corrupted)
}

fn read_u16(bytes: &[u8], offset: usize) -> KernelResult<u16> {
    let chunk = bytes
        .get(offset..offset + 2)
        .ok_or(KernelError::Corrupted)?;
    Ok(u16::from_le_bytes([chunk[0], chunk[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> KernelResult<u32> {
    let chunk = bytes
        .get(offset..offset + 4)
        .ok_or(KernelError::Corrupted)?;
    Ok(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
}

/// Decoded PM1 event flags.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PowerEvent {
    pub power_button: bool,
    pub sleep_button: bool,
    pub rtc_alarm: bool,
    pub timer: bool,
    pub wake: bool,
}

impl PowerEvent {
    /// Any event bit set.
    pub const fn any(self) -> bool {
        self.power_button || self.sleep_button || self.rtc_alarm || self.timer || self.wake
    }

    /// Decode raw PM1 status bits.
    pub const fn from_status(status: u16) -> Self {
        Self {
            power_button: status & pm1_status::POWER_BUTTON != 0,
            sleep_button: status & pm1_status::SLEEP_BUTTON != 0,
            rtc_alarm: status & pm1_status::RTC != 0,
            timer: status & pm1_status::TIMER != 0,
            wake: status & pm1_status::WAKE != 0,
        }
    }

    /// Status bits covered by this event set.
    pub const fn status_bits(self) -> u16 {
        let mut bits = 0u16;
        if self.power_button {
            bits |= pm1_status::POWER_BUTTON;
        }
        if self.sleep_button {
            bits |= pm1_status::SLEEP_BUTTON;
        }
        if self.rtc_alarm {
            bits |= pm1_status::RTC;
        }
        if self.timer {
            bits |= pm1_status::TIMER;
        }
        if self.wake {
            bits |= pm1_status::WAKE;
        }
        bits
    }
}

/// ACPI PM1 status/enable register access through port I/O.
pub struct Pm1Controller<P: PortIo> {
    io: P,
    power: FadtPower,
}

impl<P: PortIo> Pm1Controller<P> {
    /// Bind the PM1 blocks; the event block must fit the 16-bit port space.
    pub fn new(io: P, power: FadtPower) -> KernelResult<Self> {
        if power.pm1a_event_block == 0 || power.pm1a_event_block > u32::from(u16::MAX) {
            return Err(KernelError::InvalidArgument);
        }
        if power.pm1b_event_block != 0 && power.pm1b_event_block > u32::from(u16::MAX) {
            return Err(KernelError::InvalidArgument);
        }
        Ok(Self { io, power })
    }

    /// Power-management data captured from the FADT.
    pub const fn power(&self) -> &FadtPower {
        &self.power
    }

    /// Read the combined PM1 status word from PM1a and PM1b.
    pub fn status(&mut self) -> u16 {
        let mut status = self.io.inw(self.power.pm1a_event_block as u16);
        if self.power.pm1b_event_block != 0 {
            status |= self.io.inw(self.power.pm1b_event_block as u16);
        }
        status
    }

    /// Read the combined PM1 enable word.
    pub fn enable(&mut self) -> u16 {
        let mut enable = self.io.inw(self.power.pm1a_event_block as u16 + 2);
        if self.power.pm1b_event_block != 0 {
            enable |= self.io.inw(self.power.pm1b_event_block as u16 + 2);
        }
        enable
    }

    /// Whether any enabled status bit is asserting SCI.
    pub fn sci_pending(&mut self) -> bool {
        self.status() & self.enable() != 0
    }

    /// Clear the given write-one-to-clear status bits on both PM1 blocks.
    pub fn clear(&mut self, bits: u16) {
        if bits == 0 {
            return;
        }
        self.io.outw(self.power.pm1a_event_block as u16, bits);
        if self.power.pm1b_event_block != 0 {
            self.io.outw(self.power.pm1b_event_block as u16, bits);
        }
    }

    /// Enable event bits on both PM1 blocks.
    pub fn set_enabled(&mut self, bits: u16) {
        self.io.outw(self.power.pm1a_event_block as u16 + 2, bits);
        if self.power.pm1b_event_block != 0 {
            self.io.outw(self.power.pm1b_event_block as u16 + 2, bits);
        }
    }

    /// Enable power button, sleep button and RTC alarm events.
    pub fn enable_power_events(&mut self) {
        self.set_enabled(pm1_enable::POWER_BUTTON | pm1_enable::SLEEP_BUTTON | pm1_enable::RTC);
    }

    /// Read and acknowledge power-management events.
    pub fn poll_events(&mut self) -> PowerEvent {
        let status = self.status();
        let event = PowerEvent::from_status(status);
        let bits = event.status_bits();
        if bits != 0 {
            self.clear(bits);
        }
        event
    }
}

/// Battery discharge/charge state derived from ACPI `_BST` state bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatteryState {
    Unknown,
    Charging,
    Discharging,
    Full,
    NotCharging,
}

impl BatteryState {
    /// Decode ACPI battery state bits (`bit0` discharging, `bit1` charging,
    /// `bit2` critical) together with the present flag and rate sign.
    pub const fn from_acpi(present: bool, state: u32, rate_ma: i32) -> Self {
        if !present {
            return Self::Unknown;
        }
        if state & 0x1 != 0 {
            Self::Discharging
        } else if state & 0x2 != 0 {
            Self::Charging
        } else if rate_ma == 0 && state & 0x4 == 0 {
            Self::Full
        } else {
            Self::NotCharging
        }
    }

    /// Stable sysfs `POWER_SUPPLY_STATUS_*` style lowercase token.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Charging => "charging",
            Self::Discharging => "discharging",
            Self::Full => "full",
            Self::NotCharging => "not charging",
        }
    }

    /// Stable sysfs `POWER_SUPPLY_CAPACITY_LEVEL_*` token for low/critical.
    pub const fn capacity_level(self) -> &'static str {
        match self {
            Self::Full => "Full",
            Self::Charging | Self::Discharging | Self::NotCharging => "Normal",
            Self::Unknown => "Unknown",
        }
    }
}

/// ACPI battery information (`_BIF`/`_BIX` + `_BST`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatteryInfo {
    pub present: bool,
    pub designed_capacity_mah: u32,
    pub last_full_capacity_mah: u32,
    pub remaining_capacity_mah: u32,
    pub voltage_mv: u32,
    pub rate_ma: i32,
    pub state: BatteryState,
}

impl BatteryInfo {
    /// Create a battery record, deriving the state from the capacity/rate.
    pub const fn new(
        designed_capacity_mah: u32,
        last_full_capacity_mah: u32,
        remaining_capacity_mah: u32,
        voltage_mv: u32,
        rate_ma: i32,
        state_bits: u32,
    ) -> Self {
        Self {
            present: true,
            designed_capacity_mah,
            last_full_capacity_mah,
            remaining_capacity_mah,
            voltage_mv,
            rate_ma,
            state: BatteryState::from_acpi(true, state_bits, rate_ma),
        }
    }

    /// Absent battery placeholder.
    pub const fn absent() -> Self {
        Self {
            present: false,
            designed_capacity_mah: 0,
            last_full_capacity_mah: 0,
            remaining_capacity_mah: 0,
            voltage_mv: 0,
            rate_ma: 0,
            state: BatteryState::Unknown,
        }
    }

    /// Remaining capacity as a percentage of last-full capacity.
    pub fn percentage(&self) -> Option<u8> {
        if !self.present || self.last_full_capacity_mah == 0 {
            return None;
        }
        let percent =
            (u64::from(self.remaining_capacity_mah) * 100) / u64::from(self.last_full_capacity_mah);
        Some(percent.min(100) as u8)
    }

    /// Health percentage relative to the designed capacity.
    pub fn health_percentage(&self) -> Option<u8> {
        if !self.present || self.designed_capacity_mah == 0 {
            return None;
        }
        let percent =
            (u64::from(self.last_full_capacity_mah) * 100) / u64::from(self.designed_capacity_mah);
        Some(percent.min(100) as u8)
    }

    /// Whether userspace should treat the battery as critical (<= 5%).
    pub fn is_critical(&self) -> bool {
        self.percentage().is_some_and(|percent| percent <= 5)
    }

    /// Approximate time remaining in minutes at the current rate.
    pub fn minutes_remaining(&self) -> Option<u32> {
        if self.rate_ma == 0 || self.remaining_capacity_mah == 0 {
            return None;
        }
        let rate = self.rate_ma.unsigned_abs();
        let minutes = (u64::from(self.remaining_capacity_mah) * 60) / u64::from(rate);
        Some(minutes.min(u64::from(u32::MAX)) as u32)
    }
}

/// Mains adapter state (`AC`/`ACAD` power supply).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AcAdapter {
    pub online: bool,
}

impl AcAdapter {
    pub const fn new(online: bool) -> Self {
        Self { online }
    }

    /// Stable sysfs `POWER_SUPPLY_STATUS_*` value.
    pub const fn status(&self) -> &'static str {
        if self.online {
            "Charging"
        } else {
            "Discharging"
        }
    }
}

/// Backlight brightness state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Backlight {
    max_brightness: u32,
    brightness: u32,
    power_on: bool,
}

impl Backlight {
    /// Create a backlight with `max_brightness` steps (`1..`).
    pub const fn new(max_brightness: u32, brightness: u32) -> KernelResult<Self> {
        if max_brightness == 0 {
            return Err(KernelError::InvalidArgument);
        }
        let brightness = if brightness > max_brightness {
            max_brightness
        } else {
            brightness
        };
        Ok(Self {
            max_brightness,
            brightness,
            power_on: true,
        })
    }

    pub const fn max_brightness(&self) -> u32 {
        self.max_brightness
    }

    pub const fn brightness(&self) -> u32 {
        self.brightness
    }

    pub const fn power_on(&self) -> bool {
        self.power_on
    }

    /// Set brightness, clamping to `0..=max_brightness`.
    pub fn set_brightness(&mut self, brightness: u32) -> u32 {
        self.brightness = brightness.min(self.max_brightness);
        self.brightness
    }

    /// Set brightness from a percentage (`0..=100`).
    pub fn set_percent(&mut self, percent: u32) -> u32 {
        let percent = percent.min(100);
        let value = (u64::from(self.max_brightness) * u64::from(percent) / 100) as u32;
        self.brightness = value;
        self.brightness
    }

    /// Current brightness as a rounded percentage.
    pub fn percent(&self) -> u8 {
        let percent = (u64::from(self.brightness) * 100) / u64::from(self.max_brightness);
        percent.min(100) as u8
    }

    /// Toggle the panel power state (`bl_power` sysfs attribute).
    pub fn set_power(&mut self, on: bool) {
        self.power_on = on;
    }
}

/// Thermal zone severity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThermalLevel {
    Cold,
    Normal,
    Warm,
    Hot,
    Critical,
}

/// Thermal zone state published through `/sys/class/thermal` and hwmon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThermalZone {
    /// Current temperature in millidegrees Celsius.
    pub temperature_millic: i32,
    /// Passive/trip-hot threshold in millidegrees Celsius.
    pub trip_hot_millic: i32,
    /// Critical shutdown threshold in millidegrees Celsius.
    pub trip_critical_millic: i32,
}

impl ThermalZone {
    /// Build a thermal zone from millidegree Celsius readings.
    pub const fn new(
        temperature_millic: i32,
        trip_hot_millic: i32,
        trip_critical_millic: i32,
    ) -> Self {
        Self {
            temperature_millic,
            trip_hot_millic,
            trip_critical_millic,
        }
    }

    /// Convert a reading to tenths of a degree Celsius (hwmon `temp*_input`).
    pub const fn tenths_celsius(self) -> i32 {
        self.temperature_millic / 100
    }

    /// Classify the zone against its trips.
    pub const fn level(self) -> ThermalLevel {
        if self.trip_critical_millic != 0 && self.temperature_millic >= self.trip_critical_millic {
            ThermalLevel::Critical
        } else if self.trip_hot_millic != 0 && self.temperature_millic >= self.trip_hot_millic {
            ThermalLevel::Hot
        } else if self.trip_hot_millic != 0
            && self.temperature_millic >= self.trip_hot_millic - 15_000
        {
            ThermalLevel::Warm
        } else if self.temperature_millic < 0 {
            ThermalLevel::Cold
        } else {
            ThermalLevel::Normal
        }
    }

    /// Whether the critical trip has been reached.
    pub const fn is_critical(self) -> bool {
        matches!(self.level(), ThermalLevel::Critical)
    }
}

/// CPU frequency governors modeled as selection strategies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CpuGovernor {
    Performance,
    Powersave,
    Ondemand,
}

/// Available CPU frequencies in kHz (sorted ascending when built via [`Self::push`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuFreqTable {
    frequencies: [u32; 32],
    len: usize,
}

impl CpuFreqTable {
    pub const fn new() -> Self {
        Self {
            frequencies: [0; 32],
            len: 0,
        }
    }

    /// Insert a frequency, keeping the table sorted and rejecting duplicates.
    pub fn push(&mut self, khz: u32) -> KernelResult<()> {
        if khz == 0 {
            return Err(KernelError::InvalidArgument);
        }
        if self.len >= self.frequencies.len() {
            return Err(KernelError::NoMemory);
        }
        if self.frequencies[..self.len].contains(&khz) {
            return Ok(());
        }
        let mut position = self.len;
        while position > 0 && self.frequencies[position - 1] > khz {
            self.frequencies[position] = self.frequencies[position - 1];
            position -= 1;
        }
        self.frequencies[position] = khz;
        self.len += 1;
        Ok(())
    }

    /// Number of supported frequencies.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Whether the table is empty.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Supported frequencies in ascending order.
    pub fn frequencies(&self) -> &[u32] {
        &self.frequencies[..self.len]
    }

    /// Minimum supported frequency.
    pub fn min_khz(&self) -> Option<u32> {
        self.frequencies().first().copied()
    }

    /// Maximum supported frequency.
    pub fn max_khz(&self) -> Option<u32> {
        self.frequencies().last().copied()
    }

    /// Pick the best frequency for `target_khz` clamped to `min..=max`.
    pub fn select(
        &self,
        governor: CpuGovernor,
        target_khz: u32,
        min_khz: u32,
        max_khz: u32,
    ) -> Option<u32> {
        let min = min_khz.max(self.min_khz()?);
        let max = max_khz.min(self.max_khz()?);
        if min > max {
            return None;
        }
        let frequencies = self.frequencies();
        match governor {
            CpuGovernor::Performance => frequencies
                .iter()
                .copied()
                .rev()
                .find(|freq| *freq >= min && *freq <= max),
            CpuGovernor::Powersave => frequencies
                .iter()
                .copied()
                .find(|freq| *freq >= min && *freq <= max),
            CpuGovernor::Ondemand => {
                let target = target_khz.clamp(min, max);
                let mut best = None;
                let mut best_delta = u32::MAX;
                for &freq in frequencies {
                    if freq < min || freq > max {
                        continue;
                    }
                    let delta = freq.abs_diff(target);
                    if delta < best_delta {
                        best_delta = delta;
                        best = Some(freq);
                    }
                }
                best
            }
        }
    }
}

impl Default for CpuFreqTable {
    fn default() -> Self {
        Self::new()
    }
}

/// One C-state entry (latency in microseconds, power in milliwatts).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuIdleState {
    pub name: &'static str,
    pub latency_us: u32,
    pub power_mw: u32,
}

/// Standard x86 C-states exposed when firmware/A M L does not override them.
pub const DEFAULT_IDLE_STATES: [CpuIdleState; 2] = [
    CpuIdleState {
        name: "C1",
        latency_us: 0,
        power_mw: 500,
    },
    CpuIdleState {
        name: "C1E",
        latency_us: 10,
        power_mw: 200,
    },
];

/// Choose the deepest idle state whose exit latency fits the budget.
pub fn select_idle_state(states: &[CpuIdleState], max_latency_us: u32) -> Option<CpuIdleState> {
    let mut selected: Option<CpuIdleState> = None;
    for state in states {
        if state.latency_us > max_latency_us {
            continue;
        }
        if selected.is_none_or(|current| state.latency_us >= current.latency_us) {
            selected = Some(*state);
        }
    }
    selected
}

/// Laptop lid switch state decoded from ACPI `_LID`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LidState {
    Open,
    Closed,
    Unknown,
}

impl LidState {
    /// Decode the integer returned by `_LID` (bit 0 clear means closed).
    pub const fn from_acpi_lid(value: u64) -> Self {
        if value & 1 == 0 {
            Self::Closed
        } else {
            Self::Open
        }
    }

    /// Decode an EC lid register bit where 1 means open.
    pub const fn from_ec_byte(value: u8) -> Self {
        if value & 1 != 0 {
            Self::Open
        } else {
            Self::Closed
        }
    }

    /// Stable input switch token (`SW_LID`: 1 means closed).
    pub const fn switch_value(self) -> Option<u32> {
        match self {
            Self::Open => Some(0),
            Self::Closed => Some(1),
            Self::Unknown => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acpi::test_support::build_table;

    fn fadt_bytes(sci: u16, pm1a_evt: u32, pm1a_cnt: u32) -> alloc::vec::Vec<u8> {
        let mut body = alloc::vec![0u8; 240];
        body[10..12].copy_from_slice(&sci.to_le_bytes());
        body[12..16].copy_from_slice(&0x0b2u32.to_le_bytes());
        body[16] = 0xa1;
        body[17] = 0xa0;
        body[20..24].copy_from_slice(&pm1a_evt.to_le_bytes());
        body[24..28].copy_from_slice(&0u32.to_le_bytes());
        body[28..32].copy_from_slice(&pm1a_cnt.to_le_bytes());
        body[40..44].copy_from_slice(&0x0408u32.to_le_bytes());
        body[76..80].copy_from_slice(&1u32.to_le_bytes());
        build_table(crate::acpi::FADT_SIGNATURE, 6, &body)
    }

    #[test]
    fn parses_fadt_power_fields_and_x_blocks() {
        let bytes = fadt_bytes(9, 0x0400, 0x0404);
        let power = FadtPower::parse(&bytes).unwrap();
        assert_eq!(power.sci_interrupt, 9);
        assert_eq!(power.smi_command, 0x0b2);
        assert_eq!(power.acpi_enable, 0xa1);
        assert_eq!(power.acpi_disable, 0xa0);
        assert_eq!(power.pm1a_event_block, 0x0400);
        assert_eq!(power.pm1b_event_block, 0);
        assert_eq!(power.pm1a_control_block, 0x0404);
        assert_eq!(power.pm1b_control_block, 0);
        assert_eq!(power.pm_timer_block, 0x0408);
        assert!(power.has_acpi_enable());

        let mut body = alloc::vec![0u8; 240];
        body[96..104].copy_from_slice(&0x1_0000_0400u64.to_le_bytes());
        body[104..112].copy_from_slice(&0x1_0000_5000u64.to_le_bytes());
        body[112..116].copy_from_slice(&0x0600u32.to_le_bytes());
        body[120..124].copy_from_slice(&0x0604u32.to_le_bytes());
        body[132..136].copy_from_slice(&0x0608u32.to_le_bytes());
        let bytes = build_table(crate::acpi::FADT_SIGNATURE, 6, &body);
        let power = FadtPower::parse(&bytes).unwrap();
        assert_eq!(power.pm1a_event_block, 0x0600);
        assert_eq!(power.pm1a_control_block, 0x0604);
        assert_eq!(power.pm_timer_block, 0x0608);
    }

    struct FakePm {
        status: u16,
        enable: u16,
        writes: Vec<(u16, u16)>,
        reads: Vec<u16>,
    }

    impl PortIo for FakePm {
        fn inb(&mut self, _: u16) -> u8 {
            0
        }
        fn inw(&mut self, port: u16) -> u16 {
            self.reads.push(port);
            if port == 0x400 {
                self.status
            } else if port == 0x402 {
                self.enable
            } else {
                0
            }
        }
        fn inl(&mut self, _: u16) -> u32 {
            0
        }
        fn outb(&mut self, _: u16, _: u8) {}
        fn outw(&mut self, port: u16, value: u16) {
            if port == 0x400 {
                self.status &= !value;
            } else if port == 0x402 {
                self.enable = value;
            }
            self.writes.push((port, value));
        }
        fn outl(&mut self, _: u16, _: u32) {}
    }

    #[test]
    fn pm1_controller_decodes_and_clears_power_events() {
        let bytes = fadt_bytes(9, 0x0400, 0x0404);
        let power = FadtPower::parse(&bytes).unwrap();
        let io = FakePm {
            status: pm1_status::POWER_BUTTON | pm1_status::RTC | pm1_status::TIMER,
            enable: 0,
            writes: Vec::new(),
            reads: Vec::new(),
        };
        let mut controller = Pm1Controller::new(io, power).unwrap();
        assert!(!controller.sci_pending());
        controller.enable_power_events();
        let enable = controller.enable();
        assert_ne!(enable & pm1_enable::POWER_BUTTON, 0);
        assert_ne!(enable & pm1_enable::RTC, 0);
        assert!(controller.sci_pending());
        let event = controller.poll_events();
        assert!(event.power_button);
        assert!(event.rtc_alarm);
        assert!(event.timer);
        assert!(!event.sleep_button);
        assert_eq!(controller.io_mut_status(), 0);
    }

    impl Pm1Controller<FakePm> {
        fn io_mut_status(&mut self) -> u16 {
            self.status()
        }
    }

    #[test]
    fn pm1_rejects_invalid_event_port() {
        let mut power = FadtPower {
            sci_interrupt: 9,
            smi_command: 0,
            acpi_enable: 0,
            acpi_disable: 0,
            pm1a_event_block: 0x1_0000,
            pm1b_event_block: 0,
            pm1a_control_block: 0,
            pm1b_control_block: 0,
            pm_timer_block: 0,
            gpe0_block: 0,
            gpe1_block: 0,
            flags: 0,
            header: Fadt::parse(&fadt_bytes(9, 0x400, 0x404)).unwrap().header,
        };
        let io = FakePm {
            status: 0,
            enable: 0,
            writes: Vec::new(),
            reads: Vec::new(),
        };
        assert_eq!(
            Pm1Controller::new(io, power).err(),
            Some(KernelError::InvalidArgument)
        );
        power.pm1a_event_block = 0;
        let io = FakePm {
            status: 0,
            enable: 0,
            writes: Vec::new(),
            reads: Vec::new(),
        };
        assert_eq!(
            Pm1Controller::new(io, power).err(),
            Some(KernelError::InvalidArgument)
        );
    }

    #[test]
    fn battery_percentage_health_and_state() {
        let battery = BatteryInfo::new(5000, 4800, 2400, 12000, 1000, 0x1);
        assert_eq!(battery.percentage(), Some(50));
        assert_eq!(battery.health_percentage(), Some(96));
        assert_eq!(battery.state, BatteryState::Discharging);
        assert_eq!(battery.state.as_str(), "discharging");
        assert_eq!(battery.minutes_remaining(), Some(144));
        assert!(!battery.is_critical());

        let charging = BatteryInfo::new(5000, 4800, 4810, 12000, 1000, 0x2);
        assert_eq!(charging.percentage(), Some(100));
        assert_eq!(charging.state, BatteryState::Charging);
        assert_eq!(BatteryState::from_acpi(true, 0, 0), BatteryState::Full);
        assert_eq!(
            BatteryState::from_acpi(true, 0, -500),
            BatteryState::NotCharging
        );
        let absent = BatteryInfo::absent();
        assert_eq!(absent.percentage(), None);
        assert_eq!(absent.state, BatteryState::Unknown);
        assert!(BatteryInfo::new(5000, 5000, 100, 12000, 0, 0).is_critical());
        assert!(AcAdapter::new(true).status() == "Charging");
    }

    #[test]
    fn backlight_scaling_and_clamping() {
        let mut backlight = Backlight::new(100, 30).unwrap();
        assert_eq!(backlight.percent(), 30);
        assert_eq!(backlight.set_brightness(250), 100);
        assert_eq!(backlight.percent(), 100);
        assert_eq!(backlight.set_percent(50), 50);
        assert_eq!(backlight.set_percent(150), 100);
        backlight.set_power(false);
        assert!(!backlight.power_on());
        assert_eq!(
            Backlight::new(0, 1).err(),
            Some(KernelError::InvalidArgument)
        );
        assert_eq!(Backlight::new(10, 99).unwrap().brightness(), 10);
    }

    #[test]
    fn thermal_zone_levels_and_idle_selection() {
        let zone = ThermalZone::new(45_000, 75_000, 100_000);
        assert_eq!(zone.level(), ThermalLevel::Normal);
        assert_eq!(zone.tenths_celsius(), 450);
        assert_eq!(
            ThermalZone::new(80_000, 75_000, 100_000).level(),
            ThermalLevel::Hot
        );
        assert_eq!(
            ThermalZone::new(100_000, 75_000, 100_000).level(),
            ThermalLevel::Critical
        );
        assert!(ThermalZone::new(101_000, 75_000, 100_000).is_critical());
        assert_eq!(
            ThermalZone::new(65_000, 75_000, 100_000).level(),
            ThermalLevel::Warm
        );
        assert_eq!(
            ThermalZone::new(-5_000, 75_000, 100_000).level(),
            ThermalLevel::Cold
        );

        let deep = select_idle_state(&DEFAULT_IDLE_STATES, 100).unwrap();
        assert_eq!(deep.name, "C1E");
        let shallow = select_idle_state(&DEFAULT_IDLE_STATES, 5).unwrap();
        assert_eq!(shallow.name, "C1");
        assert!(select_idle_state(&[], 10).is_none());
    }

    #[test]
    fn cpufreq_table_selection_per_governor() {
        let mut table = CpuFreqTable::new();
        for khz in [2_400_000, 800_000, 1_600_000, 1_200_000] {
            table.push(khz).unwrap();
        }
        assert_eq!(
            table.frequencies(),
            &[800_000, 1_200_000, 1_600_000, 2_400_000]
        );
        assert_eq!(table.len(), 4);
        assert_eq!(table.min_khz(), Some(800_000));
        assert_eq!(table.max_khz(), Some(2_400_000));
        assert_eq!(
            table.select(CpuGovernor::Performance, 0, 800_000, 1_800_000),
            Some(1_600_000)
        );
        assert_eq!(
            table.select(CpuGovernor::Powersave, 0, 1_000_000, 2_400_000),
            Some(1_200_000)
        );
        assert_eq!(
            table.select(CpuGovernor::Ondemand, 1_500_000, 800_000, 2_400_000),
            Some(1_600_000)
        );
        assert_eq!(
            table.select(CpuGovernor::Ondemand, 2_000_000, 800_000, 2_400_000),
            Some(1_600_000)
        );
        assert_eq!(
            table.select(CpuGovernor::Performance, 0, 3_000_000, 4_000_000),
            None
        );
        let mut small = CpuFreqTable::new();
        small.push(0).unwrap_err();
        assert!(small.is_empty());
    }

    #[test]
    fn lid_state_decodes_acpi_and_ec_bits() {
        assert_eq!(LidState::from_acpi_lid(0), LidState::Closed);
        assert_eq!(LidState::from_acpi_lid(1), LidState::Open);
        assert_eq!(LidState::from_ec_byte(0x80), LidState::Closed);
        assert_eq!(LidState::from_ec_byte(0x81), LidState::Open);
        assert_eq!(LidState::Open.switch_value(), Some(0));
        assert_eq!(LidState::Closed.switch_value(), Some(1));
        assert_eq!(LidState::Unknown.switch_value(), None);
    }
}
