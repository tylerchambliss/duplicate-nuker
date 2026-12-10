//! Core duplicate scanning, deletion, and logging library for Duplicate Nuker.

pub mod deleter;
#[cfg(target_os = "linux")]
pub mod deleter_linux;
#[cfg(target_os = "macos")]
pub mod deleter_macos;
#[cfg(windows)]
pub mod deleter_windows;
pub mod logging;
pub mod scanner;

pub use deleter::{
    delete_file_robust, format_percent, remove_empty_folders, DeleteErrorKind, DeleteFailure,
    DeleteOptions, DeleteOutcome, DeleteReport, DuplicateDeleter,
};
pub use scanner::{
    collect_files, format_size, get_file_stem, DeleteFrom, DuplicateItem, DuplicateScanner,
    MatchMode, ProgressCallback, ScanResult,
};
