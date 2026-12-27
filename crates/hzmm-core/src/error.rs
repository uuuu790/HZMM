//! One error type for the whole core.
//!
//! The Electron build threw `Error(message)` everywhere and the renderer showed
//! `err.message`; a few errors carried extra fields (an install's partial
//! result, a retained backup) and some callers branched on Node's `err.code`
//! (`EPERM`, `EBUSY`, `EXDEV`...). [`Error`] keeps exactly that: a message, an
//! optional Node-style code, and the optional install extras.
//!
//! An OS error made into an [`Error`] reads the way Node's fs wrote it: the
//! code, libuv's fixed English text and, for an operation made through fsx
//! or named with [`fs_op_error`], the call and its paths (`EBUSY: resource
//! busy or locked, rename 'a' -> 'b'`). Never Windows' own text, which comes
//! in the player's language and names no file: to keep it out of what is
//! shown or logged, use `Error::from(e).message`, never the io::Error's own
//! Display. One libuv has no name for is `UNKNOWN: unknown error`, as in
//! Node; with no call or path to tell it by, it keeps Windows' number. A
//! program that would not start reads as Node's spawn error did (`spawn
//! <file> ENOENT`, `spawn_error`).

use crate::types::InstalledArchive;
use std::fmt;

#[derive(Debug, Clone, Default)]
pub struct Error {
    pub message: String,
    /// Node-style errno name for file-system errors (`ENOENT`, `EPERM`, ...).
    pub code: Option<&'static str>,
    pub extra: Option<Box<InstallExtra>>,
}

/// What an install failure still reports (InstallError in the TS build).
#[derive(Debug, Clone, Default)]
pub struct InstallExtra {
    pub installed: Option<Vec<InstalledArchive>>,
    pub backup_retained: Option<String>,
    /// A move across drives that failed and could not be undone: where the
    /// whole copy of what it was moving still is.
    pub copy_kept_at: Option<String>,
    /// The HTTP status of a refused API call (nexusApiRequest's `statusCode`):
    /// callers classify on it, the message is for the player.
    pub status: Option<u16>,
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    pub fn msg(message: impl Into<String>) -> Self {
        Error { message: message.into(), code: None, extra: None }
    }

    pub fn with_code(mut self, code: &'static str) -> Self {
        self.code = Some(code);
        self
    }

    pub fn extra_mut(&mut self) -> &mut InstallExtra {
        self.extra.get_or_insert_with(Default::default)
    }

    pub fn is_code(&self, code: &str) -> bool {
        self.code == Some(code)
    }

    /// The HTTP status an API refusal carried, if any.
    pub fn status(&self) -> Option<u16> {
        self.extra.as_ref().and_then(|x| x.status)
    }

    pub fn with_status(mut self, status: u16) -> Self {
        self.extra_mut().status = Some(status);
        self
    }

