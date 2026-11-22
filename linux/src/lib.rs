use std::io;
use std::path::{Path, PathBuf};

use vigor::{ChargeMode, Moment, Reading, Status};

pub const LOCALES: [(&str, &str); 2] = [("ru", include_str!("../../locales/ru.ftl")), ("en", include_str!("../../locales/en.ftl"))];
pub const POWER_SUPPLY: &str = "/sys/class/power_supply";
pub const PLATFORM_PROFILE: &str = "/sys/firmware/acpi/platform_profile";

pub fn catalog() -> drv_i18n::Catalog {
    drv_i18n::Catalog::new(&LOCALES)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Supplies {
    pub battery: Option<PathBuf>,
    pub adapters: Vec<PathBuf>,
    pub usb: Vec<PathBuf>,
}

fn text(path: &Path, name: &str) -> Option<String> {
    std::fs::read_to_string(path.join(name)).ok().map(|value| value.trim().to_string())
}

fn number(path: &Path, name: &str) -> Option<u64> {
    text(path, name)?.parse().ok()
}

pub fn find(root: &Path) -> io::Result<Supplies> {
    let mut supplies = Supplies::default();
    let mut entries: Vec<PathBuf> = std::fs::read_dir(root)?.filter_map(|entry| entry.ok().map(|entry| entry.path())).collect();
    entries.sort();
    for path in entries {
        match text(&path, "type").as_deref() {
            Some("Battery") if text(&path, "scope").as_deref() != Some("Device") && supplies.battery.is_none() => supplies.battery = Some(path),
            Some("Mains") => supplies.adapters.push(path),
            Some("USB") => supplies.usb.push(path),
            _ => {}
        }
    }
    Ok(supplies)
}

pub fn status(word: &str) -> Status {
    match word {
        "Charging" => Status::Charging,
        "Discharging" => Status::Discharging,
        "Not charging" => Status::NotCharging,
        "Full" => Status::Full,
        _ => Status::Unknown,
    }
}

pub fn mode(word: &str) -> Option<ChargeMode> {
    match word {
        "Standard" => Some(ChargeMode::Standard),
        "Long_Life" => Some(ChargeMode::LongLife),
        "Fast" => Some(ChargeMode::Fast),
        _ => None,
    }
}

pub fn modes(line: &str) -> (Option<ChargeMode>, Vec<ChargeMode>) {
    let mut current = None;
    let mut offered = Vec::new();
    for word in line.split_whitespace() {
        let bare = word.trim_start_matches('[').trim_end_matches(']');
        if let Some(found) = mode(bare) {
            offered.push(found);
            if word.starts_with('[') {
                current = Some(found);
            }
        }
    }
    (current, offered)
}

fn milli(value: u64) -> u32 {
    u32::try_from(value / 1000).unwrap_or(u32::MAX)
}

pub fn reading(supplies: &Supplies, time: u64) -> Option<Reading> {
    let battery = supplies.battery.as_deref()?;
    let voltage = number(battery, "voltage_now");
    let design_voltage = number(battery, "voltage_min_design").or(voltage);
    let energy = |name: &str, charge: &str| {
        number(battery, name).map(milli).or_else(|| Some(milli(number(battery, charge)?.saturating_mul(design_voltage?) / 1_000_000)))
    };
    let status = status(&text(battery, "status").unwrap_or_default());
    let watts = number(battery, "power_now").or_else(|| Some(number(battery, "current_now")?.saturating_mul(voltage?) / 1_000_000));
    let power = watts.map(milli).map(|milli| {
        let milli = i32::try_from(milli).unwrap_or(i32::MAX);
        if status == Status::Discharging { -milli } else { milli }
    });
    let online: Vec<Option<u64>> = supplies.adapters.iter().map(|adapter| number(adapter, "online")).collect();
    let adapter = if online.contains(&Some(1)) {
        Some(true)
    } else if !online.is_empty() && online.iter().all(Option::is_some) {
        Some(false)
    } else {
        None
    };
    Some(Reading {
        time,
        energy: energy("energy_now", "charge_now")?,
        full: energy("energy_full", "charge_full")?,
        design: energy("energy_full_design", "charge_full_design").unwrap_or(0),
        power,
        voltage: voltage.map(milli),
        status,
        cycles: number(battery, "cycle_count").filter(|cycles| *cycles > 0).and_then(|cycles| u32::try_from(cycles).ok()),
        adapter,
        mode: text(battery, "charge_types").and_then(|line| modes(&line).0),
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Charger {
    pub kind: String,
    pub watts: Option<f32>,
}

pub fn chargers(supplies: &Supplies) -> Vec<Charger> {
    supplies
        .usb
        .iter()
        .filter(|port| number(port, "online") == Some(1) && text(port, "status").as_deref() == Some("Charging"))
        .map(|port| {
            let kind = text(port, "usb_type").unwrap_or_default();
            let kind = kind.split_whitespace().find_map(|word| word.strip_prefix('[')?.strip_suffix(']')).unwrap_or("USB").to_string();
            let watts = match (number(port, "voltage_now"), number(port, "current_now")) {
                (Some(volts), Some(amps)) if volts > 0 && amps > 0 => Some(volts as f32 * amps as f32 / 1e12),
                _ => None,
            };
            Charger { kind, watts }
        })
        .collect()
}

pub fn set_mode(supplies: &Supplies, mode: ChargeMode) -> io::Result<()> {
    let battery = supplies.battery.as_deref().ok_or(io::ErrorKind::NotFound)?;
    let offered = text(battery, "charge_types").map(|line| modes(&line).1).unwrap_or_default();
    if !offered.contains(&mode) {
        let words: Vec<&str> = offered.iter().map(|offered| lenpwr_core::keeper::word(*offered)).collect();
        return Err(io::Error::new(io::ErrorKind::Unsupported, format!("this battery offers {}", words.join(" "))));
    }
    std::fs::write(battery.join("charge_types"), lenpwr_core::keeper::word(mode))
}

pub fn local(at: std::time::SystemTime) -> Moment {
    let seconds = at.duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_secs());
    let stamp = libc::time_t::try_from(seconds).unwrap_or(libc::time_t::MAX);
    let mut parts: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        tzset();
        libc::localtime_r(&stamp, &mut parts)
    };
    let local = u64::try_from(i64::try_from(seconds).unwrap_or(i64::MAX).saturating_add(parts.tm_gmtoff)).unwrap_or(0);
    Moment { day: u32::try_from(local / 86_400).unwrap_or(u32::MAX), minute: ((local % 86_400) / 60) as u32 }
}

unsafe extern "C" {
    fn tzset();
}

pub fn profile() -> Option<String> {
    std::fs::read_to_string(PLATFORM_PROFILE).ok().map(|value| value.trim().to_string())
}

pub fn now() -> u64 {
    let mut at = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut at) };
    u64::try_from(at.tv_sec).unwrap_or(0).saturating_mul(1_000_000).saturating_add(u64::try_from(at.tv_nsec).unwrap_or(0) / 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn supply(root: &Path, name: &str, files: &[(&str, &str)]) {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        for (file, value) in files {
            std::fs::write(dir.join(file), format!("{value}\n")).unwrap();
        }
    }

    #[test]
    fn this_laptops_supplies_read_as_one_reading_in_millis() {
        let root = std::env::temp_dir().join(format!("lenpwr-sysfs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        supply(
            &root,
            "BAT0",
            &[
                ("type", "Battery"),
                ("status", "Not charging"),
                ("energy_now", "31560000"),
                ("energy_full", "39780000"),
                ("energy_full_design", "45000000"),
                ("power_now", "0"),
                ("voltage_now", "12273000"),
                ("voltage_min_design", "11520000"),
                ("cycle_count", "285"),
                ("charge_types", "Fast Standard [Long_Life]"),
            ],
        );
        supply(&root, "ADP1", &[("type", "Mains"), ("online", "1")]);
        supply(
            &root,
            "ucsi-source-psy-USBC000:002",
            &[("type", "USB"), ("online", "1"), ("status", "Charging"), ("usb_type", "C [PD] PD_PPS"), ("voltage_now", "0"), ("current_now", "3000000")],
        );
        supply(&root, "hidpp_battery_0", &[("type", "Battery"), ("scope", "Device"), ("energy_now", "1")]);
        let supplies = find(&root).unwrap();
        assert_eq!(supplies.battery, Some(root.join("BAT0")));
        let reading = reading(&supplies, 7).unwrap();
        assert_eq!((reading.energy, reading.full, reading.design, reading.voltage), (31_560, 39_780, 45_000, Some(12_273)));
        assert_eq!(
            (reading.status, reading.power, reading.cycles, reading.adapter, reading.mode),
            (Status::NotCharging, Some(0), Some(285), Some(true), Some(ChargeMode::LongLife))
        );
        assert_eq!(chargers(&supplies), [Charger { kind: "PD".to_string(), watts: None }]);
        supply(&root, "BAT0", &[("status", "Discharging"), ("power_now", "6500000"), ("energy_now", "")]);
        std::fs::remove_file(root.join("BAT0/energy_now")).unwrap();
        supply(&root, "BAT0", &[("charge_now", "2000000")]);
        let draining = super::reading(&supplies, 8).unwrap();
        assert_eq!((draining.power, draining.energy), (Some(-6_500), 23_040));
        std::fs::remove_file(root.join("ADP1/online")).unwrap();
        assert_eq!(super::reading(&supplies, 9).unwrap().adapter, None, "an adapter that cannot be read is unknown, not unplugged");
        assert!(set_mode(&supplies, ChargeMode::Standard).is_ok());
        supply(&root, "BAT0", &[("charge_types", "Fast [Standard]")]);
        let refused = set_mode(&supplies, ChargeMode::LongLife).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::Unsupported);
        assert_eq!(std::fs::read_to_string(root.join("BAT0/charge_types")).unwrap(), "Fast [Standard]\n");
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(
            modes("Fast [Standard] Long_Life Trickle"),
            (Some(ChargeMode::Standard), vec![ChargeMode::Fast, ChargeMode::Standard, ChargeMode::LongLife])
        );
        assert_eq!(status("Not charging"), Status::NotCharging);
        let noon = std::time::UNIX_EPOCH + std::time::Duration::from_secs(20_416 * 86_400 + 12 * 3600);
        assert_eq!(local(noon).day.abs_diff(20_416), 0);
    }
}
