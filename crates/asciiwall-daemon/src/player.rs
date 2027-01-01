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
    /// Shortest time between two redraws of a video, if limited.
    limit: Option<Duration>,
    effect_time: Duration,
    /// Video clock: timeline frame `shown` is on screen; frame 0 was at `start`.
    start: Instant,
    shown: u64,
    /// With a `limit`: how many times it had passed at the last redraw.
    slot: u64,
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
            limit: None,
            effect_time: Duration::from_secs_f64(1.0 / EFFECT_FPS),
            start: now,
            shown: 0,
            slot: 0,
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

    /// Redraws at most `fps` times a second. A video keeps its speed and
    /// skips frames.
    pub fn set_max_fps(&mut self, fps: Option<u16>, now: Instant) {
        let now = self.paused_at.unwrap_or(now);
        let time = fps.map(|fps| Duration::from_secs_f64(1.0 / fps.max(1) as f64));
        self.limit = time.filter(|t| *t > self.frame_time);
        self.slot = self.limit.map_or(0, |t| periods(now - self.start, t));
        let effect = Duration::from_secs_f64(1.0 / EFFECT_FPS);
        self.effect_time = time.map_or(effect, |t| t.max(effect));
        self.ticks = periods(now - self.born, self.effect_time);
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
        (self.start, self.born) = (now, now);
        (self.shown, self.slot, self.ticks) = (0, 0, 0);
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
            let (time, n) = match self.limit {
                Some(limit) => (limit, self.slot),
                None => (self.frame_time, self.shown),
            };
            Some(self.start + time.mul_f64((n + 1) as f64))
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
            self.ticks = periods(now.duration_since(self.born), self.effect_time);
            return Ok(None);
        }
        let elapsed = now.duration_since(self.start);
        if let Some(limit) = self.limit {
            self.slot = periods(elapsed, limit);
        }
        let target = periods(elapsed, self.frame_time);
        // Whole rounds of the video change nothing (short clips with a low
        // limit, or far behind after a suspend).
        let steps = target.saturating_sub(self.shown) % self.header.frame_count as u64;
        self.shown = self.shown.max(target);
        if steps == 0 {
            return Ok(None);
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

/// How many whole `period`s fit in `time`. The epsilon keeps a wake-up exactly
/// at the end of one from rounding down.
fn periods(time: Duration, period: Duration) -> u64 {
    (time.as_secs_f64() / period.as_secs_f64() + 1e-6) as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use asciiwall_core::{DEFAULT_CHARSET, Writer};

    /// Plays a file of `frames` frames at 10 fps; frame `i` is all `i`.
    fn player(name: &str, frames: u8, style: Style) -> Player {
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("asciiwall-player-{name}-{pid}.asc"));
        let header = Header {
            cols: 1,
            rows: 1,
            fps_num: 10,
            fps_den: 1,
            frame_count: 0,
            charset: DEFAULT_CHARSET.into(),
        };
        let mut w = Writer::create(&path, header, 3).unwrap();
        for i in 0..frames {
            w.push(&[i, i, i, i]).unwrap();
        }
        w.finish().unwrap();
        let mut p = Player::open(&path, None, style).unwrap();
        p.begin().unwrap();
        std::fs::remove_file(&path).unwrap();
        p
    }

    /// Redraws whenever due until `end`: the frames shown, and how many
    /// redraws there were.
    fn play(p: &mut Player, end: Instant) -> (Vec<u8>, usize) {
        let (mut shown, mut redraws) = (Vec::new(), 0);
        while let Some(due) = p.next_due(end).filter(|due| *due <= end) {
            shown.extend(p.advance(due).unwrap().map(|f| f[0]));
            redraws += 1;
            assert!(p.next_due(due).unwrap() > due, "moves on");
        }
        (shown, redraws)
    }

    #[test]
    fn a_limit_skips_frames_but_keeps_the_speed() {
        let sec = Duration::from_secs(1);
        let mut p = player("limit", 20, Style::default());
        let t0 = p.start;
        p.set_max_fps(Some(5), t0);
        assert_eq!(play(&mut p, t0 + sec), (vec![2, 4, 6, 8, 10], 5));
        // Not a divisor of the frame rate: even steps of the newest frame.
        p.set_max_fps(Some(4), t0 + sec);
        assert_eq!(play(&mut p, t0 + 2 * sec), (vec![12, 15, 17, 0], 4));
        // Above the video's own rate it does nothing.
        p.set_max_fps(Some(30), t0 + 2 * sec);
        assert_eq!(play(&mut p, t0 + 2 * sec + sec / 2).0, [1, 2, 3, 4, 5]);

        // A clip shorter than the time between two redraws.
        let mut p = player("short", 3, Style::default());
        let t0 = p.start;
        p.set_max_fps(Some(2), t0);
        assert_eq!(play(&mut p, t0 + 2 * sec), (vec![2, 1, 0, 2], 4));

        // Effects on a still image.
        let style = Style {
            rain: 1.0,
            ..Style::default()
        };
        let mut p = player("still", 1, style);
        let t0 = p.start;
        assert_eq!(play(&mut p, t0 + sec).1, 30);
        p.set_max_fps(Some(10), t0 + sec);
        assert_eq!(play(&mut p, t0 + 2 * sec).1, 10);
    }

    #[test]
    fn pause_freezes_and_resumes_where_it_stopped() {
        // A long reveal, so time() reports the raw effects clock.
        let style = Style {
            reveal: 60.0,
            ..Style::default()
        };
        let mut p = player("pause", 20, style);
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
    }
}
