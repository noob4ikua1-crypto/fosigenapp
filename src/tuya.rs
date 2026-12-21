//! Tuya Bluetooth LE protocol (v3/v4), as used by MaxPeedingRods generators
//! (MXR4000GT, Bluetooth module MXR4000GT-BL, Tuya product `jlblyn8z`).
//!
//! Based on the open-source implementations in
//! <https://github.com/PlusPlus-ua/ha_tuya_ble> / <https://github.com/chedim/ha_mxpdrodsgen_ble>
//! and <https://github.com/hanneshoerti/MAXpeedingrods-MXR-4000GT-ESP32-MQTT>:
//!
//! ```text
//! Fragment:  [frag no. varint][only in frag 0: total length varint + 0x20][data…]   (≤ 20 bytes)
//! Message:   [security flag 1][IV 16][AES-128-CBC ciphertext]
//! Plaintext: seq u32 | response_to u32 | code u16 | len u16 | data | CRC16-Modbus u16 | zero pad to 16
//! Flag 4 → login key   = MD5(local_key[0..6])
//! Flag 5 → session key = MD5(local_key[0..6] + srand), srand = DEVICE_INFO reply data[6..12]
//! ```

use aes::cipher::{block_padding::NoPadding, BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use md5::{Digest, Md5};
use uuid::Uuid;

use crate::protocol::crc16_modbus;

type Enc = cbc::Encryptor<aes::Aes128>;
type Dec = cbc::Decryptor<aes::Aes128>;

pub const NOTIFY_CHAR_UUID: Uuid = Uuid::from_u128(0x00002b10_0000_1000_8000_00805f9b34fb);
pub const WRITE_CHAR_UUID: Uuid = Uuid::from_u128(0x00002b11_0000_1000_8000_00805f9b34fb);
/// Service UUIDs Tuya BLE devices advertise.
pub const SERVICE_UUIDS: [Uuid; 3] = [
    Uuid::from_u128(0x00001910_0000_1000_8000_00805f9b34fb),
    Uuid::from_u128(0x0000a201_0000_1000_8000_00805f9b34fb),
    Uuid::from_u128(0x0000fd50_0000_1000_8000_00805f9b34fb),
];
pub const MANUFACTURER_ID: u16 = 0x07D0;

const FRAGMENT_SIZE: usize = 20; // MTU 23 - 3
const PROTOCOL_HEADER: u8 = 0x20; // version 2 << 4, same as the original app

pub mod code {
    pub const DEVICE_INFO: u16 = 0x0000;
    pub const PAIR: u16 = 0x0001;
    pub const SEND_DPS: u16 = 0x0002;
    pub const DEVICE_STATUS: u16 = 0x0003;
    pub const SEND_DPS_V4: u16 = 0x0027;
    pub const RECV_DP: u16 = 0x8001;
    pub const RECV_TIME_DP: u16 = 0x8003;
    pub const RECV_SIGN_DP: u16 = 0x8004;
    pub const RECV_SIGN_TIME_DP: u16 = 0x8005;
    pub const RECV_DP_V4: u16 = 0x8006;
    pub const RECV_TIME_DP_V4: u16 = 0x8007;
    pub const TIME1_REQ: u16 = 0x8011;
    pub const TIME2_REQ: u16 = 0x8012;
}

pub const FLAG_LOGIN: u8 = 4;
pub const FLAG_SESSION: u8 = 5;

// ----------------------------------------------------------------------------- credentials
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Credentials {
    pub local_key: String,
    pub uuid: String,
    pub device_id: String,
}

impl Credentials {
    pub fn validate(&self) -> Result<(), String> {
        if !self.local_key.is_ascii() || self.local_key.len() < 6 {
            return Err("The local key must be at least 6 plain characters.".into());
        }
        if self.uuid.trim().is_empty() || self.device_id.trim().is_empty() {
            return Err("Fill in the UUID and the Device ID too.".into());
        }
        Ok(())
    }
    fn lk6(&self) -> &[u8] {
        &self.local_key.as_bytes()[..6]
    }
    pub fn login_key(&self) -> [u8; 16] {
        Md5::digest(self.lk6()).into()
    }
    pub fn session_key(&self, srand: &[u8]) -> [u8; 16] {
        let mut h = Md5::new();
        h.update(self.lk6());
        h.update(srand);
        h.finalize().into()
    }
    /// uuid + local_key[0..6] + device_id, zero-padded (or cut) to 44 bytes.
    pub fn pair_request(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(44);
        v.extend_from_slice(self.uuid.trim().as_bytes());
        v.extend_from_slice(self.lk6());
        v.extend_from_slice(self.device_id.trim().as_bytes());
        v.resize(44, 0);
        v
    }
}

// ----------------------------------------------------------------------------- varints
pub fn put_varint(out: &mut Vec<u8>, mut v: u32) {
    loop {
        let mut b = (v & 0x7F) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        out.push(b);
        if v == 0 {
            break;
        }
    }
}

pub fn get_varint(d: &[u8], pos: &mut usize) -> Option<u32> {
    let mut r: u32 = 0;
    for i in 0..5 {
        let b = *d.get(*pos)?;
        *pos += 1;
        r |= ((b & 0x7F) as u32) << (7 * i);
        if b & 0x80 == 0 {
            return Some(r);
        }
    }
    None
}

// ----------------------------------------------------------------------------- messages
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub seq: u32,
    pub response_to: u32,
    pub code: u16,
    pub data: Vec<u8>,
}

