//! tests/renderer/keybind.test.js. Rust's types leave out the TS cases for
//! non-string / non-number inputs and for the Meta flag (KeyEventLike has
//! none: Meta is never recorded).

use crate::ui_logic::keybind::*;
use std::sync::LazyLock;

const DIGITS: [&str; 10] = ["ZERO", "ONE", "TWO", "THREE", "FOUR", "FIVE", "SIX", "SEVEN", "EIGHT", "NINE"];

/// Names registered in UE4SS's Lua `Key` table (RE-UE4SS
/// UE4SS/src/Mod/LuaMod.cpp register_input_globals). Everything HZMM emits
/// must be in here.
static UE4SS_KEY_TABLE: LazyLock<Vec<String>> = LazyLock::new(|| {
    let mut t: Vec<String> = [
        "LEFT_MOUSE_BUTTON", "RIGHT_MOUSE_BUTTON", "CANCEL", "MIDDLE_MOUSE_BUTTON", "XBUTTON_ONE", "XBUTTON_TWO",
        "BACKSPACE", "TAB", "CLEAR", "RETURN", "PAUSE", "CAPS_LOCK", "IME_KANA", "IME_HANGUEL", "IME_HANGUL",
        "IME_ON", "IME_JUNJA", "IME_FINAL", "IME_HANJA", "IME_KANJI", "IME_OFF", "ESCAPE", "IME_CONVERT",
        "IME_NONCONVERT", "IME_ACCEPT", "IME_MODECHANGE", "SPACE", "PAGE_UP", "PAGE_DOWN", "END", "HOME",
        "LEFT_ARROW", "UP_ARROW", "RIGHT_ARROW", "DOWN_ARROW", "SELECT", "PRINT", "EXECUTE", "PRINT_SCREEN",
        "INS", "DEL", "HELP", "LEFT_WIN", "RIGHT_WIN", "APPS", "SLEEP",
        "MULTIPLY", "ADD", "SEPARATOR", "SUBTRACT", "DECIMAL", "DIVIDE",
        "NUM_LOCK", "SCROLL_LOCK", "BROWSER_BACK", "BROWSER_FORWARD", "BROWSER_REFRESH", "BROWSER_STOP",
        "BROWSER_SEARCH", "BROWSER_FAVORITES", "BROWSER_HOME", "VOLUME_MUTE", "VOLUME_DOWN", "VOLUME_UP",
        "MEDIA_NEXT_TRACK", "MEDIA_PREV_TRACK", "MEDIA_STOP", "MEDIA_PLAY_PAUSE", "LAUNCH_MAIL",
        "LAUNCH_MEDIA_SELECT", "LAUNCH_APP1", "LAUNCH_APP2", "OEM_ONE", "OEM_PLUS", "OEM_COMMA", "OEM_MINUS",
        "OEM_PERIOD", "OEM_TWO", "OEM_THREE", "OEM_FOUR", "OEM_FIVE", "OEM_SIX", "OEM_SEVEN", "OEM_EIGHT",
        "OEM_102", "IME_PROCESS", "PACKET", "ATTN", "CRSEL", "EXSEL", "EREOF", "PLAY", "ZOOM", "PA1", "OEM_CLEAR",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    t.extend(DIGITS.iter().map(|d| d.to_string()));
    t.extend(DIGITS.iter().map(|d| format!("NUM_{d}")));
    t.extend(('A'..='Z').map(String::from));
    t.extend((1..=24).map(|n| format!("F{n}")));
    t
});

/// KeyboardEvent.code → the keyCode Chromium on Windows reports for that key
/// on the US layout (the Windows VK; NumLock on).
static US_VK: LazyLock<Vec<(String, u32)>> = LazyLock::new(|| {
    let base: &[(&str, u32)] = &[
        ("Space", 0x20), ("Enter", 0x0d), ("NumpadEnter", 0x0d), ("Tab", 0x09), ("Escape", 0x1b), ("Backspace", 0x08),
        ("Insert", 0x2d), ("Delete", 0x2e), ("Home", 0x24), ("End", 0x23), ("PageUp", 0x21), ("PageDown", 0x22),
        ("ArrowUp", 0x26), ("ArrowDown", 0x28), ("ArrowLeft", 0x25), ("ArrowRight", 0x27), ("CapsLock", 0x14),
        ("NumLock", 0x90), ("ScrollLock", 0x91), ("Pause", 0x13), ("PrintScreen", 0x2c), ("ContextMenu", 0x5d),
        ("NumpadMultiply", 0x6a), ("NumpadAdd", 0x6b), ("NumpadSubtract", 0x6d), ("NumpadDecimal", 0x6e), ("NumpadDivide", 0x6f),
        ("Semicolon", 0xba), ("Equal", 0xbb), ("Comma", 0xbc), ("Minus", 0xbd), ("Period", 0xbe), ("Slash", 0xbf), ("Backquote", 0xc0),
        ("BracketLeft", 0xdb), ("Backslash", 0xdc), ("BracketRight", 0xdd), ("Quote", 0xde), ("IntlBackslash", 0xe2),
        ("ControlLeft", 0x11), ("ControlRight", 0x11), ("ShiftLeft", 0x10), ("ShiftRight", 0x10), ("AltLeft", 0x12),
        ("AltRight", 0x12), ("MetaLeft", 0x5b), ("MetaRight", 0x5c),
    ];
    let mut t: Vec<(String, u32)> = base.iter().map(|(c, v)| (c.to_string(), *v)).collect();
    for (i, letter) in ('A'..='Z').enumerate() {
        t.push((format!("Key{letter}"), 0x41 + i as u32));
    }
    for d in 0..10u32 {
        t.push((format!("Digit{d}"), 0x30 + d));
        t.push((format!("Numpad{d}"), 0x60 + d));
    }
    for n in 1..=24u32 {
        t.push((format!("F{n}"), 0x6f + n));
    }
    t
});

fn us_vk(code: &str) -> Option<u32> {
    US_VK.iter().find(|(c, _)| c == code).map(|(_, vk)| *vk)
}

/// A keydown as Chromium delivers it: `code` is the physical (US-QWERTY)
/// position, `key_code` the layout's VK. `mods` holds c / s / a.
fn ev_vk<'a>(code: &'a str, mods: &str, key_code: Option<u32>) -> KeyEventLike<'a> {
    KeyEventLike { key_code, code: Some(code), ctrl: mods.contains('c'), shift: mods.contains('s'), alt: mods.contains('a') }
}

