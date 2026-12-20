//! What the native window and the browser page share around the [`Editor`]: the surface and
//! how a frame is drawn into it, where a pointer press goes (the UI or the view), and what
//! each [`Action`] that touches files does ([`run_action`]).
//!
//! A host (`native.rs`, `vxr-web`) only translates its events into calls here and provides a
//! [`Platform`]: how this machine picks a file to open, writes one out and remembers the
//! theme. Open, Save and the exports are written once, so they cannot drift apart: a save
//! is refused when the scene would not read back whole before any dialog or download starts.
//!
//! The projects list and the drafts ([`crate::projects`]) follow every open and save here:
//! a scene opened becomes (or finds) its project and is offered its draft back, a save
//! deletes the draft, and the scene being replaced keeps its newest edits as a draft first.
//!
//! Signed in, Save puts a new scene, or one already in the account's library, in the library
//! ([`crate::sync`]); a file opened from this device stays a file until Add to library. In the
//! browser the library's copy is the scene's file. On the desktop Save always writes the real
//! `.vox` too, and the library keeps it in step: a file changed on disk goes up when it is
//! opened, and a newer version in the library is written over the file when it comes down,
//! unless the file changed since (then both are kept, as a conflict is). The host sends the
//! library's calls and hands each reply to [`fetched`]. Signing in from the account popover
//! asks the page for the bot check first ([`Platform::challenge`], answered here or later
//! through [`challenged`]), then sends the email; the desktop app has no bot check and sends it
//! at once. The code and Sign out go through the same queue, and the desktop app keeps the
//! session the code gets ([`Platform::keep_session`]).

use std::path::{Path, PathBuf};

use vxr_core::Scene;
use vxr_render::Gpu;

use crate::Editor;
use crate::editor::Button;
use crate::files::{File, obj_files, palette_png, slices_png, sprite_png, vox_bytes, vox_bytes_noted};
use crate::projects::{Project, Read, THUMB, content_hash};
use crate::sync::{Auth, Event, Reply};
use crate::ui::{Action, FontBytes};

/// A scene file the user picked to open.
#[derive(Default)]
pub struct Opened {
    pub name: String,
    pub bytes: Vec<u8>,
    /// Where it came from, when the host has files (not in the browser).
    pub path: Option<PathBuf>,
    /// When the file last changed (seconds since 1970), when the host can tell.
    pub modified: Option<f64>,
    /// In the browser: the project it was opened as (the page keeps its handle or copy under
    /// this id), whether the page holds a handle to the file, and the bytes of the copy it
    /// keeps where it has no handles.
    pub id: Option<String>,
    pub handle: bool,
    pub copy: u64,
    /// The user picked it from this device's files (Open), as opposed to opening a project
    /// from the list or the library: whatever project it lands in, it is not the library's.
    pub picked: bool,
}

/// A `.vox` file the platform wrote.
#[derive(Default)]
pub struct Saved {
    /// The file's name, which the scene takes.
    pub name: String,
    /// Where it went, when the host has files: Save then replaces it without asking.
    pub path: Option<PathBuf>,
    /// In the browser: written through a handle to the file, or downloaded with a copy of
    /// this many bytes kept (see [`Opened`]).
    pub handle: bool,
    pub copy: u64,
}

/// Where a renamed file went.
pub enum Moved {
    /// Renamed: to this path, where the host has files.
    Now(Option<PathBuf>),
    /// The page renames it and calls back ([`renamed_file`], or [`rename_failed`]).
    Later,
}

/// What differs between this machine's hosts. Every method that writes returns `Ok(None)`
/// when the user cancelled.
pub trait Platform {
    /// "Saved" where files are written, "Downloaded" where the browser takes them.
    fn verb(&self) -> &'static str;

    /// Ask for a scene to open. A browser cannot answer at once: it opens its file picker,
    /// returns `Ok(None)`, and the page calls [`open`] with the file later.
    fn pick_open(&mut self) -> Result<Option<Opened>, String>;

    /// Write the scene's `.vox` bytes: over `current` when there is one, else wherever the
    /// user chooses (suggesting `name`). `project` is the scene's project id, under which
    /// the browser keeps its file's handle or copy. A browser writing through a handle
    /// cannot answer at once either: it returns `Ok(None)` and the page calls back.
    fn save_vox(
        &mut self,
        current: Option<&Path>,
        project: &str,
        name: &str,
        bytes: &[u8],
    ) -> Result<Option<Saved>, String>;

    /// Save As: write the scene's `.vox` bytes to a new file wherever the user chooses,
    /// suggesting `name` beside `current` (the scene's file, if any), as project `project` (a new id, under which the browser keeps the
    /// new file's handle or copy). Like [`Platform::save_vox`], a browser writing through a
    /// handle answers later.
    fn save_vox_as(
        &mut self,
        current: Option<&Path>,
        project: &str,
        name: &str,
        bytes: &[u8],
    ) -> Result<Option<Saved>, String>;

    /// Whether Save As asks for the new name in the top bar rather than a file picker: a
    /// browser with no save picker (Safari, Firefox), which downloads the file under it.
    fn asks_name(&self) -> bool {
        false
    }

    /// Rename project `project`'s file to `<stem>.vox` in its folder: the file at `path` where
    /// the host has files, else the file behind the browser's handle, which the page renames
    /// later. A file of that name already there is never replaced.
    fn rename_file(&mut self, _project: &str, path: Option<&Path>, stem: &str) -> Result<Moved, String> {
        let path = path.ok_or("this scene's file cannot be renamed here")?;
        vxr_core::files::rename_vox(path, stem).map(|to| Moved::Now(Some(to)))
    }

