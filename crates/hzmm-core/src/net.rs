//! services/net-client.ts + the network half of archive.ts's downloadFileOnce.
//!
//! [`Transport`] is one HTTP hop and nothing else (no redirect following), so
//! tests can stand in for the network. Redirect policy — the host allowlists
//! the TS checked on every hop — lives here above it and is shared by the real
//! transport and the fakes.
//!
//! The real transport is reqwest's blocking client. Two clients: API calls
//! get a total deadline per request; downloads get a per-read timeout, which
//! is the TS's 60 s idle timer. Both take their proxy per connection from
//! [`crate::net_proxy`] (the Windows settings: fixed proxy, setup script,
//! auto-detection) and trust the built-in Mozilla roots plus the Windows
//! certificate store, as Chromium did.
//!
//! No URL leaves this module in an error: a download-link request carries an
//! nxm link's key in its query and a signed CDN link its token, and errors
//! reach toasts, the log and problem reports. Messages name the host instead.

use crate::error::{Error, Result};
use regex::Regex;
use std::collections::HashSet;
use std::io::Read;
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub type Headers = Vec<(String, String)>;

pub fn header<'a>(headers: &'a Headers, name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Small API call: `timeout` caps the whole request.
    Api(Duration),
    /// Download: no total cap, but each read must make progress within
    /// [`DOWNLOAD_IDLE_TIMEOUT`].
    Download,
}

pub struct RawRequest {
    pub method: String,
    pub url: String,
    pub headers: Headers,
    pub body: Option<Vec<u8>>,
    pub mode: Mode,
}

pub struct RawResponse {
    pub status: u16,
    pub headers: Headers,
    pub body: Box<dyn Read + Send>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TransportError {
    Timeout,
    /// A download not sent: downloads are stopped
    /// ([`Transport::downloads_stopped`]).
    Stopped,
    Other(String),
}

/// One HTTP exchange. Never follows redirects.
pub trait Transport: Send + Sync {
    fn send(&self, req: RawRequest) -> std::result::Result<RawResponse, TransportError>;

    /// Whether downloads are stopped: HZMM is quitting, or Windows is ending
    /// the session. A download then fails with [`DOWNLOAD_STOPPED`], at its
    /// next read ([`stopped_read_error`]) or before it is sent
    /// ([`TransportError::Stopped`]); it is not tried again, and nothing a
    /// download fetched is installed. Only the app's own transport stops them.
    fn downloads_stopped(&self) -> bool {
        false
    }
}

pub const DOWNLOAD_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// What a download fails with once downloads are stopped. Never tried again:
/// nobody waits for it, while quitting and the end of the session wait for
/// the call it is in.
pub const DOWNLOAD_STOPPED: &str = "Download stopped: HZMM is closing";

/// The error a download's body read gives once downloads are stopped, told
/// apart from the network's own errors by [`is_stopped`].
pub fn stopped_read_error() -> std::io::Error {
    std::io::Error::other(StoppedRead)
}

/// Whether `e` is [`stopped_read_error`]'s.
pub fn is_stopped(e: &std::io::Error) -> bool {
    e.get_ref().is_some_and(|inner| inner.is::<StoppedRead>())
}

#[derive(Debug)]
struct StoppedRead;

impl std::fmt::Display for StoppedRead {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(DOWNLOAD_STOPPED)
    }
}

impl std::error::Error for StoppedRead {}

// ---------------------------------------------------------------------------
// URLs in messages
// ---------------------------------------------------------------------------

/// Where each http(s) URL in `text` starts and ends (byte offsets). A URL
/// runs to whitespace, a quote, `<`, `>` or a backtick, less trailing
/// punctuation and an unmatched closing bracket, as when a URL written in a
/// sentence is linked.
pub fn url_spans(text: &str) -> Vec<(usize, usize)> {
    static START: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)https?://").expect("url start"));
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for m in START.find_iter(text) {
        if spans.last().is_some_and(|&(_, end)| m.start() < end) {
            continue;
        }
        let rest = &text[m.start()..];
        let len = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '`'))
            .unwrap_or(rest.len());
        let mut url = &rest[..len];
        while let Some(last) = url.chars().last() {
            let unmatched = |open: char| url.matches(open).count() < url.matches(last).count();
            let trailing = match last {
                '.' | ',' | ';' | ':' | '!' | '?' | '*' | '_' | '~' | '\\' => true,
                ')' => unmatched('('),
                ']' => unmatched('['),
                _ => false,
            };
            if !trailing {
                break;
            }
            url = &url[..url.len() - last.len_utf8()];
        }
        spans.push((m.start(), m.start() + url.len()));
    }
    spans
}

