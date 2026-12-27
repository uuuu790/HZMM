//! The operating-system calls the core makes (process list, shell, registry,
//! spawning, file versions, the UI language), behind a trait so tests can
//! fake them. The TS shelled out for several of these (tasklist, reg.exe,
//! PowerShell); here they are direct Win32 calls.

use crate::error::{Error, Result};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hive {
    CurrentUser,
    LocalMachine,
}

pub trait System: Send + Sync {
    /// Whether a process with this image name (case-insensitive) runs.
    fn process_running(&self, exe_name: &str) -> bool;
    /// Open a URL with its default handler (browser, steam://...).
    fn open_external(&self, url: &str) -> Result<()>;
    /// Open a file or folder with its default app (Electron shell.openPath).
    fn open_path(&self, path: &str) -> Result<()>;
    /// Show the item selected in Explorer.
    fn show_item_in_folder(&self, path: &str);
    fn reg_get_string(&self, hive: Hive, key: &str, value: &str) -> Option<String>;
    fn reg_set_string(&self, hive: Hive, key: &str, value: &str, data: &str) -> Result<()>;
    fn reg_delete_value(&self, hive: Hive, key: &str, value: &str) -> Result<()>;
    fn reg_delete_tree(&self, hive: Hive, key: &str) -> Result<()>;
    /// Start a program detached from this one (no console window).
    fn spawn_detached(&self, exe: &str, args: &[String], cwd: Option<&str>) -> Result<()>;
    /// Start a program in `cwd` as a double click on it in Explorer does: if
    /// it needs administrator rights, Windows asks the player for them.
    /// Ok(false): the player said no.
    fn start_from_shell(&self, exe: &str, cwd: &str) -> Result<bool>;
    /// The version resource's FileVersion string (what PowerShell's
    /// `(Get-Item x).VersionInfo.FileVersion` printed), trimmed.
    fn file_version(&self, path: &str) -> Option<String>;
    /// Electron's app.getLocale(): Chromium's application locale (`zh-TW`,
    /// `de`, `en-US`), the first Windows display language Electron ships a
    /// locale for, else en-US (collator::chromium_application_locale).
    fn ui_locale(&self) -> String;
    /// This PC as a problem report describes it.
    fn machine(&self) -> Machine;
    /// Run a PowerShell script without a window and return what it printed;
    /// Err says why it failed, running past `timeout` included.
    fn run_powershell(&self, script: &str, timeout: Duration) -> std::result::Result<String, String>;
}

/// What Node's os module and Electron's app / screen calls told a report.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Machine {
    pub user_name: String,
    pub host_name: String,
    /// os.version() and os.release(): "Windows 11 Pro", "10.0.26100".
    pub os_name: String,
    pub os_release: String,
    pub cpu_model: Option<String>,
    /// Logical processors.
    pub cpu_threads: usize,
    pub total_memory: u64,
    pub free_memory: u64,
    pub displays: Vec<Display>,
    /// The regional format (app.getSystemLocale()).
    pub system_locale: String,
    /// The Windows display languages in order of preference.
    pub preferred_languages: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Display {
    /// Physical pixels.
    pub width: u32,
    pub height: u32,
    /// 1.0 is 100 %.
    pub scale: f64,
    pub primary: bool,
}

/// Free space for this user and the size of the drive holding `path`.
pub fn disk_space(path: &str) -> Option<(u64, u64)> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let w = win::wide(path);
        let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
        let ok = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut avail, &mut total, &mut free) };
        (ok != 0).then_some((avail, total))
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

/// Waits up to `timeout` for process `pid` to end; true once it has (or was
/// never there).
pub fn wait_for_exit(pid: u32, timeout: Duration) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
        unsafe {
            let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if h.is_null() {
                return true;
            }
            let ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX - 1);
            let done = WaitForSingleObject(h, ms) == WAIT_OBJECT_0;
            CloseHandle(h);
            done
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (pid, timeout);
        true
    }
}

