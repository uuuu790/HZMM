//! The page the webview loads: assets/index.html with its slots filled from
//! the settings (what index.html, the preload's splash set-up and Vite's
//! bundling were), and the `hzmm` protocol that serves the embedded media.

use crate::theme;
use dioxus::desktop::wry::http::{header, Request, Response, StatusCode};
use hzmm_core::js::number_to_string;
use std::borrow::Cow;

const TEMPLATE: &str = include_str!("../assets/index.html");
const SPLASH_CSS: &str = include_str!("../assets/splash.css");
const APP_CSS: &str = include_str!("../assets/app.css");
const SPLASH_JS: &str = include_str!("../assets/splash.js");
const PAGE_JS: &str = include_str!("../assets/hzmm.js");
const SPLASH_CLIP: &[u8] = include_bytes!("../assets/splash-liquid.webm");
/// The app icon (also the tray's in a build without the exe's own).
pub const ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");

/// The protocol's name. wry serves a custom protocol on Windows as
/// `http://<name>.<host>/`, so the page asks for [`ICON_URL`] and the clip.
pub const PROTOCOL: &str = "hzmm";
/// The app icon, for the sidebar logo (the renderer imported assets/icon.png).
pub const ICON_URL: &str = "http://hzmm.localhost/icon.png";

/// What the first frame shows, from the settings.
pub struct Look<'a> {
    pub lang: &'a str,
    pub dark: bool,
    pub theme_id: &'a str,
    pub version: &'a str,
}

/// The splash's loading line in each UI language (preload SPLASH_STATUS).
fn splash_status(lang: &str) -> Option<&'static str> {
    Some(match lang {
        "zh-TW" => "正在載入模組…",
        "en" => "Loading mods…",
        "ja" => "MODを読み込んでいます…",
        "ko" => "모드를 불러오는 중…",
        "ru" => "Загрузка модов…",
        "de" => "Mods werden geladen…",
        "fr" => "Chargement des mods…",
        _ => return None,
    })
}

/// The splash droplets' orange shades (r, g, b, alpha).
const DRIP_SHADES: [(f64, f64, f64, f64); 5] = [
    (255.0, 214.0, 176.0, 1.0),
    (247.0, 119.0, 42.0, 1.0),
    (227.0, 69.0, 42.0, 1.0),
    (201.0, 42.0, 32.0, 1.0),
    (120.0, 20.0, 10.0, 0.35),
];

/// A shade hue-rotated the way CSS hue-rotate() would (Filter Effects
/// matrix, sRGB), so the droplets match the hue-rotated clip without a
/// filter pass of their own.
fn hue_rotated((r, g, b, a): (f64, f64, f64, f64), deg: f64) -> String {
    let (s, c) = (deg * std::f64::consts::PI / 180.0).sin_cos();
    let ch = |v: f64| v.clamp(0.0, 255.0).round() as u8;
    let red = (0.213 + 0.787 * c - 0.213 * s) * r + (0.715 - 0.715 * c - 0.715 * s) * g + (0.072 - 0.072 * c + 0.928 * s) * b;
    let green = (0.213 - 0.213 * c + 0.143 * s) * r + (0.715 + 0.285 * c + 0.140 * s) * g + (0.072 - 0.072 * c - 0.283 * s) * b;
    let blue = (0.213 - 0.213 * c - 0.787 * s) * r + (0.715 - 0.715 * c + 0.715 * s) * g + (0.072 + 0.928 * c + 0.072 * s) * b;
    format!("rgba({},{},{},{})", ch(red), ch(green), ch(blue), number_to_string(a))
}

/// `-12deg`, `30.5deg` → degrees (the preload's pattern check).
fn parse_deg(v: &str) -> Option<f64> {
    let num = v.strip_suffix("deg")?;
    let digits = num.strip_prefix('-').unwrap_or(num);
    let (int, frac) = digits.split_once('.').unwrap_or((digits, ""));
    let ok = !int.is_empty()
        && int.bytes().all(|b| b.is_ascii_digit())
        && (digits.len() == int.len() || (!frac.is_empty() && frac.bytes().all(|b| b.is_ascii_digit())));
    if ok { num.parse().ok() } else { None }
}

