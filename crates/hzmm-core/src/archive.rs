//! services/archive.ts — reading mod archives (.zip / .rar / .7z), deciding
//! what kind of mod they hold, extracting them safely, and downloading files.

use crate::ctx::Core;
use crate::error::{fs_op_error, Error, Result};
use crate::fsx;
use crate::net::{self, DownloadError};
use crate::node_path as np;
use crate::path_safety::{assert_safe_segment, is_path_within};
use crate::rar;
use crate::types::{LocalModRef, ModType};
use indexmap::{IndexMap, IndexSet};
use regex::Regex;
use std::collections::HashSet;
use std::fs;
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

pub const MAX_TOTAL_UNCOMPRESSED_BYTES: u64 = 8 * 1024 * 1024 * 1024;
pub const MAX_ENTRY_COUNT: usize = 100000;
/// Mods stay far below this. An archive's folders are read and copied one
/// inside the other.
pub const MAX_FOLDER_DEPTH: usize = 64;
pub const MAX_DOWNLOAD_BYTES: u64 = 8 * 1024 * 1024 * 1024;

/// A progress callback; it may borrow (the lifetime), so callers can report
/// through `&Core`.
pub type ProgressFn<'a> = dyn Fn(i32) + Send + Sync + 'a;

// ---------------------------------------------------------------------------
// Guards
// ---------------------------------------------------------------------------

pub fn is_safe_path(entry_name: &str, dest_dir: &str) -> bool {
    is_path_within(dest_dir, &np::resolve(&[dest_dir, entry_name]))
}

pub fn validate_entries(entry_names: &[String], dest_dir: &str) -> Result<()> {
    for name in entry_names {
        if !is_safe_path(name, dest_dir) {
            return Err(Error::msg(format!("Blocked path traversal in archive: {name}")));
        }
    }
    Ok(())
}

/// Normalized (`\`→`/`) names, plus normalized → original (first wins).
pub fn build_entry_name_map(raw: &[String]) -> (Vec<String>, IndexMap<String, String>) {
    let mut names = Vec::with_capacity(raw.len());
    let mut original = IndexMap::new();
    for r in raw {
        let n = r.replace('\\', "/");
        names.push(n.clone());
        original.entry(n).or_insert_with(|| r.clone());
    }
    (names, original)
}

/// Before anything is made of the (normalized) names.
fn validate_depth(entry_names: &[String]) -> Result<()> {
    if entry_names.iter().any(|n| n.bytes().filter(|b| *b == b'/').count() > MAX_FOLDER_DEPTH) {
        return Err(Error::msg(format!("Archive rejected: folders nested more than {MAX_FOLDER_DEPTH} deep")));
    }
    Ok(())
}

pub fn validate_archive_limits(sizes: &[u64]) -> Result<()> {
    if sizes.len() > MAX_ENTRY_COUNT {
        return Err(Error::msg(format!(
            "Archive rejected: {} entries exceeds the {} entry limit (possible decompression bomb)",
            sizes.len(),
            MAX_ENTRY_COUNT
        )));
    }
    validate_archive_size(sizes.iter().fold(0, |sum: u64, s| sum.saturating_add(*s)), MAX_TOTAL_UNCOMPRESSED_BYTES)
}

fn validate_archive_size(total: u64, limit: u64) -> Result<()> {
    if total > limit {
        return Err(Error::msg(format!(
            "Archive rejected: uncompressed size exceeds the {limit} byte limit (possible decompression bomb)"
        )));
    }
    Ok(())
}

/// `mod.pak` → `mod (2).pak` → ... when taken.
pub fn resolve_collision_free_path(dest: &str) -> Result<String> {
    if !Path::new(dest).exists() {
        return Ok(dest.to_string());
    }
    let dir = np::dirname(dest);
    let ext = np::extname(dest);
    let base = np::basename_without(dest, &ext);
    for i in 2..10000 {
        let candidate = np::join2(&dir, &format!("{base} ({i}){ext}"));
        if !Path::new(&candidate).exists() {
            return Ok(candidate);
        }
    }
    Err(Error::msg(format!("Could not find a non-colliding destination for {dest}")))
}

/// Reject any symlink / junction in an extracted tree (deleting it first).
pub fn assert_no_symlinks(dir: &str) -> Result<()> {
    let scandir_failed = |e| fs_op_error(e, "scandir", Some(dir), None);
    for entry in fs::read_dir(dir).map_err(scandir_failed)? {
        let entry = entry.map_err(scandir_failed)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let full = np::join2(dir, &name);
        let meta = fs::symlink_metadata(&full).map_err(|e| fs_op_error(e, "lstat", Some(&full), None))?;
        if meta.file_type().is_symlink() || is_reparse_point(&meta) {
            let _ = fs::remove_file(&full).or_else(|_| fs::remove_dir(&full));
            return Err(Error::msg(format!("Blocked symlink entry in archive: {name}")));
        }
        if meta.is_dir() {
            assert_no_symlinks(&full)?;
        }
    }
    Ok(())
}

#[cfg(windows)]
fn is_reparse_point(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & 0x400 != 0
}
#[cfg(not(windows))]
fn is_reparse_point(_meta: &fs::Metadata) -> bool {
    false
}

// ---------------------------------------------------------------------------
// Analysis
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveType {
    Hybrid,
    Ue4ssMod,
    GameStructure,
    PakOnly,
    Complex,
}

impl ArchiveType {
    pub fn as_str(self) -> &'static str {
        match self {
            ArchiveType::Hybrid => "hybrid",
            ArchiveType::Ue4ssMod => "ue4ss-mod",
            ArchiveType::GameStructure => "game-structure",
            ArchiveType::PakOnly => "pak-only",
            ArchiveType::Complex => "complex",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ue4ssModDir {
    pub name: String,
    /// Archive-relative; '' = the archive root.
    pub dir: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ArchiveAnalysis {
    pub kind: ArchiveType,
    /// Set for hybrid / ue4ss-mod.
    pub has_game_structure: Option<bool>,
    pub pak_files: Vec<String>,
    pub lua_files: Vec<String>,
    pub dll_files: Vec<String>,
    pub mods: Vec<LocalModRef>,
    pub ue4ss_mod_dirs: Vec<Ue4ssModDir>,
    pub readme_files: Vec<String>,
    pub bundled_ue4ss_entries: Vec<String>,
    /// Added by an analyze-only read.
    pub entry_names: Option<Vec<String>>,
}

impl ArchiveAnalysis {
    /// Packed the way the game folder is laid out, so its files say where they go.
    pub fn game_layout(&self) -> bool {
        self.kind == ArchiveType::GameStructure || self.has_game_structure == Some(true)
    }

    /// Is there anything in it an install could put somewhere: a mod, UE4SS,
    /// or files in the game's own layout?
    pub fn installable(&self) -> bool {
        !self.mods.is_empty() || !self.bundled_ue4ss_entries.is_empty() || self.game_layout()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveFormat {
    Zip,
    Rar,
    SevenZ,
    Unknown,
}

const UE4SS_PROXY_DLLS: [&str; 4] = ["dwmapi.dll", "xinput1_3.dll", "d3d11.dll", "dsound.dll"];
const UE4SS_LOADER_DLLS: [&str; 5] = ["ue4ss.dll", "dwmapi.dll", "xinput1_3.dll", "d3d11.dll", "dsound.dll"];
const UE4SS_FLAT_CORE_FILES: [&str; 6] =
    ["ue4ss.dll", "ue4ss-settings.ini", "ue4ss.pdb", "license", "license.txt", "ue4ss.log"];

fn ue4ss_default_mods() -> HashSet<String> {
    crate::constants::BUILTIN_MODS.iter().map(|n| n.to_lowercase()).collect()
}

fn posix_dir(p: &str) -> String {
    let d = np::posix_dirname(p);
    if d == "." {
        String::new()
    } else {
        d
    }
}

static LEADING_DOT_SLASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:\./)+").unwrap());

/// Entry name without leading "./" segments.
pub fn canon_entry(p: &str) -> String {
    LEADING_DOT_SLASH.replace(p, "").into_owned()
}

static GAME_LAYOUT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^HumanitZ/(Content|Binaries)/").unwrap());

/// Where a pak-family file of an archive lands when paks are installed into
/// `paks_path` (~mods, or the Paks folder itself): right there, whatever
/// folders the archive keeps it in. A pak from a LogicMods folder goes to
/// Paks/LogicMods instead: UE4SS runs Blueprint mods from there only.
pub fn pak_landing(paks_path: &str, entry: &str) -> String {
    const LOGIC_MODS: &str = "LogicMods";
    let name = np::basename(entry);
    let mut folders: Vec<&str> = entry.split(['/', '\\']).collect();
    folders.pop();
    if !folders.iter().any(|f| f.eq_ignore_ascii_case(LOGIC_MODS)) {
        return np::join2(paks_path, &name);
    }
    let in_mods = np::basename(paks_path).eq_ignore_ascii_case("~mods");
    let paks = if in_mods { np::dirname(paks_path) } else { paks_path.to_string() };
    crate::pjoin!(paks, LOGIC_MODS, name)
}

fn belongs_to_bundled_ue4ss(entry: &str, core_dir: &str, defaults: &HashSet<String>) -> bool {
    let e = entry.to_lowercase();
    let core = core_dir.to_lowercase();
    let subfolder_layout = np::posix_basename(&core) == "ue4ss";
    let proxy_dir = if subfolder_layout { posix_dir(&core) } else { core.clone() };
    if UE4SS_PROXY_DLLS.contains(&np::posix_basename(&e).as_str()) && posix_dir(&e) == proxy_dir {
        return true;
    }
    let prefix = if core.is_empty() { String::new() } else { format!("{core}/") };
    if !e.starts_with(&prefix) {
        return false;
    }
    let rest: Vec<&str> = e[prefix.len()..].split('/').collect();
    if rest[0] == "mods" {
        if rest.len() == 2 {
            return true;
        }
        return rest.get(1).is_some_and(|m| defaults.contains(*m));
    }
    if subfolder_layout {
        return true;
    }
    if rest.len() == 1 {
        UE4SS_FLAT_CORE_FILES.contains(&rest[0])
    } else {
        rest[0] == "ue4ss_sdk_backends"
    }
}

/// Files of a UE4SS bundled beside the archive's mod.
pub fn find_bundled_ue4ss_entries(entry_names: &[String]) -> Vec<String> {
    let core_dirs: Vec<String> = entry_names
        .iter()
        .map(|n| canon_entry(n))
        .filter(|n| np::posix_basename(n).to_lowercase() == "ue4ss.dll")
        .map(|n| posix_dir(&n))
        .collect();
    if core_dirs.is_empty() {
        return Vec::new();
    }
    let defaults = ue4ss_default_mods();
    entry_names
        .iter()
        .filter(|n| !n.ends_with('/') && core_dirs.iter().any(|c| belongs_to_bundled_ue4ss(&canon_entry(n), c, &defaults)))
        .cloned()
        .collect()
}

fn is_safe_mod_name(name: &str) -> bool {
    assert_safe_segment("modName", name).is_ok()
}

static DOWNLOAD_COPY_SUFFIX_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*\([0-9]+\)$").unwrap());
static NEXUS_FILE_SUFFIX_RES: LazyLock<[Regex; 2]> = LazyLock::new(|| {
    [
        Regex::new(r"(?i)-[0-9]+(?:-v?[0-9][A-Za-z0-9_]*)*-[0-9]{9,}$").unwrap(),
        Regex::new(r"-[0-9]+(?:-[A-Za-z0-9_.]*)*-[0-9]{9,}$").unwrap(),
    ]
});
static TRAILING_DOTS_SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[. ]+$").unwrap());

/// The mod name for an archive whose root is the mod folder: the file name
/// without extension and without what browsers / Nexus add to it.
pub fn archive_mod_name(archive_path: &str) -> String {
    let trim = |s: &str| TRAILING_DOTS_SPACES.replace(s, "").into_owned();
    let ext = np::extname(archive_path);
    let mut name = trim(&np::basename_without(archive_path, &ext));
    let strip = |re: &Regex, name: &mut String| {
        let stripped = trim(&re.replace(name, ""));
        if !stripped.is_empty() && is_safe_mod_name(&stripped) {
            *name = stripped;
        }
    };
    strip(&DOWNLOAD_COPY_SUFFIX_RE, &mut name);
    if let Some(re) = NEXUS_FILE_SUFFIX_RES.iter().find(|re| re.is_match(&name)) {
        strip(re, &mut name);
    }
    name
}

#[derive(Default)]
struct EntryDir {
    name: String,
    path: String,
    files: IndexSet<String>,
    dirs: IndexMap<String, EntryDir>,
}

fn build_entry_tree(entry_names: &[String]) -> EntryDir {
    let mut root = EntryDir::default();
    for entry in entry_names {
        let mut parts: Vec<&str> = entry.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
        if parts.contains(&"..") {
            continue;
        }
        let file = if entry.ends_with('/') { None } else { parts.pop() };
        let mut node = &mut root;
        for part in parts {
            let key = part.to_lowercase();
            let path = if node.path.is_empty() { part.to_string() } else { format!("{}/{}", node.path, part) };
            node = node
                .dirs
                .entry(key)
                .or_insert_with(|| EntryDir { name: part.to_string(), path, ..Default::default() });
        }
        if let Some(f) = file {
            node.files.insert(f.to_lowercase());
        }
    }
    root
}

const NON_MOD_DIR_NAMES: [&str; 4] = ["win64", "ue4ss", "scripts", "dlls"];

fn has_ue4ss_entry_point(dir: &EntryDir) -> bool {
    dir.files.contains("main.lua")
        || dir.dirs.get("scripts").is_some_and(|d| d.files.contains("main.lua"))
        || dir.dirs.get("dlls").is_some_and(|d| d.files.contains("main.dll"))
}

pub fn find_ue4ss_mod_dirs(entry_names: &[String], root_name: Option<&str>) -> Vec<Ue4ssModDir> {
    let root = build_entry_tree(entry_names);
    let mut found = Vec::new();
    if has_ue4ss_entry_point(&root) {
        if let Some(n) = root_name {
            if is_safe_mod_name(n) {
                found.push(Ue4ssModDir { name: n.to_string(), dir: String::new() });
            }
        }
        return found;
    }
    fn walk(dir: &EntryDir, found: &mut Vec<Ue4ssModDir>) {
        for child in dir.dirs.values() {
            let has_mod_dll = !NON_MOD_DIR_NAMES.contains(&child.name.to_lowercase().as_str())
                && child.files.iter().any(|f| f.ends_with(".dll") && !UE4SS_LOADER_DLLS.contains(&f.as_str()));
            if has_ue4ss_entry_point(child) || has_mod_dll {
                if is_safe_mod_name(&child.name) {
                    found.push(Ue4ssModDir { name: child.name.clone(), dir: child.path.clone() });
                }
            } else {
                walk(child, found);
            }
        }
    }
    walk(&root, &mut found);
    found
}

static PAK_EXT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.(pak|ucas|utoc)$").unwrap());
static LUA_EXT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.lua$").unwrap());
static DLL_EXT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.dll$").unwrap());
static MODS_SUBDIR_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)/mods/[^/]+/").unwrap());
static SCRIPTS_MAIN_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)Scripts/main\.lua$").unwrap());
static CPP_ENTRY_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(^|/)dlls/main\.dll$").unwrap());
static P_SUFFIX_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"_P$").unwrap());

/// Decide what an archive holds and how it installs.
pub fn analyze_archive_structure(entry_names: &[String], archive_name: Option<&str>) -> ArchiveAnalysis {
    let bundled = find_bundled_ue4ss_entries(entry_names);
    let bundled_set: HashSet<&String> = bundled.iter().collect();
    let own: Vec<String> = if bundled_set.is_empty() {
        entry_names.to_vec()
    } else {
        entry_names.iter().filter(|n| !bundled_set.contains(n)).cloned().collect()
    };
    let pak_files: Vec<String> = own.iter().filter(|n| PAK_EXT_RE.is_match(n)).cloned().collect();
    let lua_files: Vec<String> = own.iter().filter(|n| LUA_EXT_RE.is_match(n)).cloned().collect();
    let dll_files: Vec<String> = own
        .iter()
        .filter(|n| {
            let c = canon_entry(n);
            DLL_EXT_RE.is_match(n)
                && !UE4SS_LOADER_DLLS.contains(&np::basename(n).to_lowercase().as_str())
                && !(GAME_LAYOUT.is_match(&c) && !MODS_SUBDIR_RE.is_match(&c))
        })
        .cloned()
        .collect();
    let has_enabled_txt = own.iter().any(|n| np::basename(n).to_lowercase() == "enabled.txt");
    let has_scripts_main = own.iter().any(|n| SCRIPTS_MAIN_RE.is_match(&n.replace('\\', "/")));
    let has_main_lua = own.iter().any(|n| np::basename(n) == "main.lua");
    let has_cpp_entry = dll_files.iter().any(|n| CPP_ENTRY_RE.is_match(&canon_entry(n)));
    let mod_dlls: HashSet<&String> = dll_files.iter().collect();
    let for_dirs: Vec<String> =
        own.iter().filter(|n| !DLL_EXT_RE.is_match(n) || mod_dlls.contains(n)).cloned().collect();
    let mut ue4ss_mod_dirs = find_ue4ss_mod_dirs(&for_dirs, archive_name);
    let is_ue4ss_mod = (!lua_files.is_empty() && has_enabled_txt)
        || has_scripts_main
        || (has_main_lua && !lua_files.is_empty())
        || has_cpp_entry
        || (pak_files.is_empty() && (!ue4ss_mod_dirs.is_empty() || (!dll_files.is_empty() && lua_files.is_empty())));
    if !is_ue4ss_mod {
        // A folder with some DLL beside a pak: the pak is the mod.
        ue4ss_mod_dirs.clear();
    }

    const README_NAMES: [&str; 5] = ["readme.md", "readme.txt", "readme", "description.txt", "info.txt"];
    let readme_files: Vec<String> = own
        .iter()
        .filter(|n| README_NAMES.contains(&np::basename(n).to_lowercase().as_str()))
        .cloned()
        .collect();

    let mut mods: Vec<LocalModRef> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut add_mod = |name: String, mod_type: ModType, mods: &mut Vec<LocalModRef>| {
        let key = format!("{}:{}", mod_type.as_str(), name.to_lowercase());
        if seen.insert(key) {
            mods.push(LocalModRef { name, mod_type });
        }
    };
    for p in &pak_files {
        let base = PAK_EXT_RE.replace(&np::basename(p), "").into_owned();
        let name = P_SUFFIX_RE.replace(&base, "").into_owned();
        add_mod(name, ModType::Pak, &mut mods);
    }
    for d in &ue4ss_mod_dirs {
        add_mod(d.name.clone(), ModType::Ue4ss, &mut mods);
    }

    let mut parents: HashSet<String> = HashSet::new();
    for n in entry_names {
        let c = canon_entry(n);
        let parts: Vec<&str> = c.split('/').collect();
        for i in 1..parts.len() {
            parents.insert(parts[..i].join("/").to_lowercase());
        }
    }
    let is_file_entry = |n: &String| !n.ends_with('/') && !parents.contains(&canon_entry(n).to_lowercase());
    let judged: &[String] = if mods.is_empty() { entry_names } else { &own };
    let has_game_structure = judged.iter().any(|n| is_file_entry(n) && GAME_LAYOUT.is_match(&canon_entry(n)));

    let base = |kind: ArchiveType, hgs: Option<bool>| ArchiveAnalysis {
        kind,
        has_game_structure: hgs,
        pak_files: pak_files.clone(),
        lua_files: lua_files.clone(),
        dll_files: dll_files.clone(),
        mods: mods.clone(),
        ue4ss_mod_dirs: ue4ss_mod_dirs.clone(),
        readme_files: readme_files.clone(),
        bundled_ue4ss_entries: bundled.clone(),
        entry_names: None,
    };
    if is_ue4ss_mod && !pak_files.is_empty() {
        return base(ArchiveType::Hybrid, Some(has_game_structure));
    }
    if is_ue4ss_mod {
        return base(ArchiveType::Ue4ssMod, Some(has_game_structure));
    }
    if has_game_structure {
        return base(ArchiveType::GameStructure, None);
    }
    // Whatever else lies beside the paks is nothing the game or UE4SS loads.
    if !pak_files.is_empty() {
        return base(ArchiveType::PakOnly, None);
    }
    base(ArchiveType::Complex, None)
}