/// Ties `child` to HZMM the way libuv tied every child Node started without
/// `detached` (1.x's 7za and PowerShell): it goes in one job, made on first
/// use and held open for the life of the process, which Windows closes as
/// HZMM exits, ending what is still in it. HZMM itself never goes in the
/// job: what it opens through the shell, and the game and updater it starts
/// detached, outlive it. Err: the child runs on, untied.
pub fn tie_to_app(child: &std::process::Child) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        win::tie_to_app(child)
    }
    #[cfg(not(windows))]
    {
        let _ = child;
        Ok(())
    }
}

/// The profile folder Windows keeps for the account HZMM runs as, whatever
/// the environment says: what os.homedir() fell back to without USERPROFILE.
pub fn profile_dir() -> Option<std::path::PathBuf> {
    #[cfg(windows)]
    {
        win::profile_dir()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

pub struct RealSystem;

#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };

    pub fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    fn from_wide(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    /// A job whose processes end when its last handle closes, set up as
    /// libuv set up the one it put Node's children in: what is added to it
    /// ends with it, what those processes start themselves stays out (silent
    /// breakaway), and a crash ends the process instead of showing Windows'
    /// error box. The handle is not inheritable, so no child holds it open.
    pub fn kill_on_close_job() -> std::io::Result<HANDLE> {
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
            JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK,
        };
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_BREAKAWAY_OK
                | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK
                | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION
                | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                let err = std::io::Error::last_os_error();
                CloseHandle(job);
                return Err(err);
            }
            Ok(job)
        }
    }

    /// The one job of this process, made on first use and never closed
    /// (Windows closes it as the process ends). A raw handle is not Sync,
    /// so it is kept as a number, or the error code that made it fail.
    pub fn app_job() -> std::io::Result<HANDLE> {
        static JOB: std::sync::OnceLock<std::result::Result<usize, i32>> = std::sync::OnceLock::new();
        let made =
            JOB.get_or_init(|| kill_on_close_job().map(|job| job as usize).map_err(|e| e.raw_os_error().unwrap_or(0)));
        match *made {
            Ok(job) => Ok(job as HANDLE),
            Err(code) => Err(std::io::Error::from_raw_os_error(code)),
        }
    }

    pub fn assign_to_job(job: HANDLE, child: &std::process::Child) -> std::io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
        if unsafe { AssignProcessToJobObject(job, child.as_raw_handle()) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn tie_to_app(child: &std::process::Child) -> std::io::Result<()> {
        assign_to_job(app_job()?, child)
    }

    /// GetUserProfileDirectoryW for this process's account: libuv's
    /// os.homedir() when USERPROFILE is not set.
    pub fn profile_dir() -> Option<std::path::PathBuf> {
        use std::os::windows::ffi::OsStringExt;
        use windows_sys::Win32::Security::TOKEN_QUERY;
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
        use windows_sys::Win32::UI::Shell::GetUserProfileDirectoryW;
        unsafe {
            let mut token: HANDLE = std::ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return None;
            }
            let mut len = 0u32;
            GetUserProfileDirectoryW(token, std::ptr::null_mut(), &mut len);
            let mut buf = vec![0u16; len as usize];
            let ok = len > 0 && GetUserProfileDirectoryW(token, buf.as_mut_ptr(), &mut len) != 0;
            CloseHandle(token);
            if !ok {
                return None;
            }
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            (end > 0).then(|| std::path::PathBuf::from(std::ffi::OsString::from_wide(&buf[..end])))
        }
    }

    /// os.userInfo().username: the account this process runs as
    /// (GetUserNameW), whatever USERNAME says.
    pub fn account_name() -> Option<String> {
        // advapi32's, declared here: the windows-sys feature that has it
        // (Win32_System_WindowsProgramming) is not enabled for this crate.
        #[link(name = "advapi32")]
        extern "system" {
            fn GetUserNameW(buffer: *mut u16, size: *mut u32) -> i32;
        }
        // UNLEN + 1: the longest account name and its terminator.
        let mut buf = [0u16; 257];
        let mut len = buf.len() as u32;
        if unsafe { GetUserNameW(buf.as_mut_ptr(), &mut len) } == 0 {
            return None;
        }
        Some(from_wide(&buf)).filter(|n| !n.is_empty())
    }

    pub fn process_running(exe_name: &str) -> bool {
        let want = exe_name.to_lowercase();
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE || snap.is_null() {
                return false;
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut found = false;
            if Process32FirstW(snap, &mut entry) != 0 {
                loop {
                    if from_wide(&entry.szExeFile).to_lowercase() == want {
                        found = true;
                        break;
                    }
                    if Process32NextW(snap, &mut entry) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
            found
        }
    }

    pub fn shell_open(target: &str) -> Result<()> {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let verb = wide("open");
        let file = wide(target);
        let r = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if (r as isize) <= 32 {
            return Err(Error::msg(format!("Failed to open: {target} (ShellExecute {})", r as isize)));
        }
        Ok(())
    }

    pub fn start_from_shell(exe: &str, cwd: &str) -> Result<bool> {
        use windows_sys::Win32::Foundation::{GetLastError, ERROR_CANCELLED};
        use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
        use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW};
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let (verb, file, dir) = (wide("open"), wide(exe), wide(cwd));
        let code = unsafe {
            let hr = CoInitializeEx(std::ptr::null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32);
            let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
            // No error box of Windows' own (its question still comes): the
            // caller tells what failed. NOASYNC: started, or not, on return.
            info.fMask = SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC;
            info.hwnd = own_window_in_front();
            info.lpVerb = verb.as_ptr();
            info.lpFile = file.as_ptr();
            info.lpDirectory = dir.as_ptr();
            info.nShow = SW_SHOWNORMAL;
            let code = if ShellExecuteExW(&mut info) != 0 { 0 } else { GetLastError() };
            if hr >= 0 {
                CoUninitialize();
            }
            code
        };
        match code {
            0 => Ok(true),
            ERROR_CANCELLED => Ok(false),
            code => Err(crate::error::spawn_error(std::io::Error::from_raw_os_error(code as i32), exe)),
        }
    }

    /// The window in front if it is this program's, else none. Asked for
    /// administrator rights in its name, Windows' question comes up at once;
    /// in nobody's, it may only blink in the taskbar.
    fn own_window_in_front() -> windows_sys::Win32::Foundation::HWND {
        use windows_sys::Win32::System::Threading::GetCurrentProcessId;
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
        unsafe {
            let front = GetForegroundWindow();
            let mut owner = 0u32;
            GetWindowThreadProcessId(front, &mut owner);
            if owner == GetCurrentProcessId() {
                front
            } else {
                std::ptr::null_mut()
            }
        }
    }

    pub fn show_in_folder(path: &str) {
        use windows_sys::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED};
        use windows_sys::Win32::UI::Shell::{SHOpenFolderAndSelectItems, SHParseDisplayName};
        let w = wide(path);
        unsafe {
            let hr_init = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
            let mut pidl = std::ptr::null_mut();
            let hr = SHParseDisplayName(w.as_ptr(), std::ptr::null_mut(), &mut pidl, 0, std::ptr::null_mut());
            if hr >= 0 && !pidl.is_null() {
                SHOpenFolderAndSelectItems(pidl, 0, std::ptr::null(), 0);
                CoTaskMemFree(pidl as *const _);
            } else {
                // Fall back to Explorer's own switch. By its full path: a
                // bare name is looked for beside HZMM's exe first.
                let explorer = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into()) + "\\explorer.exe";
                let _ = std::process::Command::new(explorer).arg(format!("/select,{path}")).spawn();
            }
            if hr_init >= 0 {
                CoUninitialize();
            }
        }
    }

    pub fn file_version(path: &str) -> Option<String> {
        use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
        let w = wide(path);
        unsafe {
            let mut handle = 0u32;
            let size = GetFileVersionInfoSizeW(w.as_ptr(), &mut handle);
            if size == 0 {
                return None;
            }
            let mut data = vec![0u8; size as usize];
            if GetFileVersionInfoW(w.as_ptr(), 0, size, data.as_mut_ptr() as *mut _) == 0 {
                return None;
            }
            let query = |sub: &str| -> Option<(*const u8, u32)> {
                let q = wide(sub);
                let mut ptr: *mut core::ffi::c_void = std::ptr::null_mut();
                let mut len = 0u32;
                if VerQueryValueW(data.as_ptr() as *const _, q.as_ptr(), &mut ptr, &mut len) != 0 && !ptr.is_null() {
                    Some((ptr as *const u8, len))
                } else {
                    None
                }
            };
            let mut candidates: Vec<String> = Vec::new();
            if let Some((ptr, len)) = query("\\VarFileInfo\\Translation") {
                let n = (len / 4) as usize;
                let words = std::slice::from_raw_parts(ptr as *const u16, n * 2);
                for i in 0..n {
                    candidates.push(format!("{:04x}{:04x}", words[i * 2], words[i * 2 + 1]));
                }
            }
            for c in ["040904b0", "040904e4", "04090000"] {
                candidates.push(c.to_string());
            }
            for c in candidates {
                if let Some((ptr, len)) = query(&format!("\\StringFileInfo\\{c}\\FileVersion")) {
                    if len == 0 {
                        continue;
                    }
                    let s = std::slice::from_raw_parts(ptr as *const u16, len as usize);
                    let v = from_wide(s).trim().to_string();
                    if !v.is_empty() {
                        return Some(v);
                    }
                }
            }
            None
        }
    }

    pub fn preferred_languages() -> Vec<String> {
        use windows_sys::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};
        unsafe {
            let mut count = 0u32;
            let mut len = 0u32;
            if GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, std::ptr::null_mut(), &mut len) != 0 && len > 0 {
                let mut buf = vec![0u16; len as usize];
                if GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, buf.as_mut_ptr(), &mut len) != 0 {
                    // A double-null-terminated list.
                    return buf.split(|&c| c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect();
                }
            }
        }
        Vec::new()
    }

    pub fn ui_locale() -> String {
        crate::collator::chromium_application_locale().to_string()
    }

    fn host_name() -> String {
        use windows_sys::Win32::System::SystemInformation::{ComputerNameDnsHostname, GetComputerNameExW};
        unsafe {
            let mut len = 0u32;
            GetComputerNameExW(ComputerNameDnsHostname, std::ptr::null_mut(), &mut len);
            if len > 0 {
                let mut buf = vec![0u16; len as usize];
                if GetComputerNameExW(ComputerNameDnsHostname, buf.as_mut_ptr(), &mut len) != 0 {
                    return from_wide(&buf);
                }
            }
        }
        std::env::var("COMPUTERNAME").unwrap_or_default()
    }

    /// os.version() / os.release(), the way libuv reads them.
    fn os_version() -> (String, String) {
        let Ok(key) = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
            .open_subkey("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion")
        else {
            return ("Windows".into(), String::new());
        };
        let build: String = key.get_value("CurrentBuildNumber").or_else(|_| key.get_value("CurrentBuild")).unwrap_or_default();
        let major: u32 = key.get_value("CurrentMajorVersionNumber").unwrap_or(10);
        let minor: u32 = key.get_value("CurrentMinorVersionNumber").unwrap_or(0);
        let mut name: String = key.get_value("ProductName").unwrap_or_else(|_| "Windows".into());
        // The registry still says Windows 10 on Windows 11.
        if build.parse::<u32>().is_ok_and(|b| b >= 22000) && name.starts_with("Windows 10") {
            name = name.replacen("Windows 10", "Windows 11", 1);
        }
        (name, format!("{major}.{minor}.{build}"))
    }

    fn cpu_model() -> Option<String> {
        let key = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
            .open_subkey("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0")
            .ok()?;
        let name: String = key.get_value("ProcessorNameString").ok()?;
        let name = name.trim();
        (!name.is_empty()).then(|| name.to_string())
    }

    fn memory() -> (u64, u64) {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        unsafe {
            let mut m: MEMORYSTATUSEX = std::mem::zeroed();
            m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            if GlobalMemoryStatusEx(&mut m) != 0 {
                (m.ullTotalPhys, m.ullAvailPhys)
            } else {
                (0, 0)
            }
        }
    }

    fn displays() -> Vec<Display> {
        use windows_sys::Win32::Foundation::{BOOL, LPARAM, RECT};
        use windows_sys::Win32::Graphics::Gdi::{
            EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
        use windows_sys::Win32::UI::HiDpi::{
            GetDpiForMonitor, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
        };

        unsafe extern "system" fn add(m: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
            (*(list as *mut Vec<HMONITOR>)).push(m);
            1
        }
        let mut monitors: Vec<HMONITOR> = Vec::new();
        let mut out = Vec::new();
        unsafe {
            // Physical pixels and the real scale, whatever this thread was set to.
            let previous = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            EnumDisplayMonitors(std::ptr::null_mut(), std::ptr::null(), Some(add), &mut monitors as *mut _ as LPARAM);
            for m in monitors {
                let mut info: MONITORINFO = std::mem::zeroed();
                info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                if GetMonitorInfoW(m, &mut info) == 0 {
                    continue;
                }
                let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
                let scale = if GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) >= 0 {
                    f64::from(dpi_x) / 96.0
                } else {
                    1.0
                };
                let r = info.rcMonitor;
                out.push(Display {
                    width: (r.right - r.left).max(0) as u32,
                    height: (r.bottom - r.top).max(0) as u32,
                    scale,
                    primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
                });
            }
            SetThreadDpiAwarenessContext(previous);
        }
        out
    }

    fn system_locale() -> String {
        use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;
        let mut buf = [0u16; 85];
        let n = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
        if n > 0 {
            from_wide(&buf)
        } else {
            String::new()
        }
    }

    pub fn machine() -> Machine {
        // os.userInfo().username, and USERNAME only when that fails, as 1.x did.
        let user_name = account_name().or_else(|| std::env::var("USERNAME").ok()).unwrap_or_default();
        let (os_name, os_release) = os_version();
        let (total_memory, free_memory) = memory();
        Machine {
            user_name,
            host_name: host_name(),
            os_name,
            os_release,
            cpu_model: cpu_model(),
            cpu_threads: std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0),
            total_memory,
            free_memory,
            displays: displays(),
            system_locale: system_locale(),
            preferred_languages: preferred_languages(),
        }
    }
}

