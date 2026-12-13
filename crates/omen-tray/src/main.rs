//! omen-tray: system tray icon for OMEN Control (StatusNotifierItem, works on
//! KDE Plasma, and on GNOME with the AppIndicator extension).
//!
//! Left click opens OMEN Control; the menu switches profiles, toggles max
//! fan, changes the keyboard effect and shows temperatures and GPU mode.

use anyhow::{Context, Result};
use ksni::{
    blocking::TrayMethods,
    menu::{CheckmarkItem, RadioGroup, RadioItem, StandardItem, SubMenu},
    Icon, MenuItem, ToolTip, Tray,
};
use omen_core::*;
use resvg::{tiny_skia, usvg};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    process::Command,
    sync::mpsc,
    thread,
    time::Duration,
};

fn send(req: &Request) -> Result<Response> {
    let mut stream = UnixStream::connect(SOCKET_PATH).context("connect to omen-daemon")?;
    stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
    stream.write_all(serde_json::to_string(req)?.as_bytes())?;
    stream.write_all(b"\n")?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    Ok(serde_json::from_str(&line)?)
}

fn snapshot() -> Option<Snapshot> {
    match send(&Request::GetSnapshot) {
        Ok(Response::Snapshot(s)) => Some(s),
        _ => None,
    }
}

fn open_ui() {
    let _ = Command::new("omen-ui").spawn();
}

/// ARGB32 (network order) icons rendered from the app's SVG.
fn icons() -> Vec<Icon> {
    let svg = include_bytes!("../../omen-ui/assets/omen.svg");
    let Ok(tree) = usvg::Tree::from_data(svg, &usvg::Options::default()) else { return vec![] };
    [22u32, 32, 48, 64]
        .into_iter()
        .filter_map(|size| {
            let mut pixmap = tiny_skia::Pixmap::new(size, size)?;
            let s = tree.size();
            let scale = size as f32 / s.width().max(s.height());
            resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
            let mut data = Vec::with_capacity((size * size * 4) as usize);
            for px in pixmap.pixels() {
                let c = px.demultiply();
                data.extend_from_slice(&[c.alpha(), c.red(), c.green(), c.blue()]);
            }
            Some(Icon { width: size as i32, height: size as i32, data })
        })
        .collect()
}

struct OmenTray {
    snap: Option<Snapshot>,
    icons: Vec<Icon>,
    /// Requests go to a worker thread so menu clicks never block.
    tx: mpsc::Sender<Request>,
}

impl Tray for OmenTray {
    fn id(&self) -> String {
        "omen-control".into()
    }

    fn title(&self) -> String {
        "OMEN Control".into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        self.icons.clone()
    }

