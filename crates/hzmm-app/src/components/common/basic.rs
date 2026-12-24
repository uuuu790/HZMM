//! The small shared pieces: Toggle, GlassCard, AnimatedNumber.

use crate::components::{restart_animation, use_dom_id};
use dioxus::core::Task;
use dioxus::prelude::*;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ToggleSize {
    Sm,
    #[default]
    Md,
}

/// The on/off switch: accent track when on, slate when off, a spring-eased
/// white knob. The knob moves with `translate`, not `transform`, so the
/// toggle-bounce keyframes (transform: scale) play without fighting it.
/// Offsets are measured inside the track's 1px border.
#[component]
pub fn Toggle(
    checked: bool,
    on_change: EventHandler<bool>,
    #[props(default)] size: ToggleSize,
    /// Names the setting for screen readers.
    #[props(default)]
    label: Option<String>,
    #[props(default)] disabled: bool,
    #[props(default)] class: String,
) -> Element {
    let (track, knob, off, on) = match size {
        ToggleSize::Sm => ("w-8 h-4", "h-3 w-3", "1px", "17px"),
        ToggleSize::Md => ("w-11 h-6", "h-[18px] w-[18px]", "2px", "22px"),
    };
    let knob_id = use_dom_id();
    let state = if checked { "" } else { "bg-slate-300 dark:bg-slate-700 hover:bg-slate-400/80 dark:hover:bg-slate-600" };
    let position = if checked { on } else { off };
    rsx! {
        button {
            r#type: "button",
            role: "switch",
            "aria-checked": if checked { "true" } else { "false" },
            "aria-label": label,
            disabled,
            onclick: {
                let knob_id = knob_id.clone();
                move |e: MouseEvent| {
                    e.stop_propagation();
                    restart_animation(&knob_id, "toggle-bounce");
                    on_change.call(!checked);
                }
            },
            class: "relative inline-block shrink-0 rounded-full shadow-inner border border-black/5 dark:border-white/10 transition-colors duration-300 active:scale-90 disabled:opacity-50 disabled:pointer-events-none {track} {state} {class}",
            style: if checked { "background-color: var(--accent-500)" },
            span {
                id: "{knob_id}",
                class: "absolute left-0 top-1/2 rounded-full bg-white shadow-[0_1px_3px_rgba(0,0,0,0.3)] {knob}",
                style: "translate: {position} -50%; transition: translate 450ms cubic-bezier(0.34, 1.56, 0.64, 1);",
            }
        }
    }
}

/// A card of frosted white / slate. The light that follows the pointer is the
/// page script's (it sets --glow-x / --glow-y on `.glass-glow`).
///
/// No backdrop-filter: behind these cards is only the smooth ambient light,
/// so a blur changes nothing visible, and inside the scroller Chromium leaves
/// stale blurred strips along card edges after a wheel scroll.
#[component]
pub fn GlassCard(
    children: Element,
    #[props(default)] class: String,
    #[props(default = true)] is_pill: bool,
    #[props(default)] onclick: Option<EventHandler<MouseEvent>>,
    #[props(default)] style: Option<String>,
) -> Element {
    let shape = if is_pill { "rounded-full" } else { "rounded-[1.5rem] md:rounded-[2.5rem]" };
    let cursor = if onclick.is_some() { "cursor-pointer" } else { "" };
    rsx! {
        div {
            onclick: move |e| {
                if let Some(handler) = &onclick {
                    handler.call(e);
                }
            },
            style,
            class: "glass-glow relative isolate transform-gpu overflow-hidden {shape} bg-white/60 dark:bg-slate-900/60 border border-white/80 dark:border-white/10 shadow-[0_2px_8px_rgba(0,0,0,0.04)] dark:shadow-[0_2px_10px_rgba(0,0,0,0.15)] transition-all duration-500 ease-out outline-none focus:outline-none active:outline-none ring-0 focus:ring-0 [-webkit-tap-highlight-color:transparent] hover:bg-white/80 dark:hover:bg-slate-800/80 hover:border-white/90 dark:hover:border-white/20 {cursor} {class}",
            div { class: "absolute inset-0 rounded-[inherit] bg-gradient-to-br from-white/50 dark:from-white/5 to-transparent opacity-0 transition-opacity duration-700 hover:opacity-100 pointer-events-none" }
            {children}
        }
    }
}

/// A number that counts to its new value (600 ms, ease-out cubic) and pops
/// when it gets there.
#[component]
pub fn AnimatedNumber(value: i64, #[props(default)] class: String) -> Element {
    let mut display = use_signal(|| 0_i64);
    // The last target: the pop plays once the display reaches it.
    let mut target = use_signal(|| 0_i64);
    let mut running = use_signal(|| None::<Task>);
    use_effect(use_reactive!(|value| {
        // From the number on screen, not the previous target: a change in
        // mid-count keeps counting from where it is.
        let start = *display.peek();
        if let Some(task) = running.write().take() {
            task.cancel();
        }
        target.set(value);
        if start == value {
            return;
        }
        let task = spawn(async move {
            let begin = Instant::now();
            loop {
                let progress = (begin.elapsed().as_secs_f64() / 0.6).min(1.0);
                let eased = 1.0 - (1.0 - progress).powi(3);
                display.set((start as f64 + (value - start) as f64 * eased).round() as i64);
                if progress >= 1.0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(16)).await;
            }
        });
        running.set(Some(task));
    }));
    let pop = if display() != target() { "" } else { "count-pop" };
    rsx! {
        span { class: "{class} {pop}", style: "display: inline-block", "{display}" }
    }
}