    /// Open a project from the list: its file on the desktop, its handle or kept copy in the
    /// browser (which answers later, as [`Platform::pick_open`] does).
    fn open_project(&mut self, project: &Project) -> Result<Option<Opened>, String>;

    /// Write one PNG, suggesting `name`; returns the name it was given.
    fn save_png(&mut self, name: &str, bytes: &[u8]) -> Result<Option<String>, String>;

    /// Write one text file, suggesting `name`; returns the name it was given.
    fn save_text(&mut self, name: &str, text: &str) -> Result<Option<String>, String>;

    /// Write several files built from a name stem (suggesting `stem`): `make` builds them
    /// for the stem the user ended up choosing. Returns the main file's name.
    fn save_all(
        &mut self,
        stem: &str,
        make: &mut dyn FnMut(&str) -> Result<Vec<File>, String>,
    ) -> Result<Option<String>, String>;

    /// Keep the picked theme (by its id) for the next start.
    fn persist_theme(&mut self, id: &str) -> Result<(), String>;

    /// Keep the tour's seen flag (it was skipped or finished), so the next start leaves it out.
    fn persist_tour_seen(&mut self) -> Result<(), String> {
        Ok(())
    }

    /// The bot check's answer that asking for a sign-in email needs (the page's Turnstile
    /// token): at once, or None when the page answers later through [`challenged`].
    fn challenge(&mut self) -> Option<String> {
        None
    }

    /// Keep the desktop app's session token for the next start (Some), or delete it (None).
    fn keep_session(&mut self, _token: Option<&str>) {}

    /// Ask for a palette file to import (a PNG or text): its name and bytes. A browser
    /// answers later, as [`Platform::pick_open`] does, and the page hands the file to [`Editor::import_palette`].
    fn pick_palette(&mut self) -> Result<Option<(String, Vec<u8>)>, String> {
        Err("there is no file picker here".into())
    }

    /// Ask for a PNG image to import as voxels: its name and bytes. A browser answers later,
    /// as [`Platform::pick_palette`] does, and the page hands the file to [`Editor::import_image`].
    fn pick_image(&mut self) -> Result<Option<(String, Vec<u8>)>, String> {
        Err("there is no file picker here".into())
    }

    /// Write the scene's `.vox` bytes as a copy named `name` (a download in the browser, a save
    /// dialog on the desktop); returns the name it was given.
    fn export_vox(&mut self, _name: &str, _bytes: &[u8]) -> Result<Option<String>, String> {
        Err("there is no download here".into())
    }

    /// Save the library's export, a zip of its `.vox` files, as `name` (a download, or a
    /// file the user picks); returns the name it was given, or None when the user cancelled.
    fn save_zip(&mut self, _name: &str, _bytes: &[u8]) -> Result<Option<String>, String> {
        Err("there is no download here".into())
    }

    /// Write an export's files (an embed, a turntable's frames) as a new folder named `name`
    /// where the user picks (one zip named `name` in the browser); returns the name it was
    /// given, or None when the user cancelled.
    fn save_folder(&mut self, _name: &str, _files: &[File]) -> Result<Option<String>, String> {
        Err("there is no download here".into())
    }

    /// The scene now has this name (the window's title).
    fn named(&mut self, _name: &str) {}

    /// A request only this platform answers (an agent's), run before the action itself;
    /// true when it took the action.
    fn intercept(&mut self, _action: &Action, _editor: &mut Editor) -> bool {
        false
    }
}

