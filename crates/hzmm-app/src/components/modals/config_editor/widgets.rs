//! The config editor's widgets: config-editor/TypeBadge.jsx, SchemaRow.jsx's
//! read-only parts, StringListInput.jsx (TextBox too), ColorPicker.jsx,
//! KeybindInput.jsx, SliderInput.jsx, MultiSelectInput.jsx,
//! SingleSelectDropdown.jsx and OpenPathButton.jsx.
//!
//! State-dependent colours are classes, never a style that only some states
//! set: Dioxus leaves a style property in place when the new style string
//! omits it.

use crate::bridge::call;
use crate::components::common::LiquidGlass;
use crate::components::{js_string, use_dom_id, use_outside_mousedown, use_panel_escape, Icon};
use crate::hooks::field::use_field;
use crate::hooks::toast::{add_toast, ToastKind};
use crate::i18n::fill;
use crate::icons;
use crate::state::t;
use dioxus::core::Task;
use dioxus::prelude::*;
use hzmm_core::js;
use hzmm_core::lenient::truthy;
use hzmm_core::ui_logic::config_parser::{parse_lua_array, serialize_lua_strings};
use hzmm_core::ui_logic::config_view::{color_swatch, multi_select_toggle, restore_line_breaks, slider_commit, slider_position};
use hzmm_core::ui_logic::keybind::{build_keybind, normalize_keybind, KeyEventLike};
use hzmm_core::ui_logic::readonly_preview::{readonly_full_value, readonly_preview, readonly_tooltip};
use hzmm_core::ui_logic::widget_helpers::is_valid_number;
use serde_json::Value;
use std::cell::RefCell;
use std::rc::Rc;

/// The editor's one read-only note; each read-only value points its
/// aria-describedby at it.
pub(super) const READONLY_NOTE_ID: &str = "config-editor-readonly-note";

/// The accent focus ring of the editor's inputs.
pub(super) const RING: &str = "--tw-ring-color: rgba(var(--accent-rgb), 0.2);";

/// The schema and comment rows' text box.
pub(super) const ROW_TEXT_CLASS: &str = "w-full px-3 py-2 text-sm font-mono rounded-xl bg-slate-50 dark:bg-slate-950/60 border border-slate-200 dark:border-slate-700/50 text-slate-700 dark:text-slate-200 focus:outline-none focus:ring-1 focus:border-[color:var(--accent-400)] transition-all duration-200";

const SCROLL_LIST: &str = "max-h-60 overflow-y-auto py-1 [&::-webkit-scrollbar]:w-1.5 [&::-webkit-scrollbar-track]:bg-transparent [&::-webkit-scrollbar-thumb]:bg-slate-300/50 dark:[&::-webkit-scrollbar-thumb]:bg-slate-700/50 [&::-webkit-scrollbar-thumb]:rounded-full";
const SELECT_TRIGGER: &str = "w-full flex items-center justify-between px-3 py-2 text-xs font-mono rounded-xl bg-slate-50 dark:bg-slate-950/60 border border-slate-200 dark:border-slate-700/50 text-slate-700 dark:text-slate-200 hover:border-slate-300 dark:hover:border-slate-600 cursor-pointer transition-colors duration-200 focus:outline-none focus:ring-1";

