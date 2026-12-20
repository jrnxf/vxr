//! Headless run for evidence and smoke testing: no window, so it works with the screen
//! locked. It renders the editor offscreen, drives every tool through the same pointer path
//! the window uses, saves and reopens the scene, and writes screenshots.

use std::path::{Path, PathBuf};

use vxr_app::Editor;
use vxr_app::editor::{Button, HERE, NEW_SIZE};
use vxr_app::host::{Opened, Platform, Saved, run_action};
use vxr_app::projects::Project;
use vxr_app::ui::{Action, Live, Region, Shape, Tool};
use vxr_core::Scene;
use vxr_render::Gpu;
use vxr_render::gpu::read_texture;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;
/// Logical size, the mockups' 1280x800.
const POINTS: (u32, u32) = (1280, 800);

struct Shot {
    ed: Editor,
    target: wgpu::Texture,
    /// egui time in seconds, so double clicks and drags see time move forward.
    time: f64,
    /// What the editor asked its host to do (open, save, export), oldest first.
    host: Vec<Action>,
    /// The system's light or dark setting, as a window reports it (none: unknown).
    system: Option<egui::Theme>,
    /// The last text a frame put on the clipboard.
    copied: Option<String>,
}

impl Shot {
    fn new(scene: Scene, name: &str, ppp: f32) -> Result<Self, String> {
        Self::sized(scene, name, ppp, POINTS)
    }

    fn sized(scene: Scene, name: &str, ppp: f32, points: (u32, u32)) -> Result<Self, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let gpu = pollster::block_on(Gpu::new(instance, None))?;
        let (w, h) = ((points.0 as f32 * ppp) as u32, (points.1 as f32 * ppp) as u32);
        let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("shot"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let mut ed = Editor::new(gpu, scene, name, FORMAT, (w, h), ppp, crate::native::fonts())?;
        // Stand-ins named as the viewer's files: the real ones are checked in a browser.
        ed.embed_viewer = Some(Box::new(|| {
            Ok(Some(vxr_app::files::EMBED_VIEWER.iter().map(|n| (n.to_string(), n.as_bytes().to_vec())).collect()))
        }));
        Ok(Self { ed, target, time: 0.0, host: Vec::new(), system: None, copied: None })
    }

    /// Draw `n` frames (egui needs a couple to lay out and upload fonts).
    fn frames(&mut self, n: usize) {
        self.frames_with(n, Vec::new());
    }

    /// Draw `n` frames, the first with `events` as egui input.
    fn frames_with(&mut self, n: usize, mut events: Vec<egui::Event>) {
        let view = self.target.create_view(&Default::default());
        for _ in 0..n {
            let size = egui::vec2(self.ed.width as f32 / self.ed.ppp, self.ed.height as f32 / self.ed.ppp);
            self.time += 1.0 / 60.0;
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                time: Some(self.time),
                events: std::mem::take(&mut events),
                system_theme: self.system,
                ..Default::default()
            };
            input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point =
                Some(self.ed.native_ppp);
            let (host, platform) = self.ed.frame(input, &view);
            self.host.extend(host);
            for c in platform.commands {
                if let egui::OutputCommand::CopyText(text) = c {
                    self.copied = Some(text);
                }
            }
        }
    }

    fn save_png(&self, path: &Path) -> Result<(), String> {
        let (dev, queue) = (&self.ed.gpu.device, &self.ed.gpu.queue);
        let mut px = pollster::block_on(read_texture(dev, queue, &self.target));
        for p in px.as_chunks_mut::<4>().0 {
            *p = [p[2], p[1], p[0], 255];
        }
        let f = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut e = png::Encoder::new(std::io::BufWriter::new(f), self.target.width(), self.target.height());
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        e.write_header().and_then(|mut w| w.write_image_data(&px)).map_err(|e| e.to_string())?;
        println!("wrote {}", path.display());
        Ok(())
    }

    /// A pixel near the middle of the view whose pointer lands on the top face of a voxel.
    fn top_face_pixel(&mut self, from: [f32; 2]) -> Result<[f32; 2], String> {
        let step = 6.0 * self.ed.ppp;
        for r in 0..200 {
            for k in 0..8 {
                let a = k as f32 * std::f32::consts::FRAC_PI_4;
                let p = [from[0] + a.cos() * r as f32 * step, from[1] + a.sin() * r as f32 * step];
                self.ed.pointer_moved(Some(p));
                if self.ed.cursor().is_some_and(|t| !t.ground && t.normal == [0, 1, 0]) {
                    return Ok(p);
                }
            }
        }
        Err("no top face found near the middle of the view".into())
    }

    /// Press at `at`, move through `path` (pixel offsets), release.
    fn stroke(&mut self, at: [f32; 2], path: &[[f32; 2]]) {
        self.ed.pointer_moved(Some(at));
        self.ed.button(Button::Left, true, false);
        for d in path {
            self.ed.pointer_moved(Some([at[0] + d[0], at[1] + d[1]]));
        }
        self.ed.button(Button::Left, false, false);
    }

    /// The middle of a named part of the UI, in points (see `Hybrid::hits`).
    fn at(&self, name: &str) -> Result<egui::Pos2, String> {
        self.ed.ui.hits.get(name).map(|r| r.center()).ok_or_else(|| format!("{name} is not on screen"))
    }

    /// Press the left button at `from` (points), move to `to` in a few steps, release, with
    /// `modifiers` held, all as egui input.
    fn ui_drag(&mut self, from: egui::Pos2, to: egui::Pos2, modifiers: egui::Modifiers) {
        let button =
            |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers };
        self.frames_with(1, vec![egui::Event::ModifiersChanged(modifiers), egui::Event::PointerMoved(from)]);
        self.frames_with(1, vec![button(from, true)]);
        if from != to {
            for k in 1..=6 {
                self.frames_with(1, vec![egui::Event::PointerMoved(from + (to - from) * k as f32 / 6.0)]);
            }
        }
        self.frames_with(1, vec![button(to, false)]);
        self.frames_with(2, vec![egui::Event::ModifiersChanged(egui::Modifiers::NONE)]);
    }

    fn ui_click(&mut self, name: &str) -> Result<(), String> {
        let p = self.at(name)?;
        self.ui_drag(p, p, egui::Modifiers::NONE);
        Ok(())
    }

    /// Open the file menu from the scene name, wait out its 150 ms grow, and click `row`.
    fn open_file_row(&mut self, row: &str) -> Result<(), String> {
        self.ui_click("scene-select")?;
        self.frames(12);
        self.ui_click(row)
    }

    /// Click a field, replace its text with `text` and press Enter.
    fn type_into(&mut self, name: &str, text: &str) -> Result<(), String> {
        self.ui_click(name)?;
        let key =
            |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
        self.frames_with(1, vec![key(egui::Key::A, egui::Modifiers::COMMAND)]);
        self.frames_with(1, vec![egui::Event::Text(text.into())]);
        self.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        Ok(())
    }

    /// Hold modifier keys from the next frame on, as the window would report them.
    fn hold(&mut self, m: egui::Modifiers) {
        self.frames_with(1, vec![egui::Event::ModifiersChanged(m)]);
    }

    fn tool(&mut self, tool: Tool, shape: Shape) {
        (self.ed.ui.tool, self.ed.ui.shape) = (tool, shape);
    }

    fn voxels(&self) -> u64 {
        self.ed.scene.map.voxels
    }
}

/// Every step that printed FAIL, so one failure does not hide the steps after it.
static FAILED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Print a step as ok or FAIL and go on: the run reports every FAIL at its end (`finish`). A step
/// that cannot go on without an earlier one still stops the run with its own error.
fn check(ok: bool, what: String) -> Result<(), String> {
    println!("{} {what}", if ok { "ok  " } else { "FAIL" });
    if !ok {
        FAILED.lock().unwrap_or_else(|e| e.into_inner()).push(what);
    }
    Ok(())
}

/// The run's result: an error naming every step that failed, whether the run got to its end or
/// stopped at an error of its own.
fn finish(result: Result<(), String>) -> Result<(), String> {
    let failed = std::mem::take(&mut *FAILED.lock().unwrap_or_else(|e| e.into_inner()));
    if failed.is_empty() {
        return result;
    }
    let mut report = format!("{} step(s) FAILED:", failed.len());
    for what in &failed {
        report.push_str(&format!("\n  FAIL {what}"));
    }
    if let Err(e) = result {
        report.push_str(&format!("\nand the run stopped: {e}"));
    }
    Err(report)
}

pub fn run(dir: &Path, scene: Option<&Path>) -> Result<(), String> {
    fixed_samples();
    finish(run_steps(dir, scene))
}

/// `VXR_SHOT_SAMPLES=<n>`: trace n full samples a frame instead of what a GPU time budget allows,
/// so the path-traced steps take a set number of frames on a software GPU too.
fn fixed_samples() {
    let n = std::env::var("VXR_SHOT_SAMPLES").ok().and_then(|v| v.parse().ok());
    vxr_render::preview::fix_samples_per_frame(n);
}

fn run_steps(dir: &Path, scene: Option<&Path>) -> Result<(), String> {
    let path = scene;
    let source = scene;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let load = || match scene {
        Some(p) => crate::native::open(p),
        None => Ok((Scene::new(NEW_SIZE), "Untitled".into())),
    };
    // The opened scene as it first looks, at 1x and 2x.
    for (ppp, tag) in [(1.0, "1x"), (2.0, "2x")] {
        let (scene, name) = load()?;
        let mut s = Shot::new(scene, &name, ppp)?;
        s.frames(3);
        s.save_png(&dir.join(format!("app-{tag}.png")))?;
    }

    themes(dir, &load)?;
    touch(dir, &load)?;
    phone(dir, &load)?;

    // Every tool at 2x through the pointer path.
    let (scene, name) = load()?;
    let mut s = Shot::new(scene, &name, 2.0)?;
    s.frames(2);
    let mid = [s.ed.width as f32 / 2.0, s.ed.height as f32 / 2.0];
    let v0 = s.voxels();
    println!("opened {name}: {v0} voxels");
    let file = path.map(std::fs::read).transpose().map_err(|e| e.to_string())?;
    if let Some(file) = &file {
        check(s.ed.scene.to_vox()? == *file, format!("save without edits: byte-identical ({} bytes)", file.len()))?;
    }

    s.tool(Tool::Add, Shape::Voxel);
    let p = if v0 == 0 { mid } else { s.top_face_pixel(mid)? };
    s.stroke(p, &[[30.0, 0.0], [60.0, 0.0], [90.0, 10.0]]);
    let v1 = s.voxels();
    check(v1 > v0, format!("add voxel drag: {v0} -> {v1}"))?;
    s.ed.undo();
    check(s.voxels() == v0, format!("undo: back to {}", s.voxels()))?;
    s.ed.redo();
    check(s.voxels() == v1, format!("redo: {}", s.voxels()))?;

    s.tool(Tool::Add, Shape::Box);
    let p = s.top_face_pixel([mid[0] - 200.0, mid[1] + 100.0])?;
    s.stroke(p, &[[60.0, 20.0], [120.0, 40.0]]);
    let v2 = s.voxels();
    check(v2 > v1, format!("add box drag: {v1} -> {v2}"))?;
    s.ed.place_box();

    s.tool(Tool::Paint, Shape::Face);
    s.ed.ui.slot = 12;
    let before = s.ed.scene.map.counts[12];
    let p = s.top_face_pixel(p)?;
    s.stroke(p, &[]);
    let after = s.ed.scene.map.counts[12];
    check(after > before && s.voxels() == v2, format!("paint face: slot 12 has {before} -> {after} voxels"))?;

    s.tool(Tool::Erase, Shape::Voxel);
    let p = s.top_face_pixel(mid)?;
    s.stroke(p, &[]);
    let v3 = s.voxels();
    check(v3 == v2 - 1, format!("erase voxel: {v2} -> {v3}"))?;

    s.tool(Tool::Add, Shape::Face);
    s.ed.ui.slot = 40;
    let p = s.top_face_pixel([mid[0] + 150.0, mid[1]])?;
    s.stroke(p, &[]);
    let v4 = s.voxels();
    check(v4 > v3, format!("extrude face: {v3} -> {v4}"))?;

    s.tool(Tool::Pick, Shape::Voxel);
    s.ed.ui.slot = 1;
    s.ed.pointer_moved(Some(p));
    let under = s.ed.cursor().map(|t| t.value).unwrap_or(0);
    s.stroke(p, &[]);
    check(
        s.ed.ui.slot == under && under == 40,
        format!("pick: slot {} (voxel under the pointer is {under})", s.ed.ui.slot),
    )?;

    // "?" opens the command list, which lists every key.
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    s.frames_with(2, vec![key(egui::Key::Questionmark, egui::Modifiers::SHIFT)]);
    check(s.ed.ui.cmdk.is_some(), "? opens the command list".into())?;
    s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
    check(s.ed.ui.cmdk.is_none(), "Escape closes it".into())?;

    help(dir, &load)?;
    tour(dir)?;
    palette(&mut s, dir)?;
    brushes(dir)?;
    brush_size(dir)?;
    box_height(dir)?;
    selection(dir)?;
    model_tools(dir)?;
    views(dir)?;
    camera(dir, source)?;
    world(dir)?;
    new_scene_save(dir)?;
    save_as_rename(dir)?;
    host_actions()?;
    embed_export(dir)?;
    new_scene_command(dir)?;
    projects(dir)?;
    library(dir)?;
    app_library(dir)?;
    scene_tree(dir)?;
    to_object(dir)?;
    organize(dir)?;
    organize_island(file.as_deref())?;
    render(&mut s, dir)?;
    materials(&mut s, dir)?;
    export(&mut s, dir)?;
    review(dir)?;
    review_phone(dir)?;
    assistant_column(dir)?;
    agent_chip_squeezed(dir)?;
    agent_chip_states(dir)?;
    agent_activity(dir)?;
    agent_waiting(dir)?;
    palette_beside_flyouts()?;
    column_short_window(dir)?;
    agents_states(dir)?;
    assistant(dir)?;
    ai_refused()?;
    ai_new_chat()?;
    ai_bar_failed()?;
    #[cfg(unix)]
    agents_live(dir)?;
    #[cfg(unix)]
    agents_bridge(dir)?;

    // Save, reopen and compare.
    let bytes = s.ed.scene.to_vox()?;
    let path = dir.join("edited.vox");
    std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
    let (reopened, _) = crate::native::open(&path)?;
    check(
        reopened.map.voxels == v4 && reopened.map.counts == s.ed.scene.map.counts,
        format!("save and reopen: {} voxels, same per-colour counts ({} bytes)", reopened.map.voxels, bytes.len()),
    )?;
    if let Some(file) = &file {
        // Lossless save: only model and scene graph chunks may change; the rest (palette,
        // materials, layers, cameras, notes, unknown chunks) keep their bytes and order.
        let other = |b: &[u8]| -> Result<Vec<vxr_vox::Chunk>, String> {
            let raw = vxr_vox::RawFile::parse(b).map_err(|e| e.to_string())?;
            let geometry = [b"SIZE", b"XYZI", b"TDCZ", b"nTRN", b"nGRP", b"nSHP"];
            Ok(raw.chunks.into_iter().filter(|c| !geometry.iter().any(|id| c.is(id))).collect())
        };
        let kept = other(file)?;
        check(other(&bytes)? == kept, format!("lossless save: {} other chunks byte-identical", kept.len()))?;
    }
    s.ed.load(reopened, "edited.vox")?;
    s.tool(Tool::Add, Shape::Voxel);
    s.frames(2);
    let p = s.top_face_pixel(mid)?;
    s.ed.pointer_moved(Some(p));
    s.frames(12);
    s.save_png(&dir.join("app-2x-edited.png"))?;
    if let Some(p) = source {
        frame_times(p)?;
        review_times(p)?;
    }
    Ok(())
}

/// The touch layout on an iPad-sized screen (1180x820 points, 2x): the dock in place of the
/// rail with 44-point targets, in landscape and portrait, Neutral and Paper, and the gestures
/// through `Editor::touch_at`: a tap adds one voxel, two fingers orbit and pinch, three pan, a
/// two-finger tap undoes, and a finger on the dock is the UI's.
fn touch(dir: &Path, load: &dyn Fn() -> Result<(Scene, String), String>) -> Result<(), String> {
    use vxr_app::editor::{Finger, TOUCH_SCALE};
    use vxr_app::theme::ThemeChoice;
    for (points, tag) in [((1180, 820), "land"), ((820, 1180), "port")] {
        for theme in [ThemeChoice::Neutral, ThemeChoice::Paper] {
            let (scene, name) = load()?;
            let mut s = Shot::sized(scene, &name, 2.0, points)?;
            s.ed.ui.theme = theme;
            s.ed.set_touch(true);
            s.frames(3);
            let suffix = if theme == ThemeChoice::Paper { "-paper" } else { "" };
            s.save_png(&dir.join(format!("app-2x-touch-{tag}{suffix}.png")))?;
            if theme != ThemeChoice::Neutral {
                continue;
            }
            let h = &s.ed.ui.hits;
            let targets = ["tool-add", "select", "dock-color", "undo", "voxel", "center", "mirror", "lock"];
            let small =
                targets.iter().find(|n| h.get(**n).is_none_or(|r| r.width().min(r.height()) * TOUCH_SCALE < 44.0));
            check(
                s.ed.ui.touch && s.ed.ppp == 2.0 * TOUCH_SCALE && small.is_none() && !h.contains_key("hint"),
                format!(
                    "{tag}: the touch layout has the dock with 44-point targets and no hint bar (short: {small:?})"
                ),
            )?;
            let corner = h.contains_key("render");
            check(corner == (tag == "land"), format!("{tag}: the render corner shows in landscape only ({corner})"))?;
        }
    }

    let (scene, name) = load()?;
    let mut s = Shot::sized(scene, &name, 2.0, (1180, 820))?;
    s.ed.set_touch(true);
    s.frames(3);
    let mid = [s.ed.width as f32 / 2.0, s.ed.height as f32 / 2.0];
    let p = s.top_face_pixel(mid)?;
    s.ed.pointer_moved(None);
    let mut t = 1000.0;
    let mut at = |s: &mut Shot, id, phase, p: [f32; 2], dt: f64| {
        t += dt;
        s.ed.touch_at(id, phase, p, t)
    };
    let v0 = s.voxels();
    at(&mut s, 1, Finger::Down, p, 0.0);
    at(&mut s, 1, Finger::Up, p, 60.0);
    check(
        s.voxels() == v0 + 1 && s.ed.cursor().is_none(),
        format!("a tap adds one voxel ({} added)", s.voxels() - v0),
    )?;
    let near = [p[0] + 60.0, p[1]];
    at(&mut s, 1, Finger::Down, p, 500.0);
    at(&mut s, 2, Finger::Down, near, 20.0);
    at(&mut s, 1, Finger::Up, p, 60.0);
    at(&mut s, 2, Finger::Up, near, 10.0);
    check(s.voxels() == v0, "a two-finger tap undoes it".into())?;

    // A resize mid-stroke keeps the finger: its lift ends the stroke as one undo step.
    at(&mut s, 1, Finger::Down, p, 500.0);
    at(&mut s, 1, Finger::Move, p, 200.0);
    let (w, h, ppp) = (s.ed.width, s.ed.height, s.ed.native_ppp);
    s.ed.resize(w, h, ppp);
    at(&mut s, 1, Finger::Up, p, 20.0);
    let drawn = s.voxels() == v0 + 1 && s.ed.cursor().is_none();
    at(&mut s, 1, Finger::Down, p, 500.0);
    at(&mut s, 2, Finger::Down, near, 20.0);
    at(&mut s, 1, Finger::Up, p, 60.0);
    at(&mut s, 2, Finger::Up, near, 10.0);
    check(drawn && s.voxels() == v0, "a resize mid-stroke keeps the finger, and its stroke undoes in one step".into())?;

    // Two fingers landing together and moving together orbit; nothing is drawn.
    let (cam0, b) = (s.ed.cam, [mid[0] + 200.0, mid[1]]);
    at(&mut s, 1, Finger::Down, mid, 500.0);
    at(&mut s, 2, Finger::Down, b, 40.0);
    for k in 1..=20 {
        let d = 8.0 * k as f32;
        at(&mut s, 1, Finger::Move, [mid[0] + d, mid[1]], 8.0);
        at(&mut s, 2, Finger::Move, [b[0] + d, b[1]], 0.0);
    }
    at(&mut s, 1, Finger::Up, mid, 30.0);
    at(&mut s, 2, Finger::Up, b, 0.0);
    let cam1 = s.ed.cam;
    check(
        (cam1.yaw - cam0.yaw).abs() > 0.2 && cam1.distance == cam0.distance && s.voxels() == v0,
        format!("two fingers orbit ({:.2} rad) and draw nothing", cam1.yaw - cam0.yaw),
    )?;
    at(&mut s, 1, Finger::Down, mid, 500.0);
    at(&mut s, 2, Finger::Down, b, 10.0);
    for k in 1..=20 {
        let d = 6.0 * k as f32;
        at(&mut s, 1, Finger::Move, [mid[0] - d, mid[1]], 8.0);
        at(&mut s, 2, Finger::Move, [b[0] + d, b[1]], 0.0);
    }
    at(&mut s, 1, Finger::Up, mid, 30.0);
    at(&mut s, 2, Finger::Up, b, 0.0);
    let cam2 = s.ed.cam;
    check(
        cam2.distance < cam1.distance * 0.8 && cam2.yaw == cam1.yaw,
        format!("spreading two fingers zooms in ({:.0} to {:.0}) without orbiting", cam1.distance, cam2.distance),
    )?;
    let fingers = [mid, [mid[0] + 120.0, mid[1]], [mid[0] + 240.0, mid[1]]];
    for (i, f) in fingers.iter().enumerate() {
        at(&mut s, i as u64, Finger::Down, *f, 500.0 + i as f64);
    }
    for k in 1..=15 {
        for (i, f) in fingers.iter().enumerate() {
            at(&mut s, i as u64, Finger::Move, [f[0], f[1] + 10.0 * k as f32], 4.0);
        }
    }
    for (i, f) in fingers.iter().enumerate() {
        at(&mut s, i as u64, Finger::Up, *f, 10.0);
    }
    let cam3 = s.ed.cam;
    check(
        (cam3.target - cam2.target).length() > 1.0 && cam3.yaw == cam2.yaw && cam3.pitch == cam2.pitch,
        format!("three fingers pan ({:.1} voxels) without orbiting", (cam3.target - cam2.target).length()),
    )?;

    // A finger on the dock is the UI's: the host gives it to egui.
    s.frames(1);
    let c = s.at("dock-color")?;
    let c = [c.x * s.ed.ppp, c.y * s.ed.ppp];
    let on_ui = !at(&mut s, 7, Finger::Down, c, 500.0);
    at(&mut s, 7, Finger::Up, c, 50.0);
    s.ui_click("dock-color")?;
    let pal = s.ed.ui.hits.get("palette").copied();
    let dock = s.ed.ui.hits.get("dock-brushes").copied();
    check(
        on_ui && s.ed.ui.palette_open && pal.zip(dock).is_some_and(|(p, d)| p.bottom() <= d.top()),
        "a finger on the dock is the UI's, and its colour button opens the palette over the dock".into(),
    )?;
    s.ui_click("select")?;
    s.ui_click("dock-color")?;
    s.frames(2);
    let sel = s.ed.ui.hits.get("selection").copied();
    check(
        s.ed.ui.tool == Tool::Select && sel.zip(dock).is_some_and(|(r, d)| r.bottom() <= d.top()),
        "the select button opens its flyout over the dock".into(),
    )?;
    s.save_png(&dir.join("app-2x-touch-select.png"))?;
    s.ed.set_touch(false);
    s.frames(2);
    check(
        !s.ed.ui.touch && s.ed.ppp == 2.0 && s.ed.ui.hits.contains_key("hint"),
        "a mouse brings back the mouse layout".into(),
    )?;

    // The finger that brings the touch layout lands on the mouse layout egui drew.
    let rail = s.at("mirror")?;
    let rail = [rail.x * s.ed.ppp, rail.y * s.ed.ppp];
    let v = s.voxels();
    s.ed.set_touch(true);
    let on_ui = !at(&mut s, 8, Finger::Down, rail, 500.0);
    at(&mut s, 8, Finger::Up, rail, 50.0);
    s.frames(2);
    check(
        on_ui && s.voxels() == v,
        "the finger that brings the touch layout is the UI's where the mouse layout drew a panel".into(),
    )?;
    Ok(())
}

/// The touch layout on phones (360, 390 and 430 CSS px wide upright, 844 and 932 sideways, 3x):
/// every dock and top bar target, and every panel, stays on screen and reachable with the
/// assistant, the palette, the selection flyout, the Export menu and the colour editor open,
/// by pointer clicks on the drawn UI. Writes `app-3x-phone-<width>-<state>.png`.
fn phone(dir: &Path, load: &dyn Fn() -> Result<(Scene, String), String>) -> Result<(), String> {
    use vxr_app::editor::TOUCH_SCALE;
    let targets = [
        "tool-add",
        "tool-erase",
        "tool-paint",
        "tool-pick",
        "select",
        "dock-color",
        "undo",
        "redo",
        "voxel",
        "brush-box",
        "brush-face",
        "brush-line",
        "center",
        "pattern",
        "mirror",
        "lock",
        "library",
        "scene-select",
        "theme",
        "ai-toggle",
        "keys",
    ];
    for css in [(360u32, 780u32), (390, 844), (430, 932), (844, 390), (932, 430)] {
        let tag = format!("{}x{}", css.0, css.1);
        let (scene, name) = load()?;
        let mut s = Shot::sized(scene, &name, 3.0, css)?;
        s.ed.set_touch(true);
        s.frames(3);
        let (w, h) = (s.ed.width as f32 / s.ed.ppp, s.ed.height as f32 / s.ed.ppp);
        // Every hit of the UI on screen, and the dock and top bar targets finger-sized.
        let fits = |s: &Shot, what: &str| -> Result<(), String> {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w, h)).expand(0.5);
            let off: Vec<_> = s
                .ed
                .ui
                .hits
                .iter()
                .filter(|(n, r)| !(n.starts_with("ai-") && !n.starts_with("ai-toggle")) && !screen.contains_rect(**r))
                .map(|(n, r)| format!("{n} {r:?}"))
                .collect();
            let small: Vec<_> = targets[..15]
                .iter()
                .filter(|n| s.ed.ui.hits.get(**n).is_none_or(|r| r.width().min(r.height()) * TOUCH_SCALE < 44.0))
                .collect();
            check(
                off.is_empty() && small.is_empty(),
                format!(
                    "{tag} {what}: the UI is on screen (off: {off:?}) and the targets are there (missing: {small:?})"
                ),
            )
        };
        fits(&s, "plain")?;
        let chip = s.ed.ui.hits.get("gestures").copied();
        let over: Vec<_> = ["dock", "dock-brushes", "dock-more", "nav", "render"]
            .iter()
            .filter(|n| s.ed.ui.hits.get(**n).zip(chip).is_some_and(|(r, c)| r.intersects(c)))
            .collect();
        check(
            chip.is_some() && over.is_empty(),
            format!("{tag}: the gesture chip stands clear of the dock, camera bar and render corner ({over:?})"),
        )?;
        s.save_png(&dir.join(format!("app-3x-phone-{tag}.png")))?;

        // With sign-in on, as the site has it, the account control joins the bar: the two
        // islands of the top bar still stand apart, on every phone, upright and sideways.
        s.ed.library.account = vxr_app::sync::Account::Out;
        s.frames(3);
        let hit = |n: &str| s.ed.ui.hits.get(n).copied();
        let left = ["library", "scene-select"].iter().filter_map(|n| hit(n)).fold(f32::MIN, |m, r| m.max(r.right()));
        let right = ["help", "theme", "ai-toggle", "keys", "account"]
            .iter()
            .filter_map(|n| hit(n))
            .fold(f32::MAX, |m, r| m.min(r.left()));
        check(
            hit("account").is_some() && left + 4.0 <= right,
            format!("{tag}: with the account control the top bar's two islands stand apart ({left} to {right})"),
        )?;
        s.save_png(&dir.join(format!("app-3x-phone-{tag}-account.png")))?;
        s.ed.library.account = vxr_app::sync::Account::Off;
        s.frames(3);

        // The assistant open: the dock stays reachable, so the colour button still opens the
        // palette over the assistant.
        s.ui_click("ai-toggle")?;
        s.frames(2);
        fits(&s, "assistant open")?;
        s.save_png(&dir.join(format!("app-3x-phone-{tag}-assistant.png")))?;
        s.ui_click("dock-color")?;
        s.frames(2);
        check(s.ed.ui.palette_open, format!("{tag}: the colour button opens the palette with the assistant open"))?;
        fits(&s, "assistant and palette open")?;
        s.save_png(&dir.join(format!("app-3x-phone-{tag}-palette.png")))?;
        s.ui_click("dock-color")?;
        s.ui_click("ai-toggle")?;
        s.frames(2);
        check(!s.ed.ui.palette_open && !s.ed.ui.ai_open, format!("{tag}: the palette and the assistant close"))?;

        // The select button opens its flyout beside or over the dock, fully on screen, and the
        // buttons on it work.
        s.ui_click("select")?;
        s.frames(2);
        check(s.ed.ui.tool == Tool::Select, format!("{tag}: the select button picks Select"))?;
        fits(&s, "selection flyout open")?;
        s.save_png(&dir.join(format!("app-3x-phone-{tag}-select.png")))?;
        s.ui_click("tool-add")?;

        // The Export menu from the top bar.
        s.ui_click("scene-select")?;
        s.frames(12);
        check(s.ed.ui.file_menu, format!("{tag}: the file button opens the file menu"))?;
        fits(&s, "file menu open")?;
        s.save_png(&dir.join(format!("app-3x-phone-{tag}-export.png")))?;
        s.ui_click("scene-select")?;
        s.frames(2);
        check(!s.ed.ui.file_menu, format!("{tag}: the file button closes the file menu"))?;
        s.ui_click("library")?;
        s.frames(12);
        check(s.ed.ui.projects_open, format!("{tag}: the library button opens the library"))?;
        fits(&s, "library open")?;
        s.save_png(&dir.join(format!("app-3x-phone-{tag}-library.png")))?;
        s.ui_click("library")?;
        s.frames(2);
        check(!s.ed.ui.projects_open, format!("{tag}: the library button closes the library"))?;

        // The colour editor over the palette.
        s.ui_click("dock-color")?;
        s.ui_click("edit-color")?;
        s.frames(2);
        check(s.ed.ui.color_edit.is_some(), format!("{tag}: Edit opens the colour editor"))?;
        fits(&s, "colour editor open")?;
        s.save_png(&dir.join(format!("app-3x-phone-{tag}-colour.png")))?;

        // The command button opens the command list, the only way to it without a keyboard.
        s.ui_click("keys")?;
        s.frames(2);
        check(s.ed.ui.cmdk.is_some(), format!("{tag}: the command button opens the command list"))?;
        fits(&s, "command list open")?;
        s.save_png(&dir.join(format!("app-3x-phone-{tag}-commands.png")))?;
    }
    Ok(())
}

/// The themes: the Theme menu in the top bar and Cmd-K pick one and ask the host to keep it,
/// System follows the system's light or dark setting, and each theme recolours the UI and the
/// view's background, ground, grid, bounds frame and selection while the voxels keep their
/// colours. Writes `theme-<id>.png` for each theme at 1280x800 with a colour selected and the
/// menu open.
fn themes(dir: &Path, load: &dyn Fn() -> Result<(Scene, String), String>) -> Result<(), String> {
    use vxr_app::theme::ThemeChoice;
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let (scene, name) = load()?;
    let mut s = Shot::new(scene, &name, 1.0)?;
    s.frames(3);
    let neutral = vxr_render::ViewColors::NEUTRAL;
    check(
        s.ed.ui.theme == ThemeChoice::System && s.ed.renderer.colors == neutral,
        "the theme starts on System, which is Neutral when the system does not say".into(),
    )?;
    // A pixel of the view's background, and of a panel's fill.
    let corner = |s: &mut Shot| {
        let px = view_pixels(s);
        let at = (s.ed.width as usize * (s.ed.height as usize - 4) + s.ed.width as usize / 2) * 4;
        [px[at], px[at + 1], px[at + 2]]
    };
    let dark_bg = corner(&mut s);

    s.system = Some(egui::Theme::Light);
    s.frames(3);
    let light_bg = corner(&mut s);
    check(
        s.ed.ui.shown_theme(&s.ed.ctx).name == "Paper" && s.ed.renderer.colors == vxr_app::theme::PAPER.view,
        "System is Paper while the system is light".into(),
    )?;
    check(
        light_bg.iter().all(|&c| c > 200) && dark_bg.iter().all(|&c| c < 40),
        format!("the view's background follows: {dark_bg:?} dark, {light_bg:?} light"),
    )?;
    s.system = Some(egui::Theme::Dark);
    s.frames(3);
    check(s.ed.ui.shown_theme(&s.ed.ctx).name == "Neutral", "and Neutral again once it is dark".into())?;

    s.ui_click("theme")?;
    s.frames(2);
    let rows = ThemeChoice::ALL.iter().all(|c| s.ed.ui.hits.contains_key(&format!("theme-{}", c.id())));
    check(s.ed.ui.theme_menu && rows, "the top bar's theme button opens the Theme menu with every theme".into())?;
    s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
    let escaped = !s.ed.ui.theme_menu;
    s.ui_click("theme")?;
    let voxels = s.voxels();
    let mid = egui::pos2(s.ed.width as f32 / s.ed.ppp / 2.0, s.ed.height as f32 / s.ed.ppp / 2.0);
    s.ui_drag(mid, mid, egui::Modifiers::NONE);
    check(
        escaped && !s.ed.ui.theme_menu && s.voxels() == voxels,
        "Escape closes it, and so does a click outside it, which edits nothing".into(),
    )?;
    if s.voxels() != voxels {
        s.ed.undo();
    }

    // Each theme from the menu, with a colour selected, as the evidence screenshots.
    s.tool(Tool::Select, Shape::Voxel);
    let mid_px = [s.ed.width as f32 / 2.0, s.ed.height as f32 / 2.0];
    if s.voxels() > 0 {
        let p = s.top_face_pixel(mid_px)?;
        s.stroke(p, &[]);
    }
    let palette = s.ed.scene.palette;
    let mut seen = Vec::new();
    for choice in ThemeChoice::ALL.into_iter().skip(1) {
        s.host.clear();
        if !s.ed.ui.theme_menu {
            s.ui_click("theme")?;
        }
        s.ui_click(&format!("theme-{}", choice.id()))?;
        s.frames(3);
        let t = choice.resolve(true);
        let bg = corner(&mut s);
        check(
            s.ed.ui.theme == choice
                && s.host.contains(&Action::Theme)
                && s.ed.ui.theme_menu
                && s.ed.renderer.colors == t.view
                && s.ed.scene.palette == palette
                && !seen.contains(&bg),
            format!("Theme menu: {} recolours the view ({bg:?} at its foot) and keeps the voxels' colours", t.name),
        )?;
        seen.push(bg);
        s.ed.pointer_moved(None);
        s.frames(2);
        s.save_png(&dir.join(format!("theme-{}.png", choice.id())))?;
    }
    s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);

    // Cmd-K picks one too, and System from there follows the system again.
    s.host.clear();
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("theme: tokyo".into())]);
    s.frames_with(3, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    check(
        s.ed.ui.theme == ThemeChoice::TokyoNight && s.host.contains(&Action::Theme),
        "Cmd-K Theme: Tokyo Night picks it and asks the host to keep it".into(),
    )?;
    s.system = Some(egui::Theme::Light);
    s.frames(3);
    check(s.ed.ui.shown_theme(&s.ed.ctx).name == "Tokyo Night", "a picked theme ignores the system's setting".into())?;
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("theme: system".into())]);
    s.frames_with(3, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    check(
        s.ed.ui.theme == ThemeChoice::System && s.ed.renderer.colors == vxr_app::theme::PAPER.view,
        "Cmd-K Theme: System goes back to following it (Paper while light)".into(),
    )?;

    // A Render PNG export keeps Neutral's dark backdrop even while the light Paper theme shows.
    s.ed.ui.render = vxr_app::render::RenderSettings { spp: 0, size: 0, ..Default::default() };
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("export png".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    let mut n = 0;
    while s.ed.exported.is_none() && n < 3000 {
        s.frames(1);
        let _ = s.ed.gpu.device.poll(wgpu::PollType::wait_indefinitely());
        n += 1;
    }
    let Some((png, _)) = s.ed.exported.take() else {
        return check(false, format!("the themed export did not finish in {n} frames"));
    };
    let mut r = png::Decoder::new(std::io::Cursor::new(&png)).read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; r.output_buffer_size().unwrap_or(0)];
    let info = r.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let px = |x: u32, y: u32| {
        let i = ((y * info.width + x) * 4) as usize;
        [buf[i], buf[i + 1], buf[i + 2]]
    };
    let corners = [px(1, 1), px(info.width - 2, 1)];
    check(
        s.ed.ui.shown_theme(&s.ed.ctx).name == "Paper"
            && corners
                .iter()
                .all(|c| c.iter().all(|&v| v < 40) && c.iter().max().unwrap() - c.iter().min().unwrap() <= 2),
        format!("Render PNG under Paper keeps Neutral's dark grey backdrop: top corners {corners:?}"),
    )?;
    std::fs::write(dir.join("theme-paper-export.png"), &png).map_err(|e| e.to_string())?;
    Ok(())
}

/// Cells within the circle or sphere brush's reach (r^2 + r/2, see `Gesture::draw`) at or
/// above the centre's layer: `dims` 2 for a circle, 3 for a ball cut by the floor.
fn round_cells(r: i32, dims: usize) -> u64 {
    let r2 = (r * r) as f32 + r as f32 / 2.0;
    let mut n = 0;
    for a in -r..=r {
        for b in -r..=r {
            for c in if dims == 3 { 0..=r } else { 0..=0 } {
                n += u64::from(((a * a + b * b + c * c) as f32) <= r2);
            }
        }
    }
    n
}

/// A new scene saved and reopened as Save and Open do it: a box across the origin stays
/// one object, which opens in model mode with every voxel where it was.
fn new_scene_save(dir: &Path) -> Result<(), String> {
    use vxr_app::editor::tree_rows;
    use vxr_core::history::At;
    let mut s = Shot::new(Scene::new(NEW_SIZE), "Untitled", 2.0)?;
    s.frames(3);
    s.tool(Tool::Add, Shape::Box);
    // A box on the ground from 10 cells before the world origin to 10 after it.
    let o = s.ed.scene.to_map([0, 0, 0]).map(|c| c as f32);
    let a = project(&s.ed, [o[0] - 9.5, 0.0, o[2] - 9.5]);
    let b = project(&s.ed, [o[0] + 9.5, 0.0, o[2] + 9.5]);
    s.stroke(a, &[[(b[0] - a[0]) / 2.0, (b[1] - a[1]) / 2.0], [b[0] - a[0], b[1] - a[1]]]);
    s.ed.place_box();
    let world = s.ed.scene.world_voxels(false);
    let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
    for p in world.keys() {
        for a in 0..3 {
            (lo[a], hi[a]) = (lo[a].min(p[a]), hi[a].max(p[a]));
        }
    }
    check(
        lo[0] < 0 && hi[0] >= 0 && lo[2] < 0 && hi[2] >= 0,
        format!("a box across the origin on a new scene: {} voxels, {lo:?} to {hi:?}", world.len()),
    )?;
    let path = dir.join("new.vox");
    std::fs::write(&path, s.ed.scene.to_vox()?).map_err(|e| e.to_string())?;
    let (reopened, name) = crate::native::open(&path)?;
    let objects = reopened.world().map_or(0, |w| w.objects().len());
    let same = reopened.world_voxels(false) == world;
    s.ed.load(reopened, &name)?;
    s.frames(2);
    check(
        objects == 1 && matches!(s.ed.scene.at(), At::Object(_)) && same && tree_rows(&s.ed.scene).is_empty(),
        format!("the saved new scene reopens in model mode, every voxel in place ({objects} object(s))"),
    )
}

/// Save As and Rename from the file menu, Cmd-Shift-S and Cmd-K, run by [`run_action`] on real
/// files in a temp folder: Save As moves the scene to the new file and project, Rename opens
/// the field on the name (Enter keeps, Escape cancels) and moves the file in its folder, never
/// over another, and an agent's rename_scene runs the same rename.
fn save_as_rename(dir: &Path) -> Result<(), String> {
    use egui::{Key, Modifiers};
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let tmp = std::env::temp_dir().join(format!("vxr-shot-rename-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let tmp = std::fs::canonicalize(&tmp).map_err(|e| e.to_string())?;
    let mut s = Shot::new(house(), "house.vox", 2.0)?;
    s.frames(2);

    s.ui_click("scene-select")?;
    s.frames(12);
    let rows = ["file-save", "file-save-as", "file-copy", "file-rename"];
    let ys: Vec<f32> = rows.iter().filter_map(|r| s.ed.ui.hits.get(*r).map(|h| h.center().y)).collect();
    check(
        ys.len() == rows.len() && ys.windows(2).all(|w| w[0] < w[1]),
        format!("the file menu lists Save, Save as…, Save a copy… and Rename… in that order ({ys:?})"),
    )?;
    s.save_png(&dir.join("app-2x-file-menu.png"))?;
    s.ui_click("file-save-as")?;
    check(s.host.contains(&Action::SaveAs) && !s.ed.ui.file_menu, "its Save as… row asks the host".into())?;
    s.host.clear();
    s.open_file_row("file-copy")?;
    check(s.host == [Action::DownloadVox], format!("its Save a copy… row is the copy, as before ({:?})", s.host))?;
    s.host.clear();
    s.frames_with(2, vec![key(Key::S, Modifiers::COMMAND | Modifiers::SHIFT)]);
    check(s.host == [Action::SaveAs], format!("Cmd-Shift-S is Save as… ({:?})", s.host))?;
    s.host.clear();

    let mut p = Fake { dir: Some(tmp.clone()), ..Default::default() };
    let before = s.ed.projects.current.clone();
    run_action(&mut s.ed, &mut p, Action::SaveAs);
    s.frames(2);
    let file = tmp.join("house.vox");
    check(
        p.calls == ["save_vox_as house.vox"]
            && s.ed.path.as_deref() == Some(file.as_path())
            && file.exists()
            && s.ed.projects.current.is_some()
            && s.ed.projects.current != before
            && s.ed.ui.scene_name == "house.vox"
            && !s.ed.is_unsaved(),
        format!("Save as… writes the new file and the scene is that file now ({:?})", p.calls),
    )?;

    s.open_file_row("file-rename")?;
    s.frames(2);
    check(
        s.ed.ui.scene_renaming() == Some(false) && s.ed.ui.hits.contains_key("scene-rename"),
        "its Rename… row opens a field on the scene's name".into(),
    )?;
    s.frames_with(1, vec![egui::Event::Text("castle".into())]);
    s.frames(2);
    s.save_png(&dir.join("app-2x-rename.png"))?;
    s.frames_with(2, vec![key(Key::Escape, Modifiers::NONE)]);
    check(
        s.ed.ui.scene_renaming().is_none() && s.host.is_empty() && s.ed.ui.scene_name == "house.vox",
        "Escape cancels it and keeps the name".into(),
    )?;

    s.frames_with(2, vec![key(Key::K, Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("rename scene".into())]);
    s.frames_with(2, vec![key(Key::Enter, Modifiers::NONE)]);
    s.frames(2);
    check(s.ed.ui.scene_renaming() == Some(false), "Cmd-K Rename scene opens it too".into())?;
    s.frames_with(1, vec![egui::Event::Text("castle".into())]);
    s.frames_with(2, vec![key(Key::Enter, Modifiers::NONE)]);
    check(
        s.host == [Action::RenameScene] && s.ed.ui.scene_rename_to.as_deref() == Some("castle"),
        format!("Enter keeps the typed name ({:?})", s.ed.ui.scene_rename_to),
    )?;
    s.host.clear();
    run_action(&mut s.ed, &mut p, Action::RenameScene);
    s.frames(2);
    let castle = tmp.join("castle.vox");
    let id = s.ed.projects.current.clone().unwrap_or_default();
    check(
        castle.exists()
            && !file.exists()
            && s.ed.path.as_deref() == Some(castle.as_path())
            && s.ed.ui.scene_name == "castle.vox"
            && s.ed
                .projects
                .get(&id)
                .is_some_and(|p| p.name == "castle.vox" && p.path.as_deref() == Some(castle.as_path()))
            && s.ed.ui.toast_text() == Some("Renamed to castle.vox"),
        format!("the file, the project and the title take the name ({:?})", s.ed.ui.toast_text()),
    )?;

    std::fs::write(tmp.join("taken.vox"), b"theirs").map_err(|e| e.to_string())?;
    for (typed, why) in [("taken", "taken.vox already exists"), ("a/b", "/")] {
        s.ed.ui.scene_rename_to = Some(typed.into());
        run_action(&mut s.ed, &mut p, Action::RenameScene);
        s.frames(2);
        let toast = s.ed.ui.toast_text().unwrap_or_default().to_string();
        check(
            toast.starts_with("Could not rename")
                && toast.contains(why)
                && castle.exists()
                && s.ed.ui.scene_name == "castle.vox",
            format!("renaming to {typed:?} says why and changes nothing ({toast})"),
        )?;
    }
    check(
        std::fs::read(tmp.join("taken.vox")).ok().as_deref() == Some(b"theirs".as_slice()),
        "the file already there is never replaced".into(),
    )?;

    // An agent's rename_scene runs the same rename and answers once it is done.
    let asked = s.ed.agent_call(1, "agent", "rename_scene", &serde_json::json!({"name": "tower"})).is_none();
    s.frames(2);
    let to_host = s.host == [Action::RenameScene];
    s.host.clear();
    run_action(&mut s.ed, &mut p, Action::RenameScene);
    let reply = s.ed.agent_call(1, "agent", "rename_scene", &serde_json::json!({"name": "tower"}));
    check(
        asked
            && to_host
            && tmp.join("tower.vox").exists()
            && matches!(&reply, Some(Ok(r)) if r.text.contains("tower.vox")),
        format!("an agent's rename_scene renames the file as Rename does ({reply:?})"),
    )?;
    let bad = s.ed.agent_call(1, "agent", "rename_scene", &serde_json::json!({"name": "../up"}));
    check(matches!(bad, Some(Err(_))) && s.host.is_empty(), format!("an invalid name is refused at once ({bad:?})"))?;

    // No save picker (Safari, Firefox): Save as… asks for the name in the top bar.
    let mut p = Fake { asks_name: true, ..Default::default() };
    run_action(&mut s.ed, &mut p, Action::SaveAs);
    s.frames(2);
    check(
        s.ed.ui.scene_renaming() == Some(true) && p.calls.is_empty(),
        "with no save picker, Save as… opens the name field".into(),
    )?;
    s.frames_with(1, vec![egui::Event::Text("copy two".into())]);
    s.frames_with(2, vec![key(Key::Enter, Modifiers::NONE)]);
    let named = s.host == [Action::SaveAsNamed];
    s.host.clear();
    run_action(&mut s.ed, &mut p, Action::SaveAsNamed);
    s.frames(2);
    check(
        named && p.calls == ["save_vox_as copy two.vox"] && s.ed.ui.scene_name == "copy two.vox",
        format!("Enter saves it under the typed name ({:?})", p.calls),
    )?;
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(())
}

/// What a platform records of the file actions [`run_action`] ran for the UI.
#[derive(Default)]
struct Fake {
    /// The user cancels every dialog.
    cancel: bool,
    /// The stem the user types over the suggested one in the OBJ dialog.
    stem: Option<&'static str>,
    calls: Vec<String>,
    vox: Vec<u8>,
    /// The last library export saved.
    zip: Vec<u8>,
    obj: Vec<String>,
    /// The last PNG handed over.
    png: Vec<u8>,
    /// The last text file handed over.
    text: String,
    /// The desktop's files, as the projects store sees them: each save changes its file there.
    disk: Option<vxr_app::projects::Memory>,
    /// The session token kept, as the desktop keeps it in the keychain.
    session: Option<String>,
    /// The last embed folder written: its name and files.
    embed: Option<(String, Vec<vxr_app::files::File>)>,
    /// The palette file the next Import palette picks; None is a cancelled dialog.
    palette: Option<(String, Vec<u8>)>,
    /// The image the next Import image picks; None is a cancelled dialog.
    image: Option<(String, Vec<u8>)>,
    /// A real folder Save As writes into, so a rename after it moves a real file.
    dir: Option<PathBuf>,
    /// No save picker, as in Safari and Firefox: Save As asks for the name in the top bar.
    asks_name: bool,
}

impl Platform for Fake {
    fn verb(&self) -> &'static str {
        "Saved"
    }
    fn pick_open(&mut self) -> Result<Option<Opened>, String> {
        self.calls.push("open".into());
        Ok(None)
    }
    fn save_vox(&mut self, current: Option<&Path>, _: &str, name: &str, bytes: &[u8]) -> Result<Option<Saved>, String> {
        self.calls.push(format!("save_vox {name} over {current:?}"));
        if self.cancel {
            return Ok(None);
        }
        self.vox = bytes.to_vec();
        // A scene with a file saves over it, as the window does; one without picks chosen.vox.
        let path = current.map_or_else(|| PathBuf::from("chosen.vox"), Path::to_path_buf);
        if let Some(disk) = &self.disk {
            disk.touch(&path);
        }
        let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        Ok(Some(Saved { name, path: Some(path), ..Default::default() }))
    }
    /// Save As writes the suggested name beside the scene's file (or in the current folder),
    /// in the temp folder [`Fake::dir`] when the check gave one, as the window's dialog would.
    fn save_vox_as(
        &mut self,
        current: Option<&Path>,
        _: &str,
        name: &str,
        bytes: &[u8],
    ) -> Result<Option<Saved>, String> {
        self.calls.push(format!("save_vox_as {name}"));
        if self.cancel {
            return Ok(None);
        }
        self.vox = bytes.to_vec();
        let dir = current.and_then(Path::parent).map(Path::to_path_buf).or_else(|| self.dir.clone());
        let path = dir.map_or_else(|| PathBuf::from(name), |d| d.join(name));
        if self.dir.is_some() {
            std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
        }
        if let Some(disk) = &self.disk {
            disk.touch(&path);
        }
        Ok(Some(Saved { name: name.to_string(), path: Some(path), ..Default::default() }))
    }
    fn asks_name(&self) -> bool {
        self.asks_name
    }
    /// Opens what was saved last, as the project's file.
    fn open_project(&mut self, project: &Project) -> Result<Option<Opened>, String> {
        self.calls.push(format!("open_project {}", project.name));
        let modified =
            self.disk.as_ref().zip(project.path.as_deref()).and_then(|(d, f)| vxr_app::projects::Store::modified(d, f));
        Ok(Some(Opened {
            name: project.name.clone(),
            bytes: self.vox.clone(),
            path: project.path.clone(),
            modified,
            ..Default::default()
        }))
    }
    fn save_png(&mut self, name: &str, bytes: &[u8]) -> Result<Option<String>, String> {
        self.calls.push(format!("save_png {name} {}", bytes.starts_with(b"\x89PNG")));
        self.png = bytes.to_vec();
        Ok((!self.cancel).then(|| name.to_string()))
    }
    fn pick_palette(&mut self) -> Result<Option<(String, Vec<u8>)>, String> {
        self.calls.push("pick_palette".into());
        Ok(self.palette.take())
    }
    fn pick_image(&mut self) -> Result<Option<(String, Vec<u8>)>, String> {
        self.calls.push("pick_image".into());
        Ok(self.image.take())
    }
    fn save_text(&mut self, name: &str, text: &str) -> Result<Option<String>, String> {
        self.calls.push(format!("save_text {name}"));
        self.text = text.to_string();
        Ok((!self.cancel).then(|| name.to_string()))
    }
    fn save_all(
        &mut self,
        stem: &str,
        make: &mut dyn FnMut(&str) -> Result<Vec<vxr_app::files::File>, String>,
    ) -> Result<Option<String>, String> {
        self.calls.push(format!("save_all {stem}"));
        if self.cancel {
            return Ok(None);
        }
        let files = make(self.stem.unwrap_or(stem))?;
        self.obj = files.iter().map(|f| f.0.clone()).collect();
        Ok(Some(files[0].0.clone()))
    }
    fn persist_theme(&mut self, id: &str) -> Result<(), String> {
        self.calls.push(format!("theme {id}"));
        Ok(())
    }
    fn persist_tour_seen(&mut self) -> Result<(), String> {
        self.calls.push("toured".into());
        Ok(())
    }
    fn challenge(&mut self) -> Option<String> {
        self.calls.push("challenge".into());
        Some("test".into())
    }
    fn export_vox(&mut self, name: &str, bytes: &[u8]) -> Result<Option<String>, String> {
        self.calls.push(format!("export_vox {name}"));
        self.vox = bytes.to_vec();
        Ok(Some(name.into()))
    }
    fn save_zip(&mut self, name: &str, bytes: &[u8]) -> Result<Option<String>, String> {
        self.calls.push(format!("save_zip {name} {}", bytes.len()));
        self.zip = bytes.to_vec();
        Ok(Some(name.into()))
    }
    fn save_folder(&mut self, name: &str, files: &[vxr_app::files::File]) -> Result<Option<String>, String> {
        self.calls.push(format!("save_folder {name}"));
        if self.cancel {
            return Ok(None);
        }
        self.embed = Some((name.into(), files.to_vec()));
        Ok(Some(name.into()))
    }
    fn keep_session(&mut self, token: Option<&str>) {
        self.calls.push(format!("keep_session {}", token.is_some()));
        self.session = token.map(str::to_string);
    }
}

/// The Embed command: the file menu's row and Cmd-K ask the host and put the tag on the
/// clipboard in the same frame; the host traces the poster from the viewer's first view at
/// the tag's shape and then writes the folder: the page, the scene as a brick scene file
/// that reads back as the scene, the lit poster and the viewer's files. A build without
/// the viewer, an empty scene and a cancelled dialog each write nothing and say why.
fn embed_export(dir: &Path) -> Result<(), String> {
    use vxr_app::files::{EMBED_POSTER, embed_snippet};
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let mut s = Shot::new(house(), "my house.vox", 2.0)?;
    s.frames(2);
    s.ed.ui.render = vxr_app::render::RenderSettings { spp: 0, ..Default::default() };
    let tag = embed_snippet("my house.vox");
    s.open_file_row("export-embed")?;
    check(
        s.host.contains(&Action::Embed) && !s.ed.ui.file_menu && s.copied.as_deref() == Some(tag.as_str()),
        format!("the file menu's Embed row asks the host and puts the tag on the clipboard ({:?})", s.copied),
    )?;
    s.host.clear();
    s.copied = None;
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("embed".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    check(
        s.host.contains(&Action::Embed) && s.copied.as_deref() == Some(tag.as_str()),
        "Cmd-K Embed does the same".into(),
    )?;

    let mut p = Fake::default();
    let viewer = s.ed.embed_viewer.replace(Box::new(|| Err("this build has no embed viewer".into())));
    run_action(&mut s.ed, &mut p, Action::Embed);
    s.frames(2);
    check(
        s.ed.export.is_none() && s.ed.ui.toast_text() == Some("Could not embed: this build has no embed viewer"),
        format!("a build without the viewer traces nothing and says so ({:?})", s.ed.ui.toast_text()),
    )?;
    s.ed.embed_viewer = viewer;

    let mut p = Fake::default();
    s.host.clear();
    run_action(&mut s.ed, &mut p, Action::Embed);
    check(
        s.ed.export.as_ref().is_some_and(|x| x.embed && x.size() == EMBED_POSTER),
        "Embed starts tracing the poster at 1280×800".into(),
    )?;
    let mut n = 0;
    while s.ed.embedded.is_none() && n < 3000 {
        s.frames(1);
        let _ = s.ed.gpu.device.poll(wgpu::PollType::wait_indefinitely());
        n += 1;
    }
    let Some(poster) = s.ed.embedded.clone() else {
        return check(false, format!("the embed's poster did not finish in {n} frames"));
    };
    check(
        s.host.contains(&Action::Embedded) && !s.host.contains(&Action::Exported) && s.ed.exported.is_none(),
        "the traced poster goes to the host as an embed, not as a PNG to save".into(),
    )?;
    p.cancel = true;
    run_action(&mut s.ed, &mut p, Action::Embedded);
    check(
        p.embed.is_none() && p.calls == ["save_folder my-house-embed"],
        "a cancelled folder dialog writes nothing".into(),
    )?;
    p.cancel = false;
    s.ed.embedded = Some(poster);
    run_action(&mut s.ed, &mut p, Action::Embedded);
    s.frames(2);
    let Some((folder, files)) = p.embed.take() else {
        return check(false, format!("Embed wrote no folder ({:?})", s.ed.ui.toast_text()));
    };
    let names: Vec<&str> = files.iter().map(|f| f.0.as_str()).collect();
    check(
        folder == "my-house-embed"
            && names
                == [
                    "index.html",
                    "my-house.vxrb",
                    "my-house.png",
                    "voxel-scene.js",
                    "vxr_embed.js",
                    "vxr_embed_bg.wasm",
                    "licenses.txt",
                ]
            && s.ed.ui.toast_text() == Some("Saved my-house-embed (7 files). Its index.html shows the tag to paste."),
        format!("the folder my-house-embed holds the page, the scene, the poster and the viewer ({names:?})"),
    )?;
    let page = String::from_utf8_lossy(&files[0].1);
    check(
        page.contains(&tag.replace('\n', "\n    ")[tag.find("<voxel-scene").unwrap_or(0)..]),
        "its page shows the tag that was copied".into(),
    )?;
    let mut want = std::collections::BTreeMap::new();
    s.ed.scene.for_each_voxel(|c, v| {
        want.insert(c, s.ed.scene.palette[v as usize]);
    });
    let mut got = std::collections::BTreeMap::new();
    let (map, palette) = vxr_core::bricks::open(&files[1].1)?;
    map.for_each(|c, v| {
        got.insert(c, palette[v as usize]);
    });
    check(got == want && !want.is_empty(), format!("its scene file reads back as the scene ({} voxels)", got.len()))?;
    std::fs::write(dir.join("app-embed-poster.png"), &files[2].1).map_err(|e| e.to_string())?;
    let mut r = png::Decoder::new(std::io::Cursor::new(&files[2].1)).read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; r.output_buffer_size().unwrap_or(0)];
    let info = r.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let px = |x: u32, y: u32| {
        let i = ((y * info.width + x) * 4) as usize;
        [buf[i], buf[i + 1], buf[i + 2]]
    };
    // The house is framed whole in the middle: its pixels differ from the backdrop's at the
    // same height, and the picture's edges are all backdrop.
    let (w, h) = (info.width, info.height);
    let house_px = (0..w).filter(|&x| {
        let (a, b) = (px(x, h / 2), px(2, h / 2));
        (0..3).any(|i| a[i].abs_diff(b[i]) > 24)
    });
    let (lo, hi) = house_px.fold((w, 0), |(lo, hi), x| (lo.min(x), hi.max(x)));
    check(
        (w, h) == EMBED_POSTER && lo > w / 20 && hi < w - w / 20 && hi - lo > w / 4,
        format!("its poster is {w}×{h} with the house whole in the middle (columns {lo} to {hi})"),
    )?;

    let mut s = Shot::new(Scene::new([16, 16, 16]), "empty.vox", 2.0)?;
    s.frames(2);
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("embed".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    run_action(&mut s.ed, &mut p, Action::Embed);
    s.frames(2);
    check(
        s.copied.is_none()
            && s.ed.export.is_none()
            && s.ed.ui.toast_text() == Some("Could not embed: the scene is empty"),
        format!("an empty scene copies and traces nothing and says so ({:?})", s.ed.ui.toast_text()),
    )
}

/// The file actions the UI asks of a host, run by the one [`run_action`] both hosts use,
/// against a platform that records what it is asked: a cancelled dialog changes nothing, a
/// save hands over bytes that read back as the scene and the scene then takes the saved
/// name and path, and the name the user types in the OBJ dialog is the one its files get.
fn host_actions() -> Result<(), String> {
    let mut s = Shot::new(house(), "house.vox", 2.0)?;
    s.frames(2);
    s.ed.scene.edit([([0, 7, 0], 3u8)]);
    s.frames(2);
    let mut p = Fake { cancel: true, ..Default::default() };
    for a in [Action::Save, Action::ExportObj, Action::ExportSlices, Action::ExportSprite] {
        run_action(&mut s.ed, &mut p, a);
    }
    s.frames(2);
    check(
        s.ed.ui.unsaved && s.ed.path.is_none() && s.ed.ui.scene_name == "house.vox" && p.vox.is_empty(),
        format!("a cancelled save and exports change nothing: still unsaved ({:?})", p.calls),
    )?;
    p.cancel = false;
    p.stem = Some("renamed");
    run_action(&mut s.ed, &mut p, Action::Save);
    s.frames(2);
    let back = Scene::from_vox(&p.vox).map_err(|e| e.to_string())?;
    check(
        !s.ed.ui.unsaved
            && s.ed.path.as_deref() == Some(Path::new("chosen.vox"))
            && s.ed.ui.scene_name == "chosen.vox"
            && back.world_voxels(false) == s.ed.scene.world_voxels(false)
            && s.ed.ui.toast_text() == Some("Saved chosen.vox"),
        format!("Save hands over the scene's bytes; it is then saved as chosen.vox ({:?})", s.ed.ui.toast_text()),
    )?;
    run_action(&mut s.ed, &mut p, Action::Save);
    check(
        p.calls.last().is_some_and(|c| c == "save_vox chosen.vox over Some(\"chosen.vox\")"),
        format!("a second Save replaces that file without asking again ({:?})", p.calls.last()),
    )?;
    run_action(&mut s.ed, &mut p, Action::ExportObj);
    check(
        p.obj == ["renamed.obj", "renamed.mtl", "renamed.png"]
            && p.calls.last().is_some_and(|c| c == "save_all chosen"),
        format!("the OBJ dialog suggests the scene's name and its files take the name typed ({:?})", p.obj),
    )?;
    run_action(&mut s.ed, &mut p, Action::ExportSlices);
    check(
        p.calls.last().is_some_and(|c| c == "save_png chosen-slices.png true"),
        format!("PNG slices go out as a PNG named for the scene ({:?})", p.calls.last()),
    )?;
    run_action(&mut s.ed, &mut p, Action::ExportSprite);
    s.frames(2);
    let toast = s.ed.ui.toast_text().unwrap_or_default().to_string();
    check(
        p.calls.last().is_some_and(|c| c == "save_png chosen-sprite.png true")
            && toast.starts_with("Saved chosen-sprite.png (")
            && toast.ends_with(", transparent)"),
        format!("the isometric sprite goes out as a PNG named for the scene ({:?}, {toast})", p.calls.last()),
    )?;
    // Only the selection: the switch changes nothing while nothing is selected, then the
    // OBJ, the slices and the sprite take the selected voxels alone under names of their own.
    use vxr_app::files::{slices_png, sprite_png};
    run_action(&mut s.ed, &mut p, Action::ExportSelection);
    s.frames(2);
    let said = s.ed.ui.toast_text().unwrap_or_default().to_string();
    run_action(&mut s.ed, &mut p, Action::ExportSlices);
    check(
        s.ed.ui.export_selection
            && said.contains("once voxels are selected")
            && p.calls.last().is_some_and(|c| c == "save_png chosen-slices.png true")
            && p.png == slices_png(&s.ed.scene, None)?.0,
        format!("Only the selection, with nothing selected, still exports the whole scene ({said})"),
    )?;
    s.ed.scene.select_color(20, vxr_core::select::Mode::Replace);
    s.frames(2);
    let roof: Vec<[i32; 3]> = s.ed.scene.selection().collect();
    let total = s.voxels();
    run_action(&mut s.ed, &mut p, Action::ExportSlices);
    s.frames(2);
    let toast = s.ed.ui.toast_text().unwrap_or_default().to_string();
    let (want, [w, h], layers) = slices_png(&s.ed.scene, Some(&roof))?;
    check(
        p.calls.last().is_some_and(|c| c == "save_png chosen-selection-slices.png true")
            && p.png == want
            && layers == 2
            && (roof.len() as u64) < total
            && toast == format!("Saved chosen-selection-slices.png (the selection, 2 layers, {w}×{h})"),
        format!("with the roof selected the slices are its {} voxels alone, in its own box: {toast}", roof.len()),
    )?;
    run_action(&mut s.ed, &mut p, Action::ExportSprite);
    check(
        p.calls.last().is_some_and(|c| c == "save_png chosen-selection-sprite.png true")
            && p.png == sprite_png(&s.ed.scene, Some(&roof))?.0
            && p.png != sprite_png(&s.ed.scene, None)?.0,
        format!("and the sprite is the roof alone ({:?})", p.calls.last()),
    )?;
    p.stem = None;
    run_action(&mut s.ed, &mut p, Action::ExportObj);
    s.frames(2);
    let toast = s.ed.ui.toast_text().unwrap_or_default().to_string();
    let quads = vxr_app::files::obj_files(&s.ed.scene, "x", Some(&roof))?.1;
    check(
        p.calls.last().is_some_and(|c| c == "save_all chosen-selection")
            && p.obj == ["chosen-selection.obj", "chosen-selection.mtl", "chosen-selection.png"]
            && toast == format!("Saved chosen-selection.obj (the selection, {quads} quads)"),
        format!("and the OBJ is the roof alone, under a name of its own: {toast}"),
    )?;
    run_action(&mut s.ed, &mut p, Action::ExportSelection);
    s.frames(2);
    let said = s.ed.ui.toast_text().unwrap_or_default().to_string();
    run_action(&mut s.ed, &mut p, Action::ExportSprite);
    check(
        !s.ed.ui.export_selection
            && said.contains("take the whole scene")
            && p.calls.last().is_some_and(|c| c == "save_png chosen-sprite.png true")
            && p.png == sprite_png(&s.ed.scene, None)?.0,
        format!("switched off, the exports take the whole scene again, the roof still selected ({said})"),
    )?;
    s.ed.scene.deselect();
    s.ed.ui.theme = vxr_app::theme::ThemeChoice::from_id("nord").unwrap_or_default();
    run_action(&mut s.ed, &mut p, Action::Theme);
    check(
        p.calls.last().is_some_and(|c| c == "theme nord"),
        format!("a picked theme is kept by id ({:?})", p.calls.last()),
    )?;
    run_action(&mut s.ed, &mut p, Action::TourSeen);
    check(p.calls.last().is_some_and(|c| c == "toured"), format!("the tour's seen flag is kept ({:?})", p.calls.last()))
}

/// New scene (Cmd-N, Cmd-K, the top bar's New): with nothing unsaved it starts a blank scene
/// at once; after an edit (or an undo past a save) it asks first, the confirm takes the keys
/// and the pointer, Cancel, Escape and an Open keep the scene, Start new and Enter replace it
/// with what launching with no file gives, and a save of it is one model.
fn new_scene_command(dir: &Path) -> Result<(), String> {
    use egui::{Event, Key, Modifiers};
    use vxr_core::history::At;
    let mut s = Shot::new(Scene::new(NEW_SIZE), "Untitled", 2.0)?;
    s.frames(3);
    s.tool(Tool::Add, Shape::Voxel);
    let key = |key, modifiers| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let fresh = format!("{:?}", s.ed.cam);
    let mid = [s.ed.width as f32 / 2.0, s.ed.height as f32 / 2.0];

    s.frames_with(2, vec![key(Key::N, Modifiers::COMMAND)]);
    check(
        s.host.contains(&Action::New) && !s.ed.ui.confirm_new && s.ed.ui.scene_name == "Untitled",
        "New scene with no edits starts at once, no confirm".into(),
    )?;
    s.host.clear();

    // An edit, then New: the confirm shows and nothing is lost yet.
    s.stroke(mid, &[]);
    let edited = s.voxels();
    s.ed.cam.orbit(0.4, 0.2);
    s.frames_with(2, vec![key(Key::N, Modifiers::COMMAND)]);
    check(
        edited > 0 && s.ed.ui.confirm_new && s.host.is_empty() && s.voxels() == edited,
        format!("New scene after an edit ({edited} voxel) asks first and keeps the scene"),
    )?;
    s.save_png(&dir.join("app-2x-new.png"))?;

    // The pointer waits for an answer too: the top bar's scene name and the view are behind it.
    s.ui_click("scene-select")?;
    let view = egui::pos2(mid[0] / s.ed.ppp, mid[1] / s.ed.ppp + 120.0);
    s.ui_drag(view, view + egui::vec2(40.0, 0.0), Modifiers::NONE);
    check(
        s.ed.ui.confirm_new && !s.ed.ui.file_menu && s.host.is_empty() && s.ed.ctx.is_pointer_over_egui(),
        "the confirm takes the pointer (the top bar's scene name and the view do nothing)".into(),
    )?;
    s.ui_click("new-cancel")?;
    check(!s.ed.ui.confirm_new && s.voxels() == edited && s.host.is_empty(), "Cancel keeps the scene".into())?;
    s.frames_with(2, vec![key(Key::N, Modifiers::COMMAND)]);
    s.frames_with(2, vec![key(Key::Escape, Modifiers::NONE)]);
    check(!s.ed.ui.confirm_new && s.voxels() == edited && s.host.is_empty(), "Escape keeps the scene".into())?;

    // Keys do nothing behind the confirm; Start new clears the scene.
    s.frames_with(2, vec![key(Key::N, Modifiers::COMMAND)]);
    s.frames_with(2, vec![key(Key::Z, Modifiers::COMMAND)]);
    check(s.ed.ui.confirm_new && s.voxels() == edited, "the confirm takes the keys (Cmd-Z does nothing)".into())?;
    s.ui_click("new-discard")?;
    check(
        !s.ed.ui.confirm_new
            && s.voxels() == 0
            && s.host.contains(&Action::New)
            && !s.ed.scene.history().can_undo()
            && s.ed.scene.selected_count() == 0
            && s.ed.path.is_none()
            && s.ed.ui.scene_name == "Untitled"
            && s.ed.scene.bounds().size == NEW_SIZE
            && format!("{:?}", s.ed.cam) == fresh,
        "Start new gives a blank scene: default size and camera, no history, selection or path".into(),
    )?;
    s.host.clear();

    // Cmd-K lists it, and Enter starts the confirm; so does the top bar's New.
    s.stroke(mid, &[]);
    s.frames_with(2, vec![key(Key::K, Modifiers::COMMAND)]);
    s.frames_with(1, vec![Event::Text("new scene".into())]);
    s.frames_with(2, vec![key(Key::Enter, Modifiers::NONE)]);
    check(s.ed.ui.confirm_new && s.ed.ui.cmdk.is_none(), "Cmd-K New scene asks first".into())?;
    s.frames_with(2, vec![key(Key::Enter, Modifiers::NONE)]);
    check(
        !s.ed.ui.confirm_new && s.voxels() == 0 && s.host.contains(&Action::New),
        "Enter starts the new scene".into(),
    )?;
    s.host.clear();
    s.stroke(mid, &[]);
    s.open_file_row("file-new")?;
    check(s.ed.ui.confirm_new, "the file menu's New scene asks first".into())?;
    s.ed.load(Scene::new(NEW_SIZE), "opened.vox")?;
    s.frames(2);
    check(!s.ed.ui.confirm_new && s.host.is_empty(), "Open behind the confirm closes it".into())?;

    // An agent's New scene waits on the user's answer: the window sleeps until it comes, then draws to reply.
    s.stroke(mid, &[]);
    let corner = std::mem::replace(&mut s.ed.ui.show_render, false);
    let asked = s.ed.agent_call(1, "agent", "new_scene", &serde_json::json!({})).is_none();
    s.frames(60);
    let idle = s.ed.repaint_after();
    s.ui_click("new-cancel")?;
    let answered = s.ed.repaint_after();
    let reply = s.ed.agent_call(1, "agent", "new_scene", &serde_json::json!({}));
    s.ed.ui.show_render = corner;
    s.ed.undo();
    s.frames(2);
    check(
        asked
            && idle != Some(std::time::Duration::ZERO)
            && answered == Some(std::time::Duration::ZERO)
            && matches!(reply, Some(Err(_))),
        format!("an agent's unanswered New scene confirm owes no frame ({idle:?}), its answer does ({answered:?})"),
    )?;

    // Saved edits are not lost: New starts at once. An undo past the save is, so it asks.
    let path = dir.join("before-new.vox");
    s.stroke(mid, &[]);
    std::fs::write(&path, s.ed.scene.to_vox()?).map_err(|e| e.to_string())?;
    s.ed.mark_saved();
    s.frames_with(2, vec![key(Key::N, Modifiers::COMMAND)]);
    check(
        !s.ed.ui.confirm_new && s.host.contains(&Action::New) && s.voxels() == 0,
        "New scene after an edit and a save starts at once".into(),
    )?;
    s.host.clear();
    s.stroke(mid, &[]);
    std::fs::write(&path, s.ed.scene.to_vox()?).map_err(|e| e.to_string())?;
    s.ed.mark_saved();
    s.frames_with(2, vec![key(Key::Z, Modifiers::COMMAND)]);
    s.frames_with(2, vec![key(Key::N, Modifiers::COMMAND)]);
    check(
        s.ed.ui.confirm_new && s.host.is_empty() && s.voxels() == 0,
        "New scene after a save and an undo asks first".into(),
    )?;
    s.ui_click("new-discard")?;

    // Save after New: one model.
    s.stroke(mid, &[]);
    let voxels = s.voxels();
    let path = dir.join("after-new.vox");
    std::fs::write(&path, s.ed.scene.to_vox()?).map_err(|e| e.to_string())?;
    let (reopened, _) = crate::native::open(&path)?;
    let objects = reopened.world().map_or(0, |w| w.objects().len());
    check(
        voxels > 0 && objects == 1 && matches!(reopened.at(), At::Object(_)) && reopened.map.voxels == voxels,
        format!("Save after New writes one model ({objects} object, {voxels} voxel)"),
    )
}

/// Run what the UI asked of the host, as the window does after a frame.
fn serve(s: &mut Shot, p: &mut Fake) {
    for a in std::mem::take(&mut s.host) {
        run_action(&mut s.ed, p, a);
    }
    s.frames(2);
}

/// The projects list and the drafts (`projects.rs`), on a store in memory whose clock the check
/// moves: a draft waits until the edits rest two seconds, then holds the whole scene while the
/// file stays untouched and the scene unsaved; the scene name opens the list with its
/// thumbnail, unsaved marker and Storage line; a relaunch offers the draft back (Restore brings
/// the edits back unsaved, Discard deletes it, a file changed since says so); Save deletes it;
/// a never-saved scene is offered back as Untitled; a row opens its project; Clear asks twice
/// and forgets the rest; a draft a month old goes; and closing the window with edits asks
/// Save, Don't save or Cancel.
fn projects(dir: &Path) -> Result<(), String> {
    use egui::{Event, Key, Modifiers};
    use std::time::Duration;
    use vxr_app::host::{launch, open};
    use vxr_app::projects::{CAP, Memory, Projects, SETTLE, STALE, draft_key};
    let mem = Memory::default();
    mem.clock.set(1.8e9);
    let keys = |prefix: &str| mem.files.borrow().keys().filter(|k| k.starts_with(prefix)).cloned().collect::<Vec<_>>();
    let relaunch = |s: &mut Shot| -> Result<(), String> {
        // As after a crash: nothing more is drafted on the way out.
        s.ed.mark_saved();
        s.ed.load(Scene::new(NEW_SIZE), "Untitled")?;
        s.ed.path = None;
        s.ed.projects = Projects::load(Box::new(mem.clone()));
        s.ed.projects.reset(s.ed.scene.history().position());
        launch(&mut s.ed);
        s.frames(3);
        Ok(())
    };
    // Edits, then the two seconds the draft waits for.
    let edit = |s: &mut Shot, at: [i32; 3]| {
        let cell = s.ed.scene.to_map(at);
        s.ed.scene.edit([(cell, 3u8)]);
        s.frames(2);
    };
    // A minute of the store's clock passes too, so each draft is newer than the last.
    let settle = |s: &mut Shot| {
        mem.clock.set(mem.clock.get() + 60.0);
        s.time += SETTLE + 0.5;
        s.frames(2);
    };
    let key = |key, modifiers| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };

    let mut s = Shot::new(Scene::new(NEW_SIZE), "Untitled", 2.0)?;
    relaunch(&mut s)?;
    let bytes = house().to_vox()?;
    let files = dir.join("projects");
    std::fs::create_dir_all(&files).map_err(|e| e.to_string())?;
    let file = files.join("house.vox");
    std::fs::write(&file, &bytes).map_err(|e| e.to_string())?;
    let mut p = Fake { vox: bytes.clone(), ..Default::default() };
    let house_file = |modified: f64| Opened {
        name: "house.vox".into(),
        bytes: bytes.clone(),
        path: Some(file.clone()),
        modified: Some(modified),
        ..Default::default()
    };
    open(&mut s.ed, &mut p, house_file(1.7e9));
    s.frames(2);
    let v0 = s.voxels();

    let corner = std::mem::replace(&mut s.ed.ui.show_render, false);
    edit(&mut s, [0, 1, 0]);
    let wait = s.ed.repaint_after();
    s.ed.ui.show_render = corner;
    check(
        keys("drafts/").is_empty()
            && wait.is_some_and(|w| w > Duration::ZERO && w <= Duration::from_secs_f64(SETTLE + 0.1)),
        format!("an edit waits for its draft, and the window wakes for it ({wait:?})"),
    )?;
    settle(&mut s);
    let drafts = keys("drafts/");
    let draft = drafts.first().and_then(|k| mem.files.borrow().get(k).cloned()).unwrap_or_default();
    let back = Scene::from_vox(&draft).map(|b| b.map.voxels).unwrap_or(0);
    check(
        drafts.len() == 1
            && back == v0 + 1
            && keys("thumbs/").len() == 1
            && s.ed.is_unsaved()
            && std::fs::read(&file).ok().as_deref() == Some(&bytes[..]),
        format!(
            "after the edits rest, the draft holds the whole scene ({back} voxels); the file is untouched and the scene unsaved"
        ),
    )?;

    s.ui_click("library")?;
    s.frames(12);
    let row = s.ed.ui.projects.first();
    check(
        s.ed.ui.projects_open
            && s.ed.ui.projects.len() == 1
            && row.is_some_and(|r| r.name == "house.vox" && r.unsaved && r.current && r.thumb.is_some())
            && s.ed.ui.storage.1 == CAP
            && s.ed.ui.storage.0 > draft.len() as u64
            && s.ed.ui.hits.contains_key("projects-clear"),
        format!(
            "the Library crumb opens the library: the scene with its thumbnail and unsaved marker, and the Storage line ({:?})",
            s.ed.ui.storage
        ),
    )?;
    s.frames_with(2, vec![key(Key::Escape, Modifiers::NONE)]);
    check(!s.ed.ui.projects_open, "Escape closes the list".into())?;

    // A relaunch with no file: the newest draft is offered back.
    relaunch(&mut s)?;
    let ask = s.ed.ui.restore.clone();
    check(
        ask.as_ref().is_some_and(|a| a.name == "house.vox" && !a.changed)
            && s.ed.ui.hits.contains_key("restore-restore")
            && s.ed.ui.hits.contains_key("restore-discard"),
        format!("a relaunch asks to restore the unsaved edits to house.vox ({ask:?})"),
    )?;
    s.save_png(&dir.join("app-2x-restore.png"))?;
    s.ui_click("restore-restore")?;
    serve(&mut s, &mut p);
    check(
        s.ed.ui.restore.is_none()
            && s.voxels() == v0 + 1
            && s.ed.is_unsaved()
            && s.ed.ui.scene_name == "house.vox"
            && s.ed.path.as_deref() == Some(file.as_path())
            && keys("drafts/").len() == 1,
        format!("Restore brings the edits back, still unsaved, with the file's place ({} voxels)", s.voxels()),
    )?;

    // Opening the file after it changed on disk: the prompt says so; Discard deletes the draft.
    relaunch(&mut s)?;
    s.ed.projects.offer = None;
    open(&mut s.ed, &mut p, house_file(2.0e9));
    s.frames(2);
    let ask = s.ed.ui.restore.clone();
    check(
        ask.as_ref().is_some_and(|a| a.changed),
        format!("opening the file after it changed since the draft says so ({ask:?})"),
    )?;
    s.save_png(&dir.join("app-2x-restore-changed.png"))?;
    s.ui_click("restore-discard")?;
    serve(&mut s, &mut p);
    check(
        s.ed.ui.restore.is_none()
            && keys("drafts/").is_empty()
            && s.voxels() == v0
            && !s.ed.is_unsaved()
            && s.ed.projects.list().len() == 1,
        "Discard deletes the draft and keeps the file's scene and its row".into(),
    )?;

    // Save writes the file and deletes the draft.
    edit(&mut s, [0, 1, 0]);
    settle(&mut s);
    let had = keys("drafts/").len();
    run_action(&mut s.ed, &mut p, Action::Save);
    s.frames(2);
    check(
        had == 1
            && keys("drafts/").is_empty()
            && !s.ed.is_unsaved()
            && s.ed.projects.list().first().is_some_and(|r| r.draft.is_none())
            && p.calls.last().is_some_and(|c| c.starts_with("save_vox house.vox over Some(")),
        format!("Save writes the file and deletes the draft ({:?})", p.calls.last()),
    )?;

    // A new scene never saved keeps its draft and is offered back as Untitled.
    s.ed.new_scene();
    s.frames(2);
    edit(&mut s, [0, 0, 0]);
    edit(&mut s, [1, 0, 0]);
    settle(&mut s);
    relaunch(&mut s)?;
    let ask = s.ed.ui.restore.clone();
    check(
        ask.as_ref().is_some_and(|a| a.name == "Untitled") && s.ed.projects.list().len() == 2,
        format!("a new scene never saved keeps its draft and a relaunch offers it back ({ask:?})"),
    )?;
    s.ui_click("restore-restore")?;
    serve(&mut s, &mut p);
    check(
        s.voxels() == 2 && s.ed.is_unsaved() && s.ed.ui.scene_name == "Untitled" && s.ed.path.is_none(),
        format!("Restore brings the new scene back, unsaved ({} voxels)", s.voxels()),
    )?;
    // An edit not yet drafted, then another scene opened in its place: the edit is kept.
    let cell = s.ed.scene.to_map([1, 0, 0]);
    s.ed.scene.edit([(cell, 0u8)]);
    s.frames(2);
    let untitled = s.ed.projects.current.clone().unwrap_or_default();

    // A third scene, then the list: newest first, each with its thumbnail and date.
    let garden = Opened { name: "garden.vox".into(), path: Some(files.join("garden.vox")), ..house_file(1.75e9) };
    mem.clock.set(mem.clock.get() + 3600.0);
    open(&mut s.ed, &mut p, garden);
    s.frames(2);
    let kept = mem.files.borrow().get(&draft_key(&untitled)).cloned().unwrap_or_default();
    let kept = Scene::from_vox(&kept).map(|b| b.map.voxels).unwrap_or(0);
    check(kept == 1, format!("opening another scene first drafts the edits it replaces ({kept} voxels)"))?;
    edit(&mut s, [3, 1, 3]);
    settle(&mut s);
    s.ui_click("library")?;
    s.frames(12);
    let rows: Vec<_> = s.ed.ui.projects.iter().map(|r| (r.name.clone(), r.unsaved, r.thumb.is_some())).collect();
    check(
        rows == [
            ("garden.vox".to_string(), true, true),
            ("Untitled".to_string(), true, true),
            ("house.vox".to_string(), false, true),
        ],
        format!("the list holds every scene, newest first, with its thumbnail and unsaved marker ({rows:?})"),
    )?;
    s.save_png(&dir.join("app-2x-projects.png"))?;

    // A row opens its project, its file read again.
    s.ui_click("project-2")?;
    serve(&mut s, &mut p);
    check(
        !s.ed.ui.projects_open
            && s.ed.ui.scene_name == "house.vox"
            && s.ed.path.as_deref() == Some(file.as_path())
            && s.voxels() == v0 + 1
            && p.calls.last().is_some_and(|c| c == "open_project house.vox"),
        format!("a row opens its project from its file ({:?})", p.calls.last()),
    )?;

    // Clear asks twice, then forgets every project but the open one.
    s.ui_click("library")?;
    s.frames(12);
    s.ui_click("projects-clear")?;
    serve(&mut s, &mut p);
    let armed = s.ed.ui.clear_armed && s.ed.projects.list().len() == 3;
    s.save_png(&dir.join("app-2x-projects-clear.png"))?;
    s.ui_click("projects-clear")?;
    serve(&mut s, &mut p);
    let left: Vec<_> = s.ed.projects.list().iter().map(|r| r.name.clone()).collect();
    check(
        armed && left == ["house.vox"] && keys("drafts/").is_empty() && keys("thumbs/").len() <= 1,
        format!("Clear asks again, then forgets every project but the open one ({left:?})"),
    )?;

    // A draft a month old goes at the next launch.
    open(&mut s.ed, &mut p, house_file(1.7e9));
    edit(&mut s, [0, 1, 1]);
    settle(&mut s);
    let had = keys("drafts/").len();
    mem.clock.set(mem.clock.get() + STALE + 86_400.0);
    relaunch(&mut s)?;
    check(
        had == 1 && keys("drafts/").is_empty() && s.ed.ui.restore.is_none() && s.ed.projects.list().len() == 1,
        "a draft over 30 days old is cleaned up at launch".into(),
    )?;

    // Closing the window with edits asks first (the window sets confirm_close on CloseRequested).
    s.ed.ui.projects_open = false;
    open(&mut s.ed, &mut p, house_file(1.7e9));
    edit(&mut s, [0, 1, 0]);
    s.ed.ui.confirm_close = true;
    s.frames(3);
    check(
        ["close-save", "close-cancel", "close-discard"].iter().all(|h| s.ed.ui.hits.contains_key(*h)),
        "closing with unsaved edits asks: Save, Don't save or Cancel".into(),
    )?;
    s.save_png(&dir.join("app-2x-close.png"))?;
    s.ui_click("close-cancel")?;
    serve(&mut s, &mut p);
    settle(&mut s);
    check(
        !s.ed.ui.confirm_close && !s.ed.quit && s.ed.is_unsaved() && keys("drafts/").len() == 1,
        "Cancel keeps the window and the edits, which get their draft".into(),
    )?;
    s.ed.ui.confirm_close = true;
    s.frames(2);
    s.ui_click("close-discard")?;
    serve(&mut s, &mut p);
    check(
        s.ed.quit && keys("drafts/").is_empty() && !s.ed.is_unsaved(),
        "Don't save closes and deletes the draft".into(),
    )?;
    s.ed.quit = false;
    edit(&mut s, [1, 1, 0]);
    p.cancel = true;
    s.ed.ui.confirm_close = true;
    s.frames(2);
    s.frames_with(2, vec![key(Key::Enter, Modifiers::NONE)]);
    serve(&mut s, &mut p);
    let kept = !s.ed.quit && s.ed.is_unsaved();
    p.cancel = false;
    s.ed.ui.confirm_close = true;
    s.frames(2);
    s.ui_click("close-save")?;
    serve(&mut s, &mut p);
    check(
        kept && s.ed.quit && !s.ed.is_unsaved() && p.calls.last().is_some_and(|c| c.starts_with("save_vox")),
        "Save (or Enter) saves and closes; a cancelled save dialog keeps the window".into(),
    )
}

/// The account and its library (`sync.rs`), as two browsers signed in to one stand-in library
/// (`FakeLibrary`, which answers as the Worker does): with sign-in off there is no account
/// control; signed out the top bar offers Sign in and the projects menu has no account row; the
/// account popover asks for an email, sends the code (after the bot check), shakes and clears a
/// wrong code, offers Resend after 30 s, and a right code shows the check, closes by itself and
/// says who signed in; the signed-in menu shows the email, the library's use and how sync
/// stands; signed in, Save puts a new scene in the library (no file dialog) and the row says
/// so; the other browser
/// lists it, opens it from the library and saves a newer version, which the first one takes
/// when its tab comes back; a save over a version it never saw keeps both, this one as a
/// conflicted copy; a file from this device saves to its file until Add to library; Download
/// .vox hands over the scene; a save while the library is out of reach goes up once it is
/// back; a save the library refuses stays here, and is kept as its own project when another
/// device saves a newer version; and a file picked from this device never takes a library
/// project's place in the library.
fn library(dir: &Path) -> Result<(), String> {
    use vxr_app::host::{fetched, open};
    use vxr_app::projects::{Memory, Projects};
    use vxr_app::sync::{Account, FakeLibrary};
    // Answer every call the editor queued, and those the answers queue, as the page does.
    let sync = |s: &mut Shot, p: &mut Fake, server: &mut FakeLibrary| {
        loop {
            let calls = s.ed.library.take_out();
            if calls.is_empty() {
                break;
            }
            for call in calls {
                let reply = server.answer(&call);
                fetched(&mut s.ed, p, call.id, reply);
            }
        }
        s.frames(2);
    };
    let device = |s: &mut Shot, clock: f64| {
        let mem = Memory::default();
        mem.clock.set(clock);
        s.ed.projects = Projects::load(Box::new(mem));
        s.ed.projects.reset(s.ed.scene.history().position());
        s.frames(3);
    };
    let edit = |s: &mut Shot, at: [i32; 3], slot: u8| {
        let cell = s.ed.scene.to_map(at);
        s.ed.scene.edit([(cell, slot)]);
        s.frames(2);
    };
    // Whether the scene on screen is the library's project `name` as it holds it now.
    let holds = |s: &Shot, server: &FakeLibrary, name: &str| {
        server.projects.iter().find(|p| p.name == name).is_some_and(|p| {
            Scene::from_vox(&p.bytes).is_ok_and(|l| l.world_voxels(false) == s.ed.scene.world_voxels(false))
        })
    };
    let menu = |s: &mut Shot| -> Result<(), String> {
        if !s.ed.ui.projects_open {
            s.ui_click("library")?;
        }
        s.frames(12);
        Ok(())
    };
    let row = |s: &Shot, k: usize| s.ed.ui.projects.get(k).map(|r| r.when.clone()).unwrap_or_default();
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };

    let mut a = Shot::new(Scene::new(NEW_SIZE), "Untitled", 2.0)?;
    device(&mut a, 1.8e9);
    let mut pa = Fake::default();
    menu(&mut a)?;
    check(
        a.ed.ui.account.is_none() && !a.ed.ui.hits.contains_key("account"),
        "with sign-in off (no Worker, or none reached yet) there is no account control".into(),
    )?;
    a.ed.ui.projects_open = false;

    let mut server = FakeLibrary::signed_out();
    a.ed.library.check();
    sync(&mut a, &mut pa, &mut server);
    menu(&mut a)?;
    let (_, h) = a.ed.ui.hits.get("projects-menu").map(|r| (r.width(), r.height())).unwrap_or_default();
    // The header and foot (44 + 36) around whole rows of cards (132 + 4), the New scene card first.
    let rows = ((h - 80.0) / 136.0).round();
    let out = matches!(a.ed.library.account, Account::Out) && a.ed.ui.hits.contains_key("account");
    check(
        out && (1.0..=3.0).contains(&rows)
            && h == 80.0 + 136.0 * rows
            && !a.ed.ui.hits.contains_key("projects-sign-in"),
        format!("signed out, the top bar offers Sign in and the library has no account row ({h} tall)"),
    )?;
    a.save_png(&dir.join("app-2x-library-signed-out.png"))?;
    a.ed.ui.projects_open = false;

    // The popover: the email step.
    a.ui_click("account")?;
    a.frames(20);
    let shown = a.ed.ui.sign_in.shown();
    check(
        shown == Some("email") && a.ed.ui.hits.contains_key("account-send") && !a.ed.ui.projects_open,
        format!("Sign in opens the popover at its email step ({shown:?})"),
    )?;
    a.save_png(&dir.join("app-2x-account-email.png"))?;
    a.type_into("account-email", "ada@example.com")?;
    let asked = a.host.contains(&Action::SendCode);
    serve(&mut a, &mut pa);
    sync(&mut a, &mut pa, &mut server);
    a.frames(20);
    let shown = a.ed.ui.sign_in.shown();
    check(
        asked
            && pa.calls.iter().any(|c| c == "challenge")
            && server.sent == ["ada@example.com"]
            && shown == Some("code")
            && a.ed.ui.hits.contains_key("account-code")
            && !a.ed.ui.hits.contains_key("account-resend"),
        format!("Enter runs the bot check and sends the email; the popover asks for the code ({shown:?})"),
    )?;
    a.save_png(&dir.join("app-2x-account-code.png"))?;

    // A wrong code shakes the cells, then they clear for the next try.
    a.frames_with(2, vec![egui::Event::Text(FakeLibrary::WRONG_CODE.into())]);
    let tried = a.host.contains(&Action::VerifyCode);
    serve(&mut a, &mut pa);
    sync(&mut a, &mut pa, &mut server);
    a.frames(4);
    a.save_png(&dir.join("app-2x-account-wrong-code.png"))?;
    let shaking = a.ed.ui.sign_in.code.len() == 6;
    a.frames(30);
    check(
        tried
            && shaking
            && a.ed.ui.sign_in.code.is_empty()
            && a.ed.ui.sign_in.error.as_deref() == Some(vxr_app::ui::WRONG_CODE)
            && matches!(a.ed.library.account, Account::Out),
        format!("a wrong code shakes the cells, then they clear ({:?})", a.ed.ui.sign_in.error),
    )?;

    // Resend, once 30 s have passed.
    a.time += 31.0;
    a.frames(3);
    let offered = a.ed.ui.hits.contains_key("account-resend");
    a.save_png(&dir.join("app-2x-account-resend.png"))?;
    a.ui_click("account-resend")?;
    serve(&mut a, &mut pa);
    sync(&mut a, &mut pa, &mut server);
    check(
        offered && server.sent.len() == 2 && !a.ed.ui.hits.contains_key("account-resend"),
        format!("after 30 s Resend sends the email again and counts down anew ({} sent)", server.sent.len()),
    )?;

    // The right code: the check, then the popover closes by itself and says who signed in.
    a.frames_with(2, vec![egui::Event::Text("123456".into())]);
    serve(&mut a, &mut pa);
    sync(&mut a, &mut pa, &mut server);
    a.frames(30);
    let shown = a.ed.ui.sign_in.shown();
    a.save_png(&dir.join("app-2x-account-done.png"))?;
    a.frames(70);
    let toast = a.ed.ui.toast_text().map(str::to_string);
    check(
        shown == Some("done")
            && matches!(a.ed.library.account, Account::In(_))
            && !a.ed.ui.sign_in.open
            && toast.as_deref() == Some("Signed in as ada@example.com"),
        format!("the right code shows the check, closes by itself and says who signed in ({shown:?}, {toast:?})"),
    )?;
    a.ui_click("account")?;
    a.frames(45);
    let account = a.ed.ui.account.clone();
    check(
        a.ed.ui.sign_in.shown() == Some("menu")
            && account.as_ref().is_some_and(|r| r.email.as_deref() == Some("ada@example.com") && r.cap == server.limit)
            && a.ed.ui.hits.contains_key("account-sign-out")
            && a.ed.ui.hits.contains_key("account-library"),
        format!("signed in, the popover shows the email, the library's use and Sign out ({account:?})"),
    )?;
    a.save_png(&dir.join("app-2x-account-menu.png"))?;
    a.ui_click("account-library")?;
    check(
        a.ed.ui.projects_open && !a.ed.ui.sign_in.open,
        "its Open library closes it and opens the projects list".into(),
    )?;
    a.ed.ui.projects_open = false;
    edit(&mut a, [0, 0, 0], 3);
    edit(&mut a, [1, 0, 0], 3);
    run_action(&mut a.ed, &mut pa, Action::Save);
    sync(&mut a, &mut pa, &mut server);
    let up = server.projects.first().cloned();
    let toast = a.ed.ui.toast_text().map(str::to_string);
    check(
        matches!(a.ed.library.account, Account::In(_))
            && up.as_ref().is_some_and(|u| u.name == "Untitled" && u.version == "v1" && !u.thumb.is_empty())
            && !a.ed.is_unsaved()
            && a.ed.path.is_none()
            && !pa.calls.iter().any(|c| c.starts_with("save_vox"))
            && toast.as_deref() == Some("Saved Untitled to your library"),
        format!("signed in, Save puts a new scene in the library with its thumbnail, no file dialog ({toast:?})"),
    )?;
    menu(&mut a)?;
    let when = row(&a, 0);
    check(
        when.ends_with("· library")
            && a.ed.ui.account.as_ref().is_some_and(|r| r.signed_in && r.used > 0 && r.scenes == 1 && !r.can_add),
        format!("the row says it is in the library, and the account counts it ({when:?})"),
    )?;
    a.save_png(&dir.join("app-2x-library.png"))?;
    a.ed.ui.projects_open = false;

    // Another browser lists it, opens it from the library and saves a newer version.
    let mut b = Shot::new(Scene::new(NEW_SIZE), "Untitled", 1.0)?;
    device(&mut b, 1.8e9 + 60.0);
    let mut pb = Fake::default();
    b.ed.library.check();
    sync(&mut b, &mut pb, &mut server);
    menu(&mut b)?;
    let listed = b.ed.ui.projects.first().is_some_and(|r| r.name == "Untitled" && r.thumb.is_some())
        && row(&b, 0).ends_with("· in library");
    b.ui_click("project-0")?;
    serve(&mut b, &mut pb);
    sync(&mut b, &mut pb, &mut server);
    check(
        listed && b.voxels() == 2 && !b.ed.is_unsaved() && b.ed.ui.scene_name == "Untitled",
        format!("another browser lists it with its thumbnail and opens it from the library ({} voxels)", b.voxels()),
    )?;
    // Cells the scene has (a scene read from a file is as big as what it holds).
    edit(&mut b, [0, 0, 0], 5);
    run_action(&mut b.ed, &mut pb, Action::Save);
    sync(&mut b, &mut pb, &mut server);

    // The first browser's tab comes back: it takes the newer version.
    a.ed.library.check();
    sync(&mut a, &mut pa, &mut server);
    let toast = a.ed.ui.toast_text().map(str::to_string);
    check(
        holds(&a, &server, "Untitled")
            && server.projects[0].version != up.map(|u| u.version).unwrap_or_default()
            && !a.ed.is_unsaved()
            && toast.as_deref() == Some("Updated Untitled from your library"),
        format!("back in the first browser, the scene on screen takes the newer version ({toast:?})"),
    )?;

    // Both save over v2: the second to arrive keeps both, as a conflicted copy.
    edit(&mut b, [1, 0, 0], 6);
    run_action(&mut b.ed, &mut pb, Action::Save);
    sync(&mut b, &mut pb, &mut server);
    edit(&mut a, [0, 0, 0], 7);
    run_action(&mut a.ed, &mut pa, Action::Save);
    sync(&mut a, &mut pa, &mut server);
    let names: Vec<_> = server.projects.iter().map(|p| p.name.clone()).collect();
    check(
        names == ["Untitled", "Untitled (conflicted copy)"]
            && a.ed.ui.scene_name == "Untitled (conflicted copy)"
            && !a.ed.is_unsaved()
            && a.ed.ui.toast_text().is_some_and(|t| t.contains("kept both")),
        format!("a save over a version this browser never saw keeps both ({names:?}, {:?})", a.ed.ui.toast_text()),
    )?;
    b.ed.library.check();
    sync(&mut b, &mut pb, &mut server);
    check(
        b.ed.projects.list().len() == 2 && holds(&b, &server, "Untitled"),
        format!("the other browser lists the copy and keeps its own version ({} projects)", b.ed.projects.list().len()),
    )?;
    drop(b);

    // A file from this device saves to its file, until Add to library.
    let file = Opened {
        name: "house.vox".into(),
        bytes: house().to_vox()?,
        path: Some("house.vox".into()),
        ..Default::default()
    };
    pa.vox = file.bytes.clone();
    open(&mut a.ed, &mut pa, file);
    a.frames(2);
    edit(&mut a, [0, 9, 0], 3);
    run_action(&mut a.ed, &mut pa, Action::Save);
    sync(&mut a, &mut pa, &mut server);
    let to_file = pa.calls.last().is_some_and(|c| c.starts_with("save_vox house.vox")) && server.projects.len() == 2;
    a.ui_click("account")?;
    a.frames(2);
    let offered = a.ed.ui.hits.contains_key("account-add");
    a.ui_click("account-add")?;
    serve(&mut a, &mut pa);
    sync(&mut a, &mut pa, &mut server);
    check(
        to_file
            && offered
            && server.projects.iter().any(|p| p.name == "house")
            && a.ed.ui.toast_text() == Some("Saved house.vox to your library"),
        format!("a file from this device saves to its file, until Add to library ({:?})", a.ed.ui.toast_text()),
    )?;
    run_action(&mut a.ed, &mut pa, Action::DownloadVox);
    check(
        pa.calls.last().is_some_and(|c| c == "export_vox house.vox") && Scene::from_vox(&pa.vox).is_ok(),
        format!("Download .vox hands over the scene beside its library copy ({:?})", pa.calls.last()),
    )?;

    // Out of reach: the save stays here and goes up once the library answers again.
    let before = server.projects.iter().find(|p| p.name == "house").map(|p| p.version.clone());
    server.offline = true;
    edit(&mut a, [1, 9, 0], 3);
    run_action(&mut a.ed, &mut pa, Action::Save);
    sync(&mut a, &mut pa, &mut server);
    let kept = a.ed.ui.toast_text().is_some_and(|t| t.contains("could not be reached")) && !a.ed.is_unsaved();
    menu(&mut a)?;
    let waiting = a.ed.ui.projects.iter().find(|r| r.current).map(|r| r.when.clone()).unwrap_or_default();
    a.ed.ui.projects_open = false;
    server.offline = false;
    a.ed.library.check();
    sync(&mut a, &mut pa, &mut server);
    let after = server.projects.iter().find(|p| p.name == "house").map(|p| p.version.clone());
    check(
        kept && waiting.ends_with("· not in library yet")
            && after.is_some()
            && after != before
            && holds(&a, &server, "house"),
        format!(
            "a save while the library is out of reach stays here ({waiting:?}) and goes up when it is back ({after:?})"
        ),
    )?;

    // Over the file limit: the library refuses the save, which stays here and does not go up
    // by itself. Another device then saves a newer version: this one is kept as its own
    // project, and the library's is listed beside it.
    server.file_limit = 64;
    edit(&mut a, [2, 9, 0], 3);
    run_action(&mut a.ed, &mut pa, Action::Save);
    sync(&mut a, &mut pa, &mut server);
    let refused = a.ed.ui.toast_text().is_some_and(|t| t.starts_with("Kept house.vox on this device"))
        && !a.ed.library.busy()
        && !a.ed.is_unsaved();
    server.file_limit = 20 << 20;
    let house_id = server.projects.iter().find(|p| p.name == "house").map(|p| p.id.clone()).unwrap_or_default();
    server.put(Some(&house_id), "house", house().to_vox()?);
    let mine = a.ed.scene.world_voxels(false);
    a.ed.library.check();
    sync(&mut a, &mut pa, &mut server);
    let theirs = a.ed.projects.list().iter().find(|p| p.name == "house" && p.stub()).map(|p| p.id.clone());
    let toast = a.ed.ui.toast_text().map(str::to_string);
    check(
        refused
            && a.ed.scene.world_voxels(false) == mine
            && a.ed.ui.scene_name == "house (conflicted copy)"
            && theirs.is_some()
            && toast.as_deref().is_some_and(|t| t.contains("kept this device's edits")),
        format!(
            "a save the library refused stays here, and is kept as its own project when the library moves on ({toast:?})"
        ),
    )?;

    // A file picked from this device that lands in the library's project (in the browser, a
    // file input with the same name) is a file of this device: its save goes to the file, and
    // the library's version is listed again.
    let bytes = house().to_vox()?;
    let picked = Opened {
        name: "house".into(),
        copy: bytes.len() as u64,
        bytes,
        id: theirs,
        picked: true,
        ..Default::default()
    };
    open(&mut a.ed, &mut pa, picked);
    sync(&mut a, &mut pa, &mut server);
    let version = server.projects.iter().find(|p| p.name == "house").map(|p| p.version.clone());
    edit(&mut a, [3, 9, 0], 3);
    run_action(&mut a.ed, &mut pa, Action::Save);
    sync(&mut a, &mut pa, &mut server);
    let listed = a.ed.projects.list().iter().filter(|p| p.name == "house" && p.stub()).count();
    check(
        pa.calls.last().is_some_and(|c| c.starts_with("save_vox house"))
            && server.projects.iter().find(|p| p.name == "house").map(|p| p.version.clone()) == version
            && listed == 1,
        format!(
            "a file picked from this device saves to its file, and the library's is listed again ({:?})",
            pa.calls.last()
        ),
    )?;

    // Sign out, from the popover's menu.
    a.ui_click("account")?;
    a.frames(2);
    a.ui_click("account-sign-out")?;
    serve(&mut a, &mut pa);
    sync(&mut a, &mut pa, &mut server);
    check(
        matches!(a.ed.library.account, Account::Out) && server.user.is_none() && !a.ed.ui.sign_in.open,
        format!("Sign out signs out and closes the popover ({:?})", a.ed.ui.toast_text()),
    )?;

    // Signed out, Publish asks to sign in first.
    a.open_file_row("file-publish")?;
    serve(&mut a, &mut pa);
    check(
        a.ed.ui.sign_in.open && !a.ed.ui.publish_open,
        format!("signed out, Publish opens the account popover instead ({:?})", a.ed.ui.toast_text()),
    )?;
    a.ui_click("account")?;
    a.frames(30);

    // A link clicked in another tab: the page asks again, and the popover shows the check.
    a.ui_click("account")?;
    a.type_into("account-email", "ada@example.com")?;
    serve(&mut a, &mut pa);
    sync(&mut a, &mut pa, &mut server);
    server.user = Some("u-ada@example.com".into());
    server.email = Some("ada@example.com".into());
    a.ed.library.check();
    sync(&mut a, &mut pa, &mut server);
    let shown = a.ed.ui.sign_in.shown();
    a.frames(70);
    check(
        shown == Some("done") && !a.ed.ui.sign_in.open && a.ed.ui.toast_text() == Some("Signed in as ada@example.com"),
        format!("a link clicked in another tab signs this one in, with the check ({shown:?})"),
    )?;

    // Publish: the dialog, the traced poster and the snapshot go up, the link lands on the
    // clipboard and the library card shows the globe; Update link keeps the link; the switch
    // and Unpublish change the link.
    let trace = |s: &mut Shot| {
        let mut n = 0;
        while s.ed.export.is_some() && n < 3000 {
            s.frames(1);
            let _ = s.ed.gpu.device.poll(wgpu::PollType::wait_indefinitely());
            n += 1;
        }
    };
    a.open_file_row("file-publish")?;
    serve(&mut a, &mut pa);
    sync(&mut a, &mut pa, &mut server);
    a.frames(12);
    let opened = a.ed.ui.publish_open
        && a.ed.ui.publish.as_ref().is_some_and(|r| r.url.is_none() && r.copy)
        && ["publish-go", "publish-cancel", "publish-allow-copy"].iter().all(|h| a.ed.ui.hits.contains_key(*h))
        && !a.ed.ui.hits.contains_key("publish-unpublish");
    a.save_png(&dir.join("app-2x-publish.png"))?;
    a.ui_click("publish-allow-copy")?;
    serve(&mut a, &mut pa);
    let off = a.ed.ui.publish.as_ref().is_some_and(|r| !r.copy);
    a.ui_click("publish-go")?;
    serve(&mut a, &mut pa);
    let tracing = a.ed.publishing() && a.ed.ui.publish.as_ref().is_some_and(|r| r.busy);
    trace(&mut a);
    sync(&mut a, &mut pa, &mut server);
    a.frames(12);
    let share = server.shares.first().cloned();
    let url = share.as_ref().map(|s| s.url());
    check(
        opened
            && off
            && tracing
            && share
                .as_ref()
                .is_some_and(|s| !s.copy && s.poster.starts_with(b"\x89PNG") && Scene::from_vox(&s.bytes).is_ok())
            && a.copied == url
            && a.ed.ui.publish.as_ref().is_some_and(|r| r.url == url && !r.busy)
            && a.ed.ui.hits.contains_key("publish-unpublish")
            && a.ed.ui.toast_text() == Some("Published. The link is on your clipboard."),
        format!(
            "Publish traces the poster, puts the snapshot at a public link and copies it ({:?})",
            a.ed.ui.toast_text()
        ),
    )?;
    a.save_png(&dir.join("app-2x-publish-done.png"))?;

    // Update link: the scene as it is now, at the same link.
    edit(&mut a, [1, 1, 1], 4);
    a.ui_click("publish-go")?;
    serve(&mut a, &mut pa);
    trace(&mut a);
    sync(&mut a, &mut pa, &mut server);
    let now = server.shares.first().is_some_and(|s| {
        Scene::from_vox(&s.bytes).is_ok_and(|l| l.world_voxels(false) == a.ed.scene.world_voxels(false))
    });
    a.ui_click("publish-allow-copy")?;
    serve(&mut a, &mut pa);
    sync(&mut a, &mut pa, &mut server);
    a.ui_click("publish-copy-link")?;
    serve(&mut a, &mut pa);
    check(
        now && server.shares.len() == 1
            && server.shares[0].url().as_str() == url.as_deref().unwrap_or_default()
            && server.shares[0].copy
            && a.copied == url,
        "Update link puts the scene as it is now at the same link; the switch and Copy work".into(),
    )?;
    a.ui_click("publish-cancel")?;
    a.frames(2);
    menu(&mut a)?;
    let badge = a.ed.ui.projects.iter().any(|r| r.current && r.public);
    a.save_png(&dir.join("app-2x-publish-library.png"))?;
    a.ed.ui.projects_open = false;
    a.frames(2);

    // Unpublish: the link stops working.
    a.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    a.frames_with(1, vec![egui::Event::Text("publish".into())]);
    a.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    serve(&mut a, &mut pa);
    sync(&mut a, &mut pa, &mut server);
    a.frames(12);
    a.ui_click("publish-unpublish")?;
    serve(&mut a, &mut pa);
    sync(&mut a, &mut pa, &mut server);
    check(
        badge
            && server.shares.is_empty()
            && a.ed.ui.publish.as_ref().is_some_and(|r| r.url.is_none())
            && a.ed.ui.toast_text() == Some("Unpublished: the link no longer works"),
        format!(
            "the library card shows a public scene; Cmd-K opens Publish and Unpublish stops the link ({:?})",
            a.ed.ui.toast_text()
        ),
    )?;
    a.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
    check(!a.ed.ui.publish_open, "Escape closes the publish dialog".into())?;

    // Export library: every scene in it, as one zip of .vox files.
    let scenes = server.projects.len();
    a.ui_click("account")?;
    a.frames(30);
    let offered = a.ed.ui.hits.contains_key("account-export") && a.ed.ui.hits.contains_key("account-delete");
    a.save_png(&dir.join("app-2x-account-menu-export.png"))?;
    a.ui_click("account-export")?;
    serve(&mut a, &mut pa);
    sync(&mut a, &mut pa, &mut server);
    let toast = a.ed.ui.toast_text().map(str::to_string);
    check(
        offered
            && !a.ed.ui.sign_in.open
            && pa.calls.last().is_some_and(|c| c.starts_with("save_zip vxr-library.zip "))
            && pa.zip.starts_with(b"PK\x03\x04")
            && toast.as_deref() == Some(&format!("Exported {scenes} scenes as vxr-library.zip")),
        format!("Export library saves every scene in it as one zip ({toast:?})"),
    )?;
    // While the files download, Export library waits.
    run_action(&mut a.ed, &mut pa, Action::ExportLibrary);
    a.ui_click("account")?;
    a.frames(2);
    a.ui_click("account-export")?;
    let waits = a.ed.library.exporting() && a.ed.ui.account.as_ref().is_some_and(|r| r.exporting) && a.host.is_empty();
    a.ui_click("account")?;
    sync(&mut a, &mut pa, &mut server);
    check(waits, "while the files download, Export library waits".into())?;

    // Delete account: it asks for the email typed again, and Cancel goes back.
    let local = a.ed.projects.list().iter().filter(|p| !p.stub()).count();
    let voxels = a.voxels();
    a.ui_click("account")?;
    a.frames(2);
    a.ui_click("account-delete")?;
    a.frames(30);
    let shown = a.ed.ui.sign_in.shown();
    let field = a.ed.ui.hits.contains_key("account-confirm") && a.ed.ui.hits.contains_key("account-delete-export");
    a.save_png(&dir.join("app-2x-account-delete.png"))?;
    a.ui_click("account-delete-confirm")?;
    a.frames(2);
    let held = !a.host.contains(&Action::DeleteAccount);
    a.type_into("account-confirm", "someone@example.com")?;
    let wrong = !a.host.contains(&Action::DeleteAccount);
    a.ui_click("account-delete-cancel")?;
    a.frames(30);
    check(
        shown == Some("delete")
            && field
            && held
            && wrong
            && a.ed.ui.sign_in.shown() == Some("menu")
            && a.ed.ui.sign_in.confirm.is_empty()
            && server.user.is_some(),
        format!("Delete account asks for the email typed again, and Cancel goes back ({shown:?})"),
    )?;

    // The email typed: the account and its library go, the scenes here stay.
    a.ui_click("account-delete")?;
    a.frames(2);
    a.type_into("account-confirm", "ADA@example.com")?;
    a.frames(2);
    a.save_png(&dir.join("app-2x-account-delete-typed.png"))?;
    a.ui_click("account-delete-confirm")?;
    serve(&mut a, &mut pa);
    sync(&mut a, &mut pa, &mut server);
    let toast = a.ed.ui.toast_text().map(str::to_string);
    let kept = a.ed.projects.list().iter().filter(|p| !p.stub() && p.cloud.is_none()).count();
    check(
        matches!(a.ed.library.account, Account::Out)
            && server.user.is_none()
            && server.projects.is_empty()
            && !a.ed.ui.sign_in.open
            && kept == local
            && a.voxels() == voxels
            && toast.as_deref() == Some("Deleted your account and its library. Your scenes stay on this device."),
        format!(
            "the email typed, Delete account deletes it and its library; the scenes here stay ({toast:?}, {kept} of {local})"
        ),
    )
}

/// The desktop app's account and library (`Library::native`, a store with files): sign-in by
/// code with no bot check, the session token kept and sent with every call; Save writes the
/// .vox and puts it in the library, and the projects list says where each copy is and which is
/// newer; a newer version from the library is written over the file, and a file changed on
/// disk goes up as it opens; a relaunch is signed in by the kept token, and Sign out deletes
/// it, here and for the other window.
fn app_library(dir: &Path) -> Result<(), String> {
    use vxr_app::host::{fetched, open};
    use vxr_app::projects::{Memory, Projects, Store};
    use vxr_app::sync::{Account, FakeLibrary, Library};
    // One round: the calls the editor queued so far, answered; the ones they queue wait.
    let step = |s: &mut Shot, p: &mut Fake, server: &mut FakeLibrary| {
        for call in s.ed.library.take_out() {
            let reply = server.answer(&call);
            fetched(&mut s.ed, p, call.id, reply);
        }
        s.frames(2);
    };
    let sync = |s: &mut Shot, p: &mut Fake, server: &mut FakeLibrary| {
        while s.ed.library.busy() {
            step(s, p, server);
        }
        step(s, p, server);
    };
    // A launch of the app on this Mac, with the token the keychain holds.
    let launch = |s: &mut Shot, session: Option<String>| -> Fake {
        let mem = Memory::desktop();
        mem.clock.set(1.8e9);
        let p = Fake { disk: Some(mem.clone()), session: session.clone(), ..Default::default() };
        s.ed.projects = Projects::load(Box::new(mem));
        s.ed.projects.reset(s.ed.scene.history().position());
        s.ed.library = Library::native(session);
        s.frames(3);
        p
    };
    let menu = |s: &mut Shot| -> Result<String, String> {
        if !s.ed.ui.projects_open {
            s.ui_click("library")?;
        }
        s.frames(12);
        Ok(s.ed.ui.projects.iter().find(|r| r.current).map(|r| r.when.clone()).unwrap_or_default())
    };
    let email = |s: &Shot| s.ed.library.account.user().and_then(|u| u.email.clone());

    let mut a = Shot::new(Scene::new(NEW_SIZE), "Untitled", 2.0)?;
    let mut pa = launch(&mut a, None);
    let mut server = FakeLibrary::signed_out();
    a.ed.library.check();
    sync(&mut a, &mut pa, &mut server);
    check(
        matches!(a.ed.library.account, Account::Out) && a.ed.ui.hits.contains_key("account"),
        "in the app, signed out, the top bar offers Sign in".into(),
    )?;

    // The code, with no bot check and an email with no link.
    a.ui_click("account")?;
    a.frames(20);
    a.type_into("account-email", "ada@example.com")?;
    serve(&mut a, &mut pa);
    sync(&mut a, &mut pa, &mut server);
    a.frames(20);
    let shown = a.ed.ui.sign_in.shown();
    check(
        !pa.calls.iter().any(|c| c == "challenge")
            && server.sent == ["ada@example.com"]
            && shown == Some("code")
            && a.ed.ui.sign_in.app,
        format!("in the app, Enter sends the email with no bot check; the popover asks for the code ({shown:?})"),
    )?;
    a.save_png(&dir.join("app-2x-app-account-code.png"))?;
    a.frames_with(2, vec![egui::Event::Text("123456".into())]);
    serve(&mut a, &mut pa);
    sync(&mut a, &mut pa, &mut server);
    a.frames(100);
    check(
        email(&a).as_deref() == Some("ada@example.com")
            && pa.session.is_some()
            && pa.session == server.session
            && pa.calls.iter().any(|c| c == "keep_session true"),
        format!("the right code signs the app in and it keeps the session token ({:?})", pa.calls.last()),
    )?;

    // Save: the .vox, then the library.
    for x in 0..2 {
        let cell = a.ed.scene.to_map([x, 0, 0]);
        a.ed.scene.edit([(cell, 3)]);
    }
    a.frames(2);
    run_action(&mut a.ed, &mut pa, Action::Save);
    sync(&mut a, &mut pa, &mut server);
    let file = Some(PathBuf::from("chosen.vox"));
    let id = a.ed.projects.current.clone().unwrap_or_default();
    let copy = a.ed.projects.get(&id).map(|p| p.copy);
    let up = server.projects.first().cloned();
    let when = menu(&mut a)?;
    check(
        pa.calls.iter().any(|c| c.starts_with("save_vox") && c.ends_with("over None"))
            && a.ed.path == file
            && copy == Some(0)
            && up.as_ref().is_some_and(|u| Scene::from_vox(&u.bytes).is_ok_and(|s| s.world_voxels(false).len() == 2))
            && !a.ed.is_unsaved()
            && when.ends_with(&format!("· {HERE} and library")),
        format!("in the app, Save writes the .vox and puts it in the library ({when:?}, {:?})", a.ed.path),
    )?;
    a.save_png(&dir.join("app-2x-app-library.png"))?;

    // Saved from another device: the row says the library's is newer, and the file takes it.
    let newer = house().to_vox()?;
    server.put(up.as_ref().map(|u| u.id.as_str()), "chosen", newer.clone());
    a.ed.library.check();
    let mut behind = false;
    for _ in 0..6 {
        step(&mut a, &mut pa, &mut server);
        if menu(&mut a)?.ends_with("· newer in library") {
            behind = true;
            a.save_png(&dir.join("app-2x-app-newer-library.png"))?;
            break;
        }
    }
    sync(&mut a, &mut pa, &mut server);
    let when = menu(&mut a)?;
    check(
        behind
            && pa.calls.iter().any(|c| c.starts_with("save_vox") && c.ends_with(r#"over Some("chosen.vox")"#))
            && pa.vox == newer
            && a.ed.scene.world_voxels(false) == house().world_voxels(false)
            && !a.ed.is_unsaved()
            && when.ends_with(&format!("· {HERE} and library")),
        format!("a newer version in the library is written over the file and opens ({when:?})"),
    )?;
    a.ed.ui.projects_open = false;

    // The file changes on disk (another app): it opens as it is and goes up.
    let mut changed = house();
    changed.edit([(changed.to_map([0, 9, 0]), 3u8)]);
    let changed = changed.to_vox()?;
    let disk = pa.disk.clone().ok_or("no disk")?;
    disk.clock.set(1.8e9 + 60.0);
    disk.touch(Path::new("chosen.vox"));
    let modified = disk.modified(Path::new("chosen.vox"));
    open(
        &mut a.ed,
        &mut pa,
        Opened { name: "chosen.vox".into(), bytes: changed.clone(), path: file, modified, ..Default::default() },
    );
    let when = menu(&mut a)?;
    a.save_png(&dir.join("app-2x-app-newer-here.png"))?;
    sync(&mut a, &mut pa, &mut server);
    let after = server.projects.iter().find(|p| p.id == id).map(|p| p.bytes.clone());
    let synced = menu(&mut a)?;
    check(
        when.ends_with(&format!("· newer on {HERE}"))
            && a.ed.projects.current.as_deref() == Some(id.as_str())
            && after.is_some_and(|b| {
                Scene::from_vox(&b).is_ok_and(|s| s.world_voxels(false) == a.ed.scene.world_voxels(false))
            })
            && synced.ends_with(&format!("· {HERE} and library")),
        format!(
            "a file changed on disk says it is newer on this Mac and goes up as it opens ({when:?}, then {synced:?})"
        ),
    )?;
    a.ed.ui.projects_open = false;

    // A relaunch: the kept token signs it in.
    let mut b = Shot::new(Scene::new(NEW_SIZE), "Untitled", 1.0)?;
    let mut pb = launch(&mut b, pa.session.clone());
    b.ed.library.check();
    sync(&mut b, &mut pb, &mut server);
    check(
        email(&b).as_deref() == Some("ada@example.com"),
        format!("a relaunch with the kept token is signed in ({:?})", email(&b)),
    )?;

    // Sign out: the Worker ends the session and the token goes from the keychain.
    a.ui_click("account")?;
    a.frames(2);
    a.ui_click("account-sign-out")?;
    serve(&mut a, &mut pa);
    sync(&mut a, &mut pa, &mut server);
    check(
        matches!(a.ed.library.account, Account::Out)
            && pa.session.is_none()
            && server.session.is_none()
            && pa.calls.last().is_some_and(|c| c == "keep_session false"),
        format!("Sign out ends the session and deletes the token ({:?})", pa.calls.last()),
    )?;
    b.ed.library.check();
    sync(&mut b, &mut pb, &mut server);
    check(
        matches!(b.ed.library.account, Account::Out) && pb.session.is_none(),
        "the other launch's next check finds the session gone and deletes its token".into(),
    )?;

    // Signed in again: Export library saves the zip where the user picks, with the token.
    a.ui_click("account")?;
    a.frames(20);
    a.type_into("account-email", "ada@example.com")?;
    serve(&mut a, &mut pa);
    sync(&mut a, &mut pa, &mut server);
    a.frames_with(2, vec![egui::Event::Text("123456".into())]);
    serve(&mut a, &mut pa);
    sync(&mut a, &mut pa, &mut server);
    a.frames(100);
    let scenes = server.projects.len();
    a.ui_click("account")?;
    a.frames(2);
    a.ui_click("account-export")?;
    serve(&mut a, &mut pa);
    sync(&mut a, &mut pa, &mut server);
    check(
        scenes > 0
            && pa.calls.last().is_some_and(|c| c.starts_with("save_zip vxr-library.zip "))
            && a.ed.ui.toast_text().is_some_and(|t| t.starts_with(&format!("Exported {scenes} scene"))),
        format!("in the app, Export library saves the zip ({:?})", a.ed.ui.toast_text()),
    )?;

    // Delete account: the token goes from the keychain, and the files here stay.
    let files = |s: &Shot| s.ed.projects.list().iter().filter(|p| p.path.is_some()).count();
    let on_disk = files(&a);
    a.ui_click("account")?;
    a.frames(2);
    a.ui_click("account-delete")?;
    a.frames(2);
    a.type_into("account-confirm", "ada@example.com")?;
    serve(&mut a, &mut pa);
    sync(&mut a, &mut pa, &mut server);
    check(
        on_disk > 0
            && matches!(a.ed.library.account, Account::Out)
            && server.user.is_none()
            && server.projects.is_empty()
            && pa.session.is_none()
            && pa.calls.last().is_some_and(|c| c == "keep_session false")
            && files(&a) == on_disk
            && a.ed.projects.list().iter().all(|p| p.cloud.is_none()),
        format!("in the app, Delete account deletes the token and keeps the files ({:?})", pa.calls.last()),
    )
}

/// Line and center brushes, mirror on X, Y and Z and the axis lock, on an empty scene so
/// every count is exact. Drives the keys and the rail and flyout buttons through egui.
fn brushes(dir: &Path) -> Result<(), String> {
    let mut s = Shot::new(Scene::new(NEW_SIZE), "Untitled", 2.0)?;
    s.frames(3);
    let mid = [s.ed.width as f32 / 2.0, s.ed.height as f32 / 2.0];
    let key = |key| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    s.ed.ui.tool = Tool::Add;

    // L, then a drag that shows the line live and shrinks it again before the release.
    s.frames_with(2, vec![key(egui::Key::L)]);
    s.ed.pointer_moved(Some(mid));
    s.ed.button(Button::Left, true, false);
    s.ed.pointer_moved(Some([mid[0] + 240.0, mid[1] + 60.0]));
    let long = s.voxels();
    s.ed.pointer_moved(Some([mid[0] + 160.0, mid[1] + 40.0]));
    let span = s.ed.span();
    let n = s.voxels();
    s.ed.button(Button::Left, false, false);
    check(
        s.ed.ui.shape == Shape::Line && long > n && n > 3 && span == Some(("LINE", n.to_string())) && s.voxels() == n,
        format!("L line drag: shown live ({long} voxels, then {n} after moving back), {span:?}"),
    )?;
    s.ed.undo();
    check(s.voxels() == 0, "line: one undo step".into())?;

    // C: a circle from its centre; C again: a sphere, cut by the floor.
    s.frames_with(2, vec![key(egui::Key::C)]);
    s.stroke(mid, &[[40.0, 0.0], [90.0, 0.0]]);
    let r_circle = s.voxels();
    s.ed.undo();
    s.ed.pointer_moved(Some(mid));
    s.ed.button(Button::Left, true, false);
    s.ed.pointer_moved(Some([mid[0] + 90.0, mid[1]]));
    let r: i32 = s.ed.span().and_then(|(_, v)| v.parse().ok()).unwrap_or(0);
    s.ed.button(Button::Left, false, false);
    check(
        s.ed.ui.shape == Shape::Circle && r >= 2 && r_circle == round_cells(r, 2),
        format!("C circle drag: radius {r}, {r_circle} voxels on one layer"),
    )?;
    s.ed.undo();
    s.frames_with(2, vec![key(egui::Key::C)]);
    s.stroke(mid, &[[90.0, 0.0]]);
    let ball = s.voxels();
    check(
        s.ed.ui.shape == Shape::Sphere && ball == round_cells(r, 3),
        format!("C again: sphere drag of radius {r}, {ball} voxels above the floor"),
    )?;

    // Mirror through the rail button and the flyout's axis chips: one click adds 8 voxels.
    s.ed.ui.shape = Shape::Voxel;
    s.ui_click("mirror")?;
    s.ui_click("mirror-y")?;
    s.ui_click("mirror-z")?;
    let v = s.voxels();
    s.stroke([mid[0] - 220.0, mid[1] + 80.0], &[]);
    check(
        s.ed.ui.mirror_axes() == [true; 3] && s.voxels() == v + 8,
        format!("mirror X, Y and Z from the flyout: one click adds {} voxels", s.voxels() - v),
    )?;
    s.ui_click("mirror-x")?;
    s.ui_click("mirror-y")?;
    check(s.ed.ui.mirror_axes() == [false, false, true], "flyout chips toggle single axes".into())?;
    s.ui_click("mirror-z")?;
    check(!s.ed.ui.mirror && !s.ed.ui.hits.contains_key("mirror-x"), "the last axis off turns mirror off".into())?;

    // K locks X: a box drag on the ground builds a wall across x instead of a floor tile.
    s.frames_with(2, vec![key(egui::Key::K)]);
    s.frames(1);
    s.ed.ui.shape = Shape::Box;
    s.ed.undo();
    s.ed.undo();
    s.stroke([mid[0] + 40.0, mid[1] + 40.0], &[[-60.0, -60.0], [-120.0, -100.0]]);
    let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
    s.ed.scene.for_each_voxel(|p, _| {
        for a in 0..3 {
            (lo[a], hi[a]) = (lo[a].min(p[a]), hi[a].max(p[a]));
        }
    });
    let b = (lo, hi);
    s.ed.place_box();
    check(
        s.ed.ui.lock == Some(0) && s.ed.ui.hits.contains_key("lock-x") && lo[0] == hi[0] && hi[1] > lo[1],
        format!("K locks X: a box drag builds a wall across x ({b:?})"),
    )?;
    s.ed.undo();
    let k = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    s.frames_with(2, vec![k(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("lock axis z".into())]);
    s.frames_with(2, vec![k(egui::Key::Enter, egui::Modifiers::NONE)]);
    check(s.ed.ui.lock == Some(2), "Cmd-K 'Lock axis Z'".into())?;

    // A scene for the screenshot: a sphere, a mirrored line and the flyout open.
    s.ed.ui.lock = None;
    s.ed.ui.shape = Shape::Sphere;
    s.stroke(mid, &[[70.0, 0.0]]);
    s.ed.ui.shape = Shape::Line;
    s.ed.ui.mirror = true;
    s.ed.ui.mirror_on = [true, false, true];
    s.ed.ui.slot = 12;
    s.stroke([mid[0] - 300.0, mid[1] + 120.0], &[[200.0, -40.0]]);
    s.ed.ui.lock = Some(1);
    s.ed.pointer_moved(Some([mid[0] + 300.0, mid[1] + 100.0]));
    s.frames(4);
    s.save_png(&dir.join("app-2x-brushes.png"))
}

/// The voxel brush's size: V again opens the size flyout, its buttons, - and =, Cmd-K, a
/// cube added on the ground and one erased into a face, each one undo step.
fn brush_size(dir: &Path) -> Result<(), String> {
    let mut s = Shot::new(Scene::new(NEW_SIZE), "Untitled", 2.0)?;
    s.frames(3);
    let mid = [s.ed.width as f32 / 2.0, s.ed.height as f32 / 2.0];
    let k = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let none = egui::Modifiers::NONE;
    s.tool(Tool::Add, Shape::Box);
    s.frames_with(2, vec![k(egui::Key::V, none)]);
    let closed = !s.ed.ui.hits.contains_key("size-plus");
    s.frames_with(2, vec![k(egui::Key::V, none)]);
    check(
        s.ed.ui.shape == Shape::Voxel && closed && s.ed.ui.hits.contains_key("size-plus"),
        "V picks the voxel brush, V again opens its size flyout".into(),
    )?;
    s.ui_click("size-plus")?;
    s.ui_click("size-plus")?;
    check(s.ed.ui.size == 3, format!("the flyout's + steps the size to {}", s.ed.ui.size))?;
    s.frames_with(2, vec![k(egui::Key::Minus, none)]);
    let down = s.ed.ui.size;
    s.frames_with(2, vec![k(egui::Key::Equals, none)]);
    check(down == 2 && s.ed.ui.size == 3, format!("- and = step it ({down}, then {})", s.ed.ui.size))?;
    s.frames_with(2, vec![k(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("smaller brush".into())]);
    s.frames_with(2, vec![k(egui::Key::Enter, none)]);
    let cmdk = s.ed.ui.size;
    s.frames_with(2, vec![k(egui::Key::Equals, none)]);
    check(cmdk == 2 && s.ed.ui.size == 3, "Cmd-K 'Smaller brush'".into())?;

    // Size 3 on the ground: a 3x3x3 cube standing on it, one undo step.
    s.stroke(mid, &[]);
    let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
    s.ed.scene.for_each_voxel(|p, _| {
        for a in 0..3 {
            (lo[a], hi[a]) = (lo[a].min(p[a]), hi[a].max(p[a]));
        }
    });
    let cube = (0..3).all(|a| hi[a] - lo[a] == 2) && lo[1] == 0;
    check(s.voxels() == 27 && cube, format!("a size 3 click on the ground adds a 3x3x3 cube ({lo:?} to {hi:?})"))?;
    s.ed.undo();
    let undone = s.voxels();
    s.ed.redo();
    check(undone == 0 && s.voxels() == 27, "one undo step, and redo".into())?;

    // Size 2 erase into the cube's top face takes the 2x2x2 cells there that are filled.
    s.frames_with(2, vec![k(egui::Key::Minus, none)]);
    s.ed.ui.tool = Tool::Erase;
    // The middle of the top face of the cube's middle column: x and z reach one cell further
    // on the high side, so all 8 cells are inside the cube.
    let c = [lo[0] + 1, hi[1], lo[2] + 1];
    let at = project(&s.ed, [c[0] as f32 + 0.5, c[1] as f32 + 1.0, c[2] as f32 + 0.5]);
    s.ed.pointer_moved(Some(at));
    let aimed = s.ed.cursor().is_some_and(|t| t.voxel == c && t.normal == [0, 1, 0]);
    s.stroke(at, &[]);
    let gone = |x: i32, y: i32, z: i32| s.ed.scene.map.get(x, y, z) == 0;
    check(
        aimed && s.voxels() == 27 - 8 && gone(c[0] + 1, c[1] - 1, c[2] + 1) && !gone(c[0] - 1, c[1], c[2]),
        format!("a size 2 erase on the top face takes the 2x2x2 cells under it ({} left)", s.voxels()),
    )?;
    s.ed.undo();
    check(s.voxels() == 27, "erase: one undo step".into())?;

    // The screenshot: the cube with the flyout open at size 3.
    s.ed.ui.tool = Tool::Add;
    s.frames_with(2, vec![k(egui::Key::Equals, none)]);
    s.ed.pointer_moved(Some([mid[0] + 200.0, mid[1] + 60.0]));
    s.frames(4);
    s.save_png(&dir.join("app-2x-size.png"))?;

    // - back to 1 (- stops there), then Escape closes the flyout.
    s.ui_click("size-minus")?;
    s.ui_click("size-minus")?;
    s.frames_with(2, vec![k(egui::Key::Minus, none)]);
    let open = s.ed.ui.hits.contains_key("size-plus");
    s.frames_with(2, vec![k(egui::Key::Escape, none)]);
    check(
        s.ed.ui.size == 1 && open && !s.ed.ui.hits.contains_key("size-plus"),
        "- steps back to 1 and stops; Escape closes the flyout".into(),
    )
}

/// The bounds of every voxel, inclusive, and whether they fill that box exactly.
fn solid_box(s: &Shot) -> ([i32; 3], [i32; 3], bool) {
    let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
    s.ed.scene.for_each_voxel(|p, _| {
        for a in 0..3 {
            (lo[a], hi[a]) = (lo[a].min(p[a]), hi[a].max(p[a]));
        }
    });
    let cells: i64 = (0..3).map(|a| (hi[a] - lo[a] + 1).max(0) as i64).product();
    (lo, hi, s.voxels() > 0 && cells == s.voxels() as i64)
}

/// The box brush's height: a drag draws the base, then the pointer lifts it live until a
/// click, Enter or Cmd-K places it (one undo step with its base) or Escape drops it; erase
/// pushes a base down into a box.
fn box_height(dir: &Path) -> Result<(), String> {
    let mut s = Shot::new(Scene::new(NEW_SIZE), "Untitled", 2.0)?;
    s.frames(3);
    let mid = [s.ed.width as f32 / 2.0, s.ed.height as f32 / 2.0];
    let k = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let none = egui::Modifiers::NONE;
    s.tool(Tool::Add, Shape::Voxel);
    s.frames_with(2, vec![k(egui::Key::B, none)]);
    let end = [mid[0] + 160.0, mid[1] + 40.0];
    s.stroke(mid, &[[80.0, 20.0], [160.0, 40.0]]);
    s.frames(1);
    let (lo, hi, solid) = solid_box(&s);
    let base = s.voxels();
    check(
        s.ed.ui.shape == Shape::Box && s.ed.ui.lifting && solid && lo[1] == 0 && hi[1] == 0 && base > 4,
        format!("B: a drag draws the base and lets go into its height ({base} voxels, {lo:?} to {hi:?})"),
    )?;
    s.ed.pointer_moved(Some([end[0], end[1] - 160.0]));
    s.frames(1);
    let (lo2, hi2, solid) = solid_box(&s);
    let high = hi2[1] + 1;
    let span = s.ed.span().map(|(_, v)| v).unwrap_or_default();
    check(
        solid
            && lo2 == lo
            && high > 1
            && s.voxels() == base * high as u64
            && span.split('×').nth(1) == Some(&*high.to_string()),
        format!("moving up lifts it live: {high} layers, {} voxels, BOX {span}", s.voxels()),
    )?;
    s.save_png(&dir.join("app-2x-box.png"))?;
    s.ed.pointer_moved(Some(end));
    check(s.voxels() == base, format!("back down to where it let go: one layer ({})", s.voxels()))?;
    s.ed.pointer_moved(Some([end[0], end[1] - 160.0]));
    s.stroke([end[0], end[1] - 160.0], &[]);
    let placed = s.voxels();
    check(!s.ed.lifting() && placed == base * high as u64, format!("a click places it ({placed} voxels)"))?;
    s.ed.undo();
    let undone = s.voxels();
    s.ed.redo();
    check(undone == 0 && s.voxels() == placed, "base and height are one undo step, and redo".into())?;

    // Escape drops a box, base and all; Enter and Cmd-K 'Place box' place one.
    let beside = [mid[0] - 300.0, mid[1] + 160.0];
    s.stroke(beside, &[[60.0, 20.0]]);
    s.ed.pointer_moved(Some([beside[0] + 60.0, beside[1] - 100.0]));
    s.frames(1);
    let lifted = s.voxels() > placed;
    s.frames_with(2, vec![k(egui::Key::Escape, none)]);
    s.ed.undo();
    check(
        lifted && !s.ed.lifting() && s.voxels() == 0,
        format!("Escape drops a lifted box, leaving no undo step ({} after one undo)", s.voxels()),
    )?;
    s.ed.redo();
    s.stroke(beside, &[[60.0, 20.0]]);
    s.ed.pointer_moved(Some([beside[0] + 60.0, beside[1] - 100.0]));
    s.frames_with(2, vec![k(egui::Key::Enter, none)]);
    let entered = s.voxels();
    s.ed.undo();
    check(
        entered > placed && s.voxels() == placed && !s.ed.lifting(),
        format!("Enter places it, one undo step ({entered} voxels)"),
    )?;
    s.stroke(beside, &[[60.0, 20.0]]);
    s.frames_with(2, vec![k(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("place box".into())]);
    s.frames_with(2, vec![k(egui::Key::Enter, none)]);
    let flat = s.voxels() - placed;
    s.ed.undo();
    check(
        !s.ed.lifting() && flat > 0 && s.voxels() == placed,
        format!("Cmd-K 'Place box' places it one layer high ({flat} voxels)"),
    )?;

    // Erase: a base on the placed box's top, pushed down to the ground, clears that column.
    s.ed.ui.tool = Tool::Erase;
    let (lo, hi, _) = solid_box(&s);
    let a = [lo[0] + 1, hi[1], lo[2]];
    let b = [lo[0] + 2, hi[1], lo[2] + 1];
    let at = |c: [i32; 3]| [c[0] as f32 + 0.5, c[1] as f32 + 1.0, c[2] as f32 + 0.5];
    // The far corner is aimed at its cell's middle, where the drag plane crosses it.
    let pa = project(&s.ed, at(a));
    let pb = project(&s.ed, [b[0] as f32 + 0.5, b[1] as f32 + 0.5, b[2] as f32 + 0.5]);
    s.stroke(pa, &[[pb[0] - pa[0], pb[1] - pa[1]]]);
    let top_only = placed - s.voxels();
    let floor = project(&s.ed, [b[0] as f32 + 0.5, 0.2, b[2] as f32 + 0.5]);
    s.ed.pointer_moved(Some(floor));
    s.stroke(floor, &[]);
    let gone = placed - s.voxels();
    let hole = (0..=hi[1]).all(|y| s.ed.scene.map.get(a[0], y, a[2]) == 0 && s.ed.scene.map.get(b[0], y, b[2]) == 0);
    check(
        top_only == 4 && gone == 4 * (hi[1] + 1) as u64 && hole,
        format!("erase: a 2x2 base on top ({top_only}), pushed down, clears the {gone} cells under it"),
    )?;
    s.ed.undo();
    check(s.voxels() == placed, "erase: one undo step".into())
}

/// Where a point in map space lands on screen, in pixels.
fn project(ed: &Editor, p: [f32; 3]) -> [f32; 2] {
    let (w, h) = (ed.width as f32, ed.height as f32);
    let c = ed.cam.view_proj(w / h) * glam::Vec4::new(p[0], p[1], p[2], 1.0);
    [(c.x / c.w + 1.0) * 0.5 * w, (1.0 - c.y / c.w) * 0.5 * h]
}

/// Whether the scene's voxels stand on screen under the top bar and clear of the tour card and
/// the panels around it (the dock, gesture hints, scene tree, render corner and camera bar),
/// and their screen box in pixels.
fn scene_clear_of_tour(ed: &Editor) -> (bool, [f32; 4]) {
    let b @ [x0, y0, x1, y1] = ed.scene_on_screen();
    let p = ed.ppp;
    let scene = egui::Rect::from_min_max(egui::pos2(x0, y0), egui::pos2(x1, y1)) / p;
    let panels = ["tour", "dock", "dock-brushes", "dock-more", "gestures", "stats", "hint", "tree", "render", "nav"];
    let clear = !panels.iter().filter_map(|n| ed.ui.hits.get(*n)).any(|r| r.intersects(scene));
    (clear && x0 >= 0.0 && y0 >= 60.0 * p && x1 <= ed.width as f32 && y1 <= ed.height as f32, b)
}

/// Whether the scene's voxels stand in the middle of the view, as `frame_scene` leaves them.
fn scene_framed(ed: &Editor) -> (bool, [f32; 2]) {
    let [x0, y0, x1, y1] = ed.scene_on_screen();
    let (w, h) = (ed.width as f32, ed.height as f32);
    let c = [(x0 + x1) / 2.0, (y0 + y1) / 2.0];
    ((c[0] - w / 2.0).abs() < w * 0.05 && (c[1] - h / 2.0).abs() < h * 0.05, c)
}

/// Selection and transform on an empty scene with two blocks, so every count is exact: S,
/// colour click with Shift and Alt, Escape, box select, a live move drag, the flyout's
/// rotate, flip and loop, copy and paste at the pointer, fill, delete, Cmd-A, arrows, cut,
/// and a whole-model flip, all through the pointer path, keys and egui clicks.
fn selection(dir: &Path) -> Result<(), String> {
    let mut s = Shot::new(Scene::new(NEW_SIZE), "Untitled", 2.0)?;
    // Block A: 4 x 2 x 3 of slot 12 with one marker voxel of slot 13 in a top corner, so
    // flips and loops show. Block B: 2 x 2 x 2 of slot 40, 12 cells along +x.
    let mut cells = Vec::new();
    for (x, y, z) in (50..54).flat_map(|x| (0..2).flat_map(move |y| (60..63).map(move |z| (x, y, z)))) {
        cells.push(([x, y, z], if [x, y, z] == [50, 1, 60] { 13 } else { 12 }));
    }
    for (x, y, z) in (66..68).flat_map(|x| (0..2).flat_map(move |y| (60..62).map(move |z| (x, y, z)))) {
        cells.push(([x, y, z], 40));
    }
    s.ed.scene.edit(cells);
    s.ed.frame_scene();
    s.frames(3);
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let none = egui::Modifiers::NONE;
    let count = |s: &Shot| s.ed.scene.selected_count();
    let bounds = |s: &Shot| s.ed.scene.selection_bounds().map(|(lo, hi)| (lo, [0, 1, 2].map(|a| hi[a] - lo[a] + 1)));

    s.frames_with(2, vec![key(egui::Key::S, none)]);
    check(
        s.ed.ui.tool == Tool::Select && s.ed.ui.hits.contains_key("rotate-y"),
        "S: select tool, selection flyout shown".into(),
    )?;
    let a_top = project(&s.ed, [51.5, 1.99, 61.5]);
    let b_top = project(&s.ed, [66.5, 1.99, 60.5]);
    s.stroke(a_top, &[]);
    let n_a = count(&s);
    s.hold(egui::Modifiers::SHIFT);
    s.stroke(b_top, &[]);
    let n_ab = count(&s);
    s.hold(egui::Modifiers::ALT);
    s.stroke(b_top, &[]);
    let n_alt = count(&s);
    s.hold(none);
    check(
        n_a == 23 && n_ab == 31 && n_alt == 23,
        format!("click selects a colour ({n_a}), Shift adds ({n_ab}), Alt subtracts ({n_alt})"),
    )?;
    s.frames_with(2, vec![key(egui::Key::Escape, none)]);
    check(count(&s) == 0, "Escape deselects".into())?;

    // Box select around block A only.
    let corners = [
        project(&s.ed, [49.0, 2.5, 59.0]),
        project(&s.ed, [55.0, 2.5, 59.0]),
        project(&s.ed, [49.0, -0.5, 64.0]),
        project(&s.ed, [55.0, -0.5, 64.0]),
    ];
    let x0 = corners.iter().map(|c| c[0]).fold(f32::MAX, f32::min);
    let x1 = corners.iter().map(|c| c[0]).fold(f32::MIN, f32::max);
    let y0 = corners.iter().map(|c| c[1]).fold(f32::MAX, f32::min);
    let y1 = corners.iter().map(|c| c[1]).fold(f32::MIN, f32::max);
    s.ed.pointer_moved(Some([x0, y0]));
    s.ed.button(Button::Left, true, false);
    s.ed.pointer_moved(Some([(x0 + x1) / 2.0, (y0 + y1) / 2.0]));
    s.ed.pointer_moved(Some([x1, y1]));
    s.frames(1);
    let shown = s.ed.ui.marquee.is_some();
    s.ed.button(Button::Left, false, false);
    check(shown && count(&s) == 24, format!("box select: the box shows while dragging, {} selected", count(&s)))?;

    // Drag the selection 3 cells along +x on its top layer: live, then one undo step.
    let v = s.voxels();
    s.ed.pointer_moved(Some(a_top));
    s.ed.button(Button::Left, true, false);
    s.ed.pointer_moved(Some(project(&s.ed, [53.5, 1.5, 61.5])));
    s.ed.pointer_moved(Some(project(&s.ed, [54.5, 1.5, 61.5])));
    let live = (s.ed.span(), s.ed.scene.map.get(56, 0, 60));
    s.ed.button(Button::Left, false, false);
    let moved = bounds(&s);
    check(
        live == (Some(("MOVE", "3,0,0".into())), 12) && s.voxels() == v && moved == Some(([53, 0, 60], [4, 2, 3])),
        format!("move drag: live {live:?}, selection now at {moved:?}"),
    )?;
    s.ed.undo();
    check(bounds(&s) == Some(([50, 0, 60], [4, 2, 3])), "move: one undo step, selection back".into())?;

    // The flyout: rotate Y turns 4 x 2 x 3 to 3 x 2 x 4 and takes the marker from
    // (50, 1, 60) to (50, 1, 63); flip X takes it to (52, 1, 63), loop Z wraps it to (52, 1, 60).
    let marker = |s: &Shot, p: [i32; 3]| s.ed.scene.map.get(p[0], p[1], p[2]) == 13;
    s.ui_click("rotate-y")?;
    let r = bounds(&s);
    let turned = marker(&s, [50, 1, 63]);
    s.ui_click("flip-x")?;
    let flipped = marker(&s, [52, 1, 63]);
    s.ui_click("loop-z")?;
    let looped = marker(&s, [52, 1, 60]);
    check(
        r.map(|b| b.1) == Some([3, 2, 4]) && bounds(&s) == r && turned && flipped && looped && s.voxels() == v,
        format!("flyout rotate Y {r:?}, flip X and loop Z move the marker: {turned} {flipped} {looped}"),
    )?;
    for _ in 0..3 {
        s.ed.undo();
    }

    // Copy (the native clipboard event), then Cmd-V with the pointer over empty ground.
    s.frames_with(2, vec![egui::Event::Copy]);
    let ground = project(&s.ed, [52.5, 0.0, 75.5]);
    s.ed.pointer_moved(Some(ground));
    s.frames_with(2, vec![key(egui::Key::V, egui::Modifiers::COMMAND)]);
    let pasted = bounds(&s);
    check(
        s.voxels() == v + 24 && count(&s) == 24 && pasted.is_some_and(|b| b.0[2] >= 70 && b.0[1] == 0),
        format!("copy, then Cmd-V pastes at the pointer: {pasted:?}"),
    )?;
    s.ed.ui.slot = 5;
    s.ui_click("fill")?;
    check(s.ed.scene.map.counts[5] == 24, "fill paints the selection with the current colour".into())?;
    s.frames_with(2, vec![key(egui::Key::Backspace, none)]);
    check(s.voxels() == v && count(&s) == 0, "Backspace deletes the selection".into())?;

    // The pattern brush (T, the rail's stamp button, Cmd-K): the copy of block A as a stamp.
    // A press on the ground shows it standing there, a drag moves it, the release leaves it
    // (a drag is read on the middle of the pressed layer, half a cell above the ground)
    // as one undo step; with erase, a press on its top takes exactly it away again.
    s.frames_with(2, vec![key(egui::Key::A, none)]);
    s.frames_with(2, vec![key(egui::Key::T, none)]);
    let by_key = s.ed.ui.shape == Shape::Pattern;
    s.ed.ui.shape = Shape::Voxel;
    s.frames(2);
    s.ui_click("pattern")?;
    let by_rail = s.ed.ui.shape == Shape::Pattern;
    s.ed.ui.shape = Shape::Voxel;
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("pattern brush".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, none)]);
    check(
        by_key && by_rail && (s.ed.ui.tool, s.ed.ui.shape) == (Tool::Add, Shape::Pattern),
        format!("T, the rail's stamp button and Cmd-K Pattern brush choose the pattern brush ({by_key} {by_rail})"),
    )?;
    let get = |s: &Shot, p: [i32; 3]| s.ed.scene.map.get(p[0], p[1], p[2]);
    let position = s.ed.scene.history().position();
    s.ed.pointer_moved(Some(project(&s.ed, [59.5, 0.0, 61.5])));
    s.ed.button(Button::Left, true, false);
    let pressed = (s.ed.span(), s.voxels(), get(&s, [57, 1, 60]));
    s.ed.pointer_moved(Some(project(&s.ed, [60.5, 0.5, 61.5])));
    s.ed.pointer_moved(Some(project(&s.ed, [61.5, 0.5, 61.5])));
    s.frames(2);
    s.save_png(&dir.join("pattern-brush.png"))?;
    let moved = (s.voxels(), get(&s, [57, 1, 60]), get(&s, [59, 1, 60]), get(&s, [62, 0, 62]));
    s.ed.button(Button::Left, false, false);
    let placed = s.ed.scene.history().position() != position && count(&s) == 0;
    check(
        pressed == (Some(("PATTERN", "4×2×3".into())), v + 24, 13) && moved == (v + 24, 0, 13, 12) && placed,
        format!("pattern brush: a press shows the stamp {pressed:?}, a drag moves it {moved:?}, the release places it"),
    )?;
    s.frames_with(2, vec![key(egui::Key::E, none)]);
    s.stroke(project(&s.ed, [61.5, 1.99, 61.5]), &[]);
    let carved = s.voxels();
    s.ed.undo();
    let back = s.voxels();
    s.ed.undo();
    check(
        carved == v && back == v + 24 && s.voxels() == v,
        format!("pattern brush with erase takes the stamp's shape away ({carved}); each is one undo step ({back})"),
    )?;
    // With nothing copied, a press changes nothing and says what the brush needs.
    let clip = s.ed.scene.clipboard.take();
    s.frames_with(2, vec![key(egui::Key::A, none)]);
    s.stroke(project(&s.ed, [52.5, 0.0, 72.5]), &[]);
    s.frames(2);
    check(
        s.voxels() == v
            && s.ed.ui.toast_text() == Some("Copy a selection first: the pattern brush stamps it")
            && s.ed.scene.history().position() == position,
        format!("pattern brush with nothing copied changes nothing and says so ({:?})", s.ed.ui.toast_text()),
    )?;
    s.save_png(&dir.join("pattern-brush-empty.png"))?;
    s.ed.scene.clipboard = clip;
    s.tool(Tool::Select, Shape::Voxel);
    s.frames(2);

    s.frames_with(2, vec![key(egui::Key::A, egui::Modifiers::COMMAND)]);
    let all = count(&s);
    s.ui_click("deselect")?;
    check(all == 32 && count(&s) == 0, format!("Cmd-A selects all ({all}); the flyout's x deselects"))?;

    // Invert: nothing selected inverts to every voxel, a colour's voxels to the rest, and
    // the flyout's All selects every voxel again. None of it is an undo step.
    let saved = s.ed.scene.to_vox()?;
    s.ui_click("invert")?;
    let whole = count(&s);
    s.frames_with(2, vec![key(egui::Key::I, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT)]);
    check(
        whole == 32 && count(&s) == 0,
        format!("the flyout's Invert selects every voxel ({whole}), Cmd-Shift-I none"),
    )?;
    s.stroke(a_top, &[]);
    let color = count(&s);
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("invert selection".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, none)]);
    let rest = count(&s);
    s.ui_click("select-all")?;
    check(
        color > 0 && rest == 32 - color && count(&s) == 32 && s.ed.scene.to_vox()? == saved,
        format!(
            "Cmd-K Invert selection turns one colour's {color} voxels into the other {rest}; All selects 32; no edit"
        ),
    )?;
    s.ui_click("deselect")?;

    // Region select: the flyout's Face takes block A's top layer of its colour (12 cells,
    // less the marker), Cmd-K Click selects volume all of block A and not B (24), Shift adds
    // B's volume, and Color goes back to the colour (23). None of it is an edit.
    s.ui_click("click-face")?;
    s.stroke(a_top, &[]);
    let face = (s.ed.ui.region, count(&s), bounds(&s));
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("click selects volume".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, none)]);
    s.stroke(a_top, &[]);
    let volume = (s.ed.ui.region, count(&s));
    s.hold(egui::Modifiers::SHIFT);
    s.stroke(b_top, &[]);
    s.hold(none);
    let both = count(&s);
    s.ui_click("click-color")?;
    s.stroke(a_top, &[]);
    check(
        face == (Region::Face, 11, Some(([50, 1, 60], [4, 1, 3])))
            && volume == (Region::Volume, 24)
            && both == 32
            && count(&s) == 23
            && s.ed.scene.to_vox()? == saved,
        format!(
            "a click selects the face {face:?}, Cmd-K the volume {volume:?}, Shift adds ({both}), Color the colour ({}); no edit",
            count(&s)
        ),
    )?;
    s.ui_click("deselect")?;

    // The region option: with block B selected and "Brush inside only" on, erase and paint
    // change B's voxels and leave block A alone, add still builds anywhere, and with the
    // option off (Cmd-K) or nothing selected the brushes reach every voxel again.
    s.stroke(b_top, &[]);
    let had = (count(&s), s.voxels());
    s.ui_click("brush-inside")?;
    let said = s.ed.ui.toast_text().unwrap_or_default().to_string();
    s.save_png(&dir.join("selection-brush-inside.png"))?;
    s.tool(Tool::Erase, Shape::Voxel);
    s.stroke(a_top, &[]);
    let outside = s.voxels();
    s.stroke(b_top, &[]);
    let inside = (count(&s), s.voxels());
    s.tool(Tool::Paint, Shape::Voxel);
    s.stroke(a_top, &[]);
    let painted = s.ed.scene.map.get(51, 1, 61);
    s.tool(Tool::Add, Shape::Voxel);
    s.stroke(a_top, &[]);
    let added = s.voxels();
    check(
        had == (8, 32)
            && s.ed.ui.inside
            && said == "Erase and paint stay inside the selection (8 voxels)"
            && outside == 32
            && inside == (7, 31)
            && painted == 12
            && added == 32,
        format!(
            "Brush inside only ({said:?}): erase outside the selection changes nothing ({outside}), inside it takes a voxel {inside:?}, paint outside keeps slot {painted}, add still builds ({added})"
        ),
    )?;
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("brush only inside".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, none)]);
    let said = s.ed.ui.toast_text().unwrap_or_default().to_string();
    s.tool(Tool::Erase, Shape::Voxel);
    s.stroke(a_top, &[]);
    let off = (s.ed.ui.inside, s.voxels());
    s.ui_click("brush-inside")?;
    s.ui_click("deselect")?;
    s.stroke(a_top, &[]);
    let none_selected = (s.ed.ui.inside, s.voxels());
    check(
        said == "Erase and paint reach every voxel" && off == (false, 31) && none_selected == (true, 30),
        format!(
            "Cmd-K turns it off ({said:?}) and erase reaches block A {off:?}; on again with nothing selected it reaches every voxel {none_selected:?}"
        ),
    )?;
    // Back to the scene and the tool the next steps start from.
    s.tool(Tool::Select, Shape::Voxel);
    s.frames(2);
    s.ui_click("brush-inside")?;
    for _ in 0..4 {
        s.frames_with(2, vec![key(egui::Key::Z, egui::Modifiers::COMMAND)]);
    }
    s.frames_with(2, vec![key(egui::Key::Escape, none)]);
    check(
        !s.ed.ui.inside && s.voxels() == 32 && count(&s) == 0 && s.ed.scene.to_vox()? == saved,
        format!("four undos give back the 32 voxels ({}), nothing selected ({})", s.voxels(), count(&s)),
    )?;

    s.stroke(a_top, &[]);
    let before = bounds(&s);
    s.frames_with(2, vec![key(egui::Key::ArrowRight, none)]);
    let after = bounds(&s);
    let step = before.zip(after).map(|(b, a)| [0, 1, 2].map(|k| a.0[k] - b.0[k]));
    check(
        step.is_some_and(|d| d.iter().map(|c| c.abs()).sum::<i32>() == 1 && d[1] == 0),
        format!("arrow nudges the selection one cell along the ground ({step:?})"),
    )?;
    s.frames_with(2, vec![key(egui::Key::ArrowUp, egui::Modifiers::SHIFT)]);
    let up = bounds(&s).map(|b| b.0[1]);
    check(up == Some(1), "Shift-Up lifts it one cell".into())?;
    s.ed.undo();
    s.ed.undo();

    s.ui_click("cut")?;
    let cut = s.voxels();
    s.frames_with(2, vec![key(egui::Key::Z, egui::Modifiers::COMMAND)]);
    check(cut == v - 23 && s.voxels() == v && count(&s) == 23, "cut, and Cmd-Z puts it back selected".into())?;

    // Nothing selected: the flyout transforms the whole model.
    s.frames_with(2, vec![key(egui::Key::Escape, none)]);
    let mut before = Vec::new();
    s.ed.scene.for_each_voxel(|p, c| before.push((p, c)));
    s.ui_click("flip-x")?;
    let a_now = s.ed.scene.map.get(66, 0, 60);
    check(count(&s) == 0 && s.voxels() == v && a_now == 12, "whole-model flip X: block A lands where B was".into())?;
    s.ed.undo();
    let mut back = Vec::new();
    s.ed.scene.for_each_voxel(|p, c| back.push((p, c)));
    check(back == before, "undo restores the whole model".into())?;

    // The screenshot: block A selected, a box being drawn over B.
    s.stroke(a_top, &[]);
    let (b0, b1) = (project(&s.ed, [64.0, 3.0, 58.0]), project(&s.ed, [70.0, -0.5, 64.0]));
    s.ed.ui.slot = 40;
    s.hold(egui::Modifiers::SHIFT);
    s.ed.pointer_moved(Some(b0));
    s.ed.button(Button::Left, true, false);
    s.ed.pointer_moved(Some(b1));
    s.frames(4);
    s.save_png(&dir.join("app-2x-select.png"))?;
    s.ed.button(Button::Left, false, false);
    s.hold(none);
    Ok(())
}

/// Model tools on an empty scene with one 5^3 cube, so every count is exact: the selection
/// flyout's hollow and fill (whole model), Cmd-K 'Fill inside', crop to content (flyout and
/// Cmd-K) and resize through the Bounds panel's fields, one undo step each. Writes
/// `app-2x-bounds.png` with the Bounds panel open.
fn model_tools(dir: &Path) -> Result<(), String> {
    let mut s = Shot::new(Scene::new(NEW_SIZE), "Untitled", 2.0)?;
    let mut cells = Vec::new();
    for (x, y, z) in (60..65).flat_map(|x| (0..5).flat_map(move |y| (60..65).map(move |z| (x, y, z)))) {
        cells.push(([x, y, z], 12));
    }
    s.ed.scene.edit(cells);
    s.ed.frame_scene();
    s.frames(3);
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    s.frames_with(2, vec![key(egui::Key::S, egui::Modifiers::NONE)]);
    s.ui_click("hollow")?;
    let hollowed = (s.voxels(), s.ed.scene.map.get(62, 2, 62));
    check(hollowed == (98, 0), format!("flyout hollow: the 3^3 core goes ({hollowed:?})"))?;
    s.frames_with(2, vec![key(egui::Key::Z, egui::Modifiers::COMMAND)]);
    check(s.voxels() == 125, "hollow is one undo step".into())?;
    s.ui_click("hollow")?;
    s.ed.ui.slot = 7;
    s.ui_click("fill-in")?;
    check(
        s.voxels() == 125 && s.ed.scene.map.counts[7] == 27,
        format!("flyout fill: the enclosed core fills with the current colour ({})", s.ed.scene.map.counts[7]),
    )?;
    s.ed.undo();
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("fill inside".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    let filled = s.ed.scene.map.counts[7];
    s.ed.undo();
    s.ed.undo();
    check(
        filled == 27 && s.voxels() == 125 && s.ed.scene.map.counts[12] == 125,
        "Cmd-K 'Fill inside'; undo back to the solid cube".into(),
    )?;

    // Crop: the bounds fit the cube, the cube stays where it is in the world, and the view
    // does not jump (the voxel under the middle of the view is the same world cell).
    let mid = [s.ed.width as f32 / 2.0, s.ed.height as f32 / 2.0];
    let under = |s: &mut Shot| {
        s.ed.pointer_moved(Some(mid));
        s.ed.cursor().filter(|t| !t.ground).map(|t| s.ed.scene.to_world(t.voxel))
    };
    let (before, world) = (under(&mut s), s.ed.scene.to_world([60, 0, 60]));
    s.ui_click("crop")?;
    let b = s.ed.scene.bounds();
    check(
        b.size == [5, 5, 5] && b.lo == world && s.voxels() == 125,
        format!("flyout crop: the bounds fit the cube ({:?} at {:?})", b.size, b.lo),
    )?;
    check(before.is_some() && under(&mut s) == before, format!("the view holds still across the crop ({before:?})"))?;
    s.frames_with(2, vec![key(egui::Key::Z, egui::Modifiers::COMMAND)]);
    let b = s.ed.scene.bounds();
    check(b.size == [128, 128, 128] && s.voxels() == 125 && under(&mut s) == before, "crop is one undo step".into())?;
    // Resize through the Bounds panel: 3 wide keeps the middle three columns of the cube.
    s.ui_click("resize")?;
    check(
        s.ed.ui.bounds_panel.is_some() && s.ed.ui.hits.contains_key("bounds-x"),
        "Resize… opens the Bounds panel".into(),
    )?;
    s.type_into("bounds-x", "3")?;
    let b = s.ed.scene.bounds();
    check(
        b.size == [3, 128, 128] && s.voxels() == 75,
        format!("the X field resizes to 3, erasing what falls outside ({:?}, {} voxels)", b.size, s.voxels()),
    )?;
    s.frames(2);
    s.save_png(&dir.join("app-2x-bounds.png"))?;
    s.frames_with(2, vec![key(egui::Key::Z, egui::Modifiers::COMMAND)]);
    check(s.ed.scene.bounds().size == [128; 3] && s.voxels() == 125, "resize is one undo step".into())?;
    s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
    check(s.ed.ui.bounds_panel.is_none(), "Escape closes the Bounds panel".into())?;
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("crop to content".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    let cropped = s.ed.scene.bounds().size;
    s.ed.undo();
    s.frames(1);
    check(
        cropped == [5, 5, 5] && s.ed.scene.bounds().size == [128; 3] && s.voxels() == 125,
        "Cmd-K 'Crop to content' and its undo".into(),
    )?;
    Ok(())
}

/// The world: a file of several objects opens in world mode, where voxels cannot be edited;
/// Tab edits an object's model and goes back, Cmd-K does the same, and undo goes back into
/// the model it edits.
fn world(dir: &Path) -> Result<(), String> {
    use vxr_core::history::At;
    use vxr_core::select::Transform;
    let bytes = vxr_vox::fixtures::all()
        .into_iter()
        .find(|f| f.name == "22-world")
        .ok_or("no 22-world fixture")?
        .builder
        .build()
        .write();
    let mut s = Shot::new(Scene::from_vox(&bytes)?, "22-world.vox", 2.0)?;
    s.frames(3);
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let tab = |s: &mut Shot| s.frames_with(2, vec![key(egui::Key::Tab, egui::Modifiers::NONE)]);
    let world = s.ed.scene.world().ok_or("no world")?;
    let (objects, shown) = (world.objects(), world.world_voxels(true).len() as u64);
    check(
        s.ed.scene.at() == At::World && s.voxels() == shown,
        format!("a file of {} objects opens in world mode, showing {shown} voxels", objects.len()),
    )?;
    s.tool(Tool::Add, Shape::Voxel);
    let mid = [s.ed.width as f32 / 2.0, s.ed.height as f32 / 2.0];
    let p = s.top_face_pixel(mid)?;
    s.stroke(p, &[]);
    check(s.voxels() == shown && !s.ed.scene.history().can_undo(), "a click in world mode edits no voxel".into())?;
    s.frames(1);
    let picked = s.ed.scene.picked();
    check(
        picked.is_some() && s.ed.scene.selected_count() > 0 && s.ed.ui.picked.is_some(),
        format!("the click picks {} and shows it selected", s.ed.ui.picked.clone().unwrap_or_default()),
    )?;
    s.frames(2);
    s.save_png(&dir.join("app-2x-world.png"))?;

    tab(&mut s);
    let first = picked.ok_or("nothing picked")?;
    let w = s.ed.scene.world().ok_or("no world")?;
    let m = w.model_of(first).ok_or("not an object")?;
    let model = w.models[m].voxels;
    // A linked copy's edit shows on every shown copy of its model.
    let copies = w.objects().into_iter().filter(|&i| w.model_of(i) == Some(m) && w.shown(i)).count() as u64;
    check(
        s.ed.scene.at() == At::Object(first) && s.voxels() == model,
        format!("Tab edits the picked object's model ({model} voxels)"),
    )?;
    s.ed.frame_scene();
    s.frames(2);
    // The slab is one voxel tall and its bounds are its model's size, so erase rather than add.
    s.tool(Tool::Erase, Shape::Voxel);
    let p = s.top_face_pixel(mid)?;
    s.stroke(p, &[]);
    check(s.voxels() == model - 1, "an erase in model mode".into())?;
    tab(&mut s);
    check(
        s.ed.scene.at() == At::World && s.voxels() == shown - copies,
        format!("Tab shows the world with the edit ({} voxels, {:?})", s.voxels(), s.ed.scene.at()),
    )?;
    tab(&mut s);
    check(s.ed.scene.at() == At::Object(first), "Tab goes back to the model last edited".into())?;
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("world mode".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    check(s.ed.scene.at() == At::World, "Cmd-K 'World mode / edit model'".into())?;
    s.frames_with(2, vec![key(egui::Key::Z, egui::Modifiers::COMMAND)]);
    check(
        s.ed.scene.at() == At::Object(first) && s.voxels() == model && s.ed.scene.to_vox()? == bytes,
        "undo goes back into the model and the save is byte-identical again".into(),
    )?;

    // World mode: pick, drag, nudge, duplicate, linked copy, delete, all through the
    // pointer path and keys.
    tab(&mut s);
    check(
        s.ed.scene.at() == At::World && s.ed.scene.picked() == Some(first),
        "leaving a model picks it in the world".into(),
    )?;
    s.frames(2);
    let p = s.top_face_pixel(mid)?;
    s.stroke(p, &[]);
    let o = s.ed.scene.picked().ok_or("the click picked nothing")?;
    let place = |s: &Shot, i| s.ed.scene.world().and_then(|w| w.placement(i)).ok_or("no placement");
    let before = place(&s, o)?;
    s.stroke(p, &[[20.0, 0.0], [40.0, 4.0], [70.0, 10.0]]);
    let after = place(&s, o)?;
    check(
        after.1 == before.1 && after.0[1] == before.0[1] && after.0 != before.0 && s.ed.scene.picked() == Some(o),
        format!("a drag moves the object on its top face's plane ({:?} to {:?})", before.0, after.0),
    )?;
    s.frames_with(2, vec![key(egui::Key::Z, egui::Modifiers::COMMAND)]);
    let undone = place(&s, o)? == before;
    s.frames_with(2, vec![key(egui::Key::Z, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT)]);
    check(undone && place(&s, o)? == after, "the drag is one undo step, and redo puts it back".into())?;
    s.frames_with(2, vec![key(egui::Key::ArrowRight, egui::Modifiers::NONE)]);
    let n = place(&s, o)?;
    let d: i32 = (0..3).map(|a| (n.0[a] - after.0[a]).abs()).sum();
    check(d == 1 && n.0[1] == after.0[1], "an arrow nudges the picked object one cell along the ground".into())?;
    s.frames_with(2, vec![key(egui::Key::ArrowUp, egui::Modifiers::SHIFT)]);
    check(place(&s, o)?.0[1] == n.0[1] + 1, "Shift-Up raises it one cell".into())?;
    // Rotate and flip the picked object from Cmd-K: the core's turn, shown and said.
    let run = |s: &mut Shot, command: &str| {
        s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
        s.frames_with(1, vec![egui::Event::Text(command.into())]);
        s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    };
    let name = vxr_app::editor::node_name(s.ed.scene.world().ok_or("no world")?, o);
    for (command, t, says) in [
        ("rotate y", Transform::Rotate(1), format!("Rotated {name} about Y")),
        ("flip x", Transform::Flip(0), format!("Flipped {name} on X")),
    ] {
        let mut want = s.ed.scene.world().ok_or("no world")?.clone();
        let (was, cells, turn) = (place(&s, o)?, s.voxels(), want.tree.nodes[o].local.r);
        want.transform(o, t);
        run(&mut s, command);
        let w = s.ed.scene.world().ok_or("no world")?;
        let now = place(&s, o)?;
        let fits = match t {
            Transform::Rotate(_) => now.1 == [was.1[2], was.1[1], was.1[0]],
            _ => now == was,
        };
        check(
            w.tree == want.tree
                && w.tree.nodes[o].local.r != turn
                && fits
                && s.voxels() == cells
                && s.ed.scene.picked() == Some(o)
                && s.ed.ui.toast_text() == Some(says.as_str()),
            format!(
                "Cmd-K '{command}' turns the picked object in place, {:?} to {:?} ({:?})",
                was.1,
                now.1,
                s.ed.ui.toast_text()
            ),
        )?;
        s.frames_with(2, vec![key(egui::Key::Z, egui::Modifiers::COMMAND)]);
        let undone = place(&s, o)? == was && s.ed.scene.world().is_some_and(|w| w.tree != want.tree);
        s.frames_with(2, vec![key(egui::Key::Z, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT)]);
        check(
            undone && s.ed.scene.world().is_some_and(|w| w.tree == want.tree),
            format!("'{command}' is one undo step, and redo puts it back"),
        )?;
    }
    s.frames(2);
    s.save_png(&dir.join("app-2x-world-turned.png"))?;
    let counts = |s: &Shot| s.ed.scene.world().map_or((0, 0), |w| (w.objects().len(), w.models.len()));
    let (n0, m0) = counts(&s);
    s.frames_with(2, vec![key(egui::Key::D, egui::Modifiers::COMMAND)]);
    let dup = s.ed.scene.picked().ok_or("no pick after duplicate")?;
    let (pd, po) = (place(&s, dup)?, place(&s, o)?);
    check(
        counts(&s) == (n0 + 1, m0 + 1) && dup != o && pd.0[0] == po.0[0] + po.1[0] as i32 + 1 && pd.1 == po.1,
        "Cmd-D duplicates the object beside itself with its own model, and picks the copy".into(),
    )?;
    s.frames_with(2, vec![key(egui::Key::D, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT)]);
    let link = s.ed.scene.picked().ok_or("no pick after linked copy")?;
    let w = s.ed.scene.world().ok_or("no world")?;
    check(
        counts(&s) == (n0 + 2, m0 + 1) && link != dup && w.model_of(link) == w.model_of(dup),
        "Cmd-Shift-D makes a linked copy sharing the model".into(),
    )?;
    tab(&mut s);
    check(s.ed.scene.at() == At::Object(link), "Tab edits the picked object's model".into())?;
    tab(&mut s);
    s.frames_with(2, vec![key(egui::Key::Backspace, egui::Modifiers::NONE)]);
    s.frames(1);
    check(
        counts(&s).0 == n0 + 1 && s.ed.scene.picked().is_none() && s.ed.ui.picked.is_none(),
        "Backspace deletes the picked object".into(),
    )?;
    s.stroke(p, &[]);
    let had = s.ed.scene.picked().is_some();
    s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
    check(had && s.ed.scene.picked().is_none() && s.ed.scene.selected_count() == 0, "Escape picks nothing".into())?;
    let tree = s.ed.scene.world().ok_or("no world")?.tree.clone();
    run(&mut s, "rotate y");
    check(
        s.ed.scene.world().is_some_and(|w| w.tree == tree)
            && s.ed.ui.toast_text() == Some("Click an object to pick it first"),
        format!("with no object picked, 'rotate y' turns nothing and says to pick one ({:?})", s.ed.ui.toast_text()),
    )?;
    // Sort palette in the world: every object's model follows its colours, so each voxel
    // shows what it showed and the view is the same picture, pixel for pixel.
    {
        // The render corner off (it keeps sampling), and past the 1.8 s a toast shows.
        let corner = std::mem::replace(&mut s.ed.ui.show_render, false);
        let view_px = |s: &mut Shot| {
            s.frames(120);
            pollster::block_on(read_texture(&s.ed.gpu.device, &s.ed.gpu.queue, &s.ed.renderer.color))
        };
        let look = |s: &Shot| -> Vec<([i32; 3], [u8; 4])> {
            s.ed.scene.world_voxels(false).into_iter().map(|(p, v)| (p, s.ed.scene.palette[v as usize])).collect()
        };
        let (was, seen) = (s.ed.scene.palette, look(&s));
        run(&mut s, "sort palette by hue");
        let sorted = s.ed.scene.palette != was && look(&s) == seen;
        let toast = s.ed.ui.toast_text().map(str::to_string);
        // Both pictures are taken after the command palette closed, with nothing under the pointer lit.
        let px = view_px(&mut s);
        s.frames_with(2, vec![key(egui::Key::Z, egui::Modifiers::COMMAND)]);
        let undone = s.ed.scene.palette == was && look(&s) == seen;
        let differ =
            px.as_chunks::<4>().0.iter().zip(view_px(&mut s).as_chunks::<4>().0).filter(|(p, q)| p != q).count();
        check(
            sorted
                && undone
                && differ == 0
                && toast.as_deref().is_some_and(|t| t.starts_with("Sorted the palette by hue (")),
            format!(
                "in the world, Cmd-K Sort palette by hue reorders the palette and every object looks the same: \
                 {differ} view pixels differ between the sorted palette and its undo ({toast:?})"
            ),
        )?;
        s.ed.ui.show_render = corner;
    }
    s.stroke(p, &[]);
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("duplicate object".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    check(counts(&s).0 == n0 + 2, "Cmd-K 'Duplicate object'".into())?;
    s.frames(2);
    s.save_png(&dir.join("app-2x-world-edit.png"))?;
    let saved = s.ed.scene.to_vox()?;
    let again = Scene::from_vox(&saved)?;
    check(
        again.world_voxels(false) == s.ed.scene.world_voxels(false),
        "the edited world saves and reopens the same".into(),
    )?;
    while s.ed.scene.undo() {}
    check(s.ed.scene.to_vox()? == bytes, "every world edit undone: byte-identical save".into())?;
    Ok(())
}

/// The scene tree on the generated `22-world` file: its rows and indentation, flyouts moved
/// beside it, a row click picks, the eye and H hide and show (one undo step each), a
/// double-click and Cmd-K rename (Escape cancels), and in model mode a row click edits that
/// object. A single model shows no tree.
fn scene_tree(dir: &Path) -> Result<(), String> {
    use vxr_app::editor::{node_name, tree_rows};
    use vxr_core::history::At;
    let fixture =
        |name: &str| vxr_vox::fixtures::all().into_iter().find(|f| f.name == name).map(|f| f.builder.build().write());
    let bytes = fixture("22-world").ok_or("no 22-world fixture")?;
    let single = Scene::from_vox(&fixture("01-single-voxel").ok_or("no 01-single-voxel fixture")?)?;
    check(
        tree_rows(&single).is_empty() && tree_rows(&Scene::new(NEW_SIZE)).is_empty(),
        "a single model or a new scene shows no scene tree".into(),
    )?;
    let mut s = Shot::new(Scene::from_vox(&bytes)?, "22-world.vox", 2.0)?;
    s.frames(3);
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let node = |s: &Shot, name: &str| {
        let w = s.ed.scene.world().unwrap();
        (0..w.tree.nodes.len()).find(|&i| node_name(w, i) == name).ok_or(format!("no node {name}"))
    };
    let rows = s.ed.ui.tree.clone();
    let (tree_c, grove) = (node(&s, "tree c")?, node(&s, "grove")?);
    let row = |n| rows.iter().find(|r| r.node == n);
    check(
        rows.len() == 8
            && row(tree_c).is_some_and(|r| r.depth == 2 && r.linked == 3)
            && row(grove).is_some_and(|r| r.group && r.depth == 1)
            && row(node(&s, "lost gem")?).is_some_and(|r| r.hidden && !r.shown)
            && row(node(&s, "gem")?).is_some_and(|r| !r.hidden && !r.shown)
            && rows.iter().all(|r| s.ed.ui.hits.contains_key(&format!("tree-{}", r.node))),
        format!("22-world shows a scene tree of {} rows: groups indented, linked copies, hidden rows", rows.len()),
    )?;
    let tree_right = rows.iter().map(|r| s.ed.ui.hits[&format!("tree-{}", r.node)].right()).fold(0.0, f32::max);
    s.ui_click("nav-views")?;
    let flyout = s.ed.ui.hits.get("view-persp").map(|r| r.left()).unwrap_or(0.0);
    s.ui_click("nav-views")?;
    check(flyout > tree_right, "the View flyout opens clear of the scene tree".into())?;

    let slab = node(&s, "slab")?;
    let slab_voxels = s.ed.scene.world().unwrap().extent(slab).is_some();
    s.ui_click(&format!("tree-{slab}"))?;
    check(
        slab_voxels && s.ed.scene.picked() == Some(slab) && s.ed.ui.tree_on == Some(slab),
        "a row click picks its object".into(),
    )?;
    let v0 = s.voxels();
    s.ui_click(&format!("tree-eye-{slab}"))?;
    let hidden = s.ed.scene.world().unwrap().tree.nodes[slab].hidden;
    check(hidden && s.voxels() == v0 - 64, format!("the row's eye hides the slab ({v0} to {} voxels)", s.voxels()))?;
    s.frames(2);
    s.save_png(&dir.join("app-2x-tree.png"))?;
    s.frames_with(2, vec![key(egui::Key::Z, egui::Modifiers::COMMAND)]);
    let undone = s.voxels() == v0;
    s.frames_with(2, vec![key(egui::Key::Z, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT)]);
    check(undone && s.voxels() == v0 - 64, "hiding is one undo step, and redo hides it again".into())?;
    s.ui_click(&format!("tree-eye-{slab}"))?;
    check(s.voxels() == v0, "the eye shows it again".into())?;
    s.frames_with(2, vec![key(egui::Key::H, egui::Modifiers::NONE)]);
    let h_hid = s.voxels() == v0 - 64;
    s.frames_with(2, vec![key(egui::Key::H, egui::Modifiers::NONE)]);
    check(h_hid && s.voxels() == v0, "H hides and shows the picked object".into())?;

    // Rename: double-click, type, Enter; Escape cancels; Cmd-K opens the field too.
    let name_of = |s: &Shot, n: usize| node_name(s.ed.scene.world().unwrap(), n);
    // Half a second after the last click, so egui does not count a triple click.
    s.frames(30);
    s.ui_click(&format!("tree-{slab}"))?;
    s.ui_click(&format!("tree-{slab}"))?;
    let field = s.ed.ui.hits.contains_key("tree-rename");
    s.frames_with(1, vec![key(egui::Key::A, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("floor".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    check(
        field && name_of(&s, slab) == "floor" && !s.ed.ui.hits.contains_key("tree-rename"),
        format!("a double-click renames the row ({})", name_of(&s, slab)),
    )?;
    s.frames_with(2, vec![key(egui::Key::Z, egui::Modifiers::COMMAND)]);
    check(name_of(&s, slab) == "slab", "renaming is one undo step".into())?;
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("rename object".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    let opened = s.ed.ui.hits.contains_key("tree-rename");
    s.frames_with(1, vec![egui::Event::Text(" x".into())]);
    s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
    check(
        opened
            && name_of(&s, slab) == "slab"
            && !s.ed.ui.hits.contains_key("tree-rename")
            && s.ed.scene.picked() == Some(slab),
        "Cmd-K 'Rename object' opens the field, and Escape cancels it".into(),
    )?;

    groups(&mut s, &bytes, dir)?;
    layers(&mut s, &bytes, dir)?;
    s.frames(30);
    s.ui_click(&format!("tree-{slab}"))?;

    // Model mode: the edited object's row is on, and a row click edits another object.
    s.frames_with(2, vec![key(egui::Key::Tab, egui::Modifiers::NONE)]);
    let editing = s.ed.scene.at() == At::Object(slab) && s.ed.ui.tree_on == Some(slab);
    let tree_a = node(&s, "tree a")?;
    s.ui_click(&format!("tree-{tree_a}"))?;
    check(
        editing && s.ed.scene.at() == At::Object(tree_a) && s.ed.ui.tree_on == Some(tree_a),
        "in model mode a row click edits that object's model".into(),
    )?;
    while s.ed.scene.undo() {}
    check(s.ed.scene.to_vox()? == bytes, "every tree edit undone: byte-identical save".into())?;
    Ok(())
}

/// Cmd-K "Organize into objects (AI)" on the generated 23-desk, one model: without a key the
/// request waits in the composer; with one (a scripted provider) it runs, and the model's
/// make_object and rename calls stage a mug, a book and the desk's name on the review card,
/// the voxels still in the model and outlined; Apply makes them in the world as one undo step,
/// every voxel in exactly one object, and undo gives the file's bytes back.
fn organize(dir: &Path) -> Result<(), String> {
    use serde_json::json;
    use vxr_app::assistant::Progress;
    use vxr_app::assistant::fake::anthropic;
    use vxr_core::history::At;
    let bytes = vxr_vox::fixtures::all()
        .into_iter()
        .find(|f| f.name == "23-desk")
        .ok_or("no 23-desk fixture")?
        .builder
        .build()
        .write();
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let (none, cmd) = (egui::Modifiers::NONE, egui::Modifiers::COMMAND);
    let run = |s: &mut Shot| {
        s.frames_with(2, vec![key(egui::Key::K, cmd)]);
        s.frames_with(1, vec![egui::Event::Text("organize into objects".into())]);
        s.frames_with(2, vec![key(egui::Key::Enter, none)]);
    };
    // No key yet: the key settings open and the request waits in the composer.
    let mut s = Shot::new(Scene::from_vox(&bytes)?, "23-desk.vox", 2.0)?;
    s.frames(2);
    run(&mut s);
    check(
        s.ed.ui.ai_draft() == vxr_app::ui::ORGANIZE && s.ed.review.is_none(),
        "Cmd-K 'Organize into objects (AI)' without a key keeps the request in the composer".into(),
    )?;

    let mut s = Shot::new(Scene::from_vox(&bytes)?, "23-desk.vox", 2.0)?;
    let fake = s.fake_assistant(0);
    s.ed.assistant.set_key(vxr_ai::Kind::Anthropic, "sk-ant-test-not-a-real-key", false)?;
    s.frames(3);
    let (total, all, position) = (s.voxels(), s.ed.scene.world_voxels(false), s.ed.scene.history().position());
    fake.answer(anthropic(
        "A desk with a mug and a book.",
        &[
            ("make_object", json!({"parts": ["white", "orange"], "name": "mug"})),
            ("make_object", json!({"from_slot": vxr_vox::fixtures::BLUE, "name": "book"})),
            ("rename", json!({"node": 1, "name": "desk"})),
            ("done", json!({"summary": "Split into a desk, a mug and a book"})),
        ],
    ));
    run(&mut s);
    s.settle(600);
    let sent = fake.requests().first().map(|r| r.body.contains(vxr_app::ui::ORGANIZE)).unwrap_or(false);
    let a = s.last_answer().ok_or("no answer")?;
    check(sent && a.progress == Progress::Done, format!("the canned request runs: {:?}", a.progress))?;
    let card = s.ed.ui.review.clone().ok_or("no review card")?;
    let lines: Vec<String> = card.world.iter().map(|l| format!("{} {} {}", l.label, l.text, l.detail)).collect();
    check(
        card.counts == [0, 0, 0]
            && lines == ["NEW 2 \"mug\" 60 voxels", "NEW 3 \"book\" 60 voxels", "OBJECT 1 named \"desk\" "]
            && s.ed.ui.hits.contains_key("review-object-2"),
        format!("the card lists the new objects and the name, no voxel changes: {:?} {lines:?}", card.counts),
    )?;
    check(
        s.voxels() == total
            && s.ed.scene.history().position() == position
            && s.ed.scene.world().is_some_and(|w| w.objects().len() == 1),
        "staged: the voxels stay in the model, the world as it was, no undo step".into(),
    )?;
    // Before shows the model as it was, with no ghost: the outlines are all that differ.
    let after = view_pixels(&mut s);
    s.ui_click("review-before")?;
    let before = view_pixels(&mut s);
    s.ui_click("review-after")?;
    let (changed, back) = (differ(&after, &before), differ(&view_pixels(&mut s), &after));
    check(
        changed > 500 && back == 0,
        format!("the new objects' voxels show outlined ({changed} pixels change, {back} after Before and After)"),
    )?;
    s.frames(40);
    s.save_png(&dir.join("app-2x-organize.png"))?;
    s.ui_click("review-apply")?;
    s.frames(2);
    let w = s.ed.scene.world().ok_or("no world")?;
    let names: Vec<String> = w
        .objects()
        .into_iter()
        .map(|i| String::from_utf8_lossy(w.tree.nodes[i].name.as_deref().unwrap_or_default()).into_owned())
        .collect();
    let mut seen = std::collections::BTreeMap::new();
    let mut twice = false;
    for i in w.objects() {
        w.for_each_object_voxel(i, |p, c| twice |= seen.insert(p, c).is_some());
    }
    check(
        names == ["desk", "mug", "book"]
            && !twice
            && seen == all
            && s.ed.scene.at() == At::Object(1)
            && s.ed.scene.history().position() == position + 1
            && s.ed.ui.tree.len() == 3,
        format!("Apply makes them in the world as one undo step, every voxel in one object: {names:?}"),
    )?;
    s.frames(40);
    s.save_png(&dir.join("app-2x-organized.png"))?;
    s.ed.undo();
    s.frames(2);
    check(s.ed.scene.to_vox()? == bytes, "undo gives the file's bytes back".into())
}

/// Organize into objects (AI) on the opened file (the island), through the same scripted
/// provider and review card: the model makes objects of its second and third most used
/// colours, named; Apply leaves every voxel in exactly one object, the total unchanged, as one
/// undo step, and undo gives the file's bytes back. Skipped without a file of three colours.
fn organize_island(file: Option<&[u8]>) -> Result<(), String> {
    use serde_json::json;
    use vxr_app::assistant::Progress;
    use vxr_app::assistant::fake::anthropic;
    let Some(bytes) = file else {
        println!("skip organize on the island: no file opened");
        return Ok(());
    };
    let mut s = Shot::new(Scene::from_vox(bytes)?, "scene.vox", 2.0)?;
    let mut slots: Vec<usize> = (1..256).filter(|&i| s.ed.scene.map.counts[i] > 0).collect();
    slots.sort_by_key(|&i| std::cmp::Reverse(s.ed.scene.map.counts[i]));
    if slots.len() < 3 {
        println!("skip organize on the island: fewer than three colours");
        return Ok(());
    }
    let fake = s.fake_assistant(0);
    s.ed.assistant.set_key(vxr_ai::Kind::Anthropic, "sk-ant-test-not-a-real-key", false)?;
    s.frames(3);
    let (all, position) = (s.ed.scene.world_voxels(false), s.ed.scene.history().position());
    fake.answer(anthropic(
        "An island.",
        &[
            ("make_object", json!({"from_slot": slots[1], "name": "rocks"})),
            ("make_object", json!({"from_slot": slots[2], "name": "trees"})),
            ("done", json!({"summary": "Split the island into ground, rocks and trees"})),
        ],
    ));
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("organize into objects".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    s.settle(600);
    let a = s.last_answer().ok_or("no answer")?;
    let card = s.ed.ui.review.clone().ok_or("no review card")?;
    check(
        a.progress == Progress::Done && card.counts == [0, 0, 0] && card.world.len() == 2,
        format!("island: the card lists two new objects and no voxel changes: {:?} {}", card.counts, card.world.len()),
    )?;
    s.frames(40);
    s.ui_click("review-apply")?;
    s.frames(2);
    let w = s.ed.scene.world().ok_or("no world")?;
    let mut seen = std::collections::BTreeMap::new();
    let mut twice = false;
    for i in w.objects() {
        w.for_each_object_voxel(i, |p, c| twice |= seen.insert(p, c).is_some());
    }
    let n = w.objects().len();
    check(
        n == 3 && !twice && seen.len() == all.len() && seen == all && s.ed.scene.history().position() == position + 1,
        format!(
            "island: Apply makes {n} objects as one undo step, every one of {} voxels in exactly one object",
            all.len()
        ),
    )?;
    s.ed.undo();
    s.frames(2);
    check(s.ed.scene.to_vox()? == bytes, "island: undo gives the file's bytes back".into())
}

/// Selection to new object on the generated 23-desk, one model: the cup and the coffee are
/// selected by colour (a click and a Shift-click from the top view), the flyout's To new
/// object makes them an object in place with exact counts, the tree shows its row on with the
/// rename field open and a typed name and Enter rename it, Cmd-K does it again and Escape
/// keeps the default name, the brush settings carry over, Tab goes to the world and back,
/// and undo and redo give byte-identical saves.
fn to_object(dir: &Path) -> Result<(), String> {
    use vxr_app::editor::node_name;
    use vxr_core::history::At;
    use vxr_vox::fixtures::{ORANGE, WHITE};
    let bytes = vxr_vox::fixtures::all()
        .into_iter()
        .find(|f| f.name == "23-desk")
        .ok_or("no 23-desk fixture")?
        .builder
        .build()
        .write();
    let mut s = Shot::new(Scene::from_vox(&bytes)?, "23-desk.vox", 2.0)?;
    s.frames(3);
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let (none, cmd) = (egui::Modifiers::NONE, egui::Modifiers::COMMAND);
    let total = s.voxels();
    let src = match s.ed.scene.at() {
        At::Object(i) => i,
        at => return check(false, format!("23-desk opens in model mode ({at:?})")),
    };
    // The middle of the top face of the highest voxel of colour `c`, from the top view.
    let top = |s: &Shot, c: u8| {
        let mut best: Option<[i32; 3]> = None;
        s.ed.scene.for_each_voxel(|p, v| {
            if v == c && best.is_none_or(|b| p[1] > b[1]) {
                best = Some(p);
            }
        });
        best.map(|p| project(&s.ed, [p[0] as f32 + 0.5, p[1] as f32 + 0.99, p[2] as f32 + 0.5]))
    };
    s.frames_with(2, vec![key(egui::Key::Num5, none)]);
    s.frames_with(2, vec![key(egui::Key::S, none)]);
    s.ed.ui.set_region(Region::Color);
    let (cup, coffee) = (top(&s, WHITE).ok_or("no cup")?, top(&s, ORANGE).ok_or("no coffee")?);
    s.stroke(cup, &[]);
    s.hold(egui::Modifiers::SHIFT);
    s.stroke(coffee, &[]);
    s.hold(none);
    s.frames(2);
    let (cup_n, coffee_n) = (s.ed.scene.map.counts[WHITE as usize], s.ed.scene.map.counts[ORANGE as usize]);
    let picked = s.ed.scene.selected_count() as u64;
    check(
        picked == cup_n as u64 + coffee_n as u64 && picked == 60 && s.ed.ui.can_split,
        format!("a click selects the cup ({cup_n}) and Shift adds the coffee ({coffee_n}): {picked} voxels"),
    )?;
    (s.ed.ui.lock, s.ed.ui.mirror, s.ed.ui.size) = (Some(1), true, 3);

    s.ui_click("to-object")?;
    s.frames(2);
    let new = match s.ed.scene.at() {
        At::Object(i) if i != src => i,
        at => return check(false, format!("To new object edits the new object ({at:?})")),
    };
    let w = s.ed.scene.world().ok_or("no world")?;
    let mut left = 0u64;
    w.for_each_object_voxel(src, |_, _| left += 1);
    check(
        w.objects().len() == 2
            && s.voxels() == picked
            && left == total - picked
            && s.ed.scene.selected_count() as u64 == picked
            && s.ed.scene.world_voxels(false).len() as u64 == total,
        format!("the flyout's To new object: {} voxels in object 2, {left} left in object 1", s.voxels()),
    )?;
    check(
        s.ed.ui.tree.len() == 2
            && s.ed.ui.tree_on == Some(new)
            && s.ed.ui.renaming_node() == Some(new)
            && s.ed.ui.hits.contains_key("tree-rename")
            && node_name(w, new) == "object 2",
        format!("the tree shows {} on with its rename field open", node_name(w, new)),
    )?;
    check(
        (s.ed.ui.lock, s.ed.ui.mirror, s.ed.ui.size, s.ed.ui.tool) == (Some(1), true, 3, Tool::Select),
        "the axis lock, mirror, brush size and tool carry over".into(),
    )?;
    s.frames_with(2, vec![key(egui::Key::Num0, none)]);
    s.frames(10);
    s.save_png(&dir.join("app-2x-to-object.png"))?;

    let name_of = |s: &Shot| node_name(s.ed.scene.world().unwrap(), new);
    let steps = s.ed.scene.history().position();
    s.frames_with(1, vec![key(egui::Key::A, cmd)]);
    s.frames_with(1, vec![egui::Event::Text("mug".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, none)]);
    check(
        name_of(&s) == "mug" && s.ed.scene.history().position() == steps + 1 && s.ed.scene.at() == At::Object(new),
        "typing a name and Enter renames it, as its own undo step".into(),
    )?;
    s.frames_with(2, vec![key(egui::Key::Z, cmd)]);
    let unnamed = name_of(&s) == "object 2";
    s.frames_with(2, vec![key(egui::Key::Z, cmd)]);
    check(
        unnamed
            && s.ed.scene.at() == At::Object(src)
            && s.voxels() == total
            && s.ed.scene.selected_count() as u64 == picked
            && s.ed.scene.to_vox()? == bytes,
        "undo takes the name, then the new object, back: byte-identical save, selection kept".into(),
    )?;

    s.frames_with(2, vec![key(egui::Key::K, cmd)]);
    s.frames_with(1, vec![egui::Event::Text("selection to new object".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, none)]);
    let made = s.ed.scene.at() == At::Object(new) && s.voxels() == picked && s.ed.ui.renaming_node() == Some(new);
    s.frames_with(2, vec![key(egui::Key::Escape, none)]);
    check(
        made && s.ed.ui.renaming_node().is_none() && name_of(&s) == "object 2" && s.ed.scene.selected_count() > 0,
        "Cmd-K 'Selection to new object' does it too, and Escape keeps the default name".into(),
    )?;
    let split = s.ed.scene.to_vox()?;
    s.frames_with(2, vec![key(egui::Key::Tab, none)]);
    let world = s.ed.scene.at() == At::World && s.ed.scene.picked() == Some(new);
    s.frames_with(2, vec![key(egui::Key::Tab, none)]);
    check(
        world && s.ed.scene.at() == At::Object(new) && s.voxels() == picked && s.ed.scene.to_vox()? == split,
        "Tab to the world picks it, and Tab again edits it".into(),
    )?;
    s.frames_with(2, vec![key(egui::Key::A, cmd)]);
    check(!s.ed.ui.can_split, "the whole model selected: To new object is off".into())?;
    s.ui_click("to-object")?;
    check(s.ed.scene.to_vox()? == split, "and a click on it does nothing".into())?;
    s.frames_with(2, vec![key(egui::Key::Z, cmd)]);
    let undone = s.ed.scene.to_vox()? == bytes;
    s.frames_with(2, vec![key(egui::Key::Z, cmd | egui::Modifiers::SHIFT)]);
    check(
        undone && s.ed.scene.to_vox()? == split && s.ed.scene.at() == At::Object(new),
        "undo and redo: byte-identical saves".into(),
    )?;
    let again = Scene::from_vox(&split)?;
    check(
        again.world().is_some_and(|w| w.objects().len() == 2) && again.world_voxels(false).len() as u64 == total,
        "saved and reopened: two objects, every voxel".into(),
    )
}

/// Groups in world mode on 22-world: a group row picks the group, a drag on one of its
/// objects and the arrows move the whole group, Cmd-D copies it, Cmd-Shift-G ungroups it,
/// Cmd-G and Cmd-K "Ungroup" wrap an object in a group and take it out again, and Tab edits
/// the group's first object. Leaves the world with every group edit undone.
fn groups(s: &mut Shot, bytes: &[u8], dir: &Path) -> Result<(), String> {
    use vxr_app::editor::node_name;
    use vxr_core::history::At;
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let cmd = egui::Modifiers::COMMAND;
    let node = |s: &Shot, name: &str| {
        let w = s.ed.scene.world().unwrap();
        (0..w.tree.nodes.len()).find(|&i| node_name(w, i) == name).ok_or(format!("no node {name}"))
    };
    let trees = node(s, "trees")?;
    let members = s.ed.scene.world().unwrap().objects_under(trees);
    let places = |s: &Shot| -> Vec<[i32; 3]> {
        let w = s.ed.scene.world().unwrap();
        members.iter().map(|&i| w.placement(i).map_or([0; 3], |p| p.0)).collect()
    };
    let shifted = |a: &[[i32; 3]], b: &[[i32; 3]]| -> Option<[i32; 3]> {
        let d: [i32; 3] = std::array::from_fn(|k| b[0][k] - a[0][k]);
        a.iter().zip(b).all(|(p, q)| (0..3).all(|k| q[k] - p[k] == d[k])).then_some(d)
    };
    let shown: usize = {
        let w = s.ed.scene.world().unwrap();
        let mut n = 0;
        for &i in members.iter().filter(|&&i| w.shown(i)) {
            w.for_each_object_voxel(i, |_, _| n += 1);
        }
        n
    };

    s.frames(30);
    s.ui_click(&format!("tree-{trees}"))?;
    s.frames(1);
    check(
        s.ed.scene.picked() == Some(trees)
            && s.ed.ui.tree_on == Some(trees)
            && s.ed.scene.selected_count() == shown
            && members.len() == 3,
        format!("a group row picks the group: its {} objects' {shown} voxels show selected", members.len()),
    )?;
    s.frames(2);
    s.save_png(&dir.join("app-2x-group.png"))?;

    // A drag on one of the group's objects moves the whole group, as one undo step.
    let (w, h) = (s.ed.width as f32, s.ed.height as f32);
    let mut at = None;
    'find: for y in (0..40).map(|k| h * (0.15 + k as f32 * 0.0175)) {
        for x in (0..60).map(|k| w * (0.2 + k as f32 * 0.01)) {
            s.ed.pointer_moved(Some([x, y]));
            let hit = s.ed.cursor().filter(|t| !t.ground && t.normal == [0, 1, 0]);
            if hit.and_then(|t| s.ed.scene.object_at(t.voxel)).is_some_and(|o| members.contains(&o)) {
                at = Some([x, y]);
                break 'find;
            }
        }
    }
    let at = at.ok_or("no top face of the trees group in view")?;
    let before = places(s);
    s.stroke(at, &[[20.0, 0.0], [40.0, 4.0], [70.0, 10.0]]);
    let after = places(s);
    let d = shifted(&before, &after);
    check(
        s.ed.scene.picked() == Some(trees) && d.is_some_and(|d| d != [0; 3] && d[1] == 0),
        format!("a drag on a tree of the picked group moves the whole group ({d:?})"),
    )?;
    s.frames_with(2, vec![key(egui::Key::Z, cmd)]);
    check(places(s) == before, "the group drag is one undo step".into())?;
    s.frames_with(2, vec![key(egui::Key::ArrowRight, egui::Modifiers::NONE)]);
    let d = shifted(&before, &places(s));
    check(
        d.is_some_and(|d| d.iter().map(|k| k.abs()).sum::<i32>() == 1 && d[1] == 0),
        "an arrow nudges every object of the picked group one cell".into(),
    )?;
    s.frames_with(2, vec![key(egui::Key::Z, cmd)]);

    // Cmd-D copies the group with all its objects.
    let objects = |s: &Shot| s.ed.scene.world().unwrap().objects().len();
    let n0 = objects(s);
    s.frames_with(2, vec![key(egui::Key::D, cmd)]);
    let copy = s.ed.scene.picked().filter(|&c| c != trees);
    let copied = copy.is_some_and(|c| s.ed.scene.world().unwrap().objects_under(c).len() == members.len());
    check(copied && objects(s) == n0 + members.len(), "Cmd-D copies the picked group and every object in it".into())?;
    s.frames_with(2, vec![key(egui::Key::Z, cmd)]);

    // Cmd-Shift-G ungroups: one row fewer, the objects stay where they show.
    let world = s.ed.scene.world_voxels(false);
    s.frames(30);
    s.ui_click(&format!("tree-{trees}"))?;
    let rows = s.ed.ui.tree.len();
    s.frames_with(2, vec![key(egui::Key::G, cmd | egui::Modifiers::SHIFT)]);
    check(
        s.ed.ui.tree.len() == rows - 1
            && !s.ed.ui.tree.iter().any(|r| r.node == trees)
            && s.ed.scene.picked() == Some(members[0])
            && s.ed.scene.world_voxels(false) == world,
        "Cmd-Shift-G ungroups the picked group in place and picks its first object".into(),
    )?;
    s.frames_with(2, vec![key(egui::Key::Z, cmd)]);
    check(
        s.ed.ui.tree.len() == rows && s.ed.ui.tree.iter().any(|r| r.node == trees && r.group),
        "ungrouping is one undo step".into(),
    )?;

    // Cmd-G wraps the slab in a group of its own; Cmd-K "Ungroup" takes it out again.
    let slab = node(s, "slab")?;
    s.frames(30);
    s.ui_click(&format!("tree-{slab}"))?;
    s.frames_with(2, vec![key(egui::Key::G, cmd)]);
    let g = s.ed.scene.picked().filter(|&g| g != slab);
    let wrapped = g.is_some_and(|g| s.ed.scene.world().unwrap().tree.children(g) == [slab]);
    let row = g.and_then(|g| s.ed.ui.tree.iter().find(|r| r.node == g).cloned());
    let slab_row = s.ed.ui.tree.iter().find(|r| r.node == slab).cloned();
    check(
        wrapped
            && s.ed.ui.tree.len() == rows + 1
            && row.is_some_and(|r| r.group && r.depth == 0)
            && slab_row.is_some_and(|r| r.depth == 1)
            && s.ed.scene.world_voxels(false) == world,
        "Cmd-G puts the picked object into a new group, in place, and picks the group".into(),
    )?;
    s.frames_with(2, vec![key(egui::Key::K, cmd)]);
    s.frames_with(1, vec![egui::Event::Text("ungroup".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    check(
        s.ed.ui.tree.len() == rows && s.ed.scene.picked() == Some(slab),
        "Cmd-K 'Ungroup' takes it out again".into(),
    )?;
    s.frames_with(2, vec![key(egui::Key::Z, cmd)]);
    s.frames_with(2, vec![key(egui::Key::Z, cmd)]);

    // Cmd-click on a row picks it beside the others: both rows show on and all their voxels
    // show selected. Cmd-G groups the picks as one, H hides them all, Backspace deletes
    // them all, each one undo step; an action for one row says so and changes nothing.
    s.frames(30);
    s.ui_click(&format!("tree-{slab}"))?;
    let p = s.at(&format!("tree-{trees}"))?;
    s.ui_drag(p, p, egui::Modifiers::COMMAND);
    let voxels_of = |s: &Shot, i: usize| {
        let w = s.ed.scene.world().unwrap();
        w.objects_under(i)
            .iter()
            .map(|&o| {
                let mut n = 0;
                w.for_each_object_voxel(o, |_, _| n += 1);
                n
            })
            .sum::<usize>()
    };
    let both = voxels_of(s, slab) + voxels_of(s, trees);
    check(
        s.ed.scene.picks() == [slab, trees]
            && s.ed.ui.picks == [slab, trees]
            && s.ed.ui.tree_on == Some(trees)
            && s.ed.scene.selected_count() == both,
        format!("Cmd-click picks a second row: both show selected ({} of {both} voxels)", s.ed.scene.selected_count()),
    )?;
    s.frames(20);
    s.save_png(&dir.join("app-tree-picks.png"))?;
    let (top, start) = (s.ed.scene.world().unwrap().tree.children(0).to_vec(), s.ed.scene.history().position());
    s.frames_with(2, vec![key(egui::Key::ArrowRight, egui::Modifiers::NONE)]);
    check(
        s.ed.scene.world_voxels(false) == world
            && s.ed.scene.history().position() == start
            && s.ed.ui.toast_text().is_some_and(|t| t.starts_with("Click one row to pick only it")),
        format!("an arrow with two rows picked moves nothing and says why ({:?})", s.ed.ui.toast_text()),
    )?;
    let shown = s.ed.scene.world_voxels(true);
    s.frames_with(2, vec![key(egui::Key::H, egui::Modifiers::NONE)]);
    let hidden = |s: &Shot| {
        let w = s.ed.scene.world().unwrap();
        [slab, trees].map(|i| w.tree.nodes[i].hidden)
    };
    check(
        hidden(s) == [true, true] && s.ed.scene.world_voxels(true).len() < shown.len(),
        format!("H hides both picked rows ({:?}, {:?})", hidden(s), s.ed.ui.toast_text()),
    )?;
    s.frames_with(2, vec![key(egui::Key::Z, cmd)]);
    check(
        hidden(s) == [false, false] && s.ed.scene.world_voxels(true) == shown,
        "hiding both is one undo step".into(),
    )?;
    s.frames_with(2, vec![key(egui::Key::G, cmd)]);
    let g = s.ed.scene.picked().filter(|&g| g != slab && g != trees);
    let w = s.ed.scene.world().unwrap();
    let mut order = vec![slab, trees];
    order.sort_by_key(|&i| top.iter().position(|&k| k == i));
    check(
        g.is_some_and(|g| w.tree.children(g) == order.as_slice() && w.tree.children(0).len() == top.len() - 1)
            && s.ed.scene.picks().len() == 1
            && s.ed.scene.world_voxels(false) == world,
        format!("Cmd-G puts both picked rows into one new group, in place ({:?})", s.ed.ui.toast_text()),
    )?;
    s.frames_with(2, vec![key(egui::Key::Z, cmd)]);
    check(s.ed.scene.world().unwrap().tree.children(0) == top, "grouping both is one undo step".into())?;
    s.ui_click(&format!("tree-{slab}"))?;
    let p = s.at(&format!("tree-{trees}"))?;
    s.ui_drag(p, p, egui::Modifiers::COMMAND);
    s.frames_with(2, vec![key(egui::Key::Backspace, egui::Modifiers::NONE)]);
    let gone = |s: &Shot| [slab, trees].map(|i| s.ed.scene.world().unwrap().in_tree(i));
    check(
        gone(s) == [false, false] && s.ed.scene.picks().is_empty(),
        format!("Backspace deletes both picked rows ({:?})", s.ed.ui.toast_text()),
    )?;
    s.frames_with(2, vec![key(egui::Key::Z, cmd)]);
    check(gone(s) == [true, true] && s.ed.scene.world_voxels(false) == world, "deleting both is one undo step".into())?;
    s.ui_click(&format!("tree-{slab}"))?;
    let p = s.at(&format!("tree-{trees}"))?;
    s.ui_drag(p, p, egui::Modifiers::COMMAND);
    s.ui_drag(p, p, egui::Modifiers::COMMAND);
    let out = s.ed.scene.picks() == [slab];
    s.ui_drag(p, p, egui::Modifiers::COMMAND);
    s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
    check(
        out && s.ed.scene.picks().is_empty() && s.ed.scene.selected_count() == 0,
        "Cmd-click a picked row takes it out, and Escape picks nothing".into(),
    )?;

    // A drag of a tree row moves it in the tree: onto the middle of a group row it goes into
    // the group (the row shows a ring), on the top edge of a row it goes in front of it (a
    // line shows the gap). The objects stay where they show.
    s.frames(120);
    let kids = |s: &Shot, g: usize| s.ed.scene.world().unwrap().tree.children(g).to_vec();
    // The id of the last undo step: it changes with every step made.
    let step = |s: &Shot| s.ed.scene.history().position();
    let (top, in_trees, start) = (kids(s, 0), kids(s, trees), step(s));
    let row = |s: &Shot, i: usize| s.ed.ui.hits.get(&format!("tree-{i}")).copied().ok_or("a tree row is not on screen");
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    // Press on a row and move the pointer to `to`, without the release.
    let carry = |s: &mut Shot, from: egui::Pos2, to: egui::Pos2| {
        s.frames_with(1, vec![egui::Event::PointerMoved(from)]);
        s.frames_with(1, vec![button(from, true)]);
        for k in 1..=6 {
            s.frames_with(1, vec![egui::Event::PointerMoved(from + (to - from) * k as f32 / 6.0)]);
        }
    };
    let (from, over) = (row(s, slab)?.center(), row(s, trees)?);
    let to = over.center();
    carry(s, from, to);
    let ring = s.ed.ui.hits.get("tree-drop").copied();
    s.save_png(&dir.join("app-tree-drag-into.png"))?;
    s.frames_with(3, vec![button(to, false)]);
    let slab_row = s.ed.ui.tree.iter().find(|r| r.node == slab).cloned();
    check(
        ring == Some(over)
            && kids(s, trees) == [in_trees.clone(), vec![slab]].concat()
            && !kids(s, 0).contains(&slab)
            && slab_row.is_some_and(|r| r.depth == 1)
            && s.ed.scene.picked() == Some(slab)
            && s.ed.scene.world_voxels(false) == world
            && step(s) != start
            && !s.ed.ui.hits.contains_key("tree-drop"),
        format!(
            "a tree row dragged onto a group row goes into the group, in place, as one undo step (trees holds {:?})",
            kids(s, trees)
        ),
    )?;
    s.save_png(&dir.join("app-tree-dragged.png"))?;
    s.frames(120);
    let (from, over) = (row(s, slab)?.center(), row(s, trees)?);
    let to = egui::pos2(over.left() + 30.0, over.top() + 3.0);
    carry(s, from, to);
    let line = s.ed.ui.hits.get("tree-drop").copied();
    s.save_png(&dir.join("app-tree-drag-line.png"))?;
    s.frames_with(3, vec![button(to, false)]);
    let back = step(s);
    check(
        line.is_some_and(|l| (l.center().y - over.top()).abs() < 0.5 && l.height() < 8.0)
            && kids(s, 0) == top
            && kids(s, trees) == in_trees
            && s.ed.scene.world_voxels(false) == world,
        format!(
            "dragged to the top edge of the group's row it goes back in front of it (the top holds {:?})",
            kids(s, 0)
        ),
    )?;
    // Escape during a drag leaves the row where it was; so does a drop on the row itself.
    s.frames(120);
    let (from, to) = (row(s, slab)?.center(), row(s, trees)?.center());
    carry(s, from, to);
    s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
    let dropped = !s.ed.ui.hits.contains_key("tree-drop");
    s.frames_with(3, vec![button(to, false)]);
    carry(s, from, from + egui::vec2(20.0, 4.0));
    s.frames_with(3, vec![button(from + egui::vec2(20.0, 4.0), false)]);
    check(
        dropped && kids(s, 0) == top && kids(s, trees) == in_trees && step(s) == back,
        "Escape during a row drag, and a drop on the row itself, move nothing".into(),
    )?;
    // Cmd-K moves the picked row one place down and up among its group.
    let run = |s: &mut Shot, text: &str| {
        s.frames_with(2, vec![key(egui::Key::K, cmd)]);
        s.frames_with(1, vec![egui::Event::Text(text.into())]);
        s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    };
    s.frames(30);
    s.ui_click(&format!("tree-{slab}"))?;
    run(s, "move down in scene");
    let (down, went) = (kids(s, 0), step(s));
    run(s, "move up in scene");
    let (up, came) = (kids(s, 0), step(s));
    run(s, "move up in scene");
    check(
        top[..2] == [slab, trees]
            && down[..2] == [trees, slab]
            && up == top
            && kids(s, 0) == top
            && went != back
            && came != went
            && step(s) == came
            && s.ed.scene.picked() == Some(slab),
        format!("Cmd-K 'Move down in scene tree' and 'Move up in scene tree' step the picked row ({down:?})"),
    )?;
    for _ in 0..4 {
        s.frames_with(2, vec![key(egui::Key::Z, cmd)]);
    }

    // Tab with a group picked edits the group's first object.
    s.frames(30);
    s.ui_click(&format!("tree-{trees}"))?;
    s.frames_with(2, vec![key(egui::Key::Tab, egui::Modifiers::NONE)]);
    let editing = s.ed.scene.at() == At::Object(members[0]);
    s.frames_with(2, vec![key(egui::Key::Tab, egui::Modifiers::NONE)]);
    check(
        editing && s.ed.scene.at() == At::World && s.ed.scene.to_vox()? == bytes,
        "Tab with a group picked edits its first object; every group edit undone gives the file".into(),
    )?;
    Ok(())
}

/// Layers in world mode on 22-world: the LAYERS list under the tree, a layer's eye, a layer
/// row click putting the picked object on it, a double-click rename, + and Cmd-K "New layer",
/// Cmd-K "Hide or show layer", one undo step each, and no list in model mode. Leaves the
/// world with every layer edit undone.
fn layers(s: &mut Shot, bytes: &[u8], dir: &Path) -> Result<(), String> {
    use vxr_app::editor::node_name;
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let cmd = egui::Modifiers::COMMAND;
    let node = |s: &Shot, name: &str| {
        let w = s.ed.scene.world().unwrap();
        (0..w.tree.nodes.len()).find(|&i| node_name(w, i) == name).ok_or(format!("no node {name}"))
    };
    let list = |s: &Shot| -> Vec<(i32, String, usize, bool)> {
        s.ed.ui.layers.iter().map(|l| (l.id, l.name.clone(), l.objects, l.hidden)).collect()
    };
    let cmdk = |s: &mut Shot, text: &str| {
        s.frames_with(2, vec![key(egui::Key::K, cmd)]);
        s.frames_with(1, vec![egui::Event::Text(text.into())]);
        s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    };
    s.frames(2);
    let want = [(0, "ground".into(), 2, false), (1, "trees".into(), 3, false), (2, "secret".into(), 1, true)];
    let tree_bottom =
        s.ed.ui.tree.iter().map(|r| s.ed.ui.hits[&format!("tree-{}", r.node)].bottom()).fold(0.0, f32::max);
    check(
        list(s) == want
            && (0..3).all(|id| s.ed.ui.hits.get(&format!("layer-{id}")).is_some_and(|r| r.top() > tree_bottom))
            && s.ed.ui.hits.contains_key("layer-add"),
        format!("the LAYERS list under the tree shows 22-world's layers ({:?})", list(s)),
    )?;

    // The eye shows the hidden secret layer and its gem, as one undo step.
    let v0 = s.voxels();
    s.ui_click("layer-eye-2")?;
    let gem = node(s, "gem")?;
    check(
        s.voxels() == v0 + 1 && s.ed.scene.world().unwrap().shown(gem) && !s.ed.ui.layers[2].hidden,
        "a layer's eye shows the hidden secret layer and its gem".into(),
    )?;
    s.frames_with(2, vec![key(egui::Key::Z, cmd)]);
    let undone = s.voxels() == v0;
    s.frames_with(2, vec![key(egui::Key::Z, cmd | egui::Modifiers::SHIFT)]);
    check(undone && s.voxels() == v0 + 1, "showing a layer is one undo step, and redo shows it again".into())?;

    // A layer row click puts the picked object on that layer; hiding the layer hides it.
    let slab = node(s, "slab")?;
    s.frames(30);
    s.ui_click(&format!("tree-{slab}"))?;
    let on_ground = s.ed.ui.layer_on == Some(0);
    s.ui_click("layer-1")?;
    let row = s.ed.ui.tree.iter().find(|r| r.node == slab).cloned();
    check(
        on_ground
            && s.ed.ui.layer_on == Some(1)
            && row.is_some_and(|r| r.layer == 1)
            && s.ed.ui.layers[1].objects == 4
            && s.ed.ui.layers[0].objects == 1,
        "a layer row click puts the picked slab on the trees layer".into(),
    )?;
    s.frames(2);
    s.save_png(&dir.join("app-2x-layers.png"))?;
    let v1 = s.voxels();
    s.ui_click("layer-eye-1")?;
    let w = s.ed.scene.world().unwrap();
    let hidden_all = w.objects().iter().filter(|&&i| w.tree.nodes[i].layer == 1).all(|&i| !w.shown(i));
    check(
        hidden_all && s.voxels() < v1 - 64,
        format!("hiding the trees layer hides the slab and the trees ({v1} to {} voxels)", s.voxels()),
    )?;
    s.frames_with(2, vec![key(egui::Key::Z, cmd)]);
    s.frames_with(2, vec![key(egui::Key::Z, cmd)]);
    check(
        s.voxels() == v1 && s.ed.ui.layer_on == Some(0) && list(s)[1].2 == 3,
        "hiding a layer and moving an object to it are one undo step each".into(),
    )?;

    // Cmd-K "Hide or show layer" hides the picked object's layer.
    cmdk(s, "hide or show layer");
    let hid = s.ed.ui.layers[0].hidden && !s.ed.scene.world().unwrap().shown(slab);
    s.frames_with(2, vec![key(egui::Key::Z, cmd)]);
    check(hid && !s.ed.ui.layers[0].hidden, "Cmd-K 'Hide or show layer' hides the picked object's layer".into())?;

    // A double-click renames a layer; Enter keeps the name.
    s.frames(30);
    s.ui_click("layer-0")?;
    s.ui_click("layer-0")?;
    let field = s.ed.ui.hits.contains_key("tree-rename");
    s.frames_with(1, vec![key(egui::Key::A, cmd)]);
    s.frames_with(1, vec![egui::Event::Text("floor".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    check(
        field && list(s)[0].1 == "floor" && s.ed.ui.layer_on == Some(0),
        format!("a double-click renames the layer ({}), and leaves the slab on it", list(s)[0].1),
    )?;
    s.frames_with(2, vec![key(egui::Key::Z, cmd)]);
    check(list(s)[0].1 == "ground", "renaming a layer is one undo step".into())?;

    // + and Cmd-K "New layer" add layers.
    s.ui_click("layer-add")?;
    let added = list(s).last().is_some_and(|l| l.0 == 3 && l.1 == "layer 3" && l.2 == 0);
    cmdk(s, "new layer");
    check(
        added && list(s).len() == 5 && list(s)[4].1 == "layer 4",
        "+ and Cmd-K 'New layer' add layer 3 and layer 4".into(),
    )?;
    s.frames_with(2, vec![key(egui::Key::Z, cmd)]);
    s.frames_with(2, vec![key(egui::Key::Z, cmd)]);
    check(list(s).len() == 3, "adding a layer is one undo step".into())?;

    // Model mode lists no layers.
    s.frames_with(2, vec![key(egui::Key::Tab, egui::Modifiers::NONE)]);
    let none = !s.ed.ui.hits.contains_key("layer-0") && !s.ed.ui.hits.contains_key("layer-add");
    s.frames_with(2, vec![key(egui::Key::Tab, egui::Modifiers::NONE)]);
    s.frames_with(2, vec![key(egui::Key::Z, cmd)]);
    check(
        none && s.ed.ui.hits.contains_key("layer-0") && s.ed.scene.to_vox()? == bytes,
        "model mode lists no layers; every layer edit undone gives the file".into(),
    )?;
    Ok(())
}

/// Camera and view: the View flyout, orthographic and isometric, the six side views by key
/// (the middle of the view lands on the matching face of a cube), Cmd-K and the O key,
/// framing that keeps the view, and an edit made in orthographic.
fn views(dir: &Path) -> Result<(), String> {
    use vxr_render::View;
    let mut s = Shot::new(Scene::new(NEW_SIZE), "Untitled", 2.0)?;
    let mut cells = Vec::new();
    for (x, y, z) in (60..68).flat_map(|x| (0..8).flat_map(move |y| (60..68).map(move |z| (x, y, z)))) {
        cells.push(([x, y, z], 12));
    }
    s.ed.scene.edit(cells);
    s.ed.frame_scene();
    s.frames(3);
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let press = |s: &mut Shot, k| s.frames_with(2, vec![key(k, egui::Modifiers::NONE)]);
    s.ui_click("nav-views")?;
    check(
        s.ed.ui.view_panel && s.ed.ui.hits.contains_key("view-front"),
        "the camera bar's Views button opens the View flyout".into(),
    )?;
    check(
        !s.ed.ui.hits.contains_key("view") && s.ed.ui.hits.contains_key("nav-frame"),
        "the rail has no view or frame button: the camera bar holds them".into(),
    )?;
    // Guides: on by default; the flyout's buttons, G and Cmd-K turn each off and on, and each
    // changes the view.
    check(s.ed.ui.grid && s.ed.ui.ground && s.ed.ui.frame, "the grid, ground and bounds show by default".into())?;
    let view_px = |s: &mut Shot| {
        s.frames(2);
        pollster::block_on(read_texture(&s.ed.gpu.device, &s.ed.gpu.queue, &s.ed.renderer.color))
    };
    let changed =
        |a: &[u8], b: &[u8]| a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0).filter(|(p, q)| p != q).count();
    // The render corner off (it keeps sampling), and the pointer over the flyout, as during
    // the clicks, so no voxel is highlighted.
    let corner = std::mem::replace(&mut s.ed.ui.show_render, false);
    let c = s.ed.ui.hits["view-close"].center() * s.ed.ppp;
    s.ed.pointer_moved(Some([c.x, c.y]));
    let all = view_px(&mut s);
    for (hit, what) in [("view-bounds", "bounds frame"), ("view-grid", "grid"), ("view-ground", "ground")] {
        s.ui_click(hit)?;
        let off = view_px(&mut s);
        let on = [s.ed.ui.grid, s.ed.ui.ground, s.ed.ui.frame];
        s.ui_click(hit)?;
        let back = view_px(&mut s);
        let n = changed(&all, &off);
        check(
            on.iter().filter(|o| !**o).count() == 1 && n > 500 && back == all,
            format!("the flyout's {what} button hides it ({n} pixels change) and shows it again"),
        )?;
    }
    s.ed.ui.show_render = corner;
    press(&mut s, egui::Key::G);
    let g_off = !s.ed.ui.grid;
    press(&mut s, egui::Key::G);
    check(g_off && s.ed.ui.grid, "G toggles the grid".into())?;
    for (q, flag) in [("show ground", 1), ("show bounds", 2), ("show grid", 0)] {
        let get = |s: &Shot| [s.ed.ui.grid, s.ed.ui.ground, s.ed.ui.frame][flag];
        let before = get(&s);
        s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
        s.frames_with(1, vec![egui::Event::Text(q.into())]);
        s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        let after = get(&s);
        s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
        s.frames_with(1, vec![egui::Event::Text(q.into())]);
        s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        check(before && !after && get(&s), format!("Cmd-K '{q}' hides it and shows it again"))?;
    }
    if !s.ed.ui.view_panel {
        s.ui_click("nav-views")?;
    }
    s.ui_click("view-ortho")?;
    let (o0, d0) = s.ed.cam.ray(10.0, 10.0, 400.0, 300.0);
    let (o1, d1) = s.ed.cam.ray(390.0, 290.0, 400.0, 300.0);
    check(
        s.ed.cam.ortho && (d0 - d1).length() < 1e-5 && (o0 - o1).length() > 1.0,
        "Ortho: orthographic, every ray parallel".into(),
    )?;
    let mid = [s.ed.width as f32 / 2.0, s.ed.height as f32 / 2.0];
    let normal_at_mid = |s: &mut Shot| {
        s.ed.pointer_moved(Some(mid));
        s.ed.cursor().filter(|t| !t.ground).map(|t| t.normal)
    };
    for (k, v, n) in [
        (egui::Key::Num1, View::Front, [0, 0, 1]),
        (egui::Key::Num2, View::Back, [0, 0, -1]),
        (egui::Key::Num3, View::Left, [-1, 0, 0]),
        (egui::Key::Num4, View::Right, [1, 0, 0]),
        (egui::Key::Num6, View::Bottom, [0, -1, 0]),
        (egui::Key::Num5, View::Top, [0, 1, 0]),
    ] {
        press(&mut s, k);
        let got = normal_at_mid(&mut s);
        check(
            s.ed.ui.view == Some(v) && got == Some(n),
            format!("key {:?}: {} view, the middle of the view is on the cube's {n:?} face ({got:?})", k, v.name()),
        )?;
    }
    // Add in the top orthographic view: the click lands on the top face.
    s.tool(Tool::Add, Shape::Voxel);
    s.stroke(mid, &[]);
    let added = s.voxels();
    s.ed.undo();
    check(added == 513 && s.voxels() == 512, format!("add from the top orthographic view: {added}, undo 512"))?;
    press(&mut s, egui::Key::Period);
    check(s.ed.cam.ortho && s.ed.ui.view == Some(View::Top), "frame (.) keeps the projection and the view".into())?;
    s.ui_click("view-iso")?;
    // Isometric: the cube's three edges from its top corner are the same length on screen.
    let (w, h) = (s.ed.width as f32, s.ed.height as f32);
    let vp = s.ed.cam.view_proj(w / h);
    let at = |p: [f32; 3]| {
        let c = vp.project_point3(glam::Vec3::from(p));
        glam::Vec2::new(c.x * w, c.y * h) / 2.0
    };
    let o = at([68.0, 8.0, 68.0]);
    let edges = [at([60.0, 8.0, 68.0]), at([68.0, 0.0, 68.0]), at([68.0, 8.0, 60.0])].map(|e| (e - o).length());
    let even = edges.iter().all(|e| (e - edges[0]).abs() < 0.5);
    check(
        s.ed.cam.ortho && s.ed.ui.view == Some(View::Iso) && even,
        format!("Iso: orthographic isometric, the cube's edges even on screen ({edges:.1?} px)"),
    )?;
    s.frames(3);
    s.save_png(&dir.join("app-2x-view.png"))?;
    s.ui_click("view-persp")?;
    check(!s.ed.cam.ortho && s.ed.ui.view.is_none(), "Persp: back to perspective".into())?;
    press(&mut s, egui::Key::O);
    let o_on = s.ed.cam.ortho;
    press(&mut s, egui::Key::O);
    check(o_on && !s.ed.cam.ortho, "O toggles orthographic".into())?;
    for (q, want) in [("orthographic", true), ("perspective", false)] {
        s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
        s.frames_with(1, vec![egui::Event::Text(q.into())]);
        s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        check(s.ed.cam.ortho == want, format!("Cmd-K '{q}'"))?;
    }
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("right view".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    check(s.ed.ui.view == Some(View::Right), "Cmd-K 'Right view'".into())?;
    s.ui_click("view-front")?;
    check(s.ed.ui.view == Some(View::Front), "the flyout's Front button".into())?;
    saved_views(&mut s, dir)?;
    press(&mut s, egui::Key::Escape);
    check(!s.ed.ui.view_panel, "Escape closes the View flyout".into())?;
    Ok(())
}

/// The View flyout's saved views, with the flyout open on a new scene that has none: a click
/// on an empty slot saves the view there as one undo step, a click on a full slot brings the
/// camera back to it, Save and then a full slot saves over it, Escape cancels Save, Cmd-K
/// arms Save and opens the saved views, and undo empties the slot again.
fn saved_views(s: &mut Shot, dir: &Path) -> Result<(), String> {
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let command = |s: &mut Shot, q: &str| {
        s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
        s.frames_with(1, vec![egui::Event::Text(q.into())]);
        s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    };
    // Where the view looks from and along, at three points: equal for equal views, whatever
    // turn of the yaw holds it.
    let look = |s: &Shot| {
        let (w, h) = (s.ed.width as f32, s.ed.height as f32);
        [[w / 2.0, h / 2.0], [10.0, 10.0], [w - 10.0, h - 10.0]].map(|[x, y]| s.ed.cam.ray(x, y, w, h))
    };
    let same = |a: &[(glam::Vec3, glam::Vec3); 3], b: &[(glam::Vec3, glam::Vec3); 3]| {
        a.iter().zip(b).all(|((o, d), (p, e))| (*o - *p).length() < 1e-2 && (*d - *e).length() < 1e-4)
    };
    let orbit = |s: &mut Shot| {
        s.ed.cam.yaw += 1.3;
        s.ed.cam.pitch = -0.3;
        s.ed.cam.distance *= 1.6;
        s.ed.cam.target += glam::Vec3::new(3.0, -2.0, 5.0);
        s.ed.cam.ortho = !s.ed.cam.ortho;
        s.frames(2);
    };
    let toast = |s: &Shot| s.ed.ui.toast_text().unwrap_or("").to_string();
    check(
        s.ed.scene.saved_views().is_empty()
            && (1..=10).all(|n| s.ed.ui.hits.contains_key(format!("view-slot-{n}").as_str()))
            && s.ed.ui.hits.contains_key("view-save")
            && !s.ed.ui.saved_views.iter().any(|f| *f),
        "the View flyout shows the ten view slots and Save, all empty on a new scene".into(),
    )?;
    let position = s.ed.scene.history().position();
    let first = look(s);
    s.ui_click("view-slot-3")?;
    check(
        s.ed.ui.saved_views[2]
            && s.ed.scene.saved_view(2).is_some()
            && s.ed.scene.cameras.len() == 1
            && s.ed.scene.history().position() > position
            && toast(s) == "Saved the view as view 3",
        format!("a click on empty slot 3 saves the view there as one undo step: {}", toast(s)),
    )?;
    let saved_at = s.ed.scene.history().position();
    orbit(s);
    let moved = !same(&look(s), &first);
    s.ui_click("view-slot-3")?;
    check(
        moved && same(&look(s), &first) && s.ed.scene.history().position() == saved_at,
        "after an orbit, a click on slot 3 brings the camera back to the saved view, no undo step".into(),
    )?;
    s.ui_click("view-save")?;
    let armed = s.ed.ui.save_view_pick;
    s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
    check(
        armed && !s.ed.ui.save_view_pick && s.ed.ui.view_panel,
        "Save arms saving into a slot, Escape cancels it and keeps the flyout".into(),
    )?;
    orbit(s);
    let second = look(s);
    s.ui_click("view-save")?;
    s.ui_click("view-slot-3")?;
    let over = !s.ed.ui.save_view_pick && s.ed.scene.history().position() > saved_at;
    orbit(s);
    s.ui_click("view-slot-3")?;
    check(
        over && same(&look(s), &second) && s.ed.scene.cameras.len() == 1,
        "Save then slot 3 saves the view over it, and slot 3 now goes to the new view".into(),
    )?;
    command(s, "save view to a slot");
    let cmd_armed = s.ed.ui.save_view_pick && s.ed.ui.view_panel;
    orbit(s);
    s.frames(2);
    s.save_png(&dir.join("app-2x-view-saved.png"))?;
    s.ui_click("view-slot-10")?;
    check(
        cmd_armed
            && s.ed.ui.saved_views[9]
            && s.ed.scene.saved_view(9).is_some()
            && toast(s) == "Saved the view as view 10",
        "Cmd-K Save view to a slot… opens the flyout armed, and slot 10 takes the view".into(),
    )?;
    s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
    let closed = !s.ed.ui.view_panel;
    command(s, "saved views");
    check(
        closed && s.ed.ui.view_panel && !s.ed.ui.save_view_pick,
        "Cmd-K Saved views opens the View flyout, not armed".into(),
    )?;
    s.ed.undo();
    s.frames(2);
    let ten_gone = !s.ed.ui.saved_views[9] && s.ed.scene.saved_view(9).is_none();
    s.ed.undo();
    s.ui_click("view-slot-3")?;
    let back = same(&look(s), &first);
    s.ed.undo();
    s.frames(2);
    check(
        ten_gone && back && s.ed.scene.cameras.is_empty() && !s.ed.ui.saved_views[2],
        "undo takes back slot 10, then the save over slot 3, then slot 3".into(),
    )?;
    Ok(())
}

/// The camera: pan and zoom cannot lose the scene, every way back (`.`, Home, the camera
/// bar's buttons, Cmd-K) brings it into view from a lost camera, and the bar's zoom,
/// projection and views, the trackpad pinch, Space-drag pan, X-click and the hint bar work.
fn camera(dir: &Path, scene: Option<&Path>) -> Result<(), String> {
    use vxr_render::{
        View,
        camera::{HOME, MAX_ZOOM_OUT},
    };
    let (scene, name) = match scene {
        Some(p) => crate::native::open(p)?,
        None => {
            let mut s = Scene::new(NEW_SIZE);
            s.edit(
                (40..88)
                    .flat_map(|x| (0..6).flat_map(move |y| (40..88).map(move |z| ([x, y, z], 12))))
                    .collect::<Vec<_>>(),
            );
            (s, "Untitled".into())
        }
    };
    let mut s = Shot::new(scene, &name, 2.0)?;
    s.frames(3);
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let press = |s: &mut Shot, k, m| s.frames_with(2, vec![key(k, m)]);
    let cmdk = |s: &mut Shot, q: &str| {
        s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
        s.frames_with(1, vec![egui::Event::Text(q.into())]);
        s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    };
    let (shown, tall) = s.ed.scene_in_view();
    check(
        shown > 0.999 && tall > 0.3,
        format!("opened: the scene is in view ({shown:.2} shown, {tall:.2} of the height)"),
    )?;
    let framed = s.ed.cam.distance;
    let (lo, hi) = s.ed.scene.map.occupied_bounds().ok_or("no voxels")?;
    let (lo, hi) = (glam::Vec3::from(lo.map(|v| v as f32)), glam::Vec3::from(hi.map(|v| v as f32)));
    // The camera stays inside the model's bounds (with any voxels outside them), at most
    // MAX_ZOOM_OUT times the distance whose view holds their bounding sphere.
    let size = glam::UVec3::from(s.ed.scene.map.size_voxels()).as_vec3();
    let (blo, bhi) = (lo.min(glam::Vec3::ZERO), hi.max(size));
    let far = (bhi - blo).length() * 0.5 / (s.ed.cam.fov_y * 0.5).sin() * MAX_ZOOM_OUT;
    let mid = [s.ed.width as f32 / 2.0, s.ed.height as f32 / 2.0];
    let drag = |s: &mut Shot, b: Button, d: [f32; 2], steps: usize| {
        s.ed.pointer_moved(Some(mid));
        s.ed.button(b, true, false);
        for k in 1..=steps {
            s.ed.pointer_moved(Some([mid[0] + d[0] * k as f32, mid[1] + d[1] * k as f32]));
        }
        s.ed.button(b, false, false);
    };

    // What used to lose the scene: pan far away, zoom far out, orbit, pan and zoom again.
    let v0 = s.voxels();
    for _ in 0..6 {
        drag(&mut s, Button::Middle, [60.0, 25.0], 40);
        s.ed.pointer_moved(Some([mid[0] * 0.2, mid[1] * 0.3]));
        s.ed.scroll(-40.0);
        drag(&mut s, Button::Right, [35.0, 6.0], 10);
        s.hold(egui::Modifiers::SHIFT);
        drag(&mut s, Button::Right, [-50.0, 40.0], 40);
        s.hold(egui::Modifiers::NONE);
    }
    s.frames(2);
    let (shown, tall) = s.ed.box_in_view(blo, bhi);
    let t = s.ed.cam.target;
    check(
        t.cmpge(blo).all() && t.cmple(bhi).all() && s.voxels() == v0,
        format!("pan and zoom keep the orbit point inside the model's bounds ({t:.0})"),
    )?;
    check(
        s.ed.cam.distance <= far * 1.001 && shown > 0.999 && tall > 0.15,
        format!(
            "zooming out stops at {:.1}x the framing: the bounds stay in view ({shown:.2} shown, {tall:.2} of the height)",
            s.ed.cam.distance / framed
        ),
    )?;

    // A lost camera, as panning and zooming reached before the bounds: every way back works.
    let lose = |s: &mut Shot| {
        s.ed.cam.target += glam::Vec3::new(9000.0, 2500.0, -7000.0);
        s.ed.cam.distance *= 60.0;
        s.ed.cam.yaw += 2.0;
        s.frames(1);
    };
    lose(&mut s);
    let (shown, tall) = s.ed.scene_in_view();
    check(shown < 0.01 || tall < 0.02, format!("a lost camera: {shown:.2} shown, {tall:.2} of the height"))?;
    s.save_png(&dir.join("app-2x-camera-lost.png"))?;
    // Panning and zooming further out from there is held, never jumps back.
    let (t, d) = (s.ed.cam.target, s.ed.cam.distance);
    drag(&mut s, Button::Middle, [80.0, 0.0], 10);
    s.ed.scroll(-10.0);
    check(
        (s.ed.cam.target - t).length() <= (t - (blo + bhi) * 0.5).length() && s.ed.cam.distance == d,
        "from a lost camera pan and zoom do not go further out".into(),
    )?;
    let back = |s: &Shot, what: &str| {
        let (shown, tall) = s.ed.scene_in_view();
        check(
            shown > 0.999 && tall > 0.3,
            format!("{what} brings the scene back ({shown:.2} shown, {tall:.2} of the height)"),
        )
    };
    let yaw = s.ed.cam.yaw;
    press(&mut s, egui::Key::Period, egui::Modifiers::NONE);
    back(&s, ".")?;
    check((s.ed.cam.yaw - yaw).abs() < 1e-6, "framing (.) keeps the angle".into())?;
    lose(&mut s);
    s.ui_click("nav-frame")?;
    back(&s, "the camera bar's Frame scene")?;
    lose(&mut s);
    cmdk(&mut s, "frame scene");
    back(&s, "Cmd-K 'Frame scene'")?;
    lose(&mut s);
    s.ed.cam.ortho = true;
    press(&mut s, egui::Key::Home, egui::Modifiers::NONE);
    back(&s, "Home (reset camera)")?;
    check(
        (s.ed.cam.yaw, s.ed.cam.pitch) == HOME && !s.ed.cam.ortho,
        "Reset camera: the starting angle in perspective".into(),
    )?;
    lose(&mut s);
    s.ui_click("nav-reset")?;
    back(&s, "the camera bar's Reset camera")?;
    lose(&mut s);
    cmdk(&mut s, "reset camera");
    back(&s, "Cmd-K 'Reset camera'")?;

    // Frame selection: the bar's button is off until something is selected.
    check(s.ed.ui.selected == 0, "nothing selected".into())?;
    let c = ((lo + hi) * 0.5).as_ivec3();
    let cells: Vec<[i32; 3]> = (-12..12)
        .flat_map(|x| (-12..12).flat_map(move |y| (-12..12).map(move |z| [c.x + x, c.y + y, c.z + z])))
        .collect();
    s.ed.scene.select(cells, vxr_core::select::Mode::Replace);
    s.frames(1);
    let (slo, shi) = s.ed.scene.selection_bounds().ok_or("nothing selected")?;
    lose(&mut s);
    s.ui_click("nav-frame-sel")?;
    let (slo, shi) = (glam::IVec3::from(slo).as_vec3(), glam::IVec3::from(shi).as_vec3() + 1.0);
    let (shown, tall) = s.ed.box_in_view(slo, shi);
    check(
        shown > 0.999 && tall > 0.5,
        format!("the camera bar's Frame selection fills the view with it ({shown:.2} shown, {tall:.2} of the height)"),
    )?;
    lose(&mut s);
    cmdk(&mut s, "frame selection");
    let (shown, tall) = s.ed.box_in_view(slo, shi);
    check(shown > 0.999 && tall > 0.5, "Cmd-K 'Frame selection'".into())?;
    s.ed.scene.select(Vec::new(), vxr_core::select::Mode::Replace);
    press(&mut s, egui::Key::Home, egui::Modifiers::NONE);

    // Zoom: Cmd-= / Cmd-- step about the middle (the bar has no zoom buttons: the wheel and a
    // pinch zoom); a pinch zooms too.
    let d = s.ed.cam.distance;
    check(
        !s.ed.ui.hits.contains_key("nav-zoom-in") && !s.ed.ui.hits.contains_key("nav-frame-sel"),
        "the camera bar has no zoom buttons, and Frame selection only with a selection".into(),
    )?;
    press(&mut s, egui::Key::Equals, egui::Modifiers::COMMAND);
    let d1 = s.ed.cam.distance;
    press(&mut s, egui::Key::Minus, egui::Modifiers::COMMAND);
    check(
        d1 < d * 0.8 && (s.ed.cam.distance - d).abs() < d * 1e-3 && s.ed.ui.size == 1,
        "Cmd-= and Cmd-- zoom (the brush size stays)".into(),
    )?;
    cmdk(&mut s, "zoom in");
    check(s.ed.cam.distance < d * 0.8, "Cmd-K 'Zoom in'".into())?;
    cmdk(&mut s, "zoom out");
    s.ed.pointer_moved(Some(mid));
    s.ed.pinch(0.5);
    check(s.ed.cam.distance < d * 0.8, format!("a trackpad pinch zooms in ({:.0})", s.ed.cam.distance))?;
    s.ed.pinch(-0.9);
    check(s.ed.cam.distance <= far * 1.001, "a pinch out stops at the same limit".into())?;
    press(&mut s, egui::Key::Home, egui::Modifiers::NONE);

    // Projection and views from the bar.
    s.ui_click("nav-proj")?;
    check(s.ed.cam.ortho, "the bar's Persp button turns orthographic on".into())?;
    s.ui_click("nav-proj")?;
    check(!s.ed.cam.ortho, "and back to perspective".into())?;
    // Where the flyout opens: below the bar (over the render corner) if it ends on screen, else
    // above the bar if it clears the top bar, else left of the bar; never over the top bar or the
    // palette, always on screen.
    fn flyout_at(s: &mut Shot, corner: bool) -> Result<&'static str, String> {
        let points = (s.ed.width as f32 / s.ed.ppp, s.ed.height as f32 / s.ed.ppp);
        let hit = |s: &Shot, n: &str| s.ed.ui.hits.get(n).copied().ok_or(format!("no {n} at {points:?}"));
        let (flyout, nav, palette, top) = (
            hit(s, "view-flyout")?,
            hit(s, "nav")?,
            s.ed.ui.hits.get("palette").copied().unwrap_or(egui::Rect::NOTHING),
            hit(s, "undo")?,
        );
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(points.0, points.1));
        let at = if flyout.top() > nav.bottom() {
            "below"
        } else if flyout.bottom() < nav.top() {
            "above"
        } else {
            "beside"
        };
        check(
            s.ed.ui.view_panel
                && s.ed.ui.hits.contains_key("render") == corner
                && screen.contains_rect(flyout)
                && !flyout.intersects(nav)
                && !flyout.intersects(palette)
                && !flyout.intersects(top)
                && (at != "beside" || flyout.right() < nav.left()),
            format!(
                "at {}x{} (render corner {}) the View flyout opens {at} the bar, on screen, clear of the palette and the top bar",
                points.0,
                points.1,
                if corner { "shown" } else { "hidden" }
            ),
        )?;
        Ok(at)
    }
    s.ui_click("nav-views")?;
    check(
        flyout_at(&mut s, true)? == "above",
        "at the default 1280x800 with the render corner shown it opens above the bar".into(),
    )?;
    for (points, corner, want) in [
        ((1440, 1100), true, "above"),
        ((1280, 1000), false, "above"),
        ((1024, 700), true, "above"),
        ((900, 520), true, "above"),
        ((900, 420), true, "beside"),
    ] {
        let mut t = Shot::sized(Scene::new(NEW_SIZE), "Untitled", 1.0, points)?;
        t.ed.ui.show_render = corner;
        t.frames(3);
        t.ui_click("nav-views")?;
        let at = flyout_at(&mut t, corner)?;
        check(at == want, format!("at {}x{} it opens {want} the bar ({at})", points.0, points.1))?;
    }
    s.ui_click("view-front")?;
    check(s.ed.ui.view == Some(View::Front), "its Front button".into())?;
    s.ui_click("view-iso")?;
    s.frames(2);
    s.save_png(&dir.join("app-2x-camera.png"))?;
    press(&mut s, egui::Key::Escape, egui::Modifiers::NONE);
    check(!s.ed.ui.view_panel, "Escape closes it".into())?;
    // Hover: a tooltip with the shortcut (shown in the screenshot), above the button.
    let at = s.at("nav-frame")?;
    s.frames_with(3, vec![egui::Event::PointerMoved(at)]);
    let tip = s.ed.ui.hits.get("nav-tip").copied().ok_or("no tooltip")?;
    check(tip.bottom() < at.y, "the Frame scene tooltip shows above its button".into())?;
    s.save_png(&dir.join("app-2x-camera-tip.png"))?;
    s.frames_with(1, vec![egui::Event::PointerGone]);
    press(&mut s, egui::Key::Home, egui::Modifiers::NONE);

    // Space-drag pans as in MagicaVoxel (no edit), and the hint bar shows the camera moves.
    let (t, yaw, v) = (s.ed.cam.target, s.ed.cam.yaw, s.voxels());
    s.ed.space = true;
    s.frames(1);
    check(s.ed.ui.camera_hints, "holding Space shows the camera moves in the hint bar".into())?;
    s.save_png(&dir.join("app-2x-camera-hints.png"))?;
    drag(&mut s, Button::Left, [-4.0, 3.0], 20);
    s.ed.space = false;
    s.frames(1);
    check(
        (s.ed.cam.target - t).length() > 1.0 && s.ed.cam.yaw == yaw && s.voxels() == v && !s.ed.ui.camera_hints,
        "Space-drag pans, keeping the angle and the voxels".into(),
    )?;

    // X-click: orbit around the voxel clicked, which moves to the middle of the view.
    press(&mut s, egui::Key::Home, egui::Modifiers::NONE);
    let p = s.top_face_pixel([mid[0] + 300.0, mid[1] + 120.0])?;
    s.frames_with(
        1,
        vec![egui::Event::Key {
            key: egui::Key::X,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    s.stroke(p, &[]);
    s.frames_with(
        1,
        vec![egui::Event::Key {
            key: egui::Key::X,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    let (w, h) = (s.ed.width as f32, s.ed.height as f32);
    let c = s.ed.cam.view_proj(w / h).project_point3(s.ed.cam.target);
    let moved = (s.ed.cam.target - ((lo + hi) * 0.5)).length();
    check(
        s.voxels() == v && c.x.abs() < 1e-3 && c.y.abs() < 1e-3 && moved > 4.0,
        format!("X-click orbits around the voxel clicked ({:.0}), no edit", s.ed.cam.target),
    )?;

    // One voxel in large bounds: framing fits the voxel, but zooming in toward it does not
    // trap the camera there; zoom-out and pan still reach the whole bounds.
    let mut one = Scene::new(NEW_SIZE);
    let at = glam::Vec3::new(100.5, 0.5, 100.5);
    one.edit(vec![([100, 0, 100], 12)]);
    let mut s = Shot::new(one, "Untitled", 2.0)?;
    s.frames(2);
    let framed = s.ed.cam.distance;
    s.ed.pointer_moved(Some(mid));
    s.ed.scroll(3.0);
    let near = s.ed.cam.distance;
    for _ in 0..10 {
        s.ed.scroll(-10.0);
    }
    let out = s.ed.cam.distance;
    drag(&mut s, Button::Middle, [-40.0, -10.0], 30);
    let t = s.ed.cam.target;
    let size = glam::UVec3::from(NEW_SIZE).as_vec3();
    check(
        near < framed && out > 9.0 * 10.0,
        format!("one voxel: framed at {framed:.0}, zoomed in to {near:.0}, out to {out:.0} voxels"),
    )?;
    check(
        (t - at).length() > 20.0 && t.cmpge(glam::Vec3::ZERO).all() && t.cmple(size).all(),
        format!("one voxel: a pan moves over the bounds, away from it ({t:.0})"),
    )?;
    Ok(())
}

/// The live render corner: it shows, converges, follows an edit without restarting, and
/// Cmd-K hides it.
fn render(s: &mut Shot, dir: &Path) -> Result<(), String> {
    s.frames(2);
    let rect = s.ed.ui.hits.get("render").copied();
    check(rect.is_some(), "the render corner is on screen".into())?;
    let restarts = s.ed.preview.restarts;
    for _ in 0..200 {
        s.frames(1);
        if s.ed.preview.samples() >= 16.0 {
            break;
        }
    }
    let spp = s.ed.preview.samples();
    check(spp >= 16.0, format!("the render corner reaches {spp:.0} spp"))?;
    let img = pollster::block_on(s.ed.preview.read(&s.ed.gpu.device, &s.ed.gpu.queue));
    let lum: Vec<u32> = img.as_chunks::<4>().0.iter().map(|p| p[0] as u32 + p[1] as u32 + p[2] as u32).collect();
    let (lo, hi) = (lum.iter().min().unwrap(), lum.iter().max().unwrap());
    check(hi - lo > 200, format!("the path-traced image has light and shadow (sum of RGB {lo} to {hi})"))?;
    s.save_png(&dir.join("app-2x-render.png"))?;

    s.tool(Tool::Add, Shape::Voxel);
    let mid = [s.ed.width as f32 / 2.0, s.ed.height as f32 / 2.0];
    let p = s.top_face_pixel(mid)?;
    s.stroke(p, &[]);
    s.frames(1);
    check(
        s.ed.preview.restarts == restarts && s.ed.preview.last_rows > 0,
        format!("an edit resets only nearby pixels ({} full restarts)", s.ed.preview.restarts - restarts),
    )?;
    s.ed.undo();

    full_render(s, dir)?;
    render_panel(s, dir)?;

    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("render preview".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    check(!s.ed.ui.show_render && !s.ed.ui.hits.contains_key("render"), "Cmd-K hides the render corner".into())?;
    // Nothing moves with the corner hidden, so the window may sleep until input once the toast is gone; sampling or a
    // pending edit asks for the next frame at once.
    s.frames(150);
    check(
        s.ed.repaint_after().is_none(),
        format!("a still editor with the corner hidden owes no frame ({:?})", s.ed.repaint_after()),
    )?;
    // A toast set between frames (the window's answer to an agent's save) is drawn without waiting for input.
    s.ed.ui.toast(&s.ed.ctx, "Saved");
    check(
        s.ed.repaint_after() == Some(std::time::Duration::ZERO),
        format!("a toast set between frames asks for the frame that shows it ({:?})", s.ed.repaint_after()),
    )?;
    s.frames(3);
    check(
        s.ed.repaint_after() != Some(std::time::Duration::ZERO),
        format!("a drawn toast only asks to be cleared when it ends ({:?})", s.ed.repaint_after()),
    )?;
    s.ed.ui.show_render = true;
    s.frames(2);
    check(
        s.ed.repaint_after() == Some(std::time::Duration::ZERO),
        format!("the corner still sampling asks for the next frame ({:?})", s.ed.repaint_after()),
    )?;
    Ok(())
}

/// The full render view: a click on the corner swaps the path-traced image into the whole
/// view at one pixel per point, edits still reach it without a restart, and its chip, Cmd-K
/// and Escape swap it back to the 640x360 corner.
fn full_render(s: &mut Shot, dir: &Path) -> Result<(), String> {
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let points = (s.ed.width as f32 / s.ed.ppp, s.ed.height as f32 / s.ed.ppp);
    let size = (points.0.round() as u32, points.1.round() as u32);
    s.ui_click("render")?;
    let rect = s.ed.ui.hits.get("render").copied().unwrap_or(egui::Rect::NOTHING);
    check(
        s.ed.ui.full_render
            && (s.ed.preview.width, s.ed.preview.height) == size
            && rect.width() == points.0
            && rect.height() == points.1,
        format!(
            "a click on the corner fills the view: a {}x{} preview over {:.0}x{:.0} points",
            s.ed.preview.width,
            s.ed.preview.height,
            rect.width(),
            rect.height()
        ),
    )?;
    for _ in 0..400 {
        s.frames(1);
        if s.ed.preview.samples() >= 8.0 {
            break;
        }
    }
    let spp = s.ed.preview.samples();
    // The middle of the view on screen is the middle of the preview image.
    let (dev, queue) = (&s.ed.gpu.device, &s.ed.gpu.queue);
    let img = pollster::block_on(s.ed.preview.read(dev, queue));
    let screen = pollster::block_on(read_texture(dev, queue, &s.target));
    // Mean colour of a 32-point square at the middle, in the image and on screen (BGRA).
    let mean = |px: &[u8], w: u32, h: u32, scale: u32, bgr: bool| {
        let mut sum = [0u64; 3];
        let n = 32 * scale;
        for y in h / 2 - n / 2..h / 2 + n / 2 {
            for x in w / 2 - n / 2..w / 2 + n / 2 {
                let i = ((y * w + x) * 4) as usize;
                for c in 0..3 {
                    sum[c] += px[i + if bgr { 2 - c } else { c }] as u64;
                }
            }
        }
        sum.map(|v| (v / (n * n) as u64) as u8)
    };
    let ppp = s.ed.ppp.round() as u32;
    let (rgb, bgr) = (mean(&img, size.0, size.1, 1, false), mean(&screen, s.ed.width, s.ed.height, ppp, true));
    let near = (0..3).all(|i| (rgb[i] as i32 - bgr[i] as i32).abs() <= 4);
    check(
        spp >= 8.0 && near,
        format!(
            "the full view converges ({spp:.0} spp) and shows the preview: {rgb:?} in the image, {bgr:?} on screen"
        ),
    )?;
    s.save_png(&dir.join("app-2x-render-full.png"))?;
    let restarts = s.ed.preview.restarts;
    let before = s.voxels();
    s.tool(Tool::Add, Shape::Voxel);
    let mid = [s.ed.width as f32 / 2.0, s.ed.height as f32 / 2.0];
    let p = s.top_face_pixel(mid)?;
    s.stroke(p, &[]);
    s.frames(1);
    check(
        s.voxels() == before + 1 && s.ed.preview.restarts == restarts && s.ed.preview.last_rows > 0,
        "an edit in the full view adds its voxel and resets only nearby pixels".into(),
    )?;
    s.ed.undo();
    s.ui_click("render-full")?;
    s.frames(1);
    let corner = (s.ed.preview.width, s.ed.preview.height);
    let back = s.ed.ui.hits.get("render").map(|r| r.width());
    check(
        !s.ed.ui.full_render && corner == (640, 360) && back == Some(208.0),
        format!("its chip swaps back to the corner: a {}x{} preview", corner.0, corner.1),
    )?;
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("full render".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    let on = s.ed.ui.full_render && s.ed.preview.width == size.0;
    s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
    check(
        on && !s.ed.ui.full_render && s.ed.preview.width == 640,
        "Cmd-K Full render view fills the view and Escape swaps back".into(),
    )?;
    Ok(())
}

/// Materials through the colour editor's Material tab: Cmd-K opens it, the type buttons and
/// sliders set the current slot's material as one undo step each, the render corner restarts
/// and shows it, it saves to MATL chunks and reopens, and undo restores the file's materials.
fn materials(s: &mut Shot, dir: &Path) -> Result<(), String> {
    use vxr_core::material::Kind;
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let start = s.ed.scene.materials;
    // The most used slot, so the change shows.
    let slot = (1..=255u8).max_by_key(|&i| s.ed.scene.map.counts[i as usize]).unwrap_or(1);
    s.ed.ui.slot = slot;
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("edit material".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    check(s.ed.ui.hits.contains_key("mt1"), "Cmd-K Edit material opens the Material tab".into())?;
    let restarts = s.ed.preview.restarts;
    s.ui_click("mt1")?;
    let m = s.ed.scene.materials[slot as usize];
    check(
        m.kind == Kind::Metal && s.ed.preview.restarts > restarts && s.ed.ui.hits.contains_key("mat-rough"),
        format!("Metal: slot {slot} is metal and the render corner restarted"),
    )?;
    let r = s.ed.ui.hits["mat-rough"];
    s.ui_drag(r.center(), egui::pos2(r.left() - 20.0, r.center().y), egui::Modifiers::NONE);
    let rough = s.ed.scene.materials[slot as usize].rough;
    s.ed.undo();
    let undone = s.ed.scene.materials[slot as usize];
    s.ed.undo();
    let diffuse = s.ed.scene.materials[slot as usize].kind;
    s.ed.redo();
    s.ed.redo();
    check(
        rough == 0.0
            && undone == m
            && diffuse == start[slot as usize].kind
            && s.ed.scene.materials[slot as usize].rough == 0.0,
        format!("roughness slider drag: {rough}, one undo step (back to {:.2}), the type one more", undone.rough),
    )?;
    // Glass and emissive on two other used slots.
    let mut used: Vec<u8> = (1..=255u8).filter(|&i| i != slot && s.ed.scene.map.counts[i as usize] > 0).collect();
    used.sort_by_key(|&i| std::cmp::Reverse(s.ed.scene.map.counts[i as usize]));
    for (k, name, want) in [(0, "mt2", Kind::Glass), (1, "mt3", Kind::Emit)] {
        let Some(&other) = used.get(k) else { break };
        s.ed.ui.slot = other;
        s.frames(1);
        s.ui_click(name)?;
        let got = s.ed.scene.materials[other as usize].kind;
        check(got == want, format!("{}: slot {other} is {:?}", want.name(), got))?;
    }
    // Glass attenuation dragged full; plastic on a third slot, its specular dragged off and undone.
    if let Some(&glass) = used.first() {
        s.ed.ui.slot = glass;
        s.frames(1);
        let r = *s.ed.ui.hits.get("mat-att").ok_or("no Attenuation slider on glass")?;
        let restarts = s.ed.preview.restarts;
        s.ui_drag(r.center(), egui::pos2(r.right() + 20.0, r.center().y), egui::Modifiers::NONE);
        let att = s.ed.scene.materials[glass as usize].att;
        check(
            att == 1.0 && s.ed.preview.restarts > restarts,
            format!("glass attenuation slider drag: {att}, the render corner restarted"),
        )?;
    }
    if let Some(&other) = used.get(2) {
        s.ed.ui.slot = other;
        s.frames(1);
        s.ui_click("mt4")?;
        let m = s.ed.scene.materials[other as usize];
        let r = *s.ed.ui.hits.get("mat-spec").ok_or("no Specular slider on plastic")?;
        s.ui_drag(r.center(), egui::pos2(r.left() - 20.0, r.center().y), egui::Modifiers::NONE);
        let spec = s.ed.scene.materials[other as usize].spec;
        s.ed.undo();
        let undone = s.ed.scene.materials[other as usize];
        check(
            m.kind == Kind::Plastic && spec == 0.0 && undone == m && m.spec == 1.0,
            format!(
                "Plastic: slot {other} is plastic, specular drag to {spec} and one undo step back to {}",
                undone.spec
            ),
        )?;
    }
    for _ in 0..90 {
        s.frames(1);
    }
    s.save_png(&dir.join("app-2x-material.png"))?;
    // Saved as MATL chunks, read back the same.
    let bytes = s.ed.scene.to_vox()?;
    let back = Scene::from_vox(&bytes)?;
    let raw = vxr_vox::RawFile::parse(&bytes).map_err(|e| e.to_string())?;
    let n = raw.chunks.iter().filter(|c| c.is(b"MATL")).count();
    let changed = (1..256).filter(|&i| back.materials[i] != start[i]).count();
    check(
        back.materials == s.ed.scene.materials && changed >= 1,
        format!("save and reopen: {changed} changed materials in {n} MATL chunks"),
    )?;
    while s.ed.scene.materials != start && s.ed.scene.history().can_undo() {
        s.ed.undo();
    }
    s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
    check(
        s.ed.scene.materials == start && s.ed.ui.color_edit.is_none(),
        "undo restores every material; Escape closes the editor".into(),
    )?;
    s.ed.ui.slot = 1;
    s.frames(2);
    Ok(())
}

/// The Render panel through egui input on the drawn UI: R opens it, each setting reaches the
/// path tracer (exposure, gamma and vignette without a restart), Export PNG renders and reads back a PNG at the
/// chosen size, Cmd-K starts an export and the panel's button cancels it, Escape closes it.
fn render_panel(s: &mut Shot, dir: &Path) -> Result<(), String> {
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    s.frames_with(2, vec![key(egui::Key::R, egui::Modifiers::NONE)]);
    check(s.ed.ui.render_panel && s.ed.ui.hits.contains_key("rs-export"), "R opens the Render panel".into())?;
    let left = |s: &Shot, name: &str| s.ed.ui.hits.get(name).map(|r| egui::pos2(r.left(), r.center().y));
    let right = |s: &Shot, name: &str| s.ed.ui.hits.get(name).map(|r| egui::pos2(r.right(), r.center().y));
    // Let the corner converge first so the exposure change hits a converged image.
    s.ed.ui.render.spp = 0;
    s.frames(40);
    let restarts = s.ed.preview.restarts;
    let (from, to) = (s.at("rs-exposure")?, left(s, "rs-exposure").unwrap());
    s.ui_drag(from, to, egui::Modifiers::NONE);
    let l = s.ed.preview.lighting;
    check(
        (l.exposure - 0.125).abs() < 1e-3 && s.ed.preview.restarts == restarts && s.ed.preview.max_spp == 64,
        format!(
            "exposure slider: x{:.3}, no restart; Samples 64 stops the corner at {}",
            l.exposure, s.ed.preview.max_spp
        ),
    )?;
    s.ed.ui.render.exposure_ev = 0.0;
    s.frames(2);
    let (from, to) = (s.at("rs-gamma")?, right(s, "rs-gamma").unwrap());
    s.ui_drag(from, to, egui::Modifiers::NONE);
    let (from, to) = (s.at("rs-vignette")?, right(s, "rs-vignette").unwrap());
    s.ui_drag(from, to, egui::Modifiers::NONE);
    let l = s.ed.preview.lighting;
    check(
        (l.gamma - 3.0).abs() < 1e-3 && (l.vignette - 1.0).abs() < 1e-3 && s.ed.preview.restarts == restarts,
        format!("gamma and vignette sliders: gamma {:.2}, vignette {:.2}, no restart", l.gamma, l.vignette),
    )?;
    s.ed.ui.render.gamma = 2.2;
    s.ed.ui.render.vignette = 0.0;
    let sun = s.ed.preview.lighting.sun_dir;
    let (from, to) = (s.at("rs-sun-angle")?, right(s, "rs-sun-angle").unwrap());
    s.ui_drag(from, to, egui::Modifiers::NONE);
    let moved = s.ed.preview.lighting.sun_dir.angle_between(sun).to_degrees();
    check(
        moved > 15.0 && s.ed.preview.restarts > restarts,
        format!("sun direction slider: the sun moved {moved:.0}° and the corner restarted"),
    )?;
    s.type_into("rs-sun-color", "FF8040")?;
    let c = s.ed.preview.lighting.sun_color;
    check(c.x > 4.0 * c.z, format!("sun colour field: #FF8040 gives linear sun ({:.2}, {:.2}, {:.2})", c.x, c.y, c.z))?;
    s.ui_click("rs-sky-backdrop")?;
    let sky = s.ed.preview.lighting.sky_backdrop;
    let (from, to) = (s.at("rs-blur")?, right(s, "rs-blur").unwrap());
    s.ui_drag(from, to, egui::Modifiers::NONE);
    let ap = s.ed.preview.lighting.aperture;
    check(sky && ap > 0.0, format!("sky backdrop toggle on, depth of field slider: lens radius {ap:.1} voxels"))?;
    // Click to focus: the crosshair arms it and Escape cancels it, Cmd-K arms it again; a
    // click on nothing keeps it armed, and a click on a voxel near the bottom of the view puts
    // that voxel on the focus plane, uses no tool and makes no undo step.
    s.ui_click("rs-focus-pick")?;
    let armed = s.ed.ui.focus_pick;
    s.save_png(&dir.join("app-2x-focus-pick.png"))?;
    s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
    let cancelled = !s.ed.ui.focus_pick && s.ed.ui.render_panel;
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("focus on a point".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    check(
        armed && cancelled && s.ed.ui.focus_pick,
        "the Render panel's crosshair arms click to focus, Escape cancels it, Cmd-K Focus on a point… arms it".into(),
    )?;
    let (w, h) = (s.ed.width as f32, s.ed.height as f32);
    let (voxels, position) = (s.voxels(), s.ed.scene.history().position());
    let sky = (0..40).map(|k| [w * (0.05 + 0.0225 * k as f32), h * 0.12]).find(|&p| {
        s.ed.pointer_moved(Some(p));
        s.ed.cursor().is_none()
    });
    let Some(sky) = sky else { return check(false, "no empty pixel along the top of the view".into()) };
    s.ed.button(Button::Left, true, false);
    s.ed.button(Button::Left, false, false);
    s.frames(1);
    let missed = s.ed.ui.focus_pick && s.ed.ui.toast_text().is_some_and(|t| t.starts_with("Nothing there to focus on"));
    let p = s.top_face_pixel([w * 0.5, h * 0.8])?;
    let cell = s.ed.cursor().map(|t| t.voxel).unwrap_or_default();
    let want = vxr_app::render::focus_on(&s.ed.cam, cell).unwrap_or(0.0);
    s.ed.button(Button::Left, true, false);
    s.ed.button(Button::Left, false, false);
    s.frames(2);
    let got = s.ed.preview.lighting.focus;
    check(
        missed
            && !s.ed.ui.focus_pick
            && s.ed.ui.render.focus == want
            && want < 0.95
            && (got - want * s.ed.cam.distance).abs() < 1e-3
            && s.voxels() == voxels
            && s.ed.scene.history().position() == position
            && s.ed.ui.toast_text().is_some_and(|t| t.starts_with(&format!("Focus set to {want:.2}× target"))),
        format!(
            "a click on the sky at {sky:?} keeps it armed; a click on voxel {cell:?} at {p:?} sets the focus to \
             {want:.3}× target ({got:.1} voxels), with no edit and no undo step"
        ),
    )?;
    s.ed.ui.render.focus = 1.0;
    let restarts = s.ed.preview.restarts;
    s.ui_click("rs-physical-sky")?;
    s.frames(1);
    check(
        s.ed.preview.lighting.physical_sky && s.ed.preview.restarts > restarts,
        "physical sky toggle on: the sky follows the sun and the corner restarted".into(),
    )?;
    for _ in 0..60 {
        s.frames(1);
    }
    s.save_png(&dir.join("app-2x-render-panel.png"))?;
    s.ed.ui.render = vxr_app::render::RenderSettings { spp: 0, size: 0, ..Default::default() };
    s.frames(2);

    // Export at 1280x720, 64 spp.
    s.ui_click("rs-export")?;
    check(s.ed.export.is_some(), "Export PNG starts a 1280×720 render".into())?;
    let t0 = std::time::Instant::now();
    let (mut n, mut sample_ms) = (0, 0.0);
    while s.ed.exported.is_none() && n < 3000 {
        s.frames(1);
        // As a window's vsync would, keep the CPU at most a frame ahead of the GPU.
        let _ = s.ed.gpu.device.poll(wgpu::PollType::wait_indefinitely());
        n += 1;
        if let Some(x) = &s.ed.export {
            sample_ms = x.sample_ms().0;
        }
    }
    let Some((png, (w, h))) = s.ed.exported.take() else {
        return check(false, format!("the export did not finish in {n} frames"));
    };
    let mut r = png::Decoder::new(std::io::Cursor::new(&png)).read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; r.output_buffer_size().unwrap_or(0)];
    let info = r.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let lum: Vec<u32> = buf.as_chunks::<4>().0.iter().map(|p| p[0] as u32 + p[1] as u32 + p[2] as u32).collect();
    let (lo, hi) = (lum.iter().min().unwrap(), lum.iter().max().unwrap());
    check(
        (info.width, info.height) == (1280, 720) && (w, h) == (1280, 720) && hi - lo > 200,
        format!(
            "export PNG: {}×{}, {} KB, light and shadow ({lo} to {hi}), 64 spp in {n} frames, {:.2} s \
             ({sample_ms:.2} ms per sample)",
            info.width,
            info.height,
            png.len() / 1024,
            t0.elapsed().as_secs_f64()
        ),
    )?;
    std::fs::write(dir.join("render-export.png"), &png).map_err(|e| e.to_string())?;
    println!("wrote {}", dir.join("render-export.png").display());
    turntable(s, dir)?;

    // Cmd-K starts one, the panel's button cancels it.
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("export png".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    let started = s.ed.export.is_some();
    // An edit during the export reaches the corner once the export ends.
    let restarts = s.ed.preview.restarts;
    s.tool(Tool::Add, Shape::Voxel);
    let mid = [s.ed.width as f32 / 2.0, s.ed.height as f32 / 2.0];
    let p = s.top_face_pixel(mid)?;
    s.stroke(p, &[]);
    s.frames(1);
    s.ui_click("rs-export")?;
    s.frames(1);
    check(
        started && s.ed.export.is_none() && s.ed.preview.restarts > restarts,
        "Cmd-K Export PNG starts an export; the panel's button cancels it; an edit meanwhile restarts the corner"
            .into(),
    )?;
    s.ed.undo();
    s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
    check(!s.ed.ui.render_panel, "Escape closes the Render panel".into())?;
    s.ed.ui.render = Default::default();
    s.frames(2);
    Ok(())
}

/// The OBJ text's vertex and face counts and its faces' total area (each face a rectangle).
fn obj_stats(obj: &str) -> Result<(usize, usize, f64), String> {
    let v: Vec<[f64; 3]> = obj
        .lines()
        .filter_map(|l| l.strip_prefix("v "))
        .map(|l| {
            let n: Vec<f64> = l.split(' ').filter_map(|x| x.parse().ok()).collect();
            [n[0], n[1], n[2]]
        })
        .collect();
    let (mut faces, mut area) = (0, 0.0);
    for f in obj.lines().filter_map(|l| l.strip_prefix("f ")) {
        let c: Vec<usize> = f.split(' ').filter_map(|c| c.split('/').next()?.parse().ok()).collect();
        let p = |k: usize| v.get(c.get(k)?.checked_sub(1)?).copied();
        let (Some(a), Some(b), Some(d)) = (p(0), p(1), p(3)) else { return Err(format!("bad face: {f}")) };
        let (e1, e2) = ([b[0] - a[0], b[1] - a[1], b[2] - a[2]], [d[0] - a[0], d[1] - a[1], d[2] - a[2]]);
        let n = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
        area += (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        faces += 1;
    }
    Ok((v.len(), faces, area))
}

/// Faces of `voxels` with an empty cell beside them.
fn visible_faces(voxels: &std::collections::BTreeMap<[i32; 3], u8>) -> usize {
    let mut n = 0;
    for p in voxels.keys() {
        for a in 0..3 {
            for d in [-1, 1] {
                let mut q = *p;
                q[a] += d;
                n += !voxels.contains_key(&q) as usize;
            }
        }
    }
    n
}

/// A PNG as 160 by 90 cells of mean colour (8 by 8 pixels of a 1280 by 720 picture each), which
/// averages the path tracer's noise away so two pictures of one view compare as near equal.
fn cells_of(png: &[u8]) -> Result<Vec<[f32; 3]>, String> {
    let mut r = png::Decoder::new(std::io::Cursor::new(png)).read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; r.output_buffer_size().unwrap_or(0)];
    let info = r.next_frame(&mut buf).map_err(|e| e.to_string())?;
    if (info.width, info.height) != (1280, 720) {
        return Err(format!("a frame is {}×{}, not 1280×720", info.width, info.height));
    }
    let mut cells = vec![[0f32; 3]; 160 * 90];
    for (i, p) in buf.as_chunks::<4>().0.iter().enumerate() {
        let cell = &mut cells[(i / 1280 / 8) * 160 + (i % 1280) / 8];
        for c in 0..3 {
            cell[c] += p[c] as f32 / 64.0;
        }
    }
    Ok(cells)
}

/// Whether `turn` is the animated PNG of `frames`: the same pictures in order, each shown for
/// an equal share of the four seconds of a turn, looping for ever. Else what differs.
fn animates(turn: &[u8], frames: &[Vec<u8>]) -> Result<(), String> {
    let pixels = |png: &[u8]| -> Result<Vec<u8>, String> {
        let mut r = png::Decoder::new(std::io::Cursor::new(png)).read_info().map_err(|e| e.to_string())?;
        let mut buf = vec![0; r.output_buffer_size().unwrap_or(0)];
        r.next_frame(&mut buf).map_err(|e| e.to_string())?;
        Ok(buf)
    };
    let mut r = png::Decoder::new(std::io::Cursor::new(turn)).read_info().map_err(|e| e.to_string())?;
    let control = *r.info().animation_control().ok_or("the file is a still picture")?;
    if (control.num_frames as usize, control.num_plays) != (frames.len(), 0) {
        return Err(format!("{} frames played {} times", control.num_frames, control.num_plays));
    }
    let mut buf = vec![0; r.output_buffer_size().unwrap_or(0)];
    for (i, frame) in frames.iter().enumerate() {
        r.next_frame(&mut buf).map_err(|e| format!("frame {}: {e}", i + 1))?;
        let delay = r.info().frame_control().map(|f| (f.delay_num, f.delay_den));
        if delay != Some((4, frames.len() as u16)) {
            return Err(format!("frame {} is shown for {delay:?}", i + 1));
        }
        if buf != pixels(frame)? {
            return Err(format!("frame {} is not the picture of its file", i + 1));
        }
    }
    Ok(())
}

/// The mean difference of two [`cells_of`] pictures, in 8-bit levels.
fn cells_apart(a: &[[f32; 3]], b: &[[f32; 3]]) -> f32 {
    a.iter().zip(b).map(|(a, b)| (0..3).map(|c| (a[c] - b[c]).abs()).sum::<f32>()).sum::<f32>() / (a.len() * 3) as f32
}

/// Step frames until `done`, keeping the CPU at most a frame ahead of the GPU; false when
/// it did not happen in 20,000 frames.
fn wait_for(s: &mut Shot, done: impl Fn(&Shot) -> bool) -> bool {
    for _ in 0..20_000 {
        if done(s) {
            return true;
        }
        s.frames(1);
        let _ = s.ed.gpu.device.poll(wgpu::PollType::wait_indefinitely());
    }
    done(s)
}

/// The turntable export from the open Render panel: the frame count's control, the button
/// beside Export PNG, a full turn of the view in equal steps (its last frame against a single
/// render one step before the first view), the folder the host is handed, and Cmd-K.
fn turntable(s: &mut Shot, dir: &Path) -> Result<(), String> {
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    s.ui_click("rs-frames0")?;
    s.frames(1);
    s.host.clear();
    s.ui_click("rs-turntable")?;
    s.frames(1);
    check(
        s.ed.ui.render.frames == 0
            && s.ed.export.as_ref().and_then(|x| x.frame()) == Some((1, 8))
            && !s.ed.ui.hits.contains_key("rs-turntable")
            && s.ed.ui.toast_text() == Some("Rendering a turntable: 8 frames of 1280×720 at 64 spp"),
        format!(
            "8 frames and the Turntable button start a turntable, which takes the buttons' row ({:?})",
            s.ed.ui.toast_text()
        ),
    )?;
    wait_for(s, |s| s.ed.export.as_ref().and_then(|x| x.frame()).is_none_or(|f| f.0 >= 4));
    s.save_png(&dir.join("app-2x-render-turntable.png"))?;
    let t0 = std::time::Instant::now();
    wait_for(s, |s| s.ed.turned.is_some());
    let Some(frames) = s.ed.turned.clone() else {
        return check(false, "the turntable did not finish".into());
    };
    check(
        frames.len() == 8 && s.host.contains(&Action::Turned) && !s.host.contains(&Action::Exported),
        format!("it ends with {} frames for the host, not a PNG to save", frames.len()),
    )?;
    // One step before the first view, as a single render: the last frame of a full turn.
    let yaw = s.ed.cam.yaw;
    s.ed.cam.yaw = yaw - std::f32::consts::FRAC_PI_4;
    s.ed.start_export()?;
    wait_for(s, |s| s.ed.exported.is_some());
    s.ed.cam.yaw = yaw;
    let Some((single, _)) = s.ed.exported.take() else {
        return check(false, "the single render to compare with did not finish".into());
    };
    let want = cells_of(&single)?;
    let cells = frames.iter().map(|f| cells_of(f)).collect::<Result<Vec<_>, _>>()?;
    let apart: Vec<f32> = cells.iter().map(|c| cells_apart(c, &want)).collect();
    let others = apart[..7].iter().copied().fold(f32::MAX, f32::min);
    check(
        apart[7] < 1.0 && others > 4.0 * apart[7].max(0.25),
        format!(
            "the frames are one full turn in 8 equal steps: only the last equals the view one step before \
             the first (levels apart, by frame: {apart:.2?}; {:.1} s for the turn)",
            t0.elapsed().as_secs_f64()
        ),
    )?;
    for (i, f) in frames.iter().enumerate() {
        std::fs::write(dir.join(format!("render-turntable-{}.png", i + 1)), f).map_err(|e| e.to_string())?;
    }
    let mut p = Fake { cancel: true, ..Default::default() };
    run_action(&mut s.ed, &mut p, Action::Turned);
    let cancelled = p.embed.is_none() && s.ed.turned.is_none();
    p.cancel = false;
    s.ed.turned = Some(frames.clone());
    run_action(&mut s.ed, &mut p, Action::Turned);
    s.frames(2);
    let (folder, mut files) = p.embed.take().unwrap_or_default();
    let turn = files.pop().unwrap_or_default();
    let names: Vec<&str> = files.iter().map(|f| f.0.as_str()).collect();
    let stem = vxr_app::files::embed_stem(&s.ed.ui.scene_name);
    check(
        cancelled
            && folder == format!("{stem}-turntable")
            && names == (1..=8).map(|i| format!("{stem}-0{i}.png")).collect::<Vec<_>>()
            && files.iter().map(|f| &f.1).eq(frames.iter())
            && s.ed.ui.toast_text() == Some(&format!("Saved {stem}-turntable (8 frames and the animation)")),
        format!(
            "the host writes them in order as one folder, and nothing when the dialog is cancelled ({folder}: \
             {names:?}, {:?})",
            s.ed.ui.toast_text()
        ),
    )?;
    let animated = animates(&turn.1, &frames);
    std::fs::write(dir.join("render-turntable.png"), &turn.1).map_err(|e| e.to_string())?;
    check(
        turn.0 == format!("{stem}.png") && animated.is_ok(),
        format!(
            "the folder's last file {} is the 8 frames as one animated PNG that loops, a turn in 4 seconds \
             ({} KB, the frames {} KB): {animated:?}",
            turn.0,
            turn.1.len() / 1024,
            frames.iter().map(Vec::len).sum::<usize>() / 1024
        ),
    )?;
    // Cmd-K starts one too, and the row's Cancel stops it with no frames left behind.
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("export turntable".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    let started = s.ed.export.as_ref().is_some_and(|x| x.frame().is_some());
    wait_for(s, |s| s.ed.export.as_ref().and_then(|x| x.frame()).is_none_or(|f| f.0 >= 2));
    s.host.clear();
    s.ui_click("rs-export")?;
    s.frames(3);
    check(
        started
            && s.ed.export.is_none()
            && s.ed.turned.is_none()
            && s.host.is_empty()
            && s.ed.ui.hits.contains_key("rs-turntable"),
        "Cmd-K Export turntable starts one; Cancel export stops it part way and hands the host nothing".into(),
    )?;
    Ok(())
}

/// The top bar's Export menu and the OBJ export: the menu opens, closes and opens the Render
/// panel, its OBJ row and Cmd-K ask the host to export, and the files (written as the native
/// host does) cover the model's visible faces, natively in model mode and on 22-world's
/// shown objects in world mode.
fn export(s: &mut Shot, dir: &Path) -> Result<(), String> {
    use vxr_app::files::{obj_files, slices_png, sprite_png};
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    s.ui_click("scene-select")?;
    s.frames(12);
    check(
        s.ed.ui.file_menu
            && s.ed.ui.hits.contains_key("export-obj")
            && s.ed.ui.hits.contains_key("export-render")
            && s.ed.ui.hits.contains_key("export-turntable"),
        "the scene name opens the file menu with its Export section".into(),
    )?;
    s.save_png(&dir.join("app-2x-export.png"))?;
    s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
    let escaped = !s.ed.ui.file_menu;
    s.ui_click("scene-select")?;
    s.frames(12);
    let mid = egui::pos2(s.ed.width as f32 / s.ed.ppp / 2.0, s.ed.height as f32 / s.ed.ppp / 2.0);
    let voxels = s.voxels();
    s.ui_drag(mid, mid, egui::Modifiers::NONE);
    check(
        escaped && !s.ed.ui.file_menu && s.voxels() == voxels,
        "Escape closes it, and so does a click outside it, which edits nothing".into(),
    )?;
    if s.voxels() != voxels {
        s.ed.undo();
    }
    s.open_file_row("export-render")?;
    check(s.ed.ui.render_panel && !s.ed.ui.file_menu, "its Render PNG row opens the Render panel".into())?;
    s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);

    s.host.clear();
    s.open_file_row("export-turntable")?;
    s.frames(1);
    let turning = s.ed.export.as_ref().is_some_and(|x| x.frame().is_some());
    s.ed.export = None;
    check(turning && !s.ed.ui.file_menu, "its Turntable row starts a turntable and closes the menu".into())?;
    s.open_file_row("export-obj")?;
    check(
        s.host.contains(&Action::ExportObj) && !s.ed.ui.file_menu,
        "its OBJ row asks the host to export and closes the menu".into(),
    )?;
    s.host.clear();
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("export obj".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    check(s.host.contains(&Action::ExportObj), "Cmd-K Export OBJ asks the host too".into())?;
    s.host.clear();
    s.open_file_row("export-slices")?;
    check(
        s.host.contains(&Action::ExportSlices) && !s.ed.ui.file_menu,
        "its PNG slices row asks the host to export and closes the menu".into(),
    )?;
    s.host.clear();
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("export png slices".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    check(s.host.contains(&Action::ExportSlices), "Cmd-K Export PNG slices asks the host too".into())?;
    s.host.clear();
    s.open_file_row("export-sprite")?;
    check(
        s.host.contains(&Action::ExportSprite) && !s.ed.ui.file_menu,
        "its Isometric sprite row asks the host to export and closes the menu".into(),
    )?;
    s.host.clear();
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("export isometric sprite".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    check(s.host.contains(&Action::ExportSprite), "Cmd-K Export isometric sprite asks the host too".into())?;
    // The palette, as an image and as text: the rows, Cmd-K, and what the host is handed.
    s.host.clear();
    s.open_file_row("export-palette-png")?;
    let png_row = s.host.contains(&Action::ExportPalette(false)) && !s.ed.ui.file_menu;
    s.open_file_row("export-palette-hex")?;
    check(
        png_row && s.host.contains(&Action::ExportPalette(true)) && !s.ed.ui.file_menu,
        "its Palette image and Palette colors rows ask the host to export and close the menu".into(),
    )?;
    s.host.clear();
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("export palette as png".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("export palette as text".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    check(
        s.host == [Action::ExportPalette(false), Action::ExportPalette(true)],
        "Cmd-K Export palette as PNG and Export palette as text ask the host too".into(),
    )?;
    {
        let stem = s.ed.export_stem();
        let palette = s.ed.scene.palette;
        let mut p = Fake { cancel: true, ..Default::default() };
        run_action(&mut s.ed, &mut p, Action::ExportPalette(false));
        s.frames(2);
        let cancelled = s.ed.ui.toast_text() != Some(&format!("Saved {stem}-palette.png (256×1, slot 1 first)"));
        p.cancel = false;
        run_action(&mut s.ed, &mut p, Action::ExportPalette(false));
        s.frames(2);
        let png_toast = s.ed.ui.toast_text() == Some(&format!("Saved {stem}-palette.png (256×1, slot 1 first)"));
        run_action(&mut s.ed, &mut p, Action::ExportPalette(true));
        s.frames(2);
        let hex_toast = s.ed.ui.toast_text() == Some(&format!("Saved {stem}-palette.hex (255 colors, one per line)"));
        let mut r = png::Decoder::new(std::io::Cursor::new(&p.png)).read_info().map_err(|e| e.to_string())?;
        let mut px = vec![0; r.output_buffer_size().unwrap_or(0)];
        let info = r.next_frame(&mut px).map_err(|e| e.to_string())?;
        let pixels = (1..=255usize).filter(|&i| px[(i - 1) * 4..i * 4] == palette[i]).count();
        let lines = p
            .text
            .lines()
            .zip(&palette[1..])
            .filter(|(l, c)| **l == format!("{:02x}{:02x}{:02x}", c[0], c[1], c[2]))
            .count();
        check(
            cancelled
                && png_toast
                && hex_toast
                && (info.width, info.height, pixels) == (256, 1, 255)
                && (p.text.lines().count(), lines) == (255, 255)
                && p.calls[1..]
                    == [format!("save_png {stem}-palette.png true"), format!("save_text {stem}-palette.hex")],
            format!(
                "the host writes {stem}-palette.png (256×1, {pixels} of 255 slots at their pixel) and \
                 {stem}-palette.hex ({lines} of 255 slots on their line), and nothing when the dialog is cancelled"
            ),
        )?;

        // Import palette: a cancelled dialog and a file that is not a palette change
        // nothing, a text palette sets its slots in one undo step, and the PNG exported
        // above brings every colour back.
        let position = s.ed.scene.history().position();
        run_action(&mut s.ed, &mut p, Action::ImportPalette);
        s.frames(2);
        let cancelled = s.ed.scene.palette == palette && s.ed.scene.history().position() == position;
        p.palette = Some(("notes.txt".into(), b"000000\nmy shopping list\n".to_vec()));
        run_action(&mut s.ed, &mut p, Action::ImportPalette);
        s.frames(2);
        let refused = s.ed.ui.toast_text()
            == Some(
                "Could not import notes.txt: line 2 is not a color (\"my shopping list\"): a color is six hex digits \
                 like ff8800",
            )
            && s.ed.scene.palette == palette
            && s.ed.scene.history().position() == position;
        s.save_png(&dir.join("app-2x-palette-import-refused.png"))?;
        // Every colour inverted, as .hex text: the whole island changes.
        let inverted: String = palette[1..]
            .iter()
            .map(|c| format!("#{:02X}{:02X}{:02X}\r\n", 255 - c[0], 255 - c[1], 255 - c[2]))
            .collect();
        p.palette = Some(("inverted.hex".into(), inverted.into_bytes()));
        run_action(&mut s.ed, &mut p, Action::ImportPalette);
        s.frames(2);
        let text_toast = s.ed.ui.toast_text() == Some("Imported 255 colors from inverted.hex into slots 1 to 255");
        let slots = (1..=255usize)
            .filter(|&i| {
                let (c, was) = (s.ed.scene.palette[i], palette[i]);
                c == [255 - was[0], 255 - was[1], 255 - was[2], 255]
            })
            .count();
        let one_step = s.ed.scene.history().position() != position;
        s.frames(4);
        s.save_png(&dir.join("app-2x-palette-imported.png"))?;
        s.ed.undo();
        let undone = s.ed.scene.palette == palette;
        s.ed.redo();
        p.palette = Some(("island-palette.png".into(), p.png.clone()));
        run_action(&mut s.ed, &mut p, Action::ImportPalette);
        s.frames(2);
        let png_toast = s.ed.ui.toast_text() == Some("Imported 255 colors from island-palette.png into slots 1 to 255");
        let back = s.ed.scene.palette == palette;
        p.palette = Some(("island-palette.png".into(), p.png.clone()));
        run_action(&mut s.ed, &mut p, Action::ImportPalette);
        s.frames(2);
        let same = s.ed.ui.toast_text() == Some("island-palette.png has the colors slots 1 to 255 already have");
        check(
            cancelled && refused,
            "Import palette changes nothing when the dialog is cancelled, and a file that is not a palette is \
             refused with its line and what a color is"
                .into(),
        )?;
        check(
            text_toast && slots == 255 && one_step && undone,
            format!("a .hex palette of 255 colors sets {slots} of 255 slots as one undo step"),
        )?;
        check(
            png_toast && back && same && p.calls.iter().filter(|c| *c == "pick_palette").count() == 5,
            "the exported palette PNG imports back to the same 255 colors, and a second import says nothing changed"
                .into(),
        )?;
        // Leave the history as it was: the two imports are taken back.
        s.ed.undo();
        s.ed.undo();
        if s.ed.scene.palette != palette || s.ed.scene.history().position() != position {
            return Err("the palette imports did not undo".into());
        }

        // Import image: a cancelled dialog and a file that is not a PNG change nothing; a
        // 24 x 16 sign in two island colours with a clear 4 x 4 window stands in front of the
        // model as 368 voxels in one undo step, every pixel in its exact slot.
        let (voxels, bounds) = (s.voxels(), s.ed.scene.bounds());
        let mut used = std::collections::BTreeSet::new();
        s.ed.scene.for_each_voxel(|_, v| {
            used.insert(v);
        });
        let mut used = used.into_iter().map(|v| palette[v as usize]);
        let (a, b) = (used.next().unwrap_or([255; 4]), used.next().unwrap_or([0, 0, 0, 255]));
        let px: Vec<u8> = (0..24 * 16)
            .flat_map(|i| {
                let (x, y) = (i % 24, i / 24);
                match (x, y) {
                    (10..=13, 6..=9) => [0, 0, 0, 0],
                    (0 | 23, _) | (_, 0 | 15) => a,
                    _ => b,
                }
            })
            .collect();
        run_action(&mut s.ed, &mut p, Action::ImportImage);
        s.frames(2);
        let cancelled = s.voxels() == voxels && s.ed.scene.history().position() == position;
        p.image = Some(("photo.jpg".into(), b"\xff\xd8\xff\xe0 a JPEG".to_vec()));
        run_action(&mut s.ed, &mut p, Action::ImportImage);
        s.frames(2);
        let refused = s.ed.ui.toast_text() == Some("Could not import photo.jpg: it is not a PNG image")
            && s.voxels() == voxels
            && s.ed.scene.history().position() == position;
        p.image = Some(("sign.png".into(), vxr_core::files::png(24, 16, &px)?));
        run_action(&mut s.ed, &mut p, Action::ImportImage);
        s.frames(4);
        let toast = s.ed.ui.toast_text().unwrap_or_default().to_string();
        let first = |c: [u8; 4]| (1..256).find(|&i| palette[i] == c).unwrap_or(0) as u8;
        let mut placed = 0;
        let mut z = None;
        s.ed.scene.for_each_voxel(|p, _| z = z.max(Some(p[2])));
        let front = z.unwrap_or(0);
        for i in 0..24 * 16 {
            let (x, y) = (i % 24, i / 24);
            let want = match px[i as usize * 4 + 3] {
                0 => 0,
                _ => first([px[i as usize * 4], px[i as usize * 4 + 1], px[i as usize * 4 + 2], 255]),
            };
            let cx = (bounds.size[0] as i32 - 24).div_euclid(2) + x;
            let at =
                s.ed.scene.to_map([bounds.lo[0] + cx, bounds.floor + 15 - y, s.ed.scene.to_world([0, 0, front])[2]]);
            placed += (s.ed.scene.map.get(at[0], at[1], at[2]) == want) as usize;
        }
        let one_step = s.ed.scene.history().position() != position;
        s.save_png(&dir.join("app-2x-image-imported.png"))?;
        s.ed.undo();
        let undone =
            s.voxels() == voxels && s.ed.scene.bounds() == bounds && s.ed.scene.history().position() == position;
        check(
            cancelled && refused,
            "Import image changes nothing when the dialog is cancelled, and a file that is not a PNG is refused \
             with why"
                .into(),
        )?;
        check(
            toast.starts_with("Imported sign.png (24×16) as 368 voxels in 2 colors")
                && placed == 384
                && one_step
                && undone
                && p.calls.iter().filter(|c| *c == "pick_image").count() == 3,
            format!(
                "a 24×16 PNG stands in front of the model with {placed} of 384 pixels in their exact slot or \
                 clear, as one undo step that undo takes back with the bounds ({toast})"
            ),
        )?;
    }
    s.host.clear();
    s.open_file_row("import-palette")?;
    let row = s.host == [Action::ImportPalette] && !s.ed.ui.file_menu;
    s.host.clear();
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("import palette".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    check(
        row && s.host == [Action::ImportPalette],
        "the file menu's Import Palette… row and Cmd-K Import palette… ask the host for a palette file".into(),
    )?;
    s.host.clear();
    s.open_file_row("import-image")?;
    let row = s.host == [Action::ImportImage] && !s.ed.ui.file_menu;
    s.host.clear();
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("import image".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    check(
        row && s.host == [Action::ImportImage],
        "the file menu's Import Image as voxels… row and Cmd-K Import image… ask the host for a PNG".into(),
    )?;
    // Only the selection is a switch: its row flips it and keeps the menu open.
    s.host.clear();
    s.open_file_row("export-selection")?;
    s.frames(2);
    let on = s.ed.ui.export_selection && s.ed.ui.file_menu;
    s.save_png(&dir.join("app-2x-export-selection.png"))?;
    s.ui_click("export-selection")?;
    s.frames(2);
    check(
        on && !s.ed.ui.export_selection && s.ed.ui.file_menu && s.host.is_empty(),
        "its Only the selection row switches on and off, keeps the menu open and exports nothing".into(),
    )?;
    s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("export only the selection".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    check(
        s.host.contains(&Action::ExportSelection),
        "Cmd-K Export only the selection asks the host to switch it".into(),
    )?;

    // The slices the native host writes: one tile per layer, every voxel at its cell.
    let decode = |bytes: &[u8]| -> Result<(u32, u32, Vec<u8>), String> {
        let mut r = png::Decoder::new(std::io::Cursor::new(bytes)).read_info().map_err(|e| e.to_string())?;
        let mut px = vec![0; r.output_buffer_size().unwrap_or(0)];
        let info = r.next_frame(&mut px).map_err(|e| e.to_string())?;
        Ok((info.width, info.height, px))
    };
    let (png_bytes, _, layers) = slices_png(&s.ed.scene, None)?;
    std::fs::write(dir.join(s.ed.slices_name()), &png_bytes).map_err(|e| e.to_string())?;
    let (w, h, px) = decode(&png_bytes)?;
    let size = s.ed.scene.bounds().size;
    let (mut n, mut right) = (0usize, 0usize);
    s.ed.scene.for_each_voxel(|p, c| {
        let at = (p[2] as usize * w as usize + p[1] as usize * size[0] as usize + p[0] as usize) * 4;
        let [r, g, b, _] = s.ed.scene.palette[c as usize];
        n += 1;
        right += (px[at..at + 4] == [r, g, b, 255]) as usize;
    });
    let filled = px.chunks(4).filter(|p| p[3] != 0).count();
    check(
        (w, h, layers) == (size[0] * size[1], size[2], size[1]) && right == n && filled == n,
        format!(
            "{}: {layers} layers of {}×{} side by side ({w}×{h}), all {n} voxels at their cells",
            s.ed.slices_name(),
            size[0],
            size[2]
        ),
    )?;

    // The sprite the native host writes: the voxels' box seen from the front-right-top
    // corner, every pixel a shade of a colour in use or clear, and the voxel nearest the
    // eye, which nothing hides, as a whole pixel-art cube at its place.
    let (png_bytes, _) = sprite_png(&s.ed.scene, None)?;
    std::fs::write(dir.join(s.ed.sprite_name()), &png_bytes).map_err(|e| e.to_string())?;
    let (w, h, px) = decode(&png_bytes)?;
    let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
    let mut near = ([0; 3], 0u8);
    let mut shades = std::collections::HashSet::new();
    s.ed.scene.for_each_voxel(|p, c| {
        for a in 0..3 {
            lo[a] = lo[a].min(p[a]);
            hi[a] = hi[a].max(p[a] + 1);
        }
        if p.iter().sum::<i32>() > near.0.iter().sum::<i32>() {
            near = (p, c);
        }
        let [r, g, b, _] = s.ed.scene.palette[c as usize];
        for n in [5u16, 4, 3] {
            shades.insert([r, g, b].map(|v| (v as u16 * n / 5) as u8));
        }
    });
    let [ex, ey, ez] = [0, 1, 2].map(|a| hi[a] - lo[a]);
    let (clear, mut odd) = (px.chunks(4).filter(|p| p[3] == 0).count(), 0usize);
    for p in px.chunks(4).filter(|p| p[3] != 0) {
        odd += (p[3] != 255 || !shades.contains(&[p[0], p[1], p[2]])) as usize;
    }
    let [x, y, z] = [0, 1, 2].map(|a| near.0[a] - lo[a]);
    let (left, top) = (2 * (x - z) + 2 * (ez - 1), (x + z) - 2 * y + 2 * (ey - 1));
    let [r, g, b, _] = s.ed.scene.palette[near.1 as usize];
    let shade = |n: u16| [r, g, b].map(|v| (v as u16 * n / 5) as u8);
    let cube = [[5, 5, 5, 5], [3, 3, 4, 4], [3, 3, 4, 4]];
    let whole = (0..3).all(|j| {
        (0..4).all(|i| {
            let at = (((top + j as i32) * w as i32 + left + i as i32) * 4) as usize;
            px.get(at..at + 3) == Some(&shade(cube[j][i])[..]) && px[at + 3] == 255
        })
    });
    check(
        (w as i32, h as i32) == (2 * (ex + ez), ex + ez + 2 * ey - 1) && odd == 0 && clear > 0 && whole,
        format!(
            "{}: {w}×{h} for {ex}×{ey}×{ez} voxels, {clear} clear pixels, {odd} of no voxel's colour, the nearest voxel {:?} a whole cube ({whole})",
            s.ed.sprite_name(),
            near.0
        ),
    )?;

    // What the native host writes, and what it holds.
    let stem = s.ed.export_stem();
    let (files, quads) = obj_files(&s.ed.scene, &stem, None)?;
    let out = dir.join("obj");
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    for (name, bytes) in &files {
        std::fs::write(out.join(name), bytes).map_err(|e| e.to_string())?;
    }
    let obj = String::from_utf8_lossy(&files[0].1).into_owned();
    let mtl = String::from_utf8_lossy(&files[1].1).into_owned();
    let (nv, nf, area) = obj_stats(&obj)?;
    let mut shown = std::collections::BTreeMap::new();
    s.ed.scene.for_each_voxel(|p, c| {
        shown.insert(p, c);
    });
    let faces = visible_faces(&shown);
    check(
        nf == quads && area as usize == faces && quads * 2 < faces,
        format!(
            "{stem}.obj: {nv} vertices, {quads} quads covering all {faces} visible faces of {} voxels",
            shown.len()
        ),
    )?;
    let mut r = png::Decoder::new(std::io::Cursor::new(&files[2].1)).read_info().map_err(|e| e.to_string())?;
    let mut tex = vec![0; r.output_buffer_size().unwrap_or(0)];
    let info = r.next_frame(&mut tex).map_err(|e| e.to_string())?;
    let slot = (1..256).find(|&i| s.ed.scene.map.counts[i] > 0).unwrap_or(1);
    check(
        (info.width, info.height) == (256, 1)
            && tex[(slot - 1) * 4..slot * 4] == s.ed.scene.palette[slot]
            && obj.contains(&format!("mtllib {stem}.mtl"))
            && mtl.contains(&format!("map_Kd {stem}.png")),
        format!("{stem}.png is the 256×1 palette (texel {} is slot {slot}), named by {stem}.mtl", slot - 1),
    )?;
    println!("wrote {}", out.display());

    // World mode exports every shown object; a hidden one is left out.
    let bytes = vxr_vox::fixtures::all()
        .into_iter()
        .find(|f| f.name == "22-world")
        .ok_or("no 22-world fixture")?
        .builder
        .build()
        .write();
    let mut w = Shot::new(Scene::from_vox(&bytes)?, "22-world.vox", 1.0)?;
    w.frames(2);
    let all = w.ed.scene.world_voxels(false);
    let shown = w.ed.scene.world_voxels(true);
    let (files, quads) = obj_files(&w.ed.scene, &w.ed.export_stem(), None)?;
    let (_, nf, area) = obj_stats(&String::from_utf8_lossy(&files[0].1))?;
    check(
        nf == quads && area as usize == visible_faces(&shown) && shown.len() < all.len(),
        format!(
            "in world mode 22-world.obj covers its {} shown voxels' {} faces ({} hidden left out)",
            shown.len(),
            visible_faces(&shown),
            all.len() - shown.len()
        ),
    )?;
    let (png_bytes, _, _) = slices_png(&w.ed.scene, None)?;
    let (_, _, px) = decode(&png_bytes)?;
    let filled = px.chunks(4).filter(|p| p[3] != 0).count();
    check(filled == shown.len(), format!("in world mode 22-world-slices.png holds its {filled} shown voxels"))?;
    // The sprite is the box of the shown voxels only.
    let (_, [sw, sh]) = sprite_png(&w.ed.scene, None)?;
    let ext = [0, 1, 2].map(|a| {
        let at = shown.keys().map(|p| p[a]);
        (at.clone().max().unwrap_or(0) + 1 - at.min().unwrap_or(0)) as u32
    });
    check(
        [sw, sh] == [2 * (ext[0] + ext[2]), ext[0] + ext[2] + 2 * ext[1] - 1],
        format!("in world mode 22-world-sprite.png is {sw}×{sh}, the box of its shown voxels {ext:?}"),
    )?;
    Ok(())
}

/// A small stone house with a two-layer roof (slot 20) on hollow walls (slot 10), in the
/// middle of a 32^3 model: world x and z from -16, y from 0.
fn house() -> Scene {
    let mut s = Scene::new([32, 32, 32]);
    let mut cells = Vec::new();
    for x in -6..=5 {
        for z in -6..=5 {
            for y in 0..=5 {
                if x == -6 || x == 5 || z == -6 || z == 5 {
                    cells.push(([x, y, z], 10u8));
                }
            }
        }
    }
    for x in -7..=6 {
        for z in -7..=6 {
            cells.extend([([x, 6, z], 20u8), ([x, 7, z], 20u8)]);
        }
    }
    let cells: Vec<_> = cells.into_iter().map(|(p, v)| (s.to_map(p), v)).collect();
    s.edit(cells);
    s
}

/// The house request: repaint the roof (392 cells) into slot 3 and make it red, add a flag on
/// a pole (10 + 12 cells) and open a door (6 cells), then done.
const HOUSE_SCRIPT: &str = r##"{"prompt": "make the roof red, add a flag and open a door", "calls": [
    {"name": "paint", "input": {"slot": 3, "from_slot": 20}},
    {"name": "palette_set", "input": {"slot": 3, "hex": "#D94A3A"}},
    {"name": "line", "input": {"from": [8, 0, 8], "to": [8, 9, 8], "slot": 40, "name": "flag pole"}},
    {"name": "box", "input": {"from": [9, 7, 8], "to": [12, 9, 8], "slot": 50, "name": "flag"}},
    {"name": "box", "input": {"from": [-1, 0, 5], "to": [0, 2, 5], "mode": "erase"}},
    {"name": "done", "input": {"summary": "Painted the roof red, added a flag on a pole and opened a door"}}
]}"##;

/// The palette opens below the rail's flyouts showing beside it (the mirror and lock axes, the
/// selection) and never over them, and its colour editor opens right of it, clear of the rail
/// and the scene tree on 22-world. At 1280x800.
fn palette_beside_flyouts() -> Result<(), String> {
    let rect = |s: &Shot, name: &str| s.ed.ui.hits.get(name).copied().ok_or(format!("no {name} on screen"));
    let on_screen = |s: &Shot, r: egui::Rect| r.top() >= 0.0 && r.bottom() <= s.ed.height as f32 / 2.0;
    let mut s = Shot::new(house(), "house.vox", 2.0)?;
    s.frames(2);
    s.ui_click("mirror")?;
    s.ui_click("rail-color")?;
    s.frames(2);
    let (axes, pal) = (rect(&s, "axes")?, rect(&s, "palette")?);
    check(
        s.ed.ui.mirror && !pal.intersects(axes) && on_screen(&s, pal),
        format!("with mirror on the palette opens clear of the axes flyout: {pal:?}, {axes:?}"),
    )?;
    s.ui_click("mirror")?;
    s.tool(Tool::Select, Shape::Voxel);
    s.frames(2);
    let (sel, pal) = (rect(&s, "selection")?, rect(&s, "palette")?);
    check(
        !pal.intersects(sel) && on_screen(&s, pal),
        format!("with the Select tool the palette opens clear of the selection flyout: {pal:?}, {sel:?}"),
    )?;
    let bytes = vxr_vox::fixtures::all()
        .into_iter()
        .find(|f| f.name == "22-world")
        .ok_or("no 22-world fixture")?
        .builder
        .build()
        .write();
    let mut s = Shot::new(Scene::from_vox(&bytes)?, "22-world.vox", 2.0)?;
    s.frames(3);
    s.ui_click("rail-color")?;
    s.ui_click("edit-color")?;
    s.frames(2);
    let (pal, ed, color) = (rect(&s, "palette")?, rect(&s, "color-edit")?, rect(&s, "rail-color")?);
    let tree: Vec<_> =
        s.ed.ui.tree.iter().filter_map(|r| s.ed.ui.hits.get(&format!("tree-{}", r.node)).copied()).collect();
    check(
        !tree.is_empty()
            && (ed.left() - pal.right() - 8.0).abs() < 0.5
            && ed.left() > color.right()
            && tree.iter().all(|r| !ed.intersects(*r) && !pal.intersects(*r)),
        format!("with the scene tree the colour editor opens right of the palette, clear of the rail and tree: {ed:?}"),
    )?;
    Ok(())
}

/// The palette is a flyout from the rail's colour button and the assistant a column of its own:
/// closed by default, the palette opens beside the rail level with its colour, its colour editor
/// beside it; the assistant runs the right column's whole height with nothing of the palette in
/// it, the change under review in its thread, clear of the camera bar and the render corner.
/// Escape closes the editor, then the palette. At 1280x800.
fn assistant_column(dir: &Path) -> Result<(), String> {
    let mut s = Shot::new(house(), "house.vox", 2.0)?;
    s.ed.cam.distance *= 1.9;
    let h = s.ed.height as f32;
    s.ed.cam.pan(-420.0, 0.0, h);
    s.frames(2);
    let window = s.ed.width as f32 / 2.0;
    let rect = |s: &Shot, name: &str| s.ed.ui.hits.get(name).copied().ok_or(format!("no {name} on screen"));
    let (lock, color) = (rect(&s, "lock")?, rect(&s, "rail-color")?);
    check(
        !s.ed.ui.palette_open && !s.ed.ui.hits.contains_key("palette"),
        "closed: the palette is not on screen by default".into(),
    )?;
    check(
        (color.left() - lock.left()).abs() < 0.5 && color.top() > lock.bottom(),
        format!("the rail's colour button sits under the axis lock: {color:?}"),
    )?;
    s.ui_click("rail-color")?;
    s.frames(2);
    let pal = rect(&s, "palette")?;
    check(
        s.ed.ui.palette_open
            && pal.left() > color.right()
            && pal.left() - color.right() < 20.0
            && pal.top() <= color.top(),
        format!("the colour button opens the palette beside the rail: {pal:?}"),
    )?;
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    s.ui_click("edit-color")?;
    s.frames(2);
    let ed = rect(&s, "color-edit")?;
    check(
        (ed.left() - pal.right() - 8.0).abs() < 0.5
            && ed.top() <= pal.top()
            && ed.top() >= 60.0
            && ed.bottom() <= s.ed.height as f32 / 2.0 - 12.0,
        format!("the colour editor opens beside the palette, level with it as far as the window lets: {ed:?}"),
    )?;
    let hint = s.ed.ui.hits.get("hint").copied();
    check(
        hint.is_none_or(|h| !h.intersects(ed) && !h.intersects(pal)),
        format!("the hint bar keeps clear of the palette and the colour editor: {hint:?}"),
    )?;
    let at = s.at("edit-color")?;
    s.frames_with(3, vec![egui::Event::PointerMoved(at)]);
    let (tip, all) = (rect(&s, "edit-tip")?, rect(&s, "palette-all")?);
    check(
        !tip.intersects(all) && !tip.intersects(rect(&s, "palette-used")?),
        format!("the Edit color tooltip keeps off the palette's Used / All toggle: {tip:?}"),
    )?;
    s.save_png(&dir.join("app-2x-palette-rail.png"))?;
    s.frames_with(1, vec![egui::Event::PointerGone]);
    s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
    check(s.ed.ui.color_edit.is_none() && s.ed.ui.palette_open, "Escape closes the editor first".into())?;
    s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
    check(!s.ed.ui.palette_open && !s.ed.ui.hits.contains_key("palette"), "then the palette".into())?;
    s.ed.ui.ai_open = true;
    s.ui_click("rail-color")?;
    s.frames(4);
    let (pal, ai) = (rect(&s, "palette")?, rect(&s, "assistant")?);
    s.save_png(&dir.join("app-2x-column.png"))?;
    check(
        (ai.right() - (window - 12.0)).abs() < 0.5
            && (ai.top() - 60.0).abs() < 0.5
            && (ai.bottom() - (s.ed.height as f32 / 2.0 - 12.0)).abs() < 0.5,
        format!("open: the assistant runs the column's whole height at the right edge: {ai:?}"),
    )?;
    check(
        pal.right() < ai.left() - 100.0 && pal.left() < 120.0,
        format!("the palette stays beside the rail, apart from the assistant: {pal:?}, {ai:?}"),
    )?;
    let (nav, render) = (rect(&s, "nav")?, rect(&s, "render")?);
    check(
        nav.right() < ai.left() && render.right() < ai.left(),
        "open: the camera bar and the render corner sit left of the column".into(),
    )?;
    // A change under review sits in the thread.
    let answers = s.ed.stage_json(HOUSE_SCRIPT)?;
    check(answers[0].len() == 6, "a scripted request stages the card for the layout check".into())?;
    s.frames(40);
    let (pal, ai, card) = (rect(&s, "palette")?, rect(&s, "assistant")?, rect(&s, "review")?);
    s.save_png(&dir.join("app-2x-column-review.png"))?;
    check(
        ai.contains_rect(card) || (card.left() >= ai.left() && card.right() <= ai.right()),
        format!("the card sits in the assistant's thread: {card:?} in {ai:?}"),
    )?;
    check(
        !card.intersects(pal) && s.ed.ui.hits.contains_key("review-apply"),
        "the card clears the palette and shows Apply".into(),
    )?;
    s.ui_click("rail-color")?;
    s.frames(2);
    check(!s.ed.ui.palette_open, "the colour button closes the palette again".into())?;
    Ok(())
}

/// With an agent connected, the palette and its colour editor open on a narrow window squeeze
/// the hint row: the hints hide and the agent's chip stays, its Stop on screen, on top and clear
/// of the palette and the colour editor. At 900x560, and at 900x420 with every slot shown, the
/// palette down to the bottom.
fn agent_chip_squeezed(dir: &Path) -> Result<(), String> {
    for (h, all) in [(560, false), (420, true)] {
        let mut many = house();
        let cells: Vec<_> =
            (1..=96u8).map(|v| (many.to_map([i32::from(v % 12) - 6, 8 + i32::from(v / 12), 0]), v)).collect();
        many.edit(cells);
        let mut s = Shot::sized(many, "house.vox", 2.0, (900, h))?;
        s.frames(2);
        let now = s.ed.ctx.input(|i| i.time);
        let a = &mut s.ed.agents;
        (a.available, a.allowed, a.since) = (true, true, Some(now - 240.0));
        a.clients = vec![(1, "Claude Code".to_string())];
        a.note_clients(now - 240.0);
        // Quiet for 1 min 40 s: the chip's longest words.
        a.push_call(1, call("make_object", "\u{2018}chair\u{2019}", "new object", 100.0).at(now));
        s.ui_click("rail-color")?;
        if all {
            s.ui_click("palette-all")?;
        }
        s.ui_click("edit-color")?;
        s.frames(3);
        let rect = |s: &Shot, name: &str| s.ed.ui.hits.get(name).copied().ok_or(format!("no {name} on screen"));
        let (pal, ed, stop, chip) =
            (rect(&s, "palette")?, rect(&s, "color-edit")?, rect(&s, "agent-stop")?, rect(&s, "agent-chip")?);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, h as f32));
        let top = s.ed.ctx.layer_id_at(stop.center()).map(|l| l.id);
        s.save_png(&dir.join(format!("app-2x-agent-squeezed-{h}.png")))?;
        check(
            (!all || pal.bottom() > screen.bottom() - 12.0 - 32.8 - 4.0 - 28.0)
                && screen.contains_rect(stop)
                && top == Some(egui::Id::unique("hint"))
                && [pal, ed].iter().all(|r| !r.intersects(stop) && !r.intersects(chip)),
            format!(
                "at 900x{h}, squeezed by the colour editor, the agent's Stop stays on screen, on top and clear: \
                 {stop:?}, {pal:?}, {ed:?}"
            ),
        )?;
    }
    Ok(())
}

/// A call for a check: tool, argument and answer, started `ago` seconds ago and answered at once
/// (a call with no `answered` is running).
fn call(tool: &str, arg: &str, result: &str, ago: f64) -> Called {
    Called(vxr_app::agents::AgentCall {
        tool: tool.into(),
        arg: arg.into(),
        result: result.into(),
        ok: true,
        started: -ago,
        answered: Some(-ago),
        edit: None,
        staged: None,
        pause: None,
    })
}

/// A call made `ago` seconds before a clock reading: `.at(now)` puts it on the clock.
struct Called(vxr_app::agents::AgentCall);

impl Called {
    fn at(mut self, now: f64) -> vxr_app::agents::AgentCall {
        let ago = -self.0.started;
        (self.0.started, self.0.answered) = (now - ago, Some(now - ago));
        self.0
    }

    /// Still running, since `ago` seconds before `now`.
    fn at_running(mut self, now: f64) -> vxr_app::agents::AgentCall {
        self.0.started += now;
        self.0.answered = None;
        self.0
    }
}

/// A chip case: name, each agent with its latest calls (seconds ago, relative to the clock), the
/// chip's words and the state the first agent is in.
type Case = (&'static str, &'static [(&'static str, &'static [(&'static str, &'static str, f64)])], &'static str, Live);

/// The hint bar's chip and the Agents tab read one state (`ui::activity`): a call running, one in
/// the last 5 s, one under 45 s ago, 45 s to 2 min of quiet (amber, counting), more than 2 min
/// ("may be stuck", Stop solid), `done`, and idle. The chip names the agent's last call in plain
/// words with its icon and says "editing" nowhere; the Agents tab's rows and banner agree with
/// it, and every dot on screen, the chip's and every row's, is hollow exactly when the agent is idle.
fn agent_chip_states(dir: &Path) -> Result<(), String> {
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    // (tool, argument, seconds ago); a negative age is a call still running that long.
    const MUG: &[(&str, &str, f64)] = &[("make_object", "\u{2018}mug\u{2019}", 1.5)];
    const CHAIR: &[(&str, &str, f64)] = &[("make_object", "\u{2018}chair\u{2019}", 12.5)];
    let cases: [Case; 14] = [
        (
            "running",
            &[("Claude Code", &[("look", "iso", -3.5)])],
            "Claude Code \u{b7} Looking at the scene \u{b7} 3 s",
            Live::Running,
        ),
        (
            "active",
            &[("Claude Code", MUG)],
            "Claude Code \u{b7} Made \u{2018}mug\u{2019} \u{b7} just now",
            Live::Active,
        ),
        (
            "quiet",
            &[("Claude Code", CHAIR)],
            "Claude Code \u{b7} Made \u{2018}chair\u{2019} \u{b7} 12 s ago",
            Live::Quiet,
        ),
        (
            "stall",
            &[("Claude Code", &[("make_object", "\u{2018}chair\u{2019}", 62.5)])],
            "No call from Claude Code for 1 min 2 s \u{b7} last made \u{2018}chair\u{2019}",
            Live::Stall,
        ),
        (
            "long",
            &[("Claude Code", &[("make_object", "\u{2018}chair\u{2019}", 181.5)])],
            "Claude Code may be stuck: no call for 3 min 1 s",
            Live::Long,
        ),
        ("done", &[("Claude Code", &[("done", "8 objects", 6.5)])], "Claude Code is done \u{b7} 8 objects", Live::Done),
        (
            "done-idle",
            &[("Claude Code", &[("done", "8 objects", 30.5)])],
            "Claude Code connected \u{b7} idle 30 s",
            Live::Idle,
        ),
        (
            "long-past-10-min",
            &[("Claude Code", &[("look", "iso", 700.5)])],
            "Claude Code may be stuck: no call for 11 min 40 s",
            Live::Long,
        ),
        ("never", &[("Claude Code", &[])], "Claude Code connected \u{b7} idle 4 min", Live::Idle),
        (
            "two-active",
            &[("Claude Code", MUG), ("Codex", &[("erase", "", 3.5)])],
            "Claude Code +1 \u{b7} Made \u{2018}mug\u{2019} \u{b7} just now",
            Live::Active,
        ),
        (
            "two-one-stalled",
            &[("Claude Code", MUG), ("Codex", &[("make_object", "\u{2018}chair\u{2019}", 62.5)])],
            "No call from Codex +1 for 1 min 2 s \u{b7} last made \u{2018}chair\u{2019}",
            Live::Active,
        ),
        (
            "two-idle",
            &[("Claude Code", &[("done", "", 90.5)]), ("Codex", &[("done", "", 200.5)])],
            "Claude Code +1 connected \u{b7} idle 1 min",
            Live::Idle,
        ),
        (
            "write",
            &[("Claude Code", &[("palette_set", "", 1.5)])],
            "Claude Code \u{b7} Set colours \u{b7} just now",
            Live::Active,
        ),
        (
            "unknown-tool",
            &[("Claude Code", &[("frobnicate", "", 1.5)])],
            "Claude Code \u{b7} Called frobnicate \u{b7} just now",
            Live::Active,
        ),
    ];
    let mut widths = Vec::new();
    for (name, agents, text, first) in cases {
        let mut s = Shot::new(house(), "house.vox", 2.0)?;
        s.frames(2);
        let now = s.ed.ctx.input(|i| i.time);
        let a = &mut s.ed.agents;
        (a.available, a.allowed, a.since) = (true, true, Some(now - 240.0));
        a.clients = agents.iter().enumerate().map(|(i, (n, _))| (i as u64 + 1, n.to_string())).collect();
        a.note_clients(now - 240.0);
        for (i, (_, calls)) in agents.iter().enumerate() {
            for (tool, arg, ago) in *calls {
                let made = call(tool, arg, "ok", ago.abs());
                let made = if *ago < 0.0 { made.at_running(now) } else { made.at(now) };
                a.push_call(i as u64 + 1, made);
            }
        }
        s.frames(3);
        let t = s.ed.ctx.input(|i| i.time);
        let got = s.ed.ui.agent_chip_text(t);
        check(got == text, format!("{name}: the chip says {text:?}, got {got:?}"))?;
        check(!got.contains("editing"), format!("{name}: the chip never says editing: {got:?}"))?;
        let state = s.ed.ui.agents.now_of(0, t).state;
        check(state == first, format!("{name}: the first agent is {first:?}, got {state:?}"))?;
        check(
            s.ed.ui.hits.contains_key("agent-stop") && s.ed.ui.hits.contains_key("agent-chip"),
            format!("{name}: the chip keeps its Stop"),
        )?;
        widths.push((name, s.ed.ui.hits.get("agent-chip").map(|r| r.width()).unwrap_or(0.0)));
        s.ed.ui.open_agents();
        s.frames(3);
        let (hint, corner) = (s.ed.ui.hits.get("hint").copied(), s.ed.ui.hits.get("render").copied());
        check(
            hint.zip(corner).is_some_and(|(h, c)| !h.intersects(c)),
            format!("{name}: the hint bar stays clear of the render corner: {hint:?}, {corner:?}"),
        )?;
        // A dot is filled when its middle stands out from the background 6 points to its left.
        let (dev, queue) = (&s.ed.gpu.device, &s.ed.gpu.queue);
        let px = pollster::block_on(read_texture(dev, queue, &s.target));
        let (w, ppp) = (s.ed.width as usize, s.ed.ppp);
        let at = |x: f32, y: f32| {
            let i = ((y * ppp) as usize * w + (x * ppp) as usize) * 4;
            [px[i], px[i + 1], px[i + 2]]
        };
        let filled = |c: egui::Pos2| {
            let (m, b) = (at(c.x, c.y), at(c.x - 6.0, c.y));
            (0..3).map(|i| (m[i] as i32 - b[i] as i32).abs()).sum::<i32>() > 60
        };
        let rect = |name: &str| s.ed.ui.hits.get(name).copied().ok_or(format!("{name}: no {name} on screen"));
        let lead = s.ed.ui.agents.lead(t).map(|(_, n)| n.state);
        let others: Vec<Live> = (0..agents.len()).map(|i| s.ed.ui.agents.now_of(i, t).state).collect();
        let rows = (1..=agents.len())
            .map(|conn| rect(&format!("agents-dot-{conn}")).map(|r| filled(r.center())))
            .collect::<Result<Vec<_>, _>>()?;
        check(
            rows == others.iter().map(|st| *st != Live::Idle).collect::<Vec<_>>(),
            format!("{name}: a row's dot is hollow exactly when its agent is idle: {rows:?} for {others:?}"),
        )?;
        // The chip's dot (the running ring and the alert triangle have their own marks).
        if !matches!(lead, Some(Live::Running | Live::Long)) {
            let chip = rect("agent-chip")?;
            let chip_dot = filled(egui::pos2(chip.left() + 15.5, chip.center().y));
            check(
                chip_dot == (lead != Some(Live::Idle)),
                format!("{name}: the chip's dot is filled ({chip_dot}) unless the lead agent ({lead:?}) is idle"),
            )?;
        }
        if ["running", "active", "stall", "long", "done", "never", "two-one-stalled"].contains(&name) {
            s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
            s.save_png(&dir.join(format!("app-2x-agent-chip-{name}.png")))?;
        }
    }
    let by = |n: &str| widths.iter().find(|w| w.0 == n).map_or(0.0, |w| w.1);
    check(
        widths.iter().all(|w| w.1 > 0.0) && by("active") != by("stall") && by("stall") != by("long"),
        format!("the chip's width follows its words: {widths:?}"),
    )
}

/// The ACTIVITY list and the live state, through the editor's own `agent_call` as the socket
/// reaches it: queries and edits both listed newest first with a line of result, the edits with
/// their Undo (the AGENT EDITS list is gone), a call still running with its seconds, 45 s of
/// quiet (the banner and chip amber, a live gap row), 2 min ("may be stuck", Stop solid), a grey
/// gap row once it calls again, `done`'s summary, and only the latest 10 calls kept. In Neutral
/// and Paper at 1280 points, and the list at phone widths.
fn agent_activity(dir: &Path) -> Result<(), String> {
    use serde_json::json;
    use vxr_app::theme::ThemeChoice;
    let connect = |s: &mut Shot| {
        let now = s.ed.ctx.input(|i| i.time);
        let a = &mut s.ed.agents;
        (a.available, a.allowed, a.since) = (true, true, Some(now - 240.0));
        a.clients = vec![(1, "Claude Code".to_string())];
        a.note_clients(now - 240.0);
    };
    let ask = |s: &mut Shot, tool: &str, args: serde_json::Value| -> Result<String, String> {
        match s.ed.agent_call(1, "Claude Code", tool, &args) {
            Some(Ok(r)) => Ok(r.text),
            Some(Err(e)) => Err(format!("{tool}: {e}")),
            None => Err(format!("{tool}: waits")),
        }
    };
    let hits = |s: &Shot, prefix: &str| s.ed.ui.hits.keys().filter(|k| k.starts_with(prefix)).count();
    let chip = |s: &Shot| s.ed.ui.agent_chip_text(s.ed.ctx.input(|i| i.time));
    let state = |s: &Shot| s.ed.ui.agents.now_of(0, s.ed.ctx.input(|i| i.time)).state;
    for (theme, tag) in [(ThemeChoice::Neutral, ""), (ThemeChoice::Paper, "-paper")] {
        let mut s = Shot::sized(house(), "house.vox", 2.0, (1280, 1000))?;
        s.ed.ui.theme = theme;
        s.frames(2);
        connect(&mut s);
        let flag = json!({"from": [9, 7, 8], "to": [12, 9, 8], "slot": 50});
        let calls: [(&str, serde_json::Value); 7] = [
            ("scene_summary", json!({})),
            ("find_parts", json!({"query": "roof"})),
            ("get_voxels", json!({"from": [8, 0, 8], "to": [12, 2, 8]})),
            ("look", json!({"view": "iso", "size": 64})),
            ("box", flag),
            ("box", json!({"from": [9, 10, 8], "to": [12, 11, 8], "slot": 51})),
            ("erase", json!({"cells": [[0, 0, 0], [99, 99, 99]]})),
        ];
        let mut failed = Vec::new();
        for (tool, args) in calls {
            if let Err(e) = ask(&mut s, tool, args) {
                failed.push(e);
            }
            s.time += 3.0;
            s.frames(1);
        }
        s.frames(3);
        let v = &s.ed.ui.agents;
        let tools: Vec<&str> = v.calls.iter().map(|c| c.1.tool.as_str()).collect();
        check(
            tools == ["scene_summary", "find_parts", "get_voxels", "look", "box", "box", "erase"],
            format!("every call is listed, queries too: {tools:?} (failed: {failed:?})"),
        )?;
        let edit_of: Vec<Option<usize>> = v.calls.iter().map(|c| c.1.edit).collect();
        check(
            edit_of[..4] == [None; 4] && edit_of[4] == Some(0) && edit_of[5] == Some(1),
            format!("the edits link to their undo steps, the queries to none: {edit_of:?}"),
        )?;
        check(
            v.calls.iter().all(|c| c.1.answered.is_some() && (c.1.ok || c.1.tool == "erase") && !c.1.result.is_empty()),
            format!(
                "each call has its answer in a line: {:?}",
                v.calls.iter().map(|c| &c.1.result).collect::<Vec<_>>()
            ),
        )?;
        check(
            v.calls[0].1.arg.is_empty() && v.calls[1].1.arg == "\u{2018}roof\u{2019}",
            "and a few words of its arguments".into(),
        )?;
        s.ed.ui.open_agents();
        s.frames(4);
        check(
            hits(&s, "agent-call-") == 7 && hits(&s, "agent-undo-") == 2 && hits(&s, "agent-edit-") == 2,
            "ACTIVITY lists the 7 calls, 2 with an Undo".into(),
        )?;
        s.save_png(&dir.join(format!("app-2x-agent-activity{tag}.png")))?;
        // Undo from the list: that edit says Undone, the other keeps its button, the rows stay.
        s.ui_click("agent-undo-1")?;
        s.frames(3);
        let v = &s.ed.ui.agents;
        check(
            !v.edits[1].applied && v.edits[0].applied && hits(&s, "agent-undo-") == 1 && hits(&s, "agent-call-") == 7,
            "Undo in ACTIVITY takes that edit back and keeps the row".into(),
        )?;
        // A call that has not been answered runs: the chip and the row show its seconds.
        let now = s.ed.ctx.input(|i| i.time);
        s.ed.agents.begin_call(1, now - 1.5, "look", &json!({"view": "iso"}));
        s.frames(3);
        check(state(&s) == Live::Running, format!("a call without an answer is running: {:?}", state(&s)))?;
        check(
            chip(&s) == "Claude Code \u{b7} Looking at the scene \u{b7} 1 s",
            format!("the chip counts it: {}", chip(&s)),
        )?;
        s.save_png(&dir.join(format!("app-2x-agent-running{tag}.png")))?;
        s.ed.agents.end_call(1, now, &Ok("picture 64 x 64 from iso".into()), None);
        s.frames(2);
        // 62 s of quiet: amber, counting, with the pause on top of the list.
        s.time += 62.0;
        s.frames(3);
        check(state(&s) == Live::Stall, format!("62 s without a call is a stall: {:?}", state(&s)))?;
        check(
            chip(&s).starts_with("No call from Claude Code for 1 min 2 s \u{b7} last looked at the scene"),
            format!("the chip counts the quiet: {}", chip(&s)),
        )?;
        check(
            hits(&s, "agent-gap-live") == 1 && hits(&s, "agents-stop-1") == 1,
            "the list opens on the live pause".into(),
        )?;
        s.save_png(&dir.join(format!("app-2x-agent-stall{tag}.png")))?;
        // The counter ticks without moving the card: the chip keeps its width from 62 s to 63 s.
        let width = |s: &Shot| s.ed.ui.hits.get("agent-chip").map(|r| (r.left(), r.width()));
        let (first, text) = (width(&s), chip(&s));
        s.time += 1.0;
        s.frames(3);
        check(
            chip(&s) != text && width(&s) == first,
            format!(
                "the chip's words change ({text} to {}) and its place and width do not: {first:?}, {:?}",
                chip(&s),
                width(&s)
            ),
        )?;
        // Past 2 min: may be stuck.
        s.time += 70.0;
        s.frames(3);
        check(state(&s) == Live::Long, format!("over 2 min is long: {:?}", state(&s)))?;
        check(chip(&s).contains("may be stuck: no call for 2 min"), format!("the chip says so: {}", chip(&s)))?;
        s.save_png(&dir.join(format!("app-2x-agent-long{tag}.png")))?;
        // It calls again: the pause stays in the list, grey.
        ask(&mut s, "scene_summary", json!({}))?;
        s.frames(3);
        check(state(&s) == Live::Active, "a new call ends the warning".into())?;
        check(
            hits(&s, "agent-gap-live") == 0 && hits(&s, "agent-gap") == 1,
            "and the pause stays as a grey row where it happened".into(),
        )?;
        s.save_png(&dir.join(format!("app-2x-agent-gap{tag}.png")))?;
        // `done` shows its summary, briefly.
        ask(&mut s, "done", json!({"summary": "drew a flag"}))?;
        s.frames(3);
        check(chip(&s) == "Claude Code is done \u{b7} drew a flag", format!("done: {}", chip(&s)))?;
        s.save_png(&dir.join(format!("app-2x-agent-done{tag}.png")))?;
        // Only the latest 10 calls are kept.
        for _ in 0..12 {
            ask(&mut s, "scene_summary", json!({}))?;
        }
        s.frames(3);
        check(
            s.ed.ui.agents.calls.len() == 10 && hits(&s, "agent-call-") == 10 && s.ed.agents.made(1) == 22,
            format!("the ring keeps 10 of {} calls", s.ed.agents.made(1)),
        )?;
        // The queries went first: the edits made before them keep their rows and the Undo.
        check(
            s.ed.ui.hits.contains_key("agent-undo-0") && hits(&s, "agent-edit-") == 2,
            "an edit before 12 queries keeps its Undo row".into(),
        )?;
        s.ui_click("agent-undo-0")?;
        s.frames(3);
        check(!s.ed.ui.agents.edits[0].applied, "and its Undo takes it back".into())?;
    }
    // An agent edits, says it is done and disconnects: its rows stay, its name muted, with no
    // live state, and the edit's Undo works; opening a file forgets them.
    {
        let mut s = Shot::sized(house(), "house.vox", 2.0, (1280, 1000))?;
        s.frames(2);
        connect(&mut s);
        ask(&mut s, "box", json!({"from": [9, 7, 8], "to": [12, 9, 8], "slot": 50}))?;
        ask(&mut s, "done", json!({"summary": "drew a flag"}))?;
        s.ed.agents.clients.clear();
        s.ed.agents.forget(1, "Claude Code");
        s.time += 200.0;
        s.ed.ui.open_agents();
        s.frames(6);
        check(
            hits(&s, "agent-gone-") == 2
                && s.ed.ui.hits.contains_key("agent-undo-0")
                && hits(&s, "agent-gap") == 0
                && !s.ed.ui.hits.contains_key("agent-chip"),
            "a disconnected agent's calls stay listed, with the Undo and no warning".into(),
        )?;
        s.save_png(&dir.join("app-2x-agent-gone.png"))?;
        s.ui_click("agent-undo-0")?;
        s.frames(3);
        check(
            !s.ed.ui.agents.edits[0].applied && hits(&s, "agent-gone-") == 2,
            "its Undo takes the edit back and the rows stay".into(),
        )?;
        s.ed.load(house(), "other.vox")?;
        s.frames(3);
        check(s.ed.ui.agents.calls.is_empty() && hits(&s, "agent-call-") == 0, "opening a file forgets them".into())?;
    }
    // At phone widths the list, its rows and Undo stay on screen.
    for css in [(360u32, 780u32), (390, 844), (430, 932)] {
        let mut s = Shot::sized(house(), "house.vox", 3.0, css)?;
        s.ed.set_touch(true);
        s.frames(3);
        connect(&mut s);
        for (tool, args) in [
            ("scene_summary", json!({})),
            ("box", json!({"from": [9, 7, 8], "to": [12, 9, 8], "slot": 50})),
            ("find_parts", json!({"query": "a part with a rather long name to cut"})),
        ] {
            ask(&mut s, tool, args)?;
        }
        s.time += 62.0;
        s.ed.ui.open_agents();
        s.frames(6);
        let (w, h) = (s.ed.width as f32 / s.ed.ppp, s.ed.height as f32 / s.ed.ppp);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w, h)).expand(0.5);
        let rows: Vec<_> = s.ed.ui.hits.iter().filter(|(k, _)| k.starts_with("agent-call-")).collect();
        let off: Vec<_> = rows.iter().filter(|(_, r)| r.left() < screen.left() || r.right() > screen.right()).collect();
        let undo = s.ed.ui.hits.get("agent-undo-0").copied();
        check(
            rows.len() == 3 && off.is_empty() && undo.is_some_and(|r| r.right() <= screen.right()),
            format!("{css:?}: the rows ({}) and Undo stay inside the window: {off:?}, {undo:?}", rows.len()),
        )?;
        s.save_png(&dir.join(format!("app-3x-phone-agent-activity-{}x{}.png", css.0, css.1)))?;
    }
    Ok(())
}

/// The wall clock of a check, set by hand ([`vxr_app::Editor::wall_clock`] is a plain function).
static WALL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn shot_wall() -> f64 {
    f64::from_bits(WALL.load(std::sync::atomic::Ordering::Relaxed))
}

fn set_wall(secs: f64) {
    WALL.store(secs.to_bits(), std::sync::atomic::Ordering::Relaxed);
}

/// The calls that do not answer at once, through the editor's own `agent_call`: calls served
/// while no frame draws (a minimised window) are stamped when they came, so the window coming
/// back does not say "may be stuck"; a request queued behind another shows as running, not as
/// silence; a render export stays running until its files are handed over, and a failed hand-over
/// shows as failed; a New scene waiting for the user's answer is one running call, repeated or
/// not, and a spinner does not redraw every frame meanwhile.
fn agent_waiting(dir: &Path) -> Result<(), String> {
    use serde_json::json;
    let mut s = Shot::sized(house(), "house.vox", 2.0, (1280, 1000))?;
    s.ed.wall_clock = shot_wall;
    set_wall(0.0);
    s.frames(2);
    let now = s.ed.ctx.input(|i| i.time);
    let a = &mut s.ed.agents;
    (a.available, a.allowed, a.since) = (true, true, Some(now - 240.0));
    a.clients = vec![(1, "Claude Code".to_string()), (2, "Codex".to_string())];
    a.note_clients(now - 240.0);
    let ask = |s: &mut Shot, conn: u64, tool: &str, args: serde_json::Value| {
        let who = if conn == 1 { "Claude Code" } else { "Codex" };
        s.ed.agent_call(conn, who, tool, &args)
    };
    let state = |s: &Shot, i: usize| s.ed.ui.agents.now_of(i, s.ed.ctx.input(|t| t.time)).state;
    let chip = |s: &Shot| s.ed.ui.agent_chip_text(s.ed.ctx.input(|t| t.time));
    let last = |s: &Shot, conn: u64| s.ed.agents.calls(conn).last().cloned();

    // 1. Five minutes pass on the wall clock with no frame; both agents call meanwhile.
    s.frames(1);
    set_wall(300.0);
    for conn in [1, 2] {
        ask(&mut s, conn, "scene_summary", json!({})).ok_or("scene_summary waited")?.map_err(|e| e.to_string())?;
    }
    // The window comes back: its first frame is 5 minutes later.
    s.time += 300.0;
    s.frames(3);
    check(
        state(&s, 0) == Live::Active && !chip(&s).contains("stuck"),
        format!("calls served with no frame are stamped when they came: {:?}, {}", state(&s, 0), chip(&s)),
    )?;

    // 2. Codex's `look` waits behind a render export of Claude Code's.
    set_wall(300.0);
    s.ed.agent_queued(2, "look", &json!({"view": "iso"}));
    check(s.ed.agents.running(2), "a queued request shows as a running call".into())?;
    let r = ask(&mut s, 1, "export", json!({"kind": "render"})).ok_or("export waited")?;
    check(
        r.is_ok() && s.ed.agent_waits(1) && s.ed.agents.running(1),
        "the render export keeps Claude Code's call running".into(),
    )?;
    s.time += 130.0;
    s.frames(3);
    check(
        state(&s, 1) == Live::Running && chip(&s).contains(" \u{b7} 130 s") && !chip(&s).contains("stuck"),
        format!("the held agent is running, not silent: {:?}, {}", state(&s, 1), chip(&s)),
    )?;
    s.save_png(&dir.join("app-2x-agent-queued.png"))?;
    // It is served later: the same call, answered once.
    ask(&mut s, 2, "look", json!({"view": "iso", "size": 64})).ok_or("look waited")?.map_err(|e| e.to_string())?;
    let looks = s.ed.agents.calls(2).filter(|c| c.tool == "look").count();
    check(looks == 1 && !s.ed.agents.running(2), format!("serving a queued call adds none: {looks} look calls"))?;

    // 3. The export ends: its call stays running until the host has written the files.
    let mut rendered = None;
    for _ in 0..3000 {
        s.frames(1);
        std::thread::sleep(std::time::Duration::from_millis(5));
        if let Some(r) = s.ed.take_agent_render() {
            rendered = Some(r);
            break;
        }
    }
    check(rendered.as_ref().is_some_and(|r| r.is_ok()), format!("the render finished: {rendered:?}"))?;
    check(s.ed.agents.running(1), "and its call runs until the files are handed over".into())?;
    s.ed.finish_agent_call(1, &Err("could not write house-render.png into Downloads: permission denied".into()));
    let c = last(&s, 1).ok_or("no call")?;
    check(
        !c.ok && c.answered.is_some() && c.result.contains("could not write"),
        format!("a failed hand-over shows as failed: {c:?}"),
    )?;

    // 4. A New scene with unsaved edits asks the user; the agent's call is one running call.
    // The render export showed the render corner, which converges slowly on a software GPU and
    // redraws every frame until it does; hidden, the spinner check sees only the agent's call.
    s.ed.ui.show_render = false;
    ask(&mut s, 1, "box", json!({"from": [9, 7, 8], "to": [12, 9, 8], "slot": 50}))
        .ok_or("box waited")?
        .map_err(|e| e.to_string())?;
    let before = s.ed.agents.calls(1).count();
    check(ask(&mut s, 1, "new_scene", json!({})).is_none(), "New scene waits for the user".into())?;
    check(ask(&mut s, 1, "new_scene", json!({})).is_none(), "and again".into())?;
    s.frames(3);
    check(
        s.ed.agents.calls(1).count() == before + 1 && s.ed.agents.running(1) && state(&s, 0) == Live::Running,
        "asking twice is one running call".into(),
    )?;
    // Once the view has settled, the ring is all that asks to be drawn, and it asks every 50 ms.
    for _ in 0..600 {
        if s.ed.repaint_after() != Some(std::time::Duration::ZERO) {
            break;
        }
        s.frames(1);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    check(
        s.ed.repaint_after().is_some_and(|d| d >= std::time::Duration::from_millis(20)),
        format!("the spinner does not redraw every frame: {:?}", s.ed.repaint_after()),
    )?;
    s.save_png(&dir.join("app-2x-agent-confirm.png"))?;
    s.ui_click("new-cancel")?;
    s.frames(2);
    let r = ask(&mut s, 1, "new_scene", json!({})).ok_or("still waiting")?;
    let c = last(&s, 1).ok_or("no call")?;
    check(
        r.is_err() && !c.ok && c.answered.is_some() && c.result.contains("kept"),
        format!("Cancel ends the call as refused: {c:?}"),
    )?;
    set_wall(0.0);
    Ok(())
}

/// The Agents tab's checklist in every state it has: the browser's twelve (not paired, typing, connecting,
/// a wrong code, paired with no agent, one agent editing, several, the bridge stopped, local access
/// refused, Safari or Brave blocked) and the desktop app's two, each with the hits it offers and its
/// tab label, in Neutral, and three of them in Paper. The code field's typing, pasting and refusing.
fn agents_states(dir: &Path) -> Result<(), String> {
    use vxr_app::agents::Fail;
    use vxr_app::theme::ThemeChoice;
    let has = |s: &Shot, ks: &[&str]| ks.iter().all(|k| s.ed.ui.hits.contains_key(*k));
    let lacks = |s: &Shot, ks: &[&str]| ks.iter().all(|k| !s.ed.ui.hits.contains_key(*k));
    // (name, web, allowed, connecting, fail, agents (name, last call seconds ago), shot name)
    type State = (&'static str, bool, bool, bool, Option<Fail>, &'static [(&'static str, Option<f64>)]);
    let states: [State; 12] = [
        ("not-paired", true, false, false, None, &[]),
        ("typing", true, false, false, None, &[]),
        ("connecting", true, false, true, None, &[]),
        ("wrong-code", true, false, false, Some(Fail::Wrong), &[]),
        ("paired", true, true, false, None, &[]),
        ("editing", true, true, false, None, &[("Claude Code", Some(1.0))]),
        ("several", true, true, false, None, &[("Claude Code", Some(1.0)), ("Codex", Some(38.0))]),
        ("bridge-stopped", true, false, false, Some(Fail::Lost), &[]),
        ("denied", true, false, false, Some(Fail::Denied), &[]),
        ("safari", true, false, false, Some(Fail::Safari), &[]),
        ("desktop-off", false, false, false, None, &[]),
        ("desktop-live", false, true, false, None, &[("Claude Code", Some(1.0))]),
    ];
    for theme in [ThemeChoice::Neutral, ThemeChoice::Paper] {
        for (name, web, allowed, connecting, fail, agents) in states {
            if theme == ThemeChoice::Paper && !["several", "not-paired", "wrong-code"].contains(&name) {
                continue;
            }
            let mut s = Shot::new(house(), "house.vox", 2.0)?;
            s.ed.ui.theme = theme;
            s.frames(2);
            let now = s.ed.ctx.input(|i| i.time);
            let a = &mut s.ed.agents;
            (a.available, a.web, a.allowed, a.connecting, a.fail) = (true, web, allowed, connecting, fail);
            a.error = fail.map(|_| "the link failed".to_string());
            a.since = allowed.then_some(now - 240.0);
            a.clients = agents.iter().enumerate().map(|(i, (n, _))| (i as u64 + 1, n.to_string())).collect();
            a.note_clients(now - 240.0);
            for (i, (_, last)) in agents.iter().enumerate() {
                if let Some(ago) = last {
                    a.note_call(i as u64 + 1, now - ago, "box");
                }
            }
            s.ed.ui.open_agents();
            s.frames(6);
            if name == "typing" {
                s.type_into("agents-code", "k7qf3")?;
                s.frames(4);
            }
            let ok = match name {
                "not-paired" | "typing" => {
                    has(&s, &["agents-copy", "agents-code"]) && lacks(&s, &["agents-disconnect", "agents-retry"])
                }
                "connecting" => has(&s, &["agents-cancel"]) && lacks(&s, &["agents-retry", "agents-disconnect"]),
                "wrong-code" | "denied" => has(&s, &["agents-code", "agents-retry"]) && lacks(&s, &["agents-desktop"]),
                "bridge-stopped" => has(&s, &["agents-copy", "agents-retry", "agents-code"]),
                "safari" => has(&s, &["agents-desktop", "agents-code"]) && lacks(&s, &["agents-retry"]),
                "paired" => {
                    has(&s, &["agents-review", "agents-disconnect", "agents-regenerate"])
                        && lacks(&s, &["agents-code", "agents-copy"])
                }
                "editing" => {
                    has(&s, &["agents-stop-1", "agents-review", "agents-disconnect"]) && lacks(&s, &["agents-copy"])
                }
                "several" => has(&s, &["agents-stop-1", "agents-stop-2", "agents-review", "agents-disconnect"]),
                "desktop-off" => {
                    has(&s, &["agents-allow"]) && lacks(&s, &["agents-code", "agents-copy", "agents-review"])
                }
                _ => {
                    has(&s, &["agents-allow", "agents-stop-1", "agents-review", "agents-regenerate"])
                        && lacks(&s, &["agents-code", "agents-disconnect"])
                }
            };
            check(ok, format!("{name}: the checklist offers its own controls"))?;
            let hits_ok = has(&s, &["ai-tab-agents", "agents-panel"]);
            check(hits_ok, format!("{name}: the Agents tab shows"))?;
            let suffix = if theme == ThemeChoice::Paper { "-paper" } else { "" };
            s.save_png(&dir.join(format!("app-2x-agents-{name}{suffix}.png")))?;
            if name == "typing" {
                check(s.ed.ui.agents_code == "K7QF3", "typing: upper case as typed".into())?;
            }
        }
    }
    // The code field: a paste in any form fills every cell, and the eighth character connects.
    let mut s = Shot::new(house(), "house.vox", 2.0)?;
    s.frames(2);
    let a = &mut s.ed.agents;
    (a.available, a.web) = (true, true);
    s.ed.ui.open_agents();
    s.frames(4);
    s.ui_click("agents-code")?;
    s.frames_with(2, vec![egui::Event::Paste("k7qf 3mxp".into())]);
    s.frames(2);
    check(s.ed.ui.agents_code == "K7QF3MXP", format!("a paste in any form fills all cells: {}", s.ed.ui.agents_code))?;
    check(s.host.contains(&Action::PairBridge), "the eighth character connects".into())?;
    s.host.clear();
    s.ed.ui.agents_code.clear();
    s.frames_with(2, vec![egui::Event::Paste("o1l".into())]);
    check(s.ed.ui.agents_code == "011", format!("O reads as 0, I and L as 1: {}", s.ed.ui.agents_code))?;
    s.frames_with(2, vec![egui::Event::Text("u".into())]);
    check(s.ed.ui.agents_code == "011", "a character no code has is refused".into())?;
    s.save_png(&dir.join("app-2x-agents-code.png"))?;
    Ok(())
}

/// A palette of eight swatch rows (over 104 colours), opened, in a 1280x800 window with the
/// assistant open and a change under review: the palette stays on screen beside the rail and the
/// column holds, clear of the camera bar and the render corner. In a 1280x520 window the rail
/// goes on in a second column above the stats, and the palette still opens on screen.
fn column_short_window(dir: &Path) -> Result<(), String> {
    let mut scene = house();
    let cells: Vec<_> =
        (0..120u8).map(|i| (scene.to_map([i as i32 % 32 - 16, 0, -10 - i as i32 / 32]), 100 + i)).collect();
    scene.edit(cells.clone());
    let mut s = Shot::new(scene, "house.vox", 2.0)?;
    s.ed.ui.palette_open = true;
    s.ed.ui.ai_open = true;
    s.frames(2);
    let answers = s.ed.stage_json(HOUSE_SCRIPT)?;
    check(answers[0].len() == 6, "a scripted request stages the card for the short window check".into())?;
    s.frames(40);
    let rect = |s: &Shot, name: &str| s.ed.ui.hits.get(name).copied().ok_or(format!("no {name} on screen"));
    let (palette, ai, card, nav, render) =
        (rect(&s, "palette")?, rect(&s, "assistant")?, rect(&s, "review")?, rect(&s, "nav")?, rect(&s, "render")?);
    s.save_png(&dir.join("app-2x-column-short.png"))?;
    check(palette.height() > 270.0, format!("the palette shows eight swatch rows ({:.0} tall)", palette.height()))?;
    let screen =
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(s.ed.width as f32 / 2.0, s.ed.height as f32 / 2.0));
    check(
        screen.contains_rect(ai)
            && screen.contains_rect(palette)
            && !ai.intersects(palette)
            && card.left() >= ai.left()
            && card.right() <= ai.right(),
        format!(
            "the palette stays on screen apart from the column and the card in it: {palette:?}, {card:?} in {ai:?}"
        ),
    )?;
    check(
        [nav, render].iter().all(|r| !ai.intersects(*r)),
        "the camera bar and the render corner stay clear of the column".into(),
    )?;
    let mut scene = house();
    scene.edit(cells);
    let mut s = Shot::sized(scene, "house.vox", 2.0, (1280, 520))?;
    s.frames(2);
    let (tool, lock, color) = (rect(&s, "select")?, rect(&s, "lock")?, rect(&s, "rail-color")?);
    let stats_top = 520.0 - 12.0 - 28.0;
    check(
        color.bottom() < stats_top && lock.left() > tool.right() && (color.left() - lock.left()).abs() < 0.5,
        format!("short: the rail's last section goes on in a column beside, above the stats: {lock:?} {color:?}"),
    )?;
    s.ui_click("rail-color")?;
    s.frames(2);
    let palette = rect(&s, "palette")?;
    check(
        palette.left() > color.right() && palette.top() >= 60.0 && palette.bottom() <= 520.0 - 12.0,
        format!("short: the palette opens beside the wider rail, on screen: {palette:?}"),
    )?;
    s.save_png(&dir.join("app-2x-rail-short.png"))?;
    // The selection flyout, the axis flyout and the Bounds panel on screen and apart, with the
    // rail in two columns and in one.
    for h in [520, 620] {
        let mut s = Shot::sized(house(), "house.vox", 2.0, (1280, h))?;
        s.frames(2);
        s.ui_click("select")?;
        s.ui_click("mirror")?;
        s.frames(2);
        s.ui_click("resize")?;
        s.frames(2);
        let open = [rect(&s, "selection")?, rect(&s, "axes")?, rect(&s, "bounds-panel")?];
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, h as f32));
        let apart = (0..3).all(|i| (i + 1..3).all(|j| !open[i].intersects(open[j])));
        check(
            open.iter().all(|r| screen.contains_rect(*r)) && apart,
            format!("1280x{h}: the selection and axis flyouts and the Bounds panel on screen, apart: {open:?}"),
        )?;
    }
    Ok(())
}

/// The review step of an AI change, driven by scripted tool calls through the same session,
/// card and ghost the assistant will use: exact counts, the ghost in the view and its
/// removals hidden from the render corner, Before and After, a dropped step, every other edit
/// kept out, Discard (button and Escape) leaving no step, Apply (Enter) as one undo step named
/// after the request, a change over 10,000 cells held until Allow or Stop, and the ask field.
fn review(dir: &Path) -> Result<(), String> {
    let mut s = Shot::new(house(), "house.vox", 2.0)?;
    // Back off so the house, its flag and the card all show.
    s.ed.cam.distance *= 1.9;
    let h = s.ed.height as f32;
    s.ed.cam.pan(-420.0, 0.0, h);
    s.frames(2);
    let (v0, counts0, palette0) = (s.voxels(), s.ed.scene.map.counts, s.ed.scene.palette);
    let position = s.ed.scene.history().position();
    let same = |s: &Shot| s.voxels() == v0 && s.ed.scene.map.counts == counts0 && s.ed.scene.palette == palette0;
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    // A change under review opens the assistant, which narrows the view: start with it open.
    s.ed.ui.ai_open = true;
    s.frames(2);
    let plain = view_pixels(&mut s);
    let answers = s.ed.stage_json(HOUSE_SCRIPT)?;
    let ok = answers[0].iter().all(|a| matches!(a, vxr_app::review::Answer::Ok(_)));
    check(ok && answers[0].len() == 6, format!("a scripted request stages its 6 calls: {answers:?}"))?;
    s.frames(3);
    let card = s.ed.ui.review.clone().ok_or("no review card")?;
    check(
        card.counts == [22, 6, 392] && card.slots.len() == 1 && card.slots[0].slot == 3,
        format!(
            "card counts: +{} added, {} removed, {} repainted, slots {:?}",
            card.counts[0],
            card.counts[1],
            card.counts[2],
            card.slots.iter().map(|c| c.slot).collect::<Vec<_>>()
        ),
    )?;
    check(
        card.steps.len() == 5 && card.summary.is_some() && s.ed.ui.hits.contains_key("review-apply"),
        format!("card: {} steps, the model's summary, Apply on screen", card.steps.len()),
    )?;
    // Staged, not applied: removals stay in the map, the history has no new step.
    check(
        s.voxels() == v0 + 22 && s.ed.scene.history().position() == position,
        format!("staged on the scene: {} voxels in the map (removals kept), no undo step", s.voxels()),
    )?;
    let ghost = view_pixels(&mut s);
    let changed = differ(&ghost, &plain);
    check(changed > 2000, format!("the ghost and the red roof change {changed} pixels of the view"))?;
    s.frames(40);
    s.save_png(&dir.join("app-2x-review.png"))?;
    // Every other edit waits: a click in the view, Cmd-Z, Tab, Backspace, Cmd-S.
    let p = s.top_face_pixel([s.ed.width as f32 / 2.0, s.ed.height as f32 / 2.0])?;
    s.tool(Tool::Add, Shape::Voxel);
    s.stroke(p, &[]);
    s.frames_with(2, vec![key(egui::Key::Z, egui::Modifiers::COMMAND)]);
    s.frames_with(2, vec![key(egui::Key::Tab, egui::Modifiers::NONE)]);
    s.frames_with(2, vec![key(egui::Key::S, egui::Modifiers::COMMAND)]);
    check(
        s.ed.review.is_some() && s.voxels() == v0 + 22 && !s.host.contains(&Action::Save),
        "a click, Cmd-Z, Tab and Cmd-S wait while the change is under review".into(),
    )?;
    // Before shows the scene as it was, with no ghost; After shows the change again.
    s.ui_click("review-before")?;
    s.frames(3);
    check(same(&s) && s.ed.ui.review.as_ref().is_some_and(|c| c.before), "Before: the scene as it was".into())?;
    let off = differ(&view_pixels(&mut s), &plain);
    check(off == 0, format!("Before draws the view as the scene was: {off} pixels differ"))?;
    s.frames(40);
    s.save_png(&dir.join("app-2x-review-before.png"))?;
    s.ui_click("review-after")?;
    let back = differ(&view_pixels(&mut s), &ghost);
    check(s.voxels() == v0 + 22 && back == 0, format!("After: the change again ({back} pixels differ)"))?;
    // Dropping the door step takes its 6 removals out, and back. The card stops above the
    // render corner, so its step list scrolls to the door.
    s.frames(2);
    if !s.ed.ui.hits.contains_key("review-step-4") {
        let over = s.at("review-step-0")?;
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -200.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::NONE,
        };
        s.frames_with(1, vec![egui::Event::PointerMoved(over)]);
        s.frames_with(20, vec![wheel]);
    }
    s.ui_click("review-step-4")?;
    let c = s.ed.ui.review.clone().ok_or("no card")?;
    check(c.counts == [22, 0, 392] && c.steps[4].dropped, format!("dropping the door step: {:?}", c.counts))?;
    s.ui_click("review-step-4")?;
    check(s.ed.ui.review.as_ref().is_some_and(|c| c.counts == [22, 6, 392]), "keeping it again".into())?;
    // The ask field takes text; Escape in it leaves the field, not the review.
    s.type_into("review-ask", "make the flag blue")?;
    check(s.ed.asks == ["make the flag blue"], format!("ask for changes reaches the assistant hook: {:?}", s.ed.asks))?;
    // The ask above opened the assistant panel (no key yet): the card moved left of it.
    s.frames(4);
    s.ui_click("review-ask")?;
    s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
    check(s.ed.review.is_some(), "Escape in the ask field keeps the review".into())?;
    // Discard (the button) and Escape leave the scene as it was, with no undo step.
    s.ui_click("review-discard")?;
    check(
        s.ed.review.is_none() && same(&s) && s.ed.scene.history().position() == position,
        "Discard: the scene as it was, no undo step".into(),
    )?;
    s.ed.stage_json(HOUSE_SCRIPT)?;
    s.frames(2);
    s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
    check(s.ed.review.is_none() && same(&s) && s.ed.scene.history().position() == position, "Escape discards".into())?;
    // Apply (Enter): one undo step named after the request.
    s.ed.stage_json(HOUSE_SCRIPT)?;
    s.frames(2);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    let label = s.ed.scene.history().undo_label().map(str::to_string);
    check(
        s.ed.review.is_none()
            && s.voxels() == v0 + 22 - 6
            && s.ed.scene.history().position() == position + 1
            && label.as_deref() == Some("AI: make the roof red, add a flag and open a door"),
        format!("Enter applies as one undo step: {label:?}"),
    )?;
    s.frames(2);
    s.save_png(&dir.join("app-2x-review-applied.png"))?;
    s.ed.undo();
    check(same(&s), "undo puts the house back".into())?;
    s.ed.redo();
    check(s.voxels() == v0 + 16 && s.ed.scene.palette[3] == [0xD9, 0x4A, 0x3A, 255], "redo applies it again".into())?;
    s.ed.undo();
    // Over 10,000 cells the card asks before staging more: Stop keeps what is staged, Allow runs it.
    let big = r#"{"prompt": "fill the sky", "calls": [
        {"name": "place", "input": {"cells": [[-16, 31, -16]], "slot": 3}},
        {"name": "box", "input": {"from": [-16, 10, -16], "to": [15, 30, 15], "slot": 60}},
        {"name": "done", "input": {"summary": "a block of sky"}}]}"#;
    s.ed.stage_json(big)?;
    s.frames(3);
    let held = s.ed.ui.review.as_ref().and_then(|c| c.held);
    check(
        held == Some((10_000, 200_000)) && s.ed.ui.hits.contains_key("review-allow"),
        format!("a big change is held: {held:?}"),
    )?;
    s.frames(20);
    s.save_png(&dir.join("app-2x-review-held.png"))?;
    s.ui_click("review-stop")?;
    let c = s.ed.ui.review.clone().ok_or("no card")?;
    check(c.held.is_none() && c.counts == [1, 0, 0], format!("Stop keeps what is staged: {:?}", c.counts))?;
    s.ui_click("review-discard")?;
    s.ed.stage_json(big)?;
    s.frames(2);
    s.ui_click("review-allow")?;
    let c = s.ed.ui.review.clone().ok_or("no card")?;
    check(c.held.is_none() && c.counts[0] == 1 + 32 * 21 * 32, format!("Allow stages it: +{} added", c.counts[0]))?;
    s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
    check(same(&s), "and Escape drops it all".into())?;
    Ok(())
}

/// A change under review on a phone held upright (390x844, 3x): the assistant opens as a sheet
/// over the lower half only, so the scene and the change's ghost show above it, with Before,
/// Discard and Apply pinned at the sheet's bottom and the card's top scrolling above them, open
/// on its top under the tabs. Closing the sheet sticks while the change waits, and the
/// sparkles button opens it again on the card. Writes `app-3x-phone-390x844-review.png`.
fn review_phone(dir: &Path) -> Result<(), String> {
    let mut s = Shot::sized(house(), "house.vox", 3.0, (390, 844))?;
    s.ed.set_touch(true);
    s.frames(3);
    let plain = view_pixels(&mut s);
    let position = s.ed.scene.history().position();
    s.ed.stage_json(HOUSE_SCRIPT)?;
    s.frames(3);
    let ghost = view_pixels(&mut s);
    // The view's pixels the ghost changes where no UI covers them, below the top bar (the
    // card's parts count as the sheet that clips them).
    let shown = |s: &Shot| {
        let screen = s.ed.ctx.content_rect();
        let (w, ppp) = (s.ed.width as usize, s.ed.width as f32 / screen.width());
        let top = s.ed.ui.hits.get("ai-toggle").map_or(0.0, |r| r.bottom());
        let a = plain.as_chunks::<4>().0.iter();
        a.zip(ghost.as_chunks::<4>().0)
            .enumerate()
            .filter(|(i, (x, y))| {
                let p = egui::pos2((i % w) as f32 / ppp, (i / w) as f32 / ppp);
                x != y && p.y > top && !s.ed.ui.hits.iter().any(|(n, r)| !n.starts_with("review") && r.contains(p))
            })
            .count()
    };
    // In the sheet's thread: under its tabs, above its bottom.
    let in_sheet = |s: &Shot| {
        let (sheet, tabs) = (s.ed.ui.hits.get("assistant"), s.ed.ui.hits.get("ai-tab-chat"));
        let thread = sheet.zip(tabs).map(|(sh, t)| egui::Rect::from_min_max(egui::pos2(sh.left(), t.bottom()), sh.max));
        ["review-before", "review-discard", "review-apply"]
            .iter()
            .all(|n| s.ed.ui.hits.get(*n).zip(thread).is_some_and(|(r, th)| th.contains_rect(*r)))
    };
    let half = s.ed.ctx.content_rect().height() / 2.0;
    let sheet = s.ed.ui.hits.get("assistant").copied().ok_or("the review opens no sheet")?;
    let seen = shown(&s);
    check(
        s.ed.ui.ai_open && sheet.height() <= half && in_sheet(&s) && seen > 2000,
        format!(
            "upright phone review: the sheet ({sheet:?}) takes at most half the screen, {seen} pixels of the ghost show above it, Before, Discard and Apply are in it ({})",
            in_sheet(&s)
        ),
    )?;
    // The card opens on its top under the tabs, its footer pinned under the thread.
    let (card, tabs, apply) = (
        s.ed.ui.hits.get("review").copied().ok_or("no review card")?,
        s.ed.ui.hits.get("ai-tab-chat").copied().ok_or("no tabs")?,
        s.ed.ui.hits.get("review-apply").copied().ok_or("no Apply")?,
    );
    check(
        card.top() >= tabs.bottom() && card.top() - tabs.bottom() < 20.0 && apply.bottom() <= sheet.bottom(),
        format!("the card opens on its top under the tabs ({card:?}), Apply pinned in the sheet ({apply:?})"),
    )?;
    s.frames(40);
    s.save_png(&dir.join("app-3x-phone-390x844-review.png"))?;
    s.ui_click("ai-close")?;
    s.frames(3);
    let all = shown(&s);
    check(
        !s.ed.ui.ai_open && s.ed.review.is_some() && !s.ed.ui.hits.contains_key("assistant") && all > seen,
        format!("closing the sheet sticks while the change waits: {all} pixels of the ghost show"),
    )?;
    s.ui_click("ai-toggle")?;
    s.frames(3);
    check(s.ed.ui.ai_open && in_sheet(&s), "the sparkles button opens the sheet on the card again".into())?;
    // A request still running keeps the composer's Stop in the sheet, to keep what it staged.
    s.ed.ui.chat.running = true;
    s.frames(2);
    let stop =
        s.ed.ui.hits.get("ai-stop").zip(s.ed.ui.hits.get("assistant")).is_some_and(|(r, sh)| sh.contains_rect(*r));
    s.ed.ui.chat.running = false;
    s.frames(2);
    check(stop, "a running request shows Stop in the review sheet".into())?;
    s.ui_click("review-apply")?;
    check(
        s.ed.review.is_none() && s.ed.scene.history().position() == position + 1,
        "Apply in the sheet lands the change as one undo step".into(),
    )?;
    Ok(())
}

/// The voxel view alone (the march, under the UI), without the render corner or a cursor.
fn view_pixels(s: &mut Shot) -> Vec<u8> {
    let shown = s.ed.ui.show_render;
    s.ed.ui.show_render = false;
    s.ed.pointer_moved(None);
    s.frames(2);
    let px = pollster::block_on(read_texture(&s.ed.gpu.device, &s.ed.gpu.queue, &s.ed.renderer.color));
    s.ed.ui.show_render = shown;
    px
}

fn differ(a: &[u8], b: &[u8]) -> usize {
    a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0).filter(|(x, y)| x != y).count()
}

/// A change of about 100,000 cells on the island at 3024x1964, as Phase AI test 6 measured
/// it: the frame with its ghost against the frame without, and Apply and Discard each from
/// the call until the next frame is drawn (the bar is 50 ms on a hardware GPU).
fn review_times(scene: &Path) -> Result<(), String> {
    let (sc, name) = crate::native::open(scene)?;
    let mut s = Shot::sized(sc, &name, 2.0, (1512, 982))?;
    s.ed.ui.show_render = false;
    s.frames(4);
    let script = r#"{"prompt": "change a lot", "calls": [
        {"name": "box", "input": {"from": [20, 14, -64], "to": [63, 30, 63], "slot": 3}},
        {"name": "box", "input": {"from": [-64, 6, -64], "to": [-24, 30, 63], "mode": "erase"}},
        {"name": "box", "input": {"from": [-23, 0, -64], "to": [19, 30, 63], "slot": 12, "mode": "paint"}}]}"#;
    let median = |mut t: Vec<f64>| {
        t.sort_by(f64::total_cmp);
        t[t.len() / 2]
    };
    let frame = |s: &mut Shot| {
        let mut t = Vec::new();
        for _ in 0..60 {
            let t0 = std::time::Instant::now();
            s.frames(1);
            let _ = s.ed.gpu.device.poll(wgpu::PollType::wait_indefinitely());
            t.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        median(t)
    };
    let stage = |s: &mut Shot| -> Result<[usize; 3], String> {
        s.ed.stage_json(script)?;
        if s.ed.review.as_ref().is_some_and(|r| !r.held.is_empty()) {
            let r = s.ed.review.as_mut().unwrap();
            r.allow(&mut s.ed.scene);
        }
        s.frames(2);
        Ok(s.ed.ui.review.as_ref().map(|c| c.counts).unwrap_or_default())
    };
    let plain = frame(&mut s);
    let counts = stage(&mut s)?;
    let staged = frame(&mut s);
    let (mut apply, mut discard) = (Vec::new(), Vec::new());
    for _ in 0..5 {
        let t0 = std::time::Instant::now();
        s.ed.apply_review();
        s.frames(1);
        let _ = s.ed.gpu.device.poll(wgpu::PollType::wait_indefinitely());
        apply.push(t0.elapsed().as_secs_f64() * 1000.0);
        s.ed.undo();
        s.frames(1);
        stage(&mut s)?;
        let t0 = std::time::Instant::now();
        s.ed.discard_review();
        s.frames(1);
        let _ = s.ed.gpu.device.poll(wgpu::PollType::wait_indefinitely());
        discard.push(t0.elapsed().as_secs_f64() * 1000.0);
        stage(&mut s)?;
    }
    s.ed.discard_review();
    let (apply, discard) = (median(apply), median(discard));
    let total: usize = counts.iter().sum();
    println!(
        "info review on the island at 3024x1964 (median): a change of {total} cells (+{} added, {} removed, {} repainted), \
         frame {plain:.2} ms without it, {staged:.2} ms staged with its ghost; Apply {apply:.1} ms, Discard {discard:.1} ms \
         (each until the next frame is drawn)",
        counts[0], counts[1], counts[2]
    );
    check(total > 80_000, format!("the timed change is big: {total} cells"))?;
    // The bar is for a GPU: on a software one (lavapipe in CI) the next frame alone takes longer.
    if s.ed.gpu.adapter.get_info().device_type == wgpu::DeviceType::Cpu {
        println!("info a software GPU: Apply and Discard are not held to the 50 ms bar");
        return Ok(());
    }
    check(apply < 50.0 && discard < 50.0, format!("Apply {apply:.1} ms and Discard {discard:.1} ms are under 50 ms"))
}

/// Frame time of the island at full Retina (3024x1964), without and with the render corner,
/// while editing (pointer moving every frame), idle and orbiting (the camera moving every
/// frame, when the corner and the full render view must show the whole new view each frame).
/// Each frame waits for the GPU.
fn frame_times(scene: &Path) -> Result<(), String> {
    let (sc, name) = crate::native::open(scene)?;
    let mut s = Shot::sized(sc, &name, 2.0, (1512, 982))?;
    s.frames(4);
    let mid = [s.ed.width as f32 / 2.0, s.ed.height as f32 / 2.0];
    // The least share of the render image showing the current view, over the orbiting frames.
    let mut current = 1.0f32;
    let mut run = |s: &mut Shot, render: bool, editing: bool, orbit: bool| {
        s.ed.ui.show_render = render;
        s.frames(4);
        // A pause lets the render corner sample; without the corner it would only let the GPU
        // clock down, which swings the idle frame from about 2 to 11 ms.
        if render && !editing {
            std::thread::sleep(std::time::Duration::from_millis(350));
        }
        let mut t = Vec::new();
        for i in 0..90 {
            if editing {
                s.ed.pointer_moved(Some([mid[0] + (i % 7) as f32, mid[1]]));
            }
            if orbit {
                s.ed.cam.yaw += 0.03;
            }
            let t0 = std::time::Instant::now();
            s.frames(1);
            let _ = s.ed.gpu.device.poll(wgpu::PollType::wait_indefinitely());
            t.push(t0.elapsed().as_secs_f64() * 1000.0);
            if orbit {
                current = current.min(s.ed.preview.current());
            }
        }
        t.sort_by(f64::total_cmp);
        t[t.len() / 2]
    };
    let off = run(&mut s, false, true, false);
    // Help open and idle compares with Help closed and idle.
    let off_idle = run(&mut s, false, false, false);
    s.ed.ui.open_help();
    let help = run(&mut s, false, true, false);
    let help_idle = run(&mut s, false, false, false);
    s.ed.ui.close_help();
    let closed = run(&mut s, false, true, false);
    // The tour's card, its demo playing, compares with nothing open.
    s.ed.ui.start_tour();
    let tour = run(&mut s, false, true, false);
    let tour_idle = run(&mut s, false, false, false);
    s.ed.ui.end_tour(false);
    let on = run(&mut s, true, true, false);
    let idle = run(&mut s, true, false, false);
    let orbit = run(&mut s, true, true, true);
    let (ms, measured) = s.ed.preview.sample_ms();
    // Every voxel selected, so every hit pixel looks up the selection mask.
    s.ed.scene.select_all();
    let selected = run(&mut s, false, true, false);
    s.ed.scene.deselect();
    s.ed.cam.snap(vxr_render::View::Iso);
    let iso = run(&mut s, true, true, false);
    s.ed.cam.ortho = false;
    s.ed.ui.full_render = true;
    let full = run(&mut s, true, true, false);
    let full_orbit = run(&mut s, true, true, true);
    s.ed.ui.full_render = false;
    println!(
        "info frame time, island at 3024x1964 (median, CPU + GPU): {off:.2} ms without the render corner, \
         {on:.2} ms with it while editing, {idle:.2} ms idle, {orbit:.2} ms orbiting, {selected:.2} ms with every voxel selected, \
         {iso:.2} ms isometric with the render corner, {full:.2} ms in the full render view while editing, \
         {full_orbit:.2} ms orbiting it; one 640x360 sample {ms:.2} ms ({})",
        if measured { "timestamps" } else { "assumed" }
    );
    println!(
        "info frame time with Help, island at 3024x1964 (median, CPU + GPU, no render corner): \
         {off:.2} ms before opening it while editing, {off_idle:.2} ms idle, {help:.2} ms open while editing, \
         {help_idle:.2} ms open and idle, {closed:.2} ms closed again while editing; the tour's card \
         {tour:.2} ms while editing, {tour_idle:.2} ms idle"
    );
    check(
        current >= 1.0,
        format!(
            "orbiting, every frame of the render corner and the full render view shows only the new view ({:.0}% at least)",
            current * 100.0
        ),
    )
}

/// Help: the top bar button, F1 and Cmd-K "Help" open it, Escape and its close button shut it,
/// search filters the tiles, each tile plays its demo in a loop, Try closes Help and puts the
/// user in that tool, and the shortcuts row opens the command list. Closed, Help marches
/// nothing and asks for no frames. On touch and on a phone it fits the screen.
fn help(dir: &Path, load: &dyn Fn() -> Result<(Scene, String), String>) -> Result<(), String> {
    use vxr_app::demo::{DEMOS, Player};
    use vxr_app::theme::ThemeChoice;
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let (scene, name) = load()?;
    let mut s = Shot::new(scene, &name, 2.0)?;
    s.frames(3);
    check(
        s.ed.ui.hits.contains_key("help") && !s.ed.ui.help.open && s.ed.help_stats().0 == 0,
        "the top bar has a Help button, and Help starts closed".into(),
    )?;
    let theme = s.ed.ui.hits["theme"];
    let button = s.ed.ui.hits["help"];
    check(
        button.right() < theme.left() && (button.center().y - theme.center().y).abs() < 0.5,
        format!("the Help button sits left of the theme button ({button:?}, {theme:?})"),
    )?;
    let screen_w = s.ed.width as f32 / s.ed.ppp;
    let view_before = s.ed.ui.hits.get("render").copied();
    s.ui_click("help")?;
    s.frames(3);
    let panel = s.ed.ui.hits.get("help-panel").copied().ok_or("no help panel")?;
    check(
        s.ed.ui.help.open && (panel.width() - vxr_app::ui::HELP_W).abs() < 0.5 && panel.top() > button.bottom(),
        format!("the Help button opens Help, {:.0} points wide under the top bar ({panel:?})", panel.width()),
    )?;
    let corner = s.ed.ui.hits.get("render").copied();
    check(
        corner.zip(view_before).is_none_or(|(c, b)| c.right() <= panel.left() && c.right() < b.right()),
        format!("the render corner moves left of Help ({view_before:?} -> {corner:?})"),
    )?;
    check(panel.right() <= screen_w - 7.5, format!("Help stays on screen ({panel:?} in {screen_w} points)"))?;
    let names: Vec<_> = DEMOS.iter().map(|d| d.id).collect();
    let missing: Vec<_> = ["add", "orbit", "box", "select", "world"].iter().filter(|id| !names.contains(id)).collect();
    check(
        DEMOS.len() >= 10 && missing.is_empty() && s.ed.ui.hits.contains_key("help-search"),
        format!("Help has {} demos with the four gaps (missing: {missing:?}) and a search field", DEMOS.len()),
    )?;
    // The first rows show at once, each with its image.
    let shown = s.ed.ui.help.shown.clone();
    let textured = shown.iter().filter(|&&i| s.ed.ui.help.tiles.get(i).is_some_and(|t| t.texture.is_some())).count();
    check(
        shown.len() >= 4 && textured == shown.len() && s.ed.help_stats().0 <= shown.len(),
        format!("{} tiles show, {textured} with an image", shown.len()),
    )?;
    for id in ["add", "orbit", "box", "select"] {
        check(
            s.ed.ui.hits.contains_key(&format!("help-tile-{id}"))
                && s.ed.ui.hits.contains_key(&format!("help-try-{id}")),
            format!("the {id} tile and its Try show without scrolling"),
        )?;
    }
    // Each shown demo plays to its end and starts again.
    let longest = shown.iter().map(|&i| Player::new(i, 1.75).length()).fold(0.0, f64::max);
    let mut marched = 0;
    let n = (longest * 60.0).ceil() as usize + 20;
    for _ in 0..n {
        s.frames(1);
        marched += s.ed.help_stats().0;
    }
    let loops = s.ed.help_stats().1;
    let looped = shown.iter().filter(|&&i| loops.get(i).is_some_and(|&l| l >= 1)).count();
    check(
        looped == shown.len() && marched > shown.len() && marched < n * shown.len(),
        format!(
            "every shown tile loops ({looped} of {}) within {longest:.1} s, marching {marched} images over {n} frames",
            shown.len()
        ),
    )?;
    s.save_png(&dir.join("app-2x-help.png"))?;
    let hidden = (0..DEMOS.len()).filter(|i| !shown.contains(i)).collect::<Vec<_>>();
    check(
        hidden.iter().all(|&i| loops.get(i).is_none_or(|&l| l == 0)),
        format!("tiles scrolled out of view do not play ({hidden:?})"),
    )?;

    // Search filters the tiles by name, words and keys.
    s.ui_click("help-search")?;
    s.frames_with(2, vec![egui::Event::Text("box".into())]);
    let found: Vec<_> = s.ed.ui.help.shown.iter().map(|&i| DEMOS[i].id).collect();
    check(
        s.ed.ui.help.query == "box" && found.contains(&"box") && found.len() < shown.len(),
        format!("searching \"box\" shows {found:?}"),
    )?;
    let tool = s.ed.ui.tool;
    s.frames_with(2, vec![key(egui::Key::E, egui::Modifiers::NONE), egui::Event::Text("e".into())]);
    check(s.ed.ui.tool == tool && s.ed.ui.help.query == "boxe", "typing in the search field picks no tool".into())?;
    s.frames_with(2, vec![egui::Event::Text("zzzz".into())]);
    check(s.ed.ui.help.shown.is_empty(), format!("a search with no match shows no tiles ({:?})", s.ed.ui.help.shown))?;
    s.save_png(&dir.join("app-2x-help-none.png"))?;
    s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
    check(!s.ed.ui.help.open, "Escape in the search field closes Help".into())?;

    // Try: Help closes and the user is in that tool.
    s.ui_click("help")?;
    s.frames(3);
    check(
        s.ed.ui.help.open && !s.ed.ui.help.query.is_empty() && s.ed.ui.help.shown.is_empty(),
        "Help opens again on the last search".into(),
    )?;
    s.ed.ui.help.query.clear();
    s.frames(3);
    s.ui_click("help-try-box")?;
    check(
        !s.ed.ui.help.open
            && s.ed.ui.tool == Tool::Add
            && s.ed.ui.shape == Shape::Box
            && s.ed.ui.help.tried == Some("box"),
        format!("Box's Try closes Help and picks Add with the box brush ({:?} {:?})", s.ed.ui.tool, s.ed.ui.shape),
    )?;
    s.frames_with(2, vec![key(egui::Key::F1, egui::Modifiers::NONE)]);
    check(s.ed.ui.help.open, "F1 opens Help".into())?;
    s.ui_click("help-try-select")?;
    check(!s.ed.ui.help.open && s.ed.ui.tool == Tool::Select, "Select's Try picks Select".into())?;
    s.frames_with(2, vec![key(egui::Key::F1, egui::Modifiers::NONE)]);
    s.ui_click("help-try-orbit")?;
    let toast = s.ed.ui.toast_text().map(str::to_string);
    check(
        !s.ed.ui.help.open && toast.as_deref().is_some_and(|t| t.starts_with("Right-drag orbits")),
        format!("the camera tile's Try shows the camera keys ({toast:?})"),
    )?;
    s.frames_with(2, vec![key(egui::Key::F1, egui::Modifiers::NONE)]);
    s.frames_with(2, vec![key(egui::Key::F1, egui::Modifiers::NONE)]);
    check(!s.ed.ui.help.open, "F1 closes Help again".into())?;

    // Cmd-K "Help", the close button, Escape, and the shortcuts row.
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("help".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    check(s.ed.ui.help.open && s.ed.ui.cmdk.is_none(), "Cmd-K Help opens Help".into())?;
    s.ui_click("help-close")?;
    check(!s.ed.ui.help.open, "its close button closes it".into())?;
    s.frames_with(2, vec![key(egui::Key::F1, egui::Modifiers::NONE)]);
    s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
    check(!s.ed.ui.help.open, "Escape closes it".into())?;
    s.frames_with(2, vec![key(egui::Key::F1, egui::Modifiers::NONE)]);
    s.ui_click("help-shortcuts")?;
    check(s.ed.ui.cmdk.is_some() && s.ed.ui.help.open, "Help's Keyboard shortcuts row opens the command list".into())?;
    s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
    check(s.ed.ui.cmdk.is_none() && s.ed.ui.help.open, "Escape closes the command list first".into())?;
    s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);

    // Closed, Help costs nothing: no tile marches and no frame is asked for (once the toasts
    // and fades are over, with the render corner, which converges for a while, hidden).
    s.ed.ui.show_render = false;
    s.frames(150);
    let still = s.ed.repaint_after();
    check(
        !s.ed.ui.help.open && s.ed.help_stats().0 == 0 && still.is_none(),
        format!("closed, Help marches nothing and asks for no frame ({still:?})"),
    )?;

    // The assistant and Help side by side, and in another theme.
    s.ed.ui.show_render = true;
    s.ed.ui.theme = ThemeChoice::Paper;
    s.ui_click("ai-toggle")?;
    s.frames_with(2, vec![key(egui::Key::F1, egui::Modifiers::NONE)]);
    s.frames(3);
    let (panel, ai) = (s.ed.ui.hits.get("help-panel").copied(), s.ed.ui.hits.get("assistant").copied());
    check(
        panel.zip(ai).is_some_and(|(p, a)| p.right() <= a.left()),
        format!("with the assistant open, Help docks to its left ({panel:?}, {ai:?})"),
    )?;
    s.save_png(&dir.join("app-2x-help-paper-ai.png"))?;

    // A new scale (the window moved to another screen) frames the tiles again at their new
    // size, and the demos play on instead of starting over. The assistant closes first: the
    // window is narrower in points at the new scale, and there they take turns.
    s.ui_click("ai-toggle")?;
    s.frames(2);
    let loops = s.ed.help_stats().1;
    let (w, h, ppp) = (s.ed.width, s.ed.height, s.ed.native_ppp);
    s.ed.resize(w, h, ppp * 1.25);
    s.frames(480);
    let after = s.ed.help_stats().1;
    let textured = s.ed.ui.help.shown.iter().all(|&i| s.ed.ui.help.tiles.get(i).is_some_and(|t| t.texture.is_some()));
    check(
        s.ed.ui.help.open
            && textured
            && after.iter().zip(&loops).all(|(a, b)| a >= b)
            && after.iter().zip(&loops).any(|(a, b)| a > b),
        format!("a new scale keeps the demos playing ({loops:?} -> {after:?}, shown {:?})", s.ed.ui.help.shown),
    )?;
    s.ed.resize(w, h, ppp);
    s.frames_with(2, vec![key(egui::Key::F1, egui::Modifiers::NONE)]);

    // Try in the world edits a model, and only the mirror tile changes the mirror.
    s.frames_with(2, vec![key(egui::Key::Tab, egui::Modifiers::NONE)]);
    let world = s.ed.ui.world;
    s.frames_with(2, vec![key(egui::Key::F1, egui::Modifiers::NONE)]);
    s.ed.ui.help.query = "box".into();
    s.frames(3);
    s.ui_click("help-try-box")?;
    s.frames(2);
    check(
        world && !s.ed.ui.world && s.ed.ui.tool == Tool::Add && s.ed.ui.shape == Shape::Box,
        format!("in the world, Box's Try edits a model with the box brush (world {world}, now {})", s.ed.ui.world),
    )?;
    s.ed.ui.mirror = true;
    s.ed.ui.mirror_on = [false, false, true];
    for (id, on) in [("erase", [false, false, true]), ("mirror", [true, false, false])] {
        s.frames_with(2, vec![key(egui::Key::F1, egui::Modifiers::NONE)]);
        s.ed.ui.help.query = id.into();
        s.frames(3);
        s.ui_click(&format!("help-try-{id}"))?;
        check(
            s.ed.ui.mirror && s.ed.ui.mirror_on == on,
            format!("{id}'s Try leaves the mirror on {on:?} ({:?})", s.ed.ui.mirror_on),
        )?;
    }
    s.ed.ui.mirror = false;
    s.ed.ui.help.query.clear();

    // A window too narrow for the assistant and Help side by side: one closes the other. And
    // narrower still, Help stays on screen.
    for points in [(900, 700), (400, 700)] {
        let (scene, name) = load()?;
        let mut s = Shot::sized(scene, &name, 2.0, points)?;
        s.frames(3);
        s.ui_click("ai-toggle")?;
        let ai = s.ed.ui.ai_open;
        s.frames_with(2, vec![key(egui::Key::F1, egui::Modifiers::NONE)]);
        s.frames(3);
        let panel = s.ed.ui.hits.get("help-panel").copied();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(points.0 as f32, points.1 as f32));
        check(
            ai && !s.ed.ui.ai_open && s.ed.ui.help.open && panel.is_some_and(|p| screen.contains_rect(p)),
            format!("{}x{}: Help closes the assistant and fits the window ({panel:?})", points.0, points.1),
        )?;
        s.ui_click("ai-toggle")?;
        check(s.ed.ui.ai_open && !s.ed.ui.help.open, format!("{}x{}: the assistant closes Help", points.0, points.1))?;
    }

    // Touch: the same panel with finger-sized parts, then a phone's sheet.
    for (points, tag, theme) in [
        ((1180, 820), "touch", ThemeChoice::Neutral),
        ((390, 844), "phone", ThemeChoice::Paper),
        ((844, 390), "phone-land", ThemeChoice::Neutral),
    ] {
        let (scene, name) = load()?;
        let ppp = if tag == "touch" { 2.0 } else { 3.0 };
        let mut s = Shot::sized(scene, &name, ppp, points)?;
        s.ed.ui.theme = theme;
        s.ed.set_touch(true);
        s.frames(3);
        s.ui_click("help")?;
        s.frames(40);
        let (w, h) = (s.ed.width as f32 / s.ed.ppp, s.ed.height as f32 / s.ed.ppp);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w, h)).expand(0.5);
        let off: Vec<_> =
            s.ed.ui
                .hits
                .iter()
                .filter(|(n, r)| n.starts_with("help") && !screen.contains_rect(**r))
                .map(|(n, r)| format!("{n} {r:?}"))
                .collect();
        let shown = s.ed.ui.help.shown.len();
        let whole = s.ed.ui.hits.keys().filter(|n| n.starts_with("help-try-")).count();
        check(
            s.ed.ui.help.open
                && off.is_empty()
                && whole >= 1
                && shown >= whole
                && s.ed.ui.hits.contains_key("help-tour"),
            format!(
                "{tag}: Help fits the screen with its tour row ({w}x{h} points, off: {off:?}) and {whole} whole tile(s) of {shown}"
            ),
        )?;
        let (dock, panel) = (s.ed.ui.hits.get("dock").copied(), s.ed.ui.hits["help-panel"]);
        check(
            tag != "touch" || dock.is_some_and(|d| d.right() <= panel.left() && panel.right() >= w - 12.5),
            format!("{tag}: Help docks at the right, the dock left of it ({dock:?}, {panel:?})"),
        )?;
        check(
            !s.ed.ui.hits.contains_key("gestures") || tag == "touch",
            format!("{tag}: the gesture hints hide behind the sheet"),
        )?;
        s.save_png(&dir.join(format!("app-help-{tag}.png")))?;
        let first = s.ed.ui.help.shown.first().map(|&i| DEMOS[i].id).ok_or("no tile")?;
        s.ui_click(&format!("help-try-{first}"))?;
        check(
            !s.ed.ui.help.open && s.ed.ui.help.tried == Some(first),
            format!("{tag}: the {first} tile's Try closes Help"),
        )?;
    }
    Ok(())
}

/// The first-run tour: the host starts it once, its card at the right plays each step's demo
/// and waits for the real action through the pointer path, then moves on (by itself or with
/// Next). Skip and finish keep the seen flag; Cmd-K and Help's top row replay it. Touch and
/// phones get their own words and a card that stays clear of the dock and camera bar.
fn tour(dir: &Path) -> Result<(), String> {
    use vxr_app::demo::DEMOS;
    use vxr_app::theme::ThemeChoice;
    use vxr_app::ui::{STEPS, TOUR_W, TourStep};
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let none = egui::Modifiers::NONE;
    // A block of 4 x 2 x 3 to draw on and move, in an otherwise empty scene.
    let block = |s: &mut Shot| {
        let cells: Vec<_> =
            (50..54).flat_map(|x| (0..2).flat_map(move |y| (60..63).map(move |z| ([x, y, z], 12u8)))).collect();
        s.ed.scene.edit(cells);
        s.ed.frame_scene();
    };
    let at = |s: &Shot| s.ed.ui.tour.current();
    let seen_actions = |s: &Shot| s.host.iter().filter(|a| **a == Action::TourSeen).count();
    let mut s = Shot::new(Scene::new(NEW_SIZE), "Untitled", 2.0)?;
    block(&mut s);
    s.frames(3);
    check(at(&s).is_none() && !s.ed.ui.hits.contains_key("tour"), "the tour waits for the host to start it".into())?;
    s.ed.ui.projects_open = true;
    vxr_app::host::first_tour(&mut s.ed);
    check(at(&s).is_none(), "a launch that shows the projects list leaves the tour out".into())?;
    s.ed.ui.projects_open = false;
    s.ed.ui.tool = Tool::Erase;
    s.ed.ui.shape = Shape::Face;
    vxr_app::host::first_tour(&mut s.ed);
    s.frames(6);

    // Step 1, Add: the card at the top right of the view, the Add tool ringed, its demo playing.
    let screen_w = s.ed.width as f32 / s.ed.ppp;
    let card = s.ed.ui.hits.get("tour").copied().ok_or("no tour card")?;
    let add = DEMOS.iter().position(|d| d.id == "add");
    check(
        at(&s) == Some(TourStep::Add)
            && s.ed.ui.tool == Tool::Add
            && s.ed.ui.shape == Shape::Voxel
            && (card.width() - TOUR_W).abs() < 0.5
            && (card.right() - (screen_w - 12.0)).abs() < 0.5
            && (card.top() - 60.0).abs() < 0.5,
        format!("a first start opens the tour on Add with the one-voxel brush, the card at the top right ({card:?})"),
    )?;
    let (marched, _) = s.ed.tour_stats();
    check(
        s.ed.ui.tour.shown == add
            && s.ed.ui.tour.tile.texture.is_some()
            && s.ed.ui.hits.contains_key("tour-demo")
            && marched <= 1
            && s.ed.help_stats().0 == 0,
        format!("the card plays the add demo alone ({:?}, {marched} marched)", s.ed.ui.tour.shown),
    )?;
    let nav = s.ed.ui.hits.get("nav").copied();
    let clear =
        ["nav", "render", "stats", "hint"].iter().filter_map(|n| s.ed.ui.hits.get(*n)).all(|r| !r.intersects(card));
    check(
        s.ed.ui.hits.contains_key("tool-add")
            && s.ed.ui.hits.contains_key("tour-skip")
            && !s.ed.ui.hits.contains_key("tour-next")
            && !s.ed.ui.tour.done
            && clear,
        format!("Add is ringed, Skip shows and Next waits for the action, clear of the camera bar ({nav:?})"),
    )?;
    let (clear, b) = scene_clear_of_tour(&s.ed);
    check(
        clear && b[2] <= card.left() * s.ed.ppp,
        format!("the scene stands left of the card, clear of it ({b:?} px, card {card:?} pt)"),
    )?;
    // The assistant docks: it shifts the view in the frame the room narrows, and the scene is
    // framed in the new room all the same; closed again, in the wide room.
    s.ui_click("ai-toggle")?;
    s.frames(3);
    let (clear, b) = scene_clear_of_tour(&s.ed);
    let dock = s.ed.ui.hits.get("assistant").copied();
    let scene = egui::Rect::from_min_max(egui::pos2(b[0], b[1]), egui::pos2(b[2], b[3])) / s.ed.ppp;
    check(
        s.ed.ui.ai_open && s.ed.ui.hits.contains_key("tour") && clear && dock.is_some_and(|d| !d.intersects(scene)),
        format!("with the assistant docked the scene stands clear of the card and the assistant ({b:?} px)"),
    )?;
    s.ui_click("ai-toggle")?;
    s.frames(3);
    let (clear, b) = scene_clear_of_tour(&s.ed);
    check(!s.ed.ui.ai_open && clear, format!("closed again, the scene stands clear of the card ({b:?} px)"))?;
    s.frames(30);
    s.save_png(&dir.join("app-2x-tour.png"))?;
    let v = s.voxels();
    let top = s.top_face_pixel(project(&s.ed, [51.5, 1.99, 61.5]))?;
    s.stroke(top, &[[20.0, 0.0]]);
    s.frames(2);
    check(
        s.voxels() > v && s.ed.ui.tour.done && s.ed.ui.hits.contains_key("tour-next") && at(&s) == Some(TourStep::Add),
        format!("drawing with Add does the step: Done and Next show ({v} -> {} voxels)", s.voxels()),
    )?;
    s.save_png(&dir.join("app-2x-tour-done.png"))?;
    s.frames(80);
    check(at(&s) == Some(TourStep::Look) && !s.ed.ui.tour.done, "a moment later the tour moves on to Look".into())?;

    // Step 2, Look: a right-drag orbits and does it; Next moves on at once.
    let orbit = DEMOS.iter().position(|d| d.id == "orbit");
    s.frames(2);
    check(s.ed.ui.tour.shown == orbit, format!("Look plays the orbit demo ({:?})", s.ed.ui.tour.shown))?;
    let mid = [s.ed.width as f32 / 2.0, s.ed.height as f32 / 2.0];
    let yaw = s.ed.cam.yaw;
    s.ed.pointer_moved(Some(mid));
    s.ed.button(Button::Right, true, false);
    s.ed.pointer_moved(Some([mid[0] + 40.0, mid[1]]));
    s.ed.button(Button::Right, false, false);
    s.frames(2);
    check(s.ed.cam.yaw != yaw && s.ed.ui.tour.done, "a right-drag orbits and does Look".into())?;
    s.ui_click("tour-next")?;
    check(at(&s) == Some(TourStep::Box), "Next moves on to Box at once".into())?;

    // Step 3, Box: B, a drag for the base, up for the height, a click to place it.
    s.frames(2);
    check(s.ed.ui.hits.contains_key("brush-box"), "Box rings the box brush".into())?;
    s.frames_with(2, vec![key(egui::Key::B, none)]);
    let base = project(&s.ed, [44.5, 0.0, 70.5]);
    s.stroke(base, &[[40.0, 10.0], [80.0, 20.0]]);
    check(s.ed.lifting() && !s.ed.ui.tour.done, "the base alone is not the box yet".into())?;
    let up = [base[0] + 80.0, base[1] - 100.0];
    s.ed.pointer_moved(Some(up));
    s.stroke(up, &[]);
    s.frames(2);
    check(!s.ed.lifting() && s.ed.ui.tour.done, "placing the lifted box does Box".into())?;
    s.frames(80);
    check(at(&s) == Some(TourStep::Move), "then the tour moves on to Move".into())?;

    // Step 4, Move: S, a box select around the block, a drag by one of its voxels.
    s.frames(2);
    check(s.ed.ui.hits.contains_key("select"), "Move rings Select".into())?;
    s.frames_with(2, vec![key(egui::Key::S, none)]);
    let corners = [
        project(&s.ed, [49.0, 2.5, 59.0]),
        project(&s.ed, [55.0, 2.5, 59.0]),
        project(&s.ed, [49.0, -0.5, 64.0]),
        project(&s.ed, [55.0, -0.5, 64.0]),
    ];
    let x0 = corners.iter().map(|c| c[0]).fold(f32::MAX, f32::min);
    let x1 = corners.iter().map(|c| c[0]).fold(f32::MIN, f32::max);
    let y0 = corners.iter().map(|c| c[1]).fold(f32::MAX, f32::min);
    let y1 = corners.iter().map(|c| c[1]).fold(f32::MIN, f32::max);
    s.stroke([x0, y0], &[[(x1 - x0) / 2.0, (y1 - y0) / 2.0], [x1 - x0, y1 - y0]]);
    check(s.ed.scene.selected_count() > 0 && !s.ed.ui.tour.done, "a box select alone is not the move".into())?;
    let a_top = project(&s.ed, [51.5, 1.99, 61.5]);
    s.stroke(a_top, &[]);
    check(!s.ed.ui.tour.done, "a click on the selection that does not move it is not the move".into())?;
    s.ed.pointer_moved(Some(a_top));
    s.ed.button(Button::Left, true, false);
    // The orbit in Look turned the view, so drag across the screen rather than to a cell.
    s.ed.pointer_moved(Some([a_top[0] + 40.0, a_top[1]]));
    s.ed.pointer_moved(Some([a_top[0] + 80.0, a_top[1]]));
    s.ed.button(Button::Left, false, false);
    s.frames(2);
    check(s.ed.ui.tour.done, "dragging the selection does Move".into())?;
    s.frames(80);

    // Step 5, Help: the Help button ringed, Open Help and Done, no demo; opening Help ends it.
    check(
        at(&s) == Some(TourStep::Help)
            && s.ed.ui.tour.shown.is_none()
            && s.ed.ui.hits.contains_key("tour-help")
            && s.ed.ui.hits.contains_key("tour-skip")
            && !s.ed.ui.hits.contains_key("tour-demo")
            && s.ed.ui.tour.step == Some(STEPS.len() - 1),
        "the last step points at Help, with Open Help and Done and no demo".into(),
    )?;
    s.save_png(&dir.join("app-2x-tour-help.png"))?;
    s.ui_click("tour-help")?;
    check(
        s.ed.ui.help.open
            && at(&s).is_none()
            && s.ed.ui.tour.seen
            && s.ed.ui.tour.ended == Some("finished")
            && seen_actions(&s) == 1
            && !s.ed.ui.hits.contains_key("tour"),
        format!("Open Help finishes the tour and keeps the seen flag ({:?})", s.ed.ui.tour.ended),
    )?;

    // Help's top row replays it, and says it was done.
    let row = s.ed.ui.hits.get("help-tour").copied().ok_or("no tour row in Help")?;
    let search = s.ed.ui.hits.get("help-search").copied().ok_or("no search field")?;
    check(row.bottom() < search.top(), format!("Help's tour row sits above its search ({row:?}, {search:?})"))?;
    s.frames(30);
    s.save_png(&dir.join("app-2x-help-tour-row.png"))?;
    s.ui_click("help-tour")?;
    s.frames(2);
    check(
        !s.ed.ui.help.open && at(&s) == Some(TourStep::Add) && s.ed.ui.tour.ended.is_none(),
        "Help's Take the tour row closes Help and starts the tour again".into(),
    )?;
    // Help open over the tour hides the card; closed again, the step is back.
    s.frames_with(2, vec![key(egui::Key::F1, none)]);
    check(
        s.ed.ui.help.open && at(&s) == Some(TourStep::Add) && !s.ed.ui.hits.contains_key("tour"),
        "Help opened before the last step hides the card and keeps the step".into(),
    )?;
    s.frames_with(2, vec![key(egui::Key::F1, none)]);
    check(s.ed.ui.hits.contains_key("tour"), "Help closed again shows the card".into())?;
    s.ui_click("tour-skip")?;
    check(
        at(&s).is_none() && s.ed.ui.tour.ended == Some("skipped") && seen_actions(&s) == 2,
        "Skip ends the tour and keeps the seen flag".into(),
    )?;
    s.frames(3);
    let (marched, _) = s.ed.tour_stats();
    check(!s.ed.ui.hits.contains_key("tour") && marched == 0, "closed, the tour draws and marches nothing".into())?;
    let (framed, c) = scene_framed(&s.ed);
    check(framed, format!("the card gone, the scene is framed in the whole view again ({c:?})"))?;
    vxr_app::host::first_tour(&mut s.ed);
    check(at(&s).is_none(), "once seen, a start leaves the tour out".into())?;

    // Cmd-K replays it, and in the world it edits a model.
    s.frames_with(2, vec![key(egui::Key::Tab, none)]);
    let world = s.ed.ui.world;
    s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(1, vec![egui::Event::Text("take the tour".into())]);
    s.frames_with(2, vec![key(egui::Key::Enter, none)]);
    s.frames(2);
    check(
        at(&s) == Some(TourStep::Add) && s.ed.ui.cmdk.is_none() && (!world || !s.ed.ui.world),
        format!("Cmd-K Take the tour starts it again, editing a model (world was {world})"),
    )?;
    s.ed.ui.theme = ThemeChoice::Paper;
    s.frames(30);
    s.save_png(&dir.join("app-2x-tour-paper.png"))?;

    // Touch and phones: tap and finger words, a card clear of the dock and camera bar.
    for (points, tag, theme) in [
        ((1180, 820), "touch", ThemeChoice::Neutral),
        ((820, 1180), "touch-tall", ThemeChoice::Paper),
        ((390, 844), "phone", ThemeChoice::Paper),
        ((844, 390), "phone-land", ThemeChoice::Neutral),
    ] {
        let ppp = if tag.starts_with("touch") { 2.0 } else { 3.0 };
        let mut s = Shot::sized(Scene::new(NEW_SIZE), "Untitled", ppp, points)?;
        block(&mut s);
        s.ed.ui.theme = theme;
        s.ed.set_touch(true);
        s.frames(3);
        vxr_app::host::first_tour(&mut s.ed);
        s.frames(30);
        let (w, h) = (s.ed.width as f32 / s.ed.ppp, s.ed.height as f32 / s.ed.ppp);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w, h)).expand(0.5);
        let card = s.ed.ui.hits.get("tour").copied().ok_or(format!("{tag}: no tour card"))?;
        let over: Vec<_> = ["dock", "dock-brushes", "dock-more", "nav", "render", "gestures", "tree"]
            .iter()
            .filter(|n| s.ed.ui.hits.get(**n).is_some_and(|r| r.intersects(card)))
            .collect();
        let off: Vec<_> =
            s.ed.ui
                .hits
                .iter()
                .filter(|(n, r)| n.starts_with("tour") && !screen.contains_rect(**r))
                .map(|(n, _)| n)
                .collect();
        check(
            off.is_empty()
                && over.is_empty()
                && s.ed.ui.hits.contains_key("tool-add")
                && (!tag.starts_with("touch") || (card.left() - 12.0).abs() < 0.5 && (card.top() - 60.0).abs() < 0.5),
            format!("{tag}: the card fits the screen ({card:?}, off {off:?}) clear of {over:?}"),
        )?;
        let demo = s.ed.ui.hits.contains_key("tour-demo");
        check(
            demo == (tag != "phone-land") && (!demo || s.ed.ui.tour.tile.texture.is_some()),
            format!("{tag}: the card plays its demo where the screen has room for it ({demo})"),
        )?;
        // The card stands over part of the view: the scene stands in the room it leaves.
        let (clear, b) = scene_clear_of_tour(&s.ed);
        check(clear, format!("{tag}: the scene stands clear of the card and panels ({b:?} px, card {card:?} pt)"))?;
        if tag == "touch" {
            // The room changes while the card shows (in the browser the render corner comes a
            // few frames after it): the scene is framed in the new room, unless the user moved
            // the camera since.
            let framed = s.ed.cam;
            s.ed.ui.show_render = false;
            s.frames(3);
            let grown = s.ed.cam != framed;
            s.ed.ui.show_render = true;
            s.frames(3);
            let (clear, b) = scene_clear_of_tour(&s.ed);
            check(
                grown && clear,
                format!("{tag}: the room changed, the scene is framed in the new room ({grown}, {b:?} px)"),
            )?;
            let framed = s.ed.cam;
            // The user orbits, and a frame later the room changes.
            s.ed.cam.yaw += 0.3;
            let moved = s.ed.cam;
            s.frames(1);
            s.ed.ui.show_render = false;
            s.frames(3);
            check(s.ed.cam == moved, format!("{tag}: after the user moves the camera, a new room keeps it"))?;
            s.ed.ui.show_render = true;
            s.ed.cam = framed;
            s.frames(3);
        }
        s.save_png(&dir.join(format!("app-tour-{tag}.png")))?;
        // A tap does Add, as a click does.
        let v = s.voxels();
        let p = s.top_face_pixel(project(&s.ed, [51.5, 1.99, 61.5]))?;
        s.stroke(p, &[]);
        s.frames(2);
        check(s.voxels() > v && s.ed.ui.tour.done, format!("{tag}: a tap does Add"))?;
        let phone = tag.starts_with("phone");
        check(
            !phone || !["nav", "render", "gestures"].iter().any(|n| s.ed.ui.hits.contains_key(*n)),
            format!("{tag}: on a phone the card takes the room of the camera bar, render corner and hints"),
        )?;
        if phone {
            // A flyout that opens by itself waits under the card; one the user opens takes its room.
            s.frames(80);
            s.ed.ui.tool = Tool::Select;
            s.frames(2);
            check(
                s.ed.ui.hits.contains_key("tour") && !s.ed.ui.hits.contains_key("selection"),
                format!("{tag}: the selection flyout waits under the card"),
            )?;
            s.ui_click("dock-color")?;
            s.frames(2);
            let palette = s.ed.ui.hits.get("palette").copied();
            check(
                s.ed.ui.palette_open && !s.ed.ui.hits.contains_key("tour") && palette.is_some(),
                format!("{tag}: the palette opened takes the card's room ({palette:?})"),
            )?;
            s.ui_click("dock-color")?;
            s.frames(2);
            check(
                !s.ed.ui.palette_open && s.ed.ui.hits.contains_key("tour") && at(&s) == Some(TourStep::Look),
                format!("{tag}: the palette closed, the card is back on its step ({:?})", at(&s)),
            )?;
            s.ed.ui.tool = Tool::Add;
        }
        s.ui_click("tour-skip")?;
        s.frames(2);
        check(
            s.ed.ui.tour.seen
                && at(&s).is_none()
                && s.ed.ui.hits.contains_key("nav")
                && s.ed.ui.hits.contains_key("gestures"),
            format!("{tag}: Skip ends it, and the camera bar and hints come back"),
        )?;
        let (framed, c) = scene_framed(&s.ed);
        check(framed, format!("{tag}: the card gone, the scene is framed in the whole view again ({c:?})"))?;
    }

    // A world at launch: the tour edits a model, and on a tablet its card stands right of the
    // scene tree.
    let world = vxr_vox::fixtures::all()
        .into_iter()
        .find(|f| f.name == "22-world")
        .ok_or("no 22-world fixture")?
        .builder
        .build()
        .write();
    let mut s = Shot::sized(Scene::from_vox(&world)?, "22-world.vox", 2.0, (1180, 820))?;
    s.ed.set_touch(true);
    let was = s.ed.scene.at();
    vxr_app::host::first_tour(&mut s.ed);
    s.frames(30);
    let tree = s.ed.ui.hits.get("tree").copied().ok_or("no scene tree")?;
    let card = s.ed.ui.hits.get("tour").copied().ok_or("no tour card")?;
    check(
        was == vxr_core::history::At::World
            && at(&s) == Some(TourStep::Add)
            && s.ed.scene.at() != vxr_core::history::At::World
            && !card.intersects(tree)
            && (card.left() - tree.right() - 8.0).abs() < 0.5
            && (card.width() - TOUR_W).abs() < 0.5,
        format!("a world at launch: the tour edits a model, its card right of the tree ({card:?}, tree {tree:?})"),
    )?;
    s.save_png(&dir.join("app-tour-touch-tree.png"))?;
    Ok(())
}

/// The palette editor, through egui input on the drawn UI: live recolour, one undo step per
/// edit, hex and RGB fields, swap and copy by button and by Cmd-drag, Escape.
fn palette(s: &mut Shot, dir: &Path) -> Result<(), String> {
    s.frames(2);
    let counts = s.ed.scene.map.counts;
    let used = (1..256).max_by_key(|&i| counts[i]).unwrap() as u8;
    s.ed.ui.slot = used;
    s.frames(2);
    s.ui_click("rail-color")?;
    check(s.ed.ui.palette_open, "the rail's colour button opens the palette".into())?;
    s.ui_click("edit-color")?;
    check(s.ed.ui.color_edit.is_some(), format!("Edit opens the color editor on slot {used}"))?;
    let before = s.ed.scene.palette[used as usize];
    let voxels = s.voxels();

    // Drag across the saturation/value square: the colour shows while dragging, one undo step.
    let sv = s.ed.ui.hits["sv"];
    let undo_before = s.ed.scene.history().can_undo();
    s.ui_drag(sv.left_top() + egui::vec2(4.0, 4.0), sv.center() + egui::vec2(30.0, 10.0), egui::Modifiers::NONE);
    let dragged = s.ed.scene.palette[used as usize];
    check(
        dragged != before && s.voxels() == voxels && s.ed.scene.map.counts == counts,
        format!("dragging in the color square recolors slot {used} live: {before:?} -> {dragged:?}, no voxel changed"),
    )?;
    s.save_png(&dir.join("app-2x-palette.png"))?;
    s.ed.undo();
    check(
        s.ed.scene.palette[used as usize] == before && s.ed.scene.history().can_undo() == undo_before,
        "one undo returns the color from before the drag".into(),
    )?;
    s.ed.redo();
    s.frames(2);

    s.type_into("field-hex", "#ff8800")?;
    let c = s.ed.scene.palette[used as usize];
    check(c[..3] == [0xff, 0x88, 0x00], format!("hex field sets {c:?}"))?;
    s.type_into("field-g", "200")?;
    let c = s.ed.scene.palette[used as usize];
    check(c[..3] == [0xff, 200, 0x00], format!("G field sets {c:?}"))?;
    s.type_into("field-h", "240")?;
    let c = s.ed.scene.palette[used as usize];
    check(c[2] > c[0] && c[2] > c[1], format!("H field turns it blue: {c:?}"))?;
    s.ed.undo();
    check(s.ed.scene.palette[used as usize][..3] == [0xff, 200, 0x00], "each field edit is one undo step".into())?;

    // Swap with an unused slot: the voxels move with the colour, so the scene looks the same.
    let free = (1..=64u8).find(|&i| counts[i as usize] == 0).ok_or("no unused slot in the first 64")?;
    let (cu, cf) = (s.ed.scene.palette[used as usize], s.ed.scene.palette[free as usize]);
    s.ui_click("swap")?;
    check(s.ed.ui.slot_op.is_some(), "Swap with… arms the next swatch click".into())?;
    s.ui_click(&format!("sw{free}"))?;
    let m = &s.ed.scene.map;
    check(
        s.ed.scene.palette[free as usize] == cu
            && s.ed.scene.palette[used as usize] == cf
            && m.counts[free as usize] == counts[used as usize]
            && m.counts[used as usize] == 0
            && s.ed.ui.slot == free,
        format!("swap slots {used} and {free}: colors and {} voxels trade places", counts[used as usize]),
    )?;
    s.ed.undo();
    check(
        s.ed.scene.map.counts == counts && s.ed.scene.palette[used as usize] == cu,
        "one undo reverts the swap".into(),
    )?;

    // Copy the colour to another slot.
    s.ed.ui.slot = used;
    s.frames(2);
    s.ui_click("copy")?;
    s.ui_click(&format!("sw{}", free + 1))?;
    check(s.ed.scene.palette[free as usize + 1] == cu, format!("copy slot {used} to slot {}", free + 1))?;
    s.ed.undo();

    // Replace: the colour's voxels take another slot and both slots keep their colours.
    s.ed.ui.slot = used;
    s.frames(2);
    s.ui_click("replace")?;
    check(s.ed.ui.slot_op == Some(vxr_app::ui::SlotOp::Replace), "Replace… arms the next swatch click".into())?;
    s.save_png(&dir.join("color-replace.png"))?;
    s.ui_click(&format!("sw{free}"))?;
    let m = &s.ed.scene.map;
    let n = counts[used as usize];
    check(
        m.counts[free as usize] == n
            && m.counts[used as usize] == 0
            && (s.ed.scene.palette[used as usize], s.ed.scene.palette[free as usize]) == (cu, cf)
            && s.ed.ui.slot == free
            && s.ed.ui.toast_text() == Some(format!("Replaced slot {used} with slot {free}: {n} voxels").as_str()),
        format!("replace slot {used} with slot {free}: {n} voxels take the slot, no colour changes"),
    )?;
    s.ed.undo();
    check(s.ed.scene.map.counts == counts, "one undo reverts the replace".into())?;

    // Remove, with some of the colour selected: only the selected voxels go.
    s.ed.ui.slot = used;
    let mut some = Vec::new();
    s.ed.scene.for_each_voxel(|p, v| {
        if v == used && some.len() < 5 {
            some.push(p);
        }
    });
    s.ed.scene.select(some, vxr_core::select::Mode::Replace);
    s.frames(2);
    s.ui_click("remove-color")?;
    check(
        s.ed.scene.map.counts[used as usize] == n - 5
            && s.ed.scene.map.voxels == voxels - 5
            && s.ed.scene.selected_count() == 0
            && s.ed.ui.toast_text() == Some(format!("Removed slot {used} in the selection: 5 voxels").as_str()),
        format!("Remove erases the 5 selected voxels of slot {used} and leaves its other {}", n - 5),
    )?;
    s.ed.undo();
    check(
        s.ed.scene.map.counts == counts && s.ed.scene.selected_count() == 5,
        "one undo gives back the voxels and the selection".into(),
    )?;
    s.ed.scene.deselect();

    // Shift-click a second swatch: the editor becomes the group editor on both slots.
    s.ed.ui.slot = used;
    s.frames(2);
    let other = (1..=255u8)
        .find(|&i| i != used && counts[i as usize] > 0 && s.ed.ui.hits.contains_key(&format!("sw{i}")))
        .ok_or("no second used swatch on screen")?;
    let (cg, co) = (s.ed.scene.palette[used as usize], s.ed.scene.palette[other as usize]);
    let p = s.at(&format!("sw{other}"))?;
    s.ui_drag(p, p, egui::Modifiers::SHIFT);
    check(
        s.ed.ui.colors == [used, other]
            && s.ed.ui.slot == other
            && s.ed.ui.hits.contains_key("group-hue")
            && !s.ed.ui.hits.contains_key("sv"),
        format!("Shift-click selects slots {used} and {other} and the editor edits both"),
    )?;
    // The hue slider at five sixths is +120 degrees: every channel moves to the next one.
    let r = s.ed.ui.hits["group-hue"];
    let turn = |c: [u8; 4]| [c[2], c[0], c[1], c[3]];
    s.ui_drag(
        r.center(),
        egui::pos2(r.left() + 1.0 + (r.width() - 2.0) * 5.0 / 6.0, r.center().y),
        egui::Modifiers::NONE,
    );
    s.frames(2);
    s.save_png(&dir.join("color-group.png"))?;
    check(
        s.ed.scene.palette[used as usize] == turn(cg)
            && s.ed.scene.palette[other as usize] == turn(co)
            && s.ed.scene.map.counts == counts
            && s.ed.ui.group_shift == vxr_core::palette::Shift { hue: 120.0, sat: 0.0, val: 0.0 },
        format!(
            "the Hue slider at +120 turns both colours ({cg:?} -> {:?}, {co:?} -> {:?}) and no voxel changes",
            s.ed.scene.palette[used as usize], s.ed.scene.palette[other as usize]
        ),
    )?;
    // Value down to a half from there: the drag starts from the colours before the group edit.
    let r = s.ed.ui.hits["group-val"];
    s.ui_drag(r.center(), egui::pos2(r.left() + 1.0 + (r.width() - 2.0) / 4.0, r.center().y), egui::Modifiers::NONE);
    let both = vxr_core::palette::Shift { hue: 120.0, sat: 0.0, val: -0.5 };
    check(
        s.ed.scene.palette[used as usize] == both.apply(cg) && s.ed.scene.palette[other as usize] == both.apply(co),
        format!("the Value slider at -50% then halves them: {:?}", s.ed.scene.palette[used as usize]),
    )?;
    s.ed.undo();
    check(
        s.ed.scene.palette[used as usize] == turn(cg) && s.ed.scene.palette[other as usize] == turn(co),
        "one undo takes back the Value drag for both slots".into(),
    )?;
    s.ed.undo();
    s.frames(2);
    check(
        s.ed.scene.palette[used as usize] == cg
            && s.ed.scene.palette[other as usize] == co
            && s.ed.ui.group_shift == vxr_core::palette::Shift::default()
            && s.ed.ui.colors == [used, other],
        "and one more the Hue drag; the sliders return to zero and the slots stay selected".into(),
    )?;
    // A plain click ends the selection: the editor is the one colour's again.
    s.ui_click(&format!("sw{used}"))?;
    check(
        s.ed.ui.colors.is_empty() && s.ed.ui.slot == used && s.ed.ui.hits.contains_key("sv"),
        "a plain click on a swatch ends the selection".into(),
    )?;
    // Cmd-K Select used colors: the selection's colours, or the model's with none selected.
    let cmd_k = |s: &mut Shot| {
        let key =
            |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
        s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
        s.frames_with(1, vec![egui::Event::Text("select used colors".into())]);
        s.frames_with(3, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    };
    let mut two = Vec::new();
    s.ed.scene.for_each_voxel(|p, v| {
        if (v == used || v == other) && two.iter().filter(|&&(_, w)| w == v).count() < 2 {
            two.push((p, v));
        }
    });
    s.ed.scene.select(two.iter().map(|c| c.0), vxr_core::select::Mode::Replace);
    cmd_k(s);
    let mut want = vec![used, other];
    want.sort_unstable();
    check(
        s.ed.ui.colors == want
            && s.ed.ui.hits.contains_key("group-hue")
            && s.ed.ui.toast_text() == Some("Selected the 2 colors in the selection"),
        format!("Cmd-K Select used colors selects the selection's slots {want:?}"),
    )?;
    s.ed.scene.deselect();
    cmd_k(s);
    let in_use: Vec<u8> = (1..=255u8).filter(|&i| counts[i as usize] > 0).collect();
    check(
        s.ed.ui.colors == in_use
            && s.ed.ui.toast_text() == Some(format!("Selected the {} colors in the model", in_use.len()).as_str()),
        format!("with nothing selected it selects the {} colours in the model", in_use.len()),
    )?;
    s.save_png(&dir.join("color-group-all.png"))?;
    s.ui_click(&format!("sw{used}"))?;

    // Sort palette: the slots trade colours and materials and the voxels follow, so the
    // scene looks the same; the current colour stays current in its new slot.
    {
        use vxr_core::palette::{SortKey, sort_table};
        let run = |s: &mut Shot, text: &str| {
            let key =
                |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
            s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
            s.frames_with(1, vec![egui::Event::Text(text.into())]);
            s.frames_with(3, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        };
        // What every voxel shows, as one number that changes when any voxel's colour does.
        let look = |s: &Shot| {
            let mut sum = 0u64;
            s.ed.scene.for_each_voxel(|p, v| {
                let c = s.ed.scene.palette[v as usize];
                let cell = (p[0] as u64) << 40 | (p[1] as u64) << 20 | p[2] as u64;
                sum = sum.wrapping_add(cell.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ u32::from_le_bytes(c) as u64);
            });
            sum
        };
        // The editor has settled after Select used colors: a plain click ends that selection.
        s.frames(2);
        s.ui_click(&format!("sw{used}"))?;
        let none_selected = s.ed.ui.colors.is_empty();
        let all: Vec<u8> = (1..=255).collect();
        let (before, seen, position) = (s.ed.scene.palette, look(s), s.ed.scene.history().position());
        let table = sort_table(&before, &all, SortKey::Hue);
        let moved = (1..=255u8).filter(|&i| table[i as usize] != i).count();
        run(s, "sort palette by hue");
        let now = s.ed.scene.palette;
        check(
            moved > 0
                && none_selected
                && (1..=255usize).all(|i| now[table[i] as usize] == before[i])
                && sort_table(&now, &all, SortKey::Hue) == std::array::from_fn(|i| i as u8)
                && look(s) == seen
                && s.ed.scene.map.counts[table[used as usize] as usize] == counts[used as usize]
                && s.ed.ui.slot == table[used as usize]
                && s.ed.scene.history().position() != position
                && s.ed.ui.toast_text() == Some(format!("Sorted the palette by hue ({moved} slots moved)").as_str()),
            format!(
                "Cmd-K Sort palette by hue puts every slot in hue order ({moved} moved): the voxels follow, \
                 the scene looks the same and the current colour moves from slot {used} to {} (now slot {}, {:?})",
                table[used as usize],
                s.ed.ui.slot,
                s.ed.ui.toast_text()
            ),
        )?;
        let position = s.ed.scene.history().position();
        s.save_png(&dir.join("palette-sorted.png"))?;
        run(s, "sort palette by hue");
        check(
            s.ed.scene.history().position() == position
                && s.ed.ui.toast_text() == Some("Already in order by hue: the palette"),
            format!("sorting again changes nothing and says so ({:?})", s.ed.ui.toast_text()),
        )?;
        s.ed.undo();
        s.ed.ui.slot = used;
        s.frames(2);
        check(
            s.ed.scene.palette == before && s.ed.scene.map.counts == counts && look(s) == seen,
            "one undo gives the palette's order back".into(),
        )?;
        // With slots selected in the palette, only those are sorted among themselves.
        let at = s.at(&format!("sw{other}"))?;
        s.ui_drag(at, at, egui::Modifiers::SHIFT);
        let (lo, hi) = (used.min(other), used.max(other));
        // The two are put out of order first, so that the sort has something to move.
        if sort_table(&before, &[lo, hi], SortKey::Value)[lo as usize] == lo {
            s.ed.scene.swap_colors(lo, hi);
            s.frames(2);
        }
        let (mid, mid_counts, seen) = (s.ed.scene.palette, s.ed.scene.map.counts, look(s));
        run(s, "sort palette by brightness");
        let now = s.ed.scene.palette;
        check(
            s.ed.ui.colors.len() == 2
                && s.ed.ui.colors.contains(&lo)
                && s.ed.ui.colors.contains(&hi)
                && (now[lo as usize], now[hi as usize]) == (mid[hi as usize], mid[lo as usize])
                && (1..=255u8).all(|i| i == lo || i == hi || now[i as usize] == mid[i as usize])
                && s.ed.scene.map.counts[lo as usize] == mid_counts[hi as usize]
                && look(s) == seen
                && s.ed.ui.toast_text() == Some("Sorted the 2 selected colors by brightness (2 slots moved)"),
            format!(
                "with slots {lo} and {hi} selected, Sort palette by brightness sorts only those two ({:?}, {:?})",
                s.ed.ui.colors,
                s.ed.ui.toast_text()
            ),
        )?;
        s.ed.undo();
        if s.ed.scene.palette != before {
            s.ed.undo();
        }
        s.ui_click(&format!("sw{used}"))?;
        check(
            s.ed.scene.palette == before && s.ed.scene.map.counts == counts && s.ed.ui.colors.is_empty(),
            "undo gives the two slots back".into(),
        )?;
    }

    // The palette shows the colours in use (and the current one); All shows every slot.
    s.ed.ui.slot = used;
    s.frames(2);
    let shown = |s: &Shot| (1..=255u8).filter(|i| s.ed.ui.hits.contains_key(&format!("sw{i}"))).count();
    let in_use = (1..=255).filter(|&i| counts[i] > 0).count();
    check(
        !s.ed.ui.palette_all && !s.ed.ui.hits.contains_key(&format!("sw{free}")) && shown(s) == in_use,
        format!("the palette shows the {in_use} colours in use"),
    )?;
    s.ui_click("palette-all")?;
    check(
        s.ed.ui.palette_all && s.ed.ui.hits.contains_key(&format!("sw{free}")) && shown(s) > in_use,
        format!("its All button shows every slot ({} on screen)", shown(s)),
    )?;

    // Cmd-drag a swatch onto another swaps them, as Ctrl+drag does in MagicaVoxel.
    let (a, b) = (s.at(&format!("sw{used}"))?, s.at(&format!("sw{free}"))?);
    s.ui_drag(a, b, egui::Modifiers::COMMAND);
    check(
        s.ed.scene.map.counts[free as usize] == counts[used as usize] && s.ed.scene.palette[free as usize] == cu,
        "Cmd-drag a swatch onto another swaps them".into(),
    )?;
    s.ed.undo();

    let key = |key| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    s.frames_with(2, vec![key(egui::Key::Escape)]);
    check(s.ed.ui.color_edit.is_none(), "Escape closes the color editor".into())?;
    s.frames_with(2, vec![key(egui::Key::Escape)]);
    check(!s.ed.ui.palette_open, "and again the palette".into())?;
    s.ed.undo();
    s.ed.undo();
    s.ed.undo();
    check(s.ed.scene.palette[used as usize] == before, "undoing every palette edit restores the color".into())
}

fn key_event(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
}

impl Shot {
    /// The assistant on a scripted provider, with no key kept yet.
    fn fake_assistant(&mut self, chunk: usize) -> vxr_app::assistant::fake::Scripted {
        let fake = vxr_app::assistant::fake::Scripted::new(chunk);
        self.ed.assistant =
            vxr_app::assistant::Assistant::new(Box::new(fake.clone()), Box::new(vxr_ai::MemoryKeys::default()), false);
        fake
    }

    /// Draw frames until the assistant's request ends or waits for the user (at most `n`).
    fn settle(&mut self, n: usize) -> usize {
        for k in 0..n {
            if !self.ed.assistant.running() || self.ed.assistant.held() {
                return k;
            }
            self.frames(1);
        }
        n
    }

    fn last_answer(&self) -> Option<vxr_app::assistant::AnswerView> {
        match self.ed.assistant.entries.last() {
            Some(vxr_app::assistant::Entry::Answer(a)) => Some(a.clone()),
            _ => None,
        }
    }
}

/// The assistant end to end on a scripted provider, through the same pointer and key path
/// as the window: Cmd-J opens the panel on its key settings, a key typed into the masked
/// field is kept and the panel turns to the conversation, a request typed into the composer
/// streams its answer, runs its calls through the review card and sends their answers back,
/// "Ask for changes" on the card continues the same change and conversation, Enter applies
/// it as one undo step, Stop mid-answer asks to keep or drop what was staged (both), a big
/// change waits for Allow, Cmd-K "Ask AI" (Tab, and the row when no command matches) opens
/// the prompt bar whose request lands in the same conversation and card, and the model
/// picker opens the key settings for a provider without a key.
fn assistant(dir: &Path) -> Result<(), String> {
    use serde_json::json;
    use vxr_ai::Kind;
    use vxr_app::assistant::fake::anthropic;
    use vxr_app::assistant::{CallState, Progress};
    let mut s = Shot::new(house(), "house.vox", 2.0)?;
    // Back off and move the house left, clear of the card, the palette and the panel.
    s.ed.cam.distance *= 2.6;
    let h = s.ed.height as f32;
    s.ed.cam.pan(-640.0, 40.0, h);
    let fake = s.fake_assistant(24);
    s.frames(2);
    let (v0, counts0, palette0) = (s.voxels(), s.ed.scene.map.counts, s.ed.scene.palette);
    let same = |s: &Shot| s.voxels() == v0 && s.ed.scene.map.counts == counts0 && s.ed.scene.palette == palette0;
    let position = s.ed.scene.history().position();

    // Cmd-J: the panel, on its key settings while there is no key.
    s.frames_with(2, vec![key_event(egui::Key::J, egui::Modifiers::COMMAND)]);
    check(
        s.ed.ui.ai_open && s.ed.ui.hits.contains_key("ai-key") && s.ed.ui.hits.contains_key("ai-pick-0"),
        "Cmd-J opens the assistant panel on its key settings".into(),
    )?;
    s.frames(2);
    s.save_png(&dir.join("app-2x-assistant-keys.png"))?;
    // The compatible endpoint needs no key, but its URL, model and key stay to be filled.
    s.ui_click("ai-pick-3")?;
    s.frames(2);
    check(
        s.ed.ui.ai_setup && s.ed.ui.hits.contains_key("ai-base") && s.ed.ui.hits.contains_key("ai-key"),
        "picking the compatible endpoint keeps its settings open".into(),
    )?;
    s.ui_click("ai-pick-0")?;
    s.frames(2);
    s.type_into("ai-key", "sk-ant-test-not-a-real-key")?;
    s.frames(2);
    check(
        s.ed.assistant.keys.get(Kind::Anthropic).as_deref() == Some("sk-ant-test-not-a-real-key")
            && !s.ed.ui.ai_setup
            && s.ed.ui.hits.contains_key("ai-draft")
            && s.ed.ui.hits.contains_key("ai-example-0"),
        "a key typed into the masked field is kept, and the panel turns to the conversation".into(),
    )?;
    s.frames(2);
    s.save_png(&dir.join("app-2x-assistant-empty.png"))?;

    // A request from the composer: streamed, its calls staged under the card, answered back.
    fake.answer(anthropic(
        "I'll repaint the roof into a new red slot.",
        &[("paint", json!({"slot": 3, "from_slot": 20})), ("palette_set", json!({"slot": 3, "hex": "#D94A3A"}))],
    ));
    fake.answer(anthropic("The roof is red now.", &[("done", json!({"summary": "Painted the roof red"}))]));
    s.type_into("ai-draft", "make the roof red")?;
    s.frames(6);
    let mid = s.last_answer().ok_or("no answer")?;
    check(
        matches!(mid.progress, Progress::Working(_)) && s.ed.review.is_some() && s.ed.ui.hits.contains_key("ai-stop"),
        format!("Enter sends it: the answer streams ({:?}), the card opens, Stop shows", mid.progress),
    )?;
    s.save_png(&dir.join("app-2x-assistant-working.png"))?;
    let frames = s.settle(600);
    let a = s.last_answer().ok_or("no answer")?;
    let card = s.ed.ui.review.clone().ok_or("no card")?;
    check(
        a.progress == Progress::Done
            && a.calls.len() == 3
            && a.calls.iter().all(|c| c.state == CallState::Ok)
            && a.text == "I'll repaint the roof into a new red slot.\n\nThe roof is red now."
            && a.cost.is_some_and(|c| c > 0.0)
            && card.counts == [0, 0, 392]
            && card.summary.as_deref() == Some("Painted the roof red")
            && card.working.is_none()
            && fake.requests().len() == 2,
        format!(
            "the request runs in {frames} frames: {} calls, {:?}, card {:?}, {} requests",
            a.calls.len(),
            a.progress,
            card.counts,
            fake.requests().len()
        ),
    )?;
    let req = &fake.requests()[1];
    check(
        !req.body.contains("sk-ant-test")
            && req.headers.iter().any(|(k, v)| k == "x-api-key" && v.starts_with("sk-ant-test")),
        "the key goes in the header only".into(),
    )?;
    s.frames(20);
    s.save_png(&dir.join("app-2x-assistant.png"))?;

    // Ask for changes: the same change and conversation take the next request.
    fake.answer(anthropic(
        "",
        &[
            ("line", json!({"from": [8, 0, 8], "to": [8, 9, 8], "slot": 40, "name": "flag pole"})),
            ("done", json!({"summary": "Added a flag pole"})),
        ],
    ));
    s.type_into("review-ask", "add a flag pole")?;
    s.settle(600);
    let card = s.ed.ui.review.clone().ok_or("no card")?;
    check(
        card.counts == [10, 0, 392] && s.ed.assistant.entries.len() == 4 && fake.requests().len() == 3,
        format!("Ask for changes continues the change ({:?}) and the conversation", card.counts),
    )?;
    let body: serde_json::Value = serde_json::from_str(&fake.requests()[2].body).map_err(|e| e.to_string())?;
    check(
        body["messages"].as_array().is_some_and(|m| m.len() == 5),
        "the follow-up request carries the whole conversation".into(),
    )?;
    s.frames_with(2, vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)]);
    let label = s.ed.scene.history().undo_label().map(str::to_string);
    check(
        s.ed.review.is_none()
            && s.ed.scene.history().position() == position + 1
            && label.as_deref() == Some("AI: make the roof red"),
        format!("Enter applies it as one undo step: {label:?}"),
    )?;
    s.ed.undo();
    check(same(&s), "undo takes it all back".into())?;

    // Stop mid-answer with a change staged: Drop takes it away, Keep leaves it for review.
    for keep in [false, true] {
        fake.answer(anthropic("", &[("paint", json!({"slot": 5, "from_slot": 10}))]));
        fake.answer(anthropic(&"Now I will look at every wall in turn and think about it. ".repeat(12), &[]));
        let sent = fake.requests().len();
        s.type_into("ai-draft", "make the walls green")?;
        // Until the second answer is on its way, the first one's paint staged.
        for _ in 0..200 {
            if fake.requests().len() >= sent + 2 {
                break;
            }
            s.frames(1);
        }
        s.frames(4);
        check(s.ed.assistant.running(), "a second answer is streaming".into())?;
        s.ui_click("ai-stop")?;
        check(
            !s.ed.assistant.running() && s.ed.ui.chat.stop_ask && s.ed.ui.hits.contains_key("ai-keep"),
            "Stop ends the request and asks to keep or drop the staged change".into(),
        )?;
        if !keep {
            s.frames(2);
            s.save_png(&dir.join("app-2x-assistant-stop.png"))?;
            s.ui_click("ai-drop")?;
            check(s.ed.review.is_none() && same(&s), "Drop: the scene as it was".into())?;
        } else {
            s.ui_click("ai-keep")?;
            check(
                s.ed.review.as_ref().is_some_and(|r| r.card(&s.ed.scene).counts[2] > 0) && !s.ed.ui.chat.stop_ask,
                "Keep: the change stays under review".into(),
            )?;
            s.ui_click("review-discard")?;
        }
    }

    // A big change waits for Allow, then the request carries on.
    fake.answer(anthropic("", &[("box", json!({"from": [-16, 12, -16], "to": [15, 30, 15], "slot": 60}))]));
    fake.answer(anthropic("", &[("done", json!({"summary": "A block of sky"}))]));
    s.type_into("ai-draft", "fill the sky")?;
    s.settle(600);
    check(
        s.ed.assistant.held() && s.ed.ui.review.as_ref().is_some_and(|c| c.held.is_some()),
        "a change past 10,000 cells waits on the card".into(),
    )?;
    s.frames(2);
    s.ui_click("review-allow")?;
    s.settle(600);
    check(
        !s.ed.assistant.running() && s.ed.ui.review.as_ref().is_some_and(|c| c.counts[0] == 32 * 19 * 32),
        "Allow runs it and the request finishes".into(),
    )?;
    // The thread scrolls to the card, which takes a few frames after it changes size.
    s.frames(4);
    s.ui_click("review-discard")?;
    check(same(&s), "Discard drops it".into())?;

    // Cmd-K: Tab asks AI from any row, with what was typed, in the prompt bar.
    s.ed.ui.ai_open = false;
    s.frames_with(2, vec![key_event(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(2, vec![egui::Event::Text("open a door".into())]);
    s.frames_with(3, vec![key_event(egui::Key::Tab, egui::Modifiers::NONE)]);
    check(
        s.ed.ui.cmdk.is_none() && s.ed.ui.ask_bar.as_ref().is_some_and(|b| b.text == "open a door" && !b.sent),
        "Tab in Cmd-K opens the Ask AI bar with the query".into(),
    )?;
    s.frames(2);
    s.save_png(&dir.join("app-2x-ask-bar.png"))?;
    fake.answer(anthropic(
        "Opening a door in the front wall.",
        &[
            ("box", json!({"from": [-1, 0, 5], "to": [0, 2, 5], "mode": "erase"})),
            ("done", json!({"summary": "Opened a door"})),
        ],
    ));
    s.frames_with(2, vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)]);
    check(s.ed.ui.ask_bar.as_ref().is_some_and(|b| b.sent) && s.ed.assistant.running(), "Enter sends it".into())?;
    s.frames(3);
    s.save_png(&dir.join("app-2x-ask-bar-working.png"))?;
    s.settle(600);
    s.frames(3);
    let card = s.ed.ui.review.clone().ok_or("no card")?;
    check(
        card.counts == [0, 6, 0] && s.ed.ui.ask_bar.is_none() && s.ed.assistant.entries.len() == 12,
        format!("its change lands in the card ({:?}), the bar closes, the panel's conversation has it", card.counts),
    )?;
    s.frames(20);
    s.save_png(&dir.join("app-2x-ask-card.png"))?;
    s.frames(4);
    s.ui_click("review-discard")?;
    // The change opened the panel; close it again.
    s.ed.ui.ai_open = false;
    s.frames(2);
    // With no command matching, the one row asks AI.
    s.frames_with(2, vec![key_event(egui::Key::K, egui::Modifiers::COMMAND)]);
    s.frames_with(2, vec![egui::Event::Text("put a chimney on the roof".into())]);
    check(s.ed.ui.hits.contains_key("cmd-ask-ai"), "no command matches: the Ask AI row".into())?;
    s.frames(2);
    s.save_png(&dir.join("app-2x-cmdk-ask.png"))?;
    s.frames_with(2, vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)]);
    check(
        s.ed.ui.ask_bar.as_ref().is_some_and(|b| b.text == "put a chimney on the roof"),
        "Enter on it opens the bar".into(),
    )?;
    s.frames_with(2, vec![key_event(egui::Key::Escape, egui::Modifiers::NONE)]);
    check(s.ed.ui.ask_bar.is_none(), "Escape closes the bar".into())?;

    // The model picker: a provider without a key opens its key settings.
    s.frames_with(2, vec![key_event(egui::Key::J, egui::Modifiers::COMMAND)]);
    s.ui_click("ai-model-chip")?;
    check(s.ed.ui.hits.contains_key("ai-menu-1"), "the model chip opens the picker".into())?;
    s.frames(2);
    s.save_png(&dir.join("app-2x-assistant-models.png"))?;
    s.ui_click("ai-menu-1")?;
    check(
        s.ed.assistant.settings.kind == Kind::OpenAi
            && s.ed.assistant.settings.model == "gpt-6.1-sol"
            && s.ed.ui.ai_setup
            && s.ed.ui.hits.contains_key("ai-key"),
        "gpt-6.1-sol without an OpenAI key opens its key settings".into(),
    )?;
    s.ui_click("ai-pick-2")?;
    check(
        s.ed.assistant.settings.model == "claude-sonnet-5-5" && s.ed.ui.hits.contains_key("ai-key-remove"),
        "Sonnet uses the Anthropic key already kept".into(),
    )?;
    // A compatible endpoint the browser cannot reach says so under its URL, in the browser only.
    s.ui_click("ai-pick-3")?;
    s.type_into("ai-base", "http://192.168.1.20:11434/v1")?;
    s.frames(2);
    check(!s.ed.ui.hits.contains_key("ai-base-limit"), "the desktop app reaches any compatible host".into())?;
    check(
        !s.ed.ui.hits.contains_key("ai-base-clear-text"),
        "plain http to a server on this network needs no warning".into(),
    )?;
    s.type_into("ai-base", "http://example.com/v1")?;
    s.frames(2);
    check(
        s.ed.ui.hits.contains_key("ai-base-clear-text"),
        "plain http to a host on the internet says the key would go in clear text".into(),
    )?;
    s.type_into("ai-base", "http://192.168.1.20:11434/v1")?;
    s.frames(2);
    s.ed.assistant.settings.browser = true;
    s.ed.assistant.version += 1;
    s.frames(2);
    check(
        s.ed.ui.hits.contains_key("ai-base-limit"),
        "the browser cannot reach a host on the LAN: the line says so".into(),
    )?;
    s.type_into("ai-base", "http://localhost:8080/v1")?;
    s.frames(2);
    check(!s.ed.ui.hits.contains_key("ai-base-limit"), "a local server on any port needs no line".into())?;
    s.ed.assistant.settings.browser = false;
    s.ed.assistant.version += 1;
    s.ui_click("ai-pick-0")?;
    s.ui_click("ai-done")?;
    check(
        !s.ed.ui.ai_setup && s.ed.assistant.settings.model == "claude-opus-5-5",
        "Done goes back to the conversation".into(),
    )?;
    // Escape in the composer only leaves it.
    s.ui_click("ai-draft")?;
    s.frames_with(2, vec![key_event(egui::Key::Escape, egui::Modifiers::NONE)]);
    check(s.ed.ui.ai_open && !s.ed.ctx.egui_wants_keyboard_input(), "Escape in the composer leaves it".into())?;
    s.frames_with(2, vec![key_event(egui::Key::J, egui::Modifiers::COMMAND)]);
    check(!s.ed.ui.ai_open, "Cmd-J closes the panel".into())?;
    Ok(())
}

/// A request the editor turns down (the world is not a model) keeps its words where they were
/// typed: the bar stays open and unsent, the composer gets its draft back, and nothing is sent.
fn ai_refused() -> Result<(), String> {
    use vxr_core::history::At;
    let mut s = Shot::new(Scene::from_vox(&house().to_vox()?)?, "house.vox", 1.0)?;
    let fake = s.fake_assistant(0);
    s.ed.assistant.set_key(vxr_ai::Kind::Anthropic, "sk-ant-test-not-a-real-key", false)?;
    s.frames(2);
    s.frames_with(2, vec![key_event(egui::Key::Tab, egui::Modifiers::NONE)]);
    check(s.ed.scene.at() == At::World, "the house opens in the world after Tab".into())?;
    s.ed.ui.open_ask_bar("open a door");
    s.frames(2);
    s.frames_with(2, vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)]);
    check(
        fake.requests().is_empty() && s.ed.ui.ask_bar.as_ref().is_some_and(|b| b.text == "open a door" && !b.sent),
        "a request turned down in the world leaves the bar open and unsent with its words".into(),
    )?;
    s.frames_with(2, vec![key_event(egui::Key::Escape, egui::Modifiers::NONE)]);
    s.ed.ui.ai_open = true;
    s.frames(2);
    s.type_into("ai-draft", "open a door")?;
    s.frames(2);
    check(
        fake.requests().is_empty() && s.ed.ui.ai_draft() == "open a door",
        "a request turned down in the world goes back into the composer".into(),
    )?;
    Ok(())
}

/// New conversation ends a request the way Stop does: held calls leave the card, an empty
/// review closes, and a staged change asks Keep or Drop; the next request then runs.
fn ai_new_chat() -> Result<(), String> {
    use serde_json::json;
    use vxr_app::assistant::Progress;
    use vxr_app::assistant::fake::anthropic;
    let mut s = Shot::new(house(), "house.vox", 1.0)?;
    let fake = s.fake_assistant(0);
    s.ed.assistant.set_key(vxr_ai::Kind::Anthropic, "sk-ant-test-not-a-real-key", false)?;
    s.ed.ui.ai_open = true;
    s.frames(2);
    let v0 = s.voxels();

    // A small change staged, then a big one held: New conversation stops it.
    fake.answer(anthropic("", &[("paint", json!({"slot": 5, "from_slot": 10}))]));
    fake.answer(anthropic("", &[("box", json!({"from": [-16, 12, -16], "to": [15, 30, 15], "slot": 60}))]));
    s.type_into("ai-draft", "make the walls green")?;
    s.settle(600);
    check(s.ed.assistant.held(), "a big change waits on the card".into())?;
    s.ui_click("ai-new")?;
    s.frames(2);
    check(
        !s.ed.assistant.running()
            && s.ed.assistant.entries.is_empty()
            && s.ed.review.as_ref().is_some_and(|r| r.held.is_empty())
            && s.ed.ui.review.as_ref().is_some_and(|c| c.held.is_none())
            && s.ed.ui.chat.stop_ask
            && s.ed.ui.hits.contains_key("ai-keep"),
        "New conversation drops the held calls and asks to keep or drop the staged change".into(),
    )?;
    s.ui_click("ai-keep")?;
    // The kept change takes the next request, whose calls run.
    fake.answer(anthropic(
        "",
        &[
            ("line", json!({"from": [8, 0, 8], "to": [8, 9, 8], "slot": 40, "name": "flag pole"})),
            ("done", json!({"summary": "Added a flag pole"})),
        ],
    ));
    s.type_into("review-ask", "add a flag pole")?;
    s.settle(600);
    let a = s.last_answer().ok_or("no answer")?;
    let card = s.ed.ui.review.clone().ok_or("no card")?;
    check(
        a.progress == Progress::Done && card.counts[0] == 10 && card.held.is_none(),
        format!("the next request runs its calls: {:?}, card {:?}", a.progress, card.counts),
    )?;
    s.ui_click("review-discard")?;

    // New conversation while a request runs on an empty review closes the review.
    fake.hang();
    s.type_into("ai-draft", "make the roof red")?;
    s.frames(4);
    check(s.ed.assistant.running() && s.ed.review.is_some(), "a request runs on a new review".into())?;
    s.ui_click("ai-new")?;
    s.frames(2);
    check(
        !s.ed.assistant.running() && s.ed.review.is_none() && !s.ed.ui.chat.stop_ask && s.voxels() == v0,
        "New conversation closes the empty review".into(),
    )?;
    Ok(())
}

/// A request from the Cmd-K bar that fails while a review is open leaves the bar open on the
/// failure, until Escape.
fn ai_bar_failed() -> Result<(), String> {
    use serde_json::json;
    use vxr_app::assistant::Progress;
    use vxr_app::assistant::fake::anthropic;
    let mut s = Shot::new(house(), "house.vox", 1.0)?;
    let fake = s.fake_assistant(0);
    s.ed.assistant.set_key(vxr_ai::Kind::Anthropic, "sk-ant-test-not-a-real-key", false)?;
    s.frames(2);
    fake.answer(anthropic(
        "",
        &[("paint", json!({"slot": 5, "from_slot": 10})), ("done", json!({"summary": "Green walls"}))],
    ));
    s.ed.ui.open_ask_bar("make the walls green");
    s.frames(2);
    s.frames_with(2, vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)]);
    s.settle(600);
    s.frames(3);
    check(s.ed.review.is_some() && s.ed.ui.ask_bar.is_none(), "a change lands in the card and the bar closes".into())?;

    fake.fail(400, r#"{"error":{"message":"bad request"}}"#);
    s.ed.ui.open_ask_bar("add a flag pole");
    s.frames(2);
    s.frames_with(2, vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)]);
    s.settle(600);
    s.frames(3);
    let a = s.last_answer().ok_or("no answer")?;
    check(
        matches!(a.progress, Progress::Failed(_))
            && s.ed.review.is_some()
            && s.ed.ui.ask_bar.as_ref().is_some_and(|b| b.sent)
            && s.ed.ui.hits.contains_key("ask-bar-close"),
        format!("a failed request keeps the bar open on its failure: {:?}", a.progress),
    )?;
    s.frames_with(2, vec![key_event(egui::Key::Escape, egui::Modifiers::NONE)]);
    check(s.ed.ui.ask_bar.is_none() && s.ed.review.is_some(), "Escape closes the bar, the card stays".into())?;
    Ok(())
}

/// The assistant against the real providers whose keys are in the environment: one request on
/// the house through the panel, then "Ask for changes" on its card (the conversation replayed
/// with the provider's thinking or reasoning), checked and applied. Keys stay in memory.
#[cfg(feature = "live")]
pub fn live(dir: &Path) -> Result<(), String> {
    finish(live_steps(dir))
}

#[cfg(feature = "live")]
fn live_steps(dir: &Path) -> Result<(), String> {
    use vxr_ai::Kind;
    use vxr_app::assistant::Progress;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut ran = 0;
    for (kind, var) in [(Kind::Anthropic, "ANTHROPIC_API_KEY"), (Kind::OpenAi, "OPENAI_API_KEY")] {
        let Some(key) = std::env::var(var).ok().filter(|k| !k.is_empty()) else {
            println!("skip {} ({var} is not set)", kind.name());
            continue;
        };
        // `VXR_LIVE_KINDS` ("anthropic", "openai") limits the run to those providers.
        if std::env::var("VXR_LIVE_KINDS").is_ok_and(|v| !v.contains(kind.id())) {
            continue;
        }
        ran += 1;
        // `VXR_LIVE_SCENE` (a `.vox` path) swaps in another scene for the house.
        let mut s = match std::env::var("VXR_LIVE_SCENE") {
            Ok(p) => {
                let bytes = std::fs::read(&p).map_err(|e| format!("{p}: {e}"))?;
                Shot::new(Scene::from_vox(&bytes).map_err(|e| e.to_string())?, "scene.vox", 2.0)?
            }
            Err(_) => Shot::new(house(), "house.vox", 2.0)?,
        };
        s.ed.cam.distance *= 2.6;
        let h = s.ed.height as f32;
        s.ed.cam.pan(-640.0, 40.0, h);
        let rec = dir.join(format!("{}-streams", kind.id()));
        std::fs::create_dir_all(&rec).map_err(|e| e.to_string())?;
        let mut net = crate::net::Net::new();
        net.record = Some(rec);
        let mut keys = vxr_ai::MemoryKeys::default();
        vxr_ai::Keys::set(&mut keys, kind, &key, false)?;
        drop(key);
        s.ed.assistant = vxr_app::assistant::Assistant::new(Box::new(net), Box::new(keys), false);
        // `VXR_LIVE_MODEL` picks another model of that provider.
        if let Ok(m) = std::env::var("VXR_LIVE_MODEL") {
            let mut st = vxr_ai::Settings::new(kind, false);
            st.model = m;
            s.ed.assistant.set_settings(st);
        }
        s.ed.ui.ai_open = true;
        s.frames(2);
        let mut cost = 0.0;
        // `VXR_LIVE_PROMPTS` ("first|then") swaps in other requests, such as harder ones that
        // make the model reason.
        let custom = std::env::var("VXR_LIVE_PROMPTS").ok();
        let prompts: Vec<&str> = match &custom {
            Some(p) => p.split('|').collect(),
            None => vec!["make the roof red", "add a small flag on a pole on top of the roof"],
        };
        for (k, prompt) in prompts.into_iter().enumerate() {
            let before = s.ed.assistant.entries.len();
            if k == 0 {
                s.type_into("ai-draft", prompt)?;
            } else {
                s.type_into("review-ask", prompt)?;
            }
            let t0 = std::time::Instant::now();
            while s.ed.assistant.running() && t0.elapsed().as_secs() < 300 {
                if s.ed.assistant.held() {
                    s.ui_click("review-allow")?;
                }
                s.frames(1);
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            let a = s.last_answer().ok_or("no answer")?;
            let card = s.ed.ui.review.clone();
            cost += a.cost.unwrap_or(0.0);
            check(
                a.progress == Progress::Done
                    && s.ed.assistant.entries.len() == before + 2
                    && card.as_ref().is_some_and(|c| c.counts.iter().sum::<usize>() > 0 || !c.slots.is_empty()),
                format!(
                    "{} {}: \"{prompt}\" -> {:?}, {} requests, {} calls ({}), card {:?} slots {:?}, ${:.3}, {:.1} s",
                    kind.name(),
                    a.model,
                    a.progress,
                    a.turns,
                    a.calls.len(),
                    a.calls.iter().map(|c| c.tool.as_str()).collect::<Vec<_>>().join(" "),
                    card.as_ref().map(|c| c.counts),
                    card.as_ref().map(|c| c.slots.iter().map(|s| s.slot).collect::<Vec<_>>()),
                    a.cost.unwrap_or(0.0),
                    a.secs
                ),
            )?;
        }
        s.frames(30);
        s.save_png(&dir.join(format!("live-{}.png", kind.id())))?;
        s.frames_with(2, vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)]);
        check(
            s.ed.review.is_none() && s.ed.scene.history().undo_label().is_some_and(|l| l.starts_with("AI: ")),
            format!("{}: applied as one undo step; ${cost:.3} for both requests", kind.name()),
        )?;
    }
    check(ran > 0, format!("{ran} providers checked live"))
}

/// `vxr mcp --live` as an agent's MCP client sees it, against the window's socket.
#[cfg(unix)]
struct LiveAgent(vxr_mcp::Server<vxr_mcp::live::Live<vxr_mcp::live::Remote>>);

#[cfg(unix)]
impl LiveAgent {
    /// `vxr mcp --live`, which connects only when asked (`connect`, which `/vxr` calls, or a
    /// first call).
    fn new(dir: &Path, client: &str) -> LiveAgent {
        LiveAgent::with(vxr_mcp::live::Remote::new(dir.to_path_buf()), client)
    }

    /// `vxr mcp --live --connect-at-start`, as `vxr claude` runs it.
    fn at_start(dir: &Path, client: &str) -> LiveAgent {
        LiveAgent::with(vxr_mcp::live::Remote::connecting_at_start(dir.to_path_buf()), client)
    }

    fn with(remote: vxr_mcp::live::Remote, client: &str) -> LiveAgent {
        let mut server = vxr_mcp::Server::with(vxr_mcp::live::Live(remote));
        let init = serde_json::json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
            "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": client, "version": "1"}}});
        server.handle(&init);
        LiveAgent(server)
    }
}

#[cfg(unix)]
impl Shot {
    /// One frame with live mode: the agents' requests run, then what the UI asked of live
    /// mode goes to it, as the native window does.
    fn live_frames(&mut self, live: &mut vxr_app::live::Live, n: usize) {
        for _ in 0..n {
            live.tick(&mut self.ed);
            self.frames(1);
            for a in std::mem::take(&mut self.host) {
                if !live.act(&a, &mut self.ed) {
                    self.host.push(a);
                }
            }
        }
    }

    /// An agent's tool call, answered by the window while frames run: its text and whether
    /// it was an error.
    fn agent_call(
        &mut self,
        live: &mut vxr_app::live::Live,
        agent: &mut LiveAgent,
        name: &str,
        args: serde_json::Value,
    ) -> (String, bool) {
        let r = self.agent_result(live, agent, name, args);
        (r["content"][0]["text"].as_str().unwrap_or("").to_string(), r["isError"].as_bool().unwrap_or(true))
    }

    /// An agent's tool call as the MCP client gets it: the `tools/call` result.
    fn agent_result(
        &mut self,
        live: &mut vxr_app::live::Live,
        agent: &mut LiveAgent,
        name: &str,
        args: serde_json::Value,
    ) -> serde_json::Value {
        let msg = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": name, "arguments": args}});
        let reply = std::thread::scope(|sc| {
            let h = sc.spawn(|| agent.0.handle(&msg));
            while !h.is_finished() {
                self.live_frames(live, 1);
            }
            h.join().unwrap().unwrap()
        });
        self.live_frames(live, 2);
        reply["result"].clone()
    }

    /// An agent's tool call that opens the New scene confirm, answered by `answer` once it shows: its text, whether it was an error, and the voxels while the confirm waited.
    fn agent_call_confirmed(
        &mut self,
        live: &mut vxr_app::live::Live,
        agent: &mut LiveAgent,
        name: &str,
        args: serde_json::Value,
        answer: impl FnOnce(&mut Shot) -> Result<(), String>,
    ) -> Result<(String, bool, u64), String> {
        let msg = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": name, "arguments": args}});
        let mut waiting = None;
        let mut answer = Some(answer);
        let reply = std::thread::scope(|sc| {
            let h = sc.spawn(|| agent.0.handle(&msg));
            while !h.is_finished() {
                self.live_frames(live, 1);
                if waiting.is_none() && self.ed.ui.confirm_new {
                    self.live_frames(live, 5);
                    waiting = Some((h.is_finished(), self.voxels()));
                    answer.take().map_or(Ok(()), |a| a(self))?;
                }
            }
            Ok::<_, String>(h.join().unwrap().unwrap())
        })?;
        self.live_frames(live, 2);
        let Some((false, voxels)) = waiting else { return Err(format!("{name} did not wait for the confirm")) };
        let r = &reply["result"];
        Ok((r["content"][0]["text"].as_str().unwrap_or("").to_string(), r["isError"].as_bool().unwrap_or(true), voxels))
    }
}

/// The live agent's look, render settings and exports, on the house: a picture of the
/// user's view and a named one, the Render panel's settings without an undo step, and the OBJ,
/// the PNG slices and a render into the downloads folder, which never replaces a file.
#[cfg(unix)]
fn agents_look_render(
    s: &mut Shot,
    live: &mut vxr_app::live::Live,
    claude: &mut LiveAgent,
    downloads: &Path,
    dir: &Path,
) -> Result<(), String> {
    use serde_json::{Value, json};
    let position = s.ed.scene.history().position();
    let png_size = |b64: &str| -> Result<(u32, u32), String> {
        let png = unbase64(b64);
        let r = png::Decoder::new(std::io::Cursor::new(png)).read_info().map_err(|e| e.to_string())?;
        Ok((r.info().width, r.info().height))
    };
    let r = s.agent_result(live, claude, "look", json!({"view": "current", "size": 300}));
    let text: Value = serde_json::from_str(r["content"][0]["text"].as_str().unwrap_or("")).unwrap_or_default();
    let (w, h) = png_size(r["content"][1]["data"].as_str().unwrap_or(""))?;
    let aspect = s.ed.width as f32 / s.ed.height as f32;
    check(
        r["isError"] == false
            && r["content"][1]["mimeType"] == "image/png"
            && text["projection"] == "perspective"
            && w == 300
            && (h as f32 - 300.0 / aspect).abs() <= 1.0,
        format!("look from the user's view is a PNG of the view's shape ({w} x {h}): {text}"),
    )?;
    let r = s.agent_result(live, claude, "look", json!({"view": "top"}));
    if let Some(data) = r["content"][1]["data"].as_str() {
        let _ = std::fs::write(dir.join("agent-look-top.png"), unbase64(data));
    }
    let text: Value = serde_json::from_str(r["content"][0]["text"].as_str().unwrap_or("")).unwrap_or_default();
    check(
        text["view"] == "top" && text["across"]["axis"] == "x" && text["down"]["axis"] == "z",
        format!("look from the top spans x across and z down: {text}"),
    )?;
    check(s.ed.scene.history().position() == position, "looking is no undo step".into())?;

    // Render settings: as the panel sets them, no undo step; a bad value changes nothing.
    let (t, e) = s.agent_call(
        live,
        claude,
        "render_settings",
        json!({"gamma": 1.8, "physical_sky": true, "samples": 64, "export_size": "720p"}),
    );
    let v: Value = serde_json::from_str(&t).unwrap_or_default();
    check(
        !e && v["gamma"] == 1.8 && v["physical_sky"] == true && v["export_pixels"] == json!([1280, 720]),
        format!("render_settings answers with every setting: {t}"),
    )?;
    check(
        (s.ed.ui.render.gamma - 1.8).abs() < 1e-6
            && s.ed.ui.render.physical_sky
            && (s.ed.preview.lighting.gamma - 1.8).abs() < 1e-6
            && s.ed.preview.lighting.physical_sky,
        "the panel and the path tracer take them".into(),
    )?;
    let (t, e) = s.agent_call(live, claude, "render_settings", json!({"gamma": 1.5, "vignette": 3}));
    check(e && t.contains("vignette") && (s.ed.ui.render.gamma - 1.8).abs() < 1e-6, format!("all or nothing: {t}"))?;
    // focus_on: a world cell in focus from the user's view, as the panel's crosshair puts it.
    let mut first = None;
    s.ed.scene.for_each_voxel(|p, _| {
        first.get_or_insert(p);
    });
    let map = first.unwrap_or_default();
    let cell = s.ed.scene.to_world(map);
    let want = vxr_app::render::focus_on(&s.ed.cam, map).unwrap_or(0.0);
    let (t, e) = s.agent_call(live, claude, "render_settings", json!({"focus_on": cell, "gamma": 2.0}));
    let v: Value = serde_json::from_str(&t).unwrap_or_default();
    let set = !e && s.ed.ui.render.focus == want && v["focus"].as_f64().is_some_and(|f| (f - want as f64).abs() < 1e-3);
    let eye = s.ed.cam.eye() + (s.ed.cam.eye() - s.ed.cam.target).normalize() * 4.0;
    let behind = s.ed.scene.to_world(eye.floor().as_ivec3().to_array());
    let mut refused = Vec::new();
    for bad in [json!({"focus_on": behind}), json!({"focus_on": cell, "focus": 1.0}), json!({"focus_on": [1, 2]})] {
        let (t, e) = s.agent_call(live, claude, "render_settings", bad.clone());
        refused.push(
            e && t.starts_with("focus_on") && s.ed.ui.render.focus == want && (s.ed.ui.render.gamma - 2.0).abs() < 1e-6,
        );
    }
    check(
        set && refused == [true; 3],
        format!(
            "render_settings focus_on {cell:?} sets the focus to {want:.3}× target; a cell behind the view, \
             focus_on with focus and a short cell are refused and change nothing: {refused:?} {t}"
        ),
    )?;
    check(s.ed.scene.history().position() == position, "render settings are no undo step".into())?;

    // Exports into the downloads folder, under the scene's name.
    let (t, e) = s.agent_call(live, claude, "export", json!({"kind": "obj"}));
    let names = |d: &Path| -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(d)
            .map(|r| r.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
            .unwrap_or_default();
        v.sort();
        v
    };
    check(
        !e && names(downloads) == ["house.mtl", "house.obj", "house.png"] && t.contains("house.obj"),
        format!("the OBJ lands in Downloads: {:?} {t}", names(downloads)),
    )?;
    let obj = std::fs::read_to_string(downloads.join("house.obj")).unwrap_or_default();
    check(obj.contains("mtllib house.mtl"), "the OBJ names its .mtl".into())?;
    let (t, e) = s.agent_call(live, claude, "export", json!({"kind": "obj"}));
    let again = std::fs::read_to_string(downloads.join("house-1.obj")).unwrap_or_default();
    let mtl = std::fs::read_to_string(downloads.join("house-1.mtl")).unwrap_or_default();
    check(
        !e && again.contains("mtllib house-1.mtl\n")
            && mtl.contains("map_Kd house-1.png\n")
            && downloads.join("house-1.png").is_file(),
        format!("again it replaces nothing: {t}"),
    )?;
    let (t, e) = s.agent_call(live, claude, "export", json!({"kind": "slices"}));
    check(!e && downloads.join("house-slices.png").is_file(), format!("the PNG slices land in Downloads: {t}"))?;
    let (t, e) = s.agent_call(live, claude, "export", json!({"kind": "sprite"}));
    let png = std::fs::read(downloads.join("house-sprite.png")).unwrap_or_default();
    let want = vxr_app::files::sprite_png(&s.ed.scene, None).map(|(png, _)| png).unwrap_or_default();
    check(
        !e && !png.is_empty() && png == want && t.contains("house-sprite.png") && t.contains("transparent background"),
        format!("the isometric sprite lands in Downloads, the file the Export menu makes: {t}"),
    )?;
    // Only the selection: the agent's own, never the user's, and refused with none.
    let user = s.ed.scene.selected_count();
    let (none, refused) = s.agent_call(live, claude, "export", json!({"kind": "sprite", "selection": true}));
    let (bad, bad_kind) = s.agent_call(live, claude, "export", json!({"kind": "render", "selection": true}));
    check(
        user == 0
            && refused
            && none.contains("nothing is selected: select voxels first")
            && bad_kind
            && bad.contains("only for kind obj, slices and sprite")
            && !downloads.join("house-selection-sprite.png").exists(),
        format!("export of the selection with nothing selected is refused and writes nothing: {none} / {bad}"),
    )?;
    let (_, e0) = s.agent_call(live, claude, "select", json!({"color": 20}));
    let mut roof = Vec::new();
    s.ed.scene.for_each_voxel(|p, c| {
        if c == 20 {
            roof.push(p);
        }
    });
    let (t, e) = s.agent_call(live, claude, "export", json!({"kind": "sprite", "selection": true}));
    let png = std::fs::read(downloads.join("house-selection-sprite.png")).unwrap_or_default();
    let want = vxr_app::files::sprite_png(&s.ed.scene, Some(&roof)).map(|(png, _)| png).unwrap_or_default();
    check(
        !e0 && !e
            && !roof.is_empty()
            && png == want
            && t.contains("the selection: ")
            && s.ed.scene.selected_count() == 0
            && !s.ed.ui.export_selection,
        format!(
            "after its select of the roof, the sprite of the selection is the roof alone and the user's selection stays empty: {t}"
        ),
    )?;
    let (t, e) = s.agent_call(live, claude, "export", json!({"kind": "obj", "selection": true}));
    let (t2, e2) = s.agent_call(live, claude, "export", json!({"kind": "obj", "selection": true}));
    let quads = vxr_app::files::obj_files(&s.ed.scene, "x", Some(&roof)).map(|f| f.1).unwrap_or(0);
    let again = std::fs::read_to_string(downloads.join("house-selection-1.obj")).unwrap_or_default();
    check(
        !e && !e2
            && t.contains(&format!("the selection: {quads} quads"))
            && downloads.join("house-selection.obj").is_file()
            && again.contains("mtllib house-selection-1.mtl\n")
            && again.matches("\nf ").count() == quads,
        format!("its OBJ is the roof alone, and a second one beside it is still the roof: {t} / {t2}"),
    )?;
    let _ = s.agent_call(live, claude, "select", json!({"none": true}));
    let (t, e) = s.agent_call(live, claude, "export", json!({"kind": "render"}));
    let png = std::fs::read(downloads.join("house-render.png")).unwrap_or_default();
    let size = png::Decoder::new(std::io::Cursor::new(png))
        .read_info()
        .map(|r| (r.info().width, r.info().height))
        .unwrap_or((0, 0));
    check(
        !e && t.contains("rendered 1280 x 720 at 64 samples") && size == (1280, 720),
        format!("a render export answers once traced, its PNG in Downloads ({size:?}): {t}"),
    )?;
    check(s.ed.exported.is_none(), "the agent's render asks the user nothing".into())?;

    // A turntable: the panel's count of frames, set through render_settings, as one folder.
    let (t, e) = s.agent_call(live, claude, "render_settings", json!({"turntable_frames": 12}));
    check(e && t.contains("one of [8, 16, 32, 64]"), format!("a frame count the panel lacks is refused: {t}"))?;
    let (t, e) = s.agent_call(live, claude, "render_settings", json!({"turntable_frames": 8}));
    let v: Value = serde_json::from_str(&t).unwrap_or_default();
    check(!e && v["turntable_frames"] == 8 && s.ed.ui.render.frames == 0, format!("8 frames are set: {t}"))?;
    s.host.clear();
    let (t, e) = s.agent_call(live, claude, "export", json!({"kind": "turntable"}));
    let folder = downloads.join("house-turntable");
    let mut frames: Vec<Vec<u8>> =
        names(&folder).iter().map(|n| std::fs::read(folder.join(n)).unwrap_or_default()).collect();
    // The animated file sorts last; the frames come before it.
    let animated = frames.pop().map_or(Err("no files".to_string()), |turn| animates(&turn, &frames));
    let sizes: Vec<(u32, u32)> = frames
        .iter()
        .map(|png| {
            png::Decoder::new(std::io::Cursor::new(png))
                .read_info()
                .map(|r| (r.info().width, r.info().height))
                .unwrap_or((0, 0))
        })
        .collect();
    let answer: Value = serde_json::from_str(&t).unwrap_or_default();
    let listed: Vec<&str> = answer["exported"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let want: Vec<String> = (1..=8).map(|i| format!("house-0{i}.png")).chain(["house.png".to_string()]).collect();
    let distinct = frames.iter().collect::<std::collections::BTreeSet<_>>().len();
    check(
        !e && names(&folder) == want
            && listed == want.iter().map(|n| folder.join(n).to_string_lossy().into_owned()).collect::<Vec<_>>()
            && sizes == [(1280, 720); 8]
            && distinct == 8
            && answer["what"].as_str().is_some_and(|w| {
                w.starts_with("a turntable: 8 frames of 1280 x 720 at 64 samples") && w.contains("house.png")
            })
            && animated.is_ok()
            && s.ed.turned.is_none()
            && !s.host.contains(&Action::Turned)
            && s.ed.ui.toast_text() == Some("Claude Code exported the folder house-turntable into Downloads"),
        format!(
            "a turntable export answers once every frame is traced: the folder house-turntable in Downloads \
             with 8 different 1280×720 frames in order and house.png that animates them ({animated:?}), asking \
             the user nothing ({:?}, {sizes:?}): {t}",
            names(&folder)
        ),
    )?;

    // The embed folder, as the Embed command makes it, but into Downloads and with the tag
    // in the answer instead of on the user's clipboard.
    let viewer = s.ed.embed_viewer.replace(Box::new(|| Err("this build has no embed viewer".into())));
    let (t, e) = s.agent_call(live, claude, "export", json!({"kind": "embed"}));
    check(
        e && t.contains("could not embed: this build has no embed viewer") && s.ed.export.is_none(),
        format!("without the viewer an agent's embed traces nothing and says why: {t}"),
    )?;
    s.ed.embed_viewer = viewer;
    s.copied = None;
    s.host.clear();
    let before = names(downloads);
    let (t, e) = s.agent_call(live, claude, "export", json!({"kind": "embed"}));
    let folder = downloads.join("house-embed");
    let scene = std::fs::read(folder.join("house.vxrb")).unwrap_or_default();
    let shown = vxr_core::bricks::open(&scene).map(|(map, _)| map.voxels).unwrap_or(0);
    let poster = png::Decoder::new(std::io::Cursor::new(std::fs::read(folder.join("house.png")).unwrap_or_default()))
        .read_info()
        .map(|r| (r.info().width, r.info().height))
        .unwrap_or((0, 0));
    let path = |f: &str| folder.join(f).to_string_lossy().into_owned();
    let answer: Value = serde_json::from_str(&t).unwrap_or_default();
    let listed: Vec<&str> = answer["exported"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    check(
        !e && names(&folder)
            == [
                "house.png",
                "house.vxrb",
                "index.html",
                "licenses.txt",
                "voxel-scene.js",
                "vxr_embed.js",
                "vxr_embed_bg.wasm",
            ]
            && listed
                == [
                    "index.html",
                    "house.vxrb",
                    "house.png",
                    "voxel-scene.js",
                    "vxr_embed.js",
                    "vxr_embed_bg.wasm",
                    "licenses.txt",
                ]
                .map(path)
            && shown == s.voxels()
            && poster == vxr_app::files::EMBED_POSTER
            && answer["what"].as_str().is_some_and(|w| w.contains(&vxr_app::files::embed_snippet("house.vox"))),
        format!(
            "an embed export answers once its poster is traced: the folder house-embed in Downloads with the \
             scene ({shown} voxels), a {poster:?} poster and the viewer, and the tag in the answer: {t}"
        ),
    )?;
    let loose: Vec<String> = names(downloads).into_iter().filter(|n| !before.contains(n)).collect();
    check(
        loose == ["house-embed"]
            && s.copied.is_none()
            && s.ed.embedded.is_none()
            && !s.host.contains(&Action::Embedded)
            && s.ed.ui.toast_text() == Some("Claude Code exported the folder house-embed into Downloads"),
        format!(
            "it adds only that folder, leaves the clipboard alone and asks the user nothing ({loose:?}, {:?})",
            s.ed.ui.toast_text()
        ),
    )?;
    let first = std::fs::read(folder.join("index.html")).unwrap_or_default();
    let (t, e) = s.agent_call(live, claude, "export", json!({"kind": "embed"}));
    check(
        !e && downloads.join("house-embed-1/house.vxrb").is_file()
            && t.contains("house-embed-1")
            && std::fs::read(folder.join("index.html")).is_ok_and(|b| b == first),
        format!("again it makes house-embed-1 and replaces nothing: {t}"),
    )?;
    check(s.ed.scene.history().position() == position, "exports are no undo step".into())?;
    s.ed.ui.render = vxr_app::render::RenderSettings::default();
    Ok(())
}

/// Standard base64 back to bytes.
fn unbase64(s: &str) -> Vec<u8> {
    let val = |c: u8| match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        _ => 63,
    } as u32;
    let mut out = Vec::new();
    for q in s.as_bytes().chunks(4) {
        let pad = q.iter().filter(|&&c| c == b'=').count();
        let n = q.iter().take(4 - pad).enumerate().fold(0u32, |n, (i, &c)| n | val(c) << (18 - 6 * i));
        out.extend(&n.to_be_bytes()[1..4 - pad]);
    }
    out
}

/// Live mode end to end through a real socket in a temporary folder: Cmd-K opens the
/// assistant's Agents tab, its switch opens the socket with a token only the user can read, an
/// agent's calls apply at once as undo steps named after it, the chip and the Agent edits list
/// show, the list's Undo takes back an earlier edit and the agent's `undo` its last, a call waits
/// while the user drags and is refused under review, Stop ends an agent for good, a new token
/// turns old agents away, and the switch closes the socket.
#[cfg(unix)]
fn agents_live(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    use vxr_mcp::live::{NOT_LIVE, REFUSED, SOCKET, STOPPED, TOKEN};
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let base = std::env::temp_dir().join(format!("vxs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).map_err(|e| e.to_string())?;
    let sock_dir = base.join("live");
    let downloads = base.join("downloads");
    let mut live = vxr_app::live::Live::new(sock_dir.clone()).downloads_to(downloads.clone());
    let r = (|| -> Result<(), String> {
        let mut s = Shot::new(house(), "house.vox", 2.0)?;
        s.ed.cam.distance *= 1.9;
        let h = s.ed.height as f32;
        s.ed.cam.pan(-420.0, 0.0, h);
        s.live_frames(&mut live, 2);
        let mut early = LiveAgent::new(&sock_dir, "claude-code");
        let (t, e) = s.agent_call(&mut live, &mut early, "scene_summary", serde_json::json!({}));
        check(e && t == NOT_LIVE, "off by default: an agent is told how to turn it on".into())?;
        check(!sock_dir.join(SOCKET).exists(), "no socket while off".into())?;
        drop(early);

        s.frames_with(2, vec![key(egui::Key::K, egui::Modifiers::COMMAND)]);
        s.frames_with(1, vec![egui::Event::Text("terminal agents".into())]);
        s.live_frames(&mut live, 1);
        s.frames_with(2, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        check(s.ed.ui.agents_panel, "Cmd-K Terminal agents opens the panel".into())?;
        check(
            s.ed.ui.hits.contains_key("agents-allow")
                && !s.ed.ui.hits.contains_key("agents-copy")
                && !s.ed.ui.agents.allowed,
            "the tab shows the allow step, switched off, and no setup lines yet".into(),
        )?;
        s.ui_click("agents-allow")?;
        s.live_frames(&mut live, 2);
        s.live_frames(&mut live, 4);
        check(
            s.ed.ui.hits.contains_key("agents-copy") && !s.ed.ui.hits.contains_key("agents-copy-live"),
            "once it listens the pair step shows the one pair line".into(),
        )?;
        let mode = |p: std::path::PathBuf| std::fs::metadata(p).map(|m| m.permissions().mode() & 0o777).unwrap_or(0);
        check(
            live.on() && s.ed.ui.agents.allowed && sock_dir.join(SOCKET).exists(),
            "its switch opens the socket".into(),
        )?;
        check(
            mode(sock_dir.clone()) == 0o700 && mode(sock_dir.join(TOKEN)) == 0o600,
            "the folder and the token file are the user's only (700, 600)".into(),
        )?;
        // A Claude Code session opened anywhere stays quiet: not listed, and step 3 says how
        // to connect one (`vxr claude`, or `/vxr`).
        let mut claude = LiveAgent::new(&sock_dir, "claude-code");
        let start = std::time::Instant::now();
        while start.elapsed() < std::time::Duration::from_millis(1500) {
            s.live_frames(&mut live, 1);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        check(
            s.ed.ui.agents.clients.is_empty() && s.ed.ui.hits.contains_key("agents-copy"),
            "a session that did not ask to connect is not listed, and step 3 shows vxr claude".into(),
        )?;
        s.frames(30);
        s.save_png(&dir.join("app-2x-agents-connect.png"))?;
        // `/vxr` calls connect: listed and idle, with no edit.
        let (t, e) = s.agent_call(&mut live, &mut claude, "connect", serde_json::json!({}));
        check(!e && t == vxr_mcp::live::CONNECTED, format!("/vxr's connect tool connects the session ({t})"))?;
        let start = std::time::Instant::now();
        while s.ed.ui.agents.clients.is_empty() && start.elapsed() < std::time::Duration::from_secs(8) {
            s.live_frames(&mut live, 1);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        s.live_frames(&mut live, 2);
        let chip = s.ed.ui.agent_chip_text(s.ed.ctx.input(|i| i.time));
        let conn = s.ed.ui.agents.clients.first().map_or(0, |c| c.0);
        check(
            s.ed.ui.agents.clients.iter().map(|c| c.1.as_str()).eq(["Claude Code"])
                && s.ed.ui.hits.contains_key(&format!("agents-dot-{conn}"))
                && !s.ed.ui.hits.contains_key("agents-copy")
                && chip.starts_with("Claude Code connected")
                && chip.contains("idle"),
            format!("a session connected by /vxr shows idle, before any edit ({chip})"),
        )?;

        // Each call applies at once, as one undo step named after the agent.
        let roof = s.ed.scene.map.counts[20];
        let calls = [
            ("paint", serde_json::json!({"slot": 3, "from_slot": 20}), "Claude Code: paint 392 voxels"),
            (
                "palette_set",
                serde_json::json!({"slots": [{"slot": 3, "hex": "#D94A3A"}, {"slot": 40, "hex": "#6B4A2A"}]}),
                "Claude Code: palette_set 2 slots",
            ),
            (
                "line",
                serde_json::json!({"from": [8, 0, 8], "to": [8, 9, 8], "slot": 40}),
                "Claude Code: line 10 voxels",
            ),
            ("box", serde_json::json!({"from": [9, 7, 8], "to": [12, 9, 8], "slot": 50}), "Claude Code: box 12 voxels"),
        ];
        for (name, args, label) in calls {
            let (t, e) = s.agent_call(&mut live, &mut claude, name, args);
            check(
                !e && s.ed.scene.history().undo_label() == Some(label),
                format!("{name} applies at once as \"{label}\" ({})", t.chars().take(60).collect::<String>()),
            )?;
        }
        check(s.ed.scene.map.counts[20] == 0 && s.ed.scene.map.counts[3] == roof, "the roof is slot 3 now".into())?;
        let names: Vec<&str> = s.ed.ui.agents.clients.iter().map(|c| c.1.as_str()).collect();
        check(names == ["Claude Code"], format!("the panel lists the agent: {names:?}"))?;
        s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
        s.live_frames(&mut live, 2);
        check(!s.ed.ui.agents_panel, "Escape leaves the Agents tab".into())?;
        check(
            s.ed.ui.hits.contains_key("agent-stop") && s.ed.ui.hits.contains_key("agent-chip"),
            "the hint bar shows the agent with Stop".into(),
        )?;
        s.ui_click("ai-tab-agents")?;
        s.live_frames(&mut live, 4);
        check(
            s.ed.ui.agents_panel && (0..4).all(|i| s.ed.ui.hits.contains_key(&format!("agent-undo-{i}"))),
            "the Agents tab lists the 4 edits, each with Undo".into(),
        )?;
        s.live_frames(&mut live, 40);
        s.save_png(&dir.join("app-2x-agents.png"))?;

        // The list's Undo on the first edit: reverted under the three after it.
        s.ui_click("agent-undo-0")?;
        s.live_frames(&mut live, 2);
        check(
            s.ed.scene.map.counts[20] == roof
                && s.ed.scene.history().undo_label() == Some("Undo Claude Code: paint 392 voxels")
                && !s.ed.ui.agents.edits[0].applied
                && s.ed.ui.agents.edits[1..].iter().all(|e| e.applied),
            "the list's Undo takes back the paint alone, as its own step".into(),
        )?;
        check(!s.ed.ui.hits.contains_key("agent-undo-0"), "its row says Undone".into())?;
        // The agent's undo takes back its own last edit still in effect: the flag.
        let flag = s.voxels();
        let (t, e) = s.agent_call(&mut live, &mut claude, "undo", serde_json::json!({}));
        check(
            !e && t == "took back Claude Code: box 12 voxels" && s.voxels() == flag - 12,
            format!("the agent's undo: {t}"),
        )?;
        // It was not the last step, so it was taken back as a step of its own: Cmd-Z undoes that.
        s.frames_with(2, vec![key(egui::Key::Z, egui::Modifiers::COMMAND)]);
        check(s.voxels() == flag && s.ed.ui.agents.edits[3].applied, "Cmd-Z brings the flag back".into())?;
        // The queries and exports after it push the first edits out of ACTIVITY's last 10 calls.
        agents_look_render(&mut s, &mut live, &mut claude, &downloads, dir)?;

        // save_view, from an agent of its own so its edit keeps no other call out of ACTIVITY:
        // it fills the slot the View flyout shows, one undo step, and the slot then goes to it.
        let mut viewer = LiveAgent::new(&sock_dir, "opencode");
        let (view_at, cam) = (s.ed.scene.history().position(), s.ed.cam);
        let (t, e) = s.agent_call(
            &mut live,
            &mut viewer,
            "save_view",
            serde_json::json!({"slot": 4, "target": [2.5, 3, -1], "yaw": 30, "pitch": 20, "distance": 40}),
        );
        s.live_frames(&mut live, 2);
        let full = s.ed.ui.saved_views[3];
        let went = s.ed.go_to_view(3);
        let c = &s.ed.cam;
        let target = c.target + glam::Vec3::from(s.ed.scene.origin.map(|v| v as f32));
        check(
            !e && t.starts_with("saved view 4")
                && full
                && went
                && (target - glam::Vec3::new(2.5, 3.0, -1.0)).length() < 1e-3
                && (c.yaw - 30f32.to_radians()).abs() < 1e-4
                && (c.pitch - 20f32.to_radians()).abs() < 1e-4
                && (c.distance - 40.0).abs() < 1e-3
                && !c.ortho
                && s.ed.scene.history().position() > view_at,
            format!("save_view fills the View flyout's slot 4 as one undo step, and the slot goes to it: {t}"),
        )?;
        s.ed.undo();
        s.live_frames(&mut live, 2);
        check(!s.ed.ui.saved_views[3] && s.ed.scene.history().position() == view_at, "undo empties slot 4".into())?;
        drop(viewer);
        s.ed.cam = cam;
        s.live_frames(&mut live, 2);

        // A call waits while the user drags, and runs when the drag ends.
        s.tool(Tool::Add, Shape::Voxel);
        let p = s.top_face_pixel([s.ed.width as f32 / 2.0, s.ed.height as f32 / 2.0])?;
        s.ed.pointer_moved(Some(p));
        s.ed.button(Button::Left, true, false);
        let msg = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "place", "arguments": {"cells": [[0, 12, 0]], "slot": 9}}});
        let (waited, reply) = std::thread::scope(|sc| {
            let h = sc.spawn(|| claude.0.handle(&msg));
            for _ in 0..30 {
                s.live_frames(&mut live, 1);
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            let waited = !h.is_finished();
            s.ed.button(Button::Left, false, false);
            while !h.is_finished() {
                s.live_frames(&mut live, 1);
            }
            (waited, h.join().unwrap().unwrap())
        });
        check(
            waited
                && reply["result"]["isError"] == false
                && s.ed.scene.history().undo_label() == Some("Claude Code: place 1 voxel"),
            "a call waits while the user drags, then applies".into(),
        )?;

        // Under review nothing else edits the scene: the agent is told to wait.
        s.ed.stage_json(HOUSE_SCRIPT)?;
        let (t, e) = s.agent_call(&mut live, &mut claude, "erase", serde_json::json!({"cells": [[0, 12, 0]]}));
        check(e && t.contains("reviewing"), "a call under review is refused".into())?;
        s.ed.discard_review();

        // Review every agent change: the panel's second switch, off by default.
        use vxr_app::agents::WAITING;
        s.ed.ui.open_agents();
        s.live_frames(&mut live, 2);
        check(!s.ed.ui.agents.review && s.ed.ui.hits.contains_key("agents-review"), "review is off by default".into())?;
        s.ui_click("agents-review")?;
        s.live_frames(&mut live, 2);
        check(s.ed.agents.review && s.ed.ui.agents.review, "its switch turns review on".into())?;
        s.live_frames(&mut live, 40);
        s.save_png(&dir.join("app-2x-agents-review-panel.png"))?;
        s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
        s.live_frames(&mut live, 2);
        // Edits wait as a preview: no undo step, drawn as the AI change is, one card for every agent.
        let (voxels, label) = (s.voxels(), s.ed.scene.history().undo_label().map(str::to_string));
        let undo_label = |s: &Shot| s.ed.scene.history().undo_label().map(str::to_string);
        // A failed edit first: the change it would have opened closes by itself and links nothing.
        let (t, e) = s.agent_call(&mut live, &mut claude, "palette_swap", serde_json::json!({"a": 9, "b": 9}));
        s.live_frames(&mut live, 2);
        check(
            e && s.ed.review.is_none() && s.voxels() == voxels,
            format!("a failed edit under review leaves no change open ({e}, {t:.60})"),
        )?;
        let (t, e) = s.agent_call(
            &mut live,
            &mut claude,
            "box",
            serde_json::json!({"from": [9, 10, 12], "to": [12, 11, 12], "slot": 50}),
        );
        check(
            !e && t.ends_with(WAITING),
            format!("with review on an edit waits ({})", t.chars().take(60).collect::<String>()),
        )?;
        let mut codex = LiveAgent::new(&sock_dir, "codex");
        let (t, e) =
            s.agent_call(&mut live, &mut codex, "place", serde_json::json!({"cells": [[14, 10, 8]], "slot": 9}));
        check(!e && t.ends_with(WAITING), "another agent's edit joins the same change".into())?;
        s.live_frames(&mut live, 2);
        let card = s.ed.ui.review.clone();
        check(
            card.as_ref().is_some_and(|c| c.agents && c.prompt == "Claude Code and Codex" && c.counts == [9, 0, 0])
                && s.ed.ui.hits.contains_key("review-apply")
                && !s.ed.ui.hits.contains_key("review-ask"),
            format!("the agent change card lists both agents' edits: {:?}", card.map(|c| (c.prompt, c.counts))),
        )?;
        check(
            s.voxels() == voxels + 9 && undo_label(&s) == label,
            "staged on the scene as a ghost, with no undo step yet".into(),
        )?;
        let (t, _) = s.agent_call(&mut live, &mut claude, "review_status", serde_json::json!({}));
        check(t.starts_with("1 edit of yours wait"), format!("review_status says it waits: {t}"))?;
        let (t, e) = s.agent_call(&mut live, &mut claude, "export", serde_json::json!({"kind": "obj"}));
        check(e && t.contains("waits for the user's review"), format!("no export under review: {t}"))?;
        let r = s.agent_result(&mut live, &mut claude, "look", serde_json::json!({"size": 64}));
        check(
            r["isError"] == false && r["content"][1]["type"] == "image",
            "look shows the change under review".into(),
        )?;
        s.live_frames(&mut live, 40);
        s.save_png(&dir.join("app-2x-agent-review.png"))?;
        // Apply: one undo step per edit, named after its agent; each agent hears it.
        s.ui_click("review-apply")?;
        s.live_frames(&mut live, 2);
        let n = s.ed.agents.edits.len();
        let last: Vec<&str> = s.ed.agents.edits[n - 2..].iter().map(|e| e.label.as_str()).collect();
        check(
            s.ed.review.is_none()
                && undo_label(&s).as_deref() == Some("Codex: place 1 voxel")
                && last == ["Claude Code: box 8 voxels", "Codex: place 1 voxel"],
            format!("Apply lands each edit as an undo step named after its agent: {last:?}"),
        )?;
        // ACTIVITY links each applied edit to the call that staged it, not to the failed one.
        let link = |tool: &str| s.ed.ui.agents.calls.iter().rev().find(|c| c.1.tool == tool).map(|c| c.1.edit);
        let links = [link("place"), link("box"), link("palette_swap")];
        check(
            links == [Some(Some(n - 1)), Some(Some(n - 2)), Some(None)],
            format!("applied edits link back to their calls: {links:?}"),
        )?;
        s.ed.ui.open_agents();
        s.live_frames(&mut live, 3);
        check(
            s.ed.ui.hits.contains_key(&format!("agent-undo-{}", n - 1))
                && s.ed.ui.hits.contains_key(&format!("agent-undo-{}", n - 2)),
            "the applied edits have their Undo in ACTIVITY".into(),
        )?;
        s.save_png(&dir.join("app-2x-agent-review-applied.png"))?;
        s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
        s.live_frames(&mut live, 2);
        let (t, _) = s.agent_call(&mut live, &mut claude, "review_status", serde_json::json!({}));
        check(t.starts_with("vxr: the user applied your 1 edit"), format!("review_status tells the agent: {t}"))?;
        let (t, _) = s.agent_call(&mut live, &mut codex, "scene_summary", serde_json::json!({}));
        check(t.starts_with("vxr: the user applied your 1 edit"), "the other hears it with its next call".into())?;
        // Discard: the scene is as it was, and the agent hears it.
        let (voxels, label) = (s.voxels(), undo_label(&s));
        s.agent_call(&mut live, &mut claude, "erase", serde_json::json!({"cells": [[14, 10, 8]]}));
        check(s.ed.ui.review.as_ref().is_some_and(|c| c.counts == [0, 1, 0]), "an erase waits too".into())?;
        s.ui_click("review-discard")?;
        s.live_frames(&mut live, 2);
        check(
            s.ed.review.is_none() && s.voxels() == voxels && undo_label(&s) == label,
            "Discard leaves the scene and its undo steps as they were".into(),
        )?;
        let (t, _) = s.agent_call(&mut live, &mut claude, "scene_summary", serde_json::json!({}));
        check(t.starts_with("vxr: the user discarded"), "the agent hears it was discarded".into())?;
        // The assistant's request waits for the agents' change, and Stop leaves the change for the user.
        s.agent_call(&mut live, &mut codex, "place", serde_json::json!({"cells": [[8, 12, 8]], "slot": 9}));
        check(!s.ed.ask("make it red"), "the assistant waits for the agents' change".into())?;
        let conn = s.ed.agents.clients.iter().find(|c| c.1 == "Codex").map(|c| c.0).unwrap_or(0);
        s.ed.ui.open_agents();
        s.live_frames(&mut live, 2);
        s.ui_click(&format!("agents-stop-{conn}"))?;
        s.live_frames(&mut live, 3);
        let (t, e) = s.agent_call(&mut live, &mut codex, "scene_summary", serde_json::json!({}));
        check(
            e && t == STOPPED && s.ed.ui.review.as_ref().is_some_and(|c| c.counts == [1, 0, 0]),
            "Stop during a review cuts the agent off; its edit waits for the user".into(),
        )?;
        s.ui_click("review-discard")?;
        s.ui_click("agents-review")?;
        s.live_frames(&mut live, 2);
        check(s.ed.review.is_none() && !s.ed.agents.review, "review off again".into())?;
        s.frames_with(2, vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
        s.live_frames(&mut live, 2);

        // Stop on the chip ends the agent for good; another can still connect.
        s.live_frames(&mut live, 2);
        s.ui_click("agent-stop")?;
        s.live_frames(&mut live, 3);
        check(
            s.ed.ui.agents.clients.is_empty() && !s.ed.ui.hits.contains_key("agent-chip"),
            "Stop disconnects it".into(),
        )?;
        let (t, e) = s.agent_call(&mut live, &mut claude, "scene_summary", serde_json::json!({}));
        let (t2, _) = s.agent_call(&mut live, &mut claude, "scene_summary", serde_json::json!({}));
        check(e && t == STOPPED && t2 == STOPPED, "the stopped agent is told so, and stays stopped".into())?;
        let mut codex = LiveAgent::new(&sock_dir, "codex");
        let (_, e) =
            s.agent_call(&mut live, &mut codex, "place", serde_json::json!({"cells": [[1, 12, 1]], "slot": 9}));
        check(!e && s.ed.scene.history().undo_label() == Some("Codex: place 1 voxel"), "another agent edits".into())?;

        // The agent's redo brings back what its undo took; Save and New scene are the window's own.
        let v = s.voxels();
        let (t, e) = s.agent_call(&mut live, &mut codex, "undo", serde_json::json!({}));
        check(!e && s.voxels() == v - 1, format!("the agent's undo: {t}"))?;
        let (t, e) = s.agent_call(&mut live, &mut codex, "redo", serde_json::json!({}));
        check(
            !e && t == "brought back Codex: place 1 voxel" && s.voxels() == v,
            format!("the agent's redo brings it back: {t}"),
        )?;
        s.host.clear();
        let (t, e) = s.agent_call(&mut live, &mut codex, "save", serde_json::json!({}));
        check(
            !e && t.contains("as Cmd-S does") && s.host.contains(&Action::Save),
            format!("the agent's save is the window's Cmd-S: {t}"),
        )?;
        // With unsaved edits New scene asks the user first, as the UI's New does; no flag skips it.
        s.host.clear();
        let (t, e, waited) =
            s.agent_call_confirmed(&mut live, &mut codex, "new_scene", serde_json::json!({"discard": true}), |s| {
                s.ui_click("new-cancel")
            })?;
        check(
            e && t.contains("kept") && waited == v && s.voxels() == v && !s.ed.ui.confirm_new && s.host.is_empty(),
            format!("new_scene with unsaved edits asks first, and Cancel keeps the scene: {t}"),
        )?;
        let (t, e, waited) =
            s.agent_call_confirmed(&mut live, &mut codex, "new_scene", serde_json::json!({}), |s| {
                s.ui_click("new-discard")
            })?;
        check(
            !e && t.starts_with("new scene")
                && waited == v
                && s.voxels() == 0
                && s.host.contains(&Action::New)
                && s.ed.ui.scene_name == "Untitled",
            format!(
                "Start new in the confirm starts the window's New scene ({})",
                t.chars().take(40).collect::<String>()
            ),
        )?;
        s.host.clear();
        let (t, e) = s.agent_call(&mut live, &mut codex, "new_scene", serde_json::json!({}));
        check(
            !e && t.starts_with("new scene") && !s.ed.ui.confirm_new && s.host.contains(&Action::New),
            format!("new_scene on a saved scene starts at once ({})", t.chars().take(40).collect::<String>()),
        )?;
        // A file opened while the confirm is up (the browser's picker answers late) replaces the scene.
        s.agent_call(&mut live, &mut codex, "place", serde_json::json!({"cells": [[0, 0, 0]], "slot": 9}));
        let (t, e, waited) =
            s.agent_call_confirmed(&mut live, &mut codex, "new_scene", serde_json::json!({}), |s| {
                s.ed.load(house(), "other.vox")
            })?;
        check(
            e && t.contains("opened other.vox") && waited == 1 && s.voxels() > 1 && !s.ed.ui.confirm_new,
            format!("a file opened behind the agent's confirm is reported as opened: {t}"),
        )?;

        // A new token from the panel disconnects every agent and turns old ones away. The list of
        // calls is long by now and would push the button below the window: it starts empty.
        for (conn, name) in s.ed.agents.clients.clone() {
            s.ed.agents.forget(conn, &name);
        }
        s.ed.agents.clear();
        s.ed.ui.open_agents();
        s.live_frames(&mut live, 2);
        s.live_frames(&mut live, 40);
        s.save_png(&dir.join("app-2x-agents-panel.png"))?;
        let old = std::fs::read_to_string(sock_dir.join(TOKEN)).map_err(|e| e.to_string())?;
        s.ui_click("agents-regenerate")?;
        s.live_frames(&mut live, 3);
        let new = std::fs::read_to_string(sock_dir.join(TOKEN)).map_err(|e| e.to_string())?;
        check(old != new && s.ed.ui.agents.clients.is_empty(), "Regenerate writes a new token and disconnects".into())?;
        let (t, e) = s.agent_call(&mut live, &mut codex, "scene_summary", serde_json::json!({}));
        check(e && t == REFUSED, "an agent with the old token is refused".into())?;

        // The switch closes the socket.
        s.ui_click("agents-allow")?;
        s.live_frames(&mut live, 2);
        check(!live.on() && !sock_dir.join(SOCKET).exists(), "the switch turns it off and removes the socket".into())?;
        Ok(())
    })();
    drop(live);
    let _ = std::fs::remove_dir_all(&base);
    r
}

/// The page's script in the browser, natively: the WebSocket to `vxr bridge` that
/// `vxr_app::bridge::Page` asks for, opened as Chrome would (with the editor's origin).
#[cfg(unix)]
struct PageScript {
    addr: std::net::SocketAddr,
    ws: Option<tungstenite::WebSocket<std::net::TcpStream>>,
}

#[cfg(unix)]
impl PageScript {
    /// Do what the page asked, then hand it what the bridge sent; a socket that closed is
    /// reported as the browser would (no reason).
    fn pump(&mut self, page: &mut vxr_app::bridge::Page, ed: &mut Editor) {
        use tungstenite::client::IntoClientRequest;
        use vxr_app::bridge::Out;
        for o in page.take_out() {
            match o {
                Out::Connect => {
                    let mut req = format!("ws://{}/", self.addr).into_client_request().unwrap();
                    let origin = tungstenite::http::HeaderValue::from_static(vxr_mcp::bridge::ORIGIN);
                    req.headers_mut().insert("origin", origin);
                    let ws = std::net::TcpStream::connect(self.addr)
                        .ok()
                        .and_then(|t| tungstenite::client(req, t).ok())
                        .map(|(ws, _)| ws);
                    match ws {
                        Some(ws) => {
                            let _ = ws.get_ref().set_read_timeout(Some(std::time::Duration::from_millis(1)));
                            self.ws = Some(ws);
                            page.opened();
                        }
                        None => page.closed("", ed),
                    }
                }
                Out::Send(m) => {
                    if let Some(ws) = &mut self.ws {
                        let _ = ws.send(tungstenite::Message::text(m));
                    }
                }
                Out::Close => {
                    if let Some(mut ws) = self.ws.take() {
                        let _ = ws.close(None);
                        let _ = ws.flush();
                    }
                }
            }
        }
        let mut closed = false;
        while let Some(ws) = &mut self.ws {
            match ws.read() {
                Ok(tungstenite::Message::Text(t)) => page.message(&t, ed),
                Ok(tungstenite::Message::Close(_)) => closed = true,
                Ok(_) => continue,
                Err(tungstenite::Error::Io(e))
                    if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                Err(_) => closed = true,
            }
            if closed {
                self.ws = None;
                page.closed("", ed);
            }
            break;
        }
        // The page's script hands it the next message at once, not a frame later.
        if self.ws.as_ref().is_some_and(|_| !closed) {
            page.tick(ed);
        }
    }
}

#[cfg(unix)]
impl Shot {
    /// One frame of the browser editor with its link to `vxr bridge`, as `vxr-web` runs it:
    /// the page's script, the agents' requests, the frame, then what the UI asked of live mode.
    fn bridge_frames(&mut self, page: &mut vxr_app::bridge::Page, script: &mut PageScript, n: usize) {
        for _ in 0..n {
            script.pump(page, &mut self.ed);
            page.tick(&mut self.ed);
            self.frames(1);
            for a in std::mem::take(&mut self.host) {
                if !page.act(&a, &mut self.ed) {
                    self.host.push(a);
                }
            }
            script.pump(page, &mut self.ed);
        }
    }

    /// Frames until `done`, at most 2 s.
    fn bridge_until(
        &mut self,
        page: &mut vxr_app::bridge::Page,
        script: &mut PageScript,
        done: impl Fn(&Self) -> bool,
    ) -> bool {
        let start = std::time::Instant::now();
        while !done(self) {
            if start.elapsed() > std::time::Duration::from_secs(2) {
                return false;
            }
            self.bridge_frames(page, script, 1);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        true
    }

    /// An agent's tool call, answered by the tab through the bridge while frames run.
    fn bridge_call(
        &mut self,
        page: &mut vxr_app::bridge::Page,
        script: &mut PageScript,
        agent: &mut LiveAgent,
        name: &str,
        args: serde_json::Value,
    ) -> (String, bool) {
        let msg = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": name, "arguments": args}});
        let reply = std::thread::scope(|sc| {
            let h = sc.spawn(|| agent.0.handle(&msg));
            while !h.is_finished() {
                self.bridge_frames(page, script, 1);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            h.join().unwrap().unwrap()
        });
        self.bridge_frames(page, script, 3);
        let r = &reply["result"];
        (r["content"][0]["text"].as_str().unwrap_or("").to_string(), r["isError"].as_bool().unwrap_or(true))
    }
}

/// Live mode in the browser end to end, natively: a real `vxr bridge` on a loopback port with
/// its socket in a temporary folder, the editor with the browser's panel and the page's link
/// ([`vxr_app::bridge::Page`]), and real `vxr mcp --live` servers. The panel says to run
/// `vxr bridge` and takes its code; a malformed or wrong code is refused with nothing for
/// agents; the right one pairs, and an agent's calls apply as undo steps named after it; Stop
/// and Regenerate in the panel behave as on desktop; the switch and the bridge stopping end it.
#[cfg(unix)]
fn agents_bridge(dir: &Path) -> Result<(), String> {
    use vxr_app::bridge::{LOST, Page};
    use vxr_mcp::bridge::{Bridge, Config, WRONG_CODE, show_code};
    use vxr_mcp::live::{NOT_LIVE, REFUSED, SOCKET, STOPPED, TOKEN};
    let base = std::env::temp_dir().join(format!("vxw-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).map_err(|e| e.to_string())?;
    let sock_dir = base.join("live");
    let r = (|| -> Result<(), String> {
        let cfg = Config { addr: ([127, 0, 0, 1], 0).into(), dir: sock_dir.clone(), dev_origins: false };
        let bridge = Bridge::bind(cfg, |_| {})?;
        let code = bridge.code();
        let bridge = bridge.spawn();
        let mut script = PageScript { addr: bridge.addr(), ws: None };
        let mut page = Page::new();
        let mut s = Shot::new(house(), "house.vox", 2.0)?;
        s.ed.cam.distance *= 1.9;
        let h = s.ed.height as f32;
        s.ed.cam.pan(-420.0, 0.0, h);
        page.sync(&mut s.ed);
        s.ed.ui.open_agents();
        s.bridge_frames(&mut page, &mut script, 2);
        let v = &s.ed.ui.agents;
        check(
            v.web
                && v.available
                && !v.allowed
                && ["agents-copy", "agents-code"].iter().all(|k| s.ed.ui.hits.contains_key(*k))
                && !s.ed.ui.hits.contains_key("agents-disconnect"),
            "the browser's tab says to run vxr bridge and takes its code, not paired".into(),
        )?;
        // A session `vxr claude` started, which connects at start.
        let mut claude = LiveAgent::at_start(&sock_dir, "claude-code");
        let (t, e) = s.bridge_call(&mut page, &mut script, &mut claude, "scene_summary", serde_json::json!({}));
        check(e && t == NOT_LIVE && !sock_dir.join(SOCKET).exists(), "before pairing an agent finds nothing".into())?;

        // Fewer than eight characters open nothing; a character no code has is refused; a wrong
        // code is refused by the bridge.
        s.type_into("agents-code", "K7Q")?;
        s.bridge_frames(&mut page, &mut script, 2);
        check(
            s.ed.ui.agents_code == "K7Q" && script.ws.is_none() && s.ed.ui.agents.error.is_none(),
            "three characters: nothing opens".into(),
        )?;
        s.type_into("agents-code", "k7u")?;
        check(s.ed.ui.agents_code == "K7", "a character no code has (U) is refused".into())?;
        s.type_into("agents-code", "0000-0000")?;
        let refused = s.bridge_until(&mut page, &mut script, |s| s.ed.ui.agents.error.as_deref() == Some(WRONG_CODE));
        check(
            refused
                && s.ed.ui.agents.fail == Some(vxr_app::agents::Fail::Wrong)
                && !s.ed.ui.agents.allowed
                && !sock_dir.join(SOCKET).exists()
                && s.ed.ui.hits.contains_key("agents-retry"),
            "the eighth character connects, a wrong code is refused, with no socket for agents".into(),
        )?;
        s.bridge_frames(&mut page, &mut script, 40);
        s.save_png(&dir.join("app-2x-agents-web-wrong.png"))?;
        s.ui_click("agents-retry")?;
        s.bridge_frames(&mut page, &mut script, 3);
        check(
            s.ed.ui.agents.fail.is_none() && s.ed.ui.agents_code.is_empty() && s.ed.ui.agents.error.is_none(),
            "Try again clears the error and the code".into(),
        )?;

        // The code vxr bridge printed, typed loosely: spaces, dashes, case and O for 0 are read.
        s.type_into("agents-code", &show_code(&code).to_lowercase())?;
        let paired = s.bridge_until(&mut page, &mut script, |s| s.ed.ui.agents.allowed);
        check(
            paired && s.ed.ui.agents.error.is_none() && sock_dir.join(SOCKET).exists() && bridge.paired(),
            "the right code pairs the tab, and the bridge opens the agents' socket".into(),
        )?;
        // The session that started before the tab paired connects by itself once it pairs,
        // with no further call: step 3 turns green with an idle row.
        let idle = (0..5).any(|_| s.bridge_until(&mut page, &mut script, |s| !s.ed.ui.agents.clients.is_empty()));
        s.bridge_frames(&mut page, &mut script, 3);
        let chip = s.ed.ui.agent_chip_text(s.ed.ctx.input(|i| i.time));
        let conn = s.ed.ui.agents.clients.first().map_or(0, |c| c.0);
        check(
            idle && s.ed.ui.agents.clients.iter().map(|c| c.1.as_str()).eq(["Claude Code"])
                && s.ed.ui.hits.contains_key(&format!("agents-dot-{conn}"))
                && chip.starts_with("Claude Code connected")
                && chip.contains("idle"),
            format!("through the bridge, the open session connects by itself and shows idle ({chip})"),
        )?;
        s.bridge_frames(&mut page, &mut script, 40);
        s.save_png(&dir.join("app-2x-agents-web-idle.png"))?;
        let calls = [
            ("box", serde_json::json!({"from": [9, 7, 8], "to": [12, 9, 8], "slot": 50}), "Claude Code: box 12 voxels"),
            ("palette_set", serde_json::json!({"slot": 50, "hex": "#3A7BD9"}), "Claude Code: palette_set slot 50"),
            (
                "palette_set",
                serde_json::json!({"slots": [{"slot": 50, "hex": "#2A8F4A"}, {"slot": 51, "hex": "#1F6B38"}]}),
                "Claude Code: palette_set 2 slots",
            ),
        ];
        for (name, args, label) in calls {
            let (t, e) = s.bridge_call(&mut page, &mut script, &mut claude, name, args);
            check(
                !e && s.ed.scene.history().undo_label() == Some(label),
                format!(
                    "through the bridge, {name} applies at once as \"{label}\" ({})",
                    t.chars().take(60).collect::<String>()
                ),
            )?;
        }
        s.bridge_until(&mut page, &mut script, |s| !s.ed.ui.agents.clients.is_empty());
        let names: Vec<String> = s.ed.ui.agents.clients.iter().map(|c| c.1.clone()).collect();
        check(names == ["Claude Code"], format!("the panel lists the agent: {names:?}"))?;
        s.bridge_frames(&mut page, &mut script, 40);
        s.save_png(&dir.join("app-2x-agents-web.png"))?;

        // Stop in the panel: that agent is told so, for good.
        let conn = s.ed.ui.agents.clients[0].0;
        s.ui_click(&format!("agents-stop-{conn}"))?;
        for a in std::mem::take(&mut s.host) {
            if !page.act(&a, &mut s.ed) {
                s.host.push(a);
            }
        }
        // A listing and a request the bridge sent before it read the stop change nothing.
        let label = s.ed.scene.history().undo_label().map(str::to_string);
        let stale = serde_json::json!({"id": 1_000_000, "conn": conn, "client": "Claude Code", "call": "place",
            "args": {"cells": [[2, 12, 2]], "slot": 9}});
        page.message(&serde_json::json!({"clients": [[conn, "Claude Code"]]}).to_string(), &mut s.ed);
        page.message(&stale.to_string(), &mut s.ed);
        page.tick(&mut s.ed);
        check(
            s.ed.agents.clients.is_empty() && s.ed.scene.history().undo_label().map(str::to_string) == label,
            "a stopped agent's request already on its way does not run".into(),
        )?;
        s.bridge_until(&mut page, &mut script, |s| s.ed.ui.agents.clients.is_empty());
        let (t, e) = s.bridge_call(&mut page, &mut script, &mut claude, "scene_summary", serde_json::json!({}));
        check(e && t == STOPPED, "Stop in the panel ends that agent for good".into())?;
        let mut codex = LiveAgent::new(&sock_dir, "codex");
        let (_, e) = s.bridge_call(
            &mut page,
            &mut script,
            &mut codex,
            "place",
            serde_json::json!({"cells": [[1, 12, 1]], "slot": 9}),
        );
        check(!e && s.ed.scene.history().undo_label() == Some("Codex: place 1 voxel"), "another agent edits".into())?;

        // Regenerate: a new token, every agent disconnected, old ones turned away.
        let old = std::fs::read_to_string(sock_dir.join(TOKEN)).map_err(|e| e.to_string())?;
        s.bridge_until(&mut page, &mut script, |s| !s.ed.ui.agents.clients.is_empty());
        let conn = s.ed.ui.agents.clients[0].0;
        s.ui_click("agents-regenerate")?;
        for a in std::mem::take(&mut s.host) {
            if !page.act(&a, &mut s.ed) {
                s.host.push(a);
            }
        }
        // A request on its way when Regenerate was pressed waits for the answer, then is dropped.
        let label = s.ed.scene.history().undo_label().map(str::to_string);
        let stale = serde_json::json!({"id": 1_000_001, "conn": conn, "client": "Codex", "call": "place",
            "args": {"cells": [[2, 12, 2]], "slot": 9}});
        page.message(&stale.to_string(), &mut s.ed);
        page.tick(&mut s.ed);
        let held = s.ed.scene.history().undo_label().map(str::to_string) == label;
        s.bridge_until(&mut page, &mut script, |s| s.ed.ui.agents.clients.is_empty());
        check(
            held && s.ed.scene.history().undo_label().map(str::to_string) == label,
            "a request on its way at Regenerate does not run".into(),
        )?;
        let new = std::fs::read_to_string(sock_dir.join(TOKEN)).map_err(|e| e.to_string())?;
        let (t, e) = s.bridge_call(&mut page, &mut script, &mut codex, "scene_summary", serde_json::json!({}));
        check(old != new && e && t == REFUSED, "Regenerate makes a new token and turns old agents away".into())?;

        // Disconnect ends the link: the bridge closes the agents' socket. The disconnected agents'
        // calls are still listed and would push the button below the window: the list starts empty.
        s.ed.agents.clear();
        s.bridge_frames(&mut page, &mut script, 2);
        s.ui_click("agents-disconnect")?;
        let off = s.bridge_until(&mut page, &mut script, |_| !sock_dir.join(SOCKET).exists() && !bridge.paired());
        s.bridge_frames(&mut page, &mut script, 2);
        check(off && !s.ed.ui.agents.allowed, "Disconnect unpairs the tab and the socket closes".into())?;
        let mut fresh = LiveAgent::new(&sock_dir, "claude-code");
        let (t, e) = s.bridge_call(&mut page, &mut script, &mut fresh, "scene_summary", serde_json::json!({}));
        check(e && t == NOT_LIVE, "an agent then finds the tab off".into())?;

        // The same code pairs again; the bridge stopping is shown.
        s.type_into("agents-code", &show_code(&code))?;
        check(s.bridge_until(&mut page, &mut script, |s| s.ed.ui.agents.allowed), "the code pairs again".into())?;
        drop(bridge);
        let lost = s.bridge_until(&mut page, &mut script, |s| !s.ed.ui.agents.allowed);
        check(
            lost && s.ed.ui.agents.error.as_deref() == Some(LOST)
                && s.ed.ui.agents.fail == Some(vxr_app::agents::Fail::Lost),
            "the bridge stopping turns the tab off".into(),
        )?;
        s.bridge_frames(&mut page, &mut script, 4);
        check(
            ["agents-copy", "agents-retry", "agents-code"].iter().all(|k| s.ed.ui.hits.contains_key(*k)),
            "its step turns red with the command, Try again and the code field for the new code".into(),
        )?;
        s.bridge_frames(&mut page, &mut script, 40);
        s.save_png(&dir.join("app-2x-agents-web-lost.png"))?;
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&base);
    r
}

/// `vxr --agents <dir> [scene.vox]`, only in a build with the `live` feature: the live mode
/// check from a real terminal agent. The editor runs headless on the scene (the house if none
/// is given) with "Allow agents to edit this window" switched on through the Agents tab, at the
/// default socket, as the window would; while an agent is connected each applied or undone edit
/// writes `agents-live.png` (chip and card), and once `<dir>/done` appears (or after 15 minutes) it
/// writes `agents-live-done.png` and the scene as `agents-live.vox` and stops.
#[cfg(all(feature = "live", unix))]
pub fn agents(dir: &Path, scene: Option<&Path>) -> Result<(), String> {
    finish(agents_steps(dir, scene))
}

#[cfg(all(feature = "live", unix))]
fn agents_steps(dir: &Path, scene: Option<&Path>) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let (scene, name) = match scene {
        Some(p) => crate::native::open(p)?,
        None => (house(), "house.vox".into()),
    };
    let mut s = Shot::new(scene, &name, 2.0)?;
    s.ed.cam.distance *= 1.9;
    let h = s.ed.height as f32;
    s.ed.cam.pan(-420.0, 0.0, h);
    let mut live = vxr_app::live::Live::new(vxr_mcp::live::dir());
    s.ed.ui.open_agents();
    s.live_frames(&mut live, 2);
    s.ui_click("agents-allow")?;
    s.live_frames(&mut live, 2);
    if !live.on() {
        return Err(s.ed.agents.error.clone().unwrap_or("live mode did not start".into()));
    }
    s.ed.ui.agents_panel = false;
    println!("listening; touch {} to stop", dir.join("done").display());
    let start = std::time::Instant::now();
    let mut shown = (0, s.ed.agents.version);
    while !dir.join("done").exists() && start.elapsed() < std::time::Duration::from_secs(900) {
        s.live_frames(&mut live, 1);
        let n = s.ed.agents.edits.len();
        if s.ed.agents.version != shown.1 && !s.ed.agents.clients.is_empty() {
            match s.ed.agents.edits.last() {
                Some(e) if n != shown.0 => println!("edit {n}: {}", e.label),
                _ => println!("undo: {:?}", s.ed.scene.history().undo_label()),
            }
            shown = (n, s.ed.agents.version);
            s.live_frames(&mut live, 30);
            s.save_png(&dir.join("agents-live.png"))?;
        }
        std::thread::sleep(std::time::Duration::from_millis(8));
    }
    s.live_frames(&mut live, 40);
    s.save_png(&dir.join("agents-live-done.png"))?;
    std::fs::write(dir.join("agents-live.vox"), s.ed.scene.to_vox()?).map_err(|e| e.to_string())?;
    let labels: Vec<String> = s.ed.agents.edits.iter().map(|e| e.label.clone()).collect();
    println!("{} edits: {labels:?}", labels.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `check` no longer stops at a FAIL, so the run's exit code rests on `finish`: a failed step
    /// with every later step passing must still fail the run, with each FAIL named.
    #[test]
    fn a_failed_step_fails_the_run_after_the_steps_that_follow_it() {
        assert!(check(true, "first".into()).is_ok());
        assert!(check(false, "second".into()).is_ok());
        assert!(check(true, "third".into()).is_ok());
        assert!(check(false, "fourth".into()).is_ok());
        let err = finish(Ok(())).unwrap_err();
        assert!(
            err.contains("2 step(s) FAILED") && err.contains("FAIL second") && err.contains("FAIL fourth"),
            "{err}"
        );
        assert!(!err.contains("first") && !err.contains("third"), "{err}");
        // The list is taken: the next run starts clean.
        assert!(finish(Ok(())).is_ok());
    }
}
