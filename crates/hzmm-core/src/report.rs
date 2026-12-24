//! ipc/report.ts — problem reports: gather what the player is about to send
//! (system, game, mods, the recent log), hold it while they review it, then
//! send exactly that to the author's report inbox, or save it as a file.
//! Nothing is collected or sent unless the player opens a report and presses
//! Send; the startup error box offers the same flow when no window could open.
//!
//! The app owns the dialogs: it asks where to save, then calls [`save_to`];
//! the startup flow shows its native boxes through the `ask` callback.

use crate::ctx::Core;
use crate::error::{Error, Result};
use crate::js;
use crate::lenient::{js_string, truthy};
use crate::locale::current_locale;
use crate::main_text::{main_text, MainText};
use crate::mods_scan;
use crate::net::{self, RequestOptions};
use crate::node_path as np;
use crate::report_format::{
    build_payload, describe_av_state, folder_kind, format_size, has_non_ascii, is_empty_payload, kv_lines,
    mask_personal, render_report_text, report_summary, FolderEnv, MaskContext, PayloadInput, ReportPayload,
    REPORT_MAX_BYTES,
};
use crate::steam;
use crate::sys::{self, Machine};
use crate::types::{
    GameVersionInfo, ModType, ReportPreview, ReportSection, ReportSectionKey, ReportSource, ScannedMod, Ue4ssMissing,
    Ue4ssState, Ue4ssStructure,
};
use crate::ue4ss;
use regex::Regex;
use serde_json::{Map, Value};
use std::fs;
use std::io::Write;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

/// The author's report inbox (report-inbox/worker).
const REPORT_ENDPOINT: &str = "https://hzmm-reports.uuuu790.workers.dev/v1/reports";

/// Where reports go; HZMM_REPORT_ENDPOINT points a build at a local test inbox.
pub fn endpoint() -> String {
    std::env::var("HZMM_REPORT_ENDPOINT").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| REPORT_ENDPOINT.into())
}

const LOG_LINES: usize = 1000;
pub const CONTEXT_MAX: usize = 4000;
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const SEND_TIMEOUT: Duration = Duration::from_secs(30);
/// Open report dialogs at most; the oldest unsent report expires first.
const PENDING_MAX: usize = 5;

#[derive(Debug, Clone)]
struct Collected {
    created_at: String,
    source: ReportSource,
    language: String,
    sections: Vec<ReportSection>,
}

#[derive(Default)]
pub struct State {
    /// Reports collected but not yet sent, by token, oldest first.
    pending: Mutex<Vec<(String, Collected)>>,
    /// The WebView2 runtime's version; the app tells it at startup.
    webview: Mutex<Option<String>>,
}

pub fn set_webview_version(core: &Core, version: &str) {
    *core.state.report.webview.lock().unwrap() = Some(version.to_string());
}

/// Local time with its UTC offset, e.g. 2026-11-27T12:04:05+08:00.
fn local_iso_time() -> String {
    let now: chrono::DateTime<chrono::Local> = crate::fsx::now().into();
    now.format("%Y-%m-%dT%H:%M:%S%:z").to_string()
}

fn mask_context(core: &Core, machine: &Machine) -> MaskContext {
    let secret = core.config.get_raw("nexusApiKey").filter(truthy).map(|v| js_string(&v)).unwrap_or_default();
    MaskContext {
        homedir: core.dirs.home_dir.to_string_lossy().into_owned(),
        username: machine.user_name.clone(),
        hostname: machine.host_name.clone(),
        secrets: vec![secret],
    }
}

// ---------------------------------------------------------------------------
// Collecting
// ---------------------------------------------------------------------------

