//! Snap Layouts on the page's maximize button, on Windows 11.
//!
//! 1.x's caption buttons were Electron's native ones: Windows showed its Snap
//! Layouts flyout while the mouse rested on the maximize button. HZMM's
//! caption buttons are HTML (layout.rs CaptionButtons), drawn by WebView2's
//! windows in another process: Windows' hit test over the button never
//! reaches a window of HZMM's, so Windows never learns a maximize button is
//! there. As Windows Terminal does over its title bar, a transparent child
//! window of HZMM's own, on the window's thread, lies over the button: it
//! answers the hit test with HTMAXBUTTON (what Windows looks for to show the
//! flyout), takes the button's presses itself (the window maximized or
//! restored as from a native button), hands the look the button should have
//! back to the page, which no longer sees that mouse (layout.rs
//! MAX_BUTTON_NC), and goes by the button's name.
//!
//! Only a run that asks for it gets one (`install`: debug builds with
//! HZMM_TRY_SNAP_OVERLAY set). Whether the flyout really comes, whether
//! nothing shows over the button, and where the keyboard focus goes after a
//! click have not been seen on a visible window yet; until then every other
//! run has no window over the button, and the HTML button works alone, with
//! no Snap Layouts.
//!
//! Its place comes from the caption's own sizes, which the page keeps in
//! device-independent pixels whatever the UI zoom, so it follows every
//! change of the window at once, with no word from the page. It is hidden in
//! full screen (where the HTML button leaves full screen instead), while the
//! window is minimized, hidden or disabled, and never made before Windows 11
//! (no Snap Layouts there): the HTML button then works alone.
#![cfg_attr(not(windows), allow(dead_code))]

use crate::components::layout::{NcVisual, CAPTION_BUTTON_WIDTH, CAPTION_HEIGHT};

/// The first build of Windows 11, the first with Snap Layouts.
const SNAP_LAYOUTS_BUILD: u32 = 22_000;

/// Whether a Windows build number (the registry's CurrentBuildNumber) has
/// Snap Layouts.
fn has_snap_layouts(build: Option<&str>) -> bool {
    build.and_then(|b| b.trim().parse::<u32>().ok()).is_some_and(|b| b >= SNAP_LAYOUTS_BUILD)
}

/// Whether this is Windows 11 (its caption glyphs have rounded corners).
pub fn on_windows_11() -> bool {
    #[cfg(windows)]
    {
        static HERE: std::sync::LazyLock<bool> = std::sync::LazyLock::new(win::snap_layouts_here);
        *HERE
    }
    #[cfg(not(windows))]
    false
}

/// The environment variable a run asks for a window over the button with.
const SWITCH: &str = "HZMM_TRY_SNAP_OVERLAY";

/// The window laid over the button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// Windows Terminal's recipe: layered, with no surface of its own, so
    /// there is nothing to draw and nothing under it is hidden or flickers;
    /// a plain one where Windows refuses a layered child window.
    Layered,
    /// A plain child window that never paints, to compare the two.
    Plain,
}

/// The window a run asks for over the button: in a debug build (`debug`),
/// HZMM_TRY_SNAP_OVERLAY (`switch`) set to `plain` for the plain one, to any
/// other value for the layered one. None, the default and always in release
/// builds: no window over the button.
fn asked_for(debug: bool, switch: Option<&str>) -> Option<Kind> {
    match switch.map(str::trim) {
        _ if !debug => None,
        None | Some("") => None,
        Some("plain") => Some(Kind::Plain),
        Some(_) => Some(Kind::Layered),
    }
}

/// `dip` device-independent pixels at `dpi`, in physical pixels.
fn px(dip: f64, dpi: u32) -> i32 {
    (dip * f64::from(dpi) / 96.0).round() as i32
}

/// Where the maximize button is in a client area `client_width` physical
/// pixels wide at `dpi`, as (x, y, width, height) in physical pixels: the
/// second caption button from the right along the top, up to where the close
/// button starts. The caption's buttons fill the page's top-right corner, and
/// the page fills the client area from its top-left corner (wry's container).
pub(crate) fn max_button_rect(client_width: i32, dpi: u32) -> (i32, i32, i32, i32) {
    let two_buttons = px(2.0 * CAPTION_BUTTON_WIDTH, dpi);
    (client_width - two_buttons, 0, two_buttons - px(CAPTION_BUTTON_WIDTH, dpi), px(CAPTION_HEIGHT, dpi))
}

/// WS_MAXIMIZEBOX.
const MAXIMIZE_BOX: u32 = 0x0001_0000;

/// Whether the overlay lies over the button, from HZMM's window: whether it
/// is `enabled` (no dialog of HZMM's in front of it), its window `style`
/// (tao takes the maximize box away in full screen, where the HTML button
/// leaves full screen instead) and whether it is minimized (`iconic`).
pub(crate) fn overlay_shown(enabled: bool, style: u32, iconic: bool) -> bool {
    enabled && style & MAXIMIZE_BOX != 0 && !iconic
}

/// What the mouse does over the overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NcEvent {
    /// It moves over the button.
    Move,
    /// The left button goes down on it (a double click's second press too).
    Down,
    /// The left button comes up on it.
    Up,
    /// It left the overlay.
    Leave,
    /// Something else took the mouse (a capture, a menu): the press under way
    /// is dropped.
    CaptureChanged,
    /// The overlay was hidden.
    Hide,
}

/// The mouse over the overlay: whether it is there (`hovered`), whether the
/// left button went down there and hasn't come up (`armed`), whether Windows
/// says when it leaves (`tracking`), and the look the page was last given.
/// There is no mouse capture: a capture left behind would keep every press
/// from the page. So a press dragged off the button and back before its
/// release is no click.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct NcState {
    hovered: bool,
    armed: bool,
    tracking: bool,
    shown: NcVisual,
}

impl NcState {
    /// `event` happened: the button's look when it changed, and whether the
    /// event makes a click (the left button down, then up, on the button).
    pub(crate) fn step(&mut self, event: NcEvent) -> (Option<NcVisual>, bool) {
        let mut click = false;
        match event {
            NcEvent::Move => self.hovered = true,
            NcEvent::Down => {
                self.hovered = true;
                self.armed = true;
            }
            NcEvent::Up => {
                click = self.armed;
                self.armed = false;
            }
            NcEvent::CaptureChanged => self.armed = false,
            NcEvent::Leave | NcEvent::Hide => *self = NcState { shown: self.shown, ..NcState::default() },
        }
        let look = if self.armed {
            NcVisual::Press
        } else if self.hovered {
            NcVisual::Hover
        } else {
            NcVisual::Idle
        };
        let changed = (look != self.shown).then_some(look);
        self.shown = look;
        (changed, click)
    }
}

/// A point on the screen as a mouse message carries it (GET_X_LPARAM,
/// GET_Y_LPARAM): two signed words, negative on a display left of or above
/// the main one.
fn screen_point(lparam: isize) -> (i32, i32) {
    let packed = lparam as u32;
    (i32::from(packed as u16 as i16), i32::from((packed >> 16) as u16 as i16))
}

/// Whether the point is inside the rectangle (left, top, right, bottom), its
/// right and bottom edges outside as Windows has them.
fn contains((left, top, right, bottom): (i32, i32, i32, i32), (x, y): (i32, i32)) -> bool {
    (left..right).contains(&x) && (top..bottom).contains(&y)
}

