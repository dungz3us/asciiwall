//! asciiwall-tui: browse, preview, set and style wallpapers from the terminal.
//!
//! It only edits `config.toml` (and converts files into the data directory),
//! exactly like the `asciiwall` CLI, so whatever runs the wallpaper picks the
//! changes up the same way. The preview applies the tint, fade and bold of
//! the current style; the animated effects only show on the desktop.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use asciiwall_config::{
    self as config, Config, FPS_LIMITS, OnBattery, PauseConfig, Style as WallStyle, StyleConfig,
};
use asciiwall_convert::{Options, SIZES, nearest_size, sources, wanted_cols};
use asciiwall_core::{CELL_BYTES, Header, Reader};
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, List, ListItem, ListState, Paragraph};
use ratatui::{DefaultTerminal, Frame};

/// Style edits are saved this long after the last key press, so holding an
/// arrow key does not restart the wallpaper on every step.
const SAVE_DELAY: Duration = Duration::from_millis(400);

fn main() -> Result<()> {
    let mut app = App::new()?;
    let mut terminal = ratatui::init();
    let result = app.run(&mut terminal);
    ratatui::restore();
    let saved = app.save_style_now();
    result.and(saved)
}

/// One adjustable style setting.
struct Field {
    name: &'static str,
    min: f32,
    max: f32,
    step: f32,
    unit: &'static str,
}

const FIELDS: [Field; 11] = [
    Field {
        name: "background",
        min: 0.0,
        max: 1.0,
        step: 0.05,
        unit: "",
    },
    Field {
        name: "fade",
        min: 0.0,
        max: 1.0,
        step: 0.05,
        unit: "",
    },
    Field {
        name: "bold above",
        min: 0.0,
        max: 1.05,
        step: 0.05,
        unit: "",
    },
    Field {
        name: "flicker",
        min: 0.0,
        max: 1.0,
        step: 0.1,
        unit: "",
    },
    Field {
        name: "ripple",
        min: 0.0,
        max: 1.0,
        step: 0.1,
        unit: "",
    },
    Field {
        name: "glitch",
        min: 0.0,
        max: 1.0,
        step: 0.1,
        unit: "",
    },
    Field {
        name: "reveal",
        min: 0.0,
        max: 10.0,
        step: 0.5,
        unit: "s",
    },
    Field {
        name: "mouse",
        min: 0.0,
        max: 40.0,
        step: 2.0,
        unit: "cells",
    },
    Field {
        name: "rain",
        min: 0.0,
        max: 1.0,
        step: 0.1,
        unit: "",
    },
    Field {
        name: "audio",
        min: 0.0,
        max: 1.0,
        step: 0.1,
        unit: "",
    },
    Field {
        name: "clock",
        min: 0.0,
        max: 0.8,
        step: 0.05,
        unit: "",
    },
];
const BOLD_FIELD: usize = 2;

/// Rows under the style fields that step through a few choices.
const CHOICES: [&str; 3] = ["when covered", "on battery", "max fps"];
/// Rows in the Style panel.
const ROWS: usize = FIELDS.len() + CHOICES.len() + 1;
/// The last row: the letter size of conversions.
const SIZE_ROW: usize = ROWS - 1;

/// The settings behind [`CHOICES`].
#[derive(Clone, Copy, Default)]
struct Power {
    pause: PauseConfig,
    max_fps: Option<u16>,
}

impl Power {
    /// The value of row `i`.
    fn show(&self, i: usize) -> String {
        let p = self.pause.resolve();
        match i {
            0 if p.covered => "pause".into(),
            0 => "play".into(),
            1 => match p.battery {
                OnBattery::Pause => "pause".into(),
                OnBattery::Slow(fps) => format!("{fps} fps"),
                OnBattery::Play => "play".into(),
            },
            _ => self.max_fps.map_or("no limit".into(), |n| n.to_string()),
        }
    }

    /// Whether row `i` differs from "not set".
    fn custom(&self, i: usize) -> bool {
        match i {
            0 => self.pause.covered.is_some(),
            1 => self.pause.battery.is_some() || self.pause.battery_fps.is_some(),
            _ => self.max_fps.is_some(),
        }
    }

    fn reset(&mut self, i: usize) {
        match i {
            0 => self.pause.covered = None,
            1 => self.pause.set_battery(None),
            _ => self.max_fps = None,
        }
    }