/// The US-layout VK.
fn ev<'a>(code: &'a str, mods: &str) -> KeyEventLike<'a> {
    ev_vk(code, mods, us_vk(code))
}

fn kb(e: KeyEventLike) -> Option<String> {
    build_keybind(&e)
}

fn code_key(code: &str) -> Option<String> {
    code_to_ue4ss_key(Some(code))
}

// --- vk_to_ue4ss_key ------------------------------------------------------------

#[test]
fn vk_letters_digits_numpad_and_function_keys() {
    for (i, letter) in ('A'..='Z').enumerate() {
        assert_eq!(vk_to_ue4ss_key(0x41 + i as u32), Some(letter.to_string()));
    }
    for (d, name) in DIGITS.iter().enumerate() {
        assert_eq!(vk_to_ue4ss_key(0x30 + d as u32).as_deref(), Some(*name));
        assert_eq!(vk_to_ue4ss_key(0x60 + d as u32), Some(format!("NUM_{name}")));
    }
    for n in 1..=24u32 {
        assert_eq!(vk_to_ue4ss_key(0x6f + n), Some(format!("F{n}")));
    }
}

#[test]
fn vk_oem_codes() {
    for (vk, name) in [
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
        assert_eq!(vk_to_ue4ss_key(vk).as_deref(), Some(name), "{vk:#x}");
    }
}