#[cfg(windows)]
fn hive_key(h: Hive) -> winreg::RegKey {
    match h {
        Hive::CurrentUser => winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER),
        Hive::LocalMachine => winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE),
    }
}

impl System for RealSystem {
    fn process_running(&self, exe_name: &str) -> bool {
        #[cfg(windows)]
        {
            win::process_running(exe_name)
        }
        #[cfg(not(windows))]
        {
            let _ = exe_name;
            false
        }
    }

    fn open_external(&self, url: &str) -> Result<()> {
        #[cfg(windows)]
        {
            win::shell_open(url)
        }
        #[cfg(not(windows))]
        {
            let _ = url;
            Err(Error::msg("not supported"))
        }
    }

    fn open_path(&self, path: &str) -> Result<()> {
        #[cfg(windows)]
        {
            win::shell_open(path)
        }
        #[cfg(not(windows))]
        {
            let _ = path;
            Err(Error::msg("not supported"))
        }
    }

    fn show_item_in_folder(&self, path: &str) {
        #[cfg(windows)]
        win::show_in_folder(path);
        #[cfg(not(windows))]
        let _ = path;
    }

    fn reg_get_string(&self, hive: Hive, key: &str, value: &str) -> Option<String> {
        #[cfg(windows)]
        {
            let k = hive_key(hive).open_subkey(key).ok()?;
            k.get_value::<String, _>(value).ok()
        }
        #[cfg(not(windows))]
        {
            let _ = (hive, key, value);
            None
        }
    }

