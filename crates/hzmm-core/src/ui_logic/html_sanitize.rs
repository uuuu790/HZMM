//! DOMPurify for the HTML the app shows from mod authors: Nexus descriptions
//! (bbcode.rs, `PURIFY_CONFIG` there) and README files
//! (utils/sanitize-readme.ts: marked → DOMPurify).
//!
//! ammonia (html5ever) with an allow-list close to DOMPurify's defaults, minus
//! what the window has no use for and could be misused in it: form controls,
//! media, embedded documents and SVG, `id` / `name` / `class` (they would land
//! in the app's own page), `data-*` (Dioxus finds what was clicked by its
//! `data-dioxus-id`: one in a description would press a button elsewhere in
//! the app), and attributes holding a URL that ammonia does not
//! check (`background`, `cite`, `srcset`). URLs: the schemes DOMPurify allows
//! (`javascript:` / `data:` never), relative ones passed through as DOMPurify
//! does. The page that shows the HTML must keep links from navigating the
//! app's own window and keep `position: fixed` styles inside their box.

use std::collections::HashSet;
use std::sync::LazyLock;

const TAGS: &[&str] = &[
    "a", "abbr", "acronym", "address", "area", "article", "aside", "b", "bdi", "bdo", "big", "blink", "blockquote", "br",
    "caption", "center", "cite", "code", "col", "colgroup", "data", "dd", "del", "details", "dfn", "dir", "div", "dl",
    "dt", "em", "fieldset", "figcaption", "figure", "font", "footer", "h1", "h2", "h3", "h4", "h5", "h6", "header",
    "hgroup", "hr", "i", "img", "ins", "kbd", "legend", "li", "main", "map", "mark", "marquee", "menu", "meter", "nav",
    "nobr", "ol", "p", "picture", "pre", "progress", "q", "rp", "rt", "ruby", "s", "samp", "section", "small", "spacer",
    "span", "strike", "strong", "sub", "summary", "sup", "table", "tbody", "td", "tfoot", "th", "thead", "time", "tr",
    "tt", "u", "ul", "var", "wbr",
];

/// Removed with everything inside them (DOMPurify's FORBID_CONTENTS that the
/// allow-list leaves out, plus the forbidden script / style).
const DROP_WITH_CONTENT: &[&str] = &[
    "script", "style", "iframe", "noscript", "noembed", "noframes", "template", "xmp", "plaintext", "title", "head",
    "svg", "math", "object", "embed",
];

const ATTRIBUTES: &[&str] = &[
    "align", "alt", "bgcolor", "border", "cellpadding", "cellspacing", "clear", "color", "cols", "colspan", "coords",
    "datetime", "dir", "face", "headers", "height", "hidden", "high", "href", "hreflang", "lang", "low", "max", "min",
    "noshade", "nowrap", "open", "optimum", "rel", "reversed", "role", "rows", "rowspan", "scope", "shape", "size",
    "span", "src", "start", "style", "summary", "title", "type", "usemap", "valign", "value", "width",
];

/// DOMPurify's ALLOWED_URI_REGEXP schemes.
const URL_SCHEMES: &[&str] = &["http", "https", "ftp", "ftps", "mailto", "tel", "callto", "sms", "cid", "xmpp", "matrix"];

fn builder(extra_attributes: &[&'static str]) -> ammonia::Builder<'static> {
    let mut b = ammonia::Builder::empty();
    b.tags(TAGS.iter().copied().collect())
        .clean_content_tags(DROP_WITH_CONTENT.iter().copied().collect())
        .generic_attributes(ATTRIBUTES.iter().chain(extra_attributes).copied().collect())
        .generic_attribute_prefixes(HashSet::from(["aria-"]))
        .url_schemes(URL_SCHEMES.iter().copied().collect())
        .url_relative(ammonia::UrlRelative::PassThrough)
        .link_rel(None)
        .strip_comments(true);
    b
}

// bbcode.ts PURIFY_CONFIG: ADD_ATTR target (links open outside), loading.
static DESCRIPTION: LazyLock<ammonia::Builder<'static>> = LazyLock::new(|| builder(&["target", "loading"]));
// sanitize-readme.ts PURIFY_CONFIG: the defaults.
static README: LazyLock<ammonia::Builder<'static>> = LazyLock::new(|| builder(&[]));

/// A Nexus description's HTML (after the BBCode pass).
pub fn description(html: &str) -> String {
    DESCRIPTION.clean(html).to_string()
}

/// A README's HTML.
pub fn readme(html: &str) -> String {
    README.clean(html).to_string()
}

/// utils/sanitize-readme.ts sanitizeReadme: markdown (GitHub flavor, a line
/// break is a `<br>` like marked's `breaks: true`) → safe HTML. Raw HTML in
/// the markdown passes to the sanitizer, as marked passed it.
pub fn sanitize_readme(markdown: &str) -> String {
    if markdown.is_empty() {
        return String::new();
    }
    let mut options = comrak::Options::default();
    options.extension.strikethrough = true;
    options.extension.table = true;
    options.extension.autolink = true;
    options.extension.tasklist = true;
    options.render.hardbreaks = true;
    options.render.r#unsafe = true;
    readme(&comrak::markdown_to_html(markdown, &options))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_layout_html_and_drops_code() {
        let out = description("<div style=\"text-align:center\" onclick=\"x()\"><a href=\"https://a.b/c\" target=\"_blank\" rel=\"noopener\">l</a></div>");
        assert_eq!(out, "<div style=\"text-align:center\"><a href=\"https://a.b/c\" target=\"_blank\" rel=\"noopener\">l</a></div>");
        assert_eq!(description("a<script>alert(1)</script>b<iframe src=\"x\">c</iframe>d"), "abd");
        assert_eq!(description("<a href=\"javascript:alert(1)\">x</a>"), "<a>x</a>");
        assert_eq!(description("<img src=\"data:image/png;base64,AAAA\" onerror=\"x\">"), "<img>");
        // Unknown tags go, their text stays.
        assert_eq!(description("<button class=\"fixed\" id=\"app\">ok</button>"), "ok");
    }

    #[test]
    fn nothing_the_apps_own_page_looks_for_gets_in() {
        let html = "<div data-dioxus-id=\"3\" data-hide-broken=\"true\" aria-label=\"a\">x</div>";
        assert_eq!(description(html), "<div aria-label=\"a\">x</div>");
        assert_eq!(sanitize_readme(html).trim(), "<div aria-label=\"a\">x</div>");
    }

    #[test]
    fn readme_attributes_are_the_defaults() {
        assert_eq!(readme("<a href=\"https://a.b\" target=\"_blank\">x</a>"), "<a href=\"https://a.b\">x</a>");
        assert_eq!(readme("<img src=\"i.png\" loading=\"lazy\">"), "<img src=\"i.png\">");
    }

    #[test]
    fn readme_markdown() {
        let out = sanitize_readme("# Title\nline one\nline two\n\n- [x] done\n\nhttps://example.com and ~~old~~\n\n<script>alert(1)</script>");
        assert!(out.contains("<h1>Title</h1>"), "{out}");
        assert!(out.contains("line one<br>"), "{out}");
        assert!(out.contains("<a href=\"https://example.com\">https://example.com</a>"), "{out}");
        assert!(out.contains("<del>old</del>"), "{out}");
        assert!(!out.contains("<input"), "{out}");
        assert!(!out.contains("alert"), "{out}");
        assert_eq!(sanitize_readme(""), "");
    }
}
