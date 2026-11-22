use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use drv_i18n::{Catalog, Msg, as_msg};
use lenpwr_core::config;
use lenpwr_core::keeper::{self, Clock, Keeper};
use lenpwr_redox::{Acpi, Window};

const EVERY: Duration = Duration::from_secs(10);

fn main() {
    let catalog = lenpwr_redox::catalog();
    let mut say = |message: Msg| eprintln!("{}", Catalog::render(&catalog, &message));
    for (dir, mode) in [(keeper::STATE, 0o700), (keeper::RUN, 0o755)] {
        if let Err(e) = keeper::make(Path::new(dir), mode) {
            say(Msg::new("power-state-failed").arg("file", dir).arg("detail", e));
        }
    }
    let window = match Window::map() {
        Ok(window) => window,
        Err(e) => {
            say(as_msg(e.as_ref(), "power-error"));
            std::process::exit(1);
        }
    };
    let settings_file = Path::new(config::SYSTEM);
    let mut keeper = Keeper::new(keeper::settings(settings_file, &mut say), Path::new(keeper::STATE), Path::new(keeper::FULL_ONCE));
    let mut bridge = Acpi::new(window);
    let started = Instant::now();
    say(Msg::new("power-started"));
    let mut stamp = config::stamp(settings_file);
    loop {
        let fresh = config::stamp(settings_file);
        if fresh != stamp {
            stamp = fresh;
            if let Some(settings) = keeper::reloaded(settings_file, &mut say) {
                keeper.reload(settings);
                say(Msg::new("power-reloaded").arg("file", settings_file.display()));
            }
        }
        let time = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
        keeper.step(&mut bridge, Clock { time, local: lenpwr_redox::utc(SystemTime::now()) }, &mut say);
        std::thread::sleep(EVERY);
    }
}