/// The splash's custom properties (preload paintSplash): the light backdrop
/// when the app is light, the theme's colours, the droplets hue-rotated like
/// the logo, the loading line in the UI language.
fn splash_vars(look: &Look) -> String {
    let mut vars: Vec<String> = Vec::new();
    if !look.dark {
        vars.push("--s-bg:#f8fafc".into());
        vars.push("--s-muted:#94a3b8".into());
    }
    let theme = theme::get_theme(look.theme_id);
    vars.push(format!("--s-accent:{}", theme.accent_rgb));
    vars.push(format!("--s-from:{}", theme.gradient_from));
    vars.push(format!("--s-to:{}", theme.gradient_to));
    if let Some(deg) = parse_deg(theme.icon_hue_rotate) {
        vars.push(format!("--s-hue:{}", theme.icon_hue_rotate));
        for (i, shade) in DRIP_SHADES.iter().enumerate() {
            vars.push(format!("--drip-{}:{}", i + 1, hue_rotated(*shade, deg)));
        }
    }
    if let Some(status) = splash_status(look.lang) {
        vars.push(format!("--s-status:\"{status}\""));
    }
    format!(":root{{{}}}", vars.join(";"))
}

/// Which splash plays (preload splashLaunch): the full one the first time
/// each version starts, then the short one. The page remembers a full one
/// that played to the end (hzmm.js rememberFullSplash).
fn splash_launch(version: &str) -> String {
    let version = serde_json::to_string(version).unwrap_or_else(|_| "\"\"".into());
    format!(
        "window.hzmmSplashLaunch=(function(version){{var played=null;try{{played=localStorage.getItem('hzmm.splashFull')}}catch(e){{}}\
         return{{mode:version&&played===version?'short':'full',version:version}}}})({version})"
    )
}

/// assets/index.html, ready for the webview.
pub fn index_html(look: &Look) -> String {
    let theme = theme::get_theme(look.theme_id);
    let style: Vec<String> = theme.css_vars().into_iter().map(|(k, v)| format!("{k}:{v}")).collect();
    let html_attrs = format!(
        "{} style=\"{}\"",
        if look.dark { " class=\"dark\"" } else { "" },
        style.join(";")
    );
    let lang = if crate::i18n::is_language(look.lang) { look.lang } else { "zh-TW" };
    let mut out = TEMPLATE.to_string();
    for (slot, value) in [
        ("{{LANG}}", lang.to_string()),
        ("{{HTML_ATTRS}}", html_attrs),
        ("{{SPLASH_VARS}}", splash_vars(look)),
        ("{{SPLASH_CSS}}", SPLASH_CSS.to_string()),
        ("{{APP_CSS}}", APP_CSS.to_string()),
        ("{{SPLASH_LAUNCH}}", splash_launch(look.version)),
        ("{{SPLASH_JS}}", SPLASH_JS.to_string()),
        ("{{PAGE_JS}}", PAGE_JS.to_string()),
    ] {
        out = out.replacen(slot, &value, 1);
    }
    out
}

/// The window colour behind the page before it paints (the splash backdrop).
pub fn background(dark: bool) -> (u8, u8, u8, u8) {
    if dark { (2, 6, 23, 255) } else { (248, 250, 252, 255) }
}

/// `Range: bytes=a-b` → the inclusive byte span of a `total`-byte body;
/// `Err(())` when it cannot be satisfied.
fn byte_range(value: &str, total: usize) -> Option<Result<(usize, usize), ()>> {
    let spec = value.trim().strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None; // several ranges: answer with the whole body
    }
    let (a, b) = spec.split_once('-')?;
    let (a, b) = (a.trim(), b.trim());
    if total == 0 {
        return Some(Err(()));
    }
    let span = if a.is_empty() {
        let suffix: usize = b.parse().ok()?;
        if suffix == 0 {
            return Some(Err(()));
        }
        (total.saturating_sub(suffix), total - 1)
    } else {
        let start: usize = a.parse().ok()?;
        let end = if b.is_empty() { total - 1 } else { b.parse::<usize>().ok()?.min(total - 1) };
        if start > end || start >= total {
            return Some(Err(()));
        }
        (start, end)
    };
    Some(Ok(span))
}

