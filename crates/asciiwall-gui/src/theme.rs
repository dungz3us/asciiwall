//! Colors, fonts and the egui style: one dark theme, with the colors of the
//! app icon as accents.

use std::sync::Arc;

use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle, vec2};

/// Behind the preview.
pub const BASE: Color32 = Color32::from_rgb(11, 12, 16);
/// The settings column.
pub const PANEL: Color32 = Color32::from_rgb(17, 18, 23);
/// Groups of settings, thumbnails without a picture.
pub const CARD: Color32 = Color32::from_rgb(25, 27, 33);
/// Buttons, tracks, floating things.
pub const RAISED: Color32 = Color32::from_rgb(38, 41, 50);
pub const RAISED_HOVER: Color32 = Color32::from_rgb(50, 54, 65);
/// Hairlines.
pub const LINE: Color32 = Color32::from_rgb(34, 36, 44);

pub const TEXT: Color32 = Color32::from_rgb(241, 243, 246);
pub const TEXT_DIM: Color32 = Color32::from_rgb(155, 161, 173);
pub const TEXT_FAINT: Color32 = Color32::from_rgb(110, 116, 129);

/// The icon's sky blue: sliders, switches, focus.
pub const ACCENT: Color32 = Color32::from_rgb(127, 211, 255);
/// "This is on your desktop."
pub const LIVE: Color32 = Color32::from_rgb(104, 226, 160);
/// The icon's coral: errors.
pub const ERROR: Color32 = Color32::from_rgb(255, 122, 107);

const SEMIBOLD: &str = "semibold";

pub fn regular(size: f32) -> FontId {
    FontId::proportional(size)
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

/// `a` moved towards `b` by `t` (0-1).
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let f = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t.clamp(0.0, 1.0)).round() as u8;
    Color32::from_rgba_premultiplied(
        f(a.r(), b.r()),
        f(a.g(), b.g()),
        f(a.b(), b.b()),
        f(a.a(), b.a()),
    )
}

pub fn install(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(style);
}

/// Inter first; egui's own fonts stay as fallbacks for what it lacks.
fn fonts() -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    let inter: [(&str, &'static [u8]); 2] = [
        ("Inter", include_bytes!("../assets/Inter-Regular.ttf")),
        (
            "Inter SemiBold",
            include_bytes!("../assets/Inter-SemiBold.ttf"),
        ),
    ];
    for (name, bytes) in inter {
        let data = egui::FontData::from_static(bytes);
        fonts.font_data.insert(name.into(), Arc::new(data));
    }
    let fallbacks = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    for (family, name) in [
        (FontFamily::Proportional, "Inter"),
        (FontFamily::Name(SEMIBOLD.into()), "Inter SemiBold"),
    ] {
        let mut names = vec![name.to_string()];
        names.extend(fallbacks.iter().cloned());
        fonts.families.insert(family, names);
    }
    fonts
}

fn style(s: &mut egui::Style) {
    s.text_styles = [
        (TextStyle::Heading, semibold(20.0)),
        (TextStyle::Body, regular(13.0)),
        (TextStyle::Button, regular(13.0)),
        (TextStyle::Small, regular(11.5)),
        (TextStyle::Monospace, FontId::monospace(12.0)),
    ]
    .into();
    s.animation_time = 0.14;
    // The strip of thumbnails scrolls sideways with an ordinary wheel.
    s.always_scroll_the_only_direction = true;
    s.spacing.item_spacing = vec2(8.0, 8.0);
    s.spacing.interact_size = vec2(28.0, 22.0);
    s.spacing.tooltip_width = 320.0;

    let v = &mut s.visuals;
    v.panel_fill = BASE;
    v.window_fill = RAISED;
    v.window_stroke = Stroke::new(1.0, RAISED_HOVER);
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = CornerRadius::same(8);
    v.extreme_bg_color = CARD;
    v.weak_text_color = Some(TEXT_DIM);
    v.error_fg_color = ERROR;
    v.selection.bg_fill = ACCENT.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0, TEXT);
    let w = &mut v.widgets;
    w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    w.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    for (state, fill) in [
        (&mut w.inactive, Color32::TRANSPARENT),
        (&mut w.hovered, RAISED),
        (&mut w.active, RAISED_HOVER),
        (&mut w.open, RAISED),
    ] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::NONE;
        state.fg_stroke = Stroke::new(1.0, TEXT);
        state.corner_radius = CornerRadius::same(6);
        state.expansion = 0.0;
    }
    w.inactive.fg_stroke = Stroke::new(1.0, TEXT_DIM);
}
