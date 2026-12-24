//! Which proxy each connection goes through, decided per connection the way
//! 1.x's Chromium decided it on Windows.
//!
//! - HZMM_TEST_PROXY, when set, is the proxy for every connection: test runs
//!   (rust/try-app.ps1 -NexusKey) point it at a dead local port to stay off
//!   the network. The log says so once (the proxy without its user name and
//!   password): left set in a shell, try-app's value makes every request of
//!   an HZMM started from there fail. A value that is no HTTP(S) proxy
//!   (blank, unreadable, a SOCKS proxy) sends every connection to the dead
//!   port 127.0.0.1:9 instead, also said once in the log, so a mistyped
//!   value keeps a run off the network too. HTTP_PROXY / HTTPS_PROXY /
//!   ALL_PROXY / NO_PROXY are not read: Chromium on Windows didn't read them,
//!   and one left set for command-line tools would send HZMM where 1.x never
//!   went.
//! - Otherwise the current user's Internet settings, read again for every
//!   decision, so a proxy tool switched on while HZMM runs is followed:
//!   auto-detection (WPAD) and/or a setup (PAC) script, run by WinHTTP;
//!   when those are off or fail, the fixed proxy with its per-scheme list and
//!   bypass list; else a direct connection. As in Chromium, localhost,
//!   loopback and link-local addresses always go direct.
//! - Only HTTP(S) proxies can be used (reqwest is built without SOCKS): a
//!   choice from the settings that names only SOCKS proxies goes direct,
//!   said once in the log. A setup script's SOCKS proxies never get here:
//!   WinHTTP skips SOCKS4 / SOCKS5 entries and reads a plain SOCKS entry as
//!   DIRECT, which ends the list. An answer that names only SOCKS proxies,
//!   or a plain SOCKS before any HTTP proxy, goes direct with nothing in the
//!   log.
//!
//! A decision from the settings is kept per scheme, host and port for a few
//! minutes while the settings stay the same, and a failed auto-detection or
//! setup script just as long, so a dead PAC server or a network without WPAD
//! costs its timeout once, not on every connection. That wait happens on the
//! thread that sends the request, never on a client's own thread.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long a decision from the Windows settings, or a failed auto-config,
/// is kept.
const CACHE_TTL: Duration = Duration::from_secs(5 * 60);
/// How much longer a decision stays readable for the connection it was
/// made for (see [`proxy_url`]).
const CONNECT_GRACE: Duration = Duration::from_secs(60);

/// Where a connection goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    Direct,
    /// Through this HTTP(S) proxy, as a URL (`http://host:port/`).
    Proxy(String),
    /// Only a SOCKS proxy is named (`host:port`), which can't be used here.
    Socks(String),
}

/// reqwest's proxy callback for both clients (it is given the scheme, host
/// and port only): the proxy's URL, None for a direct connection. It runs on
/// the client's own thread, which must not wait for a setup script, so it
/// takes the decision [`route`] made for the request on the caller's thread
/// (`ReqwestTransport::send` asks first), or without one the fixed settings.
pub fn proxy_url(url: &url::Url) -> Option<String> {
    match resolve(url, false) {
        Route::Proxy(proxy) => Some(proxy),
        Route::Direct => None,
        Route::Socks(server) => {
            crate::net::log_once(format!(
                "Network: the proxy settings name only a SOCKS proxy ({server}), which HZMM cannot use; connecting directly"
            ));
            None
        }
    }
}

/// The route for a connection to `url`; when the settings use
/// auto-detection or a setup script and nothing is kept for it, this waits
/// for WinHTTP's answer.
pub fn route(url: &url::Url) -> Route {
    resolve(url, true)
}

fn resolve(url: &url::Url, may_wait: bool) -> Route {
    resolve_with(url, may_wait, test_proxy_var().as_deref())
}

/// [`resolve`], given HZMM_TEST_PROXY's value.
fn resolve_with(url: &url::Url, may_wait: bool, test_proxy: Option<&str>) -> Route {
    let Some(target) = Target::of(url) else {
        return Route::Direct;
    };
    if let Some(value) = test_proxy {
        return test_route(value, crate::net::log_once);
    }
    if local_host(&target.host) {
        return Route::Direct;
    }
    // A failed read is a direct connection, as in Chromium.
    let config = winhttp::ie_config().unwrap_or_default();
    if may_wait {
        cached(&target, &config, || decide(&target, &config, winhttp::auto_proxy))
    } else {
        on_connect(&target, &config)
    }
}

/// What a decision depends on: the connection's scheme, host and port.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    scheme: String,
    host: String,
    port: u16,
}

impl Target {
    /// http(s) URLs only: nothing else goes through a proxy.
    fn of(url: &url::Url) -> Option<Target> {
        let scheme = url.scheme();
        if scheme != "http" && scheme != "https" {
            return None;
        }
        Some(Target {
            scheme: scheme.to_string(),
            host: url.host_str()?.to_ascii_lowercase(),
            port: url.port_or_known_default()?,
        })
    }

    fn key(&self) -> String {
        format!("{}://{}:{}", self.scheme, self.host, self.port)
    }

    /// What a PAC script is asked about: no path (Chromium strips https
    /// URLs the same way), the port only when it isn't the scheme's own.
    fn pac_url(&self) -> String {
        let own_port = if self.scheme == "https" { 443 } else { 80 };
        if self.port == own_port {
            format!("{}://{}/", self.scheme, self.host)
        } else {
            format!("{}://{}:{}/", self.scheme, self.host, self.port)
        }
    }
}

// ---------------------------------------------------------------------------
// HZMM_TEST_PROXY
// ---------------------------------------------------------------------------

/// HZMM_TEST_PROXY as this process has it (a value that isn't Unicode
/// still counts as set). This crate's own tests never read it: what they
/// send must not depend on the shell that runs them.
fn test_proxy_var() -> Option<String> {
    if cfg!(test) {
        return None;
    }
    std::env::var_os("HZMM_TEST_PROXY").map(|v| v.to_string_lossy().into_owned())
}

