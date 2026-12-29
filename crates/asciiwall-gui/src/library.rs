//! The wallpaper files on disk, with a thumbnail and facts about each.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::Result;
use asciiwall_config as config;
use asciiwall_core::{Header, Reader};
use eframe::egui::{self, Color32};

/// Thumbnails show at most this many frames in: the first ones are often
/// black, and every frame before it has to be decoded.
const THUMB_FRAME: u32 = 90;

/// Tells whether a file changed: its time and size.
type Stamp = (Option<SystemTime>, u64);

/// A wallpaper file on disk.
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub header: Option<Header>,
    stamp: Stamp,
    /// A frame as one pixel per cell, uploaded on first use.
    thumb: Option<egui::ColorImage>,
    texture: Option<egui::TextureHandle>,
}

impl Entry {
    fn load(path: PathBuf, stamp: Stamp) -> Self {
        let name = path.file_stem().map_or_else(
            || path.display().to_string(),
            |s| s.to_string_lossy().into(),
        );
        let header = Reader::open(&path).ok().map(|r| r.header().clone());
        let thumb = thumbnail(&path).ok();
        Entry {
            path,
            name,
            header,
            stamp,
            thumb,
            texture: None,
        }
    }

    pub fn texture(&mut self, ctx: &egui::Context) -> Option<&egui::TextureHandle> {
        if self.texture.is_none()
            && let Some(image) = self.thumb.take()
        {
            let name = format!("thumb:{}", self.path.display());
            self.texture = Some(ctx.load_texture(name, image, egui::TextureOptions::LINEAR));
        }
        self.texture.as_ref()
    }

    /// "0:25", or "Still" for a picture.
    pub fn length(&self) -> Option<String> {
        let h = self.header.as_ref()?;
        if h.frame_count <= 1 {
            return Some("Still".into());
        }
        let s = (h.frame_count as f64 / h.fps()).round().max(1.0) as u64;
        Some(format!("{}:{:02}", s / 60, s % 60))
    }

    /// "320 × 90 characters  ·  754 frames at 30 fps  ·  9.3 MiB"
    pub fn summary(&self) -> String {
        let Some(h) = &self.header else {
            return "This file cannot be read".into();
        };
        let mut parts = vec![format!("{} × {} characters", h.cols, h.rows)];
        parts.push(if h.frame_count <= 1 {
            "Still image".into()
        } else {
            format!("{} frames at {:.0} fps", h.frame_count, h.fps())
        });
        parts.push(human_size(self.stamp.1));
        parts.join("  ·  ")
    }
}

/// The files in the data directory, plus `extra` wherever they are. Files
/// that did not change since `old` keep their thumbnails.
pub fn scan(mut old: Vec<Entry>, extra: impl IntoIterator<Item = PathBuf>) -> Vec<Entry> {
    let mut paths: Vec<PathBuf> = config::data_dir()
        .ok()
        .and_then(|dir| std::fs::read_dir(dir).ok())
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| is_asc(p))
        .collect();
    paths.extend(extra.into_iter().filter(|p| p.exists()));
    paths.sort();
    paths.dedup();
    paths
        .into_iter()
        .map(|path| {
            let meta = std::fs::metadata(&path).ok();
            let stamp = (
                meta.as_ref().and_then(|m| m.modified().ok()),
                meta.map_or(0, |m| m.len()),
            );
            match old.iter().position(|e| e.path == path && e.stamp == stamp) {
                Some(i) => old.swap_remove(i),
                None => Entry::load(path, stamp),
            }
        })
        .collect()
}

pub fn is_asc(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("asc"))
}

/// The frame that stands for a whole file.
pub fn thumb_frame(header: &Header) -> u32 {
    (header.frame_count / 4).min(THUMB_FRAME)
}

/// One pixel per cell of a frame a little way in, darkened by how much of
/// the cell its glyph covers, roughly as the wallpaper looks.
fn thumbnail(path: &Path) -> Result<egui::ColorImage> {
    let mut reader = Reader::open(path)?;
    let header = reader.header().clone();
    let target = thumb_frame(&header);
    while reader.position() <= target {
        if reader.next_frame()?.is_none() {
            break;
        }
    }
    let top = header.glyphs().len().saturating_sub(1).max(1) as f32;
    let pixels = reader
        .frame()
        .as_chunks::<{ asciiwall_core::CELL_BYTES }>()
        .0
        .iter()
        .map(|c| {
            let k = 0.3 + 0.7 * (c[0] as f32 / top).min(1.0);
            let f = |v: u8| (v as f32 * k) as u8;
            Color32::from_rgb(f(c[1]), f(c[2]), f(c[3]))
        })
        .collect();
    Ok(egui::ColorImage::new(
        [header.cols as usize, header.rows as usize],
        pixels,
    ))
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut v = bytes as f64;
    let mut unit = 0;
    while v >= 1024.0 && unit < UNITS.len() - 1 {
        v /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[unit])
    }
}
