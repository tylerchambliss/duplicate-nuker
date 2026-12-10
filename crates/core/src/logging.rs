//! Cross-platform file + console logging (`duplicate_nuker.log`).

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use chrono::Local;
use log::{LevelFilter, Metadata, Record};

static LOGGER_INSTANCE: OnceLock<FileLogger> = OnceLock::new();

struct FileLogger {
    file: Option<Mutex<File>>,
    console: bool,
}

impl log::Log for FileLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= log::Level::Info
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let timestamp = Local::now().format("%Y-%m-%d %H:%M:%S,%3f");
        let file = record.file().unwrap_or("unknown");
        let line = record.line().unwrap_or(0);
        let formatted = format!(
            "{} [{}] ({}:{}) {}\n",
            timestamp,
            record.level(),
            file,
            line,
            record.args()
        );

        if self.console {
            let _ = std::io::stderr().write_all(formatted.as_bytes());
        }

        if let Some(ref file_mutex) = self.file {
            if let Ok(mut f) = file_mutex.lock() {
                let _ = f.write_all(formatted.as_bytes());
                let _ = f.flush();
            }
        }
    }

    fn flush(&self) {
        if let Some(ref file_mutex) = self.file {
            if let Ok(mut f) = file_mutex.lock() {
                let _ = f.flush();
            }
        }
    }
}

/// Returns the resolved log file path, preferring a writable app/current dir and falling back
/// to the user's data/cache directory (important on macOS `.app` bundles and Linux `/usr/bin`).
pub fn resolve_log_path() -> PathBuf {
    let exe_dir_candidate = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("duplicate_nuker.log")));

    if let Some(ref candidate) = exe_dir_candidate {
        if OpenOptions::new()
            .create(true)
            .append(true)
            .open(candidate)
            .is_ok()
        {
            return candidate.clone();
        }
    }

    if let Some(data_dir) = dirs::data_local_dir().or_else(dirs::home_dir) {
        let app_dir = data_dir.join("DuplicateNuker");
        let _ = std::fs::create_dir_all(&app_dir);
        return app_dir.join("duplicate_nuker.log");
    }

    std::env::temp_dir().join("duplicate_nuker.log")
}

/// Initializes global logging once. Safe to call multiple times.
pub fn init_logging(console: bool) -> PathBuf {
    let log_path = resolve_log_path();
    let logger = LOGGER_INSTANCE.get_or_init(|| {
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .ok()
            .map(Mutex::new);
        FileLogger { file, console }
    });
    let _ = log::set_logger(logger);
    log::set_max_level(LevelFilter::Info);
    log_path
}
