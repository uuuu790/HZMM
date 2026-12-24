//! hooks/useToast.js: the toast stack in the bottom-right corner.

use dioxus::core::{spawn_forever, Task};
use dioxus::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

pub const TOAST_DURATION_MS: u64 = 3000;
/// For errors the player has to read and act on (why a save was refused).
pub const TOAST_LONG_DURATION_MS: u64 = 12000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ToastKind {
    Success,
    Error,
    Warning,
    Info,
}

/// A button in the toast; clicking it dismisses the toast and runs `on_click`.
#[derive(Clone)]
pub struct ToastAction {
    pub label: String,
    pub on_click: Rc<dyn Fn()>,
}

impl ToastAction {
    pub fn new(label: impl Into<String>, on_click: impl Fn() + 'static) -> ToastAction {
        ToastAction { label: label.into(), on_click: Rc::new(on_click) }
    }
}

/// One part of a toast's text: a line, and small mono detail under it (a
/// failed save: which file and why, then the parser's own message).
#[derive(Clone, PartialEq, Debug)]
pub struct ToastPart {
    pub title: String,
    pub detail: String,
}

#[derive(Clone)]
pub struct Toast {
    pub id: u64,
    pub message: String,
    pub kind: ToastKind,
    pub action: Option<ToastAction>,
    /// Shown instead of message when there are any.
    pub parts: Vec<ToastPart>,
}

impl PartialEq for Toast {
    fn eq(&self, other: &Toast) -> bool {
        self.id == other.id
    }
}

#[derive(Default)]
pub struct ToastOptions {
    /// Until auto-dismiss; None = 3 s, Some(0) = until the player dismisses it.
    pub duration_ms: Option<u64>,
    /// A new toast replaces the one still showing with the same tag (a
    /// successful save replaces the error from the attempt before it).
    pub tag: Option<String>,
    pub action: Option<ToastAction>,
    /// The text in parts (see [ToastPart]); message stays the plain text.
    pub parts: Vec<ToastPart>,
}

impl ToastOptions {
    /// Stays up longer, with a button.
    pub fn long_with(action: ToastAction) -> ToastOptions {
        ToastOptions { duration_ms: Some(TOAST_LONG_DURATION_MS), action: Some(action), ..ToastOptions::default() }
    }
}

pub static TOASTS: GlobalSignal<Vec<Toast>> = Signal::global(Vec::new);

thread_local! {
    static NEXT_ID: Cell<u64> = const { Cell::new(0) };
    /// Each toast's auto-dismiss timer, so a manual dismissal cancels it.
    static TIMERS: RefCell<HashMap<u64, Task>> = RefCell::new(HashMap::new());
    /// tag → id of the toast showing for that tag.
    static TAGS: RefCell<HashMap<String, u64>> = RefCell::new(HashMap::new());
}

fn clear_timer(id: u64) {
    if let Some(task) = TIMERS.with(|t| t.borrow_mut().remove(&id)) {
        task.cancel();
    }
}

fn forget_tag(id: u64) {
    TAGS.with(|t| t.borrow_mut().retain(|_, v| *v != id));
}

/// A 3-second toast.
pub fn add_toast(message: impl Into<String>, kind: ToastKind) {
    add_toast_with(message, kind, ToastOptions::default());
}

pub fn add_toast_with(message: impl Into<String>, kind: ToastKind, options: ToastOptions) {
    let id = NEXT_ID.with(|n| {
        n.set(n.get() + 1);
        n.get()
    });
    let replaced = options.tag.as_ref().and_then(|tag| TAGS.with(|t| t.borrow().get(tag).copied()));
    if let Some(old) = replaced {
        clear_timer(old);
    }
    if let Some(tag) = options.tag.clone() {
        TAGS.with(|t| t.borrow_mut().insert(tag, id));
    }
    let toast = Toast { id, message: message.into(), kind, action: options.action, parts: options.parts };
    {
        let mut list = TOASTS.write();
        if let Some(old) = replaced {
            list.retain(|t| t.id != old);
        }
        list.push(toast);
    }
    let duration = options.duration_ms.unwrap_or(TOAST_DURATION_MS);
    if duration == 0 {
        return;
    }
    let task = spawn_forever(async move {
        tokio::time::sleep(Duration::from_millis(duration)).await;
        TIMERS.with(|t| t.borrow_mut().remove(&id));
        forget_tag(id);
        TOASTS.write().retain(|t| t.id != id);
    });
    TIMERS.with(|t| t.borrow_mut().insert(id, task));
}

pub fn dismiss_toast(id: u64) {
    clear_timer(id);
    forget_tag(id);
    TOASTS.write().retain(|t| t.id != id);
}
