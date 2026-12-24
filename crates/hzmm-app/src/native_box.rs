//! Native message boxes, for when the window can't help: the startup failure
//! and its problem report (core's report.rs asks through `show`), a crash,
//! a missing WebView2. Electron's dialog.showMessageBox with noLink: a task
//! dialog titled "HZMM Manager", the message as its main instruction and the
//! detail under it, one plain button per label.

use hzmm_core::report::{BoxKind, MessageBox};

pub const TITLE: &str = "HZMM Manager";

/// Shows `b` until a button is pressed and answers its index; closing the
/// box (Esc, Alt+F4, the X) answers `cancel_id`.
pub fn show(b: &MessageBox) -> usize {
    #[cfg(debug_assertions)]
    if crate::shell::try_hidden() {
        crate::try_run::note("messageBox", serde_json::json!([b.message, b.detail, b.buttons]));
        return b.cancel_id;
    }
    #[cfg(windows)]
    {
        if let Some(pressed) = task_dialog(b) {
            return pressed;
        }
        message_box(b)
    }
    #[cfg(not(windows))]
    {
        b.cancel_id
    }
}

/// An error with one Close button.
pub fn error(message: &str, detail: &str, close: &str) {
    show(&MessageBox {
        kind: BoxKind::Error,
        message: message.to_string(),
        detail: detail.to_string(),
        buttons: vec![close.to_string()],
        default_id: 0,
        cancel_id: 0,
    });
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// TaskDialogIndirect, looked up at run time: it exists only in version 6 of
/// the common controls, which the exe's manifest asks for. Without it (a
/// test build has no manifest) None, and `message_box` stands in.
#[cfg(windows)]
fn task_dialog(b: &MessageBox) -> Option<usize> {
    use windows::core::{s, w, BOOL, HRESULT, PCWSTR};
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows::Win32::UI::Controls::{
        TASKDIALOGCONFIG, TASKDIALOGCONFIG_0, TASKDIALOG_BUTTON, TASKDIALOG_FLAGS, TDF_ALLOW_DIALOG_CANCELLATION, TDF_USE_HICON_MAIN,
        TD_ERROR_ICON, TD_INFORMATION_ICON, TD_WARNING_ICON,
    };
    use windows::Win32::UI::WindowsAndMessaging::{LoadIconW, IDI_QUESTION};

    type TaskDialogIndirect = unsafe extern "system" fn(*const TASKDIALOGCONFIG, *mut i32, *mut i32, *mut BOOL) -> HRESULT;
    /// Button ids: clear of IDOK..IDCONTINUE, which the dialog also answers.
    const FIRST_ID: i32 = 1000;

    unsafe {
        let module = LoadLibraryW(w!("comctl32.dll")).ok()?;
        let proc = GetProcAddress(module, s!("TaskDialogIndirect"))?;
        let task_dialog: TaskDialogIndirect = std::mem::transmute(proc);

        let title = wide(TITLE);
        // As Electron: the message leads when there is a detail under it.
        let (instruction, content) =
            if b.detail.is_empty() { (None, wide(&b.message)) } else { (Some(wide(&b.message)), wide(&b.detail)) };
        let labels: Vec<Vec<u16>> = b.buttons.iter().map(|l| wide(l)).collect();
        let buttons: Vec<TASKDIALOG_BUTTON> = labels
            .iter()
            .enumerate()
            .map(|(i, l)| TASKDIALOG_BUTTON { nButtonID: FIRST_ID + i as i32, pszButtonText: PCWSTR(l.as_ptr()) })
            .collect();

        let mut flags = TDF_ALLOW_DIALOG_CANCELLATION;
        let icon = match b.kind {
            BoxKind::Error => TASKDIALOGCONFIG_0 { pszMainIcon: TD_ERROR_ICON },
            BoxKind::Warning => TASKDIALOGCONFIG_0 { pszMainIcon: TD_WARNING_ICON },
            BoxKind::Info => TASKDIALOGCONFIG_0 { pszMainIcon: TD_INFORMATION_ICON },
            // The task dialog has no question mark of its own.
            BoxKind::Question => match LoadIconW(None, IDI_QUESTION) {
                Ok(icon) => {
                    flags = TASKDIALOG_FLAGS(flags.0 | TDF_USE_HICON_MAIN.0);
                    TASKDIALOGCONFIG_0 { hMainIcon: icon }
                }
                Err(_) => TASKDIALOGCONFIG_0 { pszMainIcon: TD_INFORMATION_ICON },
            },
        };
        let config = TASKDIALOGCONFIG {
            cbSize: std::mem::size_of::<TASKDIALOGCONFIG>() as u32,
            dwFlags: flags,
            pszWindowTitle: PCWSTR(title.as_ptr()),
            Anonymous1: icon,
            pszMainInstruction: instruction.as_ref().map_or(PCWSTR::null(), |i| PCWSTR(i.as_ptr())),
            pszContent: PCWSTR(content.as_ptr()),
            cButtons: buttons.len() as u32,
            pButtons: buttons.as_ptr(),
            nDefaultButton: FIRST_ID + b.default_id as i32,
            ..Default::default()
        };
        let mut pressed = 0i32;
        task_dialog(&config, &mut pressed, std::ptr::null_mut(), std::ptr::null_mut()).ok().ok()?;
        Some(answer(pressed, FIRST_ID, b))
    }
}

/// The index for the dialog's answer: one of our buttons, or (IDCANCEL from
/// Esc or the X, anything else) the cancel id.
fn answer(pressed: i32, first_id: i32, b: &MessageBox) -> usize {
    usize::try_from(pressed - first_id).ok().filter(|i| *i < b.buttons.len()).unwrap_or(b.cancel_id)
}

/// MessageBoxW with the nearest standard buttons, in order: only when the
/// task dialog can't be had.
#[cfg(windows)]
fn message_box(b: &MessageBox) -> usize {
    use windows::core::HSTRING;
    use windows::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDCANCEL, IDNO, IDOK, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_ICONWARNING, MB_OK, MB_OKCANCEL,
        MB_SETFOREGROUND, MB_YESNOCANCEL,
    };
    let icon = match b.kind {
        BoxKind::Error => MB_ICONERROR,
        BoxKind::Warning => MB_ICONWARNING,
        BoxKind::Info => MB_ICONINFORMATION,
        BoxKind::Question => MB_ICONQUESTION,
    };
    let (style, order) = match b.buttons.len() {
        0 | 1 => (MB_OK, vec![IDOK]),
        2 => (MB_OKCANCEL, vec![IDOK, IDCANCEL]),
        _ => (MB_YESNOCANCEL, vec![IDYES, IDNO, IDCANCEL]),
    };
    let text = [b.message.as_str(), b.detail.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join("\n\n");
    let pressed = unsafe { MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(TITLE), style | icon | MB_SETFOREGROUND) };
    order.iter().position(|r| *r == pressed).filter(|i| *i < b.buttons.len().max(1)).unwrap_or(b.cancel_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed(buttons: usize, cancel_id: usize) -> MessageBox {
        MessageBox {
            kind: BoxKind::Question,
            message: "m".into(),
            detail: String::new(),
            buttons: (0..buttons).map(|i| format!("b{i}")).collect(),
            default_id: 0,
            cancel_id,
        }
    }

    #[test]
    fn answers_the_button_index_or_the_cancel_id() {
        let b = boxed(3, 2);
        assert_eq!(answer(1000, 1000, &b), 0);
        assert_eq!(answer(1001, 1000, &b), 1);
        // Esc / the X (IDCANCEL).
        assert_eq!(answer(2, 1000, &b), 2);
        // Nothing the box had.
        assert_eq!(answer(1007, 1000, &b), 2);
        assert_eq!(answer(0, 1000, &boxed(2, 1)), 1);
    }
}
