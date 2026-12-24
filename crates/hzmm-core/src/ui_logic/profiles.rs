//! hooks/profile-utils.js + profile-nexus-utils.js — mod profiles as the
//! Profiles tab reads them.
//!
//! A PAK mod's file changes name when it is switched off (`mymod.pak` →
//! `mymod.pak.disabled`), and a profile stores the enabled form. Names are
//! compared without the `.disabled` suffix, so applying a profile also finds
//! the mods that are off right now. (A UE4SS mod's name is its folder, which
//! never changes; normalizing it is harmless.)
//!
//! Profiles come from config.json or an imported file, so they are read as
//! JSON and coerced into the shape the tab and the apply path rely on.

use crate::mods_order::strip_order_prefix;
use crate::mods_renamed_update::pair_renamed_paks;
use crate::nexus_install_tracker::pak_receipt_name;
use crate::types::{LocalModRef, ModSource, ModType};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

/// `mymod.pak.disabled` → `mymod.pak` (any case of the suffix, only at the end).
pub fn normalize_filename(filename: &str) -> String {
    const SUFFIX: &str = ".disabled";
    match filename.len().checked_sub(SUFFIX.len()).and_then(|at| Some((at, filename.get(at..)?))) {
        Some((at, tail)) if tail.eq_ignore_ascii_case(SUFFIX) => filename[..at].to_string(),
        _ => filename.to_string(),
    }
}

/// normalizeFilename for a JSON value: anything but a string is "".
fn normalize_value(v: &Value) -> String {
    v.as_str().map(normalize_filename).unwrap_or_default()
}

/// The normalized names of a profile's `enabledModFilenames` (not a list:
/// none).
fn wanted_names(profile: &Value) -> Vec<String> {
    profile
        .get("enabledModFilenames")
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |a| a.iter().map(normalize_value).filter(|n| !n.is_empty()).collect())
}

/// A pak's name without the prefix that makes it win a conflict (z1_).
fn without_order(name: &str) -> Option<String> {
    let lower = name.to_lowercase();
    lower.ends_with(".pak").then(|| strip_order_prefix(&lower))
}

/// The mods in `names` that a profile's `wanted` name stands for: the one
/// called that, else the pak that differs by nothing but the prefix it was
/// given to win a conflict (on this PC, or where the profile was made).
fn stands_for<'a>(wanted: &str, names: &'a [String]) -> Vec<&'a String> {
    if let Some(same) = names.iter().find(|n| *n == wanted) {
        return vec![same];
    }
    let bare = without_order(wanted);
    names.iter().filter(|n| bare.is_some() && without_order(n) == bare).collect()
}

/// Which of the installed mods a profile switches on (normalized names, for
/// [`mod_is_in_profile`]).
pub fn profile_members<S: AsRef<str>>(profile: &Value, installed: &[S]) -> HashSet<String> {
    let installed: Vec<String> = installed.iter().map(|f| normalize_filename(f.as_ref())).collect();
    wanted_names(profile).iter().flat_map(|w| stands_for(w, &installed)).cloned().collect()
}

/// Does the mod with this on-disk name belong to the profile's enabled set?
pub fn mod_is_in_profile(members: &HashSet<String>, filename: &str) -> bool {
    members.contains(&normalize_filename(filename))
}

