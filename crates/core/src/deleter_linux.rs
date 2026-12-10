//! Linux-specific deletion engine with Freedesktop Trash support and permission clearing.

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crate::deleter::{DeleteErrorKind, DeleteOptions, DeleteOutcome};

fn ensure_writable(path: &Path) {
    if let Ok(meta) = fs::metadata(path) {
        let mode = meta.permissions().mode();
        if mode & 0o200 == 0 {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o200));
        }
    }
}

pub fn delete_file_linux(path: &Path, options: DeleteOptions) -> DeleteOutcome {
    ensure_writable(path);

    if options.use_recycle_bin {
        match trash::delete(path) {
            Ok(()) if !path.exists() => {
                return DeleteOutcome::success("Freedesktop Trash", "Moved to Trash");
            }
            Ok(()) => {}
            Err(e) => {
                log::warn!(
                    "Trash unavailable for {} ({}), falling back to permanent delete.",
                    path.display(),
                    e
                );
            }
        }
    }

    match fs::remove_file(path) {
        Ok(()) => DeleteOutcome::success("unlink", "Permanently deleted"),
        Err(e) => {
            let kind = match e.kind() {
                ErrorKind::PermissionDenied => DeleteErrorKind::PermissionDenied,
                ErrorKind::NotFound => return DeleteOutcome::success("already_absent", "Already deleted"),
                _ => DeleteErrorKind::Other,
            };
            DeleteOutcome::failure(kind, format!("Failed to delete: {e}"), Vec::new())
        }
    }
}