/// A URL's host (and port): after `scheme://`, up to the path, query or
/// fragment, without user info.
fn url_host(url: &str) -> &str {
    let rest = url.find("://").map_or(url, |i| &url[i + 3..]);
    let authority = &rest[..rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len())];
    authority.rsplit('@').next().unwrap_or(authority)
}

/// `text` with each http(s) URL cut down to its host (and port).
pub fn redact_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (start, end) in url_spans(text) {
        out.push_str(&text[last..start]);
        out.push_str(url_host(&text[start..end]));
        last = end;
    }
    out.push_str(&text[last..]);
    out
}

// ---------------------------------------------------------------------------
// Buffered requests (netRequest)
// ---------------------------------------------------------------------------

pub struct RequestOptions<'a> {
    pub method: &'a str,
    pub headers: Headers,
    pub body: Option<Vec<u8>>,
    pub timeout: Duration,
    pub timeout_message: &'a str,
    /// Follow redirects only to these hostnames (exact). Empty = don't follow:
    /// the 3xx comes back like any other status, with an empty body.
    pub allowed_redirect_hosts: &'a [&'a str],
    pub max_redirects: u32,
}

impl Default for RequestOptions<'_> {
    fn default() -> Self {
        RequestOptions {
            method: "GET",
            headers: Vec::new(),
            body: None,
            timeout: Duration::from_millis(10000),
            timeout_message: "Request timed out",
            allowed_redirect_hosts: &[],
            max_redirects: 5,
        }
    }
}

#[derive(Debug, Clone)]
pub struct NetResponse {
    pub status: u16,
    pub headers: Headers,
    pub body: Vec<u8>,
}

impl NetResponse {
    /// The body decoded once as UTF-8 (lossy, as Buffer.toString did).
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    pub fn header(&self, name: &str) -> Option<&str> {
        header(&self.headers, name)
    }
}

fn is_redirect(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

fn resolve_location(base: &str, location: &str) -> Option<String> {
    let base = url::Url::parse(base).ok()?;
    base.join(location).ok().map(|u| u.to_string())
}

/// The largest answer [`request`] keeps in memory (unpacked). The largest
/// seen, a mod's files and changelogs, are a few MB; files are downloads.
const MAX_ANSWER_BYTES: u64 = 64 * 1024 * 1024;

/// TS `netRequest`: non-2xx statuses come back as responses; errors are
/// network failures, the timeout, refused redirects and an answer too large.
pub fn request(t: &dyn Transport, url: &str, opts: &RequestOptions) -> Result<NetResponse> {
    let deadline = Instant::now() + opts.timeout;
    let mut current = url.to_string();
    let mut redirects_left = opts.max_redirects as i64;
    let mut method = opts.method.to_string();
    let mut body = opts.body.clone();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(Error::msg(opts.timeout_message));
        }
        let res = t
            .send(RawRequest {
                method: method.clone(),
                url: current.clone(),
                headers: opts.headers.clone(),
                body: body.clone(),
                mode: Mode::Api(remaining),
            })
            .map_err(|e| match e {
                TransportError::Timeout => Error::msg(opts.timeout_message),
                TransportError::Stopped => Error::msg(DOWNLOAD_STOPPED),
                TransportError::Other(m) => Error::msg(redact_urls(&m)),
            })?;
        if is_redirect(res.status) {
            if opts.allowed_redirect_hosts.is_empty() {
                return Ok(NetResponse { status: res.status, headers: res.headers, body: Vec::new() });
            }
            let location = header(&res.headers, "location").unwrap_or("").to_string();
            redirects_left -= 1;
            if redirects_left < 0 {
                return Err(Error::msg("Too many redirects"));
            }
            let next = resolve_location(&current, &location);
            let host = next
                .as_deref()
                .and_then(|n| url::Url::parse(n).ok())
                .and_then(|u| u.host_str().map(str::to_string));
            match (next, host) {
                (Some(n), Some(h)) if opts.allowed_redirect_hosts.contains(&h.as_str()) => {
                    if res.status == 303 {
                        method = "GET".into();
                        body = None;
                    }
                    current = n;
                    continue;
                }
                (next, h) => {
                    let host = h.unwrap_or_else(|| host_of(next.as_deref().unwrap_or(&location)));
                    return Err(Error::msg(format!("Redirect to disallowed host: {host}")));
                }
            }
        }
        let mut buf = Vec::new();
        res.body.take(MAX_ANSWER_BYTES + 1).read_to_end(&mut buf).map_err(|e| {
            if e.kind() == std::io::ErrorKind::TimedOut {
                Error::msg(opts.timeout_message)
            } else {
                Error::msg(redact_urls(&e.to_string()))
            }
        })?;
        if buf.len() as u64 > MAX_ANSWER_BYTES {
            return Err(Error::msg("The server's answer is too large"));
        }
        return Ok(NetResponse { status: res.status, headers: res.headers, body: buf });
    }
}