    /// The next (or previous) choice of row `i`, around and around.
    fn step(&mut self, i: usize, back: bool) {
        let p = self.pause.resolve();
        let turn = |at: usize, n: usize| (at + if back { n - 1 } else { 1 }) % n;
        match i {
            0 => self.pause.covered = Some(!p.covered),
            1 => {
                let slow = match p.battery {
                    OnBattery::Slow(fps) => fps,
                    _ => OnBattery::SLOW_FPS,
                };
                let all = [OnBattery::Pause, OnBattery::Slow(slow), OnBattery::Play];
                let at = all.iter().position(|b| *b == p.battery).unwrap_or(0);
                self.pause.set_battery(Some(all[turn(at, all.len())]));
            }
            _ => {
                // 0 = no limit; a limit of its own counts as the next lower one.
                let at = self.max_fps.map_or(0, |fps| {
                    let i = FPS_LIMITS.iter().position(|l| *l <= fps);
                    i.unwrap_or(FPS_LIMITS.len() - 1) + 1
                });
                let to = turn(at, FPS_LIMITS.len() + 1);
                self.max_fps = to.checked_sub(1).map(|i| FPS_LIMITS[i]);
            }
        }
    }
}

fn slot(c: &mut StyleConfig, i: usize) -> &mut Option<f32> {
    match i {
        0 => &mut c.background,
        1 => &mut c.fade,
        2 => &mut c.bold_above,
        3 => &mut c.flicker,
        4 => &mut c.ripple,
        5 => &mut c.glitch,
        6 => &mut c.reveal,
        7 => &mut c.mouse,
        8 => &mut c.rain,
        9 => &mut c.audio,
        _ => &mut c.clock,
    }
}

fn value(s: &WallStyle, i: usize) -> f32 {
    [
        s.background,
        s.fade,
        s.bold_above,
        s.flicker,
        s.ripple,
        s.glitch,
        s.reveal,
        s.mouse,
        s.rain,
        s.audio,
        s.clock,
    ][i]
}

/// A wallpaper file on disk.
struct Entry {
    path: PathBuf,
    name: String,
    header: Option<Header>,
    bytes: u64,
}

impl Entry {
    fn load(path: PathBuf) -> Self {
        let name = path.file_stem().map_or_else(
            || path.display().to_string(),
            |s| s.to_string_lossy().into(),
        );
        let header = Reader::open(&path).ok().map(|r| r.header().clone());
        let bytes = std::fs::metadata(&path).map_or(0, |m| m.len());
        Entry {
            path,
            name,
            header,
            bytes,
        }
    }
}

/// Plays the selected file in the preview pane.
struct Preview {
    path: PathBuf,
    reader: Reader,
    glyphs: Vec<char>,
    frame_time: Duration,
    next: Instant,
}

impl Preview {
    fn open(path: &Path) -> Result<Self> {
        let mut reader = Reader::open(path)?;
        reader.next_frame()?.context("file has no frames")?;
        let header = reader.header();
        Ok(Preview {
            path: path.to_owned(),
            glyphs: header.glyphs(),
            frame_time: Duration::from_secs_f64(1.0 / header.fps().clamp(0.1, 240.0)),
            next: Instant::now(),
            reader,
        })
    }

    fn animated(&self) -> bool {
        self.reader.header().frame_count > 1
    }

    fn next_due(&self) -> Option<Instant> {
        self.animated().then_some(self.next)
    }

    fn advance(&mut self, now: Instant) -> Result<()> {
        if !self.animated() {
            return Ok(());
        }
        if now.duration_since(self.next) > Duration::from_secs(1) {
            self.next = now; // far behind: skip ahead instead of catching up
        }
        while now >= self.next {
            if self.reader.next_frame()?.is_none() {
                self.reader.rewind()?;
                self.reader.next_frame()?;
            }
            self.next += self.frame_time;
        }
        Ok(())
    }

    /// Draws the frame scaled into `area`, centered, styled like the wallpaper.
    fn draw(&self, buf: &mut Buffer, area: Rect, style: WallStyle) {
        let h = self.reader.header();
        let (cols, rows) = (h.cols as usize, h.rows as usize);
        if area.width == 0 || area.height == 0 || cols == 0 || rows == 0 {
            return;
        }
        let scale = (area.width as f32 / cols as f32).min(area.height as f32 / rows as f32);
        let w = ((cols as f32 * scale).round() as u16).clamp(1, area.width);
        let ht = ((rows as f32 * scale).round() as u16).clamp(1, area.height);
        let (ox, oy) = (
            area.x + (area.width - w) / 2,
            area.y + (area.height - ht) / 2,
        );
        let frame = self.reader.frame();
        let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
        for y in 0..ht {
            let row = (((y as f32 + 0.5) / scale) as usize).min(rows - 1);
            for x in 0..w {
                let col = (((x as f32 + 0.5) / scale) as usize).min(cols - 1);
                let i = (row * cols + col) * CELL_BYTES;
                let [glyph, r, g, b] = [frame[i], frame[i + 1], frame[i + 2], frame[i + 3]];
                let rgb = [r, g, b].map(|v| v as f32 / 255.0);
                let luma = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
                let back = rgb.map(|v| v * style.background);
                let opacity = 1.0 - style.fade * (1.0 - luma);
                let fore = [0, 1, 2].map(|c| mix(back[c], rgb[c], opacity));
                let to_color = |c: [f32; 3]| {
                    let [r, g, b] = c.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
                    Color::Rgb(r, g, b)
                };
                let mut cell_style = Style::new().fg(to_color(fore)).bg(to_color(back));
                if luma >= style.bold_above {
                    cell_style = cell_style.add_modifier(Modifier::BOLD);
                }
                let ch = self.glyphs.get(glyph as usize).copied().unwrap_or(' ');
                buf[(ox + x, oy + y)].set_char(ch).set_style(cell_style);
            }
        }
    }
}