    /// Prefix the message (`"context: message"`), keeping code and extras.
    pub fn context(mut self, prefix: impl fmt::Display) -> Self {
        self.message = format!("{prefix}: {}", self.message);
        self
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

/// Node's errno name for a Windows / POSIX io error, so ported code can keep
/// branching on the same codes the TypeScript did. The Windows errors map as
/// libuv maps them (uv_translate_sys_error); one libuv has no name for is
/// None here and `UNKNOWN` in an [`Error`]. An error that is not the OS's
/// (made from an ErrorKind) goes by its kind.
pub fn io_code(err: &std::io::Error) -> Option<&'static str> {
    use std::io::ErrorKind as K;
    if let Some(op) = fs_op(err) {
        return io_code(&op.err);
    }
    if let Some(refusal) = node_refusal(err) {
        return Some(refusal.code);
    }
    // Windows' number alone decides: std files some numbers libuv has no
    // name for under a kind that has one (a network share that is not there
    // is NotFound to std, UNKNOWN to Node).
    #[cfg(windows)]
    if let Some(raw) = err.raw_os_error() {
        return uv_code(raw);
    }
    match err.kind() {
        K::NotFound => Some("ENOENT"),
        K::PermissionDenied => Some("EPERM"),
        K::AlreadyExists => Some("EEXIST"),
        K::DirectoryNotEmpty => Some("ENOTEMPTY"),
        K::NotADirectory => Some("ENOTDIR"),
        K::IsADirectory => Some("EISDIR"),
        K::CrossesDevices => Some("EXDEV"),
        K::StorageFull => Some("ENOSPC"),
        K::ResourceBusy => Some("EBUSY"),
        K::InvalidFilename => Some("EINVAL"),
        _ => None,
    }
}

/// libuv's name for a Windows error number (uv_translate_sys_error).
#[cfg(windows)]
fn uv_code(raw: i32) -> Option<&'static str> {
    match raw {
        2 | 3 | 15 | 123 | 126 | 161 | 203 | 4392 => Some("ENOENT"),
        740 | 998 | 1920 => Some("EACCES"),
        5 | 1314 => Some("EPERM"),
        32 | 33 | 231 => Some("EBUSY"),
        17 => Some("EXDEV"),
        80 | 183 => Some("EEXIST"),
        145 => Some("ENOTEMPTY"),
        // A file listed as a folder: libuv's scandir says ENOTDIR itself
        // (its table has ENOENT, which Node's rmdir of a file gives).
        267 => Some("ENOTDIR"),
        39 | 82 | 112 | 277 | 1100 => Some("ENOSPC"),
        206 => Some("ENAMETOOLONG"),
        87 | 13 | 122 | 1464 | 4390 => Some("EINVAL"),
        1 => Some("EISDIR"),
        4 => Some("EMFILE"),
        6 | 1004 => Some("EBADF"),
        8 | 14 => Some("ENOMEM"),
        19 => Some("EROFS"),
        23 | 31 | 110 | 156 | 205 | 1101 | 1102 | 1103 | 1104 | 1106 | 1111 | 1117 | 1129 | 1165 | 1166 | 1393 => Some("EIO"),
        50 => Some("ENOTSUP"),
        109 => Some("EOF"),
        111 => Some("EFAULT"),
        121 => Some("ETIMEDOUT"),
        193 => Some("EFTYPE"),
        208 => Some("E2BIG"),
        230 | 233 => Some("EPIPE"),
        232 => Some("EAGAIN"),
        995 => Some("ECANCELED"),
        1113 => Some("ECHARSET"),
        1921 => Some("ELOOP"),
        // A folder on a network drive that went away.
        64 => Some("ECONNRESET"),
        1225 => Some("ECONNREFUSED"),
        1231 => Some("ENETUNREACH"),
        1232 => Some("EHOSTUNREACH"),
        1236 => Some("ECONNABORTED"),
        2250 => Some("ENOTCONN"),
        // Anything else, busy ones too (a file another program has mapped
        // into memory, written over: 1224), is UNKNOWN to Node.
        _ => None,
    }
}

/// libuv's text for a Node errno name (uv_strerror), what Node's message has
/// after the code.
fn uv_description(code: &str) -> &'static str {
    match code {
        "E2BIG" => "argument list too long",
        "EACCES" => "permission denied",
        "EAGAIN" => "resource temporarily unavailable",
        "EBADF" => "bad file descriptor",
        "EBUSY" => "resource busy or locked",
        "ECANCELED" => "operation canceled",
        "ECHARSET" => "invalid Unicode character",
        "ECONNABORTED" => "software caused connection abort",
        "ECONNREFUSED" => "connection refused",
        "ECONNRESET" => "connection reset by peer",
        "EEXIST" => "file already exists",
        "EFAULT" => "bad address in system call argument",
        "EFTYPE" => "inappropriate file type or format",
        "EHOSTUNREACH" => "host is unreachable",
        "EINVAL" => "invalid argument",
        "EIO" => "i/o error",
        "EISDIR" => "illegal operation on a directory",
        "ELOOP" => "too many symbolic links encountered",
        "EMFILE" => "too many open files",
        "ENAMETOOLONG" => "name too long",
        "ENETUNREACH" => "network is unreachable",
        "ENOENT" => "no such file or directory",
        "ENOMEM" => "not enough memory",
        "ENOSPC" => "no space left on device",
        "ENOTCONN" => "socket is not connected",
        "ENOTDIR" => "not a directory",
        "ENOTEMPTY" => "directory not empty",
        "ENOTSUP" => "operation not supported on socket",
        "EOF" => "end of file",
        "EPERM" => "operation not permitted",
        "EPIPE" => "broken pipe",
        "EROFS" => "read-only file system",
        "ETIMEDOUT" => "connection timed out",
        "EXDEV" => "cross-device link not permitted",
        _ => "unknown error",
    }
}

