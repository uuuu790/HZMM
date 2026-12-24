//! The native pickers (Electron's dialog.showOpenDialog / showSaveDialog),
//! parented to the main window like the Electron ones.

use crate::bridge::core;
use hzmm_core::main_text::main_text;
use rfd::AsyncFileDialog;

fn texts() -> &'static hzmm_core::main_text::MainText {
    main_text(&hzmm_core::locale::current_locale(core()))
}

fn parented(dialog: AsyncFileDialog) -> AsyncFileDialog {
    let ctx = dioxus::desktop::window();
    dialog.set_parent(&*ctx.window)
}

fn path_string(handle: &rfd::FileHandle) -> String {
    handle.path().to_string_lossy().into_owned()
}

/// A hidden test run's answer in place of the dialog (try_run.rs).
fn test_answer(what: &str) -> Option<Vec<String>> {
    #[cfg(debug_assertions)]
    return crate::try_run::dialog(what);
    #[cfg(not(debug_assertions))]
    {
        let _ = what;
        None
    }
}

/// dialog:select-folder.
pub async fn select_folder() -> Option<String> {
    if let Some(answer) = test_answer("selectFolder") {
        return answer.into_iter().next();
    }
    parented(AsyncFileDialog::new()).pick_folder().await.map(|h| path_string(&h))
}

/// dialog:select-files with the mod-archive filter (what the React build
/// passed when it gave none).
pub async fn select_mod_files() -> Vec<String> {
    if let Some(answer) = test_answer("selectModFiles") {
        return answer;
    }
    let text = texts();
    parented(AsyncFileDialog::new())
        .add_filter(text.mod_files, &["zip", "rar", "7z", "pak"])
        .add_filter(text.all_files, &["*"])
        .pick_files()
        .await
        .map(|files| files.iter().map(path_string).collect())
        .unwrap_or_default()
}

/// One file with the caller's filters.
pub async fn select_file(filters: &[(&str, &[&str])]) -> Option<String> {
    if let Some(answer) = test_answer("selectFile") {
        return answer.into_iter().next();
    }
    let mut dialog = parented(AsyncFileDialog::new());
    for (name, extensions) in filters {
        dialog = dialog.add_filter(*name, extensions);
    }
    dialog.pick_file().await.map(|h| path_string(&h))
}

/// The UE4SS release zip picker (ue4ss:install-from-file's dialog).
pub async fn select_ue4ss_zip() -> Option<String> {
    if let Some(answer) = test_answer("selectUe4ssZip") {
        return answer.into_iter().next();
    }
    let text = texts();
    parented(AsyncFileDialog::new())
        .set_title(text.ue4ss_zip_title)
        .add_filter(text.ue4ss_zip_filter, &["zip"])
        .pick_file()
        .await
        .map(|h| path_string(&h))
}

/// A save dialog that starts in `directory`, with a suggested file name and one
/// filter.
pub async fn save_file(directory: Option<std::path::PathBuf>, default_name: &str, filter_name: &str, extensions: &[&str]) -> Option<String> {
    if let Some(answer) = test_answer("saveFile") {
        return answer.into_iter().next();
    }
    let mut dialog = parented(AsyncFileDialog::new());
    if let Some(dir) = directory {
        dialog = dialog.set_directory(dir);
    }
    dialog
        .set_file_name(default_name)
        .add_filter(filter_name, extensions)
        .save_file()
        .await
        .map(|h| path_string(&h))
}