/// A conversion running on a background thread.
struct Job {
    name: String,
    /// It replaces a file of the list.
    again: bool,
    frames: Arc<AtomicU32>,
    done: mpsc::Receiver<Result<PathBuf>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Focus {
    Files,
    Style,
}

struct App {
    entries: Vec<Entry>,
    list: ListState,
    preview: Option<Preview>,
    /// The `[style]` table as saved, with the user's edits.
    style: StyleConfig,
    /// The `[pause]` table and `max_fps`, likewise.
    power: Power,
    /// Width in characters of conversions; unset = the default.
    cols: Option<u16>,
    field: usize,
    focus: Focus,
    /// The wallpapers on any screen now, to mark them in the list.
    current: Vec<PathBuf>,
    /// The files that take turns, numbered in the list.
    playlist: Vec<PathBuf>,
    /// Text being typed for "convert", when the prompt is open.
    input: Option<String>,
    /// The file to convert again from what is typed, if not a new one.
    again: Option<PathBuf>,
    job: Option<Job>,
    save_at: Option<Instant>,
    status: Option<(String, bool)>,
}

impl App {
    fn new() -> Result<Self> {
        let config = Config::load()?;
        let mut app = App {
            entries: Vec::new(),
            list: ListState::default(),
            preview: None,
            style: config.style,
            power: Power {
                pause: config.pause,
                max_fps: config.max_fps,
            },
            cols: config.cols,
            field: 0,
            focus: Focus::Files,
            current: config.showing().files().map(PathBuf::from).collect(),
            playlist: config.playlist.files,
            input: None,
            again: None,
            job: None,
            save_at: None,
            status: None,
        };
        app.rescan(app.current.first().cloned());
        Ok(app)
    }