/// Where every connection goes when HZMM_TEST_PROXY can't be used: the
/// dead local port try-app sets it to.
const DEAD_TEST_PROXY: &str = "http://127.0.0.1:9/";

/// The route HZMM_TEST_PROXY's `value` gives every connection: its HTTP(S)
/// proxy, else [`DEAD_TEST_PROXY`]; either way said to `warn` (the app's
/// log, once per run). The variable is there to keep a run off the network,
/// so a value that can't be followed must not let connections out directly
/// or through the Windows settings. A proxy that is followed is said too:
/// left set in a shell, try-app's dead port makes every request of an HZMM
/// started from there fail, and only the log tells why.
fn test_route(value: &str, warn: impl FnOnce(String)) -> Route {
    let why = match proxy_from_url(value) {
        Some(Route::Proxy(proxy)) => {
            warn(format!(
                "Network: HZMM_TEST_PROXY is set: every connection goes through {}, the Windows settings are not read",
                without_userinfo(&proxy)
            ));
            return Route::Proxy(proxy);
        }
        Some(Route::Socks(_)) => "a SOCKS proxy, which HZMM cannot use",
        _ => "not an HTTP(S) proxy address",
    };
    warn(format!(
        "Network: HZMM_TEST_PROXY is {why}; every connection goes to the dead port {DEAD_TEST_PROXY} instead"
    ));
    Route::Proxy(DEAD_TEST_PROXY.to_string())
}

/// A proxy's URL as the log shows it: without the user name and password
/// the connection hands the proxy.
fn without_userinfo(proxy: &str) -> String {
    url::Url::parse(proxy)
        .map(|mut u| {
            let _ = u.set_password(None);
            let _ = u.set_username("");
            u.to_string()
        })
        .unwrap_or_default()
}

/// A proxy written as `[scheme://][user:password@]host[:port]`, http when
/// the scheme is left out; None when blank, unreadable or of another kind
/// than HTTP(S) or SOCKS.
fn proxy_from_url(value: &str) -> Option<Route> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let full = if value.contains("://") { value.to_string() } else { format!("http://{value}") };
    let mut u = url::Url::parse(&full).ok()?;
    let host = u.host_str().filter(|h| !h.is_empty())?.to_string();
    match u.scheme() {
        "http" | "https" => {
            u.set_path("/");
            u.set_query(None);
            u.set_fragment(None);
            Some(Route::Proxy(u.to_string()))
        }
        s if s.starts_with("socks") => Some(Route::Socks(match u.port() {
            Some(port) => format!("{host}:{port}"),
            None => host,
        })),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// The Windows settings' lists
// ---------------------------------------------------------------------------

/// Entries of a Windows proxy or bypass list.
fn list_entries(list: &str) -> impl Iterator<Item = &str> {
    list.split(|c: char| c == ';' || c == ',' || c.is_whitespace()).filter(|e| !e.is_empty())
}

/// The first HTTP(S) proxy and the first SOCKS proxy of a list part.
#[derive(Default)]
struct Slot {
    proxy: Option<String>,
    socks: Option<String>,
}

impl Slot {
    fn add(&mut self, route: Route) {
        match route {
            Route::Proxy(p) => {
                self.proxy.get_or_insert(p);
            }
            Route::Socks(s) => {
                self.socks.get_or_insert(s);
            }
            Route::Direct => {}
        }
    }

    fn route(self) -> Option<Route> {
        self.proxy.map(Route::Proxy).or(self.socks.map(Route::Socks))
    }
}

/// What a Windows proxy list gives a `scheme` connection: the fixed proxy
/// (`ProxyServer`) or WinHTTP's answer from a setup script. Entries are
/// `[<url scheme>=][<proxy scheme>://]<server>[:<port>]`, split by `;`, `,`
/// or spaces. Entries for the URL's scheme come first, then entries for
/// every scheme, then `socks=` (a SOCKS proxy for every scheme), as
/// Chromium reads the list; the first of a part that can be used wins (a
/// later one is a fallback).
pub fn pick_proxy(list: &str, scheme: &str) -> Route {
    let (mut own, mut any, mut fallback) = (Slot::default(), Slot::default(), Slot::default());
    for entry in list_entries(list) {
        let (key, server) = match entry.split_once('=') {
            Some((k, v)) => (Some(k.to_ascii_lowercase()), v),
            None => (None, entry),
        };
        let slot = match key.as_deref() {
            None => &mut any,
            Some("socks") => &mut fallback,
            Some(k) if k == scheme => &mut own,
            Some(_) => continue,
        };
        let default_scheme = if key.as_deref() == Some("socks") { "socks" } else { "http" };
        if let Some(route) = list_proxy(server, default_scheme) {
            slot.add(route);
        }
    }
    own.route().or_else(|| any.route()).or_else(|| fallback.route()).unwrap_or(Route::Direct)
}

/// One list entry's server: `[<proxy scheme>://]<host>[:<port>]`.
fn list_proxy(server: &str, default_scheme: &str) -> Option<Route> {
    let server = server.trim().trim_end_matches('/');
    let (scheme, host_port) = match server.split_once("://") {
        Some((s, rest)) => (s.to_ascii_lowercase(), rest),
        None => (default_scheme.to_string(), server),
    };
    let host_port = host_port.rsplit('@').next().unwrap_or(host_port);
    if host_port.is_empty() {
        return None;
    }
    match scheme.as_str() {
        "http" | "https" => {
            let mut u = url::Url::parse(&format!("{scheme}://{host_port}")).ok()?;
            u.host_str().filter(|h| !h.is_empty())?;
            u.set_path("/");
            u.set_query(None);
            u.set_fragment(None);
            Some(Route::Proxy(u.to_string()))
        }
        "socks" | "socks4" | "socks4a" | "socks5" | "socks5h" => Some(Route::Socks(host_port.to_string())),
        _ => None,
    }
}

/// Whether a Windows bypass list (`ProxyOverride`, or WinHTTP's) sends a
/// `scheme` connection to `host:port` direct. Entries are split by `;`, `,`
/// or spaces: `<local>` is every name without a dot; otherwise an address or
/// `address/bits`, or a name pattern with `*` and `?` wildcards (a leading
/// `.` means `*.`), each optionally with `scheme://` before and `:port`
/// after. Names compare without case.
pub fn bypassed(list: &str, scheme: &str, host: &str, port: u16) -> bool {
    list_entries(list).any(|entry| bypass_rule_matches(entry, scheme, host, port))
}

fn bypass_rule_matches(entry: &str, scheme: &str, host: &str, port: u16) -> bool {
    if entry.eq_ignore_ascii_case("<local>") {
        return !host.contains('.') && !host.contains(':');
    }
    if entry.starts_with('<') {
        return false;
    }
    let rest = match entry.split_once("://") {
        Some((s, rest)) if s.eq_ignore_ascii_case(scheme) => rest,
        Some(_) => return false,
        None => entry,
    };
    if let Some(net) = ip_rule(rest) {
        return unbracket(host).parse::<IpAddr>().is_ok_and(|ip| in_net(ip, net));
    }
    let (pattern, rule_port) = match rest.rsplit_once(':') {
        Some((p, n)) if !p.is_empty() && !p.ends_with(':') => match n.parse::<u16>() {
            Ok(n) => (p, Some(n)),
            Err(_) => (rest, None),
        },
        _ => (rest, None),
    };
    if rule_port.is_some_and(|p| p != port) {
        return false;
    }
    let pattern = pattern.to_ascii_lowercase();
    let pattern = if pattern.starts_with('.') { format!("*{pattern}") } else { pattern };
    wildcard_match(&pattern, &host.to_ascii_lowercase())
}

/// `*` is any run of characters, `?` one character.
fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ti));
            pi += 1;
        } else if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

