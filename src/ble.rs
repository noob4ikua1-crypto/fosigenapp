//! Background Bluetooth worker. Runs a tokio runtime on its own thread and talks
//! to the UI through channels, so the window never blocks on Bluetooth.

use std::sync::mpsc as std_mpsc;
use std::sync::Arc;
use std::time::Duration;

use btleplug::api::{
    Central, CentralEvent, Characteristic, Manager as _, Peripheral as _, ScanFilter, WriteType,
};
use btleplug::platform::{Adapter, Manager, Peripheral};
use futures::StreamExt;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout, Instant};

use crate::alerts::{self, Alert, Monitor};
use crate::gen_ble::{self, GenCommand};
use crate::protocol::{self as p, FrameAssembler, Reply, Settings, Status};
use crate::tuya::{self, Credentials, DpValue, GenStatus};

/// UI → worker
#[derive(Debug)]
pub enum Command {
    Scan {
        target: Target,
        show_all: bool,
    },
    GenConnect {
        id: String,
        creds: Credentials,
    },
    GenDemo,
    GenSet {
        dp: u8,
        value: DpValue,
    },
    Connect {
        id: String,
        name: String,
    },
    Demo,
    /// Send a test notification with the current alert settings.
    TestAlert,
    Write {
        reg: u16,
        value: u16,
    },
}

/// Which kind of device a scan is looking for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Station,
    Generator,
}

/// Worker → UI
#[derive(Debug, Clone)]
pub enum Event {
    State(String),
    Status(Status),
    Settings(Settings),
    ScanStarted,
    ScanResults(Target, Vec<Found>),
    GenState(String),
    GenStatus(GenStatus),
    /// Outcome of one notification ("Desktop" or "Phone").
    AlertSent {
        target: &'static str,
        result: Result<(), String>,
    },
    Error(String),
}

#[derive(Debug, Clone)]
pub struct Found {
    pub id: String,
    pub name: String,
    pub rssi: Option<i16>,
    pub likely: bool,
}

/// A running connection task and the channel for sending it register writes.
type Connection = (JoinHandle<()>, mpsc::UnboundedSender<(u16, u16)>);

const POLL_INTERVAL: Duration = Duration::from_secs(2);
const SETTINGS_EVERY: u32 = 15;

/// Starts the worker thread. `notify` is called after every event (used to wake the UI).
pub fn spawn(
    events: std_mpsc::Sender<Event>,
    monitor: Arc<Monitor>,
    notify: impl Fn() + Send + Sync + 'static,
) -> mpsc::UnboundedSender<Command> {
    let (tx, rx) = mpsc::unbounded_channel();
    std::thread::Builder::new()
        .name("ble".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("tokio runtime");
            let out = Out {
                tx: events,
                notify: Arc::new(notify),
                monitor,
            };
            rt.block_on(worker(rx, out));
        })
        .expect("spawn ble thread");
    tx
}

#[derive(Clone)]
pub(crate) struct Out {
    tx: std_mpsc::Sender<Event>,
    notify: Arc<dyn Fn() + Send + Sync>,
    monitor: Arc<Monitor>,
}

impl Out {
    pub(crate) fn send(&self, e: Event) {
        for a in self.monitor.observe(&e) {
            alerts::deliver(a, self.monitor.config(), self.clone());
        }
        let _ = self.tx.send(e);
        (self.notify)();
    }
    pub(crate) fn state(&self, s: impl Into<String>) {
        self.send(Event::State(s.into()));
    }
}

