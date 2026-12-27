//! What a hidden test run does instead of touching the desktop, so every
//! button can be pressed with nobody looking:
//! links, folders, the game and Explorer are written to a list, not opened;
//! registry writes (the nxm handler, the login item) stay in memory; the
//! file pickers answer from a file; message boxes answer "cancel". Debug
//! builds with HZMM_TRY_HIDDEN_WINDOW only.
//!
//! HZMM_TRY_DIR names the folder of the exchange files:
//! - `shell.jsonl`: one line per call this module took over;
//! - `dialogs.json`: the pickers' answers, a JSON array of path arrays, taken
//!   from the front (none left, or an empty one: the dialog is cancelled);
//! - `running.txt`: exe names that count as running, one per line;
//! - `admin.txt`: the game needs administrator rights; what is in it is the
//!   player's answer to Windows' question (`yes`, or anything else for no);
//! - `drop.json`: files to drag over the window (see watch_drags).

use hzmm_core::error::{Error, Result};
use hzmm_core::sys::{Hive, Machine, RealSystem, System};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

fn dir() -> Option<PathBuf> {
    std::env::var_os("HZMM_TRY_DIR").map(PathBuf::from)
}

/// Writes down a call that was not made.
pub fn note(what: &str, detail: Value) {
    static LOCK: Mutex<()> = Mutex::new(());
    let _one = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(dir) = dir() else { return };
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("shell.jsonl")) {
        let _ = writeln!(f, "{}", json!({ "do": what, "with": detail }));
    }
}

/// The next answer for a file picker: None outside hidden runs.
pub fn dialog(what: &str) -> Option<Vec<String>> {
    if !crate::shell::try_hidden() {
        return None;
    }
    let file = dir()?.join("dialogs.json");
    let mut queue: Vec<Vec<String>> = std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let answer = if queue.is_empty() { Vec::new() } else { queue.remove(0) };
    let _ = std::fs::write(&file, serde_json::to_string(&queue).unwrap_or_default());
    note(what, json!(answer));
    Some(answer)
}

fn admin_answer() -> Option<String> {
    std::fs::read_to_string(dir()?.join("admin.txt")).ok()
}

/// The real system, but for what would show on the desktop or change this
/// Windows account.
#[derive(Default)]
pub struct TrySystem {
    /// Registry values set (Some) or removed (None) in this run.
    registry: Mutex<HashMap<(bool, String, String), Option<String>>>,
}

fn reg_key(hive: Hive, key: &str, value: &str) -> (bool, String, String) {
    (hive == Hive::CurrentUser, key.to_lowercase(), value.to_lowercase())
}

