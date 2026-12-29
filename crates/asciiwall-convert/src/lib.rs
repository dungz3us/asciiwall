//! Image/video → `.asc` conversion.
//!
//! Decoding and scaling are done by the `ffmpeg` and `ffprobe` command-line
//! tools, so asciiwall itself never links a video library. ffmpeg scales the
//! source straight down to one pixel per cell (area averaging), and each pixel
//! becomes a glyph picked by brightness, keeping the pixel's color. Dark and
//! strongly colored sources are brightened first (see [`tone`]).

pub mod sources;
mod tone;

use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail, ensure};
use asciiwall_core::{CELL_BYTES, DEFAULT_CHARSET, Header, Writer};

use serde::{Deserialize, Serialize};
use tone::{Histogram, Tone};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    /// Grid width in characters.
    pub cols: u16,
    /// Grid height; derived from the source aspect ratio when `None`.
    pub rows: Option<u16>,
    /// Output frame rate; the source rate (capped at `max_fps`) when `None`.
    pub fps: Option<f64>,
    pub max_fps: f64,
    /// Glyphs from darkest to brightest.
    pub charset: String,
    /// Width / height of one terminal or font cell.
    pub cell_aspect: f64,
    /// Bits kept per color channel (1-8). Fewer bits = smaller files.
    pub color_bits: u8,
    /// Use bright glyphs for dark pixels (for light backgrounds).
    pub invert: bool,
    /// Brighten dark and strongly colored sources, which would otherwise get
    /// sparse glyphs and look dim.
    pub auto_brightness: bool,
    /// Only convert the first N seconds.
    pub max_seconds: Option<f64>,
    /// zstd level, 1-22.
    pub level: i32,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            cols: 160,
            rows: None,
            fps: None,
            max_fps: 30.0,
            charset: DEFAULT_CHARSET.into(),
            cell_aspect: 0.5,
            color_bits: 6,
            invert: false,
            auto_brightness: true,
            max_seconds: None,
            level: 12,
        }
    }
}

/// Letter sizes to choose from, as characters across the picture: the fewer,
/// the larger the letters.
pub const SIZES: [u16; 9] = [480, 400, 320, 280, 240, 200, 160, 130, 100];
/// The one the front-ends start with.
pub const DEFAULT_COLS: u16 = 200;

/// The place in [`SIZES`] of what is closest to `cols`.
pub fn nearest_size(cols: u16) -> usize {
    (0..SIZES.len())
        .min_by_key(|&i| SIZES[i].abs_diff(cols))
        .unwrap_or(0)
}

/// Characters across for a new conversion, from the config's `cols`.
pub fn wanted_cols(configured: Option<u16>) -> u16 {
    configured.unwrap_or(DEFAULT_COLS).clamp(10, 1000)
}

impl Options {
    /// The same conversion, `cols` characters wide.
    pub fn resized(self, cols: u16) -> Self {
        let scale = cols as f64 / self.cols.max(1) as f64;
        let rows = |r| (r as f64 * scale).round().clamp(1.0, u16::MAX as f64) as u16;
        Options {
            cols,
            rows: self.rows.map(rows),
            ..self
        }
    }
}

#[derive(Clone, Debug)]
pub struct Probe {
    pub width: u32,
    pub height: u32,
    /// `None` for still images or when ffprobe does not know.
    pub fps: Option<f64>,
    /// Seconds, when known.
    pub duration: Option<f64>,
    pub still: bool,
}

pub fn probe(input: &Path) -> Result<Probe> {
    let out = tool("ffprobe")
        .args(["-v", "error", "-select_streams", "v:0"])
        .args([
            "-show_entries",
            "stream=width,height,avg_frame_rate:format=format_name,duration",
        ])
        .args(["-of", "default=noprint_wrappers=1"])
        .arg(input)
        .output()
        .map_err(|e| missing_tool(e, "ffprobe"))?;
    if !out.status.success() {
        bail!(
            "ffprobe could not read {}: {}",
            input.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }

    let (mut width, mut height, mut fps, mut format) = (0, 0, None, String::new());
    let mut duration = None;
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        match line.split_once('=') {
            Some(("width", v)) => width = v.trim().parse().unwrap_or(0),
            Some(("height", v)) => height = v.trim().parse().unwrap_or(0),
            Some(("avg_frame_rate", v)) => fps = parse_rate(v.trim()),
            Some(("duration", v)) => duration = v.trim().parse().ok().filter(|d| *d > 0.0),
            Some(("format_name", v)) => format = v.trim().to_owned(),
            _ => {}
        }
    }
    ensure!(
        width > 0 && height > 0,
        "{} has no video or image stream",
        input.display()
    );
    let still = format == "image2" || format.ends_with("_pipe");
    Ok(Probe {
        width,
        height,
        fps: if still { None } else { fps },
        duration: if still { None } else { duration },
        still,
    })
}

fn parse_rate(s: &str) -> Option<f64> {
    let (n, d) = s.split_once('/').unwrap_or((s, "1"));
    let (n, d): (f64, f64) = (n.parse().ok()?, d.parse().ok()?);
    (n > 0.0 && d > 0.0).then_some(n / d)
}

