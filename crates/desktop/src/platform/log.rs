//! A redacting file logger behind the `log` facade.
//!
//! Lines go to `torflix.log` in the log folder, which rolls over to
//! `torflix.1.log` at 5 MiB. Warnings and errors also go to stderr.
//! `TORFLIX_LOG` sets the level (`error`, `warn`, `info`, `debug`, `trace`;
//! `info` by default). Other crates log warnings and errors only.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use log::{Level, LevelFilter, Log, Metadata, Record};

use super::redact;

const ROLL_AT: u64 = 5 << 20;

struct Sink {
    file: Option<File>,
    written: u64,
}

struct Logger {
    path: PathBuf,
    level: LevelFilter,
    sink: Mutex<Sink>,
}

fn open(path: &Path) -> Option<(File, u64)> {
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .ok()?;
    let size = file.metadata().map(|m| m.len()).unwrap_or(0);
    Some((file, size))
}

impl Logger {
    fn roll(&self, sink: &mut Sink) {
        sink.file = None;
        let _ = std::fs::rename(&self.path, self.path.with_file_name("torflix.1.log"));
        if let Some((file, size)) = open(&self.path) {
            sink.file = Some(file);
            sink.written = size;
        }
    }
}

fn ours(target: &str) -> bool {
    target.starts_with("torflix")
}

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        let limit = if ours(metadata.target()) {
            self.level
        } else {
            LevelFilter::Warn
        };
        metadata.level() <= limit
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let message = record.args().to_string();
        let message = if redact::showing_sensitive() {
            message
        } else {
            redact::text(&message)
        };
        let line = format!(
            "{} {:<5} {}: {}\n",
            jiff::Timestamp::now().strftime("%Y-%m-%dT%H:%M:%S%.3fZ"),
            record.level(),
            record.target(),
            message.replace('\n', " "),
        );
        if record.level() <= Level::Warn {
            eprint!("{line}");
        }
        let Ok(mut sink) = self.sink.lock() else {
            return;
        };
        if sink.written + line.len() as u64 > ROLL_AT {
            self.roll(&mut sink);
        }
        if let Some(file) = &mut sink.file
            && file.write_all(line.as_bytes()).is_ok()
        {
            sink.written += line.len() as u64;
        }
    }

    fn flush(&self) {
        if let Ok(mut sink) = self.sink.lock()
            && let Some(file) = &mut sink.file
        {
            let _ = file.flush();
        }
    }
}

/// Install the logger. Without a writable log folder it logs to stderr only.
pub fn init(folder: &Path) {
    let level = std::env::var("TORFLIX_LOG")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(LevelFilter::Info);
    redact::show_sensitive(std::env::var("TORFLIX_LOG_SENSITIVE").is_ok_and(|v| v == "1"));
    let path = folder.join("torflix.log");
    let (file, written) = match open(&path) {
        Some((file, size)) => (Some(file), size),
        None => (None, 0),
    };
    let logger = Logger {
        path,
        level,
        sink: Mutex::new(Sink { file, written }),
    };
    if log::set_boxed_logger(Box::new(logger)).is_ok() {
        log::set_max_level(level.max(LevelFilter::Warn));
    }
}
