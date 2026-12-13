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
                        "Board {} · {} CPU cores · OMEN Control {}",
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
        row(ui, "Interface scale", Some("On top of your desktop scaling · Ctrl + / Ctrl − / Ctrl 0"), |ui| {
            if ui.add(ghost_button("Reset")).clicked() {
                app.set_zoom(ui.ctx(), 1.0);
            }
            // Listed backwards: row() lays its controls out right-to-left.
            let presets = [("150%", 1.5_f32), ("125%", 1.25), ("110%", 1.1), ("100%", 1.0), ("90%", 0.9)];
            let labels: Vec<&str> = presets.iter().map(|p| p.0).collect();
            let sel = presets.iter().position(|p| (p.1 - app.zoom).abs() < 0.01);
            if let Some(i) = segmented(ui, "zoom", &labels, sel) {
                app.set_zoom(ui.ctx(), presets[i].1);
            }
        });
        let mut tray = tray_enabled();
        row(ui, "Tray icon", Some("Profiles, max fan and keyboard from the panel; starts with your session"), |ui| {
            if switch(ui, &mut tray).changed() {
                match set_tray(tray) {
                    Ok(()) => app.toast(crate::ToastKind::Ok, if tray { "Tray icon on" } else { "Tray icon off" }),
                    Err(e) => app.toast(crate::ToastKind::Error, format!("Tray: {e}")),
                }
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.hyperlink_to(RichText::new("GitHub").color(BLUE), "https://github.com/Biswas005/omen-control");
            ui.label(RichText::new("·").color(FAINT));
            ui.hyperlink_to(RichText::new("Report a bug").color(BLUE), "https://github.com/Biswas005/omen-control/issues");
            ui.label(RichText::new("·").color(FAINT));
            ui.hyperlink_to(RichText::new("☕ Support the project").color(BLUE), "https://github.com/Biswas005/omen-control#support");
        });
        ui.label(
            RichText::new("Credits: alou-S (original omen-fan), Linux hp-wmi authors, TUXOV, Yunus Emre YILMAZ (OMEN Space driver base), FlyGoat (RyzenAdj).")
                .size(12.0)
                .color(MUTED),
        );
    });
}

fn autostart_file() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))?;
    Some(base.join("autostart/omen-tray.desktop"))
}

fn tray_enabled() -> bool {
    autostart_file().is_some_and(|p| p.exists())
}

/// Start/stop the tray now and at every login.
fn set_tray(on: bool) -> std::io::Result<()> {
    let path = autostart_file().ok_or_else(|| std::io::Error::other("no HOME"))?;
    if on {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(
            &path,
            "[Desktop Entry]\nType=Application\nName=OMEN Control tray\nExec=omen-tray\nIcon=omen-control\n\
             X-GNOME-Autostart-enabled=true\nNoDisplay=true\n",
        )?;
        std::process::Command::new("omen-tray").spawn().map(|_| ())
    } else {
        let _ = std::fs::remove_file(&path);
        let _ = std::process::Command::new("pkill").args(["-x", "omen-tray"]).status();
        Ok(())
    }
}
