//! OMEN Control: desktop UI for omen-daemon.

mod pages;
mod theme;

use anyhow::{Context, Result};
use eframe::egui;
use egui::{viewport::IconData, Color32, RichText, Vec2};
use omen_core::*;
use resvg::{tiny_skia, usvg};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use theme::*;

const ZOOM_KEY: &str = "omen_ui_zoom";
const POLL_INTERVAL: Duration = Duration::from_millis(500);
const COMPACT_BELOW: f32 = 900.0;
const MAX_CONTENT_WIDTH: f32 = 1180.0;

/// From the IO thread to the UI.
enum UiMsg {
    Snapshot(Snapshot),
    /// The daemon answered with an error (bad value, hardware refused…).
    Rejected(String),
    /// The daemon can't be reached.
    Offline(String),
}

/// Owns the socket so painting never blocks: polls on a timer and sends
/// user requests as they come.
fn spawn_worker(ctx: egui::Context, cmd_rx: mpsc::Receiver<Request>, msg_tx: mpsc::Sender<UiMsg>) {
    thread::spawn(move || {
        let mut last_poll = Instant::now() - POLL_INTERVAL;
        loop {
            let timeout = POLL_INTERVAL.saturating_sub(last_poll.elapsed());
            let (req, user) = match cmd_rx.recv_timeout(timeout) {
                Ok(req) => (req, true),
                Err(mpsc::RecvTimeoutError::Timeout) => (Request::GetSnapshot, false),
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            };
            last_poll = Instant::now();
            let msg = match send(req) {
                Ok(Response::Snapshot(s)) => UiMsg::Snapshot(s),
                Ok(Response::Error { message }) if user => UiMsg::Rejected(message),
                Ok(Response::Error { message }) => UiMsg::Offline(message),
                Err(err) => UiMsg::Offline(format!("{err:#}")),
            };
            if msg_tx.send(msg).is_err() {
                return;
            }
            ctx.request_repaint();
        }
    });
}

fn send(req: Request) -> Result<Response> {
    let mut stream = match UnixStream::connect(SOCKET_PATH) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => anyhow::bail!(SOCKET_PERMISSION_HINT),
        Err(e) => return Err(e).context("can't reach omen-daemon (is omen-daemon.service running?)"),
    };
    stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
    stream.write_all(serde_json::to_string(&req)?.as_bytes())?;
    stream.write_all(b"\n")?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    Ok(serde_json::from_str(&line)?)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Dashboard,
    Fans,
    Power,
    Lighting,
    Graphics,
    Tuning,
    About,
}

impl Page {
    const ALL: [Page; 7] = [Page::Dashboard, Page::Fans, Page::Power, Page::Lighting, Page::Graphics, Page::Tuning, Page::About];