// One PowerShell call for what the rest can't see: the Windows edition and
// release, the display adapters, and the antivirus registered with Windows
// Security Center. Read-only CIM / registry queries; output forced to UTF-8
// so non-English product names survive.
const PROBE_LINES: [&str; 7] = [
    "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8",
    "$ErrorActionPreference = 'SilentlyContinue'",
    r"$cv = Get-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'",
    "$os = Get-CimInstance -ClassName Win32_OperatingSystem",
    "$gpu = @(Get-CimInstance -ClassName Win32_VideoController | ForEach-Object { [pscustomobject]@{ name = $_.Name; driver = $_.DriverVersion } })",
    "$av = @(Get-CimInstance -Namespace root/SecurityCenter2 -ClassName AntiVirusProduct | ForEach-Object { [pscustomobject]@{ name = $_.displayName; state = $_.productState } })",
    r#"[pscustomobject]@{ caption = $os.Caption; displayVersion = $cv.DisplayVersion; build = "$($cv.CurrentBuild).$($cv.UBR)"; gpu = $gpu; av = $av } | ConvertTo-Json -Compress -Depth 4"#,
];

pub(crate) fn probe_script() -> String {
    PROBE_LINES.join("; ")
}

fn probe_windows(core: &Core) -> Option<Map<String, Value>> {
    match core.sys.run_powershell(&probe_script(), PROBE_TIMEOUT) {
        Ok(out) => match serde_json::from_str::<Value>(js::trim(&out)) {
            Ok(Value::Object(o)) => Some(o),
            _ => None,
        },
        Err(e) => {
            core.log.warn(format!("Report: system query failed: {e}"));
            None
        }
    }
}

fn as_list(v: Option<&Value>) -> Vec<&Map<String, Value>> {
    match v {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_object).collect(),
        Some(Value::Object(o)) => vec![o],
        _ => Vec::new(),
    }
}

/// A non-blank string, trimmed.
fn text_of(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).map(js::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

fn yes_no(b: bool) -> Option<String> {
    Some(if b { "yes" } else { "no" }.to_string())
}

/// Node's os.arch().
fn arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "ia32",
        other => other,
    }
}

fn build_type(core: &Core) -> &'static str {
    if core.dev_build {
        "development"
    } else {
        "portable"
    }
}

fn app_section(core: &Core, probe: Option<&Map<String, Value>>, m: &Machine) -> String {
    let windows = match probe.and_then(|p| p.get("caption").filter(|v| truthy(v)).map(|c| (p, c))) {
        Some((p, caption)) => {
            let display_version =
                p.get("displayVersion").filter(|v| truthy(v)).map(|v| format!(" {}", js_string(v))).unwrap_or_default();
            let build = p.get("build").filter(|v| truthy(v)).map(js_string).unwrap_or_else(|| m.os_release.clone());
            format!("{}{display_version} (build {build})", js_string(caption))
        }
        None => format!("{} ({})", m.os_name, m.os_release),
    };
    let preferred = m.preferred_languages.join(", ");
    let languages = if preferred.is_empty() {
        m.system_locale.clone()
    } else {
        format!("{} (preferred: {preferred})", m.system_locale)
    };
    kv_lines(&[
        ("HZMM", Some(format!("{} ({})", core.app_version, build_type(core)))),
        ("WebView2", core.state.report.webview.lock().unwrap().clone()),
        ("Windows", Some(format!("{windows}, {}", arch()))),
        ("Windows language", Some(languages)),
        ("HZMM language", Some(current_locale(core))),
    ])
}

fn hw_section(probe: Option<&Map<String, Value>>, m: &Machine) -> String {
    let gpus: Vec<String> = as_list(probe.and_then(|p| p.get("gpu")))
        .into_iter()
        .map(|g| {
            [text_of(g.get("name")), text_of(g.get("driver")).map(|d| format!("driver {d}"))]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(", ")
        })
        .filter(|s| !s.is_empty())
        .collect();
    let displays = m
        .displays
        .iter()
        .map(|d| {
            let percent = (d.scale * 100.0).round();
            format!("{}x{} at {percent}%{}", d.width, d.height, if d.primary { " (primary)" } else { "" })
        })
        .collect::<Vec<_>>()
        .join("; ");
    kv_lines(&[
        (
            "CPU",
            (m.cpu_threads > 0)
                .then(|| format!("{} ({} threads)", m.cpu_model.as_deref().unwrap_or("unknown"), m.cpu_threads)),
        ),
        ("GPU", (!gpus.is_empty()).then(|| gpus.join("; "))),
        (
            "RAM",
            Some(format!(
                "{} total, {} free",
                format_size(m.total_memory as f64),
                format_size(m.free_memory as f64)
            )),
        ),
        ("Displays", (!displays.is_empty()).then_some(displays)),
    ])
}

