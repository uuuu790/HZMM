//! utils/config-search.ts — search / filter for the schema-driven config
//! editor. A key's haystack is all its readable surface (key name, section
//! id, section label, key label, key description); every space-separated term
//! must appear in it (AND), so "AK47 damage" finds BP_AK47Rifle.Damage when
//! the weapon is in the section id and the attribute in the key label.

use super::config_parser::{build_section_key_index, resolve_entry_idx, ConfigSchema, Entry, KeyDef, SectionKeyIndex};
use crate::js;
use serde_json::Value;

/// resolve_i18n for schema text that is shown or searched, always a string:
/// hzmm.config.json is untrusted, and `{"en": 5}` must not reach the page as
/// a number. A string as is; else the `lang` text, the `en` text, or the
/// first non-empty string value.
pub fn schema_text(obj: Option<&Value>, lang: &str) -> String {
    let str_of = |v: Option<&Value>| v.and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
    match obj {
        Some(Value::String(s)) => s.clone(),
        Some(o @ (Value::Object(_) | Value::Array(_))) => {
            let by_key = |k: &str| match o {
                Value::Object(m) => m.get(k),
                Value::Array(a) => js::array_index(k).and_then(|i| a.get(i as usize)),
                _ => None,
            };
            str_of(by_key(lang))
                .or_else(|| str_of(by_key("en")))
                .or_else(|| js::object_entries(o).into_iter().find_map(|(_, v)| str_of(Some(v))))
                .unwrap_or_default()
        }
        _ => String::new(),
    }
}

/// buildKeyMatcher: an empty or blank query accepts everything.
pub struct KeyMatcher {
    terms: Vec<String>,
    lang: String,
}

impl KeyMatcher {
    pub fn new(query: &str, lang: &str) -> KeyMatcher {
        let lower = query.to_lowercase();
        let terms = js::trim(&lower).split(js::is_js_whitespace).filter(|t| !t.is_empty()).map(str::to_string).collect();
        KeyMatcher { terms, lang: lang.to_string() }
    }

    pub fn matches(&self, key_name: &str, key_def: &KeyDef, section_id: &str, section_label: &str) -> bool {
        if self.terms.is_empty() {
            return true;
        }
        let label = schema_text(key_def.get("label"), &self.lang);
        let description = schema_text(key_def.get("description"), &self.lang);
        let parts: [&str; 5] = [key_name, section_id, section_label, &label, &description];
        let haystack = parts.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(" ").to_lowercase();
        self.terms.iter().all(|t| haystack.contains(t.as_str()))
    }
}

/// renderableKeys: the schema keys the editor draws a row for, a key in the
/// file or an optional one (its switch off). A required key the file lacks
/// gets no row, so search doesn't count it either.
pub struct RenderableKeys {
    index: SectionKeyIndex,
}

impl RenderableKeys {
    pub fn new(entries: &[Entry]) -> RenderableKeys {
        RenderableKeys { index: build_section_key_index(entries) }
    }

    pub fn contains(&self, section_id: &str, key_name: &str, key_def: &KeyDef) -> bool {
        key_def.optional() || resolve_entry_idx(&self.index, section_id, key_name).is_some()
    }
}