    fn icon(self) -> &'static str {
        match self {
            Page::Dashboard => "🏠",
            Page::Fans => "🌀",
            Page::Power => "⚡",
            Page::Lighting => "💡",
            Page::Graphics => "🖥",
            Page::Tuning => "🔧",
            Page::About => "ℹ",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Page::Dashboard => "Dashboard",
            Page::Fans => "Fans",
            Page::Power => "Power",
            Page::Lighting => "Lighting",
            Page::Graphics => "Graphics",
            Page::Tuning => "CPU Tuning",
            Page::About => "About",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Page::Dashboard => "Live status and quick profile switching",
            Page::Fans => "Fan mode and curve for each profile",
            Page::Power => "Power profiles, battery and system controls",
            Page::Lighting => "Keyboard colours and effects",
            Page::Graphics => "BIOS GPU mode (MUX switch)",
            Page::Tuning => "Curve Optimizer and power limits (ryzenadj)",
            Page::About => "System, drivers and app settings",
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum ToastKind {
    Ok,
    Error,
}

pub struct Toast {
    text: String,
    kind: ToastKind,
    born: Instant,
}

pub struct CurveDraft {
    pub profile: String,
    pub curve: FanCurve,
    pub dirty: bool,
    pub dragging: bool,
    pub last_edit: Instant,
}

pub struct LightingDraft {
    pub lighting: KeyboardLighting,
    /// `None` = all zones selected as one unit.
    pub selected_zone: Option<usize>,
    pub dirty: bool,
    pub last_edit: Instant,
}

pub struct TuningDraft {
    pub tuning: RyzenTuning,
    pub dirty: bool,
}

pub struct App {
    pub snapshot: Option<Snapshot>,
    pub offline: Option<String>,
    pub page: Page,
    pub edit_profile: String,
    pub curve: Option<CurveDraft>,
    pub lighting: Option<LightingDraft>,
    pub tuning: Option<TuningDraft>,
    pub toasts: Vec<Toast>,
    pub zoom: f32,
    pub started: Instant,
    pub confirm_reboot: bool,
    cmd_tx: mpsc::Sender<Request>,
    msg_rx: mpsc::Receiver<UiMsg>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        // Zoom multiplies the desktop's own scale (HiDPI / KDE scaling), it
        // doesn't replace it. Ctrl +/-/0 change it too.
        let zoom = cc.storage.and_then(|s| eframe::get_value::<f32>(s, ZOOM_KEY)).unwrap_or(1.0).clamp(0.5, 2.5);
        cc.egui_ctx.set_zoom_factor(zoom);
        install_fonts(&cc.egui_ctx);
        apply_style(&cc.egui_ctx);
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (msg_tx, msg_rx) = mpsc::channel();
        spawn_worker(cc.egui_ctx.clone(), cmd_rx, msg_tx);
        Self {
            snapshot: None,
            offline: Some("Connecting…".into()),
            page: Page::Dashboard,
            edit_profile: String::new(),
            curve: None,
            lighting: None,
            tuning: None,
            toasts: Vec::new(),
            zoom,
            started: Instant::now(),
            confirm_reboot: false,
            cmd_tx,
            msg_rx,
        }
    }

    pub fn send(&self, req: Request) {
        let _ = self.cmd_tx.send(req);
    }

    pub fn toast(&mut self, kind: ToastKind, text: impl Into<String>) {
        self.toasts.push(Toast { text: text.into(), kind, born: Instant::now() });
    }

    pub fn set_zoom(&mut self, ctx: &egui::Context, z: f32) {
        self.zoom = z.clamp(0.5, 2.5);
        ctx.set_zoom_factor(self.zoom);
    }

    fn drain(&mut self) {
        while let Ok(msg) = self.msg_rx.try_recv() {
            match msg {
                UiMsg::Snapshot(s) => {
                    if self.edit_profile.is_empty() {
                        self.edit_profile = s.state.active_profile.clone();
                    }
                    self.snapshot = Some(s);
                    self.offline = None;
                }
                UiMsg::Rejected(m) => self.toast(ToastKind::Error, m),
                UiMsg::Offline(m) => self.offline = Some(m),
            }
        }
    }

    /// Keep editable drafts in sync with the daemon unless the user is editing.
    fn sync_drafts(&mut self) {
        let Some(s) = &self.snapshot else { return };
        if !self.curve.as_ref().is_some_and(|d| d.dirty || d.dragging) || self.curve.as_ref().is_some_and(|d| d.profile != self.edit_profile) {
            if let Some(p) = s.state.profile(&self.edit_profile) {
                self.curve = Some(CurveDraft {
                    profile: p.name.clone(),
                    curve: p.curve.clone(),
                    dirty: false,
                    dragging: false,
                    last_edit: Instant::now(),
                });
            }
        }
        let zones = s.state.capabilities.kbd_zones.len();
        if zones > 0 && !self.lighting.as_ref().is_some_and(|d| d.dirty) {
            let mut l = s.state.system_settings.keyboard.clone().unwrap_or_else(|| KeyboardLighting::omen_red(zones));
            let last = *l.zones.last().unwrap_or(&[255, 32, 16]);
            l.zones.resize(zones, last);
            let sel = self.lighting.as_ref().and_then(|d| d.selected_zone).map(|z| z.min(zones - 1));
            self.lighting = Some(LightingDraft { lighting: l, selected_zone: sel, dirty: false, last_edit: Instant::now() });
        }
        if !self.tuning.as_ref().is_some_and(|d| d.dirty) {
            let mut t = s.state.system_settings.ryzen.clone();
            t.co_per_core.resize(s.state.capabilities.cpu_cores as usize, 0);
            self.tuning = Some(TuningDraft { tuning: t, dirty: false });
        }
    }

    /// Push debounced edits (curve drags, colour picking).
    fn flush_drafts(&mut self) {
        if let Some(d) = &mut self.curve {
            if d.dirty && !d.dragging && d.last_edit.elapsed() > Duration::from_millis(350) {
                d.dirty = false;
                let mut curve = d.curve.clone();
                curve.normalize();
                let _ = self.cmd_tx.send(Request::SetCurve { profile: d.profile.clone(), curve });
            }
        }
        if let Some(d) = &mut self.lighting {
            if d.dirty && d.last_edit.elapsed() > Duration::from_millis(120) {
                d.dirty = false;
                let _ = self.cmd_tx.send(Request::SetKeyboardLighting { lighting: d.lighting.clone() });
            }
        }
    }
}

impl eframe::App for App {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, ZOOM_KEY, &self.zoom);
    }

    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        // Keyboard zoom (Ctrl +/-) changes the factor behind our back.
        self.zoom = ctx.zoom_factor();
        self.drain();
        self.sync_drafts();
        self.flush_drafts();

        let compact = ctx.screen_rect().width() < COMPACT_BELOW;
        sidebar(self, ctx, compact);

        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(BG).inner_margin(egui::Margin { left: 28.0, right: 28.0, top: 22.0, bottom: 0.0 }))
            .show(ctx, |ui| {
                header(self, ui);
                ui.add_space(14.0);
                let Some(snapshot) = self.snapshot.clone() else {
                    waiting(self, ui);
                    return;
                };
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    let avail = ui.available_width();
                    let width = avail.min(MAX_CONTENT_WIDTH);
                    ui.horizontal(|ui| {
                        ui.add_space(((avail - width) / 2.0).max(0.0));
                        ui.vertical(|ui| {
                            ui.set_width(width);
                            match self.page {
                                Page::Dashboard => pages::dashboard::show(self, &snapshot, ui),
                                Page::Fans => pages::fans::show(self, &snapshot, ui),
                                Page::Power => pages::power::show(self, &snapshot, ui),
                                Page::Lighting => pages::lighting::show(self, &snapshot, ui),
                                Page::Graphics => pages::graphics::show(self, &snapshot, ui),
                                Page::Tuning => pages::tuning::show(self, &snapshot, ui),
                                Page::About => pages::about::show(self, &snapshot, ui),
                            }
                            ui.add_space(28.0);
                        });
                    });
                });
            });

        toasts(self, ctx);

        // Animated previews need frames; otherwise a calm 1 Hz tick.
        let animating = (self.page == Page::Lighting && self.lighting.as_ref().is_some_and(|d| d.lighting.effect.is_animated()))
            || (self.page == Page::Graphics && self.snapshot.as_ref().is_some_and(|s| s.live.gpu.available))
            || (self.page == Page::Tuning && self.snapshot.as_ref().is_some_and(|s| s.live.autotune.running));
        ctx.request_repaint_after(if animating { Duration::from_millis(33) } else { Duration::from_millis(1000) });
    }
}

