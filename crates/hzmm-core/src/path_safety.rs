//! services/path-safety.ts

use crate::error::{Error, Result};
use crate::node_path as np;
use regex::Regex;
use std::path::Path;
use std::sync::LazyLock;

/// Extensions whose default association executes the file rather than opening
/// it for viewing. Any "open this file" request on one of these reveals it in
/// its folder instead.
pub const EXECUTABLE_EXTS: &[&str] = &[
    ".exe", ".bat", ".cmd", ".com", ".ps1", ".psm1", ".msi", ".lnk", ".scr", ".vbs", ".vbe", ".js",
    ".jse", ".wsf", ".wsh", ".hta", ".jar", ".cpl", ".reg", ".inf", ".sct", ".application",
    ".url", ".website", ".scf", ".pif", ".msc", ".appref-ms", ".jnlp", ".chm", ".hlp",
    ".settingcontent-ms", ".gadget", ".mad", ".vsw",
];

/// Whether the file's extension, as Windows reads it, is one of
/// [`EXECUTABLE_EXTS`].
pub fn is_executable_ext(file_path: &str) -> bool {
    let base = np::basename(file_path);
    let name = base.trim_end_matches(['.', ' ']);
    let Some(dot) = name.rfind('.') else {
        return false;
    };
    EXECUTABLE_EXTS.contains(&name[dot..].to_lowercase().as_str())
}

/// Extensions of the text files that an "open this file" request on a path
/// a mod chose may open with their default program: every type the config
/// editor lists as a mod's settings file (CONFIG_EXTENSIONS), plus logs and
/// notes. Any other file is revealed in its folder instead.
pub const OPEN_EXTS: &[&str] =
    &[".txt", ".log", ".md", ".ini", ".cfg", ".conf", ".json", ".toml", ".yaml", ".yml", ".xml", ".lua"];

/// What an "open this file" request on a path a mod chose may hand to the
/// default program: where `path` really is, when that is a folder or a file
/// whose real name ends in one of [`OPEN_EXTS`]. None when it may only be
/// revealed.
pub fn openable_path(path: &str) -> Option<String> {
    let real = real_path(path)?;
    if Path::new(&real).is_dir() {
        return Some(real);
    }
    let name = np::basename(&real);
    let dot = name.rfind('.')?;
    OPEN_EXTS.contains(&name[dot..].to_lowercase().as_str()).then_some(real)
}

static RESERVED_CHARS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"[\x00<>:"|?*]"#).unwrap());
static RESERVED_DEVICE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(con|prn|aux|nul|com[1-9]|lpt[1-9])(\.|$)").unwrap());

/// Reject any name that is not a flat single path segment (mod file / folder
/// names coming from the UI).
pub fn assert_safe_segment(label: &str, name: &str) -> Result<()> {
    if name.is_empty() {
        return Err(Error::msg(format!("{label}: must be a non-empty string")));
    }
    if name == "." || name == ".." {
        return Err(Error::msg(format!("{label}: reserved name \"{name}\"")));
    }
    if name.contains('/') || name.contains('\\') {
        return Err(Error::msg(format!("{label}: must not contain path separators")));
    }
    if name.contains("..") {
        return Err(Error::msg(format!("{label}: must not contain \"..\"")));
    }
    if RESERVED_CHARS.is_match(name) {
        return Err(Error::msg(format!("{label}: contains reserved characters")));
    }
    if np::is_absolute(name) {
        return Err(Error::msg(format!("{label}: must not be an absolute path")));
    }
    if RESERVED_DEVICE.is_match(name) {
        return Err(Error::msg(format!("{label}: reserved device name")));
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err(Error::msg(format!("{label}: must not end with a dot or space")));
    }
    Ok(())
}

/// Whether `candidate` resolves to `parent` or a location inside it (lexically).
pub fn is_path_within(parent: &str, candidate: &str) -> bool {
    if parent.is_empty() || candidate.is_empty() {
        return false;
    }
    let rp = np::resolve1(&parent.replace('\\', "/"));
    let rc = np::resolve1(&candidate.replace('\\', "/"));
    if rc == rp {
        return true;
    }
    let with_sep = if rp.ends_with('\\') { rp } else { format!("{rp}\\") };
    rc.starts_with(&with_sep)
}

