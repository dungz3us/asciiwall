//! The `.asc` file format: a grid of colored glyphs per frame.
//!
//! Layout (little endian):
//!
//! ```text
//! magic     "ASCW"
//! version   u16
//! flags     u16            reserved, 0
//! cols      u16
//! rows      u16
//! fps_num   u32
//! fps_den   u32
//! frames    u32            patched once writing finishes
//! charset   u16 len + UTF-8 bytes
//! payload   zstd stream of frames
//! ```
//!
//! Each frame is `cols * rows` cells of 4 bytes (`glyph`, `r`, `g`, `b`),
//! XORed with the previous frame. Cells that did not change become zeros,
//! which zstd compresses to almost nothing.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};

pub const MAGIC: &[u8; 4] = b"ASCW";
pub const VERSION: u16 = 1;
pub const CELL_BYTES: usize = 4;
pub const DEFAULT_CHARSET: &str = " .:-=+*#%@";

/// Named charsets, darkest glyph first. Every glyph is in the renderer's
/// bundled font (`asciiwall-daemon` tests that).
pub const CHARSETS: &[(&str, &str)] = &[
    ("classic", DEFAULT_CHARSET),
    (
        "detailed",
        " .'`^\",:;Il!i><~+_-?][}{1)(|\\/tfjrxnuvczXYUJCLQ0OZmwqpdbkhao*#MW&8%B@$",
    ),
    ("blocks", " ░▒▓█"),
    ("dots", " ·•●"),
    ("binary", " 10"),
];

/// A charset by name (see [`CHARSETS`]), or `spec` itself.
pub fn charset(spec: &str) -> &str {
    CHARSETS
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(spec))
        .map_or(spec, |(_, glyphs)| glyphs)
}