/// Lays a window over the maximize button of HZMM's `window` when the run
/// asks for one (`asked_for`), on Windows 11; the button's looks then come
/// on the channel returned. None: no window over the button, and the HTML
/// button works alone.
#[cfg(windows)]
pub fn install(window: &dioxus::desktop::tao::window::Window) -> Option<tokio::sync::mpsc::UnboundedReceiver<NcVisual>> {
    win::install_as(window, asked_for(cfg!(debug_assertions), std::env::var(SWITCH).ok().as_deref())?)
}

#[cfg(windows)]
pub use win::{set_name, uninstall};

#[cfg(all(windows, test))]
pub(crate) use win::{installed, name};

/// No Snap Layouts outside Windows: the HTML button works alone.
#[cfg(not(windows))]
pub fn install(_window: &dioxus::desktop::tao::window::Window) -> Option<tokio::sync::mpsc::UnboundedReceiver<NcVisual>> {
    None
}

#[cfg(not(windows))]
pub fn set_name(_name: &'static str) {}

#[cfg(not(windows))]
pub fn uninstall() {}

#[cfg(all(not(windows), test))]
pub(crate) fn installed() -> bool {
    false
}

#[cfg(windows)]
mod win {
    use super::{contains, has_snap_layouts, max_button_rect, overlay_shown, screen_point, Kind, NcEvent, NcState};
    use crate::components::layout::NcVisual;
    use std::cell::{Cell, RefCell};
    use std::ffi::c_void;
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::sync::OnceLock;
    use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::ValidateRect;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Controls::{HOVER_DEFAULT, WM_MOUSELEAVE};
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::Input::KeyboardAndMouse::{IsWindowEnabled, TrackMouseEvent, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT};
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindowLongW, GetWindowRect, IsIconic, IsZoomed, LoadCursorW, PostMessageW,
        RegisterClassExW, SetLayeredWindowAttributes, SetWindowPos, SetWindowTextW, GWL_STYLE, HTMAXBUTTON, HTNOWHERE, HWND_TOP, IDC_ARROW, LWA_ALPHA,
        SC_MAXIMIZE, SC_RESTORE, SIZE_MINIMIZED, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, WINDOW_EX_STYLE,
        WM_CANCELMODE, WM_CAPTURECHANGED, WM_DPICHANGED, WM_ENABLE, WM_ERASEBKGND, WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN,
        WM_NCLBUTTONUP, WM_NCMBUTTONDBLCLK, WM_NCMBUTTONDOWN, WM_NCMBUTTONUP, WM_NCMOUSELEAVE, WM_NCMOUSEMOVE, WM_NCRBUTTONDBLCLK, WM_NCRBUTTONDOWN,
        WM_NCRBUTTONUP, WM_NCXBUTTONDBLCLK, WM_NCXBUTTONDOWN, WM_NCXBUTTONUP, WM_PAINT, WM_SHOWWINDOW, WM_SIZE, WM_STYLECHANGED, WM_SYSCOMMAND,
        WNDCLASSEXW, WS_CHILD, WS_CLIPSIBLINGS, WS_EX_LAYERED, WS_EX_NOPARENTNOTIFY, WS_EX_NOREDIRECTIONBITMAP,
    };

    /// The overlay's window class, which tools outside the app find it by.
    const CLASS: PCWSTR = w!("HZMM_SNAP_MAXIMIZE");

    /// The subclass's id on HZMM's window, beside tao's, wry's and shell.rs's.
    const SUBCLASS: usize = 0x485A_4D53;

    /// HZMM's window (`top`) and the overlay over its maximize button.
    #[derive(Clone, Copy)]
    struct Overlay {
        top: HWND,
        hwnd: HWND,
    }

    // All on the window's thread, where both windows' messages come. Read
    // and written whole, never borrowed across a call that may send a
    // message back here.
    thread_local! {
        static OVERLAY: Cell<Option<Overlay>> = const { Cell::new(None) };
        static STATE: Cell<NcState> = Cell::new(NcState::default());
        /// Where the button's looks go (CaptionButtons).
        static LOOKS: RefCell<Option<UnboundedSender<NcVisual>>> = const { RefCell::new(None) };
        /// The button's name, which the overlay goes by (set_name).
        static NAME: Cell<&'static str> = const { Cell::new("") };
    }

    /// Lays an overlay of `kind` over the maximize button of HZMM's
    /// `window`, on Windows 11; the button's looks then come on the channel
    /// returned. None: no overlay (an older Windows, or Windows refused it:
    /// the HTML button works alone). Again for the same window, the overlay
    /// stays as it is and its looks go to the new channel.
    pub(super) fn install_as(window: &dioxus::desktop::tao::window::Window, kind: Kind) -> Option<UnboundedReceiver<NcVisual>> {
        use dioxus::desktop::tao::platform::windows::WindowExtWindows;
        let top = HWND(window.hwnd() as *mut c_void);
        if OVERLAY.get().is_some_and(|o| o.top != top) {
            uninstall();
        }
        if OVERLAY.get().is_none() {
            if !snap_layouts_here() {
                return None;
            }
            let hwnd = create(top, kind)?;
            if !unsafe { SetWindowSubclass(top, Some(top_proc), SUBCLASS, 0) }.as_bool() {
                let _ = unsafe { DestroyWindow(hwnd) };
                warn("Snap Layouts: HZMM's window can't be followed, so no window goes over its maximize button");
                return None;
            }
            OVERLAY.set(Some(Overlay { top, hwnd }));
            STATE.set(NcState::default());
        }
        let (looks, receiver) = unbounded_channel();
        send_looks_to(Some(looks));
        place();
        Some(receiver)
    }

    /// The overlay goes, and HZMM's window is no longer followed.
    pub fn uninstall() {
        let Some(overlay) = OVERLAY.get() else { return };
        unsafe {
            let _ = RemoveWindowSubclass(overlay.top, Some(top_proc), SUBCLASS);
            let _ = DestroyWindow(overlay.hwnd);
        }
        OVERLAY.set(None);
        STATE.set(NcState::default());
        send_looks_to(None);
    }

    /// The overlay goes by `name`, the button's (Maximize or Restore, in the
    /// interface's language): over the button it is the window that UI
    /// Automation finds under the mouse, and the one it lists beside the
    /// page.
    pub fn set_name(name: &'static str) {
        if NAME.replace(name) == name {
            return;
        }
        if let Some(overlay) = OVERLAY.get() {
            let _ = unsafe { SetWindowTextW(overlay.hwnd, &HSTRING::from(name)) };
        }
    }

    /// Where the button's looks go from now on (none: nowhere).
    fn send_looks_to(looks: Option<UnboundedSender<NcVisual>>) {
        let _ = LOOKS.try_with(|l| {
            if let Ok(mut l) = l.try_borrow_mut() {
                *l = looks;
            }
        });
    }

    /// Whether an overlay lies over a window's maximize button on this thread.
    #[cfg(test)]
    pub(crate) fn installed() -> bool {
        OVERLAY.get().is_some()
    }

    /// The name an overlay on this thread goes by.
    #[cfg(test)]
    pub(crate) fn name() -> &'static str {
        NAME.get()
    }

    /// Whether this Windows has Snap Layouts (Windows 11).
    pub(super) fn snap_layouts_here() -> bool {
        has_snap_layouts(windows_build().as_deref())
    }

    /// Windows' build number, as the registry has it.
    fn windows_build() -> Option<String> {
        use hzmm_core::sys::{Hive, RealSystem, System};
        const KEY: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion";
        RealSystem
            .reg_get_string(Hive::LocalMachine, KEY, "CurrentBuildNumber")
            .or_else(|| RealSystem.reg_get_string(Hive::LocalMachine, KEY, "CurrentBuild"))
    }

    fn warn(message: &str) {
        if let Some(core) = crate::bridge::try_core() {
            core.log.warn(message);
        }
    }

    /// The overlay of `kind`, a child of `top`, not yet placed.
    fn create(top: HWND, kind: Kind) -> Option<HWND> {
        if !register_class() {
            warn("Snap Layouts: the window class for the maximize button can't be registered, so no window goes over it");
            return None;
        }
        if kind == Kind::Layered {
            match create_layered(top) {
                Ok(hwnd) => return Some(hwnd),
                Err(e) => warn(&format!("Snap Layouts: no layered window over the maximize button ({e}); a plain one instead")),
            }
        }
        match create_child(top, WS_EX_NOPARENTNOTIFY) {
            Ok(hwnd) => Some(hwnd),
            Err(e) => {
                warn(&format!("Snap Layouts: no window over the maximize button ({e})"));
                None
            }
        }
    }

    fn create_layered(top: HWND) -> windows::core::Result<HWND> {
        let hwnd = create_child(top, WS_EX_LAYERED | WS_EX_NOREDIRECTIONBITMAP | WS_EX_NOPARENTNOTIFY)?;
        // A layered window is neither drawn nor hit until its attributes are
        // set. Opaque, it is hit all over; with no surface it still shows
        // nothing.
        if let Err(e) = unsafe { SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA) } {
            let _ = unsafe { DestroyWindow(hwnd) };
            return Err(e);
        }
        Ok(hwnd)
    }

    /// A child window of the overlay's class, with no size and hidden, named
    /// as the button: `place` puts it over the button.
    fn create_child(top: HWND, ex_style: WINDOW_EX_STYLE) -> windows::core::Result<HWND> {
        let instance = unsafe { GetModuleHandleW(PCWSTR::null()) }?;
        let name = HSTRING::from(NAME.get());
        unsafe { CreateWindowExW(ex_style, CLASS, &name, WS_CHILD | WS_CLIPSIBLINGS, 0, 0, 0, 0, Some(top), None, Some(instance.into()), None) }
    }

    /// The overlay's window class, once: the arrow over it, no background,
    /// no double-click messages of the client area (it has none).
    fn register_class() -> bool {
        static REGISTERED: OnceLock<bool> = OnceLock::new();
        *REGISTERED.get_or_init(|| {
            let Ok(instance) = (unsafe { GetModuleHandleW(PCWSTR::null()) }) else { return false };
            let class = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(overlay_proc),
                hInstance: instance.into(),
                hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
                lpszClassName: CLASS,
                ..Default::default()
            };
            unsafe { RegisterClassExW(&class) != 0 }
        })
    }

    /// What a change of HZMM's window means for the overlay.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum Change {
        /// Placed again (or hidden, as `overlay_shown` says): the size, the
        /// display's scale, the style (full screen), the enabled state, or
        /// shown.
        Place,
        /// Minimized or hidden.
        Hide,
    }

    /// The change message `msg` to HZMM's window brings.
    pub(super) fn window_change(msg: u32, wparam: usize) -> Option<Change> {
        match msg {
            WM_SIZE if wparam == SIZE_MINIMIZED as usize => Some(Change::Hide),
            WM_SIZE | WM_DPICHANGED | WM_ENABLE => Some(Change::Place),
            // The index comes as a WPARAM: its low 32 bits, whether or not
            // sign-extended.
            WM_STYLECHANGED if wparam as i32 == GWL_STYLE.0 => Some(Change::Place),
            WM_SHOWWINDOW if wparam != 0 => Some(Change::Place),
            WM_SHOWWINDOW => Some(Change::Hide),
            _ => None,
        }
    }

    /// HZMM's window: tao and wry go first (the page resized, tao's state
    /// updated), then the overlay follows, in the same message, so it never
    /// lags a frame behind a resize. When the display's scale changes, tao
    /// resizes the window inside WM_DPICHANGED (the new scale already in
    /// place), and WM_DPICHANGED itself places it once more for a change
    /// that leaves the size as it was.
    unsafe extern "system" fn top_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, _id: usize, _data: usize) -> LRESULT {
        if msg == WM_NCDESTROY {
            let _ = unsafe { RemoveWindowSubclass(hwnd, Some(top_proc), SUBCLASS) };
            return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
        }
        let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
        let _ = catch_unwind(AssertUnwindSafe(|| match window_change(msg, wparam.0) {
            Some(Change::Place) => place(),
            Some(Change::Hide) => hide(),
            None => {}
        }));
        result
    }

    /// Over the maximize button, on top of the page's window (every time:
    /// wry keeps the order of the windows as it is, today), or hidden.
    fn place() {
        let Some(overlay) = OVERLAY.get() else { return };
        let top = overlay.top;
        let shown = unsafe { overlay_shown(IsWindowEnabled(top).as_bool(), GetWindowLongW(top, GWL_STYLE) as u32, IsIconic(top).as_bool()) };
        if !shown {
            hide();
            return;
        }
        let mut client = RECT::default();
        let dpi = unsafe { GetDpiForWindow(top) };
        if unsafe { GetClientRect(top, &mut client) }.is_err() || dpi == 0 {
            return;
        }
        let (x, y, width, height) = max_button_rect(client.right, dpi);
        let _ = unsafe { SetWindowPos(overlay.hwnd, Some(HWND_TOP), x, y, width, height, SWP_NOACTIVATE | SWP_SHOWWINDOW) };
    }

    /// Hidden, and the button idle.
    fn hide() {
        if let Some(overlay) = OVERLAY.get() {
            let flags = SWP_HIDEWINDOW | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
            let _ = unsafe { SetWindowPos(overlay.hwnd, None, 0, 0, 0, 0, flags) };
        }
        apply(NcEvent::Hide);
    }

    /// `event` for the mouse over the overlay: the button's new look goes to
    /// the page; whether the event made a click.
    fn apply(event: NcEvent) -> bool {
        let mut state = STATE.get();
        let (look, click) = state.step(event);
        STATE.set(state);
        if let Some(look) = look {
            let _ = LOOKS.try_with(|l| {
                if let Ok(l) = l.try_borrow() {
                    if let Some(looks) = l.as_ref() {
                        let _ = looks.send(look);
                    }
                }
            });
        }
        click
    }

    /// The mouse event message `msg` to the overlay brings, its `wparam` the
    /// hit-test code where the mouse is (only ever HTMAXBUTTON over it).
    pub(super) fn nc_event(msg: u32, wparam: usize) -> Option<NcEvent> {
        let on_button = wparam == HTMAXBUTTON as usize;
        match msg {
            WM_NCMOUSEMOVE if on_button => Some(NcEvent::Move),
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if on_button => Some(NcEvent::Down),
            WM_NCLBUTTONUP if on_button => Some(NcEvent::Up),
            WM_NCLBUTTONUP => Some(NcEvent::CaptureChanged),
            WM_NCMOUSELEAVE | WM_MOUSELEAVE => Some(NcEvent::Leave),
            WM_CAPTURECHANGED | WM_CANCELMODE => Some(NcEvent::CaptureChanged),
            _ => None,
        }
    }

    /// The overlay's own answer to `msg`, which never goes on to
    /// DefWindowProc: the left button's presses (DefWindowProc would run a
    /// caption button's press, drawing a classic button and maximizing the
    /// overlay itself), the other buttons' (no context menu, nothing for the
    /// window behind), its own system commands (it never moves, sizes or
    /// maximizes), and its background (it has nothing to draw).
    pub(super) fn own_answer(msg: u32) -> Option<isize> {
        match msg {
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK | WM_NCLBUTTONUP => Some(0),
            WM_NCRBUTTONDOWN | WM_NCRBUTTONUP | WM_NCRBUTTONDBLCLK | WM_NCMBUTTONDOWN | WM_NCMBUTTONUP | WM_NCMBUTTONDBLCLK => Some(0),
            // The X buttons' messages are answered TRUE when handled.
            WM_NCXBUTTONDOWN | WM_NCXBUTTONUP | WM_NCXBUTTONDBLCLK => Some(1),
            WM_SYSCOMMAND => Some(0),
            WM_ERASEBKGND => Some(1),
            _ => None,
        }
    }

    /// The overlay's messages. Anything it doesn't answer itself goes to
    /// DefWindowProc: the cursor (the arrow; HZMM's window is asked first),
    /// activation (HZMM's window decides: a press activates it, and wry
    /// hands the keyboard focus back to the page), the mouse's moves (as
    /// Windows Terminal hands them on), its name, accessibility. A panic
    /// stops here (it must not unwind into Windows): the message still gets
    /// the overlay's own answer, or DefWindowProc's.
    unsafe extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match catch_unwind(AssertUnwindSafe(|| overlay_message(hwnd, msg, wparam, lparam))) {
            Ok(result) => result,
            Err(_) => match own_answer(msg) {
                Some(answer) => LRESULT(answer),
                None => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
            },
        }
    }

    fn overlay_message(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match msg {
            WM_NCHITTEST => return LRESULT(hit_test(hwnd, lparam) as isize),
            // Nothing to draw: the area to draw is let go at once.
            WM_PAINT => {
                let _ = unsafe { ValidateRect(Some(hwnd), None) };
                return LRESULT(0);
            }
            WM_NCDESTROY => forget(hwnd),
            _ => {}
        }
        if let Some(event) = nc_event(msg, wparam.0) {
            let click = apply(event);
            if matches!(event, NcEvent::Move | NcEvent::Down) {
                track_leave(hwnd);
            }
            if click {
                maximize_or_restore(lparam);
            }
        }
        match own_answer(msg) {
            Some(answer) => LRESULT(answer),
            None => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    /// The maximize button wherever the overlay is: a point on it is the
    /// button. Any other point (Windows may ask about one to place its
    /// flyout) is nothing of the overlay's.
    fn hit_test(hwnd: HWND, lparam: LPARAM) -> u32 {
        let mut rect = RECT::default();
        let on_it = unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok() && contains((rect.left, rect.top, rect.right, rect.bottom), screen_point(lparam.0));
        if on_it {
            HTMAXBUTTON
        } else {
            HTNOWHERE
        }
    }

    /// Asks Windows to say when the mouse leaves the overlay, once for each
    /// time it comes (WM_NCMOUSELEAVE; the overlay is all non-client area).
    /// With the mouse elsewhere already, Windows says so at once: a press
    /// counts only with the mouse really on the overlay.
    fn track_leave(hwnd: HWND) {
        if STATE.get().tracking {
            return;
        }
        let mut request =
            TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE | TME_NONCLIENT, hwndTrack: hwnd, dwHoverTime: HOVER_DEFAULT };
        if unsafe { TrackMouseEvent(&mut request) }.is_ok() {
            let mut state = STATE.get();
            state.tracking = true;
            STATE.set(state);
        }
    }

    /// A click on the button: HZMM's window maximized, or restored when it
    /// is, as a native maximize button does it (a system command, with the
    /// point of the release). Posted: the overlay's message finishes first.
    fn maximize_or_restore(at: LPARAM) {
        let Some(overlay) = OVERLAY.get() else { return };
        let command = if unsafe { IsZoomed(overlay.top) }.as_bool() { SC_RESTORE } else { SC_MAXIMIZE };
        let _ = unsafe { PostMessageW(Some(overlay.top), WM_SYSCOMMAND, WPARAM(command as usize), at) };
    }

    /// The overlay `hwnd` is gone (with HZMM's window, or uninstalled): the
    /// button idle, nothing left of it here.
    fn forget(hwnd: HWND) {
        if OVERLAY.get().is_some_and(|o| o.hwnd == hwnd) {
            apply(NcEvent::Hide);
            OVERLAY.set(None);
            STATE.set(NcState::default());
            send_looks_to(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use NcVisual::{Hover, Idle, Press};

    #[test]
    fn the_maximize_button_is_second_from_the_right_at_every_scale() {
        // (dpi, its left edge from the right edge, width, height)
        for (dpi, from_right, width, height) in [(96, 92, 46, 36), (120, 115, 57, 45), (144, 138, 69, 54), (168, 161, 80, 63), (192, 184, 92, 72)] {
            for client in [1280, 1281, 1919, 2561] {
                assert_eq!(max_button_rect(client, dpi), (client - from_right, 0, width, height), "{dpi} dpi, {client} wide");
            }
        }
        // Up to the close button, whatever the scale: nothing between the two.
        for dpi in 96..=480 {
            let (x, _, width, _) = max_button_rect(2000, dpi);
            assert_eq!(width + px(CAPTION_BUTTON_WIDTH, dpi), px(2.0 * CAPTION_BUTTON_WIDTH, dpi), "{dpi} dpi");
            assert_eq!(x + width, 2000 - px(CAPTION_BUTTON_WIDTH, dpi), "{dpi} dpi");
        }
    }

    #[test]
    fn only_a_debug_run_that_asks_gets_a_window_over_the_button() {
        // Not asked: none, as in every ordinary run.
        for switch in [None, Some(""), Some("  ")] {
            assert_eq!(asked_for(true, switch), None, "{switch:?}");
        }
        assert_eq!(asked_for(true, Some("plain")), Some(Kind::Plain));
        assert_eq!(asked_for(true, Some(" plain ")), Some(Kind::Plain));
        for switch in ["layered", "1", "on"] {
            assert_eq!(asked_for(true, Some(switch)), Some(Kind::Layered), "{switch}");
        }
        // Release builds never lay one, whatever the environment says.
        for switch in [None, Some("layered"), Some("plain"), Some("1")] {
            assert_eq!(asked_for(false, switch), None, "{switch:?}");
        }
    }

    #[test]
    fn the_overlay_lies_over_the_button_only_while_the_window_can_maximize() {
        // tao's frameless window: WS_CAPTION, WS_SYSMENU, WS_SIZEBOX,
        // WS_MINIMIZEBOX, WS_MAXIMIZEBOX, WS_CLIPSIBLINGS, WS_VISIBLE.
        let normal: u32 = 0x00C0_0000 | 0x0008_0000 | 0x0004_0000 | 0x0002_0000 | 0x0001_0000 | 0x0400_0000 | 0x1000_0000;
        // WS_MAXIMIZE.
        let maximized = normal | 0x0100_0000;
        // Full screen: tao takes WS_OVERLAPPEDWINDOW away.
        let full_screen = normal & !0x00CF_0000;
        assert!(overlay_shown(true, normal, false));
        assert!(overlay_shown(true, maximized, false));
        assert!(!overlay_shown(true, full_screen, false));
        assert!(!overlay_shown(true, maximized & !0x00CF_0000, false));
        // Minimized.
        assert!(!overlay_shown(true, normal, true));
        // A dialog of HZMM's in front (the window disabled).
        assert!(!overlay_shown(false, normal, false));
        assert!(!overlay_shown(false, maximized, false));
    }

    #[cfg(windows)]
    #[test]
    fn the_maximize_box_is_windows_own() {
        assert_eq!(MAXIMIZE_BOX, windows::Win32::UI::WindowsAndMessaging::WS_MAXIMIZEBOX.0);
    }

    #[test]
    fn snap_layouts_come_with_windows_11() {
        for build in ["22000", "22631", "26100", "26200"] {
            assert!(has_snap_layouts(Some(build)), "{build}");
        }
        // Windows 10, Windows Server 2022, or no build to read.
        for build in [Some("19045"), Some("20348"), Some("21999"), Some(""), Some("x"), None] {
            assert!(!has_snap_layouts(build), "{build:?}");
        }
    }

    /// The looks the page is given and the clicks made, for `events` from the
    /// start.
    fn run(events: &[NcEvent]) -> (Vec<NcVisual>, usize) {
        let mut state = NcState::default();
        let mut looks = Vec::new();
        let mut clicks = 0;
        for &event in events {
            let (look, click) = state.step(event);
            looks.extend(look);
            clicks += usize::from(click);
        }
        (looks, clicks)
    }

    #[test]
    fn the_button_looks_hovered_then_pressed_and_clicks_on_release() {
        use NcEvent::*;
        assert_eq!(run(&[Move]), (vec![Hover], 0));
        assert_eq!(run(&[Down]), (vec![Press], 0));
        assert_eq!(run(&[Move, Down, Up]), (vec![Hover, Press, Hover], 1));
        // Moving while pressed stays pressed.
        assert_eq!(run(&[Move, Down, Move, Move, Up]), (vec![Hover, Press, Hover], 1));
        // A double click (its second press a WM_NCLBUTTONDBLCLK): two clicks,
        // as the page's own button has two click events for it.
        assert_eq!(run(&[Move, Down, Up, Down, Up]), (vec![Hover, Press, Hover, Press, Hover], 2));
        // The same look is given once.
        assert_eq!(run(&[Move, Move, Move]), (vec![Hover], 0));
    }

    #[test]
    fn only_a_press_and_release_on_the_button_click() {
        use NcEvent::*;
        // Left before the release (no capture: a release elsewhere never
        // comes here).
        assert_eq!(run(&[Move, Down, Leave, Up]), (vec![Hover, Press, Idle], 0));
        assert_eq!(run(&[Move, Down, Leave, Move, Up]), (vec![Hover, Press, Idle, Hover], 0));
        // A release with no press of its own (pressed on the page, then
        // dragged here).
        assert_eq!(run(&[Up]), (vec![], 0));
        assert_eq!(run(&[Move, Up]), (vec![Hover], 0));
        // Something else took the mouse: the press is dropped.
        assert_eq!(run(&[Move, Down, CaptureChanged, Up]), (vec![Hover, Press, Hover], 0));
    }

    #[test]
    fn hidden_or_left_the_button_is_idle_and_untracked() {
        use NcEvent::*;
        assert_eq!(run(&[Move, Down, Hide]), (vec![Hover, Press, Idle], 0));
        assert_eq!(run(&[Move, Hide, Hide]), (vec![Hover, Idle], 0));
        let mut state = NcState::default();
        state.step(Move);
        state.tracking = true;
        state.step(Down);
        assert!(state.tracking && state.armed);
        state.step(Leave);
        assert_eq!(state, NcState::default());
        state.step(Move);
        state.tracking = true;
        state.step(Hide);
        assert_eq!(state, NcState::default());
    }

    #[test]
    fn a_mouse_message_point_is_two_signed_words() {
        assert_eq!(screen_point((20 << 16) | 10), (10, 20));
        // A display left of and above the main one.
        let packed = ((-1080i16 as u16 as isize) << 16) | (-5i16 as u16 as isize);
        assert_eq!(screen_point(packed), (-5, -1080));
        // Sign-extended into the high bits of a 64-bit LPARAM.
        assert_eq!(screen_point(packed as i32 as isize), (-5, -1080));
    }

    #[test]
    fn a_point_on_the_right_or_bottom_edge_is_outside() {
        let rect = (100, 0, 146, 36);
        assert!(contains(rect, (100, 0)));
        assert!(contains(rect, (145, 35)));
        assert!(!contains(rect, (146, 10)));
        assert!(!contains(rect, (120, 36)));
        assert!(!contains(rect, (99, 10)));
        assert!(!contains(rect, (120, -1)));
    }

    #[cfg(windows)]
    #[test]
    fn mouse_messages_over_the_button() {
        use super::win::nc_event;
        use windows::Win32::UI::Controls::WM_MOUSELEAVE;
        use windows::Win32::UI::WindowsAndMessaging::{
            HTMAXBUTTON, HTNOWHERE, WM_CANCELMODE, WM_CAPTURECHANGED, WM_MOUSEACTIVATE, WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN, WM_NCLBUTTONUP,
            WM_NCMBUTTONDOWN, WM_NCMOUSELEAVE, WM_NCMOUSEMOVE, WM_NCRBUTTONDOWN, WM_NCRBUTTONUP, WM_NCXBUTTONDOWN, WM_SETCURSOR,
        };
        let on = HTMAXBUTTON as usize;
        assert_eq!(nc_event(WM_NCMOUSEMOVE, on), Some(NcEvent::Move));
        assert_eq!(nc_event(WM_NCLBUTTONDOWN, on), Some(NcEvent::Down));
        // A double click's second press is a press.
        assert_eq!(nc_event(WM_NCLBUTTONDBLCLK, on), Some(NcEvent::Down));
        assert_eq!(nc_event(WM_NCLBUTTONUP, on), Some(NcEvent::Up));
        assert_eq!(nc_event(WM_NCMOUSELEAVE, 0), Some(NcEvent::Leave));
        assert_eq!(nc_event(WM_MOUSELEAVE, 0), Some(NcEvent::Leave));
        assert_eq!(nc_event(WM_CAPTURECHANGED, 0), Some(NcEvent::CaptureChanged));
        assert_eq!(nc_event(WM_CANCELMODE, 0), Some(NcEvent::CaptureChanged));
        // Off the button: no hover, no press, and a release there drops the
        // press.
        let off = HTNOWHERE as usize;
        assert_eq!(nc_event(WM_NCMOUSEMOVE, off), None);
        assert_eq!(nc_event(WM_NCLBUTTONDOWN, off), None);
        assert_eq!(nc_event(WM_NCLBUTTONUP, off), Some(NcEvent::CaptureChanged));
        for msg in [WM_NCRBUTTONDOWN, WM_NCRBUTTONUP, WM_NCMBUTTONDOWN, WM_NCXBUTTONDOWN, WM_SETCURSOR, WM_MOUSEACTIVATE] {
            assert_eq!(nc_event(msg, on), None, "{msg:#x}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn presses_never_reach_def_window_proc() {
        use super::win::own_answer;
        use windows::Win32::UI::WindowsAndMessaging::{
            WM_CANCELMODE, WM_CAPTURECHANGED, WM_ERASEBKGND, WM_GETOBJECT, WM_GETTEXT, WM_MOUSEACTIVATE, WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDBLCLK,
            WM_NCLBUTTONDOWN, WM_NCLBUTTONUP, WM_NCMBUTTONDBLCLK, WM_NCMBUTTONDOWN, WM_NCMBUTTONUP, WM_NCMOUSEHOVER, WM_NCMOUSELEAVE, WM_NCMOUSEMOVE,
            WM_NCRBUTTONDBLCLK, WM_NCRBUTTONDOWN, WM_NCRBUTTONUP, WM_NCXBUTTONDBLCLK, WM_NCXBUTTONDOWN, WM_NCXBUTTONUP, WM_PAINT, WM_SETCURSOR,
            WM_SETTEXT, WM_SYSCOMMAND,
        };
        for msg in [WM_NCLBUTTONDOWN, WM_NCLBUTTONDBLCLK, WM_NCLBUTTONUP, WM_NCRBUTTONDOWN, WM_NCRBUTTONUP, WM_NCRBUTTONDBLCLK, WM_NCMBUTTONDOWN, WM_NCMBUTTONUP, WM_NCMBUTTONDBLCLK, WM_SYSCOMMAND] {
            assert_eq!(own_answer(msg), Some(0), "{msg:#x}");
        }
        for msg in [WM_NCXBUTTONDOWN, WM_NCXBUTTONUP, WM_NCXBUTTONDBLCLK, WM_ERASEBKGND] {
            assert_eq!(own_answer(msg), Some(1), "{msg:#x}");
        }
        // Windows' own handling: the arrow, activation by HZMM's window, the
        // mouse's moves and hover (which may be how the flyout comes), the
        // name, accessibility, the end of the window. The hit test and the
        // drawing are the overlay's own (hit_test, ValidateRect), and
        // DefWindowProc's after a panic: a hit test answered, the area to
        // draw let go.
        for msg in [
            WM_NCMOUSEMOVE,
            WM_NCMOUSELEAVE,
            WM_NCMOUSEHOVER,
            WM_SETCURSOR,
            WM_MOUSEACTIVATE,
            WM_SETTEXT,
            WM_GETTEXT,
            WM_GETOBJECT,
            WM_CAPTURECHANGED,
            WM_CANCELMODE,
            WM_NCDESTROY,
            WM_NCHITTEST,
            WM_PAINT,
        ] {
            assert_eq!(own_answer(msg), None, "{msg:#x}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_window_s_changes_place_or_hide_the_overlay() {
        use super::win::{window_change, Change};
        use windows::Win32::UI::WindowsAndMessaging::{
            GWL_EXSTYLE, GWL_STYLE, SIZE_MAXIMIZED, SIZE_MINIMIZED, SIZE_RESTORED, WM_ACTIVATE, WM_DPICHANGED, WM_ENABLE, WM_MOVE, WM_NCHITTEST, WM_SHOWWINDOW,
            WM_SIZE, WM_STYLECHANGED, WM_SYSCOMMAND,
        };
        assert_eq!(window_change(WM_SIZE, SIZE_RESTORED as usize), Some(Change::Place));
        assert_eq!(window_change(WM_SIZE, SIZE_MAXIMIZED as usize), Some(Change::Place));
        assert_eq!(window_change(WM_SIZE, SIZE_MINIMIZED as usize), Some(Change::Hide));
        assert_eq!(window_change(WM_DPICHANGED, 0x0078_0078), Some(Change::Place));
        assert_eq!(window_change(WM_ENABLE, 0), Some(Change::Place));
        assert_eq!(window_change(WM_ENABLE, 1), Some(Change::Place));
        // Full screen comes and goes with the window's style.
        assert_eq!(window_change(WM_STYLECHANGED, GWL_STYLE.0 as isize as usize), Some(Change::Place));
        assert_eq!(window_change(WM_STYLECHANGED, GWL_STYLE.0 as u32 as usize), Some(Change::Place));
        assert_eq!(window_change(WM_STYLECHANGED, GWL_EXSTYLE.0 as isize as usize), None);
        assert_eq!(window_change(WM_SHOWWINDOW, 1), Some(Change::Place));
        assert_eq!(window_change(WM_SHOWWINDOW, 0), Some(Change::Hide));
        for msg in [WM_MOVE, WM_ACTIVATE, WM_NCHITTEST, WM_SYSCOMMAND] {
            assert_eq!(window_change(msg, 0), None, "{msg:#x}");
        }
    }

    /// The overlay on a window as tao makes HZMM's, never shown and never on
    /// the taskbar: tao's event loop on the test's thread, as shell.rs's
    /// end-of-session tests build it (never run: what it would hand the app
    /// stays in its buffer), and a child window standing in for the page's
    /// (WebView2's) over the whole client area. The messages are sent on the
    /// window's own thread, as Windows sends them there. No mouse move is
    /// sent: Windows' own handling of one over a maximize button may be what
    /// brings the Snap Layouts flyout.
    #[cfg(windows)]
    mod on_a_window {
        use super::super::win::{install_as, installed, set_name, snap_layouts_here, uninstall};
        use super::super::{max_button_rect, Kind, NcVisual};
        use dioxus::desktop::tao::dpi::PhysicalSize;
        use dioxus::desktop::tao::event_loop::{EventLoop, EventLoopBuilder};
        use dioxus::desktop::tao::platform::windows::{EventLoopBuilderExtWindows, WindowBuilderExtWindows, WindowExtWindows};
        use dioxus::desktop::tao::window::{Window, WindowBuilder};
        use std::cell::Cell;
        use std::ffi::c_void;
        use tokio::sync::mpsc::error::TryRecvError;
        use tokio::sync::mpsc::UnboundedReceiver;
        use windows::core::{w, PCWSTR};
        use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
        use windows::Win32::Graphics::Gdi::MapWindowPoints;
        use windows::Win32::UI::HiDpi::GetDpiForWindow;
        use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
        use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, DispatchMessageW, FindWindowExW, GetClassNameW, GetClientRect, GetParent, GetWindow, GetWindowLongW,
            GetWindowRect, GetWindowTextW, IsWindow, PeekMessageW, SendMessageW, SetWindowLongW, SetWindowPos, GWL_EXSTYLE, GWL_STYLE, GW_CHILD, GW_HWNDNEXT,
            HTMAXBUTTON, HTNOWHERE, HWND_TOP, MSG, PM_REMOVE, SC_MAXIMIZE, SC_RESTORE, SIZE_MINIMIZED, SIZE_RESTORED, SWP_NOACTIVATE, SWP_NOMOVE,
            SWP_NOSIZE, SWP_NOZORDER, WINDOW_EX_STYLE, WM_NCHITTEST, WM_NCLBUTTONDOWN, WM_NCLBUTTONUP, WM_SIZE, WM_SYSCOMMAND, WS_CHILD, WS_CLIPSIBLINGS,
            WS_EX_LAYERED, WS_MAXIMIZE, WS_VISIBLE,
        };

        /// The overlay's window class, as tools outside the app find it by
        /// (Spy++, Inspect, a test script).
        const CLASS: PCWSTR = w!("HZMM_SNAP_MAXIMIZE");

        fn event_loop() -> EventLoop<()> {
            EventLoopBuilder::new().with_any_thread(true).with_dpi_aware(false).build()
        }

        /// HZMM's window (frameless), its HWND, and the page's stand-in.
        fn hzmm_window(event_loop: &EventLoop<()>) -> (Window, HWND, HWND) {
            let window = WindowBuilder::new()
                .with_title("HZMM snap overlay test")
                .with_decorations(false)
                .with_visible(false)
                .with_focused(false)
                .with_skip_taskbar(true)
                .with_drag_and_drop(false)
                .with_inner_size(PhysicalSize::new(1200, 800))
                .build(event_loop)
                .expect("a window");
            let top = HWND(window.hwnd() as *mut c_void);
            let (width, height) = client_size(top);
            let page =
                unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS, 0, 0, width, height, Some(top), None, None, None) }
                    .expect("the page's stand-in");
            (window, top, page)
        }

        fn client_size(top: HWND) -> (i32, i32) {
            let mut client = RECT::default();
            unsafe { GetClientRect(top, &mut client) }.expect("the client area");
            (client.right, client.bottom)
        }

        /// The maximize button's place in HZMM's window now.
        fn button_place(top: HWND) -> (i32, i32, i32, i32) {
            max_button_rect(client_size(top).0, unsafe { GetDpiForWindow(top) })
        }

        fn screen_rect(hwnd: HWND) -> RECT {
            let mut rect = RECT::default();
            unsafe { GetWindowRect(hwnd, &mut rect) }.expect("a window rectangle");
            rect
        }

        /// A child window's place in its parent's client area, as (x, y,
        /// width, height).
        fn place_of(child: HWND, top: HWND) -> (i32, i32, i32, i32) {
            let rect = screen_rect(child);
            let mut corner = [POINT { x: rect.left, y: rect.top }];
            unsafe { MapWindowPoints(None, Some(top), &mut corner) };
            (corner[0].x, corner[0].y, rect.right - rect.left, rect.bottom - rect.top)
        }

        /// Whether a child window is shown itself (its parent never is).
        fn shown(hwnd: HWND) -> bool {
            let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32;
            style & WS_VISIBLE.0 != 0
        }

        fn class_of(hwnd: HWND) -> String {
            let mut class = [0u16; 64];
            let len = unsafe { GetClassNameW(hwnd, &mut class) };
            String::from_utf16_lossy(&class[..usize::try_from(len).unwrap_or(0)])
        }

        fn text_of(hwnd: HWND) -> String {
            let mut text = [0u16; 64];
            let len = unsafe { GetWindowTextW(hwnd, &mut text) };
            String::from_utf16_lossy(&text[..usize::try_from(len).unwrap_or(0)])
        }

        /// The overlays among `top`'s child windows.
        fn overlays_in(top: HWND) -> Vec<HWND> {
            let mut found = Vec::new();
            let mut after = None;
            while let Ok(hwnd) = unsafe { FindWindowExW(Some(top), after, CLASS, PCWSTR::null()) } {
                found.push(hwnd);
                after = Some(hwnd);
            }
            found
        }

        /// A point on the screen, or a size, as a message's LPARAM.
        fn pair(x: i32, y: i32) -> LPARAM {
            LPARAM(((u32::from(y as i16 as u16) << 16) | u32::from(x as i16 as u16)) as isize)
        }

        fn send(hwnd: HWND, msg: u32, wparam: usize, lparam: LPARAM) -> isize {
            unsafe { SendMessageW(hwnd, msg, Some(WPARAM(wparam)), Some(lparam)) }.0
        }

        /// What the overlay's hit test answers at a point on the screen.
        fn hit(overlay: HWND, x: i32, y: i32) -> u32 {
            send(overlay, WM_NCHITTEST, 0, pair(x, y)) as u32
        }

        /// A left click at a point on the overlay, as Windows sends one.
        fn click(overlay: HWND, (x, y): (i32, i32)) {
            send(overlay, WM_NCLBUTTONDOWN, HTMAXBUTTON as usize, pair(x, y));
            send(overlay, WM_NCLBUTTONUP, HTMAXBUTTON as usize, pair(x, y));
        }

        /// The system commands posted to HZMM's window, as (wParam,
        /// lParam), taken off the queue unanswered: the window is never
        /// maximized here.
        fn commands_to(top: HWND) -> Vec<(usize, isize)> {
            let mut commands = Vec::new();
            let mut msg = MSG::default();
            while unsafe { PeekMessageW(&mut msg, Some(top), WM_SYSCOMMAND, WM_SYSCOMMAND, PM_REMOVE) }.as_bool() {
                commands.push((msg.wParam.0, msg.lParam.0));
            }
            commands
        }

        /// The messages Windows posted the overlay, handled.
        fn handle_posted(overlay: HWND) {
            let mut msg = MSG::default();
            while unsafe { PeekMessageW(&mut msg, Some(overlay), 0, 0, PM_REMOVE) }.as_bool() {
                unsafe { DispatchMessageW(&msg) };
            }
        }

        /// The looks the page was given since last asked.
        fn looks(receiver: &mut UnboundedReceiver<NcVisual>) -> Vec<NcVisual> {
            std::iter::from_fn(|| receiver.try_recv().ok()).collect()
        }

        fn resize(top: HWND, width: i32, height: i32) {
            unsafe { SetWindowPos(top, None, 0, 0, width, height, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE) }.expect("resized");
        }

        /// The page's window on top of its siblings, as wry may leave it.
        fn raise(page: HWND) {
            unsafe { SetWindowPos(page, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) }.expect("raised");
        }

        fn style(top: HWND) -> u32 {
            unsafe { GetWindowLongW(top, GWL_STYLE) as u32 }
        }

        fn set_style(top: HWND, style: u32) {
            unsafe { SetWindowLongW(top, GWL_STYLE, style as i32) };
        }

        thread_local! {
            /// Where the overlay was when the last WM_SIZE reached the
            /// window's own handling, beneath the overlay's subclass.
            static SEEN_BENEATH: Cell<Option<(i32, i32, i32, i32)>> = const { Cell::new(None) };
        }

        /// The id of `beneath`'s subclass.
        const BENEATH: usize = 1;

        /// A subclass put on HZMM's window before the overlay's, so it runs
        /// inside the overlay's, as tao's and wry's handling does.
        unsafe extern "system" fn beneath(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, _id: usize, _data: usize) -> LRESULT {
            if msg == WM_SIZE {
                if let Some(&overlay) = overlays_in(hwnd).first() {
                    SEEN_BENEATH.set(Some(place_of(overlay, hwnd)));
                }
            }
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }

        /// An overlay of `kind` through all HZMM's window goes through.
        fn the_overlay_follows_the_window(kind: Kind) {
            // No Snap Layouts, and no overlay, before Windows 11.
            if !snap_layouts_here() {
                return;
            }
            let event_loop = event_loop();
            let (window, top, page) = hzmm_window(&event_loop);
            assert!(unsafe { SetWindowSubclass(top, Some(beneath), BENEATH, 0) }.as_bool());
            set_name("Maximize");
            let mut looks_now = install_as(&window, kind).expect("an overlay over the button");
            assert!(installed());

            // A child of HZMM's window over the maximize button, above the
            // page's window, shown, named as the button.
            let overlay = unsafe { GetWindow(top, GW_CHILD) }.expect("a child window");
            assert_eq!(class_of(overlay), "HZMM_SNAP_MAXIMIZE");
            assert_eq!(unsafe { GetParent(overlay) }.ok(), Some(top));
            assert_eq!(unsafe { GetWindow(overlay, GW_HWNDNEXT) }.ok(), Some(page));
            let layered = unsafe { GetWindowLongW(overlay, GWL_EXSTYLE) } as u32 & WS_EX_LAYERED.0 != 0;
            assert_eq!(layered, kind == Kind::Layered, "{kind:?}");
            assert!(shown(overlay));
            assert_eq!(place_of(overlay, top), button_place(top));
            assert_eq!(text_of(overlay), "Maximize");
            set_name("Restore");
            assert_eq!(text_of(overlay), "Restore");

            // Its hit test: the maximize button on it, nothing off it.
            let rect = screen_rect(overlay);
            let centre = ((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2);
            for (x, y) in [centre, (rect.left, rect.top), (rect.right - 1, rect.bottom - 1)] {
                assert_eq!(hit(overlay, x, y), HTMAXBUTTON, "{x}, {y} in {rect:?}");
            }
            for (x, y) in [(rect.right, centre.1), (rect.left - 1, centre.1), (centre.0, rect.bottom), (centre.0, rect.top - 1)] {
                assert_eq!(hit(overlay, x, y), HTNOWHERE, "{x}, {y} off {rect:?}");
            }

            // Resized: placed again in the same message, once the window's
            // own handling has had it (and still saw the old place), and above
            // the page's window again whatever order that was left in.
            raise(page);
            assert_eq!(unsafe { GetWindow(top, GW_CHILD) }.ok(), Some(page));
            let before = place_of(overlay, top);
            SEEN_BENEATH.set(None);
            resize(top, 900, 640);
            assert_ne!(button_place(top), before);
            assert_eq!(place_of(overlay, top), button_place(top));
            assert_eq!(SEEN_BENEATH.get(), Some(before));
            assert_eq!(unsafe { GetWindow(top, GW_CHILD) }.ok(), Some(overlay));

            // Hidden while minimized, while disabled (a dialog of HZMM's in
            // front) and without a maximize box (tao's full screen); back
            // over the button after each.
            send(top, WM_SIZE, SIZE_MINIMIZED as usize, LPARAM(0));
            assert!(!shown(overlay));
            let (width, height) = client_size(top);
            send(top, WM_SIZE, SIZE_RESTORED as usize, pair(width, height));
            assert!(shown(overlay));
            let _ = unsafe { EnableWindow(top, false) };
            assert!(!shown(overlay));
            let _ = unsafe { EnableWindow(top, true) };
            assert!(shown(overlay));
            window.set_maximizable(false);
            assert!(!shown(overlay));
            window.set_maximizable(true);
            assert!(shown(overlay));
            assert_eq!(place_of(overlay, top), button_place(top));
            assert_eq!(looks(&mut looks_now), Vec::<NcVisual>::new());

            // A click: a system command posted to HZMM's window with the
            // release's point, SC_MAXIMIZE, or SC_RESTORE while maximized;
            // the button pressed, then hovered.
            click(overlay, centre);
            assert_eq!(commands_to(top), [(SC_MAXIMIZE as usize, pair(centre.0, centre.1).0)]);
            assert_eq!(looks(&mut looks_now), [NcVisual::Press, NcVisual::Hover]);
            // The mouse was never on the hidden overlay, so Windows said it
            // left as soon as asked, at the press: idle again.
            handle_posted(overlay);
            assert_eq!(looks(&mut looks_now), [NcVisual::Idle]);
            let normal = style(top);
            set_style(top, normal | WS_MAXIMIZE.0);
            click(overlay, centre);
            assert_eq!(commands_to(top), [(SC_RESTORE as usize, pair(centre.0, centre.1).0)]);
            set_style(top, normal);
            handle_posted(overlay);
            let _ = looks(&mut looks_now);
            // A release with no press of its own clicks nothing.
            send(overlay, WM_NCLBUTTONUP, HTMAXBUTTON as usize, pair(centre.0, centre.1));
            assert_eq!(commands_to(top), Vec::<(usize, isize)>::new());

            // Asked again for the same window: the same overlay, its looks
            // to the new channel only.
            let mut looks_again = install_as(&window, kind).expect("the overlay");
            assert_eq!(overlays_in(top), [overlay]);
            assert_eq!(looks_now.try_recv(), Err(TryRecvError::Disconnected));

            // Uninstalled: gone, and the window no longer followed.
            uninstall();
            assert!(!installed());
            assert!(!unsafe { IsWindow(Some(overlay)) }.as_bool());
            assert_eq!(looks_again.try_recv(), Err(TryRecvError::Disconnected));
            resize(top, 1000, 700);
            assert!(!installed());
            assert!(overlays_in(top).is_empty());

            // Gone with HZMM's window: nothing of it is left here.
            let mut looks_last = install_as(&window, kind).expect("an overlay");
            assert!(installed());
            let _ = unsafe { RemoveWindowSubclass(top, Some(beneath), BENEATH) };
            unsafe { DestroyWindow(top) }.expect("the window destroyed");
            assert!(!installed());
            assert_eq!(looks_last.try_recv(), Err(TryRecvError::Disconnected));
            drop(window);
            drop(event_loop);
        }

        #[test]
        fn a_layered_overlay_follows_hzmm_s_window_and_clicks_its_maximize_button() {
            the_overlay_follows_the_window(Kind::Layered);
        }

        #[test]
        fn a_plain_overlay_follows_hzmm_s_window_and_clicks_its_maximize_button() {
            the_overlay_follows_the_window(Kind::Plain);
        }

        #[test]
        fn hzmm_s_window_gets_no_overlay_unless_the_run_asks_for_one() {
            // A run that asks (the variable set where the tests run) is
            // another case.
            if std::env::var_os("HZMM_TRY_SNAP_OVERLAY").is_some() {
                return;
            }
            let event_loop = event_loop();
            let (window, top, _page) = hzmm_window(&event_loop);
            assert!(super::super::install(&window).is_none());
            assert!(!installed());
            assert!(overlays_in(top).is_empty());
            unsafe { DestroyWindow(top) }.expect("the window destroyed");
        }
    }
}
