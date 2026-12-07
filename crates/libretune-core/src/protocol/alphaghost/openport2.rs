//! Tactrix OpenPort 2.0 CDC-ACM USB ASCII protocol driver.
//!
//! Ported from `alphaGhost/tools/openport/openport2.py` (excluding CAN filters,
//! ISO-TP, `fast_init`, and `calculate_key`).

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serialport::SerialPort;

use super::link::KlineBackend;
use super::{map_serial_open_error, AlphaGhostError};

// --- SAE J2534 values ---
pub const ISO9141: u32 = 3;
pub const ISO14230: u32 = 4;
pub const CAN: u32 = 5;
pub const ISO15765: u32 = 6;

pub const ISO9141_NO_CHECKSUM: u32 = 0x0000_0200;
pub const ISO9141_K_LINE_ONLY: u32 = 0x0000_1000;

// --- GET_CONFIG / SET_CONFIG parameter ids ---
pub const DATA_RATE: u32 = 0x01;
pub const LOOPBACK: u32 = 0x03;
pub const P1_MIN: u32 = 0x06;
pub const P1_MAX: u32 = 0x07;
pub const P2_MIN: u32 = 0x08;
pub const P2_MAX: u32 = 0x09;
pub const P3_MIN: u32 = 0x0A;
pub const P3_MAX: u32 = 0x0B;
pub const P4_MIN: u32 = 0x0C;
pub const P4_MAX: u32 = 0x0D;

// --- PassThruSetProgrammingVoltage ---
pub const AUX_PIN: i32 = 0;
pub const BATTERY_PIN: i32 = 16;
pub const VOLTAGE_OFF: i32 = -1;
pub const SHORT_TO_GROUND: i32 = -2;

// --- RxStatus-like flags carried in Message.kind ---
pub const RX: u8 = 0x00;
pub const TX_DONE: u8 = 0x10;
pub const LOOPBACK_MSG: u8 = 0x20;
pub const RX_END: u8 = 0x40;
pub const LB_END: u8 = 0x60;
pub const RX_START: u8 = 0x80;
pub const LB_START: u8 = 0xA0;

const RECONNECT_WAIT: Duration = Duration::from_secs(10);
const CMD_TIMEOUT: Duration = Duration::from_secs(2);

/// One frame received on an OpenPort 2.0 channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub channel: u8,
    pub kind: u8,
    pub data: Vec<u8>,
    pub timestamp: Option<u32>,
}

/// Splits the OpenPort 2.0 CDC-ACM byte stream into ASCII reply lines and
/// binary channel frames (`ar<ch><len><kind><payload>`).
#[derive(Debug, Default)]
pub struct FrameParser {
    buf: Vec<u8>,
}

impl FrameParser {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    /// Feed raw bytes from the device and return `(replies, messages)` parsed so far.
    pub fn feed(&mut self, data: &[u8]) -> (Vec<Vec<u8>>, Vec<Message>) {
        self.buf.extend_from_slice(data);
        let mut replies = Vec::new();
        let mut messages = Vec::new();

        loop {
            let Some(start) = self.buf.windows(2).position(|w| w == b"ar") else {
                // Keep a trailing 'a' that may begin the next "ar..." frame.
                if self.buf.last() == Some(&b'a') {
                    let keep_from = self.buf.len() - 1;
                    self.buf.drain(..keep_from);
                } else {
                    self.buf.clear();
                }
                break;
            };

            if start > 0 {
                self.buf.drain(..start);
            }
            if self.buf.len() < 3 {
                break;
            }

            let third = self.buf[2];
            if (0x30..=0x39).contains(&third) {
                if self.buf.len() < 5 {
                    break;
                }
                let length = self.buf[3] as usize;
                let end = 4 + length;
                if self.buf.len() < end {
                    break;
                }
                let channel = third - 0x30;
                let kind = self.buf[4];
                let payload = &self.buf[5..end];
                messages.push(Self::build_message(channel, kind, payload));
                self.buf.drain(..end);
            } else {
                let Some(eol) = self.buf.windows(2).position(|w| w == b"\r\n") else {
                    break;
                };
                let line = self.buf[..eol].to_vec();
                if line.starts_with(b"arp ") || line.starts_with(b"ary") {
                    let line_str = String::from_utf8_lossy(&line);
                    let parts: Vec<&str> = line_str.split_whitespace().collect();
                    let len_idx = if line.starts_with(b"arp ") { 2 } else { 1 };
                    if let Some(plen) = parts.get(len_idx).and_then(|s| s.parse::<usize>().ok()) {
                        if self.buf.len() < eol + 2 + plen {
                            break;
                        }
                        let full = self.buf[..eol + 2 + plen].to_vec();
                        replies.push(full);
                        self.buf.drain(..eol + 2 + plen);
                        continue;
                    }
                }
                replies.push(line);
                self.buf.drain(..eol + 2);
            }
        }

        (replies, messages)
    }

