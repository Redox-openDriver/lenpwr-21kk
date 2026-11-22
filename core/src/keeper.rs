use std::collections::BTreeSet;
use std::format;
use std::path::{Path, PathBuf};
use std::string::String;

use drv_i18n::{Msg, as_msg};
use vigor::{Alerts, ChargeMode, Decision, Estimate, Moment, Notice, Plan, Policy, Reading, Reason, Sample, Session, Watch, decide};

use crate::config::{self, Settings};
use crate::state;

pub const STATE: &str = "/var/lib/lenpwr";
pub const RUN: &str = "/run/lenpwr";
pub const FULL_ONCE: &str = "/run/lenpwr/full-once";

pub trait Bridge {
    fn read(&mut self, time: u64) -> Option<Reading>;
    fn set(&mut self, mode: ChargeMode) -> Result<(), String>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clock {
    pub time: u64,
    pub local: Moment,
}

pub fn word(mode: ChargeMode) -> &'static str {
    match mode {
        ChargeMode::Standard => "Standard",
        ChargeMode::LongLife => "Long_Life",
        ChargeMode::Fast => "Fast",
    }
}

pub fn clock(minute: u32) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

pub fn notice(said: &Notice) -> Msg {
    match said {
        Notice::Low { minutes } => Msg::new("notice-low").num("minutes", minutes),
        Notice::Critical { minutes } => Msg::new("notice-critical").num("minutes", minutes),
        Notice::Held { percent } => Msg::new("notice-held").num("percent", percent),
        Notice::Full => Msg::new("notice-full"),
        Notice::WeakCharger => Msg::new("notice-weak"),
    }
}

pub fn reason(decision: &Decision) -> Msg {
    match decision.reason {
        Reason::Off => Msg::new("power-reason-off"),
        Reason::Always => Msg::new("power-reason-always"),
        Reason::FullOnce => Msg::new("power-reason-full-once"),
        Reason::Ready { by } => Msg::new("power-reason-ready").arg("time", clock(by.minute)),
        Reason::Holding { until: Some(until) } => Msg::new("power-reason-holding-until").arg("time", clock(until.minute)),
        Reason::Holding { until: None } => Msg::new("power-reason-holding"),
    }
}

fn allowed(settings: &Settings, said: &Notice) -> bool {
    match said {
        Notice::Low { .. } => settings.notices.low > 0,
        Notice::Critical { .. } => settings.notices.critical > 0,
        Notice::Held { .. } => settings.notices.held,
        Notice::Full => settings.notices.full,
        Notice::WeakCharger => settings.notices.weak,
    }
}

fn alerts(settings: &Settings) -> Alerts {
    Alerts { low: u64::from(settings.notices.low) * 60, critical: u64::from(settings.notices.critical) * 60, ..Alerts::default() }
}

pub fn settings(path: &Path, say: &mut impl FnMut(Msg)) -> Settings {
    match config::load(path) {
        Ok(Some(found)) => {
            say(Msg::new("power-settings").arg("file", path.display()));
            found
        }
        Ok(None) => Settings::default(),
        Err(e) => {
            say(as_msg(&e, "power-error"));
            say(Msg::new("power-settings-default"));
            Settings::default()
        }
    }
}

pub fn reloaded(path: &Path, say: &mut impl FnMut(Msg)) -> Option<Settings> {
    match config::load(path) {
        Ok(found) => Some(found.unwrap_or_default()),
        Err(e) => {
            say(as_msg(&e, "power-error"));
            say(Msg::new("power-settings-kept"));
            None
        }
    }
}

pub fn make(dir: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    if dir.is_dir() {
        return Ok(());
    }
    std::fs::DirBuilder::new().mode(mode).create(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode))
}

const STABLE: u8 = 2;
const GAP_MINUTES: u64 = 3;
const MICROS_PER_MINUTE: u64 = 60_000_000;
const RETRY_FIRST: u64 = 60_000_000;
const RETRY_MOST: u64 = 1_800_000_000;
const AHEAD_STEP: u32 = 15;

struct Failure {
    mode: ChargeMode,
    retry: u64,
    wait: u64,
}

pub struct Keeper {
    settings: Settings,
    estimate: Estimate,
    watch: Watch,
    plugged: Option<bool>,
    changing: Option<(bool, u8, bool)>,
    since: Option<Moment>,
    written: Option<ChargeMode>,
    manual: bool,
    told: Option<Decision>,
    failed: Option<Failure>,
    last: Option<(u64, Moment)>,
    sessions: PathBuf,
    health: PathBuf,
    plug_file: PathBuf,
    written_file: PathBuf,
    original_file: PathBuf,
    full_once: PathBuf,
    diary_day: Option<u32>,
    complained: BTreeSet<PathBuf>,
}