/// `name` from the `PATH`. Apps opened from the Finder or the Dock get a
/// `PATH` without the package managers that install ffmpeg on macOS, so look
/// there too.
fn tool(name: &str) -> Command {
    const MAC_DIRS: [&str; 3] = ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"];
    let in_dir = |dir: &Path| Some(dir.join(name)).filter(|p| p.is_file());
    let path = std::env::var_os("PATH").unwrap_or_default();
    if cfg!(target_os = "macos")
        && !std::env::split_paths(&path).any(|d| in_dir(&d).is_some())
        && let Some(found) = MAC_DIRS.iter().find_map(|d| in_dir(Path::new(d)))
    {
        return Command::new(found);
    }
    Command::new(name)
}

fn missing_tool(e: std::io::Error, tool: &str) -> anyhow::Error {
    if e.kind() == ErrorKind::NotFound {
        anyhow::anyhow!("`{tool}` not found: install ffmpeg (it provides ffmpeg and ffprobe)")
    } else {
        anyhow::Error::new(e).context(format!("running {tool}"))
    }
}

/// Converts `input` to an `.asc` file. `progress` gets the number of frames
/// written so far. `output` only changes once the conversion has succeeded.
pub fn convert(
    input: &Path,
    output: &Path,
    opts: &Options,
    progress: impl FnMut(u32),
) -> Result<Header> {
    write_whole(output, |part| convert_to(input, part, opts, None, progress))
}

/// Converts only the frame `at` seconds in, to see what [`convert`] would
/// make of it: the brightness is still fitted to the whole clip.
pub fn convert_frame(input: &Path, output: &Path, opts: &Options, at: f64) -> Result<Header> {
    write_whole(output, |part| {
        convert_to(input, part, opts, Some(at), |_| {})
    })
}

/// Runs `write` on a path next to `output` and moves the file into place if
/// it succeeds, so nobody lists or plays a file that is still being written.
fn write_whole<T>(output: &Path, write: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
    let mut part = output.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    let result = write(&part).and_then(|r| {
        std::fs::rename(&part, output).with_context(|| format!("writing {}", output.display()))?;
        Ok(r)
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

fn convert_to(
    input: &Path,
    output: &Path,
    opts: &Options,
    only: Option<f64>,
    mut progress: impl FnMut(u32),
) -> Result<Header> {
    ensure!(opts.cols > 0, "cols must be positive");
    ensure!(
        (1..=8).contains(&opts.color_bits),
        "color bits must be between 1 and 8"
    );
    let glyph_count = opts.charset.chars().count();
    ensure!(
        (1..=256).contains(&glyph_count),
        "charset must have 1 to 256 characters"
    );

    let src = probe(input)?;
    let cols = opts.cols;
    let rows = match opts.rows {
        Some(r) => r,
        None => {
            let r = cols as f64 * src.height as f64 / src.width as f64 * opts.cell_aspect;
            r.round().clamp(1.0, u16::MAX as f64) as u16
        }
    };
    ensure!(rows > 0, "rows must be positive");

    // Rational frame rate in thousandths, so 29.97 survives.
    let fps = if src.still {
        1.0
    } else {
        opts.fps.or(src.fps).unwrap_or(24.0).min(opts.max_fps)
    };
    ensure!(fps > 0.0, "fps must be positive");
    let (fps_num, fps_den) = ((fps * 1000.0).round() as u32, 1000u32);

    let mut filter = format!("scale={cols}:{rows}:flags=area");
    if !src.still && only.is_none() {
        filter = format!("fps={fps_num}/{fps_den},{filter}");
    }

    let tone = if opts.auto_brightness {
        Tone::fit(&sample(input, &src, cols, rows, opts.max_seconds))
    } else {
        Tone::NEUTRAL
    };

    let mut cmd = tool("ffmpeg");
    cmd.args(["-v", "error", "-nostdin"]);
    if let Some(at) = only.filter(|_| !src.still) {
        cmd.args(["-ss", &at.to_string()]);
    }
    cmd.arg("-i").arg(input);
    cmd.args(["-an", "-sn", "-vf", &filter]);
    if src.still || only.is_some() {
        cmd.args(["-frames:v", "1"]);
    } else if let Some(t) = opts.max_seconds {
        cmd.args(["-t", &t.to_string()]);
    }
    cmd.args(["-f", "rawvideo", "-pix_fmt", "rgb24", "-"]);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        // Captured, not inherited: a TUI calling us owns the terminal.
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| missing_tool(e, "ffmpeg"))?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    // Drained on its own thread so a chatty ffmpeg never blocks on a full pipe.
    let mut stderr = child.stderr.take().expect("piped stderr");
    let errors = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
        text
    });

    let header = Header {
        cols,
        rows,
        fps_num,
        fps_den,
        frame_count: 0,
        charset: opts.charset.clone(),
    };
    let mut writer = Writer::create(output, header, opts.level)?;

    let lut = tone.glyph_lut(glyph_count, opts.invert);
    let mask = 0xFFu8 << (8 - opts.color_bits);
    let cells = cols as usize * rows as usize;
    let mut rgb = vec![0u8; cells * 3];
    let mut frame = vec![0u8; cells * CELL_BYTES];
    let mut written = 0u32;

    loop {
        match stdout.read_exact(&mut rgb) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e).context("reading frames from ffmpeg"),
        }
        let (pixels, _) = rgb.as_chunks::<3>();
        let (cells_out, _) = frame.as_chunks_mut::<CELL_BYTES>();
        for (&rgb, cell) in pixels.iter().zip(cells_out) {
            cell[0] = lut[tone.level(rgb) as usize];
            for (out, v) in cell[1..].iter_mut().zip(tone.color(rgb)) {
                *out = v & mask;
            }
        }
        writer.push(&frame)?;
        written += 1;
        progress(written);
    }

    let status = child.wait()?;
    let errors = errors.join().unwrap_or_default();
    if !status.success() {
        let last = errors.lines().rev().find(|l| !l.trim().is_empty());
        match last {
            Some(line) => bail!(
                "ffmpeg failed while decoding {}: {}",
                input.display(),
                line.trim()
            ),
            None => bail!("ffmpeg failed while decoding {}", input.display()),
        }
    }
    ensure!(
        written > 0,
        "ffmpeg produced no frames from {}",
        input.display()
    );
    writer.finish()
}