/// What Node's path.win32.parse gives as root, without a trailing backslash.
fn drive_of(p: &str) -> String {
    let b = p.as_bytes();
    let sep = |c: u8| c == b'\\' || c == b'/';
    let root = if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        &p[..if b.len() >= 3 && sep(b[2]) { 3 } else { 2 }]
    } else if b.len() >= 2 && sep(b[0]) && sep(b[1]) {
        let mut parts = p[2..].splitn(3, ['\\', '/']);
        match (parts.next(), parts.next()) {
            (Some(server), Some(share)) if !server.is_empty() && !share.is_empty() => {
                let end = 2 + server.len() + 1 + share.len();
                &p[..if p.len() > end { end + 1 } else { end }]
            }
            _ => &p[..1],
        }
    } else if b.first().is_some_and(|&c| sep(c)) {
        &p[..1]
    } else {
        ""
    };
    root.strip_suffix('\\').unwrap_or(root).to_string()
}

fn folder_env(core: &Core) -> FolderEnv {
    let from_env = |keys: &[&str]| -> Vec<String> {
        keys.iter().filter_map(|k| std::env::var(k).ok()).filter(|v| !v.is_empty()).collect()
    };
    FolderEnv {
        home: core.dirs.home_dir.to_string_lossy().into_owned(),
        temp: core.dirs.temp_dir.to_string_lossy().into_owned(),
        program_files: from_env(&["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"]),
        windir: core.dirs.system_root.to_string_lossy().into_owned(),
        one_drive: from_env(&["OneDrive", "OneDriveConsumer", "OneDriveCommercial"]),
    }
}

fn disk_section(core: &Core) -> String {
    let temp = core.dirs.temp_dir.to_string_lossy().into_owned();
    let space = sys::disk_space(&temp)
        .map(|(free, total)| format!("{} free of {}", format_size(free as f64), format_size(total as f64)))
        .unwrap_or_else(|| "free space unknown".into());
    let drive = drive_of(&temp);
    let exe = core.dirs.exe_path.to_string_lossy().into_owned();
    kv_lines(&[
        ("Temp folder", Some(format!("drive {}, {space}", if drive.is_empty() { "unknown" } else { &drive }))),
        ("Temp path has non-English characters", yes_no(has_non_ascii(&temp))),
        ("HZMM is in", Some(folder_kind(&exe, &folder_env(core)))),
        ("HZMM path has non-English characters", yes_no(has_non_ascii(&exe))),
    ])
}

fn av_section(probe: Option<&Map<String, Value>>) -> String {
    let Some(p) = probe else {
        return "Could not query Windows Security Center.".into();
    };
    let products: Vec<String> = as_list(p.get("av"))
        .into_iter()
        .filter_map(|a| {
            text_of(a.get("name")).map(|n| format!("{n}: {}", describe_av_state(a.get("state").and_then(Value::as_i64))))
        })
        .collect();
    if products.is_empty() {
        "None registered with Windows Security Center.".into()
    } else {
        products.join("\n")
    }
}

fn game_folder_kind(game_path: &str) -> String {
    let p = game_path.replace('/', "\\").to_lowercase();
    let b = p.as_bytes();
    let drive = (b.len() >= 2 && b[0].is_ascii_lowercase() && b[1] == b':').then(|| p[..2].to_uppercase());
    if p.contains("\\steamapps\\common\\") {
        if p.contains("\\program files (x86)\\steam\\") {
            return "Steam's default library (Program Files (x86))".into();
        }
        return format!("a Steam library on drive {}", drive.as_deref().unwrap_or("?"));
    }
    match drive {
        Some(d) => format!("not a Steam library (drive {d})"),
        None => "not a Steam library".into(),
    }
}

