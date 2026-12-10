//! Cross-platform file deletion engine for Duplicate Nuker.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::scanner::{DuplicateItem, ProgressCallback};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeleteErrorKind {
    PermissionDenied,
    InUse,
    NotFound,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteOutcome {
    pub deleted: bool,
    pub scheduled_on_reboot: bool,
    pub method: String,
    pub error_kind: Option<DeleteErrorKind>,
    pub message: String,
    pub locking_processes: Vec<String>,
}

impl DeleteOutcome {
    pub fn success(method: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            deleted: true,
            scheduled_on_reboot: false,
            method: method.into(),
            error_kind: None,
            message: message.into(),
            locking_processes: Vec::new(),
        }
    }

    pub fn reboot_scheduled(message: impl Into<String>, locking_processes: Vec<String>) -> Self {
        Self {
            deleted: false,
            scheduled_on_reboot: true,
            method: "MoveFileExW(DELAY_UNTIL_REBOOT)".to_string(),
            error_kind: Some(DeleteErrorKind::InUse),
            message: message.into(),
            locking_processes,
        }
    }

    pub fn failure(
        kind: DeleteErrorKind,
        message: impl Into<String>,
        locking_processes: Vec<String>,
    ) -> Self {
        Self {
            deleted: false,
            scheduled_on_reboot: false,
            method: "failed".to_string(),
            error_kind: Some(kind),
            message: message.into(),
            locking_processes,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteFailure {
    pub path: PathBuf,
    pub message: String,
    pub error_kind: DeleteErrorKind,
    pub locking_processes: Vec<String>,
    pub scheduled_on_reboot: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct DeleteOptions {
    pub use_recycle_bin: bool,
    pub force_unlock_in_use: bool,
}

impl Default for DeleteOptions {
    fn default() -> Self {
        Self {
            use_recycle_bin: true,
            force_unlock_in_use: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteReport {
    pub deleted_count: usize,
    pub failed_count: usize,
    pub scheduled_reboot_count: usize,
    pub freed_bytes: u64,
    pub errors: Vec<DeleteFailure>,
    pub percent_deleted: f64,
    pub removed_empty_dirs: usize,
    pub needs_macos_permission_help: bool,
    pub cancelled: bool,
}

/// Format deletion percentage matching original Python formatting:
/// whole percent when within 0.05 of an integer, else 1 decimal place.
pub fn format_percent(percent_deleted: f64) -> (String, String) {
    let rounded = percent_deleted.round();
    if (percent_deleted - rounded).abs() < 0.05 {
        let pct_int = rounded as i64;
        (format!("{pct_int}%"), format!("{pct_int} percent"))
    } else {
        (
            format!("{percent_deleted:.1}%"),
            format!("{percent_deleted:.1} percent"),
        )
    }
}

/// Robustly delete a file using OS-appropriate Recycle Bin / Trash and permission/lock bypass.
pub fn delete_file_robust(filepath: &Path, options: DeleteOptions) -> DeleteOutcome {
    if !filepath.exists() {
        return DeleteOutcome::success("already_absent", "Already deleted");
    }

    #[cfg(windows)]
    {
        crate::deleter_windows::delete_file_windows(filepath, options)
    }
    #[cfg(target_os = "macos")]
    {
        crate::deleter_macos::delete_file_macos(filepath, options)
    }
    #[cfg(target_os = "linux")]
    {
        crate::deleter_linux::delete_file_linux(filepath, options)
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        delete_file_generic(filepath, options)
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn delete_file_generic(filepath: &Path, options: DeleteOptions) -> DeleteOutcome {
    if options.use_recycle_bin {
        if trash::delete(filepath).is_ok() && !filepath.exists() {
            return DeleteOutcome::success("trash", "Moved to Trash");
        }
    }
    match fs::remove_file(filepath) {
        Ok(()) => DeleteOutcome::success("remove_file", "Permanently deleted"),
        Err(e) => {
            let kind = if e.kind() == std::io::ErrorKind::PermissionDenied {
                DeleteErrorKind::PermissionDenied
            } else {
                DeleteErrorKind::Other
            };
            DeleteOutcome::failure(kind, e.to_string(), Vec::new())
        }
    }
}

/// Recursively remove empty subdirectories within `folder_path` (never removing `folder_path` itself).
pub fn remove_empty_folders(folder_path: &Path) -> usize {
    if !folder_path.is_dir() {
        return 0;
    }

    let mut dirs_to_check = Vec::new();
    let mut stack = vec![folder_path.to_path_buf()];
    let root_canon = fs::canonicalize(folder_path).unwrap_or_else(|_| folder_path.to_path_buf());

    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if !ft.is_symlink() && ft.is_dir() {
                let path = entry.path();
                dirs_to_check.push(path.clone());
                stack.push(path);
            }
        }
    }

    // Bottom-up removal: reverse order of discovery guarantees deepest subdirectories come first.
    let mut removed_count = 0usize;
    for dir in dirs_to_check.into_iter().rev() {
        let dir_canon = fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if dir_canon == root_canon {
            continue;
        }
        let is_empty = match fs::read_dir(&dir) {
            Ok(mut rd) => rd.next().is_none(),
            Err(_) => false,
        };
        if is_empty {
            #[cfg(windows)]
            crate::deleter_windows::clear_file_attributes(&dir);

            if fs::remove_dir(&dir).is_ok() {
                removed_count += 1;
                log::info!("Removed empty directory: {}", dir.display());
            }
        }
    }

    removed_count
}

pub struct DuplicateDeleter {
    pub items_to_delete: Vec<DuplicateItem>,
    pub options: DeleteOptions,
    pub remove_empty_dirs: bool,
    pub target_base_dir: Option<PathBuf>,
    pub total_folder_files: usize,
    cancel_flag: Arc<AtomicBool>,
}

impl DuplicateDeleter {
    pub fn new(
        items_to_delete: Vec<DuplicateItem>,
        options: DeleteOptions,
        remove_empty_dirs: bool,
        target_base_dir: Option<PathBuf>,
        total_folder_files: usize,
    ) -> Self {
        Self {
            items_to_delete,
            options,
            remove_empty_dirs,
            target_base_dir,
            total_folder_files,
            cancel_flag: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn cancel_handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel_flag)
    }

    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel_flag.load(Ordering::SeqCst)
    }

    pub fn run(&self, progress_cb: Option<ProgressCallback<'_>>) -> DeleteReport {
        let total = self.items_to_delete.len();
        if total == 0 {
            if let Some(cb) = progress_cb {
                cb(100, 100, "No files selected for deletion.");
            }
            return DeleteReport {
                deleted_count: 0,
                failed_count: 0,
                scheduled_reboot_count: 0,
                freed_bytes: 0,
                errors: Vec::new(),
                percent_deleted: 0.0,
                removed_empty_dirs: 0,
                needs_macos_permission_help: false,
                cancelled: false,
            };
        }

        #[cfg(windows)]
        let _com_guard = crate::deleter_windows::init_com_thread();

        let mut deleted_count = 0usize;
        let mut failed_count = 0usize;
        let mut scheduled_reboot_count = 0usize;
        let mut freed_bytes = 0u64;
        let mut errors: Vec<DeleteFailure> = Vec::new();
        let mut needs_macos_permission_help = false;

        for (idx, item) in self.items_to_delete.iter().enumerate() {
            if self.is_cancelled() {
                log::info!("Deletion cancelled by user.");
                break;
            }

            let progress_pct = ((idx * 90) / total) as u32;
            if let Some(cb) = progress_cb {
                cb(
                    progress_pct,
                    total as u32,
                    &format!("Deleting ({}/{}): {}", idx + 1, total, item.file_name),
                );
            }

            let outcome = delete_file_robust(&item.target_path, self.options);
            if outcome.deleted {
                deleted_count += 1;
                freed_bytes += item.file_size;
                log::info!(
                    "Successfully deleted ({}/{} via {}): {}",
                    deleted_count,
                    total,
                    outcome.method,
                    item.target_path.display()
                );
            } else {
                failed_count += 1;
                if outcome.scheduled_on_reboot {
                    scheduled_reboot_count += 1;
                }
                let kind = outcome.error_kind.unwrap_or(DeleteErrorKind::Other);
                if cfg!(target_os = "macos") && kind == DeleteErrorKind::PermissionDenied {
                    needs_macos_permission_help = true;
                }
                log::error!(
                    "Failed to delete {}: {}",
                    item.target_path.display(),
                    outcome.message
                );
                errors.push(DeleteFailure {
                    path: item.target_path.clone(),
                    message: outcome.message,
                    error_kind: kind,
                    locking_processes: outcome.locking_processes,
                    scheduled_on_reboot: outcome.scheduled_on_reboot,
                });
            }
        }

        let mut removed_empty_dirs = 0usize;
        if self.remove_empty_dirs && !self.is_cancelled() {
            if let Some(ref base_dir) = self.target_base_dir {
                if let Some(cb) = progress_cb {
                    cb(95, total as u32, "Cleaning up empty directories...");
                }
                removed_empty_dirs = remove_empty_folders(base_dir);
            }
        }

        let total_in_folder = if self.total_folder_files > 0 {
            self.total_folder_files
        } else {
            total
        };
        let percent_deleted = if total_in_folder > 0 {
            (deleted_count as f64 / total_in_folder as f64) * 100.0
        } else {
            0.0
        };

        let cancelled = self.is_cancelled();
        if let Some(cb) = progress_cb {
            if !cancelled {
                let (pct_formatted, _) = format_percent(percent_deleted);
                cb(
                    100,
                    100,
                    &format!(
                        "Completed: Deleted {deleted_count} files ({pct_formatted} of folder). Failed: {failed_count}."
                    ),
                );
            }
        }

        DeleteReport {
            deleted_count,
            failed_count,
            scheduled_reboot_count,
            freed_bytes,
            errors,
            percent_deleted,
            removed_empty_dirs,
            needs_macos_permission_help,
            cancelled,
        }
    }
}
