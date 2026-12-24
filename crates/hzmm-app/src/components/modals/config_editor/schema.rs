//! config-editor/SchemaRenderer.jsx and SchemaRow.jsx: the editor driven by
//! the mod's hzmm.config.json (sections that fold, search, enableKey /
//! showWhen gating, optional keys switched on and off, a reset per row).

use super::widgets::{
    BoolSwitch, ColorPicker, KeybindInput, MultiSelectInput, OpenPathButton, Pills, ReadonlyBadge, ReadonlyNote,
    ReadonlyValue, SingleSelectDropdown, SliderInput, StringListInput, TextBox, TypeBadge, ROW_TEXT_CLASS,
};
use super::Editor;
use crate::components::Icon;
use crate::i18n::fill;
use crate::icons;
use crate::state::{t, LANG};
use dioxus::prelude::*;
use hzmm_core::js;
use hzmm_core::lenient::truthy;
use hzmm_core::ui_logic::config_parser::option_value;
use hzmm_core::ui_logic::config_search::KeyMatcher;
use hzmm_core::ui_logic::config_view::{initial_open_sections, schema_view, SchemaRowView};
use hzmm_core::ui_logic::widget_helpers::{clamp_to_range, is_valid_number, typed_default_seed};
use serde_json::Value;
use std::cell::RefCell;
use std::rc::Rc;

#[component]
pub(super) fn SchemaRenderer(query: String) -> Element {
    let t = t();
    let editor = use_context::<Editor>();
    // Which sections are open: the schema's `collapsed`, all folded past 10
    // sections; local to this mount.
    let mut open = use_signal(|| editor.schema.peek().as_ref().map(initial_open_sections).unwrap_or_default());
    let lang = LANG.read().clone();
    let schema_guard = editor.schema.read();
    let Some(schema) = schema_guard.as_ref() else {
        return rsx! {};
    };
    let search_active = !js::trim(&query).is_empty();
    // While searching every matched section is open and showWhen is off,
    // so a hidden dependent key still turns up.
    let matcher = search_active.then(|| KeyMatcher::new(&query, &lang));
    let view = {
        let doc = editor.doc.read();
        let open_now = open.read();
        schema_view(schema, &doc.entries, &lang, matcher.as_ref(), |id| open_now.get(id).copied().unwrap_or(false))
    };
    drop(schema_guard);
    if view.no_match {
        return rsx! {
            div { class: "py-16 text-center text-sm font-medium text-slate-400 dark:text-slate-500", "{t.configSearchNoMatch}" }
        };
    }
    rsx! {
        if view.readonly_visible {
            ReadonlyNote { class: "mb-4" }
        }
        div { class: "flex flex-col gap-1",
            for section in view.sections {
                div { key: "{section.id}",
                    div { class: "mt-3 mb-1 first:mt-0 select-none group",
                        h4 { class: "text-[10px] font-bold uppercase tracking-widest", style: "color: var(--accent-500);",
                            button {
                                r#type: "button",
                                "aria-expanded": if section.is_open { "true" } else { "false" },
                                disabled: search_active,
                                onclick: {
                                    let id = section.id.clone();
                                    move |_| {
                                        let mut map = open.write();
                                        let was = map.get(&id).copied().unwrap_or(false);
                                        map.insert(id.clone(), !was);
                                    }
                                },
                                class: "w-full flex items-center gap-1.5 text-left uppercase rounded-sm cursor-pointer disabled:cursor-default transition-opacity duration-200 group-hover:opacity-80 focus:outline-none focus-visible:ring-2",
                                style: "--tw-ring-color: rgba(var(--accent-rgb), 0.25);",
                                Icon { icon: icons::CHEVRON_DOWN, class: if section.is_open { "w-3 h-3 transition-transform duration-300" } else { "w-3 h-3 transition-transform duration-300 -rotate-90" } }
                                "{section.label}"
                            }
                        }
                        div { class: "h-px mt-1", style: "background-color: rgba(var(--accent-rgb), 0.2);" }
                    }
                    for row in section.rows {
                        SchemaRow { key: "{row.key_name}", row }
                    }
                }
            }
        }
    }
}

/// A schema option as stored: values are strings, a JSON number / bool
/// option compares and saves as its text.
fn option_texts(row: &SchemaRowView) -> Option<Vec<String>> {
    row.key_def.options().map(|options| {
        options.iter().map(|o| option_value(o).map_or_else(|| "undefined".to_string(), js::value_to_string)).collect()
    })
}