/// Run what the UI asked of the host. Actions the editor already ran itself do nothing here.
pub fn run_action(ed: &mut Editor, p: &mut dyn Platform, action: Action) {
    if p.intercept(&action, ed) {
        return;
    }
    let ctx = ed.ctx.clone();
    let toast = |ed: &mut Editor, text: String| ed.ui.toast(&ctx, text);
    match action {
        Action::New => p.named("Untitled"),
        Action::Theme => {
            if let Err(e) = p.persist_theme(ed.ui.theme.id()) {
                toast(ed, format!("Could not keep the theme: {e}"));
            }
        }
        Action::TourSeen => {
            // Only the next start misses it: no need to say so.
            if let Err(e) = p.persist_tour_seen() {
                eprintln!("vxr: could not keep the tour as seen: {e}");
            }
        }
        Action::Open => {
            // The scene being replaced keeps its newest edits as its draft.
            ed.flush_draft();
            match p.pick_open() {
                Ok(Some(file)) => {
                    open(ed, p, Opened { picked: true, ..file });
                }
                Ok(None) => {}
                Err(e) => toast(ed, format!("Could not open: {e}")),
            }
        }
        Action::Save | Action::AddToLibrary => {
            // Checked before any dialog or download: a scene that would not read back whole
            // is never offered for saving.
            let bytes = match vox_bytes_noted(&ed.scene) {
                Ok((b, note)) => {
                    // Said once the file is written (`saved`), with the name it was saved as.
                    ed.save_note = note;
                    b
                }
                Err(e) => return toast(ed, format!("Could not save: {e}")),
            };
            let name = ed.ui.scene_name.clone();
            let project = ed.projects.ensure(&name);
            if to_library(ed, &project, action == Action::AddToLibrary) {
                return library_save(ed, p, &project, name, bytes);
            }
            match p.save_vox(ed.path.as_deref(), &project, &name, &bytes) {
                Ok(Some(saved)) => self::saved(ed, p, saved, ed.scene.history().position()),
                Ok(None) => {}
                Err(e) => toast(ed, format!("Could not save: {e}")),
            }
        }
        Action::OpenProject(k) => {
            let Some(project) = ed.projects.list().get(k).cloned() else { return };
            ed.flush_draft();
            if ed.library.wants_download(&ed.projects, &project.id) {
                // In the library and newer there (or not on this device yet): it opens when
                // the download answers, from the copy here when it cannot.
                return ed.library.download(&ed.projects, &project.id, false);
            }
            if !project.has_file() {
                // A scene never saved: its draft is all there is.
                return load_draft(ed, p, &project.id);
            }
            open_here(ed, p, &project);
        }
        Action::RestoreDraft => {
            if let Some(offer) = ed.projects.offer.take() {
                load_draft(ed, p, &offer.id);
            }
        }
        Action::DiscardDraft => {
            if let Some(offer) = ed.projects.offer.take() {
                ed.projects.drop_draft(&offer.id);
                toast(ed, format!("Discarded the unsaved edits to {}", offer.name));
            }
        }
        Action::ClearStorage => {
            ed.projects.clear();
            toast(ed, "Cleared the projects list".into());
        }
        Action::SaveAndClose => {
            run_action(ed, p, Action::Save);
            ed.quit = !ed.is_unsaved();
        }
        Action::CloseDiscard => {
            if let Some(id) = ed.projects.current.clone()
                && ed.projects.current_draft().is_some()
            {
                ed.projects.drop_draft(&id);
            }
            // Nothing left to keep as a draft as the window goes.
            ed.mark_saved();
            ed.quit = true;
        }
        Action::SendCode => {
            if ed.library.native {
                send_to(ed, None);
            } else if let Some(token) = p.challenge() {
                challenged(ed, Some(token));
            }
        }
        Action::VerifyCode => {
            let (email, code) = (ed.ui.sign_in.email.trim().to_string(), ed.ui.sign_in.code.clone());
            ed.library.verify_code(&email, &code);
        }
        Action::SignOut => ed.library.sign_out(),
        Action::ExportLibrary => ed.library.export(),
        Action::OpenPublish => {
            if ed.library.account.user().is_none() {
                ed.ui.open_account();
                return toast(ed, "Sign in to publish a scene to a public link".into());
            }
            ed.ui.file_menu = false;
            ed.ui.cmdk = None;
            ed.ui.publish_open = true;
            // The links may have changed on another device.
            ed.library.list();
        }
        Action::Publish => {
            let bytes = match vox_bytes(&ed.scene) {
                Ok(b) => b,
                Err(e) => return toast(ed, format!("Could not publish: {e}")),
            };
            let name = ed.ui.scene_name.clone();
            let project = ed.projects.ensure(&name);
            if let Err(e) = ed.start_publish(project, name, bytes) {
                toast(ed, format!("Could not publish: {e}"));
            }
        }
        Action::ShareCopy(copy) => {
            let Some(project) = ed.projects.current.clone() else { return };
            if ed.library.share(&ed.projects, &project).is_some() {
                ed.library.set_share_copy(&ed.projects, &project, copy);
            } else {
                ed.publish_copy = copy;
            }
        }
        Action::Unpublish => {
            let Some(project) = ed.projects.current.clone() else { return };
            ed.library.unpublish(&ed.projects, &project);
        }
        Action::CopyShareLink => {
            let Some(project) = ed.projects.current.clone() else { return };
            let Some(url) = ed.library.share(&ed.projects, &project).map(|s| s.url.clone()) else { return };
            ctx.copy_text(url);
            toast(ed, "Copied the link".into());
        }
        Action::DeleteAccount => {
            let email = ed.ui.sign_in.confirm.clone();
            ed.library.delete_account(&email);
        }
        Action::SaveAs if p.asks_name() => ed.ui.start_scene_rename(true),
        Action::SaveAs => save_as(ed, p, None),
        Action::SaveAsNamed => {
            let input = ed.ui.scene_rename_to.take().unwrap_or_default();
            match vxr_core::files::scene_stem(&input) {
                Ok(stem) => save_as(ed, p, Some(format!("{stem}.vox"))),
                Err(e) => toast(ed, format!("Could not save: {e}")),
            }
        }
        Action::RenameScene => {
            let input = ed.ui.scene_rename_to.take().unwrap_or_default();
            match rename_scene(ed, p, &input) {
                Ok(Some(name)) => {
                    toast(ed, format!("Renamed to {name}"));
                    ed.agent_renamed(Ok(name));
                }
                Ok(None) => {}
                Err(e) => {
                    toast(ed, format!("Could not rename: {e}"));
                    ed.agent_renamed(Err(e));
                }
            }
        }
        Action::DownloadVox => {
            let bytes = match vox_bytes(&ed.scene) {
                Ok(b) => b,
                Err(e) => return toast(ed, format!("Could not download: {e}")),
            };
            let name = &ed.ui.scene_name;
            let name = if name.to_ascii_lowercase().ends_with(".vox") { name.clone() } else { format!("{name}.vox") };
            match p.export_vox(&name, &bytes) {
                Ok(Some(name)) => toast(ed, format!("{} {name}", p.verb())),
                Ok(None) => {}
                Err(e) => toast(ed, format!("Could not download: {e}")),
            }
        }
        Action::Embed => {
            // Asked before the picture is traced: a build without the viewer says so at
            // once, and a browser starts fetching it now.
            match ed.viewer() {
                Ok(_) => {
                    let _ = ed.start_embed();
                }
                Err(e) => toast(ed, format!("Could not embed: {e}")),
            }
        }
        Action::Embedded => {
            let Some(poster) = ed.embedded.take() else { return };
            let viewer = match ed.viewer() {
                Ok(Some(viewer)) => viewer,
                Ok(None) => {
                    // Still on their way: the page asks again when they land.
                    ed.embedded = Some(poster);
                    return;
                }
                Err(e) => return toast(ed, format!("Could not embed: {e}")),
            };
            let name = &ed.ui.scene_name;
            let folder = format!("{}-embed", crate::files::embed_stem(name));
            let written = crate::files::embed_files(&ed.scene, name, poster, viewer)
                .and_then(|files| Ok((p.save_folder(&folder, &files)?, files.len())));
            match written {
                Ok((Some(name), files)) => {
                    toast(ed, format!("{} {name} ({files} files). Its index.html shows the tag to paste.", p.verb()))
                }
                Ok((None, _)) => {}
                Err(e) => toast(ed, format!("Could not embed: {e}")),
            }
        }
        Action::ExportSelection => {
            let now = ed.ui.toggle_export_selection();
            toast(ed, now);
        }
        Action::ExportObj => {
            let mut quads = 0;
            let scene = &ed.scene;
            let (only, part) = (ed.exports_selection(), ed.export_part());
            let made = p.save_all(&ed.part_stem(only.is_some()), &mut |stem| {
                obj_files(scene, stem, only.as_deref()).map(|(files, q)| {
                    quads = q;
                    files
                })
            });
            match made {
                Ok(Some(name)) => toast(ed, format!("{} {name} ({part}{quads} quads)", p.verb())),
                Ok(None) => {}
                Err(e) => toast(ed, format!("Could not export: {e}")),
            }
        }
        Action::ExportSlices => {
            let part = ed.export_part();
            let written = slices_png(&ed.scene, ed.exports_selection().as_deref())
                .and_then(|(png, size, layers)| Ok((p.save_png(&ed.slices_name(), &png)?, size, layers)));
            match written {
                Ok((Some(name), [w, h], layers)) => {
                    toast(ed, format!("{} {name} ({part}{layers} layers, {w}×{h})", p.verb()))
                }
                Ok((None, ..)) => {}
                Err(e) => toast(ed, format!("Could not export: {e}")),
            }
        }
        Action::ExportSprite => {
            let part = ed.export_part();
            let written = sprite_png(&ed.scene, ed.exports_selection().as_deref())
                .and_then(|(png, size)| Ok((p.save_png(&ed.sprite_name(), &png)?, size)));
            match written {
                Ok((Some(name), [w, h])) => toast(ed, format!("{} {name} ({part}{w}×{h}, transparent)", p.verb())),
                Ok((None, _)) => {}
                Err(e) => toast(ed, format!("Could not export: {e}")),
            }
        }
        Action::ImportPalette => match p.pick_palette() {
            Ok(Some((name, bytes))) => ed.import_palette(&name, &bytes),
            Ok(None) => {}
            Err(e) => toast(ed, format!("Could not import a palette: {e}. Try Import palette again")),
        },
        Action::ImportImage => match p.pick_image() {
            Ok(Some((name, bytes))) => ed.import_image(&name, &bytes),
            Ok(None) => {}
            Err(e) => toast(ed, format!("Could not import an image: {e}. Try Import image again")),
        },
        Action::ExportPalette(text) => {
            let written = if text {
                p.save_text(&ed.palette_name("hex"), &vxr_core::palette::hex(&ed.scene.palette))
            } else {
                palette_png(&ed.scene).and_then(|png| p.save_png(&ed.palette_name("png"), &png))
            };
            match written {
                Ok(Some(name)) if text => toast(ed, format!("{} {name} (255 colors, one per line)", p.verb())),
                Ok(Some(name)) => toast(ed, format!("{} {name} (256×1, slot 1 first)", p.verb())),
                Ok(None) => {}
                Err(e) => toast(ed, format!("Could not export the palette: {e}. Try the export again")),
            }
        }
        Action::Turned => {
            let Some(frames) = ed.turned.take() else { return };
            let n = frames.len();
            let saved = crate::files::turntable_files(&ed.ui.scene_name, frames)
                .and_then(|(folder, files)| p.save_folder(&folder, &files));
            match saved {
                Ok(Some(name)) => toast(ed, format!("{} {name} ({n} frames and the animation)", p.verb())),
                Ok(None) => {}
                Err(e) => toast(ed, format!("Could not save the turntable: {e}. Try the export again")),
            }
        }
        Action::Exported => {
            let Some((png, (w, h))) = ed.exported.take() else { return };
            match p.save_png(&ed.export_name(), &png) {
                Ok(Some(name)) => toast(ed, format!("{} {name} ({w}×{h})", p.verb())),
                Ok(None) => {}
                Err(e) => toast(ed, format!("Could not save: {e}")),
            }
        }
        _ => {}
    }
}

