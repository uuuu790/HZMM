//! services/config-store.ts — `%APPDATA%\hzmm-manager\config.json`.
//!
//! Loaded once and cached. A BOM is stripped; a corrupt file (or valid JSON
//! that is not an object) is renamed to `config.json.corrupt-<ms>`, the log
//! says so, and the store starts empty. A file that is there but can't be
//! read just now is never written over: until it can, every key reads as
//! absent and every set fails. Every set/remove writes the whole file
//! atomically (tmp + rename, retried while antivirus holds the file).

use crate::error::{Error, Result};
use crate::logger::Logger;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// What another program holding the file for a moment looks like.
const RETRY_CODES: &[&str] = &["EPERM", "EACCES", "EBUSY"];
const RETRIES: u32 = 5;

/// `step`, tried again with growing pauses (0.6 s in all) while another
/// program holds the file.
fn retrying<T>(mut step: impl FnMut() -> std::io::Result<T>) -> Result<T> {
    let mut attempt = 0u32;
    loop {
        let e: Error = match step() {
            Ok(done) => return Ok(done),
            Err(e) => e.into(),
        };
        if attempt >= RETRIES || !e.code.is_some_and(|c| RETRY_CODES.contains(&c)) {
            return Err(e);
        }
        std::thread::sleep(Duration::from_millis(20 * 2u64.pow(attempt)));
        attempt += 1;
    }
}

enum Cache {
    Unread,
    /// The file is there and could not be read: tried again at each use.
    Unreadable,
    Read(Map<String, Value>),
}

pub struct ConfigStore {
    dir: PathBuf,
    file: PathBuf,
    cache: Mutex<Cache>,
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// JSON text with each escaped UTF-16 surrogate that has no partner made an
/// escaped U+FFFD, the replacement character: what a string holding one
/// becomes in UTF-8. JSON.stringify writes a lone surrogate as such an escape
/// (`"\ud83d"`) and JSON.parse reads it back, so 1.x could keep one in
/// config.json (a custom name cut at 200 UTF-16 units inside an emoji);
/// serde_json refuses the whole file for it. Only escapes inside strings
/// count: in `\\ud83d` the backslash is escaped and `ud83d` is plain text. A
/// high surrogate escape directly followed by a low one is a pair and stays.
fn replace_lone_surrogates(text: &str) -> Cow<'_, str> {
    let bytes = text.as_bytes();
    // The UTF-16 unit of the four hex digits at `at`, if they are that.
    let unit = |at: usize| -> Option<u16> {
        let hex = text.get(at..at + 4)?;
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u16::from_str_radix(hex, 16).ok()
    };
    // The unit of the `\uXXXX` escape at `at`, if one starts there.
    let escape = |at: usize| -> Option<u16> {
        if bytes.get(at) == Some(&b'\\') && bytes.get(at + 1) == Some(&b'u') {
            unit(at + 2)
        } else {
            None
        }
    };
    // The text so far with its lone surrogates replaced, and how much of
    // `text` that covers.
    let mut out = String::new();
    let mut copied = 0;
    let mut in_string = false;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                in_string = !in_string;
                i += 1;
            }
            b'\\' if in_string => match escape(i) {
                Some(0xD800..=0xDBFF) if escape(i + 6).is_some_and(|next| (0xDC00..=0xDFFF).contains(&next)) => i += 12,
                Some(0xD800..=0xDFFF) => {
                    out.push_str(&text[copied..i]);
                    out.push_str("\\ufffd");
                    i += 6;
                    copied = i;
                }
                Some(_) => i += 6,
                // \" \\ \n and the like: the character after the backslash
                // is taken as it is, never as the quote that ends the string.
                None => i += 2,
            },
            _ => i += 1,
        }
    }
    if out.is_empty() {
        return Cow::Borrowed(text);
    }
    out.push_str(&text[copied..]);
    Cow::Owned(out)
}

/// config.json's bytes as the settings object, read the way 1.x's JSON.parse
/// read them; Err says why they are not.
fn parse_settings(bytes: &[u8]) -> std::result::Result<Map<String, Value>, String> {
    let text = String::from_utf8_lossy(bytes);
    // Notepad's "UTF-8 with BOM" / PowerShell 5.1 write a BOM JSON.parse rejects.
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
    match serde_json::from_str::<Value>(&replace_lone_surrogates(text)) {
        Ok(Value::Object(map)) => Ok(map),
        // Valid JSON that is not an object (null, 0, [], "x") is no settings either.
        Ok(_) => Err("config root is not an object".into()),
        Err(e) => Err(e.to_string()),
    }
}

