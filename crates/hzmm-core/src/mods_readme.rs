//! ipc/mods-readme.ts — a mod's README for the details panel.
//!   - PAK mods: the copy saved at install time under readmes/ (the archive
//!     is gone once its paks are in the game folder)
//!   - UE4SS mods: from the mod folder, a language-specific one first
//!     (README.zh-TW.md), else the saved copy

use crate::ctx::Core;
use crate::error::Result;
use crate::fsx;
use crate::mods::pak_mod_name;
use crate::mods_order::strip_order_prefix;
use crate::node_path as np;
use crate::path_safety::assert_safe_segment;
use crate::readme::normalize_readme;
use crate::steam;
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Readme {
    pub filename: String,
    pub content: String,
}

fn read_readme(path: &str) -> Option<String> {
    fsx::read_text(path).ok().map(|t| normalize_readme(&t))
}

/// mods:get-readme. `lang` is the UI language (zh-TW...); None when the mod
/// has no readme.
pub fn get_readme(core: &Core, mod_filename: &str, lang: Option<&str>) -> Result<Option<Readme>> {
    assert_safe_segment("modFilename", mod_filename)?;
    if lang.is_some_and(|l| l.contains(['\\', '/', '\0'])) {
        return Ok(None);
    }
    let Some(game) = core.game_path() else {
        return Ok(None);
    };
    let is_pak = mod_filename.ends_with(".pak") || mod_filename.ends_with(".pak.disabled");
    let readmes_dir = np::join2(&core.config_dir_str(), "readmes");

    if is_pak {
        // Install keys the readme by the un-prefixed name, so a load-order
        // rename (z1_ / 010_) still finds it. Exact name first: a mod can
        // really be named z1_X.
        let name = pak_mod_name(mod_filename);
        let stripped = strip_order_prefix(&name);
        let mut names = vec![name];
        if stripped != names[0] {
            names.push(stripped);
        }
        for n in names {
            let p = np::join2(&readmes_dir, &format!("{n}.txt"));
            if Path::new(&p).exists() {
                return Ok(read_readme(&p).map(|content| Readme { filename: "README.txt".into(), content }));
            }
        }
        return Ok(None);
    }

    const BASES: [&str; 6] = ["README", "readme", "DESCRIPTION", "description", "INFO", "info"];
    const EXTS: [&str; 3] = [".md", ".txt", ""];
    let mut candidates = Vec::new();
    if let Some(l) = lang.filter(|l| !l.is_empty()) {
        for b in BASES {
            for e in EXTS {
                candidates.push(format!("{b}.{l}{e}"));
            }
        }
    }
    for b in BASES {
        for e in EXTS {
            candidates.push(format!("{b}{e}"));
        }
    }
    if let Some(mods_path) = steam::ue4ss_mods_path(&game) {
        let mod_dir = np::join2(&mods_path, mod_filename);
        if Path::new(&mod_dir).exists() {
            for name in candidates {
                let p = np::join2(&mod_dir, &name);
                if Path::new(&p).exists() {
                    if let Some(content) = read_readme(&p) {
                        return Ok(Some(Readme { filename: name, content }));
                    }
                }
            }
        }
    }
    // The copy saved at install time (the folder was renamed or removed).
    let saved = np::join2(&readmes_dir, &format!("{mod_filename}.txt"));
    if Path::new(&saved).exists() {
        return Ok(read_readme(&saved).map(|content| Readme { filename: "README.txt".into(), content }));
    }
    Ok(None)
}
