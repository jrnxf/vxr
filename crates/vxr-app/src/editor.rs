//! The editor, independent of the window: the scene on the GPU, the camera, the Hybrid UI
//! and the editing gestures. A host (the native window, or a headless run for screenshots)
//! feeds it pointer events in physical pixels and egui input, and gives it a target to draw to.

use glam::Vec3;
use vxr_core::Scene;
use vxr_core::history::At;
use vxr_core::material::Material;
use vxr_core::palette::SortKey;
use vxr_core::scene::SplitError;
use vxr_core::select::{Mode, MoveDrag, Transform};
use vxr_core::tools::{Brush, Gesture, Press, Shape, Target, Tool, plane_cell};
use vxr_mcp::Reply;
use vxr_render::{EditBox, Gpu, GpuMap, Guides, OrbitCamera, Preview, Renderer, brickmap_layout, gpu::now_ms};

use crate::agents::Agents;
use crate::assistant::{Assistant, Entry, Progress};
use crate::projects::{Projects, THUMB, Tick};
use crate::render::{EXPORT_SIZES, Export};
use crate::review::{Answer, Review, Script};
use crate::touch::Touches;
use crate::ui::{
    AccountRow, Action, AiAction, ChatView, EditRow, FontBytes, Hybrid, LayerRow, Named, ProjectRow, PublishRow,
    RestoreAsk, Stats, Sync, TourStep, TreeRow, group_thousands,
};

/// Input quiet for this long raises the preview's budget (spikes/preview/RESULTS.md).
const IDLE_MS: f64 = 300.0;

/// Size of a new, empty scene.
pub const NEW_SIZE: [u32; 3] = [128, 128, 128];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Button {
    Left,
    Right,
    Middle,
}

/// A select tool drag that is not on the selection: a box in pixels from the press.
#[derive(Clone, Copy, Debug)]
struct Marquee {
    start: [f32; 2],
    end: [f32; 2],
    /// What was under the press, for a click (no drag): select that colour.
    target: Option<Target>,
    mode: Mode,
}

/// Pointer travel, in pixels, below which a select press is a click.
const CLICK_PX: f32 = 4.0;

/// An object being dragged in world mode, on the plane across `axis` through the pressed
/// voxel. In world cells, since the world map moves under it as the object does.
#[derive(Clone, Copy, Debug)]
struct WorldDrag {
    /// The node moved: the object pressed, or the picked group holding it.
    object: usize,
    axis: usize,
    start: [i32; 3],
    /// How far the object has been moved so far.
    offset: [i32; 3],
}

/// The touch layout's scale: its points are this many of the mouse layout's, so the rail's
/// 34-point buttons become 44-point targets.
pub const TOUCH_SCALE: f32 = 1.3;

/// Movement below this many points is a finger resting (see `Touches`).
const TOUCH_SLOP: f32 = 10.0;

/// This machine, as the projects list names where a file is.
pub const HERE: &str = if cfg!(target_os = "macos") { "this Mac" } else { "this computer" };

/// A finger's change, from the host's touch events.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Finger {
    Down,
    Move,
    /// Lifted, or taken by the system.
    Up,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CamDrag {
    Orbit,
    Pan,
}

/// Where a host finds the embed viewer's files (see [`Editor::viewer`]).
pub type ViewerSource = Box<dyn FnMut() -> Result<Option<Vec<crate::files::File>>, String>>;

pub struct Editor {
    pub gpu: Gpu,
    pub scene: Scene,
    layout: wgpu::BindGroupLayout,
    map: GpuMap,
    pub renderer: Renderer,
    /// The live path-traced preview in the corner.
    pub preview: Preview,
    /// Whether the preview drew last frame and is up to date (showing it again restarts it).
    preview_shown: bool,
    /// When input last arrived (ms, `now_ms`).
    last_input: f64,
    pub cam: OrbitCamera,
    pub ctx: egui::Context,
    egui: egui_wgpu::Renderer,
    pub ui: Hybrid,
    /// Target size in pixels and pixels per point: the display's (`native_ppp`, what the host
    /// gives egui as its native pixels per point), times `TOUCH_SCALE` in the touch layout
    /// (egui's zoom factor).
    pub width: u32,
    pub height: u32,
    pub ppp: f32,
    pub native_ppp: f32,
    /// The fingers on the view, and the one pressing the UI (the host gives it to egui).
    touches: Touches,
    ui_touch: Option<u64>,
    /// A box brush was lifting when the current finger landed: its release places the box.
    touch_places: bool,
    /// The width in points the docked assistant takes from the right of the view, as the
    /// camera last allowed for: the scene stays centred in the space left over.
    ai_dock: f32,
    /// How long egui said it can wait before the next frame, as of the last one.
    egui_delay: std::time::Duration,
    gesture: Option<Gesture>,
    /// The selection being dragged, or a box being drawn, with the select tool.
    moving: Option<MoveDrag>,
    /// Where the selection drag was pressed and on what: released without travel it is a
    /// click, which selects that colour.
    move_press: Option<([f32; 2], Target)>,
    marquee: Option<Marquee>,
    world_drag: Option<WorldDrag>,
    /// The selection version and `map.fills` the renderer's selection mask was built at.
    sel_shown: (u64, u64),
    cam_drag: Option<CamDrag>,
    /// Pointer position in pixels, if it is over the view.
    pointer: Option<[f32; 2]>,
    cursor: Option<Target>,
    /// Space held: a drag pans.
    pub space: bool,
    palette: [[u8; 4]; 256],
    /// The materials the GPU has, to notice changes.
    materials: [Material; 256],
    frames: Vec<f64>,
    /// Where the scene was opened from or last saved to.
    pub path: Option<std::path::PathBuf>,
    /// The history position at the last open, new scene or save (see `History::position`).
    saved_at: u64,
    /// What an agent's `save` or `new_scene` asks of the host, handed over with the next
    /// frame's actions; agents wait until then ([`Editor::agent_busy`]).
    agent_host: Vec<Action>,
    /// An agent's `new_scene` that asked the user through the New scene confirm: the agent's
    /// connection, [`Editor::loads`] when it asked and, once the confirm closed, whether the
    /// user started the new scene.
    agent_new: Option<(u64, u64, Option<bool>)>,
    /// An agent's `rename_scene`: the agent's connection and, once the host ran it, how it
    /// went (the new name, or why not).
    agent_rename: Option<(u64, Option<Result<String, String>>)>,
    /// A rename the page is doing to the file behind its handle: the project and the name it
    /// asked for ([`crate::host::renamed_file`]).
    pub renaming: Option<(String, String)>,
    /// How many scenes were loaded (opened or started new), to tell which scene is shown.
    loads: u64,
    /// Seconds on a clock that runs without frames (the desktop's monotonic clock; the page sets
    /// its own), to stamp agent calls served while no frame draws (a minimised window).
    pub wall_clock: fn() -> f64,
    /// The egui time and the wall clock at the last frame.
    frame_at: (f64, f64),
    /// A PNG render export in progress (the corner pauses meanwhile).
    pub export: Option<Export>,
    /// The last finished export's PNG and size, for the host to save or download.
    pub exported: Option<(Vec<u8>, (u32, u32))>,
    /// The last finished embed poster (a PNG), for the host to write with the embed folder.
    pub embedded: Option<Vec<u8>>,
    /// A publish waiting for its poster to trace: the project, its name and the snapshot.
    publish_job: Option<(String, String, Vec<u8>)>,
    /// Whether a scene not published yet lets visitors open a copy (the publish dialog's
    /// switch before the first publish).
    pub publish_copy: bool,
    /// The last finished turntable's frames (PNGs, in order), for the host to write as a folder.
    pub turned: Option<Vec<Vec<u8>>>,
    /// Files a terminal agent's `export` made, for the host to hand over with its answer (the
    /// desktop app writes them into Downloads, the browser downloads them).
    pub agent_files: Vec<crate::files::File>,
    /// The connection whose render export runs (`export` with kind render): its answer
    /// waits for the export's end ([`Editor::take_agent_render`]).
    agent_render: Option<u64>,
    /// How that export ended, once it did.
    agent_rendered: Option<Result<String, String>>,
    /// The traced poster of an agent's embed (`export` with kind embed), until the viewer's
    /// files are here and the folder is made ([`Editor::take_agent_render`]).
    agent_poster: Option<Vec<u8>>,
    /// The folder [`Editor::agent_files`] go into as one (an agent's embed) instead of as
    /// loose files.
    pub agent_folder: Option<String>,
    /// The cells [`Editor::agent_files`] were made from, when they are an export of the
    /// agent's selection only.
    pub agent_selection: Option<Vec<[i32; 3]>>,
    /// Where the embed viewer's files come from, set by the host ([`Editor::viewer`]).
    pub embed_viewer: Option<ViewerSource>,
    /// Export sizes this GPU can render.
    export_fits: [bool; 4],
    /// The scene's map replacements and origin the GPU map was built at (see `Scene::reshapes`).
    shape: (u64, [i32; 3]),
    /// The object last edited, where Tab goes back to from world mode.
    last_object: Option<usize>,
    /// The AI change under review: staged on the scene, drawn as a ghost, with its card.
    /// While it is open nothing else edits the scene.
    pub review: Option<Review>,
    /// The review version and `map.fills` the ghost was built at, and the card's version
    /// with the assistant's.
    ghost_shown: Option<(u64, u64)>,
    card_shown: Option<(u64, u64)>,
    /// "Ask for changes" requests from the review card, which go to the assistant.
    pub asks: Vec<String>,
    /// The AI assistant: its conversation and the request in progress, through the review step.
    pub assistant: Assistant,
    /// The assistant version the panel shows.
    chat_shown: Option<u64>,
    /// Terminal agents editing the window through `vxr mcp --live`, and what they did.
    pub agents: Agents,
    /// The agents version and history position the Agents tab's ACTIVITY list shows.
    agents_shown: Option<(u64, u64)>,
    /// The projects list and the open scene's autosaved draft (in memory until the host
    /// gives it its store).
    pub projects: Projects,
    /// The optional account (in the browser) and the library its projects sync with.
    pub library: crate::sync::Library,
    /// The projects list was open last frame: opening it reads the list again.
    projects_shown: bool,
    /// The window is to close (the close confirm's Save or Don't save): the native host exits.
    pub quit: bool,
    /// What the save in progress changes beyond the edits (see
    /// [`crate::files::vox_bytes_noted`]), for the toast once the file is written.
    pub save_note: Option<String>,
    /// Help's demo tiles, made the first time Help shows and kept; nothing runs while it is
    /// closed. And whether Help was open last frame (closing it rewinds every demo).
    help_tiles: Option<crate::demo::Tiles>,
    help_was_open: bool,
    /// The tour card's demo, at the card's image size, and the step it showed last frame (a
    /// new step or the tour's end rewinds it).
    tour_tiles: Option<crate::demo::Tiles>,
    tour_was: Option<usize>,
    /// While the tour card shows: the room it leaves (points) and the camera last frame, and
    /// whether the user has moved the camera since the scene was framed in that room.
    tour_framed: Option<(egui::Rect, OrbitCamera, bool)>,
}

/// Whether a review has nothing in it: no step and no change.
fn review_empty(r: &Review, scene: &Scene) -> bool {
    r.session.steps().is_empty() && r.session.changes(scene) == Default::default()
}

/// What may run while an AI change is under review: the view, and the review itself.
fn review_allows(a: &Action) -> bool {
    matches!(
        a,
        Action::Frame
            | Action::FrameSelection
            | Action::ResetCamera
            | Action::Zoom(_)
            | Action::Snap(_)
            | Action::Ortho(_)
            | Action::GoToView(_)
            | Action::CancelExport
            | Action::ApplyReview
            | Action::DiscardReview
            | Action::DropStep(..)
            | Action::ReviewBefore(_)
            | Action::AllowMore
            | Action::StopHeld
            | Action::AllowAgents(_)
            | Action::ReviewAgents(_)
            | Action::PairBridge
            | Action::DismissAgentsError
            | Action::RegenerateToken
            | Action::StopAgent(_)
            | Action::StopAgents
            | Action::CloseDiscard
    )
}

const REVIEW_AGENT: &str = "The user is reviewing an AI change in vxr: call again once they apply or discard it.";

const REVIEW_FIRST: &str = "Apply or discard the AI change first";

const AGENTS_FIRST: &str = "Apply or discard the agents' change first";

impl Editor {
    pub fn new(
        gpu: Gpu,
        scene: Scene,
        name: &str,
        format: wgpu::TextureFormat,
        size: (u32, u32),
        ppp: f32,
        fonts: Option<FontBytes>,
    ) -> Result<Self, String> {
        let layout = brickmap_layout(&gpu.device);
        let mut scene = scene;
        scene.map.track_dirty(true);
        let map = GpuMap::new(&gpu.device, &gpu.queue, &layout, &scene.map, &scene.palette)?;
        let (width, height) = (size.0.max(1), size.1.max(1));
        let renderer = Renderer::new(&gpu.device, &layout, format, width, height, false);
        let mut preview = Preview::new(&gpu.device, &gpu.queue, &layout, &scene.palette, gpu.timestamps);
        preview.set_materials(&gpu.queue, &scene.materials);
        let egui = egui_wgpu::Renderer::new(&gpu.device, format, egui_wgpu::RendererOptions::default());
        let ctx = egui::Context::default();
        crate::ui::install(&ctx, fonts);
        let ui = Hybrid::new(scene.palette, used(&scene), name);
        let (palette, materials) = (scene.palette, scene.materials);
        let mut e = Self {
            gpu,
            scene,
            layout,
            map,
            renderer,
            preview,
            preview_shown: false,
            last_input: 0.0,
            cam: OrbitCamera::framing(Vec3::ZERO, Vec3::ONE),
            ctx,
            egui,
            ui,
            width,
            height,
            ppp,
            native_ppp: ppp,
            touches: Touches::new(TOUCH_SLOP * ppp),
            ui_touch: None,
            touch_places: false,
            ai_dock: 0.0,
            egui_delay: std::time::Duration::ZERO,
            gesture: None,
            moving: None,
            move_press: None,
            marquee: None,
            world_drag: None,
            sel_shown: (u64::MAX, 0),
            cam_drag: None,
            pointer: None,
            cursor: None,
            space: false,
            palette,
            materials,
            frames: Vec::new(),
            path: None,
            saved_at: 0,
            agent_host: Vec::new(),
            agent_new: None,
            agent_rename: None,
            renaming: None,
            loads: 0,
            wall_clock: default_wall_clock,
            frame_at: (0.0, 0.0),
            export: None,
            exported: None,
            embedded: None,
            publish_job: None,
            publish_copy: true,
            turned: None,
            agent_files: Vec::new(),
            agent_render: None,
            agent_rendered: None,
            agent_poster: None,
            agent_folder: None,
            agent_selection: None,
            embed_viewer: None,
            export_fits: [false; 4],
            shape: (0, [0; 3]),
            last_object: None,
            review: None,
            ghost_shown: None,
            card_shown: None,
            asks: Vec::new(),
            assistant: Assistant::default(),
            chat_shown: None,
            agents: Agents::default(),
            agents_shown: None,
            projects: Projects::default(),
            library: crate::sync::Library::default(),
            projects_shown: false,
            quit: false,
            save_note: None,
            help_tiles: None,
            help_was_open: false,
            tour_tiles: None,
            tour_was: None,
            tour_framed: None,
        };
        e.shape = (e.scene.reshapes(), e.scene.origin);
        e.mark_saved();
        e.export_fits = EXPORT_SIZES.map(|(w, h)| Preview::fits(&e.gpu.device, w, h));
        e.frame_scene();
        Ok(e)
    }

    /// Replace the scene (after Open), reframing the camera.
    pub fn load(&mut self, scene: Scene, name: &str) -> Result<(), String> {
        // The edits since the last draft are kept before another scene takes their place.
        self.flush_draft();
        self.loads += 1;
        // A change under review belongs to the scene it was staged on.
        self.assistant.stop(now_ms() / 1000.0);
        self.assistant.stop_ask = false;
        if let Some(r) = self.review.take().filter(|r| r.agents.is_some()) {
            // The agents hear that their edits that waited are gone.
            self.agents.discard_review(&mut self.scene, r);
        }
        // Agent edits name steps of the scene they were made on.
        self.agents.clear();
        let mut scene = scene;
        scene.map.track_dirty(true);
        self.map = GpuMap::new(&self.gpu.device, &self.gpu.queue, &self.layout, &scene.map, &scene.palette)?;
        self.palette = scene.palette;
        self.preview.set_palette(&self.gpu.queue, &self.palette);
        self.materials = scene.materials;
        self.preview.set_materials(&self.gpu.queue, &self.materials);
        self.preview.restart();
        self.export = None;
        self.embedded = None;
        self.turned = None;
        self.agent_poster = None;
        self.shape = (scene.reshapes(), scene.origin);
        self.scene = scene;
        self.last_object = None;
        self.ui.scene_name = name.into();
        self.gesture = None;
        self.moving = None;
        self.marquee = None;
        self.world_drag = None;
        self.sel_shown = (u64::MAX, 0);
        self.cursor = None;
        self.ui.confirm_new = false;
        self.ui.confirm_close = false;
        self.mark_saved();
        self.projects.reset(self.scene.history().position());
        self.frame_scene();
        Ok(())
    }

    /// How many times another scene replaced the open one ([`Editor::load`]).
    pub fn loads(&self) -> u64 {
        self.loads
    }

    /// The scene is saved as it stands now: New asks again only after another edit or undo.
    pub fn mark_saved(&mut self) {
        self.saved_at = self.scene.history().position();
    }

    /// The scene was saved as it stood at history `position` (a save the browser finished
    /// later): edits since then are still unsaved.
    pub fn mark_saved_at(&mut self, position: u64) {
        self.saved_at = position;
    }

    /// The scene is not saved as it stands (a restored draft, a save that did not happen).
    pub fn mark_unsaved(&mut self) {
        self.saved_at = u64::MAX;
    }

    /// Whether the scene has edits not yet saved.
    pub fn is_unsaved(&self) -> bool {
        self.scene.history().position() != self.saved_at
    }

