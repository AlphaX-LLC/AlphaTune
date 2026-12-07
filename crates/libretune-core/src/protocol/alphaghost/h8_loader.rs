//! Mitsubishi H8/539F (MH7202F) stock reflash entry, clean-room RAM loader
//! upload, and `SB0..SB7` tune-slot programming.
//!
//! Ported from `alphaGhost/tools/h8_boot/h8539_loader.py`,
//! `alphaGhost/tools/openport/h8_stock.py`, `target_h8539.py`, and
//! `alphaGhost/tools/ecu_plugins/mitsu_h8539/backend.py:139-166`.
//! Intentionally omits full 128 KB ROM dump and full ROM flash.

use std::path::Path;
use std::time::{Duration, Instant};

use thiserror::Error;

use super::mitsu_boot::{
    read_exact_boot, send_echoed_byte, upload_kernel, BootPort, BootTiming, VppBootGuard,
    STAGE2_BYTES,
};
use super::openport2::AUX_PIN;
use super::AlphaGhostError;

/// Clean-room H8/539F RAM loader bundled from `alphaGhost/boards/h8/mitsu_h8539/build/loader.bin`.
pub const H8_LOADER_BIN: &[u8] = include_bytes!("../../../assets/alphaghost/loader.bin");
pub const H8_LOADER_LOAD_ADDR: u32 = 0xF000;

pub const H8_BOOT_BAUD: u32 = 9_600;
pub const H8_AUX_MV: i32 = 18_000;
pub const H8_GROUND_PIN: i32 = 1;
pub const H8_GROUND_MV: i32 = -2;
pub const H8_VALID_BAUDS: [u32; 3] = [9_600, 62_500, 125_000];
pub const H8_TUNE_BLOCK_ORDER: [u8; 8] = [1, 2, 3, 4, 5, 6, 7, 0];
pub const H8_BLOCK_SIZE: usize = 512;
pub const H8_TUNE_SLOT_SIZE: usize = 4096;

pub const SOF: u8 = 0x5A;
pub const MAX_PAYLOAD: usize = 128;
pub const PROGRAM_CHUNK: usize = 125;
pub const READ_CHUNK: usize = 128;

pub const CMD_IDENTIFY: u8 = 0x01;
pub const CMD_ERASE: u8 = 0x02;
pub const CMD_PROGRAM: u8 = 0x03;
pub const CMD_READ: u8 = 0x04;
pub const CMD_RESET: u8 = 0x05;
pub const CMD_PING: u8 = 0x06;
pub const CMD_SET_BAUD: u8 = 0x07;

pub const ST_BAD_BAUD: u8 = 0x0C;

/// `IDENTIFY` reply from the H8/539F RAM loader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct H8Identity {
    pub rom_id: [u8; 4],
    pub proto: u8,
    pub loader: u8,
    pub entry: Option<u8>,
    pub brr1: Option<u8>,
}

/// Errors produced by H8/539F stock-entry and tune-slot loader operations.
#[derive(Error, Debug, Clone, PartialEq, Eq)]
pub enum H8LoaderError {
    #[error("{0}")]
    H8Refused(String),

    #[error("H8 loader returned error status 0x{0:02x}")]
    LoaderStatus(u8),

    #[error("H8 tune slot verify failed in block SB{block}")]
    VerifyFailed { block: u8 },

    #[error("H8 loader baud switch failed: {0}")]
    BaudSwitchFailed(String),

    #[error("H8 loader protocol error: {0}")]
    Protocol(String),

    #[error("H8 loader I/O error: {0}")]
    Io(String),
}

impl From<AlphaGhostError> for H8LoaderError {
    fn from(err: AlphaGhostError) -> Self {
        H8LoaderError::Io(err.to_string())
    }
}

impl From<super::mitsu_boot::MitsuBootError> for H8LoaderError {
    fn from(err: super::mitsu_boot::MitsuBootError) -> Self {
        match err {
            super::mitsu_boot::MitsuBootError::VppRefused(msg) => H8LoaderError::H8Refused(msg),
            super::mitsu_boot::MitsuBootError::Io(msg) => H8LoaderError::Io(msg),
            other => H8LoaderError::Protocol(other.to_string()),
        }
    }
}