    fn build_message(channel: u8, kind: u8, payload: &[u8]) -> Message {
        if kind == RX || kind == LOOPBACK_MSG {
            if (u32::from(channel) == CAN || u32::from(channel) == ISO15765) && payload.len() >= 4
            {
                let ts = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
                return Message {
                    channel,
                    kind,
                    data: payload[4..].to_vec(),
                    timestamp: Some(ts),
                };
            }
            return Message {
                channel,
                kind,
                data: payload.to_vec(),
                timestamp: None,
            };
        }
        if payload.len() >= 4 {
            let ts = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
            return Message {
                channel,
                kind,
                data: payload[4..].to_vec(),
                timestamp: Some(ts),
            };
        }
        Message {
            channel,
            kind,
            data: payload.to_vec(),
            timestamp: None,
        }
    }
}

/// Discover Tactrix OpenPort 2.0 CDC-ACM serial device paths.
///
/// On Linux, prioritizes `/dev/serial/by-id/*OpenPort_2.0*`, then
/// `/dev/serial/by-id/*OpenPort*`, then `/dev/ttyACM*`.
pub fn list_devices() -> Vec<String> {
    let mut found = Vec::new();
    let mut push_unique = |path: String| {
        if !found.contains(&path) {
            found.push(path);
        }
    };

    #[cfg(target_os = "linux")]
    {
        if let Ok(entries) = std::fs::read_dir("/dev/serial/by-id") {
            let mut by_id: Vec<String> = entries
                .flatten()
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    if name.contains("OpenPort") {
                        Some(format!("/dev/serial/by-id/{name}"))
                    } else {
                        None
                    }
                })
                .collect();
            by_id.sort();
            // Put OpenPort_2.0 entries before generic *OpenPort* entries.
            by_id.sort_by_key(|p| (!p.contains("OpenPort_2.0"), p.clone()));
            for p in by_id {
                push_unique(p);
            }
        }

        if let Ok(entries) = std::fs::read_dir("/dev") {
            let mut acm: Vec<String> = entries
                .flatten()
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    if name.starts_with("ttyACM") {
                        Some(format!("/dev/{name}"))
                    } else {
                        None
                    }
                })
                .collect();
            acm.sort();
            for p in acm {
                push_unique(p);
            }
        }
    }

    if let Ok(ports) = serialport::available_ports() {
        for info in ports {
            let matches_openport = match &info.port_type {
                serialport::SerialPortType::UsbPort(u) => {
                    u.product
                        .as_deref()
                        .is_some_and(|s| s.to_lowercase().contains("openport"))
                        || u.manufacturer
                            .as_deref()
                            .is_some_and(|s| s.to_lowercase().contains("tactrix"))
                        || (u.vid == 0x0403 && u.pid == 0xCC4D)
                }
                _ => false,
            };
            if matches_openport {
                push_unique(info.port_name);
            }
        }
    }

    found
}

/// Find the first connected OpenPort 2.0 device path.
pub fn find_device() -> Result<String, AlphaGhostError> {
    list_devices().into_iter().next().ok_or_else(|| {
        AlphaGhostError::NotFound(
            "No OpenPort 2.0 found (no /dev/serial/by-id/*OpenPort* or /dev/ttyACM*)".to_string(),
        )
    })
}

#[derive(Debug, Clone)]
struct ChannelRestoreState {
    protocol: u32,
    flags: u32,
    baud: u32,
    config: BTreeMap<u32, u32>,
    pass_all_filter: bool,
}

struct SharedState {
    replies: VecDeque<Vec<u8>>,
    messages: HashMap<u8, VecDeque<Message>>,
    lost: bool,
}

impl SharedState {
    fn new() -> Self {
        Self {
            replies: VecDeque::new(),
            messages: HashMap::new(),
            lost: false,
        }
    }
}

struct ActivePort {
    device: String,
    firmware: String,
    writer: Box<dyn SerialPort>,
    stop: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
}

/// An open Tactrix OpenPort 2.0 USB CDC-ACM session.
pub struct OpenPort2 {
    requested_device: Option<String>,
    auto_reconnect: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
    cmd_lock: Mutex<()>,
    shared: Arc<(Mutex<SharedState>, Condvar)>,
    active: Mutex<Option<ActivePort>>,
    channels: Mutex<BTreeMap<u32, ChannelRestoreState>>,
    reconnects: Mutex<u32>,
}