fn game_section(core: &Core) -> String {
    let Some(game_path) = core.game_path() else {
        return "Game folder: not set".into();
    };
    let version = match steam::game_version_cached(core) {
        Some(GameVersionInfo::File { file_version }) => Some(format!("exe version {file_version}")),
        Some(GameVersionInfo::Steam { version_name, build_id, last_updated }) => {
            let parts: Vec<String> = [
                version_name.filter(|s| !s.is_empty()),
                build_id.filter(|s| !s.is_empty()).map(|b| format!("build {b}")),
                last_updated.filter(|s| !s.is_empty()).map(|u| format!("updated {u}")),
            ]
            .into_iter()
            .flatten()
            .collect();
            (!parts.is_empty()).then(|| parts.join(", "))
        }
        None => None,
    };
    let dirs = steam::list_paks_dirs(&game_path);
    let paks_dirs = if dirs.is_empty() {
        "none found".to_string()
    } else {
        dirs.iter().map(|d| if d.rel.is_empty() { "Paks".into() } else { format!("Paks/{}", d.rel) }).collect::<Vec<_>>().join(", ")
    };
    let s = ue4ss::local_status(core);
    let ue4ss = if s.status == Ue4ssState::Uninstalled {
        "not installed".to_string()
    } else {
        let version = s.version.filter(|v| !v.is_empty()).map(|v| format!(", {v}")).unwrap_or_default();
        let layout = s
            .structure
            .map(|st| match st {
                Ue4ssStructure::Experimental => " (experimental layout)",
                Ue4ssStructure::Legacy => " (legacy layout)",
            })
            .unwrap_or_default();
        let broken = if s.status == Ue4ssState::Repair {
            if s.missing == Some(Ue4ssMissing::Mods) {
                "; needs repair: its Mods folder is missing"
            } else {
                "; needs repair: Mods/shared is missing"
            }
        } else {
            ""
        };
        format!("installed{version}{layout}{broken}")
    };
    let manifest = if steam::is_steam_game(core, &game_path) { "" } else { ", no Steam manifest" };
    kv_lines(&[
        ("Game folder", Some(format!("{}{manifest}", game_folder_kind(&game_path)))),
        ("Game folder has non-English characters", yes_no(has_non_ascii(&game_path))),
        ("Game version", version),
        ("Mod folders under Content", Some(paks_dirs)),
        ("UE4SS", Some(ue4ss)),
    ])
}

fn mods_section(core: &Core) -> String {
    let Some(game_path) = core.game_path() else {
        return "Game folder not set — no mods scanned.".into();
    };
    let mods = mods_scan::scan_mods(core);
    let dirs = steam::list_paks_dirs(&game_path);
    let rel_of = |file: &str| -> String {
        let dir = np::resolve1(&np::dirname(file)).to_lowercase();
        match dirs.iter().find(|d| np::resolve1(&d.dir).to_lowercase() == dir) {
            Some(d) if d.rel.is_empty() => "Paks".into(),
            Some(d) => format!("Paks/{}", d.rel),
            None => "?".into(),
        }
    };
    let on_off = |m: &ScannedMod| if m.enabled { "on " } else { "off" };
    let paks: Vec<&ScannedMod> = mods.iter().filter(|m| m.kind == ModType::Pak).collect();
    let lua: Vec<&ScannedMod> = mods.iter().filter(|m| m.kind == ModType::Ue4ss).collect();
    let enabled = |list: &[&ScannedMod]| list.iter().filter(|m| m.enabled).count();
    let mut lines = vec![format!(
        "{} PAK mods ({} on), {} UE4SS mods ({} on)",
        paks.len(),
        enabled(&paks),
        lua.len(),
        enabled(&lua)
    )];
    for m in &paks {
        lines.push(format!("[{}] PAK    {}/{} ({})", on_off(m), rel_of(&m.path), m.filename, format_size(m.size as f64)));
    }
    for m in &lua {
        let subtype = m
            .subtype
            .as_ref()
            .and_then(|s| serde_json::to_value(s).ok())
            .and_then(|v| v.as_str().map(|s| format!(" ({s})")))
            .unwrap_or_default();
        let hybrid = if m.hybrid == Some(true) { ", with PAK" } else { "" };
        lines.push(format!("[{}] UE4SS  {}{subtype}{hybrid}", on_off(m), m.filename));
    }
    lines.join("\n")
}