/// Open `project` from what this device has of it: its file, else (on the desktop, a library
/// project not saved to a file here yet) the copy the library's download left.
fn open_here(ed: &mut Editor, p: &mut dyn Platform, project: &Project) {
    let ctx = ed.ctx.clone();
    if ed.projects.files() && project.path.is_none() && project.copy > 0 {
        let Read::Here(bytes) = ed.projects.read_copy(&project.id) else {
            return ed.ui.toast(&ctx, format!("Could not open {}: its copy is gone", project.name));
        };
        let file = Opened {
            name: project.name.clone(),
            bytes,
            id: Some(project.id.clone()),
            copy: project.copy,
            ..Default::default()
        };
        open(ed, p, file);
        return;
    }
    match p.open_project(project) {
        Ok(Some(file)) => {
            open(ed, p, file);
        }
        Ok(None) => {}
        Err(e) => ed.ui.toast(&ctx, format!("Could not open {}: {e}", project.name)),
    }
}

/// The library's version of `project` as a copy kept here to open from. `detach`: its file
/// could not be written, so it has no place until the next Save.
fn copy_file(ed: &mut Editor, ctx: &egui::Context, project: &str, name: &str, bytes: Vec<u8>, detach: bool) -> Opened {
    let kept = if detach { ed.projects.copy_instead(project, &bytes) } else { ed.projects.keep_copy(project, &bytes) };
    if let Err(e) = kept {
        ed.ui.toast(ctx, format!("Could not keep a copy: {e}"));
    }
    let copy = bytes.len() as u64;
    Opened { name: name.into(), bytes, id: Some(project.into()), copy, ..Default::default() }
}