/// The inferred type pill. `table` / `code` mark a read-only Lua table with
/// named fields or a function.
#[component]
pub(super) fn TypeBadge(ty: &'static str, has_options: bool) -> Element {
    let styles = match ty {
        "bool" => "bg-purple-100 dark:bg-purple-900/30 text-purple-600 dark:text-purple-400",
        "int" | "float" => "bg-blue-100 dark:bg-blue-900/30 text-blue-600 dark:text-blue-400",
        "color" => "bg-pink-100 dark:bg-pink-900/30 text-pink-600 dark:text-pink-400",
        "keybind" => "bg-indigo-100 dark:bg-indigo-900/30 text-indigo-600 dark:text-indigo-400",
        "multi-select" => "bg-teal-100 dark:bg-teal-900/30 text-teal-600 dark:text-teal-400",
        "list" | "table" => "bg-orange-100 dark:bg-orange-900/30 text-orange-600 dark:text-orange-400",
        _ if has_options => "bg-amber-100 dark:bg-amber-900/30 text-amber-600 dark:text-amber-400",
        _ => "bg-slate-100 dark:bg-slate-800 text-slate-500 dark:text-slate-400",
    };
    let label = match ty {
        "bool" => "ON/OFF",
        "int" => "INT",
        "float" => "FLOAT",
        "color" => "COLOR",
        "keybind" => "KEY",
        "multi-select" => "MULTI",
        "list" => "LIST",
        "table" => "TABLE",
        "code" => "CODE",
        _ if has_options => "SELECT",
        _ => "TEXT",
    };
    rsx! {
        span { class: "text-[10px] font-bold px-2 py-0.5 rounded-full leading-none {styles}", "{label}" }
    }
}

/// "Read-only" pill next to the type of a value the editor can't rewrite;
/// why is its tooltip.
#[component]
pub(super) fn ReadonlyBadge() -> Element {
    let t = t();
    rsx! {
        span {
            title: t.configReadonlyHint,
            class: "text-[10px] font-bold uppercase tracking-wider leading-none px-1.5 py-0.5 rounded-full text-slate-600 dark:text-slate-300 bg-slate-200/80 dark:bg-slate-700/60 cursor-help",
            "{t.configReadonlyBadge}"
        }
    }
}

/// The one explanation at the top of the editor while a read-only row is on
/// screen.
#[component]
pub(super) fn ReadonlyNote(#[props(default)] class: &'static str) -> Element {
    let t = t();
    rsx! {
        div {
            id: READONLY_NOTE_ID,
            role: "note",
            class: "flex items-start gap-3 px-4 py-3 rounded-2xl border border-slate-200/80 dark:border-slate-700/50 bg-slate-50/80 dark:bg-slate-800/30 {class}",
            span { class: "shrink-0 inline-flex items-center justify-center w-7 h-7 rounded-full bg-slate-200/70 dark:bg-slate-700/60 text-slate-500 dark:text-slate-300",
                Icon { icon: icons::LOCK, class: "w-3.5 h-3.5", aria_hidden: true }
            }
            div { class: "min-w-0 pt-px",
                p { class: "text-xs font-bold text-slate-700 dark:text-slate-200 leading-snug", "{t.configReadonlyNoteTitle}" }
                p { class: "text-xs text-slate-600 dark:text-slate-400 mt-0.5 leading-relaxed", "{t.configReadonlyNote}" }
            }
        }
    }
}

/// A value shown but never rewritten. Read-only is not disabled: full
/// contrast, the inputs' box, focusable for the full value; the tooltip is
/// the value as the file has it, then why it's read-only.
#[component]
pub(super) fn ReadonlyValue(value: String, is_quoted: bool, label: String) -> Element {
    let t = t();
    let preview = readonly_preview(&value, is_quoted);
    let full = readonly_full_value(&value, is_quoted);
    let tooltip = if is_quoted { value.clone() } else { readonly_tooltip(&value) };
    let aria = if label.is_empty() { full } else { format!("{label}: {full}") };
    let title = format!("{tooltip}\n\n{}", t.configReadonlyHint);
    rsx! {
        div {
            role: "textbox",
            "aria-readonly": "true",
            "aria-label": "{aria}",
            "aria-describedby": READONLY_NOTE_ID,
            tabindex: "0",
            title: "{title}",
            class: "w-full flex items-center gap-2 pl-3 pr-2.5 py-2 text-sm font-mono rounded-xl bg-slate-100 dark:bg-slate-800/40 border border-slate-200 dark:border-slate-700/50 text-slate-700 dark:text-slate-200 cursor-default hover:border-slate-300 dark:hover:border-slate-600 focus:outline-none focus-visible:ring-2 focus-visible:border-[color:var(--accent-400)] transition-colors duration-200",
            style: "--tw-ring-color: rgba(var(--accent-rgb), 0.25);",
            span { class: "flex-1 min-w-0 truncate", "{preview}" }
            Icon { icon: icons::LOCK, class: "w-3.5 h-3.5 shrink-0 text-slate-400 dark:text-slate-500", aria_hidden: true }
        }
    }
}