/// `fs.realpathSync.native`: where `path` really is, through every link, in
/// the form libuv gives it: GetFinalPathNameByHandleW's `\\?\` dropped at any
/// length (`\\?\UNC\server\share` as `\\server\share`), so two real paths
/// always compare in the same form.
fn real_path(path: &str) -> Option<String> {
    let real = std::fs::canonicalize(path).ok()?;
    Some(without_verbatim_prefix(&real.to_string_lossy()))
}

fn without_verbatim_prefix(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("\\\\?\\UNC\\") {
        format!("\\\\{rest}")
    } else if let Some(rest) = path.strip_prefix("\\\\?\\") {
        rest.to_string()
    } else {
        path.to_string()
    }
}

/// Where the path really is on disk (through junctions / symlinks of every
/// folder of it that exists) is inside where `parent` really is. Compared
/// without case. false when either cannot be resolved.
pub fn is_real_path_within(parent: &str, candidate: &str) -> bool {
    let Some(real_parent) = real_path(parent) else {
        return false;
    };
    let mut existing = np::resolve1(candidate);
    let mut rest: Vec<String> = Vec::new();
    while !Path::new(&existing).exists() {
        let up = np::dirname(&existing);
        if up == existing {
            return false;
        }
        rest.insert(0, np::basename(&existing));
        existing = up;
    }
    let Some(real_existing) = real_path(&existing) else {
        return false;
    };
    let mut parts: Vec<String> = vec![real_existing];
    parts.extend(rest);
    let real = np::join(&parts);
    is_path_within(&real_parent.to_lowercase(), &real.to_lowercase())
}

