use crate::{theme::*, App, LightingDraft};
use egui::{Color32, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};
use omen_core::*;
use std::time::Instant;

const SWATCHES: [Rgb; 10] = [
    [255, 32, 16],
    [255, 120, 0],
    [255, 210, 0],
    [60, 255, 90],
    [0, 220, 200],
    [0, 140, 255],
    [70, 60, 255],
    [170, 60, 255],
    [255, 40, 160],
    [255, 255, 255],
];

pub fn show(app: &mut App, s: &Snapshot, ui: &mut Ui) {
    let caps = s.state.capabilities.clone();
    if caps.kbd_zones.is_empty() {
        card(ui, "Keyboard", None, |ui| {
            callout(
                ui,
                YELLOW,
                "No RGB keyboard found",
                "Keyboard RGB comes from the hp-omen-extra kernel module. Reinstall with `sudo omen-control-setup install` and check `omen-cli doctor`.",
            );
        });
    } else {
        keyboard_card(app, &caps, ui);
        ui.add_space(14.0);
        effect_card(app, ui);
    }
    if caps.supports_win_lock {
        ui.add_space(14.0);
        card(ui, "Gaming", None, |ui| {
            let mut lock = s.live.win_lock.unwrap_or(false);
            row(ui, "Lock the Windows key", Some("Stops the Super key from opening the launcher mid-game"), |ui| {
                if switch(ui, &mut lock).changed() {
                    app.send(Request::SetWinLock { enabled: lock });
                }
            });
        });
    }
}

fn keyboard_card(app: &mut App, caps: &Capabilities, ui: &mut Ui) {
    let t = app.started.elapsed().as_secs_f32();
    let Some(d) = &mut app.lighting else { return };
    let frame = d.lighting.frame(t);
    let uses_colors = d.lighting.effect.uses_colors();
    let subtitle = if !uses_colors {
        "This effect makes its own colours"
    } else if d.selected_zone.is_none() {
        "All zones selected: one colour for the whole keyboard. Click a zone to colour it on its own."
    } else {
        "Each zone keeps its own colour, also in Breathing and Colour wave"
    };
    let mut edited = false;
    card(ui, "Keyboard", Some(subtitle), |ui| {
        let picker_w = 300.0;
        if ui.available_width() >= 760.0 {
            ui.horizontal_top(|ui| {
                let kb_w = ui.available_width() - picker_w - 24.0;
                ui.vertical(|ui| {
                    ui.set_width(kb_w);
                    keyboard_side(ui, d, caps, &frame, kb_w);
                });
                ui.add_space(12.0);
                ui.vertical(|ui| {
                    ui.set_width(picker_w);
                    edited |= picker_side(ui, d, uses_colors);
                });
            });
        } else {
            let w = ui.available_width();
            keyboard_side(ui, d, caps, &frame, w);
            ui.add_space(10.0);
            edited |= picker_side(ui, d, uses_colors);
        }
    });
    if edited {
        d.dirty = true;
        d.last_edit = Instant::now();
    }
}

fn keyboard_side(ui: &mut Ui, d: &mut LightingDraft, caps: &Capabilities, frame: &[Rgb], width: f32) {
    let last = d.lighting.zones.len().saturating_sub(1);
    if let Some(z) = keyboard(ui, width, frame, d.selected_zone, d.lighting.brightness_pct) {
        d.selected_zone = Some(z.min(last));
    }
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        if zone_chip(ui, "All zones", None, d.selected_zone.is_none()) {
            d.selected_zone = None;
        }
        for (i, name) in caps.kbd_zones.iter().enumerate() {
            let c = d.lighting.zones.get(i).copied().unwrap_or([255, 255, 255]);
            if zone_chip(ui, &capitalize(name), Some(rgb(c)), d.selected_zone == Some(i)) {
                d.selected_zone = Some(i);
            }
        }
    });
}