/// The editor's one-value text box. A value holding a line break (a decoded
/// Lua `\n`) gets a textarea: a text input strips CR/LF, so the first
/// keystroke would save the text without them. Once a textarea it stays one,
/// so deleting the last break doesn't swap the element (and focus).
/// `on_value` gets the new text with the CRs the textarea dropped put back;
/// `on_blur` the text the box holds.
#[component]
pub(super) fn TextBox(
    value: String,
    class: &'static str,
    #[props(default)] input_mode: &'static str,
    aria_label: Option<String>,
    #[props(default)] disabled: bool,
    #[props(default = RING)] style: &'static str,
    on_value: EventHandler<String>,
    on_focus: Option<EventHandler<()>>,
    on_blur: Option<EventHandler<String>>,
) -> Element {
    let multiline = use_hook(|| Rc::new(std::cell::Cell::new(false)));
    let typed = use_hook(|| Rc::new(RefCell::new(None::<String>)));
    let field = use_field();
    if value.contains(['\r', '\n']) {
        multiline.set(true);
    }
    let input_mode = (!input_mode.is_empty()).then_some(input_mode);
    let focus = {
        let typed = typed.clone();
        move |_| {
            typed.borrow_mut().take();
            if let Some(h) = on_focus {
                h.call(());
            }
        }
    };
    let blur = {
        let (typed, value) = (typed.clone(), value.clone());
        move |_| {
            let now = typed.borrow_mut().take().unwrap_or_else(|| value.clone());
            if let Some(h) = on_blur {
                h.call(now);
            }
        }
    };
    if !multiline.get() {
        return rsx! {
            input {
                r#type: "text",
                "data-edits": field.edits(),
                value: "{value}",
                "inputmode": input_mode,
                "aria-label": aria_label,
                disabled,
                class,
                style,
                oninput: move |e| {
                    let v = field.text(&e);
                    *typed.borrow_mut() = Some(v.clone());
                    on_value.call(v);
                },
                onfocus: focus,
                onblur: blur,
            }
        };
    }
    let lines = value.replace("\r\n", "\n").split(['\r', '\n']).count();
    let rows = lines.clamp(2, 6);
    let prev = value.clone();
    rsx! {
        textarea {
            rows: "{rows}",
            "data-edits": field.edits(),
            value: "{value}",
            "inputmode": input_mode,
            "aria-label": aria_label,
            disabled,
            class: "{class} resize-y",
            style,
            oninput: move |e| {
                let v = field.text(&e);
                *typed.borrow_mut() = Some(v.clone());
                on_value.call(restore_line_breaks(&prev, &v));
            },
            onfocus: focus,
            onblur: blur,
        }
    }
}

/// An on/off switch (a bool row).
#[component]
pub(super) fn BoolSwitch(on: bool, label: String, disabled: bool, on_toggle: EventHandler<()>) -> Element {
    rsx! {
        button {
            r#type: "button",
            "aria-pressed": if on { "true" } else { "false" },
            "aria-label": "{label}",
            disabled,
            onclick: move |_| on_toggle.call(()),
            class: if on { "relative inline-flex h-6 w-12 items-center rounded-full transition-all duration-300 focus:outline-none shadow-inner border border-black/5 dark:border-white/5 active:scale-90 bg-[var(--accent-500)]" } else { "relative inline-flex h-6 w-12 items-center rounded-full transition-all duration-300 focus:outline-none shadow-inner border border-black/5 dark:border-white/5 active:scale-90 bg-slate-300 dark:bg-slate-700 hover:bg-slate-400 dark:hover:bg-slate-600" },
            span { class: if on { "inline-block h-4 w-4 transform rounded-full bg-white transition duration-300 ease-in-out shadow-[0_2px_4px_rgba(0,0,0,0.2)] translate-x-6" } else { "inline-block h-4 w-4 transform rounded-full bg-white transition duration-300 ease-in-out shadow-[0_2px_4px_rgba(0,0,0,0.2)] translate-x-1" } }
        }
    }
}

