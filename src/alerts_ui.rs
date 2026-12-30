//! Alerts tab: which levels to watch and where to send the notification.

use eframe::egui::{self, Color32, RichText, Vec2};

use crate::alerts::{self, Rule, Source, When};
use crate::ble::Command;
use crate::{card, switch_row, toggle, App, AMBER, CARD_HI, GAP, GREEN, MUTED, TEXT};

fn note(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(13.0).color(MUTED));
}

impl App {
    pub(crate) fn alerts_view(&mut self, ui: &mut egui::Ui) {
        let avail = ui.available_size().max(Vec2::new(820.0, 560.0));
        let left = (avail.x - GAP) * 0.56;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(GAP);
            card(ui, Vec2::new(left, avail.y), |ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(8.0);
                self.alert_rules_card(ui)
            });
            card(ui, Vec2::new(avail.x - GAP - left, avail.y), |ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(8.0);
                self.alert_delivery_card(ui)
            });
        });
    }

    fn alert_rules_card(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Notify me when").size(15.0).color(MUTED));
        ui.add_space(4.0);
        let mut remove = None;
        let list_h = (ui.available_height() - 110.0).max(80.0);
        egui::ScrollArea::vertical()
            .max_height(list_h)
            .show(ui, |ui| {
                if self.cfg.alerts.rules.is_empty() {
                    note(ui, "No alerts yet.");
                }
                for (i, r) in self.cfg.alerts.rules.iter_mut().enumerate() {
                    ui.push_id(i, |ui| {
                        if rule_row(ui, r) {
                            remove = Some(i);
                        }
                    });
                }
            });
        if let Some(i) = remove {
            self.cfg.alerts.rules.remove(i);
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            for (label, source) in [
                ("Add battery alert", Source::Battery),
                ("Add fuel alert", Source::Fuel),
            ] {
                let b = egui::Button::new(RichText::new(label).size(14.0))
                    .min_size(Vec2::new(140.0, 30.0));
                if ui.add(b).clicked() {
                    self.cfg
                        .alerts
                        .rules
                        .push(Rule::new(source, When::DropsTo, 10));
                }
            }
        });
        note(
            ui,
            "Each alert is sent once, and again only after the level has moved at least 3% back.",
        );
    }

    fn alert_delivery_card(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Send to").size(15.0).color(MUTED));
        let a = &mut self.cfg.alerts;
        if switch_row(ui, "This computer", 17.0, a.desktop, false) {
            a.desktop = !a.desktop;
        }
        if switch_row(ui, "Phone", 17.0, a.phone, false) {
            a.phone = !a.phone;
            if a.phone && a.topic.is_empty() {
                a.topic = alerts::random_topic().unwrap_or_default();
            }
        }
        if a.phone {
            note(
                ui,
                "1. Install the free ntfy app (Android or iPhone).\n\
                 2. In ntfy, subscribe to this topic:",
            );
            ui.horizontal(|ui| {
                let copy_w = 60.0;
                ui.add(
                    egui::TextEdit::singleline(&mut a.topic)
                        .desired_width(ui.available_width() - copy_w - 16.0),
                );
                if ui.button("Copy").clicked() {
                    ui.ctx().copy_text(a.topic.trim().to_string());
                }
            });
            note(
                ui,
                "Anyone who knows the topic can read your alerts, so keep it private.",
            );
            ui.collapsing("Use my own ntfy server", |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut a.server)
                        .hint_text(alerts::DEFAULT_SERVER)
                        .desired_width(ui.available_width() - 8.0),
                );
            });
        }
        ui.add_space(6.0);
        let on = a.desktop || a.phone;
        let btn = egui::Button::new(
            RichText::new("Send a test")
                .size(15.0)
                .strong()
                .color(Color32::BLACK),
        )
        .fill(if on { GREEN } else { CARD_HI })
        .min_size(Vec2::new(120.0, 34.0));
        if ui.add_enabled(on, btn).clicked() {
            self.alert_results.clear();
            self.apply_alerts();
            let _ = self.tx.send(Command::TestAlert);
        }
        for (target, result) in &self.alert_results {
            let (text, color) = match result {
                Ok(()) => (format!("{target}: sent"), GREEN),
                Err(e) => (format!("{target}: {e}"), AMBER),
            };
            ui.label(RichText::new(text).size(13.0).color(color));
        }
        ui.add_space(6.0);
        note(
            ui,
            "Alerts work while this app is open and connected. Minimized is fine.",
        );
    }
}

/// Returns true when the row's Remove button was clicked.
fn rule_row(ui: &mut egui::Ui, r: &mut Rule) -> bool {
    ui.horizontal(|ui| {
        ui.set_min_height(34.0);
        if toggle(ui, r.enabled, false) {
            r.enabled = !r.enabled;
        }
        let color = if r.enabled { TEXT } else { MUTED };
        let name = match r.source {
            Source::Battery => "Battery",
            Source::Fuel => "Fuel",
        };
        ui.add_sized(
            [58.0, 28.0],
            egui::Label::new(RichText::new(name).size(15.0).color(color)),
        );
        let text = |w| match w {
            When::DropsTo => "drops to",
            When::RisesTo => "rises to",
        };
        egui::ComboBox::from_id_salt("when")
            .width(90.0)
            .selected_text(text(r.when))
            .show_ui(ui, |ui| {
                for w in [When::DropsTo, When::RisesTo] {
                    ui.selectable_value(&mut r.when, w, text(w));
                }
            });
        let range = Rule::level_range(r.when);
        r.level = r.level.clamp(*range.start(), *range.end());
        ui.add_sized(
            [64.0, 28.0],
            egui::DragValue::new(&mut r.level)
                .range(range)
                .suffix("%")
                .speed(0.3)
                .update_while_editing(false),
        )
        .on_hover_text("Drag, or click to type");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.button("Remove").clicked()
        })
        .inner
    })
    .inner
}