/// Colour picker for the selected zone (or all of them). Returns true on edit.
fn picker_side(ui: &mut Ui, d: &mut LightingDraft, uses_colors: bool) -> bool {
    let mut edited = false;
    let last = d.lighting.zones.len().saturating_sub(1);
    let sel = d.selected_zone.map(|z| z.min(last));
    let set = |zones: &mut Vec<Rgb>, v: Rgb| match sel {
        Some(z) => zones[z] = v,
        None => zones.iter_mut().for_each(|x| *x = v),
    };
    ui.add_enabled_ui(uses_colors, |ui| {
        let c = d.lighting.zones[sel.unwrap_or(0)];
        let mut color = Color32::from_rgb(c[0], c[1], c[2]);
        if egui::color_picker::color_picker_color32(ui, &mut color, egui::color_picker::Alpha::Opaque) {
            set(&mut d.lighting.zones, [color.r(), color.g(), color.b()]);
            edited = true;
        }
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(6.0);
            for sw in SWATCHES {
                let (r, resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
                ui.painter().rect_filled(r, 6.0, rgb(sw));
                if resp.hovered() {
                    ui.painter().rect_stroke(r, 6.0, Stroke::new(2.0_f32, TEXT));
                }
                if resp.clicked() {
                    set(&mut d.lighting.zones, sw);
                    edited = true;
                }
            }
        });
        if let Some(z) = sel {
            ui.add_space(4.0);
            if ui.add(ghost_button("Copy to all zones")).clicked() {
                let c = d.lighting.zones[z];
                d.lighting.zones.iter_mut().for_each(|x| *x = c);
                edited = true;
            }
        }
    });
    edited
}

fn zone_chip(ui: &mut Ui, label: &str, color: Option<Color32>, on: bool) -> bool {
    let text = if color.is_some() { format!("{label}     ") } else { label.to_string() };
    let b = egui::Button::new(RichText::new(text).color(if on { TEXT } else { MUTED }))
        .fill(if on { SURFACE_3 } else { SURFACE_2 })
        .stroke(Stroke::new(if on { 1.5_f32 } else { 1.0 }, if on { color.unwrap_or(ACCENT) } else { BORDER }))
        .rounding(999.0)
        .min_size(Vec2::new(0.0, 30.0));
    let resp = ui.add(b);
    if let Some(c) = color {
        let r = resp.rect;
        ui.painter().circle_filled(egui::pos2(r.right() - 12.0, r.center().y), 4.5, c);
    }
    resp.clicked()
}

fn effect_card(app: &mut App, ui: &mut Ui) {
    let t = app.started.elapsed().as_secs_f32();
    let Some(d) = &mut app.lighting else { return };
    let mut edited = false;
    card(ui, "Effect", None, |ui| {
        let n = LightingEffect::ALL.len();
        ui.columns(n, |cols| {
            for (col, effect) in cols.iter_mut().zip(LightingEffect::ALL) {
                let mut preview = d.lighting.clone();
                preview.effect = effect;
                if effect_tile(col, effect, &preview.frame(t), d.lighting.effect == effect) {
                    d.lighting.effect = effect;
                    if d.lighting.brightness_pct == 0 {
                        d.lighting.brightness_pct = 100;
                    }
                    edited = true;
                }
            }
        });
        ui.add_space(8.0);
        row(ui, "Brightness", None, |ui| {
            if ui.add(egui::Slider::new(&mut d.lighting.brightness_pct, 0..=100).suffix(" %")).changed() {
                edited = true;
            }
        });
        if d.lighting.effect.is_animated() {
            row(ui, "Speed", None, |ui| {
                if ui.add(egui::Slider::new(&mut d.lighting.speed, 1..=10)).changed() {
                    edited = true;
                }
            });
            ui.label(
                RichText::new("Effects are animated by omen-daemon (about 15 updates a second), so they run while Linux is running.")
                    .size(12.0)
                    .color(MUTED),
            );
        }
    });
    if edited {
        d.dirty = true;
        d.last_edit = Instant::now();
    }
}