/// Side-by-side choices (a select with two options, or a comment row's
/// `"value" : desc` choices).
#[component]
pub(super) fn Pills(values: Vec<String>, current: String, disabled: bool, on_pick: EventHandler<String>) -> Element {
    let columns = format!("grid-template-columns: repeat({}, minmax(0, 1fr));", values.len());
    rsx! {
        div { class: "grid gap-1.5 justify-end", style: "{columns}",
            for (i, v) in values.into_iter().enumerate() {
                button {
                    key: "{i}",
                    r#type: "button",
                    "aria-pressed": if v == current { "true" } else { "false" },
                    disabled,
                    class: if v == current { "py-1.5 text-xs font-bold rounded-full text-center transition-all duration-300 active:scale-90 text-white border border-transparent bg-[var(--accent-500)] shadow-[0_4px_8px_-2px_rgba(var(--accent-rgb),0.4)]" } else { "py-1.5 text-xs font-bold rounded-full text-center transition-all duration-300 active:scale-90 text-slate-500 dark:text-slate-400 bg-slate-100 dark:bg-slate-800/80 hover:bg-slate-200 dark:hover:bg-slate-700 border border-slate-200/50 dark:border-slate-700/50" },
                    onclick: {
                        let v = v.clone();
                        move |_| on_pick.call(v.clone())
                    },
                    "{v}"
                }
            }
        }
    }
}

/// A dropdown's list, mounted while open: closes on a press outside the
/// widget and on Escape (which then doesn't close the dialog too).
#[component]
fn DropdownPanel(widget_id: String, on_close: EventHandler<()>, children: Element) -> Element {
    let panel_id = use_dom_id();
    use_outside_mousedown(&[&panel_id, &widget_id], move || on_close.call(()));
    use_panel_escape(&panel_id, move || on_close.call(()));
    rsx! {
        LiquidGlass {
            id: "{panel_id}",
            radius: 14.0,
            edge: 12.0,
            strength: 26.0,
            blur: 10.0,
            class: "lg-menu absolute inset-x-0 mt-1 z-20 rounded-[14px] overflow-hidden",
            div { class: SCROLL_LIST, {children} }
        }
    }
}

fn chevron(open: bool) -> &'static str {
    if open {
        "w-3.5 h-3.5 shrink-0 ml-2 text-slate-400 transition-transform duration-200 rotate-180"
    } else {
        "w-3.5 h-3.5 shrink-0 ml-2 text-slate-400 transition-transform duration-200"
    }
}

/// Pick one of three or more options; the same panel as the multi-select.
#[component]
pub(super) fn SingleSelectDropdown(value: String, options: Vec<String>, disabled: bool, on_change: EventHandler<String>) -> Element {
    let mut open = use_signal(|| false);
    let widget_id = use_dom_id();
    let shown = if value.is_empty() { "...".to_string() } else { value.clone() };
    rsx! {
        div { id: "{widget_id}", class: "relative w-full",
            button {
                r#type: "button",
                disabled,
                onclick: move |_| {
                    if !disabled {
                        open.toggle();
                    }
                },
                class: SELECT_TRIGGER,
                style: RING,
                span { class: "truncate text-left", "{shown}" }
                Icon { icon: icons::CHEVRON_DOWN, class: chevron(open()) }
            }
            if open() {
                DropdownPanel { widget_id: widget_id.clone(), on_close: move |_| open.set(false),
                    for (i, opt) in options.into_iter().enumerate() {
                        button {
                            key: "{i}",
                            r#type: "button",
                            onclick: {
                                let opt = opt.clone();
                                move |_| {
                                    on_change.call(opt.clone());
                                    open.set(false);
                                }
                            },
                            class: if opt == value { "w-full flex items-center gap-2.5 px-3 py-1.5 text-xs transition-colors text-left bg-white/40 dark:bg-white/[0.07]" } else { "w-full flex items-center gap-2.5 px-3 py-1.5 text-xs transition-colors text-left hover:bg-white/50 dark:hover:bg-white/[0.06]" },
                            span { class: "shrink-0 w-4 h-4 inline-flex items-center justify-center",
                                if opt == value {
                                    Icon { icon: icons::CHECK, class: "w-3.5 h-3.5", style: "color: var(--accent-500);", stroke_width: 3.0 }
                                }
                            }
                            span { class: "text-slate-700 dark:text-slate-200", "{opt}" }
                        }
                    }
                }
            }
        }
    }
}

