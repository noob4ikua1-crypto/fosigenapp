//! Fossibot Desktop: a BrightEMS-style control panel for Fossibot power stations.
//!
//!   fossibot-desktop            real station over Bluetooth
//!   fossibot-desktop --demo     simulated station, no Bluetooth needed
//!   fossibot-desktop --debug    log raw Bluetooth frames to the terminal
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod alerts;
mod alerts_ui;
mod ble;
mod demo;
mod gen_ble;
mod gen_ui;
mod protocol;
mod tuya;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::mpsc as std_mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Pos2, RichText, Sense, Stroke, Vec2,
};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::UnboundedSender;

use alerts::{AlertConfig, Monitor, Source};
use ble::{Command, Event, Found, Target};
use protocol::{self as p, Settings, Status, LIGHT_MODES};
use tuya::GenStatus;

const BG: Color32 = Color32::from_rgb(0x14, 0x16, 0x1a);
const CARD: Color32 = Color32::from_rgb(0x1e, 0x21, 0x27);
const CARD_HI: Color32 = Color32::from_rgb(0x2c, 0x30, 0x38);
const TEXT: Color32 = Color32::from_rgb(0xe8, 0xea, 0xed);
const MUTED: Color32 = Color32::from_rgb(0x8a, 0x91, 0x9c);
const GREEN: Color32 = Color32::from_rgb(0x3d, 0xdc, 0x84);
const AMBER: Color32 = Color32::from_rgb(0xf5, 0xb9, 0x42);
const RED: Color32 = Color32::from_rgb(0xff, 0x5c, 0x5c);
const BLUE: Color32 = Color32::from_rgb(0x4d, 0xa3, 0xff);
const GAP: f32 = 14.0;

// --------------------------------------------------------------------------- config
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Config {
    id: Option<String>,
    name: Option<String>,
    gen_id: Option<String>,
    gen_name: Option<String>,
    gen_local_key: String,
    gen_uuid: String,
    gen_device_id: String,
    gen_allow_remote_start: bool,
    /// Custom names chosen by the user, keyed by the device's Bluetooth address
    /// (a per-machine UUID on macOS).
    aliases: BTreeMap<String, String>,
    alerts: AlertConfig,
}

fn alias_key(id: &str) -> String {
    id.trim().to_uppercase()
}

impl Config {
    pub(crate) fn alias(&self, id: &str) -> Option<&str> {
        self.aliases.get(&alias_key(id)).map(String::as_str)
    }

    /// The name to show for a device: the user's custom name, else the advertised one.
    pub(crate) fn display_name(&self, id: &str, name: &str) -> String {
        self.alias(id).unwrap_or(name).to_string()
    }

    fn set_alias(&mut self, id: &str, alias: &str) {
        let alias = alias.trim();
        if alias.is_empty() {
            self.aliases.remove(&alias_key(id));
        } else {
            self.aliases.insert(alias_key(id), alias.to_string());
        }
    }

    fn gen_ready(&self) -> bool {
        self.gen_id.is_some()
            && !self.gen_local_key.is_empty()
            && !self.gen_uuid.is_empty()
            && !self.gen_device_id.is_empty()
    }
}

fn config_path() -> Option<PathBuf> {
    Some(
        dirs::config_dir()?
            .join("fossibot-desktop")
            .join("config.json"),
    )
}
fn load_config() -> Config {
    config_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}
fn save_config(c: &Config) {
    if let Some(p) = config_path() {
        let _ = std::fs::create_dir_all(p.parent().unwrap());
        let _ = std::fs::write(p, serde_json::to_string_pretty(c).unwrap_or_default());
    }
}

fn fmt_minutes(m: u16) -> String {
    if m == 0 || m >= 60000 {
        return "—".into();
    }
    let (h, mm) = (m / 60, m % 60);
    if h >= 100 {
        format!("{} d {} h", h / 24, h % 24)
    } else if h > 0 {
        format!("{h} h {mm:02} min")
    } else {
        format!("{mm} min")
    }
}