/// The real format from magic bytes (a download's extension can't be trusted).
pub fn detect_archive_format(file_path: &str) -> ArchiveFormat {
    let mut buf = [0u8; 8];
    let read = match fs::File::open(file_path) {
        Ok(mut f) => {
            let mut n = 0;
            while n < 8 {
                match f.read(&mut buf[n..]) {
                    Ok(0) => break,
                    Ok(k) => n += k,
                    Err(_) => return ArchiveFormat::Unknown,
                }
            }
            n
        }
        Err(_) => return ArchiveFormat::Unknown,
    };
    if read >= 4 && buf[0] == 0x50 && buf[1] == 0x4b {
        let pair = ((buf[2] as u16) << 8) | buf[3] as u16;
        if pair == 0x0304 || pair == 0x0506 || pair == 0x0708 {
            return ArchiveFormat::Zip;
        }
    }
    if read >= 7 && &buf[..6] == b"Rar!\x1a\x07" && (buf[6] == 0x00 || (read >= 8 && buf[6] == 0x01 && buf[7] == 0x00)) {
        return ArchiveFormat::Rar;
    }
    if read >= 6 && buf[..6] == [0x37, 0x7a, 0xbc, 0xaf, 0x27, 0x1c] {
        return ArchiveFormat::SevenZ;
    }
    ArchiveFormat::Unknown
}

// ---------------------------------------------------------------------------
// ZIP
// ---------------------------------------------------------------------------

// A zip is listed from its central directory the way 1.x's node-stream-zip
// listed it (Zip::open), and that list is what is analyzed, checked and
// extracted. The zip crate only decompresses: one entry at a time, through a
// central directory written for that entry (crate_directory). Over the
// file's own directory the crate would name entries differently, keep a
// different list, and refuse some archives 1.x opened.

const LOCAL_HEADER_SIG: u32 = 0x0403_4b50;
const CENTRAL_HEADER_SIG: u32 = 0x0201_4b50;
const END_SIG: u32 = 0x0605_4b50;
const END64_LOCATOR_SIG: u32 = 0x0706_4b50;
const END64_SIG: u32 = 0x0606_4b50;
/// Version 4.5 (the ZIP64 one), on MS-DOS.
const ZIP64_VERSION: u16 = 45;

/// One entry of a zip, as its central directory lists it.
struct ZipEntryInfo {
    raw_name: String,
    size: u64,
    compressed_size: u64,
    crc: u32,
    is_dir: bool,
    encrypted: bool,
    method: u16,
    /// Where its local header starts.
    offset: u64,
}

/// A zip opened for reading.
struct Zip {
    file: Arc<fs::File>,
    len: u64,
    entries: Vec<ZipEntryInfo>,
}

fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn le64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(std::array::from_fn(|i| b[at + i]))
}

/// Fills `buf` from `r` as far as `r` goes; returns how much it filled. A
/// failed read of the zip reads as Node's fs.read did for node-stream-zip
/// (`EIO: i/o error, read`).
fn fill(mut r: impl Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(fs_op_error(e, "read", None, None)),
        }
    }
    Ok(n)
}

/// Fills `buf` from `file` at `pos`, as far as the file goes.
fn read_at(mut file: &fs::File, pos: u64, buf: &mut [u8]) -> std::io::Result<usize> {
    file.seek(SeekFrom::Start(pos)).map_err(|e| fs_op_error(e, "read", None, None))?;
    fill(file, buf)
}

/// Where in `file` the last `sig` that lies wholly in `from..to` starts,
/// searched for back from `to` a window at a time.
fn find_last(file: &fs::File, sig: u32, from: u64, to: u64) -> std::io::Result<Option<u64>> {
    let sig = sig.to_le_bytes();
    let mut window = vec![0u8; 64 * 1024];
    let mut end = to;
    while end >= from.saturating_add(4) {
        let start = end.saturating_sub(window.len() as u64).max(from);
        let buf = &mut window[..(end - start) as usize];
        let filled = read_at(file, start, buf)?;
        if let Some(i) = buf[..filled].windows(4).rposition(|w| w == sig) {
            return Ok(Some(start + i as u64));
        }
        if start == from {
            break;
        }
        // The next window overlaps this one by 3 bytes, for a signature
        // that starts in one and ends in the other.
        end = start + 3;
    }
    Ok(None)
}

/// Takes from ZIP64 extra fields (0x0001) the `values` (size, compressed
/// size, local header offset) that a central directory header marks
/// 0xFFFFFFFF, each marked one in turn, as node-stream-zip took them.
fn read_zip64_values(extra: &[u8], values: &mut [u64; 3]) {
    let mut at = 0;
    while at + 4 <= extra.len() {
        let len = usize::from(le16(extra, at + 2));
        if le16(extra, at) == 0x0001 {
            let field = &extra[at + 4..extra.len().min(at + 4 + len)];
            let mut read = 0;
            for value in values.iter_mut() {
                if *value == u64::from(u32::MAX) && read + 8 <= field.len() {
                    *value = le64(field, read);
                    read += 8;
                }
            }
        }
        at += 4 + len;
    }
}

impl Zip {
    /// Opens the zip at `path` and lists it as node-stream-zip listed it
    /// for 1.x: from the central directory that the last end record within
    /// the file's last 22 + 65535 bytes (an end record and the longest
    /// comment) names, through the ZIP64 end records when it defers to
    /// them; each entry with its sizes and local header offset
    /// (from a ZIP64 extra field where its header marks them 0xFFFFFFFF),
    /// and its name read as UTF-8 whatever its UTF-8 flag says, U+FFFD where
    /// it is not UTF-8 (macOS and many other zip tools store UTF-8 names
    /// without the flag). No other extra field is read, so an Info-ZIP
    /// Unicode Path field names nothing, and no local header is read.
    /// node-stream-zip kept its entries by name: of two whose names read
    /// alike, the later one stays, in the earlier one's place. A zip it
    /// could not read fails with its message, except in a few odd cases that
    /// follow. node-stream-zip searched for the end record, then the ZIP64
    /// end record, back from the file's end a window at a time (1 KiB, then
    /// 2, 4, 8 KiB and so on), and no window after the first reached the
    /// last byte its search was to check: the first byte of that range, and
    /// the very offset the ZIP64 locator gives, where a well-formed zip has
    /// its ZIP64 end record. So it found that record only in the first
    /// window it read near the file's end (1 KiB, or as large as the end
    /// record's search had grown), and it failed most well-formed ZIP64
    /// zips with a comment longer than about 900 bytes, which this opens.
    /// It searched for that record back from near the file's end, taking a
    /// signature after the locator (in the zip comment) for it; this
    /// searches back from the locator. Past the directory's first window
    /// (1 KiB to 128 KiB, by file size) node-stream-zip slid that window
    /// along and checked headers against all of it, stale bytes included;
    /// this reads on as one stream, so an entry too long for the window
    /// lists here, and a directory broken further on can fail here with
    /// `Entries read error` where 1.x said `Invalid entry header` or listed
    /// it. An end record that defers to ZIP64 records and lies 20 bytes or
    /// less past the start of the last window node-stream-zip read for it
    /// (at byte 20 of a 2000-byte file, say) is read here as any other
    /// (`Invalid zip64 central directory locator` with no locator right
    /// before it). node-stream-zip looked for the locator only in the 20
    /// bytes before that window, with a read as long as its search's last
    /// step: where that read would have started before the file's start,
    /// Node threw a RangeError (as it did where its first read for a ZIP64
    /// end record would have, in a ZIP64 zip of a few KiB whose end record
    /// lies more than 1 KiB before its end), and elsewhere, finding no
    /// locator there, it said `Bad archive`.
    fn open(path: &str) -> Result<Zip> {
        // A file that won't open fails as node-stream-zip's fs.open did,
        // naming it (`ENOENT: no such file or directory, open '<path>'`).
        let file = fs::File::open(path).map_err(|e| {
            // Windows won't open a folder as a file (access denied).
            // node-stream-zip opened it and, libuv giving a folder a size
            // of 0, found nothing to read, as in an empty file.
            if e.kind() == std::io::ErrorKind::PermissionDenied && Path::new(path).is_dir() {
                return Error::msg("Archive read error");
            }
            Error::from(fs_op_error(e, "open", Some(path), None))
        })?;
        let len = file.metadata().map_err(|e| fs_op_error(e, "fstat", None, None))?.len();
        if len == 0 {
            // node-stream-zip's first read found nothing to read.
            return Err(Error::msg("Archive read error"));
        }
        // Nothing is read past the end.
        let read = |pos: u64, buf: &mut [u8]| if pos < len { read_at(&file, pos, buf) } else { Ok(0) };

        let tail_start = len - len.min(22 + 0xffff);
        let mut tail = vec![0u8; (len - tail_start) as usize];
        let filled = read(tail_start, &mut tail)?;
        tail.truncate(filled);
        let Some(end) = (0..tail.len().saturating_sub(3)).rev().find(|&i| le32(&tail, i) == END_SIG) else {
            return Err(Error::msg("Bad archive"));
        };
        let Some(record) = tail.get(end..end + 22) else {
            return Err(Error::msg("Invalid central directory"));
        };
        let mut count = u64::from(le16(record, 8));
        let mut start = u64::from(le32(record, 16));
        if (le16(record, 8) == u16::MAX && le16(record, 10) == u16::MAX)
            || le32(record, 12) == u32::MAX
            || le32(record, 16) == u32::MAX
        {
            let end_at = tail_start + end as u64;
            let mut locator = [0u8; 20];
            if end_at < 20 || read(end_at - 20, &mut locator)? < 20 || le32(&locator, 0) != END64_LOCATOR_SIG {
                return Err(Error::msg("Invalid zip64 central directory locator"));
            }
            // node-stream-zip searched back for the ZIP64 end record toward
            // where the locator points, so a locator pointing short of the
            // record still found it. The search here starts at the locator,
            // not at the file's end, so a signature in the zip comment is
            // not taken for the record.
            let Some(record_at) = find_last(&file, END64_SIG, le64(&locator, 8), end_at - 20)? else {
                return Err(Error::msg("Bad archive"));
            };
            let mut record64 = [0u8; 56];
            if read(record_at, &mut record64)? < record64.len() {
                return Err(Error::msg("Invalid central directory"));
            }
            count = le64(&record64, 24);
            start = le64(&record64, 48);
        }

        // node-stream-zip read a first window of the directory, from `start`
        // to the file's end or less, before it looked at the count: past the
        // end Node's fs.read refused the window's negative length, at the end
        // it read nothing. The first header had to fit in that window, which
        // held 46 bytes whenever the file had that many left.
        if start > len {
            return Err(Error::msg("The argument 'buffer' is empty and cannot be written. Received <Buffer >"));
        }
        if start == len {
            return Err(Error::msg("Entries read error"));
        }
        let mut by_name: IndexMap<String, ZipEntryInfo> = IndexMap::new();
        if count > 0 {
            if len - start < 46 {
                return Err(Error::msg("Invalid entry header"));
            }
            let mut directory = BufReader::with_capacity(64 * 1024, &file);
            directory.seek(SeekFrom::Start(start)).map_err(|e| fs_op_error(e, "read", None, None))?;
            let mut header = [0u8; 46];
            for _ in 0..count {
                if fill(&mut directory, &mut header)? < header.len() {
                    return Err(Error::msg("Entries read error"));
                }
                if le32(&header, 0) != CENTRAL_HEADER_SIG {
                    return Err(Error::msg("Invalid entry header"));
                }
                let name_len = usize::from(le16(&header, 28));
                let extra_end = name_len + usize::from(le16(&header, 30));
                let mut fields = vec![0u8; extra_end + usize::from(le16(&header, 32))];
                if fill(&mut directory, &mut fields)? < fields.len() {
                    return Err(Error::msg("Entries read error"));
                }
                let name = &fields[..name_len];
                let mut values =
                    [u64::from(le32(&header, 24)), u64::from(le32(&header, 20)), u64::from(le32(&header, 42))];
                read_zip64_values(&fields[name_len..extra_end], &mut values);
                let [size, compressed_size, offset] = values;
                let raw_name = String::from_utf8_lossy(name).into_owned();
                let info = ZipEntryInfo {
                    raw_name: raw_name.clone(),
                    size,
                    compressed_size,
                    crc: le32(&header, 16),
                    is_dir: matches!(name.last(), Some(b'/' | b'\\')),
                    encrypted: le16(&header, 8) & 1 != 0,
                    method: le16(&header, 10),
                    offset,
                };
                by_name.insert(raw_name, info);
            }
        }
        Ok(Zip { file: Arc::new(file), len, entries: by_name.into_values().collect() })
    }

    fn raw_names(&self) -> Vec<String> {
        self.entries.iter().map(|i| i.raw_name.clone()).collect()
    }

    /// validate_archive_limits over the sizes the central directory
    /// declares, as 1.x summed them.
    fn validate_limits(&self) -> Result<()> {
        validate_archive_limits(&self.entries.iter().map(|i| i.size).collect::<Vec<_>>())
    }

    /// The zip crate over this one entry, to read its data, once the entry
    /// passes what 1.x checked before reading one, in its order: that it is
    /// not encrypted, that its method is one this build decompresses, and
    /// that a local header starts where the directory says (1.x read zeros
    /// past the file's end).
    fn entry_archive(&self, info: &ZipEntryInfo) -> Result<zip::ZipArchive<ZipView>> {
        let name = &info.raw_name;
        if info.encrypted {
            return Err(Error::msg(format!("Entry encrypted: {name}")));
        }
        if !crate_reads(info.method) {
            return Err(Error::msg(format!("Unknown compression method: {}", info.method)));
        }
        let mut signature = [0u8; 4];
        if info.offset < self.len {
            read_at(&self.file, info.offset, &mut signature)?;
        }
        if u32::from_le_bytes(signature) != LOCAL_HEADER_SIG {
            return Err(Error::msg(format!("Invalid local header: {name}")));
        }
        let directory = crate_directory(info, self.len);
        Ok(zip::ZipArchive::new(ZipView { file: Arc::clone(&self.file), len: self.len, directory, pos: 0 })?)
    }
}

/// Whether `method` is one the zip crate decompresses here (its deflate,
/// deflate64 and bzip2 features): 1.x's Stored (0) and Deflate (8), and
/// Deflate64 (9) and BZip2 (12). LZMA (14) is left out, as in 1.x: the
/// crate reads an LZMA entry's data as an .lzma file (properties, then the
/// unpacked size), not in the zip layout that 7-Zip and other tools write
/// (APPNOTE 5.8.8: version and properties size, then the properties, no
/// unpacked size), so it fails on every real LZMA entry.
fn crate_reads(method: u16) -> bool {
    matches!(method, 0 | 8 | 9 | 12)
}

