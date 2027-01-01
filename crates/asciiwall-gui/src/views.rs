//! What the window shows: the title and preview, the library strip, the
//! settings column, and what floats above them.

use std::sync::atomic::Ordering;

use asciiwall_config::{FPS_LIMITS, OnBattery, Style, StyleConfig};
use asciiwall_convert::{SIZES, nearest_size};
use asciiwall_daemon::Layout as Cells;
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Layout, Rect, Sense, Stroke, StrokeKind, Ui, pos2,
    vec2,
};

use crate::widgets::{self, Kind};
use crate::{App, BOLD_FIELD, EFFECTS, FIELDS, SETTINGS_WIDTH, theme};

/// The preview is shaped like a typical monitor, or like the chosen screen.
const PREVIEW_ASPECT: f32 = 16.0 / 9.0;
/// What sizes are tried on when no screen is chosen: letters come in whole
/// pixels, so the size of the preview itself would round them differently.
const TRIAL_SCREEN: (u32, u32) = (1920, 1080);
/// Smallest cells, in pixels, that still show their letter. A smaller preview
/// is drawn larger and scaled down.
const PREVIEW_CELL: u32 = 4;
/// Upper bound on preview pixels, to keep the read-back cheap.
const PREVIEW_MAX_WIDTH: f32 = 1600.0;
/// Library thumbnails (16:9 like the preview), and the name below them.
const THUMB: egui::Vec2 = vec2(152.0, 85.5);
const THUMB_NAME: f32 = 24.0;
/// Height of the whole library strip.
const LIBRARY: f32 = THUMB.y + THUMB_NAME + 56.0;
/// Space around the content.
const MARGIN: f32 = 24.0;
/// The window buttons sit on top of the content on macOS; other systems
/// draw their own title bar above it.
const TITLE_BAR: f32 = if cfg!(target_os = "macos") { 28.0 } else { 8.0 };
/// The stops of the playlist's "Change every" slider, in minutes.
const EVERY: [f64; 10] = [1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 240.0, 1440.0];
impl App {
    /// Everything left of the settings: title, preview, library.
    pub fn stage(&mut self, ui: &mut Ui) {
        const HEAD: f32 = 64.0;
        let area = ui.max_rect();
        self.move_window(ui, area.with_max_y(area.top() + TITLE_BAR + HEAD));
        if self.entries.is_empty() && self.job.is_none() {
            return self.welcome(ui, area);
        }

        let library = area.with_min_y(area.bottom() - LIBRARY);
        let stage = Rect::from_min_max(
            pos2(area.left() + MARGIN, area.top() + TITLE_BAR),
            pos2(area.right() - MARGIN, library.top()),
        );
        // Title and picture are one block, centered in what is left.
        let room = vec2(stage.width(), (stage.height() - HEAD).max(60.0));
        let aspect = self
            .target_screen()
            .map_or(PREVIEW_ASPECT, |s| s.width as f32 / s.height as f32);
        let mut size = vec2(room.x, room.x / aspect);
        if size.y > room.y {
            size = vec2(room.y * aspect, room.y);
        }
        let top = stage.top() + (room.y - size.y) / 2.0;
        // A portrait picture is narrower than the title needs.
        let centered = |top, size: egui::Vec2| {
            Rect::from_min_size(pos2(stage.center().x - size.x / 2.0, top), size)
        };
        let head = centered(top, vec2(size.x.max(stage.width().min(720.0)), HEAD));
        let picture = centered(head.bottom(), size);

        self.draw_preview(ui, picture);
        self.title(ui, head);
        self.library(ui, library);
    }

    /// Without a title bar of its own, the window moves by its empty top.
    fn move_window(&self, ui: &mut Ui, rect: Rect) {
        if !cfg!(target_os = "macos") {
            return;
        }
        let r = ui.interact(
            rect,
            ui.scope_id().with("title bar"),
            Sense::click_and_drag(),
        );
        if r.double_clicked() {
            let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
        } else if r.drag_started() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
    }