    /// Write the open scene's draft, whatever the wait: its `.vox` and a thumbnail.
    pub fn write_draft(&mut self) {
        let position = self.scene.history().position();
        let vox = match crate::files::vox_bytes(&self.scene) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("vxr: could not keep a draft: {e}");
                return;
            }
        };
        let thumb = vxr_ops::look::thumbnail(&self.scene, THUMB).ok();
        self.projects.write_draft(&self.ui.scene_name, &vox, thumb.as_deref(), position);
        for name in std::mem::take(&mut self.projects.evicted) {
            self.ui.toast(&self.ctx, format!("Storage is full: deleted the unsaved edits to {name}"));
        }
    }

    /// Write the draft now when the scene has edits newer than it: before another scene
    /// replaces this one, or the window or page goes.
    pub fn flush_draft(&mut self) {
        if self.projects.behind(self.scene.history().position(), self.saved_at) {
            self.write_draft();
        }
    }

    /// What the projects list and the restore prompt show.
    fn show_projects(&mut self) {
        let now = self.projects.now();
        self.ui.restore = self.projects.offer.as_ref().map(|o| RestoreAsk {
            name: o.name.clone(),
            when: crate::projects::ago(now, o.saved),
            changed: o.changed,
        });
        // The top bar's account control and the Cmd-K account commands read this with the
        // list shut too.
        let busy = self.library.signing_in();
        self.ui.sign_in.app = self.library.native;
        self.ui.account = match &self.library.account {
            crate::sync::Account::Off => None,
            crate::sync::Account::Out => Some(AccountRow {
                signed_in: false,
                email: None,
                sync: Sync::Synced,
                scenes: 0,
                busy,
                used: 0,
                cap: 0,
                can_add: false,
                exporting: false,
                deleting: false,
            }),
            crate::sync::Account::In(u) => {
                let kept: Vec<_> = self.projects.list().iter().filter_map(|p| p.library(&u.id)).collect();
                let sync = if self.library.syncing() {
                    Sync::Syncing
                } else if kept.iter().any(|c| c.dirty) {
                    Sync::Waiting
                } else {
                    Sync::Synced
                };
                Some(AccountRow {
                    signed_in: true,
                    email: u.email.clone(),
                    sync,
                    scenes: kept.len(),
                    busy,
                    used: u.usage,
                    cap: u.limit,
                    can_add: !self
                        .projects
                        .current
                        .as_ref()
                        .and_then(|id| self.projects.get(id))
                        .is_some_and(|p| p.library(&u.id).is_some()),
                    exporting: self.library.exporting(),
                    deleting: self.library.deleting(),
                })
            }
        };
        self.ui.publish = self.ui.publish_open.then(|| {
            let share = self.projects.current.as_deref().and_then(|id| self.library.share(&self.projects, id));
            PublishRow {
                name: self.ui.scene_name.clone(),
                url: share.map(|s| s.url.clone()),
                copy: share.map_or(self.publish_copy, |s| s.copy),
                busy: self.publish_job.is_some() || self.library.publishing(),
            }
        });
        let opening = self.ui.projects_open && !self.projects_shown;
        self.projects_shown = self.ui.projects_open;
        if !self.ui.projects_open {
            return;
        }
        if opening {
            // Another window may have changed the list since.
            self.projects.refresh();
        }
        let current = self.projects.current.clone();
        let unsaved = self.ui.unsaved;
        let user = self.library.account.user().map(|u| u.id.clone());
        let library = &self.library;
        // On the desktop each row says where the project lives: a file on this machine, the
        // library, or both, and which copy is newer.
        let files = self.projects.files();
        let rows: Vec<(String, ProjectRow)> = self
            .projects
            .list()
            .iter()
            .map(|p| {
                let here = current.as_ref() == Some(&p.id);
                let ago = crate::projects::ago(now, p.edited);
                let when = match user.as_deref().map(|u| p.library(u)) {
                    None => ago,
                    Some(None) if files && p.path.is_some() => format!("{ago} · {HERE}"),
                    Some(None) => ago,
                    Some(Some(_)) if p.stub() => format!("{ago} · in library"),
                    Some(Some(c)) if c.dirty || library.uploading(&p.id) => {
                        if files {
                            format!("{ago} · newer on {HERE}")
                        } else {
                            format!("{ago} · not in library yet")
                        }
                    }
                    Some(Some(c)) if c.behind() => format!("{ago} · newer in library"),
                    Some(Some(_)) if files && p.path.is_some() => format!("{ago} · {HERE} and library"),
                    Some(Some(_)) => format!("{ago} · library"),
                };
                let row = ProjectRow {
                    name: p.name.clone(),
                    when,
                    unsaved: p.draft.is_some() || (here && unsaved),
                    current: here,
                    thumb: None,
                    public: library.share(&self.projects, &p.id).is_some(),
                };
                (p.id.clone(), row)
            })
            .collect();
        self.ui.projects = rows
            .into_iter()
            .map(|(id, row)| ProjectRow { thumb: self.projects.texture(&self.ctx, &id), ..row })
            .collect();
        self.ui.storage = (self.projects.usage(), crate::projects::CAP);
    }

    /// Each frame: write the draft once the edits have rested, or drop it when undo went back
    /// to the saved scene.
    fn autosave(&mut self) {
        let busy = self.agent_busy() || self.review.is_some();
        match self.projects.tick(self.scene.history().position(), self.saved_at, self.frame_at.0, busy) {
            Tick::Idle => {}
            Tick::Write => self.write_draft(),
            Tick::Drop => {
                if let Some(id) = self.projects.current.clone() {
                    self.projects.drop_draft(&id);
                }
            }
        }
    }

    /// Start a blank scene exactly as launching with no file does: the default size, palette
    /// and camera, no history, selection or path.
    pub fn new_scene(&mut self) {
        // Its edits were just given up (the confirm said so): their draft goes too.
        if let Some(id) = self.projects.current.clone()
            && self.projects.current_draft().is_some()
        {
            self.projects.drop_draft(&id);
        }
        // Nothing of them is left to draft as the blank scene takes their place.
        self.mark_saved();
        // Cannot fail for an empty map of the default size.
        let _ = self.load(Scene::new(NEW_SIZE), "Untitled");
        self.cam = OrbitCamera::framing(Vec3::ZERO, Vec3::ONE);
        self.frame_scene();
        self.path = None;
        self.ui.bounds_panel = None;
        self.ui.toast(&self.ctx, "New scene");
    }

    /// The target's new size in pixels, with the display's pixels per point.
    pub fn resize(&mut self, width: u32, height: u32, ppp: f32) {
        let (width, height) = (width.max(1), height.max(1));
        self.renderer.resize(&self.gpu.device, width, height);
        (self.width, self.height, self.native_ppp) = (width, height, ppp);
        self.ppp = ppp * if self.ui.touch { TOUCH_SCALE } else { 1.0 };
        self.touches.set_slop(TOUCH_SLOP * self.ppp);
    }

    /// Switch to the touch layout (a bottom dock, larger targets and touch gestures) or back
    /// to the mouse layout. The host calls it when the screen is touch-first or a finger
    /// lands, and the mouse layout comes back with a mouse press.
    pub fn set_touch(&mut self, on: bool) {
        if self.ui.touch != on {
            self.ui.touch = on;
            self.ctx.set_zoom_factor(if on { TOUCH_SCALE } else { 1.0 });
            self.resize(self.width, self.height, self.native_ppp);
        }
    }

    /// Finger `id` touched, moved or lifted at `p` (pixels). True when the view takes it as a
    /// gesture; false when it is the UI's, and the host passes it to egui as the pointer.
    pub fn touch(&mut self, id: u64, phase: Finger, p: [f32; 2]) -> bool {
        self.touch_at(id, phase, p, now_ms())
    }

    /// `touch` at time `t` (ms).
    pub fn touch_at(&mut self, id: u64, phase: Finger, p: [f32; 2], t: f64) -> bool {
        self.last_input = t;
        if self.ui_touch == Some(id) {
            if phase == Finger::Up {
                self.ui_touch = None;
            }
            return false;
        }
        if phase == Finger::Down && self.ui_touch.is_none() && self.touches.count() == 0 {
            let at = egui::pos2(p[0], p[1]) / self.ctx.pixels_per_point();
            if self.ctx.layer_id_at(at).is_some_and(|l| l.order != egui::Order::Background) {
                self.ui_touch = Some(id);
                return false;
            }
        }
        let gestures = match phase {
            Finger::Down => self.touches.start(id, p, t),
            Finger::Move => self.touches.moved(id, p, t),
            Finger::Up => self.touches.end(id, p, t),
        };
        for g in gestures {
            self.gesture_input(g);
        }
        true
    }

    fn gesture_input(&mut self, g: crate::touch::Gesture) {
        use crate::touch::Gesture as G;
        match g {
            G::Press(p) => {
                self.pointer_moved(Some(p));
                // A lifting box's height follows the finger, and its release places it.
                self.touch_places = self.lifting();
                if !self.touch_places {
                    self.button(Button::Left, true, false);
                }
            }
            // A finger that has not moved does not move the drag: a mouse sends no move then
            // either, and the drag's plane (through the middle of the first cell) can round a
            // repeated move into the next cell.
            G::Drag(p) => {
                if self.pointer != Some(p) {
                    self.pointer_moved(Some(p));
                }
            }
            G::Release(p) => {
                if self.pointer != Some(p) {
                    self.pointer_moved(Some(p));
                }
                if std::mem::take(&mut self.touch_places) {
                    self.place_box();
                } else {
                    self.button(Button::Left, false, false);
                }
                // No hover on a touch screen: the cursor goes with the finger, unless a box's
                // height still follows it.
                if !self.lifting() {
                    self.pointer_moved(None);
                }
            }
            G::Orbit(d) => {
                self.cam.orbit(d[0], d[1]);
                self.ui.tour_did(TourStep::Look);
            }
            G::Pan(d) => {
                let from = self.cam;
                self.cam.pan(d[0], d[1], self.height as f32);
                self.bound_camera(&from);
                self.ui.tour_did(TourStep::Look);
            }
            G::Pinch { scale, at } => {
                self.ui.tour_did(TourStep::Look);
                let (o, d) = self.ray(at);
                let hit = self.scene.map.raycast(o, d, 1e5).map(|h| Vec3::from(o) + Vec3::from(d) * h.t);
                self.zoom(scale.max(0.01).ln() / -0.88f32.ln(), hit);
            }
            G::Undo => self.undo(),
        }
    }

    /// The box the camera frames: the voxels, or the floor of an empty scene.
    fn scene_box(&self) -> (Vec3, Vec3) {
        let (lo, hi) = match self.scene.map.occupied_bounds() {
            Some(b) => b,
            None => {
                let s = self.scene.map.size_voxels();
                let f = self.scene.floor.max(0) as u32;
                ([0, f, 0], [s[0], f + 1, s[2]])
            }
        };
        let v = |a: [u32; 3]| Vec3::new(a[0] as f32, a[1] as f32, a[2] as f32);
        (v(lo), v(hi))
    }

    /// Keep the camera near the model after a pan or zoom from `from`: inside its bounds (the
    /// box the bounds frame draws) and whatever `scene_box` frames, so a small model in large
    /// bounds still leaves all of them to move over.
    fn bound_camera(&mut self, from: &OrbitCamera) {
        let (lo, hi) = self.scene_box();
        let s = self.scene.map.size_voxels();
        let size = Vec3::new(s[0] as f32, s[1] as f32, s[2] as f32);
        self.cam.bound(lo.min(Vec3::ZERO), hi.max(size), from);
    }

    /// The view's width in pixels left of the docked assistant.
    fn free_width(&self) -> f32 {
        (self.width as f32 - self.ai_dock * self.ppp).max(1.0)
    }

    /// Move the camera sideways so the view's middle sits `px` pixels further left: the
    /// scene's centre stays in the middle of the space the docked assistant leaves.
    fn shift_left(&mut self, px: f32) {
        self.cam.pan(-px, 0.0, self.height as f32);
    }

    /// Frame a box from the current angle and projection, in the space left of the docked
    /// assistant.
    fn frame_box(&mut self, lo: Vec3, hi: Vec3) {
        let aspect = self.free_width() / self.height as f32;
        self.cam.target = (lo + hi) * 0.5;
        self.cam.fit(lo, hi, aspect, 0.9);
        self.shift_left(self.ai_dock * self.ppp / 2.0);
    }

    /// Frame the model (or the floor of an empty scene), like MagicaVoxel's recenter. Keeps
    /// the angle and the projection.
    pub fn frame_scene(&mut self) {
        let (lo, hi) = self.scene_box();
        self.frame_box(lo, hi);
    }

    /// Frame the selected voxels, or the scene when nothing is selected.
    pub fn frame_selection(&mut self) {
        match self.scene.selection_bounds() {
            Some((lo, hi)) => {
                let v = |a: [i32; 3]| Vec3::new(a[0] as f32, a[1] as f32, a[2] as f32);
                self.frame_box(v(lo), v(hi) + Vec3::ONE);
            }
            None => self.frame_scene(),
        }
    }

    /// Orbit around the voxel under `p` (pixels) from now on: the camera turns to look at it
    /// from where it is, so the view centres on it. Nothing happens off the voxels.
    pub fn orbit_around(&mut self, p: [f32; 2]) {
        let (o, d) = self.ray(p);
        let Some(h) = self.scene.map.raycast(o, d, 1e5) else { return };
        let point = Vec3::from(o) + Vec3::from(d) * h.t;
        let eye = self.cam.eye();
        let back = eye - point;
        self.cam.target = point;
        self.cam.distance = back.length().max(1.0);
        self.cam.yaw = back.x.atan2(back.z);
        self.cam.pitch = (back.y / self.cam.distance).clamp(-1.0, 1.0).asin();
    }

    /// The armed focus pick: put the voxel (or ground) under pixel `p` in focus, as the Render
    /// panel's focus. A click on nothing keeps it armed for another try.
    pub fn focus_at(&mut self, p: [f32; 2]) {
        let (o, d) = self.ray(p);
        let Some(f) = self.scene.target(o, d).and_then(|t| crate::render::focus_on(&self.cam, t.voxel)) else {
            self.ui.toast(&self.ctx, "Nothing there to focus on: click a voxel or the ground, or press Esc");
            return;
        };
        self.ui.focus_pick = false;
        self.ui.render.focus = f;
        let off = if self.ui.render.blur <= 0.0 {
            ". Depth of field is off: raise it in the Render panel to see the blur"
        } else {
            ""
        };
        self.ui.toast(&self.ctx, format!("Focus set to {f:.2}× target{off}"));
    }

    /// How much of the scene's box the view shows: the share of its projected rectangle on
    /// screen, and its height as a share of the view's (for the checks).
    pub fn scene_in_view(&self) -> (f32, f32) {
        let (lo, hi) = self.scene_box();
        self.box_in_view(lo, hi)
    }

    /// The screen box of the scene's voxels (or an empty scene's floor) in pixels, as
    /// `[left, top, right, bottom]`. Meant for a camera outside the box (a corner behind the
    /// camera has no place on screen).
    pub fn scene_on_screen(&self) -> [f32; 4] {
        let (lo, hi) = self.scene_box();
        let (w, h) = (self.width as f32, self.height as f32);
        let vp = self.cam.view_proj(w / h);
        let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for i in 0..8 {
            let pick = |a: usize, bit: usize| if i & bit == 0 { lo[a] } else { hi[a] };
            let c = vp * Vec3::new(pick(0, 1), pick(1, 2), pick(2, 4)).extend(1.0);
            let (x, y) = ((c.x / c.w + 1.0) * 0.5 * w, (1.0 - c.y / c.w) * 0.5 * h);
            b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
        }
        b
    }

    /// How much of the box `lo`..`hi` the view shows, as `scene_in_view`.
    pub fn box_in_view(&self, lo: Vec3, hi: Vec3) -> (f32, f32) {
        let vp = self.cam.view_proj(self.width as f32 / self.height as f32);
        let (mut x0, mut x1, mut y0, mut y1) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
        for i in 0..8 {
            let c = Vec3::new(
                if i & 1 == 0 { lo.x } else { hi.x },
                if i & 2 == 0 { lo.y } else { hi.y },
                if i & 4 == 0 { lo.z } else { hi.z },
            );
            let p = vp * c.extend(1.0);
            if p.w <= 0.0 {
                return (0.0, 0.0);
            }
            let (x, y) = (p.x / p.w, p.y / p.w);
            (x0, x1, y0, y1) = (x0.min(x), x1.max(x), y0.min(y), y1.max(y));
        }
        let area = (x1 - x0) * (y1 - y0);
        let shown = (x1.min(1.0) - x0.max(-1.0)).max(0.0) * (y1.min(1.0) - y0.max(-1.0)).max(0.0);
        (if area > 0.0 { shown / area } else { 0.0 }, (y1.min(1.0) - y0.max(-1.0)).max(0.0) / 2.0)
    }

    /// Move the camera to the view saved in slot `slot` (0 to 9). False, leaving the camera,
    /// when the slot is empty.
    pub fn go_to_view(&mut self, slot: i32) -> bool {
        let Some(v) = self.scene.saved_view(slot) else { return false };
        let o = self.scene.origin.map(|a| a as f32);
        self.cam.target = Vec3::from(v.target) - Vec3::from(o);
        (self.cam.yaw, self.cam.pitch, self.cam.distance, self.cam.ortho) = (v.yaw, v.pitch, v.distance, v.ortho);
        true
    }

    /// Save the camera's view into slot `slot` (0 to 9) as one undo step.
    pub fn save_view(&mut self, slot: i32) -> bool {
        let o = self.scene.origin.map(|a| a as f32);
        let c = &self.cam;
        let v = vxr_core::views::SavedView {
            target: (c.target + Vec3::from(o)).into(),
            yaw: c.yaw,
            pitch: c.pitch,
            distance: c.distance,
            ortho: c.ortho,
        };
        self.scene.save_view(slot, v, c.fov_y.to_degrees())
    }

    /// Back to the starting view: the home angle in perspective, framing the scene.
    pub fn reset_camera(&mut self) {
        let (lo, hi) = self.scene_box();
        self.cam = OrbitCamera::framing_aspect(lo, hi, self.free_width() / self.height as f32);
        self.shift_left(self.ai_dock * self.ppp / 2.0);
    }

    /// Zoom a step about the middle of the view (the on-screen buttons, Cmd-= and Cmd--).
    pub fn zoom_step(&mut self, zoom_in: bool) {
        self.zoom(if zoom_in { 2.0 } else { -2.0 }, None);
    }

    /// Zoom by `notches` toward `toward`, kept near the model.
    fn zoom(&mut self, notches: f32, toward: Option<Vec3>) {
        let from = self.cam;
        self.cam.zoom(notches, toward);
        self.bound_camera(&from);
    }

    /// What the pointer is over, if anything.
    pub fn cursor(&self) -> Option<Target> {
        self.cursor
    }

    fn ray(&self, p: [f32; 2]) -> ([f32; 3], [f32; 3]) {
        let (o, d) = self.cam.ray(p[0], p[1], self.width as f32, self.height as f32);
        (o.to_array(), d.to_array())
    }

    fn brush(&self) -> Brush {
        Brush {
            tool: self.ui.effective_tool(),
            shape: self.ui.shape,
            mirror: self.ui.mirror_axes(),
            lock: self.ui.lock,
            color: self.ui.slot,
            size: self.ui.size,
            inside: self.ui.inside,
        }
    }

    /// The pointer moved to `p` (pixels), or left the view (`None`).
    pub fn pointer_moved(&mut self, p: Option<[f32; 2]>) {
        self.last_input = now_ms();
        let last = self.pointer;
        self.pointer = p;
        let Some(p) = p else {
            self.cursor = None;
            return;
        };
        if let (Some(drag), Some(last)) = (self.cam_drag, last) {
            let (dx, dy) = (p[0] - last[0], p[1] - last[1]);
            if dx != 0.0 || dy != 0.0 {
                self.ui.tour_did(TourStep::Look);
            }
            match drag {
                CamDrag::Orbit => self.cam.orbit(dx, dy),
                CamDrag::Pan => {
                    let from = self.cam;
                    self.cam.pan(dx, dy, self.height as f32);
                    self.bound_camera(&from);
                }
            }
            return;
        }
        let (o, d) = self.ray(p);
        if let Some(m) = &mut self.marquee {
            m.end = p;
            return;
        }
        if let Some(g) = self.world_drag {
            self.drag_object(g, o, d);
            return;
        }
        if let Some(g) = &mut self.moving {
            if let Some(c) = plane_cell(o, d, g.axis, g.layer) {
                g.move_to(&mut self.scene, c);
            }
            return;
        }
        if let Some(g) = &mut self.gesture {
            if g.lifting {
                if let Some(h) = g.lift_cell(o, d) {
                    g.lift_to(&mut self.scene, h);
                }
                return;
            }
            let cell = if g.on_plane() {
                plane_cell(o, d, g.axis, g.layer)
            } else {
                self.scene.target(o, d).filter(|t| !t.ground).map(|t| t.voxel)
            };
            if let Some(c) = cell {
                g.move_to(&mut self.scene, c);
            }
            return;
        }
        self.cursor = self.scene.target(o, d);
    }

    /// A mouse button changed. `over_ui` is true when egui has the pointer.
    pub fn button(&mut self, b: Button, pressed: bool, over_ui: bool) {
        self.last_input = now_ms();
        if !pressed {
            if b == Button::Left {
                if let Some(mut g) = self.gesture.take() {
                    // A box's base is drawn: its height follows the pointer until a click.
                    g.lift();
                    if g.lifting {
                        self.gesture = Some(g);
                    } else {
                        g.release(&mut self.scene);
                        self.tour_drew();
                    }
                }
                if let Some(g) = self.moving.take() {
                    let still = g.offset == [0; 3];
                    if !still {
                        self.ui.tour_did(TourStep::Move);
                    }
                    g.release(&mut self.scene);
                    if let (true, Some((at, t)), Some(p)) = (still, self.move_press.take(), self.pointer)
                        && (p[0] - at[0]).abs() < CLICK_PX
                        && (p[1] - at[1]).abs() < CLICK_PX
                    {
                        self.scene.select_region(&t, self.ui.region, Mode::Replace);
                    }
                }
                if let Some(m) = self.marquee.take() {
                    self.finish_marquee(m);
                }
                if self.world_drag.take().is_some() {
                    self.scene.commit();
                }
            }
            self.cam_drag = None;
            return;
        }
        if b == Button::Left && self.lifting() {
            self.place_box();
            return;
        }
        if over_ui
            || self.gesture.as_ref().is_some_and(|g| !g.lifting)
            || self.moving.is_some()
            || self.marquee.is_some()
            || self.world_drag.is_some()
            || self.cam_drag.is_some()
        {
            return;
        }
        if b == Button::Left && self.ui.focus_pick {
            if let Some(p) = self.pointer {
                self.focus_at(p);
            }
            return;
        }
        // As MagicaVoxel: X-click orbits around the voxel clicked from then on.
        if b == Button::Left && self.ctx.input(|i| i.key_down(egui::Key::X)) {
            if let Some(p) = self.pointer {
                self.orbit_around(p);
            }
            return;
        }
        let (shift, _) = self.ui.modifiers();
        self.cam_drag = match b {
            // As MagicaVoxel: right-drag orbits, middle-drag and Space with either button pan.
            Button::Right if shift || self.space => Some(CamDrag::Pan),
            Button::Right => Some(CamDrag::Orbit),
            Button::Middle => Some(CamDrag::Pan),
            Button::Left if self.space => Some(CamDrag::Pan),
            Button::Left => None,
        };
        if b != Button::Left || self.space {
            return;
        }
        if self.review.is_some() {
            return self.ui.toast(&self.ctx, REVIEW_FIRST);
        }
        // A colour edit still open (a field not yet applied) is its own undo step.
        self.scene.commit();
        let Some(p) = self.pointer else { return };
        let (o, d) = self.ray(p);
        if self.scene.at() == At::World {
            self.press_world(self.scene.target(o, d));
            return;
        }
        if self.ui.tool == Tool::Select {
            self.press_select(p, self.scene.target(o, d));
            return;
        }
        let Some(t) = self.scene.target(o, d) else { return };
        match self.scene.press(self.brush(), t) {
            Press::Picked(v) => {
                self.ui.slot = v;
                let c = self.scene.palette[v as usize];
                self.ui.toast(&self.ctx, format!("Picked #{:02X}{:02X}{:02X}", c[0], c[1], c[2]));
            }
            Press::Drag(g) => self.gesture = Some(g),
            Press::Done(_) => self.tour_drew(),
            Press::NoPattern => self.ui.toast(&self.ctx, "Copy a selection first: the pattern brush stamps it"),
            Press::Nothing => {}
        }
    }

    /// A stroke or shape was drawn: with Add, the tour's first step is done.
    fn tour_drew(&mut self) {
        if self.ui.tool == Tool::Add {
            self.ui.tour_did(TourStep::Add);
        }
    }

    /// Whether a box brush's height follows the pointer, waiting for a click or Enter.
    pub fn lifting(&self) -> bool {
        self.gesture.as_ref().is_some_and(|g| g.lifting)
    }

    /// Place the box whose height is being set, as one undo step with its base.
    pub fn place_box(&mut self) {
        if let Some(g) = self.gesture.take_if(|g| g.lifting) {
            g.release(&mut self.scene);
            if self.ui.tool == Tool::Add {
                self.ui.tour_did(TourStep::Box);
            }
            self.tour_drew();
        }
    }

    /// Drop the box whose height is being set, base and all (Escape).
    pub fn cancel_box(&mut self) {
        if self.gesture.take_if(|g| g.lifting).is_some() {
            self.scene.revert_voxels();
            self.scene.commit();
        }
    }

    /// A press in world mode, with any tool: pick the object under it and start dragging it
    /// on the plane of the face pressed, or pick nothing. A press on an object of the picked
    /// group keeps the group picked and drags the whole group.
    fn press_world(&mut self, t: Option<Target>) {
        let t = t.filter(|t| !t.ground);
        let object = t.and_then(|t| self.scene.object_at(t.voxel)).map(|o| {
            let group = self.scene.picked().filter(|&p| self.scene.world().unwrap().model_of(p).is_none());
            group.filter(|&g| self.scene.world().unwrap().objects_under(g).contains(&o)).unwrap_or(o)
        });
        self.scene.pick(object);
        if let (Some(t), Some(object)) = (t, object) {
            let axis = t.normal.iter().position(|&n| n != 0).unwrap_or(1);
            self.world_drag = Some(WorldDrag { object, axis, start: self.scene.to_world(t.voxel), offset: [0; 3] });
        }
    }

    /// Move the object being dragged to where the ray crosses its drag plane, as part of one
    /// undo step, and keep the camera on the same world point as the world map moves.
    fn drag_object(&mut self, g: WorldDrag, o: [f32; 3], d: [f32; 3]) {
        let layer = g.start[g.axis] - self.scene.origin[g.axis];
        let Some(c) = plane_cell(o, d, g.axis, layer) else { return };
        let q = self.scene.to_world(c);
        let mut offset: [i32; 3] = std::array::from_fn(|a| q[a] - g.start[a]);
        offset[g.axis] = 0;
        let step: [i32; 3] = std::array::from_fn(|a| offset[a] - g.offset[a]);
        if step == [0; 3] || self.scene.move_in_world(g.object, step).is_none() {
            return;
        }
        self.world_drag = Some(WorldDrag { offset, ..g });
        if self.scene.reshapes() != self.shape.0 {
            self.reshaped();
        }
    }

    /// A selection action in world mode, where it acts on the picked object: arrows and
    /// Move nudge it, Delete removes it, Deselect and Escape pick nothing. Voxel actions
    /// say to Tab into an object first.
    fn world_action(&mut self, a: Action) {
        let picked = self.scene.picked();
        let picks = self.scene.picks();
        if picks.len() > 1 {
            return self.world_action_on_picks(a, picks);
        }
        let s = &mut self.scene;
        match (a, picked) {
            (Action::Deselect, _) => {
                s.pick(None);
            }
            (Action::Transform(Transform::Move(d)), Some(i)) => {
                if s.edit_world(|w| w.move_by(i, d)).is_err() {
                    self.ui.toast(&self.ctx, "No room in the scene for that");
                }
            }
            (Action::Transform(t @ (Transform::Rotate(axis) | Transform::Flip(axis))), Some(i)) => {
                let name = node_name(s.world().unwrap(), i);
                let turn = matches!(t, Transform::Rotate(_));
                let axis = ["X", "Y", "Z"][axis.min(2)];
                let msg = match s.edit_world(|w| w.transform(i, t)) {
                    Ok(true) if turn => format!("Rotated {name} about {axis}"),
                    Ok(true) => format!("Flipped {name} on {axis}"),
                    Ok(false) => format!("{name} holds no object to turn"),
                    Err(_) => "No room in the scene for that".to_string(),
                };
                self.ui.toast(&self.ctx, msg);
            }
            (Action::DeleteSelection, Some(i)) => {
                let name = node_name(s.world().unwrap(), i);
                if s.edit_world(|w| w.remove(i)) == Ok(true) {
                    self.ui.toast(&self.ctx, format!("Deleted {name}"));
                }
            }
            (Action::Duplicate { linked }, Some(i)) => match s.edit_world(|w| w.duplicate(i, linked)) {
                Ok(Some(c)) => {
                    s.pick(Some(c));
                    let name = node_name(s.world().unwrap(), i);
                    let what = if linked { "Linked copy of" } else { "Duplicated" };
                    self.ui.toast(&self.ctx, format!("{what} {name}"));
                }
                Ok(None) => {}
                Err(e) => self.ui.toast(&self.ctx, format!("Not copied: {e}")),
            },
            (Action::Group, Some(i)) => {
                if let Ok(Some(g)) = s.edit_world(|w| w.group(&[i])) {
                    s.pick(Some(g));
                    let msg =
                        format!("Grouped {} as {}", node_name(s.world().unwrap(), i), node_name(s.world().unwrap(), g));
                    self.ui.toast(&self.ctx, msg);
                }
            }
            (Action::Ungroup, Some(g)) => {
                let w = s.world().unwrap();
                let (name, first) = (node_name(w, g), w.tree.children(g).first().copied());
                if w.model_of(g).is_some() {
                    self.ui.toast(&self.ctx, "Pick a group to ungroup it");
                } else if s.edit_world(|w| w.ungroup(g)) == Ok(true) {
                    s.pick(first);
                    self.ui.toast(&self.ctx, format!("Ungrouped {name}"));
                }
            }
            (
                Action::Duplicate { .. }
                | Action::Transform(Transform::Move(_) | Transform::Rotate(_) | Transform::Flip(_))
                | Action::DeleteSelection
                | Action::Group
                | Action::Ungroup,
                None,
            ) => self.ui.toast(&self.ctx, "Click an object to pick it first"),
            _ => self.ui.toast(&self.ctx, "Tab into an object to edit its voxels"),
        }
    }

    /// A selection action in world mode with several rows picked (Cmd-click in the tree):
    /// Group puts them in one new group, Delete removes them all and Deselect picks nothing,
    /// each one undo step. Other actions say to pick one row.
    fn world_action_on_picks(&mut self, a: Action, picks: Vec<usize>) {
        let s = &mut self.scene;
        let n = picks.len();
        let msg = match a {
            Action::Deselect => {
                s.pick(None);
                return;
            }
            Action::Group => match s.edit_world(|w| w.group(&picks)) {
                Ok(Some(g)) => {
                    s.pick(Some(g));
                    format!("Grouped {n} as {}", node_name(s.world().unwrap(), g))
                }
                _ => "Pick rows of one group to group them: drag a row in first to move it".to_string(),
            },
            Action::DeleteSelection => {
                // A picked row under another picked row goes with it.
                let gone = s.edit_world(|w| {
                    let mut gone = 0;
                    for &i in &picks {
                        gone += usize::from(w.in_tree(i) && w.remove(i));
                    }
                    gone
                });
                match gone {
                    Ok(k) if k > 0 => format!("Deleted {n} objects and groups"),
                    _ => return,
                }
            }
            _ => "Click one row to pick only it: ⌘G, ⌫ and H act on all picked rows".to_string(),
        };
        self.ui.toast(&self.ctx, msg);
    }

    /// Hide every picked row, or show them all when the last picked one is hidden (H with
    /// several rows picked), as one undo step.
    fn hide_picks(&mut self) {
        let (picks, Some(w)) = (self.scene.picks(), self.scene.world()) else { return };
        let Some(&last) = picks.last() else { return };
        let hidden = !w.tree.nodes[last].hidden;
        let n = picks.len();
        let hide = |w: &mut vxr_core::world::World| picks.iter().for_each(|&i| w.set_hidden(i, hidden));
        if self.scene.edit_world(hide).is_ok() {
            let msg =
                if hidden { format!("Hid {n} objects and groups") } else { format!("Showing {n} objects and groups") };
            self.ui.toast(&self.ctx, msg);
        }
    }

    /// How Shift and Alt combine a select press with the selection.
    fn select_mode(&self) -> Mode {
        match self.ui.modifiers() {
            (true, _) => Mode::Add,
            (_, true) => Mode::Subtract,
            _ => Mode::Replace,
        }
    }

    /// A select tool press: on a selected voxel it starts moving the selection on the plane
    /// of the face pressed; anywhere else it starts a box (or, without a drag, selects the
    /// colour, face or volume clicked).
    fn press_select(&mut self, p: [f32; 2], t: Option<Target>) {
        let mode = self.select_mode();
        if mode == Mode::Replace
            && let Some(t) = t.filter(|t| !t.ground && self.scene.is_selected(t.voxel))
        {
            let axis = t.normal.iter().position(|&n| n != 0).unwrap_or(1);
            self.moving = self.scene.start_move(axis, t.voxel);
            self.move_press = Some((p, t));
            return;
        }
        self.marquee = Some(Marquee { start: p, end: p, target: t, mode });
    }

    fn finish_marquee(&mut self, m: Marquee) {
        let (dx, dy) = (m.end[0] - m.start[0], m.end[1] - m.start[1]);
        if dx.abs() < CLICK_PX && dy.abs() < CLICK_PX {
            match m.target.filter(|t| !t.ground) {
                Some(t) => self.scene.select_region(&t, self.ui.region, m.mode),
                None if m.mode == Mode::Replace => self.scene.deselect(),
                None => {}
            }
            return;
        }
        let cells = self.cells_in_rect(m.start, m.end);
        self.scene.select(cells, m.mode);
    }

    /// Every voxel whose centre projects inside the screen box from `a` to `b` (pixels),
    /// hidden ones included, as MagicaVoxel's box select does.
    pub fn cells_in_rect(&self, a: [f32; 2], b: [f32; 2]) -> Vec<[i32; 3]> {
        let (w, h) = (self.width as f32, self.height as f32);
        let vp = self.cam.view_proj(w / h);
        let (x0, x1) = (a[0].min(b[0]), a[0].max(b[0]));
        let (y0, y1) = (a[1].min(b[1]), a[1].max(b[1]));
        let mut out = Vec::new();
        self.scene.for_each_voxel(|p, _| {
            let c = vp * glam::Vec4::new(p[0] as f32 + 0.5, p[1] as f32 + 0.5, p[2] as f32 + 0.5, 1.0);
            if c.w <= 0.0 {
                return;
            }
            let (sx, sy) = ((c.x / c.w + 1.0) * 0.5 * w, (1.0 - c.y / c.w) * 0.5 * h);
            if sx >= x0 && sx <= x1 && sy >= y0 && sy <= y1 {
                out.push(p);
            }
        });
        out
    }

    /// Where an arrow key moves the selection: one cell along the ground axis nearest to the
    /// view's right (left and right arrows) or forward (up and down) direction.
    fn arrow_offset(&self, key: egui::Key) -> [i32; 3] {
        // From the yaw, so a view straight down still has a forward direction.
        let (sy, cy) = self.cam.yaw.sin_cos();
        let fwd = Vec3::new(-sy, 0.0, -cy);
        let right = fwd.cross(Vec3::Y);
        let snap = |v: Vec3| -> [i32; 3] {
            if v.x.abs() >= v.z.abs() { [v.x.signum() as i32, 0, 0] } else { [0, 0, v.z.signum() as i32] }
        };
        let neg = |d: [i32; 3]| d.map(|c| -c);
        match key {
            egui::Key::ArrowRight => snap(right),
            egui::Key::ArrowLeft => neg(snap(right)),
            egui::Key::ArrowUp => snap(fwd),
            _ => neg(snap(fwd)),
        }
    }

    /// Run a selection action from the UI.
    fn selection_action(&mut self, a: Action) {
        self.gesture = None;
        self.moving = None;
        if self.scene.at() == At::World {
            self.world_drag = None;
            self.scene.commit();
            return self.world_action(a);
        }
        let s = &mut self.scene;
        match a {
            Action::Transform(t) => {
                if s.transform(t).is_none() {
                    self.ui.toast(&self.ctx, "No room in the scene for that");
                }
            }
            Action::SelectAll => s.select_all(),
            Action::InvertSelection => s.invert_selection(),
            Action::SelectColor => {
                s.select_color(self.ui.slot, Mode::Replace);
                self.ui.tool = Tool::Select;
            }
            Action::Deselect => s.deselect(),
            Action::DeleteSelection => {
                s.delete_selection();
            }
            Action::FillSelection => {
                s.fill_selection(self.ui.slot);
            }
            Action::ReplaceColor { from, to } => {
                let within = if s.selected_count() > 0 { " in the selection" } else { "" };
                let msg = match s.replace_color(from, to) {
                    0 => format!("No voxels of slot {from}{within}"),
                    n => format!("Replaced slot {from} with slot {to}{within}: {n} voxels"),
                };
                self.ui.toast(&self.ctx, msg);
            }
            Action::RemoveColor(from) => {
                let within = if s.selected_count() > 0 { " in the selection" } else { "" };
                let msg = match s.replace_color(from, 0) {
                    0 => format!("No voxels of slot {from}{within}"),
                    n => format!("Removed slot {from}{within}: {n} voxels"),
                };
                self.ui.toast(&self.ctx, msg);
            }
            Action::Hollow => {
                let n = s.hollow();
                let msg = if n > 0 { format!("Hollowed: removed {n} voxels") } else { "Nothing to hollow".into() };
                self.ui.toast(&self.ctx, msg);
            }
            Action::FillInterior => {
                let n = s.fill_interior(self.ui.slot);
                let msg = if n > 0 { format!("Filled {n} enclosed cells") } else { "No enclosed space to fill".into() };
                self.ui.toast(&self.ctx, msg);
            }
            Action::Resize(size) => match s.resize(size) {
                Ok(n) => {
                    let msg = format!("Bounds {}×{}×{}", size[0], size[1], size[2]);
                    let msg = if n > 0 { format!("{msg}: erased {n} voxels outside") } else { msg };
                    self.ui.toast(&self.ctx, msg);
                }
                Err(e) => self.ui.toast(&self.ctx, format!("Bounds not changed: {e}")),
            },
            Action::Crop => {
                let msg = if s.crop() {
                    let b = s.bounds().size;
                    format!("Cropped to {}×{}×{}", b[0], b[1], b[2])
                } else if s.map.voxels == 0 {
                    "Nothing to crop to".into()
                } else {
                    "Already cropped".into()
                };
                self.ui.toast(&self.ctx, msg);
            }
            Action::Copy | Action::Cut => {
                let n = if a == Action::Copy { s.copy_selection() } else { s.cut_selection() };
                if n > 0 {
                    // A text stand-in on the system clipboard, so Cmd-V reaches the app natively.
                    self.ctx.copy_text(format!("vxr: {n} voxels"));
                    let verb = if a == Action::Copy { "Copied" } else { "Cut" };
                    self.ui.toast(&self.ctx, format!("{verb} {n} voxels"));
                }
            }
            Action::Paste => {
                let at = self.cursor.map(|t| t.front());
                if let Some(c) = s.paste_corner(at) {
                    let n = s.paste(c);
                    self.ui.tool = Tool::Select;
                    self.ui.toast(&self.ctx, format!("Pasted {n} voxels"));
                }
            }
            Action::ToObject => self.selection_to_object(),
            Action::Group | Action::Ungroup => self.ui.toast(&self.ctx, "Tab to the world to group objects"),
            _ => {}
        }
    }

    /// Selection to new object: the selected voxels become an object of their own, in place,
    /// as one undo step, and the editor moves to it with its rename field open.
    fn selection_to_object(&mut self) {
        let msg = match self.scene.selection_to_object() {
            Ok(new) => {
                self.last_object = Some(new);
                self.ui.tree = tree_rows(&self.scene);
                self.ui.open_rename(new);
                let name = object_name(self.scene.world().unwrap(), new);
                format!("Made {name} of {} voxels", group_thousands(self.scene.selected_count() as u64))
            }
            Err(SplitError::Linked) => "Linked copy: make it its own object first".into(),
            Err(SplitError::Everything) => "The whole model is selected: it is its own object already".into(),
            Err(SplitError::NothingSelected) => "Select voxels to make an object of them".into(),
            Err(SplitError::World) => "Tab into an object to edit its voxels".into(),
            Err(SplitError::TooBig) => "Not made: the scene would be over its size limit".into(),
        };
        self.ui.toast(&self.ctx, msg);
    }

    /// Wheel zoom toward the point under the pointer, in notches (positive zooms in).
    pub fn scroll(&mut self, notches: f32) {
        self.last_input = now_ms();
        self.ui.tour_did(TourStep::Look);
        let hit = self.pointer.and_then(|p| {
            let (o, d) = self.ray(p);
            self.scene.map.raycast(o, d, 1e5).map(|h| Vec3::from(o) + Vec3::from(d) * h.t)
        });
        self.zoom(notches, hit);
    }

    /// A trackpad pinch: `delta` is the change in magnification (positive zooms in), toward
    /// the point under the pointer as the wheel does.
    pub fn pinch(&mut self, delta: f32) {
        self.scroll((1.0 + delta).max(0.01).ln() / -0.88f32.ln());
    }

    pub fn undo(&mut self) {
        if self.review.is_some() {
            return self.ui.toast(&self.ctx, REVIEW_FIRST);
        }
        self.gesture = None;
        self.moving = None;
        self.world_drag = None;
        let label = self.scene.history().undo_label().map(str::to_string);
        if self.scene.undo()
            && let Some(l) = label
        {
            self.ui.toast(&self.ctx, format!("Undid {l}"));
        }
    }

    pub fn redo(&mut self) {
        if self.review.is_some() {
            return self.ui.toast(&self.ctx, REVIEW_FIRST);
        }
        self.gesture = None;
        self.moving = None;
        self.world_drag = None;
        let label = self.scene.history().redo_label().map(str::to_string);
        if self.scene.redo()
            && let Some(l) = label
        {
            self.ui.toast(&self.ctx, format!("Redid {l}"));
        }
    }

    /// Run a request's tool calls through the review step, as the assistant will: the first
    /// opens a review (an open review takes more calls, as "Ask for changes" will), each turn
    /// is one model answer. Returns each call's answer, by turn.
    pub fn stage(&mut self, script: Script) -> Vec<Vec<Answer>> {
        if self.review.as_ref().is_some_and(|r| r.agents.is_some()) {
            self.ui.toast(&self.ctx, AGENTS_FIRST);
            return Vec::new();
        }
        if self.review.is_none() {
            self.open_review(Some(&script.prompt));
        }
        let r = self.review.as_mut().unwrap();
        let mut out = Vec::new();
        for calls in script.turns {
            out.push(r.turn(&mut self.scene, calls));
        }
        out
    }

    /// Open a review for a request, or for terminal agents' edits (None): whatever the user
    /// had going ends first, as its own step.
    fn open_review(&mut self, prompt: Option<&str>) {
        self.place_box();
        self.gesture = None;
        self.moving = None;
        self.marquee = None;
        self.world_drag = None;
        self.ui.color_edit = None;
        self.ui.slot_op = None;
        self.ui.bounds_panel = None;
        self.scene.commit();
        self.review = Some(match prompt {
            Some(p) => Review::new(&self.scene, p),
            None => Review::for_agents(&self.scene),
        });
    }

    /// Send a request to the assistant: on the change under review if one is open (the
    /// card's "Ask for changes" continues it), else on a new one. Without a key the panel
    /// opens on its key settings. Returns whether the request started; when it did not, a
    /// toast says why.
    pub fn ask(&mut self, text: &str) -> bool {
        let text = text.trim();
        if text.is_empty() {
            return false;
        }
        if self.assistant.running() {
            self.ui.toast(&self.ctx, "Wait for the answer, or stop it");
            return false;
        }
        if self.review.as_ref().is_some_and(|r| r.agents.is_some()) {
            self.ui.toast(&self.ctx, AGENTS_FIRST);
            return false;
        }
        if !self.assistant.ready() {
            self.ui.open_ai_setup(None);
            self.ui.toast(&self.ctx, crate::assistant::NO_KEY);
            return false;
        }
        if self.scene.at() == At::World {
            self.ui.toast(&self.ctx, "Open an object's model (Tab) to change it with AI");
            return false;
        }
        let opened = self.review.is_none();
        if opened {
            self.open_review(Some(text));
        } else if let Some(r) = &mut self.review {
            r.session.begin_request();
            r.show_before(&mut self.scene, false);
        }
        let r = self.review.as_mut().unwrap();
        if let Err(e) = self.assistant.send(text, r, &self.scene, now_ms() / 1000.0) {
            if opened && let Some(r) = self.review.take() {
                r.session.discard(&mut self.scene);
            }
            self.ui.toast(&self.ctx, e);
            return false;
        }
        true
    }

    /// What the panel and the prompt bar asked for.
    fn ai_action(&mut self, a: AiAction) {
        let now = now_ms() / 1000.0;
        match a {
            AiAction::Send(text) => {
                if !self.ask(&text) {
                    self.ui.ai_refused(&text);
                }
            }
            AiAction::Stop => self.stop_request(now),
            AiAction::Keep => self.assistant.stop_ask = false,
            AiAction::Drop => {
                self.assistant.stop_ask = false;
                self.discard_review();
            }
            AiAction::SaveKey { kind, key, remember } => match self.assistant.set_key(kind, &key, remember) {
                Ok(()) => self.ui.toast(&self.ctx, format!("Kept your {} key", kind.name())),
                Err(e) => self.ui.toast(&self.ctx, format!("Could not keep the key: {e}")),
            },
            AiAction::RemoveKey(kind) => match self.assistant.remove_key(kind) {
                Ok(()) => self.ui.toast(&self.ctx, format!("Removed the {} key", kind.name())),
                Err(e) => self.ui.toast(&self.ctx, format!("Could not remove the key: {e}")),
            },
            AiAction::Settings(s) => self.assistant.set_settings(s),
            AiAction::NewChat => {
                self.assistant.stop_ask = false;
                self.stop_request(now);
                self.assistant.clear();
            }
        }
        self.assistant.version += 1;
    }

    /// Stop the request: held calls are dropped from the review, an empty review closes, and
    /// a staged change asks Keep or Drop.
    fn stop_request(&mut self, now: f64) {
        let staged = self.review.as_ref().is_some_and(|r| !review_empty(r, &self.scene));
        if self.assistant.stop(now) {
            if let Some(r) = &mut self.review {
                r.stop();
            }
            if staged {
                self.assistant.stop_ask = true;
            } else {
                self.close_empty_review();
            }
        }
    }

    /// A review the assistant opened and left without a step or a change closes by itself.
    fn close_empty_review(&mut self) {
        if self.review.as_ref().is_some_and(|r| review_empty(r, &self.scene))
            && let Some(r) = self.review.take()
        {
            r.session.discard(&mut self.scene);
        }
    }

    /// What the panel shows of the assistant.
    fn chat_view(&mut self) -> ChatView {
        let a = &mut self.assistant;
        let kinds = vxr_ai::Kind::ALL;
        ChatView {
            entries: a.entries.clone(),
            running: a.running(),
            held: a.held(),
            stop_ask: a.stop_ask,
            settings: a.settings.clone(),
            has_key: kinds.map(|k| a.has_key(k)),
            place: a.key_place(),
            remembered: kinds.map(|k| a.keys.remembered(k)),
            spent: a.spent,
        }
    }

    /// [`Editor::stage`] from a script's JSON (see [`Script`]).
    pub fn stage_json(&mut self, json: &str) -> Result<Vec<Vec<Answer>>, String> {
        Ok(self.stage(Script::parse(json)?))
    }

    /// Apply the change under review as one undo step named after the request (a request
    /// still running stops first).
    pub fn apply_review(&mut self) {
        self.assistant.stop(now_ms() / 1000.0);
        self.assistant.stop_ask = false;
        let Some(r) = self.review.take() else { return };
        if r.agents.is_some() {
            let msg = match self.agents.apply_review(&mut self.scene, r) {
                Ok(0) => "Nothing to apply".to_string(),
                Ok(1) => "Applied 1 agent edit".to_string(),
                Ok(n) => format!("Applied {n} agent edits"),
                Err(e) => format!("Applied, but {e}"),
            };
            return self.ui.toast(&self.ctx, msg);
        }
        let label = r.label();
        let msg = match r.session.apply_named(&mut self.scene, &label) {
            Err(e) => format!("Applied {label}, but {e}"),
            Ok(n) if n > 0 || self.scene.history().undo_label() == Some(label.as_str()) => format!("Applied {label}"),
            Ok(_) => "Nothing to apply".to_string(),
        };
        self.ui.toast(&self.ctx, msg);
    }

    /// Drop the change under review: the scene is as it was, with no undo step.
    pub fn discard_review(&mut self) {
        self.assistant.stop(now_ms() / 1000.0);
        self.assistant.stop_ask = false;
        let Some(r) = self.review.take() else { return };
        if r.agents.is_some() {
            self.agents.discard_review(&mut self.scene, r);
            return self.ui.toast(&self.ctx, "Discarded the agents' change");
        }
        r.session.discard(&mut self.scene);
        self.ui.toast(&self.ctx, "Discarded the AI change");
    }

    fn review_action(&mut self, a: Action) {
        let Some(r) = &mut self.review else { return };
        match a {
            Action::ApplyReview => self.apply_review(),
            Action::DiscardReview => self.discard_review(),
            Action::DropStep(i, dropped) => r.set_dropped(&mut self.scene, i, dropped),
            Action::ReviewBefore(on) => r.show_before(&mut self.scene, on),
            Action::AllowMore if self.assistant.held() => self.assistant.allow(r, &mut self.scene, now_ms() / 1000.0),
            Action::AllowMore => {
                r.allow(&mut self.scene);
            }
            Action::StopHeld => {
                self.assistant.stop_held(now_ms() / 1000.0);
                r.stop();
            }
            _ => {}
        }
    }

    /// What a shape drag in progress spans, for the stats panel.
    pub fn span(&self) -> Option<(&'static str, String)> {
        if let Some(g) = &self.world_drag {
            let o = g.offset;
            return Some(("MOVE", format!("{},{},{}", o[0], o[1], o[2])));
        }
        if let Some(m) = &self.moving {
            let o = m.offset;
            return Some(("MOVE", format!("{},{},{}", o[0], o[1], o[2])));
        }
        self.gesture.as_ref().and_then(|g| {
            let (lo, hi) = g.extent();
            let d: [i32; 3] = std::array::from_fn(|a| hi[a] - lo[a] + 1);
            match g.brush().shape {
                Shape::Box => Some(("BOX", format!("{}×{}×{}", d[0], d[1], d[2]))),
                Shape::Line => Some(("LINE", format!("{}", d.into_iter().max().unwrap_or(1)))),
                Shape::Circle | Shape::Sphere => Some(("RADIUS", format!("{}", g.radius()))),
                Shape::Pattern => Some(("PATTERN", format!("{}×{}×{}", d[0], d[1], d[2]))),
                Shape::Voxel | Shape::Face => None,
            }
        })
    }

    fn stats(&self) -> Stats {
        let n = self.frames.len();
        let (fps, frame_ms) = if n >= 2 {
            let span = self.frames[n - 1] - self.frames[0];
            ((n - 1) as f64 * 1000.0 / span, span / (n - 1) as f64)
        } else {
            (0.0, 0.0)
        };
        let cursor = self.cursor.filter(|t| !t.ground).map(|t| self.scene.to_world(t.voxel));
        let span = self.span();
        let render = self.ui.show_render.then(|| (self.preview.samples(), self.preview.last_rows > 0));
        let export = self.export.as_ref().map(|x| {
            let (done, of) = x.progress();
            (x.size(), done, of, x.frame())
        });
        Stats {
            voxels: self.scene.map.voxels,
            fps: fps as f32,
            frame_ms: frame_ms as f32,
            cursor,
            span,
            selected: self.ui.selected,
            render,
            export,
            export_fits: self.export_fits,
        }
    }

    /// Run the UI, apply what it asked for, and draw a frame onto `view`. Returns the actions
    /// the host handles (open, save, embed) and egui's platform output.
    pub fn frame(&mut self, input: egui::RawInput, view: &wgpu::TextureView) -> (Vec<Action>, egui::PlatformOutput) {
        let mut input = input;
        self.frame_at = (input.time.unwrap_or(self.frame_at.0), (self.wall_clock)());
        // Tab switches between the world and a model. egui would move keyboard focus with it
        // before the UI could consume it, so it never reaches egui unless a field is typing.
        let mut tabs = 0;
        if !self.ctx.egui_wants_keyboard_input() {
            input.events.retain(|e| match e {
                egui::Event::Key { key: egui::Key::Tab, pressed, modifiers, .. } if modifiers.is_none() => {
                    tabs += *pressed as usize;
                    false
                }
                _ => true,
            });
        }
        let now = now_ms();
        if !input.events.is_empty() {
            self.last_input = now;
        }
        self.frames.push(now);
        let keep = self.frames.iter().position(|&t| now - t <= 500.0).unwrap_or(0);
        self.frames.drain(..keep);

        self.ui.palette = self.scene.palette;
        self.ui.materials = self.scene.materials;
        self.ui.used = used(&self.scene);
        self.ui.can_undo = self.scene.history().can_undo();
        self.ui.can_redo = self.scene.history().can_redo();
        self.ui.unsaved = self.is_unsaved();
        self.show_projects();
        self.ui.selected = self.scene.selected_count();
        self.ui.has_clip = self.scene.clipboard.is_some();
        self.ui.can_split =
            self.scene.at() != At::World && self.ui.selected > 0 && (self.ui.selected as u64) < self.scene.map.voxels;
        self.ui.bounds = self.scene.bounds().size;
        self.ui.world = self.scene.at() == At::World;
        self.ui.lifting = self.lifting();
        self.ui.camera_hints = self.space || self.cam_drag.is_some();
        self.ui.picked = self.scene.picked().map(|i| node_name(self.scene.world().unwrap(), i));
        self.ui.picked_node = self.scene.picked();
        self.ui.picks = self.scene.picks();
        self.ui.tree = tree_rows(&self.scene);
        self.ui.layers = layer_rows(&self.scene);
        self.ui.layer_on = self.scene.picked().zip(self.scene.world()).map(|(i, w)| w.tree.nodes[i].layer);
        self.ui.tree_on = match self.scene.at() {
            At::Object(i) => Some(i),
            _ => self.scene.picked(),
        };
        (self.ui.ortho, self.ui.view) = (self.cam.ortho, self.cam.view());
        self.ui.saved_views = std::array::from_fn(|k| self.scene.saved_view(k as i32).is_some());
        self.ui.marquee = self.marquee.map(|m| {
            let (a, b) = (m.start, m.end);
            egui::Rect::from_two_pos(egui::pos2(a[0], a[1]), egui::pos2(b[0], b[1])) / self.ppp
        });
        // The assistant's request moves on: its stream, its calls through the review.
        if self.assistant.tick(self.review.as_mut(), &mut self.scene, now / 1000.0) {
            self.close_empty_review();
        }
        if self.chat_shown != Some(self.assistant.version) {
            self.chat_shown = Some(self.assistant.version);
            self.ui.chat = self.chat_view();
        }
        let working = match self.assistant.entries.last() {
            Some(Entry::Answer(a)) if self.assistant.running() => match &a.progress {
                Progress::Working(w) => Some(w.clone()),
                _ => None,
            },
            _ => None,
        };
        match &self.review {
            Some(r) if self.card_shown != Some((r.version, self.assistant.version)) => {
                self.card_shown = Some((r.version, self.assistant.version));
                let mut card = r.card(&self.scene);
                card.working = working;
                self.ui.review = Some(card);
            }
            Some(_) => {}
            None => {
                self.card_shown = None;
                self.ui.review = None;
            }
        }
        let key = (self.agents.version, self.scene.history().position());
        if self.agents_shown != Some(key) {
            self.agents_shown = Some(key);
            self.ui.agents.edits = (0..self.agents.edits.len())
                .map(|i| EditRow {
                    conn: self.agents.edits[i].conn,
                    label: self.agents.edits[i].label.clone(),
                    applied: self.agents.in_effect(&self.scene, i),
                })
                .collect();
        }
        let v = &mut self.ui.agents;
        (v.available, v.allowed, v.review) = (self.agents.available, self.agents.allowed, self.agents.review);
        (v.web, v.connecting) = (self.agents.web, self.agents.connecting);
        if v.clients != self.agents.clients || v.error != self.agents.error {
            v.clients = self.agents.clients.clone();
            v.error = self.agents.error.clone();
        }
        (v.fail, v.since) = (self.agents.fail, self.agents.since);
        v.gone = self.agents.gone().map(|(c, n)| (c, n.to_string())).collect();
        v.gone.sort();
        v.calls = (self.agents.clients.iter().map(|c| c.0))
            .chain(v.gone.iter().map(|c| c.0))
            .flat_map(|c| self.agents.calls(c).map(move |call| (c, call.clone())))
            .collect();
        v.made = self.agents.clients.iter().map(|(c, _)| self.agents.made(*c)).collect();
        v.times = self
            .agents
            .clients
            .iter()
            .map(|(c, _)| {
                let (seen, last) = self.agents.times(*c);
                (seen.unwrap_or(0.0), last)
            })
            .collect();
        self.help_frame();
        self.tour_frame();
        let stats = self.stats();
        let mut actions = Vec::new();
        let ui = &mut self.ui;
        let out = self.ctx.run_ui(input, |u| actions = ui.ui(u.ctx(), &stats));
        self.egui_delay =
            out.viewport_output.get(&egui::ViewportId::ROOT).map_or(std::time::Duration::ZERO, |v| v.repaint_delay);
        // The assistant or Help docked or left: keep the scene centred in the space beside them.
        let dock = self.ui.dock_width();
        if dock != self.ai_dock {
            self.shift_left((dock - self.ai_dock) * self.ppp / 2.0);
            self.ai_dock = dock;
        }
        let mut host = std::mem::take(&mut self.agent_host);
        let mut copy = None;
        actions.extend(std::iter::repeat_n(Action::ToggleWorld, tabs));
        if let Some(text) = self.ui.asked.take() {
            self.asks.push(text.clone());
            if !self.ask(&text) {
                self.ui.review_ask_refused(&text);
            }
        }
        for a in std::mem::take(&mut self.ui.ai_out) {
            self.ai_action(a);
        }
        if self.review.is_some() {
            // Nothing else edits the scene while a change is under review: the view still moves.
            let n = actions.len();
            actions.retain(review_allows);
            let blocked = n > actions.len() || !self.ui.arrows.is_empty() || self.ui.renamed.is_some();
            self.ui.arrows.clear();
            self.ui.renamed = None;
            if blocked {
                self.ui.toast(&self.ctx, REVIEW_FIRST);
            }
        }
        let started = actions.contains(&Action::New);
        // Any other command places a box whose height is being set first.
        if actions.iter().any(|a| *a != Action::CancelBox) {
            self.place_box();
        }
        for a in actions {
            match a {
                Action::New => {
                    self.new_scene();
                    host.push(Action::New);
                }
                Action::Undo => self.undo(),
                Action::Redo => self.redo(),
                Action::Frame => self.frame_scene(),
                Action::FrameSelection => self.frame_selection(),
                Action::ResetCamera => self.reset_camera(),
                Action::Zoom(zoom_in) => self.zoom_step(zoom_in),
                Action::Snap(v) => self.cam.snap(v),
                Action::Ortho(on) => self.cam.ortho = on,
                Action::GoToView(slot) => {
                    if !self.go_to_view(slot) {
                        self.ui
                            .toast(&self.ctx, format!("View {} is empty: click it to save the view there", slot + 1));
                    }
                }
                Action::SaveView(slot) => {
                    let msg = if self.save_view(slot) {
                        format!("Saved the view as view {}", slot + 1)
                    } else {
                        "Could not save this view: frame the scene and try again".to_string()
                    };
                    self.ui.toast(&self.ctx, msg);
                }
                Action::Recolor { slot, rgba } => self.scene.put_color(slot, rgba),
                Action::SetMaterial { slot, material } => self.scene.put_material(slot, material),
                Action::ShiftColors(shift) => self.scene.shift_colors(&self.ui.group_base, shift),
                Action::SelectUsedColors => {
                    let slots = self.scene.colors_used();
                    let of = if self.scene.selected_count() > 0 { "the selection" } else { "the model" };
                    let msg = match slots.len() {
                        0 => "No colors in use yet".to_string(),
                        1 => format!("Slot {} is the only color in {of}", slots[0]),
                        n => format!("Selected the {n} colors in {of}"),
                    };
                    self.ui.select_colors(slots);
                    self.ui.toast(&self.ctx, msg);
                }
                Action::SortPalette(key) => {
                    self.gesture = None;
                    let chosen = self.ui.colors.clone();
                    let slots: Vec<u8> = if chosen.is_empty() { (1..=255).collect() } else { chosen };
                    let (table, _) = self.scene.sort_colors(&slots, key);
                    let moved = (1..=255u8).filter(|&s| table[s as usize] != s).count();
                    // The current colour stays the current colour, in its new slot.
                    self.ui.slot = table[self.ui.slot as usize];
                    let by = if key == SortKey::Value { "brightness" } else { key.name() };
                    let what = match self.ui.colors.len() {
                        0 => "the palette".to_string(),
                        n => format!("the {n} selected colors"),
                    };
                    let msg = match moved {
                        0 => format!("Already in order by {by}: {what}"),
                        _ => format!("Sorted {what} by {by} ({moved} slots moved)"),
                    };
                    self.ui.toast(&self.ctx, msg);
                }
                Action::CommitColor => {
                    self.scene.commit();
                }
                Action::SwapColors(a, b) => {
                    self.gesture = None;
                    self.scene.swap_colors(a, b);
                    self.ui.toast(&self.ctx, format!("Swapped slots {a} and {b}"));
                }
                Action::CopyColor { from, to } => {
                    self.gesture = None;
                    self.scene.copy_color(from, to);
                    self.ui.toast(&self.ctx, format!("Copied slot {from} to slot {to}"));
                }
                Action::Transform(_)
                | Action::SelectAll
                | Action::InvertSelection
                | Action::SelectColor
                | Action::Deselect
                | Action::DeleteSelection
                | Action::FillSelection
                | Action::ReplaceColor { .. }
                | Action::RemoveColor(_)
                | Action::Hollow
                | Action::FillInterior
                | Action::Resize(_)
                | Action::Crop
                | Action::ToObject
                | Action::Copy
                | Action::Cut
                | Action::Paste
                | Action::Duplicate { .. }
                | Action::Group
                | Action::Ungroup => self.selection_action(a),
                Action::BrushInside => {
                    let now = self.ui.toggle_inside();
                    self.ui.toast(&self.ctx, now);
                }
                Action::ToggleWorld => self.toggle_world(),
                Action::PickNode(i) => self.pick_node(i),
                Action::PickAlso(i) => {
                    self.scene.pick_also(i);
                }
                Action::SetHidden(i, hidden) => self.set_hidden(i, hidden),
                Action::PlaceNode { node, parent, before } => self.place_node(node, parent, before),
                Action::ShiftNode { down } => self.shift_node(down),
                Action::ToggleHidden if self.scene.picks().len() > 1 => self.hide_picks(),
                Action::ToggleHidden => match (self.scene.picked(), self.scene.world()) {
                    (Some(i), Some(w)) => self.set_hidden(i, !w.tree.nodes[i].hidden),
                    _ => self.ui.toast(&self.ctx, "Pick an object in the world to hide it"),
                },
                Action::SetLayer(id) => self.put_on_layer(id),
                Action::SetLayerHidden(id, hidden) => self.set_layer_hidden(id, hidden),
                Action::ToggleLayer => match self.ui.layer_on.and_then(|id| self.ui.layers.iter().find(|l| l.id == id))
                {
                    Some(l) => self.set_layer_hidden(l.id, !l.hidden),
                    None => self.ui.toast(&self.ctx, "Pick an object in the world to hide its layer"),
                },
                Action::AddLayer => self.add_layer(),
                Action::PlaceBox => self.place_box(),
                Action::CancelBox => self.cancel_box(),
                Action::ApplyReview
                | Action::DiscardReview
                | Action::DropStep(..)
                | Action::ReviewBefore(_)
                | Action::AllowMore
                | Action::StopHeld => self.review_action(a),
                Action::UndoAgentEdit(i) => self.undo_agent_edit(i),
                Action::ReviewAgents(on) => self.review_agents(on),
                Action::ExportPng => {
                    if self.agent_render.is_some() {
                        self.agent_rendered = Some(Err("the user started a render export of their own in vxr".into()));
                    }
                    let _ = self.start_export();
                }
                Action::ExportTurntable => {
                    if self.agent_render.is_some() {
                        self.agent_rendered = Some(Err("the user started a render export of their own in vxr".into()));
                    }
                    let _ = self.start_turntable();
                }
                Action::CancelExport => {
                    self.export = None;
                    self.ui.toast(&self.ctx, "Export cancelled");
                }
                Action::Embed => {
                    // The tag goes on the clipboard with this frame's output, so a browser
                    // takes it inside the click that asked (a later write can be refused).
                    if self.scene.map.voxels > 0 {
                        copy = Some(crate::files::embed_snippet(&self.ui.scene_name));
                    }
                    host.push(Action::Embed);
                }
                other => host.push(other),
            }
        }
        if let Some((_, _, answer @ None)) = &mut self.agent_new
            && !self.ui.confirm_new
        {
            *answer = Some(started);
        }
        match self.ui.renamed.take() {
            Some((Named::Node(i), name)) => self.rename(i, &name),
            Some((Named::Layer(id), name)) => self.rename_layer(id, &name),
            None => {}
        }
        for key in std::mem::take(&mut self.ui.arrows) {
            let d = self.arrow_offset(key);
            self.selection_action(Action::Transform(Transform::Move(d)));
        }
        self.tour_room();
        self.preview.lighting = self.ui.render.lighting(self.cam.distance);
        self.preview.max_spp = self.ui.render.samples();
        // The theme's own colours for the view: its background, guides and selection.
        self.renderer.colors = self.ui.shown_theme(&self.ctx).view;
        self.preview.set_backdrop(self.renderer.colors.sky);
        if let Some(done) = self.draw(out.shapes, out.pixels_per_point, out.textures_delta, view) {
            host.push(done);
        }
        self.autosave();
        let mut platform = out.platform_output;
        platform.commands.extend(copy.map(egui::OutputCommand::CopyText));
        (host, platform)
    }

    /// Help's demos: move the ones that showed last frame on to this frame's time, and give
    /// the UI their images and pointers. The tiles are made (again) at the size the panel last
    /// asked for. Nothing runs while Help is closed.
    fn help_frame(&mut self) {
        let open = self.ui.help.open;
        let closed = !open && self.help_was_open;
        self.help_was_open = open;
        if !open {
            // Rewound as it closes, so the frame that opens it again draws every demo's start.
            if let Some(t) = self.help_tiles.as_mut() {
                t.marched = 0;
                if closed {
                    t.rewind();
                    self.ui.help.tiles = Self::tile_views(t, self.ui.touch);
                }
            }
            return;
        }
        let px = self.ui.help.image * self.ppp;
        let size = (px.x.round() as u32, px.y.round() as u32);
        if size.0 < 8 || size.1 < 8 {
            // The panel has not laid out its tiles yet.
            return;
        }
        let tiles = self.help_tiles.get_or_insert_with(|| crate::demo::Tiles::new(size));
        if tiles.size != size {
            tiles.resize(size);
        }
        tiles.advance(&self.ui.help.shown, self.frame_at.0);
        self.ui.help.tiles = Self::tile_views(tiles, self.ui.touch);
    }

    /// The tour card's demo: move it on to this frame's time and give the card its image and
    /// pointer. A new step plays its own demo from the start, in the frame its card first
    /// shows; the tour's end frees the images; nothing runs while no demo shows.
    fn tour_frame(&mut self) {
        let step = self.ui.tour.current();
        let demo = step.and_then(TourStep::demo);
        if self.ui.tour.step != self.tour_was {
            self.tour_was = self.ui.tour.step;
            if step.is_none() {
                if let Some(mut t) = self.tour_tiles.take() {
                    t.free(&mut self.egui);
                }
            } else if let (Some(t), Some(i)) = (self.tour_tiles.as_mut(), demo) {
                t.players[i].rewind();
            }
        }
        if let Some(t) = self.tour_tiles.as_mut() {
            t.marched = 0;
        }
        // The card showed last frame: it shows this step's demo now (the step may be new).
        let Some(i) = demo.filter(|_| self.ui.tour.shown.is_some()) else {
            self.ui.tour.tile = crate::ui::TileView::default();
            return;
        };
        let px = self.ui.tour.image * self.ppp;
        let size = (px.x.round() as u32, px.y.round() as u32);
        if size.0 < 8 || size.1 < 8 {
            return;
        }
        let tiles = self.tour_tiles.get_or_insert_with(|| crate::demo::Tiles::new(size));
        if tiles.size != size {
            tiles.resize(size);
        }
        tiles.advance(&[i], self.frame_at.0);
        let p = &tiles.players[i];
        self.ui.tour.tile = crate::ui::TileView {
            texture: tiles.texture(i),
            pointer: p.pointer(),
            down: p.down,
            key: p.key(self.ui.touch),
        };
    }

    /// The tour card stands over part of the view, where the scene is: while it shows, the
    /// scene is framed in the largest room the card leaves (`Hybrid::tour_room`), and framed in
    /// the whole view again when it goes. The room can change while the card shows (the render
    /// corner and the camera bar come a few frames after it in the browser, a new step's card
    /// is taller, the window turns, the assistant docks): the scene is framed in the new room
    /// then, unless the user has moved the camera since. A camera change in a frame where the
    /// room stays is the user's; one in the frame the room changes is the app's (the assistant
    /// docking shifts the view, a resize keeps the scene in it).
    fn tour_room(&mut self) {
        let (w, h) = (self.width as f32, self.height as f32);
        let free = egui::vec2(self.free_width(), h) / self.ppp;
        let room = self.ui.tour_room(egui::Rect::from_min_size(egui::Pos2::ZERO, free));
        let room = match (room, self.tour_framed) {
            (None, None) => return,
            // The card shows but leaves too little room: the scene stays where it is.
            (None, Some(_)) if self.ui.hits.contains_key("tour") => return,
            (None, Some(_)) => {
                self.tour_framed = None;
                self.frame_scene();
                return;
            }
            (Some(r), Some((was, cam, moved))) => {
                let same = (r.min - was.min).length() + (r.max - was.max).length() < 1.0;
                let moved = moved || (same && cam != self.cam);
                if same || moved {
                    self.tour_framed = Some((r, self.cam, moved));
                    return;
                }
                r
            }
            (Some(r), None) => r,
        };
        let r = room * self.ppp;
        let (lo, hi) = self.scene_box();
        self.cam.target = (lo + hi) * 0.5;
        self.cam.fit(lo, hi, w / h, 0.9);
        // Then zoom out until the scene's width and height each fit 90% of the room (the
        // target is in the middle of the view, so each half of the box is measured from it).
        for _ in 0..4 {
            let [x0, y0, x1, y1] = self.scene_on_screen();
            let (x, y) = ((x0 - w / 2.0).abs().max(x1 - w / 2.0), (y0 - h / 2.0).abs().max(y1 - h / 2.0));
            self.cam.distance *= (x / (0.45 * r.width())).max(y / (0.45 * r.height()));
        }
        self.cam.pan(r.center().x - w / 2.0, r.center().y - h / 2.0, h);
        self.tour_framed = Some((room, self.cam, false));
    }

    /// The tour card's demo: how many images the last frame marched, and the loops the shown
    /// demo played.
    pub fn tour_stats(&self) -> (usize, u64) {
        let t = self.tour_tiles.as_ref();
        let loops = self.ui.tour.shown.and_then(|i| t.map(|t| t.players[i].loops)).unwrap_or(0);
        (t.map_or(0, |t| t.marched), loops)
    }

    /// What each tile shows now, for the UI.
    fn tile_views(tiles: &crate::demo::Tiles, touch: bool) -> Vec<crate::ui::TileView> {
        (0..tiles.players.len())
            .map(|i| {
                let p = &tiles.players[i];
                crate::ui::TileView { texture: tiles.texture(i), pointer: p.pointer(), down: p.down, key: p.key(touch) }
            })
            .collect()
    }

    /// Help's tiles: how many images the last frame marched, and loops played by each demo.
    pub fn help_stats(&self) -> (usize, Vec<u64>) {
        self.help_tiles.as_ref().map_or((0, Vec::new()), |t| (t.marched, t.players.iter().map(|p| p.loops).collect()))
    }

    /// When the window next has to draw if no input comes first: `Some(ZERO)` while something
    /// is still moving (the render corner sampling, an export, the assistant's stream, an
    /// agent's call, an edit not yet drawn), egui's own request (a toast fading) after that,
    /// and None when nothing changes until input does, so the window can sleep instead of
    /// drawing the same image at the display's refresh rate.
    pub fn repaint_after(&self) -> Option<std::time::Duration> {
        let moving = self.export.is_some()
            || (self.preview_shown && !self.preview.converged())
            || (self.assistant.running() && !self.assistant.held())
            || !self.agent_host.is_empty()
            || self.agent_render.is_some()
            || matches!(self.agent_new, Some((_, _, Some(_))))
            || matches!(self.agent_rename, Some((_, Some(_))))
            || self.ui.toast_unshown()
            || self.scene.reshapes() != self.shape.0
            || !self.scene.map.dirty_bricks.is_empty()
            || !self.scene.map.dirty_cells.is_empty();
        if moving {
            return Some(std::time::Duration::ZERO);
        }
        // The draft is written by a frame, once the edits have rested.
        let draft = self.projects.due().map(|t| {
            std::time::Duration::from_secs_f64((t - self.frame_at.0).clamp(0.0, crate::projects::SETTLE) + 0.05)
        });
        let egui = (self.egui_delay != std::time::Duration::MAX).then_some(self.egui_delay);
        match (egui, draft) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// What agents asked of the host (a save, a new scene's window title), for a window to
    /// run while it draws nothing.
    pub fn take_host_actions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.agent_host)
    }

    /// Whether an agent's call has to wait: the user is in the middle of a drag, a box or a
    /// colour or material slider.
    pub fn agent_busy(&self) -> bool {
        // A save an agent asked for runs first, so it saves the scene as the agent left it.
        !self.agent_host.is_empty()
            // An agent's New scene waits for the user's answer to its confirm.
            || matches!(self.agent_new, Some((_, _, None)))
            // An agent's rename waits for the host (in the browser, the page) to answer.
            || matches!(self.agent_rename, Some((_, None)))
            || self.gesture.is_some()
            || self.moving.is_some()
            || self.marquee.is_some()
            || self.world_drag.is_some()
            || self.lifting()
            // A colour or material slider being dragged is one open edit until release.
            || (self.ui.color_edit.is_some() && self.ctx.input(|i| i.pointer.any_down()))
    }

    /// Run a terminal agent's tool call on the scene (see [`Agents::call`]): an edit applies
    /// at once as one undo step named after the agent, or with "Review every agent change"
    /// on, waits in the agents' change under review ([`Agents::stage`]), which every later
    /// call goes into until the user applies or discards it. Refused while an AI change is
    /// under review, since nothing else edits the scene then. What the agent has not heard
    /// yet (the user applied or discarded its edits) comes first. None while the call waits
    /// for the user's answer (a `new_scene` asking first): the host keeps it and calls again.
    pub fn agent_call(
        &mut self,
        conn: u64,
        client: &str,
        name: &str,
        args: &serde_json::Value,
    ) -> Option<Result<Reply, String>> {
        let now = self.agent_time();
        self.agents.begin_call(conn, now, name, args);
        let edits = self.agents.edits.len();
        let r = self.agent_call_run(conn, client, name, args);
        // A call that waits (New scene asking the user, a render export) stays running, and an
        // export ends once the host has written its files ([`Editor::finish_agent_call`]).
        if let Some(r) = &r
            && !self.agent_waits(conn)
            && name != vxr_mcp::live::EXPORT_TOOL
        {
            let plain = r.as_ref().map(|a| a.text.clone()).map_err(Clone::clone);
            self.agents.end_call(conn, now, &plain, (self.agents.edits.len() > edits).then_some(edits));
        }
        r
    }

    /// The time for an agent call: the last frame's, plus the wall clock's seconds since it, so a
    /// call served while no frame draws (the window is minimised) is stamped when it came, not
    /// when the window last drew.
    pub fn agent_time(&self) -> f64 {
        self.frame_at.0 + ((self.wall_clock)() - self.frame_at.1).max(0.0)
    }

    /// A request from agent `conn` is queued behind another (a render export, a New scene
    /// waiting for the user, a drag): its call shows as running, not as silence, unless the
    /// connection already has one running.
    pub fn agent_queued(&mut self, conn: u64, name: &str, args: &serde_json::Value) {
        if !self.agents.running(conn) {
            let now = self.agent_time();
            self.agents.begin_call(conn, now, name, args);
        }
    }

    /// The host answered connection `conn`'s call with `result` (an export, once its files are
    /// written or failed to be).
    pub fn finish_agent_call(&mut self, conn: u64, result: &Result<String, String>) {
        let now = self.agent_time();
        self.agents.end_call(conn, now, result, None);
    }

    fn agent_call_run(
        &mut self,
        conn: u64,
        client: &str,
        name: &str,
        args: &serde_json::Value,
    ) -> Option<Result<Reply, String>> {
        let agents_review = self.review.as_ref().filter(|r| r.agents.is_some());
        if name == vxr_mcp::live::REVIEW_STATUS {
            return Some(Ok(self.agents.status(conn, agents_review).into()));
        }
        if self.review.is_some() && agents_review.is_none() {
            return Some(Err(REVIEW_AGENT.into()));
        }
        if name == vxr_mcp::live::SAVE || name == vxr_mcp::live::NEW_SCENE {
            return self.agent_file(conn, client, name).map(|r| r.map(Reply::from));
        }
        if name == vxr_mcp::live::RENAME_SCENE {
            return self.agent_rename_scene(conn, args).map(|r| r.map(Reply::from));
        }
        let notice = self.agents.take_notices(conn);
        self.agents.camera = Some(self.look_camera());
        self.agents.image = None;
        let r = if name == vxr_mcp::live::RENDER_SETTINGS {
            self.agent_render_settings(client, args)
        } else if name == vxr_mcp::live::EXPORT_TOOL {
            self.agent_export(conn, args)
        } else if self.review.is_some() || (self.agents.review && crate::agents::edits(name, args)) {
            if self.review.is_none() {
                self.open_review(None);
            }
            let review = self.review.as_mut().unwrap();
            let r = self.agents.stage(&mut self.scene, review, conn, client, name, args);
            // A change whose every call failed is no change: it closes.
            if !review.session.steps().iter().any(|s| s.ok)
                && let Some(review) = self.review.take()
            {
                review.session.discard(&mut self.scene);
            }
            r
        } else {
            self.place_box();
            self.agents.call(&mut self.scene, conn, client, name, args)
        };
        if let At::Object(i) = self.scene.at() {
            self.last_object = Some(i);
        }
        let r = match notice {
            Some(n) => r.map(|t| format!("{n}\n{t}")).map_err(|e| format!("{n}\n{e}")),
            None => r,
        };
        let image = self.agents.image.take();
        Some(r.map(|t| Reply::with_png(t, image.as_deref())))
    }

    /// The user's view as `look` takes it, at the view's shape.
    fn look_camera(&self) -> vxr_ops::Camera {
        let (fwd, right, up) = self.cam.basis();
        vxr_ops::Camera {
            eye: self.cam.view_eye().into(),
            fwd: fwd.into(),
            right: right.into(),
            up: up.into(),
            ortho: self.cam.ortho,
            half: if self.cam.ortho { self.cam.half_height() } else { (self.cam.fov_y * 0.5).tan() },
            aspect: self.width.max(1) as f32 / self.height.max(1) as f32,
        }
    }

    /// A terminal agent's `render_settings`: the Render panel's settings, as the panel sets
    /// them (no undo step), and every setting after.
    fn agent_render_settings(&mut self, client: &str, args: &serde_json::Value) -> Result<String, String> {
        let before = self.ui.render.clone();
        // `focus_on` is a world cell, put in focus from the user's view as a click with the
        // Render panel's crosshair does it.
        let mut rest = args.clone();
        let cell = rest.as_object_mut().and_then(|o| o.remove("focus_on"));
        let mut next = before.clone();
        next.set_from(&rest)?;
        if let Some(c) = cell {
            if rest.get("focus").is_some() {
                return Err("focus_on: give focus or focus_on, not both".into());
            }
            let n: Vec<i32> = c
                .as_array()
                .map(|a| a.iter().filter_map(|v| v.as_i64().and_then(|n| i32::try_from(n).ok())).collect())
                .unwrap_or_default();
            let cell: [i32; 3] = n.try_into().map_err(|_| "focus_on: a world cell [x, y, z] of whole numbers")?;
            let map = self.scene.to_map(cell);
            next.focus = crate::render::focus_on(&self.cam, map).ok_or_else(|| {
                format!("focus_on {cell:?}: behind the user's view, so nothing there can be in focus; pick a cell in front of it")
            })?;
        }
        self.ui.render = next;
        if self.ui.render != before {
            self.ui.toast(&self.ctx, format!("{client} changed the render settings"));
        }
        Ok(self.ui.render.to_json().to_string())
    }

    /// A terminal agent's `export`, as the Export menu does it: the OBJ files, the PNG
    /// slices or the isometric sprite into [`Editor::agent_files`] for the host, or a render export started whose
    /// answer waits for it ([`Editor::agent_waits`]). Returns what it made.
    fn agent_export(&mut self, conn: u64, args: &serde_json::Value) -> Result<String, String> {
        if self.review.is_some() {
            return Err("a change waits for the user's review in vxr: export once they apply or discard it".into());
        }
        self.agent_files.clear();
        self.agent_folder = None;
        // The agent says which part it wants: the user's "Only the selection" switch is not
        // its to read, the selection is its own (the one its `select` made), and a call
        // with nothing selected is refused rather than widened.
        let kind = args.get("kind").and_then(serde_json::Value::as_str);
        let only = match args.get("selection") {
            None | Some(serde_json::Value::Null) => false,
            Some(v) => v.as_bool().ok_or("selection: true or false")?,
        };
        if only && !matches!(kind, Some("obj" | "slices" | "sprite")) {
            return Err("selection: only for kind obj, slices and sprite".into());
        }
        self.agent_selection = only.then(|| self.agents.selection(conn, &self.scene));
        let stem = self.part_stem(only);
        let part = if only { "the selection: " } else { "" };
        let only = self.agent_selection.clone();
        let only = only.as_deref();
        match kind {
            Some("obj") => {
                let (files, quads) = crate::files::obj_files(&self.scene, &stem, only)?;
                self.agent_files = files;
                Ok(format!("{part}{quads} quads"))
            }
            Some("slices") => {
                let (png, [w, h], layers) = crate::files::slices_png(&self.scene, only)?;
                self.agent_files = vec![(format!("{stem}-slices.png"), png)];
                Ok(format!("{part}{layers} layers side by side, {w} x {h} pixels"))
            }
            Some("sprite") => {
                let (png, [w, h]) = crate::files::sprite_png(&self.scene, only)?;
                self.agent_files = vec![(format!("{stem}-sprite.png"), png)];
                Ok(format!("{part}the isometric sprite, {w} x {h} pixels on a transparent background"))
            }
            Some("palette") => {
                let stem = format!("{}-palette", self.export_stem());
                self.agent_files = crate::files::palette_files(&self.scene, &stem)?;
                Ok(crate::files::PALETTE_WHAT.into())
            }
            Some("render") => {
                if self.export.is_some() {
                    return Err("a render export is already running in vxr: call again once it is done".into());
                }
                self.start_export()?;
                self.agent_render = Some(conn);
                self.agent_rendered = None;
                Ok("rendering".into())
            }
            Some("embed") => {
                if self.export.is_some() {
                    return Err("a render is already running in vxr: call again once it is done".into());
                }
                // Asked before the poster is traced: a build without the viewer says so at
                // once, and a browser starts fetching it now.
                self.viewer().map_err(|e| format!("could not embed: {e}"))?;
                self.start_embed_poster().map_err(|e| format!("could not embed: {e}"))?;
                self.agent_render = Some(conn);
                self.agent_rendered = None;
                Ok("rendering".into())
            }
            Some("turntable") => {
                if self.export.is_some() {
                    return Err("a render export is already running in vxr: call again once it is done".into());
                }
                self.start_turntable()?;
                self.agent_render = Some(conn);
                self.agent_rendered = None;
                Ok("rendering".into())
            }
            _ => Err("kind: obj, slices, sprite, palette, render, turntable or embed".into()),
        }
    }

    /// The embed viewer's files, named as [`crate::files::EMBED_VIEWER`], which an embed
    /// folder carries: at once, or None while they are on their way (a browser fetches them
    /// from the site the first time). An error says why this build or page has none.
    pub fn viewer(&mut self) -> Result<Option<Vec<crate::files::File>>, String> {
        match &mut self.embed_viewer {
            Some(source) => source(),
            None => Err("there is no embed viewer here".into()),
        }
    }

    /// An agent's embed folder into [`Editor::agent_files`], and what it is.
    fn agent_embed(&mut self, poster: Vec<u8>, viewer: Vec<crate::files::File>) -> Result<String, String> {
        let name = self.ui.scene_name.clone();
        self.agent_files = crate::files::embed_files(&self.scene, &name, poster, viewer)
            .map_err(|e| format!("could not embed: {e}"))?;
        self.agent_folder = Some(format!("{}-embed", crate::files::embed_stem(&name)));
        let (w, h) = crate::files::EMBED_POSTER;
        Ok(format!(
            "an embed folder: its index.html, served over HTTP, shows the scene live. A page shows it with \
             the folder's other files beside it and this tag:\n{}\nThe poster is {w} x {h} pixels, path-traced \
             at {} samples per pixel",
            crate::files::embed_snippet(&name),
            self.ui.render.samples()
        ))
    }

    /// Whether `conn`'s answer waits for its render export to end.
    pub fn agent_waits(&self, conn: u64) -> bool {
        self.agent_render == Some(conn)
    }

    /// How the agent's render export ended, once it did (finished, failed or cancelled); its
    /// PNG is then in [`Editor::agent_files`].
    pub fn take_agent_render(&mut self) -> Option<Result<String, String>> {
        self.agent_render?;
        if let Some(poster) = self.agent_poster.take() {
            match self.viewer() {
                Ok(Some(viewer)) => self.agent_rendered = Some(self.agent_embed(poster, viewer)),
                // Still on their way: the answer waits for them.
                Ok(None) => {
                    self.agent_poster = Some(poster);
                    return None;
                }
                Err(e) => self.agent_rendered = Some(Err(format!("could not embed: {e}"))),
            }
        }
        let r = self.agent_rendered.take().or_else(|| {
            self.export.is_none().then(|| {
                Err("the render export was cancelled in vxr (the user cancelled it or the scene changed)".to_string())
            })
        })?;
        self.agent_render = None;
        Some(r)
    }

    /// The agent waiting for its render export is gone: the export stops.
    pub fn forget_agent_render(&mut self) {
        if self.agent_render.take().is_some() {
            self.export = None;
            self.agent_rendered = None;
            self.agent_poster = None;
            self.agent_folder = None;
            self.agent_files.clear();
        }
    }

    /// An agent's `save` or `new_scene`: the window's own Save (Cmd-S, through the host, so a
    /// scene never saved opens the save dialog and the browser downloads) or New scene. Both
    /// wait while edits wait for review, and New scene with unsaved edits asks the user through
    /// the confirm the UI's New opens, answering once they started the new scene or kept this one.
    fn agent_file(&mut self, conn: u64, client: &str, name: &str) -> Option<Result<String, String>> {
        if self.review.is_some() {
            return Some(Err(format!(
                "edits wait for the user's review in vxr: {name} once they apply or discard them (review_status tells you)"
            )));
        }
        self.place_box();
        let scene = self.ui.scene_name.clone();
        if name == vxr_mcp::live::SAVE {
            self.agent_host.push(Action::Save);
            return Some(Ok(if self.agents.web {
                format!("vxr saves {scene} as Cmd-S does: the browser downloads it")
            } else if self.path.is_some() {
                format!("vxr saves {scene} as Cmd-S does, replacing its file")
            } else {
                format!(
                    "{scene} was never saved: vxr opens the save dialog for the user to choose where, as Cmd-S does"
                )
            }));
        }
        match self.agent_new.take() {
            Some((c, at, Some(false))) if c == conn => {
                return Some(Err(if self.loads == at {
                    format!("the user kept {scene}: they cancelled New scene, so nothing changed")
                } else {
                    format!("the user opened {scene} instead of starting a new scene: New scene did not run")
                }));
            }
            // The user started it from the confirm, as the UI's New does.
            Some((c, _, Some(true))) if c == conn => {}
            _ if self.scene.history().position() != self.saved_at => {
                self.ui.cmdk = None;
                self.ui.confirm_new = true;
                self.agent_new = Some((conn, self.loads, None));
                return None;
            }
            _ => {
                self.new_scene();
                self.agent_host.push(Action::New);
            }
        }
        Some(
            self.agents
                .call(&mut self.scene, conn, client, "scene_summary", &serde_json::json!({}))
                .map(|t| format!("new scene\n{t}")),
        )
    }

    /// An agent's `rename_scene`: the window's own Rename (the file menu's Rename…, through
    /// the host), answered once the host has renamed the file, its project and its place in
    /// the library, or said why not.
    fn agent_rename_scene(&mut self, conn: u64, args: &serde_json::Value) -> Option<Result<String, String>> {
        match self.agent_rename.take() {
            Some((c, Some(done))) if c == conn => {
                return Some(done.map(|name| format!("renamed the scene to {name}")));
            }
            // Another agent's rename is under way, or this one's: it waits.
            Some(pending) => {
                self.agent_rename = Some(pending);
                return None;
            }
            None => {}
        }
        if self.review.is_some() {
            return Some(Err(
                "edits wait for the user's review in vxr: rename_scene once they apply or discard them (review_status tells you)".into(),
            ));
        }
        let Some(name) = args.get("name").and_then(|n| n.as_str()) else {
            return Some(Err("rename_scene needs name: the scene's new name".into()));
        };
        if let Err(e) = vxr_core::files::scene_stem(name) {
            return Some(Err(e));
        }
        self.ui.scene_rename_to = Some(name.into());
        self.agent_host.push(Action::RenameScene);
        self.agent_rename = Some((conn, None));
        None
    }

    /// The host renamed the scene for an agent (or the user): how it went, for an agent's
    /// `rename_scene` waiting on it.
    pub fn agent_renamed(&mut self, done: Result<String, String>) {
        if let Some((_, answer @ None)) = &mut self.agent_rename {
            *answer = Some(done);
        }
    }

    /// A resource a terminal agent reads, or None for a uri that names nothing. Under the
    /// agents' review it reads the scene with their change.
    pub fn agent_read(&mut self, uri: &str) -> Option<Result<String, String>> {
        match &mut self.review {
            Some(r) if r.agents.is_some() => match uri {
                "vxr://scene/summary" => {
                    Some(r.session.call(&mut self.scene, "scene_summary", serde_json::json!({})).map_err(|e| e.message))
                }
                _ => self.agents.read(&mut self.scene, uri),
            },
            Some(_) => Some(Err(REVIEW_AGENT.into())),
            None => self.agents.read(&mut self.scene, uri),
        }
    }

    /// The Agents tab's "Review every agent change" switch. Turned off, a change
    /// already waiting stays for the user to apply or discard.
    fn review_agents(&mut self, on: bool) {
        self.agents.review = on;
        let msg = match (on, self.review.as_ref().is_some_and(|r| r.agents.is_some())) {
            (true, _) => "Agents' edits now wait for your review",
            (false, true) => "Agents' edits apply at once after this change under review",
            (false, false) => "Agents' edits apply at once",
        };
        self.ui.toast(&self.ctx, msg);
    }

    /// Undo on edit `i` in the Agents tab's ACTIVITY list.
    pub fn undo_agent_edit(&mut self, i: usize) {
        self.gesture = None;
        self.moving = None;
        self.world_drag = None;
        let msg = match self.agents.undo_edit(&mut self.scene, i) {
            Ok(label) => format!("Undid {label}"),
            Err(e) => format!("Could not undo: {e}"),
        };
        self.ui.toast(&self.ctx, msg);
    }

    /// Tab: show the world of every object, or go back to editing the last object's model
    /// (the first object's if none was edited yet).
    pub fn toggle_world(&mut self) {
        self.gesture = None;
        self.moving = None;
        self.marquee = None;
        self.world_drag = None;
        let s = &mut self.scene;
        let msg = match (s.at(), s.world()) {
            (_, None) => "A new scene is one model".to_string(),
            (At::World, Some(w)) => {
                let objects = w.objects();
                // A picked group edits its first object.
                let picked = s.picked().and_then(|p| w.objects_under(p).first().copied());
                let i = picked.or(self.last_object.filter(|i| objects.contains(i))).or(objects.first().copied());
                match i {
                    Some(i) if s.edit_object(i) => format!("Editing {}", object_name(s.world().unwrap(), i)),
                    _ => "No object to edit".into(),
                }
            }
            (at, Some(_)) => {
                if s.show_world() {
                    if let At::Object(i) = at {
                        self.last_object = Some(i);
                        s.pick(Some(i));
                    }
                    let n = s.world().unwrap().objects().len();
                    format!("World: {n} object{}", if n == 1 { "" } else { "s" })
                } else {
                    format!("The world is over {} voxels on an axis", vxr_core::scene::MAX_EXTENT)
                }
            }
        };
        self.ui.toast(&self.ctx, msg);
    }

    /// A scene tree row was clicked: pick the object in world mode, or edit its model.
    pub fn pick_node(&mut self, i: usize) {
        let s = &mut self.scene;
        match s.at() {
            At::World => {
                s.pick(Some(i));
            }
            At::Object(k) if k != i => {
                self.gesture = None;
                self.moving = None;
                self.marquee = None;
                if s.edit_object(i) {
                    self.last_object = Some(i);
                    let msg = format!("Editing {}", object_name(s.world().unwrap(), i));
                    self.ui.toast(&self.ctx, msg);
                }
            }
            _ => {}
        }
    }

    /// Hide or show tree node `i` in world mode, as one undo step.
    pub fn set_hidden(&mut self, i: usize, hidden: bool) {
        let Some(w) = self.scene.world() else { return };
        let name = node_name(w, i);
        let msg = if self.scene.edit_world(|w| w.set_hidden(i, hidden)).is_err() {
            "Tab to the world to hide objects".to_string()
        } else if hidden {
            format!("Hid {name}")
        } else {
            format!("Showing {name}")
        };
        self.ui.toast(&self.ctx, msg);
    }

    /// Move tree node `i` under group `parent` (0 is the top) in front of its child `before`,
    /// or to the end: the drop of a dragged tree row, one undo step, in world mode. It stays
    /// where it is in the world and stays picked.
    pub fn place_node(&mut self, i: usize, parent: usize, before: Option<usize>) {
        let Some(w) = self.scene.world().filter(|w| w.in_tree(i)) else { return };
        let (name, old) = (node_name(w, i), w.tree.parents()[i]);
        match self.scene.edit_world(|w| w.place(i, parent, before)) {
            Ok(true) => {
                self.scene.pick(Some(i));
                let msg = match parent {
                    _ if old == Some(parent) => format!("Moved {name} in the tree"),
                    0 => format!("Moved {name} out of its group"),
                    _ => format!("Moved {name} into {}", node_name(self.scene.world().unwrap(), parent)),
                };
                self.ui.toast(&self.ctx, msg);
            }
            Ok(false) => {}
            Err(_) => self.ui.toast(&self.ctx, "Tab to the world to move objects in the tree"),
        }
    }

    /// Move the picked object or group one place up or down among its group, as one undo
    /// step, in world mode.
    pub fn shift_node(&mut self, down: bool) {
        let msg = match (self.scene.at(), self.scene.picked()) {
            (At::World, Some(i)) => {
                let name = node_name(self.scene.world().unwrap(), i);
                match (self.scene.edit_world(|w| w.shift(i, down)), down) {
                    (Ok(true), false) => format!("Moved {name} up"),
                    (Ok(true), true) => format!("Moved {name} down"),
                    (_, false) => format!("{name} is already first in its group"),
                    (_, true) => format!("{name} is already last in its group"),
                }
            }
            (At::World, None) => "Click an object to pick it first".to_string(),
            _ => "Tab to the world to move objects in the tree".to_string(),
        };
        self.ui.toast(&self.ctx, msg);
    }

    /// Name tree node `i` (an empty name clears it), as one undo step, in world mode.
    pub fn rename(&mut self, i: usize, name: &str) {
        let name = name.trim();
        let Some(w) = self.scene.world() else { return };
        let new = (!name.is_empty()).then_some(name);
        if w.tree.nodes.get(i).is_none_or(|n| n.name.as_deref() == new.map(str::as_bytes)) {
            return;
        }
        if self.scene.set_node_name(i, new) {
            let msg = format!("Renamed to {}", node_name(self.scene.world().unwrap(), i));
            self.ui.toast(&self.ctx, msg);
        }
    }

    /// Put the picked object or group on layer `id`, as one undo step, in world mode.
    pub fn put_on_layer(&mut self, id: i32) {
        let Some(w) = self.scene.world() else { return };
        let msg = match self.scene.picked() {
            Some(i) if w.tree.nodes[i].layer == id => return,
            Some(i) => {
                let name = node_name(w, i);
                let _ = self.scene.edit_world(|w| w.put_on_layer(i, id));
                format!("Moved {name} to {}", layer_name(self.scene.world().unwrap(), id))
            }
            None => "Pick an object to move it to a layer".into(),
        };
        self.ui.toast(&self.ctx, msg);
    }

    /// Hide or show layer `id`, as one undo step, in world mode.
    pub fn set_layer_hidden(&mut self, id: i32, hidden: bool) {
        let Some(w) = self.scene.world() else { return };
        let name = layer_name(w, id);
        let msg = if self.scene.edit_world(|w| w.set_layer_hidden(id, hidden)).is_err() {
            "Tab to the world to hide layers".to_string()
        } else if hidden {
            format!("Hid layer {name}")
        } else {
            format!("Showing layer {name}")
        };
        self.ui.toast(&self.ctx, msg);
    }

    /// Add a layer named "layer N", as one undo step, in world mode.
    pub fn add_layer(&mut self) {
        let Some(w) = self.scene.world() else { return };
        let name = format!("layer {}", w.layers().iter().map(|l| l.id + 1).max().unwrap_or(0));
        let msg = match self.scene.edit_world(|w| w.add_layer(&name)) {
            Ok(_) => format!("Added {name}"),
            Err(_) => "Tab to the world to add layers".into(),
        };
        self.ui.toast(&self.ctx, msg);
    }

    /// Name layer `id` (an empty name clears it), as one undo step, in world mode.
    pub fn rename_layer(&mut self, id: i32, name: &str) {
        let name = name.trim();
        let Some(w) = self.scene.world() else { return };
        let new = (!name.is_empty()).then_some(name);
        if w.layers().iter().find(|l| l.id == id).is_none_or(|l| l.name.as_deref() == new.map(str::as_bytes)) {
            return;
        }
        if self.scene.edit_world(|w| w.set_layer_name(id, new)).is_ok() {
            let msg = format!("Renamed layer to {}", layer_name(self.scene.world().unwrap(), id));
            self.ui.toast(&self.ctx, msg);
        }
    }

    /// The scene's name without `.vox`, to name exports by.
    pub fn export_stem(&self) -> String {
        let n = self.ui.scene_name.trim_end_matches(".vox").trim_end_matches(".VOX");
        if n.is_empty() { "vxr" } else { n }.to_string()
    }

    /// The name stem of an OBJ, slices or sprite export: [`Editor::export_stem`], with
    /// `-selection` for an export of the selection, so it never takes the place of the
    /// whole scene's export.
    pub fn part_stem(&self, selection: bool) -> String {
        format!("{}{}", self.export_stem(), if selection { "-selection" } else { "" })
    }

    /// The selected voxels, when the OBJ, slices and sprite exports take only those now: the
    /// Export menu's "Only the selection" is on and some are selected. With nothing
    /// selected the switch changes nothing, so it is safe to leave on.
    pub fn exports_selection(&self) -> Option<Vec<[i32; 3]>> {
        (self.ui.export_selection && self.scene.selected_count() > 0).then(|| self.scene.selection().collect())
    }

    /// What an export's toast says first when it took only the selection.
    pub fn export_part(&self) -> &'static str {
        if self.exports_selection().is_some() { "the selection, " } else { "" }
    }

    /// The file name for the PNG slices export: the scene's name with `-slices.png`.
    pub fn slices_name(&self) -> String {
        format!("{}-slices.png", self.part_stem(self.exports_selection().is_some()))
    }

    /// The file name for the isometric sprite export: the scene's name with `-sprite.png`.
    pub fn sprite_name(&self) -> String {
        format!("{}-sprite.png", self.part_stem(self.exports_selection().is_some()))
    }

    /// Give slots 1 up the colours of the palette file `name` (a PNG or text the user picked
    /// for Import palette), as one undo step, and say what happened. A file that is not a
    /// palette changes nothing.
    pub fn import_palette(&mut self, name: &str, bytes: &[u8]) {
        let colors = match vxr_core::palette::parse(bytes) {
            Ok(colors) => colors,
            // The reason says what a palette file holds; it stays long enough to read.
            Err(e) => return self.ui.alert(&self.ctx, format!("Could not import {name}: {e}")),
        };
        self.gesture = None;
        let n = colors.len();
        let to = if n == 1 { "slot 1".to_string() } else { format!("slots 1 to {n}") };
        let msg = match self.scene.import_colors(&colors) {
            0 => format!("{name} has the colors {to} already have"),
            _ => format!("Imported {n} color{} from {name} into {to}", if n == 1 { "" } else { "s" }),
        };
        self.ui.toast(&self.ctx, msg);
    }

    /// Put the image file `name` (a PNG the user picked for Import image) into the model as
    /// voxels one cell thick, upright on the ground in front of the model, colours matched
    /// to the palette, as one undo step, and say what happened. A file that does not import changes
    /// nothing.
    pub fn import_image(&mut self, name: &str, bytes: &[u8]) {
        let done = vxr_core::image::decode(bytes).and_then(|img| {
            self.gesture = None;
            let done = self.scene.import_image(&img, None)?;
            Ok((img.width, img.height, done))
        });
        let (w, h, done) = match done {
            Ok(done) => done,
            // The reason says what an image to import must be; it stays long enough to read.
            Err(e) => return self.ui.alert(&self.ctx, format!("Could not import {name}: {e}")),
        };
        let plural = |n: usize| if n == 1 { "" } else { "s" };
        let grew = if done.grew { ", and the model grew to hold it" } else { "" };
        let msg = format!(
            "Imported {name} ({w}×{h}) as {} voxel{} in {} color{}{grew}",
            done.voxels,
            plural(done.voxels),
            done.slots,
            plural(done.slots)
        );
        self.ui.toast(&self.ctx, msg);
    }

    /// The file name for a palette export: the scene's name with `-palette` and `ext`.
    pub fn palette_name(&self, ext: &str) -> String {
        format!("{}-palette.{ext}", self.export_stem())
    }

    /// The file name for a render export: the scene's name with `-render.png`.
    pub fn export_name(&self) -> String {
        format!("{}-render.png", self.export_stem())
    }

    /// Start tracing an embed's poster: what the `<voxel-scene>` tag draws first (the whole
    /// scene from the viewer's first view, in the tag's shape) with the Render panel's
    /// light and samples, so the live scene takes over from the picture in place. The host
    /// gets [`Action::Embedded`] when it is traced.
    pub fn start_embed(&mut self) -> Result<(), String> {
        match self.start_embed_poster() {
            Ok(()) => {
                let spp = self.ui.render.samples();
                self.ui.toast(
                    &self.ctx,
                    format!("Rendering the embed's picture at {spp} spp. The tag is on the clipboard."),
                );
                Ok(())
            }
            Err(e) => {
                self.ui.toast(&self.ctx, format!("Could not embed: {e}"));
                Err(format!("could not embed: {e}"))
            }
        }
    }

    /// Start tracing the poster of an embed (see [`Editor::start_embed`]), with no toast.
    fn start_embed_poster(&mut self) -> Result<(), String> {
        let r = (|| {
            if self.export.is_some() {
                return Err("a render is running: wait for it or cancel it in the Render panel".to_string());
            }
            let (centre, radius) = vxr_core::bricks::framing(&self.scene.map).ok_or("the scene is empty")?;
            let (w, h) = crate::files::EMBED_POSTER;
            let cam = vxr_render::OrbitCamera {
                target: centre.into(),
                yaw: vxr_core::bricks::VIEW_YAW,
                pitch: vxr_core::bricks::VIEW_PITCH,
                distance: vxr_core::bricks::view_distance(radius, w as f32 / h as f32),
                fov_y: vxr_core::bricks::VIEW_HALF_FOV * 2.0,
                ortho: false,
            };
            let mut x = Export::start_sized(
                &self.gpu,
                &self.layout,
                &self.scene.palette,
                &self.scene.materials,
                cam,
                &self.ui.render,
                vxr_render::ViewColors::NEUTRAL.sky,
                (w, h),
            )?;
            x.embed = true;
            Ok(x)
        })();
        self.export = Some(r?);
        self.embedded = None;
        Ok(())
    }

    /// Publish the scene as it is now to `project`'s public link, named `name`: trace its
    /// poster, then send the snapshot `vox` with it (see the embed branch of the frame's
    /// export check).
    pub fn start_publish(&mut self, project: String, name: String, vox: Vec<u8>) -> Result<(), String> {
        if self.publish_job.is_some() || self.library.publishing() {
            return Err("a publish is already on its way".into());
        }
        self.start_embed_poster()?;
        self.publish_job = Some((project, name, vox));
        Ok(())
    }

    /// Whether a publish waits for its poster, or for its answer.
    pub fn publishing(&self) -> bool {
        self.publish_job.is_some() || self.library.publishing()
    }

    /// Start a PNG export of the corner's view with the Render panel's settings.
    pub fn start_export(&mut self) -> Result<(), String> {
        let r = Export::start(
            &self.gpu,
            &self.layout,
            &self.scene.palette,
            &self.scene.materials,
            self.cam,
            &self.ui.render,
            vxr_render::ViewColors::NEUTRAL.sky,
        );
        match r {
            Ok(x) => {
                let (w, h) = x.size();
                self.export = Some(x);
                self.ui.show_render = true;
                self.ui.toast(&self.ctx, format!("Rendering {w}×{h} at {} spp", self.ui.render.samples()));
                Ok(())
            }
            Err(e) => {
                self.ui.toast(&self.ctx, format!("Could not export: {e}"));
                Err(format!("could not export: {e}"))
            }
        }
    }

    /// Start a turntable export: the corner's view turned once around its target, a PNG per
    /// frame, with the Render panel's settings.
    pub fn start_turntable(&mut self) -> Result<(), String> {
        let r = Export::turntable(
            &self.gpu,
            &self.layout,
            &self.scene.palette,
            &self.scene.materials,
            self.cam,
            &self.ui.render,
            vxr_render::ViewColors::NEUTRAL.sky,
        );
        match r {
            Ok(x) => {
                let ((w, h), frames) = (x.size(), self.ui.render.turntable_frames());
                self.export = Some(x);
                self.turned = None;
                self.ui.show_render = true;
                let spp = self.ui.render.samples();
                self.ui.toast(&self.ctx, format!("Rendering a turntable: {frames} frames of {w}×{h} at {spp} spp"));
                Ok(())
            }
            Err(e) => {
                self.ui.toast(&self.ctx, format!("Could not export: {e}"));
                Err(format!("could not export: {e}"))
            }
        }
    }

    /// The scene replaced its map (a resize or crop, or their undo): upload the new one and
    /// keep the camera on the same world point, so the view does not jump.
    fn reshaped(&mut self) {
        let old = self.shape.1;
        self.shape = (self.scene.reshapes(), self.scene.origin);
        let d: [i32; 3] = std::array::from_fn(|a| old[a] - self.scene.origin[a]);
        self.cam.target += Vec3::new(d[0] as f32, d[1] as f32, d[2] as f32);
        // A map too big to upload leaves the old buffers (stale, never partly written to) on
        // screen until an edit or undo brings the scene back within reach.
        let (dev, queue) = (&self.gpu.device, &self.gpu.queue);
        if let Err(e) = self.map.reupload(dev, queue, &self.scene.map, &self.scene.palette) {
            self.ui.alert(&self.ctx, format!("The view cannot show this scene any more: {e}"));
        }
        self.scene.map.take_dirty();
        self.scene.map.take_dirty_box();
        self.sel_shown = (u64::MAX, 0);
        self.cursor = None;
        self.preview.restart();
        if self.export.take().is_some() {
            self.ui.toast(&self.ctx, "Export cancelled: the scene changed");
        }
    }

    /// The preview's size: 640x360 in the corner, one pixel per point of the view in the full
    /// render view (half the pixels at 2x, so it converges in about the same time as the
    /// corner per area of screen), or the corner's size when that would not fit the device.
    fn preview_size(&self, full: bool) -> (u32, u32) {
        let corner = (vxr_render::preview::PREVIEW_W, vxr_render::preview::PREVIEW_H);
        if !full {
            return corner;
        }
        let pt = |px: u32| ((px as f32 / self.ppp.max(1.0)).round() as u32).max(1);
        let size = (pt(self.width), pt(self.height));
        if Preview::fits(&self.gpu.device, size.0, size.1) { size } else { corner }
    }

    /// Make the preview again at `size`, keeping its settings; it restarts.
    fn resize_preview(&mut self, size: (u32, u32)) {
        let (dev, queue) = (&self.gpu.device, &self.gpu.queue);
        let mut p = Preview::sized(dev, queue, &self.layout, &self.palette, self.gpu.timestamps, size);
        p.set_materials(queue, &self.materials);
        p.lighting = self.preview.lighting;
        p.max_spp = self.preview.max_spp;
        p.set_backdrop(self.renderer.colors.sky);
        p.restarts = self.preview.restarts + 1;
        if let Some(r) = &self.review {
            p.set_hidden(dev, queue, &r.ghost_mask(&self.scene));
        }
        self.preview = p;
        self.preview_shown = false;
    }

    /// Draw a frame; returns `Action::Exported` when an export finished this frame.
    fn draw(
        &mut self,
        shapes: Vec<egui::epaint::ClippedShape>,
        ppp: f32,
        textures: egui::TexturesDelta,
        view: &wgpu::TextureView,
    ) -> Option<Action> {
        if self.scene.reshapes() != self.shape.0 {
            self.reshaped();
        }
        let (dev, queue) = (&self.gpu.device, &self.gpu.queue);
        if self.scene.palette != self.palette {
            self.palette = self.scene.palette;
            self.map.set_palette(queue, &self.palette);
            self.preview.set_palette(queue, &self.palette);
            if let Some(x) = &mut self.export {
                x.set_palette(queue, &self.palette);
            }
        }
        if self.scene.materials != self.materials {
            self.materials = self.scene.materials;
            self.preview.set_materials(queue, &self.materials);
            if let Some(x) = &mut self.export {
                x.set_materials(queue, &self.materials);
            }
        }
        let edit = self.scene.map.take_dirty_box().map(|(lo, hi)| EditBox::voxels(lo, hi));
        let was_stale = self.map.stale();
        match self.map.upload_dirty(dev, queue, &mut self.scene.map, &self.scene.palette) {
            Err(e) => {
                // Said once, when the view first stops matching the scene, not on every edit after.
                if !was_stale {
                    self.ui.alert(
                        &self.ctx,
                        format!("The view cannot show this scene any more: {e}. Undo to bring it back."),
                    );
                }
            }
            // Every edit while stale sampled the old buffers, not just the last one's box.
            Ok(_) if was_stale && !self.map.stale() => {
                self.preview.restart();
                if self.export.take().is_some() {
                    self.ui.toast(&self.ctx, "Export cancelled: the scene changed");
                }
            }
            Ok(_) => {}
        }
        for problem in self.gpu.take_problems() {
            eprintln!("vxr: {problem}");
            self.ui.alert(&self.ctx, problem);
        }
        // The selection mask follows brick slots, which only move when cells fill or empty:
        // build it again then while something is selected, not on a repaint.
        let sel = (self.scene.selection_version(), self.scene.map.fills);
        if sel.0 != self.sel_shown.0 || (sel != self.sel_shown && self.ui.selected > 0) {
            self.sel_shown = sel;
            self.renderer.set_selection(dev, queue, &self.scene.selection_mask());
        }
        // The ghost of a change under review follows brick slots too; the render corner hides
        // its removals, which stay in the map until Apply.
        let ghost = self.review.as_ref().map(|r| (r.version, self.scene.map.fills));
        if ghost != self.ghost_shown {
            self.ghost_shown = ghost;
            let words = self.review.as_ref().map(|r| r.ghost_mask(&self.scene)).unwrap_or_default();
            self.renderer.set_ghost(dev, queue, &words);
            self.preview.set_hidden(dev, queue, &words);
        }
        let busy =
            self.gesture.is_some() || self.moving.is_some() || self.marquee.is_some() || self.world_drag.is_some();
        let tint = if busy { None } else { self.cursor.filter(|t| !t.ground).map(|t| t.voxel) };
        self.renderer.guides = Guides {
            bounds: self.scene.map.size_voxels(),
            floor: self.scene.floor,
            grid: self.ui.grid,
            ground: self.ui.ground,
            frame: self.ui.frame,
            line: ppp,
        };
        self.renderer.set_camera(queue, &self.cam, tint);
        let mut enc = dev.create_command_encoder(&Default::default());
        // The preview's passes go first so they can be timed on their own (see preview.rs).
        let corner = self.ui.render_rect.filter(|_| self.ui.show_render);
        let want = self.preview_size(corner.is_some() && self.ui.full_render);
        if (self.preview.width, self.preview.height) != want {
            self.resize_preview(want);
        }
        let (dev, queue) = (&self.gpu.device, &self.gpu.queue);
        if let Some(x) = &mut self.export {
            x.encode(queue, &mut enc, &self.map, edit);
        }
        // An export takes the corner's GPU time; the corner keeps its last image meanwhile.
        let paused = corner.is_some() && self.export.is_some();
        if corner.is_some() && !paused {
            if !self.preview_shown {
                self.preview.restart();
            }
            let idle = now_ms() - self.last_input > IDLE_MS;
            self.preview.encode(queue, &mut enc, &self.map, &self.cam, edit, idle);
        }
        // This frame's edit went only to the export, so an edit while paused leaves the
        // corner stale until it restarts.
        self.preview_shown = corner.is_some() && !(paused && (edit.is_some() || !self.preview_shown));
        // The full render view covers every pixel, so the voxel view under it is not drawn.
        let full = corner.is_some() && self.ui.full_render;
        if !full {
            self.renderer.march(&mut enc, &self.map, None);
        }
        // Help's tiles that show and changed, before the egui pass draws them.
        if let Some(t) = self.help_tiles.as_mut().filter(|_| self.ui.help.open) {
            t.encode(&self.gpu, &self.layout, &self.renderer, &mut self.egui, &mut enc, &self.ui.help.shown, ppp);
        }
        if let (Some(t), Some(i)) = (self.tour_tiles.as_mut(), self.ui.tour.shown) {
            t.encode(&self.gpu, &self.layout, &self.renderer, &mut self.egui, &mut enc, &[i], ppp);
        }
        if let Some(r) = corner {
            let px = [r.left() * ppp, r.top() * ppp, r.width() * ppp, r.height() * ppp];
            let radius = if full { 0.0 } else { crate::ui::R as f32 * ppp };
            self.preview.composite_into(dev, queue, &mut enc, &self.renderer.color, px, radius);
        }
        self.renderer.blit(&mut enc, view, None);
        let jobs = self.ctx.tessellate(shapes, ppp);
        for (id, deltas) in &textures.set {
            for delta in deltas {
                self.egui.update_texture(dev, queue, *id, delta);
            }
        }
        let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: [self.width, self.height], pixels_per_point: ppp };
        let extra = self.egui.update_buffers(dev, queue, &mut enc, &jobs, &screen);
        {
            let pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("egui"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            self.egui.render(&mut pass.forget_lifetime(), &jobs, &screen);
        }
        for id in &textures.free {
            self.egui.free_texture(id);
        }
        queue.submit(extra.into_iter().chain([enc.finish()]));
        if corner.is_some() {
            self.preview.after_submit(dev);
        }
        let embed = self.export.as_ref().is_some_and(|x| x.embed);
        let done = self.export.as_mut().and_then(|x| x.after_submit(&self.gpu).map(|r| (r, x.size())));
        // The export is an agent's, whose answer waits for it.
        let agent = self.agent_render.is_some() && self.agent_rendered.is_none();
        // One picture, or a turntable's frames.
        let turn = self.export.as_ref().is_some_and(|x| x.frame().is_some());
        let done = done.map(|(r, size)| (r.map(|mut pngs| (pngs.pop().unwrap_or_default(), pngs)), size));
        match done {
            Some((Ok((last, mut frames)), (w, h))) if turn => {
                self.export = None;
                frames.push(last);
                let (n, spp) = (frames.len(), self.ui.render.samples());
                if agent {
                    match crate::files::turntable_files(&self.ui.scene_name, frames) {
                        Ok((folder, files)) => {
                            let turn = files.last().map_or("", |f| f.0.as_str());
                            self.agent_rendered = Some(Ok(format!(
                                "a turntable: {n} frames of {w} x {h} at {spp} samples per pixel, one full turn of the \
                                 user's view around its target, numbered in order so they loop, and {turn}, the same \
                                 frames as one animated PNG that loops (a turn in {} seconds)",
                                crate::files::TURN_SECONDS
                            )));
                            self.agent_files = files;
                            self.agent_folder = Some(folder);
                        }
                        Err(e) => {
                            self.agent_rendered = Some(Err(format!("the turntable could not be put together: {e}")))
                        }
                    }
                    None
                } else {
                    self.turned = Some(frames);
                    Some(Action::Turned)
                }
            }
            Some((Ok((png, _)), _)) if embed && agent => {
                self.export = None;
                self.agent_poster = Some(png);
                None
            }
            Some((Ok((png, _)), _)) if embed && self.publish_job.is_some() => {
                self.export = None;
                if let Some((project, name, vox)) = self.publish_job.take() {
                    let copy = self.library.share(&self.projects, &project).is_none().then_some(self.publish_copy);
                    self.library.publish(&self.projects, &project, &name, vox, Some(png), copy);
                }
                None
            }
            Some((Ok((png, _)), _)) if embed => {
                self.export = None;
                self.embedded = Some(png);
                Some(Action::Embedded)
            }
            Some((Err(e), _)) if embed => {
                self.export = None;
                if agent {
                    self.agent_rendered = Some(Err(format!("could not embed: {e}")));
                }
                let what = if self.publish_job.take().is_some() { "publish" } else { "embed" };
                self.ui.toast(&self.ctx, format!("Could not {what}: {e}"));
                None
            }
            Some((Ok((png, _)), (w, h))) if agent => {
                self.export = None;
                self.agent_files = vec![(self.export_name(), png)];
                self.agent_rendered =
                    Some(Ok(format!("rendered {w} x {h} at {} samples per pixel", self.ui.render.samples())));
                None
            }
            Some((Ok((png, _)), size)) => {
                self.export = None;
                self.exported = Some((png, size));
                Some(Action::Exported)
            }
            Some((Err(e), _)) => {
                self.export = None;
                if agent {
                    self.agent_rendered = Some(Err(format!("could not export: {e}")));
                }
                self.ui.toast(&self.ctx, format!("Could not export: {e}"));
                None
            }
            None => None,
        }
    }
}