/// Encrypts a message and splits it into ≤20-byte BLE fragments.
pub fn build_fragments(msg: &Message, flag: u8, key: &[u8; 16], iv: [u8; 16]) -> Vec<Vec<u8>> {
    let mut raw = Vec::with_capacity(32 + msg.data.len());
    raw.extend_from_slice(&msg.seq.to_be_bytes());
    raw.extend_from_slice(&msg.response_to.to_be_bytes());
    raw.extend_from_slice(&msg.code.to_be_bytes());
    raw.extend_from_slice(&(msg.data.len() as u16).to_be_bytes());
    raw.extend_from_slice(&msg.data);
    let crc = crc16_modbus(&raw);
    raw.extend_from_slice(&crc.to_be_bytes());
    while raw.len() % 16 != 0 {
        raw.push(0);
    }
    let n = raw.len();
    let ct = Enc::new(key.into(), &iv.into())
        .encrypt_padded_mut::<NoPadding>(&mut raw, n)
        .expect("block aligned")
        .to_vec();

    let mut whole = Vec::with_capacity(17 + ct.len());
    whole.push(flag);
    whole.extend_from_slice(&iv);
    whole.extend_from_slice(&ct);

    let mut out = Vec::new();
    let (mut pos, mut num) = (0usize, 0u32);
    while pos < whole.len() {
        let mut f = Vec::with_capacity(FRAGMENT_SIZE);
        put_varint(&mut f, num);
        if num == 0 {
            put_varint(&mut f, whole.len() as u32);
            f.push(PROTOCOL_HEADER);
        }
        let take = (FRAGMENT_SIZE - f.len()).min(whole.len() - pos);
        f.extend_from_slice(&whole[pos..pos + take]);
        pos += take;
        num += 1;
        out.push(f);
    }
    out
}

#[derive(Debug, PartialEq)]
pub enum DecodeError {
    BadLength,
    UnknownFlag(u8),
    /// Wrong key (or corrupted data): length or CRC doesn't check out.
    BadCrc,
}

