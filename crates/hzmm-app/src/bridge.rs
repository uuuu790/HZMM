//! The UI's way into hzmm-core (what preload/index.ts + ipcRenderer were).
//!
//! Core is synchronous: every call runs on tokio's blocking pool, never on
//! the UI thread and never inside an async task (blocking reqwest panics
//! there). Core's pushes (`CoreEvent`) arrive on a channel that the App
//! drains on the UI thread.
//!
//! A call counts as work under way until it returns (but for
//! `call_untracked`'s network work). Electron ran 1.x's handlers on its one
//! main thread, so a quit or the end of the Windows session only ever came
//! between two of them; here quitting and the session's end close the gate
//! for good (no new call starts), wait for the calls under way, and end the
//! process (shell.rs). Downloads stop at the closed gate ([`gated`]): 1.x's
//! quit ended them with its process, and nothing they fetch may be installed
//! once HZMM is closing.

use hzmm_core::events::CoreEvent;
use hzmm_core::net::{stopped_read_error, Mode, RawRequest, RawResponse, Transport, TransportError};
use hzmm_core::Core;
use std::io::{self, Read};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

static CORE: OnceLock<Arc<Core>> = OnceLock::new();
static EVENTS: Mutex<Option<UnboundedReceiver<CoreEvent>>> = Mutex::new(None);
static WORK: Work = Work::new();

/// Installs the core and starts collecting its pushes for the App. Once.
pub fn install(core: Core) -> Arc<Core> {
    let (tx, rx) = unbounded_channel();
    core.set_event_sink(Arc::new(move |ev| {
        let _ = tx.send(ev);
    }));
    *EVENTS.lock().unwrap_or_else(|e| e.into_inner()) = Some(rx);
    let core = Arc::new(core);
    if CORE.set(core.clone()).is_err() {
        panic!("bridge::install called twice");
    }
    core
}

/// The core; `install` ran before the window opened.
pub fn core() -> &'static Arc<Core> {
    CORE.get().expect("bridge::install not called")
}

/// The core, if it is up yet (the panic hook, the single-instance thread).
pub fn try_core() -> Option<&'static Arc<Core>> {
    CORE.get()
}

/// Runs `f` on the blocking pool and waits for it without holding up the UI.
/// A panic inside core resumes here (the panic hook logs it). It counts as
/// work under way until `f` returns; once the gate is closed it never starts
/// (the app is quitting, or the Windows session ending).
pub async fn call<R: Send + 'static>(f: impl FnOnce(&Core) -> R + Send + 'static) -> R {
    let running = WORK.enter().await;
    // The count goes with the closure: a caller that stops waiting (its
    // page gone) leaves the work counted until it is really done.
    run(move |core| {
        let _running = running;
        f(core)
    })
    .await
}

/// As `call`, for network work that may run long and loses nothing when cut
/// short: Nexus and GitHub queries, whose answers are only kept in memory
/// (UE4SS's status also reads the game folder); the problem report's send;
/// an update check, whose writes are each whole or not made; the app
/// update's download into a file of its own, checked again before use.
/// Quitting and the end of the session don't wait for it, as 1.x's quit
/// didn't wait for its requests. It too starts only while the gate is open.
pub async fn call_untracked<R: Send + 'static>(f: impl FnOnce(&Core) -> R + Send + 'static) -> R {
    WORK.wait_open().await;
    run(f).await
}

async fn run<R: Send + 'static>(f: impl FnOnce(&Core) -> R + Send + 'static) -> R {
    let core = core().clone();
    match tokio::task::spawn_blocking(move || f(&core)).await {
        Ok(r) => r,
        Err(e) => match e.try_into_panic() {
            Ok(payload) => std::panic::resume_unwind(payload),
            Err(e) => panic!("core task cancelled: {e}"),
        },
    }
}

/// How many core calls are under way.
pub fn running() -> usize {
    WORK.running()
}

/// No new core call starts, for good (quitting, the Windows session
/// ending), and the downloads under way stop.
pub fn close_gate() {
    WORK.close();
}

/// Blocks until no core call is under way (true) or `timeout` has passed
/// (false).
pub fn wait_idle(timeout: Duration) -> bool {
    WORK.wait_idle(timeout)
}