fn sidebar(app: &mut App, ctx: &egui::Context, compact: bool) {
    egui::SidePanel::left("sidebar")
        .resizable(false)
        .exact_width(if compact { 76.0 } else { 232.0 })
        .frame(egui::Frame::none().fill(SIDEBAR).inner_margin(egui::Margin::symmetric(if compact { 10.0 } else { 16.0 }, 20.0)))
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                logo(ui, 34.0);
                if !compact {
                    ui.vertical(|ui| {
                        ui.add_space(1.0);
                        ui.label(RichText::new("OMEN").font(bold(17.0)).color(TEXT));
                        ui.add_space(-9.0);
                        ui.label(RichText::new("Control").size(12.5).color(MUTED));
                    });
                }
            });
            ui.add_space(22.0);
            for page in Page::ALL {
                nav_item(ui, app, page, compact);
            }
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                let (color, text) = match &app.offline {
                    None => (GREEN, "Daemon connected".to_string()),
                    Some(_) => (RED, "Daemon offline".to_string()),
                };
                ui.horizontal(|ui| {
                    status_dot(ui, color);
                    if !compact {
                        ui.label(RichText::new(text).size(12.0).color(MUTED));
                    }
                });
                if !compact {
                    ui.label(RichText::new(format!("OMEN Control {}", env!("CARGO_PKG_VERSION"))).size(11.5).color(FAINT));
                }
            });
        });
}

fn nav_item(ui: &mut egui::Ui, app: &mut App, page: Page, compact: bool) {
    let selected = app.page == page;
    let height = 40.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), egui::Sense::click());
    let hover = resp.hovered();
    let p = ui.painter();
    if selected {
        p.rect_filled(rect, 11.0, ACCENT.gamma_multiply(0.16));
        p.rect_filled(egui::Rect::from_min_size(rect.left_top() + Vec2::new(0.0, 10.0), Vec2::new(3.0, height - 20.0)), 2.0, ACCENT);
    } else if hover {
        p.rect_filled(rect, 11.0, SURFACE_2);
    }
    let color = if selected { TEXT } else if hover { TEXT } else { MUTED };
    let icon_x = if compact { rect.center().x } else { rect.left() + 22.0 };
    p.text(egui::pos2(icon_x, rect.center().y), egui::Align2::CENTER_CENTER, page.icon(), egui::FontId::proportional(16.0), color);
    if !compact {
        let font = if selected { bold(14.5) } else { egui::FontId::proportional(14.5) };
        p.text(egui::pos2(rect.left() + 44.0, rect.center().y), egui::Align2::LEFT_CENTER, page.title(), font, color);
    }
    if resp.clicked() {
        app.page = page;
    }
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if compact {
        resp.on_hover_text(page.title());
    }
    ui.add_space(4.0);
}