    /// The name of the selected wallpaper and what to do with it.
    fn title(&mut self, ui: &mut Ui, rect: Rect) {
        let Some(entry) = self.selected_entry() else {
            return;
        };
        let (name, summary, path) = (entry.name.clone(), entry.summary(), entry.path.clone());
        let is_set = self.is_set(&path);
        let (showing, screens) = (self.screens_showing(&path), self.screens.len());

        // Buttons first, from the right; the name gets what they leave.
        let builder = egui::UiBuilder::new()
            .max_rect(rect.shrink2(vec2(0.0, 6.0)))
            .layout(Layout::right_to_left(Align::Center));
        let buttons = ui.scope_builder(builder, |ui| {
            let on = |ui: &mut Ui, text: &str| {
                let text = egui::RichText::new(text).color(theme::LIVE);
                ui.add(egui::Label::new(text).selectable(false));
                let (dot, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                ui.painter().circle_filled(dot.center(), 3.5, theme::LIVE);
            };
            if is_set {
                if widgets::button(ui, "Turn off", Kind::Secondary)
                    .on_hover_text("Stop showing a wallpaper; the file stays in the library")
                    .clicked()
                {
                    self.set_wallpaper(None);
                }
                ui.add_space(6.0);
                let one = self.target.is_some();
                on(
                    ui,
                    if one {
                        "On this screen"
                    } else {
                        "On your desktop"
                    },
                );
            } else {
                let text = match (&self.target, screens) {
                    (Some(_), _) => "Set on this screen",
                    (None, 0 | 1) => "Set as wallpaper",
                    (None, _) => "Set on all screens",
                };
                if widgets::button(ui, text, Kind::Primary)
                    .on_hover_text("Or double-click it in the library")
                    .clicked()
                {
                    self.set_wallpaper(Some(path));
                }
                if self.target.is_none() && showing > 0 && rect.width() > 700.0 {
                    ui.add_space(6.0);
                    on(ui, &format!("On {showing} of {screens} screens"));
                }
            }
            if screens > 1 {
                ui.add_space(10.0);
                self.screen_map(ui);
            }
            ui.min_rect().left()
        });
        let width = (buttons.inner - rect.left() - 16.0).max(40.0);
        let name = widgets::elided(ui, &name, theme::semibold(20.0), theme::TEXT, width);
        let facts = widgets::elided(ui, &summary, theme::regular(12.0), theme::TEXT_DIM, width);
        let y = rect.center().y - (name.size().y + facts.size().y + 2.0) / 2.0;
        let below = y + name.size().y + 2.0;
        ui.painter().galley(pos2(rect.left(), y), name, theme::TEXT);
        ui.painter()
            .galley(pos2(rect.left(), below), facts, theme::TEXT_DIM);
    }

    /// The screens as they stand on the desk, each with its wallpaper. A click
    /// chooses one to set wallpapers on, another click all of them again.
    fn screen_map(&mut self, ui: &mut Ui) {
        const BOUNDS: egui::Vec2 = vec2(150.0, 50.0);
        let place = |s: &asciiwall_daemon::Screen| {
            let size = vec2(s.width as f32, s.height as f32);
            Rect::from_min_size(pos2(s.x as f32, s.y as f32), size)
        };
        let all = self
            .screens
            .iter()
            .fold(Rect::NOTHING, |all, s| all.union(place(s)));
        let scale = (BOUNDS / all.size()).min_elem();
        let (map, r) = ui.allocate_exact_size(all.size() * scale, Sense::hover());

        let mut target = self.target.clone();
        for (i, s) in self.screens.iter().enumerate() {
            let from = place(s);
            let min = map.min + (from.min - all.min) * scale;
            let rect = Rect::from_min_size(min, from.size() * scale).shrink(1.5);
            let r = ui.interact(rect, r.id.with(i), Sense::click());
            let chosen = target.as_ref() == Some(&s.id);
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, chosen, &s.name));
            let used = chosen || target.is_none();
            let on = ui.ctx().animate_bool_responsive(r.id, used);
            let hover = ui
                .ctx()
                .animate_bool_responsive(r.id.with("hover"), r.hovered());

            let radius = CornerRadius::same(4);
            ui.painter().rect_filled(rect, radius, theme::RAISED);
            let file = self.wallpapers.on(Some(&s.id));
            let entry = self.entries.iter_mut().find(|e| Some(&*e.path) == file);
            let shows = entry.as_ref().map(|e| e.name.clone());
            if let Some(t) = entry.and_then(|e| e.texture(ui.ctx())) {
                let [w, h] = t.resolution();
                let uv = cover_uv(w as f32 / (2.0 * h as f32), rect.aspect_ratio());
                let tint = Color32::from_gray((90.0 + 165.0 * on.max(hover)) as u8);
                let shape = egui::epaint::RectShape::filled(rect, radius, tint);
                ui.painter().add(shape.with_texture(t.id(), uv));
            }
            let line = theme::mix(theme::TEXT_FAINT, theme::TEXT, on.max(hover));
            let line = if r.has_focus() { theme::ACCENT } else { line };
            ui.painter()
                .rect_stroke(rect, radius, Stroke::new(1.5, line), StrokeKind::Outside);

            let tip = format!(
                "{}  ·  {} × {}\nShows {}\n{}",
                s.name,
                s.width,
                s.height,
                shows.as_deref().unwrap_or("no wallpaper"),
                if chosen {
                    "Click to choose all screens"
                } else {
                    "Click to choose only this screen"
                }
            );
            if r.on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(tip)
                .clicked()
            {
                target = (!chosen).then(|| s.id.clone());
            }
        }
        self.target = target;
    }

    /// Shown instead of preview and library while there is nothing in them.
    fn welcome(&mut self, ui: &mut Ui, area: Rect) {
        let zone = Rect::from_center_size(area.center(), vec2(460.0, 270.0));
        widgets::paint_drop_zone(ui.painter(), zone, 18.0, theme::RAISED_HOVER);
        let c = zone.center();
        ui.painter()
            .circle_filled(c - vec2(0.0, 72.0), 24.0, theme::CARD);
        widgets::paint_plus(ui.painter(), c - vec2(0.0, 72.0), 8.0, theme::ACCENT);
        ui.painter().text(
            c - vec2(0.0, 22.0),
            Align2::CENTER_CENTER,
            "Turn a video into your wallpaper",
            theme::semibold(18.0),
            theme::TEXT,
        );
        ui.painter().text(
            c + vec2(0.0, 6.0),
            Align2::CENTER_CENTER,
            "Drop a video or picture here, or choose one",
            theme::regular(13.0),
            theme::TEXT_DIM,
        );
        let below = Rect::from_center_size(c + vec2(0.0, 62.0), vec2(zone.width(), 34.0));
        let builder = egui::UiBuilder::new()
            .max_rect(below)
            .layout(Layout::top_down(Align::Center));
        ui.scope_builder(builder, |ui| {
            if widgets::button(ui, "Choose a file…", Kind::Primary).clicked() {
                self.pick_file(&ui.ctx().clone(), None);
            }
        });
    }

    /// The strip of thumbnails along the bottom.
    fn library(&mut self, ui: &mut Ui, rect: Rect) {
        ui.painter().text(
            pos2(rect.left() + MARGIN, rect.top() + 26.0),
            Align2::LEFT_CENTER,
            "Library",
            theme::semibold(13.0),
            theme::TEXT,
        );
        let strip = Rect::from_min_max(pos2(rect.left(), rect.top() + 40.0), rect.max);
        let (mut clicked, mut set) = (None, None);
        ui.scope_builder(egui::UiBuilder::new().max_rect(strip), |ui| {
            egui::ScrollArea::horizontal()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 14.0;
                        ui.add_space(MARGIN);
                        self.add_tile(ui);
                        for i in 0..self.entries.len() {
                            let r = self.tile(ui, i);
                            if self.selected == Some(i) && self.reveal_selected {
                                let margin = vec2(MARGIN, 0.0);
                                ui.scroll_to_rect(r.rect.expand2(margin), None);
                            }
                            if r.clicked() {
                                clicked = Some(i);
                            }
                            if r.double_clicked() {
                                set = Some(self.entries[i].path.clone());
                            }
                        }
                        ui.add_space(MARGIN - 14.0);
                    });
                });
        });
        self.reveal_selected = false;
        if let Some(i) = clicked {
            self.select(i);
        }
        if let Some(p) = set {
            self.set_wallpaper(Some(p));
        }
    }

    /// The first tile: adds a file, or shows the conversion going on.
    fn add_tile(&mut self, ui: &mut Ui) {
        let size = THUMB + vec2(0.0, THUMB_NAME + 5.0);
        let (rect, r) = ui.allocate_exact_size(size, Sense::click());
        let thumb = Rect::from_min_size(rect.min + vec2(0.0, 5.0), THUMB);
        let label = |ui: &Ui, text: &str, color| {
            let g = widgets::elided(ui, text, theme::regular(12.0), color, THUMB.x);
            ui.painter()
                .galley(thumb.left_bottom() + vec2(0.0, 7.0), g, color);
        };
        if let Some(job) = &self.job {
            ui.painter()
                .rect_filled(thumb, CornerRadius::same(10), theme::CARD);
            let spinner = Rect::from_center_size(thumb.center() - vec2(0.0, 9.0), vec2(20.0, 20.0));
            egui::Spinner::new()
                .color(theme::ACCENT)
                .paint_at(ui, spinner);
            ui.painter().text(
                thumb.center() + vec2(0.0, 16.0),
                Align2::CENTER_CENTER,
                format!("{} frames", job.frames.load(Ordering::Relaxed)),
                theme::regular(11.5),
                theme::TEXT_DIM,
            );
            label(ui, &format!("Converting {}", job.name), theme::TEXT_DIM);
            return;
        }
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Add a wallpaper"));
        let t = ui.ctx().animate_bool_responsive(r.id, r.hovered());
        ui.painter().rect_filled(
            thumb,
            CornerRadius::same(10),
            theme::CARD.gamma_multiply(0.4 + 0.6 * t),
        );
        let color = theme::mix(theme::TEXT_FAINT, theme::ACCENT, t);
        widgets::paint_drop_zone(ui.painter(), thumb.shrink(0.5), 10.0, color);
        widgets::paint_plus(ui.painter(), thumb.center(), 8.0, color);
        label(ui, "Add", theme::mix(theme::TEXT_DIM, theme::TEXT, t));
        let r = r
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Choose a video or picture. You can also drop one on the window, or copy its path and paste it here.");
        if r.clicked() {
            self.pick_file(&ui.ctx().clone(), None);
        }
    }

    /// One wallpaper of the library.
    fn tile(&mut self, ui: &mut Ui, i: usize) -> egui::Response {
        let size = THUMB + vec2(0.0, THUMB_NAME + 5.0);
        let (rect, r) = ui.allocate_exact_size(size, Sense::click());
        let selected = self.selected == Some(i);
        let active = self.wallpapers.files().any(|f| f == self.entries[i].path);
        let entry = &mut self.entries[i];
        r.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, true, selected, &entry.name)
        });
        if !ui.is_rect_visible(rect) {
            return r;
        }
        let on = ui.ctx().animate_bool_responsive(r.id, selected);
        let hover = ui
            .ctx()
            .animate_bool_responsive(r.id.with("hover"), r.hovered());
        let thumb = Rect::from_min_size(rect.min + vec2(0.0, 5.0), THUMB);
        let radius = CornerRadius::same(10);

        let p = ui.painter();
        p.rect_filled(thumb, radius, theme::CARD);
        if let Some(t) = entry.texture(ui.ctx()) {
            let [w, h] = t.resolution();
            // Cells are twice as tall as wide.
            let uv = cover_uv(w as f32 / (2.0 * h as f32), THUMB.x / THUMB.y);
            // Others step back a little behind the selected one.
            let tint = Color32::from_gray((190.0 + 65.0 * on.max(hover)) as u8);
            p.add(egui::epaint::RectShape::filled(thumb, radius, tint).with_texture(t.id(), uv));
        }
        if on > 0.0 {
            p.rect_stroke(
                thumb.expand(2.0),
                CornerRadius::same(12),
                Stroke::new(2.0, theme::TEXT.gamma_multiply(on)),
                StrokeKind::Outside,
            );
        }
        if let Some(text) = entry.length() {
            badge(ui, thumb.right_bottom() - vec2(6.0, 6.0), &text);
        }
        if let Some(n) = self.playlist.files.iter().position(|f| *f == entry.path) {
            tag(ui, thumb.left_top() + vec2(6.0, 6.0), n + 1);
        }

        let color = match &entry.header {
            None => theme::ERROR,
            Some(_) => theme::mix(theme::TEXT_DIM, theme::TEXT, on.max(hover)),
        };
        let mut at = thumb.left_bottom() + vec2(0.0, 7.0);
        if active {
            ui.painter()
                .circle_filled(at + vec2(4.0, 8.0), 3.0, theme::LIVE);
            at.x += 13.0;
        }
        let width = thumb.right() - at.x;
        let name = widgets::elided(ui, &entry.name, theme::regular(12.0), color, width);
        ui.painter().galley(at, name, color);
        let tip = if active {
            format!("On your desktop\n{}", entry.path.display())
        } else {
            format!("Double-click to use it\n{}", entry.path.display())
        };
        r.on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(tip)
    }

    pub fn settings(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut changed = false;

        let title = section(ui, "Style", |ui| {
            !self.style.is_empty()
                && widgets::text_button(ui, "Reset all")
                    .on_hover_text("Back to the default look")
                    .clicked()
        });
        if title {
            self.style = StyleConfig::default();
            changed = true;
        }
        let presets = [
            StyleConfig::default(),
            StyleConfig::from_style(Style::PLAIN),
        ];
        let preset = presets
            .iter()
            .position(|p| p.resolve() == self.style.resolve());
        if let Some(i) = widgets::segmented(ui, &["Default", "Plain"], preset) {
            self.style = presets[i];
            changed = true;
        }
        ui.add_space(12.0);
        changed |= card(ui, |ui| self.sliders(ui, 0..EFFECTS));

        ui.add_space(22.0);
        changed |= self.letter_settings(ui);

        ui.add_space(22.0);
        section(ui, "Effects", |_| false);
        changed |= card(ui, |ui| self.sliders(ui, EFFECTS..FIELDS.len()));

        ui.add_space(22.0);
        changed |= self.playlist_settings(ui);

        ui.add_space(22.0);
        section(ui, "Pause", |_| false);
        let p = self.pause.resolve();
        let mut covered = p.covered;
        changed |= card(ui, |ui| {
            let a = widgets::switch_row(
                ui,
                &mut covered,
                "When covered",
                "While windows hide every screen",
            );
            ui.add_space(6.0);
            if a {
                self.pause.covered = Some(covered);
            }
            let slow = match p.battery {
                OnBattery::Slow(fps) => fps,
                _ => OnBattery::SLOW_FPS,
            };
            ui.add(egui::Label::new("On battery").selectable(false))
                .on_hover_text(format!(
                    "Stop on the current frame, play at {slow} frames a second, or play as usual"
                ));
            ui.add_space(4.0);
            let choices = [OnBattery::Pause, OnBattery::Slow(slow), OnBattery::Play];
            let chosen = choices.iter().position(|c| *c == p.battery);
            let names = ["Pause", "Slow down", "Keep playing"];
            let b = widgets::segmented(ui, &names, chosen);
            if let Some(i) = b {
                self.pause.set_battery(Some(choices[i]));
            }
            a || b.is_some()
        });

        ui.add_space(22.0);
        section(ui, "Frames per second", |_| false);
        changed |= card(ui, |ui| {
            let text = "Fewer frames take less power. Videos keep their speed.";
            let text = egui::RichText::new(text).color(theme::TEXT_DIM);
            ui.add(egui::Label::new(text).selectable(false));
            ui.add_space(6.0);
            let limits = FPS_LIMITS.map(|n| n.to_string());
            let names: Vec<&str> = std::iter::once("No limit")
                .chain(limits.iter().map(String::as_str))
                .collect();
            let chosen = match self.max_fps {
                None => Some(0),
                Some(fps) => FPS_LIMITS.iter().position(|l| *l == fps).map(|i| i + 1),
            };
            let new = widgets::segmented(ui, &names, chosen);
            if let Some(i) = new {
                self.max_fps = i.checked_sub(1).map(|i| FPS_LIMITS[i]);
            }
            new.is_some()
        });

        if is_gnome() {
            ui.add_space(22.0);
            section(ui, "GNOME", |_| false);
            let mut lock = self.lock_screen.unwrap_or(true);
            if card(ui, |ui| {
                widgets::switch_row(
                    ui,
                    &mut lock,
                    "Lock screen",
                    "Shows a still of the wallpaper there",
                )
            }) {
                self.lock_screen = Some(lock);
                changed = true;
            }
        }

        if changed {
            self.mark_dirty();
        }
    }

    /// How large the letters of new conversions are, and converting the
    /// selected file again. Returns whether the setting changed.
    fn letter_settings(&mut self, ui: &mut Ui) -> bool {
        section(ui, "Letters", |_| false);
        let cols = self.cols();
        let is = self
            .selected_entry()
            .and_then(|e| e.header.as_ref())
            .map(|h| h.cols);
        let (mut changed, mut again) = (false, false);
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add(egui::Label::new("Letter size").selectable(false))
                    .on_hover_text(
                        "Smaller letters show more detail, but videos take more space and work",
                    );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let text = egui::RichText::new(format!("{cols} across"));
                    ui.add(egui::Label::new(text.color(theme::TEXT_DIM)).selectable(false));
                });
            });
            let mut stop = nearest_size(cols) as f32;
            let last = (SIZES.len() - 1) as f32;
            if widgets::slider(ui, &mut stop, 0.0..=last, 1.0, "Letter size") {
                self.cols = Some(SIZES[stop as usize]);
                changed = true;
            }
            ui.add_space(6.0);
            let words = match is {
                Some(_) if self.trying.is_some() => {
                    "The preview shows one frame in this size.".to_string()
                }
                Some(is) if is != cols => {
                    format!("For files you add. The selected wallpaper is {is} across.")
                }
                Some(_) => "For files you add. The selected wallpaper has this size.".into(),
                None => "For files you add.".to_string(),
            };
            let text = egui::RichText::new(words).color(theme::TEXT_DIM);
            ui.add(egui::Label::new(text).selectable(false));
            if is.is_some_and(|is| is != cols) && self.job.is_none() {
                ui.add_space(10.0);
                again = widgets::button(ui, "Convert again", Kind::Secondary)
                    .on_hover_text(
                        "Make the selected wallpaper again, in this size, from its original \
                         video or picture",
                    )
                    .clicked();
            }
        });
        if again {
            self.convert_again(&ui.ctx().clone());
        }
        if changed {
            self.try_size();
        }
        changed
    }

    /// The files that take turns, how often, in what order. Returns whether
    /// a setting changed (the list itself saves through `toggle_playlist`).
    fn playlist_settings(&mut self, ui: &mut Ui) -> bool {
        let n = self.playlist.files.len();
        let clear = section(ui, "Playlist", |ui| {
            n > 0
                && widgets::text_button(ui, "Clear")
                    .on_hover_text("Empty the playlist; the wallpaper stays as set")
                    .clicked()
        });
        if clear {
            self.playlist.files.clear();
            self.update_showing();
            return true;
        }
        let selected = self.selected_entry().map(|e| e.path.clone());
        let listed = selected
            .as_ref()
            .is_some_and(|p| self.playlist.files.contains(p));
        let mut toggle = false;
        let mut changed = false;
        card(ui, |ui| {
            let words = match n {
                0 => "Wallpapers from the library can take turns.".to_string(),
                1 => "1 wallpaper so far; add another to take turns.".to_string(),
                n => format!("{n} wallpapers take turns on every screen without one of its own."),
            };
            let text = egui::RichText::new(words).color(theme::TEXT_DIM);
            ui.add(egui::Label::new(text).selectable(false));
            if selected.is_some() {
                ui.add_space(10.0);
                let (text, tip) = if listed {
                    (
                        "Remove from playlist",
                        "Stop showing the selected wallpaper in turns",
                    )
                } else {
                    ("Add to playlist", "Show the selected wallpaper in turns")
                };
                toggle = widgets::button(ui, text, Kind::Secondary)
                    .on_hover_text(tip)
                    .clicked();
            }
            if n == 0 {
                return;
            }
            ui.add_space(10.0);
            let minutes = self
                .playlist
                .every
                .unwrap_or(asciiwall_config::Playlist::DEFAULT_MINUTES);
            let nearest = EVERY
                .iter()
                .enumerate()
                .min_by(|a, b| (a.1 - minutes).abs().total_cmp(&(b.1 - minutes).abs()))
                .map_or(0, |(i, _)| i);
            ui.horizontal(|ui| {
                ui.add(egui::Label::new("Change every").selectable(false))
                    .on_hover_text("How long each wallpaper stays");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let text = egui::RichText::new(show_minutes(minutes)).color(theme::TEXT_DIM);
                    ui.add(egui::Label::new(text).selectable(false));
                });
            });
            let mut stop = nearest as f32;
            let last = (EVERY.len() - 1) as f32;
            if widgets::slider(ui, &mut stop, 0.0..=last, 1.0, "Change every") {
                self.playlist.every = Some(EVERY[stop as usize]);
                changed = true;
            }
            ui.add_space(6.0);
            let mut shuffle = self.playlist.shuffle.unwrap_or(false);
            if widgets::switch_row(ui, &mut shuffle, "Shuffle", "A new order every round") {
                self.playlist.shuffle = Some(shuffle);
                changed = true;
            }
        });
        if toggle && let Some(p) = selected {
            self.toggle_playlist(p);
        }
        if changed {
            self.update_showing();
        }
        changed
    }

    /// A row per style setting: name, value, slider. Returns whether one
    /// changed.
    fn sliders(&mut self, ui: &mut Ui, range: std::ops::Range<usize>) -> bool {
        let resolved = self.style.resolve();
        let mut changed = false;
        for (i, f) in FIELDS.iter().enumerate().take(range.end).skip(range.start) {
            if i > range.start {
                ui.add_space(8.0);
            }
            let slot = (f.get)(&mut self.style);
            let shown = (f.value)(&resolved);
            let mut v = shown;
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(f.name).selectable(false))
                    .on_hover_text(f.help);
                if slot.is_some() && shown != (f.value)(&Style::default()) {
                    let (rect, r) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                    let clicked = widgets::icon_button(
                        ui,
                        rect,
                        r.id.with("reset"),
                        "Back to the default",
                        Color32::TRANSPARENT,
                        |p, c, color| widgets::paint_replay(p, c, 4.5, color),
                    )
                    .clicked();
                    if clicked {
                        *slot = None;
                        changed = true;
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let number = egui::DragValue::new(&mut v)
                        .range(f.range.clone())
                        .speed(f.step / 4.0)
                        .custom_formatter(move |v, _| show_value(i, v));
                    ui.add(number)
                        .on_hover_text("Drag, or click to type a number");
                });
            });
            widgets::slider(ui, &mut v, f.range.clone(), f.step as f32, f.name);
            if v != shown && !changed {
                let v = if i == BOLD_FIELD && v > 1.0 {
                    Style::PLAIN.bold_above // "never"
                } else {
                    v
                };
                *(f.get)(&mut self.style) = Some(v);
                changed = true;
            }
        }
        changed
    }

    fn draw_preview(&mut self, ui: &mut Ui, rect: Rect) {
        const RADIUS: CornerRadius = CornerRadius::same(14);
        let response = ui.allocate_rect(rect, Sense::hover());
        let size = rect.size();
        let trial = self.trial_file().is_some();
        let screen = self
            .target_screen()
            .map(|s| (s.width, s.height))
            .or(trial.then_some(TRIAL_SCREEN));
        let Some(preview) = self.preview.as_mut() else {
            ui.painter().rect_filled(rect, RADIUS, theme::CARD);
            if let Some((_, e)) = &self.preview_failed {
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    format!("Cannot show this file\n{e}"),
                    theme::regular(13.0),
                    theme::TEXT_DIM,
                );
            }
            return;
        };

        let grid = preview.renderer.cells();
        let ppp = ui.ctx().pixels_per_point();
        let mut width = (ppp * size.x).min(PREVIEW_MAX_WIDTH);
        if let Some((w, h)) = screen {
            // Whole cells, cropped exactly like on that screen.
            let real = Cells::cover(grid.0, grid.1, w, h).cell_w;
            let cell = (width / w as f32 * real as f32).ceil() as u32;
            let cell = cell.max(PREVIEW_CELL).min(real);
            width = (w * cell) as f32 / real as f32;
        }
        let scale = width / size.x;
        let (w, h) = (
            (size.x * scale).round().max(1.0) as u32,
            (size.y * scale).round().max(1.0) as u32,
        );
        let options = if scale <= ppp {
            egui::TextureOptions::NEAREST
        } else {
            egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear))
        };
        let mouse = response
            .hover_pos()
            .map(|p| ((p.x - rect.min.x) * scale, (p.y - rect.min.y) * scale));
        if preview.renderer.style().mouse > 0.0 && response.hovered() {
            ui.ctx().request_repaint(); // follow the pointer
        }
        let still = preview.renderer.next_due().is_none();
        match preview.renderer.render(w, h, mouse) {
            Ok(rgba) => {
                let size = [w as usize, h as usize];
                preview.ambient.update(ui.ctx(), rgba, size, still);
                let image = egui::ColorImage::from_rgba_unmultiplied(size, rgba);
                match &mut preview.texture {
                    Some(t) => t.set(image, options),
                    None => {
                        preview.texture = Some(ui.ctx().load_texture("preview", image, options))
                    }
                }
            }
            Err(e) => {
                let path = preview.path.clone();
                self.preview = None;
                self.preview_failed = Some((path, format!("{e:#}")));
                return;
            }
        }
        preview.ambient.paint(ui.painter(), rect);
        if let Some(t) = &preview.texture {
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            ui.painter().add(
                egui::epaint::RectShape::filled(rect, RADIUS, Color32::WHITE)
                    .with_texture(t.id(), uv),
            );
        }
        ui.painter().rect_stroke(
            rect,
            RADIUS,
            Stroke::new(1.0, Color32::from_white_alpha(18)),
            StrokeKind::Inside,
        );

        if trial {
            let text = format!("Trying {} across", grid.0);
            badge(ui, rect.right_top() + vec2(-12.0, 30.0), &text);
        }

        // Something to replay: the reveal only plays at the start.
        if preview.renderer.style().reveal > 0.0 {
            let corner = rect.right_bottom() - vec2(30.0, 30.0);
            let button = Rect::from_center_size(corner, vec2(34.0, 34.0));
            let clicked = widgets::icon_button(
                ui,
                button,
                response.id.with("replay"),
                "Play the reveal again",
                Color32::from_black_alpha(170),
                |p, c, color| widgets::paint_replay(p, c, 7.0, color),
            )
            .clicked();
            if clicked {
                preview.renderer.restart_effects();
                ui.ctx().request_repaint();
            }
        }
    }

    pub fn show_toast(&mut self, ctx: &egui::Context) {
        let Some(toast) = &self.toast else { return };
        let color = if toast.error {
            theme::ERROR
        } else {
            theme::LIVE
        };
        // Over the preview: the library's names stay readable.
        let offset = vec2(-SETTINGS_WIDTH / 2.0, -LIBRARY - 16.0);
        let area = egui::Area::new(egui::Id::unique("toast"))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_BOTTOM, offset)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(theme::RAISED)
                    .stroke(Stroke::new(1.0, theme::RAISED_HOVER))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(egui::Margin::symmetric(16, 11))
                    .show(ui, |ui| {
                        ui.set_max_width(520.0);
                        ui.horizontal(|ui| {
                            let (dot, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                            ui.painter().circle_filled(dot.center(), 3.5, color);
                            ui.add(egui::Label::new(&toast.text).selectable(false).wrap());
                        });
                    });
                let id = ui.scope_id().with("dismiss");
                let r = ui.interact(ui.min_rect(), id, Sense::click());
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Dismiss"));
                r.clicked()
            });
        if area.inner {
            self.toast = None;
        }
    }

    /// While files are dragged over the window.
    pub fn show_drop_target(&self, ctx: &egui::Context) {
        if ctx.input(|i| i.raw.hovered_files.is_empty()) {
            return;
        }
        let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop target"));
        let painter = ctx.layer_painter(layer);
        let rect = ctx.content_rect();
        painter.rect_filled(rect, 0.0, theme::BASE.gamma_multiply(0.86));
        widgets::paint_drop_zone(&painter, rect.shrink(MARGIN), 18.0, theme::ACCENT);
        widgets::paint_plus(
            &painter,
            rect.center() - vec2(0.0, 26.0),
            12.0,
            theme::ACCENT,
        );
        painter.text(
            rect.center() + vec2(0.0, 14.0),
            Align2::CENTER_CENTER,
            "Drop to add it to your library",
            theme::semibold(18.0),
            theme::TEXT,
        );
    }
}