/// The profile once the mod it calls `wanted` was downloaded and came as
/// `landed`. None when it needs no change: something landed under that name.
/// Otherwise (the file it was made with is gone and the latest came, or the
/// author names every version anew) the names that landed take its place, as
/// an update that renames a pak does in every profile.
pub fn profile_with_landed(profile: &Value, wanted: &str, landed: &[ModSource]) -> Option<Value> {
    let wanted = normalize_filename(wanted);
    let names: Vec<String> = landed.iter().map(|s| normalize_filename(&s.filename)).collect();
    if names.is_empty() || !stands_for(&wanted, &names).is_empty() {
        return None;
    }
    let others: Vec<String> = wanted_names(profile).into_iter().filter(|n| *n != wanted).collect();
    let mut taking: Vec<&ModSource> =
        landed.iter().filter(|s| others.iter().all(|o| stands_for(o, std::slice::from_ref(&normalize_filename(&s.filename))).is_empty())).collect();
    // One of several paks: the one that is this pak's next version.
    let pak = |filename: &str| LocalModRef { name: pak_receipt_name(filename), mod_type: ModType::Pak };
    let is_pak = |filename: &str| without_order(&normalize_filename(filename)).is_some();
    if is_pak(&wanted) {
        let paks: Vec<LocalModRef> = taking.iter().filter(|s| is_pak(&s.filename)).map(|s| pak(&s.filename)).collect();
        if let Some(next) = pair_renamed_paks(&[pak(&wanted)], &paks).first() {
            taking.retain(|s| pak_receipt_name(&s.filename) == next.to);
        }
    }
    if taking.is_empty() {
        return None;
    }

    let mut out = profile.as_object()?.clone();
    let replace = |list: Option<&Value>, name: fn(&Value) -> String, with: &dyn Fn(&ModSource) -> Value| -> Value {
        let mut new = Vec::new();
        let mut put = false;
        for item in list.and_then(Value::as_array).into_iter().flatten() {
            if name(item) != wanted {
                new.push(item.clone());
            } else if !put {
                put = true;
                new.extend(taking.iter().map(|s| with(s)));
            }
        }
        Value::Array(new)
    };
    let files = replace(profile.get("enabledModFilenames"), normalize_value, &|s| Value::String(normalize_filename(&s.filename)));
    let sources = replace(profile.get("nexusSources"), |s| normalize_value(&s["filename"]), &|s| serde_json::to_value(s).unwrap_or_default());
    out.insert("enabledModFilenames".into(), files);
    out.insert("nexusSources".into(), sources);
    Some(Value::Object(out))
}

/// The local calendar date as YYYY-MM-DD (the UTC date is a day behind in
/// UTC+ zones between local midnight and the offset).
pub fn local_iso_date(d: chrono::DateTime<chrono::Local>) -> String {
    d.format("%Y-%m-%d").to_string()
}

/// A whole-number id above zero (Number.isInteger(x) && x > 0).
pub fn positive_int(v: Option<&Value>) -> Option<i64> {
    v.and_then(Value::as_f64).filter(|x| *x > 0.0 && x.fract() == 0.0).map(|x| x as i64)
}

fn is_positive_int(v: Option<&Value>) -> bool {
    positive_int(v).is_some()
}

fn non_empty_str(v: Option<&Value>) -> Option<&str> {
    v.and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn sanitize_source(s: &Value) -> Option<Value> {
    let o = s.as_object()?;
    let filename = non_empty_str(o.get("filename"))?;
    if !is_positive_int(o.get("modId")) {
        return None;
    }
    let mut out = o.clone();
    let file_id = if is_positive_int(o.get("fileId")) { o["fileId"].clone() } else { Value::Null };
    let version = o.get("version").filter(|v| v.is_string()).cloned().unwrap_or(Value::Null);
    let display_name = non_empty_str(o.get("displayName")).unwrap_or(filename).to_string();
    out.insert("fileId".into(), file_id);
    out.insert("version".into(), version);
    out.insert("displayName".into(), Value::String(display_name));
    Some(Value::Object(out))
}

/// sanitizeProfile: a stored or imported profile coerced into shape (a
/// string name, string file names, valid Nexus sources, an object config
/// snapshot or null, a string createdAt), other fields kept. None when it is
/// not a profile at all.
///
/// A blank or non-text name rejects the profile unless `fallback_name` (not
/// blank) is given, which then names it: an import passes none (strict), the
/// stored list passes one, because older versions accepted any name on
/// import and dropping those profiles would delete them from config.json.
pub fn sanitize_profile(p: &Value, fallback_name: Option<&str>) -> Option<Value> {
    let o = p.as_object()?;
    let files = o.get("enabledModFilenames")?.as_array()?;
    let mut name = match o.get("name") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => crate::js::number_to_string(n.as_f64().unwrap_or(f64::NAN)),
        _ => String::new(),
    };
    if crate::js::trim(&name).is_empty() {
        name = fallback_name.filter(|f| !crate::js::trim(f).is_empty())?.to_string();
    }
    let mut out: Map<String, Value> = o.clone();
    out.insert("name".into(), Value::String(name));
    let files: Vec<Value> = files.iter().filter(|f| f.as_str().is_some_and(|s| !s.is_empty())).cloned().collect();
    out.insert("enabledModFilenames".into(), Value::Array(files));
    let sources = o.get("nexusSources").and_then(Value::as_array).map_or_else(Vec::new, |a| a.iter().filter_map(sanitize_source).collect());
    out.insert("nexusSources".into(), Value::Array(sources));
    let snapshot = o.get("configSnapshot").filter(|v| v.is_object()).cloned().unwrap_or(Value::Null);
    out.insert("configSnapshot".into(), snapshot);
    let created = o.get("createdAt").and_then(Value::as_str).unwrap_or("").to_string();
    out.insert("createdAt".into(), Value::String(created));
    Some(Value::Object(out))
}