impl OpenPort2 {
    /// Open the OpenPort 2.0 (or auto-discover if `device` is `None`),
    /// query firmware (`ati`), and open the device session (`ata`).
    pub fn open(device: Option<&str>, auto_reconnect: bool) -> Result<Self, AlphaGhostError> {
        let target = match device {
            Some(d) => d.to_string(),
            None => find_device()?,
        };

        let op = Self {
            requested_device: device.map(str::to_string),
            auto_reconnect: Arc::new(AtomicBool::new(auto_reconnect)),
            closed: Arc::new(AtomicBool::new(false)),
            cmd_lock: Mutex::new(()),
            shared: Arc::new((Mutex::new(SharedState::new()), Condvar::new())),
            active: Mutex::new(None),
            channels: Mutex::new(BTreeMap::new()),
            reconnects: Mutex::new(0),
        };

        {
            let _guard = op.cmd_lock.lock().unwrap();
            op.open_device_locked(&target)?;
        }
        Ok(op)
    }

    pub fn device_path(&self) -> String {
        self.active
            .lock()
            .unwrap()
            .as_ref()
            .map(|a| a.device.clone())
            .unwrap_or_default()
    }

    pub fn firmware_version(&self) -> String {
        self.active
            .lock()
            .unwrap()
            .as_ref()
            .map(|a| a.firmware.clone())
            .unwrap_or_default()
    }

    pub fn is_lost(&self) -> bool {
        self.shared.0.lock().unwrap().lost
    }

    pub fn reconnect_count(&self) -> u32 {
        *self.reconnects.lock().unwrap()
    }

    fn open_device_locked(&self, device: &str) -> Result<(), AlphaGhostError> {
        let mut port = serialport::new(device, 115_200)
            .timeout(Duration::from_millis(50))
            .open()
            .map_err(|e| map_serial_open_error(device, e))?;

        let _ = port.set_data_bits(serialport::DataBits::Eight);
        let _ = port.set_parity(serialport::Parity::None);
        let _ = port.set_stop_bits(serialport::StopBits::One);
        let _ = port.set_flow_control(serialport::FlowControl::None);
        let _ = port.clear(serialport::ClearBuffer::All);

        let reader_port = port
            .try_clone()
            .map_err(|e| AlphaGhostError::Io(std::io::Error::other(e.to_string())))?;

        {
            let mut st = self.shared.0.lock().unwrap();
            st.replies.clear();
            st.messages.clear();
            st.lost = false;
        }

        let stop = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop);
        let shared_clone = Arc::clone(&self.shared);
        let reader = thread::Builder::new()
            .name("openport2-rx".to_string())
            .spawn(move || Self::read_loop(reader_port, stop_clone, shared_clone))
            .map_err(AlphaGhostError::Io)?;

        {
            let mut active = self.active.lock().unwrap();
            *active = Some(ActivePort {
                device: device.to_string(),
                firmware: String::new(),
                writer: port,
                stop,
                reader: Some(reader),
            });
        }

        let init_res = (|| -> Result<String, AlphaGhostError> {
            let fw_line = self.command_locked(b"\r\n\r\nati\r\n", b"ari", CMD_TIMEOUT)?;
            let fw_str = String::from_utf8_lossy(&fw_line).into_owned();
            let fw = fw_str.strip_prefix("ari ").unwrap_or(&fw_str).to_string();
            self.command_locked(b"ata\r\n", b"aro", CMD_TIMEOUT)?;
            Ok(fw)
        })();

