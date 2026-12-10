//! Cross-platform screen reader accessibility announcements (NVDA, JAWS, Narrator, VoiceOver).

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

static SPEECH_ENABLED: AtomicBool = AtomicBool::new(true);
static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);

pub fn set_speech_enabled(enabled: bool) {
    SPEECH_ENABLED.store(enabled, Ordering::SeqCst);
}

pub fn is_speech_enabled() -> bool {
    SPEECH_ENABLED.load(Ordering::SeqCst)
}

/// Store the native main window handle (HWND on Windows) for UIA notification events.
pub fn set_main_window_handle(hwnd: isize) {
    MAIN_HWND.store(hwnd, Ordering::SeqCst);
}

#[allow(dead_code)]
pub fn speak(text: &str, interrupt: bool) {
    if !is_speech_enabled() || text.is_empty() {
        return;
    }
    #[cfg(windows)]
    windows_impl::speak(text, interrupt);
    #[cfg(target_os = "macos")]
    macos_impl::announce(text, interrupt);
    #[cfg(target_os = "linux")]
    let _ = interrupt;
}

#[allow(dead_code)]
pub fn braille(text: &str) {
    if !is_speech_enabled() || text.is_empty() {
        return;
    }
    #[cfg(windows)]
    windows_impl::braille(text);
}

pub fn announce(text: &str, interrupt: bool) {
    if !is_speech_enabled() || text.is_empty() {
        return;
    }
    #[cfg(windows)]
    windows_impl::announce(text, interrupt);
    #[cfg(target_os = "macos")]
    macos_impl::announce(text, interrupt);
    #[cfg(target_os = "linux")]
    let _ = interrupt;
}

#[cfg(target_os = "macos")]
mod macos_impl {
    use std::ffi::CString;
    use std::os::raw::c_char;

    extern "C" {
        fn macos_announce_voiceover(msg: *const c_char, high_priority: bool);
    }

    pub fn announce(text: &str, interrupt: bool) {
        if let Ok(c_str) = CString::new(text) {
            unsafe {
                macos_announce_voiceover(c_str.as_ptr(), interrupt);
            }
        }
    }
}

#[cfg(windows)]
mod windows_impl {
    use std::ffi::{c_void, OsStr};
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::Ordering;
    use std::sync::OnceLock;

    use windows_sys::Win32::Foundation::{
        CloseHandle, HMODULE, HWND, MAX_PATH, S_OK, SysAllocString, SysFreeString,
    };
    use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows_sys::Win32::UI::Accessibility::{
        NotificationKind_ActionCompleted, NotificationProcessing_ImportantAll,
        NotificationProcessing_ImportantMostRecent, UiaClientsAreListening,
        UiaHostProviderFromHwnd, UiaRaiseNotificationEvent,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

    use super::MAIN_HWND;

    type FnTestIfRunning = unsafe extern "system" fn() -> u32;
    type FnSpeakText = unsafe extern "system" fn(*const u16) -> u32;
    type FnCancelSpeech = unsafe extern "system" fn() -> u32;
    type FnBrailleMessage = unsafe extern "system" fn(*const u16) -> u32;

    struct NvdaClient {
        _module: HMODULE,
        test_if_running: FnTestIfRunning,
        speak_text: FnSpeakText,
        cancel_speech: FnCancelSpeech,
        braille_message: FnBrailleMessage,
    }

    unsafe impl Send for NvdaClient {}
    unsafe impl Sync for NvdaClient {}

    static NVDA_CLIENT: OnceLock<Option<NvdaClient>> = OnceLock::new();

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn get_nvda_client() -> Option<&'static NvdaClient> {
        NVDA_CLIENT
            .get_or_init(|| unsafe {
                let dll_name = if cfg!(target_arch = "aarch64") {
                    "nvdaControllerClientARM64.dll"
                } else if cfg!(target_arch = "x86") {
                    "nvdaControllerClient32.dll"
                } else {
                    "nvdaControllerClient64.dll"
                };

                let wide_dll = to_wide(dll_name);
                let mut module = LoadLibraryW(wide_dll.as_ptr());
                if module.is_null() && cfg!(target_arch = "aarch64") {
                    // Fallback if ARM64 system carries 64-bit DLL
                    let fallback = to_wide("nvdaControllerClient64.dll");
                    module = LoadLibraryW(fallback.as_ptr());
                }
                if module.is_null() {
                    return None;
                }

                let p_test = GetProcAddress(module, b"nvdaController_testIfRunning\0".as_ptr());
                let p_speak = GetProcAddress(module, b"nvdaController_speakText\0".as_ptr());
                let p_cancel = GetProcAddress(module, b"nvdaController_cancelSpeech\0".as_ptr());
                let p_braille = GetProcAddress(module, b"nvdaController_brailleMessage\0".as_ptr());

                if let (Some(t), Some(s), Some(c), Some(b)) = (p_test, p_speak, p_cancel, p_braille)
                {
                    Some(NvdaClient {
                        _module: module,
                        test_if_running: std::mem::transmute(t),
                        speak_text: std::mem::transmute(s),
                        cancel_speech: std::mem::transmute(c),
                        braille_message: std::mem::transmute(b),
                    })
                } else {
                    None
                }
            })
            .as_ref()
    }

