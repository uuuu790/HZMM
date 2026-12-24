//! config-editor/CommentModeRenderer.jsx: the editor for a mod without a
//! schema, read from the comments around each setting (descriptions,
//! `"value" : desc` choices, "Active when" and Enable* gating).

use super::widgets::{BoolSwitch, Pills, ReadonlyBadge, ReadonlyNote, ReadonlyValue, TextBox, TypeBadge, ROW_TEXT_CLASS};
use super::Editor;
use crate::state::LANG;
use dioxus::prelude::*;
use hzmm_core::ui_logic::config_parser::SchemaType;
use hzmm_core::ui_logic::config_view::{comment_view, CommentItem, CommentRowView};
use hzmm_core::ui_logic::widget_helpers::is_valid_number;
use std::cell::RefCell;
use std::rc::Rc;

#[component]
pub(super) fn CommentModeRenderer() -> Element {
    let editor = use_context::<Editor>();
    let lang = LANG.read().clone();
    let view = {
        let doc = editor.doc.read();
        comment_view(&doc.entries, &doc.file_of, &lang)
    };
    let items = view.items.into_iter().map(|item| match item {
        CommentItem::Section { idx, name } => rsx! {
            div { key: "{idx}", class: "mt-3 mb-1 first:mt-0",
                h4 { class: "text-[10px] font-bold uppercase tracking-widest", style: "color: var(--accent-500);", "{name}" }
                div { class: "h-px mt-1", style: "background-color: rgba(var(--accent-rgb), 0.2);" }
            }
        },
        CommentItem::Row(row) => rsx! {
            CommentRow { key: "{row.idx}", row }
        },
    });
    rsx! {
        div { class: "flex flex-col gap-1",
            // First in the column: a section header after it keeps its
            // top margin, like the schema editor's gap under the note.
            if view.has_readonly {
                ReadonlyNote {}
            }
            {items}
        }
    }
}

#[component]
fn CommentRow(row: CommentRowView) -> Element {
    let editor = use_context::<Editor>();
    // The last valid number typed (or the value at focus).
    let last_valid = use_hook(|| Rc::new(RefCell::new(None::<String>)));
    let (idx, disabled) = (row.idx, row.disabled);
    // A row switched off by its Enable* key / dependency never writes.
    let update = move |v: String| {
        if !disabled {
            editor.update_value(idx, v);
        }
    };
    let is_numeric = matches!(row.value_type, SchemaType::Int | SchemaType::Float);
    let value = row.value.clone();
    let widget = if row.readonly {
        rsx! {
            ReadonlyValue { value, is_quoted: row.is_quoted, label: row.key.clone() }
        }
    } else if row.value_type == SchemaType::Bool {
        let on = value == "true";
        rsx! {
            BoolSwitch { on, label: row.key.clone(), disabled, on_toggle: move |_| update(if on { "false" } else { "true" }.to_string()) }
        }
    } else if let Some(options) = &row.options {
        rsx! {
            Pills { values: options.iter().map(|o| o.value.clone()).collect::<Vec<_>>(), current: value, disabled, on_pick: move |v| update(v) }
        }
    } else {
        let at_focus = value.clone();
        let orig = row.orig_value.clone();
        let (lv_focus, lv_value, lv_blur) = (last_valid.clone(), last_valid.clone(), last_valid.clone());
        rsx! {
            TextBox {
                value,
                input_mode: match row.value_type {
                    SchemaType::Int => "numeric",
                    SchemaType::Float => "decimal",
                    _ => "text",
                },
                aria_label: row.key.clone(),
                disabled,
                class: ROW_TEXT_CLASS,
                on_focus: move |_| *lv_focus.borrow_mut() = Some(at_focus.clone()),
                on_value: move |v: String| {
                    if is_numeric && is_valid_number(&v, "float") {
                        *lv_value.borrow_mut() = Some(v.clone());
                    }
                    update(v);
                },
                on_blur: move |raw: String| {
                    let last = lv_blur.borrow().clone().or_else(|| orig.clone());
                    if let Some(last) = last.filter(|last| is_numeric && !is_valid_number(&raw, "float") && *last != raw) {
                        update(last);
                    }
                },
            }
        }
    };
    rsx! {
        div { class: if disabled { "flex items-center gap-4 py-3.5 border-b border-slate-100 dark:border-slate-800/50 last:border-0 transition-opacity duration-300 opacity-30" } else { "flex items-center gap-4 py-3.5 border-b border-slate-100 dark:border-slate-800/50 last:border-0 transition-opacity duration-300" },
            div { class: "flex-1 min-w-0",
                div { class: "flex flex-wrap items-center gap-x-2 gap-y-1",
                    label { class: "text-sm font-bold text-slate-700 dark:text-slate-200", "{row.key}" }
                    TypeBadge { ty: row.badge, has_options: row.options.is_some() }
                    if row.readonly {
                        ReadonlyBadge {}
                    }
                }
                p { class: "text-xs text-slate-400 dark:text-slate-500 mt-1 leading-snug", "{row.description}" }
            }
            fieldset { disabled, class: if disabled { "shrink-0 w-44 min-w-0 transition-all duration-300 pointer-events-none select-none" } else { "shrink-0 w-44 min-w-0 transition-all duration-300" },
                {widget}
            }
        }
    }
}
