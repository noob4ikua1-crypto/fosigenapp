//! Bluetooth session with a MaxPeedingRods generator (Tuya BLE): login handshake,
//! pairing, datapoint reports, commands, keep-alive and auto-reconnect.

use std::time::Duration;

use btleplug::api::{Characteristic, Peripheral as _, WriteType};
use btleplug::platform::{Adapter, Peripheral};
use futures::StreamExt;
use tokio::sync::mpsc;
use tokio::time::{interval, sleep, timeout, Instant};

use crate::ble::{find_peripheral, Event, Out};
use crate::tuya::{
    self as t, code, Credentials, DecodeError, DpValue, GenStatus, Message, Reassembler,
};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
const STATUS_REQUEST_AFTER: Duration = Duration::from_secs(30);
const DEAD_AFTER: Duration = Duration::from_secs(120);

/// A command for the generator: set datapoint `dp` to `value`.
pub type GenCommand = (u8, DpValue);

pub(crate) async fn connection_loop(
    a: Adapter,
    id: String,
    creds: Credentials,
    mut cmds: mpsc::UnboundedReceiver<GenCommand>,
    out: Out,
) {
    loop {
        out.send(Event::GenState("Connecting".into()));
        let err = session(&a, &id, &creds, &mut cmds, &out)
            .await
            .err()
            .unwrap_or_else(|| "Disconnected".into());
        log::warn!("Generator session ended: {err}");
        out.send(Event::GenState(format!("Error: {err}")));
        // A wrong key won't fix itself; retry slowly so the generator isn't hammered
        let wait = if err.contains("key") || err.contains("rejected") {
            30
        } else {
            5
        };
        sleep(Duration::from_secs(wait)).await;
        out.send(Event::GenState("Reconnecting".into()));
    }
}

struct Link {
    per: Peripheral,
    wc: Characteristic,
    creds: Credentials,
    login_key: [u8; 16],
    session_key: Option<[u8; 16]>,
    seq: u32,
    protocol_version: u8,
}

impl Link {
    async fn send(&mut self, code: u16, data: Vec<u8>, response_to: u32) -> Result<u32, String> {
        let seq = self.seq;
        self.seq += 1;
        let (flag, key) = if code == code::DEVICE_INFO {
            (t::FLAG_LOGIN, self.login_key)
        } else {
            (t::FLAG_SESSION, self.session_key.ok_or("not logged in")?)
        };
        let msg = Message {
            seq,
            response_to,
            code,
            data,
        };
        log::debug!(
            "GEN TX #{seq} code=0x{code:04x} resp_to={response_to} {} bytes",
            msg.data.len()
        );
        for f in t::build_fragments(&msg, flag, &key, t::random_iv()) {
            self.per
                .write(&self.wc, &f, WriteType::WithoutResponse)
                .await
                .map_err(|e| e.to_string())?;
            sleep(Duration::from_millis(8)).await;
        }
        Ok(seq)
    }
}