fn log_section(core: &Core) -> String {
    let lines = core.log.read_recent(LOG_LINES);
    if lines.is_empty() {
        "(the log is empty)".into()
    } else {
        lines.join("\n")
    }
}

/// A part that broke says so instead of failing the whole report.
fn attempt(f: impl FnOnce() -> String) -> String {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|p| {
        let why = p
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_else(|| "unexpected error".into());
        format!("(could not read this: {why})")
    })
}

/// Everything a report can hold, masked, ready for review.
fn collect_sections(core: &Core, context: Option<String>) -> Vec<ReportSection> {
    let probe = probe_windows(core);
    let probe = probe.as_ref();
    let machine = core.sys.machine();
    let raw = [
        (ReportSectionKey::Context, context),
        (ReportSectionKey::App, Some(attempt(|| app_section(core, probe, &machine)))),
        (ReportSectionKey::Hw, Some(attempt(|| hw_section(probe, &machine)))),
        (ReportSectionKey::Disk, Some(attempt(|| disk_section(core)))),
        (ReportSectionKey::Av, Some(attempt(|| av_section(probe)))),
        (ReportSectionKey::Game, Some(attempt(|| game_section(core)))),
        (ReportSectionKey::Mods, Some(attempt(|| mods_section(core)))),
        (ReportSectionKey::Log, Some(attempt(|| log_section(core)))),
    ];
    let mask = mask_context(core, &machine);
    raw.into_iter()
        .filter_map(|(key, text)| text.map(|t| ReportSection { key, text: mask_personal(&t, &mask) }))
        .collect()
}

fn random_uuid() -> String {
    let mut b: [u8; 16] = rand::random();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex::encode(b);
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

fn collect_report(core: &Core, source: ReportSource, context: Option<String>) -> (String, Collected) {
    let created_at = local_iso_time();
    let report = Collected {
        created_at,
        source,
        language: current_locale(core),
        sections: collect_sections(core, context),
    };
    let token = random_uuid();
    let mut pending = core.state.report.pending.lock().unwrap();
    pending.push((token.clone(), report.clone()));
    while pending.len() > PENDING_MAX {
        pending.remove(0);
    }
    (token, report)
}

/// `report:collect`. The window opens reports from Settings or an error
/// message; only the startup flow reports a startup error.
pub fn collect(core: &Core, source: ReportSource, context: Option<&str>) -> ReportPreview {
    let source = if source == ReportSource::ErrorToast { ReportSource::ErrorToast } else { ReportSource::Settings };
    let context = context.map(js::trim).filter(|c| !c.is_empty()).map(|c| js::slice_utf16(c, CONTEXT_MAX).to_string());
    let (token, report) = collect_report(core, source, context);
    ReportPreview { token, sections: report.sections }
}

// ---------------------------------------------------------------------------
// Sending and saving
// ---------------------------------------------------------------------------

fn payload_for(core: &Core, report: &Collected, include: &[String], note: &str, nexus_name: &str) -> ReportPayload {
    let mask = mask_context(core, &core.sys.machine());
    build_payload(&PayloadInput {
        version: &core.app_version,
        created_at: &report.created_at,
        source: report.source,
        language: &report.language,
        sections: &report.sections,
        include,
        note,
        nexus_name,
        mask: &mask,
    })
}

static REPORT_ID_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z0-9]{4}-[A-Z0-9]{4}$").unwrap());

