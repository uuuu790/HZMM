//! ipc/types.ts — domain types shared across modules.
//!
//! Records stored in config.json keep the exact JSON field names of the TS
//! build (camelCase, or snake_case where Nexus V1 used it) and carry unknown
//! fields through `extra` so nothing written by another version is dropped.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

// ---------------------------------------------------------------------------
// Nexus Mods V2
// ---------------------------------------------------------------------------

// The API's own fields are read leniently (crate::lenient): a null or a
// number sent as text must not throw away a whole page of mods.

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct NamedRef {
    #[serde(deserialize_with = "crate::lenient::string_or_empty")]
    pub name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct V2ModCard {
    #[serde(deserialize_with = "crate::lenient::i64_or_zero")]
    pub mod_id: i64,
    #[serde(deserialize_with = "crate::lenient::string_or_empty")]
    pub name: String,
    #[serde(deserialize_with = "crate::lenient::opt_string")]
    pub summary: Option<String>,
    #[serde(deserialize_with = "crate::lenient::opt_string")]
    pub author: Option<String>,
    #[serde(deserialize_with = "crate::lenient::string_or_empty")]
    pub version: String,
    #[serde(deserialize_with = "crate::lenient::opt_string")]
    pub picture_url: Option<String>,
    #[serde(deserialize_with = "crate::lenient::opt_string")]
    pub thumbnail_url: Option<String>,
    #[serde(deserialize_with = "crate::lenient::i64_or_zero")]
    pub endorsements: i64,
    #[serde(deserialize_with = "crate::lenient::i64_or_zero")]
    pub downloads: i64,
    #[serde(deserialize_with = "crate::lenient::bool_truthy")]
    pub adult_content: bool,
    #[serde(deserialize_with = "crate::lenient::string_or_empty")]
    pub updated_at: String,
    #[serde(deserialize_with = "crate::lenient::string_or_empty")]
    pub created_at: String,
    #[serde(deserialize_with = "crate::lenient::or_default")]
    pub mod_category: Option<NamedRef>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct V2ModsPage {
    pub total_count: i64,
    pub nodes: Vec<V2ModCard>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Uploader {
    #[serde(deserialize_with = "crate::lenient::string_or_empty")]
    pub name: String,
    #[serde(deserialize_with = "crate::lenient::i64_or_zero")]
    pub member_id: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct V2ModDetail {
    #[serde(flatten)]
    pub card: V2ModCard,
    #[serde(deserialize_with = "crate::lenient::opt_string")]
    pub description: Option<String>,
    #[serde(deserialize_with = "crate::lenient::opt_string")]
    pub thumbnail_large_url: Option<String>,
    #[serde(deserialize_with = "crate::lenient::opt_i64")]
    pub file_size: Option<i64>,
    #[serde(deserialize_with = "crate::lenient::or_default")]
    pub uploader: Option<Uploader>,
}

/// A `modFiles` entry, normalized to V1-style snake_case.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct NexusModFile {
    pub file_id: i64,
    pub name: String,
    pub version: String,
    pub description: Option<String>,
    pub category_id: i64,
    pub category_name: String,
    pub is_primary: bool,
    /// KB, like V1.
    pub size: i64,
    pub size_in_bytes: i64,
    /// The upload date as V2 sent it: unix seconds (what it sends now) or
    /// an ISO string. [`NexusModFile::uploaded_ms`] reads either.
    pub uploaded_timestamp: Value,
    pub file_name: String,
    /// None when Nexus sends none: the count is then not shown.
    pub total_downloads: Option<i64>,
    pub unique_downloads: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_id: Option<i64>,
}

impl NexusModFile {
    /// The upload date in epoch ms (0 when unknown).
    pub fn uploaded_ms(&self) -> f64 {
        nexus_time_ms(&self.uploaded_timestamp)
    }
}

/// A Nexus date or receipt timestamp in epoch ms: numbers below 1e12 are
/// unix seconds, strings are parsed as dates; anything else is 0.
pub fn nexus_time_ms(v: &Value) -> f64 {
    match v {
        Value::Null => 0.0,
        Value::Number(n) => {
            let x = n.as_f64().unwrap_or(0.0);
            if x < 1e12 {
                x * 1000.0
            } else {
                x
            }
        }
        other => parse_date_ms(&crate::lenient::js_string(other)).unwrap_or(0.0),
    }
}

/// `Date.parse` for the forms an API sends: RFC 3339 / ISO 8601 with a zone,
/// a date alone (UTC), or a date and time without zone (local time).
pub fn parse_date_ms(s: &str) -> Option<f64> {
    let s = s.trim();
    if let Ok(t) = chrono::DateTime::parse_from_rfc3339(s) {
        return Some(t.timestamp_millis() as f64);
    }
    if let Ok(d) = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        return Some(d.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis() as f64);
    }
    for fmt in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M"] {
        if let Ok(t) = chrono::NaiveDateTime::parse_from_str(s, fmt) {
            use chrono::TimeZone;
            return chrono::Local.from_local_datetime(&t).earliest().map(|l| l.timestamp_millis() as f64);
        }
    }
    chrono::DateTime::parse_from_rfc2822(s).ok().map(|t| t.timestamp_millis() as f64)
}

// ---------------------------------------------------------------------------
// Config records
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum ModType {
    #[serde(rename = "PAK")]
    Pak,
    #[serde(rename = "UE4SS")]
    Ue4ss,
}

impl ModType {
    pub fn as_str(self) -> &'static str {
        match self {
            ModType::Pak => "PAK",
            ModType::Ue4ss => "UE4SS",
        }
    }
}

