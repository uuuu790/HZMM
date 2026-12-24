//! utils/keybind.ts — the keybind format shared by the capture widget and the
//! Lua side of a mod.
//!
//! A keybind is optional modifiers Ctrl / Shift / Alt (always in that order)
//! + the main key's name in UE4SS's Lua `Key` table, joined by '+': "F6",
//! "Ctrl+T", "Ctrl+Shift+F", "Alt+ONE", "NUM_ONE", "UP_ARROW", "OEM_COMMA".
//! A mod passes the main key straight to `Key[name]` and maps the modifiers
//! to ModifierKey.CONTROL / SHIFT / ALT. UE4SS registers no Win/Meta
//! modifier, so Meta is never recorded.
//!
//! UE4SS's Key values are Windows virtual-key (VK) codes, and the VK a key
//! sends depends on the keyboard layout (QWERTZ's printed Z sends VK_Z from
//! the US-Y position). So the main key comes from the event's VK — the key
//! the player presses here is the one UE4SS sees in game; the physical `code`
//! is only a fallback when there is no VK (0, or 229 while an IME composes).

use std::collections::HashMap;
use std::sync::LazyLock;

const DIGIT_NAMES: [&str; 10] = ["ZERO", "ONE", "TWO", "THREE", "FOUR", "FIVE", "SIX", "SEVEN", "EIGHT", "NINE"];

pub const MODIFIERS: [&str; 3] = ["Ctrl", "Shift", "Alt"];

/// An ordered map, like the TS `Map`s (KEY_NAMES follows insertion order).
struct Table<K> {
    order: Vec<(K, String)>,
    map: HashMap<K, String>,
}

impl<K: std::hash::Hash + Eq + Clone> Table<K> {
    fn new() -> Self {
        Table { order: Vec::new(), map: HashMap::new() }
    }

    fn set(&mut self, k: K, v: impl Into<String>) {
        let v = v.into();
        if let Some(slot) = self.order.iter_mut().find(|(key, _)| *key == k) {
            slot.1 = v.clone();
        } else {
            self.order.push((k.clone(), v.clone()));
        }
        self.map.insert(k, v);
    }
}

// KeyboardEvent.code → UE4SS Key name. Only names that exist in UE4SS's Key
// table; any other code (modifiers, media keys, IME keys, …) has no entry.
static CODE_TO_KEY: LazyLock<Table<String>> = LazyLock::new(|| {
    let mut t = Table::new();
    for (code, name) in [
        ("Space", "SPACE"),
        ("Enter", "RETURN"),
        ("NumpadEnter", "RETURN"),
        ("Tab", "TAB"),
        ("Escape", "ESCAPE"),
        ("Backspace", "BACKSPACE"),
        ("Insert", "INS"),
        ("Delete", "DEL"),
        ("Home", "HOME"),
        ("End", "END"),
        ("PageUp", "PAGE_UP"),
        ("PageDown", "PAGE_DOWN"),
        ("ArrowUp", "UP_ARROW"),
        ("ArrowDown", "DOWN_ARROW"),
        ("ArrowLeft", "LEFT_ARROW"),
        ("ArrowRight", "RIGHT_ARROW"),
        ("CapsLock", "CAPS_LOCK"),
        ("NumLock", "NUM_LOCK"),
        ("ScrollLock", "SCROLL_LOCK"),
        ("Pause", "PAUSE"),
        ("PrintScreen", "PRINT_SCREEN"),
        ("ContextMenu", "APPS"),
        ("NumpadMultiply", "MULTIPLY"),
        ("NumpadAdd", "ADD"),
        ("NumpadSubtract", "SUBTRACT"),
        ("NumpadDecimal", "DECIMAL"),
        ("NumpadDivide", "DIVIDE"),
        ("Semicolon", "OEM_ONE"),
        ("Equal", "OEM_PLUS"),
        ("Comma", "OEM_COMMA"),
        ("Minus", "OEM_MINUS"),
        ("Period", "OEM_PERIOD"),
        ("Slash", "OEM_TWO"),
        ("Backquote", "OEM_THREE"),
        ("BracketLeft", "OEM_FOUR"),
        ("Backslash", "OEM_FIVE"),
        ("BracketRight", "OEM_SIX"),
        ("Quote", "OEM_SEVEN"),
        ("IntlBackslash", "OEM_102"),
    ] {
        t.set(code.to_string(), name);
    }
    for letter in 'A'..='Z' {
        t.set(format!("Key{letter}"), letter.to_string());
    }
    for (d, name) in DIGIT_NAMES.iter().enumerate() {
        t.set(format!("Digit{d}"), *name);
        t.set(format!("Numpad{d}"), format!("NUM_{name}"));
    }
    for n in 1..=24 {
        t.set(format!("F{n}"), format!("F{n}"));
    }
    t
});