/// Several of the schema's options, stored as a Lua array of strings.
#[component]
pub(super) fn MultiSelectInput(value: String, options: Vec<String>, disabled: bool, on_change: EventHandler<String>) -> Element {
    let t = t();
    let mut open = use_signal(|| false);
    let widget_id = use_dom_id();
    let current = parse_lua_array(&value).unwrap_or_default();
    let mut selected: Vec<String> = Vec::new();
    for item in &current {
        if !selected.contains(item) {
            selected.push(item.clone());
        }
    }
    let summary = match selected.len() {
        0 => t.configMultiSelectNone.to_string(),
        1 | 2 => selected.join(", "),
        n => fill(t.configMultiSelectCount, &[("count", &n.to_string())]),
    };
    rsx! {
        div { id: "{widget_id}", class: "relative w-full",
            button {
                r#type: "button",
                disabled,
                onclick: move |_| {
                    if !disabled {
                        open.toggle();
                    }
                },
                class: SELECT_TRIGGER,
                style: RING,
                span { class: "truncate text-left", "{summary}" }
                Icon { icon: icons::CHEVRON_DOWN, class: chevron(open()) }
            }
            if open() {
                DropdownPanel { widget_id: widget_id.clone(), on_close: move |_| open.set(false),
                    for (i, opt) in options.iter().enumerate() {
                        button {
                            key: "{i}",
                            r#type: "button",
                            onclick: {
                                let (current, options, opt) = (current.clone(), options.clone(), opt.clone());
                                move |_| on_change.call(serialize_lua_strings(&multi_select_toggle(&current, &options, &opt), None))
                            },
                            class: "w-full flex items-center gap-2.5 px-3 py-1.5 text-xs hover:bg-white/50 dark:hover:bg-white/[0.06] transition-colors text-left",
                            span { class: if selected.contains(opt) { "shrink-0 w-4 h-4 inline-flex items-center justify-center rounded border transition-all border-transparent bg-[var(--accent-500)]" } else { "shrink-0 w-4 h-4 inline-flex items-center justify-center rounded border transition-all border-slate-300 dark:border-slate-600" },
                                if selected.contains(opt) {
                                    Icon { icon: icons::CHECK, class: "w-3 h-3 text-white", stroke_width: 3.0 }
                                }
                            }
                            span { class: "text-slate-700 dark:text-slate-200", "{opt}" }
                        }
                    }
                }
            }
        }
    }
}