/// A saved mod profile (`profiles`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ModProfile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub enabled_mod_filenames: Vec<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// An on-disk mod an install receipt points at. PAK names are base names.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub struct LocalModRef {
    pub name: String,
    pub mod_type: ModType,
}

/// A mod the since-removed vanilla launch disabled.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VanillaEntry {
    #[serde(rename = "type")]
    pub kind: ModType,
    pub filename: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub marker: Option<bool>,
}

/// A Nexus install receipt (`nexusInstalledMods`). A hand-edited config can
/// hold odd values, which 1.x worked with: they are read the way 1.x used
/// them (see each field). The modId, and a fileId that is set, must be whole
/// numbers, else the entry is no receipt. nexus_install_tracker writes back
/// what was read leniently as it was stored.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NexusInstallReceipt {
    #[serde(deserialize_with = "receipt_mod_id")]
    pub mod_id: i64,
    /// None: no file (null or no field). 0, false and "" are Some(0), an id
    /// that matches no file (`fid` reads it as none where 1.x asked
    /// `fileId || null`).
    #[serde(default, deserialize_with = "receipt_file_id")]
    pub file_id: Option<i64>,
    /// A number as stored (ms, or seconds from older writers: the update
    /// checker tells them apart); a date string is its time in ms, anything
    /// else 0, as 1.x's toTime read them.
    #[serde(default, deserialize_with = "receipt_installed_at")]
    pub installed_at: i64,
    /// None: no version field; Some(None): null, or a value that isn't text.
    #[serde(default, deserialize_with = "receipt_version", skip_serializing_if = "Option::is_none")]
    pub version: Option<Option<String>>,
    /// None: no localMods field (a legacy receipt). Items that don't name a
    /// mod (a text name, modType PAK or UE4SS) are left out, as 1.x skipped
    /// them; a value that isn't a list has no files (1.x pruned such a
    /// receipt and never absorbed it).
    #[serde(default, deserialize_with = "receipt_local_mods", skip_serializing_if = "Option::is_none")]
    pub local_mods: Option<Vec<LocalModRef>>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
    /// Where the receipt was read from (set by nexus_install_tracker, never
    /// written).
    #[serde(skip)]
    pub(crate) stored: Stored,
}

