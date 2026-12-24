//! services/seven-zip.ts — HZMM's own 7za.exe (7-Zip 26.06 x64, see
//! resources/7zip/README.md), never one from PATH.
//!
//! The exe is embedded and written out to `%LOCALAPPDATA%\HZMM Manager\7zip`
//! (with License.txt beside it, as the LGPL asks). Its SHA-256 is checked
//! before the first run of each session and the file rewritten on mismatch.

use crate::ctx::Core;
use crate::error::{Error, Result};
use regex::Regex;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{LazyLock, Mutex};

static SEVEN_ZA: &[u8] = include_bytes!("../../../resources/7zip/7za.exe");
static LICENSE: &[u8] = include_bytes!("../../../resources/7zip/License.txt");
pub const SEVEN_ZA_SHA256: &str = "dd3757f31c97e33776f2590317d4fb12f2da075db3dbb1e3f94d0f2a01d84ffa";

static VERIFIED: Mutex<Option<PathBuf>> = Mutex::new(None);

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// The folder the bundled tools are written to.
pub fn tools_dir(core: &Core) -> PathBuf {
    core.dirs.local_app_data.join("HZMM Manager").join("7zip")
}

/// The 7za.exe HZMM runs, written out (or repaired) if needed.
pub fn seven_zip_path(core: &Core) -> Result<PathBuf> {
    let dir = tools_dir(core);
    let exe = dir.join("7za.exe");
    let mut verified = VERIFIED.lock().unwrap_or_else(|e| e.into_inner());
    if verified.as_deref() == Some(exe.as_path()) && exe.exists() {
        return Ok(exe);
    }
    let ok = std::fs::read(&exe).map(|b| sha256_hex(&b) == SEVEN_ZA_SHA256).unwrap_or(false);
    if !ok {
        crate::fsx::mkdir_p(&dir.to_string_lossy())?;
        let tmp = dir.join(format!("7za.exe.{}.tmp", std::process::id()));
        crate::fsx::write_bytes(&tmp.to_string_lossy(), SEVEN_ZA)?;
        // std's rename, not fsx's: a test that makes every fsx move fail
        // (fsx::fault) still gets 7-Zip written out.
        if let Err(e) = std::fs::rename(&tmp, &exe) {
            let _ = std::fs::remove_file(&tmp);
            // Another HZMM may have written the same bytes meanwhile.
            let now_ok = std::fs::read(&exe).map(|b| sha256_hex(&b) == SEVEN_ZA_SHA256).unwrap_or(false);
            if !now_ok {
                let (from, to) = (tmp.to_string_lossy(), exe.to_string_lossy());
                return Err(crate::error::fs_op_error(e, "rename", Some(&*from), Some(&*to)).into());
            }
        }
        let _ = std::fs::write(dir.join("License.txt"), LICENSE);
    } else if !dir.join("License.txt").exists() {
        let _ = std::fs::write(dir.join("License.txt"), LICENSE);
    }
    *verified = Some(exe.clone());
    Ok(exe)
}

#[derive(Debug, Clone, PartialEq)]
pub struct SevenEntry {
    /// As 7za lists it (backslashes on Windows).
    pub file: String,
    pub size: u64,
    pub attributes: String,
}

fn run_7za(core: &Core, args: &[&std::ffi::OsStr]) -> Result<String> {
    let exe = seven_zip_path(core)?;
    let mut cmd = Command::new(&exe);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    // Node's spawn error, as node-7z passed it on (`spawn <exe> ENOENT`).
    let child = cmd.spawn().map_err(|e| crate::error::spawn_error(e, &exe.to_string_lossy()))?;
    // 7za ends with HZMM, as node-7z's child did: an extraction cut short by
    // quitting stops there instead of writing on into the game folder.
    if let Err(e) = crate::sys::tie_to_app(&child) {
        core.log.warn(format!("7-Zip is not tied to HZMM and may outlive it: {}", Error::from(e).message));
    }
    let out = child.wait_with_output().map_err(Error::from)?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    // A run fails by its exit code. node-7z failed one that wrote anything
    // to stderr, whatever the code; in the runs measured 7za wrote there
    // only when it failed. With nothing there, the code is all that says why.
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let msg = if stderr.is_empty() {
            format!("7-Zip exited with code {}", out.status.code().unwrap_or(-1))
        } else {
            error_message(&stderr)
        };
        return Err(Error::msg(msg));
    }
    Ok(stdout)
}

