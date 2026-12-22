//! asciiwall-gui: browse, preview, convert, set and style wallpapers.
//!
//! Like the CLI and the TUI it only edits `config.toml` and converts files
//! into the data directory; whatever runs the wallpaper picks changes up.
//! The preview is drawn by the wallpaper's own renderer (off-screen), so
//! it shows the effects, including the mouse glow when hovered.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use asciiwall_config::{self as config, Config, PauseConfig, Style, StyleConfig};
use asciiwall_core::{Header, Reader};
use asciiwall_daemon::offscreen::Offscreen;
use eframe::egui::{self, Color32, RichText};

/// Width of the grid for files converted here (same as `asciiwall set`).
const CONVERT_COLS: u16 = 200;
/// Edits are saved this long after the last change, so dragging a slider
/// does not restart the wallpaper on every step.
const SAVE_DELAY: Duration = Duration::from_millis(400);
/// The preview is shaped like a typical monitor.
const PREVIEW_ASPECT: f32 = 16.0 / 9.0;
/// Upper bound on preview pixels, to keep the read-back cheap.
const PREVIEW_MAX_WIDTH: f32 = 1600.0;
/// List thumbnails, in points (16:9 like the preview).
const THUMB: egui::Vec2 = egui::vec2(112.0, 63.0);
/// Thumbnails show at most this many frames in: the first ones are often
/// black, and every frame before it has to be decoded.
const THUMB_FRAME: u32 = 90;
/// Width of the side panels. Fixed: a resizable panel grows with anything
/// that overflows it.
const FILES_WIDTH: f32 = 280.0;
const STYLE_WIDTH: f32 = 310.0;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("asciiwall")
            .with_app_id("asciiwall")
            .with_inner_size([1200.0, 720.0])
            .with_min_inner_size([960.0, 560.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native(
        "asciiwall",
        options,
        Box::new(|_cc| Ok(Box::new(App::new()))),
    )
}

/// One adjustable style setting.
struct Field {
    name: &'static str,
    help: &'static str,
    range: std::ops::RangeInclusive<f32>,
    step: f64,
    unit: &'static str,
    get: fn(&mut StyleConfig) -> &mut Option<f32>,
    value: fn(&Style) -> f32,
}

const FIELDS: [Field; 8] = [
    Field {
        name: "Background",
        help: "Fill behind each letter, as a fraction of its color (0 = black)",
        range: 0.0..=1.0,
        step: 0.05,
        unit: "",
        get: |c| &mut c.background,
        value: |s| s.background,
    },
    Field {
        name: "Fade",
        help: "How much dark letters fade into the background",
        range: 0.0..=1.0,
        step: 0.05,
        unit: "",
        get: |c| &mut c.fade,
        value: |s| s.fade,
    },
    Field {
        name: "Bold above",
        help: "Cells at least this bright use bold letters (right end = never)",
        range: 0.0..=1.05,
        step: 0.05,
        unit: "",
        get: |c| &mut c.bold_above,
        value: |s| s.bold_above.min(1.05),
    },
    Field {
        name: "Flicker",
        help: "Cells flicker at random",
        range: 0.0..=1.0,
        step: 0.05,
        unit: "",
        get: |c| &mut c.flicker,
        value: |s| s.flicker,
    },
    Field {
        name: "Ripple",
        help: "Waves ripple out from the center",
        range: 0.0..=1.0,
        step: 0.05,
        unit: "",
        get: |c| &mut c.ripple,
        value: |s| s.ripple,
    },
    Field {
        name: "Glitch",
        help: "Rows glitch sideways now and then",
        range: 0.0..=1.0,
        step: 0.05,
        unit: "",
        get: |c| &mut c.glitch,
        value: |s| s.glitch,
    },
    Field {
        name: "Reveal",
        help: "Type the picture in over this many seconds when it starts",
        range: 0.0..=10.0,
        step: 0.5,
        unit: " s",
        get: |c| &mut c.reveal,
        value: |s| s.reveal,
    },
    Field {
        name: "Mouse glow",
        help: "Glow around the mouse, radius in cells (hover the preview to try it)",
        range: 0.0..=40.0,
        step: 1.0,
        unit: " cells",
        get: |c| &mut c.mouse,
        value: |s| s.mouse,
    },
];
const BOLD_FIELD: usize = 2;

/// A wallpaper file on disk.
struct Entry {
    path: PathBuf,
    name: String,
    header: Option<Header>,
    bytes: u64,
    /// A frame as one pixel per cell, uploaded on first use.
    thumb: Option<egui::ColorImage>,
    texture: Option<egui::TextureHandle>,
}

impl Entry {
    fn load(path: PathBuf) -> Self {
        let name = path.file_stem().map_or_else(
            || path.display().to_string(),
            |s| s.to_string_lossy().into(),
        );
        let header = Reader::open(&path).ok().map(|r| r.header().clone());
        let bytes = std::fs::metadata(&path).map_or(0, |m| m.len());
        let thumb = thumbnail(&path).ok();
        Entry {
            path,
            name,
            header,
            bytes,
            thumb,
            texture: None,
        }
    }

    fn texture(&mut self, ctx: &egui::Context) -> Option<&egui::TextureHandle> {
        if self.texture.is_none()
            && let Some(image) = self.thumb.take()
        {
            let name = format!("thumb:{}", self.path.display());
            self.texture = Some(ctx.load_texture(name, image, egui::TextureOptions::LINEAR));
        }
        self.texture.as_ref()
    }

    /// "320×90 cells · 754 frames · 30 fps · 9.3 MiB"
    fn summary(&self) -> String {
        let Some(h) = &self.header else {
            return "cannot be read".into();
        };
        let mut parts = vec![format!("{}×{} cells", h.cols, h.rows)];
        parts.push(if h.frame_count == 1 {
            "still image".into()
        } else {
            format!("{} frames", h.frame_count)
        });
        if h.frame_count > 1 {
            parts.push(format!("{:.0} fps", h.fps()));
        }
        parts.push(human_size(self.bytes));
        parts.join("  ·  ")
    }
}

/// A conversion running on a background thread.
struct Job {
    name: String,
    frames: Arc<AtomicU32>,
    done: mpsc::Receiver<Result<PathBuf>>,
}

struct Preview {
    path: PathBuf,
    renderer: Offscreen,
    texture: Option<egui::TextureHandle>,
}

struct App {
    entries: Vec<Entry>,
    selected: Option<usize>,
    /// The configured wallpaper, marked in the list.
    current: Option<PathBuf>,
    style: StyleConfig,
    pause: PauseConfig,
    lock_screen: Option<bool>,
    preview: Option<Preview>,
    /// The file the preview could not open, and why.
    preview_failed: Option<(PathBuf, String)>,
    convert_path: String,
    job: Option<Job>,
    save_at: Option<Instant>,
    status: Option<(String, bool)>,
}

impl App {
    fn new() -> Self {
        let config = Config::load().unwrap_or_default();
        let mut app = App {
            entries: Vec::new(),
            selected: None,
            current: config.wallpaper.clone(),
            style: config.style,
            pause: config.pause,
            lock_screen: config.lock_screen,
            preview: None,
            preview_failed: None,
            convert_path: String::new(),
            job: None,
            save_at: None,
            status: None,
        };
        app.rescan(config.wallpaper);
        app
    }

    fn info(&mut self, msg: impl Into<String>) {
        self.status = Some((msg.into(), false));
    }

    fn error(&mut self, msg: impl Into<String>) {
        self.status = Some((msg.into(), true));
    }

    /// Lists the data directory, plus the current wallpaper wherever it is.
    fn rescan(&mut self, select: Option<PathBuf>) {
        let keep = select.or_else(|| self.selected_entry().map(|e| e.path.clone()));
        let mut paths: Vec<PathBuf> = config::data_dir()
            .ok()
            .and_then(|dir| std::fs::read_dir(dir).ok())
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("asc")))
            .collect();
        if let Some(cur) = &self.current
            && cur.exists()
            && !paths.contains(cur)
        {
            paths.push(cur.clone());
        }
        paths.sort();
        self.entries = paths.into_iter().map(Entry::load).collect();
        self.selected = keep
            .and_then(|k| self.entries.iter().position(|e| e.path == k))
            .or(if self.entries.is_empty() {
                None
            } else {
                Some(0)
            });
    }

    fn selected_entry(&self) -> Option<&Entry> {
        self.selected.and_then(|i| self.entries.get(i))
    }

    fn mark_dirty(&mut self) {
        self.save_at = Some(Instant::now() + SAVE_DELAY);
        if let Some(p) = self.preview.as_mut() {
            p.renderer.set_style(self.style.resolve());
        }
    }

    fn save_now(&mut self) {
        if self.save_at.take().is_none() {
            return;
        }
        let result = (|| -> Result<()> {
            let mut config = Config::load()?;
            config.style = self.style;
            config.pause = self.pause;
            config.lock_screen = self.lock_screen;
            config.save()
        })();
        if let Err(e) = result {
            self.error(format!("saving the settings: {e:#}"));
        }
    }

    fn set_wallpaper(&mut self, path: Option<PathBuf>) {
        let result = (|| -> Result<()> {
            let mut config = Config::load()?;
            config.wallpaper = match &path {
                Some(p) => Some(p.canonicalize()?),
                None => None,
            };
            config.save()
        })();
        match result {
            Ok(()) => {
                match &path {
                    Some(p) => self.info(format!(
                        "wallpaper set to {}",
                        p.file_stem().unwrap_or_default().to_string_lossy()
                    )),
                    None => self.info("wallpaper removed"),
                }
                self.current = path;
            }
            Err(e) => self.error(format!("could not change the wallpaper: {e:#}")),
        }
    }

    fn start_convert(&mut self, input: PathBuf) {
        if self.job.is_some() {
            self.error("a conversion is already running");
            return;
        }
        if !input.is_file() {
            self.error(format!("{} is not a file", input.display()));
            return;
        }
        let name = input.file_name().map_or_else(
            || input.display().to_string(),
            |n| n.to_string_lossy().into(),
        );
        let frames = Arc::new(AtomicU32::new(0));
        let (tx, done) = mpsc::channel();
        let counter = frames.clone();
        std::thread::spawn(move || {
            let result = (|| -> Result<PathBuf> {
                let dir = config::data_dir()?;
                std::fs::create_dir_all(&dir)?;
                let stem = input.file_stem().context("input has no file name")?;
                let output = dir.join(stem).with_extension("asc");
                let opts = asciiwall_convert::Options {
                    cols: CONVERT_COLS,
                    ..Default::default()
                };
                asciiwall_convert::convert(&input, &output, &opts, |n| {
                    counter.store(n, Ordering::Relaxed)
                })?;
                Ok(output)
            })();
            let _ = tx.send(result);
        });
        self.job = Some(Job { name, frames, done });
        self.status = None;
    }

    /// Background work: finished conversions, pending saves.
    fn poll(&mut self) {
        if self.save_at.is_some_and(|t| Instant::now() >= t) {
            self.save_now();
        }
        let Some(job) = &self.job else { return };
        match job.done.try_recv() {
            Ok(Ok(path)) => {
                let name = job.name.clone();
                self.job = None;
                self.rescan(Some(path));
                self.info(format!("converted {name}"));
            }
            Ok(Err(e)) => {
                self.job = None;
                self.error(format!("conversion failed: {e:#}"));
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.job = None;
                self.error("the conversion stopped unexpectedly");
            }
        }
    }

    /// Keeps the preview renderer on the selected file.
    fn sync_preview(&mut self) {
        let Some(path) = self.selected_entry().map(|e| e.path.clone()) else {
            self.preview = None;
            return;
        };
        let failed = self
            .preview_failed
            .as_ref()
            .is_some_and(|(p, _)| *p == path);
        if failed || self.preview.as_ref().is_some_and(|p| p.path == path) {
            return; // up to date, or already failed on this file
        }
        match Offscreen::open(&path, self.style.resolve()) {
            Ok(renderer) => {
                self.preview = Some(Preview {
                    path,
                    renderer,
                    texture: None,
                });
                self.preview_failed = None;
            }
            Err(e) => {
                self.preview = None;
                self.preview_failed = Some((path, format!("{e:#}")));
            }
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll();
        let ctx = ui.ctx().clone();

        // Files dropped on the window are converted.
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        });
        if let Some(path) = dropped.into_iter().next() {
            if is_asc(&path) {
                self.rescan(Some(path));
            } else {
                self.start_convert(path);
            }
        }

        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        egui::Panel::left("files")
            .exact_size(FILES_WIDTH)
            .resizable(false)
            .show(ui, |ui| self.files_panel(ui));
        egui::Panel::right("style")
            .exact_size(STYLE_WIDTH)
            .resizable(false)
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| self.style_panel(ui));
            });
        self.sync_preview();
        egui::CentralPanel::default().show(ui, |ui| self.preview_panel(ui));

        // Wake up for the next animation frame, a pending save, or a job.
        let now = Instant::now();
        let mut wake: Option<Duration> = None;
        let mut soon = |d: Duration| wake = Some(wake.map_or(d, |w| w.min(d)));
        if let Some(due) = self.preview.as_ref().and_then(|p| p.renderer.next_due()) {
            soon(due.saturating_duration_since(now));
        }
        if let Some(at) = self.save_at {
            soon(at.saturating_duration_since(now));
        }
        if self.job.is_some() {
            soon(Duration::from_millis(100));
        }
        if let Some(d) = wake {
            ctx.request_repaint_after(d);
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_now();
    }
}