/// Chromium's implicit bypass: localhost names, loopback and link-local
/// addresses never go through a proxy.
pub fn local_host(host: &str) -> bool {
    let host = unbracket(host).to_ascii_lowercase();
    if host == "localhost" || host.ends_with(".localhost") {
        return true;
    }
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(a)) => a.is_loopback() || a.is_link_local(),
        Ok(IpAddr::V6(a)) => a.is_loopback() || (a.segments()[0] & 0xffc0) == 0xfe80,
        Err(_) => false,
    }
}

fn unbracket(host: &str) -> &str {
    host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host)
}

/// `address` or `address/bits` (an IPv6 address with or without brackets).
fn ip_rule(entry: &str) -> Option<(IpAddr, u8)> {
    let (addr, bits) = match entry.split_once('/') {
        Some((a, b)) => (a, Some(b)),
        None => (entry, None),
    };
    let addr: IpAddr = unbracket(addr).parse().ok()?;
    let max = if addr.is_ipv4() { 32 } else { 128 };
    let bits = match bits {
        Some(b) => b.parse::<u8>().ok().filter(|&b| b <= max)?,
        None => max,
    };
    Some((addr, bits))
}

fn in_net(ip: IpAddr, (net, bits): (IpAddr, u8)) -> bool {
    let (a, n, width) = match (ip, net) {
        (IpAddr::V4(a), IpAddr::V4(n)) => (u128::from(u32::from(a)), u128::from(u32::from(n)), 32u32),
        (IpAddr::V6(a), IpAddr::V6(n)) => (u128::from(a), u128::from(n), 128u32),
        _ => return false,
    };
    let shift = width - u32::from(bits);
    bits == 0 || (a >> shift) == (n >> shift)
}

// ---------------------------------------------------------------------------
// The decision from the Windows settings
// ---------------------------------------------------------------------------

/// The current user's Internet settings, as WinHTTP reads them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct IeConfig {
    /// "Automatically detect settings" (WPAD).
    pub auto_detect: bool,
    /// "Use setup script": the PAC script's URL.
    pub pac_url: Option<String>,
    /// "Use a proxy server": the proxy list.
    pub proxy: Option<String>,
    /// Its bypass list.
    pub bypass: Option<String>,
}

impl IeConfig {
    fn is_automatic(&self) -> bool {
        self.auto_detect || self.pac_url.is_some()
    }

    /// The fixed proxy, unless the bypass list names the host.
    pub fn fixed_route(&self, scheme: &str, host: &str, port: u16) -> Route {
        match &self.proxy {
            Some(list) if !self.bypass.as_deref().is_some_and(|b| bypassed(b, scheme, host, port)) => {
                pick_proxy(list, scheme)
            }
            _ => Route::Direct,
        }
    }
}

/// WinHTTP's answer from auto-detection or a setup script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoAnswer {
    pub proxy: String,
    pub bypass: Option<String>,
}

/// The settings' route: auto-detection and/or the setup script first
/// (`auto` asks WinHTTP: its proxy list, None for direct, or the error),
/// skipped for a while after they failed under the same settings; then the
/// fixed proxy, as Chromium falls back when auto-config fails.
fn decide(
    t: &Target,
    config: &IeConfig,
    auto: impl FnOnce(&str, &IeConfig) -> Result<Option<AutoAnswer>, u32>,
) -> Route {
    if config.is_automatic() && !auto_failed_recently(config) {
        match auto(&t.pac_url(), config) {
            Ok(None) => return Route::Direct,
            Ok(Some(answer)) => {
                return match answer.bypass {
                    Some(b) if bypassed(&b, &t.scheme, &t.host, t.port) => Route::Direct,
                    _ => pick_proxy(&answer.proxy, &t.scheme),
                };
            }
            Err(code) => auto_failed(config, code),
        }
    }
    config.fixed_route(&t.scheme, &t.host, t.port)
}