/// The message node-7z made for 1.x of what 7za wrote to stderr, where
/// 7-Zip puts its errors: what follows the first `ERROR: ` or `WARNING: `
/// (in any case) up to the end of that line, or `unknown error` when there
/// is none (`Data Error : a.txt`, `Cannot delete output file : <Windows'
/// text> : <path>`). stdout, which ends a failed run with counts (`Sub
/// items Errors: 1`), is not read. node-7z matched only the last piece of
/// stderr Node had read; all of stderr is matched here. The two agree where
/// 7za wrote its errors at once: one entry it can't write or whose data is
/// bad, a cut archive, the five bad entries of a solid archive, as
/// measured. Where more than one entry fails and 7za writes each one's line
/// as it reaches that entry, Node mostly read the lines apart and 1.x named
/// the last failing entry, where this names the first: four damaged entries
/// of a non-solid archive gave `Data Error : Mod\f3_P.pak` in 1.x and
/// `Data Error : Mod\f0_P.pak` here, and 200 files under a folder that
/// clashes with a file `Cannot open output file : <Windows' text> :
/// <path>\f99.lua` in 1.x and `...\f0.lua` here. For an archive that isn't
/// there 7za adds a `System ERROR:` block, and 1.x said `unknown error` or
/// the first line's text, as the pieces came.
fn error_message(stderr: &str) -> String {
    static ERROR_TEXT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)(?:WARNING|ERROR): ([^\r\n\u{2028}\u{2029}]*)").unwrap());
    ERROR_TEXT.captures(stderr).map_or_else(|| "unknown error".to_string(), |c| c[1].to_string())
}

/// Parse `7za l -slt` output into entries.
pub fn parse_slt(output: &str) -> Vec<SevenEntry> {
    let mut entries = Vec::new();
    let Some(start) = output.find("\n----------") else {
        return entries;
    };
    let body = &output[start + "\n----------".len()..];
    let mut cur: Option<SevenEntry> = None;
    for raw in body.lines() {
        let line = raw.trim_end_matches('\r');
        if line.trim().is_empty() {
            if let Some(e) = cur.take() {
                entries.push(e);
            }
            continue;
        }
        let Some((k, v)) = line.split_once(" = ").or_else(|| line.strip_suffix(" =").map(|k| (k, ""))) else {
            continue;
        };
        match k {
            "Path" => {
                if let Some(e) = cur.take() {
                    entries.push(e);
                }
                cur = Some(SevenEntry { file: v.to_string(), size: 0, attributes: String::new() });
            }
            "Size" => {
                if let Some(e) = cur.as_mut() {
                    e.size = v.trim().parse().unwrap_or(0);
                }
            }
            "Attributes" => {
                if let Some(e) = cur.as_mut() {
                    e.attributes = v.to_string();
                }
            }
            _ => {}
        }
    }
    if let Some(e) = cur.take() {
        entries.push(e);
    }
    entries
}

pub fn list(core: &Core, archive: &Path) -> Result<Vec<SevenEntry>> {
    let out = run_7za(
        core,
        &["l".as_ref(), "-slt".as_ref(), "-sccUTF-8".as_ref(), "-y".as_ref(), "--".as_ref(), archive.as_os_str()],
    )?;
    Ok(parse_slt(&out))
}

