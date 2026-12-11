//! Look and feel: palette, fonts, egui style and the small set of widgets
//! every page is built from (cards, segmented controls, switches, gauges…).

use egui::{
    Align2, Color32, FontData, FontDefinitions, FontFamily, FontId, Pos2, Response, RichText, Rounding, Sense, Shape,
    Stroke, Ui, Vec2,
};
use std::process::Command;

pub const BG: Color32 = Color32::from_rgb(10, 11, 16);
pub const SIDEBAR: Color32 = Color32::from_rgb(14, 16, 23);
pub const SURFACE: Color32 = Color32::from_rgb(19, 22, 31);
pub const SURFACE_2: Color32 = Color32::from_rgb(26, 30, 42);
pub const SURFACE_3: Color32 = Color32::from_rgb(34, 39, 54);
pub const BORDER: Color32 = Color32::from_rgb(38, 43, 60);
pub const TEXT: Color32 = Color32::from_rgb(234, 236, 243);
pub const MUTED: Color32 = Color32::from_rgb(140, 147, 166);
pub const FAINT: Color32 = Color32::from_rgb(92, 99, 118);
pub const ACCENT: Color32 = Color32::from_rgb(255, 77, 61);
pub const ACCENT_2: Color32 = Color32::from_rgb(255, 128, 72);
pub const GREEN: Color32 = Color32::from_rgb(61, 220, 151);
pub const YELLOW: Color32 = Color32::from_rgb(255, 193, 77);
pub const RED: Color32 = Color32::from_rgb(255, 92, 108);
pub const BLUE: Color32 = Color32::from_rgb(94, 168, 255);
pub const PURPLE: Color32 = Color32::from_rgb(154, 123, 255);
pub const TEAL: Color32 = Color32::from_rgb(56, 214, 196);

pub const RADIUS: f32 = 14.0;

/// Use the desktop's sans font (Inter / Noto Sans / Cantarell…) when
/// fontconfig finds one; egui's bundled fonts stay as fallback for symbols.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let find = |pattern: &str| -> Option<Vec<u8>> {
        let out = Command::new("fc-match").args(["-f", "%{file}", pattern]).output().ok()?;
        let path = String::from_utf8(out.stdout).ok()?;
        let lower = path.to_lowercase();
        // egui can't render bitmap or Type1 fonts.
        if !(lower.ends_with(".ttf") || lower.ends_with(".otf")) {
            return None;
        }
        std::fs::read(path.trim()).ok()
    };
    if let Some(bytes) = find("Inter,Noto Sans,Cantarell,Ubuntu,DejaVu Sans:style=Regular") {
        fonts.font_data.insert("ui".into(), FontData::from_owned(bytes));
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "ui".into());
    }
    let bold = find("Inter,Noto Sans,Cantarell,Ubuntu,DejaVu Sans:weight=600")
        .or_else(|| find("Inter,Noto Sans,Cantarell,Ubuntu,DejaVu Sans:style=Bold"));
    let mut bold_family = vec![];
    if let Some(bytes) = bold {
        fonts.font_data.insert("ui-bold".into(), FontData::from_owned(bytes));
        bold_family.push("ui-bold".to_string());
    }
    bold_family.extend(fonts.families[&FontFamily::Proportional].iter().cloned());
    fonts.families.insert(FontFamily::Name("bold".into()), bold_family);
    ctx.set_fonts(fonts);
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

