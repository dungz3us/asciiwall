//! `~/.config/asciiwall/config.toml`, the data directory, and the render
//! [`Style`] shared by the renderer, the CLI and the TUI.
//!
//! Whatever runs the renderer restarts it when the config file changes (the
//! GNOME extension watches it; the standalone daemon polls it), so edits made
//! by `asciiwall set`, `asciiwall style` or the TUI take effect immediately.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// How cells are drawn. Applied at render time, so it works on any `.asc`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    /// Fill behind each glyph, as a fraction of the cell's color (0 = black).
    pub background: f32,
    /// How much dark letters fade into the background (0 = all opaque).
    pub fade: f32,
    /// Cells at least this bright (0-1) use bold glyphs; above 1 = never.
    pub bold_above: f32,
    /// Random per-cell brightness flicker (0-1).
    pub flicker: f32,
    /// Waves rippling out from the center of the screen (0-1).
    pub ripple: f32,
    /// Occasional shifted, color-split rows (0-1).
    pub glitch: f32,
    /// Seconds to "type" the picture in when the wallpaper starts (0 = off).
    pub reveal: f32,
    /// Radius, in cells, of the glow that follows the mouse (0 = off).
    pub mouse: f32,
    /// Columns of letters falling like rain (0-1).
    pub rain: f32,
    /// How strongly the picture pulses with the sound playing (0-1; Linux,
    /// needs PipeWire's `pw-record` or PulseAudio's `parec`).
    pub audio: f32,
    /// A clock drawn in big letters, as a fraction of the screen height
    /// (0 = off).
    pub clock: f32,
}

impl Default for Style {
    fn default() -> Self {
        Style {
            background: 0.2,
            fade: 0.0,
            bold_above: 0.55,
            ..Style::PLAIN
        }
    }
}

impl Style {
    /// The original look: black background, opaque regular letters, no effects.
    pub const PLAIN: Style = Style {
        background: 0.0,
        fade: 0.0,
        bold_above: 2.0,
        flicker: 0.0,
        ripple: 0.0,
        glitch: 0.0,
        reveal: 0.0,
        mouse: 0.0,
        rain: 0.0,
        audio: 0.0,
        clock: 0.0,
    };

    /// Every field forced into its valid range.
    pub fn clamped(self) -> Self {
        Style {
            background: self.background.clamp(0.0, 1.0),
            fade: self.fade.clamp(0.0, 1.0),
            bold_above: self.bold_above.max(0.0),
            flicker: self.flicker.clamp(0.0, 1.0),
            ripple: self.ripple.clamp(0.0, 1.0),
            glitch: self.glitch.clamp(0.0, 1.0),
            reveal: self.reveal.max(0.0),
            mouse: self.mouse.max(0.0),
            rain: self.rain.clamp(0.0, 1.0),
            audio: self.audio.clamp(0.0, 1.0),
            clock: self.clock.clamp(0.0, 0.8),
        }
    }

    /// Effects that change every frame, even on a still image.
    pub fn animates(&self) -> bool {
        self.flicker > 0.0 || self.ripple > 0.0 || self.glitch > 0.0 || self.rain > 0.0
    }
}

/// Which `.asc` file each screen shows.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wallpapers {
    /// Shown on every screen that is not in `screens`.
    #[serde(rename = "wallpaper", skip_serializing_if = "Option::is_none")]
    pub default: Option<PathBuf>,
    /// Exceptions by screen: a connector (`DP-1`) on Linux, a display's UUID
    /// on macOS. An empty path leaves that screen alone.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub screens: BTreeMap<String, PathBuf>,
}

impl Wallpapers {
    /// The same file on every screen.
    pub fn everywhere(file: PathBuf) -> Self {
        Wallpapers {
            default: Some(file),
            screens: BTreeMap::new(),
        }
    }

    /// What the screen `id` shows. Screens that cannot be told apart get the
    /// default.
    pub fn on(&self, id: Option<&str>) -> Option<&Path> {
        match id.and_then(|id| self.screens.get(id)) {
            Some(file) if file.as_os_str().is_empty() => None,
            Some(file) => Some(file),
            None => self.default.as_deref(),
        }
    }