/// CRC-16/CCITT-FALSE (poly `0x1021`, init `0xFFFF`, no reflection).
pub fn crc16_ccitt(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &byte in data {
        crc ^= (byte as u16) << 8;
        for _ in 0..8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

/// Build one H8 loader frame: `5A <typ:1> <len:2 BE> <payload> <crc16:2 BE>`.
pub fn build_frame(typ: u8, payload: &[u8]) -> Result<Vec<u8>, H8LoaderError> {
    if payload.len() > MAX_PAYLOAD {
        return Err(H8LoaderError::Protocol(format!(
            "H8 loader payload too long: {} > {MAX_PAYLOAD}",
            payload.len()
        )));
    }
    let mut body = Vec::with_capacity(3 + payload.len());
    body.push(typ);
    body.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    body.extend_from_slice(payload);
    let crc = crc16_ccitt(&body);

    let mut out = Vec::with_capacity(1 + body.len() + 2);
    out.push(SOF);
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc.to_be_bytes());
    Ok(out)
}

/// Parse one complete H8 loader frame (including `SOF`).
pub fn parse_frame(raw: &[u8]) -> Result<(u8, Vec<u8>), H8LoaderError> {
    if raw.len() < 6 || raw[0] != SOF {
        return Err(H8LoaderError::Protocol("not an H8 loader frame".to_string()));
    }
    let typ = raw[1];
    let length = u16::from_be_bytes([raw[2], raw[3]]) as usize;
    if raw.len() != 6 + length {
        return Err(H8LoaderError::Protocol("wrong H8 frame length".to_string()));
    }
    let got_crc = u16::from_be_bytes([raw[4 + length], raw[5 + length]]);
    let want_crc = crc16_ccitt(&raw[1..4 + length]);
    if got_crc != want_crc {
        return Err(H8LoaderError::Protocol(format!(
            "H8 bad CRC: got 0x{got_crc:04x}, want 0x{want_crc:04x}"
        )));
    }
    Ok((typ, raw[4..4 + length].to_vec()))
}

/// `(page, start_addr, length)` for tune-slot block `block` (`0..=7` -> `SB0..SB7`).
pub fn tune_block_range(block: u8) -> Result<(u8, u16, usize), H8LoaderError> {
    if block > 7 {
        return Err(H8LoaderError::Protocol(format!(
            "invalid H8 tune block SB{block} (expected 0..=7)"
        )));
    }
    let start = 0x3000u16 + (block as u16) * (H8_BLOCK_SIZE as u16);
    Ok((1, start, H8_BLOCK_SIZE))
}

/// Extract `(offset, slice)` non-blank runs, skipping `0xFF` gaps of at least `min_gap` bytes.
pub fn nonblank_runs(data: &[u8], min_gap: usize) -> Vec<(usize, &[u8])> {
    let mut runs = Vec::new();
    let mut i = 0usize;
    let n = data.len();
    while i < n {
        if data[i] == 0xFF {
            i += 1;
            continue;
        }
        let start = i;
        let mut end = i + 1;
        let mut j = end;
        while j < n {
            if data[j] != 0xFF {
                end = j + 1;
                j += 1;
            } else if j - end >= min_gap {
                break;
            } else {
                j += 1;
            }
        }
        runs.push((start, &data[start..end]));
        i = end;
    }
    runs
}

/// Client for an active H8/539F RAM loader session.
pub struct H8LoaderClient<'a, P: BootPort> {
    port: &'a mut P,
    rx_buf: Vec<u8>,
    proto: Option<u8>,
    baud: u32,
    timeout: Duration,
}

impl<'a, P: BootPort> H8LoaderClient<'a, P> {
    pub fn new(port: &'a mut P) -> Self {
        Self {
            port,
            rx_buf: Vec::new(),
            proto: None,
            baud: H8_BOOT_BAUD,
            timeout: Duration::from_secs(1),
        }
    }

    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    pub fn baud(&self) -> u32 {
        self.baud
    }

    fn read_frame(&mut self, timeout: Duration) -> Result<(u8, Vec<u8>), H8LoaderError> {
        loop {
            let b = read_exact_boot(self.port, 1, timeout, &mut self.rx_buf)?;
            if b[0] == SOF {
                break;
            }
        }
        let header = read_exact_boot(self.port, 3, timeout, &mut self.rx_buf)?;
        let length = u16::from_be_bytes([header[1], header[2]]) as usize;
        if length > MAX_PAYLOAD {
            return Err(H8LoaderError::Protocol(format!(
                "H8 reply length {length} > {MAX_PAYLOAD}"
            )));
        }
        let rest = read_exact_boot(self.port, length + 2, timeout, &mut self.rx_buf)?;
        let mut full = Vec::with_capacity(6 + length);
        full.push(SOF);
        full.extend_from_slice(&header);
        full.extend_from_slice(&rest);
        parse_frame(&full)
    }