/// A section title, with room for an action at the right end.
fn section<R>(ui: &mut Ui, title: &str, action: impl FnOnce(&mut Ui) -> R) -> R {
    let size = vec2(ui.available_width(), 18.0);
    let r = ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
        ui.set_min_size(size);
        let text = egui::RichText::new(title).font(theme::semibold(13.0));
        ui.add(egui::Label::new(text).selectable(false));
        ui.with_layout(Layout::right_to_left(Align::Center), action)
            .inner
    });
    ui.add_space(10.0);
    r.inner
}

fn card<R>(ui: &mut Ui, content: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(theme::CARD)
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            content(ui)
        })
        .inner
}

/// Small text on a dark patch, its lower right corner at `corner`.
fn badge(ui: &Ui, corner: egui::Pos2, text: &str) {
    let p = ui.painter();
    let galley = p.layout_no_wrap(text.into(), theme::regular(10.5), theme::TEXT);
    let size = galley.size() + vec2(10.0, 4.0);
    let rect = Rect::from_min_max(corner - size, corner);
    p.rect_filled(rect, CornerRadius::same(5), Color32::from_black_alpha(175));
    p.galley(rect.min + vec2(5.0, 2.0), galley, theme::TEXT);
}

/// The place of a wallpaper in the playlist, in a dot at `corner` (top left).
fn tag(ui: &Ui, corner: egui::Pos2, n: usize) {
    let p = ui.painter();
    let galley = p.layout_no_wrap(n.to_string(), theme::semibold(10.5), theme::BASE);
    let size = vec2((galley.size().x + 10.0).max(18.0), 18.0);
    let rect = Rect::from_min_size(corner, size);
    p.rect_filled(rect, CornerRadius::same(9), theme::ACCENT);
    p.galley(rect.center() - galley.size() / 2.0, galley, theme::BASE);
}