/// The `hzmm` protocol: the splash clip and the icon, with byte ranges for
/// the video element.
pub fn serve(request: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let (body, mime): (&'static [u8], &str) = match request.uri().path() {
        // Hidden test runs do without the clip unless asked: a playing video
        // asks Windows to keep the display on.
        "/splash-liquid.webm" if !crate::shell::try_hidden() || std::env::var_os("HZMM_TRY_CLIP").is_some() => (SPLASH_CLIP, "video/webm"),
        "/icon.png" => (ICON_PNG, "image/png"),
        _ => {
            return Response::builder()
                .status(StatusCode::NOT_FOUND)
                .body(Cow::Borrowed(&b""[..]))
                .unwrap_or_default()
        }
    };
    let total = body.len();
    let range = request
        .headers()
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| byte_range(v, total));
    let response = match range {
        Some(Ok((start, end))) => Response::builder()
            .status(StatusCode::PARTIAL_CONTENT)
            .header(header::CONTENT_TYPE, mime)
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{total}"))
            .header(header::CONTENT_LENGTH, end - start + 1)
            .body(Cow::Borrowed(&body[start..=end])),
        Some(Err(())) => Response::builder()
            .status(StatusCode::RANGE_NOT_SATISFIABLE)
            .header(header::CONTENT_RANGE, format!("bytes */{total}"))
            .body(Cow::Borrowed(&b""[..])),
        None => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime)
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::CONTENT_LENGTH, total)
            .body(Cow::Borrowed(body)),
    };
    response.unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hue_rotation_matches_the_preload() {
        // 0deg leaves the shades as they are.
        assert_eq!(hue_rotated(DRIP_SHADES[1], 0.0), "rgba(247,119,42,1)");
        assert_eq!(hue_rotated(DRIP_SHADES[4], 0.0), "rgba(120,20,10,0.35)");
        // Values the preload's own formula gives in node.
        assert_eq!(hue_rotated(DRIP_SHADES[1], 90.0), "rgba(42,181,34,1)");
        assert_eq!(hue_rotated(DRIP_SHADES[0], -45.0), "rgba(255,204,214,1)");
    }

    #[test]
    fn degrees() {
        assert_eq!(parse_deg("0deg"), Some(0.0));
        assert_eq!(parse_deg("-12.5deg"), Some(-12.5));
        assert_eq!(parse_deg("12.deg"), None);
        assert_eq!(parse_deg("deg"), None);
        assert_eq!(parse_deg("1e3deg"), None);
    }

    #[test]
    fn index_fills_every_slot() {
        let html = index_html(&Look { lang: "en", dark: false, theme_id: "ember", version: "2.0.0" });
        for slot in ["{{LANG}}", "{{HTML_ATTRS}}", "{{SPLASH_VARS}}", "{{SPLASH_CSS}}", "{{APP_CSS}}", "{{SPLASH_LAUNCH}}", "{{SPLASH_JS}}", "{{PAGE_JS}}"] {
            assert!(!html.contains(slot), "{slot} left");
        }
        assert!(html.contains("<html lang=\"en\" style=\"--accent-50:#fff7ed;"));
        assert!(html.contains("--s-bg:#f8fafc"));
        assert!(html.contains("--s-status:\"Loading mods…\""));
        assert!(html.contains("})(\"2.0.0\")"));
        assert!(html.contains("<div id=\"root\"></div>"));
        // Dioxus puts its loader in front of the first closing body tag and its
        // head additions in front of the first closing head tag: one of each,
        // the real ones.
        assert_eq!(html.matches("</body>").count(), 1);
        assert_eq!(html.matches("</head>").count(), 1);
        assert!(html.find("</body>").unwrap() > html.find("<div id=\"root\"></div>").unwrap());
        let dark = index_html(&Look { lang: "xx", dark: true, theme_id: "ember", version: "2.0.0" });
        assert!(dark.contains("<html lang=\"zh-TW\" class=\"dark\" style="));
        // (the splash stylesheet itself names --s-bg in its fallbacks)
        assert!(!dark.contains("--s-bg:#f8fafc"));
    }

    #[test]
    fn ranges() {
        assert_eq!(byte_range("bytes=0-", 10), Some(Ok((0, 9))));
        assert_eq!(byte_range("bytes=2-4", 10), Some(Ok((2, 4))));
        assert_eq!(byte_range("bytes=2-40", 10), Some(Ok((2, 9))));
        assert_eq!(byte_range("bytes=-3", 10), Some(Ok((7, 9))));
        assert_eq!(byte_range("bytes=10-", 10), Some(Err(())));
        assert_eq!(byte_range("bytes=0-1,4-5", 10), None);
        assert_eq!(byte_range("items=0-1", 10), None);
    }

    #[test]
    fn serves_the_clip_in_ranges() {
        let req = Request::builder().uri("http://hzmm.localhost/splash-liquid.webm").header("Range", "bytes=0-99").body(Vec::new()).unwrap();
        let res = serve(req);
        assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(res.body().len(), 100);
        let res = serve(Request::builder().uri("http://hzmm.localhost/icon.png").body(Vec::new()).unwrap());
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.body().len(), ICON_PNG.len());
        let res = serve(Request::builder().uri("http://hzmm.localhost/nope").body(Vec::new()).unwrap());
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }
}
