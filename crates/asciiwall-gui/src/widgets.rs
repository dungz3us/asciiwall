//! The few controls the app is made of, painted by hand: egui's own look
//! dated next to the wallpapers. They keep egui's behavior: focus, keyboard
//! and tooltips. `widget_info` names them, for the tests in `main.rs` and in
//! case eframe's `accesskit` feature is ever worth its 50 crates.

use std::f32::consts::TAU;
use std::ops::RangeInclusive;
use std::sync::Arc;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, Key, Pos2, Rect, Response, Role, Sense, Shape, Stroke,
    StrokeKind, Ui, WidgetInfo, pos2, vec2,
};

use crate::theme::{self, mix};

/// `text` on one line, cut with "…" at `width`.
pub fn elided(
    ui: &Ui,
    text: &str,
    font: egui::FontId,
    color: Color32,
    width: f32,
) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.into(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    ui.painter().layout_job(job)
}

fn focus_ring(ui: &Ui, response: &Response, rect: Rect, radius: u8) {
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(radius + 2),
            Stroke::new(1.5, theme::ACCENT),
            StrokeKind::Outside,
        );
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    /// The one thing to do next.
    Primary,
    Secondary,
}

pub fn button(ui: &mut Ui, text: &str, kind: Kind) -> Response {
    let (fill, hover, color) = match kind {
        Kind::Primary => (theme::TEXT, Color32::WHITE, theme::BASE),
        Kind::Secondary => (theme::RAISED, theme::RAISED_HOVER, theme::TEXT),
    };
    let galley = ui
        .painter()
        .layout_no_wrap(text.into(), theme::semibold(13.0), color);
    let size = vec2(galley.size().x + 32.0, 34.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), text));
    let t = ui
        .ctx()
        .animate_bool_responsive(response.id, response.hovered());
    // Gives a little when pressed.
    let press = if response.is_pointer_button_down_on() {
        1.0
    } else {
        0.0
    };
    ui.painter().rect_filled(
        rect.shrink(press),
        CornerRadius::same(10),
        mix(fill, hover, t),
    );
    let at = rect.center() - galley.size() / 2.0;
    ui.painter().galley(at, galley, color);
    focus_ring(ui, &response, rect, 10);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A small word that acts, next to a section title.
pub fn text_button(ui: &mut Ui, text: &str) -> Response {
    let galley =
        ui.painter()
            .layout_no_wrap(text.into(), theme::regular(12.0), Color32::PLACEHOLDER);
    let (rect, response) = ui.allocate_exact_size(galley.size(), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), text));
    let t = ui
        .ctx()
        .animate_bool_responsive(response.id, response.hovered());
    ui.painter()
        .galley(rect.min, galley, mix(theme::TEXT_DIM, theme::TEXT, t));
    focus_ring(ui, &response, rect, 3);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Paints one of the choices as selected; returns a newly clicked one.
pub fn segmented(ui: &mut Ui, options: &[&str], selected: Option<usize>) -> Option<usize> {
    let size = vec2(ui.available_width(), 32.0);
    let (track, response) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter()
        .rect_filled(track, CornerRadius::same(9), theme::CARD);
    let width = track.width() / options.len() as f32;
    let mut clicked = None;
    for (i, name) in options.iter().enumerate() {
        let min = pos2(track.left() + width * i as f32, track.top());
        let rect = Rect::from_min_size(min, vec2(width, track.height())).shrink(3.0);
        let r = ui.interact(rect, response.id.with(i), Sense::click());
        let on = selected == Some(i);
        r.widget_info(|| WidgetInfo::selected(Role::RadioButton, ui.is_enabled(), on, *name));
        let t = ui.ctx().animate_bool_responsive(r.id, on);
        let hover = ui
            .ctx()
            .animate_bool_responsive(r.id.with("hover"), r.hovered());
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(7),
            theme::RAISED.gamma_multiply(t.max(hover * 0.4)),
        );
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            name,
            theme::regular(12.5),
            mix(theme::TEXT_DIM, theme::TEXT, t.max(hover)),
        );
        focus_ring(ui, &r, rect, 7);
        if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            clicked = Some(i);
        }
    }
    clicked
}