fn show_minutes(m: f64) -> String {
    if m >= 60.0 && (m / 60.0).fract() == 0.0 {
        let h = m / 60.0;
        if h == 1.0 {
            "1 hour".into()
        } else {
            format!("{h} hours")
        }
    } else if m < 1.0 {
        format!("{:.0} s", m * 60.0)
    } else {
        format!("{m} min")
    }
}

/// The value of `FIELDS[i]` in words.
fn show_value(i: usize, v: f64) -> String {
    let unit = FIELDS[i].unit;
    if i == BOLD_FIELD && v > 1.0 {
        "Never".into()
    } else if v <= 0.0 && i >= EFFECTS {
        "Off".into()
    } else if unit.is_empty() {
        format!("{:.0}%", v * 100.0)
    } else if FIELDS[i].step < 1.0 {
        format!("{v:.1}{unit}")
    } else {
        format!("{v:.0}{unit}")
    }
}

/// Texture coordinates that crop an image of aspect `src` to fill `dst`.
fn cover_uv(src: f32, dst: f32) -> Rect {
    let (w, h) = if src > dst {
        (dst / src, 1.0)
    } else {
        (1.0, src / dst)
    };
    Rect::from_center_size(pos2(0.5, 0.5), vec2(w, h))
}

fn is_gnome() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP")
        .is_ok_and(|d| d.split(':').any(|p| p.eq_ignore_ascii_case("gnome")))
}
