//! The wallpaper files being played. Screens that show the same file share its
//! scene, so it is decoded once.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};

use crate::player::Player;
use crate::{Gpu, Grid, Style};

pub struct Scene {
    pub player: Player,
    pub grid: Grid,
}

pub struct Scenes {
    open: BTreeMap<PathBuf, Scene>,
    fps: Option<f64>,
    style: Style,
    paused: bool,
}

impl Scenes {
    pub fn new(fps: Option<f64>, style: Style) -> Self {
        Scenes {
            open: BTreeMap::new(),
            fps,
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
            player.set_paused(self.paused, Instant::now());
            self.open.insert(file.into(), Scene { player, grid });
        }
        Ok(&self.open[file])
    }

    pub fn get(&self, file: &Path) -> Option<&Scene> {
        self.open.get(file)
    }

    /// Closes the files that no screen shows any more.
    #[cfg(target_os = "linux")]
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

    pub fn set_paused(&mut self, paused: bool, now: Instant) {
        self.paused = paused;
        for scene in self.open.values_mut() {
            scene.player.set_paused(paused, now);
        }
    }
}