#[test]
fn vk_modifiers_and_unnamed_vks_are_none() {
    for vk in [0, 229, 0x10, 0x11, 0x12, 0x5b, 0x5c, 0xa0, 0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0xb3, 0xff] {
        assert_eq!(vk_to_ue4ss_key(vk), None, "{vk:#x}");
    }
}

// --- code_to_ue4ss_key ------------------------------------------------------------

#[test]
fn code_letters_digits_numpad_and_function_keys() {
    for letter in 'A'..='Z' {
        assert_eq!(code_key(&format!("Key{letter}")), Some(letter.to_string()));
    }
    for (d, name) in DIGITS.iter().enumerate() {
        assert_eq!(code_key(&format!("Digit{d}")).as_deref(), Some(*name));
        assert_eq!(code_key(&format!("Numpad{d}")), Some(format!("NUM_{name}")));
    }
    for n in 1..=24 {
        assert_eq!(code_key(&format!("F{n}")), Some(format!("F{n}")));
    }
}

#[test]
fn code_navigation_editing_lock_and_numpad_operator_keys() {
    for (code, name) in [
        ("ArrowUp", "UP_ARROW"),
        ("ArrowDown", "DOWN_ARROW"),
        ("ArrowLeft", "LEFT_ARROW"),
        ("ArrowRight", "RIGHT_ARROW"),
        ("Enter", "RETURN"),
        ("NumpadEnter", "RETURN"),
        ("Space", "SPACE"),
        ("Tab", "TAB"),
        ("Escape", "ESCAPE"),
        ("Backspace", "BACKSPACE"),
        ("Insert", "INS"),
        ("Delete", "DEL"),
        ("Home", "HOME"),
        ("End", "END"),
        ("PageUp", "PAGE_UP"),
        ("PageDown", "PAGE_DOWN"),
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
    ] {
        assert_eq!(code_key(code).as_deref(), Some(name), "{code}");
    }
}

#[test]
fn code_oem_punctuation_by_us_layout_position() {
    for (code, name) in [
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
        assert_eq!(code_key(code).as_deref(), Some(name), "{code}");
    }
}

#[test]
fn code_modifiers_and_unnamed_keys_are_none() {
    for code in [
        "ControlLeft", "ControlRight", "ShiftLeft", "ShiftRight", "AltLeft", "AltRight", "MetaLeft", "MetaRight", "Fn",
        "NumpadEqual", "NumpadComma", "IntlRo", "Lang1", "Unidentified", "", "constructor", "toString", "A", "a",
    ] {
        assert_eq!(code_key(code), None, "{code:?}");
    }
    assert_eq!(code_to_ue4ss_key(None), None);
}

#[test]
fn only_emits_names_that_exist_in_the_ue4ss_key_table() {
    assert!(KEY_NAMES.len() > 100);
    for name in KEY_NAMES.iter() {
        assert!(UE4SS_KEY_TABLE.contains(name), "{name}");
        // Already upper-case, so the pre-1.7 doc sample `Key[name:upper()]` resolves it too.
        assert_eq!(*name, name.to_uppercase());
    }
}

// --- build_keybind ----------------------------------------------------------------

#[test]
fn the_bare_key_name_without_modifiers() {
    for (code, name) in
        [("F6", "F6"), ("Numpad1", "NUM_ONE"), ("ArrowUp", "UP_ARROW"), ("Comma", "OEM_COMMA"), ("Space", "SPACE"), ("Enter", "RETURN")]
    {
        assert_eq!(kb(ev(code, "")).as_deref(), Some(name));
    }
}