// --------------------------------------------------------------------------- app
#[derive(PartialEq, Clone, Copy)]
enum View {
    Dashboard,
    Devices,
    GenDashboard,
    GenSetup,
    Alerts,
}

impl View {
    /// The main screen of the tab this view belongs to.
    fn tab(self) -> View {
        match self {
            View::Dashboard | View::Devices => View::Dashboard,
            View::GenDashboard | View::GenSetup => View::GenDashboard,
            View::Alerts => View::Alerts,
        }
    }
}

struct App {
    tx: UnboundedSender<Command>,
    rx: std_mpsc::Receiver<Event>,
    cfg: Config,
    view: View,
    conn_state: String,
    device_label: String,
    status: Option<Status>,
    settings: Option<Settings>,
    /// Optimistic switch states, kept for a moment after the user clicks.
    pending: HashMap<u16, (bool, Instant)>,
    charge_limit: f32,
    discharge_limit: f32,
    scanning: bool,
    show_all: bool,
    found: Vec<Found>,
    error: Option<String>,
    title: String,
    gen_state: String,
    gen_status: Option<GenStatus>,
    gen_pending: HashMap<u8, (bool, Instant)>,
    gen_found: Vec<Found>,
    gen_label: String,
    gen_show_key: bool,
    gen_confirm_start: bool,
    /// Rename dialog: (device id, advertised name, text being edited).
    renaming: Option<(String, String, String)>,
    monitor: Arc<Monitor>,
    /// The alert settings last saved and handed to the monitor.
    alerts_applied: AlertConfig,
    /// Outcome of the latest notification per target.
    alert_results: BTreeMap<&'static str, Result<(), String>>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, demo: bool) -> Self {
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = BG;
        visuals.widgets.inactive.weak_bg_fill = CARD_HI;
        visuals.widgets.inactive.bg_fill = CARD_HI;
        visuals.selection.bg_fill = BLUE;
        cc.egui_ctx.set_visuals(visuals);

        let (etx, erx) = std_mpsc::channel();
        let ctx = cc.egui_ctx.clone();
        let cfg = load_config();
        let monitor = Arc::new(Monitor::default());
        monitor.set_config(cfg.alerts.clone());
        let tx = ble::spawn(etx, monitor.clone(), move || ctx.request_repaint());