pub fn apply_style(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();
    let v = &mut style.visuals;
    *v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = SURFACE;
    v.extreme_bg_color = Color32::from_rgb(12, 14, 20);
    v.faint_bg_color = SURFACE_2;
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = ACCENT.gamma_multiply(0.85);
    v.selection.stroke = Stroke::new(1.0_f32, TEXT);
    v.hyperlink_color = BLUE;
    v.window_rounding = Rounding::same(RADIUS);
    v.menu_rounding = Rounding::same(10.0);
    v.window_stroke = Stroke::new(1.0_f32, BORDER);
    v.slider_trailing_fill = true;
    v.handle_shape = egui::style::HandleShape::Circle;
    for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.rounding = Rounding::same(10.0);
    }
    v.widgets.noninteractive.bg_fill = SURFACE;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, MUTED);
    v.widgets.inactive.bg_fill = SURFACE_3;
    v.widgets.inactive.weak_bg_fill = SURFACE_2;
    v.widgets.inactive.bg_stroke = Stroke::NONE;
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT);
    v.widgets.hovered.bg_fill = Color32::from_rgb(46, 52, 72);
    v.widgets.hovered.weak_bg_fill = SURFACE_3;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(64, 72, 98));
    v.widgets.hovered.fg_stroke = Stroke::new(1.5_f32, TEXT);
    v.widgets.active.bg_fill = ACCENT;
    v.widgets.active.weak_bg_fill = SURFACE_3;
    v.widgets.active.fg_stroke = Stroke::new(1.5_f32, Color32::WHITE);
    style.spacing.item_spacing = Vec2::new(10.0, 10.0);
    style.spacing.button_padding = Vec2::new(14.0, 7.0);
    style.spacing.slider_width = 220.0;
    style.spacing.interact_size.y = 28.0;
    style.spacing.scroll = egui::style::ScrollStyle::thin();
    style.text_styles.insert(egui::TextStyle::Body, FontId::proportional(14.5));
    style.text_styles.insert(egui::TextStyle::Button, FontId::proportional(14.0));
    style.text_styles.insert(egui::TextStyle::Small, FontId::proportional(12.0));
    style.text_styles.insert(egui::TextStyle::Heading, bold(19.0));
    ctx.set_style(style);
}

// ------------------------------------------------------------------ cards ---

/// Rounded surface with a header (title + optional subtitle).
pub fn card<R>(ui: &mut Ui, title: &str, subtitle: Option<&str>, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::none()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .rounding(RADIUS)
        .inner_margin(egui::Margin::symmetric(20.0, 18.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            if !title.is_empty() {
                ui.label(RichText::new(title).font(bold(16.0)).color(TEXT));
                if let Some(s) = subtitle {
                    ui.add_space(-6.0);
                    ui.label(RichText::new(s).size(12.5).color(MUTED));
                }
                ui.add_space(6.0);
            }
            add(ui)
        })
        .inner
}

/// Bare inset panel used inside cards.
pub fn inset<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::none()
        .fill(SURFACE_2)
        .rounding(12.0)
        .inner_margin(egui::Margin::symmetric(14.0, 12.0))
        .show(ui, add)
        .inner
}

/// Label on the left, control on the right, one row.
pub fn row(ui: &mut Ui, label: &str, hint: Option<&str>, control: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(RichText::new(label).color(TEXT));
            if let Some(h) = hint {
                ui.add_space(-8.0);
                ui.label(RichText::new(h).size(12.0).color(MUTED));
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), control);
    });
}

pub fn divider(ui: &mut Ui) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, BORDER);
}

// ---------------------------------------------------------------- buttons ---

pub fn primary_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).font(bold(14.0)).color(Color32::WHITE))
        .fill(ACCENT)
        .rounding(10.0)
        .min_size(Vec2::new(0.0, 34.0))
}

pub fn ghost_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).color(TEXT))
        .fill(SURFACE_3)
        .rounding(10.0)
        .min_size(Vec2::new(0.0, 34.0))
}

/// Segmented control. Returns the clicked index.
pub fn segmented(ui: &mut Ui, id: &str, options: &[&str], selected: Option<usize>) -> Option<usize> {
    let mut clicked = None;
    egui::Frame::none()
        .fill(SURFACE_2)
        .rounding(12.0)
        .inner_margin(4.0)
        .show(ui, |ui| {
            ui.push_id(id, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for (i, opt) in options.iter().enumerate() {
                        let on = selected == Some(i);
                        let text = RichText::new(*opt).color(if on { Color32::WHITE } else { MUTED });
                        let b = egui::Button::new(if on { text.font(bold(13.5)) } else { text.size(13.5) })
                            .fill(if on { ACCENT } else { Color32::TRANSPARENT })
                            .rounding(9.0)
                            .min_size(Vec2::new(84.0, 30.0));
                        if ui.add(b).clicked() {
                            clicked = Some(i);
                        }
                    }
                });
            });
        });
    clicked
}