fn effect_tile(ui: &mut Ui, effect: LightingEffect, colors: &[Rgb], selected: bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 86.0), Sense::click());
    let p = ui.painter();
    p.rect(
        rect,
        12.0,
        if selected { ACCENT.gamma_multiply(0.14) } else if resp.hovered() { SURFACE_3 } else { SURFACE_2 },
        Stroke::new(if selected { 1.5_f32 } else { 1.0_f32 }, if selected { ACCENT } else { BORDER }),
    );
    let strip = Rect::from_min_size(rect.left_top() + Vec2::new(12.0, 14.0), Vec2::new(rect.width() - 24.0, 26.0));
    let n = colors.len().max(1);
    let w = strip.width() / n as f32;
    for (i, c) in colors.iter().enumerate() {
        let r = Rect::from_min_size(strip.left_top() + Vec2::new(i as f32 * w + 1.5, 0.0), Vec2::new(w - 3.0, strip.height()));
        p.rect_filled(r, 5.0, rgb(*c));
    }
    p.text(Pos2::new(rect.center().x, rect.bottom() - 22.0), egui::Align2::CENTER_CENTER, effect.label(), if selected { bold(13.0) } else { egui::FontId::proportional(13.0) }, if selected { TEXT } else { MUTED });
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// Draws a laptop keyboard tinted by zone; returns the zone that was clicked.
fn keyboard(ui: &mut Ui, width: f32, frame: &[Rgb], selected: Option<usize>, brightness: u8) -> Option<usize> {
    // Main block rows as key widths in units; then a 4-column numpad.
    const ROWS: [&[f32]; 6] = [
        &[1.0; 15],
        &[1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 2.0],
        &[1.5, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.5],
        &[1.75, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 2.25],
        &[2.25, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 2.75],
        &[1.25, 1.0, 1.25, 1.25, 5.0, 1.25, 1.0, 1.0, 1.0, 1.0],
    ];
    let units_w = 15.0 + 0.5 + 4.0;
    let gap = 4.0;
    let unit = ((width - 24.0) / units_w).min(42.0);
    let height = unit * 6.0 + 24.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 16.0, Color32::from_rgb(12, 14, 20));
    p.rect_stroke(rect, 16.0, Stroke::new(1.0_f32, BORDER));
    let origin = rect.left_top() + Vec2::new(12.0, 12.0);
    let k = brightness as f32 / 100.0;
    let zone_of = |x_units: f32, row: usize, idx: usize| -> usize {
        let wasd = (row == 2 && idx == 2) || (row == 3 && (1..=3).contains(&idx));
        if wasd && frame.len() >= 4 {
            return 3;
        }
        if frame.len() < 3 {
            return 0;
        }
        if x_units < 5.6 {
            0
        } else if x_units < 10.4 {
            1
        } else {
            2
        }
    };
    let mut clicked = None;
    let pointer = resp.interact_pointer_pos();
    let mut draw_key = |r: Rect, zone: usize| {
        let z = zone.min(frame.len().saturating_sub(1));
        let c = frame.get(z).copied().unwrap_or([255, 255, 255]);
        let lit = Color32::from_rgb((c[0] as f32 * k) as u8, (c[1] as f32 * k) as u8, (c[2] as f32 * k) as u8);
        let fill = lerp_color(Color32::from_rgb(28, 31, 40), lit, 0.55);
        p.rect_filled(r.expand(1.5), 6.0, lit.gamma_multiply(0.35));
        p.rect_filled(r, 5.0, fill);
        let picked = selected.map_or(true, |s| s == z);
        p.rect_stroke(r, 5.0, Stroke::new(if picked { 1.5_f32 } else { 1.0 }, if picked { TEXT.gamma_multiply(0.9) } else { lit.gamma_multiply(0.5) }));
        if resp.clicked() && pointer.is_some_and(|pt| r.contains(pt)) {
            clicked = Some(z);
        }
    };
    for (row, widths) in ROWS.iter().enumerate() {
        let mut x = 0.0;
        for (idx, w) in widths.iter().enumerate() {
            let r = Rect::from_min_size(origin + Vec2::new(x * unit, row as f32 * unit), Vec2::new(w * unit - gap, unit - gap));
            draw_key(r, zone_of(x + w / 2.0, row, idx));
            x += w;
        }
    }
    for row in 1..6 {
        for col in 0..4 {
            let r = Rect::from_min_size(origin + Vec2::new((15.5 + col as f32) * unit, row as f32 * unit), Vec2::new(unit - gap, unit - gap));
            draw_key(r, 2);
        }
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    clicked
}

fn rgb(c: Rgb) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

fn capitalize(s: &str) -> String {
    match s {
        "wasd" => "WASD".into(),
        _ => {
            let mut c = s.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
    }
}