/// The pushes collected since `install`; the App takes them once.
pub fn take_events() -> Option<UnboundedReceiver<CoreEvent>> {
    EVENTS.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// `inner` (core's network) with downloads that stop at the closed gate.
pub fn gated<T: Transport>(inner: T) -> GatedTransport<T> {
    GatedTransport { inner, work: &WORK }
}

/// A download under way when the gate closes fails at its next read, the
/// read that finds the end of the file included, and no new one is sent:
/// whatever a download fetches gets installed right after, inside the same
/// core call, and that must not start once HZMM is closing (nor hold up
/// quitting or the end of the session for the rest of the file). Core tells
/// that stop from a network failure (`TransportError::Stopped`, the read's
/// `stopped_read_error`): the download isn't tried again, and core asks
/// `downloads_stopped` once more before it installs what a download
/// fetched, so the call ends at once. API requests go through: they are
/// short, and an update check cut short would keep its errors as its answer.
pub struct GatedTransport<T> {
    inner: T,
    work: &'static Work,
}

impl<T: Transport> Transport for GatedTransport<T> {
    fn send(&self, req: RawRequest) -> Result<RawResponse, TransportError> {
        if req.mode != Mode::Download {
            return self.inner.send(req);
        }
        if !self.work.download_may_go() {
            return Err(TransportError::Stopped);
        }
        let RawResponse { status, headers, body } = self.inner.send(req)?;
        Ok(RawResponse { status, headers, body: Box::new(GatedBody { inner: body, work: self.work }) })
    }

    fn downloads_stopped(&self) -> bool {
        !self.work.download_may_go()
    }
}

struct GatedBody {
    inner: Box<dyn Read + Send>,
    work: &'static Work,
}

impl Read for GatedBody {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if !self.work.download_may_go() {
            return Err(stopped_read_error());
        }
        let n = self.inner.read(buf)?;
        // Again once the read is back: it may have waited on the network
        // while the gate closed, and its data (or the end) must not count.
        if !self.work.download_may_go() {
            return Err(stopped_read_error());
        }
        Ok(n)
    }
}

/// The core calls under way, and the gate new ones pass. Once closed the
/// gate stays closed: the app is quitting, or the Windows session ending,
/// and the process ends once the calls under way are done (shell.rs).
struct Work {
    state: Mutex<WorkState>,
    /// Signalled whenever a call under way ends.
    ended: Condvar,
}

struct WorkState {
    running: usize,
    closed: bool,
    /// A download was stopped since the gate closed (logged once).
    stopped_a_download: bool,
}

/// One call under way: it ends when this is dropped (returned, panicked, or
/// never run because the pool shut down).
struct Running(&'static Work);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.leave();
    }
}

