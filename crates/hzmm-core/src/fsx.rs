//! File helpers with Node's behavior where it shows: text reads decode UTF-8
//! leniently (invalid bytes → U+FFFD, like `readFileSync(p, 'utf-8')`), JSON
//! is written the way JSON.stringify(v, null, n) writes it, dates are
//! Date.prototype.toISOString, and a failed operation's error names the call
//! and its paths the way Node's did (`ENOENT: no such file or directory,
//! open '<path>'`, see crate::error).

use crate::error::{fs_op_error, is_a_directory, not_a_directory, refused_by_node, Result};
use crate::node_path as np;
use serde::Serialize;
use std::io;
use std::path::Path;
use std::time::SystemTime;

/// `fs.readFileSync(p, 'utf-8')`.
pub fn read_text(path: impl AsRef<Path>) -> std::io::Result<String> {
    let path = path.as_ref();
    read_file(path, &path.to_string_lossy()).map(utf8_text)
}

/// Bytes as Node's utf-8 decoding gives them: invalid bytes become U+FFFD.
fn utf8_text(bytes: Vec<u8>) -> String {
    match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
    }
}

/// The two steps of fs.readFileSync on `path`, failing as Node reports them:
/// the open names the file (as `named`), the read does not.
fn read_file(path: &Path, named: &str) -> io::Result<Vec<u8>> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(|e| {
        // Windows won't open a folder as a file (access denied). Node opened
        // it, and the read that followed failed: EISDIR, `read`.
        if e.kind() == io::ErrorKind::PermissionDenied && path.is_dir() {
            return is_a_directory("read", None);
        }
        fs_op_error(e, "open", Some(named), None)
    })?;
    let mut bytes = Vec::new();
    // Room for the whole file at once, when it can be had.
    let _ = bytes.try_reserve_exact(file.metadata().map_or(0, |m| m.len() as usize));
    file.read_to_end(&mut bytes).map_err(|e| fs_op_error(e, "read", None, None))?;
    Ok(bytes)
}

/// The two steps of fs.writeFileSync on `path`, failing as Node reports
/// them, the open naming the file as `named`. `synced`: see [`write_synced`].
fn write_file(path: &Path, named: &str, content: &[u8], synced: bool) -> io::Result<()> {
    use std::io::Write;
    let mut file = open_write_at(path, named, false)?;
    file.write_all(content).map_err(|e| fs_op_error(e, "write", None, None))?;
    if synced {
        let _ = file.sync_all();
    }
    Ok(())
}

/// The file at `path` opened for writing, made if it is not there: emptied
/// first (Node's 'w' flag) or written on at its end (`append`, the 'a' flag).
/// A failure reads as Node's open did (`open '<path>'`).
pub fn open_write(path: &str, append: bool) -> io::Result<std::fs::File> {
    open_write_at(Path::new(path), path, append)
}

/// [`open_write`] of `path`, a failure naming it as `named`.
fn open_write_at(path: &Path, named: &str, append: bool) -> io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).append(append).truncate(!append);
    options.open(path).map_err(|e| {
        // A folder where the file would go: access denied to Windows, EISDIR
        // to Node (`open '<path>'`).
        if e.kind() == io::ErrorKind::PermissionDenied && path.is_dir() {
            return is_a_directory("open", Some(named));
        }
        fs_op_error(e, "open", Some(named), None)
    })
}

/// JSON.parse of a file (BOM not skipped, as JSON.parse does not).
pub fn read_json(path: impl AsRef<Path>) -> Result<serde_json::Value> {
    let text = read_text(path)?;
    Ok(serde_json::from_str(&text)?)
}

pub fn exists(path: impl AsRef<Path>) -> bool {
    path.as_ref().exists()
}

/// JSON.stringify(value, null, indent) (indent 0 = compact).
pub fn json_string<T: Serialize + ?Sized>(value: &T, indent: usize) -> String {
    if indent == 0 {
        return serde_json::to_string(value).unwrap_or_default();
    }
    let pad = " ".repeat(indent);
    let mut out = Vec::new();
    let fmt = serde_json::ser::PrettyFormatter::with_indent(pad.as_bytes());
    let mut ser = serde_json::Serializer::with_formatter(&mut out, fmt);
    if value.serialize(&mut ser).is_err() {
        return String::new();
    }
    String::from_utf8(out).unwrap_or_default()
}

/// Write `content` to `<path>.tmp`, then rename it over `path`; the tmp is
/// removed if the rename fails (target locked by the game, say). Neither a
/// crash nor the PC going off leaves `path` cut short or empty
/// ([`write_synced`]).
pub fn atomic_write(path: &str, content: &[u8]) -> Result<()> {
    atomic_write_at(path, content, str::to_string)
}

/// [`atomic_write`] handing Windows `at(p)` for each path `p` it works on,
/// an error naming `p` itself.
fn atomic_write_at(path: &str, content: &[u8], at: fn(&str) -> String) -> Result<()> {
    let tmp = format!("{path}.tmp");
    let (tmp_at, path_at) = (at(&tmp), at(path));
    write_file(Path::new(&tmp_at), &tmp, content, true)?;
    if let Err(e) = rename_at(Path::new(&tmp_at), Path::new(&path_at), &tmp, path) {
        let _ = std::fs::remove_file(&tmp_at);
        return Err(e.into());
    }
    Ok(())
}

/// Date.prototype.toISOString: `2026-12-15T03:04:05.123Z`. A year outside
/// 0..=9999 gets a sign and six digits (`+010000-01-01T00:00:00.000Z`).
pub fn iso_string(t: SystemTime) -> String {
    use chrono::Datelike;
    let dt: chrono::DateTime<chrono::Utc> = t.into();
    let rest = dt.format("-%m-%dT%H:%M:%S%.3fZ");
    match dt.year() {
        y @ 0..=9999 => format!("{y:04}{rest}"),
        y => format!("{}{:06}{rest}", if y < 0 { '-' } else { '+' }, y.unsigned_abs()),
    }
}