/// A free list of strings: a text box per item, a remove button each, and
/// "Add" for a blank one. Stored as a Lua array of strings.
#[component]
pub(super) fn StringListInput(value: String, disabled: bool, on_change: EventHandler<String>) -> Element {
    let t = t();
    let items = parse_lua_array(&value).unwrap_or_default();
    let replace = move |next: Vec<String>| on_change.call(serialize_lua_strings(&next, None));
    rsx! {
        div { class: if disabled { "flex flex-col gap-1 w-full pointer-events-none" } else { "flex flex-col gap-1 w-full" },
            if items.is_empty() {
                p { class: "text-[10px] text-slate-400 dark:text-slate-500 italic text-center py-1", "{t.configListEmpty}" }
            }
            for (i, item) in items.iter().enumerate() {
                div { key: "{i}", class: "flex items-center gap-1",
                    TextBox {
                        value: item.clone(),
                        disabled,
                        class: "flex-1 min-w-0 px-2 py-1 text-xs font-mono rounded-lg bg-slate-50 dark:bg-slate-950/60 border border-slate-200 dark:border-slate-700/50 text-slate-700 dark:text-slate-200 focus:outline-none focus:ring-1",
                        on_value: {
                            let items = items.clone();
                            move |v: String| {
                                let mut next = items.clone();
                                next[i] = v;
                                replace(next);
                            }
                        },
                    }
                    button {
                        r#type: "button",
                        disabled,
                        title: t.configListRemove,
                        "aria-label": t.configListRemove,
                        onclick: {
                            let items = items.clone();
                            move |_| {
                                let mut next = items.clone();
                                next.remove(i);
                                replace(next);
                            }
                        },
                        class: "shrink-0 w-6 h-6 inline-flex items-center justify-center rounded-md text-slate-400 hover:text-rose-500 hover:bg-rose-50 dark:hover:bg-rose-900/20 active:scale-90 transition-all",
                        Icon { icon: icons::X, class: "w-3 h-3" }
                    }
                }
            }
            button {
                r#type: "button",
                disabled,
                onclick: {
                    let items = items.clone();
                    move |_| {
                        let mut next = items.clone();
                        next.push(String::new());
                        replace(next);
                    }
                },
                class: "w-full inline-flex items-center justify-center gap-1 py-1 text-[11px] font-bold rounded-md text-slate-500 dark:text-slate-400 bg-slate-100/70 dark:bg-slate-800/60 hover:bg-slate-200 dark:hover:bg-slate-700 border border-dashed border-slate-300 dark:border-slate-600 active:scale-95 transition-all",
                Icon { icon: icons::PLUS, class: "w-3 h-3" }
                "{t.configListAdd}"
            }
        }
    }
}

/// A number between the schema's min and max: a slider, and a small text
/// box to type it.
#[component]
pub(super) fn SliderInput(value: String, min: f64, max: f64, step: String, ty: &'static str, disabled: bool, on_change: EventHandler<String>) -> Element {
    let is_int = ty == "int";
    // The last valid number typed (or the value at focus): an invalid entry
    // reverts to it on blur instead of being saved.
    let last_valid = use_hook(|| Rc::new(RefCell::new(value.clone())));
    let typed = use_hook(|| Rc::new(RefCell::new(None::<String>)));
    let (slider, number) = (use_field(), use_field());
    let position = js::number_to_string(slider_position(&value, min, is_int));
    let (min_attr, max_attr) = (js::number_to_string(min), js::number_to_string(max));
    let commit = move |raw: &str| on_change.call(slider_commit(raw, min, max, ty));
    rsx! {
        div { class: if disabled { "flex items-center gap-2 w-full pointer-events-none" } else { "flex items-center gap-2 w-full" },
            input {
                r#type: "range",
                min: "{min_attr}",
                max: "{max_attr}",
                step: "{step}",
                "data-edits": slider.edits(),
                value: "{position}",
                disabled,
                oninput: move |e| commit(&slider.text(&e)),
                class: "flex-1 min-w-0 h-1.5 rounded-full appearance-none bg-slate-200 dark:bg-slate-700 cursor-pointer focus:outline-none",
                style: "accent-color: var(--accent-500);",
            }
            input {
                r#type: "text",
                "inputmode": if is_int { "numeric" } else { "decimal" },
                "data-edits": number.edits(),
                value: "{value}",
                disabled,
                onfocus: {
                    let (last_valid, typed, value) = (last_valid.clone(), typed.clone(), value.clone());
                    move |_| {
                        *last_valid.borrow_mut() = value.clone();
                        typed.borrow_mut().take();
                    }
                },
                oninput: {
                    let (last_valid, typed) = (last_valid.clone(), typed.clone());
                    move |e| {
                        let v = number.text(&e);
                        if is_valid_number(&v, ty) {
                            *last_valid.borrow_mut() = v.clone();
                        }
                        *typed.borrow_mut() = Some(v.clone());
                        on_change.call(v);
                    }
                },
                onblur: {
                    let value = value.clone();
                    move |_| {
                        let raw = typed.borrow_mut().take().unwrap_or_else(|| value.clone());
                        if !is_valid_number(&raw, ty) {
                            let last = last_valid.borrow().clone();
                            if last != raw {
                                on_change.call(last);
                            }
                        } else {
                            // Only out-of-range input is clamped: an in-range
                            // value keeps its text ("25.0" stays).
                            let n = js::number_from_str(&raw);
                            if n < min || n > max {
                                commit(&raw);
                            }
                        }
                    }
                },
                class: "w-14 px-2 py-1 text-xs font-mono rounded-lg bg-slate-50 dark:bg-slate-950/60 border border-slate-200 dark:border-slate-700/50 text-slate-700 dark:text-slate-200 focus:outline-none focus:ring-1 text-center",
                style: RING,
            }
        }
    }
}

