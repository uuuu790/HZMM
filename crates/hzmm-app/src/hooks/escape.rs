//! hooks/useEscapeKey.js: Escape closes what is open.
//!
//! The page script forwards Escape (not while an IME is composing). The
//! confirm dialog answers first and alone, as its capture-phase listener
//! did; otherwise every open modal's handler runs, in the order they opened.

use crate::hooks::confirm;
use dioxus::prelude::*;
use indexmap::IndexMap;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

thread_local! {
    static HANDLERS: RefCell<IndexMap<u64, Rc<dyn Fn()>>> = RefCell::new(IndexMap::new());
    static NEXT_ID: Cell<u64> = const { Cell::new(1) };
}

/// Runs `on_escape` on Escape while `active`; stops when the component goes.
pub fn use_escape_key(active: bool, on_escape: impl Fn() + 'static) {
    let id = use_hook(|| {
        NEXT_ID.with(|n| {
            let id = n.get();
            n.set(id + 1);
            id
        })
    });
    let handler: Rc<dyn Fn()> = Rc::new(on_escape);
    HANDLERS.with(|h| {
        let mut h = h.borrow_mut();
        if !active {
            h.shift_remove(&id);
        } else if let Some(slot) = h.get_mut(&id) {
            *slot = handler;
        } else {
            h.insert(id, handler);
        }
    });
    use_drop(move || {
        HANDLERS.with(|h| {
            h.borrow_mut().shift_remove(&id);
        });
    });
}

/// Escape was pressed.
pub fn dispatch_escape() {
    if confirm::is_open() {
        confirm::close_confirm();
        return;
    }
    let handlers: Vec<Rc<dyn Fn()>> = HANDLERS.with(|h| h.borrow().values().cloned().collect());
    for handler in handlers {
        handler();
    }
}