/// Decrypts a reassembled message. `session_key` is None until the handshake is done.
pub fn decode(
    buf: &[u8],
    login_key: &[u8; 16],
    session_key: Option<&[u8; 16]>,
) -> Result<Message, DecodeError> {
    if buf.len() < 33 || !(buf.len() - 17).is_multiple_of(16) {
        return Err(DecodeError::BadLength);
    }
    let key = match buf[0] {
        FLAG_LOGIN => login_key,
        FLAG_SESSION => session_key.ok_or(DecodeError::UnknownFlag(5))?,
        f => return Err(DecodeError::UnknownFlag(f)),
    };
    let iv: [u8; 16] = buf[1..17].try_into().unwrap();
    let mut raw = buf[17..].to_vec();
    let raw = Dec::new(key.into(), &iv.into())
        .decrypt_padded_mut::<NoPadding>(&mut raw)
        .map_err(|_| DecodeError::BadLength)?;
    let be32 = |o: usize| u32::from_be_bytes(raw[o..o + 4].try_into().unwrap());
    let be16 = |o: usize| u16::from_be_bytes(raw[o..o + 2].try_into().unwrap());
    let len = be16(10) as usize;
    if 12 + len + 2 > raw.len() {
        return Err(DecodeError::BadCrc);
    }
    if be16(12 + len) != crc16_modbus(&raw[..12 + len]) {
        return Err(DecodeError::BadCrc);
    }
    Ok(Message {
        seq: be32(0),
        response_to: be32(4),
        code: be16(8),
        data: raw[12..12 + len].to_vec(),
    })
}

/// Glues incoming notification fragments back into whole encrypted messages.
#[derive(Default)]
pub struct Reassembler {
    buf: Vec<u8>,
    expected_len: usize,
    next_num: u32,
}

impl Reassembler {
    pub fn feed(&mut self, frag: &[u8]) -> Option<Vec<u8>> {
        let mut p = 0;
        let num = get_varint(frag, &mut p)?;
        if num == 0 {
            let total = get_varint(frag, &mut p)? as usize;
            p += 1; // protocol version byte
            self.buf.clear();
            self.expected_len = total;
            self.next_num = 0;
        }
        if self.expected_len == 0 || num != self.next_num || p > frag.len() {
            self.expected_len = 0;
            return None;
        }
        self.buf.extend_from_slice(&frag[p..]);
        self.next_num += 1;
        if self.buf.len() >= self.expected_len {
            let mut out = std::mem::take(&mut self.buf);
            out.truncate(self.expected_len);
            self.expected_len = 0;
            return Some(out);
        }
        None
    }
}

// ----------------------------------------------------------------------------- datapoints
#[derive(Debug, Clone, PartialEq)]
pub enum DpValue {
    Raw(Vec<u8>),
    Bool(bool),
    Value(i32),
    Str(String),
    Enum(i32),
    Bitmap(u32),
}

impl DpValue {
    fn type_id(&self) -> u8 {
        match self {
            DpValue::Raw(_) => 0,
            DpValue::Bool(_) => 1,
            DpValue::Value(_) => 2,
            DpValue::Str(_) => 3,
            DpValue::Enum(_) => 4,
            DpValue::Bitmap(_) => 5,
        }
    }
    fn bytes(&self) -> Vec<u8> {
        match self {
            DpValue::Raw(b) => b.clone(),
            DpValue::Bool(b) => vec![*b as u8],
            DpValue::Value(v) => v.to_be_bytes().to_vec(),
            DpValue::Str(s) => s.as_bytes().to_vec(),
            DpValue::Enum(v) => vec![*v as u8],
            DpValue::Bitmap(v) => v.to_be_bytes().to_vec(),
        }
    }
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            DpValue::Bool(b) => Some(*b as i64),
            DpValue::Value(v) | DpValue::Enum(v) => Some(*v as i64),
            DpValue::Bitmap(v) => Some(*v as i64),
            _ => None,
        }
    }
}

fn be_int(b: &[u8]) -> i64 {
    if b.is_empty() {
        return 0;
    }
    let mut r: i64 = if b[0] & 0x80 != 0 { -1 } else { 0 };
    for &x in b.iter().take(8) {
        r = (r << 8) | x as i64;
    }
    r
}