/// A switch with a title and an explanation; the whole row reacts.
pub fn switch_row(ui: &mut Ui, on: &mut bool, title: &str, detail: &str) -> bool {
    const TRACK: egui::Vec2 = vec2(36.0, 21.0);
    let size = vec2(ui.available_width(), 40.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if response.clicked() {
        *on = !*on;
    }
    response.widget_info(|| WidgetInfo::selected(Role::Switch, ui.is_enabled(), *on, title));
    let t = ui.ctx().animate_bool_responsive(response.id, *on);
    let p = ui.painter();
    p.text(
        rect.left_top() + vec2(0.0, 3.0),
        Align2::LEFT_TOP,
        title,
        theme::regular(13.0),
        theme::TEXT,
    );
    p.text(
        rect.left_bottom() - vec2(0.0, 3.0),
        Align2::LEFT_BOTTOM,
        detail,
        theme::regular(11.5),
        theme::TEXT_FAINT,
    );
    let track = Rect::from_center_size(pos2(rect.right() - TRACK.x / 2.0, rect.center().y), TRACK);
    let radius = TRACK.y / 2.0;
    p.rect_filled(track, radius, mix(theme::RAISED_HOVER, theme::ACCENT, t));
    let x = egui::lerp(track.left() + radius..=track.right() - radius, t);
    p.circle_filled(
        pos2(x, track.center().y),
        radius - 3.0,
        mix(theme::TEXT, theme::BASE, t),
    );
    focus_ring(ui, &response, track, radius as u8);
    let clicked = response.clicked();
    response.on_hover_cursor(egui::CursorIcon::PointingHand);
    clicked
}

/// A thin full-width slider. Returns whether the value changed.
pub fn slider(
    ui: &mut Ui,
    value: &mut f32,
    range: RangeInclusive<f32>,
    step: f32,
    name: &str,
) -> bool {
    const KNOB: f32 = 7.0;
    let (min, max) = (*range.start(), *range.end());
    let size = vec2(ui.available_width(), 18.0);
    let (rect, mut response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let rail = rect.x_range().shrink(KNOB);

    let old = *value;
    let snap = |v: f32| (((v - min) / step).round() * step + min).clamp(min, max);
    if let Some(p) = response.interact_pointer_pos() {
        *value = snap(egui::remap_clamp(p.x, rail, min..=max));
    }
    if response.has_focus() {
        // Keep the arrow keys: they would move the focus otherwise.
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                response.id,
                egui::EventFilter {
                    horizontal_arrows: true,
                    ..Default::default()
                },
            )
        });
        let presses = |k| ui.input(|i| i.num_presses(k)) as f32;
        let steps = presses(Key::ArrowRight) - presses(Key::ArrowLeft);
        if steps != 0.0 {
            *value = snap(*value + steps * step);
        }
    }
    let changed = *value != old;
    if changed {
        response.mark_changed();
    }
    response.widget_info(|| WidgetInfo::slider(ui.is_enabled(), *value as f64, name));

    let hot = ui.ctx().animate_bool_responsive(
        response.id,
        response.hovered() || response.dragged() || response.has_focus(),
    );
    let y = rect.center().y;
    let x = egui::remap_clamp(*value, min..=max, rail);
    let bar =
        |from: f32, to: f32| Rect::from_min_max(pos2(from, y - 2.0), pos2(to.max(from), y + 2.0));
    let p = ui.painter();
    p.rect_filled(bar(rail.min, rail.max), 2.0, theme::RAISED_HOVER);
    p.rect_filled(bar(rail.min, x), 2.0, theme::ACCENT);
    p.circle_filled(
        pos2(x, y),
        KNOB + 5.0,
        theme::ACCENT.gamma_multiply(0.16 * hot),
    );
    p.circle_filled(pos2(x, y), KNOB - 1.0 + hot, theme::TEXT);
    response.on_hover_cursor(egui::CursorIcon::PointingHand);
    changed
}

/// A round button with a drawn icon.
pub fn icon_button(
    ui: &mut Ui,
    rect: Rect,
    id: egui::Id,
    name: &str,
    fill: Color32,
    icon: impl Fn(&egui::Painter, Pos2, Color32),
) -> Response {
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), name));
    let t = ui.ctx().animate_bool_responsive(id, response.hovered());
    let radius = rect.width() / 2.0;
    ui.painter()
        .circle_filled(rect.center(), radius, mix(fill, theme::RAISED_HOVER, t));
    icon(
        ui.painter(),
        rect.center(),
        mix(theme::TEXT_DIM, theme::TEXT, t),
    );
    focus_ring(ui, &response, rect, radius as u8);
    response
        .on_hover_text(name)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// An arrow going around counterclockwise: undo, start over.