struct Decision {
    config: IeConfig,
    at: Instant,
    route: Route,
}

static DECISIONS: LazyLock<Mutex<HashMap<String, Decision>>> = LazyLock::new(Mutex::default);

/// When auto-detection or the setup script failed, per settings.
static AUTO_FAILED: LazyLock<Mutex<HashMap<IeConfig, Instant>>> = LazyLock::new(Mutex::default);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The decision kept for `t` under `config`, if not older than `max_age`.
fn kept(t: &Target, config: &IeConfig, max_age: Duration) -> Option<Route> {
    lock(&DECISIONS)
        .get(&t.key())
        .filter(|d| d.config == *config && d.at.elapsed() < max_age)
        .map(|d| d.route.clone())
}

/// `decide`'s route for `t`, kept for [`CACHE_TTL`] while `config` stays
/// the same. The lock is not held while deciding.
fn cached(t: &Target, config: &IeConfig, decide: impl FnOnce() -> Route) -> Route {
    if let Some(route) = kept(t, config, CACHE_TTL) {
        return route;
    }
    let route = decide();
    let mut decisions = lock(&DECISIONS);
    decisions.retain(|_, d| d.at.elapsed() < CACHE_TTL + CONNECT_GRACE);
    decisions.insert(t.key(), Decision { config: config.clone(), at: Instant::now(), route: route.clone() });
    route
}

/// The route when the connection is made: the decision just made for the
/// request (it may have turned [`CACHE_TTL`] old since), else the fixed
/// settings; never a wait for auto-detection or a setup script.
fn on_connect(t: &Target, config: &IeConfig) -> Route {
    kept(t, config, CACHE_TTL + CONNECT_GRACE).unwrap_or_else(|| config.fixed_route(&t.scheme, &t.host, t.port))
}

fn auto_failed_recently(config: &IeConfig) -> bool {
    lock(&AUTO_FAILED).get(config).is_some_and(|at| at.elapsed() < CACHE_TTL)
}

fn auto_failed(config: &IeConfig, code: u32) {
    {
        let mut failed = lock(&AUTO_FAILED);
        failed.retain(|_, at| at.elapsed() < CACHE_TTL);
        failed.insert(config.clone(), Instant::now());
    }
    // No WPAD server is the usual case at home; a setup script that can't be
    // used is worth a line (once).
    if config.pac_url.is_some() {
        let then = if config.proxy.is_some() { "using the fixed proxy settings" } else { "connecting directly" };
        crate::net::log_once(format!("Network: the proxy setup script could not be used (WinHTTP error {code}); {then}"));
    }
}

// ---------------------------------------------------------------------------
// WinHTTP
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod winhttp {
    use super::{AutoAnswer, IeConfig};
    use std::ptr::null;
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{GetLastError, GlobalFree};
    use windows_sys::Win32::Networking::WinHttp::{
        WinHttpCloseHandle, WinHttpGetIEProxyConfigForCurrentUser, WinHttpGetProxyForUrl, WinHttpOpen,
        WinHttpSetTimeouts, ERROR_WINHTTP_INTERNAL_ERROR, ERROR_WINHTTP_TIMEOUT, WINHTTP_ACCESS_TYPE_NAMED_PROXY,
        WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_AUTOPROXY_AUTO_DETECT, WINHTTP_AUTOPROXY_CONFIG_URL,
        WINHTTP_AUTOPROXY_OPTIONS, WINHTTP_AUTO_DETECT_TYPE_DHCP, WINHTTP_AUTO_DETECT_TYPE_DNS_A,
        WINHTTP_CURRENT_USER_IE_PROXY_CONFIG, WINHTTP_PROXY_INFO,
    };

    /// Each step of looking for WPAD or fetching a setup script (name
    /// lookup, connect, send, receive) gives up after this long (WinHTTP's
    /// own default for a name lookup is never).
    const STEP_TIMEOUT_MS: i32 = 5_000;
    /// And the whole answer: WinHTTP may hand the work to its auto-proxy
    /// service, which keeps its own time.
    pub(super) const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// A string WinHTTP allocated, freed once read; None for null or blank.
    ///
    /// # Safety
    /// `p` is null or a NUL-terminated string from GlobalAlloc, not used
    /// after this.
    unsafe fn take(p: *mut u16) -> Option<String> {
        if p.is_null() {
            return None;
        }
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
        GlobalFree(p.cast());
        (!s.trim().is_empty()).then_some(s)
    }

    pub fn ie_config() -> Option<IeConfig> {
        // SAFETY: a zeroed out-struct; on success its strings are ours to free.
        unsafe {
            let mut c: WINHTTP_CURRENT_USER_IE_PROXY_CONFIG = std::mem::zeroed();
            if WinHttpGetIEProxyConfigForCurrentUser(&mut c) == 0 {
                return None;
            }
            Some(IeConfig {
                auto_detect: c.fAutoDetect != 0,
                pac_url: take(c.lpszAutoConfigUrl),
                proxy: take(c.lpszProxy),
                bypass: take(c.lpszProxyBypass),
            })
        }
    }

    /// WinHTTP's answer for `url` from auto-detection and/or the setup
    /// script: the proxy list, None for a direct connection, or the error.
    /// Asked on a thread of its own so a stuck answer costs
    /// [`ANSWER_TIMEOUT`] at most (the thread finishes on its own).
    pub fn auto_proxy(url: &str, config: &IeConfig) -> Result<Option<AutoAnswer>, u32> {
        let (url, config) = (url.to_string(), config.clone());
        within(ANSWER_TIMEOUT, move || ask(&url, &config))
    }

    /// `answer()`, run on a thread of its own, or WinHTTP's timeout error
    /// once `limit` has passed.
    pub(super) fn within(
        limit: Duration,
        answer: impl FnOnce() -> Result<Option<AutoAnswer>, u32> + Send + 'static,
    ) -> Result<Option<AutoAnswer>, u32> {
        let (tx, rx) = mpsc::channel();
        let asked = std::thread::Builder::new().name("hzmm-proxy-auto".into()).spawn(move || {
            let _ = tx.send(answer());
        });
        if asked.is_err() {
            return Err(ERROR_WINHTTP_INTERNAL_ERROR);
        }
        match rx.recv_timeout(limit) {
            Ok(answer) => answer,
            Err(RecvTimeoutError::Timeout) => Err(ERROR_WINHTTP_TIMEOUT),
            Err(RecvTimeoutError::Disconnected) => Err(ERROR_WINHTTP_INTERNAL_ERROR),
        }
    }

    fn ask(url: &str, config: &IeConfig) -> Result<Option<AutoAnswer>, u32> {
        let agent = wide("HZMM");
        let url = wide(url);
        let pac = config.pac_url.as_deref().map(wide);
        // SAFETY: every pointer handed over outlives the calls; the session
        // is closed on every path and the answer's strings are freed by take.
        unsafe {
            let session = WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_NO_PROXY, null(), null(), 0);
            if session.is_null() {
                return Err(GetLastError());
            }
            let t = STEP_TIMEOUT_MS;
            WinHttpSetTimeouts(session, t, t, t, t);
            let mut options: WINHTTP_AUTOPROXY_OPTIONS = std::mem::zeroed();
            if config.auto_detect {
                options.dwFlags |= WINHTTP_AUTOPROXY_AUTO_DETECT;
                options.dwAutoDetectFlags = WINHTTP_AUTO_DETECT_TYPE_DHCP | WINHTTP_AUTO_DETECT_TYPE_DNS_A;
            }
            if let Some(pac) = &pac {
                options.dwFlags |= WINHTTP_AUTOPROXY_CONFIG_URL;
                options.lpszAutoConfigUrl = pac.as_ptr();
            }
            // A setup script behind Windows sign-in is fetched as the user.
            options.fAutoLogonIfChallenged = 1;
            let mut info: WINHTTP_PROXY_INFO = std::mem::zeroed();
            let ok = WinHttpGetProxyForUrl(session, url.as_ptr(), &mut options, &mut info) != 0;
            let error = if ok { 0 } else { GetLastError() };
            let proxy = take(info.lpszProxy);
            let bypass = take(info.lpszProxyBypass);
            WinHttpCloseHandle(session);
            if !ok {
                return Err(error);
            }
            Ok(match proxy {
                Some(proxy) if info.dwAccessType == WINHTTP_ACCESS_TYPE_NAMED_PROXY => Some(AutoAnswer { proxy, bypass }),
                _ => None,
            })
        }
    }
}