/// `new Date()`. Tests can pin it ([`clock::pin`]).
pub fn now() -> SystemTime {
    #[cfg(test)]
    if let Some(t) = clock::pinned() {
        return t;
    }
    SystemTime::now()
}

pub fn now_iso() -> String {
    iso_string(now())
}

/// Date.now().
pub fn now_ms() -> i64 {
    match now().duration_since(SystemTime::UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(e) => -(e.duration().as_millis() as i64),
    }
}

/// The time tests see (vi.setSystemTime), per test thread.
#[cfg(test)]
pub mod clock {
    use std::cell::Cell;
    use std::time::SystemTime;

    thread_local! {
        static PINNED: Cell<Option<SystemTime>> = const { Cell::new(None) };
    }

    /// Pin the clock at an ISO time (`2026-12-01T10:00:00.250Z`) until the guard drops.
    pub fn pin(iso: &str) -> Guard {
        let t: SystemTime = chrono::DateTime::parse_from_rfc3339(iso).unwrap().with_timezone(&chrono::Utc).into();
        PINNED.with(|p| p.set(Some(t)));
        Guard
    }

    pub(super) fn pinned() -> Option<SystemTime> {
        PINNED.with(|p| p.get())
    }

    pub struct Guard;

    impl Drop for Guard {
        fn drop(&mut self) {
            PINNED.with(|p| p.set(None));
        }
    }
}

/// stat.mtimeMs (None when the path can't be stat'ed).
pub fn mtime_ms(path: impl AsRef<Path>) -> Option<f64> {
    let m = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(match m.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(d) => d.as_secs_f64() * 1000.0,
        Err(e) => -(e.duration().as_secs_f64() * 1000.0),
    })
}

/// Directory entry names in on-disk order (fs.readdirSync).
pub fn read_dir_names(path: impl AsRef<Path>) -> std::io::Result<Vec<String>> {
    let path = path.as_ref();
    read_dir_names_at(path, &path.to_string_lossy())
}

/// [`read_dir_names`] of the folder at `path`, a failure naming it as `named`.
fn read_dir_names_at(path: &Path, named: &str) -> io::Result<Vec<String>> {
    let failed = |e| fs_op_error(e, "scandir", Some(named), None);
    #[cfg(test)]
    if let Some(fault::Outcome::Fail(e)) = fault::check(fault::Op::ReadDir, named, None) {
        return Err(failed(e));
    }
    let mut names = Vec::new();
    for entry in std::fs::read_dir(path).map_err(failed)? {
        names.push(entry.map_err(failed)?.file_name().to_string_lossy().into_owned());
    }
    Ok(names)
}

/// Directory entries with their types, in on-disk order
/// (`fs.readdirSync(p, { withFileTypes: true })`). A link or junction is
/// neither a file nor a folder here, as in Node.
pub fn read_dir_typed(path: impl AsRef<Path>) -> std::io::Result<Vec<(String, std::fs::FileType)>> {
    let path = path.as_ref();
    let failed = |e| fs_op_error(e, "scandir", Some(&path.to_string_lossy()), None);
    #[cfg(test)]
    if let Some(fault::Outcome::Fail(e)) = fault::check(fault::Op::ReadDir, &path.to_string_lossy(), None) {
        return Err(failed(e));
    }
    let mut out = Vec::new();
    for entry in std::fs::read_dir(path).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        out.push((entry.file_name().to_string_lossy().into_owned(), entry.file_type().map_err(failed)?));
    }
    Ok(out)
}

/// `len` random characters of [0-9a-z] (Math.random().toString(36).slice(2, 2 + len)).
pub fn rand_base36(len: usize) -> String {
    use rand::Rng;
    let mut rng = rand::rng();
    (0..len)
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

/// The characters that stand for the bytes 0x80..=0xFF of an editable text
/// (a private range of Unicode's, so nothing real is among them).
const BYTE_CHARS: u32 = 0xF700;

/// A file as text to edit. What is no UTF-8 in it (a comment its author
/// saved as GBK or ANSI) comes as characters that stand for those bytes, and
/// [`editable_bytes`] gives them back as they were.
pub fn editable_text(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len());
    for chunk in bytes.utf8_chunks() {
        text.push_str(chunk.valid());
        text.extend(chunk.invalid().iter().filter_map(|b| char::from_u32(BYTE_CHARS + u32::from(*b))));
    }
    text
}

/// The bytes of an edited text that [`editable_text`] made of a file.
pub fn editable_bytes(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(text.len());
    for c in text.chars() {
        match u32::from(c).checked_sub(BYTE_CHARS).and_then(|b| u8::try_from(b).ok()).filter(|b| *b >= 0x80) {
            Some(byte) => bytes.push(byte),
            None => bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
        }
    }
    bytes
}

// --- File operations the install flow moves things with -------------------
// They go through here so tests can make one fail the way Windows does (a
// file held by the game, a full disk, a move across drives).

/// fs.readFileSync (bytes).
pub fn read_bytes(path: &str) -> io::Result<Vec<u8>> {
    #[cfg(test)]
    if let Some(fault::Outcome::Fail(e)) = fault::check(fault::Op::Read, path, None) {
        return Err(fs_op_error(e, "open", Some(path), None));
    }
    read_file(Path::new(path), path)
}

/// fs.writeFileSync.
pub fn write_bytes(path: &str, content: &[u8]) -> io::Result<()> {
    write_bytes_at(Path::new(path), path, content, false)
}

/// [`write_bytes`] of a file about to take another's place, or whose other
/// copy is about to go: it is on the disk when this returns. Windows writes a
/// file's data out seconds later, but a rename or a delete may be on the disk
/// before that, and a PC that goes off in between comes back with zeros under
/// the name. Best effort, as [`flush`] is.
pub fn write_synced(path: &str, content: &[u8]) -> io::Result<()> {
    write_bytes_at(Path::new(path), path, content, true)
}