#[test]
fn modifiers_are_ordered_ctrl_shift_alt() {
    assert_eq!(kb(ev("KeyT", "c")).as_deref(), Some("Ctrl+T"));
    assert_eq!(kb(ev("KeyF", "asc")).as_deref(), Some("Ctrl+Shift+Alt+F"));
    assert_eq!(kb(ev("KeyF", "sc")).as_deref(), Some("Ctrl+Shift+F"));
    assert_eq!(kb(ev("Digit1", "a")).as_deref(), Some("Alt+ONE"));
    assert_eq!(kb(ev("Digit1", "sa")).as_deref(), Some("Shift+Alt+ONE"));
    assert_eq!(kb(ev("KeyA", "c")).as_deref(), Some("Ctrl+A"));
}

#[test]
fn lone_modifiers_and_unmappable_keys_are_none() {
    assert_eq!(kb(ev("ControlLeft", "c")), None);
    assert_eq!(kb(ev("ShiftRight", "s")), None);
    assert_eq!(kb(ev("AltRight", "ca")), None); // AltGr
    assert_eq!(kb(ev_vk("AltRight", "ca", Some(0x11))), None); // AltGr's fake Ctrl
    assert_eq!(kb(ev("MetaLeft", "")), None);
    assert_eq!(kb(ev("MetaRight", "")), None);
    assert_eq!(kb(ev_vk("ShiftLeft", "s", Some(0xa0))), None); // VK_LSHIFT
    assert_eq!(kb(ev_vk("NumpadEqual", "", Some(0x92))), None); // VK_OEM_NEC_EQUAL
    assert_eq!(kb(ev_vk("MediaPlayPause", "", Some(0xb3))), None);
    assert_eq!(kb(KeyEventLike::default()), None);
}

#[test]
fn every_us_key_code_emits_the_physical_keys_name() {
    for (code, vk) in US_VK.iter() {
        let Some(name) = code_key(code) else { continue }; // modifiers
        assert_eq!(kb(ev(code, "")), Some(name.clone()), "{code}");
        assert_eq!(vk_to_ue4ss_key(*vk), Some(name), "{code}");
    }
}

#[test]
fn follows_the_layout_vk_qwertz() {
    // Printed Z sits at the US-Y position and sends VK_Z; printed Y sends VK_Y.
    assert_eq!(kb(ev_vk("KeyY", "c", Some(0x5a))).as_deref(), Some("Ctrl+Z"));
    assert_eq!(kb(ev_vk("KeyZ", "", Some(0x59))).as_deref(), Some("Y"));
    // Ü (US [) sends VK_OEM_1, ß (US -) VK_OEM_4, # (US \) VK_OEM_2.
    assert_eq!(kb(ev_vk("BracketLeft", "", Some(0xba))).as_deref(), Some("OEM_ONE"));
    assert_eq!(kb(ev_vk("Minus", "", Some(0xdb))).as_deref(), Some("OEM_FOUR"));
    assert_eq!(kb(ev_vk("Backslash", "", Some(0xbf))).as_deref(), Some("OEM_TWO"));
    // < > | left of Y on ISO boards.
    assert_eq!(kb(ev_vk("IntlBackslash", "", Some(0xe2))).as_deref(), Some("OEM_102"));
}

#[test]
fn follows_the_layout_vk_azerty() {
    assert_eq!(kb(ev_vk("KeyQ", "", Some(0x41))).as_deref(), Some("A"));
    assert_eq!(kb(ev_vk("KeyA", "", Some(0x51))).as_deref(), Some("Q"));
    assert_eq!(kb(ev_vk("KeyZ", "", Some(0x57))).as_deref(), Some("W"));
    assert_eq!(kb(ev_vk("KeyW", "", Some(0x5a))).as_deref(), Some("Z"));
    assert_eq!(kb(ev_vk("Semicolon", "", Some(0x4d))).as_deref(), Some("M"));
    // The & / 1 key on the top row still sends VK_1; ! sends VK_OEM_8.
    assert_eq!(kb(ev_vk("Digit1", "a", Some(0x31))).as_deref(), Some("Alt+ONE"));
    assert_eq!(kb(ev_vk("Slash", "", Some(0xdf))).as_deref(), Some("OEM_EIGHT"));
}

