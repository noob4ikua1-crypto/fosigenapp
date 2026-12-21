//! Generator tab: dashboard and setup screens.

use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Color32, RichText, Vec2};

use crate::ble::{Command, Target};
use crate::tuya::{dp, Credentials, DpValue};
use crate::{
    battery_ring, card, save_config, switch_row, App, View, AMBER, BLUE, CARD_HI, GAP, GREEN,
    MUTED, RED, TEXT,
};

const START_WAIT: Duration = Duration::from_secs(20);

fn fmt_hm(min: Option<i64>) -> String {
    match min {
        Some(m) if m >= 0 => format!("{} h {:02} min", m / 60, m % 60),
        _ => "—".into(),
    }
}

fn opt<T: std::fmt::Display>(v: Option<T>, unit: &str) -> String {
    v.map(|x| format!("{x}{unit}"))
        .unwrap_or_else(|| "—".into())
}

impl App {
    pub(crate) fn gen_connect(&mut self) {
        let creds = Credentials {
            local_key: self.cfg.gen_local_key.trim().to_string(),
            uuid: self.cfg.gen_uuid.trim().to_string(),
            device_id: self.cfg.gen_device_id.trim().to_string(),
        };
        if let Err(e) = creds.validate() {
            self.error = Some(e);
            return;
        }
        let Some(id) = self.cfg.gen_id.clone() else {
            self.error = Some("Pick your generator from the list first.".into());
            return;
        };
        save_config(&self.cfg);
        self.gen_status = None;
        let _ = self.tx.send(Command::GenConnect { id, creds });
        self.view = View::GenDashboard;
    }

    pub(crate) fn gen_open_setup(&mut self) {
        self.view = View::GenSetup;
        self.gen_found.clear();
        let _ = self.tx.send(Command::Scan {
            target: Target::Generator,
            show_all: self.show_all,
        });
    }

    fn gen_set(&mut self, id: u8, on: bool) {
        self.gen_pending.insert(id, (on, Instant::now()));
        let _ = self.tx.send(Command::GenSet {
            dp: id,
            value: DpValue::Bool(on),
        });
    }

    /// (shown value, waiting for confirmation)
    fn gen_switch(&self, id: u8, actual: Option<bool>) -> (bool, bool) {
        let limit = if id == dp::SWITCH {
            START_WAIT
        } else {
            Duration::from_millis(3000)
        };
        match self.gen_pending.get(&id) {
            Some(&(v, t)) if t.elapsed() < limit && actual != Some(v) => (v, true),
            _ => (actual.unwrap_or(false), false),
        }
    }