// ---------------------------------------------------------------------------
// Download hops (downloadFileOnce's request part)
// ---------------------------------------------------------------------------

/// TS isHostAllowed: exact hostname unless the entry opts in with `*.`.
pub fn is_host_allowed(hostname: &str, allowed: &[&str]) -> bool {
    allowed.iter().any(|h| {
        if h.is_empty() {
            return false;
        }
        if let Some(suffix) = h.strip_prefix('*') {
            if suffix.starts_with('.') {
                return hostname.ends_with(suffix);
            }
        }
        hostname == *h
    })
}

/// https + allowlisted host, for a download URL.
pub fn is_download_url_allowed(target: &str, allowed: &[&str]) -> bool {
    match url::Url::parse(target) {
        Ok(u) => u.scheme() == "https" && u.host_str().is_some_and(|h| is_host_allowed(h, allowed)),
        Err(_) => false,
    }
}

fn host_of(target: &str) -> String {
    url::Url::parse(target)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_else(|| url_host(target).to_string())
}

/// A refused or failed download hop. `retriable` mirrors the TS
/// `downloadRetriable` tag (network hiccups yes, policy refusals no).
#[derive(Debug, Clone)]
pub struct DownloadError {
    pub message: String,
    pub retriable: bool,
}

impl DownloadError {
    pub fn fatal(m: impl Into<String>) -> Self {
        DownloadError { message: m.into(), retriable: false }
    }
    pub fn retriable(m: impl Into<String>) -> Self {
        DownloadError { message: m.into(), retriable: true }
    }
}

/// GET `url` for a download, following up to 5 redirects, each hop (and the
/// first URL) required to be https on an allowed host. Only the host is ever
/// reported (signed CDN URLs carry tokens).
pub fn open_download(
    t: &dyn Transport,
    url: &str,
    headers: &Headers,
    allowed: &[&str],
) -> std::result::Result<RawResponse, DownloadError> {
    let blocked = |target: &str| {
        DownloadError::fatal(format!(
            "Download blocked: host \"{}\" is not in the allowed list",
            host_of(target)
        ))
    };
    if !is_download_url_allowed(url, allowed) {
        return Err(blocked(url));
    }
    let mut current = url.to_string();
    let mut redirects_left = 5i32;
    loop {
        let res = t
            .send(RawRequest {
                method: "GET".into(),
                url: current.clone(),
                headers: headers.clone(),
                body: None,
                mode: Mode::Download,
            })
            .map_err(|e| match e {
                TransportError::Timeout => DownloadError::retriable(format!(
                    "Download stalled (no data for {}s)",
                    DOWNLOAD_IDLE_TIMEOUT.as_secs()
                )),
                TransportError::Stopped => DownloadError::fatal(DOWNLOAD_STOPPED),
                TransportError::Other(m) => DownloadError::retriable(format!("Download failed: {}", redact_urls(&m))),
            })?;
        if is_redirect(res.status) {
            redirects_left -= 1;
            if redirects_left < 0 {
                return Err(DownloadError::fatal("Download failed: too many redirects"));
            }
            let location = header(&res.headers, "location").unwrap_or("").to_string();
            let next = resolve_location(&current, &location).unwrap_or(location);
            if !is_download_url_allowed(&next, allowed) {
                return Err(blocked(&next));
            }
            current = next;
            continue;
        }
        return Ok(res);
    }
}

// ---------------------------------------------------------------------------
// The transport's own log lines
// ---------------------------------------------------------------------------

type LogSink = Box<dyn Fn(&str) + Send + Sync>;

static LOG: OnceLock<LogSink> = OnceLock::new();

/// Where the transport's own warnings go (a client that had to leave out the
/// Windows certificate store, a proxy setting that can't be followed). The
/// app passes the core's log at start; until then they go to stderr.
pub fn set_log(f: impl Fn(&str) + Send + Sync + 'static) {
    let _ = LOG.set(Box::new(f));
}

pub(crate) fn log_warn(message: &str) {
    match LOG.get() {
        Some(f) => f(message),
        None => eprintln!("{message}"),
    }
}

/// [`log_warn`], once per distinct message for the run.
pub(crate) fn log_once(message: String) {
    static SAID: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);
    let first = SAID.lock().unwrap_or_else(|e| e.into_inner()).insert(message.clone());
    if first {
        log_warn(&message);
    }
}

// ---------------------------------------------------------------------------
// The real transport
// ---------------------------------------------------------------------------

type Client = reqwest::blocking::Client;
type Builder = reqwest::blocking::ClientBuilder;

