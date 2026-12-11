//! Graphics: a live "display path" diagram of who drives the screen, a
//! slide switch for the next-boot mode, and the NVIDIA GPU's state.

use crate::{theme::*, App, ToastKind};
use egui::{Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Shape, Stroke, Ui, Vec2};
use omen_core::*;

fn blurb(m: GpuMux) -> &'static str {
    match m {
        GpuMux::Hybrid => "Battery-friendly. The integrated GPU runs the screen and the RTX wakes up only when a game asks for it.",
        GpuMux::Discrete => "Full power. The RTX drives the screen directly: highest FPS, lowest latency, more power at idle.",
        GpuMux::Advanced => "The BIOS moves the screen between GPUs on its own, per app.",
        GpuMux::Integrated => "The RTX is switched off completely, for the longest battery life.",
    }
}

pub fn show(app: &mut App, s: &Snapshot, ui: &mut Ui) {
    let g = s.live.gpu.clone();
    if !g.available {
        card(ui, "Display path", None, |ui| {
            callout(
                ui,
                YELLOW,
                "No BIOS GPU switch on this laptop",
                "The hp-wmi driver doesn't expose a MUX here. Games still run on the NVIDIA GPU through PRIME offload.",
            );
        });
        return;
    }
    let t = app.started.elapsed().as_secs_f32();
    let running = g.boot_mode.or(g.routing).or(g.mode).unwrap_or(GpuMux::Hybrid);
    let next = g.mode.unwrap_or(running);

    card(ui, "", None, |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Display path").font(bold(16.0)));
                ui.add_space(-6.0);
                let line = if g.reboot_pending {
                    format!("Running {} · {} after restart", running.label(), next.label())
                } else {
                    format!("Running {}", running.label())
                };
                ui.label(RichText::new(line).size(12.5).color(if g.reboot_pending { YELLOW } else { MUTED }));
            });
            if g.reboot_pending {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(primary_button("Restart now")).clicked() {
                        app.confirm_reboot = true;
                    }
                });
            }
        });
        ui.add_space(8.0);
        diagram(ui, &g, running, t, s);
        ui.add_space(14.0);

        let modes: Vec<GpuMux> = GpuMux::ALL.into_iter().filter(|m| g.supported.contains(m)).collect();
        if let Some(m) = slide_switch(ui, &modes, next) {
            if m != next {
                app.send(Request::SetGpuMux { mode: m });
                if Some(m) == g.boot_mode {
                    app.toast(ToastKind::Ok, format!("Back to {}: no restart needed", m.label()));
                } else {
                    app.toast(ToastKind::Ok, format!("{} after the next restart", m.label()));
                }
            }
        }
        ui.add_space(4.0);
        ui.label(RichText::new(blurb(next)).size(13.0).color(MUTED));
    });
    ui.add_space(14.0);

    let show_prime = matches!(running, GpuMux::Hybrid | GpuMux::Advanced);
    ui.columns(if show_prime { 2 } else { 1 }, |c| {
        card(&mut c[0], "RTX status", None, |ui| {
            let asleep = g.dgpu_power.as_deref() == Some("suspended");
            let off = running == GpuMux::Integrated;
            ui.horizontal(|ui| {
                let (icon, title, color) = if off {
                    ("⏻", "Off", FAINT)
                } else if asleep {
                    ("☾", "Asleep", TEAL)
                } else {
                    ("⚡", "Awake", ACCENT_2)
                };
                ui.label(RichText::new(icon).size(30.0).color(color));
                ui.vertical(|ui| {
                    ui.label(RichText::new(title).font(bold(20.0)).color(color));
                    ui.add_space(-6.0);
                    let detail = match (off, asleep, s.live.gpu_temp_c, s.live.gpu_power_w) {
                        (true, _, _, _) => "Powered down by the BIOS".to_string(),
                        (_, true, _, _) => "Using no power until something needs it".to_string(),
                        (_, _, Some(t), Some(w)) => format!("{t:.0} °C · {w:.0} W"),
                        _ => "Running".to_string(),
                    };
                    ui.label(RichText::new(detail).size(12.5).color(MUTED));
                });
            });
            if !g.displays.is_empty() {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    for (con, vendor) in &g.displays {
                        chip(ui, &format!("{} · {vendor}", pretty_connector(con)), if vendor == "NVIDIA" { ACCENT_2 } else { BLUE });
                    }
                });
            }
        });
        if show_prime {
            card(&mut c[1], "Play on the RTX", Some("Steam → right-click the game → Properties → Launch options"), |ui| {
                inset(ui, |ui| {
                    ui.set_width(ui.available_width());
                    // One variable per line so it never wraps mid-word.
                    ui.label(RichText::new(PRIME_LAUNCH_OPTION.replace(' ', "\n")).monospace().size(12.0).color(TEXT));
                });
                ui.add_space(4.0);
                if ui.add(ghost_button("Copy launch option")).clicked() {
                    ui.ctx().copy_text(PRIME_LAUNCH_OPTION.to_string());
                    app.toast(ToastKind::Ok, "Copied. Paste it into the game's launch options.");
                }
            });
        }
    });

    if app.confirm_reboot {
        egui::Window::new("Restart now?")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ui.ctx(), |ui| {
                ui.label(format!("The laptop restarts in {} mode. Save your work first.", next.label()));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.add(primary_button("Restart")).clicked() {
                        app.confirm_reboot = false;
                        if let Err(e) = std::process::Command::new("systemctl").arg("reboot").spawn() {
                            app.toast(ToastKind::Error, format!("Couldn't restart: {e}"));
                        }
                    }
                    if ui.add(ghost_button("Not now")).clicked() {
                        app.confirm_reboot = false;
                    }
                });
            });
    }
}

