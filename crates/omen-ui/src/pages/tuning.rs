use crate::{theme::*, App};
use egui::{RichText, Ui};
use omen_core::*;

pub fn show(app: &mut App, s: &Snapshot, ui: &mut Ui) {
    let st = s.live.ryzen.clone();
    if !st.available {
        card(ui, "CPU tuning", None, |ui| {
            callout(
                ui,
                YELLOW,
                "Not available",
                &format!(
                    "{}. Curve Optimizer and power limits need an AMD Ryzen mobile CPU and ryzenadj.",
                    capitalize(st.unavailable_reason.as_deref().unwrap_or("unknown reason"))
                ),
            );
        });
        return;
    }

    if st.held_after_crash {
        card(ui, "", None, |ui| {
            callout(
                ui,
                RED,
                "Tuning on hold",
                "The last session ended in a freeze or hard reset while tuning was active, so it wasn't applied at boot. If your Curve Optimizer values caused it, make them less negative first.",
            );
            ui.add_space(6.0);
            if ui.add(primary_button("Re-enable tuning")).clicked() {
                app.send(Request::ResumeRyzenTuning);
            }
        });
        ui.add_space(14.0);
    }

    if !st.results.is_empty() {
        card(ui, "Last applied", None, |ui| {
            ui.horizontal_wrapped(|ui| {
                for r in &st.results {
                    result_pill(ui, r);
                }
            });
            if st.co_supported == Some(false) {
                ui.add_space(6.0);
                callout(
                    ui,
                    YELLOW,
                    "The CPU firmware refused the Curve Optimizer",
                    "ryzenadj reached the SMU, but it rejected the offset. HP locks Curve Optimizer on some BIOS versions. Power limits still work. Nothing was changed for the voltage curve.",
                );
            }
        });
        ui.add_space(14.0);
    }

    autotune_card(app, s, ui);
    ui.add_space(14.0);

    let cores = s.state.capabilities.cpu_cores as usize;
    let saved = s.state.system_settings.ryzen.clone();
    let Some(d) = &mut app.tuning else { return };
    let mut edited = false;

    card(ui, "Curve Optimizer", Some("Negative offsets lower the voltage at every clock. Too negative freezes the laptop, usually at idle or light load."), |ui| {
        let modes = [CoMode::Off, CoMode::AllCore, CoMode::PerCore];
        if let Some(i) = segmented(ui, "co_mode", &["Off", "All cores", "Per core"], modes.iter().position(|m| *m == d.tuning.co_mode)) {
            let mode = modes[i];
            if mode == CoMode::PerCore && d.tuning.co_per_core.iter().all(|v| *v == 0) {
                d.tuning.co_per_core = vec![d.tuning.co_all; cores];
            }
            d.tuning.co_mode = mode;
            edited = true;
        }
        ui.add_space(6.0);
        match d.tuning.co_mode {
            CoMode::Off => {
                ui.label(RichText::new("Stock voltage curve.").color(MUTED));
            }
            CoMode::AllCore => {
                row(ui, "All cores", Some("Your weakest core sets the limit"), |ui| {
                    edited |= ui.add(egui::Slider::new(&mut d.tuning.co_all, CO_MIN..=CO_MAX)).changed();
                });
            }
            CoMode::PerCore => {
                d.tuning.co_per_core.resize(cores, 0);
                egui::Grid::new("co_cores").num_columns(4).spacing([18.0, 8.0]).show(ui, |ui| {
                    for (i, v) in d.tuning.co_per_core.iter_mut().enumerate() {
                        ui.label(RichText::new(format!("Core {i}")).color(MUTED));
                        edited |= ui.add(egui::Slider::new(v, CO_MIN..=CO_MAX)).changed();
                        if i % 2 == 1 {
                            ui.end_row();
                        }
                    }
                });
                ui.label(RichText::new("Find each core's limit with tools/co-test.sh, then keep 2–3 steps of margin.").size(12.5).color(MUTED));
            }
        }
    });
    ui.add_space(14.0);

    card(ui, "Power limits", Some("Off = keep what the firmware and power profile set. On = re-applied after every profile change and resume."), |ui| {
        for (label, hint, value, range, default, unit) in [
            ("STAPM", "Sustained power", &mut d.tuning.stapm_w, 10..=80u32, 45u32, "W"),
            ("PPT fast", "Short boost power", &mut d.tuning.fast_w, 10..=100u32, 60u32, "W"),
            ("PPT slow", "Medium-term power", &mut d.tuning.slow_w, 10..=90u32, 54u32, "W"),
            ("Temperature limit", "Tctl target", &mut d.tuning.tctl_c, 60..=100u32, 95u32, "°C"),
        ] {
            row(ui, label, Some(hint), |ui| {
                let mut on = value.is_some();
                if let Some(v) = value.as_mut() {
                    edited |= ui.add(egui::Slider::new(v, range).suffix(format!(" {unit}"))).changed();
                } else {
                    ui.label(RichText::new("firmware").color(FAINT));
                }
                if switch(ui, &mut on).changed() {
                    *value = on.then_some(default);
                    edited = true;
                }
            });
        }
    });
    ui.add_space(14.0);

    if edited {
        d.dirty = true;
    }
    let dirty = d.dirty;
    let tuning = d.tuning.clone();
    ui.horizontal(|ui| {
        if ui.add_enabled(dirty && !st.held_after_crash, primary_button("Apply")).clicked() {
            app.send(Request::SetRyzenTuning { tuning });
            if let Some(d) = &mut app.tuning {
                d.dirty = false;
            }
        }
        if ui.add_enabled(dirty, ghost_button("Discard")).clicked() {
            if let Some(d) = &mut app.tuning {
                d.tuning = saved.clone();
                d.dirty = false;
            }
        }
        if dirty {
            ui.label(RichText::new("Unsaved changes").color(YELLOW));
        } else if st.applied {
            status_dot(ui, GREEN);
            ui.label(RichText::new("Applied").color(GREEN));
        }
    });
    ui.add_space(6.0);
    ui.label(
        RichText::new("Crash-safe: if the laptop freezes with these settings, the next boot starts without them.")
            .size(12.5)
            .color(MUTED),
    );
}

