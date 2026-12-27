//! Rasterizes the charset into a glyph atlas sized for one exact cell size.
//!
//! The atlas is rebuilt whenever the cell size changes, so the shader can
//! fetch glyph pixels 1:1 with no filtering: every glyph stays crisp.
//!
//! The charset is laid out once per font: slot `f * glyphs.len() + i` holds
//! glyph `i` in font `f` (0 = regular, 1 = bold).

use fontdue::{Font, FontSettings};

static REGULAR: &[u8] = include_bytes!("../assets/DejaVuSansMono.ttf");
static BOLD: &[u8] = include_bytes!("../assets/DejaVuSansMono-Bold.ttf");

pub struct Atlas {
    pub width: u32,
    pub height: u32,
    /// Glyphs per atlas row.
    pub per_row: u32,
    /// One coverage byte per pixel.
    pub pixels: Vec<u8>,
}

/// The bundled fonts: regular, then bold.
pub fn load_fonts() -> Vec<Font> {
    [REGULAR, BOLD]
        .iter()
        .map(|data| {
            Font::from_bytes(*data, FontSettings::default()).expect("bundled font is valid")
        })
        .collect()
}

/// Builds an atlas of `glyphs` in every font of `fonts`, each glyph in a
/// `cell_w` x `cell_h` slot. Sizes come from the first font, so all fonts
/// share one baseline. `max_dim` is the GPU's maximum texture size.
pub fn build(fonts: &[Font], glyphs: &[char], cell_w: u32, cell_h: u32, max_dim: u32) -> Atlas {
    let font = &fonts[0];
    let count = (glyphs.len() * fonts.len()).max(1) as u32;
    let per_row = (max_dim / cell_w).clamp(1, count);
    let rows = count.div_ceil(per_row);
    let (width, height) = (per_row * cell_w, rows * cell_h);
    let mut pixels = vec![0u8; (width * height) as usize];

    // Largest size where a monospace glyph fits both cell dimensions.
    let probe = 100.0;
    let advance = font.metrics('M', probe).advance_width.max(1.0);
    let line = font
        .horizontal_line_metrics(probe)
        .expect("font has horizontal metrics");
    let line_height = (line.ascent - line.descent).max(1.0);
    let px = (cell_w as f32 * probe / advance).min(cell_h as f32 * probe / line_height);

    let line = font
        .horizontal_line_metrics(px)
        .expect("font has horizontal metrics");
    let baseline = (cell_h as f32 - (line.ascent - line.descent)) / 2.0 + line.ascent;

    let slots = fonts
        .iter()
        .flat_map(|f| glyphs.iter().map(move |&ch| (f, ch)))
        .enumerate();
    for (i, (font, ch)) in slots {
        if ch.is_whitespace() {
            continue;
        }
        let (m, bitmap) = font.rasterize(ch, px);
        let slot_x = (i as u32 % per_row * cell_w) as i32;
        let slot_y = (i as u32 / per_row * cell_h) as i32;
        let x0 = ((cell_w as f32 - m.advance_width) / 2.0).round() as i32 + m.xmin;
        let y0 = baseline.round() as i32 - m.ymin - m.height as i32;

        for gy in 0..m.height as i32 {
            let y = y0 + gy;
            if !(0..cell_h as i32).contains(&y) {
                continue;
            }
            for gx in 0..m.width as i32 {
                let x = x0 + gx;
                if !(0..cell_w as i32).contains(&x) {
                    continue;
                }
                let dst = ((slot_y + y) as u32 * width + (slot_x + x) as u32) as usize;
                pixels[dst] = bitmap[(gy * m.width as i32 + gx) as usize];
            }
        }
    }

    Atlas {
        width,
        height,
        per_row,
        pixels,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyphs_land_in_their_slots() {
        let fonts = load_fonts();
        let glyphs: Vec<char> = " .#@".chars().collect();
        let a = build(&fonts[..1], &glyphs, 10, 20, 8192);
        assert_eq!((a.width, a.height, a.per_row), (40, 20, 4));
        let ink = |slot: u32| -> u32 {
            (0..20)
                .flat_map(|y| (0..10).map(move |x| (x, y)))
                .map(|(x, y)| a.pixels[(y * a.width + slot * 10 + x) as usize] as u32)
                .sum()
        };
        assert_eq!(ink(0), 0, "space is empty");
        assert!(
            ink(1) < ink(2) && ink(2) < ink(3),
            "denser glyphs have more ink"
        );
    }

    #[test]
    fn named_charsets_are_in_the_fonts() {
        for font in load_fonts() {
            for (name, glyphs) in asciiwall_core::CHARSETS {
                for ch in glyphs.chars().filter(|c| *c != ' ') {
                    assert_ne!(font.lookup_glyph_index(ch), 0, "{name}: {ch:?} missing");
                }
            }
        }
    }

    #[test]
    fn wraps_into_rows() {
        let fonts = load_fonts();
        let glyphs: Vec<char> = "abcde".chars().collect();
        let a = build(&fonts[..1], &glyphs, 10, 20, 25);
        assert_eq!((a.per_row, a.width, a.height), (2, 20, 60));
    }

    #[test]
    fn bold_follows_regular_with_more_ink() {
        let fonts = load_fonts();
        let glyphs: Vec<char> = "x@".chars().collect();
        let a = build(&fonts, &glyphs, 10, 20, 8192);
        assert_eq!((a.width, a.per_row), (40, 4), "two fonts, two slots each");
        let ink = |slot: u32| -> u32 {
            (0..20)
                .flat_map(|y| (0..10).map(move |x| (x, y)))
                .map(|(x, y)| a.pixels[(y * a.width + slot * 10 + x) as usize] as u32)
                .sum()
        };
        assert!(ink(2) > ink(0), "bold x is heavier than regular x");
        assert!(ink(3) > ink(1), "bold @ is heavier than regular @");
    }
}
