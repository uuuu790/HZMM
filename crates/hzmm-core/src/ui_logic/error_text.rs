//! utils/error-toast.js — errors a player can act on, from their raw text to
//! a plain sentence. The first match wins, so HZMM's own update codes come
//! first: their raw text may also carry an EBUSY that isn't about a mod file.
//!
//! - UPDATE_EXE_NOT_WRITABLE: the program file can't be made writable, the
//!   update never started. UPDATE_COPY_FAILED: the updater couldn't replace
//!   the program file and started the old version again.
//!   UPDATE_RESTORE_FAILED: the swap failed and no version could be put back
//!   at the program file's place; the raw text ends with where the current
//!   version is, which the sentence names. UPDATE_START_FAILED_IN_PLACE: the
//!   new version is at the program file's place but didn't start, and the
//!   current version is beside it, named the same way.
//! - EBUSY (crate::error gives io errors Node's code): a Windows sharing
//!   violation; the game keeps every pak it mounted open while it runs.
//! - ARCHIVE_ONLY_UE4SS: the archive holds UE4SS itself, no mod.
//! - ARCHIVE_NO_MOD: nothing in it HZMM can install (a tool, documents, more
//!   archives).
//! - "UE4SS Mods folder not found": the mod needs UE4SS, which isn't there.
//! - UE4SS_REGISTRY_KEPT_ASIDE: UE4SS repaired, the player's mods.txt /
//!   mods.json entries kept beside it for the next try.
//! - INSTALL_INCOMPLETE: the archive's layout was misread, the old version
//!   is back.
//! - GAME_FOLDER_INVALID: the game folder is not a HumanitZ install (moved,
//!   removed, or accepted wrongly by an earlier version); same sentence as
//!   choosing such a folder.
//! - Nexus's two refusals (mods_download): the key's account has no Premium,
//!   the key is wrong.

use super::jsre::Re;
use std::sync::LazyLock;

pub struct PlainError {
    re: Re,
    /// The sentence's i18n key.
    pub key: &'static str,
    /// The English sentence, for a language without the key.
    pub fallback: &'static str,
    /// Installing UE4SS is the fix: the toast's button goes to the UE4SS
    /// card instead of "Report this problem".
    pub go_to_ue4ss_card: bool,
    /// The sentence names where the current version was left: `{path}` is
    /// the quoted path the raw text ends with, `{name}` the program file's
    /// name it goes back to.
    names_left_aside: bool,
}

/// The first entries of PLAIN_ERRORS: HZMM's own update codes.
const UPDATE_ERRORS: usize = 4;

