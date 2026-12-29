//! Generator tab: dashboard and setup screens.

use std::time::{Duration, Instant};

use eframe::egui::{self, Vec2};

use crate::ble::{Command, Target};
use crate::theme::{
    action_button, card, card_title, dialog, dot_legend, figure, level_ring, medium,
    primary_button, reading, switch_row, text, AMBER, BG, BODY, GAP, META, MUTED, RED, TEXT, TITLE,
};
use crate::tuya::{dp, Credentials, DpValue};
use crate::{level_column, save_config, App, View};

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
        let avail = ui.available_size().max(Vec2::new(812.0, 552.0));
        let col_w = (avail.x - 2.0 * GAP) / 3.0;
        let top_h = ((avail.y - GAP) * 0.36).max(200.0);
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
        card_title(ui, "Fuel");
        let s = self.gen_status.clone().unwrap_or_default();
        let protection = s.state == Some(2);
        // Protection mode is spelled out in red under the ring instead
        let state = if self.gen_status.is_some() && !protection {
            s.state_text()
        } else {
            ""
        };
        level_column(ui, &self.gen_label, |ui, size| {
            level_ring(ui, size, s.fuel_percent.map(|f| f as f32), state);
            ui.add_space(12.0);
            if protection {
                ui.label(medium("Protection mode", TITLE, RED));
            }
            if s.oil_change_due == Some(true) {
                ui.label(text("Oil change due", BODY, AMBER));
            }
        });
    }

    fn gen_power_card(&mut self, ui: &mut egui::Ui) {
        let s = self.gen_status.clone().unwrap_or_default();
        ui.spacing_mut().item_spacing.x = 40.0;
        ui.columns_const(|[left, right]| {
            left.spacing_mut().item_spacing.x = 8.0;
            right.spacing_mut().item_spacing.x = 8.0;
            figure(left, "Output", opt(s.power_w, " W"));
            reading(left, "Voltage", opt(s.voltage, " V"));
            reading(left, "Frequency", opt(s.frequency, " Hz"));
            figure(right, "This run", fmt_hm(s.run_minutes));
            reading(right, "Total engine time", fmt_hm(s.total_minutes));
        });
    }

    fn gen_control_card(&mut self, ui: &mut egui::Ui) {
        card_title(ui, "Control");
        let s = self.gen_status.clone();
        let connected = self.gen_state == "Connected" && s.is_some();
        let running = s.as_ref().and_then(|s| s.running);
        let (shown, pending) = self.gen_switch(dp::SWITCH, running);
        let can_start = self.cfg.gen_allow_remote_start;
        let enabled = connected && !pending && (shown || can_start);
        let size = Vec2::new(ui.available_width(), 44.0);
        let resp = match (shown, pending) {
            (true, true) => action_button(ui, "Starting…", size, false, BG, AMBER),
            (false, true) => action_button(ui, "Stopping…", size, false, BG, AMBER),
            (true, false) if enabled => action_button(ui, "Stop generator", size, true, RED, BG),
            (true, false) => primary_button(ui, "Stop generator", size, false),
            (false, false) => primary_button(ui, "Start generator", size, enabled),
        };
        if resp.clicked() {
            if shown {
                self.gen_set(dp::SWITCH, false);
            } else {
                self.gen_confirm_start = true;
            }
        }
        if !shown && !can_start && connected {
            ui.add_space(8.0);
            ui.label(text(
                "Remote start is locked. Turn it on below.",
                META,
                MUTED,
            ));
        }
        ui.add_space(8.0);
        let (eco, eco_pending) = self.gen_switch(dp::ECO, s.as_ref().and_then(|s| s.eco));
        if switch_row(ui, "ECO mode", eco, eco_pending) && connected {
            self.gen_set(dp::ECO, !eco);
        }
        let mut allow = self.cfg.gen_allow_remote_start;
        if ui
            .checkbox(&mut allow, "Allow remote start")
            .on_hover_text("A running generator makes carbon monoxide. Only allow remote start if it always stands outdoors.")
            .changed()
        {
            self.cfg.gen_allow_remote_start = allow;
            save_config(&self.cfg);
        }
    }

    fn gen_info_card(&mut self, ui: &mut egui::Ui) {
        card_title(ui, "Details");
        let s = self.gen_status.clone().unwrap_or_default();
        if let Some(r) = s.rpm {
            reading(ui, "Engine speed", format!("{r} rpm"));
        }
        if let Some(b) = s.battery_percent {
            reading(ui, "Starter battery", format!("{b}%"));
        }
        reading(ui, "Serial number", opt(s.serial.clone(), ""));
        let faults = s.faults();
        if faults.is_empty() {
            let none = if self.gen_status.is_some() {
                "None"
            } else {
                "—"
            };
            reading(ui, "Faults", none);
        } else {
            ui.add_space(8.0);
            ui.label(medium("Faults", BODY, RED));
            for f in faults {
                ui.add_space(4.0);
                ui.label(text(f, BODY, TEXT));
            }
        }
    }

    fn gen_confirm_window(&mut self, ctx: &egui::Context) {
        if !self.gen_confirm_start {
            return;
        }
        dialog(ctx, "Start the generator?", |ui| {
            ui.label("Only start the generator if it is outdoors, well away from windows, doors and vents. Its exhaust contains carbon monoxide.");
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                if primary_button(ui, "Start", Vec2::new(80.0, 32.0), true).clicked() {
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
            ui.label(medium("Connect your generator", TITLE, TEXT));
            ui.add_space(4.0);
            ui.label(
                "The generator encrypts its Bluetooth link with a per-device key. Get the local key, UUID and Device ID \
                 once from the Tuya developer platform (see the README), then enter them here. \
                 Close the phone app first: the generator accepts only one Bluetooth connection.",
            );
            ui.add_space(16.0);
            egui::Grid::new("gen_creds")
                .num_columns(2)
                .spacing([16.0, 8.0])
                .show(ui, |ui| {
                    ui.label("Local key");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.cfg.gen_local_key)
                            .password(!self.gen_show_key)
                            .desired_width(320.0),
                    );
                    ui.end_row();
                    ui.label("");
                    ui.checkbox(&mut self.gen_show_key, "Show key");
                    ui.end_row();
                    ui.label("UUID");
                    ui.add(egui::TextEdit::singleline(&mut self.cfg.gen_uuid).desired_width(320.0));
                    ui.end_row();
                    ui.label("Device ID");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.cfg.gen_device_id)
                            .desired_width(320.0),
                    );
                    ui.end_row();
                });
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                ui.label(medium("Generator", BODY, TEXT));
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
            ui.add_space(8.0);
            let list_h = (ui.available_height() - 80.0).max(60.0);
            egui::ScrollArea::vertical().max_height(list_h).show(ui, |ui| {
                if !self.scanning && self.gen_found.is_empty() {
                    ui.label("Nothing found yet. Switch the generator's main switch on and scan again.");
                }
                for f in self.gen_found.clone() {
                    let selected = self.cfg.gen_id.as_deref() == Some(&f.id);
                    if self.device_row(ui, &f, selected, "Click to select") {
                        self.cfg.gen_id = Some(f.id.clone());
                        self.cfg.gen_name = Some(f.name.clone());
                    }
                }
                if self.gen_found.iter().any(|f| f.likely) {
                    dot_legend(ui, "Looks like a generator");
                }
            });
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                let ready = self.cfg.gen_id.is_some();
                if primary_button(ui, "Connect", Vec2::new(120.0, 32.0), ready).clicked() {
                    self.gen_label = self.gen_display_label();
                    self.gen_connect();
                }
                if self.cfg.gen_id.is_some() {
                    let n = self.gen_display_label();
                    ui.label(format!("Selected: {n}"));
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