/// A central directory of `info` alone, to sit right after the file's last
/// byte (`at`), for the zip crate to read the entry through. It holds what
/// Zip::open read of the entry, every size and offset in ZIP64 records, and
/// no other extra field: none of those the crate checks as it reads a
/// directory and refuses the whole archive over (Unicode Path and Comment
/// fields whose CRC does not match their name or comment, extended
/// timestamps whose flags and length disagree, NTFS times in another
/// layout, AES fields), which 1.x never read. Sitting past every byte of
/// the file, it has no local header start after it, which the crate refuses
/// too. The name is a placeholder: the crate finds the data through the
/// local header.
fn crate_directory(info: &ZipEntryInfo, at: u64) -> Vec<u8> {
    const NAME: &[u8] = b"entry";
    let mut out = Vec::with_capacity(46 + NAME.len() + 28 + 98);
    out.extend_from_slice(&CENTRAL_HEADER_SIG.to_le_bytes());
    out.extend_from_slice(&ZIP64_VERSION.to_le_bytes()); // made by
    out.extend_from_slice(&ZIP64_VERSION.to_le_bytes()); // needed to extract
    out.extend_from_slice(&0u16.to_le_bytes()); // flags
    out.extend_from_slice(&info.method.to_le_bytes());
    out.extend_from_slice(&[0; 4]); // time, date
    out.extend_from_slice(&info.crc.to_le_bytes());
    out.extend_from_slice(&[0xff; 8]); // compressed size, size: in the ZIP64 field
    out.extend_from_slice(&(NAME.len() as u16).to_le_bytes());
    out.extend_from_slice(&28u16.to_le_bytes()); // extra field length
    out.extend_from_slice(&[0; 10]); // comment length, disk, internal and external attributes
    out.extend_from_slice(&[0xff; 4]); // local header offset: in the ZIP64 field
    out.extend_from_slice(NAME);
    out.extend_from_slice(&0x0001u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    for value in [info.size, info.compressed_size, info.offset] {
        out.extend_from_slice(&value.to_le_bytes());
    }
    let len = out.len() as u64;
    put_end_records(&mut out, 1, len, at);
    out
}

/// Appends the end records of a central directory of `entries` entries,
/// `len` bytes long at `at`, which `out` ends with: the ZIP64 end record,
/// its locator, and an end record that defers every value to the ZIP64 one.
fn put_end_records(out: &mut Vec<u8>, entries: u64, len: u64, at: u64) {
    out.extend_from_slice(&END64_SIG.to_le_bytes());
    out.extend_from_slice(&44u64.to_le_bytes()); // size of the rest of the record
    out.extend_from_slice(&ZIP64_VERSION.to_le_bytes()); // made by
    out.extend_from_slice(&ZIP64_VERSION.to_le_bytes()); // needed to extract
    out.extend_from_slice(&[0; 8]); // this disk, the directory's disk
    out.extend_from_slice(&entries.to_le_bytes()); // on this disk
    out.extend_from_slice(&entries.to_le_bytes());
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&at.to_le_bytes());
    out.extend_from_slice(&END64_LOCATOR_SIG.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // the ZIP64 end record's disk
    out.extend_from_slice(&(at + len).to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes()); // disks
    out.extend_from_slice(&END_SIG.to_le_bytes());
    out.extend_from_slice(&[0; 4]); // this disk, the directory's disk
    out.extend_from_slice(&[0xff; 12]); // entries on this disk, entries, directory size, offset
    out.extend_from_slice(&[0; 2]); // comment length
}

/// What the zip crate reads an entry through: the zip file's bytes, then a
/// central directory of that entry (crate_directory). A failed read of the
/// file reads as Node's fs.read did for 1.x (`EIO: i/o error, read`).
struct ZipView {
    file: Arc<fs::File>,
    len: u64,
    directory: Vec<u8>,
    pos: u64,
}

impl Read for ZipView {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = if self.pos < self.len {
            let left = usize::try_from(self.len - self.pos).unwrap_or(usize::MAX).min(buf.len());
            let mut file = &*self.file;
            let failed = |e| fs_op_error(e, "read", None, None);
            file.seek(SeekFrom::Start(self.pos)).map_err(failed)?;
            file.read(&mut buf[..left]).map_err(failed)?
        } else {
            let at = (self.pos - self.len).min(self.directory.len() as u64) as usize;
            let n = buf.len().min(self.directory.len() - at);
            buf[..n].copy_from_slice(&self.directory[at..at + n]);
            n
        };
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for ZipView {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let pos = match to {
            SeekFrom::Start(pos) => Some(pos),
            SeekFrom::End(by) => (self.len + self.directory.len() as u64).checked_add_signed(by),
            SeekFrom::Current(by) => self.pos.checked_add_signed(by),
        };
        self.pos = pos.ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
        Ok(self.pos)
    }
}

/// Write one entry to `target`, checking the produced bytes against the
/// central-directory size and CRC; the partial file is removed on failure.
/// Messages name the entry as stored, as 1.x's did.
fn extract_zip_entry_to(zip: &Zip, info: &ZipEntryInfo, target: &str) -> Result<()> {
    let name = &info.raw_name;
    let mut archive = zip.entry_archive(info)?;
    let run = |archive: &mut zip::ZipArchive<ZipView>| -> Result<()> {
        let mut entry = archive.by_index(0)?;
        let mut out = fsx::open_write(target, false)?;
        let mut hasher = crc32fast::Hasher::new();
        let mut written: u64 = 0;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = match entry.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) => {
                    let m = e.to_string();
                    if m.to_lowercase().contains("checksum") {
                        return Err(Error::msg(format!("Archive entry is corrupt (size/CRC mismatch): {name}")));
                    }
                    return Err(e.into());
                }
            };
            written += n as u64;
            if written > info.size {
                return Err(Error::msg(format!(
                    "Archive rejected: {name} expands past its declared size (possible decompression bomb)"
                )));
            }
            hasher.update(&buf[..n]);
            out.write_all(&buf[..n]).map_err(|e| fs_op_error(e, "write", None, None))?;
        }
        if written != info.size || hasher.finalize() != info.crc {
            return Err(Error::msg(format!("Archive entry is corrupt (size/CRC mismatch): {name}")));
        }
        Ok(())
    };
    let r = run(&mut archive);
    if r.is_err() {
        let _ = fs::remove_file(target);
    }
    r
}

/// Every entry of `zip` under `dest_dir`, `names[i]` being the normalized
/// name of the i-th.
fn extract_zip_entries(zip: &Zip, names: &[String], dest_dir: &str) -> Result<()> {
    for (info, name) in zip.entries.iter().zip(names) {
        let target = np::join2(dest_dir, name);
        if info.is_dir {
            fsx::mkdir_p(&target)?;
            continue;
        }
        fsx::mkdir_p(&np::dirname(&target))?;
        extract_zip_entry_to(zip, info, &target)?;
    }
    Ok(())
}

/// At most `max_bytes` of the file entry with this normalized name.
pub fn read_zip_entry_head(zip_path: &str, entry_name: &str, max_bytes: usize) -> Result<Option<Vec<u8>>> {
    let zip = Zip::open(zip_path)?;
    let Some(info) = zip.entries.iter().find(|i| !i.is_dir && i.raw_name.replace('\\', "/") == entry_name) else {
        return Ok(None);
    };
    let mut archive = zip.entry_archive(info)?;
    let entry = archive.by_index(0)?;
    let mut out = Vec::new();
    entry.take(max_bytes as u64).read_to_end(&mut out)?;
    Ok(Some(out))
}

/// List (and with `dest_dir`, extract) a zip. A pak-only archive puts only its
/// paks, flattened and collision-free, into `dest_dir` (see [`pak_landing`]).
pub fn extract_zip(zip_path: &str, dest_dir: Option<&str>) -> Result<ArchiveAnalysis> {
    let zip = Zip::open(zip_path)?;
    let (names, original) = build_entry_name_map(&zip.raw_names());
    validate_depth(&names)?;
    let mut analysis = analyze_archive_structure(&names, Some(&archive_mod_name(zip_path)));
    let Some(dest_dir) = dest_dir else {
        analysis.entry_names = Some(names);
        return Ok(analysis);
    };
    validate_entries(&names, dest_dir)?;
    zip.validate_limits()?;
    fsx::mkdir_p(dest_dir)?;
    if analysis.kind == ArchiveType::PakOnly {
        for pak in &analysis.pak_files {
            let raw_name = original.get(pak).cloned().unwrap_or_else(|| pak.clone());
            let Some(info) = zip.entries.iter().find(|i| i.raw_name == raw_name) else {
                continue;
            };
            let target = resolve_collision_free_path(&pak_landing(dest_dir, pak))?;
            fsx::mkdir_p(&np::dirname(&target))?;
            extract_zip_entry_to(&zip, info, &target)?;
        }
    } else {
        extract_zip_entries(&zip, &names, dest_dir)?;
    }
    Ok(analysis)
}

/// Everything in the zip under `dest_dir`, as stored.
pub fn extract_zip_raw(zip_path: &str, dest_dir: &str) -> Result<bool> {
    let zip = Zip::open(zip_path)?;
    let (names, _) = build_entry_name_map(&zip.raw_names());
    validate_depth(&names)?;
    validate_entries(&names, dest_dir)?;
    zip.validate_limits()?;
    fsx::mkdir_p(dest_dir)?;
    extract_zip_entries(&zip, &names, dest_dir)?;
    Ok(true)
}

/// Copy `src` into `dest_dir`; returns the copy's path.
pub fn copy_file(src: &str, dest_dir: &str) -> Result<String> {
    fsx::mkdir_p(dest_dir)?;
    let dest = np::join2(dest_dir, &np::basename(src));
    fs::copy(src, &dest).map_err(|e| fs_op_error(e, "copyfile", Some(src), Some(&dest)))?;
    Ok(dest)
}

// ---------------------------------------------------------------------------
// RAR
// ---------------------------------------------------------------------------

/// Leave an extracted file as 1.x's unrar left it: that one ran as
/// WebAssembly and wrote each file through Node, so every file came out
/// plain and dated the moment it was written. UnRAR proper puts back the
/// attributes and time the archive recorded, and a read-only, hidden or
/// system file in the game folder makes the next update of the mod fail
/// to overwrite it. Best effort: the file itself is complete either way.
fn make_plain_file(path: &str) {
    #[cfg(windows)]
    {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            FileBasicInfo, SetFileInformationByHandle, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL,
            FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_SYSTEM, FILE_BASIC_INFO, FILE_READ_ATTRIBUTES,
            FILE_WRITE_ATTRIBUTES,
        };
        const NOT_PLAIN: u32 = FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM;
        // Attribute access alone, which a read-only file grants too.
        let access = FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES;
        let Ok(file) = fs::OpenOptions::new().access_mode(access).open(path) else {
            return;
        };
        let attrs = file.metadata().map(|m| m.file_attributes()).unwrap_or(0);
        if attrs & NOT_PLAIN != 0 {
            let kept = attrs & !NOT_PLAIN;
            // Times left at zero stay as they are. The other attributes go
            // back as read, as std's File::set_permissions passes them.
            let info = FILE_BASIC_INFO {
                CreationTime: 0,
                LastAccessTime: 0,
                LastWriteTime: 0,
                ChangeTime: 0,
                FileAttributes: if kept == 0 { FILE_ATTRIBUTE_NORMAL } else { kept },
            };
            unsafe {
                SetFileInformationByHandle(
                    file.as_raw_handle(),
                    FileBasicInfo,
                    &info as *const FILE_BASIC_INFO as *const core::ffi::c_void,
                    std::mem::size_of::<FILE_BASIC_INFO>() as u32,
                )
            };
        }
        let _ = file.set_modified(std::time::SystemTime::now());
    }
    #[cfg(not(windows))]
    let _ = path;
}

/// Extracts each file entry (raw names) to the path `target_for` picks under
/// `root`, up to `limit` bytes on disk.
fn rar_extract(rar_path: &str, root: &str, limit: u64, mut target_for: impl FnMut(&str) -> Option<String>) -> Result<()> {
    let mut archive = rar::Archive::for_extracting(rar_path)?;
    let mut written: u64 = 0;
    while let Some(entry) = archive.next_entry()? {
        let target = if entry.is_dir { None } else { target_for(&entry.name) };
        let Some(target) = target else {
            archive.skip()?;
            continue;
        };
        fsx::mkdir_p(&np::dirname(&target))?;
        archive.extract_to(&target, root)?;
        let meta = fs::symlink_metadata(&target).ok();
        if meta.as_ref().is_some_and(|m| m.file_type().is_symlink() || is_reparse_point(m)) {
            let _ = fs::remove_file(&target).or_else(|_| fs::remove_dir(&target));
            return Err(Error::msg(format!("Blocked symlink entry in archive: {}", entry.name)));
        }
        written = written.saturating_add(meta.map_or(0, |m| m.len()));
        validate_archive_size(written, limit)?;
        make_plain_file(&target);
    }
    Ok(())
}

/// `name` as a zip's entry of that name ends up on disk: Windows drops the
/// dots and spaces at the end of its parts. UnRAR would keep them, with a
/// `\\?\` path into a folder that isn't there.
fn without_end_dots(name: &str) -> String {
    let part = |p: &str| match p.trim_end_matches(['.', ' ']) {
        "" => p.to_string(),
        kept => kept.to_string(),
    };
    name.split('/').map(part).collect::<Vec<_>>().join("/")
}

pub fn extract_rar(rar_path: &str, dest_dir: Option<&str>) -> Result<ArchiveAnalysis> {
    let list = rar::list(rar_path)?;
    // RAR lists folders without a trailing slash; analysis tells them apart
    // by what sits under them, like the TS did.
    let (names, _) = build_entry_name_map(&list.iter().map(|e| e.name.clone()).collect::<Vec<_>>());
    validate_depth(&names)?;
    let mut analysis = analyze_archive_structure(&names, Some(&archive_mod_name(rar_path)));
    let Some(dest_dir) = dest_dir else {
        analysis.entry_names = Some(names);
        return Ok(analysis);
    };
    validate_entries(&names, dest_dir)?;
    validate_archive_limits(&list.iter().map(|e| e.size).collect::<Vec<_>>())?;
    fsx::mkdir_p(dest_dir)?;
    if analysis.kind == ArchiveType::PakOnly {
        // Beside the paks already there only once all of them are out whole.
        let temp = np::join2(dest_dir, &format!("_hzmm_rar_temp_{}_{}", now_ms(), rand_suffix()));
        let r = (|| -> Result<()> {
            let mut out = Vec::new();
            rar_extract(rar_path, &temp, MAX_TOTAL_UNCOMPRESSED_BYTES, |raw| {
                let name = raw.replace('\\', "/");
                analysis.pak_files.contains(&name).then(|| {
                    let name = without_end_dots(&name);
                    let path = np::join2(&temp, &name);
                    out.push((path.clone(), name));
                    path
                })
            })?;
            for (from, name) in out {
                // A link comes out as nothing.
                if !fsx::exists(&from) {
                    continue;
                }
                let to = resolve_collision_free_path(&pak_landing(dest_dir, &name))?;
                fsx::mkdir_p(&np::dirname(&to))?;
                fs::rename(&from, &to).map_err(|e| fs_op_error(e, "rename", Some(&from), Some(&to)))?;
            }
            Ok(())
        })();
        finally_rm(r, &temp)?;
    } else {
        for (e, n) in list.iter().zip(&names) {
            if e.is_dir {
                fsx::mkdir_p(&np::join2(dest_dir, n))?;
            }
        }
        rar_extract(rar_path, dest_dir, MAX_TOTAL_UNCOMPRESSED_BYTES, |raw| {
            Some(np::join2(dest_dir, &without_end_dots(&raw.replace('\\', "/"))))
        })?;
    }
    Ok(analysis)
}

// ---------------------------------------------------------------------------
// 7z
// ---------------------------------------------------------------------------

fn rand_suffix() -> String {
    use rand::Rng;
    let mut rng = rand::rng();
    (0..6)
        .map(|_| {
            let n: u8 = rng.random_range(0..36);
            if n < 10 {
                (b'0' + n) as char
            } else {
                (b'a' + n - 10) as char
            }
        })
        .collect()
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn merge_move(src: &str, target: &str) -> Result<()> {
    fsx::mkdir_p(target)?;
    let scandir_failed = |e| fs_op_error(e, "scandir", Some(src), None);
    for entry in fs::read_dir(src).map_err(scandir_failed)? {
        let entry = entry.map_err(scandir_failed)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let from = np::join2(src, &name);
        let to = np::join2(target, &name);
        if fs::symlink_metadata(&from).map_err(|e| fs_op_error(e, "lstat", Some(&from), None))?.is_dir() {
            merge_move(&from, &to)?;
        } else {
            fs::rename(&from, &to).map_err(|e| fs_op_error(e, "rename", Some(&from), Some(&to)))?;
        }
    }
    Ok(())
}

/// The paks anywhere under `dir`, `inside` being its path in the archive, to where they land.
fn move_deep_paks(dir: &str, inside: &str, dest_dir: &str) -> Result<()> {
    let scandir_failed = |e| fs_op_error(e, "scandir", Some(dir), None);
    for entry in fs::read_dir(dir).map_err(scandir_failed)? {
        let entry = entry.map_err(scandir_failed)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let full = np::join2(dir, &name);
        let entry = format!("{inside}/{name}");
        if fs::symlink_metadata(&full).map_err(|e| fs_op_error(e, "lstat", Some(&full), None))?.is_dir() {
            move_deep_paks(&full, &entry, dest_dir)?;
        } else if PAK_EXT_RE.is_match(&name) {
            let to = resolve_collision_free_path(&pak_landing(dest_dir, &entry))?;
            fsx::mkdir_p(&np::dirname(&to))?;
            fs::rename(&full, &to).map_err(|e| fs_op_error(e, "rename", Some(&full), Some(&to)))?;
        }
    }
    Ok(())
}

pub fn extract_7z(core: &Core, archive_path: &str, dest_dir: Option<&str>) -> Result<ArchiveAnalysis> {
    let raw = crate::seven_zip::list(core, Path::new(archive_path))?;
    let names: Vec<String> = raw
        .iter()
        .map(|e| {
            let name = e.file.replace('\\', "/");
            if e.attributes.contains('D') && !name.ends_with('/') {
                format!("{name}/")
            } else {
                name
            }
        })
        .collect();
    validate_depth(&names)?;
    let mut analysis = analyze_archive_structure(&names, Some(&archive_mod_name(archive_path)));
    let Some(dest_dir) = dest_dir else {
        analysis.entry_names = Some(names);
        return Ok(analysis);
    };
    validate_entries(&names, dest_dir)?;
    validate_archive_limits(&raw.iter().map(|e| e.size).collect::<Vec<_>>())?;
    fsx::mkdir_p(dest_dir)?;
    // A temp folder that will not go fails the extraction, as 1.x's rmSync
    // did, rather than staying in Paks or ~mods: the install is then rolled
    // back, and a leftover never has its old paks moved in with the new ones.
    if analysis.kind == ArchiveType::PakOnly {
        let temp = np::join2(dest_dir, "_hzmm_7z_temp");
        let r = (|| -> Result<()> {
            fsx::rm_rf(&temp)?;
            crate::seven_zip::extract_full(core, Path::new(archive_path), Path::new(&temp))?;
            assert_no_symlinks(&temp)?;
            move_deep_paks(&temp, "", dest_dir)
        })();
        finally_rm(r, &temp)?;
    } else {
        let temp = np::join2(dest_dir, &format!("_hzmm_7z_extract_{}_{}", now_ms(), rand_suffix()));
        let r = (|| -> Result<()> {
            crate::seven_zip::extract_full(core, Path::new(archive_path), Path::new(&temp))?;
            assert_no_symlinks(&temp)?;
            merge_move(&temp, dest_dir)
        })();
        finally_rm(r, &temp)?;
    }
    Ok(analysis)
}

/// JS `try {} finally { rmSync(dir) }`: a cleanup that fails wins.
pub(crate) fn finally_rm<T>(r: Result<T>, dir: &str) -> Result<T> {
    match fsx::rm_rf(dir) {
        Err(e) => Err(e.into()),
        Ok(()) => r,
    }
}

// ---------------------------------------------------------------------------
// Downloads
// ---------------------------------------------------------------------------

pub const DOWNLOAD_MAX_ATTEMPTS: u32 = 3;
#[cfg(not(test))]
const DOWNLOAD_RETRY_BASE_DELAY: Duration = Duration::from_millis(2000);
#[cfg(test)]
const DOWNLOAD_RETRY_BASE_DELAY: Duration = Duration::from_millis(5);

static CONTENT_RANGE_TOTAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/([0-9]+)\s*$").unwrap());

fn download_once(
    core: &Core,
    url: &str,
    dest: &str,
    on_progress: Option<&ProgressFn<'_>>,
    allowed: &[&str],
    resume_from: u64,
) -> std::result::Result<(), DownloadError> {
    let mut headers: net::Headers = vec![("User-Agent".into(), core.user_agent())];
    if resume_from > 0 {
        headers.push(("Range".into(), format!("bytes={resume_from}-")));
    }
    let res = net::open_download(core.net.as_ref(), url, &headers, allowed)?;
    if !(200..300).contains(&res.status) {
        let m = format!("Download failed with HTTP {}", res.status);
        return Err(if res.status >= 500 || res.status == 429 {
            DownloadError::retriable(m)
        } else {
            DownloadError::fatal(m)
        });
    }
    let content_type = net::header(&res.headers, "content-type").unwrap_or("");
    if content_type.contains("text/html") {
        return Err(DownloadError::fatal(
            "URL is a web page, not a direct download link. Please use a direct .zip/.rar/.7z/.pak file URL.",
        ));
    }
    let resumed = res.status == 206 && resume_from > 0;
    let mut downloaded: u64 = if resumed { resume_from } else { 0 };
    let total: u64 = if resumed {
        net::header(&res.headers, "content-range")
            .and_then(|v| CONTENT_RANGE_TOTAL.captures(v))
            .and_then(|c| c[1].parse().ok())
            .unwrap_or(0)
    } else {
        net::header(&res.headers, "content-length")
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0)
    };
    if let Some(p) = on_progress {
        if total == 0 {
            p(-1);
        }
    }
    // A failure on disk is retried as 1.x's write stream was, and reads as
    // Node's error with no "Download failed" before it (`ENOSPC: no space
    // left on device, write`, `EPERM: operation not permitted, open '<dest>'`).
    let disk_fail = |e: std::io::Error| DownloadError::retriable(Error::from(e).message);
    let write_fail = |e: std::io::Error| disk_fail(crate::error::fs_op_error(e, "write", None, None));
    let mut file = fsx::open_write(dest, resumed).map_err(disk_fail)?;
    let mut body = res.body;
    let mut buf = vec![0u8; 64 * 1024];
    let mut last_pct: i32 = -2;
    loop {
        let n = match body.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if net::is_stopped(&e) => return Err(DownloadError::fatal(net::DOWNLOAD_STOPPED)),
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                return Err(DownloadError::retriable(format!(
                    "Download stalled (no data for {}s)",
                    net::DOWNLOAD_IDLE_TIMEOUT.as_secs()
                )))
            }
            Err(e) => return Err(DownloadError::retriable(e.to_string())),
        };
        downloaded += n as u64;
        if downloaded > MAX_DOWNLOAD_BYTES {
            return Err(DownloadError::fatal("Download aborted: exceeds the maximum allowed size"));
        }
        file.write_all(&buf[..n]).map_err(write_fail)?;
        if let Some(p) = on_progress {
            if total > 0 {
                let pct = ((downloaded as f64 / total as f64) * 100.0).round().min(100.0) as i32;
                if pct != last_pct {
                    last_pct = pct;
                    p(pct);
                }
            }
        }
    }
    file.flush().map_err(write_fail)?;
    Ok(())
}