static PLAIN_ERRORS: LazyLock<[PlainError; 13]> = LazyLock::new(|| {
    let e = |pattern: &str, flags: &str, key: &'static str, fallback: &'static str| PlainError {
        re: Re::new(pattern, flags),
        key,
        fallback,
        go_to_ue4ss_card: false,
        names_left_aside: false,
    };
    [
        e(
            r"\bUPDATE_EXE_NOT_WRITABLE\b",
            "",
            "errorUpdateNotWritable",
            "HZMM can't overwrite its own program file, so the new version wasn't installed. Download the new version yourself and use that file instead.",
        ),
        e(
            r"\bUPDATE_COPY_FAILED\b",
            "",
            "errorUpdateCopyFailed",
            "The new version wasn't installed, so this is still the version you had. Try the update again; if it fails again, download the new version yourself.",
        ),
        PlainError {
            names_left_aside: true,
            ..e(
                r"\bUPDATE_RESTORE_FAILED\b",
                "",
                "errorUpdateRestoreFailed",
                "The update failed, and HZMM couldn't put its program file back in place. Your current version is now {path}. Rename that file to {name} to start HZMM from it again, or download the new version yourself.",
            )
        },
        PlainError {
            names_left_aside: true,
            ..e(
                r"\bUPDATE_START_FAILED_IN_PLACE\b",
                "",
                "errorUpdateStartFailedInPlace",
                "The new version is in place, but HZMM couldn't start it. Close HZMM and open it again. If it won't open, the version you had is now {path}: delete {name}, then rename that file to {name}.",
            )
        },
        e(
            r"\bEBUSY\b|resource busy or locked",
            "i",
            "errorFileInUse",
            "The game or another program is using this mod file. Close the game, then try again.",
        ),
        e(
            r"\bARCHIVE_ONLY_UE4SS\b",
            "",
            "errorArchiveOnlyUe4ss",
            "This file holds UE4SS itself, not a mod. Install or update UE4SS from the UE4SS Engine card on the Home page.",
        ),
        e(
            r"\bARCHIVE_NO_MOD\b",
            "",
            "errorArchiveNoMod",
            "There is no mod in this archive that HZMM can install. If it holds other archives, unpack it and add those instead. Otherwise follow the instructions on its mod page.",
        ),
        PlainError {
            go_to_ue4ss_card: true,
            ..e(
                r"UE4SS Mods folder not found",
                "i",
                "errorUe4ssRequired",
                "This mod needs UE4SS. Install it from the UE4SS Engine card on the Home page first.",
            )
        },
        e(
            r"\bUE4SS_REGISTRY_KEPT_ASIDE\b",
            "",
            "errorUe4ssRegistryKept",
            "UE4SS is in place, but your mods.txt / mods.json entries could not be written back. They are saved beside it as .hzmm-before; click Repair again to bring them back.",
        ),
        e(
            r"\bINSTALL_INCOMPLETE\b",
            "",
            "errorInstallIncomplete",
            "HZMM couldn't tell where this archive's files go, so your previous version was put back. Install it by hand as its mod page describes.",
        ),
        e(r"\bGAME_FOLDER_INVALID\b", "", "pathInvalid", "Selected folder is not a valid HumanitZ game directory"),
        e(r"Premium account required for API downloads", "", "nexusPremiumRequired", "Nexus Premium members only"),
        e(r"Invalid Nexus Mods API key", "", "nexusApiKeyInvalid", "API Key is invalid"),
    ]
});

fn find(list: &'static [PlainError], raw: &str) -> Option<&'static PlainError> {
    list.iter().find(|p| p.re.test(raw))
}

/// The known error a raw message is, if any.
pub fn plain_error(raw: &str) -> Option<&'static PlainError> {
    find(&PLAIN_ERRORS[..], raw)
}

/// The same for HZMM's own update, which only rewords its own update codes:
/// any other error (an EBUSY while hashing the download, say) is not about a
/// mod file and stays as it is.
pub fn plain_update_error(raw: &str) -> Option<&'static PlainError> {
    find(&PLAIN_ERRORS[..UPDATE_ERRORS], raw)
}

/// The path an UPDATE_RESTORE_FAILED or UPDATE_START_FAILED_IN_PLACE message
/// ends with, in quotes (a Windows path holds none).
fn left_aside_path(raw: &str) -> Option<&str> {
    let (_, path) = raw.trim_end().strip_suffix('"')?.rsplit_once('"')?;
    Some(path).filter(|p| !p.is_empty())
}

/// The program file's name a `<exe>.<id>.hzmm-old` file goes back to.
fn program_file_name(left_aside: &str) -> &str {
    let exe = left_aside.rsplitn(3, '.').nth(2).unwrap_or(left_aside);
    exe.rsplit(['\\', '/']).next().unwrap_or(exe)
}

/// `lookup` gives a key's text in the current language; none or empty is
/// the English fallback.
fn sentence(plain: Option<&PlainError>, lookup: impl Fn(&str) -> Option<String>, raw: &str) -> String {
    match plain {
        Some(p) => {
            let text = lookup(p.key).filter(|s| !s.is_empty()).unwrap_or_else(|| p.fallback.to_string());
            if !p.names_left_aside {
                return text;
            }
            match left_aside_path(raw) {
                // {name} is filled before the path goes in, so a path with
                // "{name}" in it stays as it is.
                Some(path) => {
                    let name = program_file_name(path);
                    text.split("{path}").map(|s| s.replace("{name}", name)).collect::<Vec<_>>().join(path)
                }
                None => raw.to_string(),
            }
        }
        None => raw.to_string(),
    }
}

/// friendlyErrorText: the error the way a player should read it.
pub fn friendly_error_text(lookup: impl Fn(&str) -> Option<String>, raw: &str) -> String {
    sentence(plain_error(raw), lookup, raw)
}

