//! Cross-platform desktop shell helpers (reveal file in Explorer/Finder/File Manager, macOS settings).

use std::path::Path;
use std::process::Command;

pub fn file_manager_name() -> &'static str {
    if cfg!(windows) {
        "Windows Explorer"
    } else if cfg!(target_os = "macos") {
        "Finder"
    } else {
        "File Manager"
    }
}

/// Reveal `path` in the OS native file manager (highlighting the file when supported).
pub fn reveal_in_file_manager(path: &Path) -> bool {
    if !path.exists() {
        return false;
    }

    #[cfg(windows)]
    {
        let norm = path.to_string_lossy().replace('/', "\\");
        let arg = format!("/select,{norm}");
        return Command::new("explorer").arg(arg).spawn().is_ok();
    }

    #[cfg(target_os = "macos")]
    {
        return Command::new("open").arg("-R").arg(path).spawn().is_ok();
    }

    #[cfg(target_os = "linux")]
    {
        let parent = path.parent().unwrap_or(path);
        return Command::new("xdg-open").arg(parent).spawn().is_ok();
    }

    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = path;
        false
    }
}

/// On macOS, open System Settings -> Privacy & Security -> Full Disk Access.
#[cfg(target_os = "macos")]
pub fn open_macos_full_disk_access_settings() {
    let _ = Command::new("open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles")
        .spawn();
}