/// Parses `[id][type][len (1 or 2 bytes)][value]…` starting at `pos`.
pub fn parse_dps(d: &[u8], mut pos: usize, len_size: usize) -> Vec<(u8, DpValue)> {
    let mut out = Vec::new();
    while d.len() >= pos + 2 + len_size {
        let id = d[pos];
        let t = d[pos + 1];
        let l = if len_size == 1 {
            d[pos + 2] as usize
        } else {
            u16::from_be_bytes([d[pos + 2], d[pos + 3]]) as usize
        };
        pos += 2 + len_size;
        if pos + l > d.len() {
            break;
        }
        let v = &d[pos..pos + l];
        let val = match t {
            0 => DpValue::Raw(v.to_vec()),
            1 => DpValue::Bool(v.iter().any(|&b| b != 0)),
            2 => DpValue::Value(be_int(v) as i32),
            3 => DpValue::Str(
                String::from_utf8_lossy(v)
                    .trim_end_matches('\0')
                    .to_string(),
            ),
            4 => DpValue::Enum(be_int(v) as i32),
            5 => DpValue::Bitmap(be_int(v) as u32),
            _ => break,
        };
        out.push((id, val));
        pos += l;
    }
    out
}

/// Skips the timestamp in TIME_DP messages: type 0 = 13 ASCII ms digits, type 1 = u32 seconds.
pub fn skip_timestamp(d: &[u8], pos: usize) -> usize {
    match d.get(pos) {
        Some(0) => pos + 14,
        Some(1) => pos + 5,
        _ => d.len(),
    }
}

/// Payload for SEND_DPS (protocol v3: 1-byte length) or SEND_DPS_V4 (2-byte length, with header).
pub fn encode_dp(id: u8, value: &DpValue, protocol_version: u8, dp_seq: u32) -> (u16, Vec<u8>) {
    let b = value.bytes();
    let mut out = Vec::new();
    if protocol_version >= 4 {
        out.push(0);
        out.extend_from_slice(&dp_seq.to_be_bytes());
        out.extend_from_slice(&[id, value.type_id()]);
        out.extend_from_slice(&(b.len() as u16).to_be_bytes());
        out.extend_from_slice(&b);
        (code::SEND_DPS_V4, out)
    } else {
        out.extend_from_slice(&[id, value.type_id(), b.len() as u8]);
        out.extend_from_slice(&b);
        (code::SEND_DPS, out)
    }
}

/// Reply to TIME1_REQ: unix ms as ASCII + timezone (i16 BE, 1/100 h).
pub fn time1_reply() -> Vec<u8> {
    let now = chrono::Local::now();
    let mut v = now.timestamp_millis().to_string().into_bytes();
    v.extend_from_slice(&tz_hundredths(&now).to_be_bytes());
    v
}

/// Reply to TIME2_REQ: yy mm dd hh mi ss weekday(Mon=0) + timezone.
pub fn time2_reply() -> Vec<u8> {
    use chrono::{Datelike, Timelike};
    let n = chrono::Local::now();
    let mut v = vec![
        (n.year() % 100) as u8,
        n.month() as u8,
        n.day() as u8,
        n.hour() as u8,
        n.minute() as u8,
        n.second() as u8,
        n.weekday().num_days_from_monday() as u8,
    ];
    v.extend_from_slice(&tz_hundredths(&n).to_be_bytes());
    v
}

fn tz_hundredths(now: &chrono::DateTime<chrono::Local>) -> i16 {
    (now.offset().local_minus_utc() / 36) as i16
}

// ----------------------------------------------------------------------------- generator model
pub mod dp {
    pub const SWITCH: u8 = 101;
    pub const FUEL: u8 = 102;
    pub const RUN_MIN: u8 = 103;
    pub const POWER: u8 = 104;
    pub const TOTAL_MIN: u8 = 105;
    pub const STATE: u8 = 106;
    pub const FAULT: u8 = 107;
    pub const ECO: u8 = 108;
    pub const OIL_ALARM: u8 = 109;
    pub const VOLTAGE: u8 = 110;
    pub const FREQUENCY: u8 = 111;
    pub const RPM: u8 = 112;
    pub const SERIAL: u8 = 114;
    pub const BATTERY: u8 = 115;
}

