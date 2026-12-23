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
        }
    }

    /// Effects that change every frame, even on a still image.
    pub fn animates(&self) -> bool {
        self.flicker > 0.0 || self.ripple > 0.0 || self.glitch > 0.0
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
}

/// When the wallpaper stops animating (it keeps showing its current frame).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pause {
    /// When windows cover every monitor.
    pub covered: bool,
    /// When the computer runs on battery.
    pub battery: bool,
}

impl Default for Pause {
    fn default() -> Self {
        Pause {
            covered: true,
            battery: true,
        }
    }
}

impl Pause {
    pub const NEVER: Pause = Pause {
        covered: false,
        battery: false,
    };
}

/// The `[pause]` table: every field optional.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PauseConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub covered: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub battery: Option<bool>,
}

impl PauseConfig {
    pub fn is_empty(&self) -> bool {
        *self == PauseConfig::default()
    }

    pub fn resolve(&self) -> Pause {
        let d = Pause::default();
        Pause {
            covered: self.covered.unwrap_or(d.covered),
            battery: self.battery.unwrap_or(d.battery),
        }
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
            style: StyleConfig::from_style(Style::PLAIN),
            pause: PauseConfig {
                battery: Some(false),
                ..Default::default()
            },
            lock_screen: Some(true),
        };
        let text = toml::to_string_pretty(&c).unwrap();
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(back.wallpapers, w, "{text}");
        assert_eq!((back.fps, back.lock_screen), (Some(12.0), Some(true)));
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
    fn pause_table() {
        let c: Config = toml::from_str("[pause]\nbattery = false\n").unwrap();
        let p = c.pause.resolve();
        assert!(p.covered && !p.battery);
        assert!(toml::to_string_pretty(&c).unwrap().contains("[pause]"));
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
