//! The licences of the software inside the exe: THIRD-PARTY-NOTICES.txt, made
//! by rust/gen-notices.mjs. The exe is all of HZMM a player has, so it holds
//! them and writes them out, as 1.x's exe unpacked Electron's.

use crate::ctx::Core;
use crate::error::Error;
use crate::fsx;

static NOTICES: &str = include_str!("../../../THIRD-PARTY-NOTICES.txt");

/// Writes them to `%LOCALAPPDATA%\HZMM Manager`, unless that has this
/// version's already.
pub fn write_out(core: &Core) {
    let dir = core.dirs.local_app_data.join("HZMM Manager");
    let file = dir.join("THIRD-PARTY-NOTICES.txt");
    if std::fs::read(&file).is_ok_and(|now| now == NOTICES.as_bytes()) {
        return;
    }
    let (dir, file) = (dir.to_string_lossy(), file.to_string_lossy());
    if let Err(e) = fsx::mkdir_p(&dir).and_then(|_| fsx::write_bytes(&file, NOTICES.as_bytes())) {
        core.log.warn(format!("Could not write the third-party notices: {}", Error::from(e).message));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctx::testing::test_core;

    #[test]
    fn the_notices_are_written_once_and_again_for_a_new_version() {
        let t = test_core();
        let file = t.dirs.local_app_data.join("HZMM Manager").join("THIRD-PARTY-NOTICES.txt");
        write_out(&t);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), NOTICES);
        // Another version's gives way; this version's is left alone.
        std::fs::write(&file, "an older version's").unwrap();
        write_out(&t);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), NOTICES);
        let _writes = fsx::fault::set(|op, _, _| if op == fsx::fault::Op::Write { fsx::fault::os(5) } else { None });
        write_out(&t);
        let log = std::fs::read_to_string(t.dirs.config_dir.join("hzmm.log")).unwrap_or_default();
        assert!(!log.contains("notices"), "{log}");
    }

    /// Lucide's icons, WebView2's loader and UnRAR's source are no Rust
    /// packages of their own: the generator could lose them unseen.
    #[test]
    fn the_notices_name_what_is_no_rust_package() {
        for name in ["Lucide icons (", "WebView2LoaderStatic.lib", "UnRAR source code may be used", "The Rust standard library (", "Tailwind CSS ("] {
            assert!(NOTICES.contains(name), "{name}");
        }
    }
}