/// Fault bits of DP 107 (translated from the device data model; not verified on hardware).
pub const FAULT_NAMES: [&str; 15] = [
    "",
    "Overload",
    "Short circuit",
    "Undervoltage",
    "DC bus voltage too high",
    "DC bus voltage too low",
    "Zero-crossing fault",
    "Overheating",
    "Hardware overcurrent",
    "Frequency mismatch",
    "Engine speed too low",
    "Voltage unbalanced",
    "Stopped by command",
    "Encryption error",
    "Master/slave communication",
];

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GenStatus {
    pub running: Option<bool>,
    pub fuel_percent: Option<i64>,
    pub run_minutes: Option<i64>,
    pub power_w: Option<i64>,
    pub total_minutes: Option<i64>,
    /// 0 stopped, 1 running, 2 protection
    pub state: Option<i64>,
    pub fault: Option<u32>,
    pub eco: Option<bool>,
    pub oil_change_due: Option<bool>,
    pub voltage: Option<i64>,
    pub frequency: Option<i64>,
    pub rpm: Option<i64>,
    pub serial: Option<String>,
    pub battery_percent: Option<i64>,
}

impl GenStatus {
    pub fn apply(&mut self, id: u8, v: &DpValue) {
        let n = v.as_i64();
        match id {
            dp::SWITCH => self.running = n.map(|x| x != 0),
            dp::FUEL => self.fuel_percent = n,
            dp::RUN_MIN => self.run_minutes = n,
            dp::POWER => self.power_w = n,
            dp::TOTAL_MIN => self.total_minutes = n,
            dp::STATE => self.state = n,
            dp::FAULT => self.fault = n.map(|x| x as u32),
            dp::ECO => self.eco = n.map(|x| x != 0),
            dp::OIL_ALARM => self.oil_change_due = n.map(|x| x != 0),
            dp::VOLTAGE => self.voltage = n,
            dp::FREQUENCY => self.frequency = n,
            dp::RPM => self.rpm = n,
            dp::SERIAL => {
                if let DpValue::Str(s) = v {
                    self.serial = Some(s.clone());
                }
            }
            dp::BATTERY => self.battery_percent = n,
            _ => {}
        }
    }

    pub fn state_text(&self) -> &'static str {
        match self.state {
            Some(1) => "Running",
            Some(2) => "Protection",
            Some(0) => "Stopped",
            _ => match self.running {
                Some(true) => "Running",
                Some(false) => "Stopped",
                None => "Unknown",
            },
        }
    }

    pub fn faults(&self) -> Vec<&'static str> {
        let f = self.fault.unwrap_or(0);
        (1..FAULT_NAMES.len())
            .filter(|&b| f & (1 << b) != 0)
            .map(|b| FAULT_NAMES[b])
            .collect()
    }
}

pub fn random_iv() -> [u8; 16] {
    let mut iv = [0u8; 16];
    getrandom::getrandom(&mut iv).expect("system random source");
    iv
}

#[cfg(test)]
mod tests {
    use super::*;

    fn creds() -> Credentials {
        Credentials {
            local_key: "abcdef0123456789".into(),
            uuid: "uuid0123456789ab".into(),
            device_id: "bf1234567890abcdefgh".into(),
        }
    }

    fn roundtrip(
        msg: &Message,
        flag: u8,
        key: &[u8; 16],
        session: Option<&[u8; 16]>,
        login: &[u8; 16],
    ) -> (usize, Message) {
        let frags = build_fragments(msg, flag, key, random_iv());
        assert!(frags.iter().all(|f| f.len() <= 20));
        let mut r = Reassembler::default();
        let mut whole = None;
        for f in &frags {
            if let Some(w) = r.feed(f) {
                whole = Some(w);
            }
        }
        let whole = whole.expect("reassembled");
        (
            whole.len(),
            decode(&whole, login, session).expect("decodes"),
        )
    }

    #[test]
    fn varint_roundtrip() {
        for v in [0u32, 1, 127, 128, 300, 16384, 1 << 28] {
            let mut b = vec![];
            put_varint(&mut b, v);
            let mut p = 0;
            assert_eq!(get_varint(&b, &mut p), Some(v));
            assert_eq!(p, b.len());
        }
    }

