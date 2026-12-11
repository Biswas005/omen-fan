use crate::{theme::*, App};
use egui::{RichText, Ui};
use omen_core::*;

pub fn show(app: &mut App, s: &Snapshot, ui: &mut Ui) {
    let caps = &s.state.capabilities;
    card(ui, "", None, |ui| {
        ui.horizontal(|ui| {
            crate::logo(ui, 56.0);
            ui.add_space(6.0);
            ui.vertical(|ui| {
                ui.label(RichText::new(&caps.board_name).font(bold(20.0)));
                ui.add_space(-6.0);
                ui.label(
                    RichText::new(format!(
                        "Board {} · {} CPU cores · omen-fan {}",
                        caps.board_id.as_deref().unwrap_or("?"),
                        caps.cpu_cores,
                        env!("CARGO_PKG_VERSION")
                    ))
                    .color(MUTED),
                );
            });
        });
    });
    ui.add_space(14.0);

    card(ui, "Hardware support", Some("Controls only appear for what was detected"), |ui| {
        let items: Vec<(String, bool)> = vec![
            ("Fan control (hp-wmi)".into(), caps.pwm_path.is_some()),
            ("Max fan".into(), caps.supports_max_fan),
            ("Power profiles".into(), !caps.platform_modes.is_empty()),
            ("GPU MUX switch".into(), s.live.gpu.available),
            (format!("Keyboard RGB ({} zones)", caps.kbd_zones.len()), !caps.kbd_zones.is_empty()),
            ("Lightbar".into(), caps.lightbar_zones > 0),
            ("Windows-key lock".into(), caps.supports_win_lock),
            ("Battery charge limit".into(), caps.supports_charge_limit),
            ("Ryzen tuning (ryzenadj)".into(), s.live.ryzen.available),
            ("CPU package power".into(), caps.supports_cpu_power),
            ("NVIDIA telemetry".into(), caps.supports_gpu),
            ("CPU boost toggle".into(), caps.supports_cpu_boost),
        ];
        ui.columns(2, |cols| {
            for (i, (label, ok)) in items.iter().enumerate() {
                let ui = &mut cols[i % 2];
                ui.horizontal(|ui| {
                    status_dot(ui, if *ok { GREEN } else { FAINT });
                    ui.label(RichText::new(label).color(if *ok { TEXT } else { FAINT }));
                });
            }
        });
    });
    ui.add_space(14.0);

    card(ui, "App", None, |ui| {
        let mut z = app.zoom;
        row(ui, "Interface scale", None, |ui| {
            if ui.add(egui::Slider::new(&mut z, 0.75..=2.0).step_by(0.05).custom_formatter(|v, _| format!("{:.0}%", v * 100.0))).changed() {
                app.set_zoom(ui.ctx(), z);
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.hyperlink_to(RichText::new("GitHub").color(BLUE), "https://github.com/Biswas005/omen-fan");
            ui.label(RichText::new("·").color(FAINT));
            ui.hyperlink_to(RichText::new("Report a bug").color(BLUE), "https://github.com/Biswas005/omen-fan/issues");
            ui.label(RichText::new("·").color(FAINT));
            ui.hyperlink_to(RichText::new("☕ Support the project").color(BLUE), "https://github.com/Biswas005/omen-fan#support");
        });
        ui.label(
            RichText::new("Credits: alou-S (original omen-fan), Linux hp-wmi authors, TUXOV, Yunus Emre YILMAZ (OMEN Space driver base), FlyGoat (RyzenAdj).")
                .size(12.0)
                .color(MUTED),
        );
    });
}