        let mut app = Self {
            tx,
            rx: erx,
            view: View::Dashboard,
            conn_state: "Not connected".into(),
            device_label: String::new(),
            status: None,
            settings: None,
            pending: HashMap::new(),
            charge_limit: 100.0,
            discharge_limit: 0.0,
            scanning: false,
            show_all: false,
            found: vec![],
            error: None,
            title: String::new(),
            gen_state: "Not set up".into(),
            gen_status: None,
            gen_pending: HashMap::new(),
            gen_found: vec![],
            gen_label: String::new(),
            gen_show_key: false,
            gen_confirm_start: false,
            renaming: None,
            monitor,
            alerts_applied: cfg.alerts.clone(),
            alert_results: BTreeMap::new(),
            cfg,
        };
        if demo {
            app.gen_start_demo();
        } else if app.cfg.gen_ready() {
            app.gen_label = app.gen_display_label();
            app.gen_connect();
            app.view = View::Dashboard;
        }
        if demo {
            app.start_demo();
        } else if let Some(id) = app.cfg.id.clone() {
            let name = app.cfg.name.clone().unwrap_or_default();
            app.connect(id, name);
        } else {
            app.open_devices();
        }
        app
    }

    fn station_label(&self, id: &str, name: &str) -> String {
        let shown = self.cfg.display_name(id, name);
        if shown.is_empty() {
            id.to_string()
        } else {
            format!("{shown}  ·  {id}")
        }
    }

    pub(crate) fn gen_display_label(&self) -> String {
        match &self.cfg.gen_id {
            Some(id) => self
                .cfg
                .display_name(id, self.cfg.gen_name.as_deref().unwrap_or_default()),
            None => self.cfg.gen_name.clone().unwrap_or_default(),
        }
    }

    fn connect(&mut self, id: String, name: String) {
        self.device_label = self.station_label(&id, &name);
        self.status = None;
        self.settings = None;
        self.cfg.id = Some(id.clone());
        self.cfg.name = Some(name.clone());
        save_config(&self.cfg);
        self.monitor.reset(Source::Battery);
        self.monitor
            .set_label(Source::Battery, &self.cfg.display_name(&id, &name));
        let _ = self.tx.send(Command::Connect { id, name });
        self.view = View::Dashboard;
    }

    fn start_demo(&mut self) {
        self.device_label = "Demo F2400".into();
        self.monitor.reset(Source::Battery);
        self.monitor.set_label(Source::Battery, "Demo F2400");
        let _ = self.tx.send(Command::Demo);
    }

    /// Saves changed alert settings and starts using them.
    pub(crate) fn apply_alerts(&mut self) {
        if self.cfg.alerts != self.alerts_applied {
            self.alerts_applied = self.cfg.alerts.clone();
            self.monitor.set_config(self.cfg.alerts.clone());
            save_config(&self.cfg);
        }
    }

    fn open_devices(&mut self) {
        self.view = View::Devices;
        self.found.clear();
        let _ = self.tx.send(Command::Scan {
            target: Target::Station,
            show_all: self.show_all,
        });
    }

    fn write(&mut self, reg: u16, value: u16) {
        if matches!(
            reg,
            p::REG_AC | p::REG_DC | p::REG_USB | p::REG_LIGHT | p::REG_AC_SILENT | p::REG_KEY_SOUND
        ) {
            self.pending.insert(reg, (value != 0, Instant::now()));
        }
        let _ = self.tx.send(Command::Write { reg, value });
    }

    fn switch_state(&self, reg: u16, actual: bool) -> (bool, bool) {
        match self.pending.get(&reg) {
            Some(&(v, t)) if t.elapsed() < Duration::from_millis(2500) => (v, true),
            _ => (actual, false),
        }
    }

    fn drain_events(&mut self) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                Event::State(s) => self.conn_state = s,
                Event::Status(s) => {
                    // A fresh reading that matches the requested value clears the pending flag
                    for (reg, on) in [
                        (p::REG_AC, s.ac_on),
                        (p::REG_DC, s.dc_on),
                        (p::REG_USB, s.usb_on),
                        (p::REG_LIGHT, s.light_on),
                    ] {
                        if self.pending.get(&reg).is_some_and(|&(v, _)| v == on) {
                            self.pending.remove(&reg);
                        }
                    }
                    self.status = Some(s);
                }
                Event::Settings(s) => {
                    for (reg, on) in [
                        (p::REG_AC_SILENT, s.ac_silent),
                        (p::REG_KEY_SOUND, s.key_sound),
                    ] {
                        if self.pending.get(&reg).is_some_and(|&(v, _)| v == on) {
                            self.pending.remove(&reg);
                        }
                    }
                    self.charge_limit = s.charge_limit;
                    self.discharge_limit = s.discharge_limit;
                    self.settings = Some(s);
                }
                Event::ScanStarted => self.scanning = true,
                Event::ScanResults(target, list) => {
                    self.scanning = false;
                    match target {
                        Target::Station => self.found = list,
                        Target::Generator => self.gen_found = list,
                    }
                }
                Event::GenState(s) => self.gen_state = s,
                Event::GenStatus(s) => {
                    for (id, v) in [(tuya::dp::SWITCH, s.running), (tuya::dp::ECO, s.eco)] {
                        if v.is_some() && self.gen_pending.get(&id).map(|p| Some(p.0)) == Some(v) {
                            self.gen_pending.remove(&id);
                        }
                    }
                    self.gen_status = Some(s);
                }
                Event::AlertSent { target, result } => {
                    self.alert_results.insert(target, result);
                }
                Event::Error(e) => {
                    self.scanning = false;
                    self.error = Some(e);
                }
            }
        }
        self.pending
            .retain(|_, (_, t)| t.elapsed() < Duration::from_millis(2500));
        self.gen_pending
            .retain(|_, (_, t)| t.elapsed() < Duration::from_secs(20));
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.drain_events();
        let ctx = ui.ctx().clone();

        let mut title = match &self.status {
            Some(s) => format!("Fossibot Desktop — {:.0}%", s.battery_percent),
            None => "Fossibot Desktop".into(),
        };
        if let Some(g) = &self.gen_status {
            title += &format!(" · Generator {}", g.state_text().to_lowercase());
        }
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }

        egui::Frame::default()
            .fill(BG)
            .inner_margin(18)
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                self.header(ui);
                ui.add_space(GAP);
                match self.view {
                    View::Dashboard => self.dashboard(ui),
                    View::Devices => self.devices(ui),
                    View::GenDashboard => self.gen_dashboard(ui),
                    View::GenSetup => self.gen_setup(ui),
                    View::Alerts => self.alerts_view(ui),
                }
            });

        // Wait until a level being dragged is let go
        if !ctx.input(|i| i.pointer.any_down()) {
            self.apply_alerts();
        }

        self.rename_window(&ctx);

        if let Some(err) = self.error.clone() {
            egui::Window::new("Problem")
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(&ctx, |ui| {
                    ui.label(err);
                    if ui.button("OK").clicked() {
                        self.error = None;
                    }
                });
        }
        // Keep "pending" switches animating back if the station never confirms
        if !self.pending.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }
}

