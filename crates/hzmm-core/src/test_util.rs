//! Helpers shared by tests in several modules.

use std::io::{Cursor, Write};

/// A zip archive in memory: `(name, bytes)` entries, names ending in `/`
/// are folders.
pub fn zip_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    for (name, data) in files {
        if name.ends_with('/') {
            w.add_directory(name.trim_end_matches('/'), opts).unwrap();
        } else {
            w.start_file(*name, opts).unwrap();
            w.write_all(data).unwrap();
        }
    }
    w.finish().unwrap().into_inner()
}

/// Every log line written so far, for asserting on warnings.
pub fn log_text(t: &crate::ctx::testing::TestCore) -> String {
    std::fs::read_to_string(t.log.file_path()).unwrap_or_default()
}

/// A folder junction at `link` pointing to `target` (`mklink /J`, no window).
pub fn make_junction(link: &str, target: &str) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J", link, target])
        .stdout(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .unwrap();
    assert!(status.success(), "mklink /J {link} {target}");
}