        match init_res {
            Ok(fw) => {
                if let Some(active) = self.active.lock().unwrap().as_mut() {
                    active.firmware = fw;
                }
                Ok(())
            }
            Err(e) => {
                self.drop_active_locked();
                Err(e)
            }
        }
    }

    fn read_loop(
        mut port: Box<dyn SerialPort>,
        stop: Arc<AtomicBool>,
        shared: Arc<(Mutex<SharedState>, Condvar)>,
    ) {
        let mut parser = FrameParser::new();
        let mut buf = [0u8; 4096];

        while !stop.load(Ordering::Relaxed) {
            match port.read(&mut buf) {
                Ok(0) => {
                    if !stop.load(Ordering::Relaxed) {
                        let (lock, cv) = &*shared;
                        let mut st = lock.lock().unwrap();
                        st.lost = true;
                        cv.notify_all();
                    }
                    break;
                }
                Ok(n) => {
                    let (replies, messages) = parser.feed(&buf[..n]);
                    if !replies.is_empty() || !messages.is_empty() {
                        let (lock, cv) = &*shared;
                        let mut st = lock.lock().unwrap();
                        for r in replies {
                            st.replies.push_back(r);
                        }
                        for m in messages {
                            st.messages.entry(m.channel).or_default().push_back(m);
                        }
                        cv.notify_all();
                    }
                }
                Err(ref e)
                    if e.kind() == std::io::ErrorKind::TimedOut
                        || e.kind() == std::io::ErrorKind::WouldBlock =>
                {
                    continue;
                }
                Err(_) => {
                    if !stop.load(Ordering::Relaxed) {
                        let (lock, cv) = &*shared;
                        let mut st = lock.lock().unwrap();
                        st.lost = true;
                        cv.notify_all();
                    }
                    break;
                }
            }
        }
    }

    fn drop_active_locked(&self) {
        let active = self.active.lock().unwrap().take();
        if let Some(mut a) = active {
            a.stop.store(true, Ordering::SeqCst);
            if let Some(handle) = a.reader.take() {
                if handle.thread().id() != thread::current().id() {
                    let _ = handle.join();
                }
            }
        }
    }

    fn mark_lost(&self) {
        let (lock, cv) = &*self.shared;
        let mut st = lock.lock().unwrap();
        st.lost = true;
        cv.notify_all();
    }

    fn write_raw_locked(&self, data: &[u8]) -> Result<(), AlphaGhostError> {
        if self.is_lost() {
            return Err(AlphaGhostError::DeviceLost(format!(
                "OpenPort on {} is gone",
                self.device_path()
            )));
        }
        let mut guard = self.active.lock().unwrap();
        let active = guard.as_mut().ok_or_else(|| {
            AlphaGhostError::DeviceLost("OpenPort port is closed".to_string())
        })?;
        if let Err(e) = active.writer.write_all(data).and_then(|()| active.writer.flush()) {
            let dev = active.device.clone();
            drop(guard);
            self.mark_lost();
            return Err(AlphaGhostError::DeviceLost(format!(
                "OpenPort on {dev}: {e}"
            )));
        }
        Ok(())
    }

    fn command(
        &self,
        data: &[u8],
        expect: &[u8],
        timeout: Duration,
    ) -> Result<Vec<u8>, AlphaGhostError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(AlphaGhostError::DeviceLost(
                "OpenPort is closed".to_string(),
            ));
        }
        let _guard = self.cmd_lock.lock().unwrap();
        if self.closed.load(Ordering::Relaxed) {
            return Err(AlphaGhostError::DeviceLost(
                "OpenPort is closed".to_string(),
            ));
        }
        if self.is_lost() && self.auto_reconnect.load(Ordering::Relaxed) {
            self.recover_locked()?;
        }
        match self.command_locked(data, expect, timeout) {
            Ok(line) => Ok(line),
            Err(AlphaGhostError::DeviceLost(_))
                if self.auto_reconnect.load(Ordering::Relaxed)
                    && !self.closed.load(Ordering::Relaxed) =>
            {
                self.recover_locked()?;
                self.command_locked(data, expect, timeout)
            }
            Err(e) => Err(e),
        }
    }

    fn command_locked(
        &self,
        data: &[u8],
        expect: &[u8],
        timeout: Duration,
    ) -> Result<Vec<u8>, AlphaGhostError> {
        {
            let mut st = self.shared.0.lock().unwrap();
            st.replies.clear();
        }
        self.write_raw_locked(data)?;

        let deadline = Instant::now() + timeout;
        let (lock, cv) = &*self.shared;
        let mut st = lock.lock().unwrap();
        loop {
            if st.lost {
                return Err(AlphaGhostError::DeviceLost(format!(
                    "OpenPort went away during command {:?}",
                    String::from_utf8_lossy(data).trim()
                )));
            }
            if let Some(pos) = st
                .replies
                .iter()
                .position(|line| line.starts_with(b"are") || line.starts_with(expect))
            {
                // Drop any prior unrelated replies up to and including this one.
                let line = st.replies.remove(pos).unwrap();
                st.replies.drain(..pos);
                if line.starts_with(b"are") {
                    return Err(AlphaGhostError::Protocol(format!(
                        "{:?} failed: {}",
                        String::from_utf8_lossy(data).trim(),
                        String::from_utf8_lossy(&line)
                    )));
                }
                return Ok(line);
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(AlphaGhostError::Timeout(format!(
                    "no {} reply to {:?}",
                    String::from_utf8_lossy(expect),
                    String::from_utf8_lossy(data).trim()
                )));
            }
            let (new_st, _) = cv.wait_timeout(st, deadline - now).unwrap();
            st = new_st;
        }
    }

    /// Wait for the adapter to re-enumerate on USB, reopen it, and restore all
    /// open channels and their config (never restores programming voltage).
    pub fn ensure_open(&self) -> Result<(), AlphaGhostError> {
        let _guard = self.cmd_lock.lock().unwrap();
        if self.is_lost() && self.auto_reconnect.load(Ordering::Relaxed) {
            self.recover_locked()?;
        }
        Ok(())
    }

    fn recover_locked(&self) -> Result<(), AlphaGhostError> {
        if !self.is_lost() {
            return Ok(());
        }
        self.drop_active_locked();
        let deadline = Instant::now() + RECONNECT_WAIT;
        let mut last_err = None;

        while Instant::now() < deadline {
            if self.closed.load(Ordering::Relaxed) || !self.auto_reconnect.load(Ordering::Relaxed)
            {
                self.mark_lost();
                return Err(AlphaGhostError::DeviceLost(
                    "OpenPort recovery aborted: port closed".to_string(),
                ));
            }
            thread::sleep(Duration::from_millis(300));

            let mut candidates = Vec::new();
            if let Some(ref req) = self.requested_device {
                if req.contains("/by-id/") {
                    candidates.push(req.clone());
                }
            }
            match find_device() {
                Ok(dev) if !candidates.contains(&dev) => candidates.push(dev),
                Ok(_) => {}
                Err(e) => {
                    last_err = Some(e);
                    if candidates.is_empty() {
                        continue;
                    }
                }
            }

            for dev in candidates {
                if !std::path::Path::new(&dev).exists() {
                    continue;
                }
                match self.open_device_locked(&dev) {
                    Ok(()) => {
                        if let Err(e) = self.restore_channels_locked() {
                            last_err = Some(e);
                            self.mark_lost();
                            self.drop_active_locked();
                            continue;
                        }
                        *self.reconnects.lock().unwrap() += 1;
                        return Ok(());
                    }
                    Err(e) => {
                        last_err = Some(e);
                        self.mark_lost();
                        self.drop_active_locked();
                    }
                }
            }
        }

        self.mark_lost();
        Err(AlphaGhostError::DeviceLost(format!(
            "OpenPort did not come back within {}s ({:?})",
            RECONNECT_WAIT.as_secs(),
            last_err
        )))
    }

    fn restore_channels_locked(&self) -> Result<(), AlphaGhostError> {
        let channels: Vec<(u32, ChannelRestoreState)> = self
            .channels
            .lock()
            .unwrap()
            .iter()
            .map(|(k, v)| (*k, v.clone()))
            .collect();
        for (ch_id, ch) in channels {
            let cmd = format!("ato{} {} {} 0\r\n", ch.protocol, ch.flags, ch.baud);
            self.command_locked(cmd.as_bytes(), b"aro", CMD_TIMEOUT)?;
            for (param, value) in &ch.config {
                let scmd = format!("ats{} {} {}\r\n", ch_id, param, value);
                self.command_locked(scmd.as_bytes(), b"aro", CMD_TIMEOUT)?;
            }
            if ch.pass_all_filter {
                let header = format!("atf{} 1 0 4\r\n", ch_id);
                let mut pkt = header.into_bytes();
                pkt.extend_from_slice(&[0u8; 8]);
                self.command_locked(&pkt, b"arf", CMD_TIMEOUT)?;
            }
            self.clear_rx(ch_id as u8);
        }
        Ok(())
    }

    /// Read pin voltage in Volts (pin 16 = battery voltage).
    pub fn read_voltage(&self, pin: i32) -> Result<f64, AlphaGhostError> {
        let cmd = format!("atr {pin}\r\n");
        let reply = self.command(cmd.as_bytes(), b"arr", CMD_TIMEOUT)?;
        let line = String::from_utf8_lossy(&reply);
        let mv: f64 = line
            .split_whitespace()
            .nth(2)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| AlphaGhostError::Protocol(format!("malformed atr reply: {line}")))?;
        Ok(mv / 1000.0)
    }

    /// Drive a programming voltage pin (`AUX_PIN`, `VOLTAGE_OFF`, `SHORT_TO_GROUND`).
    pub fn set_programming_voltage(&self, pin: i32, millivolts: i32) -> Result<(), AlphaGhostError> {
        let cmd = format!("atv {pin} {millivolts}\r\n");
        self.command(cmd.as_bytes(), b"aro", CMD_TIMEOUT)?;
        Ok(())
    }

    /// Open a protocol channel (`ato<proto> <flags> <baud> 0`).
    pub fn connect(&self, protocol: u32, flags: u32, baud: u32) -> Result<(), AlphaGhostError> {
        if self.channels.lock().unwrap().contains_key(&protocol) {
            let _ = self.disconnect(protocol);
        }
        let cmd = format!("ato{protocol} {flags} {baud} 0\r\n");
        match self.command(cmd.as_bytes(), b"aro", CMD_TIMEOUT) {
            Ok(_) => {}
            Err(AlphaGhostError::Protocol(ref msg)) if msg.contains("are 20") => {
                // Channel already open on the adapter: close and retry once.
                let _ = self.command(
                    format!("atc{protocol}\r\n").as_bytes(),
                    b"aro",
                    Duration::from_secs(1),
                );
                self.command(cmd.as_bytes(), b"aro", CMD_TIMEOUT)?;
            }
            Err(e) => return Err(e),
        }
        self.channels.lock().unwrap().insert(
            protocol,
            ChannelRestoreState {
                protocol,
                flags,
                baud,
                config: BTreeMap::new(),
                pass_all_filter: false,
            },
        );
        Ok(())
    }

    /// Set a channel parameter (`ats<ch> <param> <value>`).
    pub fn set_config(&self, channel: u32, param: u32, value: u32) -> Result<(), AlphaGhostError> {
        let cmd = format!("ats{channel} {param} {value}\r\n");
        self.command(cmd.as_bytes(), b"aro", CMD_TIMEOUT)?;
        if let Some(state) = self.channels.lock().unwrap().get_mut(&channel) {
            state.config.insert(param, value);
            if param == DATA_RATE {
                state.baud = value;
            }
        }
        Ok(())
    }

    /// Install a pass-all filter (`atf<ch> 1 0 4` + 8 zero bytes) so received
    /// K-line frames are forwarded to the host.
    pub fn pass_all_filter(&self, channel: u32) -> Result<u32, AlphaGhostError> {
        let mut pkt = format!("atf{channel} 1 0 4\r\n").into_bytes();
        pkt.extend_from_slice(&[0u8; 8]);
        let reply = self.command(&pkt, b"arf", CMD_TIMEOUT)?;
        if let Some(state) = self.channels.lock().unwrap().get_mut(&channel) {
            state.pass_all_filter = true;
        }
        let line = String::from_utf8_lossy(&reply);
        let id = line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        Ok(id)
    }

    /// Write raw bytes to a connected channel (`att<ch> <len> 0\r\n<data>`).
    pub fn write_channel(&self, channel: u32, data: &[u8]) -> Result<(), AlphaGhostError> {
        if data.is_empty() {
            return Ok(());
        }
        let mut pkt = format!("att{channel} {} 0\r\n", data.len()).into_bytes();
        pkt.extend_from_slice(data);
        self.command(&pkt, b"aro", CMD_TIMEOUT)?;
        Ok(())
    }

    /// Read received `RX` bytes on `channel`, waiting up to `timeout` for the
    /// first frame.
    pub fn read_channel(
        &self,
        channel: u8,
        timeout: Duration,
    ) -> Result<Vec<u8>, AlphaGhostError> {
        if self.is_lost() {
            if !self.auto_reconnect.load(Ordering::Relaxed) {
                return Err(AlphaGhostError::DeviceLost(format!(
                    "OpenPort on {} is gone",
                    self.device_path()
                )));
            }
            self.ensure_open()?;
        }

        let deadline = Instant::now() + timeout;
        let (lock, cv) = &*self.shared;
        let mut st = lock.lock().unwrap();
        loop {
            if st.lost {
                return Err(AlphaGhostError::DeviceLost(format!(
                    "OpenPort on {} is gone",
                    self.device_path()
                )));
            }
            let has_rx = st
                .messages
                .get(&channel)
                .is_some_and(|q| q.iter().any(|m| m.kind == RX && !m.data.is_empty()));
            if has_rx {
                let mut out = Vec::new();
                if let Some(queue) = st.messages.get_mut(&channel) {
                    while let Some(msg) = queue.pop_front() {
                        if msg.kind == RX {
                            out.extend_from_slice(&msg.data);
                        }
                    }
                }
                return Ok(out);
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(Vec::new());
            }
            let (new_st, _) = cv.wait_timeout(st, deadline - now).unwrap();
            st = new_st;
        }
    }

    /// Number of buffered `RX` bytes currently queued for `channel`.
    pub fn available_rx_bytes(&self, channel: u8) -> usize {
        let st = self.shared.0.lock().unwrap();
        st.messages
            .get(&channel)
            .map(|q| {
                q.iter()
                    .filter(|m| m.kind == RX)
                    .map(|m| m.data.len())
                    .sum()
            })
            .unwrap_or(0)
    }

    pub fn clear_rx(&self, channel: u8) {
        let mut st = self.shared.0.lock().unwrap();
        st.messages.remove(&channel);
    }

    pub fn disconnect(&self, channel: u32) -> Result<(), AlphaGhostError> {
        self.channels.lock().unwrap().remove(&channel);
        if !self.is_lost() && !self.closed.load(Ordering::Relaxed) {
            let cmd = format!("atc{channel}\r\n");
            let _ = self.command(cmd.as_bytes(), b"aro", Duration::from_secs(1));
        }
        Ok(())
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.auto_reconnect.store(false, Ordering::SeqCst);
        self.shared.1.notify_all();

        let _guard = self.cmd_lock.lock().unwrap();
        if !self.is_lost() {
            let chs: Vec<u32> = self.channels.lock().unwrap().keys().copied().collect();
            for ch in chs {
                let _ = self.command_locked(
                    format!("atc{ch}\r\n").as_bytes(),
                    b"aro",
                    Duration::from_secs(1),
                );
            }
            let _ = self.command_locked(b"atz\r\n", b"aro", Duration::from_secs(1));
        }
        self.channels.lock().unwrap().clear();
        self.drop_active_locked();
    }
}

