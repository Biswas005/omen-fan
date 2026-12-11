use crate::{theme::*, App};
use egui::{Color32, Pos2, RichText, Sense, Shape, Stroke, Ui, Vec2};
use omen_core::*;
use std::time::Instant;

pub fn profile_picker(app: &mut App, s: &Snapshot, ui: &mut Ui) {
    let names: Vec<String> = s.state.profiles.iter().map(|p| p.name.clone()).collect();
    let refs: Vec<&str> = names.iter().map(|n| n.as_str()).collect();
    ui.horizontal(|ui| {
        ui.label(RichText::new("Editing").color(MUTED));
        if let Some(i) = segmented(ui, "edit_profile", &refs, names.iter().position(|n| *n == app.edit_profile)) {
            app.edit_profile = names[i].clone();
        }
        if s.state.active_profile == app.edit_profile {
            chip(ui, "Active now", GREEN);
        }
    });
}

pub fn show(app: &mut App, s: &Snapshot, ui: &mut Ui) {
    profile_picker(app, s, ui);
    ui.add_space(12.0);
    let Some(profile) = s.state.profile(&app.edit_profile).cloned() else { return };

    card(ui, "Fan mode", Some("How the fans are driven while this profile is active"), |ui| {
        let modes = [FanMode::Auto, FanMode::Curve, FanMode::Manual, FanMode::Max];
        let current = if profile.max_fan { FanMode::Max } else { profile.fan_mode };
        if let Some(i) = segmented(ui, "fan_mode", &["BIOS auto", "Custom curve", "Fixed speed", "Max"], modes.iter().position(|m| *m == current)) {
            app.send(Request::SetFanMode { profile: profile.name.clone(), mode: modes[i] });
        }
        ui.add_space(4.0);
        let hint = match current {
            FanMode::Auto => "The laptop's firmware controls the fans, as in Windows without OMEN Gaming Hub.",
            FanMode::Curve => "omen-daemon follows the curve below, with smoothing so the fans don't hunt.",
            FanMode::Manual => "Fans stay at a fixed speed.",
            FanMode::Max => "Fans at full speed. Loud, but the coolest the laptop can run.",
        };
        ui.label(RichText::new(hint).size(13.0).color(MUTED));
        if current == FanMode::Manual {
            ui.add_space(6.0);
            let mut pct = profile.manual_pct as f32;
            let r = ui.add(egui::Slider::new(&mut pct, 25.0..=100.0).suffix(" %").step_by(5.0));
            if r.drag_stopped() || (r.changed() && !r.dragged()) {
                app.send(Request::SetManualDuty { profile: profile.name.clone(), duty_pct: pct.round() as u8 });
            }
        }
    });
    ui.add_space(14.0);

    card(ui, "Fan curve", Some("Drag points · double-click to add · right-click to remove · saves automatically"), |ui| {
        let live = (s.live.avg_temp_c, s.live.duty_pct);
        let active = s.state.active_profile == profile.name && profile.fan_mode == FanMode::Curve && !profile.max_fan;
        if let Some(d) = &mut app.curve {
            let (changed, dragging) = curve_editor(ui, &mut d.curve, active.then_some(live));
            if changed {
                d.dirty = true;
                d.last_edit = Instant::now();
            }
            d.dragging = dragging;
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let dirty = app.curve.as_ref().is_some_and(|d| d.dirty);
            if ui.add_enabled(dirty, primary_button("Save now")).clicked() {
                if let Some(d) = &mut app.curve {
                    let mut c = d.curve.clone();
                    c.normalize();
                    d.dirty = false;
                    let req = Request::SetCurve { profile: d.profile.clone(), curve: c };
                    app.send(req);
                }
            }
            if ui.add(ghost_button("Reset to default")).clicked() {
                if let Some(d) = &mut app.curve {
                    d.curve = match d.profile.as_str() {
                        "Performance" => Profile::performance().curve,
                        "Quiet" => Profile::quiet().curve,
                        _ => FanCurve::default(),
                    };
                    d.dirty = true;
                    d.last_edit = Instant::now();
                }
            }
            if !active {
                ui.label(RichText::new("Not in use right now: this profile isn't active or isn't on Custom curve.").size(12.5).color(MUTED));
            }
        });
    });
}

