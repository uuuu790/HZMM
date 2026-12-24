//! What Windows knows HZMM by: the identity its notifications and its taskbar
//! button go under. (1.x: app.setAppUserModelId, and what Electron did for
//! notifications by itself.)

use hzmm_core::ctx::Core;
use hzmm_core::error::Error;
use hzmm_core::fsx;
use hzmm_core::startup::APP_USER_MODEL_ID;
use hzmm_core::sys::Hive;
use std::path::Path;

const NAME: &str = "HZMM Manager";

/// Called once at start, before any window.
pub fn set() {
    #[cfg(windows)]
    unsafe {
        let _ = windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(&windows::core::HSTRING::from(APP_USER_MODEL_ID));
    }
}

/// Before a notification: the name and the icon Windows puts on it, which it
/// looks up under the identity. Electron made a Start menu shortcut for that.
pub fn register(core: &Core) {
    let dir = core.dirs.local_app_data.join(NAME);
    let icon = dir.join("icon.png").to_string_lossy().into_owned();
    if !std::fs::read(&icon).is_ok_and(|now| now == crate::page::ICON_PNG) {
        if let Err(e) = fsx::mkdir_p(&dir.to_string_lossy()).and_then(|_| fsx::write_bytes(&icon, crate::page::ICON_PNG)) {
            core.log.warn(format!("Notifications: could not write their icon: {}", Error::from(e).message));
        }
    }
    let key = format!("Software\\Classes\\AppUserModelId\\{APP_USER_MODEL_ID}");
    for (value, data) in [("DisplayName", NAME), ("IconUri", &icon)] {
        if core.sys.reg_get_string(Hive::CurrentUser, &key, value).as_deref() != Some(data) {
            if let Err(e) = core.sys.reg_set_string(Hive::CurrentUser, &key, value, data) {
                core.log.warn(format!("Notifications: could not register their {value}: {}", e.message));
            }
        }
    }
}

/// The shortcut Electron left in the Start menu when 1.x (1.6.0 on) showed a
/// notification: HZMM's identity, and the copy in the temp folder 1.x ran
/// from, gone once 1.x closed. It starts nothing, and Windows takes the
/// taskbar button's icon from it: a blank one. From now on it starts this
/// exe. A development build leaves it alone. Call before the window shows.
#[cfg(windows)]
pub fn mend_start_menu(core: &Core) {
    let Some(app_data) = core.dirs.config_dir.parent() else { return };
    let shortcut = app_data.join("Microsoft\\Windows\\Start Menu\\Programs").join(format!("{NAME}.lnk"));
    if core.dev_build || !shortcut.is_file() {
        return;
    }
    match on_a_com_thread(|| lead_here(&shortcut, &core.dirs.exe_path)) {
        Ok(true) => core.log.info(format!("Start menu: {} starts this HZMM now", shortcut.display())),
        Ok(false) => {}
        Err(e) => core.log.warn(format!("Start menu: could not look at {}: {e}", shortcut.display())),
    }
}

/// A thread of its own: the window's isn't set up for COM yet, and sets it up
/// its own way.
#[cfg(windows)]
fn on_a_com_thread<T: Send>(work: impl FnOnce() -> windows::core::Result<T> + Send) -> windows::core::Result<T> {
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    let run = || unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let done = work();
        CoUninitialize();
        done
    };
    std::thread::scope(|s| s.spawn(run).join()).unwrap_or_else(|_| Err(windows::core::Error::empty()))
}