impl App {
    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if let Some(job) = &self.job {
                let n = job.frames.load(Ordering::Relaxed);
                ui.spinner();
                ui.label(format!("Converting {}… {n} frames", job.name));
            } else if let Some((msg, err)) = &self.status {
                let color = if *err {
                    Color32::from_rgb(230, 90, 80)
                } else {
                    Color32::from_rgb(110, 200, 120)
                };
                ui.label(RichText::new(msg).color(color));
            } else {
                ui.weak("Double-click a wallpaper to use it. Changes apply on their own.");
            }
        });
    }

    fn files_panel(&mut self, ui: &mut egui::Ui) {
        // The convert box is pinned to the bottom; the list fills the rest.
        egui::Panel::bottom("convert")
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::NONE)
            .show(ui, |ui| self.convert_box(ui));

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.heading("Wallpapers");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Refresh").clicked() {
                    self.rescan(None);
                }
            });
        });
        ui.separator();

        let mut clicked = None;
        let mut set = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.entries.is_empty() {
                    ui.add_space(8.0);
                    ui.weak("No wallpapers yet. Convert a video or image below.");
                }
                for i in 0..self.entries.len() {
                    let r = self.card(ui, i);
                    if r.clicked() {
                        clicked = Some(i);
                    }
                    if r.double_clicked() {
                        set = Some(self.entries[i].path.clone());
                    }
                }
            });
        if let Some(i) = clicked {
            self.selected = Some(i);
        }
        if let Some(p) = set {
            self.set_wallpaper(Some(p));
        }
    }

    /// One list entry: thumbnail, name, size, and a mark on the wallpaper.
    fn card(&mut self, ui: &mut egui::Ui, i: usize) -> egui::Response {
        const PAD: f32 = 6.0;
        let selected = self.selected == Some(i);
        let active = self.current.as_ref() == Some(&self.entries[i].path);
        let size = egui::vec2(ui.available_width(), THUMB.y + 2.0 * PAD);
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
        let response = response.on_hover_text(self.entries[i].path.display().to_string());
        let visuals = ui.visuals().clone();
        let painter = ui.painter().with_clip_rect(rect);

        let fill = if selected {
            visuals.selection.bg_fill.gamma_multiply(0.45)
        } else if response.hovered() {
            visuals.widgets.hovered.weak_bg_fill
        } else {
            Color32::TRANSPARENT
        };
        painter.rect_filled(rect, 6.0, fill);

        let thumb = egui::Rect::from_min_size(rect.min + egui::vec2(PAD, PAD), THUMB);
        painter.rect_filled(thumb, 4.0, Color32::BLACK);
        let entry = &mut self.entries[i];
        if let Some(t) = entry.texture(ui.ctx()) {
            let [w, h] = t.resolution();
            // Cells are twice as tall as wide.
            let uv = cover_uv(w as f32 / (2.0 * h as f32), THUMB.x / THUMB.y);
            painter.image(t.id(), thumb, uv, Color32::WHITE);
        }

        let x = thumb.right() + 10.0;
        let strong = visuals.strong_text_color();
        let weak = visuals.weak_text_color();
        let name_color = if entry.header.is_some() {
            strong
        } else {
            Color32::from_rgb(230, 90, 80)
        };
        painter.text(
            egui::pos2(x, thumb.top() + 2.0),
            egui::Align2::LEFT_TOP,
            &entry.name,
            egui::FontId::proportional(14.5),
            name_color,
        );
        // Two short lines: the side panel is narrow.
        let lines = match &entry.header {
            Some(h) if h.frame_count == 1 => format!(
                "still image\n{}×{}  ·  {}",
                h.cols,
                h.rows,
                human_size(entry.bytes)
            ),
            Some(h) => format!(
                "{} frames  ·  {:.0} fps\n{}×{}  ·  {}",
                h.frame_count,
                h.fps(),
                h.cols,
                h.rows,
                human_size(entry.bytes)
            ),
            None => "cannot be read".into(),
        };
        let galley = painter.layout(lines, egui::FontId::proportional(11.5), weak, f32::INFINITY);
        painter.galley(egui::pos2(x, thumb.top() + 22.0), galley, weak);
        if active {
            // Over the thumbnail's corner.
            let text = painter.layout_no_wrap(
                "WALLPAPER".into(),
                egui::FontId::proportional(10.0),
                Color32::BLACK,
            );
            let badge = egui::Rect::from_min_size(
                egui::pos2(thumb.left() + 4.0, thumb.bottom() - text.size().y - 8.0),
                text.size() + egui::vec2(8.0, 4.0),
            );
            painter.rect_filled(badge, 3.0, Color32::from_rgb(110, 200, 120));
            painter.galley(badge.min + egui::vec2(4.0, 2.0), text, Color32::BLACK);
        }
        response
    }

    fn convert_box(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        egui::Frame::group(ui.style())
            .corner_radius(6.0)
            .inner_margin(10.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Add a wallpaper").strong());
                if let Some(job) = &self.job {
                    let n = job.frames.load(Ordering::Relaxed);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(format!("Converting {}… {n} frames", job.name));
                    });
                    return;
                }
                ui.weak("Drop a video or image on the window, or enter its path:");
                ui.add_space(2.0);
                // Button first (right to left), then the field takes exactly
                // what is left.
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let go = ui.button("Convert").clicked();
                        let edit = egui::TextEdit::singleline(&mut self.convert_path)
                            .hint_text("~/Videos/clip.mp4");
                        let height = ui.spacing().interact_size.y;
                        let r = ui.add_sized([ui.available_width(), height], edit);
                        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if (go || enter) && !self.convert_path.trim().is_empty() {
                            let path = expand_home(self.convert_path.trim());
                            self.start_convert(path);
                        }
                    });
                });
            });
        ui.add_space(4.0);
    }

    fn style_panel(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.heading("Style");
        ui.separator();
        let resolved = self.style.resolve();
        let mut changed = false;
        // The sliders take what the name, value and reset columns leave.
        ui.spacing_mut().slider_width = (ui.available_width() - 200.0).max(60.0);
        egui::Grid::new("style")
            .num_columns(3)
            .spacing([8.0, 6.0])
            .show(ui, |ui| {
                for (i, f) in FIELDS.iter().enumerate() {
                    let custom = (f.get)(&mut self.style).is_some();
                    let label = if custom {
                        RichText::new(f.name)
                    } else {
                        RichText::new(f.name).weak()
                    };
                    ui.label(label).on_hover_text(f.help);
                    let mut v = (f.value)(&resolved);
                    let slider = egui::Slider::new(&mut v, f.range.clone())
                        .step_by(f.step)
                        .custom_formatter(|v, _| {
                            if i == BOLD_FIELD && v > 1.0 {
                                "never".into()
                            } else if v <= 0.0 && i > BOLD_FIELD {
                                "off".into()
                            } else if f.unit.is_empty() {
                                format!("{v:.2}")
                            } else {
                                format!("{v:.1}{}", f.unit)
                            }
                        });
                    if ui.add(slider).on_hover_text(f.help).changed() {
                        let v = if i == BOLD_FIELD && v > 1.0 {
                            Style::PLAIN.bold_above // "never"
                        } else {
                            v
                        };
                        *(f.get)(&mut self.style) = Some(v);
                        changed = true;
                    }
                    if ui
                        .add_enabled(custom, egui::Button::new("reset").small())
                        .on_hover_text("Back to the default")
                        .clicked()
                    {
                        *(f.get)(&mut self.style) = None;
                        changed = true;
                    }
                    ui.end_row();
                }
            });
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!self.style.is_empty(), egui::Button::new("Reset all"))
                .clicked()
            {
                self.style = StyleConfig::default();
                changed = true;
            }
            if ui
                .button("Plain look")
                .on_hover_text("Black background, regular letters, no effects")
                .clicked()
            {
                self.style = StyleConfig::from_style(Style::PLAIN);
                changed = true;
            }
            if ui
                .add_enabled(self.preview.is_some(), egui::Button::new("Replay"))
                .on_hover_text("Restart the effects in the preview (e.g. the reveal)")
                .clicked()
                && let Some(p) = self.preview.as_mut()
            {
                p.renderer.restart_effects();
            }
        });

        ui.add_space(14.0);
        ui.heading("Auto-pause");
        ui.separator();
        let p = self.pause.resolve();
        let (mut covered, mut battery) = (p.covered, p.battery);
        if ui
            .checkbox(&mut covered, "When windows cover every monitor")
            .changed()
        {
            self.pause.covered = Some(covered);
            changed = true;
        }
        if ui.checkbox(&mut battery, "On battery").changed() {
            self.pause.battery = Some(battery);
            changed = true;
        }
        ui.weak("Paused wallpapers keep their current frame and use no CPU.");

        if is_gnome() {
            ui.add_space(14.0);
            ui.heading("GNOME");
            ui.separator();
            let mut lock = self.lock_screen.unwrap_or(true);
            if ui
                .checkbox(&mut lock, "Show the wallpaper on the lock screen")
                .on_hover_text(
                    "Makes a still of the wallpaper the desktop background picture, \
                     which the lock screen shows (blurred)",
                )
                .changed()
            {
                self.lock_screen = Some(lock);
                changed = true;
            }
        }

        if changed {
            self.mark_dirty();
        }
    }

    /// The preview, as large as fits, centered with its title above and
    /// the wallpaper buttons below.
    fn preview_panel(&mut self, ui: &mut egui::Ui) {
        const HEAD: f32 = 44.0;
        const FOOT: f32 = 52.0;
        let area = ui.available_rect_before_wrap().shrink(8.0);
        let room = egui::vec2(area.width(), (area.height() - HEAD - FOOT).max(60.0));
        let mut size = egui::vec2(room.x, room.x / PREVIEW_ASPECT);
        if size.y > room.y {
            size = egui::vec2(room.y * PREVIEW_ASPECT, room.y);
        }
        let top = area.top() + ((area.height() - HEAD - size.y - FOOT) / 2.0).max(0.0);
        let left = area.center().x - size.x / 2.0;
        let head = egui::Rect::from_min_size(egui::pos2(left, top), egui::vec2(size.x, HEAD));
        let rect = egui::Rect::from_min_size(egui::pos2(left, head.bottom()), size);
        let foot =
            egui::Rect::from_min_size(egui::pos2(left, rect.bottom()), egui::vec2(size.x, FOOT));

        let selected = self
            .selected_entry()
            .map(|e| (e.name.clone(), e.summary(), e.path.clone()));
        ui.scope_builder(egui::UiBuilder::new().max_rect(head), |ui| {
            ui.horizontal_centered(|ui| match &selected {
                Some((name, summary, _)) => {
                    ui.add(egui::Label::new(RichText::new(name).heading()).truncate());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(summary).weak()).truncate());
                    });
                }
                None => {
                    ui.heading("Preview");
                }
            });
        });

        let response = ui.allocate_rect(rect, egui::Sense::hover());
        ui.painter().rect_filled(rect, 6.0, Color32::BLACK);
        self.draw_preview(ui, rect, &response);

        ui.scope_builder(egui::UiBuilder::new().max_rect(foot), |ui| {
            ui.horizontal_centered(|ui| {
                let Some((_, _, path)) = selected else { return };
                let is_current = self.current.as_ref() == Some(&path);
                if is_current {
                    ui.label(
                        RichText::new("Your wallpaper").color(Color32::from_rgb(110, 200, 120)),
                    );
                } else {
                    let button = egui::Button::new(
                        RichText::new("Set as wallpaper")
                            .strong()
                            .color(Color32::WHITE),
                    )
                    .fill(ui.visuals().selection.bg_fill)
                    .min_size(egui::vec2(150.0, 30.0));
                    if ui
                        .add(button)
                        .on_hover_text("Or double-click it in the list")
                        .clicked()
                    {
                        self.set_wallpaper(Some(path));
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(
                            self.current.is_some(),
                            egui::Button::new("Remove wallpaper"),
                        )
                        .on_hover_text("Stop showing a wallpaper")
                        .clicked()
                    {
                        self.set_wallpaper(None);
                    }
                });
            });
        });
    }

    fn draw_preview(&mut self, ui: &mut egui::Ui, rect: egui::Rect, response: &egui::Response) {
        let size = rect.size();
        let Some(preview) = self.preview.as_mut() else {
            let msg = match &self.preview_failed {
                Some((_, e)) => format!("Cannot preview: {e}"),
                None => "Pick a wallpaper on the left, or add one below it.".into(),
            };
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                msg,
                egui::FontId::proportional(15.0),
                Color32::GRAY,
            );
            return;
        };

        let ppp = ui.ctx().pixels_per_point();
        let scale = (ppp * size.x).min(PREVIEW_MAX_WIDTH) / size.x;
        let (w, h) = (
            (size.x * scale).round().max(1.0) as u32,
            (size.y * scale).round().max(1.0) as u32,
        );
        let mouse = response
            .hover_pos()
            .map(|p| ((p.x - rect.min.x) * scale, (p.y - rect.min.y) * scale));
        if preview.renderer.style().mouse > 0.0 && response.hovered() {
            ui.ctx().request_repaint(); // follow the pointer
        }
        match preview.renderer.render(w, h, mouse) {
            Ok(rgba) => {
                let image =
                    egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], rgba);
                match &mut preview.texture {
                    Some(t) => t.set(image, egui::TextureOptions::NEAREST),
                    None => {
                        preview.texture = Some(ui.ctx().load_texture(
                            "preview",
                            image,
                            egui::TextureOptions::NEAREST,
                        ))
                    }
                }
            }
            Err(e) => {
                let path = preview.path.clone();
                self.preview = None;
                self.preview_failed = Some((path, format!("{e:#}")));
                return;
            }
        }
        if let Some(t) = &preview.texture {
            ui.painter().image(
                t.id(),
                rect,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
    }
}