/// Palette indices with voxels in the scene, from the map's per-colour counts.
fn used(scene: &Scene) -> [bool; 256] {
    let mut u = [false; 256];
    for (i, c) in scene.map.counts.iter().enumerate().skip(1) {
        u[i] = *c > 0;
    }
    u
}

/// An object's name, or "object N" (its place among the objects) when it has none.
pub fn object_name(w: &vxr_core::World, i: usize) -> String {
    match &w.tree.nodes[i].name {
        Some(n) => String::from_utf8_lossy(n).into_owned(),
        None => format!("object {}", w.objects().iter().position(|&k| k == i).map_or(i, |k| k + 1)),
    }
}

/// A tree node's name: its own, or "object N" / "group N" by its place among its kind.
pub fn node_name(w: &vxr_core::World, i: usize) -> String {
    match (&w.tree.nodes[i].name, w.model_of(i)) {
        (Some(n), _) => String::from_utf8_lossy(n).into_owned(),
        (None, Some(_)) => object_name(w, i),
        (None, None) => {
            let groups: Vec<usize> = w.tree.order().into_iter().skip(1).filter(|&k| w.model_of(k).is_none()).collect();
            format!("group {}", groups.iter().position(|&k| k == i).map_or(i, |k| k + 1))
        }
    }
}

