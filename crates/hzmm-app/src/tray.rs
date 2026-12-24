//! The notification-area icon (Electron's Tray): a click brings the window
//! back, its menu shows the window or quits, in the app's language.

use dioxus::desktop::trayicon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use dioxus::desktop::trayicon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use std::cell::RefCell;
use std::rc::{Rc, Weak};

const SHOW_ID: &str = "hzmm-tray-show";
const QUIT_ID: &str = "hzmm-tray-quit";
const TOOLTIP: &str = "HZMM Manager";

/// The icon and its menu items. Dropping it takes the icon off the taskbar,
/// so the App owns it: it goes with the window when the app quits.
pub struct Tray {
    icon: TrayIcon,
    show: MenuItem,
    quit: MenuItem,
}

thread_local! {
    static CURRENT: RefCell<Weak<Tray>> = const { RefCell::new(Weak::new()) };
}

/// Puts the icon in the notification area. None when Windows won't have it
/// (no taskbar); the app runs on without one.
pub fn create(locale: &str) -> Option<Rc<Tray>> {
    let text = hzmm_core::main_text::main_text(locale);
    let show = MenuItem::with_id(SHOW_ID, text.tray_show, true, None);
    let quit = MenuItem::with_id(QUIT_ID, text.tray_quit, true, None);
    let menu = Menu::new();
    let built = menu.append_items(&[&show, &PredefinedMenuItem::separator(), &quit]).map_err(|e| e.to_string()).and_then(|()| {
        let mut builder = TrayIconBuilder::new().with_menu(Box::new(menu)).with_tooltip(TOOLTIP).with_menu_on_left_click(false);
        if let Some(icon) = icon() {
            builder = builder.with_icon(icon);
        }
        builder.build().map_err(|e| e.to_string())
    });
    match built {
        Ok(icon) => {
            let tray = Rc::new(Tray { icon, show, quit });
            CURRENT.with(|c| *c.borrow_mut() = Rc::downgrade(&tray));
            Some(tray)
        }
        Err(e) => {
            crate::bridge::core().log.warn(format!("Tray icon unavailable: {e}"));
            None
        }
    }
}

/// The menu follows the app's language (Electron rebuilt it on onLocaleChange).
pub fn set_locale(locale: &str) {
    let text = hzmm_core::main_text::main_text(locale);
    CURRENT.with(|c| {
        if let Some(tray) = c.borrow().upgrade() {
            tray.show.set_text(text.tray_show);
            tray.quit.set_text(text.tray_quit);
        }
    });
}

/// Quitting: the icon leaves the taskbar at once, while the app may still
/// finish core work for a moment.
pub fn hide() {
    CURRENT.with(|c| {
        if let Some(tray) = c.borrow().upgrade() {
            if let Err(e) = tray.icon.set_visible(false) {
                crate::bridge::core().log.warn(format!("Could not hide the tray icon: {e}"));
            }
        }
    });
}

/// A left click (on release, as Electron's 'click') brings the window back.
pub fn on_icon_event(event: &TrayIconEvent) {
    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
        crate::shell::show_window();
    }
}

pub fn on_menu_event(event: &MenuEvent) {
    match event.id.0.as_str() {
        SHOW_ID => crate::shell::show_window(),
        QUIT_ID => crate::shell::quit(),
        _ => {}
    }
}

/// The exe's own icon at the notification area's size; the page's PNG when
/// the exe has none (a test build).
fn icon() -> Option<Icon> {
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSMICON, SM_CYSMICON};
        let (w, h) = unsafe { (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON)) };
        let size = (w > 0 && h > 0).then_some((w as u32, h as u32));
        if let Ok(icon) = Icon::from_resource(crate::shell::EXE_ICON_ID, size) {
            return Some(icon);
        }
    }
    dioxus::desktop::icon_from_memory::<Icon>(crate::page::ICON_PNG).ok()
}