// --------------------------------------------------------------------------- views
impl App {
    fn header(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("⚡ Fossibot Desktop")
                    .size(22.0)
                    .strong()
                    .color(TEXT),
            );
            ui.add_space(18.0);
            for (name, home) in [
                ("Power station", View::Dashboard),
                ("Generator", View::GenDashboard),
                ("Alerts", View::Alerts),
            ] {
                let selected = self.view.tab() == home;
                let text =
                    RichText::new(name)
                        .size(15.0)
                        .color(if selected { TEXT } else { MUTED });
                let b = egui::Button::new(text)
                    .fill(if selected {
                        CARD_HI
                    } else {
                        Color32::TRANSPARENT
                    })
                    .min_size(Vec2::new(120.0, 30.0));
                if ui.add(b).clicked() && !selected {
                    let gen_known = self.cfg.gen_ready() || self.gen_status.is_some();
                    if home == View::GenDashboard && !gen_known {
                        self.gen_open_setup();
                    } else {
                        self.view = home;
                    }
                }
            }
            if self.view == View::Alerts {
                return;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (label, state) = match self.view {
                    View::Devices | View::GenSetup => ("Back", None),
                    View::Dashboard => ("Devices…", Some(self.conn_state.clone())),
                    View::GenDashboard | View::Alerts => ("Setup…", Some(self.gen_state.clone())),
                };
                let btn = egui::Button::new(RichText::new(label).size(14.0))
                    .min_size(Vec2::new(90.0, 30.0));
                if ui.add(btn).clicked() {
                    match self.view {
                        View::Devices => self.view = View::Dashboard,
                        View::GenSetup => self.view = View::GenDashboard,
                        View::Dashboard => self.open_devices(),
                        View::GenDashboard | View::Alerts => self.gen_open_setup(),
                    }
                }
                if let Some(s) = state {
                    ui.add_space(12.0);
                    let color = match s.as_str() {
                        "Connected" => GREEN,
                        "Connecting" | "Reconnecting" | "Logging in" => AMBER,
                        _ if s.starts_with("Error") => RED,
                        _ => MUTED,
                    };
                    let short: String = s.chars().take(40).collect();
                    let short = if short.len() < s.len() {
                        format!("{short}…")
                    } else {
                        short
                    };
                    ui.label(RichText::new(format!("● {short}")).size(13.0).color(color))
                        .on_hover_text(s);
                }
            });
        });
    }

    fn dashboard(&mut self, ui: &mut egui::Ui) {
        let avail = ui.available_size().max(Vec2::new(820.0, 560.0));
        let col_w = (avail.x - 2.0 * GAP) / 3.0;
        let top_h = ((avail.y - GAP) * 0.36).max(190.0);
        let row_h = avail.y - GAP - top_h;

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(GAP);
            card(ui, Vec2::new(col_w, avail.y), |ui| self.battery_card(ui));
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(GAP);
                card(ui, Vec2::new(2.0 * col_w + GAP, top_h), |ui| {
                    self.power_card(ui)
                });
                ui.horizontal_top(|ui| {
                    card(ui, Vec2::new(col_w, row_h), |ui| self.outputs_card(ui));
                    card(ui, Vec2::new(col_w, row_h), |ui| self.settings_card(ui));
                });
            });
        });
    }

    fn battery_card(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Battery").size(15.0).color(MUTED));
        let (pct, sub, time) = match &self.status {
            Some(s) => {
                let net = s.input_w as i32 - s.output_w as i32;
                let (sub, time) = if s.input_w > 0 && s.minutes_to_full > 0 {
                    (
                        "Charging",
                        format!("Full in {}", fmt_minutes(s.minutes_to_full)),
                    )
                } else if s.output_w > 0 && s.minutes_remaining > 0 {
                    (
                        "Discharging",
                        format!("{} left", fmt_minutes(s.minutes_remaining)),
                    )
                } else {
                    (if net > 0 { "Charging" } else { "Idle" }, String::new())
                };
                (Some(s.battery_percent), sub, time)
            }
            None => (None, "", String::new()),
        };
        ui.add_space(12.0);
        ui.vertical_centered(|ui| {
            let size = ui.available_width().min(240.0);
            battery_ring(ui, size, pct, sub);
            ui.add_space(10.0);
            ui.label(RichText::new(time).size(16.0).color(TEXT));
            if let Some(s) = &self.status {
                for (i, v) in [(1, s.extra1_percent), (2, s.extra2_percent)] {
                    if let Some(v) = v {
                        ui.label(
                            RichText::new(format!("Extra battery {i}: {v:.0}%"))
                                .size(13.0)
                                .color(MUTED),
                        );
                    }
                }
            }
        });
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
            ui.label(RichText::new(&self.device_label).size(12.0).color(MUTED));
        });
    }

    fn power_card(&mut self, ui: &mut egui::Ui) {
        let s = self.status.clone().unwrap_or_default();
        let have = self.status.is_some();
        ui.columns_const(|[left, right]| {
            left.label(RichText::new("Input").size(15.0).color(MUTED));
            left.label(
                RichText::new(if have {
                    format!("{} W", s.input_w)
                } else {
                    "— W".into()
                })
                .size(44.0)
                .strong()
                .color(BLUE),
            );
            let mut d = format!("AC in: {} W\nSolar/DC in: {} W", s.ac_input_w, s.dc_input_w);
            if s.charge_level_w > 0 {
                d += &format!("\nAC charge level: {} W", s.charge_level_w);
            }
            left.label(RichText::new(d).size(13.0).color(MUTED));

            right.label(RichText::new("Output").size(15.0).color(MUTED));
            right.label(
                RichText::new(if have {
                    format!("{} W", s.output_w)
                } else {
                    "— W".into()
                })
                .size(44.0)
                .strong()
                .color(AMBER),
            );
            let ac = if s.ac_on {
                format!(
                    "AC out: {:.0} V / {:.0} Hz",
                    s.ac_out_voltage, s.ac_out_freq
                )
            } else {
                "AC out: off".into()
            };
            let ports: Vec<String> = s
                .usb_ports_w
                .iter()
                .filter(|(_, w)| *w > 0.5)
                .map(|(n, w)| format!("{n} {w:.0} W"))
                .collect();
            let usb = if ports.is_empty() {
                "—".into()
            } else {
                ports.join(", ")
            };
            right.label(
                RichText::new(format!("{ac}\nUSB: {usb}"))
                    .size(13.0)
                    .color(MUTED),
            );
        });
    }

    fn outputs_card(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Outputs").size(15.0).color(MUTED));
        ui.add_space(6.0);
        let s = self.status.clone().unwrap_or_default();
        for (name, reg, actual) in [
            ("AC", p::REG_AC, s.ac_on),
            ("DC 12V", p::REG_DC, s.dc_on),
            ("USB", p::REG_USB, s.usb_on),
            ("Light", p::REG_LIGHT, s.light_on),
        ] {
            let (on, pending) = self.switch_state(reg, actual);
            if switch_row(ui, name, 17.0, on, pending) {
                self.write(reg, if on { 0 } else { 1 });
            }
        }
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Light mode").size(13.0).color(MUTED));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut mode = self.settings.as_ref().map(|s| s.light_mode).unwrap_or(0);
                let before = mode;
                egui::ComboBox::from_id_salt("light_mode")
                    .width(110.0)
                    .selected_text(LIGHT_MODES[mode])
                    .show_ui(ui, |ui| {
                        for (i, m) in LIGHT_MODES.iter().enumerate() {
                            ui.selectable_value(&mut mode, i, *m);
                        }
                    });
                if mode != before {
                    if let Some(st) = &mut self.settings {
                        st.light_mode = mode;
                    }
                    self.write(p::REG_LIGHT, mode as u16);
                }
            });
        });
    }

    fn settings_card(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Settings").size(15.0).color(MUTED));
        ui.add_space(6.0);
        let st = self.settings.clone().unwrap_or_default();
        for (name, reg, actual) in [
            ("AC silent charging", p::REG_AC_SILENT, st.ac_silent),
            ("Key sound", p::REG_KEY_SOUND, st.key_sound),
        ] {
            let (on, pending) = self.switch_state(reg, actual);
            if switch_row(ui, name, 15.0, on, pending) {
                self.write(reg, if on { 0 } else { 1 });
            }
        }
        ui.add_space(8.0);
        let w = ui.available_width().max(100.0);
        if let Some(v) = limit_slider(ui, "Charge limit", &mut self.charge_limit, 10.0..=100.0, w) {
            self.write(p::REG_CHARGE_LIMIT, (v * 10.0) as u16);
        }
        if let Some(v) = limit_slider(
            ui,
            "Discharge limit",
            &mut self.discharge_limit,
            0.0..=50.0,
            w,
        ) {
            self.write(p::REG_DISCHARGE_LIMIT, (v * 10.0) as u16);
        }
    }

    fn devices(&mut self, ui: &mut egui::Ui) {
        let size = ui.available_size();
        card(ui, size, |ui| {
            ui.label(
                RichText::new("Find your power station")
                    .size(18.0)
                    .strong()
                    .color(TEXT),
            );
            ui.label(
                RichText::new("Turn on Bluetooth and close the BrightEMS app on your phone: the station accepts only one Bluetooth connection at a time.")
                    .size(13.0)
                    .color(MUTED),
            );
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let scan = ui.add_enabled(
                    !self.scanning,
                    egui::Button::new(
                        RichText::new(if self.scanning {
                            "Scanning…"
                        } else {
                            "Scan again"
                        })
                        .size(14.0),
                    ),
                );
                if scan.clicked() {
                    self.open_devices();
                }
                ui.checkbox(&mut self.show_all, "Show all devices");
                if self.scanning {
                    ui.spinner();
                }
            });
            ui.add_space(10.0);
            if !self.scanning && self.found.is_empty() {
                ui.label(RichText::new("Nothing found yet. Move closer to the station, or tick \"Show all devices\" and scan again.").color(MUTED));
            }
            let mut chosen = None;
            egui::ScrollArea::vertical().show(ui, |ui| {
                for f in self.found.clone() {
                    if self.device_row(ui, &f, CARD_HI, 38.0, "Click to connect") {
                        chosen = Some((f.id.clone(), f.name.clone()));
                    }
                }
                if !self.found.is_empty() {
                    ui.label(
                        RichText::new("★ = looks like a BrightEMS station")
                            .size(12.0)
                            .color(MUTED),
                    );
                }
            });
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                if ui.link("No station handy? Try the demo").clicked() {
                    self.start_demo();
                    self.view = View::Dashboard;
                }
            });
            if let Some((id, name)) = chosen {
                self.connect(id, name);
            }
        });
    }
}