impl Work {
    const fn new() -> Self {
        Work {
            state: Mutex::new(WorkState { running: 0, closed: false, stopped_a_download: false }),
            ended: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, WorkState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A call starts: at once while the gate is open, else never.
    async fn enter(&'static self) -> Running {
        match self.try_enter() {
            Some(running) => running,
            None => std::future::pending().await,
        }
    }

    /// Goes on while the gate is open (never once it closed), without
    /// counting as work under way.
    async fn wait_open(&self) {
        if self.lock().closed {
            std::future::pending::<()>().await;
        }
    }

    fn try_enter(&'static self) -> Option<Running> {
        let mut state = self.lock();
        if state.closed {
            return None;
        }
        state.running += 1;
        Some(Running(self))
    }

    fn leave(&self) {
        let mut state = self.lock();
        state.running = state.running.saturating_sub(1);
        self.ended.notify_all();
    }

    fn running(&self) -> usize {
        self.lock().running
    }

    fn close(&self) {
        self.lock().closed = true;
    }

    fn wait_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.lock();
        while state.running > 0 {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            state = self.ended.wait_timeout(state, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        true
    }

    /// Whether a download may go on: not while the gate is closed. The first
    /// one stopped after it closed is logged.
    fn download_may_go(&self) -> bool {
        let first = {
            let mut state = self.lock();
            if !state.closed {
                return true;
            }
            !std::mem::replace(&mut state.stopped_a_download, true)
        };
        if first {
            if let Some(core) = try_core() {
                core.log.info("HZMM is closing: the downloads under way stop, and nothing they fetched is installed");
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hzmm_core::net::{is_stopped, DOWNLOAD_STOPPED};

    fn work() -> &'static Work {
        Box::leak(Box::new(Work::new()))
    }

    #[test]
    fn counts_the_calls_under_way() {
        let w = work();
        assert_eq!(w.running(), 0);
        let a = w.try_enter().unwrap();
        let b = w.try_enter().unwrap();
        assert_eq!(w.running(), 2);
        drop(a);
        assert_eq!(w.running(), 1);
        drop(b);
        assert_eq!(w.running(), 0);
    }

    #[test]
    fn a_closed_gate_lets_nothing_new_start() {
        let w = work();
        let running = w.try_enter().unwrap();
        w.close();
        assert!(w.try_enter().is_none());
        // What was under way still counts until it ends.
        assert_eq!(w.running(), 1);
        drop(running);
        assert_eq!(w.running(), 0);
        // Closed for good.
        assert!(w.try_enter().is_none());
    }

    #[test]
    fn waits_for_the_last_call_or_the_time_limit() {
        let w = work();
        assert!(w.wait_idle(Duration::ZERO));
        let running = w.try_enter().unwrap();
        let start = Instant::now();
        assert!(!w.wait_idle(Duration::from_millis(50)));
        assert!(start.elapsed() >= Duration::from_millis(50));
        // Ended on another thread (the blocking pool) while waiting.
        let ender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            drop(running);
        });
        let start = Instant::now();
        assert!(w.wait_idle(Duration::from_secs(10)));
        assert!(start.elapsed() < Duration::from_secs(5));
        ender.join().unwrap();
    }

    #[test]
    fn a_call_at_the_closed_gate_never_starts() {
        let w = work();
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        rt.block_on(async {
            let running = tokio::time::timeout(Duration::from_secs(5), w.enter()).await.expect("an open gate held it");
            assert_eq!(w.running(), 1);
            drop(running);
            w.close();
            let waiting = tokio::spawn(w.enter());
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(!waiting.is_finished());
            assert_eq!(w.running(), 0);
        });
    }

    #[test]
    fn untracked_work_goes_only_through_an_open_gate_and_is_never_counted() {
        let w = work();
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), w.wait_open()).await.expect("an open gate held it");
            assert_eq!(w.running(), 0);
            w.close();
            let waiting = tokio::spawn(w.wait_open());
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(!waiting.is_finished());
            assert_eq!(w.running(), 0);
        });
    }

    /// The network, answering every request with `body`.
    struct Canned {
        body: &'static [u8],
        sent: std::sync::atomic::AtomicUsize,
    }

    impl Transport for Canned {
        fn send(&self, _req: RawRequest) -> Result<RawResponse, TransportError> {
            self.sent.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(RawResponse { status: 200, headers: vec![], body: Box::new(io::Cursor::new(self.body)) })
        }
    }

    fn gated_canned(w: &'static Work, body: &'static [u8]) -> GatedTransport<Canned> {
        GatedTransport { inner: Canned { body, sent: Default::default() }, work: w }
    }

    fn request(mode: Mode) -> RawRequest {
        RawRequest { method: "GET".into(), url: "https://example.com/f".into(), headers: vec![], body: None, mode }
    }

    fn sent(t: &GatedTransport<Canned>) -> usize {
        t.inner.sent.load(std::sync::atomic::Ordering::SeqCst)
    }

    #[test]
    fn api_requests_go_through_a_closed_gate() {
        let w = work();
        let t = gated_canned(w, b"{}");
        w.close();
        let mut text = String::new();
        t.send(request(Mode::Api(Duration::from_secs(5)))).unwrap().body.read_to_string(&mut text).unwrap();
        assert_eq!(text, "{}");
    }

    #[test]
    fn downloads_stop_at_the_closed_gate() {
        let w = work();
        let t = gated_canned(w, b"0123456789");
        assert!(!t.downloads_stopped());
        let mut whole = Vec::new();
        t.send(request(Mode::Download)).unwrap().body.read_to_end(&mut whole).unwrap();
        assert_eq!(whole, b"0123456789");

        // Under way when the gate closes: the next read fails, as a stop
        // that core tells from a network failure.
        let mut res = t.send(request(Mode::Download)).unwrap();
        let mut buf = [0u8; 4];
        assert_eq!(res.body.read(&mut buf).unwrap(), 4);
        w.close();
        assert!(is_stopped(&res.body.read(&mut buf).unwrap_err()));
        assert!(t.downloads_stopped());
        // A new one isn't sent.
        let before = sent(&t);
        assert!(matches!(t.send(request(Mode::Download)), Err(TransportError::Stopped)));
        assert_eq!(sent(&t), before);
    }

    #[test]
    fn the_end_of_a_download_reached_as_the_gate_closes_fails_too() {
        /// A last read that comes back with the end of the file just after
        /// the gate closed.
        struct EndsAsTheGateCloses(&'static Work);
        impl Read for EndsAsTheGateCloses {
            fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
                self.0.close();
                Ok(0)
            }
        }
        let w = work();
        let mut body = GatedBody { inner: Box::new(EndsAsTheGateCloses(w)), work: w };
        let mut whole = Vec::new();
        assert!(is_stopped(&body.read_to_end(&mut whole).unwrap_err()));
    }

    /// What the second read of a file does (the first gives one byte).
    #[derive(Clone, Copy)]
    enum SecondRead {
        /// Comes back with a byte just as the gate closes.
        ClosesTheGate,
        /// Fails as a reset connection does (core tries again after a
        /// pause), and the gate closes 200 ms later.
        BreaksOff,
    }

    /// The network, sending a 10-byte file.
    struct OneFile {
        work: &'static Work,
        second_read: SecondRead,
        sent: std::sync::atomic::AtomicUsize,
    }

    impl Transport for OneFile {
        fn send(&self, _req: RawRequest) -> Result<RawResponse, TransportError> {
            struct Body {
                work: &'static Work,
                second_read: SecondRead,
                reads: usize,
            }
            impl Read for Body {
                fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                    self.reads += 1;
                    if self.reads == 2 {
                        match self.second_read {
                            SecondRead::ClosesTheGate => self.work.close(),
                            SecondRead::BreaksOff => {
                                let work = self.work;
                                std::thread::spawn(move || {
                                    std::thread::sleep(Duration::from_millis(200));
                                    work.close();
                                });
                                return Err(io::Error::new(io::ErrorKind::ConnectionReset, "connection reset"));
                            }
                        }
                    }
                    let Some(first) = buf.first_mut() else { return Ok(0) };
                    *first = b'x';
                    Ok(1)
                }
            }
            self.sent.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let headers = vec![("content-length".to_string(), "10".to_string())];
            let body = Body { work: self.work, second_read: self.second_read, reads: 0 };
            Ok(RawResponse { status: 200, headers, body: Box::new(body) })
        }
    }

    /// A core on that network, behind a gate of its own, its folders in
    /// `root`.
    fn core_on(root: &std::path::Path, second_read: SecondRead) -> (Core, Arc<GatedTransport<OneFile>>) {
        let dirs = hzmm_core::ctx::Dirs {
            config_dir: root.join("config"),
            temp_dir: root.join("temp"),
            home_dir: root.join("home"),
            local_app_data: root.join("local"),
            exe_path: root.join("app").join("HZMM Manager.exe"),
            system_root: root.join("windows"),
        };
        let w = work();
        let net = Arc::new(GatedTransport { inner: OneFile { work: w, second_read, sent: Default::default() }, work: w });
        (Core::new(dirs, net.clone(), Arc::new(hzmm_core::sys::RealSystem), "2.0.0", false), net)
    }

    #[test]
    fn core_ends_a_download_stopped_at_the_gate_at_once_and_installs_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (core, net) = core_on(dir.path(), SecondRead::ClosesTheGate);
        let dest = dir.path().join("f.zip").to_string_lossy().into_owned();
        let download = || hzmm_core::archive::download_file(&core, "https://github.com/f.zip", &dest, None, &["github.com"]);
        let sent = || net.inner.sent.load(std::sync::atomic::Ordering::SeqCst);
        let started = Instant::now();
        assert_eq!(download().unwrap_err().message, DOWNLOAD_STOPPED);
        // Not tried again: no second request, and none of core's pauses
        // between tries (2 s, then 4 s).
        assert_eq!(sent(), 1);
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
        assert!(!std::path::Path::new(&dest).exists());
        // Nothing new goes out, and nothing a download fetched is installed.
        assert_eq!(download().unwrap_err().message, DOWNLOAD_STOPPED);
        assert_eq!(sent(), 1);
        assert_eq!(hzmm_core::archive::fail_if_downloads_stopped(&core).unwrap_err().message, DOWNLOAD_STOPPED);
    }

    #[test]
    fn core_cuts_its_pause_before_the_next_try_short_once_the_gate_closes() {
        let dir = tempfile::tempdir().unwrap();
        let (core, net) = core_on(dir.path(), SecondRead::BreaksOff);
        let dest = dir.path().join("f.zip").to_string_lossy().into_owned();
        let started = Instant::now();
        let e = hzmm_core::archive::download_file(&core, "https://github.com/f.zip", &dest, None, &["github.com"]).unwrap_err();
        assert_eq!(e.message, DOWNLOAD_STOPPED);
        // The first pause alone is 2 s.
        assert!(started.elapsed() < Duration::from_millis(1500), "{:?}", started.elapsed());
        assert_eq!(net.inner.sent.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(!std::path::Path::new(&dest).exists());
    }
}
