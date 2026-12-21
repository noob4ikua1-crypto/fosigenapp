//! Simulated station so the UI can be tried without hardware (`--demo`).

use std::collections::HashMap;
use std::time::Duration;

use tokio::sync::mpsc;

use crate::ble::{Event, Out};
use crate::protocol::{self as p, Settings, Status};

pub(crate) async fn run(mut writes: mpsc::UnboundedReceiver<(u16, u16)>, out: Out) {
    let mut regs: HashMap<u16, u16> = HashMap::from([
        (p::REG_USB, 1),
        (p::REG_DC, 0),
        (p::REG_AC, 1),
        (p::REG_LIGHT, 0),
        (p::REG_KEY_SOUND, 1),
        (p::REG_AC_SILENT, 0),
        (p::REG_DISCHARGE_LIMIT, 50),
        (p::REG_CHARGE_LIMIT, 1000),
    ]);
    out.state("Connecting");
    tokio::time::sleep(Duration::from_millis(700)).await;
    out.state("Connected");
    send_settings(&regs, &out);

    let mut pct: f32 = 73.0;
    let mut t: f32 = 0.0;
    let mut seed: u32 = 12345;
    let mut noise = move |range: i32| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        ((seed >> 16) as i32 % (2 * range + 1)) - range
    };
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            Some((reg, value)) = writes.recv() => {
                regs.insert(reg, value);
                tokio::time::sleep(Duration::from_millis(200)).await;
                send_settings(&regs, &out);
            }
            _ = tick.tick() => {
                let on = |r| regs.get(&r).copied().unwrap_or(0) != 0;
                let solar = (380.0 + 120.0 * (t / 15.0).sin()) as i32 + noise(15);
                let solar = solar.max(0) as u16;
                let output = (if on(p::REG_AC) { 140 + noise(8) } else { 0 }
                    + if on(p::REG_USB) { 12 } else { 0 }
                    + if on(p::REG_DC) { 25 } else { 0 }
                    + if on(p::REG_LIGHT) { 3 } else { 0 }) as u16;
                let net = solar as f32 - output as f32;
                pct = (pct + net / 3000.0).clamp(0.0, 100.0);
                let s = Status {
                    battery_percent: (pct * 10.0).round() / 10.0,
                    input_w: solar,
                    dc_input_w: solar,
                    output_w: output,
                    ac_out_voltage: if on(p::REG_AC) { 230.0 } else { 0.0 },
                    ac_out_freq: if on(p::REG_AC) { 50.0 } else { 0.0 },
                    minutes_to_full: if net > 0.0 { ((100.0 - pct) / 100.0 * 2048.0 / net * 60.0) as u16 } else { 0 },
                    minutes_remaining: if net < 0.0 { (pct / 100.0 * 2048.0 / -net * 60.0) as u16 } else { 0 },
                    usb_on: on(p::REG_USB),
                    dc_on: on(p::REG_DC),
                    ac_on: on(p::REG_AC),
                    light_on: on(p::REG_LIGHT),
                    usb_ports_w: vec![("USB-C1", if on(p::REG_USB) { 12.0 } else { 0.0 })],
                    ..Default::default()
                };
                out.send(Event::Status(s));
                t += 1.0;
            }
        }
    }
}

fn send_settings(regs: &HashMap<u16, u16>, out: &Out) {
    let r = |k| regs.get(&k).copied().unwrap_or(0);
    out.send(Event::Settings(Settings {
        light_mode: r(p::REG_LIGHT) as usize,
        key_sound: r(p::REG_KEY_SOUND) == 1,
        ac_silent: r(p::REG_AC_SILENT) == 1,
        discharge_limit: r(p::REG_DISCHARGE_LIMIT) as f32 / 10.0,
        charge_limit: r(p::REG_CHARGE_LIMIT) as f32 / 10.0,
    }));
}