fn api_client() -> std::result::Result<&'static Client, TransportError> {
    static C: OnceLock<Client> = OnceLock::new();
    shared_client(&C, |b| b.timeout(None))
}

fn download_client() -> std::result::Result<&'static Client, TransportError> {
    static C: OnceLock<Client> = OnceLock::new();
    shared_client(&C, |b| {
        b.gzip(false)
            .connect_timeout(DOWNLOAD_IDLE_TIMEOUT)
            // Blocking reqwest applies this to the send and to every body
            // read on its own: the idle timeout.
            .timeout(DOWNLOAD_IDLE_TIMEOUT)
    })
}

/// The client kept in `cell`, built on first use. One that can't be built
/// is not kept: the next request tries again.
fn shared_client(
    cell: &'static OnceLock<Client>,
    configure: fn(Builder) -> Builder,
) -> std::result::Result<&'static Client, TransportError> {
    if let Some(client) = cell.get() {
        return Ok(client);
    }
    let built = with_store_fallback(
        |native_roots| build_client(configure, native_roots),
        |why| {
            log_once(format!(
                "Network: the Windows certificate store can't be used for HTTPS ({why}); trusting the built-in roots only"
            ))
        },
    )
    .map_err(|why| TransportError::Other(format!("HTTPS could not be set up: {why}")))?;
    Ok(cell.get_or_init(|| built))
}

/// `build(true)`, which trusts the Windows certificate store next to the
/// built-in roots; when that fails (rustls refuses every certificate read
/// from the store, or reading it panicked), `warn` with why and
/// `build(false)`. A store that can't be opened fails nothing: it adds no
/// roots.
fn with_store_fallback<T>(
    build: impl Fn(bool) -> std::result::Result<T, String>,
    warn: impl FnOnce(&str),
) -> std::result::Result<T, String> {
    build(true).or_else(|why| {
        warn(&why);
        build(false)
    })
}

fn build_client(configure: fn(Builder) -> Builder, native_roots: bool) -> std::result::Result<Client, String> {
    // Reading the store can panic on a certificate it doesn't expect, on the
    // client's own thread; blocking reqwest passes that on as a panic here.
    std::panic::catch_unwind(move || {
        configure(
            Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .proxy(reqwest::Proxy::custom(crate::net_proxy::proxy_url))
                .tls_built_in_native_certs(native_roots),
        )
        .build()
        .map_err(|e| error_text(&e))
    })
    .unwrap_or_else(|_| Err("setting up TLS failed".into()))
}

/// One line for a transport error: what failed and its innermost cause
/// ("error sending request: No connection could be made…"), where 1.x showed
/// Chromium's net::ERR_ codes. Any URL in it is cut down to its host.
fn error_text(e: &(dyn std::error::Error + 'static)) -> String {
    let top = e.to_string();
    let mut cause = None;
    let mut next = e.source();
    while let Some(s) = next {
        cause = Some(s);
        next = s.source();
    }
    let text = match cause.map(|c| c.to_string()) {
        Some(c) if !c.is_empty() && c != top => format!("{top}: {c}"),
        _ => top,
    };
    redact_urls(&text)
}

struct BodyReader(reqwest::blocking::Response);

impl Read for BodyReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buf).map_err(|e| {
            let timed_out = e.kind() == std::io::ErrorKind::TimedOut
                || e.get_ref()
                    .and_then(|inner| inner.downcast_ref::<reqwest::Error>())
                    .is_some_and(|re| re.is_timeout())
                || e.to_string().to_lowercase().contains("timed out");
            if timed_out {
                std::io::Error::new(std::io::ErrorKind::TimedOut, "timed out")
            } else {
                let text = match e.get_ref() {
                    Some(inner) => error_text(inner),
                    None => redact_urls(&e.to_string()),
                };
                std::io::Error::new(e.kind(), text)
            }
        })
    }
}

/// What a failed send says: the fixed timeout, else [`error_text`] without
/// the URL. A proxy that can't be reached reads like a server that can't be
/// (1.x said net::ERR_PROXY_CONNECTION_FAILED), so a request that went
/// `via_proxy` says so, without naming it.
fn send_error(e: reqwest::Error, via_proxy: bool) -> TransportError {
    if e.is_timeout() {
        return TransportError::Timeout;
    }
    let text = error_text(&e.without_url());
    TransportError::Other(if via_proxy { format!("{text} (through a proxy)") } else { text })
}

pub struct ReqwestTransport;

impl Transport for ReqwestTransport {
    fn send(&self, req: RawRequest) -> std::result::Result<RawResponse, TransportError> {
        send_routed(req, crate::net_proxy::route)
    }
}