/// Download `url` to `dest`, every redirect hop on `allowed` (exact hosts, or
/// `*.suffix`). Transient failures retry, resuming with Range; on final
/// failure the partial file is removed. A download HZMM stopped (it is
/// quitting, or Windows is ending the session) fails at once, with
/// [`net::DOWNLOAD_STOPPED`]: it is not tried again, and a pause before the
/// next try ends when downloads stop.
pub fn download_file(
    core: &Core,
    url: &str,
    dest: &str,
    on_progress: Option<&ProgressFn<'_>>,
    allowed: &[&str],
) -> Result<String> {
    let _ = fs::remove_file(dest);
    let mut last: Option<DownloadError> = None;
    for attempt in 1..=DOWNLOAD_MAX_ATTEMPTS {
        let resume_from = fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
        match download_once(core, url, dest, on_progress, allowed, resume_from) {
            Ok(()) => return Ok(dest.to_string()),
            Err(e) => {
                let retriable = e.retriable;
                last = Some(e);
                if !retriable || attempt == DOWNLOAD_MAX_ATTEMPTS {
                    break;
                }
                if !pause_before_retry(core, DOWNLOAD_RETRY_BASE_DELAY * attempt) {
                    last = Some(DownloadError::fatal(net::DOWNLOAD_STOPPED));
                    break;
                }
            }
        }
    }
    let _ = fs::remove_file(dest);
    Err(Error::msg(last.map(|e| e.message).unwrap_or_else(|| "Download failed".into())))
}

/// The pause before a download's next try: false, cut short, once downloads
/// are stopped. Quitting and the end of the session wait for the call the
/// download is in, and its next try would fail anyway.
fn pause_before_retry(core: &Core, delay: Duration) -> bool {
    let until = std::time::Instant::now() + delay;
    loop {
        if core.net.downloads_stopped() {
            return false;
        }
        let left = until.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return true;
        }
        std::thread::sleep(left.min(Duration::from_millis(100)));
    }
}

/// Before what a download fetched is put to use (installed, deployed): an
/// error, [`net::DOWNLOAD_STOPPED`], once downloads are stopped. No install
/// starts once HZMM began closing, not even from a download that ended just
/// before: quitting and the end of the session wait only so long for the
/// work under way, and an install cut short there is left half done.
pub fn fail_if_downloads_stopped(core: &Core) -> Result<()> {
    if core.net.downloads_stopped() {
        return Err(Error::msg(net::DOWNLOAD_STOPPED));
    }
    Ok(())
}

/// Archives for the tests here and in mods_install_tests.rs, made the way
/// the TS tests made theirs: zips and RAR 4 files written byte by byte, and
/// .7z files packed by HZMM's own 7za.
#[cfg(test)]
pub(crate) mod test_archives {
    use super::*;

    /// One entry of `raw_zip`. Its data is stored as is, whatever `method` says.
    pub struct RawEntry {
        pub name: Vec<u8>,
        pub data: Vec<u8>,
        /// General-purpose flags (bit 0: encrypted; bit 11: the name is UTF-8).
        pub flags: u16,
        pub method: u16,
        /// The local header's signature is broken.
        pub bad_local_header: bool,
        /// Extra fields, the same in both headers.
        pub extra: Vec<u8>,
        /// The uncompressed size both headers declare, when not the data's.
        pub declared_size: Option<u32>,
        /// The entry's comment, in the central directory.
        pub comment: Vec<u8>,
        /// The local header offset the central directory declares, when
        /// not the real one.
        pub declared_offset: Option<u32>,
        /// The central directory marks the sizes and the local header offset
        /// 0xFFFFFFFF and gives them in a ZIP64 extra field.
        pub zip64: bool,
    }

    impl RawEntry {
        pub fn new(name: impl AsRef<[u8]>, data: &str) -> RawEntry {
            RawEntry {
                name: name.as_ref().to_vec(),
                data: data.as_bytes().to_vec(),
                flags: 0,
                method: 0,
                bad_local_header: false,
                extra: Vec::new(),
                declared_size: None,
                comment: Vec::new(),
                declared_offset: None,
                zip64: false,
            }
        }
    }

    /// An Info-ZIP Unicode Path (0x7075) or Unicode Comment (0x6375) extra
    /// field holding `text`, for an entry whose stored name or comment was
    /// `stored` (the field's CRC ties the two).
    pub fn unicode_field(id: u16, stored: &[u8], text: &[u8]) -> Vec<u8> {
        let mut field = id.to_le_bytes().to_vec();
        field.extend_from_slice(&(5 + text.len() as u16).to_le_bytes());
        field.push(1); // version
        field.extend_from_slice(&crc32fast::hash(stored).to_le_bytes());
        field.extend_from_slice(text);
        field
    }

    /// `zip` (from raw_zip) with ZIP64 end records, its end record deferring
    /// every value to them.
    pub fn zip64_end(mut zip: Vec<u8>) -> Vec<u8> {
        let end = zip.split_off(zip.len() - 22);
        let count = u64::from(u16::from_le_bytes([end[10], end[11]]));
        let len = u64::from(u32::from_le_bytes([end[12], end[13], end[14], end[15]]));
        let at = u64::from(u32::from_le_bytes([end[16], end[17], end[18], end[19]]));
        put_end_records(&mut zip, count, len, at);
        zip
    }

    /// A zip as bugfix-A1-install.test.js's buildZip wrote one: names as
    /// given, no UTF-8 flag unless an entry sets it, nothing fixed up.
    pub fn raw_zip(entries: &[RawEntry]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for e in entries {
            let crc = crc32fast::hash(&e.data).to_le_bytes();
            let packed = e.data.len() as u32;
            let unpacked = e.declared_size.unwrap_or(packed);
            let (len, size) = (packed.to_le_bytes(), unpacked.to_le_bytes());
            let name_len = (e.name.len() as u16).to_le_bytes();
            let extra_len = (e.extra.len() as u16).to_le_bytes();
            let offset = e.declared_offset.unwrap_or(out.len() as u32);
            let sig: u32 = if e.bad_local_header { 0x0403_4b51 } else { 0x0403_4b50 };
            out.extend_from_slice(&sig.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&e.flags.to_le_bytes());
            out.extend_from_slice(&e.method.to_le_bytes());
            out.extend_from_slice(&[0, 0, 0x21, 0]); // time, date
            out.extend_from_slice(&crc);
            out.extend_from_slice(&len);
            out.extend_from_slice(&size);
            out.extend_from_slice(&name_len);
            out.extend_from_slice(&extra_len);
            out.extend_from_slice(&e.name);
            out.extend_from_slice(&e.extra);
            out.extend_from_slice(&e.data);

            let mut extra = e.extra.clone();
            let (len, size, offset) = if e.zip64 {
                extra.extend_from_slice(&0x0001u16.to_le_bytes());
                extra.extend_from_slice(&24u16.to_le_bytes());
                for value in [unpacked, packed, offset] {
                    extra.extend_from_slice(&u64::from(value).to_le_bytes());
                }
                ([0xff; 4], [0xff; 4], [0xff; 4])
            } else {
                (len, size, offset.to_le_bytes())
            };
            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&e.flags.to_le_bytes());
            central.extend_from_slice(&e.method.to_le_bytes());
            central.extend_from_slice(&[0, 0, 0x21, 0]);
            central.extend_from_slice(&crc);
            central.extend_from_slice(&len);
            central.extend_from_slice(&size);
            central.extend_from_slice(&name_len);
            central.extend_from_slice(&(extra.len() as u16).to_le_bytes());
            central.extend_from_slice(&(e.comment.len() as u16).to_le_bytes());
            central.extend_from_slice(&[0; 4]); // disk, internal attributes
            let external: u32 = if e.name.ends_with(b"/") { 0x10 } else { 0 };
            central.extend_from_slice(&external.to_le_bytes());
            central.extend_from_slice(&offset);
            central.extend_from_slice(&e.name);
            central.extend_from_slice(&extra);
            central.extend_from_slice(&e.comment);
        }
        let cd_offset = (out.len() as u32).to_le_bytes();
        let cd_len = (central.len() as u32).to_le_bytes();
        let count = (entries.len() as u16).to_le_bytes();
        out.extend_from_slice(&central);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&[0; 4]); // disk numbers
        out.extend_from_slice(&count);
        out.extend_from_slice(&count);
        out.extend_from_slice(&cd_len);
        out.extend_from_slice(&cd_offset);
        out.extend_from_slice(&[0, 0]); // comment length
        out
    }

    /// A RAR 4 archive of stored files, as bugfix-A1-install.test.js's
    /// buildRar4 wrote one: packed on `host_os` (2 Windows, 3 Unix) from
    /// files with the attributes `attr`, all dated 2025-01-01.
    pub fn rar4(files: &[(&str, &str)], host_os: u8, attr: u32) -> Vec<u8> {
        fn block(out: &mut Vec<u8>, body: &[u8]) {
            out.extend_from_slice(&(crc32fast::hash(body) as u16).to_le_bytes());
            out.extend_from_slice(body);
        }
        let mut out = b"Rar!\x1a\x07\x00".to_vec();
        let mut main = [0u8; 11];
        main[0] = 0x73;
        main[3..5].copy_from_slice(&13u16.to_le_bytes());
        block(&mut out, &main);
        for (name, content) in files {
            let (name, data) = (name.as_bytes(), content.as_bytes());
            let mut head = vec![0u8; 30];
            head[0] = 0x74;
            head[1..3].copy_from_slice(&0x8000u16.to_le_bytes());
            head[3..5].copy_from_slice(&(32 + name.len() as u16).to_le_bytes());
            head[5..9].copy_from_slice(&(data.len() as u32).to_le_bytes());
            head[9..13].copy_from_slice(&(data.len() as u32).to_le_bytes());
            head[13] = host_os;
            head[14..18].copy_from_slice(&crc32fast::hash(data).to_le_bytes());
            head[18..22].copy_from_slice(&0x5a21_0000u32.to_le_bytes());
            head[22] = 20;
            head[23] = 0x30;
            head[24..26].copy_from_slice(&(name.len() as u16).to_le_bytes());
            head[26..30].copy_from_slice(&attr.to_le_bytes());
            head.extend_from_slice(name);
            block(&mut out, &head);
            out.extend_from_slice(data);
        }
        let mut end = [0u8; 5];
        end[0] = 0x7b;
        end[1..3].copy_from_slice(&0x4000u16.to_le_bytes());
        end[3..5].copy_from_slice(&7u16.to_le_bytes());
        block(&mut out, &end);
        out
    }

    /// The same for one file, split into the volumes `name.part1.rar`,
    /// `name.part2.rar`, … of `count`.
    pub fn rar4_volumes(name: &str, content: &str, count: usize) -> Vec<Vec<u8>> {
        fn block(out: &mut Vec<u8>, body: &[u8]) {
            out.extend_from_slice(&(crc32fast::hash(body) as u16).to_le_bytes());
            out.extend_from_slice(body);
        }
        let data = content.as_bytes();
        let part = data.len().div_ceil(count);
        let mut volumes = Vec::new();
        for (i, chunk) in data.chunks(part).enumerate() {
            let (first, last) = (i == 0, (i + 1) * part >= data.len());
            let mut out = b"Rar!\x1a\x07\x00".to_vec();
            let mut main = [0u8; 11];
            main[0] = 0x73;
            // A volume, numbered `.partN`.
            main[1..3].copy_from_slice(&(0x0011u16 | if first { 0x0100 } else { 0 }).to_le_bytes());
            main[3..5].copy_from_slice(&13u16.to_le_bytes());
            block(&mut out, &main);
            let mut head = vec![0u8; 30];
            head[0] = 0x74;
            let split = if first { 0 } else { 1 } | if last { 0 } else { 2 };
            head[1..3].copy_from_slice(&(0x8000u16 | split).to_le_bytes());
            head[3..5].copy_from_slice(&(32 + name.len() as u16).to_le_bytes());
            head[5..9].copy_from_slice(&(chunk.len() as u32).to_le_bytes());
            head[9..13].copy_from_slice(&(data.len() as u32).to_le_bytes());
            head[13] = 2;
            // The last volume has the whole file's.
            head[14..18].copy_from_slice(&crc32fast::hash(if last { data } else { chunk }).to_le_bytes());
            head[18..22].copy_from_slice(&0x5a21_0000u32.to_le_bytes());
            head[22] = 20;
            head[23] = 0x30;
            head[24..26].copy_from_slice(&(name.len() as u16).to_le_bytes());
            head[26..30].copy_from_slice(&0x20u32.to_le_bytes());
            head.extend_from_slice(name.as_bytes());
            block(&mut out, &head);
            out.extend_from_slice(chunk);
            let mut end = [0u8; 5];
            end[0] = 0x7b;
            end[1..3].copy_from_slice(&(0x4000u16 | if last { 0 } else { 1 }).to_le_bytes());
            end[3..5].copy_from_slice(&7u16.to_le_bytes());
            block(&mut out, &end);
            volumes.push(out);
        }
        volumes
    }

    /// Runs HZMM's own 7za in `cwd`, with no window.
    #[cfg(windows)]
    pub fn seven_za(core: &Core, cwd: &str, args: &[&str]) {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = std::process::Command::new(crate::seven_zip::seven_zip_path(core).unwrap())
            .args(args)
            .current_dir(cwd)
            .stdin(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .unwrap();
        assert!(out.status.success(), "7za {args:?}: {}", String::from_utf8_lossy(&out.stdout));
    }

    /// `files` (path, content) packed into `dir\name` by 7za from a folder
    /// holding only them, as archive.test.js packed its .7z files.
    #[cfg(windows)]
    pub fn make_7z(core: &Core, dir: &str, name: &str, files: &[(&str, &str)]) -> String {
        let src = np::join2(dir, &format!("{name}-src"));
        for (rel, content) in files {
            let path = np::join2(&src, rel);
            fs::create_dir_all(np::dirname(&path)).unwrap();
            fs::write(&path, content).unwrap();
        }
        let archive = np::join2(dir, name);
        seven_za(core, &src, &["a", &archive, "."]);
        archive
    }
}

#[cfg(test)]
mod tests {
    use super::test_archives::*;
    use super::*;
    use crate::ctx::testing::test_core;
    use crate::fsx::fault::{self, Op};
    use crate::net::fake::Reply;
    use crate::net::TransportError;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn mod_names_from_archive_file_names() {
        assert_eq!(archive_mod_name("C:\\d\\CoolMod-56-1-0-1700000000.zip"), "CoolMod");
        assert_eq!(archive_mod_name("C:\\d\\CoolMod (1).zip"), "CoolMod");
        assert_eq!(archive_mod_name("C:\\d\\HZ-2077-Mod-56-1-2-1700000000.zip"), "HZ-2077-Mod");
        assert_eq!(archive_mod_name("C:\\d\\Mod-56-beta-1700000000.zip"), "Mod");
        assert_eq!(archive_mod_name("C:\\d\\Plain.7z"), "Plain");
    }

    #[test]
    fn pak_only_hybrid_and_ue4ss() {
        let a = analyze_archive_structure(&names(&["Mod.PAK", "readme.txt"]), Some("x"));
        assert_eq!(a.kind, ArchiveType::PakOnly);
        assert_eq!(a.mods, vec![LocalModRef { name: "Mod".into(), mod_type: ModType::Pak }]);
        assert_eq!(a.readme_files, names(&["readme.txt"]));

        let a = analyze_archive_structure(
            &names(&["MyMod/Scripts/main.lua", "MyMod/enabled.txt", "MyMod_P.pak", "MyMod_P.ucas", "MyMod_P.utoc"]),
            Some("x"),
        );
        assert_eq!(a.kind, ArchiveType::Hybrid);
        assert_eq!(a.has_game_structure, Some(false));
        assert_eq!(
            a.mods,
            vec![
                LocalModRef { name: "MyMod".into(), mod_type: ModType::Pak },
                LocalModRef { name: "MyMod".into(), mod_type: ModType::Ue4ss }
            ]
        );

        let a = analyze_archive_structure(&names(&["Scripts/main.lua"]), Some("RootMod"));
        assert_eq!(a.kind, ArchiveType::Ue4ssMod);
        assert_eq!(a.ue4ss_mod_dirs, vec![Ue4ssModDir { name: "RootMod".into(), dir: "".into() }]);
    }

