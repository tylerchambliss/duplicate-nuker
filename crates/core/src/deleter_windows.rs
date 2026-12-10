//! Windows-specific deletion engine with extended-length paths, attribute clearing,
//! Recycle Bin (trash + SHFileOperationW), NTFS POSIX delete semantics, ACL permission repair,
//! Windows Restart Manager lock inspection/release, and MoveFileExW reboot fallback.

use std::ffi::OsStr;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::thread;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION,
    ERROR_MORE_DATA, ERROR_SHARING_VIOLATION, ERROR_SUCCESS, GENERIC_ALL, HANDLE,
    INVALID_HANDLE_VALUE, LUID, S_FALSE, S_OK,
};
use windows_sys::Win32::Security::Authorization::{
    SetEntriesInAclW, SetNamedSecurityInfoW, EXPLICIT_ACCESS_W, GRANT_ACCESS,
    SE_FILE_OBJECT, TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W,
};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, GetTokenInformation, LookupPrivilegeValueW, TokenUser, ACL,
    DACL_SECURITY_INFORMATION, LUID_AND_ATTRIBUTES, NO_INHERITANCE, OWNER_SECURITY_INFORMATION,
    SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, DeleteFileW, FileDispositionInfo, FileDispositionInfoEx, MoveFileExW,
    SetFileAttributesW, SetFileInformationByHandle, DELETE, FILE_ATTRIBUTE_NORMAL,
    FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    FILE_DISPOSITION_FLAG_POSIX_SEMANTICS, FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, MOVEFILE_DELAY_UNTIL_REBOOT, OPEN_EXISTING,
};
use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows_sys::Win32::System::RestartManager::{
    RmCritical, RmEndSession, RmForceShutdown, RmGetList, RmRegisterResources, RmShutdown,
    RmStartSession, CCH_RM_SESSION_KEY, RM_PROCESS_INFO,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::UI::Shell::{
    SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE,
    SHFILEOPSTRUCTW,
};

use crate::deleter::{DeleteErrorKind, DeleteOptions, DeleteOutcome};

pub struct ComGuard {
    initialized: bool,
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.initialized {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// Initialize COM on the calling thread for Windows Shell operations.
pub fn init_com_thread() -> ComGuard {
    let hr = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
    ComGuard {
        initialized: hr == S_OK || hr == S_FALSE,
    }
}

/// Convert a Rust path to a null-terminated UTF-16 `\\?\` extended path string.
pub fn to_extended_wide(path: &Path) -> Vec<u16> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let s = abs.to_string_lossy();
    let ext = if s.starts_with(r"\\?\") {
        s.into_owned()
    } else if let Some(unc_rest) = s.strip_prefix(r"\\") {
        format!(r"\\?\UNC\{unc_rest}")
    } else {
        format!(r"\\?\{s}")
    };
    OsStr::new(&ext)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn to_abs_wide_double_null(path: &Path) -> Vec<u16> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    abs.as_os_str()
        .encode_wide()
        .chain([0u16, 0u16])
        .collect()
}

/// Clear Read-Only, Hidden, and System attributes so Windows does not block deletion.
pub fn clear_file_attributes(path: &Path) {
    if let Ok(meta) = fs::metadata(path) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            perms.set_readonly(false);
            let _ = fs::set_permissions(path, perms);
        }
    }
    let ext = to_extended_wide(path);
    unsafe {
        SetFileAttributesW(ext.as_ptr(), FILE_ATTRIBUTE_NORMAL);
    }
}

fn recycle_with_trash(path: &Path) -> bool {
    for attempt in 0..3 {
        if trash::delete(path).is_ok() && !path.exists() {
            return true;
        }
        if !path.exists() {
            return true;
        }
        if attempt < 2 {
            thread::sleep(Duration::from_millis(80 * (attempt as u64 + 1)));
        }
    }
    false
}

fn recycle_with_shell_api(path: &Path) -> bool {
    let _com = init_com_thread();
    let p_from = to_abs_wide_double_null(path);
    let mut fileop = SHFILEOPSTRUCTW {
        hwnd: null_mut(),
        wFunc: FO_DELETE,
        pFrom: p_from.as_ptr(),
        pTo: null(),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI) as u16,
        fAnyOperationsAborted: 0,
        hNameMappings: null_mut(),
        lpszProgressTitle: null(),
    };
    let res = unsafe { SHFileOperationW(&mut fileop) };
    res == 0 && fileop.fAnyOperationsAborted == 0 && !path.exists()
}