/// A file operation that failed with an OS error (or with the EISDIR Node
/// gave for a folder, [`is_a_directory`]), with Node's name for the call
/// (open, read, write, rename, copyfile, scandir, stat, lstat, unlink, mkdir,
/// rm) and the path or paths it was made on. It travels inside an io::Error
/// ([`fs_op_error`]), so fsx keeps returning io::Result; the code still comes
/// from the error inside ([`io_code`] looks there).
#[derive(Debug)]
struct FsOpError {
    err: std::io::Error,
    syscall: &'static str,
    path: Option<String>,
    dest: Option<String>,
}

impl fmt::Display for FsOpError {
    /// Node's message: `EBUSY: resource busy or locked, rename 'a' -> 'b'`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let code = io_code(&self.err).unwrap_or("UNKNOWN");
        write!(f, "{code}: {}, {}", uv_description(code), self.syscall)?;
        if let Some(path) = &self.path {
            write!(f, " '{path}'")?;
        }
        if let Some(dest) = &self.dest {
            write!(f, " -> '{dest}'")?;
        }
        Ok(())
    }
}

impl std::error::Error for FsOpError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.err)
    }
}

fn fs_op(err: &std::io::Error) -> Option<&FsOpError> {
    err.get_ref().and_then(|e| e.downcast_ref::<FsOpError>())
}

/// `err` from the call `syscall` on `path` (and `dest`), as an io::Error of
/// the same kind whose text is Node's for it. Only an OS error is wrapped:
/// any other (or one wrapped already) comes back as it is.
pub(crate) fn fs_op_error(err: std::io::Error, syscall: &'static str, path: Option<&str>, dest: Option<&str>) -> std::io::Error {
    if err.raw_os_error().is_none() {
        return err;
    }
    let kind = err.kind();
    std::io::Error::new(kind, FsOpError { err, syscall, path: path.map(str::to_string), dest: dest.map(str::to_string) })
}

/// Node's EISDIR for the call `syscall` made on a folder taken for a file
/// (`EISDIR: illegal operation on a directory, open '<path>'`). Windows
/// refuses to open a folder that way as access denied; Node opened folders
/// too, and its own check or the read that followed said EISDIR.
pub(crate) fn is_a_directory(syscall: &'static str, path: Option<&str>) -> std::io::Error {
    named_by_kind(std::io::ErrorKind::IsADirectory, syscall, path)
}

/// Node's ENOTDIR for the call `syscall` on `path` (`ENOTDIR: not a
/// directory, mkdir '<path>'`): a file stands where a folder of the path
/// should be. Windows tells it otherwise (the name is taken, the path is not
/// found).
pub(crate) fn not_a_directory(syscall: &'static str, path: Option<&str>) -> std::io::Error {
    named_by_kind(std::io::ErrorKind::NotADirectory, syscall, path)
}

/// The call `syscall` on `path` failed as Node tells it, where Windows' own
/// number would read otherwise: the code is the kind's.
fn named_by_kind(kind: std::io::ErrorKind, syscall: &'static str, path: Option<&str>) -> std::io::Error {
    let op = FsOpError { err: kind.into(), syscall, path: path.map(str::to_string), dest: None };
    std::io::Error::new(kind, op)
}

/// Node's error for a program that would not start (child_process.spawn):
/// `spawn <file> ENOENT`. Node names the file for the codes it reports once
/// the child is made (ENOENT, EACCES, EAGAIN, EMFILE, ENFILE); any other it
/// throws at once, as `spawn <CODE>` (`spawn EFTYPE` for a file that is not a
/// program).
pub(crate) fn spawn_error(err: std::io::Error, file: &str) -> Error {
    let code = io_code(&err).unwrap_or("UNKNOWN");
    let message = match code {
        "ENOENT" | "EACCES" | "EAGAIN" | "EMFILE" | "ENFILE" => format!("spawn {file} {code}"),
        _ => format!("spawn {code}"),
    };
    Error { message, code: Some(code), extra: None }
}