fn receipt_mod_id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    let v = Value::deserialize(d)?;
    crate::lenient::whole_number(&v).ok_or_else(|| serde::de::Error::custom("modId is not a whole number"))
}

fn receipt_file_id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    let v = Value::deserialize(d)?;
    if v.is_null() {
        return Ok(None);
    }
    if !crate::lenient::truthy(&v) {
        return Ok(Some(0));
    }
    crate::lenient::whole_number(&v).map(Some).ok_or_else(|| serde::de::Error::custom("fileId is not a whole number"))
}

fn receipt_installed_at<'de, D: serde::Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Number(n) => n.as_i64().unwrap_or_else(|| n.as_f64().map_or(0, |x| x as i64)),
        other => parse_date_ms(&crate::js::value_to_string(&other)).map_or(0, |ms| ms as i64),
    })
}

/// A version field that is there (an absent one is the field's default):
/// its text, or none for null and anything else that isn't text.
fn receipt_version<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
    Ok(Some(match Value::deserialize(d)? {
        Value::String(s) => Some(s),
        _ => None,
    }))
}

fn receipt_local_mods<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Vec<LocalModRef>>, D::Error> {
    Ok(Some(match Value::deserialize(d)? {
        Value::Array(items) => items.into_iter().filter_map(|lm| serde_json::from_value(lm).ok()).collect(),
        _ => Vec::new(),
    }))
}

/// Where a receipt was read from: its place in the stored list (the stored
/// entries that aren't receipts are written back next to the receipts
/// around them) and the stored entry itself, which writing the receipt back
/// starts from. Not part of the receipt's value: any two compare equal.
#[derive(Debug, Clone, Default)]
pub(crate) struct Stored {
    pub(crate) at: Option<usize>,
    pub(crate) entry: Option<Map<String, Value>>,
}