fn result_pill(ui: &mut Ui, r: &TuneResult) {
    let c = if r.ok { GREEN } else { RED };
    egui::Frame::none()
        .fill(c.gamma_multiply(0.10))
        .stroke(egui::Stroke::new(1.0_f32, c.gamma_multiply(0.4)))
        .rounding(10.0)
        .inner_margin(egui::Margin::symmetric(12.0, 8.0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(if r.ok { "✔" } else { "✖" }).color(c));
                ui.vertical(|ui| {
                    ui.label(RichText::new(&r.item).font(bold(13.0)));
                    ui.add_space(-8.0);
                    ui.label(RichText::new(&r.detail).size(12.0).color(if r.ok { MUTED } else { c }));
                });
            });
        });
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

fn autotune_card(app: &mut App, s: &Snapshot, ui: &mut Ui) {
    let at = s.live.autotune.clone();
    let refused = s.live.ryzen.co_supported == Some(false);
    card(
        ui,
        "Auto-tune",
        Some("Finds your most negative stable all-core value by stress-testing every core, one value at a time."),
        |ui| {
            if at.running {
                let testing = at.testing.map(|v| v.to_string()).unwrap_or_else(|| "next value".into());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("Testing {testing}")).font(bold(18.0)).color(ACCENT_2));
                    if at.testing.is_some() && at.cores > 0 {
                        chip(ui, &format!("core {} of {}", at.core + 1, at.cores), BLUE);
                    }
                    if let Some(b) = at.best_pass {
                        chip(ui, &format!("stable so far: {b}"), GREEN);
                    }
                    if let Some(f) = at.first_fail {
                        chip(ui, &format!("unstable at {f}"), RED);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(ghost_button("Stop")).clicked() {
                            app.send(Request::StopAutotune);
                        }
                    });
                });
                ui.add_space(4.0);
                progress_bar(ui, at.step_progress);
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Keep the laptop plugged in and leave it alone. If it freezes, just restart it: the test value is marked unstable and the auto-tune carries on.")
                        .size(12.5)
                        .color(MUTED),
                );
            } else if at.finished && at.recommended.is_some() {
                let rec = at.recommended.unwrap_or(0);
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(format!("Recommended: {rec}")).font(bold(22.0)).color(GREEN));
                        ui.add_space(-6.0);
                        ui.label(
                            RichText::new(format!(
                                "Stable down to {} on every core, plus {AUTOTUNE_MARGIN} steps of margin.",
                                at.best_pass.unwrap_or(rec)
                            ))
                            .color(MUTED),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(primary_button(&format!("Apply {rec}"))).clicked() {
                            app.send(Request::ApplyAutotune);
                        }
                        if ui.add(ghost_button("Run again")).clicked() {
                            app.send(Request::StartAutotune { secs_per_core: at.secs_per_core.max(60) });
                        }
                    });
                });
            } else {
                if at.finished {
                    callout(ui, YELLOW, "Last run found no usable value", at.log.last().map(|l| l.as_str()).unwrap_or(""));
                    ui.add_space(6.0);
                }
                if refused {
                    ui.label(RichText::new("Unavailable: the CPU firmware refuses Curve Optimizer writes.").color(MUTED));
                    return;
                }
                ui.label(RichText::new("How long to stress each core per value:").color(MUTED));
                ui.horizontal_wrapped(|ui| {
                    let cores = s.state.capabilities.cpu_cores.max(1) as u32;
                    for (name, secs) in AUTOTUNE_PRESETS {
                        // up to ~8 values are tested
                        let total_min = (secs * cores * 8).div_ceil(60);
                        let label = format!("{name} · up to ~{} min", total_min);
                        if ui.add(ghost_button(&label)).on_hover_text(format!("{secs} s per core per value")).clicked() {
                            app.send(Request::StartAutotune { secs_per_core: secs });
                        }
                    }
                });
            }
            if !at.log.is_empty() {
                ui.add_space(6.0);
                egui::CollapsingHeader::new(RichText::new("Log").color(MUTED)).id_salt("autotune_log").show(ui, |ui| {
                    for line in at.log.iter().rev().take(12) {
                        ui.label(RichText::new(line).monospace().size(11.5).color(MUTED));
                    }
                });
            }
        },
    );
}

fn progress_bar(ui: &mut Ui, frac: f32) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 10.0), egui::Sense::hover());
    ui.painter().rect_filled(r, 5.0, SURFACE_3);
    let mut done = r;
    done.set_width(r.width() * frac.clamp(0.0, 1.0));
    ui.painter().rect_filled(done, 5.0, ACCENT);
}