#[test]
fn records_the_navigation_vk_a_numlock_off_numpad_key_sends() {
    assert_eq!(kb(ev_vk("Numpad7", "", Some(0x24))).as_deref(), Some("HOME"));
    assert_eq!(kb(ev_vk("Numpad5", "", Some(0x0c))).as_deref(), Some("CLEAR"));
    assert_eq!(kb(ev_vk("NumpadDecimal", "", Some(0x2e))).as_deref(), Some("DEL"));
}

#[test]
fn falls_back_to_the_code_only_without_a_vk() {
    assert_eq!(kb(ev_vk("KeyY", "c", Some(229))).as_deref(), Some("Ctrl+Y")); // IME composing
    assert_eq!(kb(ev_vk("F6", "", Some(0))).as_deref(), Some("F6"));
    assert_eq!(kb(ev_vk("Comma", "", None)).as_deref(), Some("OEM_COMMA"));
    // A VK with no UE4SS name is not second-guessed from the physical position.
    assert_eq!(kb(ev_vk("Comma", "", Some(0xb3))), None);
}

#[test]
fn output_is_already_normalized() {
    for code in ["KeyQ", "Digit7", "Numpad0", "F12", "Quote", "PageDown"] {
        for mods in ["", "c", "sa", "csa"] {
            let s = kb(ev(code, mods)).unwrap_or_else(|| panic!("{code} {mods}"));
            assert_eq!(normalize_keybind(&s), s);
        }
    }
    for vk in 1..256u32 {
        if let Some(s) = kb(ev_vk("Unidentified", "c", Some(vk))) {
            assert_eq!(normalize_keybind(&s), s, "{vk:#x}");
        }
    }
}

// --- normalize_keybind --------------------------------------------------------------

#[test]
fn valid_strings_are_unchanged() {
    for s in [
        "F6", "Ctrl+T", "Ctrl+Shift+F", "Alt+ONE", "NUM_ONE", "UP_ARROW", "OEM_COMMA", "SPACE", "RETURN", "Ctrl+Shift+Alt+F24",
        "Shift+OEM_102", "A", "Z", "ZERO",
    ] {
        assert_eq!(normalize_keybind(s), s);
    }
}

#[test]
fn hzmm_1_6_main_keys_become_ue4ss_names() {
    for (legacy, name) in [
        ("1", "ONE"),
        ("0", "ZERO"),
        ("9", "NINE"),
        ("Numpad1", "NUM_ONE"),
        ("Numpad0", "NUM_ZERO"),
        ("NumpadEnter", "RETURN"),
        ("NumpadAdd", "ADD"),
        ("NumpadDecimal", "DECIMAL"),
        ("ArrowUp", "UP_ARROW"),
        ("ArrowDown", "DOWN_ARROW"),
        ("ArrowLeft", "LEFT_ARROW"),
        ("ArrowRight", "RIGHT_ARROW"),
        ("Enter", "RETURN"),
        ("Comma", "OEM_COMMA"),
        ("Period", "OEM_PERIOD"),
        ("Semicolon", "OEM_ONE"),
        ("Slash", "OEM_TWO"),
        ("Backquote", "OEM_THREE"),
        ("BracketLeft", "OEM_FOUR"),
        ("Backslash", "OEM_FIVE"),
        ("BracketRight", "OEM_SIX"),
        ("Quote", "OEM_SEVEN"),
        ("Minus", "OEM_MINUS"),
        ("Equal", "OEM_PLUS"),
        ("IntlBackslash", "OEM_102"),
        ("Space", "SPACE"),
        ("Tab", "TAB"),
        ("Escape", "ESCAPE"),
        ("Backspace", "BACKSPACE"),
        ("Insert", "INS"),
        ("Delete", "DEL"),
        ("Home", "HOME"),
        ("End", "END"),
        ("PageUp", "PAGE_UP"),
        ("PageDown", "PAGE_DOWN"),
        ("CapsLock", "CAPS_LOCK"),
        ("NumLock", "NUM_LOCK"),
        ("ScrollLock", "SCROLL_LOCK"),
        ("Pause", "PAUSE"),
        ("PrintScreen", "PRINT_SCREEN"),
        ("ContextMenu", "APPS"),
        ("F6", "F6"),
        ("A", "A"),
    ] {
        assert_eq!(normalize_keybind(legacy), name, "{legacy}");
    }
}