/// A call Node refused itself, before the OS was asked (rmSync of a folder
/// without `recursive`: ERR_FS_EISDIR). Its message is Node's whole text,
/// with no errno name in front.
#[derive(Debug)]
struct NodeRefusal {
    code: &'static str,
    message: String,
}

impl fmt::Display for NodeRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for NodeRefusal {}

fn node_refusal(err: &std::io::Error) -> Option<&NodeRefusal> {
    err.get_ref().and_then(|e| e.downcast_ref::<NodeRefusal>())
}

/// Node's refusal `code` with its `message`, as an io::Error of `kind`.
pub(crate) fn refused_by_node(kind: std::io::ErrorKind, code: &'static str, message: String) -> std::io::Error {
    std::io::Error::new(kind, NodeRefusal { code, message })
}

impl From<std::io::Error> for Error {
    fn from(err: std::io::Error) -> Self {
        if let Some(refusal) = node_refusal(&err) {
            return Error { message: refusal.message.clone(), code: Some(refusal.code), extra: None };
        }
        let raw = err.raw_os_error();
        let os = fs_op(&err).is_some() || raw.is_some();
        let code = io_code(&err).or(os.then_some("UNKNOWN"));
        let message = match (fs_op(&err), code, raw) {
            (Some(op), _, _) => op.to_string(),
            // With no call or path to tell it by, Windows' number is all that
            // says what went wrong (its text would be in the player's language).
            (None, Some("UNKNOWN"), Some(n)) => format!("UNKNOWN: unknown error (os error {n})"),
            (None, Some(c), _) if os => format!("{c}: {}", uv_description(c)),
            (None, Some(c), _) => format!("{c}: {err}"),
            (None, None, _) => err.to_string(),
        };
        Error { message, code, extra: None }
    }
}

impl From<serde_json::Error> for Error {
    fn from(err: serde_json::Error) -> Self {
        Error::msg(err.to_string())
    }
}

impl From<zip::result::ZipError> for Error {
    fn from(err: zip::result::ZipError) -> Self {
        match err {
            // The zip file itself failing to read, named as Node's fs.read
            // was (`EIO: i/o error, read`), not as a bad archive.
            zip::result::ZipError::Io(e) if fs_op(&e).is_some() => Error::from(e),
            err => Error::msg(format!("Bad archive: {err}")),
        }
    }
}

impl From<walkdir::Error> for Error {
    fn from(err: walkdir::Error) -> Self {
        // The folder (or the entry) the walk failed on, named the way
        // fs.readdirSync named it.
        let path = err.path().map(|p| p.to_string_lossy().into_owned());
        match err.into_io_error() {
            Some(io) => fs_op_error(io, "scandir", path.as_deref(), None).into(),
            None => Error::msg("Folder walk failed"),
        }
    }
}

/// `bail!("...")` → `return Err(Error::msg(format!(...)))`.
#[macro_export]
macro_rules! bail {
    ($($arg:tt)*) => {
        return Err($crate::error::Error::msg(format!($($arg)*)))
    };
}