/// Offset of the `frames` field, patched by [`Writer::finish`].
const FRAMES_OFFSET: u64 = 4 + 2 + 2 + 2 + 2 + 4 + 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cell {
    pub glyph: u8,
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Cell {
    pub fn from_bytes(b: &[u8]) -> Self {
        Cell {
            glyph: b[0],
            r: b[1],
            g: b[2],
            b: b[3],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    pub cols: u16,
    pub rows: u16,
    pub fps_num: u32,
    pub fps_den: u32,
    pub frame_count: u32,
    pub charset: String,
}

impl Header {
    pub fn cells(&self) -> usize {
        self.cols as usize * self.rows as usize
    }

    pub fn frame_bytes(&self) -> usize {
        self.cells() * CELL_BYTES
    }

    pub fn fps(&self) -> f64 {
        self.fps_num as f64 / self.fps_den.max(1) as f64
    }

    pub fn glyphs(&self) -> Vec<char> {
        self.charset.chars().collect()
    }

    fn validate(&self) -> Result<()> {
        ensure!(self.cols > 0 && self.rows > 0, "grid size must be non-zero");
        ensure!(
            self.fps_num > 0 && self.fps_den > 0,
            "frame rate must be positive"
        );
        let n = self.charset.chars().count();
        ensure!(
            (1..=256).contains(&n),
            "charset must have 1 to 256 characters, got {n}"
        );
        ensure!(self.charset.len() <= u16::MAX as usize, "charset too long");
        Ok(())
    }

    fn write_to(&self, w: &mut impl Write) -> io::Result<()> {
        w.write_all(MAGIC)?;
        w.write_all(&VERSION.to_le_bytes())?;
        w.write_all(&0u16.to_le_bytes())?;
        w.write_all(&self.cols.to_le_bytes())?;
        w.write_all(&self.rows.to_le_bytes())?;
        w.write_all(&self.fps_num.to_le_bytes())?;
        w.write_all(&self.fps_den.to_le_bytes())?;
        w.write_all(&self.frame_count.to_le_bytes())?;
        w.write_all(&(self.charset.len() as u16).to_le_bytes())?;
        w.write_all(self.charset.as_bytes())
    }

    fn read_from(r: &mut impl Read) -> Result<Self> {
        let mut magic = [0u8; 4];
        r.read_exact(&mut magic).context("file too short")?;
        ensure!(&magic == MAGIC, "not an asciiwall .asc file");
        let version = read_u16(r)?;
        if version != VERSION {
            bail!("unsupported .asc version {version} (this build reads {VERSION})");
        }
        let _flags = read_u16(r)?;
        let cols = read_u16(r)?;
        let rows = read_u16(r)?;
        let fps_num = read_u32(r)?;
        let fps_den = read_u32(r)?;
        let frame_count = read_u32(r)?;
        let len = read_u16(r)? as usize;
        let mut buf = vec![0u8; len];
        r.read_exact(&mut buf)?;
        let charset = String::from_utf8(buf).context("charset is not valid UTF-8")?;
        let header = Header {
            cols,
            rows,
            fps_num,
            fps_den,
            frame_count,
            charset,
        };
        header.validate()?;
        Ok(header)
    }
}

fn read_u16(r: &mut impl Read) -> io::Result<u16> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b)?;
    Ok(u16::from_le_bytes(b))
}

fn read_u32(r: &mut impl Read) -> io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

/// Streams frames into an `.asc` file.
pub struct Writer {
    header: Header,
    enc: zstd::stream::write::Encoder<'static, BufWriter<File>>,
    prev: Vec<u8>,
    scratch: Vec<u8>,
}

impl Writer {
    /// `header.frame_count` is ignored; it is filled in by [`Writer::finish`].
    pub fn create(path: &Path, mut header: Header, level: i32) -> Result<Self> {
        header.validate()?;
        header.frame_count = 0;
        let file = File::create(path).with_context(|| format!("creating {}", path.display()))?;
        let mut out = BufWriter::new(file);
        header.write_to(&mut out)?;
        let enc = zstd::stream::write::Encoder::new(out, level)?;
        let size = header.frame_bytes();
        Ok(Writer {
            header,
            enc,
            prev: vec![0; size],
            scratch: vec![0; size],
        })
    }

    /// Appends one frame of `cols * rows * 4` bytes.
    pub fn push(&mut self, frame: &[u8]) -> Result<()> {
        ensure!(frame.len() == self.prev.len(), "frame has wrong size");
        for ((s, &f), p) in self.scratch.iter_mut().zip(frame).zip(&mut self.prev) {
            *s = f ^ *p;
            *p = f;
        }
        self.enc.write_all(&self.scratch)?;
        self.header.frame_count += 1;
        Ok(())
    }

    pub fn finish(self) -> Result<Header> {
        let out = self.enc.finish()?;
        let mut file = out.into_inner().map_err(|e| e.into_error())?;
        file.seek(SeekFrom::Start(FRAMES_OFFSET))?;
        file.write_all(&self.header.frame_count.to_le_bytes())?;
        file.sync_all().ok();
        Ok(self.header)
    }
}

/// Reads frames from an `.asc` file, with cheap rewinding for looping.
pub struct Reader {
    header: Header,
    data_start: u64,
    dec: Option<zstd::stream::read::Decoder<'static, BufReader<File>>>,
    frame: Vec<u8>,
    scratch: Vec<u8>,
    index: u32,
}

impl Reader {
    pub fn open(path: &Path) -> Result<Self> {
        let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
        let mut buf = BufReader::new(file);
        let header = Header::read_from(&mut buf)?;
        let data_start = buf.stream_position()?;
        let size = header.frame_bytes();
        Ok(Reader {
            dec: Some(zstd::stream::read::Decoder::with_buffer(buf)?),
            header,
            data_start,
            frame: vec![0; size],
            scratch: vec![0; size],
            index: 0,
        })
    }

    pub fn header(&self) -> &Header {
        &self.header
    }

    /// Index of the next frame [`Reader::next_frame`] will return.
    pub fn position(&self) -> u32 {
        self.index
    }

    /// The most recently decoded frame (all zeros before the first one).
    pub fn frame(&self) -> &[u8] {
        &self.frame
    }

    /// Decodes the next frame. Returns `None` at the end of the file.
    pub fn next_frame(&mut self) -> Result<Option<&[u8]>> {
        if self.index >= self.header.frame_count {
            return Ok(None);
        }
        let dec = self.dec.as_mut().expect("decoder present");
        dec.read_exact(&mut self.scratch)
            .with_context(|| format!("reading frame {}", self.index))?;
        for (f, s) in self.frame.iter_mut().zip(&self.scratch) {
            *f ^= s;
        }
        self.index += 1;
        Ok(Some(&self.frame))
    }

    /// Goes back to the first frame.
    pub fn rewind(&mut self) -> Result<()> {
        let mut buf = self.dec.take().expect("decoder present").finish();
        buf.seek(SeekFrom::Start(self.data_start))?;
        self.dec = Some(zstd::stream::read::Decoder::with_buffer(buf)?);
        self.frame.fill(0);
        self.index = 0;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_rewind() {
        let dir = std::env::temp_dir().join(format!("asciiwall-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.asc");

        let header = Header {
            cols: 3,
            rows: 2,
            fps_num: 24,
            fps_den: 1,
            frame_count: 0,
            charset: DEFAULT_CHARSET.into(),
        };
        let frames: Vec<Vec<u8>> = (0..5u8)
            .map(|i| (0..24u8).map(|b| b.wrapping_mul(i + 1)).collect())
            .collect();

        let mut w = Writer::create(&path, header, 3).unwrap();
        for f in &frames {
            w.push(f).unwrap();
        }
        assert_eq!(w.finish().unwrap().frame_count, 5);

        let mut r = Reader::open(&path).unwrap();
        assert_eq!(r.header().frame_count, 5);
        assert_eq!(r.header().cols, 3);
        for pass in 0..2 {
            for f in &frames {
                assert_eq!(
                    r.next_frame().unwrap().unwrap(),
                    f.as_slice(),
                    "pass {pass}"
                );
            }
            assert!(r.next_frame().unwrap().is_none());
            r.rewind().unwrap();
        }
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn rejects_other_files() {
        let mut data: &[u8] = b"PNG\0garbage";
        assert!(Header::read_from(&mut data).is_err());
    }
}
