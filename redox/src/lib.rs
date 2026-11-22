use std::time::SystemTime;

use drv_i18n::Fail;
use lenpwr_core::aml::{self, Value};
use lenpwr_core::keeper::Bridge;
use lenpwr_core::{ecmb, vpc};
use vigor::{ChargeMode, Moment, Reading};

pub type BoxError = Box<dyn std::error::Error>;

pub const LOCALES: [(&str, &str); 2] = [("ru", include_str!("../../locales/ru.ftl")), ("en", include_str!("../../locales/en.ftl"))];
const PAYLOAD: usize = aml::MAX_TEXT;

pub fn catalog() -> drv_i18n::Catalog {
    drv_i18n::Catalog::new(&LOCALES)
}

pub fn evaluate(symbol: &str, arguments: &str) -> Result<Value, BoxError> {
    let failed = |detail: String| Fail::new("power-acpi-failed").arg("symbol", symbol).arg("detail", detail);
    let path = format!("/scheme/acpi/symbols/{symbol}");
    let handle = libredox::Fd::open(&path, libredox::flag::O_RDWR | libredox::flag::O_CLOEXEC, 0).map_err(|e| failed(e.to_string()))?;
    let mut payload = vec![b' '; PAYLOAD];
    payload[..arguments.len()].copy_from_slice(arguments.as_bytes());
    let length = handle.call_rw(&mut payload, syscall::CallFlags::empty(), &[]).map_err(|e| failed(e.to_string()))?;
    let text = std::str::from_utf8(payload.get(..length).unwrap_or_default()).map_err(|e| failed(e.to_string()))?;
    Ok(aml::parse(text).ok_or_else(|| failed(drv_i18n::printable(text.get(..64).unwrap_or(text))))?)
}

pub struct Window {
    base: *const u8,
}

impl Window {
    pub fn map() -> Result<Window, BoxError> {
        let protection = common::Prot { read: true, write: false };
        let pointer = unsafe { common::physmap(ecmb::BASE, ecmb::SIZE, protection, common::MemoryType::Uncacheable) }
            .map_err(|e| Fail::new("power-map-failed").arg("address", format!("{:#x}", ecmb::BASE)).arg("detail", e))?;
        Ok(Window { base: pointer.cast() })
    }

    pub fn snapshot(&self) -> [u8; ecmb::SIZE] {
        let mut copy = [0u8; ecmb::SIZE];
        for (at, byte) in copy.iter_mut().enumerate() {
            *byte = unsafe { std::ptr::read_volatile(self.base.add(at)) };
        }
        copy
    }
}

pub struct Acpi {
    window: Window,
}

impl Acpi {
    pub fn new(window: Window) -> Acpi {
        Acpi { window }
    }

    fn modes(&self) -> Option<vpc::Modes> {
        let method = format!("{}.{}", vpc::DEVICE, vpc::READ_MODES);
        evaluate(&method, "[]").ok()?.integer().map(vpc::modes)
    }
}

impl Bridge for Acpi {
    fn read(&mut self, time: u64) -> Option<Reading> {
        let mut reading = ecmb::reading(&self.window.snapshot(), time)?;
        reading.mode = self.modes().map(vpc::mode);
        Some(reading)
    }

    fn set(&mut self, mode: ChargeMode) -> Result<(), String> {
        let now = self.modes().ok_or_else(|| vpc::READ_MODES.to_string())?;
        let method = format!("{}.{}", vpc::DEVICE, vpc::SET_MODE);
        for command in vpc::commands(now, mode).into_iter().filter(|command| vpc::safe(*command)) {
            evaluate(&method, &format!("[Integer({command})]")).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

pub fn utc(at: SystemTime) -> Moment {
    let seconds = at.duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_secs());
    Moment { day: u32::try_from(seconds / 86_400).unwrap_or(u32::MAX), minute: ((seconds % 86_400) / 60) as u32 }
}
