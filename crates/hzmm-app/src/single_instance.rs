//! One HZMM per settings folder (Electron's requestSingleInstanceLock): a
//! later launch hands its command line to the running one, which comes to
//! the front and takes the nxm:// link it may carry, and quits. Also the
//! update hand-off: a new version first waits for the one it replaced. And
//! HZMM 1.x: one still running keeps 2.x from starting, and 2.x running
//! keeps 1.x from starting.
//!
//! The lock is a named mutex, the hand-over a named pipe only this user's
//! processes on this PC can write to; both are named after the settings
//! folder, so a test profile never meets the real one.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

/// 1.x's Electron profile folder (its userData: package.json's name in
/// %APPDATA%, beside the settings folder; 1.x never moved it).
const LEGACY_PROFILE: &str = "hzmm-app";

/// The largest command line a later launch may hand over.
const MAX_MESSAGE: usize = 64 * 1024;
/// How long a later launch keeps trying to reach the running one (still
/// starting, or busy with another hand-over), and then waits for a sign of
/// life from its window.
const SEND_WAIT: Duration = Duration::from_secs(5);

static FORWARDED: Mutex<Option<UnboundedReceiver<Vec<String>>>> = Mutex::new(None);

/// What later launches handed over, in order; the App takes it once.
pub fn take_forwarded() -> Option<UnboundedReceiver<Vec<String>>> {
    FORWARDED.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// This launch's hold on the lock for its settings folder: kept for the
/// process's life once it serves later launches, or given up. When no lock
/// could be had at all it holds none: it starts as a second HZMM, serving
/// no later launch.
#[must_use]
pub struct Instance(imp::Instance);

impl Instance {
    /// Later launches hand their command lines to this one from now on.
    pub fn serve(self) {
        self.0.serve()
    }

    /// This launch doesn't start after all (HZMM 1.x runs): the lock goes at
    /// once, so a later launch takes it, even one already waiting to hand its
    /// arguments over, and looks for itself, rather than handing them to a
    /// launch that is about to end.
    pub fn release(self) {
        self.0.release()
    }

    /// [`take_legacy_lock`], asked by this launch. With its lock, no other
    /// 2.x runs (it would have been handed this launch's arguments), so
    /// another process holding the file is 1.x. Without one, that holder may
    /// as well be a 2.x, which holds the file too: this launch can't tell,
    /// and starts as the second HZMM it is anyway (1.x's window was looked
    /// for already).
    pub fn take_legacy_lock(&self, profile: &Path) -> LegacyLock {
        match take_legacy_lock(profile) {
            LegacyLock::HeldBy1x if !self.0.holds_lock() => LegacyLock::Failed(HOLDER_UNTOLD.to_string()),
            found => found,
        }
    }
}

/// Why a held lockfile tells nothing to a launch without a lock of its own.
const HOLDER_UNTOLD: &str = "another process holds it, and with no single-instance lock of its own this launch can't tell HZMM 1.x from another HZMM by that";

/// Another HZMM holds the lock: this launch quits.
#[derive(Debug, PartialEq, Eq)]
pub enum Running {
    /// It was handed this launch's arguments, and shows itself.
    HandedOver,
    /// It didn't take them: it hangs, and nothing would show.
    Silent,
}

/// Takes the lock for `config_dir`, or hands `args` to the HZMM that holds
/// it. An instance without a lock when none can be had at all: better a
/// second HZMM than none. A later launch waits for its hand-over (at most
/// SEND_WAIT) until [`Instance::serve`], and takes the lock itself when it is
/// given up meanwhile.
pub fn acquire(config_dir: &Path, args: &[String]) -> Result<Instance, Running> {
    let (mutex, pipe) = names(config_dir);
    imp::acquire(&mutex, &pipe, args).map(Instance)
}

/// The update hand-off: the version that started this one quits right after;
/// waited for (at most `timeout`) so its lock is gone before this one asks.
pub fn wait_for_exit(pid: u32, timeout: Duration) {
    imp::wait_for_exit(pid, timeout)
}

/// Where HZMM 1.x (Electron) kept its profile for the settings folder
/// `config_dir`: its single-instance lock lives there.
pub fn legacy_profile(config_dir: &Path) -> Option<PathBuf> {
    Some(config_dir.parent()?.join(LEGACY_PROFILE))
}

/// Whether HZMM 1.x runs with `profile` as its Electron profile, as its
/// window tells. 2.x shares its settings and mods but not its lock:
/// Electron's lock is Chromium's process singleton, which keeps, while 1.x
/// runs, a message-only window of class Chrome_MessageWindow titled with the
/// profile's path (and the profile's lockfile,
/// [`Instance::take_legacy_lock`]). 2.x never makes such a window, so this
/// can be asked before this launch takes its own lock.
pub fn legacy_window_open(profile: &Path) -> bool {
    imp::legacy_window_open(profile)
}

/// What [`Instance::take_legacy_lock`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LegacyLock {
    /// 1.x was never installed here (no profile folder): nothing is made.
    NotInstalled,
    /// Held until this process ends: a 1.x started meanwhile quits at once.
    Held,
    /// 1.x holds it: it runs, or is starting.
    HeldBy1x,
    /// Not held by this process (why): it doesn't keep a 1.x from starting
    /// beside it.
    Failed(String),
}