// --------------------------------------------------------------------------- renaming
impl App {
    /// One row of a scan list: a wide button to pick the device and a small
    /// rename button beside it. Returns true when the row itself was clicked.
    pub(crate) fn device_row(
        &mut self,
        ui: &mut egui::Ui,
        f: &Found,
        fill: Color32,
        height: f32,
        hover: &str,
    ) -> bool {
        let name = match self.cfg.alias(&f.id) {
            Some(a) => format!("{a}  ({})", f.name),
            None => f.name.clone(),
        };
        let text = format!(
            "{} {}    {}    {}",
            if f.likely { "★" } else { "  " },
            name,
            f.id,
            f.rssi.map(|r| format!("{r} dBm")).unwrap_or_default()
        );
        let color = if f.likely { TEXT } else { MUTED };
        ui.horizontal(|ui| {
            let edit_w = 40.0;
            let w = (ui.available_width() - edit_w - ui.spacing().item_spacing.x).max(100.0);
            let b = egui::Button::new(RichText::new(text).size(15.0).color(color))
                .fill(fill)
                .min_size(Vec2::new(w, height));
            let clicked = ui.add(b).on_hover_text(hover).clicked();
            let r = egui::Button::new(RichText::new("✏").size(15.0))
                .fill(CARD_HI)
                .min_size(Vec2::new(edit_w, height));
            if ui.add(r).on_hover_text("Rename this device").clicked() {
                let current = self.cfg.alias(&f.id).unwrap_or_default().to_string();
                self.renaming = Some((f.id.clone(), f.name.clone(), current));
            }
            clicked
        })
        .inner
    }