// Windows VK code → UE4SS Key name. Modifiers (VK_SHIFT / CONTROL / MENU /
// L*/R*, LWIN / RWIN) and any VK without a UE4SS name have no entry. Numpad
// keys with NumLock off send the navigation VKs (VK_HOME, VK_CLEAR, ...) and
// Ctrl+Pause sends VK_CANCEL; those are recorded as sent because that is what
// UE4SS will see too.
static VK_TO_KEY: LazyLock<Table<u32>> = LazyLock::new(|| {
    let mut t = Table::new();
    for (vk, name) in [
        (0x03, "CANCEL"),
        (0x08, "BACKSPACE"),
        (0x09, "TAB"),
        (0x0c, "CLEAR"),
        (0x0d, "RETURN"),
        (0x13, "PAUSE"),
        (0x14, "CAPS_LOCK"),
        (0x1b, "ESCAPE"),
        (0x20, "SPACE"),
        (0x21, "PAGE_UP"),
        (0x22, "PAGE_DOWN"),
        (0x23, "END"),
        (0x24, "HOME"),
        (0x25, "LEFT_ARROW"),
        (0x26, "UP_ARROW"),
        (0x27, "RIGHT_ARROW"),
        (0x28, "DOWN_ARROW"),
        (0x2c, "PRINT_SCREEN"),
        (0x2d, "INS"),
        (0x2e, "DEL"),
        (0x5d, "APPS"),
        (0x6a, "MULTIPLY"),
        (0x6b, "ADD"),
        (0x6c, "SEPARATOR"),
        (0x6d, "SUBTRACT"),
        (0x6e, "DECIMAL"),
        (0x6f, "DIVIDE"),
        (0x90, "NUM_LOCK"),
        (0x91, "SCROLL_LOCK"),
        (0xba, "OEM_ONE"),
        (0xbb, "OEM_PLUS"),
        (0xbc, "OEM_COMMA"),
        (0xbd, "OEM_MINUS"),
        (0xbe, "OEM_PERIOD"),
        (0xbf, "OEM_TWO"),
        (0xc0, "OEM_THREE"),
        (0xdb, "OEM_FOUR"),
        (0xdc, "OEM_FIVE"),
        (0xdd, "OEM_SIX"),
        (0xde, "OEM_SEVEN"),
        (0xdf, "OEM_EIGHT"),
        (0xe2, "OEM_102"),
    ] {
        t.set(vk, name);
    }
    for (i, letter) in ('A'..='Z').enumerate() {
        t.set(0x41 + i as u32, letter.to_string());
    }
    for (d, name) in DIGIT_NAMES.iter().enumerate() {
        t.set(0x30 + d as u32, *name);
        t.set(0x60 + d as u32, format!("NUM_{name}"));
    }
    for n in 1..=24u32 {
        t.set(0x6f + n, format!("F{n}"));
    }
    t
});

/// keyCode values that carry no VK: 0 (unidentified) and 229 (IME composing).
const NO_VK: [u32; 2] = [0, 229];

/// Every main-key name HZMM can emit (a subset of UE4SS's Key table).
pub static KEY_NAMES: LazyLock<Vec<String>> = LazyLock::new(|| {
    let mut names: Vec<String> = Vec::new();
    for v in CODE_TO_KEY.order.iter().map(|(_, v)| v).chain(VK_TO_KEY.order.iter().map(|(_, v)| v)) {
        if !names.contains(v) {
            names.push(v.clone());
        }
    }
    names
});

// Lenient lookups for normalize_keybind only.
static CODE_TO_KEY_LOWER: LazyLock<HashMap<String, String>> =
    LazyLock::new(|| CODE_TO_KEY.order.iter().map(|(code, name)| (code.to_lowercase(), name.clone())).collect());