async fn worker(mut rx: mpsc::UnboundedReceiver<Command>, out: Out) {
    let mut adapter: Option<Adapter> = None;
    let mut conn: Option<Connection> = None;
    let mut gen: Option<(JoinHandle<()>, mpsc::UnboundedSender<GenCommand>)> = None;

    while let Some(cmd) = rx.recv().await {
        match cmd {
            Command::Write { reg, value } => match &conn {
                Some((_, w)) => {
                    let _ = w.send((reg, value));
                }
                None => out.send(Event::Error("Not connected".into())),
            },
            Command::TestAlert => {
                alerts::deliver(Alert::test(), out.monitor.config(), out.clone());
            }
            Command::Demo => {
                if let Some((h, _)) = conn.take() {
                    h.abort();
                }
                let (wtx, wrx) = mpsc::unbounded_channel();
                conn = Some((tokio::spawn(crate::demo::run(wrx, out.clone())), wtx));
            }
            Command::GenSet { dp, value } => match &gen {
                Some((_, w)) => {
                    let _ = w.send((dp, value));
                }
                None => out.send(Event::Error("Generator not connected".into())),
            },
            Command::GenDemo => {
                if let Some((h, _)) = gen.take() {
                    h.abort();
                }
                let (wtx, wrx) = mpsc::unbounded_channel();
                gen = Some((tokio::spawn(gen_ble::demo(wrx, out.clone())), wtx));
            }
            Command::GenConnect { id, creds } => {
                if let Some((h, _)) = gen.take() {
                    h.abort();
                }
                let a = match get_adapter(&mut adapter).await {
                    Ok(a) => a,
                    Err(e) => {
                        out.send(Event::Error(e));
                        continue;
                    }
                };
                let (wtx, wrx) = mpsc::unbounded_channel();
                gen = Some((
                    tokio::spawn(gen_ble::connection_loop(a, id, creds, wrx, out.clone())),
                    wtx,
                ));
            }
            Command::Scan { target, show_all } => {
                let a = match get_adapter(&mut adapter).await {
                    Ok(a) => a,
                    Err(e) => {
                        out.send(Event::Error(e));
                        continue;
                    }
                };
                out.send(Event::ScanStarted);
                match scan(&a, target, show_all).await {
                    Ok(list) => out.send(Event::ScanResults(target, list)),
                    Err(e) => out.send(Event::Error(format!("Scan failed: {e}"))),
                }
            }
            Command::Connect { id, name } => {
                if let Some((h, _)) = conn.take() {
                    h.abort();
                }
                let a = match get_adapter(&mut adapter).await {
                    Ok(a) => a,
                    Err(e) => {
                        out.send(Event::Error(e));
                        continue;
                    }
                };
                let (wtx, wrx) = mpsc::unbounded_channel();
                let o = out.clone();
                conn = Some((tokio::spawn(connection_loop(a, id, name, wrx, o)), wtx));
            }
        }
    }
}

async fn get_adapter(slot: &mut Option<Adapter>) -> Result<Adapter, String> {
    if let Some(a) = slot {
        return Ok(a.clone());
    }
    let manager = Manager::new()
        .await
        .map_err(|e| format!("Bluetooth unavailable: {e}"))?;
    let a = manager
        .adapters()
        .await
        .map_err(|e| format!("Bluetooth unavailable: {e}"))?
        .into_iter()
        .next()
        .ok_or("No Bluetooth adapter found. Is Bluetooth turned on?")?;
    *slot = Some(a.clone());
    Ok(a)
}

async fn scan(a: &Adapter, target: Target, show_all: bool) -> btleplug::Result<Vec<Found>> {
    a.start_scan(ScanFilter::default()).await?;
    sleep(Duration::from_secs(8)).await;
    let _ = a.stop_scan().await;
    let mut found = Vec::new();
    for per in a.peripherals().await? {
        let Ok(Some(props)) = per.properties().await else {
            continue;
        };
        let name = props
            .local_name
            .or(props.advertisement_name)
            .unwrap_or_default();
        let upper = name.to_uppercase();
        let likely = match target {
            Target::Station => {
                props.services.contains(&p::SERVICE_UUID)
                    || p::NAME_HINTS.iter().any(|h| upper.contains(h))
            }
            Target::Generator => {
                upper.contains("MXR")
                    || props.manufacturer_data.contains_key(&tuya::MANUFACTURER_ID)
                    || props
                        .services
                        .iter()
                        .any(|u| tuya::SERVICE_UUIDS.contains(u))
                    || props
                        .service_data
                        .keys()
                        .any(|u| tuya::SERVICE_UUIDS.contains(u))
            }
        };
        if likely || (show_all && !name.is_empty()) {
            found.push(Found {
                id: per.id().to_string(),
                name: if name.is_empty() {
                    "(no name)".into()
                } else {
                    name
                },
                rssi: props.rssi,
                likely,
            });
        }
    }
    found.sort_by_key(|f| (!f.likely, -(f.rssi.unwrap_or(-999) as i32)));
    Ok(found)
}

pub(crate) async fn find_peripheral(a: &Adapter, id: &str) -> btleplug::Result<Option<Peripheral>> {
    let lookup = |list: Vec<Peripheral>| list.into_iter().find(|x| x.id().to_string() == id);
    if let Some(per) = lookup(a.peripherals().await?) {
        return Ok(Some(per));
    }
    // Not cached yet: scan until it shows up (max 15 s)
    a.start_scan(ScanFilter::default()).await?;
    let mut events = a.events().await?;
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut result = None;
    while let Ok(Some(ev)) = timeout(
        deadline.saturating_duration_since(Instant::now()),
        events.next(),
    )
    .await
    {
        if let CentralEvent::DeviceDiscovered(pid) | CentralEvent::DeviceUpdated(pid) = ev {
            if pid.to_string() == id {
                result = a.peripheral(&pid).await.ok();
                break;
            }
        }
    }
    let _ = a.stop_scan().await;
    Ok(result)
}

