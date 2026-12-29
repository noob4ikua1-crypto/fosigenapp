//! Fossibot Desktop: a BrightEMS-style control panel for Fossibot power stations.
//!
//!   fossibot-desktop            real station over Bluetooth
//!   fossibot-desktop --demo     simulated station, no Bluetooth needed
//!   fossibot-desktop --debug    log raw Bluetooth frames to the terminal
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod ble;
mod demo;
mod gen_ble;
mod gen_ui;
mod protocol;
mod theme;
mod tuya;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Vec2};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::UnboundedSender;

use ble::{Command, Event, Found, Target};
use protocol::{self as p, Settings, Status, LIGHT_MODES};
use theme::{
    card, card_title, dialog, dot, dot_legend, figure, level_ring, limit_slider, list_row, medium,
    primary_button, reading, switch_row, text, AMBER, BG, BODY, GAP, GREEN, META, MUTED,
    PAGE_MARGIN, RED, SECONDARY, TEXT, TITLE,
};
use tuya::GenStatus;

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
}

impl View {
    fn is_generator(self) -> bool {
        matches!(self, View::GenDashboard | View::GenSetup)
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
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, demo: bool) -> Self {
        theme::install(&cc.egui_ctx);

        let (etx, erx) = std_mpsc::channel();
        let ctx = cc.egui_ctx.clone();
        let tx = ble::spawn(etx, move || ctx.request_repaint());
        let cfg = load_config();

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
            cfg,
        };
        if demo {
            app.gen_label = "Demo MXR4000GT".into();
            let _ = app.tx.send(Command::GenDemo);
        } else if app.cfg.gen_ready() {
            app.gen_label = app.gen_display_label();
            app.gen_connect();
            app.view = View::Dashboard;
        }
        if demo {
            app.device_label = "Demo F2400".into();
            let _ = app.tx.send(Command::Demo);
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
        let _ = self.tx.send(Command::Connect { id, name });
        self.view = View::Dashboard;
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
            .inner_margin(PAGE_MARGIN)
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                self.header(ui);
                ui.add_space(GAP);
                match self.view {
                    View::Dashboard => self.dashboard(ui),
                    View::Devices => self.devices(ui),
                    View::GenDashboard => self.gen_dashboard(ui),
                    View::GenSetup => self.gen_setup(ui),
                }
            });

        self.rename_window(&ctx);

        if let Some(err) = self.error.clone() {
            dialog(&ctx, "Problem", |ui| {
                ui.label(err);
                ui.add_space(16.0);
                if ui.button("OK").clicked() {
                    self.error = None;
                }
            });
        }
        // A mouse click should not leave the keyboard focus ring behind
        if ctx.input(|i| i.pointer.any_click()) && !ctx.egui_wants_keyboard_input() {
            ctx.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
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
            ui.label(medium("Fossibot Desktop", TITLE, TEXT));
            ui.add_space(16.0);
            let gen_tab = self.view.is_generator();
            for (name, is_gen) in [("Power station", false), ("Generator", true)] {
                let selected = gen_tab == is_gen;
                let b = egui::Button::new(text(name, BODY, if selected { TEXT } else { MUTED }))
                    .selected(false)
                    .frame_when_inactive(selected)
                    .min_size(Vec2::new(120.0, 32.0));
                if ui.add(b).clicked() && !selected {
                    self.view = match (is_gen, self.cfg.gen_ready() || self.gen_status.is_some()) {
                        (false, _) => View::Dashboard,
                        (true, true) => View::GenDashboard,
                        (true, false) => {
                            self.gen_open_setup();
                            View::GenSetup
                        }
                    };
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (label, state) = match self.view {
                    View::Devices | View::GenSetup => ("Back", None),
                    View::Dashboard => ("Devices…", Some(self.conn_state.clone())),
                    View::GenDashboard => ("Setup…", Some(self.gen_state.clone())),
                };
                let btn = egui::Button::new(label).min_size(Vec2::new(88.0, 32.0));
                if ui.add(btn).clicked() {
                    match self.view {
                        View::Devices => self.view = View::Dashboard,
                        View::GenSetup => self.view = View::GenDashboard,
                        View::Dashboard => self.open_devices(),
                        View::GenDashboard => self.gen_open_setup(),
                    }
                }
                if let Some(s) = state {
                    ui.add_space(8.0);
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
                    ui.label(text(short, BODY, SECONDARY)).on_hover_text(s);
                    dot(ui, color);
                }
            });
        });
    }

    fn dashboard(&mut self, ui: &mut egui::Ui) {
        let avail = ui.available_size().max(Vec2::new(812.0, 552.0));
        let col_w = (avail.x - 2.0 * GAP) / 3.0;
        let top_h = ((avail.y - GAP) * 0.36).max(200.0);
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
        card_title(ui, "Battery");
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
        let extras: Vec<(i32, f32)> = self
            .status
            .iter()
            .flat_map(|s| [(1, s.extra1_percent), (2, s.extra2_percent)])
            .filter_map(|(i, v)| Some((i, v?)))
            .collect();
        level_column(ui, &self.device_label, |ui, size| {
            level_ring(ui, size, pct, sub);
            ui.add_space(12.0);
            ui.label(text(time, TITLE, TEXT));
            for (i, v) in extras {
                ui.add_space(4.0);
                ui.label(text(format!("Extra battery {i}: {v:.0}%"), BODY, SECONDARY));
            }
        });
    }

    fn power_card(&mut self, ui: &mut egui::Ui) {
        let have = self.status.is_some();
        let s = self.status.clone().unwrap_or_default();
        let watts = |w: String| if have { format!("{w} W") } else { "—".into() };
        ui.spacing_mut().item_spacing.x = 40.0;
        ui.columns_const(|[left, right]| {
            left.spacing_mut().item_spacing.x = 8.0;
            right.spacing_mut().item_spacing.x = 8.0;

            figure(left, "Input", watts(s.input_w.to_string()));
            reading(left, "AC", watts(s.ac_input_w.to_string()));
            reading(left, "Solar/DC", watts(s.dc_input_w.to_string()));
            if s.charge_level_w > 0 {
                reading(left, "AC charge level", watts(s.charge_level_w.to_string()));
            }

            figure(right, "Output", watts(s.output_w.to_string()));
            let ac = if !have {
                "—".into()
            } else if s.ac_on {
                format!("{:.0} V, {:.0} Hz", s.ac_out_voltage, s.ac_out_freq)
            } else {
                "Off".into()
            };
            reading(right, "AC", ac);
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
            reading(right, "USB", usb);
        });
    }

    fn outputs_card(&mut self, ui: &mut egui::Ui) {
        card_title(ui, "Outputs");
        let s = self.status.clone().unwrap_or_default();
        for (name, reg, actual) in [
            ("AC", p::REG_AC, s.ac_on),
            ("DC 12V", p::REG_DC, s.dc_on),
            ("USB", p::REG_USB, s.usb_on),
            ("Light", p::REG_LIGHT, s.light_on),
        ] {
            let (on, pending) = self.switch_state(reg, actual);
            if switch_row(ui, name, on, pending) {
                self.write(reg, if on { 0 } else { 1 });
            }
        }
        ui.horizontal(|ui| {
            ui.set_min_height(40.0);
            ui.label(text("Light mode", BODY, TEXT));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut mode = self.settings.as_ref().map(|s| s.light_mode).unwrap_or(0);
                let before = mode;
                egui::ComboBox::from_id_salt("light_mode")
                    .width(112.0)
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
        card_title(ui, "Settings");
        let st = self.settings.clone().unwrap_or_default();
        for (name, reg, actual) in [
            ("AC silent charging", p::REG_AC_SILENT, st.ac_silent),
            ("Key sound", p::REG_KEY_SOUND, st.key_sound),
        ] {
            let (on, pending) = self.switch_state(reg, actual);
            if switch_row(ui, name, on, pending) {
                self.write(reg, if on { 0 } else { 1 });
            }
        }
        if let Some(v) = limit_slider(ui, "Charge limit", &mut self.charge_limit, 10.0..=100.0) {
            self.write(p::REG_CHARGE_LIMIT, (v * 10.0) as u16);
        }
        if let Some(v) = limit_slider(ui, "Discharge limit", &mut self.discharge_limit, 0.0..=50.0)
        {
            self.write(p::REG_DISCHARGE_LIMIT, (v * 10.0) as u16);
        }
    }

    fn devices(&mut self, ui: &mut egui::Ui) {
        let size = ui.available_size();
        card(ui, size, |ui| {
            ui.label(medium("Find your power station", TITLE, TEXT));
            ui.add_space(4.0);
            ui.label("Turn on Bluetooth and close the BrightEMS app on your phone: the station accepts only one Bluetooth connection at a time.");
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                let scan = ui.add_enabled(
                    !self.scanning,
                    egui::Button::new(if self.scanning {
                        "Scanning…"
                    } else {
                        "Scan again"
                    }),
                );
                if scan.clicked() {
                    self.open_devices();
                }
                ui.checkbox(&mut self.show_all, "Show all devices");
                if self.scanning {
                    ui.spinner();
                }
            });
            ui.add_space(16.0);
            if !self.scanning && self.found.is_empty() {
                ui.label("Nothing found yet. Move closer to the station, or tick \"Show all devices\" and scan again.");
            }
            let mut chosen = None;
            egui::ScrollArea::vertical().show(ui, |ui| {
                for f in self.found.clone() {
                    if self.device_row(ui, &f, false, "Click to connect") {
                        chosen = Some((f.id.clone(), f.name.clone()));
                    }
                }
                if !self.found.is_empty() {
                    dot_legend(ui, "Looks like a BrightEMS station");
                }
            });
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                if ui.link("No station handy? Try the demo").clicked() {
                    self.device_label = "Demo F2400".into();
                    let _ = self.tx.send(Command::Demo);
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
        selected: bool,
        hover: &str,
    ) -> bool {
        let name = match self.cfg.alias(&f.id) {
            Some(a) => format!("{a} ({})", f.name),
            None => f.name.clone(),
        };
        let signal = f.rssi.map(|r| format!("{r} dBm")).unwrap_or_default();
        let clicked = ui
            .horizontal(|ui| {
                let rename_w = 80.0;
                let w = (ui.available_width() - rename_w - ui.spacing().item_spacing.x).max(100.0);
                let clicked = list_row(ui, w, &name, &f.id, &signal, f.likely, selected)
                    .on_hover_text(hover)
                    .clicked();
                let rename = egui::Button::new("Rename").min_size(Vec2::new(rename_w, 40.0));
                if ui.add(rename).clicked() {
                    let current = self.cfg.alias(&f.id).unwrap_or_default().to_string();
                    self.renaming = Some((f.id.clone(), f.name.clone(), current));
                }
                clicked
            })
            .inner;
        ui.add_space(8.0);
        clicked
    }

    fn rename_window(&mut self, ctx: &egui::Context) {
        let Some((id, original, mut text_value)) = self.renaming.take() else {
            return;
        };
        let mut done = None;
        dialog(ctx, "Rename device", |ui| {
            ui.label(text(format!("{original}  ·  {id}"), BODY, MUTED));
            ui.add_space(16.0);
            let resp = ui.add(
                egui::TextEdit::singleline(&mut text_value)
                    .hint_text(original.as_str())
                    .desired_width(f32::INFINITY),
            );
            resp.request_focus();
            let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.add_space(8.0);
            ui.label(text(
                "The name is saved for this device's address. Leave it empty to use the original name.",
                META,
                MUTED,
            ));
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                if enter || primary_button(ui, "Save", Vec2::new(80.0, 32.0), true).clicked() {
                    done = Some(Some(text_value.clone()));
                }
                if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    done = Some(None);
                }
            });
        });
        match done {
            None => self.renaming = Some((id, original, text_value)),
            Some(None) => {}
            Some(Some(alias)) => {
                self.cfg.set_alias(&id, &alias);
                save_config(&self.cfg);
                // Refresh labels of devices already in use
                if self.cfg.id.as_deref() == Some(id.as_str()) {
                    let name = self.cfg.name.clone().unwrap_or_default();
                    self.device_label = self.station_label(&id, &name);
                }
                if self.cfg.gen_id.as_deref() == Some(id.as_str()) {
                    self.gen_label = self.gen_display_label();
                }
            }
        }
    }
}

/// The left column of both dashboards: a ring centered in the card, the device below.
pub(crate) fn level_column(ui: &mut egui::Ui, device: &str, add: impl FnOnce(&mut egui::Ui, f32)) {
    let ring = ui.available_width().min(240.0);
    // Room for the ring, one line under it and the device name at the bottom
    let spare = ui.available_height() - ring - 72.0;
    ui.add_space((spare / 2.0).max(8.0));
    ui.vertical_centered(|ui| add(ui, ring));
    ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
        ui.label(text(device, META, MUTED));
    });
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
