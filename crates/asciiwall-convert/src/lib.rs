//! Image/video → `.asc` conversion.
//!
//! Decoding and scaling are done by the `ffmpeg` and `ffprobe` command-line
//! tools, so asciiwall itself never links a video library. ffmpeg scales the
//! source straight down to one pixel per cell (area averaging), and each pixel
//! becomes a glyph picked by brightness, keeping the pixel's color.

use std::io::{ErrorKind, Read};
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail, ensure};
use asciiwall_core::{CELL_BYTES, DEFAULT_CHARSET, Header, Writer};

#[derive(Clone, Debug)]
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
            max_seconds: None,
            level: 12,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Probe {
    pub width: u32,
    pub height: u32,
    /// `None` for still images or when ffprobe does not know.
    pub fps: Option<f64>,
    pub still: bool,
}

pub fn probe(input: &Path) -> Result<Probe> {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "v:0"])
        .args([
            "-show_entries",
            "stream=width,height,avg_frame_rate:format=format_name",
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
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        match line.split_once('=') {
            Some(("width", v)) => width = v.trim().parse().unwrap_or(0),
            Some(("height", v)) => height = v.trim().parse().unwrap_or(0),
            Some(("avg_frame_rate", v)) => fps = parse_rate(v.trim()),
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
        still,
    })
}

fn parse_rate(s: &str) -> Option<f64> {
    let (n, d) = s.split_once('/').unwrap_or((s, "1"));
    let (n, d): (f64, f64) = (n.parse().ok()?, d.parse().ok()?);
    (n > 0.0 && d > 0.0).then_some(n / d)
}

fn missing_tool(e: std::io::Error, tool: &str) -> anyhow::Error {
    if e.kind() == ErrorKind::NotFound {
        anyhow::anyhow!("`{tool}` not found: install ffmpeg (it provides ffmpeg and ffprobe)")
    } else {
        anyhow::Error::new(e).context(format!("running {tool}"))
    }
}

/// Converts `input` to an `.asc` file. `progress` gets the number of frames
/// written so far.
pub fn convert(
    input: &Path,
    output: &Path,
    opts: &Options,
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
    if !src.still {
        filter = format!("fps={fps_num}/{fps_den},{filter}");
    }

    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-nostdin", "-i"]).arg(input);
    cmd.args(["-an", "-sn", "-vf", &filter]);
    if src.still {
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

    let lut = glyph_lut(glyph_count, opts.invert);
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
        for (&[r, g, b], cell) in pixels.iter().zip(cells_out) {
            // Rec. 709 luma, integer math.
            let luma = (r as u32 * 54 + g as u32 * 183 + b as u32 * 19) >> 8;
            cell[0] = lut[luma as usize];
            cell[1] = r & mask;
            cell[2] = g & mask;
            cell[3] = b & mask;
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

/// Maps luma 0-255 to a glyph index.
fn glyph_lut(n: usize, invert: bool) -> [u8; 256] {
    let mut lut = [0u8; 256];
    for (l, slot) in lut.iter_mut().enumerate() {
        let i = (l * (n - 1) + 127) / 255;
        *slot = if invert { (n - 1 - i) as u8 } else { i as u8 };
    }
    lut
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
    fn lut_covers_charset() {
        let lut = glyph_lut(10, false);
        assert_eq!((lut[0], lut[255]), (0, 9));
        let inv = glyph_lut(10, true);
        assert_eq!((inv[0], inv[255]), (9, 0));
        assert_eq!(glyph_lut(1, false)[200], 0);
    }
}
