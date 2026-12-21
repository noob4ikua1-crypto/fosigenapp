//! Fossibot / SYDPOWER (BrightEMS) Bluetooth LE protocol.
//!
//! Reverse-engineered by the open-source ESP-FBot project
//! (<https://github.com/ylianst/esp-fbot>):
//!
//! * GATT service `0000a002-…`, write characteristic `c304`, notify characteristic `c305`.
//! * Frames are Modbus-like: `[0x11, func, reg_hi, reg_lo, val_hi, val_lo, crc_hi, crc_lo]`
//!   - `0x04` read input registers (live status)
//!   - `0x03` read holding registers (settings)
//!   - `0x06` write a single register (controls)
//! * CRC-16/Modbus, appended **high byte first**.
//! * In replies, register `N` is at byte offset `6 + 2*N`, big endian.

use uuid::Uuid;

pub const SERVICE_UUID: Uuid = Uuid::from_u128(0x0000a002_0000_1000_8000_00805f9b34fb);
pub const WRITE_CHAR_UUID: Uuid = Uuid::from_u128(0x0000c304_0000_1000_8000_00805f9b34fb);
pub const NOTIFY_CHAR_UUID: Uuid = Uuid::from_u128(0x0000c305_0000_1000_8000_00805f9b34fb);

pub const ADDRESS: u8 = 0x11;
pub const FUNC_READ_HOLDING: u8 = 0x03;
pub const FUNC_READ_INPUT: u8 = 0x04;
pub const FUNC_WRITE: u8 = 0x06;
pub const REG_COUNT: u16 = 80;

// Control (holding) registers
pub const REG_USB: u16 = 24;
pub const REG_DC: u16 = 25;
pub const REG_AC: u16 = 26;
pub const REG_LIGHT: u16 = 27;
pub const REG_KEY_SOUND: u16 = 56;
pub const REG_AC_SILENT: u16 = 57;
pub const REG_DISCHARGE_LIMIT: u16 = 66;
pub const REG_CHARGE_LIMIT: u16 = 67;

pub const LIGHT_MODES: [&str; 4] = ["Off", "On", "SOS", "Flashing"];

// Bits of input register 41
const BIT_USB: u16 = 1 << 9;
const BIT_DC: u16 = 1 << 10;
const BIT_AC: u16 = 1 << 11;
const BIT_LIGHT: u16 = 1 << 12;

/// Names that BrightEMS stations advertise with.
pub const NAME_HINTS: [&str; 8] = [
    "FOSSIBOT", "POWER", "SYD", "AFERIY", "F2400", "F3600", "P210", "P310",
];

pub fn crc16_modbus(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &b in data {
        crc ^= b as u16;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xA001
            } else {
                crc >> 1
            };
        }
    }
    crc
}

pub fn build_frame(func: u8, reg: u16, value: u16) -> Vec<u8> {
    let mut f = vec![ADDRESS, func];
    f.extend_from_slice(&reg.to_be_bytes());
    f.extend_from_slice(&value.to_be_bytes());
    let crc = crc16_modbus(&f);
    f.extend_from_slice(&crc.to_be_bytes());
    f
}

pub fn read_status_cmd() -> Vec<u8> {
    build_frame(FUNC_READ_INPUT, 0, REG_COUNT)
}
pub fn read_settings_cmd() -> Vec<u8> {
    build_frame(FUNC_READ_HOLDING, 0, REG_COUNT)
}
pub fn write_cmd(reg: u16, value: u16) -> Vec<u8> {
    build_frame(FUNC_WRITE, reg, value)
}