impl PartialEq for Stored {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl NexusInstallReceipt {
    pub fn version_str(&self) -> Option<&str> {
        self.version.as_ref().and_then(|v| v.as_deref())
    }
}

// ---------------------------------------------------------------------------
// Nexus update checking
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OutdatedVerdict {
    pub outdated: bool,
    pub latest_file_id: Option<i64>,
    pub latest_version: Option<String>,
    pub current_version: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckResult {
    pub mod_id: i64,
    pub outdated: bool,
    #[serde(default)]
    pub affected_filenames: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_file_id: Option<Option<i64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_version: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_version: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckPayload {
    pub checked_at: i64,
    pub results: Vec<UpdateCheckResult>,
}

// ---------------------------------------------------------------------------
// Installed mods
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Ue4ssSubtype {
    Lua,
    Cpp,
}

/// One installed mod as the scan reports it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScannedMod {
    /// `ue4ss:<folder>` for UE4SS mods, the enabled-form filename for PAKs.
    pub id: String,
    pub filename: String,
    pub title: String,
    pub enabled: bool,
    pub size: u64,
    /// ISO mtime.
    pub modified: String,
    #[serde(rename = "type")]
    pub kind: ModType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtype: Option<Ue4ssSubtype>,
    pub hybrid: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linked_paks: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linked_ue4ss: Option<String>,
    pub path: String,
    /// The player's name for it (mods:scan adds it from modCustomNames).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_name: Option<String>,
}

/// One archive / pak handled by an install.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct InstalledArchive {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub mods: Vec<LocalModRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PreviewMod {
    pub name: String,
    pub mod_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub existing: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PreviewResult {
    pub file_path: String,
    pub file_name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub mods: Vec<PreviewMod>,
    pub total_files: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PakConflict {
    pub resource: String,
    pub mods: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dirs: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub winner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub can_win: Option<Vec<String>>,
}

/// mod folder → (config relative path → file text).
pub type ConfigSnapshot = indexmap::IndexMap<String, indexmap::IndexMap<String, String>>;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RestoreSummary {
    pub enabled_restored: usize,
    pub configs_restored: usize,
    pub order_restored: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ModVersionInfo {
    pub dir: String,
    pub version: Option<String>,
    pub file_id: Option<i64>,
    pub saved_at: i64,
    pub mods: Vec<LocalModRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applies_to: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ModSource {
    pub filename: String,
    pub mod_id: i64,
    pub file_id: Option<i64>,
    pub version: Option<String>,
    pub display_name: String,
}

// ---------------------------------------------------------------------------
// UE4SS registry
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Ue4ssModsJsonEntry {
    pub mod_name: String,
    pub mod_enabled: bool,
}

// ---------------------------------------------------------------------------
// World saves
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SaveFileInfo {
    /// Path from the save folder, '/' between segments.
    pub filename: String,
    pub size: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WorldBackup {
    pub name: String,
    pub files: Vec<SaveFileInfo>,
}

/// A backup dir as listed: dirname-derived defaults overlaid with backup.json.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BackupInfo {
    pub name: String,
    pub path: String,
    pub timestamp: String,
    pub legacy: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

// ---------------------------------------------------------------------------
// UE4SS status / self-update
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Ue4ssState {
    Uninstalled,
    Installed,
    Update,
    Repair,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Ue4ssStructure {
    Experimental,
    Legacy,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Ue4ssMissing {
    Mods,
    Shared,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Ue4ssStatus {
    pub status: Ue4ssState,
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structure: Option<Ue4ssStructure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing: Option<Ue4ssMissing>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_version: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckInfo {
    pub has_update: bool,
    pub current_version: String,
    pub latest_version: String,
    pub download_url: Option<String>,
    pub expected_hash: Option<String>,
    pub changelog: String,
    /// Why the check failed (then has_update is false).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

// ---------------------------------------------------------------------------
// Steam Workshop (dev-only browser)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WorkshopItem {
    pub id: String,
    pub title: String,
    pub preview_url: String,
    pub subscriptions: i64,
    pub favorited: i64,
    pub views: i64,
    pub file_size: i64,
    pub time_updated: i64,
    pub time_created: i64,
    pub tags: Vec<String>,
    #[serde(rename = "descriptionBBCode")]
    pub description_bbcode: String,
    pub url: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WorkshopBrowseResult {
    pub ok: bool,
    pub items: Vec<WorkshopItem>,
    pub page: i64,
    pub has_next: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

// ---------------------------------------------------------------------------
// Game version
// ---------------------------------------------------------------------------

/// From the Steam appmanifest / news feed, or the exe's file version.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum GameVersionInfo {
    File {
        #[serde(rename = "fileVersion")]
        file_version: String,
    },
    Steam {
        #[serde(rename = "versionName")]
        version_name: Option<String>,
        #[serde(rename = "buildId")]
        build_id: Option<String>,
        #[serde(rename = "lastUpdated")]
        last_updated: Option<String>,
    },
}

// ---------------------------------------------------------------------------
// Locale / reports
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SupportedLocale {
    pub code: &'static str,
    pub name: &'static str,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum ReportSectionKey {
    Context,
    App,
    Hw,
    Disk,
    Av,
    Game,
    Mods,
    Log,
}

impl ReportSectionKey {
    pub const ORDER: [ReportSectionKey; 8] = [
        ReportSectionKey::Context,
        ReportSectionKey::App,
        ReportSectionKey::Hw,
        ReportSectionKey::Disk,
        ReportSectionKey::Av,
        ReportSectionKey::Game,
        ReportSectionKey::Mods,
        ReportSectionKey::Log,
    ];
    pub fn as_str(self) -> &'static str {
        match self {
            ReportSectionKey::Context => "context",
            ReportSectionKey::App => "app",
            ReportSectionKey::Hw => "hw",
            ReportSectionKey::Disk => "disk",
            ReportSectionKey::Av => "av",
            ReportSectionKey::Game => "game",
            ReportSectionKey::Mods => "mods",
            ReportSectionKey::Log => "log",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ReportSource {
    Settings,
    ErrorToast,
    StartupError,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReportSection {
    pub key: ReportSectionKey,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReportPreview {
    pub token: String,
    pub sections: Vec<ReportSection>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn receipt_round_trips_unknown_fields() {
        let v = json!({"modId": 5, "fileId": 9, "installedAt": 1, "version": "1.0", "localMods": [{"name": "A", "modType": "PAK"}], "custom": true});
        let r: NexusInstallReceipt = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(r.version_str(), Some("1.0"));
        assert_eq!(serde_json::to_value(&r).unwrap(), v);
        let legacy: NexusInstallReceipt = serde_json::from_value(json!({"modId": 5, "fileId": null, "installedAt": 1})).unwrap();
        assert_eq!(legacy.local_mods, None);
        assert_eq!(serde_json::to_value(&legacy).unwrap(), json!({"modId": 5, "fileId": null, "installedAt": 1}));
        // A version of null stays null.
        let unknown = json!({"modId": 5, "fileId": 9, "installedAt": 1, "version": null, "localMods": []});
        let r: NexusInstallReceipt = serde_json::from_value(unknown.clone()).unwrap();
        assert_eq!((r.version.clone(), r.version_str()), (Some(None), None));
        assert_eq!(serde_json::to_value(&r).unwrap(), unknown);
    }

    #[test]
    fn receipt_fields_read_as_1x_used_them() {
        let read = |v: Value| serde_json::from_value::<NexusInstallReceipt>(v);
        let pak = |name: &str| LocalModRef { name: name.into(), mod_type: ModType::Pak };
        // A hand edit: a whole number written 5.0, an empty fileId, an
        // installedAt of null, a version that is a number, and localMods
        // items that name no mod beside one that does.
        let r = read(json!({
            "modId": 5.0, "fileId": "", "installedAt": null, "version": 2,
            "localMods": [null, { "name": "A", "modType": "PAK" }, { "name": "B", "modType": "LUA" }, { "modType": "UE4SS" }, { "name": 3, "modType": "PAK" }],
        }))
        .unwrap();
        assert_eq!((r.mod_id, r.file_id, r.installed_at, r.version.clone()), (5, Some(0), 0, Some(None)));
        assert_eq!(r.local_mods, Some(vec![pak("A")]));
        // A date is its time; a localMods that isn't a list has no files.
        let r = read(json!({ "modId": 5, "fileId": 9.0, "installedAt": "2024-03-01T00:00:00Z", "localMods": null })).unwrap();
        assert_eq!((r.file_id, r.installed_at, r.local_mods), (Some(9), 1_709_251_200_000, Some(vec![])));
        assert_eq!(read(json!({ "modId": 5, "installedAt": 1_700_000_000.5 })).unwrap().installed_at, 1_700_000_000);
        // A modId, or a fileId that is set, that isn't a whole number: no receipt.
        for v in [
            json!({ "fileId": 9 }),
            json!({ "modId": "5" }),
            json!({ "modId": 5.5 }),
            json!({ "modId": 5, "fileId": "9" }),
            json!({ "modId": 5, "fileId": 9.5 }),
            json!({ "modId": 5, "fileId": true }),
        ] {
            assert!(read(v.clone()).is_err(), "{v}");
        }
    }

    #[test]
    fn game_version_variants() {
        let f: GameVersionInfo = serde_json::from_value(json!({"fileVersion": "1.2.3"})).unwrap();
        assert_eq!(f, GameVersionInfo::File { file_version: "1.2.3".into() });
        let s: GameVersionInfo =
            serde_json::from_value(json!({"versionName": null, "buildId": "1", "lastUpdated": null})).unwrap();
        assert!(matches!(s, GameVersionInfo::Steam { .. }));
    }
}
