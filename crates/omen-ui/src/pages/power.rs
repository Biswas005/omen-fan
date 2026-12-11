use super::{choice_index, platform_choices};
use crate::{theme::*, App};
use egui::{RichText, Ui};
use omen_core::*;

pub fn show(app: &mut App, s: &Snapshot, ui: &mut Ui) {
    let choices = platform_choices(s);
    let labels: Vec<&str> = choices.iter().map(|(_, l)| *l).collect();

    card(
        ui,
        "Power profiles",
        Some("Firmware power mode for each profile. Eco uses HP's 0x100 mode; cTGP and Dynamic Boost follow the mode."),
        |ui| {
            if choices.is_empty() {
                callout(ui, YELLOW, "No platform profiles found", "The hp-wmi driver didn't register any. Run omen-cli doctor.");
                return;
            }
            for p in s.state.profiles.clone() {
                inset(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.set_width(170.0);
                            ui.label(RichText::new(&p.name).font(bold(15.0)));
                            if s.state.active_profile == p.name {
                                ui.add_space(-6.0);
                                ui.label(RichText::new("active").size(12.0).color(GREEN));
                            }
                        });
                        let sel = choice_index(&choices, p.platform_mode.as_deref());
                        if let Some(i) = segmented(ui, &format!("pm_{}", p.name), &labels, sel) {
                            app.send(Request::SetPlatformMode { profile: p.name.clone(), mode: Some(choices[i].0.clone()) });
                        }
                    });
                });
                ui.add_space(2.0);
            }
        },
    );
    ui.add_space(14.0);

    let bb = s.state.battery_behavior.clone();
    card(ui, "On battery", Some("What happens when you unplug"), |ui| {
        let mut enabled = bb.enabled;
        row(ui, "Switch to the Quiet profile", Some("And use the power mode below while unplugged"), |ui| {
            if switch(ui, &mut enabled).changed() {
                app.send(Request::SetBatteryBehavior { enabled, battery_mode: bb.battery_mode.clone(), restore_ac_profile: bb.restore_ac_profile });
            }
        });
        let mut restore = bb.restore_ac_profile;
        row(ui, "Restore the previous profile on AC", None, |ui| {
            if switch(ui, &mut restore).changed() {
                app.send(Request::SetBatteryBehavior { enabled: bb.enabled, battery_mode: bb.battery_mode.clone(), restore_ac_profile: restore });
            }
        });
        if bb.enabled && !choices.is_empty() {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Power mode on battery").color(MUTED));
                if let Some(i) = segmented(ui, "battery_mode", &labels, choice_index(&choices, bb.battery_mode.as_deref())) {
                    app.send(Request::SetBatteryBehavior {
                        enabled: bb.enabled,
                        battery_mode: Some(choices[i].0.clone()),
                        restore_ac_profile: bb.restore_ac_profile,
                    });
                }
            });
        }
    });
    ui.add_space(14.0);

    let caps = &s.state.capabilities;
    let set = &s.state.system_settings;
    if caps.supports_charge_limit || s.live.battery_pct.is_some() {
        card(ui, "Battery", None, |ui| {
            ui.horizontal(|ui| {
                if let Some(b) = s.live.battery_pct {
                    stat(ui, "Charge", &format!("{b:.0}%"), TEXT);
                    ui.add_space(30.0);
                }
                if let Some(h) = s.live.battery_health_pct {
                    stat(ui, "Health", &format!("{h:.0}%"), if h < 75.0 { YELLOW } else { GREEN });
                    ui.add_space(30.0);
                }
                if let Some(st) = &s.live.battery_status {
                    stat(ui, "State", st, TEXT);
                }
            });
            if caps.supports_charge_limit {
                ui.add_space(6.0);
                divider(ui);
                ui.add_space(6.0);
                let hint = match caps.charge_limit_backend {
                    Some(ChargeLimitBackend::HpWmi) => format!(
                        "Charging pauses at the limit and resumes {CHARGE_LIMIT_HYSTERESIS_PCT}% below it, while Linux is running."
                    ),
                    _ => "Enforced by the battery firmware, also when the laptop is off.".into(),
                };
                let mut pct = set.charge_limit_pct.unwrap_or(100) as f32;
                row(ui, "Charge limit", Some(&hint), |ui| {
                    let r = ui.add(egui::Slider::new(&mut pct, 50.0..=100.0).step_by(5.0).custom_formatter(|v, _| {
                        if v >= 100.0 { "Off".into() } else { format!("{v:.0}%") }
                    }));
                    if r.drag_stopped() || (r.changed() && !r.dragged()) {
                        app.send(Request::SetChargeLimit { pct: pct.round() as u8 });
                    }
                });
                if let Some(m) = s.live.battery_charge_mode.as_deref() {
                    let (t, c) = match m {
                        "inhibit" | "hold" => ("Charging paused at the limit", TEAL),
                        _ => ("Charging normally", MUTED),
                    };
                    ui.label(RichText::new(t).size(12.5).color(c));
                }
            }
        });
        ui.add_space(14.0);
    }

    let any = caps.supports_cpu_boost || caps.supports_screen_brightness || caps.supports_airplane_mode || caps.supports_kbd_backlight || caps.gpu_power_range_w.is_some();
    if any {
        card(ui, "System", Some("Only controls this laptop supports are shown"), |ui| {
            if caps.supports_cpu_boost {
                let mut on = set.cpu_boost_enabled.unwrap_or(true);
                row(ui, "CPU boost", Some("Off = cooler and quieter, less peak speed"), |ui| {
                    if switch(ui, &mut on).changed() {
                        app.send(Request::SetCpuBoost { enabled: on });
                    }
                });
            }
            if let Some((min, max)) = caps.gpu_power_range_w {
                let mut w = set.gpu_power_limit_w.unwrap_or(max) as f32;
                row(ui, "GPU power limit", Some("nvidia-smi power cap"), |ui| {
                    let r = ui.add(egui::Slider::new(&mut w, min as f32..=max as f32).suffix(" W"));
                    if r.drag_stopped() || (r.changed() && !r.dragged()) {
                        app.send(Request::SetGpuPowerLimit { watts: w.round() as u32 });
                    }
                });
            }
            if caps.supports_kbd_backlight {
                let mut v = set.kbd_backlight_pct.unwrap_or(50) as f32;
                row(ui, "Keyboard backlight", None, |ui| {
                    if ui.add(egui::Slider::new(&mut v, 0.0..=100.0).suffix(" %")).changed() {
                        app.send(Request::SetKeyboardBacklight { pct: v.round() as u8 });
                    }
                });
            }
            if caps.supports_screen_brightness {
                let mut v = set.screen_brightness_pct.unwrap_or(70) as f32;
                row(ui, "Screen brightness", None, |ui| {
                    if ui.add(egui::Slider::new(&mut v, 1.0..=100.0).suffix(" %")).changed() {
                        app.send(Request::SetScreenBrightness { pct: v.round() as u8 });
                    }
                });
            }
            if caps.supports_airplane_mode {
                let mut on = set.airplane_mode.unwrap_or(false);
                row(ui, "Airplane mode", Some("Wi-Fi and Bluetooth off"), |ui| {
                    if switch(ui, &mut on).changed() {
                        app.send(Request::SetAirplaneMode { enabled: on });
                    }
                });
            }
        });
    }
}