/// friendlyUpdateErrorText: the same for HZMM's own update.
pub fn friendly_update_error_text(lookup: impl Fn(&str) -> Option<String>, raw: &str) -> String {
    sentence(plain_update_error(raw), lookup, raw)
}

#[derive(Debug, PartialEq)]
pub enum ErrorToastAction {
    /// "Report this problem": the report keeps the raw error.
    Report { raw: String },
    /// "Install UE4SS": opens the UE4SS card.
    GoToUe4ssCard,
}

/// showErrorToast: a failed install / update toast, `<prefix>: <readable
/// error>`, and its button.
#[derive(Debug, PartialEq)]
pub struct ErrorToast {
    pub message: String,
    pub action: ErrorToastAction,
}

pub fn error_toast(lookup: impl Fn(&str) -> Option<String>, prefix: &str, raw: &str) -> ErrorToast {
    let plain = plain_error(raw);
    let action = if plain.is_some_and(|p| p.go_to_ue4ss_card) {
        ErrorToastAction::GoToUe4ssCard
    } else {
        ErrorToastAction::Report { raw: format!("{prefix}: {raw}") }
    };
    ErrorToast { message: format!("{prefix}: {}", sentence(plain, lookup, raw)), action }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(key: &str) -> Option<String> {
        Some(format!("<{key}>"))
    }

    #[test]
    fn rewords_what_a_player_can_act_on() {
        assert_eq!(friendly_error_text(t, "EBUSY: resource busy or locked, unlink X"), "<errorFileInUse>");
        assert_eq!(friendly_error_text(t, "EBUSY: The process cannot access the file (os error 32)"), "<errorFileInUse>");
        assert_eq!(friendly_error_text(t, "Error: ARCHIVE_ONLY_UE4SS"), "<errorArchiveOnlyUe4ss>");
        assert_eq!(friendly_error_text(t, "ARCHIVE_NO_MOD"), "<errorArchiveNoMod>");
        assert_eq!(friendly_error_text(t, "UE4SS Mods folder not found. Please install UE4SS first."), "<errorUe4ssRequired>");
        assert_eq!(friendly_error_text(t, "Error: GAME_FOLDER_INVALID"), "<pathInvalid>");
        assert_eq!(friendly_error_text(t, "INSTALL_INCOMPLETE: x"), "<errorInstallIncomplete>");
        assert_eq!(friendly_error_text(t, "UE4SS_REGISTRY_KEPT_ASIDE"), "<errorUe4ssRegistryKept>");
        assert_eq!(friendly_error_text(t, "Nexus Mods API: Premium account required for API downloads"), "<nexusPremiumRequired>");
        assert_eq!(friendly_error_text(t, "Invalid Nexus Mods API key"), "<nexusApiKeyInvalid>");
        assert_eq!(friendly_error_text(t, "Download stalled (no data for 60s)"), "Download stalled (no data for 60s)");
        // No text in this language: English.
        let english = plain_error("EBUSY").unwrap().fallback;
        assert!(english.starts_with("The game or another program is using this mod file."));
        assert_eq!(friendly_error_text(|_| None, "EBUSY"), english);
        assert_eq!(friendly_error_text(|_| Some(String::new()), "EBUSY"), english);
    }

    #[test]
    fn update_codes() {
        assert_eq!(friendly_error_text(t, "UPDATE_EXE_NOT_WRITABLE: x"), "<errorUpdateNotWritable>");
        assert_eq!(friendly_error_text(t, "UPDATE_COPY_FAILED"), "<errorUpdateCopyFailed>");
        assert_eq!(friendly_update_error_text(t, "UPDATE_COPY_FAILED"), "<errorUpdateCopyFailed>");
        // An update code wins over an EBUSY in the same message.
        let raw = "UPDATE_EXE_NOT_WRITABLE: Cannot write to current executable: EBUSY: resource busy or locked, access 'C:\\x\\HZMM.exe'";
        assert_eq!(friendly_error_text(t, raw), "<errorUpdateNotWritable>");
        assert_eq!(friendly_update_error_text(t, raw), "<errorUpdateNotWritable>");
        // The update-only reading leaves every other error as it is.
        let busy = "EBUSY: resource busy or locked, open 'C:\\Users\\p\\AppData\\Roaming\\hzmm-manager\\hzmm-update.exe'";
        assert_eq!(friendly_update_error_text(t, busy), busy);
        assert_eq!(friendly_error_text(t, busy), "<errorFileInUse>");
        assert_eq!(friendly_update_error_text(t, "ARCHIVE_ONLY_UE4SS"), "ARCHIVE_ONLY_UE4SS");
    }

    #[test]
    fn a_swap_that_put_nothing_back_says_where_the_current_version_is() {
        let left = "C:\\Games\\HZMM {name}\\HZMM Manager.exe.0123456789abcdef.hzmm-old";
        let raw = format!(
            "UPDATE_RESTORE_FAILED: Could not put the new version in place: EBUSY: The process cannot access the file (os error 32), and the current version could not be put back; it is now \"{left}\""
        );
        let text = |_: &str| Some("Now at {path}: rename it to {name}.".to_string());
        let expected = format!("Now at {left}: rename it to HZMM Manager.exe.");
        assert_eq!(friendly_update_error_text(text, &raw), expected);
        // Not a mod file's EBUSY, wherever it is read.
        assert_eq!(friendly_error_text(text, &raw), expected);
        assert_eq!(error_toast(text, "Update failed", &raw).message, format!("Update failed: {expected}"));
        // No text in this language: English, with the place in it.
        let english = friendly_update_error_text(|_| None, &raw);
        assert!(english.starts_with("The update failed, and HZMM couldn't put its program file back in place."), "{english}");
        assert!(english.contains(&format!("Your current version is now {left}. Rename that file to HZMM Manager.exe ")), "{english}");
        // Without the place, the raw text is all there is to show.
        assert_eq!(friendly_update_error_text(text, "UPDATE_RESTORE_FAILED: x"), "UPDATE_RESTORE_FAILED: x");
    }

    #[test]
    fn a_new_version_left_in_place_says_where_the_current_version_is() {
        let left = "C:\\Games\\HZMM\\HZMM Manager.exe.0123456789abcdef.hzmm-old";
        let raw = format!(
            "UPDATE_START_FAILED_IN_PLACE: Failed to start the new version: EBUSY: The process cannot access the file (os error 32); the new version stays in place, and the current version is now \"{left}\""
        );
        let text = |key: &str| Some(format!("<{key}> {{path}} / {{name}}"));
        let expected = format!("<errorUpdateStartFailedInPlace> {left} / HZMM Manager.exe");
        assert_eq!(friendly_update_error_text(text, &raw), expected);
        assert_eq!(friendly_error_text(text, &raw), expected);
        let english = friendly_update_error_text(|_| None, &raw);
        assert!(english.starts_with("The new version is in place, but HZMM couldn't start it."), "{english}");
        assert!(
            english.ends_with(&format!("the version you had is now {left}: delete HZMM Manager.exe, then rename that file to HZMM Manager.exe.")),
            "{english}"
        );
        // A start that failed and was undone is no such case.
        let undone = "UPDATE_START_FAILED: Failed to start the new version: x";
        assert_eq!(friendly_update_error_text(text, undone), undone);
    }

    #[test]
    fn toasts() {
        let toast = error_toast(t, "Install failed", "EBUSY: resource busy or locked");
        assert_eq!(toast.message, "Install failed: <errorFileInUse>");
        assert_eq!(toast.action, ErrorToastAction::Report { raw: "Install failed: EBUSY: resource busy or locked".into() });
        let toast = error_toast(t, "Install failed", "UE4SS Mods folder not found. Please install UE4SS first.");
        assert_eq!(toast.message, "Install failed: <errorUe4ssRequired>");
        assert_eq!(toast.action, ErrorToastAction::GoToUe4ssCard);
        for raw in ["EBUSY: resource busy or locked, rename X", "ARCHIVE_ONLY_UE4SS", "INSTALL_INCOMPLETE", "Download stalled (no data for 60s)"] {
            assert!(matches!(error_toast(t, "P", raw).action, ErrorToastAction::Report { .. }), "{raw}");
        }
    }
}
