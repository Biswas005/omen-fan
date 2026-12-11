use crate::{profile_color, theme::*, App, Page};
use egui::{Color32, Pos2, RichText, Sense, Shape, Stroke, Ui, Vec2};
use omen_core::*;

pub fn show(app: &mut App, s: &Snapshot, ui: &mut Ui) {
    let live = &s.live;

    // ---- gauges
    card(ui, "", None, |ui| {
        ui.columns(4, |c| {
            let t = live.cpu_temp_c;
            gauge(&mut c[0], "CPU", Some(t), (30.0, 100.0), "°C", temp_color(t));
            gauge(&mut c[1], "GPU", live.gpu_temp_c, (30.0, 95.0), "°C", live.gpu_temp_c.map(temp_color).unwrap_or(MUTED));
            gauge(&mut c[2], "Fan", Some(live.rpm as f32), (0.0, 6000.0), "RPM", BLUE);
            match live.cpu_power_w {
                Some(w) => gauge(&mut c[3], "CPU power", Some(w), (0.0, 80.0), "W", PURPLE),
                None => gauge(&mut c[3], "CPU load", live.cpu_load_pct, (0.0, 100.0), "%", PURPLE),
            }
        });
    });
    ui.add_space(14.0);

    // ---- profiles
    ui.label(RichText::new("Profile").font(bold(15.0)).color(MUTED));
    ui.add_space(-2.0);
    let profiles = s.state.profiles.clone();
    ui.columns(profiles.len().max(1), |cols| {
        for (col, p) in cols.iter_mut().zip(&profiles) {
            profile_card(app, s, col, p);
        }
    });
    ui.add_space(14.0);

    // ---- chart + status
    ui.columns(2, |c| {
        card(&mut c[0], "Temperature & fan", Some("Last 90 seconds"), |ui| chart(ui, s));
        card(&mut c[1], "Status", None, |ui| status(app, s, ui));
    });
}

fn profile_card(app: &mut App, s: &Snapshot, ui: &mut Ui, p: &Profile) {
    let active = s.state.active_profile == p.name;
    let platform = p.platform_mode.as_deref().unwrap_or("balanced");
    let color = profile_color(platform);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 104.0), Sense::click());
    let hover = resp.hovered();
    let painter = ui.painter();
    painter.rect(
        rect,
        RADIUS,
        if active { color.gamma_multiply(0.14) } else if hover { SURFACE_2 } else { SURFACE },
        Stroke::new(if active { 1.5_f32 } else { 1.0_f32 }, if active { color } else { BORDER }),
    );
    let left = rect.left() + 18.0;
    let icon = match platform_label(platform) {
        "Eco" => "🍃",
        "Performance" => "🔥",
        _ => "⚖",
    };
    painter.text(Pos2::new(left, rect.top() + 28.0), egui::Align2::LEFT_CENTER, icon, egui::FontId::proportional(20.0), color);
    painter.text(Pos2::new(left + 32.0, rect.top() + 28.0), egui::Align2::LEFT_CENTER, &p.name, bold(17.0), TEXT);
    let fan = match (p.max_fan, p.fan_mode) {
        (true, _) | (_, FanMode::Max) => "Max fan".to_string(),
        (_, FanMode::Auto) => "BIOS fan control".into(),
        (_, FanMode::Curve) => "Custom fan curve".into(),
        (_, FanMode::Manual) => format!("Fixed fan {}%", p.manual_pct),
    };
    painter.text(Pos2::new(left, rect.top() + 60.0), egui::Align2::LEFT_CENTER, format!("{} mode", platform_label(platform)), egui::FontId::proportional(13.0), color);
    painter.text(Pos2::new(left, rect.top() + 81.0), egui::Align2::LEFT_CENTER, fan, egui::FontId::proportional(13.0), MUTED);
    if active {
        let badge = egui::Rect::from_min_size(Pos2::new(rect.right() - 72.0, rect.top() + 16.0), Vec2::new(56.0, 22.0));
        painter.rect_filled(badge, 11.0, color);
        painter.text(badge.center(), egui::Align2::CENTER_CENTER, "Active", bold(12.0), Color32::WHITE);
    }
    if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && !active {
        app.send(Request::SetActiveProfile { name: p.name.clone() });
    }
}