    #[test]
    fn bundled_ue4ss_is_not_the_mod() {
        let entries = names(&[
            "HumanitZ/Binaries/Win64/dwmapi.dll",
            "HumanitZ/Binaries/Win64/ue4ss/UE4SS.dll",
            "HumanitZ/Binaries/Win64/ue4ss/Mods/mods.txt",
            "HumanitZ/Binaries/Win64/ue4ss/Mods/BPModLoaderMod/Scripts/main.lua",
            "HumanitZ/Binaries/Win64/ue4ss/Mods/Cool/Scripts/main.lua",
        ]);
        let a = analyze_archive_structure(&entries, Some("pack"));
        assert_eq!(a.bundled_ue4ss_entries.len(), 4);
        assert_eq!(a.kind, ArchiveType::Ue4ssMod);
        assert_eq!(a.mods, vec![LocalModRef { name: "Cool".into(), mod_type: ModType::Ue4ss }]);
        assert_eq!(a.has_game_structure, Some(true));
    }

    #[test]
    fn game_structure_and_complex() {
        let a = analyze_archive_structure(&names(&["HumanitZ/Content/Paks/~mods/X_P.pak"]), None);
        assert_eq!(a.kind, ArchiveType::GameStructure);
        let a = analyze_archive_structure(&names(&["tool.exe", "readme.txt"]), None);
        assert_eq!(a.kind, ArchiveType::Complex);
        assert!(!a.installable());
    }

    #[test]
    fn a_pak_stays_a_pak_mod_beside_files_nothing_loads() {
        for stray in ["modmanifest.json", "notes.lua", "helper.dll", "tools/convert.dll"] {
            let a = analyze_archive_structure(&names(&["X.pak", stray]), None);
            assert_eq!(a.kind, ArchiveType::PakOnly, "{stray}");
            assert_eq!(a.mods, vec![LocalModRef { name: "X".into(), mod_type: ModType::Pak }], "{stray}");
        }
        // Without a pak, the folder of a DLL is a mod folder, scripts beside it or not.
        let a = analyze_archive_structure(&names(&["Cool/cool.dll", "Cool/util.lua"]), None);
        assert_eq!(a.kind, ArchiveType::Ue4ssMod);
        assert_eq!(a.ue4ss_mod_dirs, vec![Ue4ssModDir { name: "Cool".into(), dir: "Cool".into() }]);
    }

    #[test]
    fn where_a_pak_lands() {
        let mods = "D:\\g\\HumanitZ\\Content\\Paks\\~mods";
        let paks = "D:\\g\\HumanitZ\\Content\\Paks";
        assert_eq!(pak_landing(mods, "a/b/X_P.pak"), format!("{mods}\\X_P.pak"));
        assert_eq!(pak_landing(mods, "LogicMods.pak"), format!("{mods}\\LogicMods.pak"));
        for entry in ["Content/Paks/LogicMods/X.pak", "logicmods/X.pak", "a/LogicMods/X/X.pak", "/LogicMods/X.pak"] {
            assert_eq!(pak_landing(mods, entry), format!("{paks}\\LogicMods\\X.pak"), "{entry}");
            assert_eq!(pak_landing(paks, entry), format!("{paks}\\LogicMods\\X.pak"), "{entry}");
        }
    }

    #[test]
    fn helper_dll_beside_game_exe_is_no_mod() {
        let a = analyze_archive_structure(
            &names(&["HumanitZ/Binaries/Win64/helper.dll", "HumanitZ/Content/Paks/~mods/X_P.pak"]),
            None,
        );
        assert!(a.dll_files.is_empty());
        assert_eq!(a.kind, ArchiveType::GameStructure);
    }

    #[test]
    fn guards() {
        assert!(validate_entries(&names(&["a/b.txt"]), "C:\\dest").is_ok());
        assert!(validate_entries(&names(&["../x"]), "C:\\dest").is_err());
        assert!(validate_entries(&names(&["C:/Windows/x"]), "C:\\dest").is_err());
        assert!(validate_archive_limits(&vec![0; MAX_ENTRY_COUNT + 1]).is_err());
        assert!(validate_archive_limits(&[MAX_TOTAL_UNCOMPRESSED_BYTES, 1]).is_err());
        let (n, m) = build_entry_name_map(&names(&["a\\b.pak", "a/b.pak"]));
        assert_eq!(n, names(&["a/b.pak", "a/b.pak"]));
        assert_eq!(m.get("a/b.pak").unwrap(), "a\\b.pak");
    }

