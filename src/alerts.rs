//! Battery and fuel level alerts: decides when a level was crossed and sends the
//! notification to this computer and, through ntfy (<https://ntfy.sh>), to a phone.
//!
//! Readings are checked on the Bluetooth thread, so alerts also go out while the
//! window is minimized.

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::ble::{Event, Out};

pub const DEFAULT_SERVER: &str = "https://ntfy.sh";
/// The level must move back this far before the same alert can fire again, so a
/// reading that flickers around the limit doesn't send a stream of notifications.
const REARM_GAP: f32 = 3.0;
/// Waits between attempts to reach the push server (the network may be down too).
const RETRY_DELAYS: [u64; 4] = [10, 60, 300, 900];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Battery,
    Fuel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum When {
    DropsTo,
    RisesTo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub enabled: bool,
    pub source: Source,
    pub when: When,
    pub level: u8,
}

type RuleKey = (Source, When, u8);

impl Rule {
    pub fn new(source: Source, when: When, level: u8) -> Self {
        Self {
            enabled: true,
            source,
            when,
            level,
        }
    }

    /// Levels that leave enough room for the alert to re-arm.
    pub fn level_range(when: When) -> std::ops::RangeInclusive<u8> {
        match when {
            When::DropsTo => 0..=95,
            When::RisesTo => 5..=100,
        }
    }

    fn key(&self) -> RuleKey {
        (self.source, self.when, self.level)
    }

    fn reached(&self, pct: f32) -> bool {
        match self.when {
            When::DropsTo => pct <= self.level as f32,
            When::RisesTo => pct >= self.level as f32,
        }
    }

