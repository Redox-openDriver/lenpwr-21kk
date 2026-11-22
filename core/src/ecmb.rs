use vigor::{Reading, Status};

pub const BASE: usize = 0xFE80_2000;
pub const SIZE: usize = 0x200;

const POWER: usize = 0x02;
const ADAPTER: u8 = 1 << 5;
const STATUS: usize = 0x08;
const PRESENT: u8 = 1 << 0;
const CHARGING: u8 = 1 << 1;
const DISCHARGING: u8 = 1 << 2;
const READY: u8 = 1 << 3;
const FULL: u8 = 1 << 5;
const BLOCK: usize = 0x80;
const REMAINING: usize = 0x00;
const LAST_FULL: usize = 0x02;
const CURRENT: usize = 0x06;
const VOLTAGE: usize = 0x08;
const MODE: usize = 0x0A;
const TENS_OF_MILLIWATT_HOURS: u16 = 1 << 15;
const DESIGN: usize = 0x10;
const DESIGN_VOLTAGE: usize = 0x12;
const CYCLES: usize = 0x1E;

fn word(window: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*window.get(at)?, *window.get(at + 1)?]))
}

pub fn adapter(window: &[u8]) -> Option<bool> {
    window.get(POWER).map(|bits| bits & ADAPTER != 0)
}

pub fn reading(window: &[u8], time: u64) -> Option<Reading> {
    let status = *window.get(STATUS)?;
    if status & PRESENT == 0 || status & READY == 0 {
        return None;
    }
    let block = window.get(BLOCK..)?;
    let tens = word(block, MODE)? & TENS_OF_MILLIWATT_HOURS != 0;
    let volts = u32::from(word(block, VOLTAGE)?);
    let design_volts = u32::from(word(block, DESIGN_VOLTAGE)?);
    let capacity = |raw: u16| if tens { u32::from(raw) * 10 } else { u32::from(raw) * design_volts / 1000 };
    let energy = capacity(word(block, REMAINING)?);
    let full = capacity(word(block, LAST_FULL)?);
    let design = capacity(word(block, DESIGN)?);
    let current = i64::from(word(block, CURRENT)? as i16);
    let power = i32::try_from(current * i64::from(volts) / 1000).ok();
    let online = adapter(window);
    let status = if status & CHARGING != 0 && status & FULL == 0 {
        Status::Charging
    } else if status & DISCHARGING != 0 {
        Status::Discharging
    } else if status & FULL != 0 {
        Status::Full
    } else if online == Some(true) {
        Status::NotCharging
    } else {
        Status::Unknown
    };
    let cycles = word(block, CYCLES).map(u32::from).filter(|cycles| *cycles > 0);
    Some(Reading { time, energy, full, design, power, voltage: Some(volts), status, cycles, adapter: online, mode: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(status: u8, power: u8, current: i16, remaining: u16) -> [u8; SIZE] {
        let mut window = [0u8; SIZE];
        window[POWER] = power;
        window[STATUS] = status;
        let mut put = |at: usize, value: u16| window[BLOCK + at..BLOCK + at + 2].copy_from_slice(&value.to_le_bytes());
        put(REMAINING, remaining);
        put(LAST_FULL, 3978);
        put(CURRENT, current as u16);
        put(VOLTAGE, 12_273);
        put(MODE, TENS_OF_MILLIWATT_HOURS);
        put(DESIGN, 4500);
        put(DESIGN_VOLTAGE, 11_520);
        put(CYCLES, 285);
        window
    }

    #[test]
    fn the_ec_window_reads_as_linux_reports_this_battery() {
        let held = reading(&window(PRESENT | READY, ADAPTER, 0, 3156), 1).unwrap();
        assert_eq!((held.energy, held.full, held.design, held.cycles), (31_560, 39_780, 45_000, Some(285)));
        assert_eq!((held.status, held.adapter, held.power, held.voltage), (Status::NotCharging, Some(true), Some(0), Some(12_273)));
        let draining = reading(&window(PRESENT | READY | DISCHARGING, 0, -530, 3000), 2).unwrap();
        assert_eq!((draining.status, draining.power, draining.adapter), (Status::Discharging, Some(-6504), Some(false)));
        let charging = reading(&window(PRESENT | READY | CHARGING, ADAPTER, 2000, 3000), 3).unwrap();
        assert_eq!((charging.status, charging.power), (Status::Charging, Some(24_546)));
        assert_eq!(reading(&window(PRESENT | READY | CHARGING | FULL, ADAPTER, 0, 3978), 4).unwrap().status, Status::Full);
        assert!(reading(&window(READY, 0, 0, 0), 5).is_none());
        assert!(reading(&window(PRESENT, 0, 0, 0), 6).is_none());
        assert!(reading(&[PRESENT | READY; 4], 7).is_none());
        let mut milliamps = window(PRESENT | READY, ADAPTER, 0, 2000);
        milliamps[BLOCK + MODE..BLOCK + MODE + 2].copy_from_slice(&0u16.to_le_bytes());
        assert_eq!(reading(&milliamps, 8).unwrap().energy, 23_040);
    }
}
