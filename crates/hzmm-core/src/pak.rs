//! services/pak-index.ts (pure byte parsing) + services/pak-parser.ts (fs).
//!
//! Lists the resource paths inside a UE4 .pak for conflict detection. Legacy
//! inline index (v7–8, non-frozen v9) and the path-hash index v2 with its
//! FullDirectoryIndex (v10–11). Anything unexpected → empty list (never a
//! false conflict).

use crate::logger::Logger;
use regex::Regex;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::sync::LazyLock;

pub const PAK_MAGIC: u32 = 0x5A6F12E1;
pub const FOOTER_READ_SIZE: usize = 221;
pub const MAX_INDEX_SIZE: i64 = 100 * 1024 * 1024;
pub const MAX_COMPRESSION_BLOCKS: u32 = 10000;
pub const MAX_ENTRY_COUNT: i32 = 1_000_000;
pub const MAX_DIRECTORIES: i32 = 500_000;
/// The paths of one pak together, in bytes.
pub const MAX_PATHS_TEXT: usize = 64 * 1024 * 1024;

static ENGINE_CHUNK_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^pakchunk[0-9]+(optional)?(_s[0-9]+)?-Windows(NoEditor|Client|Server)?(_[0-9]+_P)?\.").unwrap()
});
static ENGINE_GLOBAL_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^global\.").unwrap());

/// Engine-produced pak names in the base Paks dir (never in `~mods`).
pub fn is_base_game_pak(file_name: &str, paks_dir: &str) -> bool {
    let trimmed = paks_dir.trim_end_matches(['\\', '/']);
    let dir_name = trimmed.rsplit(['\\', '/']).next().unwrap_or("");
    if dir_name.to_lowercase() == "~mods" {
        return false;
    }
    ENGINE_CHUNK_RE.is_match(file_name) || ENGINE_GLOBAL_RE.is_match(file_name)
}

