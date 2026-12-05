// No console window next to the GUI on Windows.
#![cfg_attr(windows, windows_subsystem = "windows")]
mod batch;
#[cfg(feature = "screenshot")]
mod capture;
mod controls;
mod fonts;
mod icons;
mod theme;

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Id, Layout, Pos2, Rect, Sense, Shape,
    Stroke, TextureHandle, TextureOptions, Vec2, vec2,
};
use squoosh_codecs::Format;
use squoosh_core::{
    jobs::{Command, Event, PreviewSide, Task, Worker},
    settings::{Filter, Overrides, Settings, Side},
};
use squoosh_i18n::{Lang, t, tr};
use std::{
    collections::{HashSet, VecDeque},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use theme::{Icon, Theme};

/// Where an image stands in the list, rendered in the current language.
enum Status {
    Ready,
    Waiting,
    /// A step reported by the engine, already translated.
    Stage(String),
    Done(u64),
    Error(String),
    Cancelled,
    Skipped(String),
}
impl Status {
    fn text(&self) -> String {
        match self {
            Self::Ready => t("Ready").into(),
            Self::Waiting => t("Waiting").into(),
            Self::Stage(stage) => stage.clone(),
            Self::Done(bytes) => tr!("Done · {}", size(*bytes)),
            Self::Error(error) => tr!("Error: {error}", error = error),
            Self::Cancelled => t("Cancelled").into(),
            Self::Skipped(reason) => format!("{} · {reason}", t("Skipped")),
        }
    }
}
struct Entry {
    id: u64,
    path: PathBuf,
    relative_path: PathBuf,
    overrides: Overrides,
    status: Status,
    output: Option<PathBuf>,
    bytes: Option<u64>,
    dimensions: Option<(u32, u32)>,
    warning: Option<String>,
    thumbnail: Option<TextureHandle>,
    inspected: bool,
}
struct Tile {
    texture: TextureHandle,
    offset: Vec2,
    size: Vec2,
}
struct Preview {
    image: image::RgbaImage,
    tiles: Vec<Tile>,
    dimensions: (u32, u32),
    bytes: u64,
}
impl Preview {
    fn upload(ctx: &egui::Context, side: PreviewSide, index: usize, aliasing: bool) -> Self {
        let mut preview = Self {
            image: side.image,
            tiles: Vec::new(),
            dimensions: side.dimensions,
            bytes: side.bytes,
        };
        preview.retile(ctx, index, aliasing);
        preview
    }
    /// Re-uploads the tiles, e.g. when the smoothing toggle flips the sampler.
    fn retile(&mut self, ctx: &egui::Context, index: usize, aliasing: bool) {
        let options = if aliasing {
            TextureOptions::NEAREST
        } else {
            TextureOptions::LINEAR
        };
        self.tiles.clear();
        for y in (0..self.image.height()).step_by(1024) {
            for x in (0..self.image.width()).step_by(1024) {
                let w = 1024.min(self.image.width() - x);
                let h = 1024.min(self.image.height() - y);
                let image = image::imageops::crop_imm(&self.image, x, y, w, h).to_image();
                let texture = ctx.load_texture(
                    format!("preview-{index}-{x}-{y}"),
                    egui::ColorImage::from_rgba_unmultiplied(
                        [w as usize, h as usize],
                        image.as_raw(),
                    ),
                    options,
                );
                self.tiles.push(Tile {
                    texture,
                    offset: vec2(x as f32, y as f32),
                    size: vec2(w as f32, h as f32),
                });
            }
        }
    }
}
enum Dialog {
    Import(Vec<PathBuf>),
    Directory(PathBuf),
    DirectoryCancelled,
    SaveSide(usize, PathBuf),
    LoadSide(usize, PathBuf),
}
/// Deferred edits raised from inside the panel closures.
enum Action {
    Export(usize),
    CopySide(usize),
    SaveSide(usize),
    LoadSide(usize),
}
struct App {
    preview_open: bool,
    advanced: bool,
    editor_style: Arc<egui::Style>,
    batch_style: Arc<egui::Style>,
    ctx: egui::Context,
    worker: Worker,
    entries: Vec<Entry>,
    next_id: u64,
    selected: Option<usize>,
    common: Settings,
    individual: bool,
    recursive: bool,
    output: Option<PathBuf>,
    dialogs: crossbeam_channel::Receiver<Dialog>,
    dialog_tx: crossbeam_channel::Sender<Dialog>,
    previews: [Option<Preview>; 2],
    preview_errors: [Option<String>; 2],
    generation: u64,
    dirty: Option<Instant>,
    preview_pending: bool,
    /// When the current preview request started, to delay the spinner.
    pending_since: Instant,
    zoom: f32,
    pan: Vec2,
    split: f32,
    drag_split: bool,
    thumbnail_lru: VecDeque<u64>,
    batch: bool,
    cancel: Arc<AtomicBool>,
    batch_ids: HashSet<u64>,
    done: usize,
    total: usize,
    message: String,
    message_at: Instant,
    /// An export waiting for the output folder dialog (`true` = whole batch).
    pending_export: Option<bool>,
    // Viewport chrome, mirroring the web controls.
    drawer: bool,
    alt_background: bool,
    aliasing: bool,
    checker: Option<TextureHandle>,
    /// Scale that fits the image in the viewport, for the zoom readout.
    fit_scale: f32,
    fonts: fonts::Fonts,
    /// Whether the fonts of every language are loaded, for the picker.
    all_fonts: bool,
    #[cfg(feature = "screenshot")]
    capture: Option<capture::Capture>,
}
/// The two-up bar width, grip radius and grab band, as in `two-up`.
const SPLIT_BAR: f32 = 10.;
const SPLIT_GRIP: f32 = 33.;
const SPLIT_TOUCH: f32 = 40.;
/// Gap between the viewport control bar and the bottom of the window.
const CONTROLS_MARGIN: f32 = 24.;
/// Width of the desktop-only image list.
const DRAWER_WIDTH: f32 = 272.;
fn size(bytes: u64) -> String {
    let (value, unit) = theme::pretty_bytes(bytes);
    format!("{value} {unit}")
}
/// Where the chosen language is remembered: the only file the application
/// writes outside the output folder, and only once the language is changed.
fn language_file() -> Option<PathBuf> {
    #[cfg(windows)]
    let base = std::env::var_os("APPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    Some(base?.join("squoosh-desktop").join("language"))
}
/// `SQUOOSH_LANG`, then the saved choice, then the system language.
fn initial_language() -> Lang {
    Lang::from_env()
        .or_else(|| {
            let saved = std::fs::read_to_string(language_file()?).ok()?;
            Lang::from_locale(saved.trim())
        })
        .unwrap_or_else(Lang::system)
}
fn save_language(lang: Lang) {
    if let Some(path) = language_file() {
        let _ = std::fs::create_dir_all(path.parent().unwrap())
            .and_then(|()| std::fs::write(&path, lang.code()));
    }
}
impl App {
    fn new(cc: &eframe::CreationContext<'_>, paths: Vec<PathBuf>) -> Self {
        Self::with_context(cc.egui_ctx.clone(), paths)
    }
    fn with_context(ctx: egui::Context, paths: Vec<PathBuf>) -> Self {
        let repaint = ctx.clone();
        let worker = Worker::new(move || repaint.request_repaint());
        theme::install(&ctx);
        let (dialog_tx, dialogs) = crossbeam_channel::unbounded();
        #[cfg_attr(not(feature = "screenshot"), allow(unused_mut))]
        let mut app = Self {
            preview_open: false,
            advanced: false,
            editor_style: ctx.style_of(egui::Theme::Dark),
            batch_style: Arc::new(batch::style()),
            ctx,
            worker,
            entries: Vec::new(),
            next_id: 1,
            selected: None,
            common: Settings {
                keep_original_format: true,
                ..Settings::default()
            },
            individual: false,
            recursive: true,
            output: None,
            dialogs,
            dialog_tx,
            previews: [None, None],
            preview_errors: [None, None],
            generation: 0,
            dirty: None,
            preview_pending: false,
            pending_since: Instant::now(),
            zoom: 1.,
            pan: Vec2::ZERO,
            split: 0.5,
            drag_split: false,
            thumbnail_lru: VecDeque::new(),
            batch: false,
            cancel: Arc::new(AtomicBool::new(false)),
            batch_ids: HashSet::new(),
            done: 0,
            total: 0,
            message: String::new(),
            message_at: Instant::now(),
            pending_export: None,
            drawer: false,
            alt_background: false,
            aliasing: false,
            checker: None,
            fit_scale: 1.,
            fonts: fonts::Fonts::default(),
            all_fonts: false,
            #[cfg(feature = "screenshot")]
            capture: capture::Capture::from_env(),
        };
        // A saved or system language without a font on this system
        // falls back to English.
        if !app.fonts.available(squoosh_i18n::lang()) {
            squoosh_i18n::set_lang(Lang::En);
        }
        app.fonts.install(&app.ctx, squoosh_i18n::lang(), false);
        #[cfg(feature = "screenshot")]
        app.capture_setup();
        if !paths.is_empty() {
            app.command(Command::Import {
                paths,
                recursive: true,
            });
        }
        app
    }
    /// Shows a transient status line, like `shared/custom-els/snack-bar`.
    fn set_message(&mut self, message: impl Into<String>) {
        self.message = message.into();
        self.message_at = Instant::now();
    }
    fn command(&self, c: Command) {
        let _ = self.worker.commands.send(c);
    }
    fn resolved(&self) -> Settings {
        self.selected
            .and_then(|i| self.entries.get(i))
            .and_then(|e| e.overrides.resolve(&self.common).ok())
            .unwrap_or_else(|| self.common.clone())
    }
    fn selected_format(&self) -> Option<Format> {
        let ext = self
            .entries
            .get(self.selected?)?
            .path
            .extension()?
            .to_str()?;
        Format::ALL.into_iter().find(|f| {
            ext.eq_ignore_ascii_case(f.extension())
                || (*f == Format::Jpeg && ext.eq_ignore_ascii_case("jpeg"))
        })
    }
    fn changed(&mut self) {
        self.generation += 1;
        self.worker
            .latest_preview
            .store(self.generation, Ordering::Relaxed);
        self.dirty = Some(Instant::now());
        if !self.preview_pending {
            self.pending_since = Instant::now();
        }
        self.preview_pending = true;
    }
    fn select(&mut self, i: usize) {
        self.selected = Some(i);
        self.previews = [None, None];
        self.preview_errors = [None, None];
        self.zoom = 1.;
        self.pan = Vec2::ZERO;
        self.changed();
        // Like the web, a new source picks its resize method: vector for an
        // SVG, and a raster filter otherwise.
        let svg = self.entries[i]
            .path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("svg"));
        let before = if self.individual {
            self.resolved()
        } else {
            self.common.clone()
        };
        let mut after = before.clone();
        if after.keep_original_format {
            let ext = self.entries[i]
                .path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if let Some(format) = Format::ALL
                .into_iter()
                .find(|f| f.extension() == ext || (f.key() == "jpeg" && ext == "jpeg"))
            {
                after.sides[after.export_side].format = Some(format);
            }
        }
        for side in &mut after.sides {
            let resize = &mut side.resize;
            if svg && resize.filter != Filter::Vector {
                resize.filter = Filter::Vector;
            } else if !svg && resize.filter == Filter::Vector {
                resize.filter = Filter::Lanczos3;
            }
        }
        self.apply(before, after);
    }
    fn dialog(&self, kind: u8, ctx: &egui::Context) {
        let tx = self.dialog_tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let dialog = rfd::FileDialog::new();
            let result = match kind {
                0 => dialog
                    .set_title(t("Add images"))
                    .add_filter(
                        t("Images"),
                        &[
                            "jpg", "jpeg", "png", "webp", "avif", "svg", "gif", "bmp", "tif",
                            "tiff",
                        ],
                    )
                    .pick_files()
                    .map(Dialog::Import),
                1 => dialog
                    .set_title(t("Add a folder"))
                    .pick_folder()
                    .map(|p| Dialog::Import(vec![p])),
                2 => dialog
                    .set_title(t("Output folder"))
                    .pick_folder()
                    .map(Dialog::Directory),
                3 | 4 => {
                    let index = usize::from(kind == 4);
                    dialog
                        .set_title(t("Side settings"))
                        .add_filter(t("Squoosh settings"), &["json"])
                        .set_file_name("squoosh-side.json")
                        .save_file()
                        .map(|p| Dialog::SaveSide(index, p))
                }
                _ => {
                    let index = usize::from(kind == 6);
                    dialog
                        .set_title(t("Import settings"))
                        .add_filter(t("Squoosh settings"), &["json"])
                        .pick_file()
                        .map(|p| Dialog::LoadSide(index, p))
                }
            };
            let result = result.or((kind == 2).then_some(Dialog::DirectoryCancelled));
            if let Some(result) = result {
                let _ = tx.send(result);
                ctx.request_repaint();
            }
        });
    }
    fn events(&mut self, ctx: &egui::Context) {
        while let Ok(dialog) = self.dialogs.try_recv() {
            match dialog {
                Dialog::Import(paths) => self.command(Command::Import {
                    paths,
                    recursive: self.recursive,
                }),
                Dialog::Directory(path) => {
                    self.output = Some(path);
                    if let Some(all) = self.pending_export.take() {
                        self.start(all);
                    }
                }
                Dialog::DirectoryCancelled => {
                    if self.pending_export.take().is_some() {
                        self.set_message(t("Export cancelled: no output folder chosen."));
                    }
                }
                Dialog::SaveSide(index, path) => {
                    let side = &self.resolved().sides[index];
                    match serde_json::to_vec_pretty(side)
                        .map_err(|e| e.to_string())
                        .and_then(|bytes| std::fs::write(&path, bytes).map_err(|e| e.to_string()))
                    {
                        Ok(()) => {
                            self.set_message(tr!("Settings saved: {}", path.display()));
                        }
                        Err(error) => {
                            self.set_message(tr!("Cannot save: {error}", error = error));
                        }
                    }
                }
                Dialog::LoadSide(index, path) => {
                    match std::fs::read(&path)
                        .map_err(|e| e.to_string())
                        .and_then(|bytes| {
                            serde_json::from_slice::<Side>(&bytes).map_err(|e| e.to_string())
                        }) {
                        Ok(side) => {
                            let mut settings = if self.individual {
                                self.resolved()
                            } else {
                                self.common.clone()
                            };
                            let before = settings.clone();
                            settings.sides[index] = side;
                            self.apply(before, settings);
                            self.set_message(t("Settings imported."));
                        }
                        Err(error) => {
                            self.set_message(tr!("Cannot import: {error}", error = error))
                        }
                    }
                }
            }
        }
        // Limit GPU uploads per frame to retain responsiveness during import.
        for _ in 0..4 {
            let Ok(event) = self.worker.events.try_recv() else {
                break;
            };
            match event {
                Event::Imported(paths) => {
                    let first_new = self.entries.len();
                    let mut known: HashSet<PathBuf> =
                        self.entries.iter().map(|e| e.path.clone()).collect();
                    for imported in paths {
                        let path = imported.path;
                        if known.insert(path.clone()) {
                            self.entries.push(Entry {
                                id: self.next_id,
                                path,
                                relative_path: imported.relative_path,
                                overrides: Overrides::default(),
                                status: Status::Ready,
                                output: None,
                                bytes: None,
                                dimensions: None,
                                warning: None,
                                thumbnail: None,
                                inspected: false,
                            });
                            self.next_id += 1;
                        }
                    }
                    // Jump to what was just added, as dropping a file on the web does.
                    if first_new < self.entries.len() {
                        self.select(first_new);
                    }
                    // Reveal the image list as soon as there is a choice to make.
                    if self.entries.len() > 1 {
                        self.drawer = true;
                    }
                    self.set_message(if self.entries.len() == 1 {
                        t("1 image in the list").into()
                    } else {
                        tr!("{} images in the list", self.entries.len())
                    });
                }
                Event::ImportError(error) => self.set_message(error),
                Event::Inspected {
                    id,
                    thumbnail,
                    dimensions,
                    bytes,
                    warning,
                } => {
                    if let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) {
                        entry.bytes = Some(bytes);
                        entry.dimensions = Some(dimensions);
                        entry.warning = warning;
                        entry.thumbnail = Some(ctx.load_texture(
                            format!("thumbnail-{id}"),
                            egui::ColorImage::from_rgba_unmultiplied(
                                [thumbnail.width() as usize, thumbnail.height() as usize],
                                thumbnail.as_raw(),
                            ),
                            TextureOptions::LINEAR,
                        ));
                        self.thumbnail_lru.push_back(id);
                    }
                    while self.thumbnail_lru.len() > 128 {
                        if let Some(id) = self.thumbnail_lru.pop_front()
                            && let Some(e) = self.entries.iter_mut().find(|e| e.id == id)
                        {
                            e.thumbnail = None;
                        }
                    }
                }
                Event::InspectError { id, error } => {
                    if let Some(e) = self.entries.iter_mut().find(|e| e.id == id) {
                        e.status = Status::Error(error);
                    }
                }
                Event::Preview {
                    generation,
                    sides,
                    warning,
                } => {
                    if generation == self.generation {
                        self.preview_pending = false;
                        self.previews = [None, None];
                        self.preview_errors = [None, None];
                        for (i, side) in sides.into_iter().enumerate() {
                            match side {
                                Ok(side) => {
                                    self.previews[i] =
                                        Some(Preview::upload(ctx, side, i, self.aliasing))
                                }
                                Err(error) => self.preview_errors[i] = Some(error),
                            }
                        }
                        if let Some(warning) = warning {
                            self.set_message(warning);
                        }
                    }
                }
                Event::PreviewError { generation, error } => {
                    if generation == self.generation {
                        self.preview_pending = false;
                        self.preview_errors = [Some(error.clone()), Some(error)];
                    }
                }
                Event::Stage { id, stage } => {
                    if let Some(e) = self.entries.iter_mut().find(|e| e.id == id) {
                        e.status = Status::Stage(stage);
                    }
                }
                Event::Finished { id, result } => {
                    self.done += 1;
                    self.batch_ids.remove(&id);
                    if let Some(e) = self.entries.iter_mut().find(|e| e.id == id) {
                        match result {
                            Ok((path, bytes)) => {
                                e.status = Status::Done(bytes);
                                e.output = Some(path);
                            }
                            Err(error) => e.status = Status::Error(error),
                        }
                    }
                }
                Event::BatchDone { cancelled } => {
                    self.batch = false;
                    for e in &mut self.entries {
                        if self.batch_ids.contains(&e.id) {
                            e.status = Status::Cancelled;
                        }
                    }
                    self.batch_ids.clear();
                    self.set_message(if cancelled {
                        t("Batch cancelled. Files already written are kept.").into()
                    } else {
                        tr!("Batch done: {} files processed.", self.done)
                    });
                    self.changed();
                }
                Event::Skipped { id, reason } => {
                    self.done += 1;
                    self.batch_ids.remove(&id);
                    if let Some(e) = self.entries.iter_mut().find(|e| e.id == id) {
                        e.status = Status::Skipped(reason);
                    }
                }
            }
        }
        // The results bubble needs the source size, so inspect the selected
        // image even when the image list is hidden.
        if !self.batch
            && let Some(i) = self.selected
            && !self.entries[i].inspected
        {
            self.entries[i].inspected = true;
            let (id, path) = (self.entries[i].id, self.entries[i].path.clone());
            self.command(Command::Inspect { id, path });
        }
        if self.preview_open
            && !self.batch
            && self
                .dirty
                .is_some_and(|t| t.elapsed() >= Duration::from_millis(300))
        {
            self.dirty = None;
            if let Some(i) = self.selected {
                self.command(Command::Preview {
                    generation: self.generation,
                    path: self.entries[i].path.clone(),
                    settings: Box::new(self.resolved()),
                });
            } else {
                self.preview_pending = false;
            }
        }
        if (self.preview_open && (self.dirty.is_some() || self.preview_pending)) || self.batch {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }
    /// Commits an edited copy of the settings to the right place.
    fn apply(&mut self, before: Settings, after: Settings) {
        if after == before {
            return;
        }
        if self.individual {
            if let Some(i) = self.selected {
                self.entries[i].overrides.record(&before, &after);
            }
        } else {
            self.common = after;
        }
        self.changed();
    }
    fn start(&mut self, all: bool) {
        let Some(directory) = self.output.clone() else {
            // Ask for the folder, and resume this export once it is chosen.
            self.pending_export = Some(all);
            self.dialog(2, &self.ctx.clone());
            return;
        };
        let mut tasks = Vec::new();
        for (i, e) in self.entries.iter().enumerate() {
            if !all && self.selected != Some(i) {
                continue;
            }
            match e.overrides.resolve(&self.common) {
                Ok(settings) => tasks.push(Task {
                    id: e.id,
                    path: e.path.clone(),
                    relative_path: e.relative_path.clone(),
                    settings,
                }),
                Err(error) => {
                    self.set_message(error.to_string());
                    return;
                }
            }
        }
        if tasks.is_empty() {
            return;
        }
        if tasks.iter().any(|t| {
            !t.settings.keep_original_format
                && t.settings.sides[t.settings.export_side].format.is_none()
        }) {
            self.set_message(t(
                "Choose a format for the exported side (the original image is not exported).",
            ));
            return;
        }
        self.batch_ids = tasks.iter().map(|t| t.id).collect();
        self.total = tasks.len();
        self.done = 0;
        self.batch = true;
        self.cancel = Arc::new(AtomicBool::new(false));
        for e in &mut self.entries {
            if self.batch_ids.contains(&e.id) {
                e.status = Status::Waiting;
                e.output = None;
            }
        }
        self.command(Command::Batch {
            tasks,
            directory,
            cancel: self.cancel.clone(),
        });
    }

    // ------------------------------------------------------------ viewport

    fn checker_texture(&mut self, ctx: &egui::Context) -> TextureHandle {
        self.checker
            .get_or_insert_with(|| {
                // `base.css` tiles a 20px square of 2.5% black over white.
                let faint = Color32::from_rgb(249, 249, 249);
                ctx.load_texture(
                    "page-checker",
                    egui::ColorImage {
                        size: [2, 2],
                        pixels: vec![Color32::WHITE, faint, faint, Color32::WHITE],
                        source_size: vec2(2., 2.),
                    },
                    TextureOptions::NEAREST_REPEAT,
                )
            })
            .clone()
    }
    fn viewport_input(&mut self, ui: &egui::Ui, rect: Rect, response: &egui::Response) {
        let split_x = rect.left() + rect.width() * self.split;
        let grip = Pos2::new(split_x, rect.center().y);
        // Generous hit area: a wide band around the bar plus the whole grip.
        let on_handle = |p: Pos2| {
            (p.x - split_x).abs() <= SPLIT_TOUCH / 2. || p.distance(grip) <= SPLIT_GRIP + 4.
        };
        if response.drag_started() {
            // Use where the button went down, not where the drag was detected.
            let origin = ui.input(|i| i.pointer.press_origin());
            self.drag_split = origin
                .or(response.interact_pointer_pos())
                .is_some_and(on_handle);
        }
        let hovering = response.hover_pos().is_some_and(on_handle);
        if hovering || (self.drag_split && response.dragged()) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        if response.dragged() {
            if self.drag_split {
                if let Some(p) = response.interact_pointer_pos() {
                    self.split = ((p.x - rect.left()) / rect.width()).clamp(0.03, 0.97);
                }
            } else {
                self.pan += ui.input(|i| i.pointer.delta());
            }
        }
        if response.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll != 0. {
                self.zoom = (self.zoom * (scroll * 0.002).exp()).clamp(0.02, 64.);
            }
        }
        if response.double_clicked() {
            self.fit();
        }
    }
    fn fit(&mut self) {
        self.zoom = 1.;
        self.pan = Vec2::ZERO;
    }
    fn paint_viewport(&mut self, ui: &egui::Ui, rect: Rect) {
        let checker = self.checker_texture(ui.ctx());
        let painter = ui.painter();
        painter.image(
            checker.id(),
            rect,
            Rect::from_min_size(Pos2::ZERO, rect.size() / 20.),
            Color32::WHITE,
        );
        if !self.alt_background {
            // `.output::before` — black at 80% over the page background.
            painter.rect_filled(rect, 0., Color32::from_black_alpha(204));
        }
        let max_w = self
            .previews
            .iter()
            .flatten()
            .map(|p| p.dimensions.0)
            .max()
            .unwrap_or(1) as f32;
        let max_h = self
            .previews
            .iter()
            .flatten()
            .map(|p| p.dimensions.1)
            .max()
            .unwrap_or(1) as f32;
        let fit = (rect.width() / max_w).min(rect.height() / max_h) * 0.86;
        self.fit_scale = fit;
        // A common pixel scale and pan keep the two sides spatially synchronized.
        let scale = fit * self.zoom;
        let split_x = rect.left() + rect.width() * self.split;
        for i in 0..2 {
            let clip = if i == 0 {
                Rect::from_min_max(rect.min, Pos2::new(split_x, rect.bottom()))
            } else {
                Rect::from_min_max(Pos2::new(split_x, rect.top()), rect.max)
            };
            if let Some(preview) = &self.previews[i] {
                // Like the web, each side is contained in the same box so a
                // resized output stays comparable with the original.
                let (w, h) = (preview.dimensions.0 as f32, preview.dimensions.1 as f32);
                // Like the web, each side is contained in the same box so a
                // resized output stays comparable with the original.
                let pixel = (max_w / w).min(max_h / h) * scale;
                let size = vec2(w, h) * pixel;
                let origin = rect.center() + self.pan - size / 2.;
                let p = painter.with_clip_rect(clip);
                for tile in &preview.tiles {
                    p.image(
                        tile.texture.id(),
                        Rect::from_min_size(origin + tile.offset * pixel, tile.size * pixel),
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.)),
                        Color32::WHITE,
                    );
                }
            }
        }
        // The two-up handle: a dark translucent bar and a black round grip
        // with the pink (left) and blue (right) arrows.
        painter.rect_filled(
            Rect::from_min_max(
                Pos2::new(split_x - SPLIT_BAR / 2., rect.top()),
                Pos2::new(split_x + SPLIT_BAR / 2., rect.bottom()),
            ),
            0.,
            Color32::from_black_alpha(150),
        );
        let grip = Pos2::new(split_x, rect.center().y);
        painter.circle_filled(grip, SPLIT_GRIP, theme::BLACK);
        for (dir, color) in [(-1., theme::PINK), (1., theme::BLUE)] {
            painter.add(Shape::convex_polygon(
                vec![
                    grip + vec2(19. * dir, 0.),
                    grip + vec2(6. * dir, -11.),
                    grip + vec2(6. * dir, 11.),
                ],
                color,
                Stroke::NONE,
            ));
        }
    }
    /// `Output/controls` — the floating button groups under the viewport.
    fn viewport_controls(
        &mut self,
        ui: &mut egui::Ui,
        rotation: &mut u16,
        allow_rotation: bool,
    ) -> bool {
        let mut rotated = false;
        // Anchor the bar a clear margin above the window edge, level with
        // the results bubbles; a narrow viewport wraps it onto two rows.
        let area = ui.max_rect();
        let total = theme::BUTTON_SIZE * 5. + theme::ZOOM_WIDTH + 6.;
        let height = if area.width() >= total + 12. {
            theme::BUTTON_SIZE
        } else {
            theme::BUTTON_SIZE * 2. + 6.
        };
        let row = Rect::from_min_max(
            Pos2::new(area.left(), area.bottom() - CONTROLS_MARGIN - height),
            Pos2::new(area.right(), area.bottom() - CONTROLS_MARGIN),
        );
        let mut bar = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(row)
                .id_salt("viewport-controls")
                .layout(Layout::top_down(Align::Center)),
        );
        bar.scope(|ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6., 6.);
                let zoom_group = theme::BUTTON_SIZE * 2. + theme::ZOOM_WIDTH;
                let view_group = theme::BUTTON_SIZE * 3.;
                let total = zoom_group + 6. + view_group;
                ui.add_space(((ui.available_width() - total) / 2.).max(0.));
                // Each group is allocated whole so it never wraps mid-way.
                ui.allocate_ui_with_layout(
                    vec2(zoom_group, theme::BUTTON_SIZE),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 0.;
                        if theme::group_button(ui, Some(Icon::Minus), None, true, false, false)
                            .clicked()
                        {
                            self.zoom = (self.zoom / 1.25).clamp(0.02, 64.);
                        }
                        let percent = (self.fit_scale * self.zoom * 100.).round() as i32;
                        let zoom = theme::group_button(
                            ui,
                            None,
                            Some(&tr!("{percent}%", percent = percent)),
                            false,
                            false,
                            false,
                        );
                        if zoom.clicked() {
                            self.fit();
                        }
                        zoom.on_hover_text(t("Click to fit the window"));
                        if theme::group_button(ui, Some(Icon::Plus), None, false, true, false)
                            .clicked()
                        {
                            self.zoom = (self.zoom * 1.25).clamp(0.02, 64.);
                        }
                    },
                );
                ui.allocate_ui_with_layout(
                    vec2(view_group, theme::BUTTON_SIZE),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 0.;
                        if ui
                            .add_enabled_ui(allow_rotation, |ui| {
                                theme::group_button(
                                    ui,
                                    Some(Icon::Rotate),
                                    None,
                                    true,
                                    false,
                                    false,
                                )
                                .on_hover_text(t("Rotate"))
                            })
                            .inner
                            .clicked()
                        {
                            *rotation = (*rotation + 90) % 360;
                            rotated = true;
                        }
                        let icon = if self.aliasing {
                            Icon::AliasingActive
                        } else {
                            Icon::Aliasing
                        };
                        if theme::group_button(ui, Some(icon), None, false, false, self.aliasing)
                            .on_hover_text(t("Preview smoothing"))
                            .clicked()
                        {
                            self.aliasing = !self.aliasing;
                            let ctx = ui.ctx().clone();
                            for (i, preview) in self.previews.iter_mut().enumerate() {
                                if let Some(preview) = preview {
                                    preview.retile(&ctx, i, self.aliasing);
                                }
                            }
                        }
                        let icon = if self.alt_background {
                            Icon::BackgroundActive
                        } else {
                            Icon::Background
                        };
                        if theme::group_button(
                            ui,
                            Some(icon),
                            None,
                            false,
                            true,
                            self.alt_background,
                        )
                        .on_hover_text(t("Light / dark background"))
                        .clicked()
                        {
                            self.alt_background = !self.alt_background;
                        }
                    },
                );
            });
        });
        rotated
    }

    // -------------------------------------------------------------- panels

    fn side_panel(
        &self,
        ui: &mut egui::Ui,
        index: usize,
        settings: &mut Settings,
        svg: bool,
        source_name: &str,
        actions: &mut Vec<Action>,
    ) {
        let theme = Theme::of(index);
        let radius = theme.scroller_radius();
        let full = ui.max_rect();
        // Input size after rotation, for the resize presets and fields.
        let source = self
            .selected
            .and_then(|i| self.entries[i].dimensions)
            .map(|(w, h)| {
                if settings.rotation % 180 == 90 {
                    (h, w)
                } else {
                    (w, h)
                }
            });
        // `.options` is bottom-aligned and only as tall as its content, with
        // the results bubble sitting underneath it.
        const RESULTS_HEIGHT: f32 = 88.;
        const GAP: f32 = 6.;
        let room = (full.height() - RESULTS_HEIGHT - GAP).max(0.);
        let height_id = Id::new(("options-height", index));
        let measured = ui.data(|d| d.get_temp::<f32>(height_id)).unwrap_or(room);
        let height = measured.clamp(0., room);
        let scroller = Rect::from_min_max(
            Pos2::new(full.left(), full.bottom() - RESULTS_HEIGHT - GAP - height),
            Pos2::new(full.right(), full.bottom() - RESULTS_HEIGHT - GAP),
        );
        let results = Rect::from_min_max(
            Pos2::new(full.left(), full.bottom() - RESULTS_HEIGHT),
            full.max,
        );
        ui.painter().rect_filled(scroller, radius, theme::OFF_BLACK);

        let mut options = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(scroller)
                .id_salt(("options-ui", index))
                .layout(Layout::top_down(Align::Min)),
        );
        options.visuals_mut().selection.bg_fill = theme.main;
        options.spacing_mut().item_spacing.y = 0.;
        let mut content_height = measured;
        egui::ScrollArea::vertical()
            .id_salt(("options", index))
            .auto_shrink([false, false])
            .show(&mut options, |ui| {
                let used = ui.scope(|ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 0.;
                    let original = settings.sides[index].format.is_none();
                    if svg && settings.keep_original_format && index == settings.export_side {
                        theme::options_title(ui, "SVG", theme, false, radius, |_| {});
                        theme::section(ui, |ui| {
                            ui.label(t("Original-format compression is unavailable for this file. Choose JPEG, PNG, WebP or AVIF."));
                            theme::select(ui, "svg-convert", t("Keep original format"), false, |ui| {
                                for format in Format::ALL {
                                    if ui.selectable_label(false, controls::format_label(Some(format))).clicked() {
                                        settings.keep_original_format = false;
                                        settings.sides[index].format = Some(format);
                                    }
                                }
                            });
                        });
                    } else if original {
                        // The web hides the edit block for the untouched image.
                        controls::compress(
                            ui,
                            &mut settings.sides[index],
                            theme,
                            source_name,
                            radius,
                        );
                    } else {
                        controls::edit(
                            ui,
                            &mut settings.sides[index],
                            svg,
                            theme,
                            radius,
                            source,
                            |ui| {
                                let color = theme.header_text;
                                if theme::title_icon_button(ui, Icon::Import, color, true)
                                    .on_hover_text(t("Import settings"))
                                    .clicked()
                                {
                                    actions.push(Action::LoadSide(index));
                                }
                                if theme::title_icon_button(ui, Icon::Save, color, true)
                                    .on_hover_text(t("Save settings"))
                                    .clicked()
                                {
                                    actions.push(Action::SaveSide(index));
                                }
                                if theme::title_icon_button(ui, Icon::Swap, color, true)
                                    .on_hover_text(t("Copy to the other side"))
                                    .clicked()
                                {
                                    actions.push(Action::CopySide(index));
                                }
                            },
                        );
                        controls::compress(
                            ui,
                            &mut settings.sides[index],
                            theme,
                            source_name,
                            CornerRadius::ZERO,
                        );
                    }
                });
                content_height = used.response.rect.height();
            });
        ui.data_mut(|d| d.insert_temp(height_id, content_height));

        let mut bubble = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(results)
                .id_salt(("results-ui", index))
                .layout(Layout::top_down(Align::Min)),
        );
        bubble.visuals_mut().selection.bg_fill = theme.main;
        self.results(&mut bubble, index, theme, settings, actions);
    }
    /// `Compress/Results` — the size bubble with its percentage flag, next to
    /// the download blob. Geometry follows `Results/style.css`.
    fn results(
        &self,
        ui: &mut egui::Ui,
        index: usize,
        theme: Theme,
        settings: &Settings,
        actions: &mut Vec<Action>,
    ) {
        const REM: f32 = theme::REM;
        // `.download`: 63px plus 30px of overflow for the blobs.
        const BLOB: f32 = 93.;
        const FLAG_HEIGHT: f32 = theme::BIG_NUMBER + 1.4 * REM;
        const ARROW: f32 = 16.;
        const SPEECH: f32 = 2.1 * REM;
        const GAP: f32 = 0.9 * REM;

        let original = settings.sides[index].format.is_none();
        // Like `Results`, only react once a computation lasts a moment.
        let loading = !original
            && self.preview_pending
            && self.pending_since.elapsed() > Duration::from_millis(150);
        let fade = if loading { 0.45 } else { 1.0 };
        let out_bytes = self.previews[index].as_ref().map(|p| p.bytes);
        let source_bytes = self.selected.and_then(|i| self.entries[i].bytes);
        let (rect, _) = theme::block(ui, 88., Sense::hover());
        let painter = ui.painter().clone();
        let cy = rect.center().y;

        // Contents, measured first because the bubble is only as wide as them.
        let text = |t: &str, font: FontId, color: Color32| {
            painter.layout_no_wrap(t.to_owned(), font, color)
        };
        let (value, unit) = out_bytes
            .map(theme::pretty_bytes)
            .unwrap_or_else(|| ("…".into(), ""));
        let unit_color = if original {
            Color32::from_white_alpha(194)
        } else {
            theme.main
        };
        let value_g = text(
            &value,
            FontId::proportional(theme::BODY),
            theme::WHITE.gamma_multiply(fade),
        );
        let unit_g = text(
            unit,
            FontId::proportional(theme::BODY),
            unit_color.gamma_multiply(fade),
        );
        let size_w = value_g.size().x
            + if unit.is_empty() {
                0.
            } else {
                4. + unit_g.size().x
            };

        let percent = match (out_bytes, source_bytes) {
            (Some(out), Some(src)) if src > 0 => {
                let ratio = out as f64 / src as f64;
                let absolute = (ratio * 100.).round() as i64;
                Some((
                    ratio,
                    if ratio > 1. {
                        absolute - 100
                    } else {
                        100 - absolute
                    },
                ))
            }
            _ => None,
        };
        // `.size-direction` only shows when the size actually changed.
        let direction = percent.and_then(|(ratio, _)| (ratio != 1.).then_some(ratio < 1.));
        let fg = theme::WHITE.gamma_multiply(fade);
        let number_g = text(
            &percent.map_or(0, |(_, p)| p).to_string(),
            theme::numbers_font(theme::BIG_NUMBER),
            fg,
        );
        let percent_g = text(
            "%",
            FontId::proportional(theme::BODY),
            fg.gamma_multiply(0.76),
        );
        let direction_w = if direction.is_some() { 1.3 * REM } else { 0. };
        // `.percent-output` padding: 0.6rem on the arrow side, 1.1rem outside.
        let data_w = 0.6 * REM
            + direction_w
            + number_g.size().x
            + 0.2 * REM
            + percent_g.size().x
            + 1.1 * REM;
        let percent_w = ARROW + data_w;
        let box_w = SPEECH + size_w + GAP + percent_w + 1.;
        let box_h = FLAG_HEIGHT + 2.;

        // The blob sits on the window edge; the bubble overlaps it by 10px.
        let blob_rect = if theme.flip {
            Rect::from_center_size(Pos2::new(rect.right() - BLOB / 2., cy), Vec2::splat(BLOB))
        } else {
            Rect::from_center_size(Pos2::new(rect.left() + BLOB / 2., cy), Vec2::splat(BLOB))
        };
        let bubble = if theme.flip {
            let right = blob_rect.left() + 10.;
            Rect::from_min_max(
                Pos2::new(right - box_w, cy - box_h / 2.),
                Pos2::new(right, cy + box_h / 2.),
            )
        } else {
            let left = blob_rect.right() - 10.;
            Rect::from_min_max(
                Pos2::new(left, cy - box_h / 2.),
                Pos2::new(left + box_w, cy + box_h / 2.),
            )
        };
        // The tail lives in the first 11.4px of the speech padding.
        let body = if theme.flip {
            Rect::from_min_max(
                bubble.min,
                Pos2::new(bubble.right() - 11.4, bubble.bottom()),
            )
        } else {
            Rect::from_min_max(Pos2::new(bubble.left() + 11.4, bubble.top()), bubble.max)
        };
        theme::bubble_background(&painter, body, theme.flip);

        // Size read-out.
        let size_x = if theme.flip {
            bubble.left() + 1. + percent_w + GAP
        } else {
            bubble.left() + SPEECH
        };
        painter.galley(
            Pos2::new(size_x, cy - value_g.size().y / 2.),
            value_g.clone(),
            theme::WHITE,
        );
        if !unit.is_empty() {
            painter.galley(
                Pos2::new(size_x + value_g.size().x + 4., cy - unit_g.size().y / 2.),
                unit_g,
                theme::WHITE,
            );
        }

        // Percentage flag: the arrow points at the size, the data box beside it.
        let flag_top = cy - FLAG_HEIGHT / 2.;
        let flag_x = if theme.flip {
            bubble.left() + 1.
        } else {
            bubble.right() - 1. - percent_w
        };
        let (data, tip, base, radius) = if theme.flip {
            (
                Rect::from_min_size(Pos2::new(flag_x, flag_top), vec2(data_w, FLAG_HEIGHT)),
                flag_x + percent_w,
                flag_x + data_w,
                CornerRadius {
                    nw: 4,
                    sw: 4,
                    ne: 0,
                    se: 0,
                },
            )
        } else {
            (
                Rect::from_min_size(
                    Pos2::new(flag_x + ARROW, flag_top),
                    vec2(data_w, FLAG_HEIGHT),
                ),
                flag_x,
                flag_x + ARROW,
                CornerRadius {
                    nw: 0,
                    sw: 0,
                    ne: 4,
                    se: 4,
                },
            )
        };
        if !original {
            let fill = theme.main.gamma_multiply(fade);
            let arrow = |dx: f32, color: Color32| {
                painter.add(Shape::convex_polygon(
                    vec![
                        Pos2::new(tip + dx, cy),
                        Pos2::new(base + dx, flag_top),
                        Pos2::new(base + dx, flag_top + FLAG_HEIGHT),
                    ],
                    color,
                    Stroke::NONE,
                ));
            };
            // `filter: drop-shadow(∓1px 0 0 rgba(0, 0, 0, 0.67))`.
            arrow(
                if theme.flip { 1. } else { -1. },
                Color32::from_black_alpha(171),
            );
            arrow(0., fill);
            painter.rect_filled(data, radius, fill);
        }
        let shadow = Color32::from_black_alpha(77);
        let mut x = data.left() + if theme.flip { 1.1 * REM } else { 0.6 * REM };
        if let Some(smaller) = direction {
            theme::size_direction(
                &painter,
                Pos2::new(x + 0.55 * REM, cy + 3.),
                smaller,
                fg.gamma_multiply(0.76),
            );
            x += direction_w;
        }
        let number_pos = Pos2::new(x, cy - number_g.size().y / 2.);
        painter.galley(
            number_pos + vec2(0., 2.),
            text(
                &percent.map_or(0, |(_, p)| p).to_string(),
                theme::numbers_font(theme::BIG_NUMBER),
                shadow,
            ),
            shadow,
        );
        painter.galley(number_pos, number_g.clone(), fg);
        painter.galley(
            Pos2::new(x + number_g.size().x + 0.2 * REM, number_pos.y + 4.),
            percent_g,
            fg,
        );

        // The download blob doubles as the "export this side" control.
        let response = ui.interact(
            blob_rect.shrink(14.),
            ui.id().with(("download", index)),
            Sense::click(),
        );
        let exporting = settings.export_side == index;
        let color = if original { theme::BLACK } else { theme.hot };
        let grow = if response.hovered() { 1.06 } else { 1. };
        theme::draw_icon(
            &painter,
            Rect::from_center_size(blob_rect.center(), blob_rect.size() * grow),
            Icon::DownloadBlobs,
            color.gamma_multiply(if exporting || original { 1. } else { 0.6 }),
        );
        if loading {
            // `.download-disable`: the icon gives way to the spinner.
            theme::spinner(ui, blob_rect.center() + vec2(1., 0.), 13., theme::WHITE);
        } else {
            theme::draw_icon(
                &painter,
                Rect::from_center_size(blob_rect.center() + vec2(2., 2.), Vec2::splat(27.)),
                Icon::Download,
                theme::WHITE.gamma_multiply(if exporting || original { 1. } else { 0.8 }),
            );
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let response = if original {
            response.on_hover_text(t("The original image cannot be exported"))
        } else if exporting {
            response.on_hover_text(t("Export this side to the output folder"))
        } else {
            response.on_hover_text(t("Pick this side for export, then export"))
        };
        if response.clicked() && !original {
            actions.push(Action::Export(index));
        }
        if let Some(error) = &self.preview_errors[index] {
            theme::truncated_text(
                &painter,
                Pos2::new(rect.left() + 8., rect.top()),
                error,
                FontId::proportional(theme::SMALL),
                theme::HOT_PINK,
                rect.width() - 16.,
                1,
            );
        }
    }

    // ------------------------------------------------- image list (desktop)

    /// The desktop-only image list, output folder and batch controls. It
    /// overlays the left options panel so the editor keeps the web layout.
    #[allow(dead_code)]
    fn files_drawer(&mut self, ui: &mut egui::Ui) {
        if !self.drawer {
            return;
        }
        let ctx = &ui.ctx().clone();
        let width = DRAWER_WIDTH;
        let height = ui.available_height();
        let mut select = None;
        let mut remove = None;
        let mut inspect = Vec::new();
        let mut clear = false;
        egui::Panel::left("files-drawer")
            .exact_size(width)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                egui::Frame::NONE
                    .fill(theme::OFF_BLACK)
                    .corner_radius(CornerRadius {
                        nw: 0,
                        sw: 0,
                        ne: theme::RADIUS,
                        se: theme::RADIUS,
                    })
                    .show(ui, |ui| {
                        ui.set_min_size(vec2(width, height));
                        ui.set_max_size(vec2(width, height));
                        ui.spacing_mut().item_spacing.y = 0.;
                        let full = ui.max_rect();
                        // Room for the floating blob button in the corner.
                        ui.add_space(78.);
                        // Header, in the black "original image" title style.
                        theme::options_title(
                            ui,
                            &tr!("Images · {}", self.entries.len()),
                            Theme::LEFT,
                            true,
                            CornerRadius {
                                nw: 0,
                                sw: 0,
                                ne: theme::RADIUS,
                                se: 0,
                            },
                            |ui| {
                                if theme::title_icon_button(
                                    ui,
                                    Icon::Trash,
                                    theme::WHITE,
                                    !self.batch && !self.entries.is_empty(),
                                )
                                .on_hover_text(t("Clear the list"))
                                .clicked()
                                    && !self.batch
                                {
                                    clear = true;
                                }
                                if theme::title_icon_button(ui, Icon::Folder, theme::WHITE, true)
                                    .on_hover_text(t("Add a folder"))
                                    .clicked()
                                {
                                    self.dialog(1, ctx);
                                }
                                if theme::title_icon_button(ui, Icon::AddImage, theme::WHITE, true)
                                    .on_hover_text(t("Add images"))
                                    .clicked()
                                {
                                    self.dialog(0, ctx);
                                }
                            },
                        );
                        theme::row_toggle(ui, t("Include subfolders"), |ui| {
                            theme::checkbox(ui, &mut self.recursive, Theme::LEFT);
                        });
                        theme::row_toggle(ui, t("Language"), |ui| {
                            ui.allocate_ui(vec2(150., 26.), |ui| self.language_picker(ui));
                        });
                        theme::rule(ui);
                        // Which settings the panels on the right are editing.
                        theme::one_cell(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.;
                                let half = (ui.available_width() - 6.) / 2.;
                                let kind = |active: bool| {
                                    if active {
                                        theme::ButtonKind::Accent(theme::PINK)
                                    } else {
                                        theme::ButtonKind::Plain
                                    }
                                };
                                ui.scope(|ui| {
                                    ui.set_width(half);
                                    if theme::button(ui, t("Common"), kind(!self.individual), true)
                                        .on_hover_text(t("Settings apply to every image"))
                                        .clicked()
                                    {
                                        self.individual = false;
                                    }
                                });
                                ui.scope(|ui| {
                                    ui.set_width(half);
                                    ui.add_enabled_ui(self.selected.is_some(), |ui| {
                                        if theme::button(
                                            ui,
                                            t("This image"),
                                            kind(self.individual),
                                            true,
                                        )
                                        .on_hover_text(t("Exceptions for the selected image only"))
                                        .clicked()
                                        {
                                            self.individual = true;
                                        }
                                    });
                                });
                            });
                        });
                        if self.individual {
                            theme::one_cell(ui, |ui| {
                                if theme::button(
                                    ui,
                                    t("Back to common settings"),
                                    theme::ButtonKind::Plain,
                                    true,
                                )
                                .clicked()
                                    && let Some(i) = self.selected
                                {
                                    self.entries[i].overrides = Overrides::default();
                                    self.individual = false;
                                    self.changed();
                                }
                            });
                        }
                        theme::rule(ui);

                        let footer_height = if self.batch { 178. } else { 152. };
                        let top = ui.cursor().top();
                        let list_rect = Rect::from_min_max(
                            Pos2::new(full.left(), top),
                            Pos2::new(full.right(), full.bottom() - footer_height),
                        );
                        let footer_rect = Rect::from_min_max(
                            Pos2::new(full.left(), full.bottom() - footer_height),
                            full.max,
                        );
                        let mut list = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(list_rect)
                                .id_salt("files-list")
                                .layout(Layout::top_down(Align::Min)),
                        );
                        let selected = self.selected;
                        let batch = self.batch;
                        egui::ScrollArea::vertical()
                            .id_salt("files-scroll")
                            .auto_shrink([false, false])
                            .show_rows(&mut list, 68., self.entries.len(), |ui, rows| {
                                for i in rows {
                                    let e = &self.entries[i];
                                    let (rect, response) = theme::block(ui, 68., Sense::click());
                                    let response =
                                        response.on_hover_text(e.path.display().to_string());
                                    let active = selected == Some(i);
                                    if active {
                                        ui.painter().rect_filled(
                                            rect,
                                            0.,
                                            Color32::from_white_alpha(18),
                                        );
                                        ui.painter().rect_filled(
                                            Rect::from_min_size(
                                                rect.left_top(),
                                                vec2(3., rect.height()),
                                            ),
                                            0.,
                                            theme::PINK,
                                        );
                                    } else if response.hovered() {
                                        ui.painter().rect_filled(
                                            rect,
                                            0.,
                                            Color32::from_white_alpha(10),
                                        );
                                    }
                                    let thumb = Rect::from_min_size(
                                        Pos2::new(rect.left() + 12., rect.top() + 13.),
                                        Vec2::splat(42.),
                                    );
                                    ui.painter().rect_filled(thumb, 3., theme::BLACK);
                                    if let Some(texture) = &e.thumbnail {
                                        ui.painter().image(
                                            texture.id(),
                                            thumb,
                                            Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.)),
                                            Color32::WHITE,
                                        );
                                    }
                                    let name =
                                        e.path.file_name().unwrap_or_default().to_string_lossy();
                                    let text_left = thumb.right() + 10.;
                                    let max_w = rect.right() - text_left - 34.;
                                    theme::truncated_text(
                                        ui.painter(),
                                        Pos2::new(text_left, rect.top() + 8.),
                                        &name,
                                        FontId::proportional(theme::BODY),
                                        theme::WHITE,
                                        max_w,
                                        2,
                                    );
                                    let mut status = e.status.text();
                                    if !e.overrides.0.is_empty() {
                                        status.push_str(t(" · individual settings"));
                                    }
                                    theme::truncated_text(
                                        ui.painter(),
                                        Pos2::new(text_left, rect.bottom() - 21.),
                                        &status,
                                        FontId::proportional(theme::SMALL),
                                        theme::LESS_LIGHT_GRAY,
                                        max_w,
                                        1,
                                    );
                                    if e.warning.is_some() {
                                        theme::draw_icon(
                                            ui.painter(),
                                            Rect::from_center_size(
                                                Pos2::new(rect.right() - 40., rect.top() + 17.),
                                                Vec2::splat(14.),
                                            ),
                                            Icon::Warning,
                                            Color32::from_rgb(255, 200, 80),
                                        );
                                    }
                                    let close = Rect::from_center_size(
                                        Pos2::new(rect.right() - 18., rect.center().y),
                                        Vec2::splat(20.),
                                    );
                                    let close_response = ui.interact(
                                        close,
                                        ui.id().with(("remove", e.id)),
                                        Sense::click(),
                                    );
                                    if !batch {
                                        theme::draw_icon(
                                            ui.painter(),
                                            close.shrink(3.),
                                            Icon::Remove,
                                            if close_response.hovered() {
                                                theme::HOT_PINK
                                            } else {
                                                theme::LESS_LIGHT_GRAY
                                            },
                                        );
                                        if close_response.clicked() {
                                            remove = Some(i);
                                        }
                                    }
                                    if response.clicked() && !close_response.clicked() {
                                        select = Some(i);
                                    }
                                    if !e.inspected && !batch {
                                        inspect.push((e.id, e.path.clone()));
                                    }
                                }
                            });
                        if self.entries.is_empty() {
                            ui.painter().text(
                                list_rect.center(),
                                Align2::CENTER_CENTER,
                                t("Drop images here"),
                                FontId::proportional(theme::BODY),
                                theme::LESS_LIGHT_GRAY,
                            );
                        }

                        let mut footer = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(footer_rect)
                                .id_salt("files-footer")
                                .layout(Layout::top_down(Align::Min)),
                        );
                        footer.painter().rect_filled(
                            footer_rect,
                            CornerRadius {
                                nw: 0,
                                ne: 0,
                                sw: 0,
                                se: theme::RADIUS,
                            },
                            theme::DARK_GRAY,
                        );
                        self.drawer_footer(&mut footer);
                    });
            });
        for (id, path) in inspect {
            if let Some(e) = self.entries.iter_mut().find(|e| e.id == id) {
                e.inspected = true;
            }
            self.command(Command::Inspect { id, path });
        }
        if clear {
            self.entries.clear();
            self.selected = None;
            self.previews = [None, None];
            self.thumbnail_lru.clear();
            self.changed();
        }
        if let Some(i) = remove {
            self.entries.remove(i);
            self.selected = None;
            if !self.entries.is_empty() {
                self.select(i.min(self.entries.len() - 1));
            } else {
                self.previews = [None, None];
                self.changed();
            }
        } else if let Some(i) = select {
            self.select(i);
        }
    }
    fn drawer_footer(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        theme::one_cell(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.;
            if theme::button(ui, t("Output folder…"), theme::ButtonKind::Plain, true).clicked() {
                self.dialog(2, &ctx);
            }
            let path = self
                .output
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| t("No folder selected").into());
            ui.add(
                egui::Label::new(
                    egui::RichText::new(path)
                        .size(theme::SMALL)
                        .color(theme::LESS_LIGHT_GRAY),
                )
                .truncate(),
            );
            if self.batch {
                let (rect, _) = theme::block(ui, 8., Sense::hover());
                let track = Rect::from_min_size(
                    Pos2::new(rect.left(), rect.center().y - 3.),
                    vec2(rect.width(), 6.),
                );
                ui.painter()
                    .rect_filled(track, CornerRadius::same(3), theme::BLACK);
                let ratio = self.done as f32 / self.total.max(1) as f32;
                ui.painter().rect_filled(
                    Rect::from_min_size(track.min, vec2(track.width() * ratio, 6.)),
                    CornerRadius::same(3),
                    theme::PINK,
                );
                ui.label(
                    egui::RichText::new(tr!(
                        "{} / {} files · settings frozen at start",
                        self.done,
                        self.total
                    ))
                    .size(theme::SMALL),
                );
                if theme::button(ui, t("Cancel batch"), theme::ButtonKind::Plain, true).clicked() {
                    self.cancel.store(true, Ordering::Relaxed);
                    self.set_message(t("Cancelling; waiting for the current codec…"));
                }
            } else {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.;
                    let half = (ui.available_width() - 6.) / 2.;
                    ui.scope(|ui| {
                        ui.set_width(half);
                        ui.add_enabled_ui(self.selected.is_some(), |ui| {
                            if theme::button(ui, t("Export"), theme::ButtonKind::Plain, true)
                                .on_hover_text(t("Writes the selected image to the output folder"))
                                .clicked()
                            {
                                self.start(false);
                            }
                        });
                    });
                    ui.scope(|ui| {
                        ui.set_width(half);
                        ui.add_enabled_ui(!self.entries.is_empty(), |ui| {
                            if theme::button(
                                ui,
                                t("Convert batch"),
                                theme::ButtonKind::Accent(theme::HOT_PINK),
                                true,
                            )
                            .clicked()
                            {
                                self.start(true);
                            }
                        });
                    });
                });
            }
        });
    }

    /// `shared/custom-els/snack-bar` — transient status, bottom-left.
    fn snackbar(&self, ctx: &egui::Context, screen: Rect) {
        let warning = self.selected.and_then(|i| self.entries[i].warning.clone());
        let message = if self.message_at.elapsed() < Duration::from_secs(8) {
            self.message.as_str()
        } else {
            ""
        };
        if message.is_empty() && warning.is_none() {
            return;
        }
        let left = screen.left() + theme::OPTIONS_WIDTH + 12.;
        egui::Area::new(Id::new("snackbar"))
            .order(egui::Order::Foreground)
            .fixed_pos(Pos2::new(left, screen.bottom() - 64.))
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(theme::CONTROL_BG)
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(egui::Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.set_max_width(420.);
                        ui.spacing_mut().item_spacing.y = 3.;
                        if !message.is_empty() {
                            ui.label(egui::RichText::new(message).size(theme::BODY));
                        }
                        if let Some(warning) = warning {
                            ui.label(
                                egui::RichText::new(warning)
                                    .size(theme::SMALL)
                                    .color(Color32::from_rgb(255, 200, 80)),
                            );
                        }
                    });
            });
    }
    /// The language dropdown, listing the languages this system can display.
    fn language_picker(&mut self, ui: &mut egui::Ui) {
        let current = squoosh_i18n::lang();
        let (mut open, mut chosen) = (false, None);
        let fonts = &mut self.fonts;
        theme::select(ui, "language", current.name(), false, |ui| {
            open = true;
            for &lang in Lang::ALL {
                if fonts.available(lang)
                    && ui
                        .selectable_label(lang == current, lang.name())
                        .on_hover_text(lang.english_name())
                        .clicked()
                {
                    chosen = Some(lang);
                }
            }
        });
        let ctx = ui.ctx().clone();
        if open && !self.all_fonts {
            // Every name in the list needs its own script.
            self.all_fonts = true;
            self.fonts.install(&ctx, current, true);
        }
        if let Some(lang) = chosen.filter(|&l| l != current) {
            squoosh_i18n::set_lang(lang);
            save_language(lang);
            self.fonts.install(&ctx, lang, self.all_fonts);
        }
    }
    /// Reserve a navigation row so the image and panels cannot cover Back.
    fn preview_navigation(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("preview-navigation")
            .exact_size(58.)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::OFF_BLACK)
                    .inner_margin(egui::Margin::symmetric(14, 8)),
            )
            .show(ui, |ui| {
                let back = ui.add(
                    egui::Button::new(
                        egui::RichText::new(format!("←  {}", t("Back to batch")))
                            .color(theme::WHITE),
                    )
                    .fill(theme::HOT_PINK)
                    .corner_radius(10)
                    .min_size(vec2(160., 42.)),
                );
                if back.clicked() {
                    self.preview_open = false;
                }
            });
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.preview_open = false;
        }
    }

    // --------------------------------------------------------------- pages

    /// The landing page, echoing the web intro: a blob over the light page.
    #[allow(dead_code)]
    fn intro(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let rect = ui.max_rect();
        let checker = self.checker_texture(&ctx);
        ui.painter().image(
            checker.id(),
            rect,
            Rect::from_min_size(Pos2::ZERO, rect.size() / 20.),
            Color32::WHITE,
        );
        let blob_size = (rect.width() * 0.36).clamp(300., 460.);
        let center = Pos2::new(rect.center().x, rect.center().y + 30.);
        let time = ui.input(|i| i.time) as f32;
        theme::blob_animated(
            ui.painter(),
            Rect::from_center_size(center, Vec2::splat(blob_size)),
            theme::HOT_PINK.gamma_multiply(0.42),
            time,
        );
        // ~30 fps is plenty for the slow morph and keeps the idle cost low.
        ctx.request_repaint_after(Duration::from_millis(33));
        // `.logo`: the web wordmark, 189px wide.
        theme::draw_icon(
            ui.painter(),
            Rect::from_center_size(
                Pos2::new(rect.center().x, center.y - blob_size / 2. - 110.),
                vec2(189., 90.),
            ),
            Icon::Logo,
            Color32::WHITE,
        );
        ui.painter().text(
            Pos2::new(rect.center().x, center.y - blob_size / 2. - 56.),
            Align2::CENTER_CENTER,
            t("Local image compression · offline"),
            FontId::proportional(theme::BODY),
            theme::DIM_TEXT,
        );
        theme::draw_icon(
            ui.painter(),
            Rect::from_center_size(center - vec2(0., 62.), Vec2::splat(64.)),
            Icon::AddImage,
            theme::WHITE,
        );
        theme::strong_text(
            ui.painter(),
            center - vec2(0., 14.),
            Align2::CENTER_CENTER,
            t("Drop your images here"),
            FontId::proportional(theme::BODY * 1.25),
            theme::WHITE,
        );
        let labels = [t("Select images"), t("Select a folder")];
        let buttons_width: f32 = labels
            .iter()
            .map(|t| {
                ui.painter()
                    .layout_no_wrap((*t).into(), FontId::proportional(theme::BODY), theme::WHITE)
                    .size()
                    .x
                    + 36.
            })
            .sum::<f32>()
            + 10.;
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_center_size(
                    center + vec2(0., 52.),
                    vec2(buttons_width.max(260.), 90.),
                ))
                .id_salt("intro-actions")
                .layout(Layout::top_down(Align::Center)),
        );
        child.spacing_mut().item_spacing.y = 12.;
        child.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.;
            for (kind, label) in labels.into_iter().enumerate() {
                if theme::pill_button(ui, label, theme::WHITE, theme::HOT_PINK).clicked() {
                    self.dialog(kind as u8, &ctx);
                }
            }
        });
        child.horizontal(|ui| {
            let label_width = 150.;
            ui.add_space(((ui.available_width() - label_width - 25.) / 2.).max(0.));
            let intro_theme = Theme {
                main: theme::HOT_PINK,
                ..Theme::LEFT
            };
            theme::checkbox(ui, &mut self.recursive, intro_theme);
            ui.label(
                egui::RichText::new(t("Include subfolders"))
                    .size(theme::BODY)
                    .color(theme::WHITE),
            );
        });
        egui::Area::new(Id::new("intro-language"))
            .order(egui::Order::Foreground)
            .anchor(Align2::RIGHT_TOP, vec2(-16., 16.))
            .show(&ctx, |ui| {
                ui.set_width(190.);
                self.language_picker(ui);
            });
        if !self.message.is_empty() {
            ui.painter().text(
                Pos2::new(rect.center().x, rect.bottom() - 24.),
                Align2::CENTER_CENTER,
                &self.message,
                FontId::proportional(theme::BODY),
                theme::DIM_TEXT,
            );
        }
    }

    fn editor(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.preview_navigation(ui);
        let screen = ui.available_rect_before_wrap();
        // Registered before the panels so they take pointer priority.
        let response = ui.interact(screen, Id::new("viewport"), Sense::click_and_drag());
        self.viewport_input(ui, screen, &response);
        self.paint_viewport(ui, screen);

        let mut settings = if self.individual {
            self.resolved()
        } else {
            self.common.clone()
        };
        let before = settings.clone();
        let mut actions = Vec::new();
        let svg = self.selected.is_some_and(|i| {
            self.entries[i]
                .path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("svg"))
        });
        let source_name = self
            .selected
            .map(|i| {
                self.entries[i]
                    .path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string()
            })
            .unwrap_or_default();

        egui::Panel::left("options-1")
            .exact_size(theme::OPTIONS_WIDTH)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                self.side_panel(ui, 0, &mut settings, svg, &source_name, &mut actions);
            });
        egui::Panel::right("options-2")
            .exact_size(theme::OPTIONS_WIDTH)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                self.side_panel(ui, 1, &mut settings, svg, &source_name, &mut actions);
            });
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                let allow_rotation = !(svg && settings.keep_original_format);
                self.viewport_controls(ui, &mut settings.rotation, allow_rotation);
            });

        let mut export = false;
        for action in actions {
            match action {
                Action::Export(index) => {
                    settings.export_side = index;
                    export = true;
                }
                Action::CopySide(index) => {
                    let side = settings.sides[index].clone();
                    settings.sides[1 - index] = side;
                }
                Action::SaveSide(index) => self.dialog(3 + index as u8, &ctx),
                Action::LoadSide(index) => self.dialog(5 + index as u8, &ctx),
            }
        }
        if before
            .sides
            .iter()
            .zip(&settings.sides)
            .any(|(a, b)| a.format != b.format)
        {
            settings.keep_original_format = false;
        }
        self.apply(before, settings);
        if export {
            self.start(false);
        }
        self.snackbar(&ctx, screen);
    }
}
impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let style = if self.preview_open {
            self.editor_style.clone()
        } else {
            self.batch_style.clone()
        };
        ctx.set_style_of(ctx.theme(), style.clone());
        ui.set_style(style);
        self.events(&ctx);
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() {
            self.command(Command::Import {
                paths: dropped,
                recursive: self.recursive,
            });
        }
        if self.preview_open && !self.entries.is_empty() {
            self.editor(ui);
        } else {
            self.preview_open = false;
            self.batch_page(ui);
        }
        // The dashed drop outline of `.drop-valid`.
        if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            let rect = ui.max_rect().shrink(10.);
            ui.painter().extend(Shape::dashed_line(
                &[
                    rect.left_top(),
                    rect.right_top(),
                    rect.right_bottom(),
                    rect.left_bottom(),
                    rect.left_top(),
                ],
                Stroke::new(2., theme::PINK),
                8.,
                6.,
            ));
        }
        #[cfg(feature = "screenshot")]
        self.capture(&ctx);
    }
}
impl Drop for App {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
fn main() -> eframe::Result<()> {
    // winit has no file drag-and-drop on native Wayland, only on X11, so
    // prefer XWayland when it is available. `SQUOOSH_WAYLAND=1` opts out.
    if std::env::var_os("DISPLAY").is_some()
        && std::env::var_os("WAYLAND_DISPLAY").is_some()
        && std::env::var_os("SQUOOSH_WAYLAND").is_none()
    {
        // SAFETY: nothing else runs yet, so no thread reads the environment.
        unsafe { std::env::remove_var("WAYLAND_DISPLAY") };
    }
    squoosh_i18n::set_lang(initial_language());
    let paths: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    if paths.iter().any(|p| p == std::path::Path::new("--version")) {
        println!("Squoosh Desktop {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).ok();
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1120., 850.])
        .with_min_inner_size([1050., 720.])
        .with_app_id("squoosh-desktop");
    if let Some(icon) = icon {
        viewport = viewport.with_icon(icon);
    }
    #[allow(unused_mut)]
    let mut native = eframe::NativeOptions {
        viewport,
        #[cfg(windows)]
        renderer: eframe::Renderer::Wgpu,
        #[cfg(not(windows))]
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    // Some Windows drivers abort inside primary-backend enumeration rather
    // than returning an error. GL avoids that startup failure; explicit
    // WGPU_BACKEND choices still enable DX12/WARP or Vulkan when needed.
    #[cfg(windows)]
    if std::env::var_os("WGPU_BACKEND").is_none()
        && let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut native.wgpu_options.wgpu_setup
    {
        setup.instance_descriptor.backends = eframe::wgpu::Backends::GL;
    }
    eframe::run_native(
        "Squoosh Desktop",
        native,
        Box::new(move |cc| Ok(Box::new(App::new(cc, paths)))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app_with_selection() -> App {
        let mut app = App::with_context(egui::Context::default(), vec![]);
        app.entries.push(Entry {
            id: 1,
            path: "photo.jpg".into(),
            relative_path: "album/photo.jpg".into(),
            overrides: Overrides::default(),
            status: Status::Ready,
            output: None,
            bytes: Some(1000),
            dimensions: Some((1200, 800)),
            warning: None,
            thumbnail: None,
            inspected: true,
        });
        app.select(0);
        app
    }

    #[test]
    fn batch_and_preview_share_settings_in_both_directions() {
        let mut app = app_with_selection();
        let before = app.common.clone();
        let mut changed = before.clone();
        changed.sides[1]
            .options
            .get_mut("jpeg")
            .unwrap()
            .insert("quality".into(), 42);
        app.apply(before, changed);
        app.preview_open = true;
        assert_eq!(app.resolved().sides[1].options["jpeg"]["quality"], 42);
        let before = app.resolved();
        let mut changed = before.clone();
        changed.sides[1].resize.enabled = true;
        changed.sides[1].resize.width = 640;
        app.apply(before, changed);
        app.preview_open = false;
        assert!(app.common.sides[1].resize.enabled);
        assert_eq!(app.common.sides[1].resize.width, 640);
        assert_eq!(app.common.sides[1].options["jpeg"]["quality"], 42);
    }

    #[test]
    fn individual_preview_edits_remain_exceptions_to_common_settings() {
        let mut app = app_with_selection();
        let common = app.common.clone();
        app.individual = true;
        app.preview_open = true;
        let before = app.resolved();
        let mut changed = before.clone();
        changed.sides[1].resize.width = 320;
        app.apply(before, changed);
        app.preview_open = false;
        assert_eq!(app.common, common);
        assert_eq!(app.resolved().sides[1].resize.width, 320);
        app.common.sides[1].resize.height = 200;
        assert_eq!(app.resolved().sides[1].resize.height, 200);
        app.entries[0].overrides = Overrides::default();
        assert_eq!(app.resolved(), app.common);
    }

    #[test]
    fn preview_returns_from_top_left_with_legacy_drawer_state() {
        let mut app = app_with_selection();
        app.preview_open = true;
        app.drawer = true;
        let settings = app.common.clone();
        let ctx = app.ctx.clone();
        let position = Pos2::new(80., 35.);
        for pressed in [None, Some(true), Some(false)] {
            let mut events = vec![egui::Event::PointerMoved(position)];
            if let Some(pressed) = pressed {
                events.push(egui::Event::PointerButton {
                    pos: position,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1050., 720.))),
                    events,
                    ..Default::default()
                },
                |ui| app.editor(ui),
            );
            output.textures_delta.clear();
        }
        assert!(!app.preview_open);
        assert_eq!(app.common, settings);
    }

    #[test]
    fn language_menu_keeps_non_latin_glyphs_after_english_font_install() {
        let mut app = app_with_selection();
        let ctx = app.ctx.clone();
        app.fonts.install(&ctx, Lang::En, false);
        let font = FontId::proportional(17.);
        let labels: Vec<_> = [Lang::ZhCn, Lang::ZhTw, Lang::Ja, Lang::Ko, Lang::Vi]
            .into_iter()
            .filter(|&lang| app.fonts.available(lang))
            .map(|lang| lang.name())
            .collect();
        let position = Pos2::new(60., 20.);
        for pressed in [None, Some(true), Some(false), None, None] {
            let mut events = vec![egui::Event::PointerMoved(position)];
            if let Some(pressed) = pressed {
                events.push(egui::Event::PointerButton {
                    pos: position,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1050., 720.))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    ui.allocate_ui(vec2(160., 40.), |ui| app.language_picker(ui));
                },
            );
            output.textures_delta.clear();
        }
        assert!(
            app.all_fonts,
            "Opening the language menu must load all supported scripts"
        );
        for lang in [Lang::ZhCn, Lang::En] {
            if !app.fonts.available(lang) {
                continue;
            }
            app.fonts.install(&ctx, lang, app.all_fonts);
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                for label in &labels {
                    assert!(
                        ui.fonts_mut(|fonts| fonts.has_glyphs(&font, label)),
                        "Missing glyphs for {label} after installing {}",
                        lang.code()
                    );
                }
            });
            output.textures_delta.clear();
        }
    }

    #[test]
    fn batch_page_renders_empty_and_populated_at_minimum_window_size() {
        let mut app = app_with_selection();
        let ctx = app.ctx.clone();
        ctx.set_style_of(ctx.theme(), app.batch_style.clone());
        for populated in [true, false] {
            if !populated {
                app.entries.clear();
                app.selected = None;
            }
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1050., 720.))),
                    ..Default::default()
                },
                |ui| app.batch_page(ui),
            );
            assert!(!output.shapes.is_empty());
            output.textures_delta.clear();
        }
    }
}