/// Join `segments` under `parent`; error unless the result stays inside it.
pub fn resolve_within(parent: &str, segments: &[&str]) -> Result<String> {
    if parent.is_empty() {
        return Err(Error::msg("resolveWithin: parent must be a non-empty string"));
    }
    let mut parts: Vec<String> = vec![parent.to_string()];
    parts.extend(segments.iter().map(|s| s.replace('\\', "/")));
    let joined = np::join(&parts);
    let resolved = np::resolve1(&joined);
    if !is_path_within(parent, &resolved) {
        return Err(Error::msg(format!(
            "Path traversal blocked: {} escapes {}",
            segments.join("/"),
            parent
        )));
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;
    const ROOT: &str = "C:\\base\\mods";

    #[test]
    fn within() {
        assert!(is_path_within(ROOT, ROOT));
        assert!(is_path_within(ROOT, "C:\\base\\mods\\child.txt"));
        assert!(is_path_within(ROOT, "C:\\base\\mods\\a\\b\\c.txt"));
        assert!(!is_path_within(ROOT, "C:\\base\\modsEvil\\file.txt"));
        assert!(!is_path_within(ROOT, "C:\\base\\mods\\..\\..\\etc\\passwd"));
        assert!(!is_path_within(ROOT, "C:\\Windows\\System32\\config"));
        assert!(is_path_within("C:\\base\\mods\\", "C:\\base\\mods\\child"));
        assert!(!is_path_within("", ROOT));
        assert!(!is_path_within(ROOT, ""));
        assert!(is_path_within("C:\\base\\mods", "C:/base/mods/sub/file.txt"));
        assert!(!is_path_within("C:\\base\\mods", "C:/base/mods/../../etc"));
    }

    #[test]
    fn resolve() {
        assert_eq!(
            resolve_within(ROOT, &["mod-a", "config.ini"]).unwrap(),
            "C:\\base\\mods\\mod-a\\config.ini"
        );
        assert_eq!(resolve_within(ROOT, &[]).unwrap(), ROOT);
        let e = resolve_within(ROOT, &["..\\..\\..\\Windows\\System32", "config.ini"]).unwrap_err();
        assert!(e.message.to_lowercase().contains("traversal"));
        assert!(resolve_within(ROOT, &["mod-a", "..\\..\\etc\\passwd"]).is_err());
        match resolve_within(ROOT, &["C:\\Windows\\System32", "passwd"]) {
            Ok(r) => assert!(is_path_within(ROOT, &r)),
            Err(_) => {}
        }
        assert_eq!(
            resolve_within(ROOT, &["a", "..", "b", "file.txt"]).unwrap(),
            "C:\\base\\mods\\b\\file.txt"
        );
        assert!(resolve_within("", &["mod"]).is_err());
    }

    #[test]
    fn segments() {
        for ok in [
            "MyMod", "mymod.pak", "mymod.pak.disabled", "mod_with_underscore", "mod-with-dash",
            "mod.v1.2.3", "mod with space", "UE4SS_MOD_123",
        ] {
            assert!(assert_safe_segment("filename", ok).is_ok(), "{ok}");
        }
        for bad in ["../escape", "..\\escape", "../../etc/passwd", "foo/../bar", "a/b", "a\\b", ".", "..", "foo..bar"] {
            assert!(assert_safe_segment("filename", bad).is_err(), "{bad}");
        }
        for bad in ["mod<tag>.pak", "mod|pipe.pak", "mod:colon", "mod\"quote", "mod?q", "mod*wild", "mod\0null"] {
            let e = assert_safe_segment("filename", bad).unwrap_err();
            assert!(e.message.contains("reserved"), "{bad}");
        }
        assert!(assert_safe_segment("filename", "").is_err());
        assert!(assert_safe_segment("filename", "C:\\evil.pak").is_err());
        assert!(assert_safe_segment("modFolderName", "").unwrap_err().message.contains("modFolderName"));
        assert!(assert_safe_segment("f", "CON").is_err());
        assert!(assert_safe_segment("f", "lpt1.txt").is_err());
        assert!(assert_safe_segment("f", "name.").is_err());
        assert!(assert_safe_segment("f", "name ").is_err());
    }

    #[test]
    fn real_path() {
        let root = tempfile::tempdir().unwrap();
        let r = root.path().to_string_lossy().into_owned();
        let parent = crate::pjoin!(&r, "Mods", "Cool");
        std::fs::create_dir_all(np::join2(&parent, "data")).unwrap();
        std::fs::write(np::join2(&parent, "config.ini"), "x").unwrap();
        assert!(is_real_path_within(&parent, &np::join2(&parent, "config.ini")));
        assert!(is_real_path_within(&parent, &np::join2(&parent, "new.ini")));
        assert!(is_real_path_within(&parent, &crate::pjoin!(&parent, "data", "deep", "er", "new.ini")));
        assert!(is_real_path_within(&parent, &parent));

        std::fs::create_dir_all(crate::pjoin!(&r, "Mods", "CoolToo")).unwrap();
        assert!(!is_real_path_within(&parent, &crate::pjoin!(&r, "Mods", "CoolToo", "config.ini")));
        assert!(!is_real_path_within(&parent, &crate::pjoin!(&r, "elsewhere", "config.ini")));
        assert!(!is_real_path_within(&parent, &format!("{parent}\\..\\config.ini")));
        assert!(!is_real_path_within(&np::join2(&r, "nope"), &crate::pjoin!(&r, "nope", "config.ini")));
        assert!(is_real_path_within(&parent.to_uppercase(), &np::join2(&parent.to_lowercase(), "config.ini")));
    }

    #[test]
    fn exec_ext() {
        assert!(is_executable_ext("C:\\x\\run.EXE"));
        assert!(is_executable_ext("a.settingcontent-ms"));
        assert!(!is_executable_ext("a.ini"));
        // The name as Windows reads it.
        for name in [".bat", ".EXE", ".lnk", ".url", "..cmd"] {
            assert!(is_executable_ext(&format!("C:\\Mods\\Cool\\{name}")), "{name}");
        }
        assert!(is_executable_ext(".js"));
        for name in ["run.bat.", "run.bat ", "run.bat. .", "run.BAT..."] {
            assert!(is_executable_ext(&format!("C:\\Mods\\Cool\\{name}")), "{name}");
        }
        for name in [".gitignore", "notes.ini", "notes.ini.", "noext", "noext.", "...", "run.bat.txt", "Config\\"] {
            assert!(!is_executable_ext(&format!("C:\\Mods\\Cool\\{name}")), "{name}");
        }
        assert!(is_executable_ext("C:\\Mods\\Cool\\tool.exe\\"));
    }

    /// The 8.3 alias Windows gave the file at `path`; None when its volume
    /// makes no aliases.
    #[cfg(windows)]
    fn short_name(path: &str) -> Option<String> {
        use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
        let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
        let mut buf = [0u16; 1024];
        let n = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
        let name = np::basename(&String::from_utf16_lossy(buf.get(..n)?));
        (!name.is_empty() && name != np::basename(path)).then_some(name)
    }

    #[test]
    fn openable_only_folders_and_text_by_real_name() {
        let root = tempfile::tempdir().unwrap();
        let r = root.path().to_string_lossy().into_owned();
        let real_root = super::real_path(&r).unwrap();
        for name in ["notes.TXT", "UE4SS.log", "a.ini", ".txt", "run.bat", "tool.py", "x.application", "settings.yaml", "README", "notes.txt.lnk", "config.LUA"] {
            std::fs::write(np::join2(&r, name), "").unwrap();
        }
        std::fs::create_dir(np::join2(&r, "Logs.exe")).unwrap();
        let at = |name: &str| openable_path(&np::join2(&r, name));
        let real = |name: &str| Some(np::join2(&real_root, name));

        assert_eq!(at("notes.TXT"), real("notes.TXT"));
        assert_eq!(at("UE4SS.log"), real("UE4SS.log"));
        assert_eq!(at(".txt"), real(".txt"));
        assert_eq!(at("config.LUA"), real("config.LUA"));
        // A folder opens whatever its name, a file by its real one.
        assert_eq!(at("Logs.exe"), real("Logs.exe"));
        assert_eq!(openable_path(&r), Some(real_root.clone()));
        assert_eq!(at("a.ini. ."), real("a.ini"));
        assert_eq!(at("notes.TXT::$DATA"), real("notes.TXT"));
        for name in ["run.bat", "run.bat.", "run.bat::$DATA", "tool.py", "x.application", "README", "notes.txt.lnk", "missing.txt"] {
            assert_eq!(at(name), None, "{name}");
        }
        #[cfg(windows)]
        {
            if let Some(alias) = short_name(&np::join2(&r, "x.application")) {
                assert_eq!(at(&alias), None, "{alias}");
            }
            if let Some(alias) = short_name(&np::join2(&r, "settings.yaml")) {
                assert_eq!(at(&alias), real("settings.yaml"), "{alias}");
            }
        }
    }

    /// Every settings type the config editor lists opens.
    #[test]
    fn open_exts_are_the_settings_types_and_no_executable_one() {
        for ext in crate::constants::CONFIG_EXTENSIONS {
            assert!(OPEN_EXTS.contains(ext), "{ext}");
        }
        for ext in OPEN_EXTS {
            assert!(!EXECUTABLE_EXTS.contains(ext), "{ext}");
            assert_eq!(*ext, ext.to_lowercase(), "{ext}");
        }
    }

    #[test]
    fn verbatim_prefix_goes_as_libuv_drops_it() {
        assert_eq!(without_verbatim_prefix("\\\\?\\C:\\Games\\Mods"), "C:\\Games\\Mods");
        assert_eq!(without_verbatim_prefix("\\\\?\\UNC\\server\\share\\Mods"), "\\\\server\\share\\Mods");
        assert_eq!(without_verbatim_prefix("C:\\Games\\Mods"), "C:\\Games\\Mods");
    }

    /// A real path past MAX_PATH, under a parent whose real path is short:
    /// both are compared in the same form, so it is still inside.
    #[test]
    fn real_path_past_max_path() {
        let root = tempfile::tempdir().unwrap();
        let r = root.path().to_string_lossy().into_owned();
        let parent = crate::pjoin!(&r, "Mods", "Cool");
        let deep = (0..6).fold(parent.clone(), |p, i| np::join2(&p, &format!("{i}{}", "d".repeat(45))));
        std::fs::create_dir_all(&deep).unwrap();
        let file = np::join2(&deep, "config.ini");
        std::fs::write(&file, "x").unwrap();
        assert!(file.encode_utf16().count() > 300, "{file}");

        assert!(is_real_path_within(&parent, &file));
        assert!(is_real_path_within(&parent, &np::join2(&deep, "new.ini")));
        assert!(is_real_path_within(&deep, &file));
        assert!(is_real_path_within(&deep.to_uppercase(), &file));
        let other = crate::pjoin!(&r, "Mods", "Other");
        std::fs::create_dir_all(&other).unwrap();
        assert!(!is_real_path_within(&other, &file));
    }
}