    pub fn request(
        &mut self,
        cmd: u8,
        payload: &[u8],
        timeout: Option<Duration>,
    ) -> Result<Vec<u8>, H8LoaderError> {
        let frame = build_frame(cmd, payload)?;
        self.port.write_boot(&frame)?;
        let (typ, reply) = self.read_frame(timeout.unwrap_or(self.timeout))?;
        if typ != 0 {
            return Err(H8LoaderError::LoaderStatus(typ));
        }
        Ok(reply)
    }

    pub fn ping(&mut self, timeout: Duration) -> Result<(), H8LoaderError> {
        self.request(CMD_PING, &[], Some(timeout))?;
        Ok(())
    }

    pub fn identify(&mut self) -> Result<H8Identity, H8LoaderError> {
        let reply = self.request(CMD_IDENTIFY, &[], Some(Duration::from_secs(1)))?;
        let ident = if reply.len() == 6 {
            H8Identity {
                rom_id: [reply[0], reply[1], reply[2], reply[3]],
                proto: reply[4],
                loader: reply[5],
                entry: None,
                brr1: None,
            }
        } else if reply.len() == 8 {
            H8Identity {
                rom_id: [reply[0], reply[1], reply[2], reply[3]],
                proto: reply[4],
                loader: reply[5],
                entry: Some(reply[6]),
                brr1: Some(reply[7]),
            }
        } else {
            return Err(H8LoaderError::Protocol(format!(
                "H8 identify reply is {} bytes (expected 6 or 8)",
                reply.len()
            )));
        };
        self.proto = Some(ident.proto);
        Ok(ident)
    }

    pub fn set_baud(&mut self, baud: u32) -> Result<(), H8LoaderError> {
        if !H8_VALID_BAUDS.contains(&baud) {
            return Err(H8LoaderError::LoaderStatus(ST_BAD_BAUD));
        }
        let proto = self.proto.ok_or_else(|| {
            H8LoaderError::BaudSwitchFailed("call identify() before set_baud()".to_string())
        })?;
        if proto < 3 {
            return Err(H8LoaderError::BaudSwitchFailed(format!(
                "loader protocol {proto} has no SET_BAUD (need protocol 3)"
            )));
        }

        let old_baud = self.baud;
        self.request(
            CMD_SET_BAUD,
            &baud.to_be_bytes(),
            Some(Duration::from_secs(2)),
        )?;
        self.port.set_baud(baud)?;
        self.port.clear_rx()?;
        self.rx_buf.clear();

        let mut last_err = None;
        for _ in 0..3 {
            match self.ping(Duration::from_millis(500)) {
                Ok(()) => {
                    self.baud = baud;
                    return Ok(());
                }
                Err(e) => last_err = Some(e),
            }
        }

        self.port.set_baud(old_baud)?;
        self.port.clear_rx()?;
        self.rx_buf.clear();
        let _ = self.ping(Duration::from_secs(1));
        self.baud = old_baud;
        Err(H8LoaderError::BaudSwitchFailed(format!(
            "baud switch to {baud} failed ({:?}); restored {old_baud} baud",
            last_err
        )))
    }

    pub fn erase_block(&mut self, block: u8) -> Result<(), H8LoaderError> {
        if block > 15 {
            return Err(H8LoaderError::Protocol("block must be 0..=15".to_string()));
        }
        self.request(CMD_ERASE, &[block], Some(Duration::from_secs(30)))?;
        Ok(())
    }

    pub fn program(&mut self, page: u8, addr: u16, data: &[u8]) -> Result<(), H8LoaderError> {
        if page != 1 && page != 2 {
            return Err(H8LoaderError::Protocol(
                "page must be 1 or 2".to_string(),
            ));
        }
        if data.is_empty() {
            return Err(H8LoaderError::Protocol("no data to program".to_string()));
        }
        for (idx, chunk) in data.chunks(PROGRAM_CHUNK).enumerate() {
            let a = addr.wrapping_add((idx * PROGRAM_CHUNK) as u16);
            let mut payload = Vec::with_capacity(3 + chunk.len());
            payload.push(page);
            payload.extend_from_slice(&a.to_be_bytes());
            payload.extend_from_slice(chunk);
            self.request(CMD_PROGRAM, &payload, Some(Duration::from_secs(5)))?;
        }
        Ok(())
    }

