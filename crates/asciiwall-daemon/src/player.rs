//! The playback clock, shared by every windowing backend: which video frame
//! is due, when to wake up next, and the effects time.

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use asciiwall_core::{Header, Reader};

use crate::Style;

/// Redraw rate for effects on a still image.
const EFFECT_FPS: f64 = 30.0;

pub struct Player {
    reader: Reader,
    header: Header,
    style: Style,
    frame_time: Duration,
    effect_time: Duration,
    /// Video clock: timeline frame `shown` is on screen; frame 0 was at `start`.
    start: Instant,
    shown: u64,
    /// Effects clock; unlike `start` it never jumps back.
    born: Instant,
    /// Effect redraws since `born` (still images only).
    ticks: u64,
    /// Set while paused: both clocks stand still from this moment.
    paused_at: Option<Instant>,
    /// With the clock style on: when the minute it shows ends.
    clock_due: Option<Instant>,
}

impl Player {
    pub fn open(file: &Path, fps: Option<f64>, style: Style) -> Result<Self> {
        let reader = Reader::open(file)?;
        let header = reader.header().clone();
        let fps = fps.unwrap_or_else(|| header.fps()).clamp(0.1, 240.0);
        let now = Instant::now();
        Ok(Player {
            reader,
            header,
            style: style.clamped(),
            frame_time: Duration::from_secs_f64(1.0 / fps),
            effect_time: Duration::from_secs_f64(1.0 / EFFECT_FPS),
            start: now,
            shown: 0,
            born: now,
            ticks: 0,
            paused_at: None,
            clock_due: None,
        })
    }

    pub fn header(&self) -> &Header {
        &self.header
    }

    pub fn style(&self) -> Style {
        self.style
    }

    pub fn set_style(&mut self, style: Style) {
        self.style = style.clamped();
        self.clock_due = None;
        self.update_clock(Instant::now());
    }

    /// Schedules the next clock redraw, if the clock is on.
    fn update_clock(&mut self, now: Instant) {
        self.clock_due = if self.style.clock <= 0.0 {
            None
        } else if self.clock_due.is_some_and(|due| now < due) {
            self.clock_due
        } else {
            Some(crate::clock::next_minute(now))
        };
    }

    /// Restarts the effects clock (replays the reveal); the video carries on.
    pub fn restart_effects(&mut self, now: Instant) {
        self.born = now;
        self.ticks = 0;
        if self.paused() {
            self.paused_at = Some(now);
        }
    }

    /// Decodes frame 0 and starts both clocks.
    pub fn begin(&mut self) -> Result<&[u8]> {
        self.reader.rewind()?;
        self.reader.next_frame()?.context("file has no frames")?;
        let now = Instant::now();
        (self.start, self.born, self.shown, self.ticks) = (now, now, 0, 0);
        if self.paused() {
            self.paused_at = Some(now);
        }
        self.update_clock(now);
        Ok(self.reader.frame())
    }

    /// Stops or restarts both clocks. Resuming carries on from the frame
    /// that was showing, instead of catching up on the time spent paused.
    pub fn set_paused(&mut self, paused: bool, now: Instant) {
        match (self.paused_at, paused) {
            (None, true) => self.paused_at = Some(now),
            (Some(at), false) => {
                let gap = now.saturating_duration_since(at);
                self.start += gap;
                self.born += gap;
                self.paused_at = None;
            }
            _ => {}
        }
    }

    pub fn paused(&self) -> bool {
        self.paused_at.is_some()
    }

    fn is_video(&self) -> bool {
        self.header.frame_count > 1
    }

    /// Whether effects still need redraws on a still image.
    fn effects_running(&self, now: Instant) -> bool {
        let reveal = Duration::from_secs_f32(self.style.reveal) + self.effect_time;
        self.style.animates()
            || now.duration_since(self.born) < reveal
            || (self.style.audio > 0.0 && crate::audio::active())
    }