impl Drop for OpenPort2 {
    fn drop(&mut self) {
        if !self.closed.load(Ordering::Relaxed) {
            self.close();
        }
    }
}

/// [`KlineBackend`] backed by an [`OpenPort2`] ISO 9141 K-line channel.
pub struct OpenPortKlineBackend {
    port: Arc<OpenPort2>,
    channel: u32,
    baud: u32,
    turnaround: Duration,
    last_rx: Option<Instant>,
    rx_buf: VecDeque<u8>,
}

impl OpenPortKlineBackend {
    /// Connect an ISO 9141 K-line channel at `initial_baud` on `port`.
    pub fn new(port: OpenPort2, initial_baud: u32) -> Result<Self, AlphaGhostError> {
        Self::from_arc(Arc::new(port), initial_baud)
    }

    /// Connect an ISO 9141 K-line channel from a shared `Arc<OpenPort2>`.
    pub fn from_arc(port: Arc<OpenPort2>, initial_baud: u32) -> Result<Self, AlphaGhostError> {
        port.connect(ISO9141, ISO9141_NO_CHECKSUM, initial_baud)?;
        for (param, value) in [(LOOPBACK, 0), (P4_MIN, 0), (P1_MAX, 40), (P3_MIN, 0)] {
            port.set_config(ISO9141, param, value)?;
        }
        port.pass_all_filter(ISO9141)?;
        port.clear_rx(ISO9141 as u8);

        Ok(Self {
            port,
            channel: ISO9141,
            baud: initial_baud,
            turnaround: Duration::ZERO,
            last_rx: None,
            rx_buf: VecDeque::new(),
        })
    }