/// One pixel per cell of a frame a little way in, darkened by how much of
/// the cell its glyph covers, roughly as the wallpaper looks.
fn thumbnail(path: &Path) -> Result<egui::ColorImage> {
    let mut reader = Reader::open(path)?;
    let header = reader.header().clone();
    let target = (header.frame_count / 4).min(THUMB_FRAME);
    while reader.position() <= target {
        if reader.next_frame()?.is_none() {
            break;
        }
    }
    let top = header.glyphs().len().saturating_sub(1).max(1) as f32;
    let pixels = reader
        .frame()
        .as_chunks::<{ asciiwall_core::CELL_BYTES }>()
        .0
        .iter()
        .map(|c| {
            let k = 0.3 + 0.7 * (c[0] as f32 / top).min(1.0);
            let f = |v: u8| (v as f32 * k) as u8;
            Color32::from_rgb(f(c[1]), f(c[2]), f(c[3]))
        })
        .collect();
    Ok(egui::ColorImage::new(
        [header.cols as usize, header.rows as usize],
        pixels,
    ))
}

/// Texture coordinates that crop an image of aspect `src` to fill `dst`.
fn cover_uv(src: f32, dst: f32) -> egui::Rect {
    let (w, h) = if src > dst {
        (dst / src, 1.0)
    } else {
        (1.0, src / dst)
    };
    egui::Rect::from_center_size(egui::pos2(0.5, 0.5), egui::vec2(w, h))
}

