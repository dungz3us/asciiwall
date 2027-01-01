//! The wallpaper files being played. Screens that show the same file share its
//! scene, so it is decoded once.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use asciiwall_config::Playlist;

use crate::pause::Pace;
use crate::player::Player;
use crate::{Gpu, Grid, Style, Wallpapers};

pub struct Scene {
    pub player: Player,
    pub grid: Grid,
}

pub struct Scenes {
    open: BTreeMap<PathBuf, Scene>,
    fps: Option<f64>,
    max_fps: Option<u16>,
    /// A further limit, for now (on battery).
    slow: Option<u16>,
    style: Style,
    paused: bool,
}

impl Scenes {
    pub fn new(fps: Option<f64>, max_fps: Option<u16>, style: Style) -> Self {
        Scenes {
            open: BTreeMap::new(),
            fps,
            max_fps,
            slow: None,
            style: style.clamped(),
            paused: false,
        }
    }

    pub fn style(&self) -> Style {
        self.style
    }

    /// The scene of `file`, which starts playing now if it is new.
    pub fn open(&mut self, gpu: &Gpu, file: &Path) -> Result<&Scene> {
        if !self.open.contains_key(file) {
            let mut player = Player::open(file, self.fps, self.style)
                .with_context(|| format!("opening {}", file.display()))?;
            let grid = Grid::new(gpu, player.header());
            gpu.upload(&grid, player.begin()?);
            let now = Instant::now();
            player.set_max_fps(self.limit(), now);
            player.set_paused(self.paused, now);
            self.open.insert(file.into(), Scene { player, grid });
        }
        Ok(&self.open[file])
    }

    pub fn get(&self, file: &Path) -> Option<&Scene> {
        self.open.get(file)
    }

    /// Closes the files that no screen shows any more.
    pub fn retain(&mut self, shown: impl Fn(&Path) -> bool) {
        self.open.retain(|file, _| shown(file));
    }

    /// When the next of them has something new to draw.
    pub fn next_due(&self, now: Instant) -> Option<Instant> {
        let due = self.open.values().filter_map(|s| s.player.next_due(now));
        due.min()
    }

    /// Whether `file` waits for an event instead of the clock.
    pub fn idle(&self, file: &Path, now: Instant) -> bool {
        self.get(file)
            .is_none_or(|s| s.player.next_due(now).is_none())
    }

    /// Moves every clock to `now` and calls `redraw` for the files that have
    /// something new to draw.
    pub fn advance(
        &mut self,
        gpu: &Gpu,
        now: Instant,
        mut redraw: impl FnMut(&Path),
    ) -> Result<()> {
        for (file, scene) in &mut self.open {
            if scene.player.next_due(now).is_none_or(|due| now < due) {
                continue;
            }
            if let Some(frame) = scene.player.advance(now)? {
                gpu.upload(&scene.grid, frame);
            }
            redraw(file);
        }
        Ok(())
    }

    fn limit(&self) -> Option<u16> {
        self.max_fps.into_iter().chain(self.slow).min()
    }

    pub fn set_pace(&mut self, pace: Pace, now: Instant) {
        (self.paused, self.slow) = (pace.paused, pace.max_fps);
        let limit = self.limit();
        for scene in self.open.values_mut() {
            scene.player.set_max_fps(limit, now);
            scene.player.set_paused(pace.paused, now);
        }
    }
}

/// Takes the default wallpaper through a [`Playlist`].
pub struct Rotation {
    playlist: Playlist,
    /// The file on now, and when the next one is due.
    current: Option<(PathBuf, Instant)>,
}

impl Rotation {
    /// Makes the playlist's current file the default wallpaper.
    pub fn new(playlist: Playlist, wallpapers: &mut Wallpapers) -> Self {
        let mut r = Rotation {
            playlist,
            current: None,
        };
        if let Some((file, _)) = r.check(Instant::now()) {
            wallpapers.default = Some(file);
        }
        r
    }

    /// When the next change is due.
    pub fn due(&self) -> Option<Instant> {
        self.current.as_ref().map(|(_, due)| *due)
    }

    /// At a change: the file that was on (`None` at first) and the new one.
    pub fn check(&mut self, now: Instant) -> Option<(PathBuf, Option<PathBuf>)> {
        if self.current.as_ref().is_some_and(|(_, due)| now < *due) {
            return None;
        }
        // Wall-clock time at `now` (which may be a moment ahead).
        let wall = SystemTime::now() + now.saturating_duration_since(Instant::now());
        let unix = wall.duration_since(UNIX_EPOCH).ok()?;
        let (file, next) = self.playlist.at(unix.as_secs())?;
        // A little late, so the clock has surely moved on to the next file.
        let due = now + Duration::from_secs(next).saturating_sub(unix) + Duration::from_millis(50);
        let old = self.current.replace((file.into(), due)).map(|(f, _)| f);
        (old.as_deref() != Some(file)).then(|| (file.into(), old))
    }
}

/// One half of a wallpaper change: the old picture dissolves, then the new
/// one appears.
const FADE_HALF: Duration = Duration::from_millis(700);
/// Redraw interval during a change.
pub const FADE_FRAME: Duration = Duration::from_millis(33);

/// A screen changing to another file.
pub struct Fade {
    start: Instant,
    to: Option<PathBuf>,
}

impl Fade {
    pub fn new(to: PathBuf, now: Instant) -> Self {
        Fade {
            start: now,
            to: Some(to),
        }
    }

    /// How much of the picture shows at `now`, 0-1.
    pub fn shown(&self, now: Instant) -> f32 {
        let t = now.saturating_duration_since(self.start).as_secs_f32() / FADE_HALF.as_secs_f32();
        if t < 1.0 { 1.0 - t } else { (t - 1.0).min(1.0) }
    }

    /// The new file, once, when the old picture has gone.
    pub fn swap(&mut self, now: Instant) -> Option<PathBuf> {
        if now >= self.start + FADE_HALF {
            self.to.take()
        } else {
            None
        }
    }

    pub fn done(&self, now: Instant) -> bool {
        self.to.is_none() && now >= self.start + 2 * FADE_HALF
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fade_goes_out_swaps_and_comes_back() {
        let t0 = Instant::now();
        let mut f = Fade::new("/b".into(), t0);
        assert_eq!(f.shown(t0), 1.0);
        assert!(f.swap(t0 + FADE_HALF / 2).is_none());
        assert!((f.shown(t0 + FADE_HALF / 2) - 0.5).abs() < 0.01);
        assert_eq!(f.swap(t0 + FADE_HALF).as_deref(), Some(Path::new("/b")));
        assert!(f.swap(t0 + FADE_HALF).is_none(), "only once");
        assert!(f.shown(t0 + FADE_HALF) < 0.01);
        assert!(!f.done(t0 + FADE_HALF));
        assert_eq!(f.shown(t0 + 3 * FADE_HALF), 1.0);
        assert!(f.done(t0 + 2 * FADE_HALF));
    }

    #[test]
    fn rotation_sets_the_default_and_waits() {
        let playlist = Playlist {
            files: vec!["/a".into(), "/b".into()],
            ..Default::default()
        };
        let mut w = Wallpapers::default();
        let mut r = Rotation::new(playlist, &mut w);
        assert!(w.default.is_some());
        let due = r.due().unwrap();
        assert!(due > Instant::now());
        assert!(
            r.check(Instant::now()).is_none(),
            "nothing before it is due"
        );
        let (new, old) = r.check(due).unwrap();
        assert_ne!(Some(new), old, "the next file");
    }
}