    fn rename_window(&mut self, ctx: &egui::Context) {
        let Some((id, original, mut text)) = self.renaming.take() else {
            return;
        };
        let mut done = None;
        egui::Window::new("Rename device")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_max_width(360.0);
                ui.label(
                    RichText::new(format!("{original}  ·  {id}"))
                        .size(13.0)
                        .color(MUTED),
                );
                ui.add_space(6.0);
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut text)
                        .hint_text(original.as_str())
                        .desired_width(320.0),
                );
                resp.request_focus();
                let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                ui.label(
                    RichText::new("The name is saved for this device's address. Leave it empty to use the original name.")
                        .size(12.0)
                        .color(MUTED),
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if enter
                        || ui
                            .add(
                                egui::Button::new(RichText::new("Save").strong().color(Color32::BLACK))
                                    .fill(GREEN),
                            )
                            .clicked()
                    {
                        done = Some(Some(text.clone()));
                    }
                    if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        done = Some(None);
                    }
                });
            });
        match done {
            None => self.renaming = Some((id, original, text)),
            Some(None) => {}
            Some(Some(alias)) => {
                self.cfg.set_alias(&id, &alias);
                save_config(&self.cfg);
                // Refresh labels of devices already in use
                if self.cfg.id.as_deref() == Some(id.as_str()) {
                    let name = self.cfg.name.clone().unwrap_or_default();
                    self.device_label = self.station_label(&id, &name);
                    self.monitor
                        .set_label(Source::Battery, &self.cfg.display_name(&id, &name));
                }
                if self.cfg.gen_id.as_deref() == Some(id.as_str()) {
                    self.gen_label = self.gen_display_label();
                    self.monitor.set_label(Source::Fuel, &self.gen_label);
                }
            }
        }
    }
}