fn chart(ui: &mut Ui, s: &Snapshot) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 210.0), Sense::hover());
    let p = ui.painter_at(rect);
    let plot = rect.shrink2(Vec2::new(30.0, 10.0)).translate(Vec2::new(10.0, -6.0));
    for i in 0..=4 {
        let y = egui::lerp(plot.bottom()..=plot.top(), i as f32 / 4.0);
        p.line_segment([Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)], Stroke::new(1.0_f32, BORDER));
        p.text(Pos2::new(plot.left() - 8.0, y), egui::Align2::RIGHT_CENTER, format!("{}", i * 25), egui::FontId::proportional(10.5), FAINT);
    }
    let h = &s.live.history;
    if h.len() >= 2 {
        let n = 180.max(h.len()) as f32;
        let x = |i: usize| plot.right() - (h.len() - 1 - i) as f32 / (n - 1.0) * plot.width();
        let y = |v: f32| plot.bottom() - (v.clamp(0.0, 100.0) / 100.0) * plot.height();
        let temps: Vec<Pos2> = h.iter().enumerate().map(|(i, t)| Pos2::new(x(i), y(t.temp_c))).collect();
        let duty: Vec<Pos2> = h.iter().enumerate().map(|(i, t)| Pos2::new(x(i), y(t.duty_pct))).collect();
        // Area under the temperature line.
        let mut mesh = egui::Mesh::default();
        for (i, pt) in temps.iter().enumerate() {
            mesh.colored_vertex(*pt, ACCENT.gamma_multiply(0.28));
            mesh.colored_vertex(Pos2::new(pt.x, plot.bottom()), ACCENT.gamma_multiply(0.0));
            if i > 0 {
                let b = (i as u32) * 2;
                mesh.add_triangle(b - 2, b - 1, b);
                mesh.add_triangle(b - 1, b, b + 1);
            }
        }
        p.add(Shape::mesh(mesh));
        p.add(Shape::line(duty, Stroke::new(2.0_f32, BLUE)));
        p.add(Shape::line(temps.clone(), Stroke::new(2.5_f32, ACCENT)));
        if let Some(last) = temps.last() {
            p.circle_filled(*last, 4.0, ACCENT);
        }
    }
    let legend = |x: f32, c: Color32, t: &str| {
        p.circle_filled(Pos2::new(x, rect.bottom() - 6.0), 4.0, c);
        p.text(Pos2::new(x + 10.0, rect.bottom() - 6.0), egui::Align2::LEFT_CENTER, t, egui::FontId::proportional(12.0), MUTED);
    };
    legend(plot.left(), ACCENT, "CPU °C");
    legend(plot.left() + 80.0, BLUE, "Fan duty %");
}

fn status(app: &mut App, s: &Snapshot, ui: &mut Ui) {
    let live = &s.live;
    let caps = &s.state.capabilities;
    egui::Grid::new("dash_status").num_columns(2).spacing([24.0, 12.0]).show(ui, |ui| {
        let item = |ui: &mut Ui, k: &str, v: String, c: Color32| {
            ui.label(RichText::new(k).color(MUTED));
            ui.label(RichText::new(v).font(bold(14.0)).color(c));
            ui.end_row();
        };
        if let Some(b) = live.battery_pct {
            let state = match live.battery_charge_mode.as_deref() {
                Some("inhibit") | Some("hold") => " · paused at limit".to_string(),
                _ => live.battery_status.as_deref().map(|s| format!(" · {}", s.to_lowercase())).unwrap_or_default(),
            };
            item(ui, "Battery", format!("{b:.0}%{state}"), if b < 20.0 { RED } else { TEXT });
        }
        if let Some(h) = live.battery_health_pct {
            item(ui, "Battery health", format!("{h:.0}%"), if h < 75.0 { YELLOW } else { GREEN });
        }
        if let Some(m) = live.gpu.mode {
            let pending = if live.gpu.reboot_pending { " (after reboot)" } else { "" };
            item(ui, "GPU mode", format!("{}{pending}", m.label()), if live.gpu.reboot_pending { YELLOW } else { TEXT });
        }
        if let Some(w) = live.gpu_power_w {
            item(ui, "GPU power", format!("{w:.0} W"), TEXT);
        }
        if let Some(f) = live.cpu_freq_mhz {
            item(ui, "CPU clock", format!("{:.2} GHz", f as f32 / 1000.0), TEXT);
        }
        let t = &s.state.system_settings.ryzen;
        if live.ryzen.available {
            let co = match t.co_mode {
                CoMode::Off => "Off".to_string(),
                CoMode::AllCore => format!("{} all-core", t.co_all),
                CoMode::PerCore => "Per-core".to_string(),
            };
            let color = if live.ryzen.held_after_crash { RED } else if live.ryzen.applied { GREEN } else { TEXT };
            item(ui, "Curve Optimizer", if live.ryzen.held_after_crash { "On hold".into() } else { co }, color);
        }
    });
    ui.add_space(8.0);
    divider(ui);
    ui.add_space(6.0);
    let active = s.state.active().clone();
    let mut max = active.max_fan || active.fan_mode == FanMode::Max;
    row(ui, "Max fan", Some("For the active profile"), |ui| {
        if switch(ui, &mut max).changed() {
            app.send(Request::SetMaxFan { profile: active.name.clone(), enabled: max });
        }
    });
    if caps.supports_win_lock {
        let mut lock = live.win_lock.unwrap_or(false);
        row(ui, "Windows-key lock", None, |ui| {
            if switch(ui, &mut lock).changed() {
                app.send(Request::SetWinLock { enabled: lock });
            }
        });
    }
    ui.add_space(4.0);
    if ui.add(ghost_button("Open fan curves  →")).clicked() {
        app.page = Page::Fans;
    }
}