    /// When the next redraw is due, or `None` to sleep until an event.
    pub fn next_due(&self, now: Instant) -> Option<Instant> {
        if self.paused() {
            None
        } else if self.is_video() {
            Some(self.start + self.frame_time.mul_f64((self.shown + 1) as f64))
        } else {
            let effects = self
                .effects_running(now)
                .then(|| self.born + self.effect_time.mul_f64((self.ticks + 1) as f64));
            effects.into_iter().chain(self.clock_due).min()
        }
    }

    /// Moves the clocks to `now`. Returns the new video frame to upload, if
    /// it changed; skips frames when late.
    pub fn advance(&mut self, now: Instant) -> Result<Option<&[u8]>> {
        if self.paused() {
            return Ok(None);
        }
        self.update_clock(now);
        if !self.is_video() {
            self.ticks = (now.duration_since(self.born).as_secs_f64()
                / self.effect_time.as_secs_f64()) as u64;
            return Ok(None);
        }
        // The epsilon keeps a wake-up exactly at `next_due` from rounding
        // down to the frame already shown.
        let target = (now.duration_since(self.start).as_secs_f64() / self.frame_time.as_secs_f64()
            + 1e-6) as u64;
        let mut steps = target.saturating_sub(self.shown);
        if steps == 0 {
            return Ok(None);
        }
        if steps > self.header.frame_count as u64 {
            // Far behind (e.g. after suspend): restart the clock instead.
            self.start = now;
            self.shown = 0;
            steps = 1;
        } else {
            self.shown = target;
        }
        for _ in 0..steps {
            if self.reader.next_frame()?.is_none() {
                self.reader.rewind()?;
                self.reader.next_frame()?;
            }
        }
        Ok(Some(self.reader.frame()))
    }

    /// Effects time for a redraw at `now`. Wraps daily to keep f32
    /// precision, but never back into the reveal.
    pub fn time(&self, now: Instant) -> f32 {
        let now = self.paused_at.unwrap_or(now);
        let s = now.saturating_duration_since(self.born).as_secs_f64();
        let reveal = self.style.reveal as f64;
        let t = if s > reveal {
            (s % 86_400.0).max(reveal + 1.0)
        } else {
            s
        };
        t as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use asciiwall_core::{DEFAULT_CHARSET, Writer};

    #[test]
    fn pause_freezes_and_resumes_where_it_stopped() {
        let dir = std::env::temp_dir().join(format!("asciiwall-player-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.asc");
        let header = Header {
            cols: 1,
            rows: 1,
            fps_num: 10,
            fps_den: 1,
            frame_count: 0,
            charset: DEFAULT_CHARSET.into(),
        };
        let mut w = Writer::create(&path, header, 3).unwrap();
        for i in 0..20u8 {
            w.push(&[i, i, i, i]).unwrap();
        }
        w.finish().unwrap();

        // A long reveal, so time() reports the raw effects clock.
        let style = Style {
            reveal: 60.0,
            ..Style::default()
        };
        let mut p = Player::open(&path, None, style).unwrap();
        p.begin().unwrap();
        let t0 = p.start;
        let sec = Duration::from_secs(1);

        assert_eq!(p.advance(t0 + sec / 2).unwrap().unwrap()[0], 5);
        p.set_paused(true, t0 + sec / 2);
        assert!(p.next_due(t0 + sec).is_none());
        assert!(p.advance(t0 + 10 * sec).unwrap().is_none());
        assert_eq!(p.time(t0 + 10 * sec), 0.5, "effects clock frozen");

        // Resume after 100 s: carry on from frame 5, not 100 s later.
        let back = t0 + 100 * sec + sec / 2;
        p.set_paused(false, back);
        assert_eq!(p.next_due(back).unwrap(), back + sec / 10);
        assert_eq!(p.advance(back + sec / 10).unwrap().unwrap()[0], 6);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
