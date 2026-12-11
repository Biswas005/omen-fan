use crate::{theme::*, App, ToastKind};
use egui::{Pos2, RichText, Sense, Stroke, Ui, Vec2};
use omen_core::*;

pub fn show(app: &mut App, s: &Snapshot, ui: &mut Ui) {
    let g = s.live.gpu.clone();
    if !g.available {
        card(ui, "GPU mode", None, |ui| {
            callout(
                ui,
                YELLOW,
                "No hardware MUX switch found",
                "This laptop (or the loaded hp-wmi) doesn't expose the BIOS GPU switch. Hybrid graphics still works through PRIME offload.",
            );
        });
        return;
    }

    if g.reboot_pending {
        let target = g.mode.map(|m| m.label()).unwrap_or("the new mode");
        egui::Frame::none()
            .fill(YELLOW.gamma_multiply(0.10))
            .stroke(Stroke::new(1.0_f32, YELLOW.gamma_multiply(0.5)))
            .rounding(RADIUS)
            .inner_margin(egui::Margin::symmetric(18.0, 14.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Restart to switch").font(bold(15.0)).color(YELLOW));
                        ui.label(RichText::new(format!("The BIOS is set to {target}. It takes effect after a reboot.")).size(13.0));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(primary_button("Restart now")).clicked() {
                            app.confirm_reboot = true;
                        }
                    });
                });
            });
        ui.add_space(14.0);
    }

    card(ui, "GPU mode", Some("Set in the BIOS through HP WMI. Every change needs one restart."), |ui| {
        let cols = 2;
        let modes: Vec<GpuMux> = GpuMux::ALL.into_iter().filter(|m| g.supported.contains(m) || *m == GpuMux::Hybrid || *m == GpuMux::Discrete).collect();
        for chunk in modes.chunks(cols) {
            ui.columns(cols, |c| {
                for (col, mode) in c.iter_mut().zip(chunk) {
                    if mode_card(col, *mode, &g) {
                        if g.mode != Some(*mode) {
                            app.send(Request::SetGpuMux { mode: *mode });
                            app.toast(ToastKind::Ok, format!("{} selected. Restart to switch.", mode.label()));
                        }
                    }
                }
            });
            ui.add_space(4.0);
        }
    });
    ui.add_space(14.0);

    card(ui, "Right now", None, |ui| {
        egui::Grid::new("gpu_now").num_columns(2).spacing([28.0, 10.0]).show(ui, |ui| {
            ui.label(RichText::new("Internal display driven by").color(MUTED));
            ui.label(RichText::new(match g.routing {
                Some(GpuMux::Discrete) => "NVIDIA (direct)",
                Some(GpuMux::Integrated) => "Integrated GPU only",
                Some(_) => "Integrated GPU (NVIDIA on demand)",
                None => "unknown",
            }).font(bold(14.0)));
            ui.end_row();
            if let Some(pw) = &g.dgpu_power {
                ui.label(RichText::new("NVIDIA power state").color(MUTED));
                let (t, c) = match pw.as_str() {
                    "suspended" => ("Sleeping (D3cold)", TEAL),
                    "active" => ("Active", ACCENT_2),
                    other => (other, TEXT),
                };
                ui.label(RichText::new(t).font(bold(14.0)).color(c));
                ui.end_row();
            }
            ui.label(RichText::new("Connected outputs").color(MUTED));
            let list = if g.displays.is_empty() {
                "none detected".to_string()
            } else {
                g.displays.iter().map(|(c, v)| format!("{c} ({v})")).collect::<Vec<_>>().join(", ")
            };
            ui.label(RichText::new(list).font(bold(14.0)));
            ui.end_row();
        });
        if matches!(g.mode, Some(GpuMux::Hybrid) | Some(GpuMux::Advanced)) {
            ui.add_space(10.0);
            divider(ui);
            ui.add_space(8.0);
            ui.label(RichText::new("Run a game on the NVIDIA GPU (Steam launch option)").color(MUTED));
            inset(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(PRIME_LAUNCH_OPTION).monospace().size(12.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(ghost_button("Copy")).clicked() {
                            ui.ctx().copy_text(PRIME_LAUNCH_OPTION.to_string());
                            app.toast(ToastKind::Ok, "Copied the launch option");
                        }
                    });
                });
            });
        }
    });

    if app.confirm_reboot {
        egui::Window::new("Restart now?")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ui.ctx(), |ui| {
                ui.label("Save your work first. The laptop restarts into the new GPU mode.");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.add(primary_button("Restart")).clicked() {
                        app.confirm_reboot = false;
                        if let Err(e) = std::process::Command::new("systemctl").arg("reboot").spawn() {
                            app.toast(ToastKind::Error, format!("Couldn't restart: {e}"));
                        }
                    }
                    if ui.add(ghost_button("Later")).clicked() {
                        app.confirm_reboot = false;
                    }
                });
            });
    }
}

fn mode_card(ui: &mut Ui, mode: GpuMux, g: &GpuInfo) -> bool {
    let supported = g.supported.contains(&mode);
    let is_boot = g.boot_mode == Some(mode) || (g.boot_mode.is_none() && g.mode == Some(mode));
    let is_target = g.mode == Some(mode);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 104.0), Sense::click());
    let p = ui.painter();
    let accent = if is_target { ACCENT } else { BORDER };
    p.rect(
        rect,
        12.0,
        if is_target { ACCENT.gamma_multiply(0.12) } else if resp.hovered() && supported { SURFACE_3 } else { SURFACE_2 },
        Stroke::new(if is_target { 1.5_f32 } else { 1.0_f32 }, accent),
    );
    let fg = if supported { TEXT } else { FAINT };
    let left = rect.left() + 16.0;
    let icon = match mode {
        GpuMux::Hybrid => "🔀",
        GpuMux::Discrete => "🎮",
        GpuMux::Advanced => "✨",
        GpuMux::Integrated => "🔋",
    };
    p.text(Pos2::new(left, rect.top() + 24.0), egui::Align2::LEFT_CENTER, icon, egui::FontId::proportional(17.0), fg);
    p.text(Pos2::new(left + 28.0, rect.top() + 24.0), egui::Align2::LEFT_CENTER, mode.label(), bold(15.5), fg);
    let desc = if supported { mode.description() } else { "Not offered by this laptop's BIOS." };
    let galley = ui.painter().layout(desc.to_string(), egui::FontId::proportional(12.5), if supported { MUTED } else { FAINT }, rect.width() - 32.0);
    p.galley(Pos2::new(left, rect.top() + 44.0), galley, MUTED);
    let badge = if is_boot && is_target {
        Some(("Current", GREEN))
    } else if is_target {
        Some(("After restart", YELLOW))
    } else if is_boot {
        Some(("Running now", BLUE))
    } else {
        None
    };
    if let Some((t, c)) = badge {
        let w = 18.0 + t.len() as f32 * 6.8;
        let r = egui::Rect::from_min_size(Pos2::new(rect.right() - w - 12.0, rect.top() + 12.0), Vec2::new(w, 22.0));
        p.rect_filled(r, 11.0, c.gamma_multiply(0.18));
        p.text(r.center(), egui::Align2::CENTER_CENTER, t, bold(11.5), c);
    }
    supported && resp.on_hover_cursor(if supported { egui::CursorIcon::PointingHand } else { egui::CursorIcon::NotAllowed }).clicked()
}
