//! macOS-specific deletion engine with BSD flag clearing, Trash support,
//! and Full Disk Access / TCC permission error detection & guidance.

use std::ffi::CString;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crate::deleter::{DeleteErrorKind, DeleteOptions, DeleteOutcome};

pub const MACOS_PERMISSION_HELP_GUI: &str = "\
macOS Permission Required to Delete Files

Duplicate Nuker was blocked by macOS privacy or file permissions while attempting to delete one or more files.

How to fix this on macOS:
1. Open System Settings -> Privacy & Security -> Full Disk Access.
2. Enable 'Duplicate Nuker' (or click '+' to add Duplicate Nuker.app).
3. Also check Privacy & Security -> Files and Folders and ensure Duplicate Nuker has access to Desktop, Documents, Downloads, or Removable Volumes.
4. If the file is marked Locked in Finder (Get Info -> Locked), uncheck Locked or unlock the parent folder.
5. Quit and reopen Duplicate Nuker, then try deleting again.";

pub const MACOS_PERMISSION_HELP_CLI: &str = "\
macOS Permission Required:
  1. Open System Settings -> Privacy & Security -> Full Disk Access.
  2. Enable access for your terminal app (Terminal, iTerm2, Ghostty, etc.) or duplicate-nuker-cli.
  3. Also check Privacy & Security -> Files and Folders for Desktop/Documents/Downloads/Removable Volumes.
  4. If a file has the BSD 'uchg' (immutable) flag, run: chflags nouchg <file>";

fn clear_macos_flags_and_perms(path: &Path) {
    if let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) {
        unsafe {
            // Clear user-immutable / append-only flags (UF_IMMUTABLE / UF_APPEND) best-effort
            libc::chflags(c_path.as_ptr(), 0);
        }
    }
    if let Ok(meta) = fs::metadata(path) {
        let mode = meta.permissions().mode();
        if mode & 0o200 == 0 {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o200));
        }
    }
}

fn is_permission_error_message(msg: &str) -> bool {
    let lower = msg.to_lowercase();
    lower.contains("permission denied")
        || lower.contains("operation not permitted")
        || lower.contains("os error 1")
        || lower.contains("os error 13")
        || lower.contains("-5000")
        || lower.contains("not authorized")
}

pub fn delete_file_macos(path: &Path, options: DeleteOptions) -> DeleteOutcome {
    clear_macos_flags_and_perms(path);

    if options.use_recycle_bin {
        match trash::delete(path) {
            Ok(()) if !path.exists() => {
                return DeleteOutcome::success("macOS Trash", "Moved to Trash");
            }
            Ok(()) => {}
            Err(e) => {
                let err_str = e.to_string();
                if is_permission_error_message(&err_str) {
                    return DeleteOutcome::failure(
                        DeleteErrorKind::PermissionDenied,
                        format!("macOS permission denied moving to Trash: {err_str}"),
                        Vec::new(),
                    );
                }
                log::warn!(
                    "Trash unavailable for {} ({}), falling back to permanent delete.",
                    path.display(),
                    err_str
                );
            }
        }
    }

    match fs::remove_file(path) {
        Ok(()) => DeleteOutcome::success("unlink", "Deleted"),
        Err(e) => {
            let kind = match e.kind() {
                ErrorKind::PermissionDenied => DeleteErrorKind::PermissionDenied,
                ErrorKind::NotFound => return DeleteOutcome::success("already_absent", "Already deleted"),
                _ => {
                    if is_permission_error_message(&e.to_string()) {
                        DeleteErrorKind::PermissionDenied
                    } else {
                        DeleteErrorKind::Other
                    }
                }
            };
            DeleteOutcome::failure(kind, format!("Failed to delete: {e}"), Vec::new())
        }
    }
}