/// How bright the source is, from frames spread over the part that will be
/// converted. Every problem just means fewer samples: the conversion itself
/// reports what is wrong with a file.
fn sample(input: &Path, src: &Probe, cols: u16, rows: u16, max_seconds: Option<f64>) -> Histogram {
    const SAMPLES: usize = 12;
    const WORKERS: usize = 4;
    let grab = |before: &[&str], after: &[&str], fps: &str| -> Vec<u8> {
        let out = tool("ffmpeg")
            .args(["-v", "error", "-nostdin"])
            .args(before)
            .arg("-i")
            .arg(input)
            .args(["-an", "-sn", "-vf"])
            .arg(format!("{fps}scale={cols}:{rows}:flags=area"))
            .args(after)
            .args(["-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        out.map(|o| o.stdout).unwrap_or_default()
    };
    let one = ["-frames:v", "1"];
    let mut histogram = Histogram::default();
    if src.still {
        histogram.add(&grab(&[], &one, ""));
        return histogram;
    }
    let Some(duration) = src.duration else {
        histogram.add(&grab(&[], &["-t", "30"], "fps=1,"));
        return histogram;
    };
    let length = max_seconds.map_or(duration, |m| m.min(duration));
    let at = |i: usize| (length * (i as f64 + 0.5) / SAMPLES as f64).to_string();
    std::thread::scope(|s| {
        let workers: Vec<_> = (0..WORKERS)
            .map(|w| {
                let (grab, at) = (&grab, &at);
                s.spawn(move || {
                    let mine = (w..SAMPLES).step_by(WORKERS);
                    mine.map(|i| grab(&["-ss", &at(i)], &one, ""))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for w in workers {
            for frame in w.join().unwrap_or_default() {
                histogram.add(&frame);
            }
        }
    });
    histogram
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates() {
        assert_eq!(parse_rate("30/1"), Some(30.0));
        assert!((parse_rate("30000/1001").unwrap() - 29.97).abs() < 0.01);
        assert_eq!(parse_rate("0/0"), None);
    }

    #[test]
    fn resizing_keeps_the_shape() {
        let opts = Options {
            cols: 200,
            rows: Some(50),
            fps: Some(12.0),
            ..Default::default()
        };
        let small = opts.clone().resized(100);
        assert_eq!((small.cols, small.rows), (100, Some(25)));
        assert_eq!(small.resized(200), opts);
        assert_eq!(Options::default().resized(300).rows, None);
    }

    #[test]
    fn sizes() {
        assert_eq!(SIZES[nearest_size(DEFAULT_COLS)], DEFAULT_COLS);
        assert_eq!(SIZES[nearest_size(1000)], 480);
        assert_eq!(SIZES[nearest_size(10)], 100);
        assert_eq!((wanted_cols(None), wanted_cols(Some(0))), (200, 10));
    }

    #[test]
    fn output_is_replaced_only_when_complete() {
        let dir = std::env::temp_dir().join(format!("asciiwall-convert-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("a.asc");
        let read = || std::fs::read_to_string(&out).unwrap();
        std::fs::write(&out, "old").unwrap();

        let failed: Result<()> = write_whole(&out, |part| {
            std::fs::write(part, "half")?;
            bail!("no more")
        });
        assert!(failed.is_err());
        assert_eq!(read(), "old");

        write_whole(&out, |part| {
            std::fs::write(part, "new")?;
            assert_eq!(read(), "old");
            Ok(())
        })
        .unwrap();
        assert_eq!(read(), "new");
        // Nothing else is left behind.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