    fn rearmed(&self, pct: f32) -> bool {
        match self.when {
            When::DropsTo => pct >= self.level as f32 + REARM_GAP,
            When::RisesTo => pct <= self.level as f32 - REARM_GAP,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AlertConfig {
    pub desktop: bool,
    pub phone: bool,
    pub server: String,
    pub topic: String,
    pub rules: Vec<Rule>,
}

impl Default for AlertConfig {
    fn default() -> Self {
        Self {
            desktop: true,
            phone: false,
            server: DEFAULT_SERVER.into(),
            topic: String::new(),
            rules: vec![
                Rule::new(Source::Battery, When::DropsTo, 20),
                Rule::new(Source::Fuel, When::DropsTo, 20),
            ],
        }
    }
}

/// Anyone who knows an ntfy topic can read it, so the name has to be unguessable.
pub fn random_topic() -> Option<String> {
    // 32 characters that are hard to mix up when typed on a phone
    const CHARS: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let mut raw = [0u8; 16];
    getrandom::getrandom(&mut raw).ok()?;
    let id: String = raw
        .iter()
        .map(|b| CHARS[(b % 32) as usize] as char)
        .collect();
    Some(format!("fossibot-{id}"))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Alert {
    pub title: String,
    pub body: String,
    pub low: bool,
}

impl Alert {
    pub fn test() -> Self {
        Self {
            title: "Test alert".into(),
            body: "Fossibot Desktop alerts are working.".into(),
            low: false,
        }
    }
}

#[derive(Default)]
struct Track {
    label: String,
    last: Option<f32>,
}

#[derive(Default)]
struct Inner {
    cfg: AlertConfig,
    battery: Track,
    fuel: Track,
    /// Alerts already sent (or already true when set up) and not yet re-armed.
    fired: HashSet<RuleKey>,
}

impl Inner {
    fn track(&mut self, source: Source) -> &mut Track {
        match source {
            Source::Battery => &mut self.battery,
            Source::Fuel => &mut self.fuel,
        }
    }
}

#[derive(Default)]
pub struct Monitor(Mutex<Inner>);

impl Monitor {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn config(&self) -> AlertConfig {
        self.lock().cfg.clone()
    }

    pub fn set_config(&self, cfg: AlertConfig) {
        let mut m = self.lock();
        let active = |c: &AlertConfig| -> HashSet<RuleKey> {
            c.rules
                .iter()
                .filter(|r| r.enabled)
                .map(Rule::key)
                .collect()
        };
        let (old, new) = (active(&m.cfg), active(&cfg));
        m.fired.retain(|k| new.contains(k));
        // A new alert whose level is already passed waits for the next crossing
        for r in cfg.rules.iter().filter(|r| r.enabled) {
            let key = r.key();
            if !old.contains(&key) && m.track(r.source).last.is_some_and(|p| r.reached(p)) {
                m.fired.insert(key);
            }
        }
        m.cfg = cfg;
    }

    /// The device name used in notifications.
    pub fn set_label(&self, source: Source, label: &str) {
        self.lock().track(source).label = label.to_string();
    }

    /// Forget earlier readings, because another device is being connected.
    pub fn reset(&self, source: Source) {
        let mut m = self.lock();
        m.track(source).last = None;
        m.fired.retain(|k| k.0 != source);
    }

    /// Checks a worker event and returns the alerts it triggers.
    pub fn observe(&self, ev: &Event) -> Vec<Alert> {
        match ev {
            Event::Status(s) => self.reading(Source::Battery, s.battery_percent),
            Event::GenStatus(g) => match g.fuel_percent {
                Some(f) => self.reading(Source::Fuel, f as f32),
                None => vec![],
            },
            _ => vec![],
        }
    }

    fn reading(&self, source: Source, pct: f32) -> Vec<Alert> {
        if !(0.0..=100.0).contains(&pct) {
            return vec![];
        }
        let mut m = self.lock();
        let first = m.track(source).last.replace(pct).is_none();
        let rules: Vec<Rule> = m
            .cfg
            .rules
            .iter()
            .filter(|r| r.enabled && r.source == source)
            .cloned()
            .collect();
        let mut hit: Vec<Rule> = vec![];
        for r in rules {
            if r.reached(pct) {
                let new = m.fired.insert(r.key());
                // Being full when the app starts isn't news; being low is
                if new && !(first && r.when == When::RisesTo) {
                    hit.push(r);
                }
            } else if r.rearmed(pct) {
                m.fired.remove(&r.key());
            }
        }
        let label = m.track(source).label.clone();
        // If one reading passes several levels, only report the furthest one
        let drop = hit
            .iter()
            .filter(|r| r.when == When::DropsTo)
            .min_by_key(|r| r.level);
        let rise = hit
            .iter()
            .filter(|r| r.when == When::RisesTo)
            .max_by_key(|r| r.level);
        drop.into_iter()
            .chain(rise)
            .map(|r| describe(r, pct, &label))
            .collect()
    }
}

fn describe(r: &Rule, pct: f32, label: &str) -> Alert {
    let (what, device) = match r.source {
        Source::Battery => ("Battery", "Power station"),
        Source::Fuel => ("Fuel", "Generator"),
    };
    let device = if label.is_empty() { device } else { label };
    let low = r.when == When::DropsTo;
    let limit = if low { "or lower" } else { "or higher" };
    // Never round across the limit: 20.4 % must not read "at 20%" for a 21 % alert
    let shown = if low { pct.floor() } else { pct.ceil() };
    Alert {
        title: format!("{what} at {shown:.0}%"),
        body: format!("{device}: you asked to be told at {}% {limit}.", r.level),
        low,
    }
}

// --------------------------------------------------------------------------- delivery

/// Sends an alert on its own thread and reports the outcome to the window.
pub(crate) fn deliver(alert: Alert, cfg: AlertConfig, out: Out) {
    if !cfg.desktop && !cfg.phone {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("alert".into())
        .spawn(move || {
            if cfg.desktop {
                report(&out, "Desktop", show_desktop(&alert));
            }
            if cfg.phone {
                let mut delays = RETRY_DELAYS.iter();
                loop {
                    let (err, retry) = match push_phone(&cfg, &alert) {
                        Ok(()) => return report(&out, "Phone", Ok(())),
                        Err(e) => e,
                    };
                    match delays.next().filter(|_| retry) {
                        Some(&secs) => {
                            report(
                                &out,
                                "Phone",
                                Err(format!("{err} Trying again in {secs} s.")),
                            );
                            std::thread::sleep(Duration::from_secs(secs));
                        }
                        None => return report(&out, "Phone", Err(err)),
                    }
                }
            }
        });
    if let Err(e) = spawned {
        log::warn!("Could not start the alert thread: {e}");
    }
}

fn report(out: &Out, target: &'static str, result: Result<(), String>) {
    if let Err(e) = &result {
        log::warn!("{target} alert failed: {e}");
    }
    out.send(Event::AlertSent { target, result });
}

fn show_desktop(a: &Alert) -> Result<(), String> {
    let mut n = notify_rust::Notification::new();
    n.appname("Fossibot Desktop")
        .summary(&a.title)
        .body(&a.body);
    #[cfg(windows)]
    if register_app_id().is_ok() {
        n.app_id(APP_ID);
    }
    n.show().map(|_| ()).map_err(|e| e.to_string())
}

#[cfg(windows)]
const APP_ID: &str = "FossibotDesktop.App";

/// Windows shows a toast under the name registered for its app id. Without this
/// the toast would say it comes from PowerShell.
#[cfg(windows)]
fn register_app_id() -> std::io::Result<()> {
    let (key, _) = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .create_subkey(format!(r"Software\Classes\AppUserModelId\{APP_ID}"))?;
    key.set_value("DisplayName", &"Fossibot Desktop")
}

fn valid_topic(t: &str) -> bool {
    (1..=64).contains(&t.len())
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// On failure returns the reason and whether trying again can help.
fn push_phone(cfg: &AlertConfig, a: &Alert) -> Result<(), (String, bool)> {
    let server = cfg.server.trim().trim_end_matches('/');
    let topic = cfg.topic.trim();
    if !server.starts_with("https://") && !server.starts_with("http://") {
        return Err((
            "The server must start with https:// or http://.".into(),
            false,
        ));
    }
    if !valid_topic(topic) {
        return Err((
            "The topic may only use letters, digits, - and _ (64 at most).".into(),
            false,
        ));
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .build()
        .into();
    let res = agent.post(server).send_json(serde_json::json!({
        "topic": topic,
        "title": a.title,
        "message": a.body,
        "priority": if a.low { 4 } else { 3 },
        "tags": [if a.low { "warning" } else { "white_check_mark" }],
    }));
    match res {
        Ok(_) => Ok(()),
        Err(ureq::Error::StatusCode(c)) => Err((
            format!("The server answered with error {c}."),
            c == 429 || c >= 500,
        )),
        Err(e) => Err((format!("Could not reach the server ({e})."), true)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tuya::GenStatus;

    fn monitor(rules: Vec<Rule>) -> Monitor {
        let m = Monitor::default();
        m.set_config(AlertConfig {
            rules,
            ..Default::default()
        });
        m
    }
    fn titles(m: &Monitor, pct: f32) -> Vec<String> {
        m.reading(Source::Battery, pct)
            .into_iter()
            .map(|a| a.title)
            .collect()
    }

    #[test]
    fn fires_once_until_rearmed() {
        let m = monitor(vec![Rule::new(Source::Battery, When::DropsTo, 20)]);
        assert!(titles(&m, 20.4).is_empty());
        assert_eq!(titles(&m, 20.0), ["Battery at 20%"]);
        for p in [19.8, 20.3, 19.9, 22.9, 20.0] {
            assert!(titles(&m, p).is_empty(), "{p}");
        }
        assert!(titles(&m, 23.0).is_empty());
        assert_eq!(titles(&m, 19.5), ["Battery at 19%"]);
    }

    #[test]
    fn full_charge_alert_fires_on_the_way_up_only() {
        let m = monitor(vec![Rule::new(Source::Battery, When::RisesTo, 100)]);
        assert!(titles(&m, 100.0).is_empty(), "already full at start");
        assert!(titles(&m, 90.0).is_empty());
        assert!(titles(&m, 99.9).is_empty());
        assert_eq!(titles(&m, 100.0), ["Battery at 100%"]);
    }

    #[test]
    fn low_at_start_reports_only_the_lowest_level() {
        let m = monitor(vec![
            Rule::new(Source::Battery, When::DropsTo, 50),
            Rule::new(Source::Battery, When::DropsTo, 10),
            Rule::new(Source::Battery, When::DropsTo, 20),
        ]);
        let a = m.reading(Source::Battery, 15.0);
        assert_eq!(a.len(), 1);
        assert!(a[0].body.contains("20% or lower"));
        assert_eq!(titles(&m, 10.0).len(), 1);
    }

    #[test]
    fn editing_and_switching_devices() {
        let low = Rule::new(Source::Battery, When::DropsTo, 20);
        let m = monitor(vec![low.clone()]);
        assert_eq!(titles(&m, 15.0).len(), 1);
        // Adding another alert neither repeats the first nor fires at once
        let more = vec![low.clone(), Rule::new(Source::Battery, When::DropsTo, 30)];
        m.set_config(AlertConfig {
            rules: more,
            ..Default::default()
        });
        assert!(titles(&m, 15.0).is_empty());
        // A different station starts fresh
        m.reset(Source::Battery);
        assert_eq!(titles(&m, 15.0).len(), 1);
        // Disabled alerts stay quiet
        m.set_config(AlertConfig {
            rules: vec![Rule {
                enabled: false,
                ..low
            }],
            ..Default::default()
        });
        m.reset(Source::Battery);
        assert!(titles(&m, 15.0).is_empty());
    }

    #[test]
    fn fuel_is_separate_and_missing_fuel_is_ignored() {
        let m = monitor(AlertConfig::default().rules);
        m.set_label(Source::Fuel, "Garage");
        assert!(m
            .observe(&Event::GenStatus(GenStatus::default()))
            .is_empty());
        let a = m.observe(&Event::GenStatus(GenStatus {
            fuel_percent: Some(12),
            ..Default::default()
        }));
        assert_eq!(a[0].title, "Fuel at 12%");
        assert!(a[0].body.starts_with("Garage:"));
        assert_eq!(titles(&m, 12.0), ["Battery at 12%"]);
    }

    #[test]
    fn old_config_files_get_defaults() {
        let c: AlertConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(c, AlertConfig::default());
        let t = random_topic().unwrap();
        assert!(valid_topic(&t) && t != random_topic().unwrap());
        assert!(!valid_topic("a b") && !valid_topic(""));
    }

    #[test]
    fn phone_push_sends_ntfy_json() {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut got = String::new();
            let mut buf = [0u8; 2048];
            while !got.contains("\"topic\"") || !got.ends_with('}') {
                let n = s.read(&mut buf).unwrap();
                assert!(n > 0, "closed early: {got}");
                got += std::str::from_utf8(&buf[..n]).unwrap();
            }
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                .unwrap();
            got
        });
        let cfg = AlertConfig {
            server: format!("http://{addr}/"),
            topic: "abc".into(),
            ..Default::default()
        };
        let a = describe(
            &Rule::new(Source::Fuel, When::DropsTo, 20),
            20.0,
            "Генератор",
        );
        push_phone(&cfg, &a).unwrap();
        let got = server.join().unwrap();
        assert!(got.starts_with("POST / HTTP/1.1"));
        let body: serde_json::Value = serde_json::from_str(&got[got.find('{').unwrap()..]).unwrap();
        assert_eq!(body["topic"], "abc");
        assert_eq!(body["title"], "Fuel at 20%");
        assert_eq!(body["priority"], 4);
        assert!(body["message"].as_str().unwrap().starts_with("Генератор"));
    }
}
