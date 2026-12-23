//! Automatic brightness. Glyphs are picked by brightness, and measured as
//! plain luma a saturated red or blue counts as dark even at full strength,
//! so such pictures (and dark ones) would be drawn with sparse glyphs. This
//! measures the whole source once and picks one fixed curve for all of its
//! frames, so nothing pumps or flickers. Sources that already use the full
//! range stay practically as they are.

/// Cells darker than this are background: they neither count nor matter.
const LIT: usize = 10;
/// The share of the lit cells that may end up at full brightness.
const WHITE: f64 = 0.98;
/// Limits, so the noise of a black video does not become the picture.
const MAX_STRETCH: f32 = 4.0;
const MAX_GAIN: f32 = 1.8;
/// Where the middle of the lit cells should be at least (0-1).
const MIDDLE: f32 = 0.35;
const MIN_GAMMA: f32 = 0.6;

/// Rec. 709 luma, integer math.
fn luma([r, g, b]: [u8; 3]) -> u8 {
    ((r as u32 * 54 + g as u32 * 183 + b as u32 * 19) >> 8) as u8
}

fn peak([r, g, b]: [u8; 3]) -> u8 {
    r.max(g).max(b)
}

/// Halfway between luma and the strongest channel: the same as luma for
/// grays, but a pure red is as bright as it looks.
fn vivid(rgb: [u8; 3]) -> u8 {
    ((luma(rgb) as u32 + peak(rgb) as u32) / 2) as u8
}

/// How many cells of the samples have which brightness.
pub struct Histogram {
    vivid: [u64; 256],
    peak: [u64; 256],
}

impl Default for Histogram {
    fn default() -> Self {
        Histogram {
            vivid: [0; 256],
            peak: [0; 256],
        }
    }
}

impl Histogram {
    /// Counts the pixels of an RGB picture.
    pub fn add(&mut self, rgb: &[u8]) {
        for &c in rgb.as_chunks::<3>().0 {
            self.vivid[vivid(c) as usize] += 1;
            self.peak[peak(c) as usize] += 1;
        }
    }
}

/// The brightness below which `share` of the lit cells are.
fn percentile(counts: &[u64; 256], share: f64) -> Option<f32> {
    let lit: u64 = counts[LIT..].iter().sum();
    let (total, wanted) = (counts.iter().sum::<u64>(), (lit as f64 * share) as u64);
    // A handful of cells says nothing about the picture.
    if lit * 1000 < total || lit == 0 {
        return None;
    }
    let mut seen = 0;
    (LIT..256)
        .find(|&i| {
            seen += counts[i];
            seen > wanted
        })
        .map(|i| i as f32)
}

/// One brightness curve for a whole source.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tone {
    /// Measure brightness as [`vivid`] instead of luma.
    vivid: bool,
    /// Brightness to glyph density: multiplied, then raised to `gamma`.
    stretch: f32,
    gamma: f32,
    /// Factor for the colors themselves.
    gain: f32,
}

impl Tone {
    /// Luma as it is.
    pub const NEUTRAL: Tone = Tone {
        vivid: false,
        stretch: 1.0,
        gamma: 1.0,
        gain: 1.0,
    };

    pub fn fit(h: &Histogram) -> Tone {
        let base = Tone {
            vivid: true,
            ..Tone::NEUTRAL
        };
        let (Some(white), Some(middle), Some(peak)) = (
            percentile(&h.vivid, WHITE),
            percentile(&h.vivid, 0.5),
            percentile(&h.peak, WHITE),
        ) else {
            return base;
        };
        let stretch = (255.0 / white).clamp(1.0, MAX_STRETCH);
        let middle = (middle * stretch / 255.0).clamp(0.01, 0.99);
        Tone {
            stretch,
            gamma: (MIDDLE.ln() / middle.ln()).clamp(MIN_GAMMA, 1.0),
            gain: (255.0 / peak).clamp(1.0, MAX_GAIN),
            ..base
        }
    }

    /// The brightness of a pixel, an index into [`Tone::glyph_lut`].
    pub fn level(&self, rgb: [u8; 3]) -> u8 {
        if self.vivid { vivid(rgb) } else { luma(rgb) }
    }

    /// The color to store for a pixel: brighter, but never another hue.
    pub fn color(&self, rgb: [u8; 3]) -> [u8; 3] {
        let gain = self.gain.min(255.0 / peak(rgb).max(1) as f32);
        rgb.map(|v| (v as f32 * gain).round() as u8)
    }

    /// Maps brightness 0-255 to one of `n` glyphs.
    pub fn glyph_lut(&self, n: usize, invert: bool) -> [u8; 256] {
        std::array::from_fn(|l| {
            let v = (l as f32 / 255.0 * self.stretch).min(1.0).powf(self.gamma);
            let i = ((v * 255.0).round() as usize * (n - 1) + 127) / 255;
            (if invert { n - 1 - i } else { i }) as u8
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture of `count` pixels per color.
    fn fit(colors: &[([u8; 3], usize)]) -> Tone {
        let mut h = Histogram::default();
        for (c, count) in colors {
            h.add(&c.repeat(*count));
        }
        Tone::fit(&h)
    }

    #[test]
    fn lut_covers_charset() {
        let lut = Tone::NEUTRAL.glyph_lut(10, false);
        assert_eq!((lut[0], lut[127], lut[255]), (0, 4, 9));
        let inv = Tone::NEUTRAL.glyph_lut(10, true);
        assert_eq!((inv[0], inv[255]), (9, 0));
        assert_eq!(Tone::NEUTRAL.glyph_lut(1, false)[200], 0);
    }

    #[test]
    fn a_red_picture_gets_dense_glyphs() {
        let red = [190, 0, 0];
        let tone = fit(&[([0, 0, 0], 700), (red, 280), ([215, 0, 0], 20)]);
        let glyph = |t: Tone| t.glyph_lut(10, false)[t.level(red) as usize];
        assert_eq!(glyph(Tone::NEUTRAL), 1);
        assert!(glyph(tone) >= 7, "{tone:?}");
        // Still red, only brighter; and black stays black.
        let [r, g, b] = tone.color(red);
        assert!(r > 190 && (g, b) == (0, 0));
        assert_eq!(tone.color([0, 0, 0]), [0, 0, 0]);
        assert_eq!(tone.glyph_lut(10, false)[0], 0);
    }

    #[test]
    fn a_full_range_picture_stays_as_it_is() {
        let grays: Vec<_> = (0..=255).map(|v| ([v, v, v], 10)).collect();
        let tone = fit(&grays);
        let (old, new) = (
            Tone::NEUTRAL.glyph_lut(10, false),
            tone.glyph_lut(10, false),
        );
        assert!(old.iter().zip(&new).all(|(a, b)| a.abs_diff(*b) <= 1));
        assert!((1.0..1.05).contains(&tone.gain), "{tone:?}");
    }

    #[test]
    fn darkness_and_stray_pixels_are_not_blown_up() {
        let base = Tone {
            vivid: true,
            ..Tone::NEUTRAL
        };
        assert_eq!(fit(&[([4, 4, 5], 5000)]), base);
        assert_eq!(fit(&[([0, 0, 0], 5000), ([40, 40, 40], 2)]), base);
        assert_eq!(fit(&[]), base);
        let dark = fit(&[([20, 20, 20], 500), ([30, 30, 30], 500)]);
        assert!(dark.stretch <= MAX_STRETCH && dark.gain <= MAX_GAIN);
    }
}
