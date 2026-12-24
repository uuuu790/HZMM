//! The core's context: what every module function gets as `&Core`.
//!
//! Replaces the TS module singletons (configStore, logger, the main window
//! for pushes) and the module-level caches, which live in [`State`].

use crate::config_store::ConfigStore;
use crate::events::{CoreEvent, EventSink};
use crate::logger::Logger;
use crate::net::Transport;
use crate::sys::System;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

#[derive(Debug, Clone)]
pub struct Dirs {
    /// `%APPDATA%\hzmm-manager` — config.json, hzmm.log, readmes/, backups...
    pub config_dir: PathBuf,
    /// `os.tmpdir()`.
    pub temp_dir: PathBuf,
    /// `os.homedir()`.
    pub home_dir: PathBuf,
    /// `%LOCALAPPDATA%` (game saves live under it).
    pub local_app_data: PathBuf,
    /// This program's exe.
    pub exe_path: PathBuf,
    /// `%SystemRoot%`.
    pub system_root: PathBuf,
}

impl Dirs {
    /// The real locations, from the environment like the TS did.
    pub fn from_env() -> Dirs {
        let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
        let (home_dir, local_app_data) = home_and_local_app_data(env, crate::sys::profile_dir);
        Dirs {
            config_dir: ConfigStore::default_dir(),
            temp_dir: std::env::temp_dir(),
            home_dir,
            local_app_data,
            exe_path: std::env::current_exe().unwrap_or_default(),
            system_root: env("SystemRoot")
                .or_else(|| env("windir"))
                .unwrap_or_else(|| PathBuf::from("C:\\Windows")),
        }
    }
}

/// os.homedir() and `%LOCALAPPDATA%`, from `env` (the environment) and
/// `profile_dir` (the profile folder Windows keeps for this account).
fn home_and_local_app_data(
    env: impl Fn(&str) -> Option<PathBuf>,
    profile_dir: impl FnOnce() -> Option<PathBuf>,
) -> (PathBuf, PathBuf) {
    // USERPROFILE, unless shorter than three characters, such as "C:":
    // libuv's os.homedir() refused those, and the problem report would mask
    // every path on that drive as the home folder. Else the profile folder,
    // as libuv answered without USERPROFILE. With neither it stays empty, not
    // a guess: the problem report masks every path under the home folder.
    let home = env("USERPROFILE")
        .filter(|p| p.as_os_str().len() >= 3)
        .or_else(profile_dir)
        .unwrap_or_default();
    // LOCALAPPDATA, else the one under the home folder, else the one under
    // C:\. Only an absolute path will do: 7za.exe and WebView2's data go
    // under it, never under the working folder, so an empty or relative
    // LOCALAPPDATA or home folder is passed over.
    let local_app_data = env("LOCALAPPDATA").filter(|p| p.is_absolute()).unwrap_or_else(|| {
        let base = if home.is_absolute() { home.clone() } else { PathBuf::from("C:\\") };
        base.join("AppData").join("Local")
    });
    (home, local_app_data)
}

/// Module caches and in-flight memos (the TS module-level `let`s).
#[derive(Default)]
pub struct State {
    pub github: crate::github_release::State,
    pub game_running: crate::process::State,
    pub steam: crate::steam::State,
    pub app_update: crate::app_updater::State,
    pub scan: crate::mods_scan::State,
    pub nexus: crate::nexus::State,
    pub conflicts: crate::conflicts::State,
    pub game: crate::game::State,
    pub report: crate::report::State,
    pub update_install: crate::app_update::State,
    pub nxm: crate::nxm::State,
    pub saves: crate::saves::State,
}

pub struct Core {
    pub dirs: Dirs,
    pub config: ConfigStore,
    pub log: Logger,
    pub net: Arc<dyn Transport>,
    pub sys: Arc<dyn System>,
    /// `app.getVersion()`.
    pub app_version: String,
    /// `!app.isPackaged`.
    pub dev_build: bool,
    events: RwLock<Option<EventSink>>,
    /// TS `serializeModWrite`: one mod-folder write at a time.
    pub mod_write: Mutex<()>,
    pub state: State,
}

impl Core {
    pub fn new(dirs: Dirs, net: Arc<dyn Transport>, sys: Arc<dyn System>, app_version: &str, dev_build: bool) -> Core {
        Core {
            config: ConfigStore::new(&dirs.config_dir),
            log: Logger::new(&dirs.config_dir),
            dirs,
            net,
            sys,
            app_version: app_version.to_string(),
            dev_build,
            events: RwLock::new(None),
            mod_write: Mutex::new(()),
            state: State::default(),
        }
    }

    /// Where pushes go (the UI sets this once its window exists).
    pub fn set_event_sink(&self, sink: EventSink) {
        *self.events.write().unwrap_or_else(|e| e.into_inner()) = Some(sink);
    }

    /// Push to the UI; dropped when no UI listens (TS: no window yet).
    pub fn emit(&self, ev: CoreEvent) {
        let sink = self.events.read().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(sink) = sink {
            sink(ev);
        }
    }

    /// `HZMM/<version>`.
    pub fn user_agent(&self) -> String {
        format!("HZMM/{}", self.app_version)
    }

    /// The configured game folder, when set.
    pub fn game_path(&self) -> Option<String> {
        self.config.get_string("gamePath").filter(|s| !s.is_empty())
    }