/// A `#rrggbb` colour: a swatch and the hex, over the native picker.
#[component]
pub(super) fn ColorPicker(value: String, on_change: EventHandler<String>) -> Element {
    let field = use_field();
    let safe = color_swatch(&value);
    let shown = if value.is_empty() { safe.clone() } else { value.clone() };
    rsx! {
        label { class: "relative flex items-center gap-2 px-3 py-2 rounded-xl bg-slate-50 dark:bg-slate-950/60 border border-slate-200 dark:border-slate-700/50 cursor-pointer hover:border-slate-300 dark:hover:border-slate-600 transition-colors duration-200",
            span { class: "w-5 h-5 rounded-md border border-black/10 dark:border-white/10 shadow-inner shrink-0", style: "background-color: {safe};" }
            span { class: "font-mono text-xs text-slate-700 dark:text-slate-200 truncate flex-1", "{shown}" }
            input {
                r#type: "color",
                "data-edits": field.edits(),
                value: "{safe}",
                oninput: move |e| on_change.call(field.text(&e)),
                class: "absolute inset-0 opacity-0 cursor-pointer",
            }
        }
    }
}

/// Key capture: click, then the next key (with its modifiers) is the
/// binding, in UE4SS Key names. Escape cancels; the X clears it. Recording
/// is tied to focus (the page script's recorder): focus leaving stops it.
#[component]
pub(super) fn KeybindInput(value: String, on_change: EventHandler<String>) -> Element {
    let t = t();
    let id = use_dom_id();
    let mut recording = use_signal(|| false);
    let mut task = use_signal(|| None::<Task>);
    // Values saved by HZMM <= 1.6.0 ("Numpad1") show in today's names.
    let normalized = if value.is_empty() { String::new() } else { normalize_keybind(&value) };
    let display = if recording() {
        t.configKeybindRecording.to_string()
    } else if normalized.is_empty() {
        t.configKeybindEmpty.to_string()
    } else {
        normalized
    };
    let stop_script = format!("window.hzmm.stopKeyRecording({})", js_string(&id));
    let stop = {
        let stop_script = stop_script.clone();
        move || {
            recording.set(false);
            if let Some(old) = task.write().take() {
                old.cancel();
            }
            document::eval(&stop_script);
        }
    };
    {
        // Closed while recording: the page script's recorder goes too.
        let stop_script = stop_script.clone();
        use_drop(move || {
            document::eval(&stop_script);
        });
    }
    let start = {
        let (id, stop_script) = (id.clone(), stop_script.clone());
        move || {
            recording.set(true);
            let script = format!("window.hzmm.recordKeys({}, dioxus); await new Promise(() => {{}})", js_string(&id));
            let stop_script = stop_script.clone();
            let handle = spawn(async move {
                let mut keys = document::eval(&script);
                while let Ok(msg) = keys.recv::<Value>().await {
                    if msg.get("stop").is_some_and(truthy) {
                        recording.set(false);
                        break;
                    }
                    let flag = |k: &str| msg.get(k).and_then(Value::as_bool).unwrap_or(false);
                    let event = KeyEventLike {
                        key_code: msg.get("keyCode").and_then(Value::as_u64).map(|k| k as u32),
                        code: msg.get("code").and_then(Value::as_str),
                        ctrl: flag("ctrl"),
                        shift: flag("shift"),
                        alt: flag("alt"),
                    };
                    // A modifier alone or a key UE4SS can't name: keep waiting.
                    if let Some(combo) = build_keybind(&event) {
                        on_change.call(combo);
                        recording.set(false);
                        document::eval(&stop_script);
                        break;
                    }
                }
            });
            task.set(Some(handle));
        }
    };
    let on_blur_stop = stop.clone();
    rsx! {
        div { class: "relative w-full",
            button {
                id: "{id}",
                r#type: "button",
                onclick: {
                    let (mut stop, mut start) = (stop.clone(), start.clone());
                    move |_| {
                        if recording() {
                            stop();
                        } else {
                            start();
                        }
                    }
                },
                onblur: {
                    let mut stop = on_blur_stop.clone();
                    move |_| {
                        if *recording.peek() {
                            stop();
                        }
                    }
                },
                class: if recording() { "w-full inline-flex items-center gap-2 px-3 py-2 rounded-xl text-xs font-mono border transition-all duration-200 bg-amber-50 dark:bg-amber-950/30 border-amber-300/60 dark:border-amber-700/40 text-amber-700 dark:text-amber-300 animate-pulse" } else { "w-full inline-flex items-center gap-2 px-3 py-2 rounded-xl text-xs font-mono border transition-all duration-200 bg-slate-50 dark:bg-slate-950/60 border-slate-200 dark:border-slate-700/50 text-slate-700 dark:text-slate-200 hover:border-slate-300 dark:hover:border-slate-600" },
                Icon { icon: icons::KEYBOARD, class: "w-3.5 h-3.5 shrink-0" }
                span { class: "truncate flex-1 text-left", "{display}" }
            }
            if !value.is_empty() && !recording() {
                button {
                    r#type: "button",
                    title: t.configKeybindClear,
                    "aria-label": t.configKeybindClear,
                    onclick: move |e| {
                        e.stop_propagation();
                        on_change.call(String::new());
                    },
                    class: "absolute right-1.5 top-1/2 -translate-y-1/2 w-5 h-5 inline-flex items-center justify-center rounded-md text-slate-400 hover:text-slate-700 dark:hover:text-slate-200 hover:bg-slate-200 dark:hover:bg-slate-700 transition-colors",
                    Icon { icon: icons::X, class: "w-3 h-3" }
                }
            }
        }
    }
}