fn is_asc(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("asc"))
}

fn is_gnome() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP")
        .is_ok_and(|d| d.split(':').any(|p| p.eq_ignore_ascii_case("gnome")))
}

fn expand_home(text: &str) -> PathBuf {
    match text.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME")
            .map_or_else(|| PathBuf::from(text), |h| PathBuf::from(h).join(rest)),
        None => PathBuf::from(text),
    }
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut v = bytes as f64;
    let mut unit = 0;
    while v >= 1024.0 && unit < UNITS.len() - 1 {
        v /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_point_at_matching_slots() {
        let mut c = StyleConfig::default();
        for (i, f) in FIELDS.iter().enumerate() {
            *(f.get)(&mut c) = Some(0.01 * (i + 1) as f32);
        }
        let s = c.resolve();
        for (i, f) in FIELDS.iter().enumerate() {
            assert!(
                ((f.value)(&s) - 0.01 * (i + 1) as f32).abs() < 1e-6,
                "{}",
                f.name
            );
        }
    }

    #[test]
    fn home_is_expanded() {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        if let Some(home) = home {
            assert_eq!(expand_home("~/a.mp4"), home.join("a.mp4"));
        }
        assert_eq!(expand_home("/x/y.mp4"), PathBuf::from("/x/y.mp4"));
    }
}