pub fn paint_replay(painter: &egui::Painter, center: Pos2, radius: f32, color: Color32) {
    let stroke = Stroke::new((radius / 3.6).clamp(1.2, 1.8), color);
    // Angles grow clockwise on screen; the gap is at the upper left.
    let at = |turns: f32| center + radius * egui::Vec2::angled(turns * TAU);
    let (start, end) = (0.66, 1.50);
    let arc = (0..=24).map(|i| at(egui::lerp(start..=end, i as f32 / 24.0)));
    painter.add(Shape::line(arc.collect(), stroke));
    let tip = at(start);
    let head = radius * 0.75;
    painter.line_segment([tip, tip + vec2(0.0, -head)], stroke);
    painter.line_segment([tip, tip + vec2(head, 0.0)], stroke);
}

pub fn paint_plus(painter: &egui::Painter, center: Pos2, radius: f32, color: Color32) {
    let stroke = Stroke::new(1.6, color);
    painter.line_segment(
        [center - vec2(radius, 0.0), center + vec2(radius, 0.0)],
        stroke,
    );
    painter.line_segment(
        [center - vec2(0.0, radius), center + vec2(0.0, radius)],
        stroke,
    );
}

/// The dashed outline of a place to drop files on.
pub fn paint_drop_zone(painter: &egui::Painter, rect: Rect, radius: f32, color: Color32) {
    let r = radius;
    let corners = [
        (pos2(rect.right() - r, rect.top() + r), 0.75),
        (pos2(rect.right() - r, rect.bottom() - r), 0.0),
        (pos2(rect.left() + r, rect.bottom() - r), 0.25),
        (pos2(rect.left() + r, rect.top() + r), 0.5),
    ];
    let mut path = Vec::new();
    for (center, start) in corners {
        for i in 0..=8 {
            let turns = start + 0.25 * i as f32 / 8.0;
            path.push(center + r * egui::Vec2::angled(turns * TAU));
        }
    }
    path.push(path[0]);
    painter.extend(Shape::dashed_line(&path, Stroke::new(1.3, color), 6.0, 5.0));
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, RawInput};

    /// Feeds each batch of events to one frame of a 200 point wide window.
    fn run(frames: &[Vec<Event>], mut add: impl FnMut(&mut Ui)) {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        // The first frames only lay the widgets out.
        let idle = [vec![], vec![]];
        for events in idle.iter().chain(frames) {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(200.0, 100.0))),
                events: events.clone(),
                ..Default::default()
            };
            // Nothing is painted, so the font texture is dropped on purpose.
            ctx.run_ui(input, |ui| add(ui)).textures_delta.clear();
        }
    }

    fn button(at: Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }

    fn click(x: f32, y: f32) -> [Vec<Event>; 3] {
        let at = pos2(x, y);
        [
            vec![Event::PointerMoved(at)],
            vec![button(at, true)],
            vec![button(at, false)],
        ]
    }

    fn key(key: Key) -> Vec<Event> {
        [true, false]
            .map(|pressed| Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            })
            .to_vec()
    }

    #[test]
    fn slider_follows_the_pointer_in_steps() {
        let mut v = 0.0;
        let mut show = |ui: &mut Ui| {
            slider(ui, &mut v, 0.0..=1.0, 0.05, "x");
        };
        let mut frames = click(100.0, 9.0).to_vec();
        frames.truncate(2); // hold the button...
        run(&frames, &mut show);
        assert_eq!(v, 0.5);
        let mut show = |ui: &mut Ui| {
            slider(ui, &mut v, 0.0..=1.0, 0.05, "x");
        };
        frames.push(vec![Event::PointerMoved(pos2(500.0, 60.0))]); // ...and leave
        run(&frames, &mut show);
        assert_eq!(v, 1.0);
    }

    #[test]
    fn slider_follows_the_arrow_keys() {
        let mut v = 0.5;
        let frames = [
            key(Key::Tab),
            vec![],
            key(Key::ArrowRight),
            key(Key::ArrowRight),
            key(Key::ArrowLeft),
        ];
        run(&frames, |ui| {
            slider(ui, &mut v, 0.0..=1.0, 0.05, "x");
        });
        assert!((v - 0.55).abs() < 1e-6, "{v}");
    }

    #[test]
    fn switch_flips_anywhere_on_its_row() {
        for x in [5.0, 190.0] {
            let (mut on, mut changes) = (false, 0);
            run(&click(x, 20.0), |ui| {
                changes += switch_row(ui, &mut on, "title", "detail") as u32;
            });
            assert_eq!((on, changes), (true, 1), "at {x}");
        }
    }

    #[test]
    fn segments_report_the_clicked_one() {
        let mut picked = Vec::new();
        run(&click(150.0, 16.0), |ui| {
            picked.extend(segmented(ui, &["a", "b"], Some(0)));
        });
        assert_eq!(picked, [1]);
    }
}