/// The schema's `openPath`: a button that opens (or shows in Explorer) a
/// file relative to the game or the mod folder.
#[component]
pub(super) fn OpenPathButton(mod_filename: String, spec: Value) -> Element {
    let t = t();
    if !spec.is_object() || !spec.get("path").is_some_and(truthy) {
        return rsx! {};
    }
    let path = js::value_to_string(&spec["path"]);
    let reveal = spec.get("action").and_then(Value::as_str) == Some("reveal");
    let title = format!("{}: {path}", if reveal { t.configRevealInFolder } else { t.configOpenFile });
    rsx! {
        button {
            r#type: "button",
            title: "{title}",
            onclick: move |e| {
                e.stop_propagation();
                let (mod_filename, spec, path) = (mod_filename.clone(), spec.clone(), path.clone());
                spawn(async move {
                    let res = call(move |core| hzmm_core::mods_config::open_schema_path(core, Some(&mod_filename), &spec)).await;
                    if !res.ok {
                        let t = crate::state::t();
                        let message = match res.reason {
                            Some("not-found") => fill(t.configFileNotFound, &[("path", &path)]),
                            reason => fill(t.configCannotOpen, &[("reason", reason.unwrap_or("undefined"))]),
                        };
                        add_toast(message, ToastKind::Error);
                    }
                });
            },
            class: "shrink-0 w-8 h-8 inline-flex items-center justify-center rounded-lg text-slate-400 dark:text-slate-500 hover:text-slate-700 dark:hover:text-slate-200 hover:bg-slate-100 dark:hover:bg-slate-800 active:scale-90 transition-all duration-200",
            Icon { icon: if reveal { icons::FOLDER_OPEN } else { icons::EXTERNAL_LINK }, class: "w-4 h-4" }
        }
    }
}