/// One key: label, type, description, then its reset / open-file buttons,
/// its optional switch and its widget. A gated section, an optional key
/// switched off or a read-only value really disables the widget (the
/// fieldset), so the keyboard can't edit it either.
#[component]
fn SchemaRow(row: SchemaRowView) -> Element {
    let t = t();
    let editor = use_context::<Editor>();
    // int / float text box: a value that isn't a valid number reverts on
    // blur to the last valid one typed (or the value at focus).
    let last_valid = use_hook(|| Rc::new(RefCell::new(row.current_value.clone())));
    let ty = row.ty;
    let is_numeric = ty == "int" || ty == "float";
    let disabled = row.widget_disabled;
    let entry_idx = row.entry_idx;
    // Every edit goes through here: a disabled row never writes.
    let update = move |v: String| {
        if let (false, Some(idx)) = (disabled, entry_idx) {
            editor.update_value(idx, v);
        }
    };
    let options = option_texts(&row);
    let mod_filename = editor.mod_filename.read().clone();

    let toggle_disabled = row.readonly || row.section_gated;
    let toggle_optional = {
        let row = row.clone();
        move |_| {
            if toggle_disabled {
                return;
            }
            if row.is_present {
                // By the index this row is bound to: matching the key again
                // could hit a same-named sibling, or nothing.
                if let Some(idx) = row.entry_idx {
                    editor.remove_optional(idx);
                }
            } else {
                // Without a default: a seed that serializes (bare `''` would
                // write `key = ,`); a select seeds with its first option.
                let seed = row.default_str.clone().unwrap_or_else(|| typed_default_seed(Some(row.ty), row.key_def.options()));
                editor.add_optional(&row.key_name, &seed, row.ty, &row.section_hint, &row.key_def, &row.section_id);
            }
        }
    };

    let is_slider = row.key_def.get("widget").and_then(Value::as_str) == Some("slider")
        && is_numeric
        && row.key_def.get("min").is_some()
        && row.key_def.get("max").is_some();
    let value = row.current_value.clone();
    let widget = if row.readonly {
        rsx! {
            ReadonlyValue { value, is_quoted: row.is_quoted, label: row.label.clone() }
        }
    } else if ty == "bool" {
        let on = value == "true";
        rsx! {
            BoolSwitch { on, label: row.label.clone(), disabled, on_toggle: move |_| update(if on { "false" } else { "true" }.to_string()) }
        }
    } else if ty == "color" {
        rsx! {
            ColorPicker { value, on_change: move |v| update(v) }
        }
    } else if ty == "keybind" {
        rsx! {
            KeybindInput { value, on_change: move |v| update(v) }
        }
    } else if is_slider {
        let step = row.key_def.get("step").filter(|s| !s.is_null()).map(js::value_to_string);
        let step = step.unwrap_or_else(|| if ty == "int" { "1".to_string() } else { "0.1".to_string() });
        rsx! {
            SliderInput {
                value,
                min: row.key_def.min().unwrap_or(f64::NAN),
                max: row.key_def.max().unwrap_or(f64::NAN),
                step,
                ty,
                disabled,
                on_change: move |v| update(v),
            }
        }
    } else if ty == "multi-select" {
        rsx! {
            MultiSelectInput { value, options: options.clone().unwrap_or_default(), disabled, on_change: move |v| update(v) }
        }
    } else if ty == "list" {
        rsx! {
            StringListInput { value, disabled, on_change: move |v| update(v) }
        }
    } else if let Some(options) = options.clone() {
        // Two options fit side by side; more read better as a list.
        if options.len() <= 2 {
            rsx! {
                Pills { values: options, current: value, disabled, on_pick: move |v| update(v) }
            }
        } else {
            rsx! {
                SingleSelectDropdown { value, options, disabled, on_change: move |v| update(v) }
            }
        }
    } else {
        let at_focus = value.clone();
        let (lv_focus, lv_value, lv_blur) = (last_valid.clone(), last_valid.clone(), last_valid.clone());
        let (min, max) = (row.key_def.min(), row.key_def.max());
        rsx! {
            TextBox {
                value,
                input_mode: match ty {
                    "int" => "numeric",
                    "float" => "decimal",
                    _ => "text",
                },
                aria_label: row.label.clone(),
                disabled,
                class: ROW_TEXT_CLASS,
                on_focus: move |_| *lv_focus.borrow_mut() = at_focus.clone(),
                on_value: move |v: String| {
                    if disabled {
                        return;
                    }
                    if is_numeric && is_valid_number(&v, ty) {
                        *lv_value.borrow_mut() = v.clone();
                    }
                    update(v);
                },
                on_blur: move |raw: String| {
                    if disabled || !is_numeric {
                        return;
                    }
                    if !is_valid_number(&raw, ty) {
                        let last = lv_blur.borrow().clone();
                        if last != raw {
                            update(last);
                        }
                        return;
                    }
                    // Clamped like the save does, so rounding never pushes
                    // the value back out of range.
                    let clamped = clamp_to_range(&raw, min, max, Some(ty));
                    if clamped != raw {
                        update(clamped);
                    }
                },
            }
        }
    };

    let row_class = if row.section_gated {
        "group flex items-center gap-4 py-3.5 border-b border-slate-100 dark:border-slate-800/50 last:border-0 transition-opacity duration-300 opacity-30"
    } else {
        "group flex items-center gap-4 py-3.5 border-b border-slate-100 dark:border-slate-800/50 last:border-0 transition-opacity duration-300"
    };
    let toggle_class = format!(
        "shrink-0 relative inline-flex h-5 w-9 items-center rounded-full transition-all duration-300 focus:outline-none shadow-inner border border-black/5 dark:border-white/5 active:scale-90 disabled:pointer-events-none{}{}",
        if row.readonly && !row.section_gated { " opacity-40" } else { "" },
        if row.is_present { " bg-[var(--accent-500)]" } else { " bg-slate-300 dark:bg-slate-700 hover:bg-slate-400 dark:hover:bg-slate-600" },
    );
    // An optional key switched off dims its widget; a gated row is dimmed
    // as a whole already; a read-only value stays focusable.
    let fieldset_class = match (disabled && !row.readonly, row.section_gated) {
        (true, false) => "shrink-0 w-44 min-w-0 transition-all duration-300 pointer-events-none select-none opacity-40",
        (true, true) => "shrink-0 w-44 min-w-0 transition-all duration-300 pointer-events-none select-none",
        _ => "shrink-0 w-44 min-w-0 transition-all duration-300",
    };
    let reset_title = row.default_str.as_deref().map(|d| fill(t.configResetDefault, &[("value", d)])).unwrap_or_default();
    let reset_value = row.default_str.clone().unwrap_or_default();
    let open_path = row.key_def.get("openPath").filter(|v| truthy(v)).cloned();

    rsx! {
        div { class: row_class,
            div { class: "flex-1 min-w-0",
                div { class: "flex flex-wrap items-center gap-x-2 gap-y-1",
                    label { class: "text-sm font-bold text-slate-700 dark:text-slate-200", "{row.label}" }
                    TypeBadge { ty, has_options: options.is_some() }
                    if row.readonly {
                        ReadonlyBadge {}
                    }
                    if row.is_optional {
                        span { class: if row.is_present { "text-[9px] font-bold uppercase tracking-widest leading-none px-1.5 py-0.5 rounded-full text-emerald-700 dark:text-emerald-400 bg-emerald-100 dark:bg-emerald-900/30" } else { "text-[9px] font-bold uppercase tracking-widest leading-none px-1.5 py-0.5 rounded-full text-slate-400 dark:text-slate-500 bg-slate-100 dark:bg-slate-800" },
                            if row.is_present { "on" } else { "off" }
                        }
                    }
                }
                if !row.description.is_empty() {
                    p { class: "text-xs text-slate-400 dark:text-slate-500 mt-1 leading-snug", "{row.description}" }
                }
            }

            if row.can_reset {
                button {
                    r#type: "button",
                    title: "{reset_title}",
                    disabled,
                    onclick: move |_| update(reset_value.clone()),
                    class: "shrink-0 w-8 h-8 inline-flex items-center justify-center rounded-lg text-slate-400 dark:text-slate-500 hover:text-slate-700 dark:hover:text-slate-200 hover:bg-slate-100 dark:hover:bg-slate-800 active:scale-90 opacity-0 group-hover:opacity-100 focus-visible:opacity-100 transition-all duration-200",
                    Icon { icon: icons::ROTATE_CCW, class: "w-3.5 h-3.5" }
                }
            }

            if let Some(spec) = open_path {
                fieldset { disabled: row.section_gated, class: "shrink-0 min-w-0",
                    OpenPathButton { mod_filename, spec }
                }
            }

            if row.is_optional {
                button {
                    r#type: "button",
                    onclick: toggle_optional,
                    disabled: toggle_disabled,
                    "aria-pressed": if row.is_present { "true" } else { "false" },
                    title: if row.is_present { t.configOptionalDisable } else { t.configOptionalEnable },
                    class: "{toggle_class}",
                    span { class: if row.is_present { "inline-block h-3 w-3 transform rounded-full bg-white transition duration-300 ease-in-out shadow-[0_2px_4px_rgba(0,0,0,0.2)] translate-x-5" } else { "inline-block h-3 w-3 transform rounded-full bg-white transition duration-300 ease-in-out shadow-[0_2px_4px_rgba(0,0,0,0.2)] translate-x-1" } }
                }
            }

            fieldset { disabled, class: fieldset_class, {widget} }
        }
    }
}