fn pretty_connector(c: &str) -> String {
    let base = c.split('-').next().unwrap_or(c);
    match base {
        "eDP" => "Laptop screen".into(),
        "HDMI" => "HDMI".into(),
        "DP" => "DisplayPort / USB-C".into(),
        other => other.into(),
    }
}

/// Who feeds whom: iGPU / RTX → MUX → screen, RTX → external ports.
fn diagram(ui: &mut Ui, g: &GpuInfo, running: GpuMux, t: f32, s: &Snapshot) {
    let w = ui.available_width();
    let h = 220.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 12.0, Color32::from_rgb(13, 15, 22));
    // faint dot grid
    let mut x = rect.left() + 20.0;
    while x < rect.right() {
        let mut y = rect.top() + 20.0;
        while y < rect.bottom() {
            p.circle_filled(Pos2::new(x, y), 0.9, BORDER);
            y += 20.0;
        }
        x += 20.0;
    }

    let node_w = (w * 0.26).clamp(150.0, 240.0);
    let node_h = 58.0;
    let left = rect.left() + 24.0;
    let right = rect.right() - 24.0 - node_w;
    let top_y = rect.top() + 30.0;
    let bot_y = rect.bottom() - 30.0 - node_h;
    let igpu = Rect::from_min_size(Pos2::new(left, top_y), Vec2::new(node_w, node_h));
    let dgpu = Rect::from_min_size(Pos2::new(left, bot_y), Vec2::new(node_w, node_h));
    let screen = Rect::from_min_size(Pos2::new(right, top_y), Vec2::new(node_w, node_h));
    let ports = Rect::from_min_size(Pos2::new(right, bot_y), Vec2::new(node_w, node_h));
    let mux = Pos2::new(rect.center().x, igpu.center().y);

    let i_on = running != GpuMux::Discrete;
    let d_on = matches!(running, GpuMux::Discrete | GpuMux::Advanced);
    let rtx_off = running == GpuMux::Integrated;
    let asleep = g.dgpu_power.as_deref() == Some("suspended");

    let wire = |a: Pos2, b: Pos2, lit: bool, color: Color32| {
        let mid_x = (a.x + b.x) / 2.0;
        let pts: Vec<Pos2> = if (a.y - b.y).abs() < 1.0 { vec![a, b] } else { vec![a, Pos2::new(mid_x, a.y), Pos2::new(mid_x, b.y), b] };
        p.add(Shape::line(pts.clone(), Stroke::new(if lit { 3.0_f32 } else { 1.5 }, if lit { color } else { BORDER })));
        if lit {
            // pulses travelling along the wire
            let len: f32 = pts.windows(2).map(|s| s[0].distance(s[1])).sum();
            for k in 0..3 {
                let mut d = (t * 90.0 + k as f32 * len / 3.0) % len;
                for seg in pts.windows(2) {
                    let l = seg[0].distance(seg[1]);
                    if d <= l {
                        let q = seg[0] + (seg[1] - seg[0]) * (d / l.max(0.001));
                        p.circle_filled(q, 7.0, color.gamma_multiply(0.25));
                        p.circle_filled(q, 3.5, Color32::WHITE);
                        break;
                    }
                    d -= l;
                }
            }
        }
    };
    wire(igpu.right_center(), mux, i_on, TEAL);
    wire(dgpu.right_center(), mux, d_on, ACCENT);
    wire(mux, screen.left_center(), true, if running == GpuMux::Discrete { ACCENT } else { TEAL });
    wire(dgpu.right_center() + Vec2::new(0.0, 14.0), ports.left_center() + Vec2::new(0.0, 14.0), !rtx_off, ACCENT_2);
    // Hybrid: the RTX renders and hands finished frames to the iGPU.
    if running == GpuMux::Hybrid && !asleep {
        let a = dgpu.center_top() + Vec2::new(30.0, 0.0);
        let b = igpu.center_bottom() + Vec2::new(30.0, 0.0);
        p.add(Shape::dashed_line(&[a, b], Stroke::new(2.0_f32, ACCENT.gamma_multiply(0.8)), 5.0, 4.0));
        p.text(Pos2::new(a.x + 8.0, (a.y + b.y) / 2.0), Align2::LEFT_CENTER, "PRIME", bold(11.0), ACCENT);
    }

    p.circle_filled(mux, 22.0, SURFACE_2);
    p.circle_stroke(mux, 22.0, Stroke::new(2.0_f32, if d_on && !i_on { ACCENT } else { TEAL }));
    p.text(mux, Align2::CENTER_CENTER, "MUX", bold(12.0), TEXT);

    let node = |r: Rect, title: &str, sub: &str, lit: bool, color: Color32, badge: Option<(&str, Color32)>| {
        p.rect(r, 12.0, if lit { color.gamma_multiply(0.12) } else { SURFACE }, Stroke::new(if lit { 1.5_f32 } else { 1.0 }, if lit { color } else { BORDER }));
        p.text(r.left_top() + Vec2::new(14.0, 18.0), Align2::LEFT_CENTER, title, bold(13.5), if lit { TEXT } else { MUTED });
        p.text(r.left_top() + Vec2::new(14.0, 39.0), Align2::LEFT_CENTER, sub, FontId::proportional(11.5), MUTED);
        if let Some((b, c)) = badge {
            p.circle_filled(r.right_top() + Vec2::new(-14.0, 39.0), 4.0, c);
            p.text(r.right_top() + Vec2::new(-22.0, 39.0), Align2::RIGHT_CENTER, b, FontId::proportional(11.0), c);
        }
    };
    let trim = |n: &str, max: usize| if n.chars().count() > max { format!("{}…", n.chars().take(max).collect::<String>()) } else { n.to_string() };
    let maxc = ((node_w - 28.0) / 7.6) as usize;
    let iname = g.igpu_name.clone().unwrap_or_else(|| "Integrated GPU".into());
    let dname = g.dgpu_name.clone().unwrap_or_else(|| "NVIDIA GPU".into());
    node(igpu, &trim(&iname, maxc), "integrated", i_on, TEAL, None);
    let dstate = if rtx_off {
        ("off", FAINT)
    } else if asleep {
        ("asleep", TEAL)
    } else {
        ("awake", ACCENT_2)
    };
    let dsub = match (s.live.gpu_temp_c, asleep || rtx_off) {
        (Some(t), false) => format!("discrete · {t:.0} °C"),
        _ => "discrete".to_string(),
    };
    node(dgpu, &trim(&dname, maxc), &dsub, d_on || (!rtx_off && !asleep), ACCENT, Some(dstate));
    let on_rtx = running == GpuMux::Discrete;
    node(screen, "Laptop screen", if on_rtx { "driven by the RTX" } else { "driven by the iGPU" }, true, if on_rtx { ACCENT } else { TEAL }, None);
    let ext: Vec<String> = g.displays.iter().filter(|(c, _)| !c.starts_with("eDP")).map(|(c, _)| pretty_connector(c)).collect();
    let ext_text = if ext.is_empty() { "nothing connected".to_string() } else { ext.join(", ") };
    node(ports, "External ports", &ext_text, !rtx_off && !ext.is_empty(), ACCENT_2, None);
}