/// Attempt NTFS POSIX delete semantics via `SetFileInformationByHandle`.
/// This allows deleting files that are currently opened with `FILE_SHARE_DELETE`
/// (e.g. Windows Defender, Search Indexer, Explorer preview, media taggers) and
/// unlinks the directory entry immediately even while read handles remain open.
fn try_posix_delete(ext_wide: &[u16], path: &Path) -> Result<(), u32> {
    let handle = unsafe {
        CreateFileW(
            ext_wide.as_ptr(),
            DELETE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            null_mut(),
        )
    };

    if handle == INVALID_HANDLE_VALUE {
        return Err(unsafe { GetLastError() });
    }

    let mut disp_ex = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_FLAG_DELETE
            | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS
            | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    };

    let ok_ex = unsafe {
        SetFileInformationByHandle(
            handle,
            FileDispositionInfoEx,
            &mut disp_ex as *mut _ as *const _,
            std::mem::size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
        )
    };

    if ok_ex == 0 {
        // Fallback for filesystems/Windows versions not supporting FileDispositionInfoEx (e.g. FAT32/exFAT)
        let mut disp = FILE_DISPOSITION_INFO { DeleteFile: 1 };
        let ok_std = unsafe {
            SetFileInformationByHandle(
                handle,
                FileDispositionInfo,
                &mut disp as *mut _ as *const _,
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        };
        if ok_std == 0 {
            let err = unsafe { GetLastError() };
            unsafe {
                CloseHandle(handle);
            }
            return Err(err);
        }
    }

    unsafe {
        CloseHandle(handle);
    }

    if !path.exists() {
        Ok(())
    } else {
        // File might be pending deletion until another open handle closes
        Err(ERROR_SHARING_VIOLATION)
    }
}

fn enable_privilege(priv_name: &str) {
    let mut token: HANDLE = null_mut();
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token) };
    if ok == 0 || token.is_null() {
        return;
    }

    let wide = to_wide(priv_name);
    let mut luid = LUID {
        LowPart: 0,
        HighPart: 0,
    };
    if unsafe { LookupPrivilegeValueW(null(), wide.as_ptr(), &mut luid) } != 0 {
        let mut tp = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: SE_PRIVILEGE_ENABLED,
            }],
        };
        unsafe {
            AdjustTokenPrivileges(token, 0, &mut tp, 0, null_mut(), null_mut());
        }
    }

    unsafe {
        CloseHandle(token);
    }
}

/// Grant the current user full control (and take ownership if permitted) to bypass restrictive ACLs.
fn try_grant_current_user_delete_acl(path: &Path) -> bool {
    enable_privilege("SeTakeOwnershipPrivilege");
    enable_privilege("SeRestorePrivilege");

    let mut token: HANDLE = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0
        || token.is_null()
    {
        return false;
    }

    let mut needed = 0u32;
    unsafe {
        GetTokenInformation(token, TokenUser, null_mut(), 0, &mut needed);
    }
    if needed == 0 {
        unsafe {
            CloseHandle(token);
        }
        return false;
    }

    let mut buf = vec![0u8; needed as usize];
    if unsafe { GetTokenInformation(token, TokenUser, buf.as_mut_ptr() as *mut _, needed, &mut needed) }
        == 0
    {
        unsafe {
            CloseHandle(token);
        }
        return false;
    }
    unsafe {
        CloseHandle(token);
    }

    let token_user = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
    let user_sid = token_user.User.Sid;

    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut wide_path = to_wide(&abs.to_string_lossy());

    // Best-effort ownership change (succeeds if elevated / SeTakeOwnershipPrivilege enabled)
    unsafe {
        SetNamedSecurityInfoW(
            wide_path.as_mut_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            user_sid,
            null_mut(),
            null_mut(),
            null_mut(),
        );
    }

    let mut ea = EXPLICIT_ACCESS_W {
        grfAccessPermissions: GENERIC_ALL | DELETE,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: NO_INHERITANCE,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: null_mut(),
            MultipleTrusteeOperation: 0,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_USER,
            ptstrName: user_sid as *mut u16,
        },
    };

    let mut new_dacl: *mut ACL = null_mut();
    let acl_res = unsafe { SetEntriesInAclW(1, &mut ea, null_mut(), &mut new_dacl) };
    if acl_res != ERROR_SUCCESS || new_dacl.is_null() {
        return false;
    }

    let sec_res = unsafe {
        SetNamedSecurityInfoW(
            wide_path.as_mut_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            new_dacl,
            null_mut(),
        )
    };

    unsafe {
        LocalFree(new_dacl as _);
    }

    sec_res == ERROR_SUCCESS
}

