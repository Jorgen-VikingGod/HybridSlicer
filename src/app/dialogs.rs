//! File dialogs that never block the window (craft-dialogs). A command asks
//! for a file and returns; the dialog shows at the end of the frame, and what
//! the person picked comes back on a later frame, where [`Pick`] says what to
//! do with it. A blocking dialog runs the system's own event loop inside the
//! window's, which crashes on macOS when a file is dragged over the window.

use super::{App, ToastKind};
use craft_dialogs::Answer;
use std::path::PathBuf;

/// What a file dialog was opened for.
pub enum Pick {
    AddModels,
    SaveGcode,
    SaveResin(crate::resin::export::ResinFormat),
    SaveStl { only_selection: bool },
    SaveProject,
    OpenProject,
    ImportProfiles,
    /// One of the person's own support strengths, by name.
    SaveStrength(String),
    ImportStrength,
    LibraryFolder,
    AddSvg,
    InstallPlugin,
    /// A file in a plugin's format, by the plugin's id.
    SavePluginFile(String),
}

/// The files a dialog's answer names. A Save dialog answers with the one name the person typed
/// (`Answer::Saved`), an Open dialog with the files chosen; anything else picks nothing.
fn picked_paths(answer: Answer) -> Option<Vec<PathBuf>> {
    match answer {
        Answer::Paths(paths) if !paths.is_empty() => Some(paths),
        Answer::Saved { path, .. } => Some(vec![path]),
        _ => None,
    }
}

/// `path` with the file type's extension added when the person typed a name without one, so
/// "benchy" is saved as "benchy.gcode" and the printer still finds it.
fn with_extension(path: PathBuf, ext: &str) -> PathBuf {
    match path.extension() {
        Some(e) if e.eq_ignore_ascii_case(ext) => path,
        _ => {
            let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
            name.push(format!(".{ext}"));
            path.with_file_name(name)
        }
    }
}

/// A model's name made safe as a file name everywhere: Windows refuses `< > : " / \ | ? *`
/// in a name, so a model called "part: v2" would leave the Save dialog with nothing to save.
pub fn file_stem(name: &str) -> String {
    let clean: String = name.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '-' } else { c }).collect();
    let clean = clean.trim().trim_end_matches('.').to_string();
    if clean.is_empty() { "print".into() } else { clean }
}

impl App {
    /// Act on the dialogs that were answered since the last frame.
    pub(super) fn take_dialog_answers(&mut self, ctx: &egui::Context) {
        for (then, answer) in self.dialogs.take_answers() {
            match answer {
                Answer::Unavailable(why) => {
                    let text = format!("{} {why}", crate::i18n::tr("The file dialog couldn't be shown."));
                    self.toast(ctx, ToastKind::Bad, text);
                }
                answer => {
                    if let Some(paths) = picked_paths(answer) {
                        self.picked(ctx, then, paths);
                    }
                }
            }
        }
    }

    fn picked(&mut self, ctx: &egui::Context, then: Pick, paths: Vec<PathBuf>) {
        let Some(path) = paths.first().cloned() else { return };
        match then {
            Pick::AddModels => self.import_files(paths),
            Pick::ImportProfiles => self.import_profiles_from(ctx, &paths),
            Pick::SaveStrength(name) => self.export_strength_to(ctx, &name, &with_extension(path, "json")),
            Pick::ImportStrength => self.import_strength_from(ctx, &path),
            Pick::LibraryFolder => self.library_folder_from(ctx, &path),
            Pick::InstallPlugin => self.install_plugins_from(ctx, &paths),
            Pick::SaveGcode => {
                // A name ending in a plugin's format saves in that format.
                match crate::plugins::hooks::export::for_path(&self.plugins.plugins, &path, false) {
                    Some(p) => {
                        let id = p.id().to_owned();
                        self.export_plugin_to(ctx, &id, path)
                    }
                    None => {
                        let ext = if self.fdm_printer.binary_gcode { "bgcode" } else { "gcode" };
                        self.export_gcode_to(ctx, with_extension(path, ext))
                    }
                }
            }
            Pick::SavePluginFile(id) => {
                let ext = self.plugins.get(&id).and_then(|p| p.manifest.extensions.first().cloned()).unwrap_or_default();
                self.export_plugin_to(ctx, &id, with_extension(path, &ext))
            }
            Pick::SaveResin(format) => {
                let ext = format.extension_for(&self.resin_printer);
                self.export_resin_to(ctx, format, with_extension(path, ext))
            }
            Pick::SaveStl { only_selection } => self.export_stl_to(ctx, only_selection, with_extension(path, "stl")),
            Pick::SaveProject => self.save_project_to(ctx, with_extension(path, crate::project::EXTENSION)),
            Pick::OpenProject => self.load_project_from(ctx, path),
            Pick::AddSvg => self.add_svg_from(path),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_save_dialog_answer_is_a_file_to_save() {
        // Since 0.22 a Save dialog answers `Saved`, which was dropped, so nothing was saved (#131).
        let p = PathBuf::from("/prints/benchy.gcode");
        assert_eq!(picked_paths(Answer::Saved { path: p.clone(), filter: None }), Some(vec![p.clone()]));
        assert_eq!(picked_paths(Answer::Saved { path: p.clone(), filter: Some(0) }), Some(vec![p.clone()]));
        assert_eq!(picked_paths(Answer::Paths(vec![p.clone()])), Some(vec![p]));
        assert_eq!(picked_paths(Answer::Paths(vec![])), None);
        assert_eq!(picked_paths(Answer::Cancelled), None);
    }

    #[test]
    fn a_typed_name_gets_the_file_type() {
        assert_eq!(with_extension("/p/benchy".into(), "gcode"), PathBuf::from("/p/benchy.gcode"));
        assert_eq!(with_extension("/p/benchy.gcode".into(), "gcode"), PathBuf::from("/p/benchy.gcode"));
        assert_eq!(with_extension("/p/benchy.GCODE".into(), "gcode"), PathBuf::from("/p/benchy.GCODE"));
        assert_eq!(with_extension("/p/v1.2 part".into(), "stl"), PathBuf::from("/p/v1.2 part.stl"));
        assert_eq!(with_extension("/p/part.stl".into(), "gcode"), PathBuf::from("/p/part.stl.gcode"));
    }

    #[test]
    fn a_model_name_is_a_file_name_on_windows_too() {
        assert_eq!(file_stem("part: v2"), "part- v2");
        assert_eq!(file_stem("a/b\\c|d?e*f<g>h\"i"), "a-b-c-d-e-f-g-h-i");
        assert_eq!(file_stem("cube."), "cube");
        assert_eq!(file_stem("  "), "print");
        assert_eq!(file_stem("Benchy (2)"), "Benchy (2)");
    }
}
