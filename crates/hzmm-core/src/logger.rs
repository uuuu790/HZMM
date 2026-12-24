//! services/logger.ts — `hzmm.log` in the config dir, 5 MB rotation to
//! `hzmm.log.old`, UTF-8 BOM seeded so Notepad reads CJK lines, CR/LF
//! stripped from every message. Never fails to the caller.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const MAX_SIZE: u64 = 5 * 1024 * 1024;
const UTF8_BOM: &str = "\u{FEFF}";

pub struct Logger {
    file: PathBuf,
    old: PathBuf,
    lock: Mutex<()>,
}

#[derive(Clone, Copy)]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    fn as_str(self) -> &'static str {
        match self {
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Error => "ERROR",
        }
    }
}

fn timestamp() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

fn read_lines(file: &Path) -> Vec<String> {
    let Ok(bytes) = fs::read(file) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    let text = text.strip_prefix(UTF8_BOM).unwrap_or(&text);
    text.split('\n').filter(|l| !l.is_empty()).map(str::to_string).collect()
}

impl Logger {
    pub fn new(config_dir: &Path) -> Self {
        Logger {
            file: config_dir.join("hzmm.log"),
            old: config_dir.join("hzmm.log.old"),
            lock: Mutex::new(()),
        }
    }

    fn ensure_file(&self) -> std::io::Result<()> {
        if let Some(dir) = self.file.parent() {
            if !dir.exists() {
                fs::create_dir_all(dir)?;
            }
        }
        if !self.file.exists() {
            fs::write(&self.file, UTF8_BOM)?;
        }
        Ok(())
    }

    fn rotate(&self) {
        if let Ok(meta) = fs::metadata(&self.file) {
            if meta.len() >= MAX_SIZE {
                if self.old.exists() {
                    let _ = fs::remove_file(&self.old);
                }
                let _ = fs::rename(&self.file, &self.old);
            }
        }
    }

    pub fn write(&self, level: Level, message: &str) {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let _ = (|| -> std::io::Result<()> {
            if let Some(dir) = self.file.parent() {
                if !dir.exists() {
                    fs::create_dir_all(dir)?;
                }
            }
            self.rotate();
            self.ensure_file()?;
            let mut safe = String::with_capacity(message.len());
            let mut in_break = false;
            for ch in message.chars() {
                if ch == '\r' || ch == '\n' {
                    if !in_break {
                        safe.push(' ');
                        in_break = true;
                    }
                } else {
                    safe.push(ch);
                    in_break = false;
                }
            }
            let line = format!("[{}] [{}] {}\n", timestamp(), level.as_str(), safe);
            let mut f = OpenOptions::new().append(true).create(true).open(&self.file)?;
            f.write_all(line.as_bytes())
        })();
    }

    pub fn info(&self, message: impl AsRef<str>) {
        self.write(Level::Info, message.as_ref());
    }
    pub fn warn(&self, message: impl AsRef<str>) {
        self.write(Level::Warn, message.as_ref());
    }
    pub fn error(&self, message: impl AsRef<str>) {
        self.write(Level::Error, message.as_ref());
    }

    /// The log file's path, creating it (with the BOM) if needed.
    pub fn path(&self) -> std::io::Result<PathBuf> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        self.ensure_file()?;
        Ok(self.file.clone())
    }

    pub fn file_path(&self) -> &Path {
        &self.file
    }

    /// The last `line_count` lines; right after a rotation the rest comes from
    /// the end of `hzmm.log.old`.
    pub fn read_recent(&self, line_count: usize) -> Vec<String> {
        let current = read_lines(&self.file);
        if current.len() >= line_count {
            return current[current.len() - line_count..].to_vec();
        }
        let mut all = read_lines(&self.old);
        all.extend(current);
        let start = all.len().saturating_sub(line_count);
        all[start..].to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_bom_strips_newlines_and_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        let log = Logger::new(dir.path());
        log.info("hello\r\nforged [ERROR] line");
        log.warn("世界");
        let raw = fs::read_to_string(dir.path().join("hzmm.log")).unwrap();
        assert!(raw.starts_with(UTF8_BOM));
        let lines = log.read_recent(100);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with("[INFO] hello forged [ERROR] line"));
        assert!(lines[1].ends_with("[WARN] 世界"));
    }

    #[test]
    fn rotates_and_reads_across_files() {
        let dir = tempfile::tempdir().unwrap();
        let log = Logger::new(dir.path());
        let big = "x".repeat(MAX_SIZE as usize);
        fs::write(dir.path().join("hzmm.log"), format!("{UTF8_BOM}old1\nold2\n{big}\n")).unwrap();
        log.info("new");
        assert!(dir.path().join("hzmm.log.old").exists());
        let recent = log.read_recent(2);
        assert_eq!(recent.len(), 2);
        assert!(recent[1].ends_with("[INFO] new"));
    }
}