    /// Lists the data directory (plus the current wallpapers, wherever they are)
    /// and selects `select` if present.
    fn rescan(&mut self, select: Option<PathBuf>) {
        let mut paths: Vec<PathBuf> = config::data_dir()
            .ok()
            .and_then(|dir| std::fs::read_dir(dir).ok())
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("asc")))
            .collect();
        for cur in self.current.iter().chain(&self.playlist) {
            if cur.exists() && !paths.contains(cur) {
                paths.push(cur.clone());
            }
        }
        paths.sort();
        self.entries = paths.into_iter().map(Entry::load).collect();
        let index = select
            .and_then(|s| self.entries.iter().position(|e| e.path == s))
            .or(self.list.selected())
            .unwrap_or(0)
            .min(self.entries.len().saturating_sub(1));
        self.select(index);
    }

    fn select(&mut self, index: usize) {
        if self.entries.is_empty() {
            self.list.select(None);
            self.preview = None;
            return;
        }
        self.list.select(Some(index));
        let path = &self.entries[index].path;
        if self.preview.as_ref().is_some_and(|p| &p.path == path) {
            return;
        }
        self.preview = match Preview::open(path) {
            Ok(p) => Some(p),
            Err(e) => {
                self.error(format!("{}: {e:#}", path.display()));
                None
            }
        };
    }

    fn info(&mut self, msg: impl Into<String>) {
        self.status = Some((msg.into(), false));
    }

    fn error(&mut self, msg: impl Into<String>) {
        self.status = Some((msg.into(), true));
    }

    fn run(&mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        loop {
            terminal.draw(|f| self.draw(f))?;
            let now = Instant::now();
            let mut wait = Duration::from_millis(500);
            if let Some(due) = self.preview.as_ref().and_then(Preview::next_due) {
                wait = wait.min(due.saturating_duration_since(now));
            }
            if self.job.is_some() || self.save_at.is_some() {
                wait = wait.min(Duration::from_millis(100));
            }
            if event::poll(wait)?
                && let Event::Key(key) = event::read()?
                && key.kind == KeyEventKind::Press
                && self.key(key)
            {
                return Ok(());
            }
            self.tick(Instant::now());
        }
    }

    fn tick(&mut self, now: Instant) {
        if let Some(p) = self.preview.as_mut()
            && let Err(e) = p.advance(now)
        {
            self.preview = None;
            self.error(format!("preview stopped: {e:#}"));
        }
        if self.save_at.is_some_and(|t| now >= t)
            && let Err(e) = self.save_style_now()
        {
            self.error(format!("saving the style: {e:#}"));
        }
        if let Some(job) = &self.job {
            match job.done.try_recv() {
                Ok(Ok(path)) => {
                    let (name, again) = (job.name.clone(), job.again);
                    self.job = None;
                    self.preview = None; // it may show the file as it was
                    self.reload_desktop(&path);
                    self.rescan(Some(path));
                    self.info(if again {
                        format!("converted {name} again")
                    } else {
                        format!("converted {name}; Enter sets it as wallpaper")
                    });
                }
                Ok(Err(e)) => {
                    self.job = None;
                    self.error(format!("conversion failed: {e:#}"));
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.job = None;
                    self.error("conversion stopped unexpectedly");
                }
            }
        }
    }

    /// Handles a key; returns true to quit.
    fn key(&mut self, key: KeyEvent) -> bool {
        if let Some(text) = self.input.as_mut() {
            match key.code {
                KeyCode::Esc => {
                    self.input = None;
                    self.again = None;
                }
                KeyCode::Enter => {
                    let text = self.input.take().unwrap_or_default();
                    let again = self.again.take();
                    self.convert_typed(text.trim(), again);
                }
                KeyCode::Backspace => {
                    text.pop();
                }
                KeyCode::Char(c) => text.push(c),
                _ => {}
            }
            return false;
        }

        let ctrl_c =
            key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c');
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => return true,
            _ if ctrl_c => return true,
            KeyCode::Tab | KeyCode::BackTab => {
                self.focus = match self.focus {
                    Focus::Files => Focus::Style,
                    Focus::Style => Focus::Files,
                };
            }
            KeyCode::Char('c') => {
                if self.job.is_some() {
                    self.error("a conversion is already running");
                } else {
                    self.input = Some(String::new());
                }
            }
            KeyCode::Char('a') => self.convert_again(),
            KeyCode::Char('u') => self.set_wallpaper(None),
            KeyCode::Char('p') => {
                if let Some(e) = self.list.selected().and_then(|i| self.entries.get(i)) {
                    let path = e.path.clone();
                    self.toggle_playlist(path);
                }
            }
            KeyCode::Char('r') => {
                self.rescan(None);
                self.info("list refreshed");
            }
            _ => match self.focus {
                Focus::Files => self.files_key(key.code),
                Focus::Style => self.style_key(key.code),
            },
        }
        false
    }

    fn files_key(&mut self, code: KeyCode) {
        let n = self.entries.len();
        let i = self.list.selected().unwrap_or(0);
        match code {
            KeyCode::Up | KeyCode::Char('k') if n > 0 => self.select((i + n - 1) % n),
            KeyCode::Down | KeyCode::Char('j') if n > 0 => self.select((i + 1) % n),
            KeyCode::Enter => {
                if let Some(e) = self.list.selected().and_then(|i| self.entries.get(i)) {
                    let path = e.path.clone();
                    self.set_wallpaper(Some(path));
                }
            }
            KeyCode::Right | KeyCode::Char('l') => self.focus = Focus::Style,
            _ => {}
        }
    }

    fn style_key(&mut self, code: KeyCode) {
        let n = ROWS;
        let choice = self
            .field
            .checked_sub(FIELDS.len())
            .filter(|t| *t < CHOICES.len());
        match code {
            KeyCode::Up | KeyCode::Char('k') => self.field = (self.field + n - 1) % n,
            KeyCode::Down | KeyCode::Char('j') => self.field = (self.field + 1) % n,
            KeyCode::Left
            | KeyCode::Char('h')
            | KeyCode::Right
            | KeyCode::Char('l')
            | KeyCode::Enter
            | KeyCode::Char(' ')
                if let Some(t) = choice =>
            {
                let back = matches!(code, KeyCode::Left | KeyCode::Char('h'));
                self.power.step(t, back);
                self.save_at = Some(Instant::now() + SAVE_DELAY);
            }
            KeyCode::Left | KeyCode::Char('h') => self.nudge(-1.0),
            KeyCode::Right | KeyCode::Char('l') => self.nudge(1.0),
            KeyCode::Char('d') => {
                match choice {
                    _ if self.field == SIZE_ROW => self.cols = None,
                    Some(t) => self.power.reset(t),
                    None => *slot(&mut self.style, self.field) = None,
                }
                self.save_at = Some(Instant::now() + SAVE_DELAY);
            }
            _ => {}
        }
    }

    fn nudge(&mut self, dir: f32) {
        if self.field == SIZE_ROW {
            let i = nearest_size(wanted_cols(self.cols));
            let i = if dir > 0.0 {
                (i + 1).min(SIZES.len() - 1)
            } else {
                i.saturating_sub(1)
            };
            self.cols = Some(SIZES[i]);
            self.save_at = Some(Instant::now() + SAVE_DELAY);
            return;
        }
        let f = &FIELDS[self.field];
        let current = value(&self.style.resolve(), self.field).min(f.max);
        let mut v = ((current + dir * f.step) / f.step).round() * f.step;
        v = v.clamp(f.min, f.max);
        if self.field == BOLD_FIELD && v > 1.0 {
            v = WallStyle::PLAIN.bold_above; // "never"
        }
        *slot(&mut self.style, self.field) = Some(v);
        self.save_at = Some(Instant::now() + SAVE_DELAY);
    }

    fn save_style_now(&mut self) -> Result<()> {
        if self.save_at.take().is_none() {
            return Ok(());
        }
        let mut config = Config::load()?;
        config.style = self.style;
        config.pause = self.power.pause;
        config.max_fps = self.power.max_fps;
        config.cols = self.cols;
        config.save()
    }

    /// Writes the config if `file` is on a screen, which makes the desktop
    /// load it again.
    fn reload_desktop(&mut self, file: &Path) {
        let result = Config::load().and_then(|config| {
            if config.showing().files().any(|f| f == file) {
                config.save()?;
            }
            Ok(())
        });
        if let Err(e) = result {
            self.error(format!("{e:#}"));
        }
    }

    fn set_wallpaper(&mut self, path: Option<PathBuf>) {
        let result = (|| -> Result<Config> {
            let mut config = Config::load()?;
            let file = path.as_ref().map(|p| p.canonicalize()).transpose()?;
            config.wallpapers.set(None, file);
            config.save()?;
            Ok(config)
        })();
        match result {
            Err(e) => self.error(format!("{e:#}")),
            Ok(config) => {
                self.current = config.showing().files().map(PathBuf::from).collect();
                self.info(match path {
                    _ if !config.playlist.is_empty() => {
                        "saved, but the playlist picks the wallpaper until it is empty"
                    }
                    Some(_) => "wallpaper set; the desktop updates in a moment",
                    None => "wallpaper removed",
                });
            }
        }
    }

    /// Puts `path` into the playlist, or takes it out.
    fn toggle_playlist(&mut self, path: PathBuf) {
        let result = (|| -> Result<(Config, bool)> {
            let mut config = Config::load()?;
            let file = path.canonicalize()?;
            let files = &mut config.playlist.files;
            let added = match files.iter().position(|f| *f == file) {
                Some(i) => {
                    files.remove(i);
                    false
                }
                None => {
                    files.push(file);
                    true
                }
            };
            config.save()?;
            Ok((config, added))
        })();
        match result {
            Err(e) => self.error(format!("{e:#}")),
            Ok((config, added)) => {
                self.current = config.showing().files().map(PathBuf::from).collect();
                self.playlist = config.playlist.files;
                let n = self.playlist.len();
                let minutes = config
                    .playlist
                    .every
                    .unwrap_or(asciiwall_config::Playlist::DEFAULT_MINUTES);
                self.info(match (added, n) {
                    (true, 1) => "added to the playlist; add another to take turns".into(),
                    (true, n) => format!("added: {n} wallpapers take turns every {minutes} min"),
                    (false, 0) => "removed; the playlist is empty".into(),
                    (false, n) => format!("removed: {n} left in the playlist"),
                });
            }
        }
    }

    /// Converts the selected file again in the chosen letter size. Asks for
    /// the original when it is not known or gone.
    fn convert_again(&mut self) {
        let Some(e) = self.list.selected().and_then(|i| self.entries.get(i)) else {
            return;
        };
        let asc = e.path.clone();
        if self.job.is_some() {
            return self.error("a conversion is already running");
        }
        match sources::recall(&asc).filter(|s| s.input.is_file()) {
            Some(s) => self.start_convert(s.input, Some(asc)),
            None => {
                self.again = Some(asc);
                self.input = Some(String::new());
            }
        }
    }

    /// Converts the file typed at the prompt.
    fn convert_typed(&mut self, text: &str, again: Option<PathBuf>) {
        if text.is_empty() {
            return;
        }
        let input = match text.strip_prefix("~/") {
            Some(rest) => std::env::var_os("HOME")
                .map_or_else(|| PathBuf::from(text), |h| PathBuf::from(h).join(rest)),
            None => PathBuf::from(text),
        };
        if !input.is_file() {
            self.error(format!("{} is not a file", input.display()));
            return;
        }
        self.start_convert(input, again);
    }

    /// Converts `input` into the data directory, or over the file `again`.
    fn start_convert(&mut self, input: PathBuf, again: Option<PathBuf>) {
        let name = input.file_name().map_or_else(
            || input.display().to_string(),
            |n| n.to_string_lossy().into(),
        );
        let cols = wanted_cols(self.cols);
        let opts = match &again {
            Some(asc) => sources::options_again(asc, cols),
            None => Options::default().resized(cols),
        };
        let replaces = again.is_some();
        let frames = Arc::new(AtomicU32::new(0));
        let (tx, done) = mpsc::channel();
        let counter = frames.clone();
        std::thread::spawn(move || {
            let result = (|| -> Result<PathBuf> {
                let output = match again {
                    Some(asc) => asc,
                    None => {
                        let dir = config::data_dir()?;
                        std::fs::create_dir_all(&dir)?;
                        let stem = input.file_stem().context("input has no file name")?;
                        dir.join(stem).with_extension("asc")
                    }
                };
                asciiwall_convert::convert(&input, &output, &opts, |n| {
                    counter.store(n, Ordering::Relaxed)
                })?;
                // Without it "convert again" just asks for the file.
                let _ = sources::remember(&output, &input, &opts);
                Ok(output)
            })();
            let _ = tx.send(result);
        });
        self.job = Some(Job {
            name,
            again: replaces,
            frames,
            done,
        });
        self.status = None;
    }

    // ---- drawing ----

    fn draw(&mut self, f: &mut Frame) {
        let [main, bottom] =
            Layout::vertical([Constraint::Min(5), Constraint::Length(1)]).areas(f.area());
        let [left, right] =
            Layout::horizontal([Constraint::Length(38), Constraint::Min(20)]).areas(main);
        let [files, style] =
            Layout::vertical([Constraint::Min(4), Constraint::Length(ROWS as u16 + 2)]).areas(left);

        self.draw_files(f, files);
        self.draw_style(f, style);
        self.draw_preview(f, right);
        self.draw_bottom(f, bottom);
    }

    fn block(&self, title: &str, focused: bool) -> Block<'static> {
        let color = if focused {
            Color::Cyan
        } else {
            Color::DarkGray
        };
        Block::bordered()
            .title(format!(" {title} "))
            .border_style(Style::new().fg(color))
    }

    fn draw_files(&mut self, f: &mut Frame, area: Rect) {
        let items: Vec<ListItem> = self
            .entries
            .iter()
            .map(|e| {
                let active = self.current.contains(&e.path);
                let mark = if active {
                    Span::styled("● ", Style::new().fg(Color::Green))
                } else {
                    Span::raw("  ")
                };
                let number = match self.playlist.iter().position(|p| *p == e.path) {
                    Some(i) => Span::styled(format!("{} ", i + 1), Style::new().fg(Color::Cyan)),
                    None => Span::raw(""),
                };
                let name = if e.header.is_some() {
                    Span::raw(e.name.clone())
                } else {
                    Span::styled(
                        format!("{} (unreadable)", e.name),
                        Style::new().fg(Color::Red),
                    )
                };
                ListItem::new(Line::from(vec![mark, number, name]))
            })
            .collect();
        let empty = items.is_empty();
        let list = List::new(items)
            .block(self.block("Wallpapers", self.focus == Focus::Files))
            .highlight_style(Style::new().add_modifier(Modifier::REVERSED))
            .highlight_symbol("▶");
        f.render_stateful_widget(list, area, &mut self.list);
        if empty {
            let hint = Paragraph::new("No wallpapers yet.\nPress c to convert a\nvideo or image.")
                .style(Style::new().fg(Color::DarkGray));
            f.render_widget(hint, area.inner(ratatui::layout::Margin::new(2, 1)));
        }
    }

    fn draw_style(&self, f: &mut Frame, area: Rect) {
        let focused = self.focus == Focus::Style;
        let resolved = self.style.resolve();
        let mut lines: Vec<Line> = FIELDS
            .iter()
            .enumerate()
            .map(|(i, field)| {
                let v = value(&resolved, i);
                let text = if i == BOLD_FIELD && v > 1.0 {
                    "never".to_string()
                } else if v <= 0.0 && i >= 3 {
                    "off".to_string()
                } else if field.unit.is_empty() {
                    format!("{v:.2}")
                } else {
                    format!("{v:.1} {}", field.unit)
                };
                let filled = ((v.min(field.max) / field.max) * 8.0).round() as usize;
                let bar = format!(
                    "{}{}",
                    "█".repeat(filled.min(8)),
                    "░".repeat(8 - filled.min(8))
                );
                let mut copy = self.style;
                let custom = slot(&mut copy, i).is_some();
                let name_style = if focused && i == self.field {
                    Style::new().add_modifier(Modifier::REVERSED)
                } else {
                    Style::new()
                };
                Line::from(vec![
                    Span::styled(format!("{:<11}", field.name), name_style),
                    Span::raw(" "),
                    Span::styled(bar, Style::new().fg(Color::Cyan)),
                    Span::raw(" "),
                    Span::styled(
                        text,
                        if custom {
                            Style::new()
                        } else {
                            Style::new().fg(Color::DarkGray)
                        },
                    ),
                ])
            })
            .collect();
        for (t, name) in CHOICES.iter().enumerate() {
            let name_style = if focused && self.field == FIELDS.len() + t {
                Style::new().add_modifier(Modifier::REVERSED)
            } else {
                Style::new()
            };
            let value_style = if self.power.custom(t) {
                Style::new()
            } else {
                Style::new().fg(Color::DarkGray)
            };
            lines.push(Line::from(vec![
                Span::styled(format!("{name:<15}"), name_style),
                Span::raw("      "),
                Span::styled(self.power.show(t), value_style),
            ]));
        }
        let name_style = if focused && self.field == SIZE_ROW {
            Style::new().add_modifier(Modifier::REVERSED)
        } else {
            Style::new()
        };
        let cols = wanted_cols(self.cols);
        let filled = 8 * nearest_size(cols) / (SIZES.len() - 1);
        let bar = format!("{}{}", "█".repeat(filled), "░".repeat(8 - filled));
        let value_style = if self.cols.is_some() {
            Style::new()
        } else {
            Style::new().fg(Color::DarkGray)
        };
        lines.push(Line::from(vec![
            Span::styled("letter size", name_style),
            Span::raw(" "),
            Span::styled(bar, Style::new().fg(Color::Cyan)),
            Span::raw(" "),
            Span::styled(format!("{cols} across"), value_style),
        ]));
        f.render_widget(
            Paragraph::new(lines).block(self.block("Style", focused)),
            area,
        );
    }

    fn draw_preview(&self, f: &mut Frame, area: Rect) {
        let selected = self.list.selected().and_then(|i| self.entries.get(i));
        let title = match selected {
            Some(e) => match &e.header {
                Some(h) => format!(
                    "{} · {}×{} · {} frame{} · {:.0} fps · {}",
                    e.name,
                    h.cols,
                    h.rows,
                    h.frame_count,
                    if h.frame_count == 1 { "" } else { "s" },
                    h.fps(),
                    human_size(e.bytes)
                ),
                None => e.name.clone(),
            },
            None => "Preview".into(),
        };
        let block = self.block(&title, false);
        let inner = block.inner(area);
        f.render_widget(block, area);
        if let Some(p) = &self.preview {
            p.draw(f.buffer_mut(), inner, self.style.resolve());
        }
    }

    fn draw_bottom(&self, f: &mut Frame, area: Rect) {
        let line = if let Some(text) = &self.input {
            let stem = self.again.as_deref().and_then(Path::file_stem);
            let prompt = stem.map_or(" Convert file: ".into(), |n| {
                format!(" Original of {}: ", n.to_string_lossy())
            });
            Line::from(vec![
                Span::styled(prompt, Style::new().fg(Color::Cyan)),
                Span::raw(text.clone()),
                Span::styled("█", Style::new().fg(Color::Cyan)),
                Span::styled(
                    "   Enter start · Esc cancel",
                    Style::new().fg(Color::DarkGray),
                ),
            ])
        } else if let Some(job) = &self.job {
            Line::from(Span::styled(
                format!(
                    " converting {}… {} frames",
                    job.name,
                    job.frames.load(Ordering::Relaxed)
                ),
                Style::new().fg(Color::Yellow),
            ))
        } else if let Some((msg, err)) = &self.status {
            let color = if *err { Color::Red } else { Color::Green };
            Line::from(Span::styled(format!(" {msg}"), Style::new().fg(color)))
        } else {
            let help = match self.focus {
                Focus::Files => {
                    " ↑↓ choose · Enter set wallpaper · u unset · p playlist · c convert · a convert again · r refresh · Tab style · q quit"
                }
                Focus::Style if self.field == SIZE_ROW => {
                    " ←→ size for conversions · a convert the wallpaper again · d default · Tab files · q quit"
                }
                Focus::Style if self.field >= FIELDS.len() => {
                    " ↑↓ setting · ←→/Space change · d default · Tab files · q quit"
                }
                Focus::Style => {
                    " ↑↓ setting · ←→ adjust · d default · Tab files · c convert · q quit"
                }
            };
            Line::from(Span::styled(help, Style::new().fg(Color::DarkGray)))
        };
        f.render_widget(Paragraph::new(line), area);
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
    fn fields_match_style_slots() {
        let mut c = StyleConfig::default();
        for i in 0..FIELDS.len() {
            // Small values: inside every field's valid range.
            *slot(&mut c, i) = Some(0.05 * (i + 1) as f32);
        }
        let s = c.resolve();
        for i in 0..FIELDS.len() {
            assert!(
                (value(&s, i) - 0.05 * (i + 1) as f32).abs() < 1e-6,
                "field {i}"
            );
        }
    }

    #[test]
    fn choices_go_around_both_ways() {
        let expected: [&[&str]; 3] = [
            &["pause", "play"],
            &["pause", "10 fps", "play"],
            &["no limit", "30", "20", "15", "10"],
        ];
        for (i, names) in expected.iter().enumerate() {
            let mut p = Power::default();
            for name in names.iter().chain(&names[..1]) {
                assert_eq!(p.show(i), *name);
                p.step(i, false);
            }
            p.step(i, true);
            p.step(i, true);
            assert_eq!(p.show(i), names[names.len() - 1]);
            p.reset(i);
            assert!(!p.custom(i) && p.show(i) == names[0]);
        }
        let mut p = Power {
            max_fps: Some(24),
            ..Default::default()
        };
        p.step(2, false);
        assert_eq!(p.show(2), "15");
    }

    /// The one test that uses the config file, because it is found through
    /// the environment, which all tests share.
    #[test]
    fn letter_size_is_chosen_and_used() {
        let root = std::env::temp_dir().join(format!("asciiwall-tui-size-{}", std::process::id()));
        std::fs::create_dir_all(root.join("data/asciiwall")).unwrap();
        let root = root.canonicalize().unwrap();
        // SAFETY: the other tests only read the environment through std,
        // which locks it.
        unsafe {
            std::env::set_var("XDG_CONFIG_HOME", root.join("config"));
            std::env::set_var("XDG_DATA_HOME", root.join("data"));
        }
        let asc = root.join("data/asciiwall/pic.asc");
        let header = Header {
            cols: 4,
            rows: 2,
            fps_num: 1,
            fps_den: 1,
            frame_count: 0,
            charset: " #".into(),
        };
        let mut w = asciiwall_core::Writer::create(&asc, header, 1).unwrap();
        w.push(&[1, 255, 255, 255].repeat(8)).unwrap();
        w.finish().unwrap();

        let mut app = App::new().unwrap();
        let press = |app: &mut App, code: KeyCode| {
            app.key(KeyEvent::new(code, KeyModifiers::NONE));
        };
        press(&mut app, KeyCode::Enter); // it is the wallpaper now
        press(&mut app, KeyCode::Tab);
        press(&mut app, KeyCode::Up); // from the first row to the last
        assert_eq!(app.field, SIZE_ROW);
        press(&mut app, KeyCode::Left);
        app.save_style_now().unwrap();
        assert_eq!(Config::load().unwrap().cols, Some(240));
        press(&mut app, KeyCode::Char('d'));
        assert_eq!(app.cols, None);
        for _ in 0..20 {
            press(&mut app, KeyCode::Right);
        }
        assert_eq!(app.cols, Some(100), "stops at the largest letters");
        app.save_style_now().unwrap();

        // The original is not known: it asks, and Esc forgets the question.
        press(&mut app, KeyCode::Char('a'));
        assert_eq!(
            (app.input.as_deref(), &app.again),
            (Some(""), &Some(asc.clone()))
        );
        press(&mut app, KeyCode::Esc);
        assert_eq!((&app.input, &app.again), (&None, &None));

        // The macOS CI runner has no ffmpeg.
        let ffmpeg = std::process::Command::new("ffmpeg")
            .arg("-version")
            .output();
        if ffmpeg.is_ok() {
            let picture = root.join("picture.ppm");
            let pixels = [200u8, 100, 50].repeat(64 * 36);
            std::fs::write(&picture, [b"P6 64 36 255\n", &pixels[..]].concat()).unwrap();
            let config_file = config::config_path().unwrap();
            let written = || std::fs::metadata(&config_file).unwrap().modified().unwrap();
            let before = written();
            press(&mut app, KeyCode::Char('a'));
            for c in picture.to_str().unwrap().chars() {
                press(&mut app, KeyCode::Char(c));
            }
            press(&mut app, KeyCode::Enter);
            for _ in 0..200 {
                app.tick(Instant::now());
                if app.job.is_none() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let header = app.entries[0].header.as_ref().unwrap();
            assert_eq!(
                (app.entries.len(), header.cols),
                (1, 100),
                "{:?}",
                app.status
            );
            assert_eq!(header.charset, " #", "kept");
            assert!(written() > before, "the desktop reloads it");
            assert_eq!(sources::recall(&asc).unwrap().input, picture);
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn preview_draws_into_area() {
        let dir = std::env::temp_dir().join(format!("asciiwall-tui-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.asc");
        let header = Header {
            cols: 4,
            rows: 2,
            fps_num: 1,
            fps_den: 1,
            frame_count: 0,
            charset: " #".into(),
        };
        let mut w = asciiwall_core::Writer::create(&path, header, 1).unwrap();
        w.push(&[1, 255, 255, 255].repeat(8)).unwrap();
        w.finish().unwrap();

        let p = Preview::open(&path).unwrap();
        let area = Rect::new(0, 0, 8, 4);
        let mut buf = Buffer::empty(area);
        p.draw(&mut buf, area, WallStyle::default());
        assert_eq!(buf[(0, 0)].symbol(), "#");
        assert!(
            buf[(0, 0)].modifier.contains(Modifier::BOLD),
            "white is bold"
        );
        std::fs::remove_dir_all(dir).ok();
    }
}