/// What [`write_synced`] does, for a file that was copied. Best effort: a
/// read-only file, or a drive that knows no such thing, is left to Windows.
pub fn flush(path: &str) {
    let _ = std::fs::OpenOptions::new().write(true).open(path).and_then(|file| file.sync_all());
}

/// [`write_bytes`] of the file at `path`, a failure (and a test's fault)
/// naming it as `named`.
fn write_bytes_at(path: &Path, named: &str, content: &[u8], synced: bool) -> io::Result<()> {
    #[cfg(test)]
    if let Some(o) = fault::check(fault::Op::Write, named, None) {
        return o.into_unit().map_err(|e| fs_op_error(e, "open", Some(named), None));
    }
    write_file(path, named, content, synced)
}

/// fs.renameSync.
pub fn rename(from: &str, to: &str) -> io::Result<()> {
    rename_at(Path::new(from), Path::new(to), from, to)
}

/// [`rename`] of `from_at` to `to_at`, a failure naming them as `from` and `to`.
fn rename_at(from_at: &Path, to_at: &Path, from: &str, to: &str) -> io::Result<()> {
    let failed = |e| fs_op_error(e, "rename", Some(from), Some(to));
    #[cfg(test)]
    if let Some(o) = fault::check(fault::Op::Rename, from, Some(to)) {
        return o.into_unit().map_err(failed);
    }
    std::fs::rename(from_at, to_at).map_err(failed)
}

/// fs.copyFileSync.
pub fn copy(from: &str, to: &str) -> io::Result<()> {
    let failed = |e| fs_op_error(e, "copyfile", Some(from), Some(to));
    #[cfg(test)]
    if let Some(o) = fault::check(fault::Op::Copy, from, Some(to)) {
        return o.into_unit().map_err(failed);
    }
    std::fs::copy(from, to).map(|_| ()).map_err(failed)
}

/// fs.copyFileSync with COPYFILE_EXCL: fails with EEXIST when `to` is there.
pub fn copy_excl(from: &str, to: &str) -> io::Result<()> {
    let failed = |e| fs_op_error(e, "copyfile", Some(from), Some(to));
    #[cfg(test)]
    if let Some(o) = fault::check(fault::Op::Copy, from, Some(to)) {
        return o.into_unit().map_err(failed);
    }
    std::fs::OpenOptions::new().write(true).create_new(true).open(to).map_err(failed)?;
    std::fs::copy(from, to).map(|_| ()).map_err(failed)
}

/// fs.lstatSync.
pub fn lstat(path: &str) -> io::Result<std::fs::Metadata> {
    let failed = |e| fs_op_error(e, "lstat", Some(path), None);
    #[cfg(test)]
    if let Some(fault::Outcome::Fail(e)) = fault::check(fault::Op::Lstat, path, None) {
        return Err(failed(e));
    }
    std::fs::symlink_metadata(path).map_err(failed)
}

/// fs.statSync: what the path leads to, through a link or junction.
pub fn stat(path: &str) -> io::Result<std::fs::Metadata> {
    std::fs::metadata(path).map_err(|e| fs_op_error(e, "stat", Some(path), None))
}

/// fs.mkdirSync(path, { recursive: true }). A name on the path that is taken
/// fails as Node's did, by what it leads to, always naming the path given: a
/// file is ENOTDIR (EEXIST when it is the path itself), and a link or
/// junction that leads nowhere (its folder deleted, its drive taken out)
/// fails as looking through it does, ENOENT.
pub fn mkdir_p(path: &str) -> io::Result<()> {
    mkdir_p_at(Path::new(path), path)
}

/// [`mkdir_p`] of the folder at `path`, a failure naming it as `named`.
fn mkdir_p_at(path: &Path, named: &str) -> io::Result<()> {
    std::fs::create_dir_all(path).map_err(|e| {
        if e.kind() == io::ErrorKind::AlreadyExists {
            if let Some(taken) = taken_name_error(path, named) {
                return taken;
            }
        }
        fs_op_error(e, "mkdir", Some(named), None)
    })
}

/// Why mkdir_p found a name taken, as Node's mkdirSync told it: it stats the
/// deepest name on `path` that is there (the path itself, else a folder
/// above it), through any link; the error names the path as `named`. None
/// where Windows' own EEXIST stands: a file at the path itself, or what is
/// a folder after all.
fn taken_name_error(path: &Path, named: &str) -> Option<io::Error> {
    for (up, at) in path.ancestors().enumerate() {
        if std::fs::symlink_metadata(at).is_err() {
            continue;
        }
        return match std::fs::metadata(at) {
            Err(e) => Some(fs_op_error(e, "mkdir", Some(named), None)),
            Ok(meta) if meta.is_dir() || up == 0 => None,
            Ok(_) => Some(not_a_directory("mkdir", Some(named))),
        };
    }
    None
}

/// fs.unlinkSync. Like Node on Windows, a read-only file is deleted too.
pub fn unlink(path: &str) -> io::Result<()> {
    let failed = |e| fs_op_error(e, "unlink", Some(path), None);
    #[cfg(test)]
    if let Some(o) = fault::check(fault::Op::Unlink, path, None) {
        return o.into_unit().map_err(failed);
    }
    unlink_raw(path).map_err(failed)
}