    /// Shows `file`, or nothing, on one screen; or on all of them, which
    /// forgets the exceptions.
    pub fn set(&mut self, screen: Option<&str>, file: Option<PathBuf>) {
        let Some(id) = screen else {
            self.default = file;
            self.screens.clear();
            return;
        };
        if file == self.default {
            self.screens.remove(id);
        } else {
            self.screens.insert(id.into(), file.unwrap_or_default());
        }
    }

    /// Every file in use, the default first.
    pub fn files(&self) -> impl Iterator<Item = &Path> {
        self.default
            .iter()
            .chain(self.screens.values())
            .map(PathBuf::as_path)
            .filter(|f| !f.as_os_str().is_empty())
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Config {
    #[serde(flatten)]
    pub wallpapers: Wallpapers,
    /// Override the wallpaper's frame rate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fps: Option<f64>,
    /// Draw at most this many pictures a second. Videos keep their speed and
    /// skip frames. Unset = all of them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_fps: Option<u16>,
    /// Look of the wallpaper; unset fields use [`Style::default`].
    #[serde(default, skip_serializing_if = "StyleConfig::is_empty")]
    pub style: StyleConfig,
    /// When playback stops by itself; unset fields use [`Pause::default`].
    #[serde(default, skip_serializing_if = "PauseConfig::is_empty")]
    pub pause: PauseConfig,
    /// GNOME: make a still of the wallpaper the desktop background picture,
    /// which the lock screen shows. Unset = on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lock_screen: Option<bool>,
    /// Files that take turns as the wallpaper of every screen without one of
    /// its own.
    #[serde(default, skip_serializing_if = "Playlist::is_default")]
    pub playlist: Playlist,
    /// Width in characters of what the desktop app and the TUI convert: more
    /// = smaller letters. Unset = 200.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cols: Option<u16>,
}

/// The `[playlist]` table.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct Playlist {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<PathBuf>,
    /// Minutes each file stays on; unset = [`Playlist::DEFAULT_MINUTES`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub every: Option<f64>,
    /// Random order instead of the listed one. Unset = off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shuffle: Option<bool>,
}

impl Playlist {
    pub const DEFAULT_MINUTES: f64 = 30.0;

    fn is_default(&self) -> bool {
        *self == Playlist::default()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Seconds each file stays on (at least 10).
    pub fn period(&self) -> u64 {
        let minutes = self.every.unwrap_or(Self::DEFAULT_MINUTES);
        ((minutes * 60.0) as u64).max(10)
    }

    /// The file on at `unix` (seconds since 1970) and the time the next one
    /// starts. The order follows the clock, so every process (and a restart)
    /// agrees on it.
    pub fn at(&self, unix: u64) -> Option<(&Path, u64)> {
        let n = self.files.len() as u64;
        if n == 0 {
            return None;
        }
        let period = self.period();
        let slot = unix / period;
        let index = if self.shuffle.unwrap_or(false) {
            // Every file once per round, each round in its own order.
            let round = slot / n;
            let order = shuffled(n, round);
            let i = (slot % n) as usize;
            // No file twice in a row where two rounds meet.
            if n > 1 && round > 0 && order[0] == shuffled(n, round - 1)[n as usize - 1] {
                order[[1, 0].get(i).copied().unwrap_or(i)]
            } else {
                order[i]
            }
        } else {
            slot % n
        };
        Some((&self.files[index as usize], (slot + 1) * period))
    }
}

/// 0..n in an order picked by `seed` (Fisher-Yates).
fn shuffled(n: u64, seed: u64) -> Vec<u64> {
    let mut order: Vec<u64> = (0..n).collect();
    for i in (1..order.len()).rev() {
        let j =
            (mix(seed.wrapping_mul(1_000_003).wrapping_add(i as u64)) % (i as u64 + 1)) as usize;
        order.swap(i, j);
    }
    order
}

/// splitmix64: a well-spread hash of a counter.
fn mix(v: u64) -> u64 {
    let mut z = v.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Limits for `Config::max_fps` that the front-ends offer.
pub const FPS_LIMITS: [u16; 4] = [30, 20, 15, 10];

/// What the wallpaper does while the computer runs on battery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnBattery {
    /// Keep showing the current frame.
    Pause,
    /// Play with at most this many pictures a second.
    Slow(u16),
    /// Play as usual.
    Play,
}

impl OnBattery {
    /// The limit to offer for [`OnBattery::Slow`].
    pub const SLOW_FPS: u16 = 10;
}

/// When the wallpaper stops animating (it keeps showing its current frame).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pause {
    /// When windows cover every monitor.
    pub covered: bool,
    pub battery: OnBattery,
}

impl Default for Pause {
    fn default() -> Self {
        Pause {
            covered: true,
            battery: OnBattery::Pause,
        }
    }
}

impl Pause {
    pub const NEVER: Pause = Pause {
        covered: false,
        battery: OnBattery::Play,
    };
}

/// The `[pause]` table: every field optional.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PauseConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub covered: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub battery: Option<bool>,
    /// Slow down to this many pictures a second on battery instead of
    /// stopping. (Its own field, so older versions still read the file.)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub battery_fps: Option<u16>,
}

