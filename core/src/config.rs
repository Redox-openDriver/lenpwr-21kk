use std::path::Path;
use std::string::String;

use drv_i18n::Fail;
use serde::Deserialize;
use vigor::{Plan, Policy};

pub const SYSTEM: &str = "/etc/lenpwr/power.toml";
const LIMIT: u64 = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PolicyName {
    #[default]
    Off,
    Always,
    Smart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct Charging {
    pub policy: PolicyName,
    pub margin: u32,
    pub topping: u32,
    pub before_sleep: u32,
}

impl Default for Charging {
    fn default() -> Self {
        let plan = Plan::default();
        Charging { policy: PolicyName::Off, margin: plan.margin, topping: plan.topping, before_sleep: 12 }
    }
}

impl Charging {
    pub fn plan(&self) -> Plan {
        let policy = match self.policy {
            PolicyName::Off => Policy::Off,
            PolicyName::Always => Policy::Always,
            PolicyName::Smart => Policy::Smart,
        };
        Plan { policy, margin: self.margin, topping: self.topping, ..Plan::default() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct Notices {
    pub low: u32,
    pub critical: u32,
    pub held: bool,
    pub full: bool,
    pub weak: bool,
}

impl Default for Notices {
    fn default() -> Self {
        Notices { low: 0, critical: 0, held: true, full: false, weak: true }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub charging: Charging,
    pub notices: Notices,
}

pub fn parse(text: &str) -> Result<Settings, Fail> {
    toml::from_str(text).map_err(|e| Fail::new("power-bad-settings").arg("detail", e.message()).num("line", line_of(text, e.span())))
}

fn line_of(text: &str, span: Option<std::ops::Range<usize>>) -> usize {
    span.map_or(0, |span| text[..span.start.min(text.len())].lines().count().max(1))
}

pub fn load(path: &Path) -> Result<Option<Settings>, Fail> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Fail::new("power-settings-unreadable").arg("file", path.display()).arg("detail", e)),
    };
    let mut text = String::new();
    std::io::Read::read_to_string(&mut std::io::Read::take(file, LIMIT), &mut text)
        .map_err(|e| Fail::new("power-settings-unreadable").arg("file", path.display()).arg("detail", e))?;
    parse(&text).map(Some)
}

pub fn stamp(path: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).and_then(|meta| meta.modified()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_is_off_or_quiet_by_default_and_mistakes_name_their_line() {
        let settings = parse("").unwrap();
        assert_eq!(settings.charging.plan().policy, Policy::Off);
        assert_eq!((settings.notices.low, settings.notices.held, settings.notices.weak, settings.notices.full), (0, true, true, false));
        let smart = parse("[charging]\npolicy = \"smart\"\nmargin = 45\n").unwrap();
        assert_eq!((smart.charging.plan().policy, smart.charging.plan().margin, smart.charging.plan().topping), (Policy::Smart, 45, 60));
        assert_eq!((smart.charging.before_sleep, parse("[charging]\nbefore-sleep = 0\n").unwrap().charging.before_sleep), (12, 0));
        assert!(parse("[charging]\npolicy = \"sometimes\"\n").is_err());
        let wrong = parse("[notices]\nlow = 20\nloud = true\n").unwrap_err();
        assert_eq!(wrong.0.key, "power-bad-settings");
        let example = parse(include_str!("../../config/power.toml")).unwrap();
        assert_eq!((example.charging.plan().policy, example.notices.low, example.notices.critical), (Policy::Smart, 20, 5));
    }
}