pub fn get_reg(data: &[u8], index: usize) -> u16 {
    let off = 6 + index * 2;
    if off + 1 >= data.len() {
        return 0;
    }
    u16::from_be_bytes([data[off], data[off + 1]])
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    pub battery_percent: f32,
    pub extra1_percent: Option<f32>,
    pub extra2_percent: Option<f32>,
    pub input_w: u16,
    pub ac_input_w: u16,
    pub dc_input_w: u16,
    pub output_w: u16,
    pub total_w: u16,
    pub system_w: u16,
    pub ac_out_voltage: f32,
    pub ac_out_freq: f32,
    pub ac_in_freq: f32,
    pub minutes_to_full: u16,
    pub minutes_remaining: u16,
    pub charge_level_w: u16,
    pub usb_on: bool,
    pub dc_on: bool,
    pub ac_on: bool,
    pub light_on: bool,
    /// (port name, watts)
    pub usb_ports_w: Vec<(&'static str, f32)>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Settings {
    pub light_mode: usize,
    pub key_sound: bool,
    pub ac_silent: bool,
    pub discharge_limit: f32,
    pub charge_limit: f32,
}

pub fn parse_status(d: &[u8]) -> Status {
    let r = |i| get_reg(d, i);
    let extra = |i| {
        let raw = r(i);
        let v = raw as f32 / 10.0 - 1.0; // 0 = not connected, 1..101 otherwise
        (raw > 0 && (0.0..=100.0).contains(&v)).then_some(v)
    };
    let lvl = r(2);
    let flags = r(41);
    Status {
        battery_percent: r(56) as f32 / 10.0,
        extra1_percent: extra(53),
        extra2_percent: extra(55),
        ac_input_w: r(3),
        dc_input_w: r(4),
        input_w: r(6),
        total_w: r(20),
        system_w: r(21),
        output_w: r(39),
        ac_out_voltage: r(18) as f32 * 0.1,
        ac_out_freq: r(19) as f32 * 0.1,
        ac_in_freq: r(22) as f32 * 0.01,
        minutes_to_full: r(58),
        minutes_remaining: r(59),
        charge_level_w: if (1..=5).contains(&lvl) {
            300 + (lvl - 1) * 200
        } else {
            0
        },
        usb_on: flags & BIT_USB != 0,
        dc_on: flags & BIT_DC != 0,
        ac_on: flags & BIT_AC != 0,
        light_on: flags & BIT_LIGHT != 0,
        usb_ports_w: vec![
            ("USB-A1", r(30) as f32 * 0.1),
            ("USB-A2", r(31) as f32 * 0.1),
            ("USB-C1", r(34) as f32 * 0.1),
            ("USB-C2", r(35) as f32 * 0.1),
            ("USB-C3", r(36) as f32 * 0.1),
            ("USB-C4", r(37) as f32 * 0.1),
        ],
    }
}

pub fn parse_settings(d: &[u8]) -> Settings {
    let r = |i: u16| get_reg(d, i as usize);
    let light = r(REG_LIGHT) as usize;
    Settings {
        light_mode: if light < LIGHT_MODES.len() { light } else { 0 },
        key_sound: r(REG_KEY_SOUND) == 1,
        ac_silent: r(REG_AC_SILENT) == 1,
        discharge_limit: r(REG_DISCHARGE_LIMIT) as f32 / 10.0,
        charge_limit: r(REG_CHARGE_LIMIT) as f32 / 10.0,
    }
}

/// A decoded reply from the station.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Status(Status),
    Settings(Settings),
}

pub fn parse_reply(frame: &[u8]) -> Option<Reply> {
    match *frame.get(1)? {
        FUNC_READ_INPUT => Some(Reply::Status(parse_status(frame))),
        FUNC_READ_HOLDING => Some(Reply::Settings(parse_settings(frame))),
        _ => None,
    }
}

/// BLE notifications can arrive in several chunks; this glues them into whole replies.
#[derive(Default)]
pub struct FrameAssembler {
    buf: Vec<u8>,
}

impl FrameAssembler {
    /// header(6) + 80 registers(160) + crc(2)
    pub const FULL_LEN: usize = 6 + REG_COUNT as usize * 2 + 2;
    const MIN_STATUS_LEN: usize = 6 + 60 * 2; // reaches register 59
    const MIN_SETTINGS_LEN: usize = 6 + 68 * 2; // reaches register 67