/// Points the shortcut at `exe` when it has HZMM's identity and starts
/// something else; whether it did.
#[cfg(windows)]
fn lead_here(shortcut: &Path, exe: &Path) -> windows::core::Result<bool> {
    use windows::core::{Interface, HSTRING};
    use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
    use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ};
    use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink, SLGP_RAWPATH};
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        let file: IPersistFile = link.cast()?;
        file.Load(&HSTRING::from(shortcut), STGM_READ)?;
        if link.cast::<IPropertyStore>()?.GetValue(&PKEY_AppUserModel_ID)?.to_string() != APP_USER_MODEL_ID {
            return Ok(false);
        }
        let mut target = [0u16; 1024];
        link.GetPath(&mut target, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)?;
        let length = target.iter().position(|c| *c == 0).unwrap_or(target.len());
        if String::from_utf16_lossy(&target[..length]).eq_ignore_ascii_case(&exe.to_string_lossy()) {
            return Ok(false);
        }
        link.SetPath(&HSTRING::from(exe))?;
        link.SetWorkingDirectory(&HSTRING::from(exe.parent().unwrap_or(exe)))?;
        file.Save(&HSTRING::from(shortcut), true)?;
        Ok(true)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::try_run::TrySystem;
    use hzmm_core::ctx::Dirs;
    use hzmm_core::net::{RawRequest, RawResponse, Transport, TransportError};
    use std::sync::Arc;
    use windows::core::{Interface, HSTRING, PWSTR};
    use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ};
    use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink, SLGP_RAWPATH};

    struct NoNetwork;

    impl Transport for NoNetwork {
        fn send(&self, _req: RawRequest) -> Result<RawResponse, TransportError> {
            Err(TransportError::Other("no network in this test".into()))
        }
    }

    /// A core with its folders in `folder`; its registry stays in memory.
    fn core_in(folder: &Path, dev_build: bool) -> Core {
        let dirs = Dirs {
            config_dir: folder.join("Roaming\\hzmm-manager"),
            temp_dir: folder.join("Temp"),
            home_dir: folder.to_path_buf(),
            local_app_data: folder.join("Local"),
            exe_path: folder.join("Games\\HZMM Manager.exe"),
            system_root: folder.join("Windows"),
        };
        Core::new(dirs, Arc::new(NoNetwork), Arc::new(TrySystem::default()), "2.0.0", dev_build)
    }

    #[test]
    fn notifications_carry_hzmms_name_and_icon() {
        let folder = tempfile::tempdir().unwrap();
        let core = core_in(folder.path(), false);
        register(&core);
        let icon = folder.path().join("Local\\HZMM Manager\\icon.png");
        assert_eq!(std::fs::read(&icon).unwrap(), crate::page::ICON_PNG);
        let value = |name| core.sys.reg_get_string(Hive::CurrentUser, "Software\\Classes\\AppUserModelId\\com.hzmm.mod-manager", name);
        assert_eq!(value("DisplayName").as_deref(), Some("HZMM Manager"));
        assert_eq!(value("IconUri").as_deref(), icon.to_str());
        // An icon of an earlier version gives way.
        std::fs::write(&icon, "old").unwrap();
        register(&core);
        assert_eq!(std::fs::read(&icon).unwrap(), crate::page::ICON_PNG);
    }

    /// A shortcut as Electron wrote it.
    fn write_shortcut(at: &Path, target: &Path, identity: Option<&str>) {
        on_a_com_thread(|| unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(&HSTRING::from(target))?;
            link.SetWorkingDirectory(&HSTRING::from(target.parent().unwrap()))?;
            if let Some(identity) = identity {
                let store: IPropertyStore = link.cast()?;
                store.SetValue(&PKEY_AppUserModel_ID, &PROPVARIANT::from(identity))?;
                store.Commit()?;
            }
            link.cast::<IPersistFile>()?.Save(&HSTRING::from(at), true)
        })
        .unwrap();
    }

    /// What a shortcut starts, in which folder, and its identity.
    fn read_shortcut(at: &Path) -> (String, String, String) {
        on_a_com_thread(|| unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.cast::<IPersistFile>()?.Load(&HSTRING::from(at), STGM_READ)?;
            let (mut target, mut folder) = ([0u16; 1024], [0u16; 1024]);
            link.GetPath(&mut target, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)?;
            link.GetWorkingDirectory(&mut folder)?;
            let text = |mut b: [u16; 1024]| PWSTR(b.as_mut_ptr()).to_string().unwrap();
            Ok((text(target), text(folder), link.cast::<IPropertyStore>()?.GetValue(&PKEY_AppUserModel_ID)?.to_string()))
        })
        .unwrap()
    }

    #[test]
    fn the_shortcut_1x_left_starts_this_hzmm() {
        let folder = tempfile::tempdir().unwrap();
        let programs = folder.path().join("Roaming\\Microsoft\\Windows\\Start Menu\\Programs");
        let shortcut = programs.join("HZMM Manager.lnk");
        let gone = folder.path().join("Temp\\2xK9\\HZMM Manager.exe");
        let core = core_in(folder.path(), false);
        // None there: none is made.
        std::fs::create_dir_all(&programs).unwrap();
        mend_start_menu(&core);
        assert!(!shortcut.exists());

        write_shortcut(&shortcut, &gone, Some(APP_USER_MODEL_ID));
        mend_start_menu(&core_in(folder.path(), true));
        assert_eq!(read_shortcut(&shortcut).0, gone.to_string_lossy(), "a development build leaves it alone");
        mend_start_menu(&core);
        let exe = &core.dirs.exe_path;
        let here = (exe.to_string_lossy().into_owned(), exe.parent().unwrap().to_string_lossy().into_owned(), APP_USER_MODEL_ID.to_string());
        assert_eq!(read_shortcut(&shortcut), here);
        // Right already: not written again.
        let written = std::fs::metadata(&shortcut).unwrap().modified().unwrap();
        mend_start_menu(&core);
        assert_eq!(std::fs::metadata(&shortcut).unwrap().modified().unwrap(), written);

        // The player's own shortcut of that name.
        for identity in [None, Some("com.another.app")] {
            write_shortcut(&shortcut, &gone, identity);
            mend_start_menu(&core);
            assert_eq!(read_shortcut(&shortcut).0, gone.to_string_lossy());
        }
    }
}
