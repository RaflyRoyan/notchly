//! Error log in `notchly.log`. Works from any thread. Song titles and other
//! personal data must never get in here.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::core::HRESULT;

const FILE: &str = "notchly.log";
const MAX_SIZE: u64 = 1 << 20;
/// An error that keeps coming back is logged at most this often.
const PAUSE: Duration = Duration::from_secs(60);

/// Set by `start`. Without it, nothing is logged.
static DIR: OnceLock<PathBuf> = OnceLock::new();
static ERRORS: Mutex<Errors> = Mutex::new(Errors(BTreeMap::new()));
/// Held while writing, apart from `ERRORS` so that `solved` never waits for the disk.
static WRITING: Mutex<()> = Mutex::new(());

#[cfg(test)]
thread_local! {
    static RECORD: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(vec![]) };
}

/// What this thread reported since the last call. Tests have no log file.
#[cfg(test)]
pub fn recorded() -> Vec<String> {
    RECORD.take()
}

/// Makes `failed` write to `dir`, and logs panics, which otherwise leave no trace.
pub fn start(dir: PathBuf) {
    let _ = DIR.set(dir.clone());
    // Takes no lock: the panicking thread could hold it. The message stays out,
    // because it can quote text such as a song title.
    std::panic::set_hook(Box::new(move |info| {
        let place = info.location().map(|l| l.to_string()).unwrap_or_default();
        write(&dir, &format!("Notchly berhenti mendadak di {place}"));
    }));
}

/// Logs that `task` failed. The same error is not repeated until `solved`.
pub fn failed(task: &'static str, error: impl Into<io::Error>) {
    let error = describe(error);
    #[cfg(test)]
    RECORD.with_borrow_mut(|record| record.push(format!("{task} gagal: {error}")));
    let Some(dir) = DIR.get() else { return };
    let is_new = ERRORS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_new(task, &error, Instant::now());
    if is_new {
        let _writing = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
        write(dir, &format!("{task} gagal: {error}"));
    }
}

/// Notes that `task` works, so that its next failure is news. Cheap enough for
/// every frame.
pub fn solved(task: &'static str) {
    #[cfg(test)]
    RECORD.with_borrow_mut(|record| record.push(format!("{task} beres")));
    ERRORS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .solved(task);
}

/// Logs whether `task` worked, and returns what it gave.
pub fn checked<T>(task: &'static str, result: Result<T, impl Into<io::Error>>) -> Option<T> {
    match result {
        Ok(value) => {
            solved(task);
            Some(value)
        }
        Err(error) => {
            failed(task, error);
            None
        }
    }
}

/// The text of Windows for `error`. Other programs can add text of their own to
/// Windows errors; the conversion to `io::Error` drops it.
pub fn describe(error: impl Into<io::Error>) -> String {
    let error = error.into();
    match error.raw_os_error() {
        Some(code) => format!("{} (0x{code:08X})", HRESULT(code).message()),
        None => error.to_string(),
    }
}

/// Adds a line to the log in `dir`, which starts over before it reaches 1 MB.
/// Without a working log there is nobody to tell, so errors are ignored.
pub fn write(dir: &Path, message: &str) {
    let _ = append(dir, message);
}

fn append(dir: &Path, message: &str) -> io::Result<()> {
    // SAFETY: no arguments.
    let t = unsafe { GetLocalTime() };
    let line = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} {message}\n",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    );
    fs::create_dir_all(dir)?;
    let path = dir.join(FILE);
    let size = fs::metadata(&path).map_or(0, |file| file.len());
    if size + line.len() as u64 >= MAX_SIZE {
        return fs::write(path, line);
    }
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(line.as_bytes())
}

/// The errors logged so far, by task and text. Both come from small fixed sets.
#[derive(Default)]
struct Errors(BTreeMap<(&'static str, String), Logged>);

struct Logged {
    at: Instant,
    solved: bool,
}

impl Errors {
    /// Whether to log this error now.
    fn is_new(&mut self, task: &'static str, error: &str, now: Instant) -> bool {
        let known = self.0.get_mut(&(task, error.to_owned()));
        if let Some(logged) = known
            && !(logged.solved && now.duration_since(logged.at) >= PAUSE)
        {
            logged.solved = false;
            return false;
        }
        let logged = Logged {
            at: now,
            solved: false,
        };
        self.0.insert((task, error.to_owned()), logged);
        true
    }

    fn solved(&mut self, task: &'static str) {
        for ((of, _), logged) in &mut self.0 {
            logged.solved |= *of == task;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("notchly-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn log_stays_under_1mb() {
        let dir = folder("log-size");
        fs::create_dir(&dir).unwrap();
        let path = dir.join("notchly.log");
        fs::write(&path, vec![b'x'; 1_048_570]).unwrap();
        write(&dir, "error baru");
        assert!(fs::metadata(&path).unwrap().len() < 1_048_576);
        assert!(fs::read_to_string(&path).unwrap().contains("error baru"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn adds_lines_with_a_timestamp() {
        let dir = folder("log-lines");
        write(&dir, "satu");
        write(&dir, "dua");
        let text = fs::read_to_string(dir.join("notchly.log")).unwrap();
        let lines: Vec<_> = text.lines().map(|line| line.split_at(20)).collect();
        assert_eq!([lines[0].1, lines[1].1], ["satu", "dua"]);
        let digits = lines[0].0.replace(|c: char| c.is_ascii_digit(), "0");
        assert_eq!(digits, "0000-00-00 00:00:00 ");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn logs_a_lasting_error_once() {
        let start = Instant::now();
        let mut errors = Errors::default();
        assert!(errors.is_new("a", "1", start));
        for second in 0..600 {
            let now = start + Duration::from_secs(second);
            assert!(!errors.is_new("a", "1", now));
        }
        // Errors that take turns are not new either.
        assert!(errors.is_new("a", "2", start));
        assert!(errors.is_new("b", "1", start));
        assert!(!errors.is_new("a", "1", start));
        assert!(!errors.is_new("a", "2", start));
    }

    #[test]
    fn logs_an_error_again_after_it_was_solved() {
        let start = Instant::now();
        let mut errors = Errors::default();
        assert!(errors.is_new("a", "1", start));
        assert!(errors.is_new("b", "1", start));
        errors.solved("a");
        // Not yet: it could come and go with every frame.
        assert!(!errors.is_new("a", "1", start + PAUSE / 2));
        errors.solved("a");
        assert!(errors.is_new("a", "1", start + PAUSE));
        assert!(!errors.is_new("a", "1", start + PAUSE * 3));
        assert!(!errors.is_new("b", "1", start + PAUSE * 3));
    }
}