/// Sends the payload; the inbox's report id.
fn send_payload(core: &Core, payload: &ReportPayload) -> Result<String> {
    let json = serde_json::to_vec(payload).map_err(|e| Error::msg(e.to_string()))?;
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(9));
    gz.write_all(&json)?;
    let body = gz.finish()?;
    let size = body.len();
    if size > REPORT_MAX_BYTES {
        return Err(Error::msg(format!("The report is too large to send ({})", format_size(size as f64))));
    }
    let endpoint = endpoint();
    let res = net::request(
        core.net.as_ref(),
        &endpoint,
        &RequestOptions {
            method: "POST",
            headers: vec![
                ("Content-Type".into(), "application/gzip".into()),
                ("X-HZMM-Summary".into(), report_summary(payload)),
            ],
            body: Some(body),
            timeout: SEND_TIMEOUT,
            timeout_message: "The report server did not answer in time",
            ..Default::default()
        },
    )?;
    let id = serde_json::from_slice::<Value>(&res.body).ok().and_then(|v| v.get("id").and_then(Value::as_str).map(str::to_string));
    if let Some(id) = id.filter(|id| res.status == 201 && REPORT_ID_RE.is_match(id)) {
        core.log.info(format!("Problem report sent: {id} ({})", format_size(size as f64)));
        return Ok(id);
    }
    core.log.warn(format!("Problem report refused: HTTP {} from {endpoint}", res.status));
    Err(Error::msg(if res.status == 429 {
        "The report server is busy right now — try again later".to_string()
    } else {
        format!("The report server answered HTTP {}", res.status)
    }))
}

fn file_stamp(created_at: &str) -> String {
    let head: String = created_at.chars().take(19).filter(|c| *c != '-' && *c != ':').collect();
    head.replacen('T', "-", 1)
}

/// UTF-8 with a BOM so Notepad shows non-English text correctly.
fn write_report_file(path: &str, payload: &ReportPayload, text: &MainText) -> Result<()> {
    crate::fsx::mkdir_p(&np::dirname(path))?;
    let body = render_report_text(
        payload,
        |k| text.report_sections.get(k).to_string(),
        text.report_note_title,
        text.report_nexus_name,
    );
    crate::fsx::write_bytes(path, format!("\u{FEFF}{body}").as_bytes())?;
    Ok(())
}

fn pending_report(core: &Core, token: &str) -> Result<Collected> {
    core.state
        .report
        .pending
        .lock()
        .unwrap()
        .iter()
        .find(|(t, _)| t == token)
        .map(|(_, r)| r.clone())
        .ok_or_else(|| Error::msg("This report has expired — close it and open a new one"))
}

/// `report:send`: the inbox's report id. A refused report stays open for
/// another try; a sent one is gone.
pub fn send(core: &Core, token: &str, include: &[String], note: &str, nexus_name: &str) -> Result<String> {
    let report = pending_report(core, token)?;
    let payload = payload_for(core, &report, include, note, nexus_name);
    if is_empty_payload(&payload) {
        return Err(Error::msg("Nothing to send: tick at least one part or write what happened"));
    }
    let id = send_payload(core, &payload)?;
    core.state.report.pending.lock().unwrap().retain(|(t, _)| t != token);
    Ok(id)
}

/// The name the save dialog offers (in the Desktop folder).
pub fn save_file_name(core: &Core, token: &str) -> Result<String> {
    Ok(format!("HZMM-report-{}.txt", file_stamp(&pending_report(core, token)?.created_at)))
}

/// `report:save`, once the player picked `path` in the save dialog.
pub fn save_to(core: &Core, token: &str, include: &[String], note: &str, nexus_name: &str, path: &str) -> Result<()> {
    let report = pending_report(core, token)?;
    let payload = payload_for(core, &report, include, note, nexus_name);
    write_report_file(path, &payload, main_text(&current_locale(core)))?;
    core.log.info("Problem report saved to a file");
    Ok(())
}

// ---------------------------------------------------------------------------
// Startup failure: native boxes only (no window may exist)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoxKind {
    Error,
    Question,
    Info,
    Warning,
}

/// One native message box, titled "HZMM Manager".
#[derive(Debug, Clone, PartialEq)]
pub struct MessageBox {
    pub kind: BoxKind,
    pub message: String,
    pub detail: String,
    pub buttons: Vec<String>,
    pub default_id: usize,
    /// What closing the box answers.
    pub cancel_id: usize,
}

static PLACEHOLDER_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{([A-Za-z0-9_]+)\}").unwrap());