/// Replace the scene with a file the user picked, or say why not; true when it opened. It
/// becomes its project in the list, which offers its draft back when it has one. In the
/// browser, a file picked from this device's files that lands in a library project takes it
/// out of the library here (its copy is that file now), and the library's version is listed
/// again. On the desktop the file is the project's own: one changed on disk since vxr last saw
/// it goes up to the library.
pub fn open(ed: &mut Editor, p: &mut dyn Platform, file: Opened) -> bool {
    let ctx = ed.ctx.clone();
    let Opened { name, bytes, path, modified, id, handle, copy, picked } = file;
    match Scene::from_vox(&bytes).map_err(|e| format!("{name}: {e}")).and_then(|s| ed.load(s, &name)) {
        Ok(()) => {
            p.named(&name);
            ed.ui.toast(&ctx, format!("Opened {name}"));
            let id = ed.projects.opened(&name, path.as_deref(), id.as_deref(), modified, handle, copy);
            let cloud = ed.projects.get(&id).and_then(|p| p.cloud.clone());
            if picked && path.is_none() && cloud.is_some() {
                ed.projects.update(&id, |p| p.cloud = None);
                ed.library.list();
            } else if cloud.is_some_and(|c| c.dirty) {
                // The file changed since vxr last saw it: its row shows it as it is now.
                if let Ok(t) = vxr_ops::look::thumbnail(&ed.scene, THUMB) {
                    ed.projects.set_thumb(&id, &t);
                }
                // The list says whether the library moved on meanwhile, then it goes up.
                ed.library.list();
            }
            ed.path = path;
            true
        }
        Err(e) => {
            ed.ui.toast(&ctx, format!("Could not open: {e}"));
            false
        }
    }
}

/// The platform wrote the scene as it was at history `position`: it takes the file's name and
/// place, and its draft goes.
pub fn saved(ed: &mut Editor, p: &mut dyn Platform, saved: Saved, position: u64) {
    let Saved { name, path, handle, copy } = saved;
    ed.ui.scene_name = name.clone();
    p.named(&name);
    let ctx = ed.ctx.clone();
    match ed.save_note.take() {
        // What the save changed beyond the edits stays up long enough to read.
        Some(note) => ed.ui.alert(&ctx, format!("{} {name}. {note}.", p.verb())),
        None => ed.ui.toast(&ctx, format!("{} {name}", p.verb())),
    }
    ed.projects.saved(&name, path.as_deref(), handle, copy, position);
    ed.path = path;
    ed.mark_saved_at(position);
}

/// Save As: write the scene to a new file the user picks, suggesting `name` (else the
/// scene's name), which the open scene then is, as a project of its own. The project it
/// leaves keeps its file as last saved.
fn save_as(ed: &mut Editor, p: &mut dyn Platform, name: Option<String>) {
    let ctx = ed.ctx.clone();
    let bytes = match vox_bytes_noted(&ed.scene) {
        Ok((b, note)) => {
            // Said once the file is written (`saved`), as for Save.
            ed.save_note = note;
            b
        }
        Err(e) => return ed.ui.toast(&ctx, format!("Could not save: {e}")),
    };
    let name = name.unwrap_or_else(|| {
        let n = &ed.ui.scene_name;
        if n.to_ascii_lowercase().ends_with(".vox") { n.clone() } else { format!("{n}.vox") }
    });
    let id = ed.projects.new_id();
    match p.save_vox_as(ed.path.as_deref(), &id, &name, &bytes) {
        Ok(Some(s)) => saved_as(ed, p, &id, s, ed.scene.history().position()),
        Ok(None) => {}
        Err(e) => ed.ui.toast(&ctx, format!("Could not save: {e}")),
    }
}

/// Save As wrote the scene at history `position` as `saved`, the file of new project `id`.
pub fn saved_as(ed: &mut Editor, p: &mut dyn Platform, id: &str, file: Saved, position: u64) {
    ed.projects.saved_as(id, &file.name);
    // The list shows the new project with its picture, as a draft would have given it.
    if let Ok(t) = vxr_ops::look::thumbnail(&ed.scene, THUMB) {
        ed.projects.set_thumb(id, &t);
    }
    saved(ed, p, file, position);
}