/// Wide slide switch; returns the clicked mode.
fn slide_switch(ui: &mut Ui, modes: &[GpuMux], selected: GpuMux) -> Option<GpuMux> {
    let n = modes.len().max(1);
    let w = ui.available_width().min(170.0 * n as f32 + 8.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 52.0), Sense::click());
    let p = ui.painter();
    p.rect_filled(rect, 26.0, SURFACE_2);
    p.rect_stroke(rect, 26.0, Stroke::new(1.0_f32, BORDER));
    let seg = (rect.width() - 8.0) / n as f32;
    let idx = modes.iter().position(|m| *m == selected).unwrap_or(0) as f32;
    let x = ui.ctx().animate_value_with_time(resp.id, idx, 0.25);
    let knob = Rect::from_min_size(Pos2::new(rect.left() + 4.0 + x * seg, rect.top() + 4.0), Vec2::new(seg, rect.height() - 8.0));
    p.rect_filled(knob, 22.0, if selected == GpuMux::Discrete { ACCENT } else { TEAL });
    for (i, m) in modes.iter().enumerate() {
        let c = Pos2::new(rect.left() + 4.0 + seg * (i as f32 + 0.5), rect.center().y);
        let on = *m == selected;
        p.text(c, Align2::CENTER_CENTER, m.label(), if on { bold(14.0) } else { FontId::proportional(14.0) }, if on { Color32::WHITE } else { MUTED });
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if resp.clicked() {
        let pos = resp.interact_pointer_pos()?;
        let i = (((pos.x - rect.left() - 4.0) / seg).floor().max(0.0) as usize).min(n - 1);
        return modes.get(i).copied();
    }
    None
}