/// fs.rmSync(path, { force: true }), not recursive: a file goes, a link or
/// junction goes itself (never what it leads to), a path that is not there
/// is fine. A folder is refused and left exactly as it is, as Node refused
/// it (ERR_FS_EISDIR) before touching anything.
///
/// Failures are libuv's, on purpose: a file another program holds fails as
/// `EBUSY: resource busy or locked, rm '<path>'`, and a read-only file is
/// deleted. 1.x's Node 24 rmSync (C++) gave code EPERM and `EPERM,
/// Permission denied: \\?\<path> '\\?\<path>'` for a held file, and in
/// Electron 42 for a read-only one too.
pub fn rm(path: &str) -> io::Result<()> {
    let failed = |e| fs_op_error(e, "rm", Some(path), None);
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(fs_op_error(e, "lstat", Some(path), None)),
    };
    let ft = meta.file_type();
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        if ft.is_symlink_dir() {
            return std::fs::remove_dir(path).map_err(failed);
        }
    }
    if ft.is_dir() {
        let message = format!("Path is a directory: rm returned EISDIR (is a directory) {path}");
        return Err(refused_by_node(io::ErrorKind::IsADirectory, "ERR_FS_EISDIR", message));
    }
    match unlink_raw(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        r => r.map_err(failed),
    }
}

fn unlink_raw(path: &str) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            let Ok(meta) = std::fs::symlink_metadata(path) else {
                return Err(e);
            };
            let mut perms = meta.permissions();
            if !perms.readonly() {
                return Err(e);
            }
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            std::fs::set_permissions(path, perms)?;
            std::fs::remove_file(path)
        }
        r => r,
    }
}

/// fs.rmSync(path, { recursive: true, force: true }): a file, a folder with
/// everything in it, or nothing when the path is not there. A failure names
/// the path given (`rm '<path>'`), not the file inside that held on.
///
/// As [`rm`]: a held file fails as EBUSY, named by the path given, and
/// read-only files go (on any drive), where 1.x's Node 24 rmSync gave EPERM
/// (`EPERM, Permission denied: \\?\<path> '\\?\<path>'`).
pub fn rm_rf(path: &str) -> io::Result<()> {
    let failed = |e| fs_op_error(e, "rm", Some(path), None);
    #[cfg(test)]
    if let Some(o) = fault::check(fault::Op::Remove, path, None) {
        return o.into_unit().map_err(failed);
    }
    rm_rf_raw(path).map_err(failed)
}

fn rm_rf_raw(path: &str) -> io::Result<()> {
    let ignore_missing = |r: io::Result<()>| match r {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        r => r,
    };
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let ft = meta.file_type();
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        if ft.is_symlink_dir() {
            return ignore_missing(std::fs::remove_dir(path));
        }
    }
    if ft.is_dir() {
        match std::fs::remove_dir_all(path) {
            // std deletes a read-only file or folder through a POSIX delete,
            // which FAT32, exFAT and some network shares lack, and the delete
            // it falls back to refuses one: clear the attribute on what is
            // left, as unlink_raw does for one file, and go again.
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                clear_readonly_tree(Path::new(path));
                ignore_missing(std::fs::remove_dir_all(path))
            }
            r => ignore_missing(r),
        }
    } else {
        ignore_missing(unlink_raw(path))
    }
}

/// Clears the read-only attribute of `root` and of everything in it, never
/// through a link or junction (those are neither files nor folders here).
/// Best effort.
fn clear_readonly_tree(root: &Path) {
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        clear_readonly(&dir);
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            match entry.file_type() {
                Ok(ft) if ft.is_dir() => dirs.push(entry.path()),
                Ok(ft) if ft.is_file() => clear_readonly(&entry.path()),
                _ => {}
            }
        }
    }
}

fn clear_readonly(path: &Path) {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return };
    let mut perms = meta.permissions();
    if perms.readonly() {
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        let _ = std::fs::set_permissions(path, perms);
    }
}

/// rm_rf with Node's `maxRetries` / `retryDelay`: a file or folder held
/// for a moment (a scanner, the indexer) is tried again, waiting longer each time.
pub fn rm_rf_retry(path: &str, max_retries: u32, retry_delay_ms: u64) -> io::Result<()> {
    #[cfg(test)]
    let retry_delay_ms = retry_delay_ms / 50;
    let mut attempt = 0u32;
    loop {
        match rm_rf(path) {
            Ok(()) => return Ok(()),
            Err(e) => {
                let retryable =
                    matches!(crate::error::io_code(&e), Some("EBUSY" | "EMFILE" | "ENFILE" | "ENOTEMPTY" | "EPERM"));
                if !retryable || attempt >= max_retries {
                    return Err(e);
                }
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(retry_delay_ms * u64::from(attempt)));
            }
        }
    }
}

// --- Paths as Node's fs hands them to Windows -------------------------------
// Node's fs calls give Windows the `\\?\` form of a path
// (node_path::to_namespaced_path), in which every name is taken as written.
// A plain path loses the dots and spaces at the end of its last name, and
// the dot of a folder name inside it that ends in just one dot
// (`Scripts.\config.lua` is `Scripts\config.lua`, where `Two..\` and `Sp \`
// are kept): handed a path through such a name, the calls above find
// another file or none, or make one in another folder. These make their
// call on the `\\?\` form; an error names the path as given, as Node's did,
// and a test's fault hook sees it so.

/// [`read_dir_names`] as Node's fs.readdirSync made it.
pub fn read_dir_names_namespaced(path: &str) -> io::Result<Vec<String>> {
    read_dir_names_at(Path::new(&np::to_namespaced_path(path)), path)
}

/// [`stat`] as Node's fs.statSync made it.
pub fn stat_namespaced(path: &str) -> io::Result<std::fs::Metadata> {
    std::fs::metadata(np::to_namespaced_path(path)).map_err(|e| fs_op_error(e, "stat", Some(path), None))
}

/// [`read_bytes`] as Node's fs.readFileSync(p) made it.
pub fn read_bytes_namespaced(path: &str) -> io::Result<Vec<u8>> {
    read_file(Path::new(&np::to_namespaced_path(path)), path)
}

/// [`atomic_write`] with Node's fs.writeFileSync and fs.renameSync: the tmp
/// and the file are both handed over in their `\\?\` forms.
pub fn atomic_write_namespaced(path: &str, content: &[u8]) -> Result<()> {
    atomic_write_at(path, content, np::to_namespaced_path)
}

