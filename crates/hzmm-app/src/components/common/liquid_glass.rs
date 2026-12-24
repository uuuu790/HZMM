//! components/common/LiquidGlass.jsx: a liquid-glass surface. The backdrop
//! is bent at the edges by an SVG displacement map sized to the element
//! (through backdrop-filter, which WebView2's Chromium honours), then lightly
//! blurred and saturated. The glossy rim and the pointer-following highlight
//! are CSS (.lg in the app styles; the page script sets --lg-x / --lg-y).
//!
//! Refraction re-filters the backdrop every frame something behind it moves:
//! keep it for small floating pieces (menus, capsules) and turn it off for
//! large panels whose backdrop is just the blurred light.

use crate::components::use_dom_id;
use dioxus::prelude::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum LgTag {
    #[default]
    Div,
    Button,
    Aside,
}

fn round_px(n: f64) -> u32 {
    n.round().max(1.0) as u32
}

/// Displacement map: red encodes x, green y; 50% grey is "no shift". The two
/// gradients push the backdrop inward along every edge, and a blurred neutral
/// rounded rect keeps the middle optically flat: a thick-glass rim.
fn lens_map(w: u32, h: u32, radius: f64, edge: f64) -> String {
    let inner = (radius - edge).max(0.0);
    let num = hzmm_core::js::number_to_string;
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}">
<defs>
<linearGradient id="x" x1="0" x2="1" y1="0" y2="0"><stop offset="0" stop-color="#f00"/><stop offset="1" stop-color="#000"/></linearGradient>
<linearGradient id="y" x1="0" x2="0" y1="0" y2="1"><stop offset="0" stop-color="#0f0"/><stop offset="1" stop-color="#000"/></linearGradient>
<filter id="b" x="-20%" y="-20%" width="140%" height="140%"><feGaussianBlur stdDeviation="{blur}"/></filter>
</defs>
<rect width="{w}" height="{h}" fill="#000"/>
<rect width="{w}" height="{h}" fill="url(#x)"/>
<rect width="{w}" height="{h}" fill="url(#y)" style="mix-blend-mode:screen"/>
<rect x="{edge}" y="{edge}" width="{iw}" height="{ih}" rx="{inner}" fill="#808000" filter="url(#b)"/>
</svg>"##,
        blur = num(edge / 2.0),
        edge = num(edge),
        iw = num((f64::from(w) - 2.0 * edge).max(1.0)),
        ih = num((f64::from(h) - 2.0 * edge).max(1.0)),
        inner = num(inner),
    );
    format!("data:image/svg+xml,{}", hzmm_core::js::encode_uri_component(&svg))
}

#[component]
pub fn LiquidGlass(
    #[props(default)] tag: LgTag,
    #[props(default)] class: String,
    #[props(default)] style: String,
    #[props(default)] children: Element,
    /// Corner radius the map is drawn for (match the element's).
    #[props(default = 24.0)]
    radius: f64,
    /// Width of the refracting rim, px.
    #[props(default = 14.0)]
    edge: f64,
    /// Displacement scale, px.
    #[props(default = 24.0)]
    strength: f64,
    /// Backdrop blur after refraction, px.
    #[props(default = 6.0)]
    blur: f64,
    #[props(default = true)] refract: bool,
    #[props(default)] onclick: Option<EventHandler<MouseEvent>>,
    #[props(extends = GlobalAttributes, extends = button)] attributes: Vec<Attribute>,
) -> Element {
    let id = use_dom_id();
    let filter_id = format!("lg{id}");
    let mut size = use_signal(|| None::<(u32, u32)>);
    let measured = if refract { size() } else { None };
    let refraction = if measured.is_some() { format!("url(#{filter_id}) ") } else { String::new() };
    let filters = format!("{refraction}blur({}px) saturate(var(--lg-saturate))", hzmm_core::js::number_to_string(blur));
    let separator = if style.trim().is_empty() || style.trim_end().ends_with(';') { "" } else { ";" };
    let style = format!("{style}{separator}backdrop-filter: {filters}; -webkit-backdrop-filter: {filters};");
    let class = format!("lg {class}");
    let onresize = move |e: Event<ResizeData>| {
        if !refract {
            return;
        }
        if let Ok(s) = e.get_border_box_size() {
            let next = Some((round_px(s.width), round_px(s.height)));
            if *size.peek() != next {
                size.set(next);
            }
        }
    };
    let onclick = move |e: MouseEvent| {
        if let Some(handler) = &onclick {
            handler.call(e);
        }
    };
    let defs = measured.map(|(w, h)| {
        let map = lens_map(w, h, radius, edge);
        rsx! {
            svg { class: "lg-defs", "aria-hidden": "true", width: "0", height: "0",
                filter {
                    id: "{filter_id}",
                    x: "0",
                    y: "0",
                    width: "{w}",
                    height: "{h}",
                    "filterUnits": "userSpaceOnUse",
                    "primitiveUnits": "userSpaceOnUse",
                    "color-interpolation-filters": "sRGB",
                    feImage { href: "{map}", x: "0", y: "0", width: "{w}", height: "{h}", "preserveAspectRatio": "none", result: "map" }
                    feDisplacementMap { "in": "SourceGraphic", "in2": "map", scale: "{strength}", "xChannelSelector": "R", "yChannelSelector": "G" }
                }
            }
        }
    });
    match tag {
        LgTag::Div => rsx! {
            div { class, style, onresize, onclick, ..attributes, {defs} {children} }
        },
        LgTag::Button => rsx! {
            button { class, style, onresize, onclick, ..attributes, {defs} {children} }
        },
        LgTag::Aside => rsx! {
            aside { class, style, onresize, onclick, ..attributes, {defs} {children} }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::lens_map;

    #[test]
    fn lens_map_is_an_encoded_svg_of_the_element_size() {
        let map = lens_map(120, 40, 20.0, 8.0);
        assert!(map.starts_with("data:image/svg+xml,%3Csvg%20xmlns"));
        assert!(map.contains("width%3D%22120%22%20height%3D%2240%22"));
        // The flat middle: inset by the rim, corner radius minus the rim.
        assert!(map.contains("x%3D%228%22%20y%3D%228%22%20width%3D%22104%22%20height%3D%2224%22%20rx%3D%2212%22"));
    }
}