    fn wait_turnaround(&self) {
        if self.turnaround.is_zero() {
            return;
        }
        if let Some(last) = self.last_rx {
            let target = last + self.turnaround;
            let now = Instant::now();
            if target > now {
                thread::sleep(target - now);
            }
        }
    }

    fn drain_port_into_buf(&mut self) -> Result<(), AlphaGhostError> {
        let avail = self.port.available_rx_bytes(self.channel as u8);
        if avail > 0 {
            let chunk = self
                .port
                .read_channel(self.channel as u8, Duration::ZERO)?;
            if !chunk.is_empty() {
                self.last_rx = Some(Instant::now());
                self.rx_buf.extend(chunk);
            }
        }
        Ok(())
    }
}

impl KlineBackend for OpenPortKlineBackend {
    fn baud(&self) -> u32 {
        self.baud
    }

    fn set_baud(&mut self, baud: u32) -> Result<(), AlphaGhostError> {
        if baud != self.baud {
            self.port.set_config(self.channel, DATA_RATE, baud)?;
            self.baud = baud;
        }
        thread::sleep(Duration::from_millis(10));
        self.clear_rx()?;
        Ok(())
    }

    fn write_bytes(&mut self, data: &[u8]) -> Result<(), AlphaGhostError> {
        self.wait_turnaround();
        self.port.write_channel(self.channel, data)
    }