fn rd_i32(b: &[u8], o: usize) -> i32 {
    i32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn rd_u32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn rd_i64(b: &[u8], o: usize) -> i64 {
    i64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// Unreal FString at `offset`: (text, bytes the field occupies).
pub fn read_fstring(buf: &[u8], offset: usize) -> (String, usize) {
    if offset + 4 > buf.len() {
        return (String::new(), 4);
    }
    let len = rd_i32(buf, offset);
    if len == 0 || len == i32::MIN {
        return (String::new(), 4);
    }
    if len < 0 {
        let units = (-(len as i64)) as usize;
        let byte_len = units * 2;
        if offset + 4 + byte_len > buf.len() {
            return (String::new(), 4 + byte_len);
        }
        let body = &buf[offset + 4..offset + 4 + byte_len - 2];
        let u16s: Vec<u16> = body.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return (String::from_utf16_lossy(&u16s), 4 + byte_len);
    }
    let n = len as usize;
    if offset + 4 + n > buf.len() {
        return (String::new(), 4 + n);
    }
    let s = String::from_utf8_lossy(&buf[offset + 4..offset + 4 + n - 1]).into_owned();
    (s, 4 + n)
}

#[derive(Debug, Clone, PartialEq)]
pub struct PakFooter {
    pub version: i32,
    pub index_offset: i64,
    pub index_size: i64,
    pub encrypted_index: bool,
    pub index_is_frozen: bool,
}

pub fn parse_footer(buf: &[u8], file_size: i64) -> Option<PakFooter> {
    if buf.len() < 4 {
        return None;
    }
    let mut i = buf.len() as isize - 4;
    while i >= 0 {
        let m = i as usize;
        if rd_u32(buf, m) == PAK_MAGIC {
            if m + 8 > buf.len() {
                i -= 1;
                continue;
            }
            let version = rd_i32(buf, m + 4);
            if !(1..=11).contains(&version) {
                i -= 1;
                continue;
            }
            if m + 24 > buf.len() {
                i -= 1;
                continue;
            }
            let index_offset = rd_i64(buf, m + 8);
            let index_size = rd_i64(buf, m + 16);
            let index_is_frozen = version == 9 && (m + 44 >= buf.len() || buf[m + 44] != 0);
            if index_offset >= 0
                && index_size > 0
                && index_size < file_size
                && index_offset.checked_add(index_size).is_some_and(|end| end <= file_size)
            {
                return Some(PakFooter { version, index_offset, index_size, encrypted_index: false, index_is_frozen });
            }
        }
        i -= 1;
    }
    None
}

/// Whether a path of `len` more bytes still fits what one pak may list.
/// `text` counts what is listed so far.
fn fits(paths: &[String], text: &mut usize, len: usize) -> bool {
    *text = text.saturating_add(len);
    paths.len() < MAX_ENTRY_COUNT as usize && *text <= MAX_PATHS_TEXT
}

pub fn parse_legacy_index(buf: &[u8]) -> Vec<String> {
    let mut paths = Vec::new();
    let mut text = 0;
    let mut offset = 0usize;
    let (mount, mp) = read_fstring(buf, offset);
    offset += mp;
    if offset + 4 > buf.len() {
        return paths;
    }
    let count = rd_i32(buf, offset);
    offset += 4;
    if count <= 0 || count > MAX_ENTRY_COUNT {
        return paths;
    }
    for _ in 0..count {
        if offset >= buf.len() {
            break;
        }
        let (name, n) = read_fstring(buf, offset);
        offset += n;
        if !name.is_empty() {
            if !fits(&paths, &mut text, mount.len() + name.len()) {
                return Vec::new();
            }
            paths.push(format!("{mount}{name}"));
        }
        if offset + 24 + 4 > buf.len() {
            break;
        }
        let method = rd_u32(buf, offset + 24);
        offset += 48;
        if offset > buf.len() {
            break;
        }
        if method != 0 {
            if offset + 4 > buf.len() {
                break;
            }
            let blocks = rd_u32(buf, offset);
            offset += 4;
            if blocks > MAX_COMPRESSION_BLOCKS {
                break;
            }
            offset += blocks as usize * 16;
            if offset > buf.len() {
                break;
            }
        }
        offset += 1 + 4;
        if offset > buf.len() {
            break;
        }
    }
    paths
}

#[derive(Debug, Clone, PartialEq)]
pub struct PrimaryIndexHeader {
    pub mount_point: String,
    pub num_entries: i32,
    pub full_dir_index_offset: Option<i64>,
    pub full_dir_index_size: Option<i64>,
}

pub fn parse_primary_index_header(buf: &[u8]) -> Option<PrimaryIndexHeader> {
    let mut offset = 0usize;
    let (mount_point, mp) = read_fstring(buf, offset);
    offset += mp;
    if offset + 4 > buf.len() {
        return None;
    }
    let num_entries = rd_i32(buf, offset);
    offset += 4;
    if num_entries < 0 || num_entries > MAX_ENTRY_COUNT {
        return None;
    }
    if offset + 8 > buf.len() {
        return None;
    }
    offset += 8;
    if offset + 4 > buf.len() {
        return None;
    }
    let has_path_hash = rd_i32(buf, offset);
    offset += 4;
    if has_path_hash != 0 && has_path_hash != 1 {
        return None;
    }
    if has_path_hash == 1 {
        if offset + 36 > buf.len() {
            return None;
        }
        offset += 36;
    }
    if offset + 4 > buf.len() {
        return None;
    }
    let has_full_dir = rd_i32(buf, offset);
    offset += 4;
    if has_full_dir != 0 && has_full_dir != 1 {
        return None;
    }
    let (mut fo, mut fs) = (None, None);
    if has_full_dir == 1 {
        if offset + 36 > buf.len() {
            return None;
        }
        fo = Some(rd_i64(buf, offset));
        fs = Some(rd_i64(buf, offset + 8));
    }
    Some(PrimaryIndexHeader { mount_point, num_entries, full_dir_index_offset: fo, full_dir_index_size: fs })
}

fn join_pak_path(mount: &str, dir: &str, file: &str) -> String {
    let joined = format!("{mount}{dir}{file}").replace('\\', "/");
    let mut out = String::with_capacity(joined.len());
    let mut prev_slash = false;
    for ch in joined.chars() {
        if ch == '/' {
            if !prev_slash {
                out.push(ch);
            }
            prev_slash = true;
        } else {
            out.push(ch);
            prev_slash = false;
        }
    }
    out
}

pub fn parse_full_directory_index(buf: &[u8], mount_point: &str) -> Vec<String> {
    let mut paths = Vec::new();
    let mut text = 0;
    let mut offset = 0usize;
    if offset + 4 > buf.len() {
        return paths;
    }
    let num_dirs = rd_i32(buf, offset);
    offset += 4;
    if num_dirs < 0 || num_dirs > MAX_DIRECTORIES {
        return paths;
    }
    'dirs: for _ in 0..num_dirs {
        if offset >= buf.len() {
            break;
        }
        let (dir, d) = read_fstring(buf, offset);
        offset += d;
        if offset + 4 > buf.len() {
            break;
        }
        let num_files = rd_i32(buf, offset);
        offset += 4;
        if num_files < 0 || num_files > MAX_ENTRY_COUNT {
            break;
        }
        for _ in 0..num_files {
            if offset >= buf.len() {
                break;
            }
            let (file, f) = read_fstring(buf, offset);
            offset += f + 4;
            if offset > buf.len() {
                break 'dirs;
            }
            if !file.is_empty() {
                if !fits(&paths, &mut text, mount_point.len() + dir.len() + file.len()) {
                    return Vec::new();
                }
                paths.push(join_pak_path(mount_point, &dir, &file));
            }
        }
    }
    paths
}

/// fs.readSync at `offset`: a failure reads as Node's (`EIO: i/o error, read`).
fn read_at(file: &mut File, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
    let failed = |e| crate::error::fs_op_error(e, "read", None, None);
    file.seek(SeekFrom::Start(offset)).map_err(failed)?;
    let mut buf = vec![0u8; len];
    let mut filled = 0usize;
    while filled < len {
        let n = file.read(&mut buf[filled..]).map_err(failed)?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    buf.truncate(filled);
    Ok(buf)
}

/// The resource paths a .pak holds; [] on anything unexpected.
pub fn read_pak_index(file_path: &str, log: &Logger) -> Vec<String> {
    match try_read_pak_index(file_path, log) {
        Ok(v) => v,
        Err(err) => {
            log.warn(format!("Failed to parse PAK: {file_path} — {}", crate::error::Error::from(err).message));
            vec![]
        }
    }
}

/// read_pak_index, with a file that could not be read (gone, locked, a
/// failed read) as the error, read as Node's (`EBUSY: resource busy or
/// locked, open '<pak>'`); a file that holds nothing it understands is
/// still []. Its size first, then the file, as 1.x's statSync and openSync.
pub fn try_read_pak_index(file_path: &str, log: &Logger) -> std::io::Result<Vec<String>> {
    let file_size = crate::fsx::stat(file_path)?.len() as i64;
    if file_size < FOOTER_READ_SIZE as i64 {
        return Ok(vec![]);
    }
    let mut file = File::open(file_path).map_err(|e| crate::error::fs_op_error(e, "open", Some(file_path), None))?;
    let footer_buf = read_at(&mut file, (file_size - FOOTER_READ_SIZE as i64) as u64, FOOTER_READ_SIZE)?;
    let Some(footer) = parse_footer(&footer_buf, file_size) else {
        return Ok(vec![]);
    };
    if footer.version < 7 || footer.version > 11 || footer.encrypted_index {
        return Ok(vec![]);
    }
    if footer.index_size > MAX_INDEX_SIZE {
        log.warn(format!("PAK index too large ({} bytes), skipping: {}", footer.index_size, file_path));
        return Ok(vec![]);
    }
    let index = read_at(&mut file, footer.index_offset as u64, footer.index_size as usize)?;
    if (index.len() as i64) < footer.index_size {
        return Ok(vec![]);
    }
    if footer.version <= 8 || (footer.version == 9 && !footer.index_is_frozen) {
        return Ok(parse_legacy_index(&index));
    }
    if footer.version == 9 {
        return Ok(vec![]);
    }
    let Some(header) = parse_primary_index_header(&index) else {
        return Ok(vec![]);
    };
    let (Some(off), Some(size)) = (header.full_dir_index_offset, header.full_dir_index_size) else {
        return Ok(vec![]);
    };
    if off < 0 || off >= file_size {
        return Ok(vec![]);
    }
    if size <= 0 || size > MAX_INDEX_SIZE || off + size > file_size {
        return Ok(vec![]);
    }
    let dir = read_at(&mut file, off as u64, size as usize)?;
    if (dir.len() as i64) < size {
        return Ok(vec![]);
    }
    Ok(parse_full_directory_index(&dir, &header.mount_point))
}

#[cfg(test)]
pub(crate) mod test_build {
    //! Synthetic pak builders shared by the tests of other modules.
    use super::*;

    pub fn fstr(s: &str) -> Vec<u8> {
        let mut v = ((s.len() + 1) as i32).to_le_bytes().to_vec();
        v.extend_from_slice(s.as_bytes());
        v.push(0);
        v
    }
    pub fn i32b(n: i32) -> Vec<u8> {
        n.to_le_bytes().to_vec()
    }
    pub fn fpak_uncompressed() -> Vec<u8> {
        vec![0u8; 8 + 8 + 8 + 4 + 20 + 1 + 4]
    }
    pub fn fpak_compressed(blocks: u32) -> Vec<u8> {
        let mut head = vec![0u8; 8 + 8 + 8 + 4 + 20];
        head[24..28].copy_from_slice(&1u32.to_le_bytes());
        head.extend_from_slice(&blocks.to_le_bytes());
        head.extend(vec![0u8; blocks as usize * 16]);
        head.extend(vec![0u8; 5]);
        head
    }
    pub fn legacy_index(mount: &str, entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut v = fstr(mount);
        v.extend(i32b(entries.len() as i32));
        for (name, entry) in entries {
            v.extend(fstr(name));
            v.extend(entry);
        }
        v
    }
    pub fn full_dir_index(dirs: &[(&str, &[&str])]) -> Vec<u8> {
        let mut v = i32b(dirs.len() as i32);
        for (name, files) in dirs {
            v.extend(fstr(name));
            v.extend(i32b(files.len() as i32));
            for f in *files {
                v.extend(fstr(f));
                v.extend(i32b(0));
            }
        }
        v
    }
    pub fn footer(version: i32, index_offset: i64, index_size: i64) -> Vec<u8> {
        let mut buf = vec![0u8; FOOTER_READ_SIZE];
        let pos = 40;
        buf[pos..pos + 4].copy_from_slice(&PAK_MAGIC.to_le_bytes());
        buf[pos + 4..pos + 8].copy_from_slice(&version.to_le_bytes());
        buf[pos + 8..pos + 16].copy_from_slice(&index_offset.to_le_bytes());
        buf[pos + 16..pos + 24].copy_from_slice(&index_size.to_le_bytes());
        buf
    }
    /// A whole v8 .pak file (legacy index) holding `names` under `mount`.
    pub fn legacy_pak_file(mount: &str, names: &[&str]) -> Vec<u8> {
        let data = vec![0u8; 64];
        let entries: Vec<(&str, Vec<u8>)> = names.iter().map(|n| (*n, fpak_uncompressed())).collect();
        let index = legacy_index(mount, &entries);
        let mut file = data.clone();
        let index_offset = file.len() as i64;
        file.extend(&index);
        let total = file.len() + FOOTER_READ_SIZE;
        let _ = total;
        file.extend(footer(8, index_offset, index.len() as i64));
        file
    }
}

#[cfg(test)]
mod tests {
    use super::test_build::*;
    use super::*;

    #[test]
    fn fstring() {
        let (s, n) = read_fstring(&fstr("Hello"), 0);
        assert_eq!((s.as_str(), n), ("Hello", 10));
        assert_eq!(read_fstring(&i32b(0), 0), (String::new(), 4));
        let mut uni = (-3i32).to_le_bytes().to_vec();
        for u in "Hi".encode_utf16().chain([0]) {
            uni.extend(u.to_le_bytes());
        }
        assert_eq!(read_fstring(&uni, 0), ("Hi".to_string(), 10));
    }

    #[test]
    fn footer_parse() {
        let f = parse_footer(&footer(11, 1000, 500), 100000).unwrap();
        assert_eq!((f.version, f.index_offset, f.index_size), (11, 1000, 500));
        assert!(parse_footer(&footer(11, 10, 500), 100).is_none());
        let nf = footer(9, 1000, 500);
        assert!(!parse_footer(&nf, 100000).unwrap().index_is_frozen);
        let mut fr = footer(9, 1000, 500);
        fr[40 + 44] = 1;
        assert!(parse_footer(&fr, 100000).unwrap().index_is_frozen);
        let mut v8 = footer(8, 1000, 500);
        v8[40 + 44] = 1;
        assert!(!parse_footer(&v8, 100000).unwrap().index_is_frozen);
    }

    #[test]
    fn legacy() {
        let buf = legacy_index(
            "/",
            &[("A.uasset", fpak_uncompressed()), ("B.uasset", fpak_compressed(2)), ("C.uasset", fpak_uncompressed())],
        );
        assert_eq!(parse_legacy_index(&buf), vec!["/A.uasset", "/B.uasset", "/C.uasset"]);
        let buf = legacy_index("../../../Game/Content/", &[("Mod.uasset", fpak_uncompressed())]);
        assert_eq!(parse_legacy_index(&buf), vec!["../../../Game/Content/Mod.uasset"]);
        let mut bad = fstr("/");
        bad.extend(i32b(-5));
        assert!(parse_legacy_index(&bad).is_empty());
    }

    #[test]
    fn primary_header() {
        let mut buf = fstr("/");
        buf.extend(i32b(3));
        buf.extend([0u8; 8]);
        buf.extend(i32b(1));
        buf.extend([0u8; 36]);
        buf.extend(i32b(1));
        buf.extend(4096i64.to_le_bytes());
        buf.extend(256i64.to_le_bytes());
        buf.extend([0u8; 20]);
        let h = parse_primary_index_header(&buf).unwrap();
        assert_eq!((h.num_entries, h.full_dir_index_offset, h.full_dir_index_size), (3, Some(4096), Some(256)));

        let mut none = fstr("/");
        none.extend(i32b(0));
        none.extend([0u8; 8]);
        none.extend(i32b(0));
        none.extend(i32b(0));
        assert_eq!(parse_primary_index_header(&none).unwrap().full_dir_index_offset, None);

        let mut bogus = fstr("/");
        bogus.extend(i32b(2));
        bogus.extend([0u8; 8]);
        bogus.extend(i32b(0x7fffffff));
        assert!(parse_primary_index_header(&bogus).is_none());
    }

    #[test]
    fn full_dir() {
        let buf = full_dir_index(&[("Content/Paks/", &["Weapon.uasset", "Weapon.uexp"]), ("Content/", &["Data.uasset"])]);
        assert_eq!(
            parse_full_directory_index(&buf, "/Game/"),
            vec!["/Game/Content/Paks/Weapon.uasset", "/Game/Content/Paks/Weapon.uexp", "/Game/Content/Data.uasset"]
        );
        let buf = full_dir_index(&[("/Content/", &["A.uasset"])]);
        assert_eq!(parse_full_directory_index(&buf, "/"), vec!["/Content/A.uasset"]);
        let legacy = parse_legacy_index(&legacy_index("/Game/", &[("Content/Foo.uasset", fpak_uncompressed())]));
        let modern = parse_full_directory_index(&full_dir_index(&[("Content/", &["Foo.uasset"])]), "/Game/");
        assert_eq!(modern, legacy);
        assert!(parse_full_directory_index(&i32b(999999999), "/").is_empty());
    }

    #[test]
    fn an_index_that_lists_more_than_any_pak_holds_reads_as_empty() {
        // More text than all paths of one pak may have.
        let long = "m".repeat(1024 * 1024);
        let names = vec!["a"; 100_000];
        let dirs = full_dir_index(&[(long.as_str(), names.as_slice())]);
        assert!(parse_full_directory_index(&dirs, "/").is_empty());
        assert!(parse_full_directory_index(&full_dir_index(&[("/", names.as_slice())]), &long).is_empty());
        let entries: Vec<(&str, Vec<u8>)> = names[..1000].iter().map(|n| (*n, fpak_uncompressed())).collect();
        assert!(parse_legacy_index(&legacy_index(&long, &entries)).is_empty());
        // More files than one pak may have, over several folders.
        let half = vec!["a"; MAX_ENTRY_COUNT as usize / 2 + 1];
        assert_eq!(parse_full_directory_index(&full_dir_index(&[("a/", half.as_slice())]), "/").len(), half.len());
        assert!(parse_full_directory_index(&full_dir_index(&[("a/", half.as_slice()), ("b/", half.as_slice())]), "/").is_empty());
    }

    #[test]
    fn whole_file_and_base_game_names() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x.pak");
        std::fs::write(&p, legacy_pak_file("../../../HumanitZ/Content/", &["A.uasset", "B.uexp"])).unwrap();
        let log = Logger::new(dir.path());
        assert_eq!(
            read_pak_index(&p.to_string_lossy(), &log),
            vec!["../../../HumanitZ/Content/A.uasset", "../../../HumanitZ/Content/B.uexp"]
        );
        assert!(is_base_game_pak("pakchunk0-WindowsNoEditor.pak", "C:\\G\\Content\\Paks"));
        assert!(is_base_game_pak("pakchunk0-WindowsNoEditor_0_P.pak", "C:\\G\\Content\\Paks\\"));
        assert!(is_base_game_pak("global.utoc", "C:\\G\\Content\\Paks"));
        assert!(!is_base_game_pak("pakchunk99-MyMod_P.pak", "C:\\G\\Content\\Paks"));
        assert!(!is_base_game_pak("pakchunk99-WindowsNoEditor_P.pak", "C:\\G\\Content\\Paks"));
        assert!(!is_base_game_pak("pakchunk0-WindowsNoEditor.pak", "C:\\G\\Content\\Paks\\~mods"));
    }

    #[test]
    fn a_pak_that_cannot_be_read_is_an_error_one_not_understood_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let log = Logger::new(dir.path());
        let gone = dir.path().join("Gone_P.pak");
        assert!(try_read_pak_index(&gone.to_string_lossy(), &log).is_err());
        assert!(read_pak_index(&gone.to_string_lossy(), &log).is_empty());
        let odd = dir.path().join("Odd_P.pak");
        std::fs::write(&odd, vec![7u8; FOOTER_READ_SIZE * 2]).unwrap();
        assert_eq!(try_read_pak_index(&odd.to_string_lossy(), &log).unwrap(), Vec::<String>::new());
    }

    #[cfg(windows)]
    #[test]
    fn a_pak_that_cannot_be_read_says_why_as_node_did() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let log = Logger::new(dir.path());
        let message = |p: &str| crate::error::Error::from(try_read_pak_index(p, &log).unwrap_err()).message;
        // Its size is read first, as 1.x's statSync did.
        let gone = dir.path().join("Gone_P.pak").to_string_lossy().into_owned();
        assert_eq!(message(&gone), format!("ENOENT: no such file or directory, stat '{gone}'"));
        // One the game holds.
        let held = dir.path().join("Held_P.pak").to_string_lossy().into_owned();
        std::fs::write(&held, vec![7u8; FOOTER_READ_SIZE * 2]).unwrap();
        let _game = std::fs::OpenOptions::new().read(true).share_mode(0).open(&held).unwrap();
        let busy = format!("EBUSY: resource busy or locked, open '{held}'");
        assert_eq!(message(&held), busy);
        assert!(read_pak_index(&held, &log).is_empty());
        let logged = log.read_recent(10);
        assert!(logged.iter().any(|l| l.contains(&format!("Failed to parse PAK: {held} — {busy}"))), "{logged:?}");
    }
}