pub fn extract_full(core: &Core, archive: &Path, dest: &Path) -> Result<()> {
    let o = format!("-o{}", dest.display());
    run_7za(
        core,
        &[
            "x".as_ref(),
            "-y".as_ref(),
            "-sccUTF-8".as_ref(),
            "-bd".as_ref(),
            o.as_ref(),
            "--".as_ref(),
            archive.as_os_str(),
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_binary_is_the_documented_version() {
        assert_eq!(sha256_hex(SEVEN_ZA), SEVEN_ZA_SHA256);
    }

    #[test]
    fn a_tools_folder_that_cannot_be_made_says_why_as_node_did() {
        let t = crate::ctx::testing::test_core();
        // A file where HZMM's own folder in Local AppData should be.
        std::fs::write(t.dirs.local_app_data.join("HZMM Manager"), "x").unwrap();
        let dir = tools_dir(&t).to_string_lossy().into_owned();
        let e = seven_zip_path(&t).unwrap_err();
        assert_eq!((e.code, e.message), (Some("ENOTDIR"), format!("ENOTDIR: not a directory, mkdir '{dir}'")));
    }

    #[test]
    fn a_failure_reads_as_the_text_after_7zip_s_first_error_word_on_stderr() {
        // stderr of 7za 26.06 (-sccUTF-8) on a Chinese Windows, recorded for
        // each case together with what 1.x's node-7z 3.0.0 made of it.
        let cases = [
            // A file it can't replace, held open by another program.
            (
                "ERROR: Cannot delete output file : 程序無法存取檔案，因為檔案正由另一個程序使用。 : C:\\t\\out\\a.txt\r\n",
                "Cannot delete output file : 程序無法存取檔案，因為檔案正由另一個程序使用。 : C:\\t\\out\\a.txt",
            ),
            // Bad packed data.
            ("ERROR: Data Error : a.txt\r\n", "Data Error : a.txt"),
            // Four damaged entries of a non-solid archive, each line written
            // as 7za reached its entry. Node read each line apart, and 1.x
            // named the last one (`Data Error : Mod\f3_P.pak`); the first is
            // taken here.
            (
                "ERROR: Data Error : Mod\\f0_P.pak\r\nERROR: Data Error : Mod\\f1_P.pak\r\nERROR: Data Error : Mod\\f2_P.pak\r\nERROR: Data Error : Mod\\f3_P.pak\r\n",
                "Data Error : Mod\\f0_P.pak",
            ),
            // A cut download, listed, then extracted.
            (
                "\r\nERROR: C:\\t\\cut.7z : C:\\t\\cut.7z\r\nOpen ERROR: Cannot open the file as [7z] archive\r\n\r\n\r\nERRORS:\r\nUnexpected end of archive\r\n\r\n",
                "C:\\t\\cut.7z : C:\\t\\cut.7z",
            ),
            (
                "ERROR: C:\\t\\cut.7z\r\nC:\\t\\cut.7z\r\nOpen ERROR: Cannot open the file as [7z] archive\r\n\r\n\r\nERRORS:\r\nUnexpected end of archive\r\n",
                "C:\\t\\cut.7z",
            ),
            // An archive that isn't there: 1.x said this when Node read it
            // all at once, and `unknown error` when it read the System ERROR
            // block apart.
            (
                "\r\nERROR: 系統找不到指定的檔案。\r\nC:\\t\\missing.7z\r\n\r\n\r\n\r\nSystem ERROR:\r\n系統找不到指定的檔案。\r\n",
                "系統找不到指定的檔案。",
            ),
            ("\r\n\r\nSystem ERROR:\r\n系統找不到指定的檔案。\r\n", "unknown error"),
            // Either word, in any case, anywhere in a line; up to its end.
            ("Open error: Cannot open\nnext", "Cannot open"),
            ("x\r\nWarning: one\u{2028}two\r\nERROR: three\r\n", "one"),
            ("ERROR:\r\n", "unknown error"),
        ];
        for (stderr, message) in cases {
            assert_eq!(error_message(stderr), message, "{stderr:?}");
        }
    }

    #[test]
    fn parses_technical_listing() {
        let out = "7-Zip (a) 26.06\r\n\r\nListing archive: x.7z\r\n\r\n--\r\nPath = x.7z\r\nType = 7z\r\n\r\n----------\r\nPath = Mod\r\nSize = 0\r\nAttributes = D_ drwxr-xr-x\r\n\r\nPath = Mod\\中文.pak\r\nSize = 123\r\nAttributes = A_ -rw-r--r--\r\nCRC =\r\n\r\n";
        let e = parse_slt(out);
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].file, "Mod");
        assert!(e[0].attributes.contains('D'));
        assert_eq!(e[1].file, "Mod\\中文.pak");
        assert_eq!(e[1].size, 123);
    }
}