pub fn ready_within(now: Moment, sessions: &[Session], plan: &Plan, hours: u32) -> Option<Moment> {
    if plan.policy != Policy::Smart || hours == 0 {
        return None;
    }
    (0..=hours * 60 / AHEAD_STEP).find_map(|step| {
        let at = Moment::from_absolute(now.absolute() + u64::from(step * AHEAD_STEP));
        match decide(at, sessions, plan, false).reason {
            Reason::Ready { by } => Some(by),
            _ => None,
        }
    })
}

impl Keeper {
    pub fn new(settings: Settings, state: &Path, full_once: &Path) -> Keeper {
        let written_file = state.join("written");
        Keeper {
            watch: Watch::new(alerts(&settings)),
            settings,
            estimate: Estimate::default(),
            plugged: None,
            changing: None,
            since: None,
            written: state::mode(&written_file),
            manual: false,
            told: None,
            failed: None,
            last: None,
            sessions: state.join("sessions"),
            health: state.join("health"),
            plug_file: state.join("plugged"),
            written_file,
            original_file: state.join("original"),
            full_once: full_once.to_path_buf(),
            diary_day: None,
            complained: BTreeSet::new(),
        }
    }

    pub fn reload(&mut self, settings: Settings) {
        self.watch = Watch::new(alerts(&settings));
        self.settings = settings;
        self.told = None;
        self.failed = None;
    }

    fn kept(&mut self, path: PathBuf, result: std::io::Result<()>, say: &mut impl FnMut(Msg)) -> bool {
        match result {
            Ok(()) => {
                self.complained.remove(&path);
                true
            }
            Err(e) => {
                if self.complained.insert(path.clone()) {
                    say(Msg::new("power-state-failed").arg("file", path.display()).arg("detail", e));
                }
                false
            }
        }
    }

    fn settled(&mut self, seen: bool, slept: bool) -> (bool, bool) {
        let Some(current) = self.plugged else { return (seen, slept) };
        if seen == current {
            self.changing = None;
            return (current, false);
        }
        let (count, asleep) = match self.changing {
            Some((state, count, asleep)) if state == seen => (count + 1, asleep || slept),
            _ => (1, slept),
        };
        if count >= STABLE {
            self.changing = None;
            (seen, asleep)
        } else {
            self.changing = Some((seen, count, asleep));
            (current, false)
        }
    }

    pub fn step(&mut self, bridge: &mut impl Bridge, clock: Clock, say: &mut impl FnMut(Msg)) {
        let Some(reading) = bridge.read(clock.time) else { return };
        let now = clock.local;
        let slept = self.last.is_some_and(|(time, at)| {
            let ran = clock.time.saturating_sub(time) / MICROS_PER_MINUTE;
            now.absolute().saturating_sub(at.absolute()) > ran + GAP_MINUTES
        });
        self.last = Some((clock.time, now));
        if let Some(written) = state::mode(&self.written_file) {
            self.written = Some(written);
        }
        let forecast = self.estimate.push(reading);
        let (plugged, slept) = self.settled(reading.plugged(), slept);
        if self.plugged != Some(plugged) {
            self.plug_changed(plugged, now, slept, reading.mode, say);
            self.plugged = Some(plugged);
        }
        if reading.full > 0 && self.diary_day != Some(now.day) {
            let sample = Sample { day: now.day, full: reading.full, design: reading.design, cycles: reading.cycles };
            let result = state::keep_health(&self.health, sample).map(|_| ());
            if self.kept(self.health.clone(), result, say) {
                self.diary_day = Some(now.day);
            }
        }
        for said in self.watch.push(&reading, &forecast) {
            if allowed(&self.settings, &said) {
                say(notice(&said));
            }
        }
        self.charge(bridge, &reading, clock, plugged, say);
    }

    fn plug_changed(&mut self, plugged: bool, now: Moment, slept: bool, mode: Option<ChargeMode>, say: &mut impl FnMut(Msg)) {
        let first = self.plugged.is_none();
        let kept = state::moment(&self.plug_file);
        if plugged {
            self.since = if first { kept.or(Some(now)) } else { Some(now) };
            if let Some(since) = self.since.filter(|since| Some(*since) != kept) {
                let result = state::keep_moment(&self.plug_file, since);
                self.kept(self.plug_file.clone(), result, say);
            }
            return;
        }
        let since = self.since.take().or(kept.filter(|_| first));
        if let Some(since) = since.filter(|_| !slept && !first) {
            let result = state::keep_session(&self.sessions, Session { plugged: since, unplugged: now }, now.day);
            self.kept(self.sessions.clone(), result, say);
        }
        let result = state::forget(&self.plug_file);
        self.kept(self.plug_file.clone(), result, say);
        let _ = std::fs::remove_file(&self.full_once);
        if self.manual {
            self.manual = false;
            if let Some(mode) = mode {
                self.remember(mode, say);
            }
        }
    }