impl System for TrySystem {
    fn process_running(&self, exe_name: &str) -> bool {
        let Some(list) = dir().and_then(|d| std::fs::read_to_string(d.join("running.txt")).ok()) else { return false };
        list.lines().any(|l| l.trim().eq_ignore_ascii_case(exe_name))
    }
    fn open_external(&self, url: &str) -> Result<()> {
        note("openExternal", json!(url));
        Ok(())
    }
    fn open_path(&self, path: &str) -> Result<()> {
        note("openPath", json!(path));
        Ok(())
    }
    fn show_item_in_folder(&self, path: &str) {
        note("showItemInFolder", json!(path));
    }
    fn reg_get_string(&self, hive: Hive, key: &str, value: &str) -> Option<String> {
        if let Some(set) = self.registry.lock().unwrap_or_else(|e| e.into_inner()).get(&reg_key(hive, key, value)) {
            return set.clone();
        }
        RealSystem.reg_get_string(hive, key, value)
    }
    fn reg_set_string(&self, hive: Hive, key: &str, value: &str, data: &str) -> Result<()> {
        note("regSet", json!([key, value, data]));
        self.registry.lock().unwrap_or_else(|e| e.into_inner()).insert(reg_key(hive, key, value), Some(data.to_string()));
        Ok(())
    }
    fn reg_delete_value(&self, hive: Hive, key: &str, value: &str) -> Result<()> {
        note("regDelete", json!([key, value]));
        self.registry.lock().unwrap_or_else(|e| e.into_inner()).insert(reg_key(hive, key, value), None);
        Ok(())
    }
    fn reg_delete_tree(&self, hive: Hive, key: &str) -> Result<()> {
        note("regDeleteTree", json!(key));
        let gone = key.to_lowercase();
        let user = hive == Hive::CurrentUser;
        for ((h, k, _), data) in self.registry.lock().unwrap_or_else(|e| e.into_inner()).iter_mut() {
            if *h == user && (*k == gone || k.starts_with(&format!("{gone}\\"))) {
                *data = None;
            }
        }
        Ok(())
    }
    fn spawn_detached(&self, exe: &str, args: &[String], cwd: Option<&str>) -> Result<()> {
        note("spawn", json!([exe, args, cwd]));
        // HZMM starting again after a lost page: hidden like this one.
        if args.iter().any(|a| a == crate::webview::PAGE_LOST_FLAG) {
            return RealSystem.spawn_detached(exe, args, cwd);
        }
        if admin_answer().is_some() {
            return Err(Error { message: format!("spawn {exe} EACCES"), code: Some("EACCES"), extra: None });
        }
        Ok(())
    }
    fn start_from_shell(&self, exe: &str, cwd: &str) -> Result<bool> {
        note("startFromShell", json!([exe, cwd]));
        Ok(admin_answer().is_some_and(|answer| answer.trim() == "yes"))
    }
    fn file_version(&self, path: &str) -> Option<String> {
        RealSystem.file_version(path)
    }
    fn ui_locale(&self) -> String {
        RealSystem.ui_locale()
    }
    fn machine(&self) -> Machine {
        RealSystem.machine()
    }
    fn run_powershell(&self, script: &str, timeout: Duration) -> std::result::Result<String, String> {
        RealSystem.run_powershell(script, timeout)
    }
}

// ── Files dragged from Explorer ─────────────────────────────────────────

#[derive(serde::Deserialize)]
struct TryDrag {
    /// The files dragged; none = something that isn't files (text).
    paths: Vec<String>,
    /// The places the pointer passes, in screen pixels from the page's corner.
    moves: Vec<(i32, i32)>,
    /// Let go at the last place, or drag out of the window.
    drop: bool,
}

/// Files dragged over the window: a hidden run's window is never under a
/// pointer, so its own OLE drop target (wry's) is called as a drag from
/// Explorer would. Takes `drop.json` (a TryDrag) from HZMM_TRY_DIR when it
/// appears there; each step's answer to the pointer goes to `shell.jsonl`.
pub async fn watch_drags() {
    use dioxus::desktop::tao::platform::windows::WindowExtWindows;
    let Some(file) = dir().map(|d| d.join("drop.json")) else { return };
    let hwnd = dioxus::desktop::window().window.hwnd() as *mut std::ffi::c_void;
    loop {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let Some(drag) = std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str::<TryDrag>(&t).ok()) else { continue };
        let _ = std::fs::remove_file(&file);
        if let Err(e) = play_drag(windows::Win32::Foundation::HWND(hwnd), drag).await {
            note("dragFailed", json!(e.to_string()));
        }
    }
}