    pub fn config_dir_str(&self) -> String {
        self.dirs.config_dir.to_string_lossy().into_owned()
    }

    /// Run `f` holding the mod-write lock (TS serializeModWrite).
    pub fn with_mod_write<R>(&self, f: impl FnOnce() -> R) -> R {
        let _g = self.mod_write.lock().unwrap_or_else(|e| e.into_inner());
        f()
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use crate::net::fake::FakeTransport;
    use crate::sys::fake::FakeSystem;

    pub struct TestCore {
        pub core: Core,
        pub net: Arc<FakeTransport>,
        pub sys: Arc<FakeSystem>,
        pub events: Arc<Mutex<Vec<CoreEvent>>>,
        pub root: tempfile::TempDir,
    }

    impl std::ops::Deref for TestCore {
        type Target = Core;
        fn deref(&self) -> &Core {
            &self.core
        }
    }

    impl TestCore {
        pub fn root_str(&self) -> String {
            self.root.path().to_string_lossy().into_owned()
        }
        pub fn take_events(&self) -> Vec<CoreEvent> {
            std::mem::take(&mut *self.events.lock().unwrap())
        }
    }

    /// A core whose every folder sits in a fresh temp dir, with a scripted
    /// network and a recording OS.
    pub fn test_core() -> TestCore {
        let root = tempfile::tempdir().unwrap();
        let p = root.path();
        let dirs = Dirs {
            config_dir: p.join("appdata").join("hzmm-manager"),
            temp_dir: p.join("temp"),
            home_dir: p.join("home"),
            local_app_data: p.join("localappdata"),
            exe_path: p.join("app").join("HZMM Manager.exe"),
            system_root: p.join("windows"),
        };
        for d in [&dirs.config_dir, &dirs.temp_dir, &dirs.home_dir, &dirs.local_app_data] {
            std::fs::create_dir_all(d).unwrap();
        }
        let net = Arc::new(FakeTransport::default());
        let sys = Arc::new(FakeSystem::default());
        let core = Core::new(dirs, net.clone(), sys.clone(), "2.0.0", false);
        let events: Arc<Mutex<Vec<CoreEvent>>> = Arc::default();
        let sink = events.clone();
        core.set_event_sink(Arc::new(move |e| sink.lock().unwrap().push(e)));
        TestCore { core, net, sys, events, root }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// Home and local app data for these variables and this profile folder.
    fn dirs_with(vars: &[(&str, &str)], profile: Option<&str>) -> (PathBuf, PathBuf) {
        let var = |k: &str| vars.iter().find(|(name, _)| *name == k).map(|(_, v)| PathBuf::from(v));
        home_and_local_app_data(var, || profile.map(PathBuf::from))
    }

    #[test]
    fn the_home_folder_is_userprofile_else_the_accounts_profile_folder() {
        let profile = Some("D:\\Profiles\\jane");
        let home = |vars: &[(&str, &str)]| dirs_with(vars, profile).0;
        assert_eq!(home(&[("USERPROFILE", "C:\\Users\\Jane")]), PathBuf::from("C:\\Users\\Jane"));
        // Too short to be a folder for libuv.
        for short in ["", "C", "C:"] {
            assert_eq!(home(&[("USERPROFILE", short)]), PathBuf::from("D:\\Profiles\\jane"), "{short:?}");
        }
        assert_eq!(home(&[]), PathBuf::from("D:\\Profiles\\jane"));
        assert_eq!(dirs_with(&[("USERPROFILE", "C:")], None).0, PathBuf::new());
    }

    #[test]
    fn local_app_data_is_an_absolute_path_even_with_no_home_folder() {
        assert_eq!(dirs_with(&[("LOCALAPPDATA", "E:\\Local")], None).1, PathBuf::from("E:\\Local"));
        let under_home = dirs_with(&[("USERPROFILE", "C:\\Users\\Jane")], None).1;
        assert_eq!(under_home, PathBuf::from("C:\\Users\\Jane\\AppData\\Local"));
        let (home, local) = dirs_with(&[], None);
        assert_eq!(home, PathBuf::new());
        assert_eq!(local, PathBuf::from("C:\\AppData\\Local"));
        assert!(local.is_absolute());
    }

    #[test]
    fn an_empty_or_relative_local_app_data_or_home_folder_is_passed_over() {
        // Empty, relative, or relative to the current folder of a drive.
        for not_absolute in ["", "Local", "AppData\\Local", "E:Local", "\\Users\\Jane\\AppData\\Local"] {
            let vars = [("LOCALAPPDATA", not_absolute), ("USERPROFILE", "C:\\Users\\Jane")];
            assert_eq!(dirs_with(&vars, None).1, PathBuf::from("C:\\Users\\Jane\\AppData\\Local"), "{not_absolute:?}");
        }
        // A relative home folder stays the home folder (as libuv gave it), but
        // nothing is placed under it.
        let (home, local) = dirs_with(&[("LOCALAPPDATA", ""), ("USERPROFILE", "Users\\Jane")], None);
        assert_eq!(home, PathBuf::from("Users\\Jane"));
        assert_eq!(local, PathBuf::from("C:\\AppData\\Local"));
        let shared = dirs_with(&[("LOCALAPPDATA", "\\\\server\\share\\Local")], None).1;
        assert_eq!(shared, PathBuf::from("\\\\server\\share\\Local"));
    }
}