    pub fn read(&mut self, page: u8, addr: u16, length: usize) -> Result<Vec<u8>, H8LoaderError> {
        if page != 1 && page != 2 {
            return Err(H8LoaderError::Protocol(
                "page must be 1 or 2".to_string(),
            ));
        }
        let mut out = Vec::with_capacity(length);
        while out.len() < length {
            let n = READ_CHUNK.min(length - out.len());
            let a = addr + out.len() as u16;
            let mut payload = [0u8; 5];
            payload[0] = page;
            payload[1..3].copy_from_slice(&a.to_be_bytes());
            payload[3..5].copy_from_slice(&(n as u16).to_be_bytes());
            let chunk = self.request(CMD_READ, &payload, Some(Duration::from_secs(2)))?;
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }

    pub fn read_block(&mut self, block: u8) -> Result<Vec<u8>, H8LoaderError> {
        let (page, start, blk_len) = tune_block_range(block)?;
        self.read(page, start, blk_len)
    }

    pub fn program_block(&mut self, block: u8, data: &[u8]) -> Result<(), H8LoaderError> {
        let (page, start, blk_len) = tune_block_range(block)?;
        if data.len() != blk_len {
            return Err(H8LoaderError::Protocol(format!(
                "block SB{block} data len {} != {blk_len}",
                data.len()
            )));
        }
        for (off, run) in nonblank_runs(data, 16) {
            self.program(page, start + off as u16, run)?;
        }
        Ok(())
    }

    pub fn reset(&mut self) -> Result<(), H8LoaderError> {
        self.request(CMD_RESET, &[], Some(Duration::from_secs(1)))?;
        Ok(())
    }
}

fn ping_until_answer<P: BootPort>(
    client: &mut H8LoaderClient<'_, P>,
    ping_timeout: Duration,
    ping_interval: Duration,
) -> Result<(), H8LoaderError> {
    let deadline = Instant::now() + ping_timeout;
    loop {
        if client.ping(Duration::from_secs(1)).is_ok() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(H8LoaderError::H8Refused(
                "no PING answer after H8 stock entry: check flash wire (OpenPort aux -> ECU connector pin 79), OBD pin 1 to ground, and 12 V power".to_string(),
            ));
        }
        if !ping_interval.is_zero() {
            std::thread::sleep(ping_interval);
        }
    }
}

/// Stock H8/539F entry (`OBD pin 1` ground + `18 V` on aux/pin 79, `0x00` -> `0x11`,
/// 7 echoed stage2 bytes) and RAM loader upload (`loader.bin` at `0xF000`).
pub fn enter_stock_and_upload_loader<P: BootPort>(
    port: &mut P,
    loader_bytes: &[u8],
    timing: BootTiming,
    after_vpp_delay: Duration,
    after_baud_9600_delay: Duration,
) -> Result<(), H8LoaderError> {
    if loader_bytes.is_empty() {
        return Err(H8LoaderError::H8Refused(
            "H8/539F: loader image is empty".to_string(),
        ));
    }
    port.set_programming_voltage(H8_GROUND_PIN, H8_GROUND_MV)?;
    port.set_programming_voltage(AUX_PIN, H8_AUX_MV)?;
    if !after_vpp_delay.is_zero() {
        std::thread::sleep(after_vpp_delay);
    }
    port.clear_rx()?;
    port.write_boot(&[0x00])?;

    let mut rx_buf = Vec::new();
    let got = read_exact_boot(port, 1, timing.step_timeout, &mut rx_buf)?;
    if got[0] != 0x11 {
        return Err(H8LoaderError::H8Refused(format!(
            "H8 stock entry failed (sent 0x00, expected 0x11, got 0x{:02x}): check flash wire pin 79 and OBD pin 1 to ground",
            got[0]
        )));
    }
    for b in STAGE2_BYTES {
        send_echoed_byte(port, b, timing.step_timeout, &mut rx_buf)?;
    }

    upload_kernel(port, loader_bytes, H8_LOADER_LOAD_ADDR, timing)?;
    port.set_baud(H8_BOOT_BAUD)?;
    if !after_baud_9600_delay.is_zero() {
        std::thread::sleep(after_baud_9600_delay);
    }
    port.clear_rx()?;
    Ok(())
}