fn punct_to_key(k: &str) -> Option<&'static str> {
    Some(match k {
        ";" => "OEM_ONE",
        "=" => "OEM_PLUS",
        "," => "OEM_COMMA",
        "-" => "OEM_MINUS",
        "." => "OEM_PERIOD",
        "/" => "OEM_TWO",
        "`" => "OEM_THREE",
        "[" => "OEM_FOUR",
        "\\" => "OEM_FIVE",
        "]" => "OEM_SIX",
        "'" => "OEM_SEVEN",
        _ => return None,
    })
}

/// Some(Some(m)) a modifier, Some(None) Meta / Win (UE4SS can't bind it:
/// dropped), None not a modifier.
fn modifier_alias(p: &str) -> Option<Option<&'static str>> {
    Some(match p {
        "ctrl" | "control" => Some("Ctrl"),
        "shift" => Some("Shift"),
        "alt" => Some("Alt"),
        "meta" => None,
        _ => return None,
    })
}

fn is_key_name(k: &str) -> bool {
    KEY_NAMES.iter().any(|n| n == k)
}

pub fn code_to_ue4ss_key(code: Option<&str>) -> Option<String> {
    code.and_then(|c| CODE_TO_KEY.map.get(c).cloned())
}

pub fn vk_to_ue4ss_key(vk: u32) -> Option<String> {
    VK_TO_KEY.map.get(&vk).cloned()
}

fn join_keybind(mods: &[&str], main_key: &str) -> String {
    let mut parts: Vec<&str> = MODIFIERS.iter().copied().filter(|m| mods.contains(m)).collect();
    parts.push(main_key);
    parts.join("+")
}

/// The keydown fields build_keybind reads.
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyEventLike<'a> {
    /// KeyboardEvent.keyCode (the VK on Windows), when the event has one.
    pub key_code: Option<u32>,
    pub code: Option<&'a str>,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

/// keydown → keybind string, or None when the key has no UE4SS Key
/// equivalent (a lone modifier press included), so the caller keeps
/// recording. The main key follows the layout's VK; `code` is used only
/// when the event carries no VK.
pub fn build_keybind(e: &KeyEventLike) -> Option<String> {
    let main_key = match e.key_code {
        Some(vk) if !NO_VK.contains(&vk) => vk_to_ue4ss_key(vk),
        _ => code_to_ue4ss_key(e.code),
    }?;
    let mut mods = Vec::new();
    if e.ctrl {
        mods.push("Ctrl");
    }
    if e.shift {
        mods.push("Shift");
    }
    if e.alt {
        mods.push("Alt");
    }
    Some(join_keybind(&mods, &main_key))
}

fn resolve_main_key(k: Option<&str>) -> Option<String> {
    let k = k.filter(|k| !k.is_empty())?;
    if is_key_name(k) {
        return Some(k.to_string());
    }
    // Legacy "Numpad1", "ArrowUp", "Enter", "Comma".
    if let Some(by_code) = code_to_ue4ss_key(Some(k)) {
        return Some(by_code);
    }
    // Legacy Digit1 → "1".
    if k.len() == 1 && k.as_bytes()[0].is_ascii_digit() {
        return Some(DIGIT_NAMES[usize::from(k.as_bytes()[0] - b'0')].to_string());
    }
    // "space", "f6", "a".
    let upper = k.to_uppercase();
    if is_key_name(&upper) {
        return Some(upper);
    }
    CODE_TO_KEY_LOWER.get(&k.to_lowercase()).cloned().or_else(|| punct_to_key(k).map(String::from))
}

/// A stored keybind in the current format. HZMM <= 1.6.0 wrote the main key
/// as e.code minus the Key/Digit prefix ("1", "Numpad1", "ArrowUp", "Enter",
/// "Comma") and could add "Meta"; those become "ONE", "NUM_ONE", "UP_ARROW",
/// "RETURN", "OEM_COMMA" with Meta dropped and modifiers re-ordered. A value
/// already in the current format comes back unchanged, and anything that
/// can't be interpreted (empty, unknown key or modifier) is returned as is.
pub fn normalize_keybind(s: &str) -> String {
    let mut parts: Vec<&str> = s.split('+').map(crate::js::trim).collect();
    let Some(main_key) = resolve_main_key(parts.pop()) else { return s.to_string() };
    let mut mods: Vec<&str> = Vec::new();
    for p in parts {
        match modifier_alias(&p.to_lowercase()) {
            None => return s.to_string(),
            Some(Some(m)) => {
                if !mods.contains(&m) {
                    mods.push(m);
                }
            }
            Some(None) => {}
        }
    }
    join_keybind(&mods, &main_key)
}

