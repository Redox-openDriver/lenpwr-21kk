use std::format;
use std::io::{self, Write};
use std::path::Path;
use std::string::String;
use std::vec::Vec;

use vigor::{ChargeMode, Moment, Sample, Session};

const KEPT_DAYS: u32 = 84;
const LIMIT: u64 = 1024 * 1024;

fn lines(path: &Path) -> io::Result<String> {
    match std::fs::File::open(path) {
        Ok(file) => {
            let mut text = String::new();
            std::io::Read::read_to_string(&mut std::io::Read::take(file, LIMIT), &mut text)?;
            Ok(text)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e),
    }
}

fn numbers(line: &str) -> Vec<u64> {
    line.split_whitespace().filter_map(|word| word.parse().ok()).collect()
}

pub fn sessions(path: &Path, today: u32) -> io::Result<Vec<Session>> {
    Ok(lines(path)?
        .lines()
        .filter_map(|line| match numbers(line).as_slice() {
            [plugged, unplugged] if plugged <= unplugged => {
                Some(Session { plugged: Moment::from_absolute(*plugged), unplugged: Moment::from_absolute(*unplugged) })
            }
            _ => None,
        })
        .filter(|session| session.unplugged.day + KEPT_DAYS >= today && session.unplugged.day <= today)
        .collect())
}

pub fn health(path: &Path) -> io::Result<Vec<Sample>> {
    Ok(lines(path)?
        .lines()
        .filter_map(|line| match numbers(line).as_slice() {
            [day, full, design, cycles] => Some(Sample {
                day: u32::try_from(*day).ok()?,
                full: u32::try_from(*full).ok()?,
                design: u32::try_from(*design).ok()?,
                cycles: u32::try_from(*cycles).ok().filter(|cycles| *cycles > 0),
            }),
            _ => None,
        })
        .collect())
}

fn rewrite(path: &Path, text: &str) -> io::Result<()> {
    let fresh = path.with_extension("new");
    let mut file = std::fs::File::create(&fresh)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    std::fs::rename(&fresh, path)
}

pub fn keep_session(path: &Path, session: Session, today: u32) -> io::Result<()> {
    let mut all = sessions(path, today)?;
    all.push(session);
    let text: String = all.iter().map(|session| format!("{} {}\n", session.plugged.absolute(), session.unplugged.absolute())).collect();
    rewrite(path, &text)
}

pub fn keep_health(path: &Path, sample: Sample) -> io::Result<bool> {
    let mut all = health(path)?;
    all.retain(|kept| kept.day <= sample.day);
    if all.last().is_some_and(|last| last.day >= sample.day) {
        return Ok(false);
    }
    all.push(sample);
    let text: String = all.iter().map(|sample| format!("{} {} {} {}\n", sample.day, sample.full, sample.design, sample.cycles.unwrap_or(0))).collect();
    rewrite(path, &text)?;
    Ok(true)
}

pub fn moment(path: &Path) -> Option<Moment> {
    match numbers(&lines(path).ok()?).as_slice() {
        [minutes] => Some(Moment::from_absolute(*minutes)),
        _ => None,
    }
}

pub fn keep_moment(path: &Path, at: Moment) -> io::Result<()> {
    rewrite(path, &format!("{}\n", at.absolute()))
}

pub fn mode(path: &Path) -> Option<ChargeMode> {
    match lines(path).ok()?.trim() {
        "Standard" => Some(ChargeMode::Standard),
        "Long_Life" => Some(ChargeMode::LongLife),
        "Fast" => Some(ChargeMode::Fast),
        _ => None,
    }
}

pub fn keep_mode(path: &Path, mode: ChargeMode) -> io::Result<()> {
    rewrite(path, &format!("{}\n", crate::keeper::word(mode)))
}

pub fn forget(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_and_the_health_diary_survive_a_restart_and_stay_small() {
        let dir = std::env::temp_dir().join(format!("lenpwr-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (sessions_file, health_file) = (dir.join("sessions"), dir.join("health"));
        let today = 20_500;
        let old = Session { plugged: Moment { day: today - 100, minute: 0 }, unplugged: Moment { day: today - 99, minute: 30 } };
        let new = Session { plugged: Moment { day: today - 1, minute: 1080 }, unplugged: Moment { day: today, minute: 510 } };
        keep_session(&sessions_file, old, today - 99).unwrap();
        keep_session(&sessions_file, new, today).unwrap();
        assert_eq!(sessions(&sessions_file, today).unwrap(), [new]);
        std::fs::write(&sessions_file, "garbage\n5 3\n").unwrap();
        assert!(sessions(&sessions_file, today).unwrap().is_empty());
        let sample = Sample { day: today, full: 39_780, design: 45_000, cycles: Some(285) };
        assert!(keep_health(&health_file, sample).unwrap());
        assert!(!keep_health(&health_file, sample).unwrap());
        assert!(keep_health(&health_file, Sample { day: today + 1, cycles: None, ..sample }).unwrap());
        assert_eq!(health(&health_file).unwrap(), [sample, Sample { day: today + 1, cycles: None, ..sample }]);
        std::fs::write(&health_file, format!("{} 39780 45000 285\n", today + 4000)).unwrap();
        assert!(keep_health(&health_file, sample).unwrap(), "a day from a wrong clock never blocks the diary");
        assert_eq!(health(&health_file).unwrap(), [sample]);
        let future = Session { plugged: Moment { day: today + 4000, minute: 0 }, unplugged: Moment { day: today + 4000, minute: 600 } };
        keep_session(&sessions_file, future, today).unwrap();
        assert!(sessions(&sessions_file, today).unwrap().is_empty());
        let (plug_file, mode_file) = (dir.join("plugged"), dir.join("written"));
        assert_eq!((moment(&plug_file), mode(&mode_file)), (None, None));
        keep_moment(&plug_file, new.plugged).unwrap();
        keep_mode(&mode_file, ChargeMode::LongLife).unwrap();
        assert_eq!((moment(&plug_file), mode(&mode_file)), (Some(new.plugged), Some(ChargeMode::LongLife)));
        forget(&plug_file).unwrap();
        forget(&plug_file).unwrap();
        assert_eq!(moment(&plug_file), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