async fn session(
    a: &Adapter,
    id: &str,
    creds: &Credentials,
    cmds: &mut mpsc::UnboundedReceiver<GenCommand>,
    out: &Out,
) -> Result<(), String> {
    creds.validate()?;
    let per = find_peripheral(a, id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("Generator not found. Is its main switch on, and is the phone app closed?")?;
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
    let wc = find(t::WRITE_CHAR_UUID).ok_or("This device is not a Tuya Bluetooth generator")?;
    let nc = find(t::NOTIFY_CHAR_UUID).ok_or("This device is not a Tuya Bluetooth generator")?;
    sleep(Duration::from_millis(300)).await;
    per.subscribe(&nc).await.map_err(|e| e.to_string())?;
    let mut notes = per.notifications().await.map_err(|e| e.to_string())?;

    let mut link = Link {
        per: per.clone(),
        wc,
        creds: creds.clone(),
        login_key: creds.login_key(),
        session_key: None,
        seq: 1,
        protocol_version: 3,
    };
    let mut asm = Reassembler::default();
    let mut status = GenStatus::default();
    let mut paired = false;
    let started = Instant::now();
    let mut last_rx = Instant::now();
    let mut last_status_req = Instant::now();
    let mut tick = interval(Duration::from_secs(2));

    out.send(Event::GenState("Logging in".into()));
    link.send(code::DEVICE_INFO, vec![], 0).await?;

    loop {
        tokio::select! {
            note = notes.next() => {
                let Some(note) = note else { return Err("connection lost".into()) };
                if note.uuid != t::NOTIFY_CHAR_UUID { continue; }
                let Some(whole) = asm.feed(&note.value) else { continue };
                let msg = match t::decode(&whole, &link.login_key, link.session_key.as_ref()) {
                    Ok(m) => m,
                    Err(DecodeError::BadCrc) if !paired => {
                        return Err("Can't decrypt the generator's reply. Check the local key (it changes every time the generator is paired with an app).".into())
                    }
                    Err(e) => { log::debug!("GEN RX undecodable: {e:?}"); continue; }
                };
                last_rx = Instant::now();
                log::debug!("GEN RX #{} code=0x{:04x} resp_to={} {:02x?}", msg.seq, msg.code, msg.response_to, msg.data);
                handle(&mut link, &mut status, &mut paired, msg, out).await?;
            }
            Some((dp, value)) = cmds.recv(), if paired => {
                let dp_seq = link.seq;
                let (c, data) = t::encode_dp(dp, &value, link.protocol_version, dp_seq);
                link.send(c, data, 0).await?;
            }
            _ = tick.tick() => {
                if !paired && started.elapsed() > HANDSHAKE_TIMEOUT {
                    return Err("Login timed out. Check the UUID, Device ID and local key.".into());
                }
                if paired && last_rx.elapsed() > STATUS_REQUEST_AFTER && last_status_req.elapsed() > STATUS_REQUEST_AFTER {
                    last_status_req = Instant::now();
                    link.send(code::DEVICE_STATUS, vec![], 0).await?;
                }
                if last_rx.elapsed() > DEAD_AFTER {
                    return Err("No data from the generator for 2 minutes".into());
                }
                if !per.is_connected().await.unwrap_or(false) {
                    return Err("connection lost".into());
                }
            }
        }
    }
}

async fn handle(
    link: &mut Link,
    status: &mut GenStatus,
    paired: &mut bool,
    msg: Message,
    out: &Out,
) -> Result<(), String> {
    let d = &msg.data;
    let mut dps = Vec::new();
    match msg.code {
        code::DEVICE_INFO => {
            if d.len() < 12 {
                return Err("device info reply too short".into());
            }
            link.protocol_version = d[2];
            log::info!(
                "Generator firmware {}.{}, protocol {}.{}",
                d[0],
                d[1],
                d[2],
                d[3]
            );
            link.session_key = Some(link.creds.session_key(&d[6..12]));
            let req = link.creds.pair_request();
            link.send(code::PAIR, req, 0).await?;
        }
        code::PAIR => match d.first() {
            Some(0) | Some(2) => {
                *paired = true;
                out.send(Event::GenState("Connected".into()));
                link.send(code::DEVICE_STATUS, vec![], 0).await?;
            }
            r => {
                return Err(format!(
                    "Pairing rejected ({r:?}). Check the UUID, Device ID and local key."
                ))
            }
        },
        code::SEND_DPS | code::SEND_DPS_V4 | code::DEVICE_STATUS => {}
        code::RECV_DP => {
            dps = t::parse_dps(d, 0, 1);
            link.send(msg.code, vec![], msg.seq).await?;
        }
        code::RECV_TIME_DP => {
            dps = t::parse_dps(d, t::skip_timestamp(d, 0), 1);
            link.send(msg.code, vec![], msg.seq).await?;
        }
        code::RECV_SIGN_DP | code::RECV_SIGN_TIME_DP if d.len() >= 3 => {
            let start = if msg.code == code::RECV_SIGN_TIME_DP {
                t::skip_timestamp(d, 3)
            } else {
                3
            };
            dps = t::parse_dps(d, start, 1);
            link.send(msg.code, vec![d[0], d[1], d[2], 0], msg.seq)
                .await?;
        }
        code::RECV_DP_V4 | code::RECV_TIME_DP_V4 if d.len() >= 7 => {
            let start = if msg.code == code::RECV_TIME_DP_V4 {
                t::skip_timestamp(d, 7)
            } else {
                7
            };
            dps = t::parse_dps(d, start, 2);
            if d[5] & 0x80 == 0 {
                let mut r = d[..7].to_vec();
                r.push(0);
                link.send(msg.code, r, msg.seq).await?;
            }
        }
        code::TIME1_REQ => {
            link.send(msg.code, t::time1_reply(), msg.seq).await?;
        }
        code::TIME2_REQ => {
            link.send(msg.code, t::time2_reply(), msg.seq).await?;
        }
        other => log::debug!("Generator sent unknown code 0x{other:04x}"),
    }
    if !dps.is_empty() {
        for (id, v) in &dps {
            log::debug!("GEN DP {id} = {v:?}");
            status.apply(*id, v);
        }
        out.send(Event::GenStatus(status.clone()));
    }
    Ok(())
}

/// Simulated generator for `--demo`.
pub(crate) async fn demo(mut cmds: mpsc::UnboundedReceiver<GenCommand>, out: Out) {
    out.send(Event::GenState("Connecting".into()));
    sleep(Duration::from_millis(900)).await;
    out.send(Event::GenState("Connected".into()));
    let mut s = GenStatus {
        running: Some(false),
        fuel_percent: Some(68),
        run_minutes: Some(0),
        power_w: Some(0),
        total_minutes: Some(4317),
        state: Some(0),
        fault: Some(0),
        eco: Some(true),
        voltage: Some(0),
        frequency: Some(0),
        serial: Some("MXR4000GT-DEMO".into()),
        ..Default::default()
    };
    let mut tick = interval(Duration::from_secs(1));
    let mut secs: u32 = 0;
    loop {
        tokio::select! {
            Some((dp, v)) = cmds.recv() => {
                sleep(Duration::from_millis(if dp == t::dp::SWITCH { 2500 } else { 300 })).await;
                s.apply(dp, &v);
                if dp == t::dp::SWITCH {
                    let on = s.running == Some(true);
                    s.state = Some(on as i64);
                    s.run_minutes = Some(0);
                    secs = 0;
                }
            }
            _ = tick.tick() => {
                secs += 1;
                if s.running == Some(true) {
                    let eco = s.eco == Some(true);
                    s.power_w = Some(if eco { 410 } else { 445 } + (secs as i64 * 37 % 23));
                    s.voltage = Some(230);
                    s.frequency = Some(50);
                    s.run_minutes = Some((secs / 60) as i64);
                    if secs.is_multiple_of(90) { s.fuel_percent = s.fuel_percent.map(|f| (f - 1).max(0)); }
                } else {
                    s.power_w = Some(0);
                    s.voltage = Some(0);
                    s.frequency = Some(0);
                }
            }
        }
        out.send(Event::GenStatus(s.clone()));
    }
}