/// iOS-style switch.
pub fn switch(ui: &mut Ui, on: &mut bool) -> Response {
    let size = Vec2::new(44.0, 24.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool_with_time(resp.id, *on, 0.15);
    let bg = lerp_color(SURFACE_3, ACCENT, t);
    ui.painter().rect_filled(rect, 12.0, bg);
    let x = egui::lerp(rect.left() + 12.0..=rect.right() - 12.0, t);
    ui.painter().circle_filled(Pos2::new(x, rect.center().y), 9.0, Color32::WHITE);
    resp
}

pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

pub fn chip(ui: &mut Ui, text: &str, color: Color32) {
    egui::Frame::none()
        .fill(color.gamma_multiply(0.15))
        .rounding(999.0)
        .inner_margin(egui::Margin::symmetric(10.0, 4.0))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(12.0).font(bold(12.0)).color(color));
        });
}

pub fn status_dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.5, color);
    ui.painter().circle_stroke(rect.center(), 6.0, Stroke::new(1.0_f32, color.gamma_multiply(0.35)));
}

/// Callout box (info / warning / error).
pub fn callout(ui: &mut Ui, color: Color32, title: &str, body: &str) {
    egui::Frame::none()
        .fill(color.gamma_multiply(0.10))
        .stroke(Stroke::new(1.0_f32, color.gamma_multiply(0.45)))
        .rounding(12.0)
        .inner_margin(egui::Margin::symmetric(14.0, 12.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).font(bold(14.0)).color(color));
            if !body.is_empty() {
                ui.label(RichText::new(body).size(13.0).color(TEXT));
            }
        });
}

// ----------------------------------------------------------------- gauges ---

/// Arc gauge: value in `range`, coloured from green to red along `warn..crit`.
pub fn gauge(ui: &mut Ui, label: &str, value: Option<f32>, range: (f32, f32), unit: &str, color: Color32) {
    let size = Vec2::new(ui.available_width().min(190.0), 150.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter();
    let center = Pos2::new(rect.center().x, rect.top() + 82.0);
    let r = 58.0;
    let start = std::f32::consts::PI * 0.75;
    let sweep = std::f32::consts::PI * 1.5;
    let arc = |from: f32, to: f32| -> Vec<Pos2> {
        let n = 48;
        (0..=n)
            .map(|i| {
                let a = start + sweep * (from + (to - from) * i as f32 / n as f32);
                Pos2::new(center.x + r * a.cos(), center.y + r * a.sin())
            })
            .collect()
    };
    p.add(Shape::line(arc(0.0, 1.0), Stroke::new(10.0_f32, SURFACE_3)));
    if let Some(v) = value {
        let frac = ((v - range.0) / (range.1 - range.0)).clamp(0.0, 1.0);
        if frac > 0.002 {
            p.add(Shape::line(arc(0.0, frac), Stroke::new(10.0_f32, color)));
            let end = arc(frac, frac)[0];
            p.circle_filled(end, 6.5, color);
            p.circle_filled(end, 3.0, Color32::WHITE);
        }
    }
    let text = value.map(|v| format!("{v:.0}")).unwrap_or_else(|| "–".into());
    p.text(center + Vec2::new(0.0, -4.0), Align2::CENTER_CENTER, text, bold(30.0), TEXT);
    p.text(center + Vec2::new(0.0, 22.0), Align2::CENTER_CENTER, unit, FontId::proportional(12.5), MUTED);
    p.text(Pos2::new(center.x, rect.bottom() - 10.0), Align2::CENTER_CENTER, label, bold(13.0), MUTED);
}

/// Small stat block (label above value).
pub fn stat(ui: &mut Ui, label: &str, value: &str, color: Color32) {
    ui.vertical(|ui| {
        ui.label(RichText::new(label).size(12.0).color(MUTED));
        ui.add_space(-6.0);
        ui.label(RichText::new(value).font(bold(20.0)).color(color));
    });
}

/// Colour for a temperature in °C.
pub fn temp_color(t: f32) -> Color32 {
    if t < 60.0 {
        TEAL
    } else if t < 75.0 {
        YELLOW
    } else if t < 88.0 {
        ACCENT_2
    } else {
        RED
    }
}
