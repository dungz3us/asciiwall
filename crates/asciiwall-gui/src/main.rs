//! asciiwall-gui: browse, preview, convert, set and style wallpapers.
//!
//! Like the CLI and the TUI it only edits `config.toml` and converts files
//! into the data directory; whatever runs the wallpaper picks changes up.
//! The preview is drawn by the wallpaper's own renderer (off-screen), so
//! it shows the effects, including the mouse glow when hovered.

mod ambient;
mod library;
mod theme;
mod views;
mod widgets;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use asciiwall_config::{
    self as config, Config, PauseConfig, Playlist, Style, StyleConfig, Wallpapers,
};
use asciiwall_daemon::Screen;
use asciiwall_daemon::offscreen::Offscreen;
use eframe::egui::{self, Key, Ui};

use ambient::Ambient;
use library::Entry;

/// Width of the grid for files converted here (same as `asciiwall set`).
const CONVERT_COLS: u16 = 200;
/// Edits are saved this long after the last change, so dragging a slider
/// does not restart the wallpaper on every step.
const SAVE_DELAY: Duration = Duration::from_millis(400);
/// Width of the settings column. Fixed: a resizable panel grows with
/// anything that overflows it.
const SETTINGS_WIDTH: f32 = 316.0;
/// How long messages stay.
const INFO_TIME: Duration = Duration::from_millis(3500);
const ERROR_TIME: Duration = Duration::from_secs(12);
/// What the file dialog offers; ffmpeg reads more than this, and anything
/// can be dropped on the window.
const MEDIA: [&str; 24] = [
    "mp4", "mov", "mkv", "webm", "avi", "m4v", "mpg", "mpeg", "ts", "flv", "wmv", "ogv", "3gp",
    "gif", "png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff", "heic", "avif", "asc",
];