/// Takes `profile`'s lockfile as Chromium's process singleton takes it while
/// 1.x runs: open for writing, shared for reading only, deleted when closed.
/// Taking it is the question whether 1.x runs, with no moment between asking
/// and taking: while 1.x holds it this can't be had; once this process holds
/// it, 1.x's own take fails, its requestSingleInstanceLock is false and it
/// quits at once, as when another 1.x runs. Held until this process ends,
/// and deleted then; one a 1.x that crashed left behind is taken over. A
/// running 2.x holds it too: [`Instance::take_legacy_lock`] tells the two
/// holders apart.
fn take_legacy_lock(profile: &Path) -> LegacyLock {
    if !profile.is_dir() {
        return LegacyLock::NotInstalled;
    }
    imp::take_legacy_lock(profile)
}

/// The mutex's and the pipe's names. The pipe namespace spans the whole PC,
/// so its name carries the Windows session as well.
fn names(config_dir: &Path) -> (String, String) {
    let key = fnv1a64(config_dir.to_string_lossy().to_lowercase().as_bytes());
    (format!("Local\\HZMM-Manager-{key:016x}"), format!("\\\\.\\pipe\\HZMM-Manager-{}-{key:016x}", imp::session_id()))
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

fn start_server(pipe: String) {
    let (tx, rx) = unbounded_channel();
    *FORWARDED.lock().unwrap_or_else(|e| e.into_inner()) = Some(rx);
    let spawned = std::thread::Builder::new().name("hzmm-single-instance".into()).spawn(move || imp::serve(&pipe, tx));
    if let Err(e) = spawned {
        warn(format!("Single instance: no hand-over from later launches: {e}"));
    }
}

/// To the log, once there is one (the lock is taken before core starts).
fn warn(message: String) {
    if let Some(core) = crate::bridge::try_core() {
        core.log.warn(message);
    }
}

#[cfg(windows)]
mod imp {
    use super::{start_server, warn, LegacyLock, Running, UnboundedSender, MAX_MESSAGE, SEND_WAIT};
    use std::path::Path;
    use std::time::{Duration, Instant};
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::Foundation::{
        CloseHandle, GetLastError, SetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
        ERROR_SHARING_VIOLATION, GENERIC_WRITE, HANDLE, LPARAM, WIN32_ERROR, WPARAM,
    };
    use windows::Win32::Security::{
        AddAccessAllowedAce, GetLengthSid, GetTokenInformation, InitializeAcl, InitializeSecurityDescriptor, SetSecurityDescriptorDacl, TokenUser,
        ACCESS_ALLOWED_ACE, ACL, ACL_REVISION, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR, TOKEN_QUERY, TOKEN_USER,
    };
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, ReadFile, WriteFile, CREATE_ALWAYS, FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAG_FIRST_PIPE_INSTANCE,
        FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_NONE, FILE_SHARE_READ, OPEN_EXISTING, PIPE_ACCESS_INBOUND,
    };
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeServerProcessId, WaitNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
        PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };
    use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows::Win32::System::Threading::{
        CreateMutexW, GetCurrentProcess, GetCurrentProcessId, OpenProcess, OpenProcessToken, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, FindWindowExW, GetWindowThreadProcessId, SendMessageTimeoutW, HWND_MESSAGE, SMTO_ABORTIFHUNG, WM_NULL,
    };

    /// SECURITY_DESCRIPTOR_REVISION.
    const DESCRIPTOR_REVISION: u32 = 1;

    pub fn session_id() -> u32 {
        let mut session = 0u32;
        unsafe {
            let _ = ProcessIdToSessionId(GetCurrentProcessId(), &mut session);
        }
        session
    }

    pub struct Instance {
        /// The lock's handle; None when no lock could be had at all (a
        /// second HZMM then rather than none, and nothing handed over to it).
        mutex: Option<HANDLE>,
        pipe: String,
    }

    impl Instance {
        pub fn serve(self) {
            // The handle stays open (never closed) for as long as this
            // process runs.
            if self.mutex.is_some() {
                start_server(self.pipe);
            }
        }

        pub fn release(self) {
            if let Some(mutex) = self.mutex {
                let _ = unsafe { CloseHandle(mutex) };
            }
        }

        pub fn holds_lock(&self) -> bool {
            self.mutex.is_some()
        }
    }

    pub fn acquire(mutex: &str, pipe: &str, args: &[String]) -> Result<Instance, Running> {
        let held = match lock(mutex) {
            Lock::Taken(handle) => Some(handle),
            Lock::HeldElsewhere => match send(mutex, &HSTRING::from(pipe), args) {
                Handover::Sent => return Err(Running::HandedOver),
                Handover::Unreached => return Err(Running::Silent),
                Handover::LockGivenUp(handle) => Some(handle),
            },
            // No lock to be had at all: better a second HZMM than none.
            Lock::Unavailable => None,
        };
        Ok(Instance { mutex: held, pipe: pipe.to_string() })
    }

    /// How a later launch's hand-over ended.
    enum Handover {
        Sent,
        Unreached,
        /// The lock went before the running one's pipe was there (that
        /// launch found HZMM 1.x running, or ended): this launch holds it
        /// now, as if it had come first.
        LockGivenUp(HANDLE),
    }

    #[derive(Debug, PartialEq, Eq)]
    pub(super) enum Lock {
        /// This process holds it now, for as long as the handle is open.
        Taken(HANDLE),
        /// Another HZMM holds it.
        HeldElsewhere,
        Unavailable,
    }

    pub(super) fn lock(name: &str) -> Lock {
        unsafe {
            // "Already exists" is told only through the last error.
            SetLastError(WIN32_ERROR(0));
            let created = CreateMutexW(None, false, &HSTRING::from(name));
            let existed = GetLastError() == ERROR_ALREADY_EXISTS;
            match created {
                Ok(handle) if existed => {
                    let _ = CloseHandle(handle);
                    Lock::HeldElsewhere
                }
                Ok(handle) => Lock::Taken(handle),
                // There, but its owner keeps this process out: an HZMM this
                // user started as administrator (its objects belong to the
                // Administrators group, which a normal launch can't act for).
                Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() => Lock::HeldElsewhere,
                Err(_) => Lock::Unavailable,
            }
        }
    }

    pub fn legacy_window_open(profile: &Path) -> bool {
        // Chromium's base::win::MessageWindow::FindWindow, as a second 1.x
        // looks for the first.
        let title = HSTRING::from(profile.as_os_str());
        unsafe { FindWindowExW(Some(HWND_MESSAGE), None, w!("Chrome_MessageWindow"), &title) }.is_ok()
    }

    /// The handle is never closed (nor handed to a child process): Windows
    /// closes it when this process ends, and the file goes with it.
    pub fn take_legacy_lock(profile: &Path) -> LegacyLock {
        match open_legacy_lock(profile) {
            Ok(_held) => LegacyLock::Held,
            // 1.x opened it as it is opened here: for writing, sharing only
            // reading.
            Err(e) if e.code() == ERROR_SHARING_VIOLATION.to_hresult() => LegacyLock::HeldBy1x,
            Err(e) => LegacyLock::Failed(e.message()),
        }
    }

    /// Opened as Chromium opens it, so 1.x's own open of it fails.
    pub(super) fn open_legacy_lock(profile: &Path) -> windows::core::Result<HANDLE> {
        let path = HSTRING::from(profile.join("lockfile").as_os_str());
        unsafe { CreateFileW(&path, GENERIC_WRITE.0, FILE_SHARE_READ, None, CREATE_ALWAYS, FILE_FLAG_DELETE_ON_CLOSE, None) }
    }

    pub fn wait_for_exit(pid: u32, timeout: Duration) {
        unsafe {
            if let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
                WaitForSingleObject(process, u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX));
                let _ = CloseHandle(process);
            }
        }
    }

    /// Who may use the pipe: this Windows user's processes, whether or not
    /// either side runs as administrator. By default an elevated HZMM's pipe
    /// belongs to the Administrators group, which a normal launch of the
    /// same user (a shortcut, the browser's nxm link) can't write as;
    /// Electron let such a launch through to 1.x's window the same way.
    struct PipeSecurity {
        /// The descriptor's access list, which it points into.
        _acl: Vec<u64>,
        _descriptor: Box<SECURITY_DESCRIPTOR>,
        attributes: SECURITY_ATTRIBUTES,
    }

    /// None: Windows' default security stands in.
    fn pipe_security() -> Option<PipeSecurity> {
        unsafe {
            let mut token = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
            let mut len = 0u32;
            let _ = GetTokenInformation(token, TokenUser, None, 0, &mut len);
            let mut user = vec![0u64; (len as usize).div_ceil(8)];
            let got = GetTokenInformation(token, TokenUser, Some(user.as_mut_ptr().cast()), len, &mut len);
            let _ = CloseHandle(token);
            got.ok()?;
            let sid = (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
            let acl_len = std::mem::size_of::<ACL>() + std::mem::size_of::<ACCESS_ALLOWED_ACE>() + GetLengthSid(sid) as usize;
            let mut acl = vec![0u64; acl_len.div_ceil(8)];
            let acl_ptr = acl.as_mut_ptr().cast::<ACL>();
            InitializeAcl(acl_ptr, (acl.len() * 8) as u32, ACL_REVISION).ok()?;
            // The SID is copied into the list. Reading and writing only: not
            // changing who may use the pipe, taking it over or deleting it
            // (WRITE_DAC, WRITE_OWNER, DELETE).
            AddAccessAllowedAce(acl_ptr, ACL_REVISION, FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0, sid).ok()?;
            let mut descriptor = Box::new(SECURITY_DESCRIPTOR::default());
            let psd = PSECURITY_DESCRIPTOR((&mut *descriptor as *mut SECURITY_DESCRIPTOR).cast());
            InitializeSecurityDescriptor(psd, DESCRIPTOR_REVISION).ok()?;
            SetSecurityDescriptorDacl(psd, true, Some(acl_ptr.cast_const()), false).ok()?;
            let attributes = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: psd.0,
                bInheritHandle: false.into(),
            };
            Some(PipeSecurity { _acl: acl, _descriptor: descriptor, attributes })
        }
    }

    fn create_pipe(name: &HSTRING, first: bool, security: Option<&PipeSecurity>) -> Option<HANDLE> {
        // The first instance must be ours: a pipe someone else made under
        // this name is never served.
        let open = if first { PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE } else { PIPE_ACCESS_INBOUND };
        let mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
        let attributes = security.map(|s| &s.attributes as *const SECURITY_ATTRIBUTES);
        let pipe = unsafe { CreateNamedPipeW(name, open, mode, PIPE_UNLIMITED_INSTANCES, 0, MAX_MESSAGE as u32, 0, attributes) };
        (!pipe.is_invalid()).then_some(pipe)
    }

    /// The hand-over thread: one later launch at a time, for the process's life.
    pub fn serve(name: &str, tx: UnboundedSender<Vec<String>>) {
        let name = HSTRING::from(name);
        let security = pipe_security();
        if security.is_none() {
            warn("Single instance: the hand-over pipe keeps Windows' default security".to_string());
        }
        let mut first = true;
        loop {
            let Some(pipe) = create_pipe(&name, first, security.as_ref()) else {
                warn(format!("Single instance: could not open {name}; later launches can't hand over"));
                return;
            };
            first = false;
            let connected = match unsafe { ConnectNamedPipe(pipe, None) } {
                Ok(()) => true,
                Err(e) => e.code() == ERROR_PIPE_CONNECTED.to_hresult(),
            };
            if connected {
                if let Some(args) = read_message(pipe) {
                    let _ = tx.send(args);
                }
            }
            unsafe {
                let _ = DisconnectNamedPipe(pipe);
                let _ = CloseHandle(pipe);
            }
        }
    }

    /// Everything until the sender closes its end: a JSON array of strings.
    fn read_message(pipe: HANDLE) -> Option<Vec<String>> {
        let mut data = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let mut read = 0u32;
            match unsafe { ReadFile(pipe, Some(&mut buf), Some(&mut read), None) } {
                Ok(()) if read > 0 => {
                    data.extend_from_slice(&buf[..read as usize]);
                    if data.len() > MAX_MESSAGE {
                        return None;
                    }
                }
                _ => break,
            }
        }
        serde_json::from_slice(&data).ok()
    }

    fn send(mutex: &str, name: &HSTRING, args: &[String]) -> Handover {
        let Ok(message) = serde_json::to_vec(args) else { return Handover::Unreached };
        let deadline = Instant::now() + SEND_WAIT;
        loop {
            match unsafe { CreateFileW(name, GENERIC_WRITE.0, FILE_SHARE_NONE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) } {
                Ok(pipe) => {
                    // Windows lets the foreground app (this launch, just
                    // started by the player) pass the front on.
                    let mut pid = 0u32;
                    if unsafe { GetNamedPipeServerProcessId(pipe, &mut pid) }.is_ok() {
                        let _ = unsafe { AllowSetForegroundWindow(pid) };
                    }
                    let sent = write_all(pipe, &message);
                    // Closing keeps what was written for the reader.
                    let _ = unsafe { CloseHandle(pipe) };
                    // Windows takes the message for one that hangs, too.
                    return if sent && answers(pid, WINDOW_CLASS, SEND_WAIT) { Handover::Sent } else { Handover::Unreached };
                }
                Err(e) if e.code() == ERROR_PIPE_BUSY.to_hresult() => {
                    let _ = unsafe { WaitNamedPipeW(name, 500) };
                }
                // Kept from it (an HZMM from before the pipe let this user in
                // when elevated): asking again won't change that.
                Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() => return Handover::Unreached,
                // Not there yet: the running one is still starting, or gave
                // the lock up instead of starting.
                Err(_) => {
                    if let Lock::Taken(handle) = lock(mutex) {
                        return Handover::LockGivenUp(handle);
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            if Instant::now() >= deadline {
                return Handover::Unreached;
            }
        }
    }

    /// tao's class for HZMM's window.
    const WINDOW_CLASS: PCWSTR = w!("Window Class");

    /// Whether the window of process `pid` still takes messages. One without
    /// a window (starting, or quitting) counts as well.
    pub(super) fn answers(pid: u32, class: PCWSTR, wait: Duration) -> bool {
        let mut window = None;
        loop {
            window = unsafe { FindWindowExW(None, window, class, None) }.ok();
            let Some(hwnd) = window else { return true };
            let mut owner = 0u32;
            unsafe { GetWindowThreadProcessId(hwnd, Some(&mut owner)) };
            if owner != pid {
                continue;
            }
            unsafe { SetLastError(WIN32_ERROR(0)) };
            let taken = unsafe { SendMessageTimeoutW(hwnd, WM_NULL, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, wait.as_millis() as u32, None) };
            // Refused isn't silent.
            return taken.0 != 0 || unsafe { GetLastError() } == ERROR_ACCESS_DENIED;
        }
    }

    fn write_all(pipe: HANDLE, mut data: &[u8]) -> bool {
        while !data.is_empty() {
            let mut written = 0u32;
            if unsafe { WriteFile(pipe, Some(data), Some(&mut written), None) }.is_err() || written == 0 {
                return false;
            }
            data = &data[written as usize..];
        }
        true
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{LegacyLock, Running};
    use std::path::Path;
    use std::time::Duration;

    pub struct Instance;

    impl Instance {
        pub fn serve(self) {}
        pub fn release(self) {}
        pub fn holds_lock(&self) -> bool {
            true
        }
    }

    pub fn session_id() -> u32 {
        0
    }
    pub fn acquire(_mutex: &str, _pipe: &str, _args: &[String]) -> Result<Instance, Running> {
        Ok(Instance)
    }
    pub fn wait_for_exit(_pid: u32, _timeout: Duration) {}
    pub fn legacy_window_open(_profile: &Path) -> bool {
        false
    }
    /// 1.x only ever ran on Windows.
    pub fn take_legacy_lock(_profile: &Path) -> LegacyLock {
        LegacyLock::NotInstalled
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn names_follow_the_settings_folder() {
        let (a, pa) = names(Path::new("C:\\Users\\X\\AppData\\Roaming\\hzmm-manager"));
        let (b, _) = names(Path::new("c:\\users\\x\\appdata\\roaming\\HZMM-Manager"));
        let (c, _) = names(Path::new("D:\\sandbox\\AppData\\Roaming\\hzmm-manager"));
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert!(a.starts_with("Local\\HZMM-Manager-"));
        assert!(pa.starts_with("\\\\.\\pipe\\HZMM-Manager-"));
    }

    #[cfg(windows)]
    #[test]
    fn a_second_launch_hands_its_arguments_over() {
        let dir = tempfile::tempdir().unwrap();
        acquire(dir.path(), &["first".into()]).expect("the lock").serve();
        let mut rx = take_forwarded().unwrap();
        let link = "nxm://humanitz/mods/1/files/2?key=k&expires=1".to_string();
        let handed_over = |rx: &mut UnboundedReceiver<Vec<String>>| {
            let end = Instant::now() + Duration::from_secs(10);
            loop {
                if let Ok(args) = rx.try_recv() {
                    break args;
                }
                assert!(Instant::now() < end, "nothing handed over");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        assert_eq!(acquire(dir.path(), &["hzmm-manager.exe".into(), link.clone()]).err(), Some(Running::HandedOver));
        assert_eq!(handed_over(&mut rx), vec!["hzmm-manager.exe".to_string(), link]);
        // And a later one: the pipe, made again for it with the same
        // access list, still lets this user in.
        assert_eq!(acquire(dir.path(), &["hzmm-manager.exe".into()]).err(), Some(Running::HandedOver));
        assert_eq!(handed_over(&mut rx), vec!["hzmm-manager.exe".to_string()]);
    }

    #[cfg(windows)]
    #[test]
    fn a_launch_that_gives_its_lock_up_leaves_it_to_the_next() {
        let dir = tempfile::tempdir().unwrap();
        // HZMM 1.x turned out to run: this launch only shows a box now.
        acquire(dir.path(), &["first".into()]).expect("the lock").release();
        // A launch meanwhile takes the lock itself (and looks for 1.x
        // itself) instead of waiting to hand its arguments to that one.
        let start = Instant::now();
        let next = acquire(dir.path(), &["hzmm-manager.exe".into(), "nxm://humanitz/mods/1/files/2".into()]);
        assert!(start.elapsed() < SEND_WAIT, "it waited for a hand-over");
        next.expect("the lock again").release();
    }

    #[cfg(windows)]
    #[test]
    fn a_launch_waiting_to_hand_over_takes_a_lock_given_up() {
        let dir = tempfile::tempdir().unwrap();
        // Holds the lock, not serving yet: it still looks for HZMM 1.x.
        let first = acquire(dir.path(), &["first".into()]).expect("the lock");
        let path = dir.path().to_path_buf();
        let next = std::thread::spawn(move || {
            let start = Instant::now();
            let link = "nxm://humanitz/mods/1/files/2".to_string();
            let took = acquire(&path, &["hzmm-manager.exe".into(), link]).map(Instance::release).is_ok();
            (took, start.elapsed())
        });
        // 1.x runs: the lock goes while the later launch waits for the pipe.
        std::thread::sleep(Duration::from_millis(300));
        first.release();
        let (took, waited) = next.join().unwrap();
        assert!(took, "the later launch quit, its link lost");
        assert!(waited < SEND_WAIT, "it waited out its hand-over");
    }

    #[cfg(windows)]
    #[test]
    fn a_launch_beside_an_hzmm_that_does_not_answer_says_so() {
        let dir = tempfile::tempdir().unwrap();
        // Holds the lock and never serves: it hangs.
        let _hung = acquire(dir.path(), &["first".into()]).expect("the lock");
        assert_eq!(acquire(dir.path(), &["hzmm-manager.exe".into()]).err(), Some(Running::Silent));
    }

    #[cfg(windows)]
    #[test]
    fn a_window_that_takes_no_messages_is_silent() {
        use windows::core::w;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DispatchMessageW, PeekMessageW, MSG, PM_REMOVE, WINDOW_EX_STYLE, WINDOW_STYLE,
        };
        let me = std::process::id();
        let wait = Duration::from_millis(400);
        // A never shown window of a class only this test has here.
        let class = w!("ScrollBar");
        assert!(imp::answers(me, class, wait), "no window yet");
        let (made, ready) = std::sync::mpsc::channel();
        let (go, pump) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), w!("ScrollBar"), None, WINDOW_STYLE(0), 0, 0, 9, 9, None, None, None, None) }.unwrap();
            made.send(()).unwrap();
            pump.recv().unwrap();
            let mut msg = MSG::default();
            loop {
                while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                    unsafe { DispatchMessageW(&msg) };
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        ready.recv().unwrap();
        assert!(!imp::answers(me, class, wait), "it takes no messages yet");
        go.send(()).unwrap();
        assert!(imp::answers(me, class, wait));
    }

    /// A mutex name no other test or HZMM uses.
    #[cfg(windows)]
    fn unique_lock(what: &str) -> String {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
        format!("Local\\HZMM-Manager-test-{what}-{}-{nanos}", std::process::id())
    }

    #[cfg(windows)]
    #[test]
    fn a_lock_held_by_another_hzmm_is_told_apart() {
        let free = unique_lock("free");
        let imp::Lock::Taken(held) = imp::lock(&free) else { panic!("not taken") };
        // A later launch.
        assert_eq!(imp::lock(&free), imp::Lock::HeldElsewhere);
        // Given up: the next one takes it.
        unsafe { windows::Win32::Foundation::CloseHandle(held) }.unwrap();
        let imp::Lock::Taken(again) = imp::lock(&free) else { panic!("not taken again") };
        unsafe { windows::Win32::Foundation::CloseHandle(again) }.unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_lock_this_launch_may_not_open_is_held_elsewhere() {
        use windows::core::HSTRING;
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::Security::{
            InitializeAcl, InitializeSecurityDescriptor, SetSecurityDescriptorDacl, ACL, ACL_REVISION, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
            SECURITY_DESCRIPTOR,
        };
        use windows::Win32::System::Threading::CreateMutexW;
        // As an HZMM started as administrator leaves it to a normal launch:
        // there, but not to be opened (here an access list granting nobody).
        let name = unique_lock("denied");
        unsafe {
            let mut acl = vec![0u64; std::mem::size_of::<ACL>().div_ceil(8)];
            InitializeAcl(acl.as_mut_ptr().cast(), (acl.len() * 8) as u32, ACL_REVISION).unwrap();
            let mut descriptor = SECURITY_DESCRIPTOR::default();
            let psd = PSECURITY_DESCRIPTOR((&mut descriptor as *mut SECURITY_DESCRIPTOR).cast());
            InitializeSecurityDescriptor(psd, 1).unwrap();
            SetSecurityDescriptorDacl(psd, true, Some(acl.as_ptr().cast::<ACL>()), false).unwrap();
            let attributes = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: psd.0,
                bInheritHandle: false.into(),
            };
            let held = CreateMutexW(Some(&attributes as *const SECURITY_ATTRIBUTES), false, &HSTRING::from(&name)).unwrap();
            assert_eq!(imp::lock(&name), imp::Lock::HeldElsewhere);
            CloseHandle(held).unwrap();
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_1x_profile_is_beside_the_settings_folder() {
        // Electron's userData: package.json's name ("hzmm-app"; 1.x never
        // had a productName there) in %APPDATA%.
        assert_eq!(
            legacy_profile(Path::new("C:\\Users\\X\\AppData\\Roaming\\hzmm-manager")).unwrap(),
            Path::new("C:\\Users\\X\\AppData\\Roaming\\hzmm-app")
        );
        assert_eq!(legacy_profile(Path::new("")), None);
    }

    /// `profile`'s lockfile opened as Chromium's process singleton opens it
    /// while 1.x runs.
    #[cfg(windows)]
    fn open_as_chromium(profile: &Path) -> windows::core::Result<windows::Win32::Foundation::HANDLE> {
        use windows::core::HSTRING;
        use windows::Win32::Foundation::GENERIC_WRITE;
        use windows::Win32::Storage::FileSystem::{CreateFileW, CREATE_ALWAYS, FILE_FLAG_DELETE_ON_CLOSE, FILE_SHARE_READ};
        let lockfile = HSTRING::from(profile.join("lockfile").as_os_str());
        unsafe { CreateFileW(&lockfile, GENERIC_WRITE.0, FILE_SHARE_READ, None, CREATE_ALWAYS, FILE_FLAG_DELETE_ON_CLOSE, None) }
    }

    #[cfg(windows)]
    #[test]
    fn a_running_1x_is_told_by_its_lockfile() {
        use windows::Win32::Foundation::CloseHandle;
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("hzmm-app");
        // Never installed: nothing is made.
        assert_eq!(take_legacy_lock(&profile), LegacyLock::NotInstalled);
        assert!(!profile.exists());
        // Installed and running: Chromium's process singleton holds it.
        std::fs::create_dir(&profile).unwrap();
        let chromium = open_as_chromium(&profile).unwrap();
        assert_eq!(take_legacy_lock(&profile), LegacyLock::HeldBy1x);
        assert_eq!(take_legacy_lock(&profile), LegacyLock::HeldBy1x);
        // No such 1.x window here: that one only Chromium makes.
        assert!(!legacy_window_open(&profile));
        // 1.x quit: the file went with it.
        unsafe { CloseHandle(chromium) }.unwrap();
        assert!(!profile.join("lockfile").exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_held_lockfile_keeps_1x_from_starting() {
        use windows::Win32::Foundation::{CloseHandle, ERROR_SHARING_VIOLATION};
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("hzmm-app");
        std::fs::create_dir(&profile).unwrap();
        // One a 1.x that crashed left behind is taken over.
        let lockfile = profile.join("lockfile");
        std::fs::write(&lockfile, b"").unwrap();
        let held = imp::open_legacy_lock(&profile).unwrap();
        // 1.x starting meanwhile: Chromium's process singleton opens it so,
        // and fails (its requestSingleInstanceLock is false, and it quits).
        assert_eq!(open_as_chromium(&profile).unwrap_err().code(), ERROR_SHARING_VIOLATION.to_hresult());
        // The file alone doesn't tell this 2.x from 1.x: a launch tells them
        // apart by its own lock (Instance::take_legacy_lock).
        assert_eq!(take_legacy_lock(&profile), LegacyLock::HeldBy1x);
        // This process ends: the file goes with it, and 1.x may start again.
        unsafe { CloseHandle(held) }.unwrap();
        assert!(!lockfile.exists());
        let chromium = open_as_chromium(&profile).unwrap();
        unsafe { CloseHandle(chromium) }.unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_launch_without_a_lock_takes_no_held_lockfile_for_1x() {
        use windows::core::HSTRING;
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::CreateEventW;
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("hzmm-manager");
        let profile = legacy_profile(&config_dir).unwrap();
        std::fs::create_dir(&profile).unwrap();
        // Another 2.x runs, holding 1.x's lockfile as every 2.x does.
        let other = imp::open_legacy_lock(&profile).unwrap();
        // The lock's name belongs to something that is no mutex: no lock can
        // be had at all.
        let (mutex, _) = names(&config_dir);
        let squatter = unsafe { CreateEventW(None, false, false, &HSTRING::from(mutex)) }.unwrap();
        let lockless = acquire(&config_dir, &["hzmm-manager.exe".into()]).expect("a second HZMM rather than none");
        // It can't tell that 2.x from 1.x by the file: it starts, as the
        // second HZMM it is anyway, instead of saying 1.x runs.
        assert!(matches!(lockless.take_legacy_lock(&profile), LegacyLock::Failed(_)));
        lockless.release();
        unsafe { CloseHandle(squatter) }.unwrap();
        // With its lock, a launch knows the holder is 1.x.
        let locked = acquire(&config_dir, &["hzmm-manager.exe".into()]).expect("the lock");
        assert_eq!(locked.take_legacy_lock(&profile), LegacyLock::HeldBy1x);
        locked.release();
        unsafe { CloseHandle(other) }.unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn waits_for_a_process_to_exit() {
        use std::os::windows::process::CommandExt;
        // A pid nobody has: no wait.
        let start = Instant::now();
        wait_for_exit(u32::MAX - 3, Duration::from_secs(10));
        assert!(start.elapsed() < Duration::from_secs(2));
        let mut child = std::process::Command::new("cmd").args(["/d", "/c", "exit"]).creation_flags(0x0800_0000).spawn().unwrap();
        let start = Instant::now();
        wait_for_exit(child.id(), Duration::from_secs(10));
        assert!(start.elapsed() < Duration::from_secs(5));
        let _ = child.wait();
    }
}
