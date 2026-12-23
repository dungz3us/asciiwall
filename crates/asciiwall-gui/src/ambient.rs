//! The light the preview throws on the window around it: the picture shrunk
//! to a few cells, blurred, and fading out with the distance.

use eframe::egui::{self, Color32, Rect};

/// The picture's part of the glow, in cells...
const COLS: usize = 32;
const ROWS: usize = 18;
/// ...and how far the light reaches past its edges.
const REACH: usize = 5;
const W: usize = COLS + 2 * REACH;
const H: usize = ROWS + 2 * REACH;
/// Samples per cell and axis.
const SAMPLES: usize = 3;
const STRENGTH: f32 = 0.5;
/// How much of a new frame is taken over at once, so cuts do not flash.
const FOLLOW: f32 = 0.15;

#[derive(Default)]
pub struct Ambient {
    cells: Vec<[f32; 3]>,
    texture: Option<egui::TextureHandle>,
}

impl Ambient {
    /// Takes the colors of an RGBA picture: gradually while it moves, at once
    /// for the first frame and for a `still`.
    pub fn update(&mut self, ctx: &egui::Context, rgba: &[u8], size: [usize; 2], still: bool) {
        let new = shrink(rgba, size[0], size[1]);
        if self.cells.len() == new.len() && !still {
            for (old, new) in self.cells.iter_mut().zip(new) {
                for (o, n) in old.iter_mut().zip(new) {
                    *o += (n - *o) * FOLLOW;
                }
            }
        } else {
            self.cells = new;
        }
        let image = glow(&self.cells);
        match &mut self.texture {
            Some(t) => t.set(image, egui::TextureOptions::LINEAR),
            None => {
                self.texture =
                    Some(ctx.load_texture("ambient", image, egui::TextureOptions::LINEAR))
            }
        }
    }

    /// Paints the light around `picture`; draw the picture itself on top.
    pub fn paint(&self, painter: &egui::Painter, picture: Rect) {
        let Some(texture) = &self.texture else { return };
        let reach = REACH as f32
            * egui::vec2(
                picture.width() / COLS as f32,
                picture.height() / ROWS as f32,
            );
        let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        painter.image(texture.id(), picture.expand2(reach), uv, Color32::WHITE);
    }
}

/// Averages of a few samples per cell; reading every pixel is not worth it.
fn shrink(rgba: &[u8], width: usize, height: usize) -> Vec<[f32; 3]> {
    let pixels = rgba.as_chunks::<4>().0;
    let mut cells = Vec::with_capacity(COLS * ROWS);
    for row in 0..ROWS {
        for col in 0..COLS {
            let mut sum = [0.0; 3];
            for s in 0..SAMPLES * SAMPLES {
                // Sample centers, spread evenly over the picture.
                let x = (2 * (col * SAMPLES + s % SAMPLES) + 1) * width / (2 * COLS * SAMPLES);
                let y = (2 * (row * SAMPLES + s / SAMPLES) + 1) * height / (2 * ROWS * SAMPLES);
                if let Some(p) = pixels.get(y * width + x) {
                    for (sum, v) in sum.iter_mut().zip(p) {
                        *sum += *v as f32;
                    }
                }
            }
            cells.push(sum.map(|v| v / (SAMPLES * SAMPLES) as f32));
        }
    }
    cells
}

fn glow(cells: &[[f32; 3]]) -> egui::ColorImage {
    // Edge colors continue outwards, then everything is blurred.
    let inner = |i: usize, n: usize| i.saturating_sub(REACH).min(n - 1);
    let mut light: Vec<[f32; 3]> = (0..W * H)
        .map(|i| cells[inner(i / W, ROWS) * COLS + inner(i % W, COLS)])
        .collect();
    for _ in 0..2 {
        light = blur(&light, 1, W);
        light = blur(&light, W, H);
    }
    let pixels = light.iter().enumerate().map(|(i, c)| {
        let outside = |i: usize, n: usize| {
            let past = REACH
                .saturating_sub(i)
                .max((i + 1).saturating_sub(REACH + n));
            past as f32 / REACH as f32
        };
        let far = outside(i % W, COLS).hypot(outside(i / W, ROWS)).min(1.0);
        let a = STRENGTH * (1.0 - far).powi(2);
        let f = |v: f32| (v * a) as u8;
        // Additive: the light only ever brightens the background.
        Color32::from_rgba_premultiplied(f(c[0]), f(c[1]), f(c[2]), 0)
    });
    egui::ColorImage::new([W, H], pixels.collect())
}

/// Averages each cell with its neighbors along one axis. `stride` is the
/// distance between them, `len` the length of the axis.
fn blur(cells: &[[f32; 3]], stride: usize, len: usize) -> Vec<[f32; 3]> {
    const RADIUS: usize = 2;
    (0..cells.len())
        .map(|i| {
            let at = i / stride % len;
            let (from, to) = (at.saturating_sub(RADIUS), (at + RADIUS).min(len - 1));
            let mut sum = [0.0; 3];
            for j in from..=to {
                let c = cells[i + j * stride - at * stride];
                for (s, v) in sum.iter_mut().zip(c) {
                    *s += v;
                }
            }
            sum.map(|v| v / (to - from + 1) as f32)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glow_has_the_nearest_color_and_fades_out() {
        // Left half red, right half blue.
        let (w, h) = (320, 180);
        let rgba: Vec<u8> = (0..w * h)
            .flat_map(|i| {
                if i % w < w / 2 {
                    [255, 0, 0, 255]
                } else {
                    [0, 0, 255, 255]
                }
            })
            .collect();
        let cells = shrink(&rgba, w, h);
        assert_eq!(cells.len(), COLS * ROWS);
        assert_eq!(
            (cells[0], cells[COLS - 1]),
            ([255.0, 0.0, 0.0], [0.0, 0.0, 255.0])
        );
        let image = glow(&cells);
        let at = |x: usize, y: usize| image.pixels()[y * W + x];
        let (left, right) = (at(REACH - 1, H / 2), at(W - REACH, H / 2));
        assert!(left.r() > 50 && left.b() == 0, "{left:?}");
        assert!(right.b() > 50 && right.r() == 0, "{right:?}");
        assert_eq!(at(0, 0), Color32::TRANSPARENT, "nothing left in the corner");
        assert!(at(0, H / 2).r() < left.r());
    }
}
