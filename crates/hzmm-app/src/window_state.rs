//! The window's place, size, and maximized and full-screen states across
//! launches (Electron's electron-window-state), in window-state.json in the
//! settings folder. The first launch after 1.x starts from Electron's file in
//! its profile folder (%APPDATA%\hzmm-app), which is only read.
//!
//! As electron-window-state: a saved place that isn't wholly on one display
//! any more (a monitor unplugged) is dropped for the default, a centred
//! 1280×800; the place kept is the last one the window had while neither
//! minimized, maximized nor in full screen.

use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Electron's window, in 100%-scale units.
pub const DEFAULT_SIZE: (f64, f64) = (1280.0, 800.0);
pub const MIN_SIZE: (f64, f64) = (900.0, 600.0);
const FILE: &str = "window-state.json";
/// Where 1.x (Electron) kept it: its profile folder beside ours in %APPDATA%,
/// named after package.json's name (userData; there was never a productName).
const ELECTRON_PROFILE: &str = "hzmm-app";

/// What the file holds. `x` / `y`: the top-left corner of what shows of the
/// window (the page; around it Windows keeps an invisible resize border) in
/// screen pixels, as Electron's frameless window had it; `width` / `height`:
/// its size in 100%-scale units, so it keeps its look when the display scale
/// changes.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Saved {
    pub x: i32,
    pub y: i32,
    pub width: f64,
    pub height: f64,
    #[serde(default)]
    pub is_maximized: bool,
    #[serde(default)]
    pub is_full_screen: bool,
}

/// electron-window-state's file: everything in Electron's units (screen
/// pixels ÷ the display's scale).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ElectronSaved {
    x: Option<f64>,
    y: Option<f64>,
    width: Option<f64>,
    height: Option<f64>,
    #[serde(default)]
    is_maximized: bool,
    #[serde(default)]
    is_full_screen: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    fn contains(&self, other: &Rect) -> bool {
        other.left >= self.left && other.top >= self.top && other.right <= self.right && other.bottom <= self.bottom
    }
    fn contains_point(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
}

/// A display, in screen pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Monitor {
    pub rect: Rect,
    /// Without the taskbar.
    pub work: Rect,
    pub scale: f64,
    pub primary: bool,
}

/// Where and how the window opens. No position: Windows places it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    pub position: Option<(i32, i32)>,
    pub width: f64,
    pub height: f64,
    pub maximized: bool,
    pub full_screen: bool,
}

static INITIAL: OnceLock<Placement> = OnceLock::new();

/// The placement the window opened with (main computes it, the App applies
/// the maximized and full-screen states once the page is in).
pub fn initial() -> Option<Placement> {
    INITIAL.get().copied()
}

/// At launch: the saved state against today's displays.
pub fn load(config_dir: &Path) -> Placement {
    let monitors = monitors();
    let placement = choose(read_saved(config_dir, &monitors), &monitors);
    let _ = INITIAL.set(placement);
    placement
}

/// Ours, else (the first launch after 1.x) Electron's.
fn read_saved(config_dir: &Path, monitors: &[Monitor]) -> Option<Saved> {
    let ours = std::fs::read(config_dir.join(FILE)).ok().and_then(|b| serde_json::from_slice::<Saved>(&b).ok());
    ours.or_else(|| {
        let electron = config_dir.parent()?.join(ELECTRON_PROFILE).join(FILE);
        let e = serde_json::from_slice::<ElectronSaved>(&std::fs::read(electron).ok()?).ok()?;
        from_electron(&e, monitors)
    })
}

/// Electron's units to ours: the primary display's scale for the corner
/// (exact on one display, or several at one scale).
fn from_electron(e: &ElectronSaved, monitors: &[Monitor]) -> Option<Saved> {
    let scale = monitors.iter().find(|m| m.primary).or(monitors.first()).map_or(1.0, |m| m.scale);
    let (x, y, width, height) = (e.x?, e.y?, e.width?, e.height?);
    [x, y, width, height].iter().all(|v| v.is_finite()).then_some(())?;
    Some(Saved {
        x: (x * scale).round() as i32,
        y: (y * scale).round() as i32,
        width,
        height,
        is_maximized: e.is_maximized,
        is_full_screen: e.is_full_screen,
    })
}