// --------------------------------------------------------------------------- widgets
fn card(ui: &mut egui::Ui, size: Vec2, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::default()
        .fill(CARD)
        .corner_radius(CornerRadius::same(12))
        .inner_margin(18)
        .show(ui, |ui| {
            let inner = (size - Vec2::splat(36.0)).max(Vec2::splat(40.0));
            ui.set_min_size(inner);
            ui.set_max_size(inner);
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_min_size(inner);
                add(ui);
            });
        });
}

fn battery_ring(ui: &mut egui::Ui, size: f32, pct: Option<f32>, sub: &str) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let painter = ui.painter_at(rect.expand(2.0));
    let c = rect.center();
    let w = size * 0.07;
    let r = size / 2.0 - w;
    painter.circle_stroke(c, r, Stroke::new(w, CARD_HI));
    if let Some(pct) = pct {
        let color = if pct > 50.0 {
            GREEN
        } else if pct > 20.0 {
            AMBER
        } else {
            RED
        };
        let frac = (pct / 100.0).clamp(0.0, 1.0);
        let n = (120.0 * frac).ceil().max(2.0) as usize;
        let pts: Vec<Pos2> = (0..=n)
            .map(|i| {
                let a = -std::f32::consts::FRAC_PI_2
                    + std::f32::consts::TAU * frac * i as f32 / n as f32;
                c + r * Vec2::angled(a)
            })
            .collect();
        painter.add(egui::Shape::line(pts, Stroke::new(w, color)));
    }
    let txt = pct
        .map(|p| format!("{p:.0}%"))
        .unwrap_or_else(|| "--%".into());
    painter.text(
        c - Vec2::new(0.0, size * 0.05),
        Align2::CENTER_CENTER,
        txt,
        FontId::proportional(size * 0.2),
        TEXT,
    );
    painter.text(
        c + Vec2::new(0.0, size * 0.14),
        Align2::CENTER_CENTER,
        sub,
        FontId::proportional(14.0),
        MUTED,
    );
}