/// Rename the open scene to `input` (as typed: `.vox` or not): its file in the same folder,
/// its project, its window title and its place in the library. The new name, or None when
/// the page renames the file and answers later ([`renamed_file`]).
pub fn rename_scene(ed: &mut Editor, p: &mut dyn Platform, input: &str) -> Result<Option<String>, String> {
    let stem = vxr_core::files::scene_stem(input)?;
    let old = ed.ui.scene_name.clone();
    let project = ed.projects.current.clone().and_then(|id| ed.projects.get(&id).cloned());
    let file = ed.path.is_some() || project.as_ref().is_some_and(Project::has_file);
    let name = if file || old.to_ascii_lowercase().ends_with(".vox") { format!("{stem}.vox") } else { stem.clone() };
    let Some(project) = project else {
        // Never saved and no draft yet: only the title changes, and Save suggests it.
        named(ed, p, &name);
        return Ok(Some(name));
    };
    if name == old {
        return Ok(Some(name));
    }
    let path = ed.path.clone().or(project.path.clone());
    let to = if path.is_some() || project.handle {
        match p.rename_file(&project.id, path.as_deref(), &stem)? {
            Moved::Now(to) => to,
            Moved::Later => {
                ed.renaming = Some((project.id.clone(), name));
                return Ok(None);
            }
        }
    } else {
        // Kept only in this device's storage or the library: a name of its own in the list.
        if ed.projects.name_taken(&project.id, &name) {
            return Err(format!("another scene is named {stem}"));
        }
        None
    };
    renamed(ed, p, &project.id, &name, to);
    Ok(Some(name))
}

/// The page renamed project `id`'s file to `name`.
pub fn renamed_file(ed: &mut Editor, p: &mut dyn Platform, name: &str) {
    let ctx = ed.ctx.clone();
    let Some((id, wanted)) = ed.renaming.take() else { return };
    // The page answers with the file's own name.
    let name = if name.is_empty() { wanted } else { name.to_string() };
    renamed(ed, p, &id, &name, None);
    ed.ui.toast(&ctx, format!("Renamed to {name}"));
    ed.agent_renamed(Ok(name));
}

/// The page could not rename the file: `why`.
pub fn rename_failed(ed: &mut Editor, why: &str) {
    let ctx = ed.ctx.clone();
    if ed.renaming.take().is_none() {
        return;
    }
    let e = format!("Could not rename: {why}");
    ed.ui.toast(&ctx, e.clone());
    ed.agent_renamed(Err(why.into()));
}

/// Project `id` is named `name` now, its file at `path` when that moved.
fn renamed(ed: &mut Editor, p: &mut dyn Platform, id: &str, name: &str, path: Option<PathBuf>) {
    ed.projects.renamed(id, name, path.as_deref());
    if path.is_some() {
        ed.path = path;
    }
    ed.library.rename(&ed.projects, id);
    if ed.projects.current.as_deref() == Some(id) {
        named(ed, p, name);
    }
}

/// The open scene's name and window title are `name`.
fn named(ed: &mut Editor, p: &mut dyn Platform, name: &str) {
    ed.ui.scene_name = name.into();
    p.named(name);
}

/// Whether Save puts project `id` in the library: signed in, and it is there already, is a
/// new scene, or the user asked (`add`).
fn to_library(ed: &Editor, id: &str, add: bool) -> bool {
    let Some(user) = ed.library.account.user() else { return false };
    add || ed.projects.get(id).is_none_or(|p| p.library(&user.id).is_some() || !p.has_file())
}

/// Save the scene to the library and the upload goes; [`fetched`] says how it went. The page
/// keeps its copy (so it opens offline); the desktop writes the `.vox` file, as any save does
/// (asking where for a scene with no file yet), and the library's copy here is no longer
/// needed.
fn library_save(ed: &mut Editor, p: &mut dyn Platform, id: &str, name: String, bytes: Vec<u8>) {
    let ctx = ed.ctx.clone();
    let position = ed.scene.history().position();
    if ed.projects.files() {
        match p.save_vox(ed.path.as_deref(), id, &name, &bytes) {
            Ok(Some(s)) => saved(ed, p, s, position),
            Ok(None) => return,
            Err(e) => return ed.ui.toast(&ctx, format!("Could not save: {e}")),
        }
        ed.projects.drop_copy(id);
    } else {
        if let Err(e) = ed.projects.keep_copy(id, &bytes) {
            return ed.ui.toast(&ctx, format!("Could not save: {e}"));
        }
        ed.projects.saved(&name, None, false, bytes.len() as u64, position);
        p.named(&name);
        ed.ui.scene_name = name;
        ed.path = None;
        ed.mark_saved_at(position);
    }
    let thumb = vxr_ops::look::thumbnail(&ed.scene, THUMB).ok();
    if let Some(t) = &thumb {
        ed.projects.set_thumb(id, t);
    }
    ed.library.upload(&mut ed.projects, id, bytes, thumb);
}

/// The bot check answered for the sign-in email the popover asked for: its token, or None
/// when it did not pass.
pub fn challenged(ed: &mut Editor, token: Option<String>) {
    match token.filter(|t| !t.is_empty()) {
        Some(token) => send_to(ed, Some(&token)),
        None => {
            ed.ui.sign_in.checking = false;
            ed.ui.sign_in.failed("The check did not pass. Try again.");
        }
    }
}

/// Send the sign-in email to the address in the popover, with the page's bot check `token`.
fn send_to(ed: &mut Editor, token: Option<&str>) {
    ed.ui.sign_in.checking = false;
    // The field may have changed while the check ran.
    match ed.ui.sign_in.email_to_send() {
        Some(email) => ed.library.send_code(&email, token),
        None => ed.ui.sign_in.failed("Check the email address and try again."),
    }
}

