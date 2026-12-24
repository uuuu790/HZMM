//! Windows' own ICU: its C API in System32 (icu.dll from Windows 10 1903,
//! icuin.dll before). collator.rs sorts with it, locale_fmt.rs prints dates
//! and counts.

use std::ffi::CStr;

pub type Proc = unsafe extern "system" fn() -> isize;

/// ICU's function `name`; None where Windows has no ICU, or none with it.
#[cfg(windows)]
pub fn export(name: &CStr) -> Option<Proc> {
    use std::sync::OnceLock;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
    // Loaded once and kept, from System32 only (never a copy planted next to
    // the exe).
    static MODULE: OnceLock<usize> = OnceLock::new();
    let module = *MODULE.get_or_init(|| {
        ["icu.dll", "icuin.dll"]
            .into_iter()
            .map(|dll| {
                let name: Vec<u16> = dll.encode_utf16().chain([0]).collect();
                // SAFETY: a NUL-terminated name.
                unsafe { LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) as usize }
            })
            .find(|&module| module != 0)
            .unwrap_or(0)
    });
    if module == 0 {
        return None;
    }
    // SAFETY: a module that stays loaded, a NUL-terminated name.
    unsafe { GetProcAddress(module as _, name.as_ptr().cast()) }
}

#[cfg(not(windows))]
pub fn export(_name: &CStr) -> Option<Proc> {
    None
}