    #[test]
    fn collision_free_names() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("mod.pak").to_string_lossy().into_owned();
        assert_eq!(resolve_collision_free_path(&p).unwrap(), p);
        fs::write(&p, "x").unwrap();
        assert!(resolve_collision_free_path(&p).unwrap().ends_with("mod (2).pak"));
    }

    fn make_zip(path: &Path, files: &[(&str, &[u8])]) {
        let f = fs::File::create(path).unwrap();
        let mut w = zip::ZipWriter::new(f);
        for (name, data) in files {
            if name.ends_with('/') {
                w.add_directory(name.trim_end_matches('/'), zip::write::SimpleFileOptions::default()).unwrap();
            } else {
                w.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
                w.write_all(data).unwrap();
            }
        }
        w.finish().unwrap();
    }

    #[test]
    fn zip_pak_only_flattens_and_keeps_both() {
        let d = tempfile::tempdir().unwrap();
        let zp = d.path().join("Mods.zip");
        make_zip(&zp, &[("a/X_P.pak", b"one"), ("b/X_P.pak", b"two"), ("readme.txt", b"hi")]);
        let dest = d.path().join("Paks").to_string_lossy().into_owned();
        let a = extract_zip(&zp.to_string_lossy(), Some(&dest)).unwrap();
        assert_eq!(a.kind, ArchiveType::PakOnly);
        assert_eq!(fs::read(np::join2(&dest, "X_P.pak")).unwrap(), b"one");
        assert_eq!(fs::read(np::join2(&dest, "X_P (2).pak")).unwrap(), b"two");
        assert!(!Path::new(&np::join2(&dest, "readme.txt")).exists());
        assert_eq!(detect_archive_format(&zp.to_string_lossy()), ArchiveFormat::Zip);
        let head = read_zip_entry_head(&zp.to_string_lossy(), "readme.txt", 1).unwrap().unwrap();
        assert_eq!(head, b"h");
    }

    #[test]
    fn an_entry_packed_with_bzip2_is_extracted() {
        // 1.x took Stored and Deflate only; the zip crate also reads BZip2.
        let d = tempfile::tempdir().unwrap();
        let zp = d.path().join("Mods.zip");
        let mut w = zip::ZipWriter::new(fs::File::create(&zp).unwrap());
        let bzip2 = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Bzip2);
        w.start_file("X_P.pak", bzip2).unwrap();
        w.write_all(&b"PAK".repeat(1000)).unwrap();
        w.finish().unwrap();
        let dest = d.path().join("Paks").to_string_lossy().into_owned();
        assert_eq!(extract_zip(&zp.to_string_lossy(), Some(&dest)).unwrap().kind, ArchiveType::PakOnly);
        assert_eq!(fs::read(np::join2(&dest, "X_P.pak")).unwrap(), b"PAK".repeat(1000));
    }

    #[test]
    fn folders_nested_too_deep_are_refused() {
        let (_d, root) = temp_root();
        let at_limit = format!("{}main.lua", "a/".repeat(MAX_FOLDER_DEPTH));
        let zip = Path::new(&root).join("ok.zip");
        make_zip(&zip, &[(&at_limit, b"x")]);
        assert_eq!(extract_zip(&zip.to_string_lossy(), None).unwrap().kind, ArchiveType::Ue4ssMod);
        let deep = format!("{}main.lua", "a/".repeat(30_000));
        let zip = Path::new(&root).join("deep.zip");
        make_zip(&zip, &[(&deep, b"x")]);
        let zip = zip.to_string_lossy();
        let dest = np::join2(&root, "out");
        let refused = "Archive rejected: folders nested more than 64 deep";
        assert_eq!(extract_zip(&zip, None).unwrap_err().message, refused);
        assert_eq!(extract_zip(&zip, Some(&dest)).unwrap_err().message, refused);
        assert_eq!(extract_zip_raw(&zip, &dest).unwrap_err().message, refused);
        // 512 folders are as many as a RAR's name can hold.
        let rar = write_file(&root, "deep.rar", &rar4(&[(&format!("{}main.lua", "a/".repeat(400)), "x")], 2, 0x20));
        assert_eq!(extract_rar(&rar, None).unwrap_err().message, refused);
        assert!(!fsx::exists(&dest));
    }

    #[test]
    fn zip_slip_is_blocked_before_writing() {
        let d = tempfile::tempdir().unwrap();
        let zp = d.path().join("evil.zip");
        make_zip(&zp, &[("ok.txt", b"x"), ("../../evil.txt", b"y")]);
        let dest = d.path().join("out").to_string_lossy().into_owned();
        let e = extract_zip_raw(&zp.to_string_lossy(), &dest).unwrap_err();
        assert!(e.message.contains("Blocked path traversal"));
        assert!(!Path::new(&dest).join("ok.txt").exists());
    }

    #[test]
    fn download_resumes_and_reports_progress() {
        let t = test_core();
        let dest = np::join2(&t.root_str(), "f.zip");
        t.net.push(Reply::Broken {
            status: 200,
            headers: vec![("content-length".into(), "10".into())],
            bytes: b"01234".to_vec(),
            timeout: true,
        });
        t.net.push(Reply::with_headers(206, &[("content-range", "bytes 5-9/10")], b"56789".to_vec()));
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let s2 = seen.clone();
        let cb = move |p: i32| s2.lock().unwrap().push(p);
        download_file(&t, "https://github.com/f.zip", &dest, Some(&cb), &["github.com"]).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"0123456789");
        assert_eq!(*seen.lock().unwrap().last().unwrap(), 100);
        let reqs = t.net.seen.lock().unwrap().clone();
        assert!(reqs[1].2.iter().any(|(k, v)| k == "Range" && v == "bytes=5-"));
    }

    #[test]
    fn download_refusals_do_not_retry_and_leave_nothing() {
        let t = test_core();
        let dest = np::join2(&t.root_str(), "f.zip");
        t.net.push(Reply::with_headers(200, &[("content-type", "text/html; charset=utf-8")], b"<html>".to_vec()));
        let e = download_file(&t, "https://github.com/f", &dest, None, &["github.com"]).unwrap_err();
        assert!(e.message.starts_with("URL is a web page"));
        assert_eq!(t.net.urls().len(), 1);
        assert!(!Path::new(&dest).exists());

        t.net.push(Reply::ok(503, ""));
        t.net.push(Reply::Err(TransportError::Other("reset".into())));
        t.net.push(Reply::ok(404, ""));
        let e = download_file(&t, "https://github.com/f", &dest, None, &["github.com"]).unwrap_err();
        assert_eq!(e.message, "Download failed with HTTP 404");
        let e = download_file(&t, "http://github.com/f", &dest, None, &["github.com"]).unwrap_err();
        assert!(e.message.starts_with("Download blocked"));
    }

    #[test]
    fn a_file_that_cannot_be_written_reads_as_node_s_error_after_its_tries() {
        let t = test_core();
        // Where the file can't be made: Node's open error, no "Download
        // failed" before it, tried again as 1.x's write stream was.
        let dest = crate::pjoin!(t.root_str(), "gone", "f.zip");
        for _ in 0..DOWNLOAD_MAX_ATTEMPTS {
            t.net.push(Reply::ok(200, "0123456789"));
        }
        let e = download_file(&t, "https://github.com/f.zip", &dest, None, &["github.com"]).unwrap_err();
        assert_eq!(e.message, format!("ENOENT: no such file or directory, open '{dest}'"));
        assert_eq!(t.net.urls().len(), DOWNLOAD_MAX_ATTEMPTS as usize);
        // A folder where the file would go.
        let folder = np::join2(&t.root_str(), "f.zip");
        fs::create_dir(&folder).unwrap();
        for _ in 0..DOWNLOAD_MAX_ATTEMPTS {
            t.net.push(Reply::ok(200, "0123456789"));
        }
        let e = download_file(&t, "https://github.com/f.zip", &folder, None, &["github.com"]).unwrap_err();
        assert_eq!(e.message, format!("EISDIR: illegal operation on a directory, open '{folder}'"));
        assert!(Path::new(&folder).is_dir());
    }

    #[test]
    fn a_stopped_download_is_not_tried_again_and_leaves_nothing() {
        let t = test_core();
        let dest = np::join2(&t.root_str(), "f.zip");
        let get = || download_file(&t, "https://github.com/f.zip", &dest, None, &["github.com"]);
        let next_replies = |replies: Vec<Reply>| {
            t.net.replies.lock().unwrap().clear();
            replies.into_iter().for_each(|r| t.net.push(r));
        };
        assert!(fail_if_downloads_stopped(&t).is_ok());
        // Stopped before it was sent, then midway through the file.
        next_replies(vec![Reply::Err(TransportError::Stopped), Reply::ok(200, "0123456789")]);
        assert_eq!(get().unwrap_err().message, net::DOWNLOAD_STOPPED);
        assert_eq!(t.net.urls().len(), 1);
        next_replies(vec![Reply::StoppedMidway { bytes: b"01234".to_vec() }, Reply::ok(200, "0123456789")]);
        assert_eq!(get().unwrap_err().message, net::DOWNLOAD_STOPPED);
        assert_eq!(t.net.urls().len(), 2);
        assert!(!Path::new(&dest).exists());
        // The network failing as downloads stop: no pause, no next try.
        t.net.stop_downloads();
        let reset = Reply::Broken { status: 200, headers: vec![], bytes: b"01234".to_vec(), timeout: false };
        next_replies(vec![reset, Reply::ok(200, "0123456789")]);
        assert_eq!(get().unwrap_err().message, net::DOWNLOAD_STOPPED);
        assert_eq!(t.net.urls().len(), 3);
        assert!(!Path::new(&dest).exists());
        // Nor is what a download fetched put to use any more.
        assert_eq!(fail_if_downloads_stopped(&t).unwrap_err().message, net::DOWNLOAD_STOPPED);
    }

    fn temp_root() -> (tempfile::TempDir, String) {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().to_string_lossy().into_owned();
        (d, root)
    }

    fn write_file(dir: &str, name: &str, bytes: &[u8]) -> String {
        let p = np::join2(dir, name);
        fs::write(&p, bytes).unwrap();
        p
    }

    /// Every file under `dir` as 'rel/path' → content.
    fn files_under(dir: &str) -> std::collections::BTreeMap<String, String> {
        let mut out = std::collections::BTreeMap::new();
        for name in fsx::read_dir_names(dir).unwrap() {
            let full = np::join2(dir, &name);
            if fs::metadata(&full).unwrap().is_dir() {
                out.extend(files_under(&full).into_iter().map(|(k, v)| (format!("{name}/{k}"), v)));
            } else {
                out.insert(name, fs::read_to_string(&full).unwrap());
            }
        }
        out
    }

    fn tree_of(files: &[(&str, &str)]) -> std::collections::BTreeMap<String, String> {
        files.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    // --- archive.test.js: detectArchiveFormat ------------------------------

    #[test]
    fn formats_are_told_by_their_bytes_not_their_names() {
        let (_d, dir) = temp_root();
        let format = |name: &str, bytes: &[u8]| detect_archive_format(&write_file(&dir, name, bytes));
        assert_eq!(format("a.bin", &[0x50, 0x4b, 0x03, 0x04, 0x14, 0, 0, 0]), ArchiveFormat::Zip);
        let mut empty_zip = vec![0x50, 0x4b, 0x05, 0x06];
        empty_zip.extend_from_slice(&[0; 18]);
        assert_eq!(format("b.bin", &empty_zip), ArchiveFormat::Zip);
        assert_eq!(format("c.zip", &[0x52, 0x61, 0x72, 0x21, 0x1a, 0x07, 0x00, 0x01]), ArchiveFormat::Rar);
        assert_eq!(format("d.zip", &[0x52, 0x61, 0x72, 0x21, 0x1a, 0x07, 0x01, 0x00]), ArchiveFormat::Rar);
        assert_eq!(format("e.zip", &[0x37, 0x7a, 0xbc, 0xaf, 0x27, 0x1c, 0x00, 0x04]), ArchiveFormat::SevenZ);
        assert_eq!(format("f.zip", b"<html><body>403 Forbidden</body></html>"), ArchiveFormat::Unknown);
        assert_eq!(format("g.zip", b""), ArchiveFormat::Unknown);
        assert_eq!(detect_archive_format(&np::join2(&dir, "does-not-exist.zip")), ArchiveFormat::Unknown);
    }

    // --- Zip names and entries the way node-stream-zip read them -----------

    #[test]
    fn zip_names_are_read_as_utf8_without_the_utf8_flag() {
        // As macOS and many other zip tools write them.
        let (_d, root) = temp_root();
        let zip = write_file(
            &root,
            "cjk.zip",
            &raw_zip(&[
                RawEntry::new("中文模組/", ""),
                RawEntry::new("中文模組/Scripts/main.lua", "print(\"hi\")"),
                RawEntry::new("中文模組/說明.txt", "read me"),
            ]),
        );
        let a = extract_zip(&zip, None).unwrap();
        assert_eq!(
            a.entry_names.clone().unwrap(),
            names(&["中文模組/", "中文模組/Scripts/main.lua", "中文模組/說明.txt"])
        );
        assert_eq!(a.kind, ArchiveType::Ue4ssMod);
        assert_eq!(a.mods, vec![LocalModRef { name: "中文模組".into(), mod_type: ModType::Ue4ss }]);
        assert_eq!(read_zip_entry_head(&zip, "中文模組/說明.txt", 4).unwrap().unwrap(), b"read");
        let dest = np::join2(&root, "out");
        extract_zip_raw(&zip, &dest).unwrap();
        assert_eq!(
            files_under(&dest),
            tree_of(&[("中文模組/Scripts/main.lua", "print(\"hi\")"), ("中文模組/說明.txt", "read me")])
        );
    }

    #[test]
    fn zip_names_that_are_not_utf8_read_as_1x_read_them() {
        // 中中 and 中文 in Big5, without the flag: as UTF-8 both read
        // "����_P.pak", one name, which the later entry keeps, as in 1.x.
        let (_d, root) = temp_root();
        let zip = write_file(
            &root,
            "big5.zip",
            &raw_zip(&[
                RawEntry::new(b"\xa4\xa4\xa4\xa4_P.pak", "one"),
                RawEntry::new(b"\xa4\xa4\xa4\xe5_P.pak", "two"),
            ]),
        );
        let name = "\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}_P.pak";
        assert_eq!(extract_zip(&zip, None).unwrap().entry_names.unwrap(), names(&[name]));
        let dest = np::join2(&root, "Paks");
        let a = extract_zip(&zip, Some(&dest)).unwrap();
        assert_eq!(a.kind, ArchiveType::PakOnly);
        assert_eq!(files_under(&dest), tree_of(&[(name, "two")]));
    }

    #[test]
    fn a_zip_folder_reads_the_same_in_every_entry_under_it() {
        // Big5 names without the flag. The folder's bytes, C2 A1 C2 A2, are
        // also UTF-8 ("¡¢"); 說明 (BB A1 A9 FA) is not, and reads as U+FFFD
        // while the folder before it keeps its UTF-8 reading, as in 1.x.
        let (_d, root) = temp_root();
        let zip = write_file(
            &root,
            "big5.zip",
            &raw_zip(&[
                RawEntry::new(b"\xc2\xa1\xc2\xa2/", ""),
                RawEntry::new(b"\xc2\xa1\xc2\xa2/Scripts/main.lua", "print(\"hi\")"),
                RawEntry::new(b"\xc2\xa1\xc2\xa2/\xbb\xa1\xa9\xfa.txt", "read me"),
            ]),
        );
        let readme = "¡¢/\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}.txt";
        let a = extract_zip(&zip, None).unwrap();
        assert_eq!(a.entry_names.clone().unwrap(), names(&["¡¢/", "¡¢/Scripts/main.lua", readme]));
        assert_eq!(a.kind, ArchiveType::Ue4ssMod);
        assert_eq!(a.mods, vec![LocalModRef { name: "¡¢".into(), mod_type: ModType::Ue4ss }]);
        let dest = np::join2(&root, "Mods");
        extract_zip(&zip, Some(&dest)).unwrap();
        assert_eq!(fsx::read_dir_names(&dest).unwrap(), names(&["¡¢"]));
        assert_eq!(files_under(&dest), tree_of(&[("¡¢/Scripts/main.lua", "print(\"hi\")"), (readme, "read me")]));
    }

    #[test]
    fn a_unicode_path_field_is_not_read() {
        // Info-ZIP and other tools store a name in a legacy code page and add
        // its UTF-8 form in this field: 中文 in Big5 here. 1.x never read the
        // field and showed "����_P.pak".
        let (_d, root) = temp_root();
        let stored = b"\xa4\xa4\xa4\xe5_P.pak";
        let field = unicode_field(0x7075, stored, "中文_P.pak".as_bytes());
        let zip = write_file(&root, "Cool.zip", &raw_zip(&[RawEntry { extra: field, ..RawEntry::new(stored, "PAK") }]));
        let name = "\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}_P.pak";
        assert_eq!(extract_zip(&zip, None).unwrap().entry_names.unwrap(), names(&[name]));
        let paks = np::join2(&root, "Paks");
        assert_eq!(extract_zip(&zip, Some(&paks)).unwrap().kind, ArchiveType::PakOnly);
        assert_eq!(files_under(&paks), tree_of(&[(name, "PAK")]));
    }

    #[test]
    fn entries_whose_names_read_alike_are_one_the_later_in_the_earlier_place() {
        // 中文_P.pak twice, first without the UTF-8 flag (the zip crate reads
        // that name as CP437 and lists three entries), then with it. 1.x kept
        // its entries by name: the second 中文_P.pak, where the first was.
        let (_d, root) = temp_root();
        let zip = write_file(
            &root,
            "Cool.zip",
            &raw_zip(&[
                RawEntry::new("中文_P.pak", "one"),
                RawEntry::new("Other_P.pak", "other"),
                RawEntry { flags: 0x0800, ..RawEntry::new("中文_P.pak", "two") },
            ]),
        );
        assert_eq!(zip::ZipArchive::new(fs::File::open(&zip).unwrap()).unwrap().len(), 3);
        assert_eq!(extract_zip(&zip, None).unwrap().entry_names.unwrap(), names(&["中文_P.pak", "Other_P.pak"]));
        let installed = tree_of(&[("中文_P.pak", "two"), ("Other_P.pak", "other")]);
        let paks = np::join2(&root, "Paks");
        assert_eq!(extract_zip(&zip, Some(&paks)).unwrap().kind, ArchiveType::PakOnly);
        assert_eq!(files_under(&paks), installed);
        let all = np::join2(&root, "all");
        extract_zip_raw(&zip, &all).unwrap();
        assert_eq!(files_under(&all), installed);
        assert_eq!(read_zip_entry_head(&zip, "中文_P.pak", 10).unwrap().unwrap(), b"two");
    }

    #[test]
    fn entries_the_zip_crate_names_alike_are_each_installed() {
        // é stored flagged as UTF-8 (C3 A9) and unflagged as CP437 (82), and
        // a Unicode Path field naming Cool_P.pak "Other_P.pak" beside a real
        // Other_P.pak: two names each in the zip crate, four in 1.x.
        let (_d, root) = temp_root();
        let field = unicode_field(0x7075, b"Cool_P.pak", b"Other_P.pak");
        let renamed = RawEntry { extra: field, ..RawEntry::new("Cool_P.pak", "c") };
        let zip = write_file(
            &root,
            "Cool.zip",
            &raw_zip(&[
                RawEntry { flags: 0x0800, ..RawEntry::new(b"\xc3\xa9_P.pak", "a") },
                RawEntry::new(b"\x82_P.pak", "b"),
                renamed,
                RawEntry::new("Other_P.pak", "d"),
            ]),
        );
        assert_eq!(zip::ZipArchive::new(fs::File::open(&zip).unwrap()).unwrap().len(), 2);
        let all = ["é_P.pak", "\u{FFFD}_P.pak", "Cool_P.pak", "Other_P.pak"];
        assert_eq!(extract_zip(&zip, None).unwrap().entry_names.unwrap(), names(&all));
        let paks = np::join2(&root, "Paks");
        extract_zip(&zip, Some(&paks)).unwrap();
        assert_eq!(files_under(&paks), tree_of(&[(all[0], "a"), (all[1], "b"), (all[2], "c"), (all[3], "d")]));
    }

    #[test]
    fn extra_fields_1x_never_read_refuse_nothing() {
        // Each makes the zip crate refuse the whole archive as it reads the
        // central directory.
        let pak = || RawEntry::new("Cool_P.pak", "PAK");
        let big5 = b"\xbb\xa1\xa9\xfa"; // 說明, as a comment without the UTF-8 flag
        let mut timestamps = vec![0x55, 0x54, 13, 0, 0b011];
        timestamps.extend_from_slice(&[0; 12]);
        let mut ntfs = vec![0x0a, 0, 36, 0, 0, 0, 0, 0, 1, 0, 24, 0];
        ntfs.extend_from_slice(&[0; 24]);
        ntfs.extend_from_slice(&[2, 0, 0, 0]);
        let cases = [
            // A Unicode Path field whose CRC is another name's.
            RawEntry { extra: unicode_field(0x7075, b"Other_P.pak", b"Cool_P.pak"), ..pak() },
            // A Unicode Path field that is not UTF-8.
            RawEntry { extra: unicode_field(0x7075, b"Cool_P.pak", b"\xff_P.pak"), ..pak() },
            // A Unicode Comment field over a comment not stored as UTF-8: the
            // crate checks its CRC against its own reading of the comment.
            RawEntry { comment: big5.to_vec(), extra: unicode_field(0x6375, big5, "說明".as_bytes()), ..pak() },
            // An extended timestamp whose flags give two times, holding three.
            RawEntry { extra: timestamps, ..pak() },
            // NTFS times, then another attribute.
            RawEntry { extra: ntfs, ..pak() },
        ];
        for (i, entry) in cases.into_iter().enumerate() {
            let (_d, root) = temp_root();
            let zip = write_file(&root, "Cool.zip", &raw_zip(&[entry, RawEntry::new("readme.txt", "hi")]));
            assert!(zip::ZipArchive::new(fs::File::open(&zip).unwrap()).is_err(), "case {i}");
            assert_eq!(extract_zip(&zip, None).unwrap().entry_names.unwrap(), names(&["Cool_P.pak", "readme.txt"]));
            let paks = np::join2(&root, "Paks");
            assert_eq!(extract_zip(&zip, Some(&paks)).unwrap().kind, ArchiveType::PakOnly, "case {i}");
            assert_eq!(files_under(&paks), tree_of(&[("Cool_P.pak", "PAK")]), "case {i}");
            assert_eq!(read_zip_entry_head(&zip, "readme.txt", 10).unwrap().unwrap(), b"hi", "case {i}");
        }
    }

    #[test]
    fn an_entry_the_zip_crate_refuses_the_archive_over_fails_only_itself() {
        // An AES-marked entry without its AES field, or with one of another
        // vendor, and an entry whose local header would start past the
        // central directory: 1.x listed each and failed it when read.
        let readme = || RawEntry::new("readme.txt", "hi");
        let mut other_vendor = vec![0x01, 0x99, 7, 0, 2, 0];
        other_vendor.extend_from_slice(b"XY"); // "AE" is the one vendor
        other_vendor.extend_from_slice(&[3, 8, 0]); // AES-256 over Deflate
        let cases = [
            (RawEntry { flags: 1, method: 99, ..readme() }, "Entry encrypted: readme.txt"),
            (RawEntry { flags: 1, method: 99, extra: other_vendor, ..readme() }, "Entry encrypted: readme.txt"),
            (RawEntry { declared_offset: Some(0x7fff_ffff), ..readme() }, "Invalid local header: readme.txt"),
        ];
        for (i, (entry, error)) in cases.into_iter().enumerate() {
            let (_d, root) = temp_root();
            let zip = write_file(&root, "Cool.zip", &raw_zip(&[RawEntry::new("Cool_P.pak", "PAK"), entry]));
            assert!(zip::ZipArchive::new(fs::File::open(&zip).unwrap()).is_err(), "case {i}");
            let paks = np::join2(&root, "Paks");
            assert_eq!(extract_zip(&zip, Some(&paks)).unwrap().kind, ArchiveType::PakOnly, "case {i}");
            assert_eq!(files_under(&paks), tree_of(&[("Cool_P.pak", "PAK")]), "case {i}");
            assert_eq!(read_zip_entry_head(&zip, "readme.txt", 10).unwrap_err().message, error, "case {i}");
        }
    }

    #[test]
    fn zip64_records_are_read() {
        // Sizes and offsets in ZIP64 extra fields and the directory's place
        // in ZIP64 end records, as tools write them for big archives.
        let (_d, root) = temp_root();
        let zip64 = |name: &str, data: &str| RawEntry { zip64: true, ..RawEntry::new(name, data) };
        let bytes = zip64_end(raw_zip(&[zip64("Cool_P.pak", "PAK"), zip64("readme.txt", "hi")]));
        let zip = write_file(&root, "Cool.zip", &bytes);
        assert_eq!(zip::ZipArchive::new(fs::File::open(&zip).unwrap()).unwrap().len(), 2);
        let paks = np::join2(&root, "Paks");
        assert_eq!(extract_zip(&zip, Some(&paks)).unwrap().kind, ArchiveType::PakOnly);
        assert_eq!(files_under(&paks), tree_of(&[("Cool_P.pak", "PAK")]));
        assert_eq!(read_zip_entry_head(&zip, "readme.txt", 10).unwrap().unwrap(), b"hi");
    }

    #[test]
    fn a_zip64_end_record_is_searched_for_back_from_its_locator() {
        // node-stream-zip searched for it back toward where the locator
        // points. What 1.x said of each of these zips was measured with
        // node-stream-zip 1.15.0 on Node 24.13.1.
        let (_d, root) = temp_root();
        let open = |name: &str, zip: &[u8]| extract_zip(&write_file(&root, name, zip), None);
        let pak = "PAK".repeat(100);
        let zip64 = zip64_end(raw_zip(&[RawEntry::new("Cool_P.pak", &pak)]));
        let locator = zip64.len() - 22 - 20;
        let record = le64(&zip64, locator + 8);
        // `zip64` with its locator pointing `by` bytes off the record.
        let pointing = |by: i64| {
            let mut zip = zip64.clone();
            zip[locator + 8..locator + 16].copy_from_slice(&record.checked_add_signed(by).unwrap().to_le_bytes());
            zip
        };
        // Pointing short of it: read, as in 1.x.
        for by in [-7, -100] {
            let a = open(&format!("short-{}.zip", -by), &pointing(by)).unwrap();
            assert_eq!(a.entry_names.unwrap(), names(&["Cool_P.pak"]), "{by}");
        }
        // With a 2500-byte comment the record lies past the first window
        // node-stream-zip read for it, and its wider ones stopped one byte
        // short of where the locator points: 1.x read these only when the
        // locator pointed short of the record (`Bad archive` when right at it).
        for by in [0, -1, -7] {
            let mut zip = pointing(by);
            let at = zip.len() - 2;
            zip[at..].copy_from_slice(&2500u16.to_le_bytes());
            zip.resize(zip.len() + 2500, b'K');
            let a = open(&format!("commented-{}.zip", -by), &zip).unwrap();
            assert_eq!(a.entry_names.unwrap(), names(&["Cool_P.pak"]), "{by}");
        }
        let paks = np::join2(&root, "Paks");
        let short = write_file(&root, "short.zip", &pointing(-7));
        assert_eq!(extract_zip(&short, Some(&paks)).unwrap().kind, ArchiveType::PakOnly);
        assert_eq!(files_under(&paks), tree_of(&[("Cool_P.pak", pak.as_str())]));
        // Past its start, at the locator, past the file's end: none found.
        for by in [5, 56, 1000] {
            assert_eq!(open(&format!("past-{by}.zip"), &pointing(by)).unwrap_err().message, "Bad archive", "{by}");
        }
        // Bytes put before the zip, its offsets left as they were: the
        // record is found, the directory it names is not, as in 1.x.
        let mut prefixed = b"MZ".to_vec();
        prefixed.resize(100, 0);
        prefixed.extend_from_slice(&zip64);
        assert_eq!(open("prefixed.zip", &prefixed).unwrap_err().message, "Invalid entry header");
        // A record signature in the zip comment is not taken for it. 1.x
        // searched from the file's end, read this one and listed nothing.
        let mut commented = zip64.clone();
        let comment: Vec<u8> = b"xxPK\x06\x06".iter().copied().chain([0; 60]).collect();
        let at = commented.len() - 2;
        commented[at..].copy_from_slice(&(comment.len() as u16).to_le_bytes());
        commented.extend_from_slice(&comment);
        assert_eq!(open("commented.zip", &commented).unwrap().entry_names.unwrap(), names(&["Cool_P.pak"]));
        // The signature nearest the locator is the one taken, as in 1.x:
        // here one whose record would run past the file's end. 1.x threw
        // this message from a read callback and never finished.
        let mut near = zip64.clone();
        near[locator - 4..locator].copy_from_slice(&END64_SIG.to_le_bytes());
        assert_eq!(open("near.zip", &near).unwrap_err().message, "Invalid central directory");
    }

    #[test]
    fn a_zip_node_stream_zip_could_not_read_fails_with_its_message() {
        let (_d, root) = temp_root();
        let open = |name: &str, zip: &[u8]| extract_zip(&write_file(&root, name, zip), None);
        let fails = |name: &str, zip: &[u8]| open(name, zip).unwrap_err().message;
        let bytes = raw_zip(&[RawEntry::new("Cool_P.pak", "PAK")]);
        let (len, end) = (bytes.len(), bytes.len() - 22);
        assert_eq!(fails("empty.zip", b""), "Archive read error");
        assert_eq!(fails("cut.zip", &bytes[..end]), "Bad archive");
        // `bytes` with an end record that gives `count` entries from `offset`.
        let directory = |count: u16, offset: usize| {
            let mut zip = bytes.clone();
            zip[end + 8..end + 10].copy_from_slice(&count.to_le_bytes());
            zip[end + 10..end + 12].copy_from_slice(&count.to_le_bytes());
            zip[end + 16..end + 20].copy_from_slice(&(offset as u32).to_le_bytes());
            zip
        };
        let at = le32(&bytes, end + 16) as usize;
        // No header where the directory starts: one byte off, and at the end
        // record, which leaves fewer than a header's 46 bytes.
        assert_eq!(fails("moved.zip", &directory(1, at ^ 1)), "Invalid entry header");
        assert_eq!(fails("at-end-record.zip", &directory(1, end)), "Invalid entry header");
        // At the file's end, whatever the count, and past it.
        assert_eq!(fails("at-file-end.zip", &directory(0, len)), "Entries read error");
        assert_eq!(fails("at-file-end-1.zip", &directory(1, len)), "Entries read error");
        assert_eq!(
            fails("past-file-end.zip", &directory(1, len + 1)),
            "The argument 'buffer' is empty and cannot be written. Received <Buffer >"
        );
        // No entries, from inside the file: nothing to list.
        assert_eq!(open("none.zip", &directory(0, end)).unwrap().entry_names.unwrap(), names(&[]));
        // Through ZIP64 end records too: no entries, at the file's end.
        let mut zip64 = zip64_end(bytes.clone());
        let record = zip64.len() - 22 - 20 - 56;
        zip64[record + 24..record + 40].fill(0);
        let file_end = zip64.len() as u64;
        zip64[record + 48..record + 56].copy_from_slice(&file_end.to_le_bytes());
        assert_eq!(fails("zip64-at-file-end.zip", &zip64), "Entries read error");
    }

    #[cfg(windows)]
    #[test]
    fn a_zip_that_will_not_open_fails_as_node_s_open_did() {
        let (_d, root) = temp_root();
        // Gone before it was read.
        let missing = np::join2(&root, "Cool.zip");
        let gone = format!("ENOENT: no such file or directory, open '{missing}'");
        let e = extract_zip(&missing, None).unwrap_err();
        assert_eq!((e.code, e.message.as_str()), (Some("ENOENT"), gone.as_str()));
        assert_eq!(read_zip_entry_head(&missing, "readme.txt", 10).unwrap_err().message, gone);
        assert_eq!(extract_zip_raw(&missing, &np::join2(&root, "all")).unwrap_err().message, gone);
        // Held open by a program that shares it with no one: 1.x said this
        // too, run as administrator or not.
        let zip = write_file(&root, "Held.zip", &raw_zip(&[RawEntry::new("Cool_P.pak", "PAK")]));
        let held = {
            use std::os::windows::fs::OpenOptionsExt;
            fs::OpenOptions::new().read(true).share_mode(0).open(&zip).unwrap()
        };
        let e = extract_zip(&zip, None).unwrap_err();
        assert_eq!((e.code, e.message), (Some("EBUSY"), format!("EBUSY: resource busy or locked, open '{zip}'")));
        drop(held);
        assert_eq!(extract_zip(&zip, None).unwrap().kind, ArchiveType::PakOnly);
        // A folder, which node-stream-zip opened and found nothing in.
        let folder = np::join2(&root, "Folder.zip");
        fs::create_dir(&folder).unwrap();
        assert_eq!(extract_zip(&folder, None).unwrap_err().message, "Archive read error");
    }

    #[cfg(windows)]
    #[test]
    fn a_zip_read_that_fails_names_the_call_as_node_s_read_did() {
        struct Failing;
        impl Read for Failing {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                // A data error (CRC) the disk reported.
                Err(std::io::Error::from_raw_os_error(23))
            }
        }
        let e = Error::from(fill(Failing, &mut [0; 4]).unwrap_err());
        assert_eq!((e.code, e.message.as_str()), (Some("EIO"), "EIO: i/o error, read"));
        // The same failure where the zip crate read it (an entry's local
        // header or data, through ZipView).
        let e = Error::from(zip::result::ZipError::Io(fill(Failing, &mut [0; 4]).unwrap_err()));
        assert_eq!((e.code, e.message.as_str()), (Some("EIO"), "EIO: i/o error, read"));
        // What the crate itself finds wrong is still a bad archive.
        let short = std::io::Error::from(std::io::ErrorKind::UnexpectedEof);
        assert_eq!(Error::from(zip::result::ZipError::Io(short)).message, "Bad archive: i/o error");
    }

    #[cfg(windows)]
    #[test]
    fn a_read_that_fails_in_the_zip_crate_names_the_call_as_node_s_read_did() {
        // Reads of the zip file made through the zip crate, failing for real:
        // a range that another handle holds locked can't be read
        // (ERROR_LOCK_VIOLATION, libuv's EBUSY). 1.x's fs.read said
        // `EBUSY: resource busy or locked, read` for the stored zip's two
        // locked ranges below, reading the readme and extracting
        // (node-stream-zip 1.15.0 on Node 24.13.1).
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{LockFileEx, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY};
        use windows_sys::Win32::System::IO::OVERLAPPED;
        // A handle holding `len` bytes of `path` from `at` locked, until dropped.
        let locked = |path: &str, at: u32, len: u32| {
            let file = fs::File::open(path).unwrap();
            let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
            overlapped.Anonymous.Anonymous.Offset = at;
            let flags = LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY;
            assert_ne!(unsafe { LockFileEx(file.as_raw_handle(), flags, 0, len, 0, &mut overlapped) }, 0);
            file
        };
        let (_d, root) = temp_root();
        // The pak's local header and the start of its data lie before the
        // file's last 22 + 65535 bytes, all that listing reads but the
        // directory.
        let pak = "PAK".repeat(40_000);
        let zip = write_file(
            &root,
            "Cool.zip",
            &raw_zip(&[RawEntry::new("Cool_P.pak", &pak), RawEntry::new("readme.txt", "hi")]),
        );
        let paks = np::join2(&root, "Paks");
        let busy = (Some("EBUSY"), "EBUSY: resource busy or locked, read".to_string());
        // The local header past its signature, which HZMM checks itself:
        // the crate reads the header (ZipArchive::by_index).
        let held = locked(&zip, 4, 26);
        let e = read_zip_entry_head(&zip, "Cool_P.pak", 10).unwrap_err();
        assert_eq!((e.code, e.message), busy);
        let e = extract_zip(&zip, Some(&paks)).unwrap_err();
        assert_eq!((e.code, e.message), busy);
        drop(held);
        // The data, stored.
        let held = locked(&zip, 1000, 10);
        let e = read_zip_entry_head(&zip, "Cool_P.pak", 10).unwrap_err();
        assert_eq!((e.code, e.message), busy);
        let e = extract_zip(&zip, Some(&paks)).unwrap_err();
        assert_eq!((e.code, e.message), busy);
        assert!(files_under(&paks).is_empty());
        drop(held);
        // The data, deflated: read through the crate's decompressor. Bytes
        // that don't compress keep it long enough.
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let noise: Vec<u8> = (0..120_000)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state as u8
            })
            .collect();
        let deflated = np::join2(&root, "Deflated.zip");
        make_zip(Path::new(&deflated), &[("Noise_P.pak", &noise[..])]);
        assert_eq!(Zip::open(&deflated).unwrap().entries[0].method, 8);
        let held = locked(&deflated, 1000, 10);
        let e = read_zip_entry_head(&deflated, "Noise_P.pak", 10).unwrap_err();
        assert_eq!((e.code, e.message), busy);
        let e = extract_zip(&deflated, Some(&paks)).unwrap_err();
        assert_eq!((e.code, e.message), busy);
        assert!(files_under(&paks).is_empty());
        drop(held);
        assert_eq!(read_zip_entry_head(&deflated, "Noise_P.pak", 10).unwrap().unwrap(), noise[..10]);
        assert_eq!(extract_zip(&zip, Some(&paks)).unwrap().kind, ArchiveType::PakOnly);
        assert_eq!(files_under(&paks), tree_of(&[("Cool_P.pak", pak.as_str())]));
    }

    #[cfg(windows)]
    #[test]
    fn what_cannot_be_written_out_fails_as_node_s_calls_did() {
        let (_d, root) = temp_root();
        let zip = write_file(&root, "Cool.zip", &raw_zip(&[RawEntry::new("Cool/Scripts/main.lua", "x")]));
        // A file where a folder of the entry's path goes.
        let dest = np::join2(&root, "out");
        fs::create_dir_all(&dest).unwrap();
        fs::write(np::join2(&dest, "Cool"), "file").unwrap();
        let e = extract_zip_raw(&zip, &dest).unwrap_err();
        let scripts = crate::pjoin!(&dest, "Cool", "Scripts");
        assert_eq!((e.code, e.message), (Some("ENOTDIR"), format!("ENOTDIR: not a directory, mkdir '{scripts}'")));
        // A folder where the entry's file goes, left as it was.
        let dest = np::join2(&root, "out2");
        let main = crate::pjoin!(&dest, "Cool", "Scripts", "main.lua");
        fs::create_dir_all(&main).unwrap();
        let e = extract_zip_raw(&zip, &dest).unwrap_err();
        assert_eq!(e.message, format!("EISDIR: illegal operation on a directory, open '{main}'"));
        assert!(Path::new(&main).is_dir());
        // A pak gone before it was copied.
        let gone = np::join2(&root, "Gone_P.pak");
        let e = copy_file(&gone, &dest).unwrap_err();
        let copy = np::join2(&dest, "Gone_P.pak");
        assert_eq!(e.message, format!("ENOENT: no such file or directory, copyfile '{gone}' -> '{copy}'"));
        // A tree to check that is not there.
        let missing = np::join2(&root, "missing");
        let e = assert_no_symlinks(&missing).unwrap_err();
        assert_eq!(e.message, format!("ENOENT: no such file or directory, scandir '{missing}'"));
    }

    #[test]
    fn end_records_are_found_anywhere_in_the_file_s_last_22_plus_65535_bytes() {
        // Zips 1.x could not open. In a file over 1 KiB node-stream-zip never
        // checked the first byte of the range it searched for the end record,
        // and it found a ZIP64 end record at the very offset its locator
        // gives only in the first window it read near the file's end, from
        // 1 KiB. It said `Bad archive` for each of these except the one with
        // a 990-byte comment, where it threw
        // `Invalid zip64 central directory locator` from a read callback and
        // never finished.
        let (_d, root) = temp_root();
        // `zip` with a comment of `len` bytes.
        let commented = |mut zip: Vec<u8>, len: u16| {
            let at = zip.len() - 2;
            zip[at..].copy_from_slice(&len.to_le_bytes());
            zip.resize(zip.len() + usize::from(len), b'K');
            zip
        };
        let pak = "PAK".repeat(1000);
        let zip64 = zip64_end(raw_zip(&[RawEntry { zip64: true, ..RawEntry::new("Cool_P.pak", &pak) }]));
        let cases = [
            commented(zip64.clone(), 927),
            commented(zip64.clone(), 990),
            commented(zip64.clone(), 2500),
            commented(zip64, u16::MAX),
            commented(raw_zip(&[RawEntry::new("Cool_P.pak", &pak)]), u16::MAX),
        ];
        for (i, bytes) in cases.into_iter().enumerate() {
            let zip = write_file(&root, &format!("{i}.zip"), &bytes);
            let paks = np::join2(&root, &format!("Paks{i}"));
            assert_eq!(extract_zip(&zip, Some(&paks)).unwrap().kind, ArchiveType::PakOnly, "case {i}");
            assert_eq!(files_under(&paks), tree_of(&[("Cool_P.pak", pak.as_str())]), "case {i}");
        }
        // No entries, the end record at the file's first byte.
        let empty = write_file(&root, "empty.zip", &commented(raw_zip(&[]), 2000));
        assert_eq!(extract_zip(&empty, None).unwrap().entry_names.unwrap(), names(&[]));
        // An end record that defers to ZIP64 records and lies 20 bytes or
        // less past the start of the last window node-stream-zip read for it,
        // zeros before it. 1.x threw Node's RangeError for a read before the
        // file's start,
        // `The value of "position" is out of range. It must be >= -1 && <= 9007199254740991. Received -<n>`:
        // -22 for a bare end record, -2047 at bytes 20 and 21 of a 2000-byte
        // file, -1120 at byte 930 of a 4000-byte one (its second window
        // starts at byte 928), -61092 one byte into the range of a
        // 70000-byte one, where its last window starts. At byte 98981 of a
        // 100000-byte file, its first window starting 5 bytes before, it said
        // `Bad archive`.
        let fails = |name: &str, zip: &[u8]| extract_zip(&write_file(&root, name, zip), None).unwrap_err().message;
        let mut bare = raw_zip(&[]);
        bare[8..12].fill(0xff);
        assert_eq!(fails("bare.zip", &bare), "Invalid zip64 central directory locator");
        // `len` bytes, the end record at `at`, and right before it a locator
        // pointing at the file's start when `locator`.
        let deferring = |len: usize, at: usize, locator: bool| {
            let mut zip = vec![0; len];
            let mut end = raw_zip(&[]);
            end[8..20].fill(0xff);
            end[20..].copy_from_slice(&((len - at - 22).min(0xffff) as u16).to_le_bytes());
            zip[at..at + 22].copy_from_slice(&end);
            if locator {
                zip[at - 20..at - 16].copy_from_slice(&END64_LOCATOR_SIG.to_le_bytes());
                zip[at - 4..at].copy_from_slice(&1u32.to_le_bytes());
            }
            zip
        };
        for (len, at) in [(2000, 20), (2000, 21), (4000, 930), (70_000, 4444), (100_000, 98_981)] {
            let zip = deferring(len, at, false);
            assert_eq!(fails(&format!("{at}-of-{len}.zip"), &zip), "Invalid zip64 central directory locator", "{at}");
        }
        // With the locator and no ZIP64 end record. 1.x threw the RangeError
        // here too: -42, and -548 where its first read for that record would
        // have started before the file's start.
        for (len, at) in [(42, 20), (1500, 420)] {
            assert_eq!(fails(&format!("locator-{at}-of-{len}.zip"), &deferring(len, at, true)), "Bad archive", "{at}");
        }
    }

    #[test]
    fn a_broken_local_header_fails_only_its_own_entry() {
        let (_d, root) = temp_root();
        let zip = write_file(
            &root,
            "Cool.zip",
            &raw_zip(&[
                RawEntry::new("Cool_P.pak", "PAK"),
                RawEntry { bad_local_header: true, ..RawEntry::new("readme.txt", "hi") },
            ]),
        );
        let a = extract_zip(&zip, None).unwrap();
        assert_eq!(a.kind, ArchiveType::PakOnly);
        assert_eq!(a.entry_names.unwrap(), names(&["Cool_P.pak", "readme.txt"]));
        let paks = np::join2(&root, "Paks");
        extract_zip(&zip, Some(&paks)).unwrap();
        assert_eq!(files_under(&paks), tree_of(&[("Cool_P.pak", "PAK")]));
        let e = read_zip_entry_head(&zip, "readme.txt", 10).unwrap_err();
        assert_eq!(e.message, "Invalid local header: readme.txt");
        let e = extract_zip_raw(&zip, &np::join2(&root, "all")).unwrap_err();
        assert_eq!(e.message, "Invalid local header: readme.txt");
    }

    #[test]
    fn an_entry_without_its_local_header_reads_its_name_as_the_others_do() {
        // Names without the UTF-8 flag: UTF-8 ones, as macOS writes them,
        // and a Big5 one, as in a_zip_folder_reads_the_same_in_every_entry_under_it.
        let (_d, root) = temp_root();
        let broken = |name: &[u8]| RawEntry { bad_local_header: true, ..RawEntry::new(name, "x") };
        let zip = write_file(
            &root,
            "cjk.zip",
            &raw_zip(&[
                RawEntry::new("中文模組/Scripts/main.lua", "print(\"hi\")"),
                broken("中文模組/說明.txt".as_bytes()),
                broken(b"\xc2\xa1\xc2\xa2/\xbb\xa1\xa9\xfa.txt"),
            ]),
        );
        let a = extract_zip(&zip, None).unwrap();
        assert_eq!(
            a.entry_names.clone().unwrap(),
            names(&["中文模組/Scripts/main.lua", "中文模組/說明.txt", "¡¢/\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}.txt"])
        );
        assert_eq!(a.mods, vec![LocalModRef { name: "中文模組".into(), mod_type: ModType::Ue4ss }]);
        let e = read_zip_entry_head(&zip, "中文模組/說明.txt", 10).unwrap_err();
        assert_eq!(e.message, "Invalid local header: 中文模組/說明.txt");
    }

    #[test]
    fn an_encrypted_entry_without_its_local_header_says_it_is_encrypted() {
        // 1.x checked encryption before reading the local header, and named
        // the entry as stored.
        let (_d, root) = temp_root();
        let entry = RawEntry { flags: 1, bad_local_header: true, ..RawEntry::new("Paks\\Cool_P.pak", "PAK") };
        let zip = write_file(&root, "Cool.zip", &raw_zip(&[entry]));
        let e = extract_zip(&zip, Some(&np::join2(&root, "Paks"))).unwrap_err();
        assert_eq!(e.message, "Entry encrypted: Paks\\Cool_P.pak");
    }

    #[test]
    fn an_entry_without_its_local_header_still_counts_toward_the_size_limit() {
        // Three broken entries that declare 3.75 GiB each: 1.x summed the
        // central directory's sizes and refused the archive.
        let (_d, root) = temp_root();
        let huge = |name: &str| RawEntry {
            bad_local_header: true,
            declared_size: Some(0xf000_0000),
            ..RawEntry::new(name, "x")
        };
        let zip = write_file(
            &root,
            "Cool.zip",
            &raw_zip(&[RawEntry::new("Cool_P.pak", "PAK"), huge("a.bin"), huge("b.bin"), huge("c.bin")]),
        );
        let paks = np::join2(&root, "Paks");
        let e = extract_zip(&zip, Some(&paks)).unwrap_err();
        assert!(e.message.starts_with("Archive rejected: uncompressed size exceeds"), "{}", e.message);
        assert!(!Path::new(&paks).exists());
        let e = extract_zip_raw(&zip, &np::join2(&root, "all")).unwrap_err();
        assert!(e.message.starts_with("Archive rejected: uncompressed size exceeds"), "{}", e.message);
    }

    #[test]
    fn an_entry_packed_with_a_method_this_build_lacks_names_its_number() {
        // PPMd (98), which 7-Zip can pack a zip with.
        let (_d, root) = temp_root();
        let ppmd = RawEntry { method: 98, ..RawEntry::new("Cool_P.pak", "PAK") };
        let broken = RawEntry { method: 98, bad_local_header: true, ..RawEntry::new("readme.txt", "hi") };
        let zip = write_file(&root, "Cool.zip", &raw_zip(&[ppmd, broken]));
        let paks = np::join2(&root, "Paks");
        let e = extract_zip(&zip, Some(&paks)).unwrap_err();
        assert_eq!(e.message, "Unknown compression method: 98");
        assert!(files_under(&paks).is_empty());
        // 1.x checked the method before the local header.
        let e = read_zip_entry_head(&zip, "readme.txt", 10).unwrap_err();
        assert_eq!(e.message, "Unknown compression method: 98");
    }

    #[cfg(windows)]
    #[test]
    fn entries_7zip_packs_extract_or_fail_by_their_method() {
        // 1.x extracted Stored and Deflate entries; Deflate64 and BZip2 ones
        // are extracted too. Every other method fails by its number, as in
        // 1.x: LZMA as well, whose data 7-Zip writes in the zip LZMA layout
        // (version, properties size, properties), which the zip crate can't read.
        let t = test_core();
        let root = t.root_str();
        let src = np::join2(&root, "src");
        fs::create_dir_all(&src).unwrap();
        let pak = "PAK".repeat(1000);
        fs::write(np::join2(&src, "Cool_P.pak"), &pak).unwrap();
        for (method, number, extracted) in [
            ("Copy", 0, true),
            ("Deflate", 8, true),
            ("Deflate64", 9, true),
            ("BZip2", 12, true),
            ("LZMA", 14, false),
            ("PPMd", 98, false),
        ] {
            let zip = np::join2(&root, &format!("{method}.zip"));
            seven_za(&t, &src, &["a", "-tzip", &format!("-mm={method}"), &zip, "Cool_P.pak"]);
            let bytes = fs::read(&zip).unwrap();
            assert_eq!(le16(&bytes, 8), number, "{method}");
            if number == 14 {
                // The zip LZMA header: a version, then the properties' size, 5.
                let data = 30 + usize::from(le16(&bytes, 26)) + usize::from(le16(&bytes, 28));
                assert_eq!(le16(&bytes, data + 2), 5);
            }
            let paks = np::join2(&root, method);
            match extract_zip(&zip, Some(&paks)) {
                Ok(_) if extracted => {
                    assert_eq!(files_under(&paks), tree_of(&[("Cool_P.pak", pak.as_str())]), "{method}");
                }
                Err(e) if !extracted => {
                    assert_eq!(e.message, format!("Unknown compression method: {number}"));
                    assert!(files_under(&paks).is_empty(), "{method}");
                }
                other => panic!("{method}: {other:?}"),
            }
        }
    }

    // --- RAR (bugfix-A1-install.test.js) ------------------------------------

    #[test]
    fn rar_pak_only_leaves_no_sub_folders_behind() {
        let (_d, root) = temp_root();
        let rar = write_file(
            &root,
            "mod.rar",
            &rar4(&[("Cool v2/Paks/Cool_P.pak", "PAK"), ("Cool v2/readme.txt", "hi")], 3, 0o100644),
        );
        let dest = np::join2(&root, "rar-out");
        fs::create_dir_all(&dest).unwrap();
        let a = extract_rar(&rar, Some(&dest)).unwrap();
        assert_eq!(a.kind, ArchiveType::PakOnly);
        assert_eq!(fsx::read_dir_names(&dest).unwrap(), names(&["Cool_P.pak"]));
        assert_eq!(fs::read_to_string(np::join2(&dest, "Cool_P.pak")).unwrap(), "PAK");
    }

    #[cfg(windows)]
    #[test]
    fn rar_files_come_out_plain_and_dated_when_written() {
        use std::os::windows::fs::MetadataExt;
        // Packed on Windows from read-only, hidden, system files of 2025.
        const NOT_PLAIN: u32 = 0x1 | 0x2 | 0x4;
        let (_d, root) = temp_root();
        let started = std::time::SystemTime::now() - Duration::from_secs(2);
        let pak = write_file(&root, "pak.rar", &rar4(&[("Cool_P.pak", "PAK"), ("readme.txt", "hi")], 2, 0x27));
        let lua = write_file(&root, "lua.rar", &rar4(&[("MyMod/Scripts/main.lua", "print(\"hi\")")], 2, 0x27));
        let paks = np::join2(&root, "Paks");
        let mods = np::join2(&root, "Mods");
        assert_eq!(extract_rar(&pak, Some(&paks)).unwrap().kind, ArchiveType::PakOnly);
        assert_eq!(extract_rar(&lua, Some(&mods)).unwrap().kind, ArchiveType::Ue4ssMod);
        for file in [np::join2(&paks, "Cool_P.pak"), crate::pjoin!(mods, "MyMod", "Scripts", "main.lua")] {
            let meta = fs::metadata(&file).unwrap();
            assert_eq!(meta.file_attributes() & NOT_PLAIN, 0, "{file}");
            assert!(meta.modified().unwrap() >= started, "{file}");
            // What the next update of the mod does to it.
            fs::write(&file, "NEW").unwrap();
        }
    }

    /// WinRAR 7.13 with "Save identical files as references" (-oi): OptB\\x.lua
    /// is stored as the name of OptA\\x.lua, whose content it has.
    const RAR_WITH_A_REFERENCE: &str = "526172211a0701003392b5e50a01050600050101808000b30d2d162602030b9f00049f0020b24aef40\
        8000000a4f7074412f782e6c75610a0302b78671f19d92dd017468652073616d652066696c6520696e20626f7468206f7074696f6e730d0a\
        0cfc94b03302031a00041f20000000008000000a4f7074422f782e6c75610a0302463576f19d92dd010e0505000a4f7074412f782e6c7561\
        1d77565103050400";

    #[test]
    fn a_rar_that_stores_a_duplicate_as_a_reference_comes_out_whole() {
        let hex = RAR_WITH_A_REFERENCE;
        let bytes: Vec<u8> = (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect();
        let dir = tempfile::tempdir().unwrap();
        let rar = dir.path().join("mod.rar");
        fs::write(&rar, bytes).unwrap();
        let out = dir.path().join("out");
        extract_rar(&rar.to_string_lossy(), Some(&out.to_string_lossy())).unwrap();
        for option in ["OptA", "OptB"] {
            assert_eq!(fs::read_to_string(out.join(option).join("x.lua")).unwrap(), "the same file in both options\r\n");
        }
        // Both count, 31 bytes each.
        let extract = |to: &str, limit| {
            let root = dir.path().join(to).to_string_lossy().into_owned();
            rar_extract(&rar.to_string_lossy(), &root, limit, |raw| Some(np::join2(&root, raw)))
        };
        assert!(extract("all", 62).is_ok());
        assert_eq!(
            extract("half", 61).unwrap_err().message,
            "Archive rejected: uncompressed size exceeds the 61 byte limit (possible decompression bomb)"
        );
    }

    #[test]
    fn a_rar_split_into_volumes_is_read_from_its_first() {
        let (_d, root) = temp_root();
        let content = "0123456789".repeat(1000);
        for (i, volume) in rar4_volumes("Cool v2/Cool_P.pak", &content, 3).iter().enumerate() {
            write_file(&root, &format!("mod.part{}.rar", i + 1), volume);
        }
        let first = np::join2(&root, "mod.part1.rar");
        let dest = np::join2(&root, "out");
        for _ in 0..50 {
            assert_eq!(extract_rar(&first, None).unwrap().pak_files, names(&["Cool v2/Cool_P.pak"]));
        }
        extract_rar(&first, Some(&dest)).unwrap();
        assert_eq!(files_under(&dest), tree_of(&[("Cool_P.pak", &content)]));

        // One that isn't beside the others, as after downloading only the first.
        fs::remove_file(np::join2(&root, "mod.part2.rar")).unwrap();
        let second = np::join2(&root, "mod.part2.rar");
        let missing = format!("ENOENT: no such file or directory, open '{second}'");
        assert_eq!(extract_rar(&first, None).unwrap_err().message, missing);
        let dest = np::join2(&root, "out2");
        assert_eq!(extract_rar(&first, Some(&dest)).unwrap_err().message, missing);
        assert!(!fsx::exists(&dest));
    }

    #[test]
    fn rar_names_ending_in_dots_or_spaces_land_as_a_zips_do() {
        let (_d, root) = temp_root();
        let files = [("My Mod./Scripts/main.lua", "print(1)"), ("My Mod./a.txt.", "A"), ("My Mod./b ", "B")];
        let rar = write_file(&root, "mod.rar", &rar4(&files, 2, 0x20));
        let pak = write_file(&root, "pak.rar", &rar4(&[("Cool. /Cool_P.pak", "PAK")], 2, 0x20));
        let dest = np::join2(&root, "out");
        extract_rar(&rar, Some(&dest)).unwrap();
        extract_rar(&pak, Some(&dest)).unwrap();
        let landed = [
            ("Cool_P.pak", "PAK"),
            ("My Mod/Scripts/main.lua", "print(1)"),
            ("My Mod/a.txt", "A"),
            ("My Mod/b", "B"),
        ];
        assert_eq!(files_under(&dest), tree_of(&landed));
    }

    #[test]
    fn a_damaged_rar_leaves_no_pak_behind() {
        let (_d, root) = temp_root();
        let bytes = rar4(&[("A_P.pak", "AAAAAAAA"), ("B_P.pak", "BBBBBBBB")], 2, 0x20);
        let dest = np::join2(&root, "out");
        // One byte of the second pak changed; cut off within it, as when a
        // download stopped, which is told before anything is installed.
        let at = bytes.windows(8).position(|w| w == b"BBBBBBBB").unwrap();
        let mut changed = bytes.clone();
        changed[at] = b'C';
        let changed = write_file(&root, "changed.rar", &changed);
        assert!(extract_rar(&changed, None).is_ok());
        assert_eq!(extract_rar(&changed, Some(&dest)).unwrap_err().message, "Archive header or data are damaged");
        assert!(fsx::read_dir_names(&dest).unwrap().is_empty());

        let long = rar4(&[("A_P.pak", &"A".repeat(5000))], 2, 0x20);
        let cut = write_file(&root, "cut.rar", &long[..3000]);
        assert_eq!(extract_rar(&cut, None).unwrap_err().message, "File read error");
        let none = write_file(&root, "none.rar", b"no archive at all");
        assert_eq!(extract_rar(&none, None).unwrap_err().message, "File is not RAR archive");
        let gone = np::join2(&root, "gone.rar");
        assert_eq!(
            extract_rar(&gone, None).unwrap_err().message,
            format!("ENOENT: no such file or directory, open '{gone}'")
        );
    }

    // --- 7z (archive.test.js) ------------------------------------------------

    #[cfg(windows)]
    const PAK_ONLY_7Z: [(&str, &str); 2] = [("sub/TestMod_P.pak", "PAKDATA"), ("readme.txt", "hello")];
    #[cfg(windows)]
    const UE4SS_7Z: [(&str, &str); 1] = [("MyMod/Scripts/main.lua", "print(\"hi\")")];

    #[cfg(windows)]
    #[test]
    fn a_7z_is_told_by_its_bytes_even_named_zip() {
        let t = test_core();
        let archive = make_7z(&t, &t.root_str(), "pak-only.7z", &PAK_ONLY_7Z);
        let disguised = np::join2(&t.root_str(), "disguised.zip");
        fs::copy(&archive, &disguised).unwrap();
        assert_eq!(detect_archive_format(&disguised), ArchiveFormat::SevenZ);
    }

    #[cfg(windows)]
    #[test]
    fn a_pak_only_7z_lands_only_its_paks_at_the_destination() {
        let t = test_core();
        let archive = make_7z(&t, &t.root_str(), "pak-only.7z", &PAK_ONLY_7Z);
        let a = extract_7z(&t, &archive, None).unwrap();
        assert_eq!(a.kind, ArchiveType::PakOnly);
        assert_eq!(a.mods, vec![LocalModRef { name: "TestMod".into(), mod_type: ModType::Pak }]);
        assert!(a.entry_names.unwrap().contains(&"sub/TestMod_P.pak".to_string()));
        let dest = np::join2(&t.root_str(), "out-pak");
        extract_7z(&t, &archive, Some(&dest)).unwrap();
        // No readme, no sub folder, no _hzmm temp folder.
        assert_eq!(fsx::read_dir_names(&dest).unwrap(), names(&["TestMod_P.pak"]));
        assert_eq!(fs::read_to_string(np::join2(&dest, "TestMod_P.pak")).unwrap(), "PAKDATA");
    }

    #[cfg(windows)]
    #[test]
    fn a_7z_mod_keeps_its_folders() {
        let t = test_core();
        let archive = make_7z(&t, &t.root_str(), "ue4ss.7z", &UE4SS_7Z);
        let dest = np::join2(&t.root_str(), "out-ue");
        let a = extract_7z(&t, &archive, Some(&dest)).unwrap();
        assert_eq!(a.kind, ArchiveType::Ue4ssMod);
        assert_eq!(files_under(&dest), tree_of(&UE4SS_7Z));
    }

    #[cfg(windows)]
    #[test]
    fn a_7z_with_chinese_names_is_read_and_extracted_as_named() {
        let t = test_core();
        let files = [("中文模組/Scripts/main.lua", "print(\"hi\")"), ("中文模組/說明.txt", "read me")];
        let archive = make_7z(&t, &t.root_str(), "cjk.7z", &files);
        let a = extract_7z(&t, &archive, None).unwrap();
        let entries = a.entry_names.clone().unwrap();
        for name in ["中文模組/", "中文模組/Scripts/main.lua", "中文模組/說明.txt"] {
            assert!(entries.contains(&name.to_string()), "{entries:?}");
        }
        assert_eq!(a.kind, ArchiveType::Ue4ssMod);
        assert_eq!(a.mods, vec![LocalModRef { name: "中文模組".into(), mod_type: ModType::Ue4ss }]);
        let dest = np::join2(&t.root_str(), "out");
        extract_7z(&t, &archive, Some(&dest)).unwrap();
        assert_eq!(files_under(&dest), tree_of(&files));
    }

    #[cfg(windows)]
    #[test]
    fn a_failed_7z_extraction_says_why_in_readable_text() {
        // A file and a folder of the same name: Windows itself refuses, in
        // the system's language. The message is 7-Zip's error line without
        // its `ERROR: `, as node-7z gave it to 1.x, and none of 7-Zip's
        // counts (`Sub items Errors: 1`).
        let t = test_core();
        let root = t.root_str();
        let archive =
            make_7z(&t, &root, "clash.7z", &[("ClashMod/Scripts/main.lua", "print(\"hi\")"), ("ClashMod/Other", "x")]);
        seven_za(&t, &root, &["rn", &archive, "ClashMod/Other", "ClashMod/Scripts"]);
        let e = extract_7z(&t, &archive, Some(&np::join2(&root, "out-clash"))).unwrap_err();
        assert!(e.message.starts_with("Cannot open output file : "), "{}", e.message);
        assert!(e.message.ends_with("\\ClashMod\\Scripts\\main.lua"), "{}", e.message);
        assert!(!e.message.contains("Errors"), "{}", e.message);
        assert!(!e.message.contains('\u{FFFD}'), "{}", e.message);
    }

    #[cfg(windows)]
    #[test]
    fn a_cut_7z_fails_with_the_text_1x_gave() {
        // A download cut short: 7-Zip can't list it, and its error line
        // (`ERROR: <archive> : <archive>`, then `Open ERROR: ...` and
        // `Unexpected end of archive`) is read as node-7z read it.
        let t = test_core();
        let root = t.root_str();
        let whole = fs::read(make_7z(&t, &root, "whole.7z", &PAK_ONLY_7Z)).unwrap();
        let cut = write_file(&root, "cut.7z", &whole[..whole.len() - 40]);
        assert_eq!(extract_7z(&t, &cut, None).unwrap_err().message, format!("{cut} : {cut}"));
    }

    #[cfg(windows)]
    fn links_in(dir: &str) -> Vec<String> {
        let mut found = Vec::new();
        for name in fsx::read_dir_names(dir).unwrap() {
            let full = np::join2(dir, &name);
            let meta = fs::symlink_metadata(&full).unwrap();
            if meta.file_type().is_symlink() || is_reparse_point(&meta) {
                found.push(full);
            } else if meta.is_dir() {
                found.extend(links_in(&full));
            }
        }
        found
    }

    /// tests/fixtures/7z/README.md says what each archive holds. The case
    /// extracts into <case>/dest, which already holds a mod of the player's;
    /// the escaping links point at <case>/victim.
    #[cfg(windows)]
    fn rejected_with_nothing_touched(fixture: &str, kind: ArchiveType) {
        let t = test_core();
        let archive = np::join2(env!("CARGO_MANIFEST_DIR"), &format!("../../tests/fixtures/7z/{fixture}"));
        assert_eq!(extract_7z(&t, &archive, None).unwrap().kind, kind);
        let case = np::join2(&t.root_str(), fixture);
        let (dest, victim) = (np::join2(&case, "dest"), np::join2(&case, "victim"));
        fs::create_dir_all(&dest).unwrap();
        fs::create_dir_all(&victim).unwrap();
        fs::write(np::join2(&dest, "Players_P.pak"), "PLAYER").unwrap();
        assert!(extract_7z(&t, &archive, Some(&dest)).is_err());
        assert!(fsx::read_dir_names(&victim).unwrap().is_empty());
        // No temp folder and nothing of the mod's, empty or not.
        assert_eq!(fsx::read_dir_names(&dest).unwrap(), names(&["Players_P.pak"]));
        assert_eq!(fs::read_to_string(np::join2(&dest, "Players_P.pak")).unwrap(), "PLAYER");
        assert_eq!(links_in(&case), Vec::<String>::new());
    }

    #[cfg(windows)]
    #[test]
    fn a_pak_only_7z_with_a_link_out_of_its_folder_is_rejected() {
        rejected_with_nothing_touched("symlink-escape-pak.7z", ArchiveType::PakOnly);
    }

    #[cfg(windows)]
    #[test]
    fn a_7z_mod_with_a_link_out_of_its_folder_is_rejected() {
        rejected_with_nothing_touched("symlink-escape-mod.7z", ArchiveType::Ue4ssMod);
    }

    #[cfg(windows)]
    #[test]
    fn a_7z_mod_with_a_linux_link_inside_it_is_rejected() {
        rejected_with_nothing_touched("symlink-inside-linux.7z", ArchiveType::Ue4ssMod);
    }

    #[cfg(windows)]
    #[test]
    fn a_7z_mod_with_a_windows_link_inside_it_is_rejected() {
        rejected_with_nothing_touched("symlink-inside-windows.7z", ArchiveType::Ue4ssMod);
    }

    // --- 7z temp folders that will not go ----------------------------------

    #[cfg(windows)]
    #[test]
    fn a_7z_temp_folder_that_will_not_clear_stops_before_its_leftovers_move() {
        let t = test_core();
        let archive = make_7z(&t, &t.root_str(), "pak-only.7z", &PAK_ONLY_7Z);
        let dest = np::join2(&t.root_str(), "Paks");
        // A failed run's leftover that something still holds.
        let temp = np::join2(&dest, "_hzmm_7z_temp");
        fs::create_dir_all(&temp).unwrap();
        fs::write(np::join2(&temp, "Old_P.pak"), "OLD").unwrap();
        let _faults =
            fault::set(|op, a, _| if op == Op::Remove && a.ends_with("_hzmm_7z_temp") { fault::os(32) } else { None });
        let e = extract_7z(&t, &archive, Some(&dest)).unwrap_err();
        assert_eq!(e.code, Some("EBUSY"));
        assert_eq!(files_under(&dest), tree_of(&[("_hzmm_7z_temp/Old_P.pak", "OLD")]));
    }

    #[cfg(windows)]
    #[test]
    fn a_7z_temp_folder_that_will_not_go_afterwards_fails_the_extraction() {
        let t = test_core();
        let pak_only = make_7z(&t, &t.root_str(), "pak-only.7z", &PAK_ONLY_7Z);
        let mod_7z = make_7z(&t, &t.root_str(), "ue4ss.7z", &UE4SS_7Z);
        let mut removals = 0;
        let _faults = fault::set(move |op, a, _| {
            let base = np::basename(a);
            if op != Op::Remove || !base.starts_with("_hzmm_7z_") {
                return None;
            }
            // The clearing before a pak-only extraction goes through.
            removals += 1;
            (base.starts_with("_hzmm_7z_extract_") || removals > 1).then(|| fault::os(5)).flatten()
        });
        let paks = np::join2(&t.root_str(), "Paks");
        assert_eq!(extract_7z(&t, &pak_only, Some(&paks)).unwrap_err().code, Some("EPERM"));
        let mods = np::join2(&t.root_str(), "Mods");
        assert_eq!(extract_7z(&t, &mod_7z, Some(&mods)).unwrap_err().code, Some("EPERM"));
        // What did land is the install's to roll back.
        assert!(Path::new(&np::join2(&paks, "TestMod_P.pak")).exists());
        assert!(Path::new(&crate::pjoin!(mods, "MyMod", "Scripts", "main.lua")).exists());
    }
}