fn is_protected_process(name: &str, pid: u32, app_type: i32) -> bool {
    if pid <= 4 || pid == std::process::id() || app_type == RmCritical {
        return true;
    }
    let lower = name.to_lowercase();
    matches!(
        lower.as_str(),
        "explorer.exe"
            | "windows explorer"
            | "csrss.exe"
            | "lsass.exe"
            | "winlogon.exe"
            | "services.exe"
            | "dwm.exe"
            | "svchost.exe"
            | "system"
    )
}

/// Inspect locking processes using Windows Restart Manager and optionally force-close
/// non-critical locks when `force_unlock` is true.
fn inspect_and_optionally_unlock(path: &Path, force_unlock: bool) -> (Vec<String>, bool) {
    let mut session = 0u32;
    let mut session_key = [0u16; (CCH_RM_SESSION_KEY + 1) as usize];
    let start_res = unsafe { RmStartSession(&mut session, 0, session_key.as_mut_ptr()) };
    if start_res != ERROR_SUCCESS {
        return (Vec::new(), false);
    }

    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let wide_path = to_wide(&abs.to_string_lossy());
    let resources = [wide_path.as_ptr()];

    let reg_res = unsafe { RmRegisterResources(session, 1, resources.as_ptr(), 0, null(), 0, null()) };
    if reg_res != ERROR_SUCCESS {
        unsafe {
            RmEndSession(session);
        }
        return (Vec::new(), false);
    }

    let mut proc_info_needed = 0u32;
    let mut proc_info_count = 0u32;
    let mut reboot_reasons = 0u32;

    let mut res = unsafe {
        RmGetList(
            session,
            &mut proc_info_needed,
            &mut proc_info_count,
            null_mut(),
            &mut reboot_reasons,
        )
    };

    let mut procs: Vec<RM_PROCESS_INFO> = Vec::new();
    if res == ERROR_MORE_DATA && proc_info_needed > 0 {
        proc_info_count = proc_info_needed;
        procs.resize(proc_info_count as usize, unsafe { std::mem::zeroed() });
        res = unsafe {
            RmGetList(
                session,
                &mut proc_info_needed,
                &mut proc_info_count,
                procs.as_mut_ptr(),
                &mut reboot_reasons,
            )
        };
        if res == ERROR_SUCCESS {
            procs.truncate(proc_info_count as usize);
        } else {
            procs.clear();
        }
    }

    let mut names = Vec::new();
    let mut all_safe_to_close = !procs.is_empty();

    for p in &procs {
        let len = p.strAppName.iter().position(|&c| c == 0).unwrap_or(p.strAppName.len());
        let app_name = String::from_utf16_lossy(&p.strAppName[..len]);
        let pid = p.Process.dwProcessId;
        if is_protected_process(&app_name, pid, p.ApplicationType) {
            all_safe_to_close = false;
        }
        names.push(format!("{app_name} (PID {pid})"));
    }

    let mut shut_down_ok = false;
    if force_unlock && all_safe_to_close {
        log::warn!(
            "Restart Manager shutting down non-critical locking processes for {}: {:?}",
            path.display(),
            names
        );
        let shut_res = unsafe { RmShutdown(session, RmForceShutdown as u32, None) };
        shut_down_ok = shut_res == ERROR_SUCCESS;
    }

    unsafe {
        RmEndSession(session);
    }

    (names, shut_down_ok)
}

fn try_basic_and_posix_delete(path: &Path, ext_wide: &[u16]) -> Result<&'static str, u32> {
    if fs::remove_file(path).is_ok() && !path.exists() {
        return Ok("std::fs::remove_file");
    }

    if unsafe { DeleteFileW(ext_wide.as_ptr()) } != 0 && !path.exists() {
        return Ok("DeleteFileW");
    }

    match try_posix_delete(ext_wide, path) {
        Ok(()) => Ok("POSIX SetFileInformationByHandle"),
        Err(err) => Err(err),
    }
}