    #[test]
    fn handshake_packet_sizes_match_original_app() {
        // The ESP32 project reports 33 / 81 / 33-byte messages for DEVICE_INFO, PAIR and DEVICE_STATUS,
        // matching a capture of the original app.
        let c = creds();
        let lk = c.login_key();
        let sk = c.session_key(b"RANDOM");
        let info = Message {
            seq: 1,
            response_to: 0,
            code: code::DEVICE_INFO,
            data: vec![],
        };
        assert_eq!(roundtrip(&info, FLAG_LOGIN, &lk, None, &lk).0, 33);
        let pair = Message {
            seq: 2,
            response_to: 0,
            code: code::PAIR,
            data: c.pair_request(),
        };
        let (len, back) = roundtrip(&pair, FLAG_SESSION, &sk, Some(&sk), &lk);
        assert_eq!(len, 81);
        assert_eq!(back, pair);
        let st = Message {
            seq: 3,
            response_to: 0,
            code: code::DEVICE_STATUS,
            data: vec![],
        };
        assert_eq!(roundtrip(&st, FLAG_SESSION, &sk, Some(&sk), &lk).0, 33);
    }

    #[test]
    fn wrong_key_is_detected() {
        let c = creds();
        let sk = c.session_key(b"RANDOM");
        let other = Credentials {
            local_key: "zzzzzz".into(),
            ..c.clone()
        }
        .session_key(b"RANDOM");
        let msg = Message {
            seq: 9,
            response_to: 0,
            code: code::RECV_DP,
            data: vec![101, 1, 1, 1],
        };
        let frags = build_fragments(&msg, FLAG_SESSION, &sk, random_iv());
        let mut r = Reassembler::default();
        let whole = frags.iter().filter_map(|f| r.feed(f)).last().unwrap();
        assert_eq!(
            decode(&whole, &c.login_key(), Some(&other)),
            Err(DecodeError::BadCrc)
        );
    }

    #[test]
    fn pair_request_layout() {
        let p = creds().pair_request();
        assert_eq!(p.len(), 44);
        assert_eq!(&p[..16], b"uuid0123456789ab");
        assert_eq!(&p[16..22], b"abcdef");
        assert_eq!(&p[22..42], b"bf1234567890abcdefgh");
        assert_eq!(&p[42..], &[0, 0]);
    }

    #[test]
    fn generator_datapoints() {
        // switch on, fuel 63 %, power 1250 W, state running, eco on, serial, fault bit 1 (overload)
        let mut d = vec![
            101, 1, 1, 1, 102, 2, 4, 0, 0, 0, 63, 104, 2, 4, 0, 0, 0x04, 0xE2, 106, 4, 1, 1, 108,
            1, 1, 1,
        ];
        d.extend_from_slice(&[107, 5, 2, 0x00, 0x02]);
        d.extend_from_slice(&[114, 3, 4]);
        d.extend_from_slice(b"SN42");
        let mut g = GenStatus::default();
        for (id, v) in parse_dps(&d, 0, 1) {
            g.apply(id, &v);
        }
        assert_eq!(g.running, Some(true));
        assert_eq!(
            (g.fuel_percent, g.power_w, g.state),
            (Some(63), Some(1250), Some(1))
        );
        assert_eq!(g.eco, Some(true));
        assert_eq!(g.serial.as_deref(), Some("SN42"));
        assert_eq!(g.faults(), vec!["Overload"]);
        assert_eq!(g.state_text(), "Running");
    }

    #[test]
    fn dp_commands() {
        assert_eq!(
            encode_dp(dp::SWITCH, &DpValue::Bool(true), 3, 0),
            (code::SEND_DPS, vec![101, 1, 1, 1])
        );
        assert_eq!(
            encode_dp(dp::ECO, &DpValue::Bool(false), 3, 0),
            (code::SEND_DPS, vec![108, 1, 1, 0])
        );
        assert_eq!(
            encode_dp(dp::ECO, &DpValue::Bool(true), 4, 7),
            (code::SEND_DPS_V4, vec![0, 0, 0, 0, 7, 108, 1, 0, 1, 1])
        );
    }

    #[test]
    fn time_replies() {
        assert_eq!(time2_reply().len(), 9);
        assert_eq!(time1_reply().len(), 15); // 13 digits + tz
        assert_eq!(skip_timestamp(&[1, 0, 0, 0, 0, 101], 0), 5);
    }
}
