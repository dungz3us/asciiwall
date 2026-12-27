//! The loudness of what the computer is playing, for the `audio` style.
//!
//! Like the converter with ffmpeg, it links no audio library: a thread reads
//! the default output's monitor from `pw-record` (PipeWire) or `parec`
//! (PulseAudio) as 16 kHz mono and keeps a smoothed, self-adjusting level.

use std::io::Read as _;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const RATE: usize = 16_000;
/// One level per redraw at 30 fps.
const CHUNK: usize = RATE / 30;
/// Below this the level counts as silence: nothing to redraw for.
const QUIET: f32 = 0.01;
/// A level older than this means the stream stopped (nothing plays).
const STALE: Duration = Duration::from_millis(200);

static LEVEL: Mutex<Option<(f32, Instant)>> = Mutex::new(None);
static STARTED: AtomicBool = AtomicBool::new(false);

/// The current level, 0-1.
pub fn level() -> f32 {
    match *LEVEL.lock().unwrap_or_else(|e| e.into_inner()) {
        Some((level, at)) if at.elapsed() < STALE => level,
        _ => 0.0,
    }
}

/// Whether there is sound worth redrawing for.
pub fn active() -> bool {
    level() > QUIET
}

/// Starts listening, once per process. `wake` runs when sound starts after
/// silence, so an idle event loop wakes up to draw it.
pub fn listen(wake: impl Fn() + Send + 'static) {
    if !cfg!(target_os = "linux") || STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        if let Err(e) = run(&wake) {
            eprintln!("asciiwall: no sound for the audio effect: {e:#}");
        }
    });
}

fn recorders() -> [(&'static str, Vec<&'static str>); 2] {
    [
        (
            "pw-record",
            vec![
                "-P",
                "{ stream.capture.sink=true node.name=asciiwall node.description=asciiwall }",
                "--raw",
                "--format",
                "s16",
                "--rate",
                "16000",
                "--channels",
                "1",
                "--latency",
                "30ms",
                "-",
            ],
        ),
        (
            "parec",
            vec![
                "--device=@DEFAULT_MONITOR@",
                "--format=s16le",
                "--rate=16000",
                "--channels=1",
                "--latency-msec=30",
                "--client-name=asciiwall",
            ],
        ),
    ]
}

fn run(wake: &dyn Fn()) -> anyhow::Result<()> {
    let mut child = recorders()
        .into_iter()
        .find_map(|(program, args)| {
            Command::new(program)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .ok()
        })
        .ok_or_else(|| anyhow::anyhow!("neither pw-record nor parec could be started"))?;
    let mut out = child.stdout.take().expect("piped stdout");
    let mut meter = Meter::default();
    let mut buf = vec![0u8; CHUNK * 2];
    loop {
        out.read_exact(&mut buf)?;
        let was_active = active();
        let samples = buf
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes(*b));
        let level = meter.push(samples);
        *LEVEL.lock().unwrap_or_else(|e| e.into_inner()) = Some((level, Instant::now()));
        if !was_active && level > QUIET {
            wake();
        }
    }
}

/// Turns chunks of samples into a 0-1 level: quick to rise, slow to fall, and
/// scaled to the recent peak so quiet and loud music both move the picture.
#[derive(Default)]
struct Meter {
    level: f32,
    peak: f32,
}

impl Meter {
    fn push(&mut self, samples: impl Iterator<Item = i16>) -> f32 {
        let (mut sum, mut n) = (0.0f64, 0usize);
        for s in samples {
            let v = s as f64 / 32768.0;
            sum += v * v;
            n += 1;
        }
        let rms = (sum / n.max(1) as f64).sqrt() as f32;
        // The peak falls to a tenth in about 8 s (240 chunks).
        self.peak = rms.max(self.peak * 0.99).max(0.02);
        let target = if rms < 0.003 {
            0.0
        } else {
            (rms / self.peak).min(1.0)
        };
        self.level = if target > self.level {
            target
        } else {
            self.level * 0.85 + target * 0.15
        };
        if self.level < QUIET / 2.0 {
            self.level = 0.0;
        }
        self.level
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meter_rises_fast_and_falls_slowly() {
        let mut m = Meter::default();
        let loud = || (0..CHUNK).map(|i| if i % 2 == 0 { 8000 } else { -8000 });
        let silent = || std::iter::repeat_n(0i16, CHUNK);
        assert_eq!(m.push(silent()), 0.0);
        assert!(m.push(loud()) > 0.9, "jumps up at once");
        let after = m.push(silent());
        assert!(after > 0.5 && after < 0.9, "then decays: {after}");
        for _ in 0..60 {
            m.push(silent());
        }
        assert_eq!(m.push(silent()), 0.0, "and reaches silence");
    }
}