    fn try_nvda_speak(text: &str, interrupt: bool) -> bool {
        if let Some(nvda) = get_nvda_client() {
            unsafe {
                if (nvda.test_if_running)() == 0 {
                    if interrupt {
                        (nvda.cancel_speech)();
                    }
                    let wide = to_wide(text);
                    (nvda.speak_text)(wide.as_ptr());
                    return true;
                }
            }
        }
        false
    }

    fn try_nvda_braille(text: &str) -> bool {
        if let Some(nvda) = get_nvda_client() {
            unsafe {
                if (nvda.test_if_running)() == 0 {
                    let wide = to_wide(text);
                    (nvda.braille_message)(wide.as_ptr());
                    return true;
                }
            }
        }
        false
    }

    /// Release COM IUnknown pointer via its vtable (IUnknown::Release is slot 2).
    unsafe fn release_com_unknown(ptr: *mut c_void) {
        if ptr.is_null() {
            return;
        }
        let vtable = *(ptr as *const *const usize);
        let release_fn: unsafe extern "system" fn(*mut c_void) -> u32 =
            std::mem::transmute(*vtable.add(2));
        release_fn(ptr);
    }

    /// Raise a Windows UI Automation Notification Event (supported natively by NVDA, JAWS, and Narrator).
    fn raise_uia_notification(text: &str, interrupt: bool) {
        unsafe {
            if UiaClientsAreListening() == 0 {
                return;
            }
            let _ = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);

            let mut hwnd = MAIN_HWND.load(Ordering::SeqCst) as HWND;
            if hwnd.is_null() {
                hwnd = GetForegroundWindow();
            }
            if hwnd.is_null() {
                return;
            }

            let mut provider: *mut c_void = null_mut();
            let hr = UiaHostProviderFromHwnd(hwnd, &mut provider);
            if hr != S_OK || provider.is_null() {
                return;
            }

            let wide_msg = to_wide(text);
            let wide_activity = to_wide("DuplicateNukerAnnouncement");
            let bstr_msg = SysAllocString(wide_msg.as_ptr());
            let bstr_act = SysAllocString(wide_activity.as_ptr());

            if !bstr_msg.is_null() && !bstr_act.is_null() {
                let processing = if interrupt {
                    NotificationProcessing_ImportantMostRecent
                } else {
                    NotificationProcessing_ImportantAll
                };
                let _ = UiaRaiseNotificationEvent(
                    provider,
                    NotificationKind_ActionCompleted,
                    processing,
                    bstr_msg,
                    bstr_act,
                );
            }

            if !bstr_msg.is_null() {
                SysFreeString(bstr_msg);
            }
            if !bstr_act.is_null() {
                SysFreeString(bstr_act);
            }
            release_com_unknown(provider);
            let _ = CloseHandle;
            let _ = MAX_PATH;
        }
    }

    #[allow(dead_code)]
    pub fn speak(text: &str, interrupt: bool) {
        if !try_nvda_speak(text, interrupt) {
            raise_uia_notification(text, interrupt);
        }
    }

    #[allow(dead_code)]
    pub fn braille(text: &str) {
        let _ = try_nvda_braille(text);
    }

    pub fn announce(text: &str, interrupt: bool) {
        let used_nvda = try_nvda_speak(text, interrupt);
        if used_nvda {
            let _ = try_nvda_braille(text);
        } else {
            raise_uia_notification(text, interrupt);
        }
    }
}
