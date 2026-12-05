//! Batch-first desktop interface. Settings are committed through App::apply,
//! exactly as in the comparison editor.
use crate::{App, Status, size, theme};
use eframe::egui::{
    self, Align, Align2, Color32, FontId, Id, Layout, RichText, Sense, Stroke, Vec2, vec2,
};
use squoosh_codecs::Format;
use squoosh_core::{jobs::Command, settings::Overrides};
use squoosh_i18n::{t, tr};

const ACCENT: Color32 = theme::HOT_PINK;
const GREEN: Color32 = Color32::from_rgb(28, 165, 91);
const MUTED: Color32 = theme::LESS_LIGHT_GRAY;
const INK: Color32 = theme::WHITE;
const BG: Color32 = Color32::from_rgb(18, 18, 18);
const SURFACE: Color32 = theme::OFF_BLACK;
const LINE: Color32 = Color32::from_rgb(57, 57, 57);

pub fn style() -> egui::Style {
    let mut style = egui::Style {
        visuals: egui::Visuals::dark(),
        ..Default::default()
    };
    style.visuals.panel_fill = BG;
    style.visuals.window_fill = SURFACE;
    style.visuals.extreme_bg_color = BG;
    style.visuals.override_text_color = Some(INK);
    style.visuals.selection.bg_fill = ACCENT;
    style.visuals.selection.stroke = Stroke::new(1., Color32::WHITE);
    style.visuals.widgets.inactive.bg_fill = Color32::from_rgb(68, 68, 68);
    style.visuals.widgets.inactive.fg_stroke = Stroke::new(1.5, ACCENT);
    style.visuals.handle_shape = egui::style::HandleShape::Circle;
    style.visuals.slider_trailing_fill = true;
    style.visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(44, 44, 44);
    style.visuals.widgets.inactive.bg_stroke = Stroke::new(1., LINE);
    style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(80, 38, 55);
    style.visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(80, 38, 55);
    style.visuals.widgets.hovered.bg_stroke = Stroke::new(1., ACCENT);
    style.visuals.widgets.active.bg_fill = ACCENT;
    style.visuals.widgets.active.bg_stroke = Stroke::new(1., ACCENT);
    style.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1., LINE);
    style.visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(7);
    style.visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(7);
    style.spacing.item_spacing = vec2(12., 12.);
    style.spacing.button_padding = vec2(16., 10.);
    style.spacing.interact_size = vec2(28., 34.);
    style.spacing.slider_width = 420.;
    for (kind, font_size) in [
        (egui::TextStyle::Body, 17.),
        (egui::TextStyle::Button, 17.),
        (egui::TextStyle::Small, 14.),
        (egui::TextStyle::Heading, 23.),
    ] {
        style
            .text_styles
            .insert(kind, FontId::proportional(font_size));
    }
    style
}

fn card() -> egui::Frame {
    egui::Frame::new()
        .fill(SURFACE)
        .corner_radius(13)
        .inner_margin(egui::Margin::same(24))
}