    fn read_bytes(&mut self, timeout: Duration) -> Result<Vec<u8>, AlphaGhostError> {
        if !self.rx_buf.is_empty() {
            return Ok(self.rx_buf.drain(..).collect());
        }
        let chunk = self.port.read_channel(self.channel as u8, timeout)?;
        if !chunk.is_empty() {
            self.last_rx = Some(Instant::now());
        }
        Ok(chunk)
    }

    fn bytes_available(&mut self) -> Result<usize, AlphaGhostError> {
        self.drain_port_into_buf()?;
        Ok(self.rx_buf.len())
    }

    fn clear_rx(&mut self) -> Result<(), AlphaGhostError> {
        self.rx_buf.clear();
        self.port.clear_rx(self.channel as u8);
        Ok(())
    }

    fn read_battery_voltage(&mut self) -> Result<Option<f64>, AlphaGhostError> {
        self.port.read_voltage(BATTERY_PIN).map(Some)
    }

    fn is_lost(&self) -> bool {
        self.port.is_lost()
    }

    fn set_turnaround(&mut self, turnaround: Duration) {
        self.turnaround = turnaround;
    }

    fn try_clone_backend(&self) -> std::io::Result<Box<dyn KlineBackend>> {
        Ok(Box::new(Self {
            port: Arc::clone(&self.port),
            channel: self.channel,
            baud: self.baud,
            turnaround: self.turnaround,
            last_rx: self.last_rx,
            rx_buf: VecDeque::new(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_hex(hex: &str) -> Vec<u8> {
        assert_eq!(hex.len() % 2, 0);
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect()
    }

    fn encode_hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn golden_frame_parse_trace_reproduces_byte_for_byte() {
        let trace = include_str!(
            "../../../tests/fixtures/alphaghost/golden/openport2/frame_parse.trace"
        );
        let mut parser = FrameParser::new();
        let mut actual_replies: Vec<String> = Vec::new();
        let mut actual_messages: Vec<Message> = Vec::new();
        let mut expected_result: Option<serde_json::Value> = None;

        for line in trace.lines().filter(|l| !l.trim().is_empty()) {
            let v: serde_json::Value = serde_json::from_str(line).expect("valid trace json");
            match v["type"].as_str() {
                Some("rx") => {
                    let chunk = decode_hex(v["hex"].as_str().unwrap());
                    let (replies, messages) = parser.feed(&chunk);
                    for r in replies {
                        actual_replies.push(String::from_utf8(r).expect("ascii reply"));
                    }
                    actual_messages.extend(messages);
                }
                Some("result") => {
                    expected_result = Some(v["value"].clone());
                }
                _ => {}
            }
        }

        let expected = expected_result.expect("trace contains result");
        let exp_replies: Vec<&str> = expected["replies"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r.as_str().unwrap())
            .collect();
        assert_eq!(actual_replies, exp_replies);

        let exp_msgs = expected["messages"].as_array().unwrap();
        assert_eq!(actual_messages.len(), exp_msgs.len());
        for (actual, exp) in actual_messages.iter().zip(exp_msgs.iter()) {
            assert_eq!(actual.channel as u64, exp["channel"].as_u64().unwrap());
            assert_eq!(actual.kind as u64, exp["kind"].as_u64().unwrap());
            assert_eq!(encode_hex(&actual.data), exp["data"].as_str().unwrap());
            assert_eq!(
                actual.timestamp.map(u64::from),
                exp["ts"].as_u64(),
                "timestamp mismatch for channel {}",
                actual.channel
            );
        }
    }

    #[test]
    fn frame_parser_handles_split_chunks_and_arp_binary_payloads() {
        let mut parser = FrameParser::new();
        // Split "aro 1\r\n" and a binary RX frame across single-byte/small chunks
        let stream = b"noise_a_ar3\x05\x00\xDE\xAD\xBE\xEFarp 5 4\r\n\x01\x02\x03\x04";
        let mut all_replies = Vec::new();
        let mut all_msgs = Vec::new();
        for chunk in stream.chunks(2) {
            let (r, m) = parser.feed(chunk);
            all_replies.extend(r);
            all_msgs.extend(m);
        }
        assert_eq!(all_msgs.len(), 1);
        assert_eq!(all_msgs[0].channel, 3);
        assert_eq!(all_msgs[0].kind, RX);
        assert_eq!(all_msgs[0].data, vec![0xDE, 0xAD, 0xBE, 0xEF]);
        assert_eq!(all_msgs[0].timestamp, None);

        assert_eq!(all_replies.len(), 1);
        assert_eq!(all_replies[0], b"arp 5 4\r\n\x01\x02\x03\x04");
    }
}
