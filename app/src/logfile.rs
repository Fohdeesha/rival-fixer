use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const KEEP: usize = 20;

pub fn log_dir() -> Option<PathBuf> {
    Some(dirs::data_local_dir()?.join("rival-fixer").join("logs"))
}

pub struct LogFile {
    file: Option<File>,
    pub path: Option<PathBuf>,
    start: Instant,
}

fn utc_stamp() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", rem / 3600, rem / 60 % 60, rem % 60)
}

fn prune(dir: &PathBuf) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut logs: Vec<PathBuf> =
        entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "log")).collect();
    logs.sort();
    let extra = logs.len().saturating_sub(KEEP - 1);
    for p in &logs[..extra] {
        let _ = fs::remove_file(p);
    }
}

impl LogFile {
    pub fn open(tag: &str) -> LogFile {
        let start = Instant::now();
        let Some(dir) = log_dir() else { return LogFile { file: None, path: None, start } };
        if fs::create_dir_all(&dir).is_err() {
            return LogFile { file: None, path: None, start };
        }
        prune(&dir);
        let path = dir.join(format!("{}-{tag}.log", utc_stamp()));
        let file = File::create(&path).ok();
        let mut log = LogFile { path: file.as_ref().map(|_| path), file, start };
        log.line(&format!("rival-fixer {} on {} ({} UTC)", env!("CARGO_PKG_VERSION"), std::env::consts::OS, utc_stamp()));
        log
    }

    pub fn line(&mut self, msg: &str) {
        if let Some(f) = self.file.as_mut() {
            let _ = writeln!(f, "[{:8.3}] {msg}", self.start.elapsed().as_secs_f64());
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn stamp_is_a_date() {
        let s = super::utc_stamp();
        assert_eq!(s.len(), 15);
        assert!(s.starts_with("20"));
    }
}