async fn connection_loop(
    a: Adapter,
    id: String,
    name: String,
    mut writes: mpsc::UnboundedReceiver<(u16, u16)>,
    out: Out,
) {
    loop {
        out.state("Connecting");
        match session(&a, &id, &mut writes, &out).await {
            Ok(()) => out.state("Disconnected"),
            Err(e) => {
                log::warn!("BLE session with {name} ended: {e}");
                out.state(format!("Error: {e}"));
            }
        }
        sleep(Duration::from_secs(3)).await;
        out.state("Reconnecting");
        sleep(Duration::from_secs(2)).await;
    }
}

async fn session(
    a: &Adapter,
    id: &str,
    writes: &mut mpsc::UnboundedReceiver<(u16, u16)>,
    out: &Out,
) -> Result<(), String> {
    let per = find_peripheral(a, id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("Station not found. Is it switched on and nearby?")?;
    if !per.is_connected().await.unwrap_or(false) {
        timeout(Duration::from_secs(20), per.connect())
            .await
            .map_err(|_| "connection timed out".to_string())?
            .map_err(|e| e.to_string())?;
    }
    per.discover_services().await.map_err(|e| e.to_string())?;
    let chars = per.characteristics();
    let find = |u| {
        chars
            .iter()
            .find(|c: &&Characteristic| c.uuid == u)
            .cloned()
    };
    let wc = find(p::WRITE_CHAR_UUID)
        .ok_or("This device is not a BrightEMS station (write characteristic missing)")?;
    let nc = find(p::NOTIFY_CHAR_UUID)
        .ok_or("This device is not a BrightEMS station (notify characteristic missing)")?;
    per.subscribe(&nc).await.map_err(|e| e.to_string())?;
    let mut notes = per.notifications().await.map_err(|e| e.to_string())?;
    out.state("Connected");

    let send = |data: Vec<u8>| {
        let per = per.clone();
        let wc = wc.clone();
        async move {
            log::debug!("TX {}", hex(&data));
            per.write(&wc, &data, WriteType::WithoutResponse)
                .await
                .map_err(|e| e.to_string())
        }
    };
    let dispatch = |frame: Vec<u8>| match p::parse_reply(&frame) {
        Some(Reply::Status(s)) => out.send(Event::Status(s)),
        Some(Reply::Settings(s)) => out.send(Event::Settings(s)),
        None => {}
    };

    let mut asm = FrameAssembler::default();
    let mut tick = tokio::time::interval(POLL_INTERVAL);
    let mut n: u32 = 0;
    let mut extra_read_at: Option<Instant> = None;

    loop {
        tokio::select! {
            note = notes.next() => {
                let Some(note) = note else { return Err("connection lost".into()) };
                if note.uuid != p::NOTIFY_CHAR_UUID { continue; }
                log::debug!("RX {}", hex(&note.value));
                if let Some(frame) = asm.feed(&note.value) { dispatch(frame); }
            }
            _ = tick.tick() => {
                if let Some(f) = asm.flush() { dispatch(f); }
                if !per.is_connected().await.unwrap_or(false) { return Err("connection lost".into()); }
                if n.is_multiple_of(SETTINGS_EVERY) {
                    send(p::read_settings_cmd()).await?;
                    sleep(Duration::from_millis(500)).await;
                    if let Some(f) = asm.flush() { dispatch(f); }
                }
                send(p::read_status_cmd()).await?;
                n += 1;
            }
            Some((reg, value)) = writes.recv() => {
                send(p::write_cmd(reg, value)).await?;
                extra_read_at = Some(Instant::now() + Duration::from_millis(600));
            }
            _ = sleep_until_opt(extra_read_at) => {
                // Confirm a change right after a command instead of waiting for the next poll
                extra_read_at = None;
                if let Some(f) = asm.flush() { dispatch(f); }
                send(p::read_settings_cmd()).await?;
                sleep(Duration::from_millis(500)).await;
                if let Some(f) = asm.flush() { dispatch(f); }
                send(p::read_status_cmd()).await?;
            }
        }
    }
}

async fn sleep_until_opt(t: Option<Instant>) {
    match t {
        Some(t) => tokio::time::sleep_until(t).await,
        None => futures::future::pending().await,
    }
}

fn hex(b: &[u8]) -> String {
    b.iter()
        .map(|x| format!("{x:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}