impl PauseConfig {
    pub fn is_empty(&self) -> bool {
        *self == PauseConfig::default()
    }

    pub fn resolve(&self) -> Pause {
        let d = Pause::default();
        Pause {
            covered: self.covered.unwrap_or(d.covered),
            battery: match (self.battery, self.battery_fps) {
                (Some(false), _) => OnBattery::Play,
                (_, Some(fps)) => OnBattery::Slow(fps.max(1)),
                (Some(true), None) => OnBattery::Pause,
                (None, None) => d.battery,
            },
        }
    }

    /// `None` goes back to the default.
    pub fn set_battery(&mut self, to: Option<OnBattery>) {
        (self.battery, self.battery_fps) = match to {
            None => (None, None),
            Some(OnBattery::Pause) => (Some(true), None),
            Some(OnBattery::Slow(fps)) => (Some(true), Some(fps)),
            Some(OnBattery::Play) => (Some(false), None),
        };
    }
}

/// The `[style]` table: every field optional.
#[derive(Debug, Default, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StyleConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fade: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bold_above: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flicker: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ripple: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub glitch: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reveal: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mouse: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rain: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clock: Option<f32>,
}

impl StyleConfig {
    pub fn is_empty(&self) -> bool {
        *self == StyleConfig::default()
    }

    pub fn resolve(&self) -> Style {
        let d = Style::default();
        Style {
            background: self.background.unwrap_or(d.background),
            fade: self.fade.unwrap_or(d.fade),
            bold_above: self.bold_above.unwrap_or(d.bold_above),
            flicker: self.flicker.unwrap_or(d.flicker),
            ripple: self.ripple.unwrap_or(d.ripple),
            glitch: self.glitch.unwrap_or(d.glitch),
            reveal: self.reveal.unwrap_or(d.reveal),
            mouse: self.mouse.unwrap_or(d.mouse),
            rain: self.rain.unwrap_or(d.rain),
            audio: self.audio.unwrap_or(d.audio),
            clock: self.clock.unwrap_or(d.clock),
        }
        .clamped()
    }

    /// Every field set explicitly.
    pub fn from_style(s: Style) -> Self {
        StyleConfig {
            background: Some(s.background),
            fade: Some(s.fade),
            bold_above: Some(s.bold_above),
            flicker: Some(s.flicker),
            ripple: Some(s.ripple),
            glitch: Some(s.glitch),
            reveal: Some(s.reveal),
            mouse: Some(s.mouse),
            rain: Some(s.rain),
            audio: Some(s.audio),
            clock: Some(s.clock),
        }
    }
}

pub fn home() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .context("HOME is not set")
}

fn xdg(var: &str, fallback: &[&str]) -> Result<PathBuf> {
    match std::env::var_os(var) {
        Some(p) if Path::new(&p).is_absolute() => Ok(PathBuf::from(p)),
        _ => Ok(fallback.iter().fold(home()?, |p, part| p.join(part))),
    }
}