    fn remember(&mut self, mode: ChargeMode, say: &mut impl FnMut(Msg)) {
        self.written = Some(mode);
        let result = state::keep_mode(&self.written_file, mode);
        self.kept(self.written_file.clone(), result, say);
    }

    fn give_back(&mut self, bridge: &mut impl Bridge, current: ChargeMode, say: &mut impl FnMut(Msg)) {
        let Some(written) = self.written.take() else { return };
        if written == current
            && let Some(original) = state::mode(&self.original_file).filter(|original| *original != current)
        {
            match bridge.set(original) {
                Ok(()) => say(Msg::new("power-given-back").arg("mode", word(original))),
                Err(detail) => say(Msg::new("power-mode-failed").arg("mode", word(original)).arg("detail", detail)),
            }
        }
        for file in [self.written_file.clone(), self.original_file.clone()] {
            let result = state::forget(&file);
            self.kept(file, result, say);
        }
        self.manual = false;
    }

    fn charge(&mut self, bridge: &mut impl Bridge, reading: &Reading, clock: Clock, plugged: bool, say: &mut impl FnMut(Msg)) {
        let plan = self.settings.charging.plan();
        let Some(current) = reading.mode else { return };
        if plan.policy == Policy::Off {
            self.give_back(bridge, current, say);
            if self.told.is_none_or(|told| told.reason != Reason::Off) {
                say(Msg::new("power-reason-off"));
                self.told = Some(Decision { mode: None, reason: Reason::Off });
            }
            return;
        }
        if !plugged {
            return;
        }
        if self.written.is_some_and(|written| written != current) && !self.manual {
            self.manual = true;
            say(Msg::new("power-manual"));
        }
        if self.manual {
            return;
        }
        let now = clock.local;
        let sessions = state::sessions(&self.sessions, now.day).unwrap_or_default();
        let decision = decide(now, &sessions, &plan, self.full_once.exists());
        let Some(wanted) = decision.mode else { return };
        if wanted != current {
            if self.failed.as_ref().is_some_and(|failed| failed.mode == wanted && clock.time < failed.retry) {
                return;
            }
            if self.written.is_none() && !self.original_file.exists() {
                let result = state::keep_mode(&self.original_file, current);
                self.kept(self.original_file.clone(), result, say);
            }
            if let Err(detail) = bridge.set(wanted) {
                let again = self.failed.as_ref().filter(|failed| failed.mode == wanted).map(|failed| failed.wait);
                if again.is_none() {
                    say(Msg::new("power-mode-failed").arg("mode", word(wanted)).arg("detail", detail));
                }
                let wait = again.map_or(RETRY_FIRST, |wait| wait.saturating_mul(2).min(RETRY_MOST));
                self.failed = Some(Failure { mode: wanted, retry: clock.time.saturating_add(wait), wait });
                return;
            }
            self.failed = None;
            self.remember(wanted, say);
        } else if self.written.is_none() {
            self.remember(current, say);
        }
        if self.told != Some(decision) {
            say(reason(&decision));
            self.told = Some(decision);
        }
    }