fn fill(template: &str, values: &[(&str, &str)]) -> String {
    PLACEHOLDER_RE
        .replace_all(template, |c: &regex::Captures| {
            values.iter().find(|(k, _)| *k == &c[1]).map_or_else(|| c[0].to_string(), |(_, v)| v.to_string())
        })
        .into_owned()
}

fn paragraphs(parts: &[&str]) -> String {
    parts.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join("\n\n")
}

/// Tells the player HZMM couldn't start and offers to send a report about
/// it; returns once they are done (the caller then quits). `ask` shows a box
/// and answers the index of the button pressed.
pub fn offer_startup_failure_report(
    core: &Core,
    detail: &str,
    log_path: &str,
    ask: &mut dyn FnMut(&MessageBox) -> usize,
) {
    let text = main_text(&current_locale(core));
    let choice = ask(&MessageBox {
        kind: BoxKind::Error,
        message: text.startup_failed.into(),
        detail: paragraphs(&[detail, log_path]),
        buttons: vec![text.report_send_button.into(), text.close_button.into()],
        default_id: 1,
        cancel_id: 1,
    });
    if choice != 0 {
        return;
    }

    let context = js::slice_utf16(detail, CONTEXT_MAX).to_string();
    let (_, report) = collect_report(core, ReportSource::StartupError, Some(context));
    let all: Vec<String> = ReportSectionKey::ORDER.iter().map(|k| k.as_str().to_string()).collect();
    let payload = payload_for(core, &report, &all, "", "");
    let reports_dir = np::join2(&core.config_dir_str(), "reports");
    let file = np::join2(&reports_dir, &format!("HZMM-startup-report-{}.txt", file_stamp(&report.created_at)));
    let file_written = match write_report_file(&file, &payload, text) {
        Ok(()) => true,
        Err(e) => {
            core.log.warn(format!("Could not write the report file: {}", e.message));
            false
        }
    };

    let parts = ReportSectionKey::ORDER
        .iter()
        .filter(|k| payload.sections.contains_key(*k))
        .map(|k| text.report_sections.get(*k))
        .collect::<Vec<_>>()
        .join("\n");
    let size = format_size(serde_json::to_vec(&payload).map_or(0, |v| v.len()) as f64);
    let confirm_detail = fill(text.report_confirm_detail, &[("parts", &parts), ("size", &size)]);
    loop {
        let buttons: Vec<String> = if file_written {
            vec![text.report_send_button.into(), text.report_view_button.into(), text.report_cancel_button.into()]
        } else {
            vec![text.report_send_button.into(), text.report_cancel_button.into()]
        };
        let cancel = buttons.len() - 1;
        let pick = ask(&MessageBox {
            kind: BoxKind::Question,
            message: text.report_confirm.into(),
            detail: paragraphs(&[confirm_detail.as_str(), if file_written { text.report_view_hint } else { "" }]),
            buttons,
            default_id: 0,
            cancel_id: cancel,
        });
        if pick >= cancel {
            return;
        }
        if file_written && pick == 1 {
            let _ = core.sys.open_path(&file);
            continue;
        }
        break;
    }

    match send_payload(core, &payload) {
        Ok(id) => {
            if file_written {
                let _ = fs::remove_file(&file);
            }
            ask(&MessageBox {
                kind: BoxKind::Info,
                message: text.report_sent.into(),
                detail: fill(text.report_sent_detail, &[("id", &id)]),
                buttons: vec![text.close_button.into()],
                default_id: 0,
                cancel_id: 0,
            });
        }
        Err(e) => {
            let saved = if file_written { fill(text.report_saved_hint, &[("path", &file)]) } else { String::new() };
            ask(&MessageBox {
                kind: BoxKind::Warning,
                message: text.report_not_sent.into(),
                detail: paragraphs(&[e.message.as_str(), saved.as_str()]),
                buttons: vec![text.close_button.into()],
                default_id: 0,
                cancel_id: 0,
            });
        }
    }
}

#[cfg(test)]
#[path = "report_tests.rs"]
mod tests;