    fn reg_set_string(&self, hive: Hive, key: &str, value: &str, data: &str) -> Result<()> {
        #[cfg(windows)]
        {
            let (k, _) = hive_key(hive).create_subkey(key)?;
            k.set_value(value, &data.to_string())?;
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let _ = (hive, key, value, data);
            Ok(())
        }
    }

    fn reg_delete_value(&self, hive: Hive, key: &str, value: &str) -> Result<()> {
        #[cfg(windows)]
        {
            match hive_key(hive).open_subkey_with_flags(key, winreg::enums::KEY_SET_VALUE) {
                Ok(k) => match k.delete_value(value) {
                    Ok(()) => Ok(()),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    Err(e) => Err(e.into()),
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e.into()),
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (hive, key, value);
            Ok(())
        }
    }

    fn reg_delete_tree(&self, hive: Hive, key: &str) -> Result<()> {
        #[cfg(windows)]
        {
            match hive_key(hive).delete_subkey_all(key) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e.into()),
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (hive, key);
            Ok(())
        }
    }

    fn spawn_detached(&self, exe: &str, args: &[String], cwd: Option<&str>) -> Result<()> {
        let mut cmd = std::process::Command::new(exe);
        cmd.args(args);
        if let Some(c) = cwd {
            cmd.current_dir(c);
        }
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const DETACHED_PROCESS: u32 = 0x0000_0008;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
        }
        // Node's spawn error, as 1.x's spawn reported it (`spawn <exe> ENOENT`).
        cmd.spawn().map(|_| ()).map_err(|e| crate::error::spawn_error(e, exe))
    }

    fn start_from_shell(&self, exe: &str, cwd: &str) -> Result<bool> {
        #[cfg(windows)]
        {
            win::start_from_shell(exe, cwd)
        }
        #[cfg(not(windows))]
        {
            let _ = (exe, cwd);
            Err(Error::msg("not supported"))
        }
    }

    fn file_version(&self, path: &str) -> Option<String> {
        #[cfg(windows)]
        {
            win::file_version(path)
        }
        #[cfg(not(windows))]
        {
            let _ = path;
            None
        }
    }

    fn ui_locale(&self) -> String {
        #[cfg(windows)]
        {
            win::ui_locale()
        }
        #[cfg(not(windows))]
        {
            "en-US".into()
        }
    }

    fn machine(&self) -> Machine {
        #[cfg(windows)]
        {
            win::machine()
        }
        #[cfg(not(windows))]
        {
            Machine::default()
        }
    }

    fn run_powershell(&self, script: &str, timeout: Duration) -> std::result::Result<String, String> {
        use std::io::Read;
        use std::process::{Command, Stdio};
        let exe = std::env::var("SystemRoot")
            .map(|root| format!("{root}\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"))
            .ok()
            .filter(|p| std::path::Path::new(p).exists())
            .unwrap_or_else(|| "powershell.exe".into());
        let mut cmd = Command::new(&exe);
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        // Node's texts, as execFile's err.message was logged: never Windows'
        // own, which is in the player's language.
        let mut child = cmd.spawn().map_err(|e| crate::error::spawn_error(e, &exe).message)?;
        // Ended with HZMM, as Node's execFile child was. Left untied (Windows
        // refused the job; there is no log to say so here), it runs on only
        // until its query is done.
        let _ = tie_to_app(&child);
        let mut stdout = child.stdout.take().ok_or("no output pipe")?;
        let reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout.read_to_end(&mut buf);
            buf
        });
        let deadline = std::time::Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("PowerShell did not finish within {} s", timeout.as_secs()));
                }
                Err(e) => return Err(Error::from(e).message),
            }
        };
        let out = reader.join().unwrap_or_default();
        if !status.success() {
            return Err(format!("PowerShell exited with {status}"));
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    /// Records what the core asked the OS to do; answers from fields.
    #[derive(Default)]
    pub struct FakeSystem {
        pub running: Mutex<Vec<String>>,
        pub opened_external: Mutex<Vec<String>>,
        pub opened_paths: Mutex<Vec<String>>,
        pub shown: Mutex<Vec<String>>,
        pub registry: Mutex<HashMap<(bool, String, String), String>>,
        pub spawned: Mutex<Vec<(String, Vec<String>)>>,
        pub versions: Mutex<HashMap<String, String>>,
        pub locale: Mutex<String>,
        pub machine: Mutex<Machine>,
        /// What run_powershell prints; None makes it fail.
        pub powershell: Mutex<Option<String>>,
        pub powershell_runs: Mutex<usize>,
        /// spawn_detached fails with this.
        pub spawn_error: Mutex<Option<String>>,
        /// spawn_detached fails as for a program that needs administrator
        /// rights.
        pub needs_admin: Mutex<bool>,
        /// (exe, cwd) handed to start_from_shell.
        pub shell_started: Mutex<Vec<(String, String)>>,
        /// The player says no to Windows' administrator question.
        pub admin_refused: Mutex<bool>,
        /// start_from_shell fails with this Windows error.
        pub shell_error: Mutex<Option<i32>>,
        /// reg_set_string fails with this.
        pub reg_write_error: Mutex<Option<String>>,
    }

    fn rk(h: Hive, key: &str, value: &str) -> (bool, String, String) {
        (h == Hive::CurrentUser, key.to_lowercase(), value.to_lowercase())
    }

    impl System for FakeSystem {
        fn process_running(&self, exe_name: &str) -> bool {
            self.running.lock().unwrap().iter().any(|n| n.eq_ignore_ascii_case(exe_name))
        }
        fn open_external(&self, url: &str) -> Result<()> {
            self.opened_external.lock().unwrap().push(url.into());
            Ok(())
        }
        fn open_path(&self, path: &str) -> Result<()> {
            self.opened_paths.lock().unwrap().push(path.into());
            Ok(())
        }
        fn show_item_in_folder(&self, path: &str) {
            self.shown.lock().unwrap().push(path.into());
        }
        fn reg_get_string(&self, hive: Hive, key: &str, value: &str) -> Option<String> {
            self.registry.lock().unwrap().get(&rk(hive, key, value)).cloned()
        }
        fn reg_set_string(&self, hive: Hive, key: &str, value: &str, data: &str) -> Result<()> {
            if let Some(e) = self.reg_write_error.lock().unwrap().clone() {
                return Err(Error::msg(e));
            }
            self.registry.lock().unwrap().insert(rk(hive, key, value), data.into());
            Ok(())
        }
        fn reg_delete_value(&self, hive: Hive, key: &str, value: &str) -> Result<()> {
            self.registry.lock().unwrap().remove(&rk(hive, key, value));
            Ok(())
        }
        fn reg_delete_tree(&self, hive: Hive, key: &str) -> Result<()> {
            let k = key.to_lowercase();
            let cu = hive == Hive::CurrentUser;
            self.registry
                .lock()
                .unwrap()
                .retain(|(h, kk, _), _| !(*h == cu && (kk == &k || kk.starts_with(&format!("{k}\\")))));
            Ok(())
        }
        fn spawn_detached(&self, exe: &str, args: &[String], _cwd: Option<&str>) -> Result<()> {
            if let Some(e) = self.spawn_error.lock().unwrap().clone() {
                return Err(Error::msg(e));
            }
            if *self.needs_admin.lock().unwrap() {
                // ERROR_ELEVATION_REQUIRED
                return Err(crate::error::spawn_error(std::io::Error::from_raw_os_error(740), exe));
            }
            self.spawned.lock().unwrap().push((exe.into(), args.to_vec()));
            Ok(())
        }
        fn start_from_shell(&self, exe: &str, cwd: &str) -> Result<bool> {
            self.shell_started.lock().unwrap().push((exe.into(), cwd.into()));
            if let Some(raw) = *self.shell_error.lock().unwrap() {
                return Err(crate::error::spawn_error(std::io::Error::from_raw_os_error(raw), exe));
            }
            Ok(!*self.admin_refused.lock().unwrap())
        }
        fn file_version(&self, path: &str) -> Option<String> {
            self.versions.lock().unwrap().get(path).cloned()
        }
        fn ui_locale(&self) -> String {
            let l = self.locale.lock().unwrap().clone();
            if l.is_empty() {
                "en-US".into()
            } else {
                l
            }
        }
        fn machine(&self) -> Machine {
            self.machine.lock().unwrap().clone()
        }
        fn run_powershell(&self, _script: &str, _timeout: Duration) -> std::result::Result<String, String> {
            *self.powershell_runs.lock().unwrap() += 1;
            self.powershell.lock().unwrap().clone().ok_or_else(|| "no PowerShell answer scripted".to_string())
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn real_calls_answer() {
        let s = RealSystem;
        // This test's own process is running; a made-up name is not.
        let me = std::env::current_exe().unwrap();
        assert!(s.process_running(&me.file_name().unwrap().to_string_lossy().to_uppercase()));
        assert!(!s.process_running("hzmm-no-such-process-7f3.exe"));
        let exe = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into()) + "\\explorer.exe";
        assert!(s.file_version(&exe).is_some_and(|v| v.chars().next().unwrap().is_ascii_digit()));
        assert!(s.ui_locale().contains('-') || !s.ui_locale().is_empty());
        assert_eq!(s.reg_get_string(Hive::CurrentUser, "Software\\HZMM-does-not-exist", "x"), None);
    }

    #[test]
    fn a_program_that_is_not_there_fails_as_node_s_spawn() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("gone").join("HumanitZ.exe").to_string_lossy().into_owned();
        let e = RealSystem.spawn_detached(&gone, &[], None).unwrap_err();
        assert_eq!((e.code, e.message), (Some("ENOENT"), format!("spawn {gone} ENOENT")));
        // From the shell too, and without a box of Windows' own.
        let e = RealSystem.start_from_shell(&gone, &dir.path().to_string_lossy()).unwrap_err();
        assert_eq!((e.code, e.message), (Some("ENOENT"), format!("spawn {gone} ENOENT")));
    }

    /// A child with no window that runs until its stdin closes.
    fn waiting_child() -> std::process::Child {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("cmd")
            .args(["/d", "/q"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap()
    }

    fn ends_within(child: &mut std::process::Child, limit: Duration) -> bool {
        let deadline = std::time::Instant::now() + limit;
        loop {
            if child.try_wait().unwrap().is_some() {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_child_in_the_job_ends_when_the_job_closes() {
        // The app's own job closes only as the test process ends: one made
        // the same way stands in for it.
        let job = win::kill_on_close_job().unwrap();
        let mut child = waiting_child();
        win::assign_to_job(job, &child).unwrap();
        assert!(!ends_within(&mut child, Duration::from_millis(200)), "the child did not wait");
        unsafe { windows_sys::Win32::Foundation::CloseHandle(job) };
        let ended = ends_within(&mut child, Duration::from_secs(10));
        if !ended {
            let _ = child.kill();
        }
        assert!(ended, "the child outlived its job");
    }

    #[test]
    fn a_tied_child_is_in_the_apps_kill_on_close_job() {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::{
            IsProcessInJob, JobObjectExtendedLimitInformation, QueryInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        let mut child = waiting_child();
        let tied = tie_to_app(&child);
        let job = win::app_job().unwrap();
        let mut in_job = 0;
        let asked = unsafe { IsProcessInJob(child.as_raw_handle(), job, &mut in_job) };
        let _ = child.kill();
        let _ = child.wait();
        tied.unwrap();
        assert!(asked != 0 && in_job != 0);
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        let read = unsafe {
            QueryInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &mut info as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION as *mut core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        };
        assert!(read != 0);
        assert_ne!(info.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, 0);
    }

    #[test]
    fn the_account_name_comes_from_windows() {
        let name = win::account_name().unwrap();
        if let Ok(env_name) = std::env::var("USERNAME") {
            assert!(name.eq_ignore_ascii_case(&env_name), "{name} / {env_name}");
        }
        assert_eq!(win::machine().user_name, name);
    }

    #[test]
    fn the_profile_folder_comes_from_windows() {
        let dir = profile_dir().unwrap();
        assert!(dir.is_absolute() && dir.is_dir(), "{dir:?}");
        if let Some(env_dir) = std::env::var_os("USERPROFILE") {
            assert!(dir.as_os_str().eq_ignore_ascii_case(&env_dir), "{dir:?} / {env_dir:?}");
        }
    }
}