/// [`mkdir_p`] as Node's fs.mkdirSync(p, { recursive: true }) made it.
pub fn mkdir_p_namespaced(path: &str) -> io::Result<()> {
    mkdir_p_at(Path::new(&np::to_namespaced_path(path)), path)
}

/// [`write_bytes`] as Node's fs.writeFileSync made it.
pub fn write_bytes_namespaced(path: &str, content: &[u8]) -> io::Result<()> {
    write_bytes_at(Path::new(&np::to_namespaced_path(path)), path, content, false)
}

/// [`rename`] as Node's fs.renameSync made it.
pub fn rename_namespaced(from: &str, to: &str) -> io::Result<()> {
    rename_at(Path::new(&np::to_namespaced_path(from)), Path::new(&np::to_namespaced_path(to)), from, to)
}

/// Test-only fault injection for the operations above, per test thread.
#[cfg(test)]
pub mod fault {
    use std::cell::RefCell;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Op {
        Rename,
        Copy,
        Lstat,
        Unlink,
        Remove,
        ReadDir,
        Read,
        Write,
    }

    pub enum Outcome {
        /// The operation fails with this error.
        Fail(std::io::Error),
        /// The operation reports success without doing anything.
        Skip,
    }

    impl Outcome {
        pub(super) fn into_unit(self) -> std::io::Result<()> {
            match self {
                Outcome::Fail(e) => Err(e),
                Outcome::Skip => Ok(()),
            }
        }
    }

    type Hook = Box<dyn FnMut(Op, &str, Option<&str>) -> Option<Outcome>>;

    thread_local! {
        static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
    }

    /// Install a hook until the returned guard drops. It must not call back
    /// into fsx (use std::fs).
    pub fn set(hook: impl FnMut(Op, &str, Option<&str>) -> Option<Outcome> + 'static) -> Guard {
        HOOK.with(|h| *h.borrow_mut() = Some(Box::new(hook)));
        Guard
    }

    pub struct Guard;

    impl Drop for Guard {
        fn drop(&mut self) {
            HOOK.with(|h| *h.borrow_mut() = None);
        }
    }

    /// A Windows error: 17 = EXDEV, 32 = EBUSY, 112 = ENOSPC, 5 = EPERM.
    pub fn os(code: i32) -> Option<Outcome> {
        Some(Outcome::Fail(std::io::Error::from_raw_os_error(code)))
    }