/// iOS-style switch. Returns true when clicked.
fn toggle(ui: &mut egui::Ui, on: bool, pending: bool) -> bool {
    let size = Vec2::new(50.0, 28.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let t = ui.ctx().animate_bool(resp.id, on);
    let fill = if pending {
        AMBER
    } else {
        Color32::from_rgb(0x3a, 0x3f, 0x48).lerp_to_gamma(GREEN, t)
    };
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(14), fill);
    let x = egui::lerp(rect.left() + 14.0..=rect.right() - 14.0, t);
    painter.circle_filled(Pos2::new(x, rect.center().y), 11.0, Color32::WHITE);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

fn switch_row(ui: &mut egui::Ui, name: &str, size: f32, on: bool, pending: bool) -> bool {
    ui.horizontal(|ui| {
        ui.set_min_height(32.0);
        ui.label(RichText::new(name).size(size).color(TEXT));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            toggle(ui, on, pending)
        })
        .inner
    })
    .inner
}

/// Returns Some(value) when the user lets go of the slider.
fn limit_slider(
    ui: &mut egui::Ui,
    name: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    width: f32,
) -> Option<f32> {
    ui.horizontal(|ui| {
        ui.label(RichText::new(name).size(15.0).color(TEXT));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new(format!("{:.0}%", value))
                    .size(14.0)
                    .color(MUTED),
            );
        });
    });
    ui.spacing_mut().slider_width = (width - 8.0).max(60.0);
    let r = ui.add(
        egui::Slider::new(value, range)
            .step_by(1.0)
            .show_value(false),
    );
    ui.add_space(6.0);
    (r.drag_stopped() || (r.changed() && !r.dragged())).then_some(value.round())
}

// --------------------------------------------------------------------------- main
fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().collect();
    let demo = args.iter().any(|a| a == "--demo");
    let debug = args.iter().any(|a| a == "--debug");
    env_logger::Builder::from_default_env()
        .filter_level(if debug {
            log::LevelFilter::Debug
        } else {
            log::LevelFilter::Info
        })
        .filter_module("btleplug", log::LevelFilter::Warn)
        .filter_module("zbus", log::LevelFilter::Warn)
        .filter_module("tracing", log::LevelFilter::Warn)
        .init();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Fossibot Desktop")
            .with_inner_size([940.0, 680.0])
            .with_min_inner_size([860.0, 660.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Fossibot Desktop",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(cc, demo)))),
    )
}
