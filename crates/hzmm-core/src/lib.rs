//! HZMM Manager's core: everything but the window (that is hzmm-app). In
//! comments, "1.x" is the Electron version, and a `services/….ts` or
//! `ipc/….ts` a file of it.

pub mod error;
pub mod node_path;
pub mod types;
pub mod constants;
pub mod events;
pub mod ctx;

pub mod app_update;
pub mod app_updater;
pub mod archive;
pub mod collator;
pub mod config_store;
pub mod conflicts;
pub mod fsx;
pub mod game;
pub mod github_release;
pub mod icu;
pub mod interrupted;
pub mod js;
pub mod lenient;
pub mod locale;
pub mod locale_fmt;
pub mod logger;
pub mod lua_syntax;
pub mod main_text;
pub mod mod_versions;
pub mod mods;
pub mod mods_config;
pub mod mods_download;
pub mod mods_install;
pub mod mods_order;
pub mod mods_profiles;
pub mod mods_readme;
pub mod mods_registry;
pub mod mods_renamed_update;
pub mod mods_scan;
pub mod mods_update_flow;
pub mod mods_update_state;
pub mod net;
pub mod net_proxy;
pub mod nexus;
pub mod nexus_cache;
pub mod nexus_claim;
pub mod nexus_file_family;
pub mod nexus_install_tracker;
pub mod nexus_update_checker;
pub mod nexus_v2;
pub mod notices;
pub mod nxm;
pub mod pak;
pub mod path_safety;
pub mod portable_cleanup;
pub mod process;
pub mod rar;
pub mod readme;
pub mod report;
pub mod report_format;
pub mod saves;
pub mod settings;
pub mod seven_zip;
pub mod startup;
pub mod steam;
pub mod sys;
pub mod ue4ss;
pub mod ui_logic;
pub mod workshop;

#[cfg(test)]
pub(crate) mod test_util;

pub use ctx::Core;
pub use error::{Error, Result};