/// How many keys pass the matcher, of how many: the "N / total" hint next to
/// the search box. Keys without a row (`renderable`) count in neither.
pub fn count_schema_matches(
    schema: Option<&ConfigSchema>,
    matcher: &KeyMatcher,
    lang: &str,
    renderable: Option<&RenderableKeys>,
) -> (usize, usize) {
    let Some(schema) = schema else { return (0, 0) };
    let (mut matched, mut total) = (0, 0);
    for (section_id, section) in &schema.sections {
        let section_label = schema_text(section.fields.get("label"), lang);
        for (key_name, key_def) in &section.keys {
            if renderable.is_some_and(|r| !r.contains(section_id, key_name, key_def)) {
                continue;
            }
            total += 1;
            if matcher.matches(key_name, key_def, section_id, &section_label) {
                matched += 1;
            }
        }
    }
    (matched, total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_logic::config_parser::normalize_schema;
    use serde_json::json;

    fn schema() -> ConfigSchema {
        normalize_schema(&json!({
            "sections": {
                "Combat": {
                    "label": { "en": "Combat", "zh-TW": "戰鬥" },
                    "keys": {
                        "Damage": {
                            "type": "float",
                            "label": { "en": "Damage Multiplier", "zh-TW": "傷害倍率" },
                            "description": { "en": "Multiplier applied to weapon damage" },
                        },
                        "BP_AK47Rifle": { "type": "float", "label": { "en": "AK-47 Rifle Damage" } },
                    },
                },
                "Audio": {
                    "label": { "en": "Audio", "zh-TW": "音效" },
                    "keys": {
                        "Volume": { "type": "float", "label": { "en": "Master Volume" }, "description": { "en": "Overall audio level" } },
                    },
                },
            },
        }))
        .unwrap()
    }

    fn hit(query: &str, lang: &str, section: &str, key: &str, section_label: &str) -> bool {
        let s = schema();
        KeyMatcher::new(query, lang).matches(key, &s.sections[section].keys[key], section, section_label)
    }

    #[test]
    fn matcher() {
        assert!(hit("", "en", "Combat", "Damage", "Combat"));
        assert!(hit("   ", "en", "Combat", "Damage", "Combat"));
        assert!(hit("multiplier", "en", "Combat", "Damage", "Combat"));
        assert!(!hit("multiplier", "en", "Audio", "Volume", "Audio"));
        assert!(hit("weapon", "en", "Combat", "Damage", "Combat"));
        assert!(hit("audio", "en", "Audio", "Volume", "Audio"));
        assert!(!hit("audio", "en", "Combat", "Damage", "Combat"));
        assert!(hit("AK47", "en", "Combat", "BP_AK47Rifle", "Combat"));
        assert!(hit("AK47 damage", "en", "Combat", "BP_AK47Rifle", "Combat"));
        assert!(!hit("AK47 damage", "en", "Audio", "Volume", "Audio"));
        assert!(hit("VOLUME", "en", "Audio", "Volume", "Audio"));
        assert!(hit("傷害", "zh-TW", "Combat", "Damage", "戰鬥"));
    }

    #[test]
    fn counts() {
        let s = schema();
        assert_eq!(count_schema_matches(Some(&s), &KeyMatcher::new("", "en"), "en", None), (3, 3));
        assert_eq!(count_schema_matches(Some(&s), &KeyMatcher::new("volume", "en"), "en", None), (1, 3));
        assert_eq!(count_schema_matches(None, &KeyMatcher::new("", "en"), "en", None), (0, 0));
        let empty = normalize_schema(&json!({})).unwrap();
        assert_eq!(count_schema_matches(Some(&empty), &KeyMatcher::new("", "en"), "en", None), (0, 0));
        let no_keys = normalize_schema(&json!({ "sections": { "Foo": { "label": { "en": "Foo" } } } })).unwrap();
        assert_eq!(count_schema_matches(Some(&no_keys), &KeyMatcher::new("", "en"), "en", None), (0, 0));
    }

    #[test]
    fn renderable_keys_leave_out_required_keys_the_file_lacks() {
        let entries = crate::ui_logic::config_parser::parse_config_file(
            "return {\n  Damage = 1,\n}",
            crate::ui_logic::config_parser::ParseOptions::default(),
        );
        let mut s = schema();
        s.sections.get_mut("Audio").unwrap().keys.get_mut("Volume").unwrap().0.insert("optional".into(), json!(true));
        let r = RenderableKeys::new(&entries);
        // Damage (in the file) and the optional Volume; not BP_AK47Rifle.
        assert_eq!(count_schema_matches(Some(&s), &KeyMatcher::new("", "en"), "en", Some(&r)), (2, 2));
    }

    #[test]
    fn schema_text_is_always_a_string() {
        assert_eq!(schema_text(Some(&json!("x")), "en"), "x");
        assert_eq!(schema_text(Some(&json!({ "en": 5, "de": "fünf" })), "en"), "fünf");
        assert_eq!(schema_text(Some(&json!({ "zh-TW": "", "en": "E" })), "zh-TW"), "E");
        assert_eq!(schema_text(Some(&json!({ "en": {} })), "en"), "");
        assert_eq!(schema_text(Some(&json!(["", "a"])), "en"), "a");
        assert_eq!(schema_text(Some(&json!(5)), "en"), "");
        assert_eq!(schema_text(None, "en"), "");
    }
}