    pub(super) fn check(op: Op, a: &str, b: Option<&str>) -> Option<Outcome> {
        HOOK.with(|h| h.borrow_mut().as_mut().and_then(|f| f(op, a, b)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stringify_like_js() {
        let v = serde_json::json!([{ "mod_name": "A", "mod_enabled": true }, []]);
        assert_eq!(
            json_string(&v, 4),
            "[\n    {\n        \"mod_name\": \"A\",\n        \"mod_enabled\": true\n    },\n    []\n]"
        );
        assert_eq!(json_string(&serde_json::json!({}), 2), "{}");
        assert_eq!(json_string(&serde_json::json!({ "a": [1] }), 0), "{\"a\":[1]}");
    }

    #[test]
    fn iso_dates() {
        let at = |ms: u64| SystemTime::UNIX_EPOCH + std::time::Duration::from_millis(ms);
        assert_eq!(iso_string(at(1_700_000_000_123)), "2023-11-14T22:13:20.123Z");
        // Past year 9999, as JS writes it: a sign and six digits.
        assert_eq!(iso_string(at(253_402_300_799_999)), "9999-12-31T23:59:59.999Z");
        assert_eq!(iso_string(at(253_402_300_800_000)), "+010000-01-01T00:00:00.000Z");
        let before = SystemTime::UNIX_EPOCH - std::time::Duration::from_millis(11_644_473_600_000);
        assert_eq!(iso_string(before), "1601-01-01T00:00:00.000Z");
    }

    #[test]
    fn a_failure_names_the_call_and_its_paths_as_node_did() {
        let dir = tempfile::tempdir().unwrap();
        let p = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
        let (gone, file, copy_to) = (p("gone"), p("file.txt"), p("copy.txt"));
        std::fs::write(&file, "x").unwrap();
        let message = |r: io::Result<()>| crate::error::Error::from(r.unwrap_err()).message;
        let enoent = "ENOENT: no such file or directory";
        assert_eq!(message(read_text(&gone).map(drop)), format!("{enoent}, open '{gone}'"));
        assert_eq!(message(read_bytes(&gone).map(drop)), format!("{enoent}, open '{gone}'"));
        assert_eq!(message(rename(&gone, &file)), format!("{enoent}, rename '{gone}' -> '{file}'"));
        assert_eq!(message(copy(&gone, &copy_to)), format!("{enoent}, copyfile '{gone}' -> '{copy_to}'"));
        assert_eq!(message(read_dir_names(&gone).map(drop)), format!("{enoent}, scandir '{gone}'"));
        assert_eq!(message(read_dir_typed(&gone).map(drop)), format!("{enoent}, scandir '{gone}'"));
        assert_eq!(message(unlink(&gone)), format!("{enoent}, unlink '{gone}'"));
        assert_eq!(message(lstat(&gone).map(drop)), format!("{enoent}, lstat '{gone}'"));
        assert_eq!(message(stat(&gone).map(drop)), format!("{enoent}, stat '{gone}'"));
        assert_eq!(message(copy_excl(&file, &file)), format!("EEXIST: file already exists, copyfile '{file}' -> '{file}'"));
        assert_eq!(message(mkdir_p(&file)), format!("EEXIST: file already exists, mkdir '{file}'"));
        // A file where a folder of the path should be: ENOTDIR, the path given named.
        for under in [p("file.txt\\sub"), p("file.txt\\sub\\x")] {
            let err = crate::error::Error::from(mkdir_p(&under).unwrap_err());
            assert_eq!((err.code, err.message), (Some("ENOTDIR"), format!("ENOTDIR: not a directory, mkdir '{under}'")));
        }
        assert_eq!(message(write_bytes(&p("gone\\new.txt"), b"x")), format!("{enoent}, open '{}'", p("gone\\new.txt")));
        // A folder where a file was meant: EISDIR, as Node 24 has it (the
        // write's open names the path, the read does not).
        let folder = p("folder");
        std::fs::create_dir(&folder).unwrap();
        let eisdir = "EISDIR: illegal operation on a directory";
        let err = crate::error::Error::from(write_bytes(&folder, b"x").unwrap_err());
        assert_eq!((err.code, err.message), (Some("EISDIR"), format!("{eisdir}, open '{folder}'")));
        assert_eq!(message(read_bytes(&folder).map(drop)), format!("{eisdir}, read"));
        assert_eq!(message(read_text(&folder).map(drop)), format!("{eisdir}, read"));
        assert!(Path::new(&folder).is_dir());
        // A file that can't be written over is not taken for a folder.
        let read_only = p("read-only.txt");
        std::fs::write(&read_only, "x").unwrap();
        let mut perms = std::fs::metadata(&read_only).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&read_only, perms).unwrap();
        assert_eq!(message(write_bytes(&read_only, b"y")), format!("EPERM: operation not permitted, open '{read_only}'"));
        unlink(&read_only).unwrap();
        // The error is still the OS error underneath: its kind and its code.
        let err = rename(&gone, &file).unwrap_err();
        assert_eq!((err.kind(), crate::error::io_code(&err)), (io::ErrorKind::NotFound, Some("ENOENT")));
        // A failure a test makes reads like a real one.
        let _g = fault::set(|op, _, _| matches!(op, fault::Op::Copy | fault::Op::Remove).then(|| fault::os(32)).flatten());
        assert_eq!(message(copy(&file, &copy_to)), format!("EBUSY: resource busy or locked, copyfile '{file}' -> '{copy_to}'"));
        let err = crate::error::Error::from(rm_rf(&gone).unwrap_err());
        assert_eq!((err.code, err.message), (Some("EBUSY"), format!("EBUSY: resource busy or locked, rm '{gone}'")));
    }

    /// As Node's fs, the namespaced calls find a name that ends in a dot or a
    /// space as itself, where a plain path finds the name without them, and
    /// an error names the path as given, not its `\\?\` form.
    #[cfg(windows)]
    #[test]
    fn namespaced_calls_keep_trailing_dots_and_spaces_and_name_the_path_given() {
        let dir = tempfile::tempdir().unwrap();
        let p = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
        let ns = |name: &str| np::to_namespaced_path(&p(name));
        let message = |r: io::Result<()>| crate::error::Error::from(r.unwrap_err()).message;
        std::fs::write(p("notes.ini"), "plain").unwrap();
        std::fs::write(ns("notes.ini."), "dotted").unwrap();
        std::fs::write(ns("notes.ini "), "spaced").unwrap();
        std::fs::create_dir(ns("Logs.")).unwrap();
        std::fs::write(ns("Logs.\\run.log"), "x").unwrap();

        assert_eq!(read_text(p("notes.ini.")).unwrap(), "plain");
        assert_eq!(read_bytes_namespaced(&p("notes.ini.")).unwrap(), b"dotted");
        assert_eq!(read_bytes_namespaced(&p("notes.ini ")).unwrap(), b"spaced");
        assert_eq!(stat_namespaced(&p("notes.ini.")).unwrap().len(), 6);
        assert!(stat_namespaced(&p("Logs.")).unwrap().is_dir());
        assert_eq!(read_dir_names_namespaced(&p("Logs.")).unwrap(), ["run.log"]);
        assert_eq!(message(stat(&p("Logs.")).map(drop)), format!("ENOENT: no such file or directory, stat '{}'", p("Logs.")));

        atomic_write_namespaced(&p("notes.ini."), b"saved").unwrap();
        atomic_write_namespaced(&p("Logs.\\run.log"), b"y").unwrap();
        assert_eq!(std::fs::read_to_string(ns("notes.ini.")).unwrap(), "saved");
        assert_eq!(std::fs::read_to_string(ns("Logs.\\run.log")).unwrap(), "y");
        assert_eq!(std::fs::read_to_string(p("notes.ini")).unwrap(), "plain");

        let enoent = "ENOENT: no such file or directory";
        let gone = p("gone.");
        assert_eq!(message(read_bytes_namespaced(&gone).map(drop)), format!("{enoent}, open '{gone}'"));
        assert_eq!(message(stat_namespaced(&gone).map(drop)), format!("{enoent}, stat '{gone}'"));
        assert_eq!(message(read_dir_names_namespaced(&gone).map(drop)), format!("{enoent}, scandir '{gone}'"));
        assert_eq!(atomic_write_namespaced(&p("gone.\\x.ini"), b"x").unwrap_err().message, format!("{enoent}, open '{gone}\\x.ini.tmp'"));
        assert_eq!(message(read_bytes_namespaced(&p("Logs.")).map(drop)), "EISDIR: illegal operation on a directory, read");
        // A rename that fails names both paths as given, and the tmp goes.
        let target = p("notes.ini.");
        let _g = fault::set(|op, _, _| (op == fault::Op::Rename).then(|| fault::os(32)).flatten());
        let err = atomic_write_namespaced(&target, b"lost").unwrap_err();
        assert_eq!(err.message, format!("EBUSY: resource busy or locked, rename '{target}.tmp' -> '{target}'"));
        assert!(!Path::new(&ns("notes.ini..tmp")).exists());
        assert_eq!(std::fs::read_to_string(ns("notes.ini.")).unwrap(), "saved");
    }

    /// What a plain path loses (the dots and spaces at the end of its last
    /// name, the dot of a folder name inside it that ends in just one dot),
    /// and a write-back (mkdir -p, the tmp's write, the rename) made as
    /// Node's fs made it: through a folder whose name ends in a dot it
    /// reaches that folder, made if it is not there, never the one named
    /// without the dot. A failure names the path as given, a test's fault
    /// hook sees it so, and a failed rename leaves the tmp, as Node's
    /// renameSync did.
    #[cfg(windows)]
    #[test]
    fn a_write_back_through_a_folder_whose_name_ends_in_a_dot_reaches_that_folder() {
        let dir = tempfile::tempdir().unwrap();
        let p = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
        let ns = |name: &str| np::to_namespaced_path(&p(name));
        let read = |name: &str| std::fs::read_to_string(ns(name)).unwrap();
        let message = |r: io::Result<()>| crate::error::Error::from(r.unwrap_err()).message;
        for folder in ["Scripts", "Scripts.", "Two..", "Sp "] {
            std::fs::create_dir(ns(folder)).unwrap();
            std::fs::write(ns(&format!("{folder}\\config.lua")), folder).unwrap();
        }
        std::fs::write(p("notes.ini"), "plain").unwrap();
        assert_eq!(read_text(p("Scripts.\\config.lua")).unwrap(), "Scripts");
        assert_eq!(read_text(p("Two..\\config.lua")).unwrap(), "Two..");
        assert_eq!(read_text(p("Sp \\config.lua")).unwrap(), "Sp ");
        assert_eq!(read_text(p("notes.ini. .")).unwrap(), "plain");

        let (target, tmp) = (p("Scripts.\\config.lua"), p("Scripts.\\config.lua.tmp"));
        mkdir_p_namespaced(&p("Scripts.")).unwrap();
        write_bytes_namespaced(&tmp, b"restored").unwrap();
        rename_namespaced(&tmp, &target).unwrap();
        assert_eq!(read("Scripts.\\config.lua"), "restored");
        assert_eq!(read("Scripts\\config.lua"), "Scripts");
        mkdir_p_namespaced(&p("New.\\Deep.")).unwrap();
        assert_eq!(read_dir_names_namespaced(&p("New.")).unwrap(), ["Deep."]);
        assert!(!Path::new(&p("New")).exists());

        std::fs::write(ns("File."), "x").unwrap();
        let (under, file) = (p("File.\\sub"), p("File."));
        assert_eq!(message(mkdir_p_namespaced(&under)), format!("ENOTDIR: not a directory, mkdir '{under}'"));
        assert_eq!(message(mkdir_p_namespaced(&file)), format!("EEXIST: file already exists, mkdir '{file}'"));
        let (gone, folder) = (p("Gone.\\config.lua.tmp"), p("Scripts."));
        assert_eq!(message(write_bytes_namespaced(&gone, b"x")), format!("ENOENT: no such file or directory, open '{gone}'"));
        let eisdir = format!("EISDIR: illegal operation on a directory, open '{folder}'");
        assert_eq!(message(write_bytes_namespaced(&folder, b"x")), eisdir);
        let enoent = format!("ENOENT: no such file or directory, rename '{gone}' -> '{target}'");
        assert_eq!(message(rename_namespaced(&gone, &target)), enoent);

        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let hook_seen = seen.clone();
        let _g = fault::set(move |op, a, b| {
            hook_seen.borrow_mut().push((op, a.to_string(), b.map(str::to_string)));
            (op == fault::Op::Rename).then(|| fault::os(32)).flatten()
        });
        write_bytes_namespaced(&tmp, b"lost").unwrap();
        let ebusy = format!("EBUSY: resource busy or locked, rename '{tmp}' -> '{target}'");
        assert_eq!(message(rename_namespaced(&tmp, &target)), ebusy);
        assert_eq!(*seen.borrow(), [(fault::Op::Write, tmp.clone(), None), (fault::Op::Rename, tmp.clone(), Some(target.clone()))]);
        assert_eq!(read("Scripts.\\config.lua.tmp"), "lost");
        assert_eq!(read("Scripts.\\config.lua"), "restored");
    }

    #[cfg(windows)]
    #[test]
    fn mkdir_through_a_junction_that_leads_nowhere_is_enoent_as_in_node() {
        let dir = tempfile::tempdir().unwrap();
        let p = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
        // A Mods folder moved to another drive behind a junction, and that
        // folder gone (deleted, or its drive taken out).
        let (elsewhere, link) = (p("elsewhere"), p("Mods"));
        std::fs::create_dir(&elsewhere).unwrap();
        crate::test_util::make_junction(&link, &elsewhere);
        std::fs::remove_dir(&elsewhere).unwrap();
        for path in [link.clone(), p("Mods\\Cool"), p("Mods\\Cool\\Scripts")] {
            // Windows finds the junction's name taken; Node looked through it.
            assert_eq!(std::fs::create_dir_all(&path).unwrap_err().raw_os_error(), Some(183), "{path}");
            let err = crate::error::Error::from(mkdir_p(&path).unwrap_err());
            assert_eq!((err.code, err.message), (Some("ENOENT"), format!("ENOENT: no such file or directory, mkdir '{path}'")));
        }
        // Nothing was made, through the junction or in its place.
        assert!(!Path::new(&elsewhere).exists());
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        // Where the junction leads again, the folders are made through it.
        std::fs::create_dir(&elsewhere).unwrap();
        mkdir_p(&p("Mods\\Cool\\Scripts")).unwrap();
        assert!(Path::new(&p("elsewhere\\Cool\\Scripts")).is_dir());
    }

    #[test]
    fn a_file_opened_for_writing_is_emptied_or_written_on() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let p = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
        let file = p("part.zip");
        open_write(&file, false).unwrap().write_all(b"first").unwrap();
        open_write(&file, true).unwrap().write_all(b" more").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "first more");
        open_write(&file, false).unwrap().write_all(b"again").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "again");
        // Where it can't be opened, the error is Node's open.
        let message = |r: io::Result<std::fs::File>| crate::error::Error::from(r.unwrap_err()).message;
        let gone = p("gone\\part.zip");
        assert_eq!(message(open_write(&gone, true)), format!("ENOENT: no such file or directory, open '{gone}'"));
        let folder = p("folder");
        std::fs::create_dir(&folder).unwrap();
        assert_eq!(message(open_write(&folder, false)), format!("EISDIR: illegal operation on a directory, open '{folder}'"));
    }

    #[test]
    fn rm_takes_a_file_or_a_link_never_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let p = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
        // Nothing there: nothing to do.
        rm(&p("gone")).unwrap();
        // A file goes, a read-only one too.
        let file = p("file.tmp");
        std::fs::write(&file, "x").unwrap();
        let mut perms = std::fs::metadata(&file).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&file, perms).unwrap();
        rm(&file).unwrap();
        assert!(!Path::new(&file).exists());
        // A folder stays, with what it holds; the refusal reads as Node's.
        let folder = p("folder.tmp");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(p("folder.tmp\\kept.txt"), "x").unwrap();
        let refused = rm(&folder).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::IsADirectory);
        let refused = crate::error::Error::from(refused);
        assert_eq!(
            (refused.code, refused.message),
            (Some("ERR_FS_EISDIR"), format!("Path is a directory: rm returned EISDIR (is a directory) {folder}"))
        );
        assert!(Path::new(&p("folder.tmp\\kept.txt")).exists());
        // A junction goes itself; what it leads to stays.
        let link = p("link.tmp");
        crate::test_util::make_junction(&link, &folder);
        rm(&link).unwrap();
        assert!(!Path::new(&link).exists());
        assert!(Path::new(&p("folder.tmp\\kept.txt")).exists());
    }

    fn set_readonly(path: &str) {
        let mut perms = std::fs::symlink_metadata(path).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(path, perms).unwrap();
    }

    fn is_readonly(path: &str) -> bool {
        std::fs::symlink_metadata(path).unwrap().permissions().readonly()
    }

    #[cfg(windows)]
    #[test]
    fn a_held_file_fails_as_ebusy_named_by_the_path_given() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let p = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
        let folder = p("Mod");
        let file = p("Mod\\Cool_P.pak");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(&file, "x").unwrap();
        // Opened with no sharing, as a program that holds the file on.
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&file).unwrap();
        let busy = |r: io::Result<()>| {
            let e = crate::error::Error::from(r.unwrap_err());
            (e.code, e.message)
        };
        let ebusy = "EBUSY: resource busy or locked";
        assert_eq!(busy(rm(&file)), (Some("EBUSY"), format!("{ebusy}, rm '{file}'")));
        assert_eq!(busy(rm_rf(&file)), (Some("EBUSY"), format!("{ebusy}, rm '{file}'")));
        assert_eq!(busy(rm_rf(&folder)), (Some("EBUSY"), format!("{ebusy}, rm '{folder}'")));
        // As Node 24's fs.unlinkSync wrote it (measured), the same text std's
        // remove_file gives once named with fs_op_error.
        assert_eq!(busy(unlink(&file)), (Some("EBUSY"), format!("{ebusy}, unlink '{file}'")));
        let removed = std::fs::remove_file(&file).map_err(|e| fs_op_error(e, "unlink", Some(&file), None));
        assert_eq!(busy(removed), (Some("EBUSY"), format!("{ebusy}, unlink '{file}'")));
        assert!(Path::new(&file).exists());
        drop(held);
        rm_rf(&folder).unwrap();
        assert!(!Path::new(&folder).exists());
    }

    #[test]
    fn read_only_files_and_folders_go_with_their_folder() {
        let dir = tempfile::tempdir().unwrap();
        let p = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
        let folder = p("_hzmm_7z_temp");
        std::fs::create_dir_all(p("_hzmm_7z_temp\\docs")).unwrap();
        for f in ["_hzmm_7z_temp\\readme.txt", "_hzmm_7z_temp\\docs\\license.txt"] {
            std::fs::write(p(f), "x").unwrap();
            set_readonly(&p(f));
        }
        set_readonly(&p("_hzmm_7z_temp\\docs"));
        rm_rf(&folder).unwrap();
        assert!(!Path::new(&folder).exists());
    }

    #[test]
    fn clearing_read_only_reaches_everything_under_a_folder_but_no_link() {
        let dir = tempfile::tempdir().unwrap();
        let p = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
        std::fs::create_dir_all(p("root\\a\\b")).unwrap();
        std::fs::create_dir_all(p("elsewhere")).unwrap();
        let files = ["root\\top.txt", "root\\a\\mid.txt", "root\\a\\b\\deep.txt", "elsewhere\\theirs.txt"];
        for f in files {
            std::fs::write(p(f), "x").unwrap();
            set_readonly(&p(f));
        }
        for d in ["root", "root\\a", "root\\a\\b"] {
            set_readonly(&p(d));
        }
        // A junction in the folder leads out of it: what it leads to is not
        // the folder's.
        crate::test_util::make_junction(&p("root\\link"), &p("elsewhere"));
        clear_readonly_tree(Path::new(&p("root")));
        for path in ["root", "root\\a", "root\\a\\b", "root\\top.txt", "root\\a\\mid.txt", "root\\a\\b\\deep.txt"] {
            assert!(!is_readonly(&p(path)), "{path}");
        }
        assert!(is_readonly(&p("elsewhere\\theirs.txt")));
        // The junction goes itself; what it leads to stays.
        rm_rf(&p("root")).unwrap();
        assert!(!Path::new(&p("root")).exists());
        assert!(Path::new(&p("elsewhere\\theirs.txt")).exists());
    }
}
