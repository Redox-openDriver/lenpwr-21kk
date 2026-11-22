use std::io::Write;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use drv_i18n::{Catalog, Fail, Msg, as_msg};
use lenpwr_linux::{POWER_SUPPLY, Supplies};
use vigor::{ChargeMode, Estimate, Forecast, Notice, Reading, Span, Status, Watch};

type BoxError = Box<dyn std::error::Error>;

const EVERY: Duration = Duration::from_secs(10);
const WATCH_MINUTES: u64 = 10;
const LONGEST: u64 = 24 * 60;
const SHOW_EVERY: u64 = 60_000_000;

fn supplies() -> Result<Supplies, BoxError> {
    let supplies = lenpwr_linux::find(Path::new(POWER_SUPPLY)).map_err(|e| Fail::new("dev-no-supplies").arg("detail", e))?;
    if supplies.battery.is_none() {
        return Err(Fail::new("dev-no-battery").into());
    }
    Ok(supplies)
}

fn read(supplies: &Supplies) -> Result<Reading, BoxError> {
    lenpwr_linux::reading(supplies, lenpwr_linux::now()).ok_or_else(|| Fail::new("dev-no-reading").into())
}

fn watt_hours(milli: u32) -> String {
    format!("{:.1}", milli as f32 / 1000.0)
}

fn mode_key(mode: ChargeMode) -> &'static str {
    match mode {
        ChargeMode::Standard => "dev-mode-standard",
        ChargeMode::LongLife => "dev-mode-long-life",
        ChargeMode::Fast => "dev-mode-fast",
    }
}

fn duration(seconds: u64) -> Msg {
    let minutes = seconds.div_ceil(60);
    if minutes < 60 { Msg::new("dev-minutes").num("minutes", minutes) } else { Msg::new("dev-hours").num("hours", minutes / 60).num("minutes", minutes % 60) }
}

fn span(key: &str, span: &Span) -> Msg {
    Msg::new(key).nest("likely", duration(span.likely)).nest("soonest", duration(span.soonest)).nest("latest", duration(span.latest))
}

fn forecast(forecast: &Forecast) -> Msg {
    match forecast {
        Forecast::Learning => Msg::new("dev-forecast-learning"),
        Forecast::Empty(left) => span("dev-forecast-empty", left),
        Forecast::Charged(left) => span("dev-forecast-charged", left),
        Forecast::Held { percent } => Msg::new("dev-forecast-held").num("percent", percent.round() as u32),
        Forecast::Full => Msg::new("dev-forecast-full"),
        Forecast::Unknown => Msg::new("dev-forecast-unknown"),
    }
}

fn notice(notice: &Notice) -> Msg {
    match notice {
        Notice::Low { minutes } => Msg::new("notice-low").num("minutes", minutes),
        Notice::Critical { minutes } => Msg::new("notice-critical").num("minutes", minutes),
        Notice::Held { percent } => Msg::new("notice-held").num("percent", percent),
        Notice::Full => Msg::new("notice-full"),
        Notice::WeakCharger => Msg::new("notice-weak"),
    }
}

fn state(reading: &Reading) -> Msg {
    let key = match (reading.status, reading.mode) {
        (Status::Charging, _) => "dev-state-charging",
        (Status::Discharging, _) if reading.adapter == Some(true) => "dev-state-draining-plugged",
        (Status::Discharging, _) => "dev-state-draining",
        (Status::NotCharging, Some(ChargeMode::LongLife)) => "dev-state-held",
        (Status::NotCharging, _) => "dev-state-not-charging",
        (Status::Full, _) => "dev-state-full",
        (Status::Unknown, _) => "dev-state-unknown",
    };
    Msg::new(key)
}