    pub(crate) fn gen_dashboard(&mut self, ui: &mut egui::Ui) {
        let avail = ui.available_size().max(Vec2::new(820.0, 560.0));
        let col_w = (avail.x - 2.0 * GAP) / 3.0;
        let top_h = ((avail.y - GAP) * 0.36).max(190.0);
        let row_h = avail.y - GAP - top_h;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(GAP);
            card(ui, Vec2::new(col_w, avail.y), |ui| self.gen_fuel_card(ui));
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(GAP);
                card(ui, Vec2::new(2.0 * col_w + GAP, top_h), |ui| {
                    self.gen_power_card(ui)
                });
                ui.horizontal_top(|ui| {
                    card(ui, Vec2::new(col_w, row_h), |ui| self.gen_control_card(ui));
                    card(ui, Vec2::new(col_w, row_h), |ui| self.gen_info_card(ui));
                });
            });
        });
        self.gen_confirm_window(ui.ctx());
        if !self.gen_pending.is_empty() {
            ui.ctx().request_repaint_after(Duration::from_millis(300));
        }
    }

    fn gen_fuel_card(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Fuel").size(15.0).color(MUTED));
        let s = self.gen_status.clone().unwrap_or_default();
        ui.add_space(12.0);
        ui.vertical_centered(|ui| {
            let size = ui.available_width().min(240.0);
            let state = if self.gen_status.is_some() {
                s.state_text()
            } else {
                ""
            };
            battery_ring(ui, size, s.fuel_percent.map(|f| f as f32), state);
            ui.add_space(10.0);
            let (txt, color) = match s.state {
                Some(2) => ("⚠ Protection mode", RED),
                _ if s.running == Some(true) => ("Engine running", GREEN),
                _ if self.gen_status.is_some() => ("Engine stopped", MUTED),
                _ => ("", MUTED),
            };
            ui.label(RichText::new(txt).size(16.0).color(color));
            if s.oil_change_due == Some(true) {
                ui.label(RichText::new("Oil change due").size(13.0).color(AMBER));
            }
        });
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
            ui.label(RichText::new(&self.gen_label).size(12.0).color(MUTED));
        });
    }

    fn gen_power_card(&mut self, ui: &mut egui::Ui) {
        let s = self.gen_status.clone().unwrap_or_default();
        ui.columns_const(|[left, right]| {
            left.label(RichText::new("Output").size(15.0).color(MUTED));
            left.label(
                RichText::new(opt(s.power_w, " W"))
                    .size(44.0)
                    .strong()
                    .color(AMBER),
            );
            left.label(
                RichText::new(format!(
                    "Voltage: {}\nFrequency: {}",
                    opt(s.voltage, " V"),
                    opt(s.frequency, " Hz")
                ))
                .size(13.0)
                .color(MUTED),
            );
            right.label(RichText::new("This run").size(15.0).color(MUTED));
            right.label(
                RichText::new(fmt_hm(s.run_minutes))
                    .size(44.0)
                    .strong()
                    .color(BLUE),
            );
            right.label(
                RichText::new(format!("Total engine time: {}", fmt_hm(s.total_minutes)))
                    .size(13.0)
                    .color(MUTED),
            );
        });
    }

    fn gen_control_card(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Control").size(15.0).color(MUTED));
        ui.add_space(8.0);
        let s = self.gen_status.clone();
        let connected = self.gen_state == "Connected" && s.is_some();
        let running = s.as_ref().and_then(|s| s.running);
        let (shown, pending) = self.gen_switch(dp::SWITCH, running);
        let w = ui.available_width();

        let (label, fill) = match (shown, pending) {
            (true, true) => ("Starting…", AMBER),
            (false, true) => ("Stopping…", AMBER),
            (true, false) => ("■  Stop generator", RED),
            (false, false) => ("▶  Start generator", GREEN),
        };
        let can_start = self.cfg.gen_allow_remote_start;
        let enabled = connected && !pending && (shown || can_start);
        let btn = egui::Button::new(
            RichText::new(label)
                .size(17.0)
                .strong()
                .color(Color32::BLACK),
        )
        .fill(if enabled || pending { fill } else { CARD_HI })
        .min_size(Vec2::new(w, 46.0));
        let resp = ui.add_enabled(enabled, btn);
        if resp.clicked() {
            if shown {
                self.gen_set(dp::SWITCH, false);
            } else {
                self.gen_confirm_start = true;
            }
        }
        if !shown && !can_start && connected {
            ui.label(
                RichText::new("Remote start is locked. Turn it on below.")
                    .size(12.0)
                    .color(MUTED),
            );
        }
        ui.add_space(6.0);
        let (eco, eco_pending) = self.gen_switch(dp::ECO, s.as_ref().and_then(|s| s.eco));
        if switch_row(ui, "ECO mode", 17.0, eco, eco_pending) && connected {
            self.gen_set(dp::ECO, !eco);
        }
        ui.add_space(4.0);
        let mut allow = self.cfg.gen_allow_remote_start;
        if ui
            .checkbox(&mut allow, RichText::new("Allow remote start").size(14.0).color(TEXT))
            .on_hover_text("A running generator makes carbon monoxide. Only allow remote start if it always stands outdoors.")
            .changed()
        {
            self.cfg.gen_allow_remote_start = allow;
            save_config(&self.cfg);
        }
    }

    fn gen_info_card(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Details").size(15.0).color(MUTED));
        ui.add_space(8.0);
        let s = self.gen_status.clone().unwrap_or_default();
        let mut rows: Vec<(&str, String)> = vec![(
            "Status",
            if self.gen_status.is_some() {
                s.state_text().into()
            } else {
                "—".into()
            },
        )];
        if let Some(r) = s.rpm {
            rows.push(("Engine speed", format!("{r} rpm")));
        }
        if let Some(b) = s.battery_percent {
            rows.push(("Starter battery", format!("{b}%")));
        }
        rows.push((
            "Serial number",
            s.serial.clone().unwrap_or_else(|| "—".into()),
        ));
        for (k, v) in rows {
            ui.horizontal(|ui| {
                ui.label(RichText::new(k).size(14.0).color(MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(v).size(14.0).color(TEXT));
                });
            });
            ui.add_space(4.0);
        }
        ui.add_space(6.0);
        let faults = s.faults();
        if faults.is_empty() {
            if self.gen_status.is_some() {
                ui.label(RichText::new("✔ No faults").size(14.0).color(GREEN));
            }
        } else {
            ui.label(RichText::new("Faults").size(14.0).color(RED));
            for f in faults {
                ui.label(RichText::new(format!("• {f}")).size(13.0).color(RED));
            }
        }
    }

    fn gen_confirm_window(&mut self, ctx: &egui::Context) {
        if !self.gen_confirm_start {
            return;
        }
        egui::Window::new("Start the generator?")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_max_width(360.0);
                ui.label("Only start the generator if it is outdoors, well away from windows, doors and vents. Its exhaust contains carbon monoxide.");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new(RichText::new("Start").strong().color(Color32::BLACK)).fill(GREEN)).clicked() {
                        self.gen_confirm_start = false;
                        self.gen_set(dp::SWITCH, true);
                    }
                    if ui.button("Cancel").clicked() {
                        self.gen_confirm_start = false;
                    }
                });
            });
    }

    pub(crate) fn gen_setup(&mut self, ui: &mut egui::Ui) {
        let size = ui.available_size();
        card(ui, size, |ui| {
            ui.label(
                RichText::new("Connect your generator")
                    .size(18.0)
                    .strong()
                    .color(TEXT),
            );
            ui.label(
                RichText::new(
                    "The generator encrypts its Bluetooth link with a per-device key. Get the local key, UUID and Device ID \
                     once from the Tuya developer platform (see the README), then enter them here. \
                     Close the phone app first: the generator accepts only one Bluetooth connection.",
                )
                .size(13.0)
                .color(MUTED),
            );
            ui.add_space(12.0);
            egui::Grid::new("gen_creds")
                .num_columns(2)
                .spacing([12.0, 10.0])
                .show(ui, |ui| {
                    ui.label(RichText::new("Local key").size(14.0));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.cfg.gen_local_key)
                            .password(!self.gen_show_key)
                            .desired_width(300.0),
                    );
                    ui.end_row();
                    ui.label("");
                    ui.checkbox(&mut self.gen_show_key, "Show key");
                    ui.end_row();
                    ui.label(RichText::new("UUID").size(14.0));
                    ui.add(egui::TextEdit::singleline(&mut self.cfg.gen_uuid).desired_width(300.0));
                    ui.end_row();
                    ui.label(RichText::new("Device ID").size(14.0));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.cfg.gen_device_id)
                            .desired_width(300.0),
                    );
                    ui.end_row();
                });
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Generator").size(15.0).strong());
                let scan = ui.add_enabled(
                    !self.scanning,
                    egui::Button::new(if self.scanning {
                        "Scanning…"
                    } else {
                        "Scan again"
                    }),
                );
                if scan.clicked() {
                    self.gen_open_setup();
                }
                ui.checkbox(&mut self.show_all, "Show all devices");
                if self.scanning {
                    ui.spinner();
                }
            });
            ui.add_space(6.0);
            let list_h = (ui.available_height() - 80.0).max(60.0);
            egui::ScrollArea::vertical().max_height(list_h).show(ui, |ui| {
                if !self.scanning && self.gen_found.is_empty() {
                    ui.label(RichText::new("Nothing found yet. Switch the generator's main switch on and scan again.").color(MUTED));
                }
                for f in self.gen_found.clone() {
                    let selected = self.cfg.gen_id.as_deref() == Some(&f.id);
                    let text = format!(
                        "{} {}    {}    {}",
                        if f.likely { "★" } else { "  " },
                        f.name,
                        f.id,
                        f.rssi.map(|r| format!("{r} dBm")).unwrap_or_default()
                    );
                    let b = egui::Button::new(RichText::new(text).size(15.0).color(if f.likely { TEXT } else { MUTED }))
                        .fill(if selected { BLUE.gamma_multiply(0.45) } else { CARD_HI })
                        .min_size(Vec2::new(ui.available_width(), 36.0));
                    if ui.add(b).clicked() {
                        self.cfg.gen_id = Some(f.id.clone());
                        self.cfg.gen_name = Some(f.name.clone());
                    }
                }
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let ready = self.cfg.gen_id.is_some();
                let btn = egui::Button::new(
                    RichText::new("Connect")
                        .size(15.0)
                        .strong()
                        .color(Color32::BLACK),
                )
                .fill(if ready { GREEN } else { CARD_HI })
                .min_size(Vec2::new(120.0, 34.0));
                if ui.add_enabled(ready, btn).clicked() {
                    self.gen_label = self.cfg.gen_name.clone().unwrap_or_default();
                    self.gen_connect();
                }
                if let Some(n) = &self.cfg.gen_name {
                    ui.label(RichText::new(format!("Selected: {n}")).color(MUTED));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.link("No generator handy? Try the demo").clicked() {
                        self.gen_label = "Demo MXR4000GT".into();
                        let _ = self.tx.send(Command::GenDemo);
                        self.view = View::GenDashboard;
                    }
                });
            });
        });
    }
}