/// The app data folder: the APPDATA variable unless it is empty, else
/// `known_folder` (Windows' Roaming AppData folder, what Electron's
/// app.getPath('appData') answered), as 1.x found it. With neither, 1.x did
/// not start: Electron's getPath threw, and the `os.homedir()` step after it
/// was never reached. Here it is then AppData\Roaming under the home folder:
/// USERPROFILE if that is an absolute path, else `profile_dir`, the profile
/// folder Windows keeps for the account, else C:\.
fn app_data_dir(
    env: impl Fn(&str) -> Option<PathBuf>,
    known_folder: impl FnOnce() -> Option<PathBuf>,
    profile_dir: impl FnOnce() -> Option<PathBuf>,
) -> PathBuf {
    if let Some(dir) = env("APPDATA").filter(|p| !p.as_os_str().is_empty()) {
        return dir;
    }
    if let Some(dir) = known_folder() {
        return dir;
    }
    // This fallback takes only an absolute home folder, so it never puts the
    // settings under the working folder (a relative APPDATA above is used as
    // given, as in 1.x).
    let home = env("USERPROFILE").filter(|p| p.is_absolute()).or_else(profile_dir).unwrap_or_default();
    let base = if home.is_absolute() { home } else { PathBuf::from("C:\\") };
    base.join("AppData").join("Roaming")
}

/// Windows' Roaming AppData folder for this account (FOLDERID_RoamingAppData,
/// the folder Electron's app.getPath('appData') reads), from the shell
/// rather than the environment.
fn roaming_app_data() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        use windows_sys::Win32::System::Com::CoTaskMemFree;
        use windows_sys::Win32::UI::Shell::{FOLDERID_RoamingAppData, SHGetKnownFolderPath};
        unsafe {
            let mut path: *mut u16 = std::ptr::null_mut();
            // KF_FLAG_DEFAULT, no token: this account's folder, as it is now.
            let hr = SHGetKnownFolderPath(&FOLDERID_RoamingAppData, 0, std::ptr::null_mut(), &mut path);
            let dir = (hr >= 0 && !path.is_null()).then(|| {
                let len = (0..).take_while(|&i| *path.add(i) != 0).count();
                PathBuf::from(std::ffi::OsString::from_wide(std::slice::from_raw_parts(path, len)))
            });
            // Freed by the caller whether or not the call succeeded, as the
            // shell asks (a null pointer frees nothing).
            CoTaskMemFree(path as *const _);
            dir.filter(|d| !d.as_os_str().is_empty())
        }
    }
    #[cfg(not(windows))]
    {
        None
    }
}

impl ConfigStore {
    pub fn new(dir: &Path) -> Self {
        ConfigStore {
            dir: dir.to_path_buf(),
            file: dir.join("config.json"),
            cache: Mutex::new(Cache::Unread),
        }
    }

    /// `%APPDATA%\hzmm-manager`, in the app data folder `app_data_dir` finds.
    pub fn default_dir() -> PathBuf {
        let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
        app_data_dir(env, roaming_app_data, crate::sys::profile_dir).join("hzmm-manager")
    }

    pub fn config_dir(&self) -> &Path {
        &self.dir
    }

    fn ensure_dir(&self) {
        if !self.dir.exists() {
            let _ = fs::create_dir_all(&self.dir);
        }
    }

