use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use drv_i18n::{Catalog, Msg};
use lenpwr_core::config;
use lenpwr_core::keeper::{self, Bridge, Clock, Keeper};
use lenpwr_linux::{POWER_SUPPLY, Supplies};
use vigor::{ChargeMode, Reading};

const EVERY: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_secs(30);

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn stop(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

fn nap(lasting: Duration) {
    let until = std::time::Instant::now() + lasting;
    while !STOP.load(Ordering::Relaxed) && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(200));
    }
}

struct Sysfs(Supplies);

impl Bridge for Sysfs {
    fn read(&mut self, time: u64) -> Option<Reading> {
        lenpwr_linux::reading(&self.0, time)
    }

    fn set(&mut self, mode: ChargeMode) -> Result<(), String> {
        lenpwr_linux::set_mode(&self.0, mode).map_err(|e| e.to_string())
    }
}

fn main() -> ExitCode {
    unsafe {
        let handler: extern "C" fn(libc::c_int) = stop;
        libc::signal(libc::SIGINT, handler as libc::sighandler_t);
        libc::signal(libc::SIGTERM, handler as libc::sighandler_t);
    }
    let catalog = lenpwr_linux::catalog();
    let mut say = |message: Msg| eprintln!("{}", Catalog::render(&catalog, &message));
    if std::env::args().nth(1).as_deref() == Some("--before-sleep") {
        let Ok(supplies) = lenpwr_linux::find(Path::new(POWER_SUPPLY)) else { return ExitCode::SUCCESS };
        let settings_file = Path::new(config::SYSTEM);
        let mut keeper = Keeper::new(keeper::settings(settings_file, &mut |_| {}), Path::new(keeper::STATE), Path::new(keeper::FULL_ONCE));
        let clock = Clock { time: lenpwr_linux::now(), local: lenpwr_linux::local(SystemTime::now()) };
        keeper.before_sleep(&mut Sysfs(supplies), clock, &mut say);
        return ExitCode::SUCCESS;
    }
    for (dir, mode) in [(keeper::STATE, 0o700), (keeper::RUN, 0o755)] {
        if let Err(e) = keeper::make(Path::new(dir), mode) {
            say(Msg::new("power-state-failed").arg("file", dir).arg("detail", e));
        }
    }
    let supplies = loop {
        match lenpwr_linux::find(Path::new(POWER_SUPPLY)) {
            Ok(found) if found.battery.is_some() => break found,
            Ok(_) => say(Msg::new("dev-no-battery")),
            Err(e) => say(Msg::new("dev-no-supplies").arg("detail", e)),
        }
        nap(RETRY);
        if STOP.load(Ordering::Relaxed) {
            return ExitCode::SUCCESS;
        }
    };
    let settings_file = Path::new(config::SYSTEM);
    let mut keeper = Keeper::new(keeper::settings(settings_file, &mut say), Path::new(keeper::STATE), Path::new(keeper::FULL_ONCE));
    let mut bridge = Sysfs(supplies);
    say(Msg::new("power-started"));
    let mut stamp = config::stamp(settings_file);
    while !STOP.load(Ordering::Relaxed) {
        let fresh = config::stamp(settings_file);
        if fresh != stamp {
            stamp = fresh;
            if let Some(settings) = keeper::reloaded(settings_file, &mut say) {
                keeper.reload(settings);
                say(Msg::new("power-reloaded").arg("file", settings_file.display()));
            }
        }
        let clock = Clock { time: lenpwr_linux::now(), local: lenpwr_linux::local(SystemTime::now()) };
        keeper.step(&mut bridge, clock, &mut say);
        nap(EVERY);
    }
    say(Msg::new("power-stopped"));
    ExitCode::SUCCESS
}
