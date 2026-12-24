//! hooks/useConfirmModal.js: the one yes/no dialog, and the questions queued
//! behind it.

use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

/// Pause between one dialog closing and a queued one opening, so the next
/// question reads as a new dialog, not the same one changing its words.
const QUEUE_GAP_MS: u64 = 250;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ConfirmVariant {
    #[default]
    Danger,
    Warning,
}

/// The dialog's text: plain (line breaks kept), or markup drawn by the dialog.
#[derive(Clone)]
pub enum ConfirmBody {
    Text(String),
    Custom(Rc<dyn Fn() -> Element>),
}

impl From<String> for ConfirmBody {
    fn from(s: String) -> ConfirmBody {
        ConfirmBody::Text(s)
    }
}

impl From<&str> for ConfirmBody {
    fn from(s: &str) -> ConfirmBody {
        ConfirmBody::Text(s.to_string())
    }
}

#[derive(Clone)]
pub struct ConfirmState {
    pub title: String,
    pub description: ConfirmBody,
    pub on_confirm: Rc<dyn Fn()>,
    pub variant: ConfirmVariant,
}

pub static CONFIRM: GlobalSignal<Option<ConfirmState>> = Signal::global(|| None);

struct Queued {
    title: String,
    description: ConfirmBody,
    on_confirm: Rc<dyn Fn()>,
    variant: ConfirmVariant,
    on_dismiss: Option<Rc<dyn Fn()>>,
}

thread_local! {
    /// The open dialog's onDismiss: called when it closes without being
    /// confirmed (cancel, Escape, backdrop, or replaced by another confirm).
    static DISMISS: RefCell<Option<Rc<dyn Fn()>>> = RefCell::new(None);
    static OPEN: Cell<bool> = const { Cell::new(false) };
    static QUEUE: RefCell<VecDeque<Queued>> = RefCell::new(VecDeque::new());
}

/// Asks now, replacing a dialog that is open (its onDismiss runs).
pub fn show_confirm(
    title: impl Into<String>,
    description: impl Into<ConfirmBody>,
    on_confirm: impl Fn() + 'static,
    variant: ConfirmVariant,
) {
    show(title.into(), description.into(), Rc::new(on_confirm), variant, None);
}

fn show(title: String, description: ConfirmBody, on_confirm: Rc<dyn Fn()>, variant: ConfirmVariant, on_dismiss: Option<Rc<dyn Fn()>>) {
    if let Some(previous) = DISMISS.with(|d| d.borrow_mut().take()) {
        previous();
    }
    let settled = Rc::new(Cell::new(false));
    if let Some(on_dismiss) = on_dismiss {
        let settled = settled.clone();
        let dismiss: Rc<dyn Fn()> = Rc::new(move || {
            if !settled.get() {
                settled.set(true);
                on_dismiss();
            }
        });
        DISMISS.with(|d| *d.borrow_mut() = Some(dismiss));
    }
    let confirm: Rc<dyn Fn()> = Rc::new(move || {
        settled.set(true);
        on_confirm();
    });
    OPEN.with(|o| o.set(true));
    *CONFIRM.write() = Some(ConfirmState { title, description, on_confirm: confirm, variant });
}

/// For a question that doesn't come from the player's own click (a Nexus
/// link): it never replaces the dialog on screen (the player would answer it
/// believing they answer that one) but waits until that dialog closes.
pub fn queue_confirm(
    title: impl Into<String>,
    description: impl Into<ConfirmBody>,
    on_confirm: impl Fn() + 'static,
    variant: ConfirmVariant,
    on_dismiss: Option<Rc<dyn Fn()>>,
) {
    let item = Queued { title: title.into(), description: description.into(), on_confirm: Rc::new(on_confirm), variant, on_dismiss };
    if OPEN.with(Cell::get) || QUEUE.with(|q| !q.borrow().is_empty()) {
        QUEUE.with(|q| q.borrow_mut().push_back(item));
        return;
    }
    show(item.title, item.description, item.on_confirm, item.variant, item.on_dismiss);
}

/// Closes the dialog. After a confirm the dismiss is a no-op (the dialog
/// calls on_confirm, then this).
pub fn close_confirm() {
    if let Some(dismiss) = DISMISS.with(|d| d.borrow_mut().take()) {
        dismiss();
    }
    OPEN.with(|o| o.set(false));
    *CONFIRM.write() = None;
    if QUEUE.with(|q| !q.borrow().is_empty()) {
        spawn_forever(async {
            tokio::time::sleep(Duration::from_millis(QUEUE_GAP_MS)).await;
            // Another dialog opened meanwhile: its close shows the next one.
            if OPEN.with(Cell::get) {
                return;
            }
            if let Some(next) = QUEUE.with(|q| q.borrow_mut().pop_front()) {
                show(next.title, next.description, next.on_confirm, next.variant, next.on_dismiss);
            }
        });
    }
}

/// Whether a dialog is on screen.
pub fn is_open() -> bool {
    OPEN.with(Cell::get)
}