/// The page's answer to the library call `id` (see [`crate::sync::Library::take_out`]).
pub fn fetched(ed: &mut Editor, p: &mut dyn Platform, id: u32, reply: Reply) {
    let ctx = ed.ctx.clone();
    for event in ed.library.answer(id, reply, &mut ed.projects) {
        match event {
            Event::Toast(text) => ed.ui.toast(&ctx, text),
            Event::Open { project, bytes, version, reload } => {
                let here = ed.projects.current.as_deref() == Some(project.as_str());
                // A newer version for the scene on screen replaces it only while it has no
                // edits of its own.
                if reload && (!here || ed.is_unsaved() || ed.projects.current_draft().is_some()) {
                    continue;
                }
                let Some(here) = ed.projects.get(&project).cloned() else { continue };
                let name = here.name.clone();
                let file = match here.path.clone().filter(|_| ed.projects.files()) {
                    // The project's file on the desktop: the library's version is written over
                    // it, unless it changed since vxr last saw it. Then the file opens as it
                    // is, and goes up beside the library's version as a conflicted copy.
                    Some(path) => {
                        if ed.projects.changed_on_disk(&here) {
                            ed.projects.update(&project, |p| {
                                if let Some(c) = &mut p.cloud {
                                    c.dirty = true;
                                }
                            });
                            open_here(ed, p, &here);
                            continue;
                        }
                        match p.save_vox(Some(&path), &project, &name, &bytes) {
                            Ok(Some(_)) => {
                                let modified = ed.projects.disk_modified(&path);
                                // Written by vxr, so not a change to send back up.
                                let hash = content_hash(&bytes);
                                ed.projects.update(&project, |p| {
                                    p.modified = modified;
                                    p.hash = Some(hash);
                                });
                                Opened { name: name.clone(), bytes, path: Some(path), modified, ..Default::default() }
                            }
                            Ok(None) => continue,
                            // Its folder is gone, or on a drive that is not there: open the
                            // library's version as a copy, which the next Save places.
                            Err(e) => {
                                ed.ui.toast(&ctx, format!("Could not write {name}: {e}. Opened as a copy."));
                                copy_file(ed, &ctx, &project, &name, bytes, true)
                            }
                        }
                    }
                    None => copy_file(ed, &ctx, &project, &name, bytes, false),
                };
                if open(ed, p, file) {
                    ed.projects.update(&project, |p| {
                        if let Some(c) = &mut p.cloud {
                            c.version = Some(version.clone());
                            c.latest = Some(version);
                        }
                    });
                    if reload {
                        ed.ui.toast(&ctx, format!("Updated {name} from your library"));
                    }
                }
            }
            Event::OpenHere { project } => {
                let Some(project) = ed.projects.get(&project).cloned() else { continue };
                open_here(ed, p, &project);
            }
            Event::Renamed { project, name } => {
                if ed.projects.current.as_deref() == Some(project.as_str()) {
                    p.named(&name);
                    ed.ui.scene_name = name;
                }
            }
            Event::Listed => catch_up(ed),
            Event::Published { url, new } => {
                ctx.copy_text(url);
                let text = if new {
                    "Published. The link is on your clipboard."
                } else {
                    "Updated the link. It is on your clipboard."
                };
                ed.ui.toast(&ctx, text.to_string());
            }
            Event::Export { name, bytes, count } => {
                let what = if count == 1 { "1 scene".to_string() } else { format!("{count} scenes") };
                match p.save_zip(&name, &bytes) {
                    Ok(Some(name)) => ed.ui.toast(&ctx, format!("Exported {what} as {name}")),
                    Ok(None) => {}
                    Err(e) => ed.ui.toast(&ctx, format!("Could not export your library: {e}")),
                }
            }
            Event::Auth(Auth::Sent) => ed.ui.sign_in.sent(ctx.input(|i| i.time)),
            Event::Auth(Auth::WrongCode) => ed.ui.sign_in.wrong_code(ctx.input(|i| i.time)),
            Event::Auth(Auth::Failed(why)) => ed.ui.sign_in.failed(&why),
            Event::Session(token) => p.keep_session(token.as_deref()),
        }
    }
}

/// After the library listed: the scene on screen, when it is in the library as saved here,
/// goes up if its last upload did not, or comes down if the library has a newer version.
fn catch_up(ed: &mut Editor) {
    let Some(user) = ed.library.account.user().map(|u| u.id.clone()) else { return };
    let Some(id) = ed.projects.current.clone() else { return };
    let Some(cloud) = ed.projects.get(&id).and_then(|p| p.library(&user)).cloned() else { return };
    if ed.is_unsaved() || ed.projects.current_draft().is_some() || ed.library.uploading(&id) {
        return;
    }
    if cloud.dirty {
        if let Ok(bytes) = vox_bytes(&ed.scene) {
            let thumb = vxr_ops::look::thumbnail(&ed.scene, THUMB).ok();
            if let Some(t) = &thumb {
                ed.projects.set_thumb(&id, t);
            }
            ed.library.upload(&mut ed.projects, &id, bytes, thumb);
        }
    } else if cloud.behind() && !cloud.held {
        ed.library.download(&ed.projects, &id, true);
    }
}

/// Load project `id`'s draft as the scene, still unsaved: now, or when the store answers
/// ([`stored`]).
pub fn load_draft(ed: &mut Editor, p: &mut dyn Platform, id: &str) {
    match ed.projects.read_draft(id) {
        Read::Here(bytes) => restore(ed, p, id, &bytes),
        Read::Later => {}
        Read::Missing => gone(ed, id),
    }
}

/// The store answered a read it said would come later (the browser's IndexedDB): empty
/// bytes when it found nothing.
pub fn stored(ed: &mut Editor, p: &mut dyn Platform, key: &str, bytes: Vec<u8>) {
    match ed.projects.stored(key, bytes) {
        Some((id, bytes)) if bytes.is_empty() => gone(ed, &id),
        Some((id, bytes)) => restore(ed, p, &id, &bytes),
        None => {}
    }
}