    pub fn feed(&mut self, chunk: &[u8]) -> Option<Vec<u8>> {
        let starts_reply = chunk.len() >= 2
            && chunk[0] == ADDRESS
            && (chunk[1] == FUNC_READ_INPUT || chunk[1] == FUNC_READ_HOLDING);
        if starts_reply {
            self.buf = chunk.to_vec();
        } else if !self.buf.is_empty() {
            self.buf.extend_from_slice(chunk);
        } else {
            return None;
        }
        if self.buf.len() >= Self::FULL_LEN {
            let frame = self.buf[..Self::FULL_LEN].to_vec();
            self.buf.clear();
            return Some(frame);
        }
        None
    }

    /// Returns a partial reply if it is long enough to be useful
    /// (some firmwares send fewer bytes than the full 80 registers).
    pub fn flush(&mut self) -> Option<Vec<u8>> {
        if self.buf.len() < 2 {
            self.buf.clear();
            return None;
        }
        let need = if self.buf[1] == FUNC_READ_INPUT {
            Self::MIN_STATUS_LEN
        } else {
            Self::MIN_SETTINGS_LEN
        };
        let frame = std::mem::take(&mut self.buf);
        (frame.len() >= need).then_some(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_reply(func: u8, regs: &[(usize, u16)]) -> Vec<u8> {
        let mut r = [0u16; 80];
        for &(i, v) in regs {
            r[i] = v;
        }
        let mut f = vec![ADDRESS, func, 0, 0, 0, 80];
        for v in r {
            f.extend_from_slice(&v.to_be_bytes());
        }
        let crc = crc16_modbus(&f);
        f.extend_from_slice(&crc.to_be_bytes());
        f
    }

    #[test]
    fn commands_match_reference() {
        // Same bytes the Python version / ESP-FBot produce
        assert_eq!(
            read_status_cmd(),
            [0x11, 0x04, 0x00, 0x00, 0x00, 0x50, 0xa6, 0xf2]
        );
        assert_eq!(
            write_cmd(REG_AC, 1),
            [0x11, 0x06, 0x00, 0x1a, 0x00, 0x01, 0x5d, 0x6b]
        );
    }

    #[test]
    fn status_parses_from_chunks() {
        let frame = fake_reply(
            FUNC_READ_INPUT,
            &[
                (56, 734),
                (6, 420),
                (39, 150),
                (41, BIT_AC | BIT_USB),
                (59, 600),
                (55, 512),
                (2, 3),
            ],
        );
        let mut a = FrameAssembler::default();
        let mut out = None;
        for chunk in frame.chunks(20) {
            if let Some(f) = a.feed(chunk) {
                out = Some(f);
            }
        }
        let Some(Reply::Status(s)) = parse_reply(&out.unwrap()) else {
            panic!("no status")
        };
        assert!((s.battery_percent - 73.4).abs() < 0.01);
        assert_eq!(
            (s.input_w, s.output_w, s.minutes_remaining, s.charge_level_w),
            (420, 150, 600, 700)
        );
        assert!(s.ac_on && s.usb_on && !s.dc_on && !s.light_on);
        assert_eq!(s.extra1_percent, None);
        assert!((s.extra2_percent.unwrap() - 50.2).abs() < 0.01);
    }

    #[test]
    fn settings_parse() {
        let frame = fake_reply(FUNC_READ_HOLDING, &[(27, 2), (57, 1), (66, 50), (67, 900)]);
        let Some(Reply::Settings(s)) = parse_reply(&frame) else {
            panic!()
        };
        assert_eq!(s.light_mode, 2);
        assert!(s.ac_silent && !s.key_sound);
        assert_eq!((s.discharge_limit, s.charge_limit), (5.0, 90.0));
    }

    #[test]
    fn short_reply_is_flushed() {
        let frame = fake_reply(FUNC_READ_INPUT, &[(56, 1000)]);
        let mut a = FrameAssembler::default();
        assert!(a.feed(&frame[..130]).is_none());
        let f = a.flush().expect("partial frame should be usable");
        assert!(matches!(parse_reply(&f), Some(Reply::Status(s)) if s.battery_percent == 100.0));
    }
}