    fn tool_tip(&self) -> ToolTip {
        let description = match &self.snap {
            None => "omen-daemon is not running".to_string(),
            Some(s) => {
                let l = &s.live;
                let mut parts = vec![format!("CPU {:.0} °C", l.cpu_temp_c)];
                if let Some(g) = l.gpu_temp_c {
                    parts.push(format!("GPU {g:.0} °C"));
                }
                parts.push(format!("Fan {} RPM", l.rpm));
                format!("{} · {}", s.state.active_profile, parts.join(" · "))
            }
        };
        ToolTip { title: "OMEN Control".into(), description, ..Default::default() }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        open_ui();
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut items: Vec<MenuItem<Self>> = Vec::new();
        let Some(s) = &self.snap else {
            items.push(StandardItem { label: "omen-daemon is not running".into(), enabled: false, ..Default::default() }.into());
            items.push(MenuItem::Separator);
            items.push(open_item());
            items.push(quit_item());
            return items;
        };
        let l = &s.live;
        let mut status = format!("CPU {:.0} °C · Fan {} RPM", l.cpu_temp_c, l.rpm);
        if let Some(g) = l.gpu_temp_c {
            status = format!("CPU {:.0} °C · GPU {g:.0} °C · Fan {} RPM", l.cpu_temp_c, l.rpm);
        }
        items.push(StandardItem { label: status, enabled: false, ..Default::default() }.into());
        items.push(MenuItem::Separator);

        // Profiles
        let names: Vec<String> = s.state.profiles.iter().map(|p| p.name.clone()).collect();
        let selected = names.iter().position(|n| *n == s.state.active_profile).unwrap_or(0);
        let options = s
            .state
            .profiles
            .iter()
            .map(|p| {
                let mode = platform_label(p.platform_mode.as_deref().unwrap_or("balanced"));
                let label = if mode == p.name { p.name.clone() } else { format!("{} · {mode}", p.name) };
                RadioItem { label, ..Default::default() }
            })
            .collect();
        let profile_names = names.clone();
        items.push(
            RadioGroup {
                selected,
                select: Box::new(move |t: &mut Self, i| {
                    if let Some(name) = profile_names.get(i) {
                        let _ = t.tx.send(Request::SetActiveProfile { name: name.clone() });
                    }
                }),
                options,
            }
            .into(),
        );
        items.push(MenuItem::Separator);

        let active = s.state.active().clone();
        let max_on = active.max_fan || active.fan_mode == FanMode::Max;
        let pname = active.name.clone();
        items.push(
            CheckmarkItem {
                label: "Max fan".into(),
                checked: max_on,
                activate: Box::new(move |t: &mut Self| {
                    let _ = t.tx.send(Request::SetMaxFan { profile: pname.clone(), enabled: !max_on });
                }),
                ..Default::default()
            }
            .into(),
        );

        if let Some(kb) = s.state.system_settings.keyboard.clone() {
            let effects = LightingEffect::ALL;
            let sel = effects.iter().position(|e| *e == kb.effect).unwrap_or(0);
            let kb_effects = kb.clone();
            let kb_off = kb.clone();
            items.push(
                SubMenu {
                    label: "Keyboard".into(),
                    submenu: vec![
                        RadioGroup {
                            selected: sel,
                            select: Box::new(move |t: &mut Self, i| {
                                let mut l = kb_effects.clone();
                                l.effect = LightingEffect::ALL[i];
                                if l.brightness_pct == 0 {
                                    l.brightness_pct = 100;
                                }
                                let _ = t.tx.send(Request::SetKeyboardLighting { lighting: l });
                            }),
                            options: effects.iter().map(|e| RadioItem { label: e.label().into(), ..Default::default() }).collect(),
                        }
                        .into(),
                        MenuItem::Separator,
                        CheckmarkItem {
                            label: "Lights on".into(),
                            checked: kb.brightness_pct > 0,
                            activate: Box::new(move |t: &mut Self| {
                                let mut l = kb_off.clone();
                                l.brightness_pct = if l.brightness_pct > 0 { 0 } else { 100 };
                                let _ = t.tx.send(Request::SetKeyboardLighting { lighting: l });
                            }),
                            ..Default::default()
                        }
                        .into(),
                    ],
                    ..Default::default()
                }
                .into(),
            );
        }
        if s.state.capabilities.supports_win_lock {
            let locked = l.win_lock.unwrap_or(false);
            items.push(
                CheckmarkItem {
                    label: "Lock Windows key".into(),
                    checked: locked,
                    activate: Box::new(move |t: &mut Self| {
                        let _ = t.tx.send(Request::SetWinLock { enabled: !locked });
                    }),
                    ..Default::default()
                }
                .into(),
            );
        }
        if let Some(m) = l.gpu.mode {
            let label = if l.gpu.reboot_pending {
                format!("GPU: {} after restart", m.label())
            } else {
                format!("GPU: {}", m.label())
            };
            items.push(StandardItem { label, enabled: false, ..Default::default() }.into());
        }
        if l.autotune.running {
            let v = l.autotune.testing.map(|v| v.to_string()).unwrap_or_else(|| "…".into());
            items.push(StandardItem { label: format!("Auto-tune: testing {v}"), enabled: false, ..Default::default() }.into());
        }
        items.push(MenuItem::Separator);
        items.push(open_item());
        items.push(quit_item());
        items
    }
}

fn open_item() -> MenuItem<OmenTray> {
    StandardItem { label: "Open OMEN Control".into(), icon_name: "omen-control".into(), activate: Box::new(|_| open_ui()), ..Default::default() }.into()
}

fn quit_item() -> MenuItem<OmenTray> {
    StandardItem { label: "Hide tray icon".into(), icon_name: "application-exit".into(), activate: Box::new(|_| std::process::exit(0)), ..Default::default() }.into()
}

/// One tray per session: exit if another omen-tray already runs.
fn already_running() -> bool {
    let me = std::process::id();
    let uid = std::fs::read_to_string("/proc/self/loginuid").unwrap_or_default();
    std::fs::read_dir("/proc")
        .map(|d| {
            d.flatten().any(|e| {
                let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else { return false };
                pid != me
                    && std::fs::read_to_string(e.path().join("comm")).is_ok_and(|c| c.trim() == "omen-tray")
                    && std::fs::read_to_string(e.path().join("loginuid")).unwrap_or_default() == uid
            })
        })
        .unwrap_or(false)
}

fn main() -> Result<()> {
    if already_running() {
        return Ok(());
    }
    let (tx, rx) = mpsc::channel::<Request>();
    let tray = OmenTray { snap: snapshot(), icons: icons(), tx };
    // Start even if the panel isn't up yet (autostart races the desktop).
    let handle = tray.assume_sni_available(true).spawn().context("start the tray icon")?;

    // Requests from menu clicks; refresh right after each one.
    let h2 = handle.clone();
    thread::spawn(move || {
        for req in rx {
            let _ = send(&req);
            let s = snapshot();
            h2.update(|t| t.snap = s);
        }
    });

    loop {
        thread::sleep(Duration::from_secs(3));
        let s = snapshot();
        if handle.update(|t| t.snap = s).is_none() {
            break; // tray service stopped
        }
    }
    Ok(())
}