    pub fn before_sleep(&mut self, bridge: &mut impl Bridge, now: Clock, say: &mut impl FnMut(Msg)) {
        let Some(reading) = bridge.read(now.time) else { return };
        let Some(current) = reading.mode else { return };
        let plan = self.settings.charging.plan();
        if !reading.plugged() || current == ChargeMode::Standard || self.written.is_some_and(|written| written != current) {
            return;
        }
        let sessions = state::sessions(&self.sessions, now.local.day).unwrap_or_default();
        let Some(by) = ready_within(now.local, &sessions, &plan, self.settings.charging.before_sleep) else { return };
        if self.written.is_none() && !self.original_file.exists() {
            let result = state::keep_mode(&self.original_file, current);
            self.kept(self.original_file.clone(), result, say);
        }
        match bridge.set(ChargeMode::Standard) {
            Ok(()) => {
                self.remember(ChargeMode::Standard, say);
                say(Msg::new("power-before-sleep").arg("time", clock(by.minute)));
            }
            Err(detail) => say(Msg::new("power-mode-failed").arg("mode", word(ChargeMode::Standard)).arg("detail", detail)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::ToString;
    use std::vec::Vec;
    use vigor::Status;

    const MONDAY: u32 = 20_416;

    struct Fake {
        reading: Reading,
        written: Vec<ChargeMode>,
        refuse: bool,
        tries: usize,
    }

    impl Bridge for Fake {
        fn read(&mut self, time: u64) -> Option<Reading> {
            Some(Reading { time, ..self.reading })
        }

        fn set(&mut self, mode: ChargeMode) -> Result<(), String> {
            self.tries += 1;
            if self.refuse {
                return Err("refused".to_string());
            }
            self.written.push(mode);
            self.reading.mode = Some(mode);
            Ok(())
        }
    }

    struct Run {
        keeper: Keeper,
        bridge: Fake,
        mono: u64,
        wall: u64,
        said: Vec<String>,
        dir: PathBuf,
    }

    impl Run {
        fn new(name: &str, settings: &str, wall: u64) -> Run {
            let dir = std::env::temp_dir().join(format!("lenpwr-keeper-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let reading = Reading {
                time: 0,
                energy: 30_000,
                full: 39_780,
                design: 45_000,
                power: Some(20_000),
                voltage: Some(12_000),
                status: Status::Charging,
                cycles: Some(285),
                adapter: Some(true),
                mode: Some(ChargeMode::Standard),
            };
            let keeper = Keeper::new(config::parse(settings).unwrap(), &dir, &dir.join("full-once"));
            Run { keeper, bridge: Fake { reading, written: Vec::new(), refuse: false, tries: 0 }, mono: 0, wall, said: Vec::new(), dir }
        }

        fn clock(&self) -> Clock {
            Clock { time: self.mono * 1_000_000, local: Moment::from_absolute(self.wall / 60) }
        }

        fn step(&mut self) {
            self.mono += 10;
            self.wall += 10;
            let clock = self.clock();
            let said = &mut self.said;
            self.keeper.step(&mut self.bridge, clock, &mut |message| said.push(message.key.to_string()));
        }

        fn steps(&mut self, count: usize) {
            for _ in 0..count {
                self.step();
            }
        }

        fn plug(&mut self, on: bool) {
            self.bridge.reading.adapter = Some(on);
            self.bridge.reading.status = if on { Status::Charging } else { Status::Discharging };
        }

        fn sessions(&self) -> Vec<Session> {
            state::sessions(&self.dir.join("sessions"), (self.wall / 86_400) as u32).unwrap()
        }

        fn heard(&self, key: &str) -> usize {
            self.said.iter().filter(|said| *said == key).count()
        }
    }

    impl Drop for Run {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn day_at(day: u32, hour: u64, minute: u64) -> u64 {
        (u64::from(day) * 1440 + hour * 60 + minute) * 60
    }

    #[test]
    fn a_mode_chosen_by_hand_is_left_alone_until_the_charger_is_unplugged() {
        let mut run = Run::new("manual", "[charging]\npolicy = \"always\"\n", day_at(MONDAY, 10, 0));
        run.step();
        assert_eq!(run.bridge.written, [ChargeMode::LongLife]);
        assert_eq!(run.heard("power-reason-always"), 1);
        assert_eq!(state::health(&run.dir.join("health")).unwrap().len(), 1);
        run.bridge.reading.mode = Some(ChargeMode::Standard);
        run.steps(3);
        assert_eq!(run.heard("power-manual"), 1);
        assert_eq!(run.bridge.written.len(), 1);
        run.plug(false);
        run.step();
        assert!(run.sessions().is_empty(), "one reading without the charger is not an unplug yet");
        run.step();
        assert_eq!(run.sessions().len(), 1);
        run.plug(true);
        run.steps(2);
        assert_eq!(run.bridge.written, [ChargeMode::LongLife, ChargeMode::LongLife]);
        let mut restarted = Keeper::new(config::parse("[charging]\npolicy = \"always\"\n").unwrap(), &run.dir, &run.dir.join("full-once"));
        run.bridge.reading.mode = Some(ChargeMode::Fast);
        let clock = run.clock();
        let mut said = Vec::new();
        restarted.step(&mut run.bridge, clock, &mut |message| said.push(message.key.to_string()));
        assert!(said.contains(&"power-manual".to_string()), "a change made while the service was down is respected: {said:?}");
        assert_eq!(run.bridge.written.len(), 2);
        assert_eq!((clock_text(8 * 60 + 5), word(ChargeMode::LongLife)), ("08:05".to_string(), "Long_Life"));
    }

    fn clock_text(minute: u32) -> String {
        clock(minute)
    }

    #[test]
    fn an_unplug_seen_only_after_sleep_is_not_learned_and_a_restart_keeps_the_plug_time() {
        let mut run = Run::new("sleep", "[charging]\npolicy = \"always\"\n", day_at(MONDAY, 22, 0));
        run.step();
        let plugged_at = Moment::from_absolute(run.wall / 60);
        assert_eq!(state::moment(&run.dir.join("plugged")), Some(plugged_at));
        let mut restarted = Keeper::new(config::parse("[charging]\npolicy = \"always\"\n").unwrap(), &run.dir, &run.dir.join("full-once"));
        run.wall += 600;
        let clock = run.clock();
        restarted.step(&mut run.bridge, clock, &mut |_| {});
        assert_eq!(restarted.since, Some(plugged_at));
        run.wall += 9 * 3600;
        run.plug(false);
        run.steps(3);
        assert!(run.sessions().is_empty(), "the unplug happened at an unknown time during sleep");
        assert_eq!(state::moment(&run.dir.join("plugged")), None);
        run.plug(true);
        run.steps(2);
        run.mono += 5 * 3600;
        run.wall += 5 * 3600;
        run.plug(false);
        run.steps(2);
        assert_eq!(run.sessions().len(), 1, "an unplug seen awake is learned");
    }

    #[test]
    fn turning_smart_charging_off_gives_the_mode_found_before_back() {
        let mut run = Run::new("off", "[charging]\npolicy = \"always\"\n", day_at(MONDAY, 10, 0));
        run.step();
        assert_eq!(state::mode(&run.dir.join("original")), Some(ChargeMode::Standard));
        run.keeper.reload(config::parse("").unwrap());
        run.step();
        assert_eq!(run.bridge.written, [ChargeMode::LongLife, ChargeMode::Standard]);
        assert_eq!(run.heard("power-given-back"), 1);
        assert_eq!((state::mode(&run.dir.join("written")), state::mode(&run.dir.join("original"))), (None, None));
        run.steps(3);
        assert_eq!(run.bridge.written.len(), 2);
        assert_eq!(run.heard("power-reason-off"), 1);
    }

    #[test]
    fn a_mode_that_cannot_be_written_is_tried_again_later_and_said_once() {
        let mut run = Run::new("refused", "[charging]\npolicy = \"always\"\n", day_at(MONDAY, 10, 0));
        run.bridge.refuse = true;
        run.steps(5);
        assert_eq!((run.bridge.tries, run.heard("power-mode-failed"), run.heard("power-reason-always")), (1, 1, 0));
        run.steps(6);
        assert_eq!(run.bridge.tries, 2);
        run.bridge.refuse = false;
        run.steps(12);
        assert_eq!((run.bridge.written.as_slice(), run.heard("power-reason-always")), ([ChargeMode::LongLife].as_slice(), 1));
    }

    #[test]
    fn before_sleep_the_battery_is_filled_when_a_usual_unplug_is_near() {
        let mut run = Run::new("bedtime", "[charging]\npolicy = \"smart\"\n", day_at(MONDAY + 27, 23, 0));
        for week in 0..3 {
            let monday = MONDAY + week * 7 + 7;
            let session = Session { plugged: Moment { day: monday - 1, minute: 18 * 60 }, unplugged: Moment { day: monday, minute: 8 * 60 + 30 } };
            state::keep_session(&run.dir.join("sessions"), session, monday).unwrap();
        }
        run.bridge.reading.mode = Some(ChargeMode::LongLife);
        state::keep_mode(&run.dir.join("written"), ChargeMode::LongLife).unwrap();
        let mut said = Vec::new();
        let mut keeper = Keeper::new(config::parse("[charging]\npolicy = \"smart\"\n").unwrap(), &run.dir, &run.dir.join("full-once"));
        let clock = run.clock();
        keeper.before_sleep(&mut run.bridge, clock, &mut |message| said.push(message.key.to_string()));
        assert_eq!(run.bridge.written, [ChargeMode::Standard]);
        assert_eq!(said, ["power-before-sleep"]);
        assert_eq!(state::mode(&run.dir.join("written")), Some(ChargeMode::Standard));
        let plan = Plan { policy: Policy::Smart, ..Plan::default() };
        let sessions = run.sessions();
        assert_eq!(ready_within(Moment::from_absolute(run.wall / 60), &sessions, &plan, 12), Some(Moment { day: MONDAY + 28, minute: 8 * 60 + 30 }));
        assert_eq!(ready_within(Moment::from_absolute(run.wall / 60), &sessions, &plan, 6), None);
        assert_eq!(ready_within(Moment::from_absolute(run.wall / 60), &sessions, &plan, 0), None);
    }
}