fn main() -> eframe::Result {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("asciiwall")
        .with_app_id("asciiwall")
        .with_inner_size([1240.0, 800.0])
        .with_min_inner_size([960.0, 600.0])
        .with_drag_and_drop(true);
    if cfg!(target_os = "macos") {
        viewport = viewport
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "asciiwall",
        options,
        Box::new(|cc| {
            theme::install(&cc.egui_ctx);
            Ok(Box::new(App::new()))
        }),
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

const FIELDS: [Field; 11] = [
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
    Field {
        name: "Rain",
        help: "Columns of letters fall like rain",
        range: 0.0..=1.0,
        step: 0.05,
        unit: "",
        get: |c| &mut c.rain,
        value: |s| s.rain,
    },
    Field {
        name: "Sound",
        help: "The picture pulses with the sound playing (on the desktop; needs PipeWire or PulseAudio)",
        range: 0.0..=1.0,
        step: 0.05,
        unit: "",
        get: |c| &mut c.audio,
        value: |s| s.audio,
    },
    Field {
        name: "Clock",
        help: "A clock in big letters, as a fraction of the screen height",
        range: 0.0..=0.8,
        step: 0.05,
        unit: "",
        get: |c| &mut c.clock,
        value: |s| s.clock,
    },
];
const BOLD_FIELD: usize = 2;
/// The fields from here on are effects, off by default.
const EFFECTS: usize = 3;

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
    ambient: Ambient,
}

/// A short message over the preview.
struct Toast {
    text: String,
    error: bool,
    until: Instant,
}

struct App {
    entries: Vec<Entry>,
    /// `.asc` files opened from outside the data directory.
    extra: Vec<PathBuf>,
    selected: Option<usize>,
    /// Bring the selected thumbnail into view.
    reveal_selected: bool,
    /// What the config sets: `wallpaper` and its exceptions.
    configured: Wallpapers,
    /// Files that take turns as `wallpaper`.
    playlist: Playlist,
    /// What the screens show now (the playlist's file in place of
    /// `wallpaper`), marked in the library.
    wallpapers: Wallpapers,
    /// When the playlist moves on (seconds since 1970).
    switch_at: Option<u64>,
    /// The connected screens; empty when the desktop does not tell.
    screens: Vec<Screen>,
    /// The id of the screen to set wallpapers on; `None` = all of them.
    target: Option<String>,
    style: StyleConfig,
    pause: PauseConfig,
    lock_screen: Option<bool>,
    preview: Option<Preview>,
    /// The file the preview could not open, and why.
    preview_failed: Option<(PathBuf, String)>,
    /// The open file dialog; `None` arrives when it is cancelled.
    picking: Option<mpsc::Receiver<Option<PathBuf>>>,
    job: Option<Job>,
    save_at: Option<Instant>,
    toast: Option<Toast>,
    focused: bool,
}

impl App {
    fn new() -> Self {
        let config = Config::load().unwrap_or_default();
        let mut app = App {
            entries: Vec::new(),
            extra: Vec::new(),
            selected: None,
            reveal_selected: true,
            configured: config.wallpapers,
            playlist: config.playlist,
            wallpapers: Wallpapers::default(),
            switch_at: None,
            screens: asciiwall_daemon::screens().unwrap_or_default(),
            target: None,
            style: config.style,
            pause: config.pause,
            lock_screen: config.lock_screen,
            preview: None,
            preview_failed: None,
            picking: None,
            job: None,
            save_at: None,
            toast: None,
            focused: true,
        };
        app.update_showing();
        let shown = app.wallpapers.files().next().map(PathBuf::from);
        app.rescan(shown);
        app
    }

    fn info(&mut self, text: impl Into<String>) {
        self.toast = Some(Toast {
            text: text.into(),
            error: false,
            until: Instant::now() + INFO_TIME,
        });
    }

    fn error(&mut self, text: impl Into<String>) {
        self.toast = Some(Toast {
            text: text.into(),
            error: true,
            until: Instant::now() + ERROR_TIME,
        });
    }

    /// Reads the library again and selects `select`, or keeps the selection.
    fn rescan(&mut self, select: Option<PathBuf>) {
        let keep = select.or_else(|| self.selected_entry().map(|e| e.path.clone()));
        let shown = self.wallpapers.files().map(PathBuf::from);
        let listed = self.playlist.files.iter().cloned();
        let extra = self.extra.iter().cloned().chain(shown).chain(listed);
        self.entries = library::scan(std::mem::take(&mut self.entries), extra);
        self.selected = keep
            .and_then(|k| self.entries.iter().position(|e| e.path == k))
            .or((!self.entries.is_empty()).then_some(0));
    }

    /// Picks up what the CLI or the TUI changed while the window was in the
    /// background.
    fn refresh(&mut self) {
        if self.save_at.is_none()
            && let Ok(config) = Config::load()
        {
            self.configured = config.wallpapers;
            self.playlist = config.playlist;
            self.update_showing();
            self.style = config.style;
            self.pause = config.pause;
            self.lock_screen = config.lock_screen;
            if let Some(p) = self.preview.as_mut() {
                p.renderer.set_style(self.style.resolve());
            }
        }
        self.screens = asciiwall_daemon::screens().unwrap_or_default();
        if self.target_screen().is_none() {
            self.target = None; // unplugged
        }
        self.rescan(None);
    }

    /// Works out what the screens show now, and when that changes.
    fn update_showing(&mut self) {
        let config = Config {
            wallpapers: self.configured.clone(),
            playlist: self.playlist.clone(),
            ..Default::default()
        };
        let now = config::unix_now();
        self.wallpapers = config.showing_at(now);
        self.switch_at = self.playlist.at(now).map(|(_, next)| next);
    }

    /// Puts `file` into the playlist, or takes it out.
    fn toggle_playlist(&mut self, file: PathBuf) {
        let name = file.file_stem().map(|n| n.to_string_lossy().into_owned());
        let name = name.unwrap_or_default();
        if let Some(i) = self.playlist.files.iter().position(|f| *f == file) {
            self.playlist.files.remove(i);
            self.info(format!("{name} left the playlist"));
        } else {
            self.playlist.files.push(file);
            let n = self.playlist.files.len();
            self.info(if n == 1 {
                format!("{name} is in the playlist; add more to take turns")
            } else {
                format!("{name} joined the playlist ({n} wallpapers)")
            });
        }
        self.update_showing();
        self.mark_dirty();
    }

    fn target_screen(&self) -> Option<&Screen> {
        let id = self.target.as_ref()?;
        self.screens.iter().find(|s| s.id == *id)
    }

    /// How many of the screens show `file`.
    fn screens_showing(&self, file: &Path) -> usize {
        let shows = |s: &&Screen| self.wallpapers.on(Some(&s.id)) == Some(file);
        self.screens.iter().filter(shows).count()
    }

    /// Whether `file` is already where "Set" would put it.
    fn is_set(&self, file: &Path) -> bool {
        match &self.target {
            Some(id) => self.wallpapers.on(Some(id)) == Some(file),
            None if self.screens.is_empty() => self.wallpapers.on(None) == Some(file),
            None => self.screens_showing(file) == self.screens.len(),
        }
    }

    fn selected_entry(&self) -> Option<&Entry> {
        self.selected.and_then(|i| self.entries.get(i))
    }

    fn select(&mut self, i: usize) {
        self.selected = Some(i);
        self.reveal_selected = true;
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
            config.playlist = self.playlist.clone();
            config.save()
        })();
        if let Err(e) = result {
            self.error(format!("Saving the settings failed: {e:#}"));
        }
    }

    /// Shows a file, or nothing, on the target screen or on all of them.
    fn set_wallpaper(&mut self, path: Option<PathBuf>) {
        let result = (|| -> Result<Wallpapers> {
            let mut config = Config::load()?;
            let file = path.as_ref().map(|p| p.canonicalize()).transpose()?;
            config.wallpapers.set(self.target.as_deref(), file);
            config.save()?;
            Ok(config.wallpapers)
        })();
        match result {
            Ok(wallpapers) => {
                self.configured = wallpapers;
                self.update_showing();
                let name = path.as_deref().and_then(Path::file_stem);
                let name = name.map(|n| n.to_string_lossy());
                let screen = self.target_screen().map(|s| &s.name);
                if screen.is_none() && !self.playlist.is_empty() {
                    return self
                        .info("Saved, but the playlist picks the wallpaper until you clear it");
                }
                self.info(match (name, screen) {
                    (Some(n), None) => format!("{n} is now your wallpaper"),
                    (Some(n), Some(screen)) => format!("{n} is now on {screen}"),
                    (None, None) => "Wallpaper turned off".into(),
                    (None, Some(screen)) => format!("Wallpaper turned off on {screen}"),
                });
            }
            Err(e) => self.error(format!("Could not change the wallpaper: {e:#}")),
        }
    }

    fn start_convert(&mut self, input: PathBuf) {
        if self.job.is_some() {
            self.error("Another file is still being converted");
            return;
        }
        if !input.is_file() {
            self.error(format!("There is no file {}", input.display()));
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
        self.toast = None;
    }

    /// Shows an `.asc` file; converts anything else.
    fn add(&mut self, path: PathBuf) {
        if !library::is_asc(&path) {
            return self.start_convert(path);
        }
        match path.canonicalize() {
            Ok(path) => {
                self.extra.push(path.clone());
                self.rescan(Some(path));
                self.reveal_selected = true;
            }
            Err(e) => self.error(format!("Cannot open {}: {e}", path.display())),
        }
    }

    /// Opens the system's file dialog.
    fn pick_file(&mut self, ctx: &egui::Context) {
        if self.picking.is_some() {
            return;
        }
        // Linux file dialogs match extensions case-sensitively.
        let extensions: Vec<String> = MEDIA
            .iter()
            .flat_map(|e| [e.to_string(), e.to_uppercase()])
            .collect();
        // Created here because macOS wants dialogs on the main thread;
        // waited for elsewhere to keep the window alive.
        let dialog = rfd::AsyncFileDialog::new()
            .set_title("Add a wallpaper")
            .add_filter("Videos and pictures", &extensions)
            .pick_file();
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let file = pollster::block_on(dialog);
            let _ = tx.send(file.map(|f| f.path().to_path_buf()));
            ctx.request_repaint();
        });
        self.picking = Some(rx);
    }

    /// Background work: the file dialog, conversions, pending saves.
    fn poll(&mut self) {
        let now = Instant::now();
        if self.save_at.is_some_and(|t| now >= t) {
            self.save_now();
        }
        if self.toast.as_ref().is_some_and(|t| now >= t.until) {
            self.toast = None;
        }
        if self.switch_at.is_some_and(|t| config::unix_now() >= t) {
            self.update_showing();
        }
        match self.picking.as_ref().map(|rx| rx.try_recv()) {
            None | Some(Err(mpsc::TryRecvError::Empty)) => {}
            Some(answer) => {
                self.picking = None;
                if let Ok(Some(path)) = answer {
                    self.add(path);
                }
            }
        }
        let Some(job) = &self.job else { return };
        match job.done.try_recv() {
            Ok(Ok(path)) => {
                let name = job.name.clone();
                self.job = None;
                self.rescan(Some(path));
                self.reveal_selected = true;
                self.info(format!("Added {name}"));
            }
            Ok(Err(e)) => {
                self.job = None;
                self.error(format!("Conversion failed: {e:#}"));
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.job = None;
                self.error("The conversion stopped unexpectedly");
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
                    ambient: Ambient::default(),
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
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_now();
    }
}

impl App {
    /// One frame of the whole window.
    fn show(&mut self, ui: &mut Ui) {
        self.poll();
        let ctx = ui.ctx().clone();
        self.input(&ctx);

        egui::Panel::right("settings")
            .exact_size(SETTINGS_WIDTH)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(theme::PANEL))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        egui::Frame::new()
                            .inner_margin(egui::Margin::symmetric(20, 22))
                            .show(ui, |ui| self.settings(ui));
                    });
            });
        self.sync_preview();
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::BASE))
            .show(ui, |ui| self.stage(ui));
        self.show_toast(&ctx);
        self.show_drop_target(&ctx);

        // Wake up for the next animation frame, a pending save, or a job.
        let now = Instant::now();
        let mut wake: Option<Duration> = None;
        let mut soon = |d: Duration| wake = Some(wake.map_or(d, |w| w.min(d)));
        if let Some(due) = self.preview.as_ref().and_then(|p| p.renderer.next_due()) {
            soon(due.saturating_duration_since(now));
        }
        let timers = [self.save_at, self.toast.as_ref().map(|t| t.until)];
        for at in timers.into_iter().flatten() {
            soon(at.saturating_duration_since(now));
        }
        if self.job.is_some() {
            soon(Duration::from_millis(100));
        }
        if let Some(t) = self.switch_at {
            soon(Duration::from_secs(t.saturating_sub(config::unix_now())));
        }
        if let Some(d) = wake {
            ctx.request_repaint_after(d);
        }
    }

    /// Dropped and pasted files, the keyboard, and coming back to the window.
    fn input(&mut self, ctx: &egui::Context) {
        let focused = ctx.input(|i| i.focused);
        if focused && !self.focused {
            self.refresh();
        }
        self.focused = focused;

        let dropped = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .find(|p| !p.as_os_str().is_empty())
        });
        if let Some(path) = dropped {
            self.add(path);
        }

        // Typing a number or operating a control takes the keyboard.
        if ctx.memory(|m| m.focused()).is_some() {
            return;
        }
        let pasted = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Paste(text) => Some(expand_home(text.trim())),
                _ => None,
            })
        });
        if let Some(path) = pasted {
            self.add(path);
        }
        // With a modifier they are somebody else's shortcuts.
        let pressed = |k| ctx.input(|i| i.modifiers.is_none() && i.key_pressed(k));
        if let Some(i) = self.selected {
            if pressed(Key::ArrowRight) && i + 1 < self.entries.len() {
                self.select(i + 1);
            } else if pressed(Key::ArrowLeft) && i > 0 {
                self.select(i - 1);
            } else if pressed(Key::Enter) {
                self.set_wallpaper(Some(self.entries[i].path.clone()));
            }
        }
    }
}