#[cfg(not(windows))]
mod winhttp {
    use super::{AutoAnswer, IeConfig};

    pub fn ie_config() -> Option<IeConfig> {
        None
    }

    pub fn auto_proxy(_url: &str, _config: &IeConfig) -> Result<Option<AutoAnswer>, u32> {
        Err(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn proxy(url: &str) -> Route {
        Route::Proxy(url.to_string())
    }

    #[test]
    fn the_test_runs_proxy() {
        // What try-app sets to stay off the network: the dead port a value
        // that can't be used is sent to as well.
        assert_eq!(proxy_from_url("http://127.0.0.1:9"), Some(proxy("http://127.0.0.1:9/")));
        assert_eq!(proxy_from_url("http://127.0.0.1:9"), Some(proxy(DEAD_TEST_PROXY)));
        assert_eq!(proxy_from_url("corp:8443"), Some(proxy("http://corp:8443/")));
        assert_eq!(
            proxy_from_url("http://u:p%40ss@all.example:3128/path?q"),
            Some(proxy("http://u:p%40ss@all.example:3128/"))
        );
        assert_eq!(proxy_from_url("  "), None);
        assert_eq!(proxy_from_url("::bad::"), None);
        // SOCKS can't be used here.
        assert_eq!(proxy_from_url("socks5://user:pw@127.0.0.1:1080"), Some(Route::Socks("127.0.0.1:1080".into())));
    }

    #[test]
    fn the_test_runs_proxy_comes_before_everything_else() {
        let at = |url: &str, test_proxy: Option<&str>| resolve_with(&url::Url::parse(url).unwrap(), false, test_proxy);
        let dead = Some("http://127.0.0.1:9");
        // Every connection, a local one too, before the Windows settings.
        assert_eq!(at("https://api.nexusmods.com/v1/x.json", dead), proxy("http://127.0.0.1:9/"));
        assert_eq!(at("http://127.0.0.1:5/x", dead), proxy("http://127.0.0.1:9/"));
        assert_eq!(at("https://api.nexusmods.com/v1/x.json", Some("corp:8443")), proxy("http://corp:8443/"));
        // Unset: decided as without it (loopback: direct).
        assert_eq!(at("http://127.0.0.1:5/x", None), Route::Direct);
        // Set to what is no HTTP(S) proxy: the dead port all the same, never
        // a direct connection or the Windows settings' choice.
        for value in ["", "  ", "::bad::", "socks5://user:pw@127.0.0.1:1080", "ftp://h.example:21"] {
            for url in ["https://api.nexusmods.com/v1/x.json", "http://127.0.0.1:5/x"] {
                assert_eq!(at(url, Some(value)), proxy(DEAD_TEST_PROXY), "{value:?} {url}");
            }
        }
        // Nothing but http(s) goes through a proxy.
        assert_eq!(at("ftp://h.example/f", dead), Route::Direct);
        // The tests themselves never see it.
        assert_eq!(test_proxy_var(), None);
    }

    #[test]
    fn the_test_runs_proxy_is_said_in_the_log() {
        let said = |value: &str| {
            let mut lines = Vec::new();
            let route = test_route(value, |line| lines.push(line));
            (route, lines)
        };
        // A proxy that is followed: said, without the user name and password
        // the connection still hands it.
        let set = |shown: &str| {
            vec![format!(
                "Network: HZMM_TEST_PROXY is set: every connection goes through {shown}, the Windows settings are not read"
            )]
        };
        assert_eq!(said("http://127.0.0.1:9"), (proxy(DEAD_TEST_PROXY), set("http://127.0.0.1:9/")));
        assert_eq!(
            said("http://u:p%40ss@all.example:3128/path?q"),
            (proxy("http://u:p%40ss@all.example:3128/"), set("http://all.example:3128/"))
        );
        assert_eq!(said("user@corp:8443"), (proxy("http://user@corp:8443/"), set("http://corp:8443/")));
        assert_eq!(said("https://:pw@[::1]:8443"), (proxy("https://:pw@[::1]:8443/"), set("https://[::1]:8443/")));
        // One that can't be used: the dead port, and why.
        let dead = |why: &str| {
            (
                proxy(DEAD_TEST_PROXY),
                vec![format!(
                    "Network: HZMM_TEST_PROXY is {why}; every connection goes to the dead port http://127.0.0.1:9/ instead"
                )],
            )
        };
        assert_eq!(said("socks5://user:pw@127.0.0.1:1080"), dead("a SOCKS proxy, which HZMM cannot use"));
        for value in ["", "  ", "::bad::", "ftp://u:pw@h.example:21"] {
            assert_eq!(said(value), dead("not an HTTP(S) proxy address"), "{value:?}");
        }
    }

    #[test]
    fn the_windows_proxy_list_per_scheme_for_all_and_socks() {
        // Clash / v2rayN: one proxy for everything.
        assert_eq!(pick_proxy("127.0.0.1:7890", "https"), proxy("http://127.0.0.1:7890/"));
        assert_eq!(pick_proxy("127.0.0.1:7890", "http"), proxy("http://127.0.0.1:7890/"));
        // `https=` names the proxy for https URLs; it is still an HTTP proxy.
        let list = "http=10.0.0.1:8080;https=10.0.0.1:8443;ftp=10.0.0.1:21";
        assert_eq!(pick_proxy(list, "http"), proxy("http://10.0.0.1:8080/"));
        assert_eq!(pick_proxy(list, "https"), proxy("http://10.0.0.1:8443/"));
        // A scheme without its own entry goes direct, or to socks=.
        assert_eq!(pick_proxy("http=10.0.0.1:8080", "https"), Route::Direct);
        assert_eq!(pick_proxy("http=10.0.0.1:8080;socks=10.0.0.1:1080", "https"), Route::Socks("10.0.0.1:1080".into()));
        assert_eq!(pick_proxy("socks=s:1080", "http"), Route::Socks("s:1080".into()));
        assert_eq!(pick_proxy("socks5://s:1080", "https"), Route::Socks("s:1080".into()));
        // An explicit proxy scheme, a default port, a fallback list, spaces.
        assert_eq!(pick_proxy("https=https://secure.example:443", "https"), proxy("https://secure.example/"));
        assert_eq!(pick_proxy("proxy", "https"), proxy("http://proxy/"));
        assert_eq!(pick_proxy(" a.example:1 ;b.example:2 ", "https"), proxy("http://a.example:1/"));
        assert_eq!(pick_proxy("socks5://s:1 b.example:2", "https"), proxy("http://b.example:2/"));
        assert_eq!(pick_proxy("[::1]:8080", "https"), proxy("http://[::1]:8080/"));
        assert_eq!(pick_proxy("", "https"), Route::Direct);
        assert_eq!(pick_proxy("ftp=f:21", "https"), Route::Direct);
    }

    #[test]
    fn the_windows_bypass_list() {
        let list = "<local>;*.lan;.corp.example;github.com;192.168.*;10.0.0.0/8;http://plain.example;port.example:8080";
        let by = |host: &str| bypassed(list, "https", host, 443);
        for host in ["intranet", "nas.lan", "a.b.corp.example", "github.com", "192.168.1.20", "10.9.8.7", "NAS.LAN"] {
            assert!(by(host), "{host}");
        }
        for host in ["lan.example", "corp.example", "api.github.com", "192.169.1.1", "11.0.0.1", "plain.example", "port.example", "[::1]"] {
            assert!(!by(host), "{host}");
        }
        assert!(bypassed(list, "http", "plain.example", 80));
        assert!(bypassed(list, "https", "port.example", 8080));
        assert!(bypassed("a?c.example", "https", "abc.example", 443));
        assert!(!bypassed("<-loopback>", "https", "x", 443));
        assert!(wildcard_match("*", ""));
        assert!(wildcard_match("*.x.*.com", "a.x.b.com"));
        assert!(!wildcard_match("*.x.com", "x.com"));
    }

    #[test]
    fn local_names_and_addresses_always_go_direct() {
        for host in ["localhost", "app.localhost", "127.0.0.1", "127.8.9.10", "[::1]", "169.254.10.1", "[fe80::1]"] {
            assert!(local_host(host), "{host}");
        }
        for host in ["10.0.0.1", "api.nexusmods.com", "[2001:db8::1]", "localhost.example"] {
            assert!(!local_host(host), "{host}");
        }
    }

    #[test]
    fn the_fixed_proxy_unless_bypassed() {
        let cfg = IeConfig { proxy: Some("127.0.0.1:7890".into()), bypass: Some("<local>;*.lan".into()), ..Default::default() };
        assert_eq!(cfg.fixed_route("https", "api.nexusmods.com", 443), proxy("http://127.0.0.1:7890/"));
        assert_eq!(cfg.fixed_route("https", "nas.lan", 443), Route::Direct);
        assert_eq!(cfg.fixed_route("https", "printer", 443), Route::Direct);
        assert_eq!(IeConfig::default().fixed_route("https", "x.com", 443), Route::Direct);
    }

    fn target(url: &str) -> Target {
        Target::of(&url::Url::parse(url).unwrap()).unwrap()
    }

    #[test]
    fn a_pac_script_is_asked_about_scheme_host_and_port_only() {
        assert_eq!(target("https://API.nexusmods.com/v1/x.json?key=k").pac_url(), "https://api.nexusmods.com/");
        assert_eq!(target("https://api.nexusmods.com:443/").pac_url(), "https://api.nexusmods.com/");
        assert_eq!(target("http://h.example:8080/a").pac_url(), "http://h.example:8080/");
        assert_eq!(target("https://h.example/").key(), "https://h.example:443");
        assert!(Target::of(&url::Url::parse("ftp://h.example/").unwrap()).is_none());
        assert_eq!(route(&url::Url::parse("ftp://h.example/f?key=k").unwrap()), Route::Direct);
    }

    #[test]
    fn auto_config_first_then_the_fixed_proxy_when_it_fails() {
        let t = target("https://cf-files.nexusmods.com/f.zip");
        let answer = |proxy: &str, bypass: Option<&str>| -> Result<Option<AutoAnswer>, u32> {
            Ok(Some(AutoAnswer { proxy: proxy.into(), bypass: bypass.map(String::from) }))
        };
        let pac = |n: u32| IeConfig {
            pac_url: Some(format!("http://127.0.0.1:{n}/proxy.pac")),
            proxy: Some("fixed.example:8080".into()),
            ..Default::default()
        };
        // The script's answer, in WinHTTP's list format.
        assert_eq!(decide(&t, &pac(1), |_, _| answer("pac.example:3128", None)), proxy("http://pac.example:3128/"));
        assert_eq!(decide(&t, &pac(1), |_, _| Ok(None)), Route::Direct);
        assert_eq!(decide(&t, &pac(1), |_, _| answer("pac.example:3128", Some("*.nexusmods.com"))), Route::Direct);
        assert_eq!(decide(&t, &pac(1), |_, _| answer("socks=s:1080", None)), Route::Socks("s:1080".into()));
        // The URL it was asked about.
        let asked = std::cell::RefCell::new(String::new());
        decide(&t, &pac(1), |url, _| {
            *asked.borrow_mut() = url.to_string();
            Ok(None)
        });
        assert_eq!(*asked.borrow(), "https://cf-files.nexusmods.com/");

        // A failed script: the fixed proxy, and the script is not asked
        // again for a while under the same settings.
        let cfg = pac(2);
        assert_eq!(decide(&t, &cfg, |_, _| Err(12167)), proxy("http://fixed.example:8080/"));
        let asked_again = Cell::new(false);
        let again = decide(&t, &cfg, |_, _| {
            asked_again.set(true);
            answer("pac.example:3128", None)
        });
        assert_eq!(again, proxy("http://fixed.example:8080/"));
        assert!(!asked_again.get());
        // Other settings are asked again at once.
        assert_eq!(decide(&t, &pac(3), |_, _| answer("pac.example:3128", None)), proxy("http://pac.example:3128/"));
        // Auto-detection that finds nothing, without a fixed proxy: direct.
        let wpad = IeConfig { auto_detect: true, ..Default::default() };
        assert_eq!(decide(&t, &wpad, |_, _| Err(12180)), Route::Direct);
        // Neither on: WinHTTP is not asked.
        let fixed = IeConfig { proxy: Some("fixed.example:8080".into()), ..Default::default() };
        assert_eq!(decide(&t, &fixed, |_, _| panic!("not asked")), proxy("http://fixed.example:8080/"));
    }

    #[test]
    fn a_decision_is_kept_while_the_settings_stay_the_same() {
        let t = target("https://cache-test.hzmm.invalid/");
        let cfg = IeConfig { proxy: Some("a.example:1".into()), ..Default::default() };
        let runs = Cell::new(0);
        let run = |r: &str| {
            runs.set(runs.get() + 1);
            proxy(r)
        };
        assert_eq!(cached(&t, &cfg, || run("http://a.example:1/")), proxy("http://a.example:1/"));
        assert_eq!(cached(&t, &cfg, || run("http://other.example:1/")), proxy("http://a.example:1/"));
        assert_eq!(runs.get(), 1);
        // A proxy tool switched on: decided again.
        let changed = IeConfig { proxy: Some("127.0.0.1:7890".into()), ..Default::default() };
        assert_eq!(cached(&t, &changed, || run("http://127.0.0.1:7890/")), proxy("http://127.0.0.1:7890/"));
        assert_eq!(runs.get(), 2);
    }

    #[cfg(windows)]
    #[test]
    fn the_windows_settings_can_be_read() {
        // Read only, whatever this machine has: the call works and its
        // strings come back non-blank (and are freed).
        let config = winhttp::ie_config().expect("WinHttpGetIEProxyConfigForCurrentUser");
        for value in [&config.pac_url, &config.proxy, &config.bypass].into_iter().flatten() {
            assert!(!value.trim().is_empty());
        }
    }

    /// What WinHTTP is asked about in its tests: an address from the
    /// documentation range, so no name is looked up; never connected to.
    #[cfg(windows)]
    const ASKED: &str = "https://192.0.2.1/";

    /// A server on 127.0.0.1 that answers every request with `script` as a
    /// setup script, until the test run ends; the script's URL. The URL is
    /// new each time (port and path), so nothing WinHTTP kept from another
    /// script, in this run or an earlier one, can answer for it.
    #[cfg(windows)]
    fn pac_server(script: String) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let url = format!("http://{}/hzmm-{}-{nonce}.pac", listener.local_addr().unwrap(), std::process::id());
        std::thread::spawn(move || {
            for mut conn in listener.incoming().flatten() {
                // The whole request first (a GET: headers only), so closing
                // the connection doesn't reset it.
                let _ = conn.set_read_timeout(Some(Duration::from_secs(5)));
                let (mut request, mut buf) = (Vec::new(), [0u8; 1024]);
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match conn.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => request.extend_from_slice(&buf[..n]),
                    }
                }
                let _ = write!(
                    conn,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/x-ns-proxy-autoconfig\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{script}",
                    script.len()
                );
            }
        });
        url
    }

    #[cfg(windows)]
    #[test]
    fn winhttp_runs_a_setup_script() {
        let ask = |script: String| {
            winhttp::auto_proxy(ASKED, &IeConfig { pac_url: Some(pac_server(script)), ..Default::default() })
        };
        let returning = |answer: &str| format!(r#"function FindProxyForURL(url, host) {{ return "{answer}"; }}"#);
        let named = |list: &str| -> Result<Option<AutoAnswer>, u32> {
            Ok(Some(AutoAnswer { proxy: list.into(), bypass: None }))
        };
        // The script is asked about the URL given.
        let by_host = r#"function FindProxyForURL(url, host) { return host == "192.0.2.1" ? "PROXY 127.0.0.1:1" : "DIRECT"; }"#;
        assert_eq!(ask(by_host.into()), named("127.0.0.1:1"));
        // The list up to its first DIRECT, in the form pick_proxy reads.
        // SOCKS4 / SOCKS5 are skipped and a plain SOCKS reads as DIRECT,
        // ending the list there, so no SOCKS proxy ever comes back.
        for (answer, expected) in [
            ("PROXY 127.0.0.1:1; PROXY 127.0.0.1:2; DIRECT", named("127.0.0.1:1;127.0.0.1:2")),
            ("DIRECT", Ok(None)),
            ("DIRECT; PROXY 127.0.0.1:2", Ok(None)),
            ("SOCKS 127.0.0.1:1080", Ok(None)),
            ("SOCKS 127.0.0.1:1080; PROXY 127.0.0.1:2", Ok(None)),
            ("PROXY 127.0.0.1:1; SOCKS 127.0.0.1:1080; PROXY 127.0.0.1:2", named("127.0.0.1:1")),
            ("SOCKS4 127.0.0.1:1080", Ok(None)),
            ("SOCKS4 127.0.0.1:1080; PROXY 127.0.0.1:2", named("127.0.0.1:2")),
            ("SOCKS5 127.0.0.1:1080", Ok(None)),
            ("SOCKS5 127.0.0.1:1080; PROXY 127.0.0.1:2", named("127.0.0.1:2")),
        ] {
            assert_eq!(ask(returning(answer)), expected, "{answer}");
        }
        // As a connection gets it: the list's first proxy.
        let list = pac_server(returning("PROXY 127.0.0.1:1; PROXY 127.0.0.1:2"));
        let cfg = IeConfig { pac_url: Some(list), ..Default::default() };
        assert_eq!(decide(&target(ASKED), &cfg, winhttp::auto_proxy), proxy("http://127.0.0.1:1/"));
    }

    #[cfg(windows)]
    #[test]
    fn a_setup_script_that_cant_be_fetched_falls_back_within_the_time_cap() {
        // A port nobody listens on any more.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let cfg = IeConfig {
            pac_url: Some(format!("http://127.0.0.1:{port}/hzmm-gone.pac")),
            proxy: Some("fixed.example:8080".into()),
            ..Default::default()
        };
        let mut answer = None;
        let started = Instant::now();
        let route = decide(&target(ASKED), &cfg, |url, config| {
            let got = winhttp::auto_proxy(url, config);
            answer = Some(got.clone());
            got
        });
        let took = started.elapsed();
        assert!(matches!(answer, Some(Err(_))), "{answer:?}");
        assert_eq!(route, proxy("http://fixed.example:8080/"));
        assert!(took < winhttp::ANSWER_TIMEOUT + Duration::from_secs(1), "{took:?}");
    }

    #[cfg(windows)]
    #[test]
    fn a_stuck_answer_costs_the_time_cap_at_most() {
        use windows_sys::Win32::Networking::WinHttp::{ERROR_WINHTTP_INTERNAL_ERROR, ERROR_WINHTTP_TIMEOUT};
        let started = Instant::now();
        let stuck = winhttp::within(Duration::from_millis(100), || {
            std::thread::sleep(Duration::from_secs(3));
            Ok(None)
        });
        assert_eq!(stuck, Err(ERROR_WINHTTP_TIMEOUT));
        assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
        assert_eq!(winhttp::within(Duration::from_secs(5), || Ok(None)), Ok(None));
        // A thread that ends without an answer.
        assert_eq!(winhttp::within(Duration::from_secs(5), || panic!("no answer")), Err(ERROR_WINHTTP_INTERNAL_ERROR));
    }

    #[test]
    fn the_connection_takes_the_requests_decision_without_waiting() {
        let t = target("https://connect-test.hzmm.invalid/");
        let cfg = IeConfig {
            pac_url: Some("http://127.0.0.1:4/connect-test.pac".into()),
            proxy: Some("fixed.example:8080".into()),
            ..Default::default()
        };
        // Nothing decided for the request: the fixed settings, not the script.
        assert_eq!(on_connect(&t, &cfg), proxy("http://fixed.example:8080/"));
        cached(&t, &cfg, || proxy("http://pac.example:3128/"));
        assert_eq!(on_connect(&t, &cfg), proxy("http://pac.example:3128/"));
        // Settings that changed in between: the new fixed settings.
        let changed = IeConfig { proxy: Some("127.0.0.1:7890".into()), ..cfg.clone() };
        assert_eq!(on_connect(&t, &changed), proxy("http://127.0.0.1:7890/"));
    }
}