/// [`ReqwestTransport::send`], with the proxy for the request settled by
/// `route`.
fn send_routed(
    req: RawRequest,
    route: impl FnOnce(&url::Url) -> crate::net_proxy::Route,
) -> std::result::Result<RawResponse, TransportError> {
    // An API call's time limit also covers what comes before it goes out, as
    // 1.x's timer covered Chromium's proxy lookup.
    let started = Instant::now();
    let client = match req.mode {
        Mode::Api(_) => api_client()?,
        Mode::Download => download_client()?,
    };
    let method = reqwest::Method::from_bytes(req.method.as_bytes())
        .map_err(|e| TransportError::Other(e.to_string()))?;
    // The proxy is settled here, on the caller's thread: a setup script or
    // auto-detection can take seconds, and the client's own thread, which
    // asks again when it connects, then finds the answer kept.
    let via_proxy =
        url::Url::parse(&req.url).is_ok_and(|u| matches!(route(&u), crate::net_proxy::Route::Proxy(_)));
    let mut rb = client.request(method, &req.url);
    for (k, v) in &req.headers {
        rb = rb.header(k.as_str(), v.as_str());
    }
    if let Some(body) = req.body {
        rb = rb.body(body);
    }
    if let Mode::Api(t) = req.mode {
        let left = t.saturating_sub(started.elapsed());
        if left.is_zero() {
            return Err(TransportError::Timeout);
        }
        rb = rb.timeout(left);
    }
    let res = rb.send().map_err(|e| send_error(e, via_proxy))?;
    let status = res.status().as_u16();
    let headers = res
        .headers()
        .iter()
        .map(|(k, v)| (k.as_str().to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
        .collect();
    Ok(RawResponse { status, headers, body: Box::new(BodyReader(res)) })
}

#[cfg(test)]
pub(crate) mod fake {
    //! A scripted transport for tests.
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    pub enum Reply {
        Ok { status: u16, headers: Headers, body: Vec<u8> },
        /// Body that yields `bytes` then fails with this error kind.
        Broken { status: u16, headers: Headers, bytes: Vec<u8>, timeout: bool },
        /// A 200 whose body yields `bytes`, then fails as the app's transport
        /// fails a download it stopped ([`stopped_read_error`]).
        StoppedMidway { bytes: Vec<u8> },
        Err(TransportError),
    }

    impl Reply {
        pub fn ok(status: u16, body: impl Into<Vec<u8>>) -> Reply {
            Reply::Ok { status, headers: vec![], body: body.into() }
        }
        pub fn with_headers(status: u16, headers: &[(&str, &str)], body: impl Into<Vec<u8>>) -> Reply {
            Reply::Ok {
                status,
                headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
                body: body.into(),
            }
        }
        pub fn redirect(status: u16, to: &str) -> Reply {
            Reply::with_headers(status, &[("location", to)], Vec::new())
        }
    }

    /// A request as a [`FakeTransport::route`] handler sees it.
    pub struct Seen<'a> {
        #[allow(dead_code)]
        pub method: &'a str,
        pub url: &'a str,
        pub headers: &'a Headers,
        pub body: Option<&'a [u8]>,
    }

    impl Seen<'_> {
        pub fn header(&self, name: &str) -> Option<&str> {
            header(self.headers, name)
        }
        /// The body parsed as JSON (GraphQL calls).
        pub fn json(&self) -> serde_json::Value {
            self.body.and_then(|b| serde_json::from_slice(b).ok()).unwrap_or(serde_json::Value::Null)
        }
    }

    type Router = Box<dyn Fn(&Seen) -> Reply + Send + Sync>;

    #[derive(Default)]
    pub struct FakeTransport {
        pub replies: Mutex<VecDeque<Reply>>,
        pub seen: Mutex<Vec<(String, String, Headers)>>,
        /// Request bodies, in the order of `seen`.
        pub bodies: Mutex<Vec<Option<Vec<u8>>>>,
        router: Mutex<Option<Router>>,
        /// What `downloads_stopped` answers. Replies are served whatever it
        /// says: a download fetched in full counts as one whose last read
        /// came back just before the stop.
        stopped: std::sync::atomic::AtomicBool,
    }

    impl FakeTransport {
        pub fn new(replies: Vec<Reply>) -> Self {
            FakeTransport { replies: Mutex::new(replies.into()), ..Default::default() }
        }
        /// From now on downloads are stopped (HZMM quitting, the end of the
        /// Windows session).
        pub fn stop_downloads(&self) {
            self.stopped.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        pub fn push(&self, r: Reply) {
            self.replies.lock().unwrap().push_back(r);
        }
        pub fn urls(&self) -> Vec<String> {
            self.seen.lock().unwrap().iter().map(|(_, u, _)| u.clone()).collect()
        }
        /// Answer every request (once the scripted replies are used up) from
        /// `f`, like a fake server.
        pub fn route(&self, f: impl Fn(&Seen) -> Reply + Send + Sync + 'static) {
            *self.router.lock().unwrap() = Some(Box::new(f));
        }
        /// Every JSON request body sent so far.
        pub fn json_bodies(&self) -> Vec<serde_json::Value> {
            self.bodies
                .lock()
                .unwrap()
                .iter()
                .flatten()
                .filter_map(|b| serde_json::from_slice(b).ok())
                .collect()
        }
    }

    impl Reply {
        /// 200 with a JSON body.
        pub fn json(v: &serde_json::Value) -> Reply {
            Reply::with_headers(200, &[("content-type", "application/json")], serde_json::to_vec(v).unwrap())
        }
        pub fn json_status(status: u16, v: &serde_json::Value) -> Reply {
            Reply::with_headers(status, &[("content-type", "application/json")], serde_json::to_vec(v).unwrap())
        }
    }

    struct BrokenBody {
        data: std::io::Cursor<Vec<u8>>,
        timeout: bool,
    }
    impl Read for BrokenBody {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.data.read(buf)?;
            if n > 0 {
                return Ok(n);
            }
            if self.timeout {
                Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "timed out"))
            } else {
                Err(std::io::Error::new(std::io::ErrorKind::ConnectionReset, "connection reset"))
            }
        }
    }

    struct StoppedBody(std::io::Cursor<Vec<u8>>);
    impl Read for StoppedBody {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            match self.0.read(buf)? {
                0 => Err(stopped_read_error()),
                n => Ok(n),
            }
        }
    }

    impl Transport for FakeTransport {
        fn send(&self, req: RawRequest) -> std::result::Result<RawResponse, TransportError> {
            self.seen.lock().unwrap().push((req.method.clone(), req.url.clone(), req.headers.clone()));
            self.bodies.lock().unwrap().push(req.body.clone());
            let scripted = self.replies.lock().unwrap().pop_front();
            let reply = scripted.or_else(|| {
                self.router.lock().unwrap().as_ref().map(|f| {
                    f(&Seen { method: &req.method, url: &req.url, headers: &req.headers, body: req.body.as_deref() })
                })
            });
            match reply {
                None => Err(TransportError::Other(format!("no scripted reply for {}", req.url))),
                Some(Reply::Ok { status, headers, body }) => {
                    Ok(RawResponse { status, headers, body: Box::new(std::io::Cursor::new(body)) })
                }
                Some(Reply::Broken { status, headers, bytes, timeout }) => Ok(RawResponse {
                    status,
                    headers,
                    body: Box::new(BrokenBody { data: std::io::Cursor::new(bytes), timeout }),
                }),
                Some(Reply::StoppedMidway { bytes }) => {
                    Ok(RawResponse { status: 200, headers: vec![], body: Box::new(StoppedBody(std::io::Cursor::new(bytes))) })
                }
                Some(Reply::Err(e)) => Err(e),
            }
        }

        fn downloads_stopped(&self) -> bool {
            self.stopped.load(std::sync::atomic::Ordering::SeqCst)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::*;
    use super::*;

    #[test]
    fn non_2xx_resolves_and_redirects_need_allowlist() {
        let t = FakeTransport::new(vec![Reply::ok(404, "nope")]);
        let r = request(&t, "https://api.example.com/x", &RequestOptions::default()).unwrap();
        assert_eq!((r.status, r.text().as_str()), (404, "nope"));

        let t = FakeTransport::new(vec![Reply::redirect(302, "https://evil.example/")]);
        let r = request(&t, "https://api.example.com/x", &RequestOptions::default()).unwrap();
        assert_eq!(r.status, 302);

        let t = FakeTransport::new(vec![Reply::redirect(302, "https://evil.example/"), Reply::ok(200, "x")]);
        let opts = RequestOptions { allowed_redirect_hosts: &["api.example.com"], ..Default::default() };
        let e = request(&t, "https://api.example.com/x", &opts).unwrap_err();
        assert_eq!(e.message, "Redirect to disallowed host: evil.example");

        let t = FakeTransport::new(vec![Reply::redirect(302, "/y"), Reply::ok(200, "ok")]);
        let r = request(&t, "https://api.example.com/x", &opts).unwrap();
        assert_eq!(r.text(), "ok");
        assert_eq!(t.urls(), vec!["https://api.example.com/x", "https://api.example.com/y"]);
    }

    #[test]
    fn timeout_message() {
        let t = FakeTransport::new(vec![Reply::Err(TransportError::Timeout)]);
        let opts = RequestOptions { timeout_message: "GitHub API request timed out", ..Default::default() };
        assert_eq!(request(&t, "https://x/", &opts).unwrap_err().message, "GitHub API request timed out");
    }

    #[test]
    fn an_answer_too_large_to_keep_is_an_error() {
        let largest = MAX_ANSWER_BYTES as usize;
        let t = FakeTransport::new(vec![Reply::ok(200, vec![b'x'; largest]), Reply::ok(200, vec![b'x'; largest + 1])]);
        assert_eq!(request(&t, "https://x/", &RequestOptions::default()).unwrap().body.len(), largest);
        let e = request(&t, "https://x/", &RequestOptions::default()).unwrap_err();
        assert_eq!(e.message, "The server's answer is too large");
    }

    #[test]
    fn host_rules() {
        assert!(is_host_allowed("github.com", &["github.com"]));
        assert!(!is_host_allowed("gist.github.com", &["github.com"]));
        assert!(is_host_allowed("objects.githubusercontent.com", &["*.githubusercontent.com"]));
        assert!(!is_host_allowed("githubusercontent.com", &["*.githubusercontent.com"]));
        assert!(!is_host_allowed("x", &[]));
        assert!(!is_download_url_allowed("http://github.com/a", &["github.com"]));
    }

    #[test]
    fn download_hops_are_each_checked() {
        let t = FakeTransport::new(vec![Reply::redirect(302, "https://evil.example/f.zip?token=secret")]);
        let e = open_download(&t, "https://github.com/a", &vec![], &["github.com"]).err().unwrap();
        assert_eq!(e.message, "Download blocked: host \"evil.example\" is not in the allowed list");
        assert!(!e.retriable);
        let t = FakeTransport::new((0..6).map(|_| Reply::redirect(302, "https://github.com/a")).collect());
        let e = open_download(&t, "https://github.com/a", &vec![], &["github.com"]).err().unwrap();
        assert_eq!(e.message, "Download failed: too many redirects");
        let e = open_download(&FakeTransport::default(), "https://other/x", &vec![], &["github.com"]).err().unwrap();
        assert!(e.message.contains("\"other\""));
    }

    #[test]
    fn a_stopped_download_is_no_network_failure() {
        let t = FakeTransport::new(vec![Reply::Err(TransportError::Stopped)]);
        let e = open_download(&t, "https://github.com/a", &vec![], &["github.com"]).err().unwrap();
        assert_eq!(e.message, DOWNLOAD_STOPPED);
        assert!(!e.retriable);
        // A body read stopped is told apart by its error, not by its text.
        assert!(is_stopped(&stopped_read_error()));
        assert_eq!(stopped_read_error().to_string(), DOWNLOAD_STOPPED);
        let reset = std::io::Error::new(std::io::ErrorKind::ConnectionReset, "connection reset");
        for other in [std::io::Error::other(DOWNLOAD_STOPPED), reset] {
            assert!(!is_stopped(&other), "{other}");
        }
        // Only the app's own transport ever stops downloads.
        assert!(!ReqwestTransport.downloads_stopped());
        assert!(!t.downloads_stopped());
        t.stop_downloads();
        assert!(t.downloads_stopped());
    }

    const KEY_URL: &str =
        "https://api.nexusmods.com/v1/games/humanitz/mods/62/files/368/download_link.json?key=SECRET&expires=1";

    #[test]
    fn urls_in_messages_are_cut_to_their_host() {
        assert_eq!(
            redact_urls(&format!("error sending request for url ({KEY_URL}): connection reset")),
            "error sending request for url (api.nexusmods.com): connection reset"
        );
        assert_eq!(redact_urls("see https://u:p@cdn.example:8443/f.zip?md5=x, then"), "see cdn.example:8443, then");
        assert_eq!(redact_urls("HTTP://Host.example/a?b and http://x/"), "Host.example and x");
        assert_eq!(redact_urls("https://a.example\\b?k=1"), "a.example");
        assert_eq!(redact_urls("no url here"), "no url here");
        // Where a URL written in a sentence ends.
        let text = "(https://a.example/x?k=1). \"https://b.example/(y)?k=2\" https://c.example/z?k=3\\\" <https://d.example/>";
        let spans: Vec<&str> = url_spans(text).into_iter().map(|(s, e)| &text[s..e]).collect();
        assert_eq!(
            spans,
            ["https://a.example/x?k=1", "https://b.example/(y)?k=2", "https://c.example/z?k=3", "https://d.example/"]
        );
        // A URL inside another one's query is part of it.
        assert_eq!(url_spans("https://a.example/?next=http://b.example/").len(), 1);
    }

    #[test]
    fn transport_errors_name_the_host_only() {
        let t = FakeTransport::new(vec![Reply::Err(TransportError::Other(format!(
            "error sending request for url ({KEY_URL}): connection reset"
        )))]);
        let e = request(&t, KEY_URL, &RequestOptions::default()).unwrap_err();
        assert_eq!(e.message, "error sending request for url (api.nexusmods.com): connection reset");

        let cdn = "https://cf-files.nexusmods.com/f.zip?md5=abc&expires=1&user_id=42";
        let t = FakeTransport::new(vec![Reply::Err(TransportError::Other(format!("tunnel to {cdn} failed")))]);
        let e = open_download(&t, cdn, &vec![], &["cf-files.nexusmods.com"]).err().unwrap();
        assert_eq!(e.message, "Download failed: tunnel to cf-files.nexusmods.com failed");
        assert!(e.retriable);

        // A redirect target that doesn't parse is still cut before its path.
        let t = FakeTransport::new(vec![Reply::redirect(302, "https://bad host/f.zip?token=secret")]);
        let e = open_download(&t, cdn, &vec![], &["cf-files.nexusmods.com"]).err().unwrap();
        assert_eq!(e.message, "Download blocked: host \"bad host\" is not in the allowed list");
        let t = FakeTransport::new(vec![Reply::redirect(302, "https://bad host/f.json?key=secret")]);
        let opts = RequestOptions { allowed_redirect_hosts: &["api.nexusmods.com"], ..Default::default() };
        assert_eq!(request(&t, KEY_URL, &opts).unwrap_err().message, "Redirect to disallowed host: bad host");
    }

    #[test]
    fn real_errors_are_the_failure_and_its_innermost_cause() {
        // The real client, without the network: a scheme it won't send...
        let opts = RequestOptions { timeout: Duration::from_secs(20), ..Default::default() };
        let e = request(&ReqwestTransport, "ftp://127.0.0.1/x?key=SECRET&expires=1", &opts).unwrap_err();
        assert_eq!(e.message, "builder error: URL scheme is not allowed");

        // ...and a loopback port nobody listens on (no proxy in between),
        // worded as for a request that went through a proxy: it says so.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let url = format!("http://127.0.0.1:{port}/v1/x.json?key=SECRET&expires=1");
        let client = Client::builder().no_proxy().build().unwrap();
        let err = client.get(&url).send().unwrap_err();
        assert!(err.to_string().contains("key=SECRET"), "reqwest's own text has the URL: {err}");
        let TransportError::Other(text) = send_error(err, true) else { panic!("not a timeout") };
        let cause = text
            .strip_prefix("error sending request: ")
            .and_then(|t| t.strip_suffix(" (through a proxy)"))
            .unwrap_or_else(|| panic!("{text}"));
        assert!(!cause.is_empty(), "{text}");
        assert!(!text.contains("SECRET") && !text.contains("/v1/"), "{text}");
    }

    fn get(url: String, limit: Duration) -> RawRequest {
        RawRequest { method: "GET".into(), url, headers: vec![], body: None, mode: Mode::Api(limit) }
    }

    #[test]
    fn settling_the_proxy_counts_toward_an_api_calls_time_limit() {
        use crate::net_proxy::Route;
        // Settling it takes the whole limit: timed out, and nothing went out.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/x", listener.local_addr().unwrap());
        let res = send_routed(get(url, Duration::from_millis(50)), |_| {
            std::thread::sleep(Duration::from_millis(80));
            Route::Direct
        });
        assert_eq!(res.err(), Some(TransportError::Timeout));
        assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock, "a request went out");

        // It takes part of the limit: the request gets the rest (this server
        // never answers).
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/x", silent.local_addr().unwrap());
        let started = Instant::now();
        let res = send_routed(get(url, Duration::from_millis(2000)), |_| {
            std::thread::sleep(Duration::from_millis(1500));
            Route::Direct
        });
        let took = started.elapsed();
        assert_eq!(res.err(), Some(TransportError::Timeout));
        assert!(took >= Duration::from_millis(2000) && took < Duration::from_millis(3000), "{took:?}");
    }

    #[test]
    fn a_client_leaves_out_the_windows_store_when_it_cant_be_used() {
        let mut warned = Vec::new();
        let built = with_store_fallback(
            |native| match native {
                true => Err("builder error: zero valid certificates found in native root store".to_string()),
                false => Ok("built-in roots"),
            },
            |why| warned.push(why.to_string()),
        );
        assert_eq!(built, Ok("built-in roots"));
        assert_eq!(warned, ["builder error: zero valid certificates found in native root store"]);
        assert_eq!(with_store_fallback(|_| Ok::<_, String>(1), |_| panic!("no warning")), Ok(1));
        // Both real clients build here (this reads the certificate store).
        assert!(api_client().is_ok() && download_client().is_ok());
    }
}