/// A layer's name: its own, or "layer N" by its id.
pub fn layer_name(w: &vxr_core::World, id: i32) -> String {
    match w.layers().into_iter().find(|l| l.id == id).and_then(|l| l.name) {
        Some(n) => String::from_utf8_lossy(&n).into_owned(),
        None => format!("layer {id}"),
    }
}

/// The LAYERS list under the scene tree: every layer by id with its object count, whenever
/// the tree shows.
pub fn layer_rows(s: &Scene) -> Vec<LayerRow> {
    let Some(w) = s.world() else { return Vec::new() };
    let objects = w.objects();
    if objects.len() < 2 {
        return Vec::new();
    }
    w.layers()
        .into_iter()
        .map(|l| LayerRow {
            id: l.id,
            name: layer_name(w, l.id),
            objects: objects.iter().filter(|&&i| w.tree.nodes[i].layer == l.id).count(),
            hidden: l.hidden,
        })
        .collect()
}

/// The scene tree's rows: every node under the root in tree order, once there are two
/// objects or more (none otherwise, so a single model stays clean).
pub fn tree_rows(s: &Scene) -> Vec<TreeRow> {
    let Some(w) = s.world() else { return Vec::new() };
    let objects = w.objects();
    if objects.len() < 2 {
        return Vec::new();
    }
    let parents = w.tree.parents();
    let mut users = vec![0; w.models.len()];
    for &i in &objects {
        if let Some(m) = w.model_of(i) {
            users[m] += 1;
        }
    }
    w.tree
        .order()
        .into_iter()
        .skip(1)
        .map(|i| {
            let (mut depth, mut k) = (0, parents[i]);
            while let Some(p) = k {
                depth += parents[p].is_some() as usize;
                k = parents[p];
            }
            let model = w.model_of(i);
            // The model being edited lives in the scene's map until it is stored back.
            let size = match (model, s.at()) {
                (Some(_), At::Object(e)) if w.model_of(e) == model => s.bounds().size,
                (Some(m), _) => w.models[m].size_voxels(),
                (None, _) => [0; 3],
            };
            TreeRow {
                node: i,
                depth,
                name: node_name(w, i),
                group: model.is_none(),
                linked: model.map_or(0, |m| users[m]),
                size,
                hidden: w.tree.nodes[i].hidden,
                shown: w.shown(i),
                layer: w.tree.nodes[i].layer,
            }
        })
        .collect()
}