/// `$XDG_DATA_HOME`, usually `~/.local/share`.
pub fn data_home() -> Result<PathBuf> {
    xdg("XDG_DATA_HOME", &[".local", "share"])
}

/// `$XDG_CONFIG_HOME`, usually `~/.config`.
pub fn config_home() -> Result<PathBuf> {
    xdg("XDG_CONFIG_HOME", &[".config"])
}

/// Where `asciiwall install` puts the programs: `$XDG_BIN_HOME`, usually
/// `~/.local/bin`.
pub fn bin_dir() -> Result<PathBuf> {
    xdg("XDG_BIN_HOME", &[".local", "bin"])
}

pub fn config_path() -> Result<PathBuf> {
    Ok(xdg("XDG_CONFIG_HOME", &[".config"])?
        .join("asciiwall")
        .join("config.toml"))
}

/// Where `asciiwall set` stores files it converts.
pub fn data_dir() -> Result<PathBuf> {
    Ok(xdg("XDG_DATA_HOME", &[".local", "share"])?.join("asciiwall"))
}

pub fn gnome_extensions_dir() -> Result<PathBuf> {
    Ok(xdg("XDG_DATA_HOME", &[".local", "share"])?
        .join("gnome-shell")
        .join("extensions"))
}

impl Config {
    pub fn load() -> Result<Self> {
        let path = config_path()?;
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// Writes atomically (temp file + rename) so watchers never see half a file.
    pub fn save(&self) -> Result<()> {
        let path = config_path()?;
        let dir = path.parent().expect("config path has a parent");
        std::fs::create_dir_all(dir)?;
        let tmp = dir.join(".config.toml.tmp");
        std::fs::write(&tmp, toml::to_string_pretty(self)?)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// What the screens show now: the playlist's current file stands in for
    /// `wallpaper`.
    pub fn showing(&self) -> Wallpapers {
        self.showing_at(unix_now())
    }

    pub fn showing_at(&self, unix: u64) -> Wallpapers {
        let mut w = self.wallpapers.clone();
        if let Some((file, _)) = self.playlist.at(unix) {
            w.default = Some(file.to_path_buf());
        }
        w
    }
}

/// Seconds since 1970, the clock [`Playlist::at`] runs on.
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_playlist_stands_in_for_the_wallpaper() {
        let mut c = Config::default();
        c.wallpapers.set(None, Some("a.asc".into()));
        c.wallpapers.set(Some("DP-2"), Some("own.asc".into()));
        assert_eq!(c.showing_at(0), c.wallpapers);
        c.playlist.files = vec!["x.asc".into(), "y.asc".into()];
        c.playlist.every = Some(1.0);
        let w = c.showing_at(60);
        assert_eq!(w.on(Some("DP-1")), Some(Path::new("y.asc")));
        assert_eq!(w.on(Some("DP-2")), Some(Path::new("own.asc")));
    }

    #[test]
    fn roundtrip() {
        let c = Config {
            wallpapers: Wallpapers::everywhere("/tmp/a.asc".into()),
            ..Default::default()
        };
        let text = toml::to_string_pretty(&c).unwrap();
        assert_eq!(text.trim(), r#"wallpaper = "/tmp/a.asc""#);
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(back.wallpapers, c.wallpapers);
        let empty: Config = toml::from_str("").unwrap();
        assert_eq!(empty.wallpapers, Wallpapers::default());
        assert_eq!(empty.style.resolve(), Style::default());
        assert_eq!(empty.pause.resolve(), Pause::default());
    }

    #[test]
    fn screens_have_their_own_wallpaper() {
        let (a, b) = (Path::new("/a.asc"), Path::new("/b.asc"));
        let mut w = Wallpapers::everywhere(a.into());
        w.set(Some("LG (2)"), Some(b.into()));
        w.set(Some("DP-1"), None);
        assert_eq!(w.on(Some("LG (2)")), Some(b));
        assert_eq!(w.on(Some("DP-1")), None);
        assert_eq!((w.on(Some("other")), w.on(None)), (Some(a), Some(a)));
        assert_eq!(w.files().collect::<Vec<_>>(), [a, b]);

        // Next to every other setting, and back from the file.
        let c = Config {
            wallpapers: w.clone(),
            fps: Some(12.0),
            max_fps: Some(15),
            style: StyleConfig::from_style(Style::PLAIN),
            pause: PauseConfig {
                battery: Some(false),
                ..Default::default()
            },
            lock_screen: Some(true),
            playlist: Playlist::default(),
            cols: Some(320),
        };
        let text = toml::to_string_pretty(&c).unwrap();
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(back.wallpapers, w, "{text}");
        assert_eq!((back.fps, back.lock_screen), (Some(12.0), Some(true)));
        assert_eq!((back.cols, back.max_fps), (Some(320), Some(15)));
        assert_eq!((back.style, back.pause), (c.style, c.pause));

        // The same as the default is no exception; "all" forgets them.
        w.set(Some("LG (2)"), Some(a.into()));
        assert!(!w.screens.contains_key("LG (2)"));
        w.set(None, Some(b.into()));
        assert_eq!(w, Wallpapers::everywhere(b.into()));
        w.set(None, None);
        assert_eq!(w, Wallpapers::default());
        // Only one screen has a wallpaper.
        w.set(Some("DP-1"), Some(a.into()));
        assert_eq!((w.on(Some("DP-1")), w.on(Some("DP-2"))), (Some(a), None));
    }

    #[test]
    fn playlist_follows_the_clock() {
        let c: Config =
            toml::from_str("[playlist]\nfiles = [\"/a\", \"/b\", \"/c\"]\nevery = 1\n").unwrap();
        let p = &c.playlist;
        assert_eq!(p.period(), 60);
        assert_eq!(p.at(0), Some((Path::new("/a"), 60)));
        assert_eq!(p.at(59), Some((Path::new("/a"), 60)));
        assert_eq!(p.at(60), Some((Path::new("/b"), 120)));
        assert_eq!(p.at(185).unwrap().0, Path::new("/a"), "wraps around");
        assert!(toml::to_string_pretty(&c).unwrap().contains("[playlist]"));
        assert_eq!(Playlist::default().at(5), None);

        let shuffled = Playlist {
            shuffle: Some(true),
            ..p.clone()
        };
        let order: Vec<_> = (0..300).map(|i| shuffled.at(i * 60).unwrap().0).collect();
        assert!(
            order.windows(2).all(|w| w[0] != w[1]),
            "no repeats in a row"
        );
        assert!(p.files.iter().all(|f| order.contains(&f.as_path())));
        assert_ne!(
            order[..3],
            [Path::new("/a"), Path::new("/b"), Path::new("/c")]
        );
    }

    #[test]
    fn pause_table() {
        let c: Config = toml::from_str("[pause]\nbattery = false\n").unwrap();
        let p = c.pause.resolve();
        assert!(p.covered && p.battery == OnBattery::Play);
        assert!(toml::to_string_pretty(&c).unwrap().contains("[pause]"));

        let mut p = PauseConfig::default();
        for to in [OnBattery::Play, OnBattery::Slow(10), OnBattery::Pause] {
            p.set_battery(Some(to));
            let back: PauseConfig = toml::from_str(&toml::to_string(&p).unwrap()).unwrap();
            assert_eq!(back.resolve().battery, to);
        }
        p.set_battery(None);
        assert!(p.is_empty());
    }

    #[test]
    fn style_table() {
        let c: Config = toml::from_str("[style]\nbackground = 0.3\nripple = 5\n").unwrap();
        let s = c.style.resolve();
        assert_eq!(s.background, 0.3);
        assert_eq!(s.ripple, 1.0, "clamped");
        assert_eq!(s.fade, Style::default().fade);
        assert!(toml::to_string_pretty(&c).unwrap().contains("[style]"));
        assert_eq!(
            StyleConfig::from_style(Style::PLAIN).resolve(),
            Style::PLAIN
        );
    }
}