fn gone(ed: &mut Editor, id: &str) {
    let ctx = ed.ctx.clone();
    ed.ui.toast(&ctx, "The unsaved edits are gone from this device's storage");
    ed.projects.drop_draft(id);
}

fn restore(ed: &mut Editor, p: &mut dyn Platform, id: &str, bytes: &[u8]) {
    let ctx = ed.ctx.clone();
    let Some(project) = ed.projects.get(id).cloned() else { return };
    let name = project.name.clone();
    match Scene::from_vox(bytes).map_err(|e| format!("{name}: {e}")).and_then(|s| ed.load(s, &name)) {
        Ok(()) => {
            p.named(&name);
            ed.path = project.path;
            ed.mark_unsaved();
            ed.projects.restored(id, ed.scene.history().position());
            ed.ui.toast(&ctx, format!("Restored the unsaved edits to {name}"));
        }
        Err(e) => ed.ui.toast(&ctx, format!("Could not restore: {e}")),
    }
}

/// At launch with no file to open: offer the newest draft back, else show the projects list
/// when there is one.
pub fn launch(ed: &mut Editor) {
    if let Some(offer) = ed.projects.launch_offer() {
        ed.projects.offer = Some(offer);
    } else if !ed.projects.list().is_empty() {
        ed.ui.projects_open = true;
    }
}

/// After [`launch`], on a start with no file, link or embed: the first-run tour, unless it was
/// seen or the launch showed a draft to restore or the projects list (a returning user).
pub fn first_tour(ed: &mut Editor) {
    if ed.projects.offer.is_none() && !ed.ui.projects_open {
        ed.ui.first_tour();
    }
}

/// How a frame ended.
pub enum Drawn {
    /// A frame was presented; these are what the UI asked of the host.
    Yes(Vec<Action>, Box<egui::PlatformOutput>),
    /// The window has nothing to draw into (minimised or covered): the next draw waits for
    /// the window to be shown again.
    Hidden,
    /// The surface was not ready: try again shortly.
    Retry,
}

/// The editor and the surface it draws to.
pub struct Host {
    pub editor: Editor,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
}

impl Host {
    /// Configure `surface` (`gpu` was made for it) at `size` pixels and start the editor on
    /// `scene`. The scene is drawn as sRGB-encoded colour and egui blends in gamma space, as
    /// CSS does, so the surface is a non-sRGB format.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        gpu: Gpu,
        surface: wgpu::Surface<'static>,
        size: (u32, u32),
        present_mode: wgpu::PresentMode,
        scene: Scene,
        name: &str,
        ppp: f32,
        fonts: Option<FontBytes>,
    ) -> Result<Self, String> {
        let caps = surface.get_capabilities(&gpu.adapter);
        let format = caps.formats.iter().copied().find(|f| !f.is_srgb()).unwrap_or(caps.formats[0]);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.0.max(1),
            height: size.1.max(1),
            present_mode,
            desired_maximum_frame_latency: 1,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&gpu.device, &config);
        gpu.report_problems();
        let editor = Editor::new(gpu, scene, name, format, (config.width, config.height), ppp, fonts)?;
        Ok(Self { editor, surface, config })
    }

    /// The surface is `width` x `height` pixels, at `ppp` pixels per point.
    pub fn resize(&mut self, width: u32, height: u32, ppp: f32) {
        self.config.width = width.max(1);
        self.config.height = height.max(1);
        self.surface.configure(&self.editor.gpu.device, &self.config);
        self.editor.resize(self.config.width, self.config.height, ppp);
    }

    /// The display's pixels per point changed; the surface did not.
    pub fn rescale(&mut self, ppp: f32) {
        self.editor.resize(self.config.width, self.config.height, ppp);
    }

    /// The surface's size in pixels.
    pub fn size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    /// Draw a frame. `input` runs once a texture to draw into is in hand, so input waiting
    /// for a frame is not lost when none is; it gets the editor for what must happen just
    /// before the frame. `before_present` runs between the draw and the present.
    pub fn frame(&mut self, input: impl FnOnce(&mut Editor) -> egui::RawInput, before_present: impl FnOnce()) -> Drawn {
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.editor.gpu.device, &self.config);
                return Drawn::Retry;
            }
            wgpu::CurrentSurfaceTexture::Occluded => return Drawn::Hidden,
            _ => return Drawn::Retry,
        };
        let view = frame.texture.create_view(&Default::default());
        let input = input(&mut self.editor);
        let (actions, output) = self.editor.frame(input, &view);
        before_present();
        self.editor.gpu.queue.present(frame);
        Drawn::Yes(actions, Box::new(output))
    }

    /// The pointer is over something egui draws, so a wheel or pinch there is the UI's.
    pub fn over_ui(&self) -> bool {
        self.editor.ctx.is_pointer_over_egui()
    }

    /// A press or release goes to the UI when the pointer is over it or egui is holding the
    /// pointer (a drag that began there), else to the view.
    pub fn button(&mut self, button: Button, pressed: bool) {
        let ctx = &self.editor.ctx;
        let over_ui = ctx.is_pointer_over_egui() || ctx.egui_wants_pointer_input();
        self.editor.button(button, pressed, over_ui);
    }

    /// Zoom by wheel `lines`, unless the pointer is over the UI.
    pub fn scroll(&mut self, lines: f32) {
        if !self.over_ui() {
            self.editor.scroll(lines);
        }
    }

    /// Zoom by a trackpad pinch's `delta`, unless the pointer is over the UI.
    pub fn pinch(&mut self, delta: f32) {
        if !self.over_ui() {
            self.editor.pinch(delta);
        }
    }
}