/// The wall clock's seconds, from the desktop's monotonic clock; the page has no `Instant` and
/// sets its own ([`Editor::wall_clock`]).
#[cfg(not(target_arch = "wasm32"))]
fn default_wall_clock() -> f64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_secs_f64()
}

#[cfg(target_arch = "wasm32")]
fn default_wall_clock() -> f64 {
    0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Scene {
        let f = vxr_vox::fixtures::all().into_iter().find(|f| f.name == name).unwrap();
        Scene::from_vox(&f.builder.build().write()).unwrap()
    }

    #[test]
    fn tree_rows_show_from_the_second_object() {
        assert!(tree_rows(&Scene::new(NEW_SIZE)).is_empty());
        assert!(tree_rows(&fixture("01-single-voxel")).is_empty());
        let mut s = fixture("22-world");
        let rows = tree_rows(&s);
        let names: Vec<_> = rows.iter().map(|r| (r.name.as_str(), r.depth, r.group)).collect();
        assert_eq!(
            names,
            [
                ("slab", 0, false),
                ("trees", 0, true),
                ("tree a", 1, false),
                ("tree b", 1, false),
                ("grove", 1, true),
                ("tree c", 2, false),
                ("gem", 0, false),
                ("lost gem", 0, false),
            ]
        );
        let row = |rows: &[TreeRow], n: &str| rows.iter().find(|r| r.name == n).unwrap().clone();
        assert_eq!(row(&rows, "tree c").linked, 3);
        assert_eq!(row(&rows, "slab").size, [8, 1, 8]);
        assert!(row(&rows, "lost gem").hidden && !row(&rows, "gem").hidden && !row(&rows, "gem").shown);
        // Hiding a group hides the rows under it; unnamed nodes get names by their kind.
        let (trees, slab) = (row(&rows, "trees").node, row(&rows, "slab").node);
        s.edit_world(|w| {
            w.set_hidden(trees, true);
            w.set_name(trees, None);
            w.set_name(slab, None);
        })
        .unwrap();
        let rows = tree_rows(&s);
        assert!(!row(&rows, "tree a").shown && !row(&rows, "group 1").shown);
        assert_eq!(rows[0].name, "object 1");
        // The model being edited reports the scene's bounds.
        assert!(s.edit_object(slab));
        s.set_bounds([0, 0, 0], [8, 3, 8]).unwrap();
        assert_eq!(tree_rows(&s)[0].size, [8, 3, 8]);
    }

    #[test]
    fn layer_rows_list_every_layer_with_its_objects() {
        assert!(layer_rows(&fixture("01-single-voxel")).is_empty());
        let mut s = fixture("22-world");
        let rows: Vec<_> = layer_rows(&s).into_iter().map(|l| (l.id, l.name, l.objects, l.hidden)).collect();
        assert_eq!(
            rows,
            [(0, "ground".into(), 2, false), (1, "trees".into(), 3, false), (2, "secret".into(), 1, true)]
        );
        // A layer an object is on without a LAYR entry is listed by its id.
        let gem = tree_rows(&s).into_iter().find(|r| r.name == "gem").unwrap().node;
        s.edit_world(|w| w.put_on_layer(gem, 5)).unwrap();
        let last = layer_rows(&s).pop().unwrap();
        assert_eq!((last.id, last.name.as_str(), last.objects), (5, "layer 5", 1));
        assert_eq!(tree_rows(&s).iter().find(|r| r.node == gem).unwrap().layer, 5);
    }
}
