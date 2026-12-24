//! .rar archives, read by UnRAR's own library through its C API (unrar_sys).
//!
//! Not through its wrapper, the `unrar` crate: 0.5.8 hands the library a
//! callback with a pointer to a variable that is gone once the call returns,
//! and the library calls it again when it goes on to the archive's next
//! volume. A mod split into volumes ended HZMM now and then.

use crate::error::{fs_op_error, Error, Result};
use std::cell::Cell;
use std::os::raw::{c_int, c_uint};
use std::{fs, io, ptr};
use unrar_sys as sys;

pub struct Entry {
    /// As the library gives it: `\` between folders on Windows.
    pub name: String,
    pub size: u64,
    packed: u64,
    pub is_dir: bool,
}

pub fn list(path: &str) -> Result<Vec<Entry>> {
    let mut archive = Archive::open(path, sys::RAR_OM_LIST)?;
    let mut entries = Vec::new();
    while let Some(entry) = archive.next_entry()? {
        archive.skip()?;
        entries.push(entry);
    }
    // The library passes over what a cut-off download lacks. As in 1.x the
    // player hears of it here, not only once it is being installed.
    let packed = entries.iter().fold(0, |sum: u64, e| sum.saturating_add(e.packed));
    if !archive.in_volumes && fs::metadata(path).is_ok_and(|m| packed > m.len()) {
        return Err(error(sys::ERAR_EREAD));
    }
    Ok(entries)
}

/// An archive being extracted: an entry is read ([`Archive::next_entry`]),
/// then passed over ([`Archive::skip`]) or extracted
/// ([`Archive::extract_to`]), and so on to the end. After an error it is only
/// good for closing.
pub struct Archive {
    handle: *const sys::Handle,
    in_volumes: bool,
    /// A volume that isn't beside the others, from [`callback`], which holds
    /// this address for as long as the handle is open.
    missing: Box<Cell<Option<String>>>,
}

impl Archive {
    pub fn for_extracting(path: &str) -> Result<Archive> {
        Self::open(path, sys::RAR_OM_EXTRACT)
    }

    fn open(path: &str, mode: c_uint) -> Result<Archive> {
        // For the reason, which the library doesn't give.
        fs::File::open(path).map_err(|e| fs_op_error(e, "open", Some(path), None))?;
        let name = wide(path);
        let missing: Box<Cell<Option<String>>> = Box::default();
        let mut data = sys::OpenArchiveDataEx::new(ptr::null(), mode);
        data.archive_name_w = name.as_ptr();
        data.callback = Some(callback);
        data.user_data = ptr::from_ref(&*missing) as sys::LPARAM;
        // The bindings take const pointers where the library writes.
        let handle = unsafe { sys::RAROpenArchiveEx(ptr::addr_of_mut!(data).cast_const()) };
        // A file that is no RAR gives a handle as well, to be closed.
        let in_volumes = data.flags & sys::ROADF_VOLUME != 0;
        let archive = (!handle.is_null()).then_some(Archive { handle, in_volumes, missing });
        match (data.open_result as c_int, archive) {
            (sys::ERAR_SUCCESS, Some(archive)) => Ok(archive),
            (code, _) => Err(error(code)),
        }
    }

    /// None at the end.
    pub fn next_entry(&mut self) -> Result<Option<Entry>> {
        let mut head = Box::new(sys::HeaderDataEx::default());
        match unsafe { sys::RARReadHeaderEx(self.handle, ptr::addr_of_mut!(*head).cast_const()) } {
            sys::ERAR_SUCCESS => Ok(Some(Entry {
                name: from_wide(&head.filename_w),
                size: u64::from(head.unp_size_high) << 32 | u64::from(head.unp_size),
                packed: u64::from(head.pack_size_high) << 32 | u64::from(head.pack_size),
                is_dir: head.flags & sys::RHDF_DIRECTORY != 0,
            })),
            sys::ERAR_END_ARCHIVE => Ok(None),
            code => Err(self.error(code)),
        }
    }