#[test]
fn legacy_combos_drop_meta_and_reorder_modifiers() {
    for (input, out) in [
        ("Alt+1", "Alt+ONE"),
        ("Ctrl+Numpad1", "Ctrl+NUM_ONE"),
        ("Shift+ArrowUp", "Shift+UP_ARROW"),
        ("Ctrl+Shift+Enter", "Ctrl+Shift+RETURN"),
        ("Meta+Comma", "OEM_COMMA"),
        ("Ctrl+Meta+A", "Ctrl+A"),
        ("Ctrl+Shift+Alt+Meta+F6", "Ctrl+Shift+Alt+F6"),
        ("Shift+Ctrl+F", "Ctrl+Shift+F"),
        ("Alt+Shift+Ctrl+Digit2", "Ctrl+Shift+Alt+TWO"),
        ("Ctrl+Ctrl+F", "Ctrl+F"),
    ] {
        assert_eq!(normalize_keybind(input), out, "{input}");
    }
}

#[test]
fn the_old_doc_example_and_hand_written_variants() {
    for (input, out) in [
        ("Meta+,", "OEM_COMMA"),
        ("Ctrl+.", "Ctrl+OEM_PERIOD"),
        ("ctrl+shift+f", "Ctrl+Shift+F"),
        ("CONTROL+space", "Ctrl+SPACE"),
        ("f6", "F6"),
        ("arrowup", "UP_ARROW"),
        (" Ctrl + T ", "Ctrl+T"),
    ] {
        assert_eq!(normalize_keybind(input), out, "{input:?}");
    }
}

#[test]
fn uninterpretable_input_is_returned_unchanged() {
    for s in [
        "", " ", "Ctrl+", "+", "Ctrl++", "Ctrl", "Shift", "Meta", "Hyper+F", "Key.F6", "BOGUS", "Ctrl+Bogus", "NumpadEqual", "F25",
        "BROWSER_BACK", "constructor", "Ctrl+toString", "¥",
    ] {
        assert_eq!(normalize_keybind(s), s, "{s:?}");
    }
}

#[test]
fn normalize_is_idempotent() {
    let inputs = ["Alt+1", "Meta+Comma", "Shift+Ctrl+Numpad5", "ArrowLeft", "Ctrl+Shift+F", "Meta+,", "ctrl+enter", "Key.F6", "", "BOGUS"]
        .iter()
        .map(|s| s.to_string())
        .chain(KEY_NAMES.iter().cloned());
    for s in inputs {
        let once = normalize_keybind(&s);
        assert_eq!(normalize_keybind(&once), once, "{s:?}");
    }
}

#[test]
fn every_main_key_round_trips_with_every_modifier_combination() {
    let combos: [&[&str]; 8] =
        [&[], &["Ctrl"], &["Shift"], &["Alt"], &["Ctrl", "Shift"], &["Ctrl", "Alt"], &["Shift", "Alt"], &MODIFIERS];
    for name in KEY_NAMES.iter() {
        for mods in combos {
            let mut parts: Vec<&str> = mods.to_vec();
            parts.push(name);
            let s = parts.join("+");
            assert_eq!(normalize_keybind(&s), s);
        }
    }
}