fn expand_home(text: &str) -> PathBuf {
    match text.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME")
            .map_or_else(|| PathBuf::from(text), |h| PathBuf::from(h).join(rest)),
        None => PathBuf::from(text),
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

    /// The whole window without a window: finds things by the names they have
    /// for assistive technology, and clicks them.
    struct Robot {
        ctx: egui::Context,
        app: App,
        time: f64,
        nodes: Vec<(String, egui::Rect)>,
    }

    impl Robot {
        fn new() -> Self {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            ctx.enable_accesskit();
            let mut robot = Robot {
                ctx,
                app: App::new(),
                time: 0.0,
                nodes: Vec::new(),
            };
            robot.settle();
            robot
        }

        fn frame(&mut self, events: Vec<egui::Event>) {
            // Slow enough that two clicks in a row are not a double click.
            self.time += 0.2;
            let input = egui::RawInput {
                // Tall enough that the whole settings panel shows without
                // scrolling, so the robot can click every row.
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1240.0, 1500.0),
                )),
                time: Some(self.time),
                events,
                focused: true,
                ..Default::default()
            };
            let mut out = self.ctx.run_ui(input, |ui| self.app.show(ui));
            out.textures_delta.clear();
            // Debug builds paint a complaint when two widgets share an id.
            for s in &out.shapes {
                if let egui::Shape::Text(t) = &s.shape {
                    assert!(!t.galley.text().contains('🔥'), "{}", t.galley.text());
                }
            }
            let tree = out.platform_output.accesskit_update.expect("enabled");
            self.nodes = tree
                .nodes
                .iter()
                // A slider and the text next to it have the same name.
                .filter(|(_, n)| n.role() != egui::Role::Label)
                .filter_map(|(_, n)| {
                    let b = n.bounds()?;
                    let rect = egui::Rect::from_min_max(
                        egui::pos2(b.x0 as f32, b.y0 as f32),
                        egui::pos2(b.x1 as f32, b.y1 as f32),
                    );
                    Some((n.label().or(n.value())?.to_string(), rect))
                })
                .collect();
        }

        fn settle(&mut self) {
            for _ in 0..4 {
                self.frame(vec![]);
            }
        }

        fn shows(&self, name: &str) -> bool {
            self.nodes.iter().any(|(n, _)| n == name)
        }

        fn click(&mut self, name: &str, times: usize) {
            let found = self.nodes.iter().find(|(n, _)| n == name);
            let Some(at) = found.map(|(_, r)| r.center()) else {
                panic!("no {name:?} among {:?}", self.nodes);
            };
            let button = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            self.frame(vec![egui::Event::PointerMoved(at)]);
            for _ in 0..times {
                self.time -= 0.15;
                self.frame(vec![button(true)]);
                self.time -= 0.15;
                self.frame(vec![button(false)]);
            }
            self.time += 1.0;
            self.settle();
        }

        fn key(&mut self, key: Key) {
            let event = |pressed| egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            };
            self.frame(vec![event(true)]);
            self.frame(vec![event(false)]);
            self.settle();
        }

        fn selected(&self) -> &str {
            &self.app.selected_entry().unwrap().name
        }
    }

    fn write_wallpaper(path: &std::path::Path) {
        let header = asciiwall_core::Header {
            cols: 4,
            rows: 2,
            fps_num: 10,
            fps_den: 1,
            frame_count: 0,
            charset: asciiwall_core::DEFAULT_CHARSET.into(),
        };
        let mut w = asciiwall_core::Writer::create(path, header, 3).unwrap();
        w.push(&[9, 200, 100, 50].repeat(8)).unwrap();
        w.finish().unwrap();
    }

    /// The one test that uses the config file, because it is found through
    /// the environment, which all tests share.
    #[test]
    fn wallpapers_are_browsed_set_and_styled() {
        let root = std::env::temp_dir().join(format!("asciiwall-gui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("data/asciiwall")).unwrap();
        let root = root.canonicalize().unwrap();
        let file = |name: &str| root.join("data/asciiwall").join(name).with_extension("asc");
        // SAFETY: the other tests only read the environment through std,
        // which locks it.
        unsafe {
            std::env::set_var("XDG_CONFIG_HOME", root.join("config"));
            std::env::set_var("XDG_DATA_HOME", root.join("data"));
        }
        let wallpaper = || Config::load().unwrap().wallpapers.default;

        // Nothing there yet.
        let mut robot = Robot::new();
        assert!(robot.shows("Choose a file…"));
        for name in ["one", "two", "three"] {
            write_wallpaper(&file(name));
        }
        robot.app.refresh();
        robot.settle();
        assert_eq!(robot.selected(), "one");
        assert!(!robot.shows("Choose a file…"));

        // By mouse...
        robot.click("two", 1);
        assert_eq!((robot.selected(), wallpaper()), ("two", None));
        robot.click("Set as wallpaper", 1);
        assert_eq!(wallpaper(), Some(file("two")));
        robot.click("three", 2);
        assert_eq!(wallpaper(), Some(file("three")));
        robot.click("Turn off", 1);
        assert_eq!(wallpaper(), None);
        // ...and by keyboard: sorted by name, "three" is before "two".
        robot.key(Key::ArrowRight);
        robot.key(Key::ArrowRight);
        robot.key(Key::Enter);
        assert_eq!(wallpaper(), Some(file("two")));

        // Style and pause, saved shortly after the change.
        robot.click("Plain", 1);
        robot.click("On battery", 1);
        robot.click("Ripple", 1); // the middle of its slider
        robot.app.save_now();
        let config = Config::load().unwrap();
        assert_eq!(config.style.background, Some(0.0));
        assert_eq!(config.style.ripple, Some(0.5));
        assert_eq!(config.pause.battery, Some(false));
        robot.click("Reset all", 1);
        robot.app.save_now();
        assert!(Config::load().unwrap().style.is_empty());

        // A playlist: two files take turns, the first one shows now.
        let playlist = || Config::load().unwrap().playlist;
        robot.click("three", 1);
        robot.click("Add to playlist", 1);
        robot.click("two", 1);
        robot.click("Add to playlist", 1);
        robot.click("Shuffle", 1);
        robot.app.save_now();
        let list = playlist();
        assert_eq!(list.files, [file("three"), file("two")]);
        assert_eq!(list.shuffle, Some(true));
        let now = config::unix_now();
        let on = list.at(now).unwrap().0.to_path_buf();
        assert_eq!(robot.app.wallpapers.default, Some(on));
        assert!(robot.shows("Change every"));
        robot.click("Remove from playlist", 1);
        robot.app.save_now();
        assert_eq!(playlist().files, [file("three")]);
        robot.click("Clear", 1);
        robot.app.save_now();
        assert!(playlist().is_empty());
        assert_eq!(robot.app.wallpapers.default, Some(file("two")));

        // Changes made elsewhere show up; missing files are reported.
        std::fs::remove_file(file("one")).unwrap();
        robot.app.refresh();
        assert_eq!(robot.app.entries.len(), 2);
        assert_eq!(robot.selected(), "two");
        robot.app.add(root.join("missing.mp4"));
        assert!(robot.app.toast.as_ref().is_some_and(|t| t.error));
        robot.settle();
        robot.click("Dismiss", 1);
        assert!(robot.app.toast.is_none());
        // A file from elsewhere is shown without copying it.
        let outside = root.join("outside.asc");
        write_wallpaper(&outside);
        robot.app.add(outside);
        robot.settle();
        assert_eq!(robot.selected(), "outside");

        // A conversion takes the place of "Add" until its file is there.
        let (tx, done) = mpsc::channel();
        robot.app.job = Some(Job {
            name: "clip.mp4".into(),
            frames: Arc::new(AtomicU32::new(12)),
            done,
        });
        robot.settle();
        assert!(!robot.shows("Add a wallpaper"));
        write_wallpaper(&file("clip"));
        tx.send(Ok(file("clip"))).unwrap();
        robot.settle();
        assert!(robot.shows("Add a wallpaper"));
        assert_eq!(robot.selected(), "clip");

        // Two screens: a portrait one gets a wallpaper of its own.
        assert!(!robot.shows("Tall"), "one screen needs no choice");
        let screen = |name: &str, x, width, height| Screen {
            id: format!("id of {name}"),
            name: name.into(),
            x,
            y: 0,
            width,
            height,
        };
        robot.app.screens = vec![
            screen("Wide", 0, 2560, 1440),
            screen("Tall", 2560, 1440, 2560),
        ];
        robot.settle();
        robot.click("Set on all screens", 1);
        robot.click("Tall", 1);
        robot.click("two", 1);
        robot.click("Set on this screen", 1);
        let shown = |screen| {
            let w = Config::load().unwrap().wallpapers;
            w.on(Some(&format!("id of {screen}"))).map(PathBuf::from)
        };
        assert_eq!(shown("Wide"), Some(file("clip")));
        assert_eq!(shown("Tall"), Some(file("two")));
        assert_eq!(robot.app.screens_showing(&file("two")), 1);
        robot.click("Turn off", 1);
        assert_eq!((shown("Tall"), shown("Wide")), (None, Some(file("clip"))));
        // A second click is for all screens again.
        robot.click("Tall", 1);
        assert_eq!(robot.app.target, None);
        robot.click("Set on all screens", 1);
        assert_eq!(shown("Tall"), Some(file("two")));
        assert_eq!(shown("Wide"), Some(file("two")));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