/// sanitizeProfiles: the stored list (not a list: none).
pub fn sanitize_profiles(list: &Value, fallback_name: Option<&str>) -> Vec<Value> {
    list.as_array().map_or_else(Vec::new, |a| a.iter().filter_map(|p| sanitize_profile(p, fallback_name)).collect())
}

/// A picked file's text as File.text() gave it to 1.x's import in Electron
/// 42's renderer: a byte order mark picks the encoding and is dropped (one
/// UTF-8 BOM, or a UTF-16 BE / LE one: the File API names UTF-8 only, but
/// Blink honours those as well); without one the bytes are UTF-8. Invalid
/// UTF-8 and unpaired surrogates become U+FFFD.
fn file_text(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(b"\xEF\xBB\xBF") {
        return String::from_utf8_lossy(rest).into_owned();
    }
    if let Some(rest) = bytes.strip_prefix(b"\xFE\xFF") {
        return utf16_text(rest, u16::from_be_bytes);
    }
    if let Some(rest) = bytes.strip_prefix(b"\xFF\xFE") {
        return utf16_text(rest, u16::from_le_bytes);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

/// UTF-16 text after its BOM. Blink does not flush its UTF-16 decoder at the
/// end of a file, so a lone byte or a high surrogate left over there is
/// dropped, not replaced.
fn utf16_text(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> String {
    let mut units: Vec<u16> = bytes.chunks_exact(2).map(|pair| unit([pair[0], pair[1]])).collect();
    if units.last().is_some_and(|u| (0xD800..0xDC00).contains(u)) {
        units.pop();
    }
    char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect()
}

/// handleImportProfile's read of the picked file: its text as File.text()
/// gave it, JSON.parse, then sanitizeProfile with no fallback name (a file
/// without a usable name is refused). None: the import fails.
pub fn parse_profile_file(bytes: &[u8]) -> Option<Value> {
    let value: Value = serde_json::from_str(&file_text(bytes)).ok()?;
    sanitize_profile(&value, None)
}

/// classifyProfileMods: a profile's wanted mods against what is installed.
#[derive(Debug, Default, PartialEq)]
pub struct ProfileMods {
    /// Wanted names (normalized) not installed here.
    pub missing: Vec<String>,
    /// Missing mods with a Nexus source, when there is a Premium key: their
    /// sources, to download automatically.
    pub auto: Vec<Value>,
    /// Missing mods to fetch by hand: the source when known, else
    /// `{ filename, displayName }`.
    pub manual: Vec<Value>,
}

pub fn classify_profile_mods<S: AsRef<str>>(profile: &Value, installed: &[S], has_premium_key: bool) -> ProfileMods {
    let installed: Vec<String> = installed.iter().map(|f| normalize_filename(f.as_ref())).collect();
    // The last source for a name wins, as in a JS Map.
    let mut source_by_fn: HashMap<String, &Value> = HashMap::new();
    for s in profile.get("nexusSources").and_then(Value::as_array).into_iter().flatten().filter(|s| s.is_object()) {
        source_by_fn.insert(normalize_value(&s["filename"]), s);
    }
    let mut out = ProfileMods::default();
    for f in wanted_names(profile).into_iter().filter(|f| stands_for(f, &installed).is_empty()) {
        match source_by_fn.get(&f) {
            Some(src) if has_premium_key => out.auto.push((*src).clone()),
            Some(src) => out.manual.push((*src).clone()),
            None => out.manual.push(serde_json::json!({ "filename": f, "displayName": f })),
        }
        out.missing.push(f);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn normalizes_filenames() {
        assert_eq!(normalize_filename("mymod.pak.disabled"), "mymod.pak");
        assert_eq!(normalize_filename("mymod.pak.DISABLED"), "mymod.pak");
        assert_eq!(normalize_filename("mymod.pak.Disabled"), "mymod.pak");
        assert_eq!(normalize_filename("mymod.pak"), "mymod.pak");
        assert_eq!(normalize_filename("MyUe4ssMod"), "MyUe4ssMod");
        assert_eq!(normalize_filename("folder_with_disabled_in_name"), "folder_with_disabled_in_name");
        assert_eq!(normalize_filename("mod.disabled.pak"), "mod.disabled.pak");
        assert_eq!(normalize_filename("模組.disabled"), "模組");
        assert_eq!(normalize_value(&json!(null)), "");
        assert_eq!(normalize_value(&json!(42)), "");
    }

    fn with(names: Value) -> Value {
        json!({ "enabledModFilenames": names, "nexusSources": [] })
    }

    fn switched_on(names: Value, installed: &[&str]) -> Vec<String> {
        let members = profile_members(&with(names), installed);
        installed.iter().filter(|f| mod_is_in_profile(&members, f)).map(|f| f.to_string()).collect()
    }

    #[test]
    fn mods_in_profile() {
        // The bug case: saved enabled, switched off since; applying turns it back on.
        assert_eq!(switched_on(json!(["mymod.pak"]), &["mymod.pak.disabled", "othermod.pak"]), ["mymod.pak.disabled"]);
        assert_eq!(switched_on(json!(["a.pak", "CMod"]), &["a.pak", "CMod", "D"]), ["a.pak", "CMod"]);
        // An old profile that stored a .disabled entry.
        assert_eq!(switched_on(json!(["mymod.pak.disabled", "mymod.pak"]), &["mymod.pak"]), ["mymod.pak"]);
        assert!(switched_on(json!(["gone.pak"]), &["mymod.pak", ""]).is_empty());
        assert!(switched_on(json!(null), &["a.pak"]).is_empty());
        assert!(switched_on(json!("not an array"), &["a.pak"]).is_empty());
    }

    #[test]
    fn a_pak_made_to_win_is_the_same_mod_to_a_profile() {
        // Made to win where the profile was made, not here; and the other way round.
        assert_eq!(switched_on(json!(["z1_Foo_P.pak"]), &["Foo_P.pak", "Bar.pak"]), ["Foo_P.pak"]);
        assert_eq!(switched_on(json!(["Foo_P.pak"]), &["zz3_Foo_P.pak.disabled"]), ["zz3_Foo_P.pak.disabled"]);
        // The very name first: a second copy beside it is not in the profile.
        assert_eq!(switched_on(json!(["z1_Foo_P.pak"]), &["Foo_P.pak", "z1_Foo_P.pak"]), ["z1_Foo_P.pak"]);
        // Folder names have no such prefix.
        assert!(switched_on(json!(["z1_Lua"]), &["Lua"]).is_empty());
        let p = json!({ "enabledModFilenames": ["z1_Foo_P.pak"], "nexusSources": [{ "filename": "z1_Foo_P.pak", "modId": 1 }] });
        assert_eq!(classify_profile_mods(&p, &["Foo_P.pak"], true), ProfileMods::default());
        assert_eq!(classify_profile_mods(&p, &["Food_P.pak"], true).missing, ["z1_Foo_P.pak"]);
    }

    fn source(filename: &str, file_id: i64) -> ModSource {
        ModSource { filename: filename.into(), mod_id: 1, file_id: Some(file_id), version: Some("2.0".into()), display_name: filename.into() }
    }

    #[test]
    fn what_a_download_brought_takes_the_place_of_the_name_it_was_wanted_by() {
        let p = json!({
            "id": "p1", "name": "Coop", "enabledModFilenames": ["A.pak", "Cool_v1.2_P.pak", "CoolLua"],
            "nexusSources": [
                { "filename": "Cool_v1.2_P.pak", "modId": 1, "fileId": 11, "version": "1.2", "displayName": "Cool" },
                { "filename": "CoolLua", "modId": 1, "fileId": 11, "version": "1.2", "displayName": "Cool" },
            ],
        });
        let names = |p: Option<Value>| p.map(|p| p["enabledModFilenames"].clone());
        // The very name, or the name but for the prefix: nothing to change.
        assert_eq!(profile_with_landed(&p, "Cool_v1.2_P.pak", &[source("Cool_v1.2_P.pak", 12), source("CoolLua", 12)]), None);
        assert_eq!(profile_with_landed(&p, "Cool_v1.2_P.pak", &[source("z1_Cool_v1.2_P.pak", 12)]), None);
        assert_eq!(profile_with_landed(&p, "Cool_v1.2_P.pak", &[]), None);
        // The next version, under its own name; its script mod is in the profile already.
        let landed = [source("Cool_v1.3_P.pak", 12), source("CoolLua", 12)];
        let r = profile_with_landed(&p, "Cool_v1.2_P.pak", &landed).unwrap();
        assert_eq!(r["enabledModFilenames"], json!(["A.pak", "Cool_v1.3_P.pak", "CoolLua"]));
        assert_eq!(r["nexusSources"][0], serde_json::to_value(source("Cool_v1.3_P.pak", 12)).unwrap());
        assert_eq!(r["nexusSources"][1], p["nexusSources"][1]);
        assert_eq!((&r["id"], &r["name"]), (&p["id"], &p["name"]));
        // Of several paks the one it became; all of them when that can't be told.
        let several = [source("Extra_v1.3_P.pak", 12), source("Cool_v1.3_P.pak", 12)];
        assert_eq!(names(profile_with_landed(&p, "Cool_v1.2_P.pak", &several)), Some(json!(["A.pak", "Cool_v1.3_P.pak", "CoolLua"])));
        let split = [source("CoolCore_P.pak", 12), source("CoolExtra_P.pak", 12)];
        assert_eq!(names(profile_with_landed(&p, "Cool_v1.2_P.pak", &split)), Some(json!(["A.pak", "CoolCore_P.pak", "CoolExtra_P.pak", "CoolLua"])));
        // Nothing new came: the mod stays wanted.
        assert_eq!(profile_with_landed(&p, "Cool_v1.2_P.pak", &[source("CoolLua", 12)]), None);
        // A script mod that has a new folder.
        assert_eq!(names(profile_with_landed(&p, "CoolLua", &[source("CoolLua2", 12)])), Some(json!(["A.pak", "Cool_v1.2_P.pak", "CoolLua2"])));
    }

    #[test]
    fn local_dates() {
        use chrono::TimeZone;
        let d = chrono::Local.with_ymd_and_hms(2026, 1, 5, 1, 0, 0).unwrap();
        assert_eq!(local_iso_date(d), "2026-01-05");
        let d = chrono::Local.with_ymd_and_hms(2026, 10, 31, 23, 59, 0).unwrap();
        assert_eq!(local_iso_date(d), "2026-10-31");
    }

    #[test]
    fn keeps_a_well_formed_profile() {
        let p = json!({
            "id": "p1", "name": "Coop", "enabledModFilenames": ["a.pak", "Lua"],
            "nexusSources": [{ "filename": "a.pak", "modId": 1, "fileId": 11, "version": "1.0", "displayName": "A" }],
            "configSnapshot": { "Lua": { "config.lua": "x" } }, "createdAt": "2026-10-31",
        });
        assert_eq!(sanitize_profile(&p, None), Some(p));
    }

    #[test]
    fn drops_wrong_typed_entries() {
        let r = sanitize_profile(
            &json!({
                "name": "S", "enabledModFilenames": ["a.pak", 42, null, ""],
                "nexusSources": [null, { "filename": "a.pak", "modId": 0 }, { "filename": "b.pak", "modId": 2, "fileId": "x", "displayName": 7 }],
                "configSnapshot": [1],
            }),
            None,
        )
        .unwrap();
        assert_eq!(r["enabledModFilenames"], json!(["a.pak"]));
        assert_eq!(r["nexusSources"], json!([{ "filename": "b.pak", "modId": 2, "fileId": null, "version": null, "displayName": "b.pak" }]));
        assert_eq!(r["configSnapshot"], json!(null));
        assert_eq!(r["createdAt"], json!(""));
        let r = sanitize_profile(&json!({ "name": "S", "enabledModFilenames": [], "nexusSources": {} }), None).unwrap();
        assert_eq!(r["nexusSources"], json!([]));
        // modId 1.5 is not a whole number.
        let r = sanitize_profile(&json!({ "name": "S", "enabledModFilenames": [], "nexusSources": [{ "filename": "a", "modId": 1.5 }] }), None).unwrap();
        assert_eq!(r["nexusSources"], json!([]));
    }

    #[test]
    fn rejects_non_profiles() {
        assert_eq!(sanitize_profile(&json!(null), None), None);
        assert_eq!(sanitize_profile(&json!([]), None), None);
        assert_eq!(sanitize_profile(&json!({ "name": "S", "enabledModFilenames": "a.pak" }), None), None);
        assert_eq!(sanitize_profile(&json!({ "name": "", "enabledModFilenames": [] }), None), None);
        assert_eq!(sanitize_profile(&json!({ "name": { "x": 1 }, "enabledModFilenames": [] }), None), None);
        let names = |v: Vec<Value>| v.iter().map(|p| p["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(names(sanitize_profiles(&json!([null, { "name": "A", "enabledModFilenames": [] }]), None)), ["A"]);
        assert!(sanitize_profiles(&json!("nope"), None).is_empty());
    }

    #[test]
    fn fallback_name() {
        let f = Some("Unnamed");
        let name = |p: Value, f: Option<&str>| sanitize_profile(&p, f).map(|p| p["name"].as_str().unwrap().to_string());
        assert_eq!(name(json!({ "name": "  ", "enabledModFilenames": [] }), f).as_deref(), Some("Unnamed"));
        assert_eq!(name(json!({ "name": true, "enabledModFilenames": [] }), f).as_deref(), Some("Unnamed"));
        let r = sanitize_profile(&json!({ "enabledModFilenames": ["a.pak"] }), f).unwrap();
        assert_eq!((r["name"].clone(), r["enabledModFilenames"].clone()), (json!("Unnamed"), json!(["a.pak"])));
        assert_eq!(name(json!({ "name": " Coop ", "enabledModFilenames": [] }), f).as_deref(), Some(" Coop "));
        assert_eq!(name(json!({ "name": 7, "enabledModFilenames": [] }), f).as_deref(), Some("7"));
        assert_eq!(name(json!({ "name": "S", "enabledModFilenames": "a.pak" }), f), None);
        assert_eq!(name(json!(null), f), None);
        // A blank fallback is the strict behaviour.
        assert_eq!(name(json!({ "name": "  ", "enabledModFilenames": [] }), Some(" ")), None);
        let list = json!([{ "name": "", "enabledModFilenames": [] }, { "name": "B", "enabledModFilenames": [] }, null]);
        let names = |v: Vec<Value>| v.iter().map(|p| p["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(names(sanitize_profiles(&list, f)), ["Unnamed", "B"]);
        assert_eq!(names(sanitize_profiles(&list, None)), ["B"]);
    }

    #[test]
    fn file_text_decodes_as_electron_did() {
        // Each case as Electron 42.1.0's renderer decoded it with File.text().
        assert_eq!(file_text(b"\xEF\xBB\xBF{}"), "{}");
        assert_eq!(file_text(b"\xEF\xBB\xBF\xEF\xBB\xBFA"), "\u{FEFF}A");
        assert_eq!(file_text(b"\xEF\xBB\xBF"), "");
        assert_eq!(file_text(b"\xEF\xBB"), "\u{FFFD}");
        assert_eq!(file_text(b""), "");
        // UTF-16 by its BOM, little or big endian; the BOM alone is no text.
        assert_eq!(file_text(b"\xFF\xFEA\x00B\x00"), "AB");
        assert_eq!(file_text(b"\xFE\xFF\x00A\x00B"), "AB");
        assert_eq!(file_text(b"\xFF\xFE"), "");
        assert_eq!(file_text(b"\xFE\xFF"), "");
        assert_eq!(file_text(b"\xFF\xFE\xFF\xFEA\x00"), "\u{FEFF}A");
        assert_eq!(file_text(b"\xFF\xFE\x3D\xD8\x00\xDE"), "😀");
        // Unpaired surrogates become U+FFFD; what is left over at the end goes.
        assert_eq!(file_text(b"\xFF\xFE\x00\xD8A\x00"), "\u{FFFD}A");
        assert_eq!(file_text(b"\xFF\xFEA\x00\x00\xDC"), "A\u{FFFD}");
        assert_eq!(file_text(b"\xFF\xFEA\x00\x3D\xD8"), "A");
        assert_eq!(file_text(b"\xFF\xFEA\x00B"), "A");
        // A UTF-32 LE BOM starts like UTF-16 LE's and is read as that.
        assert_eq!(file_text(b"\xFF\xFE\x00\x00A\x00\x00\x00"), "\0A\0");
        // No BOM: UTF-8, also for UTF-16 text; invalid bytes become U+FFFD as
        // the WHATWG decoder replaces them (one per maximal subpart).
        assert_eq!(file_text(b"{\x00}\x00"), "{\0}\0");
        assert_eq!(file_text(b"A\xC0B\xE6\x97C\xF0\x9F\x98"), "A\u{FFFD}B\u{FFFD}C\u{FFFD}");
        assert_eq!(file_text(b"\xED\xA0\x80A"), "\u{FFFD}\u{FFFD}\u{FFFD}A");
        assert_eq!(file_text(b"\xC0\x80\xF4\x90\x80\x80A"), format!("{}A", "\u{FFFD}".repeat(6)));
    }

    #[test]
    fn profile_files_import_as_1x_read_them() {
        let text = r#"{"name":"A","enabledModFilenames":["x.pak"]}"#;
        let expected = sanitize_profile(&serde_json::from_str(text).unwrap(), None);
        assert!(expected.is_some());
        assert_eq!(parse_profile_file(text.as_bytes()), expected);
        // Notepad's "UTF-8 with BOM", Windows PowerShell 5.1's -Encoding UTF8.
        assert_eq!(parse_profile_file(&[&b"\xEF\xBB\xBF"[..], text.as_bytes()].concat()), expected);
        // Windows PowerShell 5.1's Out-File / > write UTF-16 LE with a BOM.
        let le: Vec<u8> = [0xFF, 0xFE].into_iter().chain(text.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        assert_eq!(parse_profile_file(&le), expected);
        let be: Vec<u8> = [0xFE, 0xFF].into_iter().chain(text.encode_utf16().flat_map(u16::to_be_bytes)).collect();
        assert_eq!(parse_profile_file(&be), expected);
        // A second BOM stays as text JSON.parse refuses; UTF-16 without a BOM is read as UTF-8.
        assert_eq!(parse_profile_file(&[&b"\xEF\xBB\xBF\xEF\xBB\xBF"[..], text.as_bytes()].concat()), None);
        assert_eq!(parse_profile_file(&le[2..]), None);
        // An ANSI (CP1252) name comes in with U+FFFD for its accented letter.
        let r = parse_profile_file(b"{\"name\":\"D\xE9faut\",\"enabledModFilenames\":[]}").unwrap();
        assert_eq!(r["name"], "D\u{FFFD}faut");
        // Big5 (B3 5C): the second byte is a backslash that escapes the quote.
        assert_eq!(parse_profile_file(b"{\"name\":\"\xB3\x5C\",\"enabledModFilenames\":[]}"), None);
        // Still no fallback name for a file.
        assert_eq!(parse_profile_file(br#"{"name":"  ","enabledModFilenames":[]}"#), None);
        assert_eq!(parse_profile_file(b"not json"), None);
    }

    fn profile() -> Value {
        json!({
            "enabledModFilenames": ["A.pak", "B", "C.pak", "D"],
            "nexusSources": [
                { "filename": "C.pak", "modId": 1, "fileId": 11, "version": "1.0", "displayName": "C Mod" },
                { "filename": "D", "modId": 2, "fileId": 22, "version": null, "displayName": "D Mod" },
            ],
        })
    }

    #[test]
    fn classifies_missing_mods() {
        let installed = ["A.pak", "B"];
        let r = classify_profile_mods(&profile(), &installed, true);
        assert_eq!(r.missing, ["C.pak", "D"]);
        assert_eq!(r.auto.iter().map(|s| s["modId"].as_i64().unwrap()).collect::<Vec<_>>(), [1, 2]);
        assert!(r.manual.is_empty());

        let r = classify_profile_mods(&profile(), &installed, false);
        assert!(r.auto.is_empty());
        assert_eq!(r.manual.iter().map(|s| s["filename"].as_str().unwrap()).collect::<Vec<_>>(), ["C.pak", "D"]);

        let r = classify_profile_mods(&json!({ "enabledModFilenames": ["Z.pak"], "nexusSources": [] }), &[] as &[&str], true);
        assert_eq!(r.manual, [json!({ "filename": "Z.pak", "displayName": "Z.pak" })]);

        let r = classify_profile_mods(&profile(), &["A.pak", "B", "C.pak.disabled", "D"], true);
        assert_eq!(r, ProfileMods::default());
    }

    #[test]
    fn tolerates_a_malformed_profile() {
        let r = classify_profile_mods(&json!({ "enabledModFilenames": ["Z.pak"], "nexusSources": {} }), &[] as &[&str], true);
        assert_eq!(r.manual, [json!({ "filename": "Z.pak", "displayName": "Z.pak" })]);
        let r = classify_profile_mods(&json!({ "enabledModFilenames": "Z.pak", "nexusSources": [null] }), &[] as &[&str], true);
        assert!(r.missing.is_empty());
    }
}