    /// The settings, read from the file the first time. Err while the file is
    /// there but can't be read: they are in it, so nothing may be saved over it.
    fn load<'a>(&self, cache: &'a mut Cache) -> Result<&'a mut Map<String, Value>> {
        if !matches!(cache, Cache::Read(_)) {
            let first = matches!(cache, Cache::Unread);
            *cache = Cache::Unreadable;
            *cache = Cache::Read(self.read(first)?);
        }
        match cache {
            Cache::Read(map) => Ok(map),
            _ => unreachable!("read above"),
        }
    }

    /// `first`: worth waiting for a program that holds the file, and a line
    /// in the log.
    fn read(&self, first: bool) -> Result<Map<String, Value>> {
        self.ensure_dir();
        if !self.file.exists() {
            return Ok(Map::new());
        }
        let file = self.file.to_string_lossy();
        let read = if first { retrying(|| crate::fsx::read_bytes(&file)) } else { crate::fsx::read_bytes(&file).map_err(Error::from) };
        let (why, bytes) = match read {
            Ok(bytes) => match parse_settings(&bytes) {
                Ok(map) => return Ok(map),
                Err(why) => (why, Some(bytes)),
            },
            // Held by another program: nothing is wrong with it.
            Err(e) if e.code == Some("EBUSY") => {
                if first {
                    Logger::new(&self.dir).warn(format!("config.json can't be read for now ({}); no setting is saved until it can", e.message));
                }
                return Err(e);
            }
            Err(e) => (e.message, None),
        };
        // Kept under a timestamped name before the store starts empty: the
        // next save would otherwise write over a file that may still be mended
        // by hand. hzmm.log is in this same folder.
        let name = format!("config.json.corrupt-{}", now_ms());
        let kept_as = self.dir.join(&name);
        let kept_as = kept_as.to_string_lossy();
        let kept = crate::fsx::rename(&file, &kept_as).or_else(|e| match &bytes {
            Some(bytes) => crate::fsx::write_bytes(&kept_as, bytes),
            None => Err(e),
        });
        let log = Logger::new(&self.dir);
        match kept {
            Ok(()) => {
                log.warn(format!("config.json could not be read ({why}); it was renamed {name} and the settings start empty"));
                Ok(Map::new())
            }
            Err(e) => {
                let e = Error::from(e);
                if first {
                    log.warn(format!("config.json could not be read ({why}) nor renamed ({}); no setting is saved until it can", e.message));
                }
                Err(e)
            }
        }
    }

    /// config.json in `dir` read the way the store reads it, without the
    /// store: nothing is renamed or written. None when it is not there or
    /// does not read as settings.
    pub fn peek(dir: &Path) -> Option<Map<String, Value>> {
        parse_settings(&fs::read(dir.join("config.json")).ok()?).ok()
    }

    fn save(&self, data: &Map<String, Value>) -> Result<()> {
        self.ensure_dir();
        let tmp = self.dir.join("config.json.tmp");
        let text = serde_json::to_string_pretty(data)?;
        // fsx so tests can make the save fail the way a full disk does, and
        // a failure names the file the way Node's did.
        let (tmp_s, file_s) = (tmp.to_string_lossy().into_owned(), self.file.to_string_lossy().into_owned());
        crate::fsx::write_synced(&tmp_s, text.as_bytes())?;
        retrying(|| crate::fsx::rename(&tmp_s, &file_s)).inspect_err(|_| {
            let _ = fs::remove_file(&tmp);
        })
    }

    /// The stored value; `None` when the key is absent (a stored `null` is
    /// `Some(Value::Null)`, as `Object.hasOwn` saw it).
    pub fn get_raw(&self, key: &str) -> Option<Value> {
        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        self.load(&mut guard).ok().and_then(|m| m.get(key).cloned())
    }

    /// TS `get(key)`: missing → null.
    pub fn get(&self, key: &str) -> Value {
        self.get_raw(key).unwrap_or(Value::Null)
    }

    /// The stored value parsed as `T`; `None` when absent, null or of another shape.
    pub fn get_as<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        match self.get_raw(key) {
            None | Some(Value::Null) => None,
            Some(v) => serde_json::from_value(v).ok(),
        }
    }

    pub fn get_string(&self, key: &str) -> Option<String> {
        match self.get_raw(key) {
            Some(Value::String(s)) => Some(s),
            _ => None,
        }
    }

    pub fn get_bool(&self, key: &str) -> Option<bool> {
        match self.get_raw(key) {
            Some(Value::Bool(b)) => Some(b),
            _ => None,
        }
    }

    pub fn set(&self, key: &str, value: Value) -> Result<()> {
        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let map = self.load(&mut guard)?;
        map.insert(key.to_string(), value);
        self.save(map)
    }

    pub fn set_as<T: Serialize>(&self, key: &str, value: &T) -> Result<()> {
        self.set(key, serde_json::to_value(value)?)
    }

    pub fn remove(&self, key: &str) -> Result<()> {
        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let map = self.load(&mut guard)?;
        map.shift_remove(key);
        self.save(map)
    }

    /// Read-modify-write one key under the store's lock. `f` gets the current
    /// value (None = absent) and returns the new one (None = remove the key).
    pub fn update<R>(&self, key: &str, f: impl FnOnce(Option<&Value>) -> (Option<Value>, R)) -> Result<R> {
        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let map = self.load(&mut guard)?;
        let (new, out) = f(map.get(key));
        match new {
            Some(v) => {
                map.insert(key.to_string(), v);
            }
            None => {
                map.shift_remove(key);
            }
        }
        self.save(map)?;
        Ok(out)
    }

    /// Drop the in-memory copy so the next read loads the file again (tests).
    pub fn reload(&self) {
        *self.cache.lock().unwrap_or_else(|e| e.into_inner()) = Cache::Unread;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn missing_file_is_empty_and_set_writes_pretty_json() {
        let dir = tempfile::tempdir().unwrap();
        let store = ConfigStore::new(dir.path());
        assert_eq!(store.get("gamePath"), Value::Null);
        store.set("gamePath", json!("D:\\Games\\HumanitZ")).unwrap();
        store.set("uiZoom", json!(1.1)).unwrap();
        let text = fs::read_to_string(dir.path().join("config.json")).unwrap();
        assert_eq!(text, "{\n  \"gamePath\": \"D:\\\\Games\\\\HumanitZ\",\n  \"uiZoom\": 1.1\n}");
        store.reload();
        assert_eq!(store.get_string("gamePath").as_deref(), Some("D:\\Games\\HumanitZ"));
    }

    #[test]
    fn bom_is_stripped_and_corrupt_file_is_kept_aside() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("config.json"), "\u{FEFF}{\"lang\":\"ja\"}").unwrap();
        let store = ConfigStore::new(dir.path());
        assert_eq!(store.get_string("lang").as_deref(), Some("ja"));

        let dir2 = tempfile::tempdir().unwrap();
        fs::write(dir2.path().join("config.json"), "[1,2]").unwrap();
        let store2 = ConfigStore::new(dir2.path());
        assert_eq!(store2.get("lang"), Value::Null);
        let names: Vec<String> = fs::read_dir(dir2.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().any(|n| n.starts_with("config.json.corrupt-")));
    }

    #[test]
    fn stored_null_differs_from_absent_and_remove_works() {
        let dir = tempfile::tempdir().unwrap();
        let store = ConfigStore::new(dir.path());
        store.set("activeProfileId", Value::Null).unwrap();
        assert_eq!(store.get_raw("activeProfileId"), Some(Value::Null));
        assert_eq!(store.get_raw("__proto__"), None);
        store.remove("activeProfileId").unwrap();
        assert_eq!(store.get_raw("activeProfileId"), None);
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    #[test]
    fn a_lone_surrogate_written_by_1x_reads_as_the_replacement_character() {
        // What 1.x's JSON.stringify(cache, null, 2) wrote for a custom name
        // that `.trim().slice(0, 200)` cut inside an emoji: the emoji's high
        // surrogate, alone, as an escape.
        let dir = tempfile::tempdir().unwrap();
        let kept = format!("Cool {}", "x".repeat(194));
        let text = format!("{{\n  \"lang\": \"ja\",\n  \"modCustomNames\": {{\n    \"Cool_P.pak\": \"{kept}\\ud83d\"\n  }}\n}}");
        fs::write(dir.path().join("config.json"), &text).unwrap();
        let store = ConfigStore::new(dir.path());
        assert_eq!(store.get_string("lang").as_deref(), Some("ja"));
        assert_eq!(store.get("modCustomNames"), json!({ "Cool_P.pak": format!("{kept}\u{FFFD}") }));
        // Nothing set aside, nothing logged.
        assert_eq!(names_in(dir.path()), ["config.json"]);
        // Written again, it holds the replacement character itself.
        store.set("uiZoom", json!(1)).unwrap();
        let saved = fs::read_to_string(dir.path().join("config.json")).unwrap();
        assert!(saved.contains(&format!("\"Cool_P.pak\": \"{kept}\u{FFFD}\"")), "{saved}");
    }

    #[test]
    fn only_unpaired_surrogate_escapes_inside_strings_are_replaced() {
        let fixed = |text: &str| replace_lone_surrogates(text).into_owned();
        // Pairs stay, in either case, and so does text without escapes.
        for text in ["[\"\\ud83d\\ude00\", \"\\uD83D\\uDE00\"]", "{\"a\": \"b\\n\\u00e9\"}", "{}"] {
            assert!(matches!(replace_lone_surrogates(text), Cow::Borrowed(_)), "{text}");
        }
        // A lone high or low one, wherever it is in the string or key.
        assert_eq!(
            fixed("{\"k\\udc00\": [\"a\\ud83d\", \"\\ude00b\", \"\\ud83d\\ud83d\\ude00\", \"\\ud83dx\", \"\\uD800\\n\", \"\\ud83d\\ude00\\ude00\"]}"),
            "{\"k\\ufffd\": [\"a\\ufffd\", \"\\ufffdb\", \"\\ufffd\\ud83d\\ude00\", \"\\ufffdx\", \"\\ufffd\\n\", \"\\ud83d\\ude00\\ufffd\"]}"
        );
        // An escaped backslash before "u" is no escape; an escaped one before
        // a real escape is no part of it; an escaped quote ends no string.
        assert_eq!(fixed("[\"D:\\\\udc00\", \"\\\\\\ud83d\", \"\\\"\\ud800\"]"), "[\"D:\\\\udc00\", \"\\\\\\ufffd\", \"\\\"\\ufffd\"]");
        // An escape that is not four hex digits is left for the parser to refuse.
        assert_eq!(fixed("[\"\\ud8\", \"\\u"), "[\"\\ud8\", \"\\u");
        // Read the way JSON.parse read them.
        let v: Value = serde_json::from_str(&fixed("[\"a\\ud83d\", \"D:\\\\udc00\", \"\\ud83d\\ude00\"]")).unwrap();
        assert_eq!(v, json!(["a\u{FFFD}", "D:\\udc00", "\u{1F600}"]));
    }

    #[test]
    fn a_file_that_still_does_not_read_is_set_aside_and_logged() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("config.json"), "{\"lang\": \"ja\",").unwrap();
        let store = ConfigStore::new(dir.path());
        assert_eq!(store.get("lang"), Value::Null);
        let names = names_in(dir.path());
        let kept = names.iter().find(|n| n.starts_with("config.json.corrupt-")).expect("set aside");
        assert_eq!(fs::read_to_string(dir.path().join(kept)).unwrap(), "{\"lang\": \"ja\",");
        let log = Logger::new(dir.path()).read_recent(10);
        assert!(
            log.iter().any(|l| l.contains("[WARN] config.json could not be read (") && l.contains(&format!("it was renamed {kept}"))),
            "{log:?}"
        );
        // The settings start empty and are saved as such.
        store.set("lang", json!("de")).unwrap();
        assert_eq!(fs::read_to_string(dir.path().join("config.json")).unwrap(), "{\n  \"lang\": \"de\"\n}");
    }

    #[test]
    fn a_file_that_cant_be_read_just_now_is_never_written_over() {
        use crate::fsx::fault::{self, Op};
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.json");
        let text = "{\n  \"lang\": \"ja\",\n  \"nexusApiKey\": \"k\"\n}";
        fs::write(&file, text).unwrap();
        let store = ConfigStore::new(dir.path());
        {
            // Another program holds it (32: a sharing violation), whatever one does.
            let _held = fault::set(|op, _, _| matches!(op, Op::Read | Op::Rename).then(|| fault::os(32)).flatten());
            assert_eq!(store.get("lang"), Value::Null);
            assert_eq!(store.set("gamePath", json!("D:\\G")).unwrap_err().code, Some("EBUSY"));
            assert!(store.remove("lang").is_err());
            assert!(store.update("lang", |_| (Some(json!("de")), ())).is_err());
        }
        assert_eq!(fs::read_to_string(&file).unwrap(), text);
        let log = Logger::new(dir.path()).read_recent(10);
        assert_eq!(log.iter().filter(|l| l.contains("config.json can't be read for now")).count(), 1, "{log:?}");
        // Let go: every setting is back, and saved with the new one.
        store.set("gamePath", json!("D:\\G")).unwrap();
        assert_eq!(store.get_string("nexusApiKey").as_deref(), Some("k"));
        assert_eq!(names_in(dir.path()), ["config.json", "hzmm.log"]);
        store.reload();
        assert_eq!((store.get("lang"), store.get("gamePath")), (json!("ja"), json!("D:\\G")));
    }

    #[test]
    fn a_corrupt_file_that_cant_be_renamed_is_copied_aside() {
        use crate::fsx::fault::{self, Op};
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("config.json"), "{\"lang\": \"ja\",").unwrap();
        let store = ConfigStore::new(dir.path());
        {
            let _g = fault::set(|op, _, _| (op == Op::Rename).then(|| fault::os(5)).flatten());
            assert_eq!(store.get("lang"), Value::Null);
        }
        store.set("lang", json!("de")).unwrap();
        let names = names_in(dir.path());
        let kept = names.iter().find(|n| n.starts_with("config.json.corrupt-")).expect("copied aside");
        assert_eq!(fs::read_to_string(dir.path().join(kept)).unwrap(), "{\"lang\": \"ja\",");
    }

    #[test]
    fn a_save_that_fails_names_the_file() {
        use crate::fsx::fault::{self, Op};
        let dir = tempfile::tempdir().unwrap();
        let store = ConfigStore::new(dir.path());
        let _g = fault::set(|op, _, _| (op == Op::Rename).then(|| fault::os(112)).flatten());
        let err = store.set("lang", json!("de")).unwrap_err();
        let (tmp, file) = (dir.path().join("config.json.tmp"), dir.path().join("config.json"));
        assert_eq!(err.code, Some("ENOSPC"));
        assert_eq!(err.message, format!("ENOSPC: no space left on device, rename '{}' -> '{}'", tmp.display(), file.display()));
        assert!(!tmp.exists());
    }

    #[test]
    fn the_app_data_folder_is_found_as_1x_found_it_else_under_the_home_folder() {
        let found = |vars: &[(&str, &str)], known: Option<&str>, profile: Option<&str>| {
            let env = |k: &str| vars.iter().find(|(name, _)| *name == k).map(|(_, v)| PathBuf::from(v));
            app_data_dir(env, || known.map(PathBuf::from), || profile.map(PathBuf::from))
        };
        let shell = Some("D:\\Shell\\Roaming");
        let jane = ("USERPROFILE", "C:\\Users\\Jane");
        // The variable, whatever the shell says.
        assert_eq!(found(&[("APPDATA", "E:\\Roaming"), jane], shell, None), PathBuf::from("E:\\Roaming"));
        // Empty or not set: the shell's folder.
        for vars in [&[("APPDATA", ""), jane][..], &[jane]] {
            assert_eq!(found(vars, shell, Some("C:\\Users\\Jane")), PathBuf::from("D:\\Shell\\Roaming"), "{vars:?}");
        }
        // Without that (1.x did not start then), the one under the home
        // folder: USERPROFILE if it is an absolute path, else the profile folder.
        let under = |home: &str| PathBuf::from(home).join("AppData").join("Roaming");
        assert_eq!(found(&[("APPDATA", ""), jane], None, Some("D:\\P\\jane")), under("C:\\Users\\Jane"));
        for relative in ["", "C:", "Users\\Jane", "\\Users\\Jane"] {
            assert_eq!(found(&[("USERPROFILE", relative)], None, Some("D:\\P\\jane")), under("D:\\P\\jane"), "{relative:?}");
        }
        assert_eq!(found(&[], None, Some("D:\\P\\jane")), under("D:\\P\\jane"));
        // No absolute home folder: the one under C:\, never one under the
        // working folder.
        assert_eq!(found(&[], None, None), under("C:\\"));
        assert_eq!(found(&[("USERPROFILE", "Users\\Jane")], None, None), under("C:\\"));
        assert_eq!(found(&[("USERPROFILE", "Users\\Jane")], None, Some("P\\jane")), under("C:\\"));
    }

    #[cfg(windows)]
    #[test]
    fn the_shell_names_an_absolute_roaming_folder() {
        assert!(roaming_app_data().is_some_and(|dir| dir.is_absolute()));
    }

    #[test]
    fn peek_reads_like_the_store_and_touches_nothing() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(ConfigStore::peek(dir.path()), None);
        fs::write(dir.path().join("config.json"), "\u{FEFF}{\"lang\":\"de\",\"name\":\"a\\udc00\"}").unwrap();
        let settings = ConfigStore::peek(dir.path()).unwrap();
        assert_eq!((&settings["lang"], &settings["name"]), (&json!("de"), &json!("a\u{FFFD}")));
        fs::write(dir.path().join("config.json"), "[1]").unwrap();
        assert_eq!(ConfigStore::peek(dir.path()), None);
        assert_eq!(names_in(dir.path()), ["config.json"]);
    }
}
