//! lucide-react's icon component: a 24×24 stroked SVG, sized by its classes
//! (`w-4 h-4`), coloured by `currentColor`.

use crate::icons::IconData;
use dioxus::prelude::*;

#[component]
pub fn Icon(
    icon: IconData,
    #[props(default)] class: String,
    #[props(default)] style: Option<String>,
    #[props(default = 2.0)] stroke_width: f64,
    #[props(default)] aria_hidden: bool,
) -> Element {
    let class = if class.trim().is_empty() { format!("lucide {}", icon.class) } else { format!("lucide {} {}", icon.class, class.trim()) };
    rsx! {
        svg {
            xmlns: "http://www.w3.org/2000/svg",
            width: "24",
            height: "24",
            view_box: "0 0 24 24",
            fill: "none",
            stroke: "currentColor",
            stroke_width: "{stroke_width}",
            stroke_linecap: "round",
            stroke_linejoin: "round",
            class: "{class}",
            style,
            "aria-hidden": if aria_hidden { "true" },
            dangerous_inner_html: icon.body,
        }
    }
}