fn choose(saved: Option<Saved>, monitors: &[Monitor]) -> Placement {
    if let Some(s) = saved.filter(|s| s.width.is_finite() && s.height.is_finite() && s.width > 0.0 && s.height > 0.0) {
        let width = s.width.max(MIN_SIZE.0);
        let height = s.height.max(MIN_SIZE.1);
        // The size in pixels at the scale of the display the corner is on.
        if let Some(m) = monitors.iter().find(|m| m.rect.contains_point(s.x, s.y)) {
            let rect = Rect {
                left: s.x,
                top: s.y,
                right: s.x + (width * m.scale).round() as i32,
                bottom: s.y + (height * m.scale).round() as i32,
            };
            if monitors.iter().any(|m| m.rect.contains(&rect)) {
                return Placement { position: Some((s.x, s.y)), width, height, maximized: s.is_maximized, full_screen: s.is_full_screen };
            }
        }
    }
    default_placement(monitors)
}

/// Centred in the primary display's work area, shrunk to fit a small one.
fn default_placement(monitors: &[Monitor]) -> Placement {
    let Some(m) = monitors.iter().find(|m| m.primary).or(monitors.first()) else {
        return Placement { position: None, width: DEFAULT_SIZE.0, height: DEFAULT_SIZE.1, maximized: false, full_screen: false };
    };
    let work_w = f64::from(m.work.right - m.work.left);
    let work_h = f64::from(m.work.bottom - m.work.top);
    let width = DEFAULT_SIZE.0.min(work_w / m.scale).max(MIN_SIZE.0);
    let height = DEFAULT_SIZE.1.min(work_h / m.scale).max(MIN_SIZE.1);
    let x = m.work.left + ((work_w - width * m.scale) / 2.0).max(0.0).round() as i32;
    let y = m.work.top + ((work_h - height * m.scale) / 2.0).max(0.0).round() as i32;
    Placement { position: Some((x, y)), width, height, maximized: false, full_screen: false }
}

#[cfg(windows)]
fn monitors() -> Vec<Monitor> {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{LPARAM, RECT};
    use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO};
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;

    fn rect(r: RECT) -> Rect {
        Rect { left: r.left, top: r.top, right: r.right, bottom: r.bottom }
    }
    unsafe extern "system" fn each(monitor: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        let list = unsafe { &mut *(data.0 as *mut Vec<Monitor>) };
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
            let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
            let _ = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
            list.push(Monitor {
                rect: rect(info.rcMonitor),
                work: rect(info.rcWork),
                scale: f64::from(dpi_x.max(1)) / 96.0,
                primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
            });
        }
        BOOL(1)
    }
    let mut list: Vec<Monitor> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut list as *mut Vec<Monitor> as isize));
    }
    list
}

#[cfg(not(windows))]
fn monitors() -> Vec<Monitor> {
    Vec::new()
}

// --- Keeping it up to date (UI thread) -----------------------------------

struct Tracked {
    path: PathBuf,
    /// The place to come back to: the last one while neither minimized,
    /// maximized nor in full screen.
    normal: Saved,
    written: Option<Saved>,
}

thread_local! {
    static TRACKED: RefCell<Option<Tracked>> = const { RefCell::new(None) };
}

/// Starts following the window (the App, once it is up, before Dioxus shows
/// it). The window was created with its own rectangle at the saved corner:
/// it moves by the invisible border, so what shows sits there.
pub fn start(config_dir: &Path, window: &dioxus::desktop::tao::window::Window) {
    let placement = initial().unwrap_or(Placement {
        position: None,
        width: DEFAULT_SIZE.0,
        height: DEFAULT_SIZE.1,
        maximized: false,
        full_screen: false,
    });
    let (x, y) = match placement.position {
        Some((x, y)) => {
            if let (Ok(inner), Ok(outer)) = (window.inner_position(), window.outer_position()) {
                let border = (inner.x - outer.x, inner.y - outer.y);
                if border != (0, 0) {
                    window.set_outer_position(dioxus::desktop::tao::dpi::PhysicalPosition::new(x - border.0, y - border.1));
                }
            }
            (x, y)
        }
        None => window.inner_position().map(|p| (p.x, p.y)).unwrap_or((0, 0)),
    };
    let normal = Saved {
        x,
        y,
        width: placement.width,
        height: placement.height,
        is_maximized: placement.maximized,
        is_full_screen: placement.full_screen,
    };
    TRACKED.with(|t| *t.borrow_mut() = Some(Tracked { path: config_dir.join(FILE), normal, written: None }));
}