fn status(catalog: &Catalog) -> Result<(), BoxError> {
    let supplies = supplies()?;
    let reading = read(&supplies)?;
    let say = |message: Msg| println!("{}", catalog.render(&message));
    say(Msg::new("dev-battery").num("percent", reading.percent().round() as u32).arg("now", watt_hours(reading.energy)).arg("full", watt_hours(reading.full)));
    if let Some(health) = reading.health() {
        say(Msg::new("dev-health").num("percent", health.round() as u32).arg("design", watt_hours(reading.design)).num("cycles", reading.cycles.unwrap_or(0)));
    }
    say(state(&reading));
    if let Some(battery) = supplies.battery.as_deref() {
        let line = std::fs::read_to_string(battery.join("charge_types")).unwrap_or_default();
        let (current, offered) = lenpwr_linux::modes(&line);
        if let Some(current) = current {
            let others: Vec<String> = offered.into_iter().filter(|mode| *mode != current).map(|mode| catalog.text(mode_key(mode))).collect();
            say(Msg::new("dev-mode").sub("mode", mode_key(current)).arg("others", others.join(", ")));
        }
    }
    for charger in lenpwr_linux::chargers(&supplies) {
        say(match charger.watts {
            Some(watts) => Msg::new("dev-charger-watts").arg("kind", charger.kind).num("watts", watts.round() as u32),
            None => Msg::new("dev-charger").arg("kind", charger.kind),
        });
    }
    if let Some(profile) = lenpwr_linux::profile() {
        say(Msg::new("dev-profile").arg("profile", profile));
    }
    Ok(())
}

fn minutes_option(options: &[&str], default: u64) -> Result<u64, BoxError> {
    match options {
        [] => Ok(default),
        [value] => value.parse().ok().filter(|minutes| (1..=LONGEST).contains(minutes)).ok_or_else(|| Fail::new("dev-bad-minutes").arg("value", value).into()),
        _ => Err(Fail::new("dev-usage").into()),
    }
}

fn watch(catalog: &Catalog, options: &[&str]) -> Result<(), BoxError> {
    let minutes = minutes_option(options, WATCH_MINUTES)?;
    let supplies = supplies()?;
    let (mut estimate, mut alerts) = (Estimate::default(), Watch::default());
    println!("{}", catalog.render(&Msg::new("dev-watch-start").num("minutes", minutes)));
    let started = lenpwr_linux::now();
    let mut shown: Option<(u64, String)> = None;
    while lenpwr_linux::now().saturating_sub(started) < minutes * 60_000_000 {
        let reading = read(&supplies)?;
        let left = estimate.push(reading);
        let told = catalog.render(&forecast(&left));
        let stale = shown.as_ref().is_none_or(|(at, text)| *text != told && reading.time.saturating_sub(*at) >= SHOW_EVERY);
        if stale {
            println!("{}", catalog.render(&Msg::new("dev-watch-line").num("percent", reading.percent().round() as u32).arg("forecast", &told)));
            shown = Some((reading.time, told));
        }
        for said in alerts.push(&reading, &left) {
            println!("{}", catalog.render(&notice(&said)));
        }
        std::thread::sleep(EVERY);
    }
    Ok(())
}

fn record(catalog: &Catalog, options: &[&str]) -> Result<(), BoxError> {
    let (path, rest) = options.split_first().ok_or_else(|| Fail::new("dev-usage"))?;
    let minutes = minutes_option(rest, 60)?;
    let supplies = supplies()?;
    let mut file =
        std::fs::OpenOptions::new().create(true).append(true).open(path).map_err(|e| Fail::new("dev-write-failed").arg("file", path).arg("detail", e))?;
    println!("{}", catalog.render(&Msg::new("dev-record-start").arg("file", path).num("minutes", minutes)));
    let started = lenpwr_linux::now();
    while lenpwr_linux::now().saturating_sub(started) < minutes * 60_000_000 {
        let reading = read(&supplies)?;
        let line = format!(
            "{} {} {} {} {} {:?} {} {:?}\n",
            reading.time.saturating_sub(started),
            reading.energy,
            reading.full,
            reading.power.map_or("-".to_string(), |power| power.to_string()),
            reading.voltage.map_or("-".to_string(), |voltage| voltage.to_string()),
            reading.status,
            reading.adapter.map_or("-", |online| if online { "1" } else { "0" }),
            reading.mode,
        );
        file.write_all(line.as_bytes()).map_err(|e| Fail::new("dev-write-failed").arg("file", path).arg("detail", e))?;
        std::thread::sleep(EVERY);
    }
    Ok(())
}

fn main() -> ExitCode {
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    let catalog = lenpwr_linux::catalog();
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let result = match arguments.as_slice() {
        ["status"] => status(&catalog),
        ["watch", options @ ..] => watch(&catalog, options),
        ["record", options @ ..] => record(&catalog, options),
        _ => {
            println!("{}", catalog.text("dev-usage"));
            return ExitCode::SUCCESS;
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{}", catalog.render(&as_msg(e.as_ref(), "dev-error")));
            ExitCode::FAILURE
        }
    }
}