fn header(app: &mut App, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(RichText::new(app.page.title()).font(bold(26.0)).color(TEXT));
            ui.add_space(-8.0);
            ui.label(RichText::new(app.page.subtitle()).size(13.5).color(MUTED));
        });
        if let Some(s) = &app.snapshot {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let live = &s.live;
                if let Some(mode) = &live.current_platform_mode {
                    chip(ui, platform_label(mode), profile_color(mode));
                }
                let (txt, col) = match live.power_source {
                    PowerSource::AC => ("⚡ AC".to_string(), GREEN),
                    PowerSource::Battery => (format!("🔋 {:.0}%", live.battery_pct.unwrap_or(0.0)), YELLOW),
                    PowerSource::Unknown => ("Power ?".to_string(), MUTED),
                };
                chip(ui, &txt, col);
            });
        }
    });
}

pub fn profile_color(platform_key: &str) -> Color32 {
    match platform_label(platform_key) {
        "Eco" => TEAL,
        "Performance" => ACCENT,
        _ => BLUE,
    }
}

fn waiting(app: &App, ui: &mut egui::Ui) {
    ui.add_space(60.0);
    ui.vertical_centered(|ui| {
        logo(ui, 64.0);
        ui.add_space(12.0);
        ui.label(RichText::new("Waiting for omen-daemon").font(bold(20.0)));
        if let Some(m) = &app.offline {
            ui.add_space(4.0);
            ui.label(RichText::new(m).color(MUTED));
        }
    });
}

fn toasts(app: &mut App, ctx: &egui::Context) {
    app.toasts.retain(|t| t.born.elapsed() < Duration::from_secs(6));
    if app.toasts.is_empty() {
        return;
    }
    egui::Area::new(egui::Id::new("toasts"))
        .anchor(egui::Align2::RIGHT_BOTTOM, Vec2::new(-24.0, -24.0))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            ui.set_max_width(420.0);
            for t in app.toasts.iter().rev().take(3) {
                let color = if t.kind == ToastKind::Ok { GREEN } else { RED };
                egui::Frame::none()
                    .fill(SURFACE_2)
                    .stroke(egui::Stroke::new(1.0_f32, color.gamma_multiply(0.6)))
                    .rounding(12.0)
                    .shadow(egui::epaint::Shadow { offset: Vec2::new(0.0, 6.0), blur: 24.0, spread: 0.0, color: Color32::from_black_alpha(120) })
                    .inner_margin(egui::Margin::symmetric(14.0, 10.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            status_dot(ui, color);
                            ui.label(RichText::new(&t.text).size(13.5));
                        });
                    });
                ui.add_space(6.0);
            }
        });
    ctx.request_repaint_after(Duration::from_millis(500));
}

/// The app mark: assets/omen.svg (the same file as the window, tray and
/// desktop icon), rendered once into a texture.
pub fn logo(ui: &mut egui::Ui, size: f32) {
    let id = egui::Id::new("omen-control-logo");
    let tex = ui.ctx().data_mut(|d| d.get_temp::<egui::TextureHandle>(id));
    let tex = tex.unwrap_or_else(|| {
        let icon = render_svg(256);
        let image = egui::ColorImage::from_rgba_premultiplied([icon.width as usize, icon.height as usize], &icon.rgba);
        let tex = ui.ctx().load_texture("omen-control-logo", image, egui::TextureOptions::LINEAR);
        ui.ctx().data_mut(|d| d.insert_temp(id, tex.clone()));
        tex
    });
    ui.image((tex.id(), Vec2::splat(size)));
}

/// assets/omen.svg as premultiplied RGBA at `px` × `px`.
fn render_svg(px: u32) -> IconData {
    let svg = include_bytes!("../assets/omen.svg");
    let tree = usvg::Tree::from_data(svg, &usvg::Options::default()).expect("svg");
    let mut pixmap = tiny_skia::Pixmap::new(px, px).expect("pixmap");
    let scale = px as f32 / tree.size().width();
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    IconData { rgba: pixmap.data().to_vec(), width: px, height: px }
}

fn load_icon() -> IconData {
    // The window icon wants straight (unmultiplied) alpha.
    let mut icon = render_svg(256);
    for px in icon.rgba.chunks_exact_mut(4) {
        let a = px[3] as u32;
        if a > 0 && a < 255 {
            for c in &mut px[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    icon
}

fn main() -> Result<()> {
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("OMEN Control")
            .with_app_id("omen-control") // = omen-control.desktop, so Wayland desktops find the icon
            .with_inner_size([1280.0, 840.0])
            .with_min_inner_size([760.0, 540.0])
            .with_icon(load_icon()),
        persist_window: true,
        ..Default::default()
    };
    eframe::run_native("OMEN Control", native, Box::new(|cc| Ok(Box::new(App::new(cc)))))
        .map_err(|e| anyhow::anyhow!(e.to_string()))?;
    Ok(())
}