/// The window moved or changed size (or maximized, went full screen, came
/// back).
pub fn track(window: &dioxus::desktop::tao::window::Window) {
    TRACKED.with(|t| {
        let mut t = t.borrow_mut();
        let Some(t) = t.as_mut() else { return };
        let maximized = window.is_maximized();
        let full_screen = window.fullscreen().is_some();
        if !maximized && !full_screen && !window.is_minimized() {
            let scale = window.scale_factor();
            let size = window.inner_size().to_logical::<f64>(scale);
            if let Ok(pos) = window.inner_position() {
                if size.width > 0.0 && size.height > 0.0 {
                    t.normal = Saved {
                        x: pos.x,
                        y: pos.y,
                        width: size.width.round(),
                        height: size.height.round(),
                        is_maximized: false,
                        is_full_screen: false,
                    };
                }
            }
        }
        // Minimized keeps the state it was minimized from.
        if !window.is_minimized() {
            t.normal.is_maximized = maximized;
            t.normal.is_full_screen = full_screen;
        }
    });
}

/// Writes the state if it changed since the last write.
pub fn save() {
    let pending = TRACKED.with(|t| {
        let t = t.borrow();
        let t = t.as_ref()?;
        (t.written != Some(t.normal)).then(|| (t.path.clone(), t.normal))
    });
    let Some((path, state)) = pending else { return };
    let json = serde_json::to_vec_pretty(&state).unwrap_or_default();
    match hzmm_core::fsx::atomic_write(&path.to_string_lossy(), &json) {
        Ok(()) => TRACKED.with(|t| {
            if let Some(t) = t.borrow_mut().as_mut() {
                t.written = Some(state);
            }
        }),
        Err(e) => {
            if let Some(core) = crate::bridge::try_core() {
                core.log.warn(format!("Could not save the window's place: {}", e.message));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(left: i32, top: i32, w: i32, h: i32, scale: f64, primary: bool) -> Monitor {
        let rect = Rect { left, top, right: left + w, bottom: top + h };
        Monitor { rect, work: Rect { bottom: rect.bottom - (48.0 * scale) as i32, ..rect }, scale, primary }
    }

    #[test]
    fn a_saved_place_on_a_display_comes_back() {
        let ms = [monitor(0, 0, 2560, 1440, 1.5, true)];
        let s = Saved { x: 100, y: 80, width: 1400.0, height: 850.0, is_maximized: true, is_full_screen: false };
        assert_eq!(choose(Some(s), &ms), Placement { position: Some((100, 80)), width: 1400.0, height: 850.0, maximized: true, full_screen: false });
    }

    #[test]
    fn a_place_off_every_display_falls_back_to_the_default() {
        let ms = [monitor(0, 0, 1920, 1080, 1.0, true)];
        let default = Placement { position: Some((320, 116)), width: 1280.0, height: 800.0, maximized: false, full_screen: false };
        // The monitor it was on is gone.
        let gone = Saved { x: 2000, y: 100, width: 1280.0, height: 800.0, is_maximized: true, is_full_screen: false };
        assert_eq!(choose(Some(gone), &ms), default);
        // Half off the edge.
        let half = Saved { x: 1200, y: 100, width: 1280.0, height: 800.0, is_maximized: false, is_full_screen: false };
        assert_eq!(choose(Some(half), &ms), default);
        assert_eq!(choose(None, &ms), default);
    }

    #[test]
    fn a_window_may_sit_on_a_second_display_at_its_own_scale() {
        let ms = [monitor(0, 0, 1920, 1080, 1.0, true), monitor(1920, 0, 3840, 2160, 2.0, false)];
        let s = Saved { x: 2000, y: 100, width: 1600.0, height: 900.0, is_maximized: false, is_full_screen: false };
        assert_eq!(choose(Some(s), &ms).position, Some((2000, 100)));
        // 1600 units are 3200 pixels there: past its right edge from x = 3000.
        let past = Saved { x: 3000, ..s };
        assert_eq!(choose(Some(past), &ms).position, Some((320, 116)));
    }

    #[test]
    fn the_default_fits_a_small_display() {
        let ms = [monitor(0, 0, 1366, 768, 1.0, true)];
        let p = choose(None, &ms);
        assert_eq!((p.width, p.height), (1280.0, 720.0));
        assert_eq!(p.position, Some((43, 0)));
        assert_eq!(choose(None, &[]).position, None);
    }

    #[test]
    fn electron_units_become_pixels_at_the_primary_scale() {
        let ms = [monitor(0, 0, 2560, 1440, 1.25, true)];
        let e: ElectronSaved =
            serde_json::from_str(r#"{"width":1300,"height":820,"x":200,"y":100,"isMaximized":false,"isFullScreen":false,"displayBounds":{"x":0,"y":0,"width":2048,"height":1152}}"#).unwrap();
        assert_eq!(from_electron(&e, &ms), Some(Saved { x: 250, y: 125, width: 1300.0, height: 820.0, is_maximized: false, is_full_screen: false }));
        // Electron left no place, only the maximized state: the default.
        let bare: ElectronSaved = serde_json::from_str(r#"{"width":1280,"height":800,"isMaximized":true}"#).unwrap();
        assert_eq!(from_electron(&bare, &ms), None);
    }

    #[test]
    fn full_screen_comes_back_with_the_place_it_left() {
        let ms = [monitor(0, 0, 1920, 1080, 1.0, true)];
        let s = Saved { x: 100, y: 80, width: 1280.0, height: 800.0, is_maximized: true, is_full_screen: true };
        let p = choose(Some(s), &ms);
        assert!(p.maximized && p.full_screen);
        assert_eq!(p.position, Some((100, 80)));
        // A place off every display: the default, neither.
        assert!(!choose(Some(Saved { x: 5000, ..s }), &ms).full_screen);
        // 1.x's file says it too.
        let e: ElectronSaved = serde_json::from_str(r#"{"width":1300,"height":820,"x":200,"y":100,"isMaximized":false,"isFullScreen":true}"#).unwrap();
        assert_eq!(from_electron(&e, &ms).map(|s| (s.is_maximized, s.is_full_screen)), Some((false, true)));
        // Our file from before it was written: not in full screen.
        let old: Saved = serde_json::from_str(r#"{"x":10,"y":20,"width":1280.0,"height":800.0,"isMaximized":true}"#).unwrap();
        assert!(old.is_maximized && !old.is_full_screen);
        assert!(serde_json::to_string(&s).unwrap().contains(r#""isFullScreen":true"#));
    }

    #[test]
    fn the_first_launch_after_1x_reads_its_file_from_its_profile() {
        let ms = [monitor(0, 0, 1920, 1080, 1.0, true)];
        let appdata = tempfile::tempdir().unwrap();
        let config = appdata.path().join("hzmm-manager");
        std::fs::create_dir(&config).unwrap();
        assert_eq!(read_saved(&config, &ms), None);
        // Electron's userData: package.json's name in %APPDATA%.
        let profile = appdata.path().join("hzmm-app");
        std::fs::create_dir(&profile).unwrap();
        std::fs::write(
            profile.join(FILE),
            r#"{"width":1660,"height":964,"x":315,"y":180,"isMaximized":false,"isFullScreen":true,"displayBounds":{"x":0,"y":0,"width":1920,"height":1080}}"#,
        )
        .unwrap();
        assert_eq!(read_saved(&config, &ms), Some(Saved { x: 315, y: 180, width: 1660.0, height: 964.0, is_maximized: false, is_full_screen: true }));
        // Ours, once written, comes first.
        std::fs::write(config.join(FILE), r#"{"x":10,"y":20,"width":1280.0,"height":800.0}"#).unwrap();
        assert_eq!(read_saved(&config, &ms).map(|s| (s.x, s.y, s.is_full_screen)), Some((10, 20, false)));
    }

    #[test]
    fn too_small_a_size_grows_to_the_minimum() {
        let ms = [monitor(0, 0, 1920, 1080, 1.0, true)];
        let s = Saved { x: 10, y: 10, width: 500.0, height: 300.0, is_maximized: false, is_full_screen: false };
        let p = choose(Some(s), &ms);
        assert_eq!((p.width, p.height), MIN_SIZE);
    }
}