impl App {
    pub(super) fn batch_page(&mut self, ui: &mut egui::Ui) {
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(BG)
                    .inner_margin(egui::Margin::same(18)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(34., 34.), Sense::hover());
                    ui.painter().rect_filled(rect, 8., ACCENT);
                    let center = rect.center();
                    ui.painter()
                        .circle_filled(center + vec2(6., -6.), 3., Color32::WHITE);
                    ui.painter().line_segment(
                        [center + vec2(-11., 9.), center + vec2(-2., -2.)],
                        Stroke::new(2., Color32::WHITE),
                    );
                    ui.painter().line_segment(
                        [center + vec2(-2., -2.), center + vec2(2., 3.)],
                        Stroke::new(2., Color32::WHITE),
                    );
                    ui.painter().line_segment(
                        [center + vec2(2., 3.), center + vec2(8., -2.)],
                        Stroke::new(2., Color32::WHITE),
                    );
                    ui.heading(t("Image compression"));
                    ui.add_space(8.);
                    ui.label(
                        RichText::new(t("Offline · Private · Batch"))
                            .size(14.)
                            .color(MUTED),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.allocate_ui(vec2(140., 38.), |ui| self.language_picker(ui));
                    });
                });
                ui.add_space(4.);
                // Reserve the lower half for the common settings. Both cards stay
                // usable when the window is resized; the file list is virtualized.
                let table_height =
                    (ui.available_height() - if self.advanced { 550. } else { 455. }).max(175.);
                self.batch_table(ui, table_height);
                ui.add_space(4.);
                egui::ScrollArea::vertical()
                    .id_salt("batch-settings-scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        card().show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            self.batch_actions(ui);
                            ui.add_space(6.);
                            self.batch_settings(ui);
                        });
                    });
            });
    }

    fn batch_table(&mut self, ui: &mut egui::Ui, height: f32) {
        let mut select = None;
        let mut remove = None;
        let mut inspect = Vec::new();
        let mut open_preview = false;
        egui::Frame::new()
            .fill(SURFACE)
            .corner_radius(13)
            .inner_margin(egui::Margin::symmetric(24, 12))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                let width = ui.available_width();
                let x = ui.cursor().left();
                let original_x = x + width - 310.;
                let result_x = x + width - 42.;
                let (header, _) = ui.allocate_exact_size(vec2(width, 36.), Sense::hover());
                for (text, position, anchor) in [
                    (
                        t("Status"),
                        egui::pos2(x, header.center().y),
                        Align2::LEFT_CENTER,
                    ),
                    (
                        t("Filename"),
                        egui::pos2(x + 58., header.center().y),
                        Align2::LEFT_CENTER,
                    ),
                    (
                        t("Original size"),
                        egui::pos2(original_x, header.center().y),
                        Align2::RIGHT_CENTER,
                    ),
                    (
                        t("Compressed size"),
                        egui::pos2(result_x, header.center().y),
                        Align2::RIGHT_CENTER,
                    ),
                ] {
                    ui.painter()
                        .text(position, anchor, text, FontId::proportional(16.), MUTED);
                }
                ui.painter().hline(
                    header.x_range(),
                    header.bottom() + 4.,
                    Stroke::new(1., LINE),
                );
                if self.entries.is_empty() {
                    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
                    ui.painter().text(
                        rect.center() - vec2(0., 12.),
                        Align2::CENTER_CENTER,
                        t("Drop images or folders here"),
                        FontId::proportional(22.),
                        INK,
                    );
                    ui.painter().text(
                        rect.center() + vec2(0., 24.),
                        Align2::CENTER_CENTER,
                        t("JPEG, PNG, WebP, AVIF, SVG and more"),
                        FontId::proportional(15.),
                        MUTED,
                    );
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("batch-files")
                        .auto_shrink([false, false])
                        .max_height(height)
                        .min_scrolled_height(height)
                        .show_rows(ui, 62., self.entries.len(), |ui, rows| {
                            for i in rows {
                                let e = &self.entries[i];
                                let (rect, response) =
                                    ui.allocate_exact_size(vec2(width, 62.), Sense::click());
                                if self.selected == Some(i) {
                                    ui.painter().rect_filled(
                                        rect.shrink2(vec2(0., 2.)),
                                        7.,
                                        Color32::from_rgb(54, 29, 39),
                                    );
                                } else if response.hovered() {
                                    ui.painter().rect_filled(rect, 7., BG);
                                }
                                let center = egui::pos2(x + 12., rect.center().y);
                                match &e.status {
                                    Status::Done(_) => {
                                        ui.painter().circle_filled(center, 10., GREEN);
                                        ui.painter().line_segment(
                                            [center + vec2(-4., 0.), center + vec2(-1., 3.)],
                                            Stroke::new(2., Color32::WHITE),
                                        );
                                        ui.painter().line_segment(
                                            [center + vec2(-1., 3.), center + vec2(5., -4.)],
                                            Stroke::new(2., Color32::WHITE),
                                        );
                                    }
                                    Status::Stage(_) | Status::Waiting => {
                                        ui.put(
                                            egui::Rect::from_center_size(center, Vec2::splat(20.)),
                                            egui::Spinner::new().size(18.).color(ACCENT),
                                        );
                                    }
                                    Status::Error(_) => {
                                        ui.painter().circle_filled(
                                            center,
                                            6.,
                                            Color32::from_rgb(222, 82, 82),
                                        );
                                    }
                                    Status::Skipped(_) | Status::Cancelled => {
                                        ui.painter().circle_filled(
                                            center,
                                            6.,
                                            Color32::from_rgb(222, 164, 65),
                                        );
                                    }
                                    Status::Ready => {
                                        ui.painter().circle_stroke(
                                            center,
                                            7.,
                                            Stroke::new(1.5, Color32::from_rgb(200, 210, 224)),
                                        );
                                    }
                                }
                                let name = e.path.file_name().unwrap_or_default().to_string_lossy();
                                let clip = egui::Rect::from_min_max(
                                    egui::pos2(x + 58., rect.top()),
                                    egui::pos2(original_x - 96., rect.bottom()),
                                );
                                ui.painter().with_clip_rect(clip).text(
                                    egui::pos2(x + 58., rect.center().y),
                                    Align2::LEFT_CENTER,
                                    name,
                                    FontId::proportional(17.),
                                    INK,
                                );
                                ui.painter().text(
                                    egui::pos2(original_x, rect.center().y),
                                    Align2::RIGHT_CENTER,
                                    e.bytes.map(size).unwrap_or_else(|| "—".into()),
                                    FontId::proportional(16.),
                                    INK,
                                );
                                let (result, color) = match &e.status {
                                    Status::Done(bytes) => {
                                        let saving = e
                                            .bytes
                                            .filter(|b| *b > 0)
                                            .map(|b| 100. * (1. - *bytes as f64 / b as f64));
                                        let text = saving.map_or_else(
                                            || size(*bytes),
                                            |p| {
                                                format!(
                                                    "{}   {}{:.0}%",
                                                    size(*bytes),
                                                    if p >= 0. { "↓" } else { "↑" },
                                                    p.abs()
                                                )
                                            },
                                        );
                                        (
                                            text,
                                            if saving.is_some_and(|p| p >= 0.) {
                                                GREEN
                                            } else {
                                                INK
                                            },
                                        )
                                    }
                                    Status::Error(_) => {
                                        (t("Failed").into(), Color32::from_rgb(222, 82, 82))
                                    }
                                    Status::Skipped(_) => (t("Skipped").into(), MUTED),
                                    _ => (e.status.text(), MUTED),
                                };
                                ui.painter().text(
                                    egui::pos2(result_x, rect.center().y),
                                    Align2::RIGHT_CENTER,
                                    result,
                                    FontId::proportional(16.),
                                    color,
                                );
                                let close_rect = egui::Rect::from_center_size(
                                    egui::pos2(rect.right() - 10., rect.center().y),
                                    vec2(24., 26.),
                                );
                                let close = ui.interact(
                                    close_rect,
                                    Id::new(("batch-remove", e.id)),
                                    Sense::click(),
                                );
                                if response.hovered() || close.hovered() {
                                    ui.painter().text(
                                        close_rect.center(),
                                        Align2::CENTER_CENTER,
                                        "×",
                                        FontId::proportional(20.),
                                        MUTED,
                                    );
                                }
                                if close.clicked() && !self.batch {
                                    remove = Some(i);
                                }
                                if response.clicked() && !close.clicked() {
                                    select = Some(i);
                                }
                                if response.double_clicked() && !self.batch {
                                    select = Some(i);
                                    open_preview = true;
                                }
                                response.on_hover_text(format!(
                                    "{}\n{}",
                                    e.relative_path.display(),
                                    e.status.text()
                                ));
                                ui.painter().hline(
                                    rect.x_range(),
                                    rect.bottom(),
                                    Stroke::new(1., LINE),
                                );
                                if !e.inspected && !self.batch {
                                    inspect.push(i);
                                }
                            }
                        });
                }
            });
        if let Some(i) = remove {
            self.entries.remove(i);
            self.selected = None;
            if !self.entries.is_empty() {
                self.select(i.min(self.entries.len() - 1));
            }
        } else if let Some(i) = select {
            self.select(i);
        }
        if remove.is_none() {
            for i in inspect {
                self.entries[i].inspected = true;
                self.command(Command::Inspect {
                    id: self.entries[i].id,
                    path: self.entries[i].path.clone(),
                });
            }
        }
        if open_preview {
            self.open_preview();
        }
    }

    fn batch_actions(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !self.batch,
                    egui::Button::new(
                        RichText::new(format!("+  {}", t("Add images"))).color(ACCENT),
                    )
                    .stroke(Stroke::new(1., ACCENT))
                    .min_size(vec2(140., 42.)),
                )
                .clicked()
            {
                self.dialog(0, &self.ctx);
            }
            if ui
                .add_enabled(
                    !self.batch,
                    egui::Button::new(format!("+  {}", t("Add a folder")))
                        .min_size(vec2(140., 42.)),
                )
                .clicked()
            {
                self.dialog(1, &self.ctx);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.batch {
                    if ui.button(t("Cancel batch")).clicked() {
                        self.cancel
                            .store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    ui.add(
                        egui::ProgressBar::new(self.done as f32 / self.total.max(1) as f32)
                            .desired_width(150.)
                            .text(format!("{} / {}", self.done, self.total)),
                    );
                } else {
                    if ui
                        .add_enabled(
                            !self.entries.is_empty(),
                            egui::Button::new(
                                RichText::new(t("Compress images")).color(Color32::WHITE),
                            )
                            .fill(ACCENT)
                            .min_size(vec2(140., 42.)),
                        )
                        .clicked()
                    {
                        self.start(true);
                    }
                    if ui
                        .add_enabled(self.selected.is_some(), egui::Button::new(t("Preview")))
                        .clicked()
                    {
                        self.open_preview();
                    }
                    if ui
                        .add_enabled(
                            !self.entries.is_empty(),
                            egui::Button::new(t("Clear list")).frame(false),
                        )
                        .clicked()
                    {
                        self.entries.clear();
                        self.selected = None;
                        self.previews = [None, None];
                        self.preview_pending = false;
                        self.dirty = None;
                    }
                }
            });
        });
    }

    fn open_preview(&mut self) {
        if self.selected.is_some() {
            self.preview_open = true;
            self.drawer = false;
            self.changed();
        }
    }

    fn batch_settings(&mut self, ui: &mut egui::Ui) {
        let mut settings = if self.individual {
            self.resolved()
        } else {
            self.common.clone()
        };
        let before = settings.clone();
        let scope_before = self.individual;
        let side_index = settings.export_side;
        let svg = settings.keep_original_format
            && self.selected.is_some_and(|i| {
                self.entries[i]
                    .path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
            });
        ui.add_enabled_ui(!self.batch, |ui| {
            ui.horizontal(|ui| {
                ui.label(t("Target format"));
                ui.add_space(16.);
                if ui.radio(settings.keep_original_format, t("Keep original format")).clicked() {
                    settings.keep_original_format = true;
                    if let Some(format) = self.selected_format() { settings.sides[side_index].format = Some(format); }
                }
                for (format, label) in [(Format::Webp, "WebP"), (Format::Png, "PNG"), (Format::Jpeg, "JPG"), (Format::Avif, "AVIF")] {
                    if ui.radio(!settings.keep_original_format && settings.sides[side_index].format == Some(format), label).clicked() {
                        settings.keep_original_format = false;
                        settings.sides[side_index].format = Some(format);
                    }
                }
            });
            ui.horizontal(|ui| {
                let r = &mut settings.sides[side_index].resize;
                ui.add_enabled(!svg, egui::Checkbox::new(&mut r.enabled, t("Resize")));
                ui.add_enabled_ui(r.enabled && !svg, |ui| {
                    ui.label(t("Width:"));
                    if ui.add(egui::DragValue::new(&mut r.width).range(0..=32768).speed(1.).custom_formatter(|n, _| if n == 0. { t("Auto").into() } else { format!("{n:.0}") })).changed()
                        && r.lock_ratio && r.height > 0 && let Some((w, h)) = self.selected.and_then(|i| self.entries[i].dimensions) {
                        let (w, h) = if settings.rotation % 180 == 90 { (h, w) } else { (w, h) };
                        r.height = (r.width as f64 * h as f64 / w.max(1) as f64).round() as u32;
                    }
                    ui.label(t("Height:"));
                    if ui.add(egui::DragValue::new(&mut r.height).range(0..=32768).speed(1.).custom_formatter(|n, _| if n == 0. { t("Auto").into() } else { format!("{n:.0}") })).changed()
                        && r.lock_ratio && r.width > 0 && let Some((w, h)) = self.selected.and_then(|i| self.entries[i].dimensions) {
                        let (w, h) = if settings.rotation % 180 == 90 { (h, w) } else { (w, h) };
                        r.width = (r.height as f64 * w as f64 / h.max(1) as f64).round() as u32;
                    }
                    ui.checkbox(&mut r.lock_ratio, t("Maintain aspect ratio"));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.selectable_label(self.advanced, t("More settings")).clicked() { self.advanced = !self.advanced; }
                });
            });
            if svg {
                ui.label(RichText::new(t("Original-format compression is unavailable for this file. Choose JPEG, PNG, WebP or AVIF.")).size(14.).color(MUTED));
            } else {
                let side = &mut settings.sides[side_index];
                let format = side.format.unwrap_or(Format::Jpeg);
                if format == Format::Png {
                    let level = side.options.get_mut("png").unwrap().get_mut("level").unwrap();
                    ui.horizontal(|ui| { ui.label(t("Compression effort")); ui.add(egui::Slider::new(level, 0..=6).integer()); ui.label(RichText::new(t("PNG optimization is lossless")).size(14.).color(MUTED)); });
                } else {
                    let mut quality = side.options[format.key()].get("quality").copied().unwrap_or(75);
                    ui.horizontal(|ui| {
                        ui.label(t("Quality"));
                        if ui.add(egui::Slider::new(&mut quality, 0..=100).integer()).changed() {
                            if settings.keep_original_format {
                                for key in ["jpeg", "webp", "avif"] { side.options.get_mut(key).unwrap().insert("quality".into(), quality); }
                            } else { side.options.get_mut(format.key()).unwrap().insert("quality".into(), quality); }
                        }
                        ui.label(RichText::new(t("Higher quality keeps more detail")).size(14.).color(MUTED));
                    });
                }
            }
            if self.advanced {
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(t("Apply settings to"));
                    ui.selectable_value(&mut self.individual, false, t("All images"));
                    ui.add_enabled_ui(self.selected.is_some(), |ui| { ui.selectable_value(&mut self.individual, true, t("Selected image")); });
                    if self.individual && ui.button(t("Reset to common settings")).clicked() && let Some(i) = self.selected {
                        self.entries[i].overrides = Overrides::default();
                        self.changed();
                    }
                });
                let format = settings.sides[side_index].format;
                if !svg && (settings.keep_original_format || format == Some(Format::Webp)) {
                    let options = settings.sides[side_index].options.get_mut("webp").unwrap();
                    let target = options.get_mut("target_size").unwrap();
                    let mut enabled = *target > 0;
                    ui.horizontal(|ui| {
                        if ui.checkbox(&mut enabled, t("WebP target size")).changed() { *target = if enabled { 500 * 1024 } else { 0 }; }
                        if enabled {
                            let mut kb = (*target / 1024).max(1);
                            if ui.add(egui::DragValue::new(&mut kb).range(1..=2_097_151).suffix(" KB")).changed() { *target = kb * 1024; }
                        }
                        ui.label(RichText::new(t("Uses the existing WebP encoder; size is approximate")).size(14.).color(MUTED));
                    });
                }
                ui.label(RichText::new(t("Open Preview for all encoder and resize options")).size(14.).color(MUTED));
            }
        });
        // Commit with the scope that was active when this frame began. A scope
        // switch itself must not copy settings into the newly selected scope.
        let next_scope = self.individual;
        self.individual = scope_before;
        if settings != before {
            self.apply(before, settings);
        }
        self.individual = next_scope;
        if next_scope != scope_before {
            self.changed();
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(t("Output folder"));
            if ui
                .add_enabled(!self.batch, egui::Button::new(t("Choose folder…")))
                .clicked()
            {
                self.dialog(2, &self.ctx);
            }
            let path = self
                .output
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| t("No folder selected").into());
            ui.add(egui::Label::new(RichText::new(path).size(15.).color(MUTED)).truncate());
        });
        ui.label(
            RichText::new(t(
                "Folder structure and filenames are preserved. Existing outputs are skipped.",
            ))
            .size(14.)
            .color(MUTED),
        );
        if !self.message.is_empty() {
            ui.label(RichText::new(&self.message).size(14.).color(ACCENT));
        } else {
            ui.label(
                RichText::new(tr!("{} images in the list", self.entries.len()))
                    .size(14.)
                    .color(MUTED),
            );
        }
    }
}