    pub fn skip(&mut self) -> Result<()> {
        self.process(sys::RAR_SKIP, ptr::null(), ptr::null())
    }

    /// Its folder must be there. `root` is the folder the archive is unpacked
    /// into: a duplicate stored as a reference is copied from the file it
    /// names there (without it, from HZMM's working folder).
    pub fn extract_to(&mut self, path: &str, root: &str) -> Result<()> {
        self.process(sys::RAR_EXTRACT, wide(root).as_ptr(), wide(path).as_ptr())
    }

    fn process(&mut self, operation: c_int, root: *const sys::WCHAR, target: *const sys::WCHAR) -> Result<()> {
        match unsafe { sys::RARProcessFileW(self.handle, operation, root, target) } {
            sys::ERAR_SUCCESS => Ok(()),
            code => Err(self.error(code)),
        }
    }

    fn error(&self, code: c_int) -> Error {
        match self.missing.take() {
            Some(path) => {
                const ENOENT: i32 = 2;
                fs_op_error(io::Error::from_raw_os_error(ENOENT), "open", Some(&path), None).into()
            }
            None => error(code),
        }
    }
}

impl Drop for Archive {
    fn drop(&mut self) {
        unsafe { sys::RARCloseArchive(self.handle) };
    }
}

/// What the library asks while it works. `missing` is [`Archive::missing`].
extern "C" fn callback(message: sys::UINT, missing: sys::LPARAM, asked: sys::LPARAM, detail: sys::LPARAM) -> c_int {
    const GO_ON: c_int = 0;
    const STOP: c_int = -1;
    match message {
        // The next volume isn't there (of one that is, it only tells).
        sys::UCM_CHANGEVOLUMEW if detail == sys::RAR_VOL_ASK => {
            // Its path, ending in a 0.
            let path = unsafe {
                let start = asked as *const sys::WCHAR;
                let len = (0..).take_while(|&i| *start.add(i) != 0).count();
                from_wide(std::slice::from_raw_parts(start, len))
            };
            unsafe { &*(missing as *const Cell<Option<String>>) }.set(Some(path));
            STOP
        }
        sys::UCM_NEEDPASSWORD | sys::UCM_NEEDPASSWORDW => STOP,
        _ => GO_ON,
    }
}

/// In 1.x's words (node-unrar-js).
fn error(code: c_int) -> Error {
    Error::msg(match code {
        sys::ERAR_NO_MEMORY => "Not enough memory",
        sys::ERAR_BAD_DATA => "Archive header or data are damaged",
        sys::ERAR_BAD_ARCHIVE => "File is not RAR archive",
        sys::ERAR_UNKNOWN_FORMAT => "Unknown archive format",
        sys::ERAR_EOPEN => "File open error",
        sys::ERAR_ECREATE => "File create error",
        sys::ERAR_ECLOSE => "File close error",
        sys::ERAR_EREAD => "File read error",
        sys::ERAR_EWRITE => "File write error",
        sys::ERAR_MISSING_PASSWORD => "Password for encrypted file or header is not specified",
        sys::ERAR_EREFERENCE => "Cannot open file source for reference record",
        sys::ERAR_BAD_PASSWORD => "Wrong password is specified",
        _ => "Unknown error",
    })
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<sys::WCHAR> {
    s.encode_utf16().chain([0]).collect()
}

#[cfg(windows)]
fn from_wide(s: &[sys::WCHAR]) -> String {
    String::from_utf16_lossy(s.split(|&c| c == 0).next().unwrap_or_default())
}

#[cfg(not(windows))]
fn wide(s: &str) -> Vec<sys::WCHAR> {
    s.chars().map(|c| c as sys::WCHAR).chain([0]).collect()
}

#[cfg(not(windows))]
fn from_wide(s: &[sys::WCHAR]) -> String {
    s.iter().take_while(|&&c| c != 0).map(|&c| char::from_u32(c as u32).unwrap_or(char::REPLACEMENT_CHARACTER)).collect()
}