/// `err!("...")` → `Error::msg(format!(...))`.
#[macro_export]
macro_rules! err {
    ($($arg:tt)*) => {
        $crate::error::Error::msg(format!($($arg)*))
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    fn os(raw: i32) -> io::Error {
        io::Error::from_raw_os_error(raw)
    }

    #[test]
    fn an_os_error_reads_the_way_node_wrote_it() {
        let e = Error::from(os(32));
        assert_eq!((e.code, e.message.as_str()), (Some("EBUSY"), "EBUSY: resource busy or locked"));
        let e = Error::from(fs_op_error(os(183), "mkdir", Some("D:\\Games\\a b"), None));
        assert_eq!((e.code, e.message.as_str()), (Some("EEXIST"), "EEXIST: file already exists, mkdir 'D:\\Games\\a b'"));
        let e = Error::from(fs_op_error(os(17), "rename", Some("C:\\x"), Some("D:\\y")));
        assert_eq!((e.code, e.message.as_str()), (Some("EXDEV"), "EXDEV: cross-device link not permitted, rename 'C:\\x' -> 'D:\\y'"));
        let e = Error::from(fs_op_error(os(112), "write", None, None));
        assert_eq!(e.message, "ENOSPC: no space left on device, write");
        // One libuv has no name for (the drive is not ready): as Node wrote
        // it, and with Windows' number where no call or path tells it apart.
        let e = Error::from(fs_op_error(os(21), "open", Some("E:\\Save.sav"), None));
        assert_eq!((e.code, e.message.as_str()), (Some("UNKNOWN"), "UNKNOWN: unknown error, open 'E:\\Save.sav'"));
        let e = Error::from(os(21));
        assert_eq!((e.code, e.message.as_str()), (Some("UNKNOWN"), "UNKNOWN: unknown error (os error 21)"));
        // A cloud file whose provider is not running.
        let e = Error::from(os(362));
        assert_eq!((e.code, e.message.as_str()), (Some("UNKNOWN"), "UNKNOWN: unknown error (os error 362)"));
    }

    #[test]
    fn a_folder_taken_for_a_file_is_eisdir_as_in_node() {
        let err = is_a_directory("open", Some("C:\\Mods\\Cool\\settings.ini.tmp"));
        assert_eq!((err.kind(), io_code(&err)), (io::ErrorKind::IsADirectory, Some("EISDIR")));
        let e = Error::from(err);
        assert_eq!(
            (e.code, e.message.as_str()),
            (Some("EISDIR"), "EISDIR: illegal operation on a directory, open 'C:\\Mods\\Cool\\settings.ini.tmp'")
        );
        // fs.readFileSync of a folder: its read fails, and names no path.
        assert_eq!(Error::from(is_a_directory("read", None)).message, "EISDIR: illegal operation on a directory, read");
        // Named once, by the first call.
        let again = fs_op_error(is_a_directory("read", None), "open", Some("x"), None);
        assert_eq!(Error::from(again).message, "EISDIR: illegal operation on a directory, read");
    }

    #[test]
    fn a_refusal_of_node_s_own_reads_as_node_wrote_it() {
        let text = "Path is a directory: rm returned EISDIR (is a directory) C:\\Mods\\a.tmp";
        let err = refused_by_node(io::ErrorKind::IsADirectory, "ERR_FS_EISDIR", text.to_string());
        assert_eq!((err.kind(), io_code(&err)), (io::ErrorKind::IsADirectory, Some("ERR_FS_EISDIR")));
        // Not an OS error: a call named around it leaves it as it is.
        let err = fs_op_error(err, "rm", Some("C:\\Mods\\a.tmp"), None);
        let e = Error::from(err);
        assert_eq!((e.code, e.message.as_str()), (Some("ERR_FS_EISDIR"), text));
    }

    #[test]
    fn a_folder_walk_names_where_it_failed() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("gone");
        let err = walkdir::WalkDir::new(&gone).into_iter().next().unwrap().unwrap_err();
        let e = Error::from(err);
        assert_eq!(
            (e.code, e.message),
            (Some("ENOENT"), format!("ENOENT: no such file or directory, scandir '{}'", gone.display()))
        );
    }

    #[test]
    fn a_wrapped_error_keeps_its_kind_and_its_code() {
        let err = fs_op_error(os(5), "unlink", Some("a"), None);
        assert_eq!((err.kind(), io_code(&err)), (io::ErrorKind::PermissionDenied, Some("EPERM")));
        // Wrapped once: the first call made is the one named.
        let again = fs_op_error(err, "rm", Some("b"), None);
        assert_eq!(Error::from(again).message, "EPERM: operation not permitted, unlink 'a'");
        // An error that is not the OS's keeps its own text.
        let made = fs_op_error(io::Error::new(io::ErrorKind::NotFound, "no entry"), "open", Some("a"), None);
        assert_eq!(Error::from(made).message, "ENOENT: no entry");
        let other = Error::from(io::Error::other("stream did not contain valid UTF-8"));
        assert_eq!((other.code, other.message.as_str()), (None, "stream did not contain valid UTF-8"));
    }

    #[test]
    fn windows_errors_map_the_way_libuv_maps_them() {
        for (raw, code) in [
            (2, "ENOENT"),
            (3, "ENOENT"),
            (123, "ENOENT"),
            (5, "EPERM"),
            (740, "EACCES"),
            (998, "EACCES"),
            (32, "EBUSY"),
            (33, "EBUSY"),
            (17, "EXDEV"),
            (80, "EEXIST"),
            (183, "EEXIST"),
            (145, "ENOTEMPTY"),
            (267, "ENOTDIR"),
            (39, "ENOSPC"),
            (112, "ENOSPC"),
            (206, "ENAMETOOLONG"),
            (4, "EMFILE"),
            (1, "EISDIR"),
            (1393, "EIO"),
            (64, "ECONNRESET"),
            (1921, "ELOOP"),
        ] {
            assert_eq!(io_code(&os(raw)), Some(code), "{raw}");
            assert!(!uv_description(code).is_empty() && uv_description(code) != "unknown error", "{code}");
        }
        assert_eq!(io_code(&os(21)), None);
        assert_eq!(io_code(&os(362)), None);
        // A busy one libuv has no name for: a file another program has
        // mapped into memory, written over.
        assert_eq!(io_code(&os(1224)), None);
        // Nor for these, though std files them under a kind that has one: a
        // network path or share that is not there, a busy device, a folder
        // where a file was meant.
        for (raw, kind) in [
            (53, io::ErrorKind::NotFound),
            (67, io::ErrorKind::NotFound),
            (170, io::ErrorKind::ResourceBusy),
            (336, io::ErrorKind::IsADirectory),
        ] {
            assert_eq!(os(raw).kind(), kind, "{raw}");
            assert_eq!(io_code(&os(raw)), None, "{raw}");
        }
        // An error that is not Windows' goes by its kind.
        assert_eq!(io_code(&io::Error::from(io::ErrorKind::NotFound)), Some("ENOENT"));
        assert_eq!(io_code(&io::Error::new(io::ErrorKind::ResourceBusy, "held")), Some("EBUSY"));
    }

    #[test]
    fn what_libuv_has_no_name_for_reads_as_node_wrote_it() {
        // As Node 24 wrote them (measured): a pak another program has mapped,
        // written over; a share that is not there.
        let e = Error::from(fs_op_error(os(1224), "open", Some("C:\\Paks\\Cool_P.pak"), None));
        assert_eq!((e.code, e.message.as_str()), (Some("UNKNOWN"), "UNKNOWN: unknown error, open 'C:\\Paks\\Cool_P.pak'"));
        let e = Error::from(fs_op_error(os(67), "stat", Some("\\\\localhost\\gone\\x"), None));
        assert_eq!((e.code, e.message.as_str()), (Some("UNKNOWN"), "UNKNOWN: unknown error, stat '\\\\localhost\\gone\\x'"));
        assert!(!Error::from(os(1224)).is_code("EBUSY"));
    }

    #[test]
    fn a_file_on_the_way_is_enotdir_as_in_node() {
        let err = not_a_directory("mkdir", Some("C:\\Mods\\a.txt\\sub"));
        assert_eq!((err.kind(), io_code(&err)), (io::ErrorKind::NotADirectory, Some("ENOTDIR")));
        let e = Error::from(err);
        assert_eq!((e.code, e.message.as_str()), (Some("ENOTDIR"), "ENOTDIR: not a directory, mkdir 'C:\\Mods\\a.txt\\sub'"));
    }

    #[test]
    fn a_program_that_would_not_start_reads_as_node_s_spawn() {
        let e = spawn_error(os(2), "C:\\Tools\\7za.exe");
        assert_eq!((e.code, e.message.as_str()), (Some("ENOENT"), "spawn C:\\Tools\\7za.exe ENOENT"));
        assert_eq!(spawn_error(os(5), "C:\\Tools\\7za.exe").message, "spawn EPERM");
        assert_eq!(spawn_error(os(193), "C:\\Tools\\7za.exe").message, "spawn EFTYPE");
        let e = spawn_error(os(225), "C:\\Tools\\7za.exe");
        assert_eq!((e.code, e.message.as_str()), (Some("UNKNOWN"), "spawn UNKNOWN"));
        // What Windows says for a program that is not there.
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("gone").join("7za.exe");
        let err = std::process::Command::new(&gone).spawn().unwrap_err();
        let file = gone.to_string_lossy();
        assert_eq!(spawn_error(err, &file).message, format!("spawn {file} ENOENT"));
    }
}