/// Open an H8/539F loader session with an RAII Vpp guard, upload `loader.bin`
/// (or optional override), verify `PING`/`IDENTIFY`, optionally switch baud via
/// `SET_BAUD`, and invoke `work(client, identity)`.
pub fn open_loader_session<P: BootPort, T, F>(
    port: &mut P,
    vpp_confirmed: bool,
    baud: u32,
    loader_override: Option<&Path>,
    work: F,
) -> Result<T, H8LoaderError>
where
    F: FnOnce(&mut H8LoaderClient<'_, P>, H8Identity) -> Result<T, H8LoaderError>,
{
    open_loader_session_with_timing(
        port,
        vpp_confirmed,
        baud,
        loader_override,
        BootTiming::hardware(),
        Duration::from_millis(530),
        Duration::from_millis(50),
        Duration::from_secs(30),
        Duration::from_millis(500),
        work,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn open_loader_session_with_timing<P: BootPort, T, F>(
    port: &mut P,
    vpp_confirmed: bool,
    baud: u32,
    loader_override: Option<&Path>,
    timing: BootTiming,
    after_vpp_delay: Duration,
    after_baud_9600_delay: Duration,
    ping_timeout: Duration,
    ping_interval: Duration,
    work: F,
) -> Result<T, H8LoaderError>
where
    F: FnOnce(&mut H8LoaderClient<'_, P>, H8Identity) -> Result<T, H8LoaderError>,
{
    if !vpp_confirmed {
        return Err(H8LoaderError::H8Refused(
            "H8/539F: refusing to drive 18.0 V on flash wire pin 79 and OBD pin 1 to ground without confirmation".to_string(),
        ));
    }
    if !H8_VALID_BAUDS.contains(&baud) {
        return Err(H8LoaderError::H8Refused(format!(
            "H8/539F: session baud must be one of {H8_VALID_BAUDS:?}, not {baud}"
        )));
    }
    let loader_owned;
    let loader: &[u8] = if let Some(path) = loader_override {
        loader_owned = std::fs::read(path)
            .map_err(|e| H8LoaderError::Io(format!("failed to read loader {}: {e}", path.display())))?;
        &loader_owned
    } else {
        H8_LOADER_BIN
    };

    port.open_kline(H8_BOOT_BAUD)?;
    let mut guard = VppBootGuard::new(port, vec![AUX_PIN, H8_GROUND_PIN]);
    enter_stock_and_upload_loader(
        guard.port_mut(),
        loader,
        timing,
        after_vpp_delay,
        after_baud_9600_delay,
    )?;

    let mut client = H8LoaderClient::new(guard.port_mut());
    ping_until_answer(&mut client, ping_timeout, ping_interval)?;
    let mut ident = client.identify()?;
    if baud != H8_BOOT_BAUD {
        client.set_baud(baud)?;
        ident.brr1 = Some(match baud {
            9_600 => 0x33,
            62_500 => 0x07,
            125_000 => 0x03,
            _ => 0x07,
        });
    }
    work(&mut client, ident)
}

/// Diff/erase/program changed 512-byte blocks `SB1..SB7, SB0`, verify all 8 blocks,
/// and `reset` the H8 loader.
pub fn write_tune_slot_blocks<P: BootPort>(
    client: &mut H8LoaderClient<'_, P>,
    slot_data: &[u8],
) -> Result<Vec<u8>, H8LoaderError> {
    if slot_data.len() != H8_TUNE_SLOT_SIZE {
        return Err(H8LoaderError::Protocol(format!(
            "H8 tune slot must be {H8_TUNE_SLOT_SIZE} bytes, got {}",
            slot_data.len()
        )));
    }

    let mut written = Vec::new();
    for b in H8_TUNE_BLOCK_ORDER {
        let start = (b as usize) * H8_BLOCK_SIZE;
        let blk_data = &slot_data[start..start + H8_BLOCK_SIZE];
        let cur = client.read_block(b)?;
        if cur == blk_data {
            continue;
        }
        if !cur.iter().all(|&x| x == 0xFF) {
            client.erase_block(b)?;
        }
        client.program_block(b, blk_data)?;
        written.push(b);
    }

    for b in 0..8u8 {
        let start = (b as usize) * H8_BLOCK_SIZE;
        let blk_data = &slot_data[start..start + H8_BLOCK_SIZE];
        if client.read_block(b)? != blk_data {
            return Err(H8LoaderError::VerifyFailed { block: b });
        }
    }
    client.reset()?;
    Ok(written)
}

/// Complete H8/539F tune-slot flash session protected by the RAII Vpp guard.
pub fn write_tune_slot<P: BootPort>(
    port: &mut P,
    vpp_confirmed: bool,
    baud: u32,
    slot_data: &[u8],
    loader_override: Option<&Path>,
) -> Result<Vec<u8>, H8LoaderError> {
    open_loader_session(port, vpp_confirmed, baud, loader_override, |client, _ident| {
        write_tune_slot_blocks(client, slot_data)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    fn decode_hex(s: &str) -> Vec<u8> {
        assert_eq!(s.len() % 2, 0);
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    enum TraceStep {
        Vpp(i32, i32),
        Baud(u32),
        Tx(Vec<u8>),
        Rx(Vec<u8>),
    }

    struct TraceH8Port {
        steps: VecDeque<TraceStep>,
        rx_buf: VecDeque<u8>,
        vpp_events: Vec<(i32, i32)>,
        closed_channel: bool,
    }

    impl TraceH8Port {
        fn from_trace(trace: &str) -> (Self, serde_json::Value) {
            let mut steps = VecDeque::new();
            let mut terminal = serde_json::Value::Null;
            for line in trace.lines().filter(|l| !l.trim().is_empty()) {
                let v: serde_json::Value = serde_json::from_str(line).unwrap();
                match v["type"].as_str() {
                    Some("event") => match v["name"].as_str() {
                        Some("vpp") => {
                            let pin = v["value"]["pin"].as_i64().unwrap() as i32;
                            let mv = v["value"]["mv"].as_i64().unwrap() as i32;
                            steps.push_back(TraceStep::Vpp(pin, mv));
                        }
                        Some("baud") => {
                            let baud = v["value"].as_u64().unwrap() as u32;
                            steps.push_back(TraceStep::Baud(baud));
                        }
                        _ => {}
                    },
                    Some("tx") => steps.push_back(TraceStep::Tx(decode_hex(v["hex"].as_str().unwrap()))),
                    Some("rx") => steps.push_back(TraceStep::Rx(decode_hex(v["hex"].as_str().unwrap()))),
                    Some("result") | Some("error") => terminal = v,
                    _ => {}
                }
            }
            (
                Self {
                    steps,
                    rx_buf: VecDeque::new(),
                    vpp_events: Vec::new(),
                    closed_channel: false,
                },
                terminal,
            )
        }

        fn drain_ready_rx(&mut self) {
            while matches!(self.steps.front(), Some(TraceStep::Rx(_))) {
                if let Some(TraceStep::Rx(rx)) = self.steps.pop_front() {
                    self.rx_buf.extend(rx);
                }
            }
        }
    }

    impl BootPort for TraceH8Port {
        fn read_battery_voltage(&mut self) -> Result<Option<f64>, AlphaGhostError> {
            Ok(Some(12.6))
        }

        fn set_programming_voltage(
            &mut self,
            pin: i32,
            millivolts: i32,
        ) -> Result<(), AlphaGhostError> {
            self.vpp_events.push((pin, millivolts));
            if let Some(TraceStep::Vpp(exp_pin, exp_mv)) = self.steps.pop_front() {
                assert_eq!((pin, millivolts), (exp_pin, exp_mv), "Vpp event mismatch");
            } else {
                panic!("unexpected Vpp event ({pin}, {millivolts})");
            }
            Ok(())
        }

        fn open_kline(&mut self, _baud: u32) -> Result<(), AlphaGhostError> {
            Ok(())
        }

        fn set_baud(&mut self, baud: u32) -> Result<(), AlphaGhostError> {
            if let Some(TraceStep::Baud(exp_baud)) = self.steps.pop_front() {
                assert_eq!(baud, exp_baud, "baud event mismatch");
            } else {
                panic!("unexpected baud change to {baud}");
            }
            Ok(())
        }

        fn set_p3_min(&mut self, _p3_min: u32) -> Result<(), AlphaGhostError> {
            Ok(())
        }

        fn clear_rx(&mut self) -> Result<(), AlphaGhostError> {
            self.rx_buf.clear();
            Ok(())
        }

        fn write_boot(&mut self, data: &[u8]) -> Result<(), AlphaGhostError> {
            match self.steps.pop_front() {
                Some(TraceStep::Tx(exp)) => {
                    assert_eq!(data, exp.as_slice(), "TX mismatch in H8 trace");
                }
                other => panic!(
                    "unexpected TX ({} bytes), next trace step was {}",
                    data.len(),
                    match other {
                        Some(TraceStep::Vpp(..)) => "Vpp",
                        Some(TraceStep::Baud(..)) => "Baud",
                        Some(TraceStep::Rx(..)) => "Rx",
                        Some(TraceStep::Tx(..)) => "Tx",
                        None => "EOF",
                    }
                ),
            }
            self.drain_ready_rx();
            Ok(())
        }

        fn read_boot(&mut self, _timeout: Duration) -> Result<Vec<u8>, AlphaGhostError> {
            self.drain_ready_rx();
            Ok(self.rx_buf.drain(..).collect())
        }

        fn close_boot_channel(&mut self) {
            self.closed_channel = true;
        }
    }

    #[test]
    fn bundled_loader_bin_matches_trace_size() {
        assert_eq!(H8_LOADER_BIN.len(), 1996);
    }

    #[test]
    fn golden_trace_h8_tune_slot_replays_byte_for_byte() {
        let trace = include_str!(
            "../../../tests/fixtures/alphaghost/golden/h8539/tune_slot.trace"
        );
        let (mut port, terminal) = TraceH8Port::from_trace(trace);

        let mut slot_data = vec![0u8; H8_TUNE_SLOT_SIZE];
        for b in 0..8usize {
            let fill = 0xA0u8 + b as u8;
            slot_data[b * H8_BLOCK_SIZE..(b + 1) * H8_BLOCK_SIZE].fill(fill);
        }

        let mut client = H8LoaderClient::new(&mut port);
        let written = write_tune_slot_blocks(&mut client, &slot_data).unwrap();
        assert_eq!(written, vec![1, 2, 3, 4, 5, 6, 7, 0]);
        assert_eq!(
            terminal["value"]["written"],
            serde_json::json!([1, 2, 3, 4, 5, 6, 7, 0])
        );
        assert!(port.steps.is_empty());
    }

    #[test]
    fn golden_trace_h8_stock_entry_identify_replays_byte_for_byte() {
        let trace = include_str!(
            "../../../tests/fixtures/alphaghost/golden/h8539/stock_entry_identify.trace"
        );
        let (mut port, terminal) = TraceH8Port::from_trace(trace);

        let rom_id = open_loader_session_with_timing(
            &mut port,
            true,
            H8_BOOT_BAUD,
            None,
            BootTiming::fast_for_test(),
            Duration::ZERO,
            Duration::ZERO,
            Duration::from_millis(50),
            Duration::ZERO,
            |client, ident| {
                assert_eq!(ident.rom_id, [0x5E, 0xED, 0x05, 0x39]);
                assert_eq!(ident.proto, 3);
                assert_eq!(ident.loader, 9);
                assert_eq!(ident.entry, Some(0));
                assert_eq!(ident.brr1, Some(0x33));
                client.read(1, 0x021A, 4)
            },
        )
        .unwrap();

        let rom_hex: String = rom_id.iter().map(|b| format!("{b:02X}")).collect();
        assert_eq!(rom_hex, terminal["value"]["rom_id"].as_str().unwrap());
        assert!(port.closed_channel);
        assert!(port.steps.is_empty());
    }

    #[test]
    fn h8_refused_mentions_pin_79_and_obd_pin_1_ground() {
        let mut port = TraceH8Port {
            steps: VecDeque::new(),
            rx_buf: VecDeque::new(),
            vpp_events: Vec::new(),
            closed_channel: false,
        };
        let err = open_loader_session_with_timing(
            &mut port,
            false,
            H8_BOOT_BAUD,
            None,
            BootTiming::fast_for_test(),
            Duration::ZERO,
            Duration::ZERO,
            Duration::from_millis(10),
            Duration::ZERO,
            |_, _| Ok(()),
        )
        .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("pin 79"), "got: {msg}");
        assert!(msg.contains("OBD pin 1"), "got: {msg}");
    }
}