async fn play_drag(window: windows::Win32::Foundation::HWND, drag: TryDrag) -> windows::core::Result<()> {
    use windows::core::Interface;
    use windows::Win32::Foundation::{POINT, POINTL};
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::System::Ole::{IDropTarget, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK};
    use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;

    let Some((hwnd, raw)) = drop_target(window) else {
        note("dragFailed", json!("no drop target"));
        return Ok(());
    };
    // SAFETY: the pointer RegisterDragDrop keeps on a window of this process,
    // read on the window's own thread; the clone keeps the object alive.
    let target: IDropTarget = unsafe { IDropTarget::from_raw_borrowed(&raw) }.cloned().ok_or_else(windows::core::Error::empty)?;
    let data = data_object(&drag.paths)?;
    let offered = DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_LINK.0);
    let at = |(x, y): (i32, i32)| {
        let mut p = POINT { x, y };
        unsafe { let _ = ClientToScreen(hwnd, &mut p); }
        POINTL { x: p.x, y: p.y }
    };
    let mut answers = Vec::new();
    let first = drag.moves.first().copied().unwrap_or_default();
    let mut effect = offered;
    unsafe { target.DragEnter(&data, MODIFIERKEYS_FLAGS(1), at(first), &mut effect)? };
    answers.push(effect.0);
    for place in &drag.moves {
        // Explorer's drag loop asks again and again while the pointer rests.
        for _ in 0..3 {
            effect = offered;
            unsafe { target.DragOver(MODIFIERKEYS_FLAGS(1), at(*place), &mut effect)? };
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        answers.push(effect.0);
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    if drag.drop {
        effect = offered;
        unsafe { target.Drop(&data, MODIFIERKEYS_FLAGS(0), at(drag.moves.last().copied().unwrap_or_default()), &mut effect)? };
        answers.push(effect.0);
    } else {
        unsafe { target.DragLeave()? };
    }
    note("dragged", json!(answers));
    Ok(())
}

/// The window's child that takes drops, and its drop target.
fn drop_target(window: windows::Win32::Foundation::HWND) -> Option<(windows::Win32::Foundation::HWND, *mut std::ffi::c_void)> {
    use windows::core::{w, BOOL};
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{EnumChildWindows, GetPropW};
    unsafe extern "system" fn each(hwnd: HWND, found: LPARAM) -> BOOL {
        // SAFETY: `found` is the Option below, alive during EnumChildWindows.
        let found = unsafe { &mut *(found.0 as *mut Option<(HWND, *mut std::ffi::c_void)>) };
        let target = unsafe { GetPropW(hwnd, w!("OleDropTargetInterface")) };
        if !target.0.is_null() {
            *found = Some((hwnd, target.0));
        }
        BOOL(found.is_none() as i32)
    }
    let mut found = None;
    unsafe { let _ = EnumChildWindows(Some(window), Some(each), LPARAM(&mut found as *mut _ as isize)); }
    found
}

/// A data object holding `paths` as Explorer's does (CF_HDROP), or a text
/// when there are none.
fn data_object(paths: &[String]) -> windows::core::Result<windows::Win32::System::Com::IDataObject> {
    use windows::core::Interface;
    use windows::Win32::System::Com::{IDataObject, DVASPECT_CONTENT, FORMATETC, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL};
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT};
    use windows::Win32::System::Ole::{CF_HDROP, CF_UNICODETEXT};
    #[link(name = "shell32")]
    extern "system" {
        fn SHCreateDataObject(folder: *const std::ffi::c_void, count: u32, children: *const *const std::ffi::c_void, inner: *mut std::ffi::c_void, iid: *const windows::core::GUID, out: *mut *mut std::ffi::c_void) -> windows::core::HRESULT;
    }
    let mut bytes: Vec<u8> = Vec::new();
    let format = if paths.is_empty() {
        bytes.extend("just text\0".encode_utf16().flat_map(u16::to_le_bytes));
        CF_UNICODETEXT.0
    } else {
        // DROPFILES: where the list starts, a point, "not client area", wide.
        for v in [20u32, 0, 0, 0, 1] {
            bytes.extend(v.to_le_bytes());
        }
        for p in paths {
            bytes.extend(p.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
        }
        bytes.extend([0, 0]);
        CF_HDROP.0
    };
    unsafe {
        let mut out = std::ptr::null_mut();
        SHCreateDataObject(std::ptr::null(), 0, std::ptr::null(), std::ptr::null_mut(), &IDataObject::IID, &mut out).ok()?;
        let object = IDataObject::from_raw(out);
        let memory = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len())?;
        let to = GlobalLock(memory) as *mut u8;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), to, bytes.len());
        let _ = GlobalUnlock(memory);
        let kind = FORMATETC { cfFormat: format, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
        let medium = STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, u: STGMEDIUM_0 { hGlobal: memory }, pUnkForRelease: std::mem::ManuallyDrop::new(None) };
        // The object owns the memory from here on.
        object.SetData(&kind, &medium, true)?;
        Ok(object)
    }
}