pub fn delete_file_permanent_windows(path: &Path, force_unlock: bool) -> DeleteOutcome {
    clear_file_attributes(path);
    let ext_wide = to_extended_wide(path);

    // Tier 1: Standard remove + DeleteFileW + NTFS POSIX delete (with short retry for transient AV locks)
    let mut last_err = 0u32;
    for attempt in 0..3 {
        match try_basic_and_posix_delete(path, &ext_wide) {
            Ok(method) => return DeleteOutcome::success(method, "Permanently deleted"),
            Err(err) => {
                last_err = err;
                if attempt < 2 && (err == ERROR_SHARING_VIOLATION || err == ERROR_LOCK_VIOLATION) {
                    thread::sleep(Duration::from_millis(80 * (attempt as u64 + 1)));
                } else {
                    break;
                }
            }
        }
    }

    // Tier 2: ACL / Ownership bypass if access denied (or if forced)
    if last_err == ERROR_ACCESS_DENIED || force_unlock {
        if try_grant_current_user_delete_acl(path) {
            clear_file_attributes(path);
            if let Ok(method) = try_basic_and_posix_delete(path, &ext_wide) {
                return DeleteOutcome::success(
                    format!("{method} (ACL repaired)"),
                    "Permanently deleted after permission repair",
                );
            }
            last_err = unsafe { GetLastError() };
        }
    }

    // Tier 3: Inspect locking processes via Restart Manager & close non-critical holders if allowed
    let (locking_procs, unlocked) = inspect_and_optionally_unlock(path, force_unlock);
    if unlocked {
        clear_file_attributes(path);
        if let Ok(method) = try_basic_and_posix_delete(path, &ext_wide) {
            return DeleteOutcome::success(
                format!("{method} (Restart Manager unlocked)"),
                "Permanently deleted after releasing file lock",
            );
        }
        last_err = unsafe { GetLastError() };
    }

    if !path.exists() {
        return DeleteOutcome::success("removed", "Permanently deleted");
    }

    // Tier 4: Schedule deletion on next reboot if locked and force_unlock is enabled
    if force_unlock {
        let reboot_ok = unsafe { MoveFileExW(ext_wide.as_ptr(), null(), MOVEFILE_DELAY_UNTIL_REBOOT) };
        if reboot_ok != 0 {
            let lock_note = if locking_procs.is_empty() {
                "file in use".to_string()
            } else {
                format!("locked by {}", locking_procs.join(", "))
            };
            return DeleteOutcome::reboot_scheduled(
                format!("Scheduled for deletion on reboot ({lock_note})"),
                locking_procs,
            );
        }
    }

    let kind = if last_err == ERROR_ACCESS_DENIED {
        DeleteErrorKind::PermissionDenied
    } else if last_err == ERROR_SHARING_VIOLATION || last_err == ERROR_LOCK_VIOLATION {
        DeleteErrorKind::InUse
    } else {
        DeleteErrorKind::Other
    };

    let proc_info = if locking_procs.is_empty() {
        String::new()
    } else {
        format!("; locked by: {}", locking_procs.join(", "))
    };

    DeleteOutcome::failure(
        kind,
        format!("Access denied or file locked (WinError {last_err}{proc_info})"),
        locking_procs,
    )
}

pub fn delete_file_windows(path: &Path, options: DeleteOptions) -> DeleteOutcome {
    clear_file_attributes(path);

    if options.use_recycle_bin {
        if recycle_with_trash(path) {
            return DeleteOutcome::success("Recycle Bin (trash)", "Recycled");
        }
        if recycle_with_shell_api(path) {
            return DeleteOutcome::success("Recycle Bin (SHFileOperationW)", "Recycled");
        }

        // Fallback to direct permanent deletion when Recycle Bin is unsupported (network share/USB/locked)
        log::warn!(
            "Recycle bin failed or unsupported for {}, falling back to permanent delete.",
            path.display()
        );
        let outcome = delete_file_permanent_windows(path, options.force_unlock_in_use);
        if outcome.deleted {
            return DeleteOutcome::success(
                outcome.method,
                "Deleted (Recycle Bin unavailable or bypassed)",
            );
        }
        return outcome;
    }

    delete_file_permanent_windows(path, options.force_unlock_in_use)
}
