use alloc::string::String;

use vigor::{Reading, Status};

use crate::aml::Value;

const UNKNOWN: u64 = 0xFFFF_FFFF;
const DISCHARGING: u64 = 1;
const CHARGING: u64 = 2;
const LIMITING: u64 = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    pub milliamps: bool,
    pub design: u32,
    pub full: u32,
    pub voltage: u32,
    pub cycles: Option<u32>,
    pub model: String,
    pub kind: String,
    pub maker: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct State {
    pub flags: u64,
    pub rate: Option<u32>,
    pub remaining: Option<u32>,
    pub voltage: Option<u32>,
}

fn known(value: Option<u64>) -> Option<u32> {
    value.filter(|value| *value != UNKNOWN).and_then(|value| u32::try_from(value).ok())
}

fn integer(items: &[Value], at: usize) -> Option<u64> {
    items.get(at)?.integer()
}

fn text(items: &[Value], at: usize) -> String {
    items.get(at).and_then(Value::text).map(String::from).unwrap_or_default()
}

pub fn bix(value: &Value) -> Option<Info> {
    let items = value.items()?;
    if items.len() < 20 {
        return None;
    }
    Some(Info {
        milliamps: integer(items, 1)? == 1,
        design: known(integer(items, 2))?,
        full: known(integer(items, 3))?,
        voltage: known(integer(items, 5)).unwrap_or(0),
        cycles: known(integer(items, 8)).filter(|cycles| *cycles > 0),
        model: text(items, 16),
        kind: text(items, 18),
        maker: text(items, 19),
    })
}

pub fn bif(value: &Value) -> Option<Info> {
    let items = value.items()?;
    if items.len() < 13 {
        return None;
    }
    Some(Info {
        milliamps: integer(items, 0)? == 1,
        design: known(integer(items, 1))?,
        full: known(integer(items, 2))?,
        voltage: known(integer(items, 4)).unwrap_or(0),
        cycles: None,
        model: text(items, 9),
        kind: text(items, 11),
        maker: text(items, 12),
    })
}

pub fn bst(value: &Value) -> Option<State> {
    let items = value.items()?;
    if items.len() < 4 {
        return None;
    }
    Some(State { flags: integer(items, 0)?, rate: known(integer(items, 1)), remaining: known(integer(items, 2)), voltage: known(integer(items, 3)) })
}

pub fn psr(value: &Value) -> Option<bool> {
    value.integer().map(|online| online != 0)
}

fn milliwatts(amount: u32, info: &Info, volts: u32) -> u32 {
    if info.milliamps { u32::try_from(u64::from(amount) * u64::from(volts) / 1000).unwrap_or(u32::MAX) } else { amount }
}

pub fn reading(info: &Info, state: &State, adapter: Option<bool>, time: u64) -> Option<Reading> {
    let volts = if info.voltage > 0 { info.voltage } else { state.voltage.unwrap_or(0) };
    if info.milliamps && volts == 0 {
        return None;
    }
    let energy = milliwatts(state.remaining?, info, volts);
    let full = milliwatts(info.full, info, volts);
    let status = if state.flags & CHARGING != 0 {
        Status::Charging
    } else if state.flags & DISCHARGING != 0 {
        Status::Discharging
    } else if state.flags & LIMITING != 0 || (adapter == Some(true) && energy < full) {
        Status::NotCharging
    } else if adapter == Some(true) {
        Status::Full
    } else {
        Status::Unknown
    };
    let power = state.rate.map(|rate| {
        let rate = i32::try_from(milliwatts(rate, info, volts)).unwrap_or(i32::MAX);
        if status == Status::Discharging { -rate } else { rate }
    });
    Some(Reading {
        time,
        energy,
        full,
        design: milliwatts(info.design, info, volts),
        power,
        voltage: state.voltage,
        status,
        cycles: info.cycles,
        adapter,
        mode: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aml::parse;

    const BIX: &str = "Package(contents:[Integer(1), Integer(0), Integer(45000), Integer(39780), Integer(1), Integer(11520), Integer(2765), Integer(1000), Integer(285), Integer(100000), Integer(0xFFFFFFFF), Integer(0xFFFFFFFF), Integer(1000), Integer(1000), Integer(100), Integer(100), String(\"L22D3PE0\"), String(\"1234\"), String(\"LiP\"), String(\"Sunwoda\"), Integer(1)])";

    #[test]
    fn a_battery_in_milliwatt_hours_reads_as_vigor_wants_it() {
        let info = bix(&parse(BIX).unwrap()).unwrap();
        assert_eq!((info.milliamps, info.design, info.full, info.voltage, info.cycles), (false, 45_000, 39_780, 11_520, Some(285)));
        assert_eq!((info.model.as_str(), info.kind.as_str(), info.maker.as_str()), ("L22D3PE0", "LiP", "Sunwoda"));
        let draining = bst(&parse("Package(contents:[Integer(1), Integer(6500), Integer(31560), Integer(12273)])").unwrap()).unwrap();
        let reading = reading(&info, &draining, psr(&parse("Integer(0)").unwrap()), 5).unwrap();
        assert_eq!(
            (reading.status, reading.power, reading.energy, reading.full, reading.adapter),
            (Status::Discharging, Some(-6500), 31_560, 39_780, Some(false))
        );
        let held = bst(&parse("Package(contents:[Integer(0), Integer(0), Integer(31560), Integer(12273)])").unwrap()).unwrap();
        assert_eq!(super::reading(&info, &held, Some(true), 6).unwrap().status, Status::NotCharging);
        let topped = State { flags: 0, rate: Some(0), remaining: Some(39_780), voltage: Some(12_900) };
        assert_eq!(super::reading(&info, &topped, Some(true), 7).unwrap().status, Status::Full);
        let limited = State { flags: LIMITING, ..topped };
        assert_eq!(super::reading(&info, &limited, Some(true), 8).unwrap().status, Status::NotCharging);
    }

    #[test]
    fn milliamp_batteries_turn_into_milliwatts_and_unknowns_stay_unknown() {
        let legacy = "Package(contents:[Integer(1), Integer(4000), Integer(3500), Integer(1), Integer(11400), Integer(200), Integer(100), Integer(10), Integer(10), String(\"M\"), String(\"S\"), String(\"Li\"), String(\"O\")])";
        let info = bif(&parse(legacy).unwrap()).unwrap();
        let state = bst(&parse("Package(contents:[Integer(2), Integer(0xFFFFFFFF), Integer(2000), Integer(12000)])").unwrap()).unwrap();
        let reading = reading(&info, &state, Some(true), 1).unwrap();
        assert_eq!((reading.energy, reading.full, reading.design, reading.power, reading.status), (22_800, 39_900, 45_600, None, Status::Charging));
        assert!(bix(&parse("Package(contents:[Integer(1)])").unwrap()).is_none());
        assert!(bst(&parse("Integer(3)").unwrap()).is_none());
        let unknown = State { flags: 1, rate: None, remaining: None, voltage: None };
        assert!(super::reading(&info, &unknown, None, 2).is_none());
    }
}