/// Fan curve editor. Returns (changed, dragging).
fn curve_editor(ui: &mut Ui, curve: &mut FanCurve, live: Option<(f32, f32)>) -> (bool, bool) {
    const MAX_POINTS: usize = 14;
    const MIN_TEMP: f32 = 45.0;
    const MAX_TEMP: f32 = 90.0;
    let mut changed = false;
    if curve.points.is_empty() {
        curve.points = FanCurve::default().points;
        changed = true;
    }

    let (outer, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 320.0), Sense::click_and_drag());
    let painter = ui.painter_at(outer);
    painter.rect_filled(outer, 12.0, SURFACE_2);
    let rect = egui::Rect::from_min_max(outer.min + Vec2::new(44.0, 14.0), outer.max - Vec2::new(16.0, 30.0));

    for t in (45..=90).step_by(5) {
        let x = rect.left() + (t as f32 - MIN_TEMP) / (MAX_TEMP - MIN_TEMP) * rect.width();
        painter.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], Stroke::new(1.0_f32, BORDER.gamma_multiply(0.6)));
        painter.text(Pos2::new(x, rect.bottom() + 14.0), egui::Align2::CENTER_CENTER, format!("{t}°"), egui::FontId::proportional(11.0), FAINT);
    }
    for d in (0..=100).step_by(20) {
        let y = rect.bottom() - d as f32 / 100.0 * rect.height();
        painter.line_segment([Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)], Stroke::new(1.0_f32, BORDER.gamma_multiply(0.6)));
        painter.text(Pos2::new(rect.left() - 10.0, y), egui::Align2::RIGHT_CENTER, format!("{d}%"), egui::FontId::proportional(11.0), FAINT);
    }

    let to_screen = |p: CurvePoint| {
        Pos2::new(
            rect.left() + ((p.temp_c - MIN_TEMP) / (MAX_TEMP - MIN_TEMP)) * rect.width(),
            rect.bottom() - (p.duty_pct / 100.0) * rect.height(),
        )
    };
    let from_screen = |pos: Pos2| CurvePoint {
        temp_c: (MIN_TEMP + ((pos.x - rect.left()) / rect.width()) * (MAX_TEMP - MIN_TEMP)).clamp(MIN_TEMP, MAX_TEMP),
        duty_pct: (((rect.bottom() - pos.y) / rect.height()) * 100.0).clamp(0.0, 100.0),
    };

    // Area + line.
    let pts: Vec<Pos2> = curve.points.iter().map(|p| to_screen(*p)).collect();
    let mut mesh = egui::Mesh::default();
    for (i, pt) in pts.iter().enumerate() {
        mesh.colored_vertex(*pt, ACCENT.gamma_multiply(0.30));
        mesh.colored_vertex(Pos2::new(pt.x, rect.bottom()), ACCENT.gamma_multiply(0.02));
        if i > 0 {
            let b = (i as u32) * 2;
            mesh.add_triangle(b - 2, b - 1, b);
            mesh.add_triangle(b - 1, b, b + 1);
        }
    }
    painter.add(Shape::mesh(mesh));
    painter.add(Shape::line(pts.clone(), Stroke::new(3.0_f32, ACCENT)));

    // Live operating point.
    if let Some((t, duty)) = live {
        let p = to_screen(CurvePoint { temp_c: t.clamp(MIN_TEMP, MAX_TEMP), duty_pct: duty.clamp(0.0, 100.0) });
        painter.line_segment([Pos2::new(p.x, rect.top()), Pos2::new(p.x, rect.bottom())], Stroke::new(1.0_f32, BLUE.gamma_multiply(0.6)));
        painter.circle_filled(p, 6.0, BLUE);
        painter.text(p + Vec2::new(10.0, 12.0), egui::Align2::LEFT_TOP, format!("now {t:.0}° · {duty:.0}%"), egui::FontId::proportional(11.5), BLUE);
    }

    let drag_id = ui.id().with("curve_drag_index");
    let mut dragging: Option<usize> = ui.ctx().data(|d| d.get_temp(drag_id)).unwrap_or(None);
    if response.drag_started() {
        if let Some(pointer) = response.interact_pointer_pos() {
            dragging = pts
                .iter()
                .enumerate()
                .min_by(|a, b| a.1.distance(pointer).total_cmp(&b.1.distance(pointer)))
                .filter(|(_, p)| p.distance(pointer) <= 18.0)
                .map(|(i, _)| i);
        }
    }
    if response.dragged() {
        if let (Some(i), Some(pointer)) = (dragging, response.interact_pointer_pos()) {
            let mut p = from_screen(pointer);
            if i == 0 {
                p.temp_c = MIN_TEMP;
                p.duty_pct = p.duty_pct.max(38.0);
            } else {
                p.temp_c = p.temp_c.max(curve.points[i - 1].temp_c + 1.0);
                p.duty_pct = p.duty_pct.max(curve.points[i - 1].duty_pct);
            }
            if i == curve.points.len() - 1 {
                p.temp_c = MAX_TEMP;
                p.duty_pct = 100.0;
            } else {
                p.temp_c = p.temp_c.min(curve.points[i + 1].temp_c - 1.0);
                p.duty_pct = p.duty_pct.min(curve.points[i + 1].duty_pct);
            }
            if curve.points[i] != p {
                curve.points[i] = p;
                changed = true;
            }
        }
    }
    if response.drag_stopped() {
        dragging = None;
    }
    ui.ctx().data_mut(|d| d.insert_temp(drag_id, dragging));

    if response.double_clicked() && curve.points.len() < MAX_POINTS {
        if let Some(pointer) = response.interact_pointer_pos() {
            let mut p = from_screen(pointer);
            let idx = curve.points.iter().position(|q| q.temp_c > p.temp_c).unwrap_or(curve.points.len());
            if idx > 0 && idx < curve.points.len() {
                let (l, r) = (curve.points[idx - 1], curve.points[idx]);
                if r.temp_c - l.temp_c > 2.0 {
                    p.temp_c = p.temp_c.clamp(l.temp_c + 1.0, r.temp_c - 1.0);
                    p.duty_pct = p.duty_pct.clamp(l.duty_pct, r.duty_pct);
                    curve.points.insert(idx, p);
                    changed = true;
                }
            }
        }
    }
    if response.secondary_clicked() {
        if let Some(pointer) = response.interact_pointer_pos() {
            if let Some(i) = pts.iter().position(|p| p.distance(pointer) < 10.0) {
                if i != 0 && i != curve.points.len() - 1 && curve.points.len() > 2 {
                    curve.points.remove(i);
                    changed = true;
                }
            }
        }
    }

    let hover = response.hover_pos();
    for (i, p) in curve.points.iter().enumerate() {
        let pos = to_screen(*p);
        let hot = dragging == Some(i) || hover.is_some_and(|h| h.distance(pos) < 14.0);
        let fixed = i == 0 || i == curve.points.len() - 1;
        painter.circle_filled(pos, if hot { 9.0 } else { 7.0 }, if fixed { ACCENT_2 } else { Color32::WHITE });
        painter.circle_stroke(pos, if hot { 9.0 } else { 7.0 }, Stroke::new(2.0_f32, ACCENT));
        if hot {
            painter.text(pos + Vec2::new(0.0, -16.0), egui::Align2::CENTER_BOTTOM, format!("{:.0}° · {:.0}%", p.temp_c, p.duty_pct), bold(12.0), TEXT);
        }
    }
    if hover.is_some() {
        ui.ctx().set_cursor_icon(if dragging.is_some() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Crosshair });
    }
    (changed, dragging.is_some())
}
