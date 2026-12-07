//! Mitsubishi SH7055 boot entry, clean-room RAM kernel upload, baud negotiation,
//! and tune-slot block programming (`write_blocks`).
//!
//! Ported from `alphaGhost/tools/openport/mitsu_boot.py` and
//! `alphaGhost/tools/ecu_plugins/mitsu_sh705x/backend.py:131-157`.
//! Intentionally omits full ROM read, full firmware write, `write_include_tune`,
//! and flash compare.

use std::path::Path;
use std::time::{Duration, Instant};

use thiserror::Error;

use super::openport2::{
    OpenPort2, AUX_PIN, BATTERY_PIN, DATA_RATE, ISO9141, ISO9141_NO_CHECKSUM, LOOPBACK, P1_MAX,
    P3_MIN, P4_MIN, VOLTAGE_OFF,
};
use super::AlphaGhostError;

/// Clean-room SH7055 boot kernel bundled from `alphaGhost/tools/openport/kernel/kernel_FFFF7000.bin`.
pub const OPEN_KERNEL_SH7055: &[u8] =
    include_bytes!("../../../assets/alphaghost/kernel_FFFF7000.bin");
pub const DEFAULT_KERNEL_LOAD_ADDR: u32 = 0xFFFF_7000;

pub const FEPS_MV: i32 = 18_000;
pub const MIN_BATTERY_VOLTS: f64 = 11.0;
pub const BOOT_BAUD: u32 = 9_600;
pub const KERNEL_BAUD: u32 = 62_500;
pub const HIGH_SPEED_BAUD: u32 = 125_000;
pub const WAKE_BYTE: u8 = 0x10;
pub const INIT_CODES: [[u8; 2]; 4] = [[0xF0, 0xF0], [0x00, 0x01], [0x00, 0x03], [0xFF, 0xFF]];
pub const INIT_ACK: u8 = 0x05;
pub const STAGE2_REQUEST: u8 = 0x00;
pub const STAGE2_ACK: u8 = 0x1B;
pub const STAGE2_BYTES: [u8; 7] = [0x9A, 0x88, 0x01, 0x08, 0xA0, 0x03, 0x05];

pub const MAX_KERNEL_WRITE: usize = 4128;
pub const PAGE_SIZE: usize = 0x200;
pub const CHUNK_SIZE: usize = 0x1000;
pub const TUNE_SLOT_ADDRS: [u32; 2] = [0x1000, 0x2000];
pub const PARITY_PARAM: u32 = 0x16;

/// Errors produced by SH7055 boot-mode and tune-slot programming.
#[derive(Error, Debug, Clone, PartialEq)]
pub enum MitsuBootError {
    #[error("No response to any known boot init code (check 12 V power and flash wire)")]
    NoBootResponse,

    #[error("{0}")]
    VppRefused(String),

    #[error("Battery voltage {volts:.1} V is below minimum {min_volts:.1} V required to flash")]
    LowBattery { volts: f64, min_volts: f64 },

    #[error("Refused flash operation: engine is running ({0} RPM)")]
    EngineRunning(u16),

    #[error("Tune slot consistency verification failed")]
    InconsistentSlot,

    #[error("Tune slot write failed after flash modification started: {0}")]
    WriteFailedAfterStart(String),

    #[error("Boot protocol error: {0}")]
    Protocol(String),

    #[error("Boot I/O error: {0}")]
    Io(String),
}

impl From<AlphaGhostError> for MitsuBootError {
    fn from(err: AlphaGhostError) -> Self {
        MitsuBootError::Io(err.to_string())
    }
}

/// Configurable delays for SH/H8 boot entry (hardware defaults vs fast unit tests).
#[derive(Debug, Clone, Copy)]
pub struct BootTiming {
    pub after_vpp: Duration,
    pub after_wake: Duration,
    pub init_listen: Duration,
    pub between_codes: Duration,
    pub after_init_ack: Duration,
    pub before_kernel_baud: Duration,
    pub after_kernel_upload: Duration,
    pub after_baud_switch: Duration,
    pub step_timeout: Duration,
    pub erase_timeout: Duration,
}

impl BootTiming {
    pub const fn hardware() -> Self {
        Self {
            after_vpp: Duration::from_millis(500),
            after_wake: Duration::from_millis(500),
            init_listen: Duration::from_millis(750),
            between_codes: Duration::from_millis(1500),
            after_init_ack: Duration::from_millis(500),
            before_kernel_baud: Duration::from_millis(300),
            after_kernel_upload: Duration::from_millis(200),
            after_baud_switch: Duration::from_millis(20),
            step_timeout: Duration::from_secs(2),
            erase_timeout: Duration::from_secs(30),
        }
    }

    #[cfg(test)]
    pub const fn fast_for_test() -> Self {
        Self {
            after_vpp: Duration::ZERO,
            after_wake: Duration::ZERO,
            init_listen: Duration::from_millis(20),
            between_codes: Duration::ZERO,
            after_init_ack: Duration::ZERO,
            before_kernel_baud: Duration::ZERO,
            after_kernel_upload: Duration::ZERO,
            after_baud_switch: Duration::ZERO,
            step_timeout: Duration::from_millis(100),
            erase_timeout: Duration::from_millis(100),
        }
    }
}

/// Physical or mocked adapter interface required for Mitsubishi boot/loader flows.
pub trait BootPort {
    fn read_battery_voltage(&mut self) -> Result<Option<f64>, AlphaGhostError>;
    fn set_programming_voltage(&mut self, pin: i32, millivolts: i32) -> Result<(), AlphaGhostError>;
    fn open_kline(&mut self, baud: u32) -> Result<(), AlphaGhostError>;
    fn set_baud(&mut self, baud: u32) -> Result<(), AlphaGhostError>;
    fn set_p3_min(&mut self, p3_min: u32) -> Result<(), AlphaGhostError>;
    fn clear_rx(&mut self) -> Result<(), AlphaGhostError>;
    fn write_boot(&mut self, data: &[u8]) -> Result<(), AlphaGhostError>;
    fn read_boot(&mut self, timeout: Duration) -> Result<Vec<u8>, AlphaGhostError>;
    fn close_boot_channel(&mut self);
}

/// [`BootPort`] backed by a real [`OpenPort2`] USB adapter.
pub struct OpenPortBootPort<'a> {
    port: &'a OpenPort2,
    channel: Option<u32>,
}

impl<'a> OpenPortBootPort<'a> {
    pub fn new(port: &'a OpenPort2) -> Self {
        Self {
            port,
            channel: None,
        }
    }
}

impl BootPort for OpenPortBootPort<'_> {
    fn read_battery_voltage(&mut self) -> Result<Option<f64>, AlphaGhostError> {
        self.port.read_voltage(BATTERY_PIN).map(Some)
    }

    fn set_programming_voltage(&mut self, pin: i32, millivolts: i32) -> Result<(), AlphaGhostError> {
        self.port.set_programming_voltage(pin, millivolts)
    }

    fn open_kline(&mut self, baud: u32) -> Result<(), AlphaGhostError> {
        self.port.connect(ISO9141, ISO9141_NO_CHECKSUM, baud)?;
        self.port.set_config(ISO9141, PARITY_PARAM, 0)?;
        self.port.set_config(ISO9141, DATA_RATE, baud)?;
        self.port.set_config(ISO9141, P1_MAX, 1)?;
        self.port.set_config(ISO9141, P3_MIN, 10)?;
        self.port.set_config(ISO9141, P4_MIN, 0)?;
        self.port.set_config(ISO9141, LOOPBACK, 0)?;
        self.port.pass_all_filter(ISO9141)?;
        self.port.clear_rx(ISO9141 as u8);
        self.channel = Some(ISO9141);
        Ok(())
    }

    fn set_baud(&mut self, baud: u32) -> Result<(), AlphaGhostError> {
        let ch = self
            .channel
            .ok_or_else(|| AlphaGhostError::Protocol("boot channel not open".to_string()))?;
        self.port.set_config(ch, DATA_RATE, baud)
    }

    fn set_p3_min(&mut self, p3_min: u32) -> Result<(), AlphaGhostError> {
        let ch = self
            .channel
            .ok_or_else(|| AlphaGhostError::Protocol("boot channel not open".to_string()))?;
        self.port.set_config(ch, P3_MIN, p3_min)
    }

    fn clear_rx(&mut self) -> Result<(), AlphaGhostError> {
        if let Some(ch) = self.channel {
            self.port.clear_rx(ch as u8);
        }
        Ok(())
    }

    fn write_boot(&mut self, data: &[u8]) -> Result<(), AlphaGhostError> {
        let ch = self
            .channel
            .ok_or_else(|| AlphaGhostError::Protocol("boot channel not open".to_string()))?;
        self.port.write_channel(ch, data)
    }

    fn read_boot(&mut self, timeout: Duration) -> Result<Vec<u8>, AlphaGhostError> {
        let ch = self
            .channel
            .ok_or_else(|| AlphaGhostError::Protocol("boot channel not open".to_string()))?;
        self.port.read_channel(ch as u8, timeout)
    }

    fn close_boot_channel(&mut self) {
        if let Some(ch) = self.channel.take() {
            let _ = self.port.disconnect(ch);
        }
    }
}

/// RAII guard that ALWAYS turns programming voltage off on the aux pin (and any
/// extra pins) and closes the boot channel when dropped.
pub struct VppBootGuard<'a, P: BootPort> {
    port: &'a mut P,
    pins: Vec<i32>,
}

impl<'a, P: BootPort> VppBootGuard<'a, P> {
    pub fn new(port: &'a mut P, pins: Vec<i32>) -> Self {
        Self { port, pins }
    }

    pub fn port_mut(&mut self) -> &mut P {
        self.port
    }
}

impl<P: BootPort> Drop for VppBootGuard<'_, P> {
    fn drop(&mut self) {
        for &pin in &self.pins {
            if let Err(err) = self.port.set_programming_voltage(pin, VOLTAGE_OFF) {
                tracing::error!(pin, error = %err, "Failed to turn programming voltage off");
            }
        }
        self.port.close_boot_channel();
    }
}

/// Validate that `vpp_mv` does not exceed the 18,000 mV maximum before touching hardware.
pub fn validate_vpp_mv(target_key: &str, vpp_mv: i32) -> Result<(), MitsuBootError> {
    if !(0..=FEPS_MV).contains(&vpp_mv) {
        return Err(MitsuBootError::VppRefused(format!(
            "{target_key}: refusing {vpp_mv} mV (maximum {FEPS_MV} mV)"
        )));
    }
    Ok(())
}

pub(crate) fn read_exact_boot<P: BootPort>(
    port: &mut P,
    n: usize,
    timeout: Duration,
    rx_buf: &mut Vec<u8>,
) -> Result<Vec<u8>, MitsuBootError> {
    let deadline = Instant::now() + timeout;
    while rx_buf.len() < n {
        let now = Instant::now();
        if now >= deadline {
            return Err(MitsuBootError::Io(format!(
                "timed out waiting for {n} bytes (got {})",
                rx_buf.len()
            )));
        }
        let chunk = port.read_boot(deadline - now)?;
        if chunk.is_empty() {
            if Instant::now() >= deadline {
                return Err(MitsuBootError::Io(format!(
                    "timed out waiting for {n} bytes (got {})",
                    rx_buf.len()
                )));
            }
            std::thread::sleep(Duration::from_millis(2));
        } else {
            rx_buf.extend_from_slice(&chunk);
        }
    }
    let out: Vec<u8> = rx_buf.drain(..n).collect();
    Ok(out)
}

pub(crate) fn send_echoed_byte<P: BootPort>(
    port: &mut P,
    byte: u8,
    timeout: Duration,
    rx_buf: &mut Vec<u8>,
) -> Result<(), MitsuBootError> {
    port.write_boot(&[byte])?;
    let got = read_exact_boot(port, 1, timeout, rx_buf)?;
    if got[0] != byte {
        return Err(MitsuBootError::Protocol(format!(
            "sent 0x{byte:02x}, ECU echoed 0x{:02x}",
            got[0]
        )));
    }
    Ok(())
}

fn sleep_if_nonzero(d: Duration) {
    if !d.is_zero() {
        std::thread::sleep(d);
    }
}

/// Steps 1–2 of SH7055 boot entry at 9,600 baud. Leaves `vpp_mv` enabled on `AUX_PIN`
/// on success; turns `AUX_PIN` off on any failure.
pub fn enter_boot<P: BootPort>(
    port: &mut P,
    target_key: &str,
    vpp_mv: i32,
    timing: BootTiming,
) -> Result<[u8; 2], MitsuBootError> {
    validate_vpp_mv(target_key, vpp_mv)?;

    let mut rx_buf = Vec::new();
    let mut matched_code = None;
    for (idx, code) in INIT_CODES.iter().enumerate() {
        if idx > 0 {
            sleep_if_nonzero(timing.between_codes);
        }
        port.set_programming_voltage(AUX_PIN, vpp_mv)?;
        sleep_if_nonzero(timing.after_vpp);
        port.clear_rx()?;
        rx_buf.clear();
        port.write_boot(&[WAKE_BYTE])?;
        sleep_if_nonzero(timing.after_wake);
        for &b in code {
            port.write_boot(&[b])?;
        }

        let deadline = Instant::now() + timing.init_listen;
        let mut reply = Vec::new();
        while Instant::now() < deadline && reply.is_empty() {
            let chunk = port.read_boot(deadline.saturating_duration_since(Instant::now()))?;
            reply.extend_from_slice(&chunk);
        }

        if reply.is_empty() {
            let _ = port.set_programming_voltage(AUX_PIN, VOLTAGE_OFF);
            continue;
        }
        if reply[0] != INIT_ACK {
            let _ = port.set_programming_voltage(AUX_PIN, VOLTAGE_OFF);
            return Err(MitsuBootError::Protocol(format!(
                "init code {:02x}{:02x}: unexpected answer {:02x}",
                code[0], code[1], reply[0]
            )));
        }
        matched_code = Some(*code);
        break;
    }

    let Some(code) = matched_code else {
        return Err(MitsuBootError::NoBootResponse);
    };

    sleep_if_nonzero(timing.after_init_ack);
    port.clear_rx()?;
    rx_buf.clear();
    port.write_boot(&[STAGE2_REQUEST])?;
    let got = read_exact_boot(port, 1, timing.step_timeout, &mut rx_buf)?;
    if got[0] != STAGE2_ACK {
        let _ = port.set_programming_voltage(AUX_PIN, VOLTAGE_OFF);
        return Err(MitsuBootError::Protocol(format!(
            "sent 0x00, expected 0x1b, got 0x{:02x}",
            got[0]
        )));
    }
    for b in STAGE2_BYTES {
        if let Err(err) = send_echoed_byte(port, b, timing.step_timeout, &mut rx_buf) {
            let _ = port.set_programming_voltage(AUX_PIN, VOLTAGE_OFF);
            return Err(err);
        }
    }
    Ok(code)
}

/// Step 3: switch to 62,500 baud, send `<len:2 BE><load_low16:2 BE>` echoed byte-by-byte,
/// upload kernel in <= 4128-byte chunks, and verify the 16-bit byte sum.
pub fn upload_kernel<P: BootPort>(
    port: &mut P,
    kernel: &[u8],
    load_addr: u32,
    timing: BootTiming,
) -> Result<(), MitsuBootError> {
    if kernel.is_empty() || kernel.len() > u16::MAX as usize {
        return Err(MitsuBootError::Protocol(format!(
            "invalid kernel size {} bytes",
            kernel.len()
        )));
    }
    sleep_if_nonzero(timing.before_kernel_baud);
    port.set_baud(KERNEL_BAUD)?;

    let mut rx_buf = Vec::new();
    let mut header = [0u8; 4];
    header[..2].copy_from_slice(&(kernel.len() as u16).to_be_bytes());
    header[2..4].copy_from_slice(&((load_addr & 0xFFFF) as u16).to_be_bytes());
    for b in header {
        send_echoed_byte(port, b, timing.step_timeout, &mut rx_buf)?;
    }

    for chunk in kernel.chunks(MAX_KERNEL_WRITE) {
        port.write_boot(chunk)?;
    }

    let sum_bytes = read_exact_boot(port, 2, Duration::from_secs(5), &mut rx_buf)?;
    let ecu_sum = u16::from_be_bytes([sum_bytes[0], sum_bytes[1]]);
    let want_sum: u16 = kernel.iter().fold(0u16, |acc, &b| acc.wrapping_add(b as u16));
    if ecu_sum != want_sum {
        return Err(MitsuBootError::Protocol(format!(
            "kernel upload checksum mismatch: ECU sum 0x{ecu_sum:04x}, expected 0x{want_sum:04x}"
        )));
    }

    port.set_p3_min(0)?;
    sleep_if_nonzero(timing.after_kernel_upload);
    Ok(())
}

/// Build a kernel protocol frame: `BE EF <len:2 BE> <cmd> <data> <sum8>`.
pub fn build_kernel_frame(command: u8, data: &[u8]) -> Vec<u8> {
    let payload_len = (1 + data.len()) as u16;
    let mut out = Vec::with_capacity(4 + payload_len as usize + 1);
    out.extend_from_slice(&[0xBE, 0xEF]);
    out.extend_from_slice(&payload_len.to_be_bytes());
    out.push(command);
    out.extend_from_slice(data);
    let csum = out.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
    out.push(csum);
    out
}

fn transact<P: BootPort>(
    port: &mut P,
    command: u8,
    data: &[u8],
    timeout: Duration,
) -> Result<Vec<u8>, MitsuBootError> {
    port.write_boot(&build_kernel_frame(command, data))?;
    let mut rx_buf = Vec::new();
    loop {
        let head = read_exact_boot(port, 4, timeout, &mut rx_buf)?;
        if head[..2] != [0xBE, 0xEF] {
            return Err(MitsuBootError::Protocol(format!(
                "bad kernel reply header {:02x} {:02x}",
                head[0], head[1]
            )));
        }
        let n = u16::from_be_bytes([head[2], head[3]]) as usize;
        if n == 0 {
            return Err(MitsuBootError::Protocol("empty kernel reply".to_string()));
        }
        let rest = read_exact_boot(port, n + 1, timeout, &mut rx_buf)?;
        let mut full = Vec::with_capacity(4 + n + 1);
        full.extend_from_slice(&head);
        full.extend_from_slice(&rest);
        let expected_sum = full[..full.len() - 1]
            .iter()
            .fold(0u8, |acc, &b| acc.wrapping_add(b));
        let actual_sum = *full.last().unwrap();
        if actual_sum != expected_sum {
            return Err(MitsuBootError::Protocol(format!(
                "kernel reply checksum mismatch for cmd 0x{command:02x}: got 0x{actual_sum:02x}, expected 0x{expected_sum:02x}"
            )));
        }
        let reply_cmd = full[4];
        if reply_cmd == 0xB0 {
            // Status frame precedes the real command reply.
            continue;
        }
        if reply_cmd != (command | 0x80) {
            return Err(MitsuBootError::Protocol(format!(
                "unexpected kernel reply cmd 0x{reply_cmd:02x} for 0x{command:02x}"
            )));
        }
        return Ok(full[5..full.len() - 1].to_vec());
    }
}

/// Attempt to switch kernel + adapter to `target_baud` (e.g. 125,000), falling
/// back to 62,500 baud if the kernel does not support high-speed mode.
pub fn negotiate_baud<P: BootPort>(
    port: &mut P,
    target_baud: u32,
    timing: BootTiming,
) -> Result<u32, MitsuBootError> {
    if target_baud == KERNEL_BAUD {
        return Ok(KERNEL_BAUD);
    }
    let attempt = (|| -> Result<u32, MitsuBootError> {
        let resp = transact(port, 0x10, &target_baud.to_be_bytes(), timing.step_timeout)?;
        if resp.len() < 4 {
            return Err(MitsuBootError::Protocol(
                "short baud-switch response".to_string(),
            ));
        }
        let ack = u32::from_be_bytes([resp[0], resp[1], resp[2], resp[3]]);
        if ack != target_baud {
            return Err(MitsuBootError::Protocol(format!(
                "baud switch: kernel answered {ack}, wanted {target_baud}"
            )));
        }
        sleep_if_nonzero(timing.after_baud_switch);
        port.set_baud(target_baud)?;
        sleep_if_nonzero(Duration::from_millis(10));
        port.clear_rx()?;
        let _ = transact(port, 0x01, &[], timing.step_timeout)?;
        Ok(target_baud)
    })();

    match attempt {
        Ok(b) => Ok(b),
        Err(err) => {
            tracing::warn!(
                target_baud,
                error = %err,
                "SH kernel high-speed switch failed, staying at 62500 baud"
            );
            port.set_baud(KERNEL_BAUD)?;
            port.clear_rx()?;
            Ok(KERNEL_BAUD)
        }
    }
}

fn crc32(data: &[u8]) -> u32 {
    let mut h = crc32fast::Hasher::new();
    h.update(data);
    h.finalize()
}

/// Program the two 4 KB tune-slot halves (`[(0x1000, 4 KB), (0x2000, 4 KB)]`),
/// erase each block, program 512-byte pages in 4 KB chunks, and verify block CRCs.
pub fn write_blocks<P: BootPort>(
    port: &mut P,
    blocks: &[(u32, &[u8])],
    timing: BootTiming,
) -> Result<Vec<(u32, usize)>, MitsuBootError> {
    if blocks.is_empty() {
        return Err(MitsuBootError::InconsistentSlot);
    }
    for &(addr, data) in blocks {
        if !TUNE_SLOT_ADDRS.contains(&addr) || data.len() != CHUNK_SIZE {
            return Err(MitsuBootError::InconsistentSlot);
        }
    }

    transact(port, 0x20, &[], timing.erase_timeout)?;

    let write_res: Result<Vec<(u32, usize)>, MitsuBootError> = (|| {
        let mut written = Vec::with_capacity(blocks.len());
        for &(addr, data) in blocks {
            transact(port, 0x25, &addr.to_be_bytes(), timing.erase_timeout)?;
            if !data.iter().all(|&b| b == 0xFF) {
                for (page_idx, page) in data.chunks(PAGE_SIZE).enumerate() {
                    let page_addr = addr + (page_idx * PAGE_SIZE) as u32;
                    let mut args = Vec::with_capacity(4 + page.len());
                    args.extend_from_slice(&page_addr.to_be_bytes());
                    args.extend_from_slice(page);
                    transact(port, 0x22, &args, timing.step_timeout)?;
                }
                let mut prog_args = Vec::with_capacity(10);
                prog_args.extend_from_slice(&addr.to_be_bytes());
                prog_args.extend_from_slice(&(CHUNK_SIZE as u16).to_be_bytes());
                prog_args.extend_from_slice(&crc32(data).to_be_bytes());
                transact(port, 0x24, &prog_args, timing.erase_timeout)?;
            }
            written.push((addr, data.len()));
        }
        transact(port, 0x21, &[], timing.step_timeout)?;

        for &(addr, data) in blocks {
            let mut sum_args = Vec::with_capacity(8);
            sum_args.extend_from_slice(&addr.to_be_bytes());
            sum_args.extend_from_slice(&(data.len() as u32).to_be_bytes());
            let resp = transact(port, 0x02, &sum_args, timing.step_timeout)?;
            if resp.len() < 4 {
                return Err(MitsuBootError::Protocol(format!(
                    "short CRC response for 0x{addr:07x}"
                )));
            }
            let got_crc = u32::from_be_bytes([resp[0], resp[1], resp[2], resp[3]]);
            let want_crc = crc32(data);
            if got_crc != want_crc {
                return Err(MitsuBootError::Protocol(format!(
                    "CRC mismatch after writing 0x{addr:07x}: got 0x{got_crc:08x}, expected 0x{want_crc:08x}"
                )));
            }
        }
        Ok(written)
    })();

    write_res.map_err(|e| MitsuBootError::WriteFailedAfterStart(e.to_string()))
}

/// Resolve an optional kernel override path (with `kernel_<8hex>` load address parsing),
/// defaulting to the bundled clean-room `kernel_FFFF7000.bin`.
pub fn load_kernel_bytes(kernel_override: Option<&Path>) -> Result<(Vec<u8>, u32), MitsuBootError> {
    let Some(path) = kernel_override else {
        return Ok((OPEN_KERNEL_SH7055.to_vec(), DEFAULT_KERNEL_LOAD_ADDR));
    };
    let bytes = std::fs::read(path)
        .map_err(|e| MitsuBootError::Io(format!("failed to read kernel {}: {e}", path.display())))?;
    let load_addr = path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|name| {
            let pos = name.find("kernel_")?;
            let hex = name.get(pos + 7..pos + 15)?;
            u32::from_str_radix(hex, 16).ok()
        })
        .unwrap_or(DEFAULT_KERNEL_LOAD_ADDR);
    Ok((bytes, load_addr))
}

/// Complete SH7055 tune-slot flash sequence protected by an RAII Vpp guard.
pub fn write_tune_slot<P: BootPort>(
    port: &mut P,
    address: u32,
    slot_data: &[u8],
    preferred_baud: u32,
    kernel_override: Option<&Path>,
    vpp_mv: i32,
) -> Result<Vec<(u32, usize)>, MitsuBootError> {
    write_tune_slot_with_timing(
        port,
        address,
        slot_data,
        preferred_baud,
        kernel_override,
        vpp_mv,
        BootTiming::hardware(),
    )
}

pub(crate) fn write_tune_slot_with_timing<P: BootPort>(
    port: &mut P,
    address: u32,
    slot_data: &[u8],
    preferred_baud: u32,
    kernel_override: Option<&Path>,
    vpp_mv: i32,
    timing: BootTiming,
) -> Result<Vec<(u32, usize)>, MitsuBootError> {
    validate_vpp_mv("sh7055", vpp_mv)?;
    if slot_data.len() != CHUNK_SIZE * 2 || address != TUNE_SLOT_ADDRS[0] {
        return Err(MitsuBootError::InconsistentSlot);
    }
    if let Some(volts) = port.read_battery_voltage()? {
        if volts < MIN_BATTERY_VOLTS {
            return Err(MitsuBootError::LowBattery {
                volts,
                min_volts: MIN_BATTERY_VOLTS,
            });
        }
    }

    let (kernel, load_addr) = load_kernel_bytes(kernel_override)?;
    port.open_kline(BOOT_BAUD)?;
    let mut guard = VppBootGuard::new(port, vec![AUX_PIN]);
    enter_boot(guard.port_mut(), "sh7055", vpp_mv, timing)?;
    upload_kernel(guard.port_mut(), &kernel, load_addr, timing)?;
    if preferred_baud == HIGH_SPEED_BAUD {
        let _ = negotiate_baud(guard.port_mut(), HIGH_SPEED_BAUD, timing)?;
    }
    let half = slot_data.len() / 2;
    write_blocks(
        guard.port_mut(),
        &[
            (address, &slot_data[..half]),
            (address + half as u32, &slot_data[half..]),
        ],
        timing,
    )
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

    struct TraceBootPort {
        expected_tx: VecDeque<Vec<u8>>,
        scripted_rx: VecDeque<Vec<u8>>,
        rx_buf: VecDeque<u8>,
        vpp_events: Vec<(i32, i32)>,
        closed_channel: bool,
    }

    impl TraceBootPort {
        fn from_trace(trace: &str) -> (Self, serde_json::Value) {
            let mut expected_tx = VecDeque::new();
            let mut scripted_rx = VecDeque::new();
            let mut terminal = serde_json::Value::Null;
            for line in trace.lines().filter(|l| !l.trim().is_empty()) {
                let v: serde_json::Value = serde_json::from_str(line).unwrap();
                match v["type"].as_str() {
                    Some("tx") => expected_tx.push_back(decode_hex(v["hex"].as_str().unwrap())),
                    Some("rx") => scripted_rx.push_back(decode_hex(v["hex"].as_str().unwrap())),
                    Some("result") | Some("error") => terminal = v,
                    _ => {}
                }
            }
            (
                Self {
                    expected_tx,
                    scripted_rx,
                    rx_buf: VecDeque::new(),
                    vpp_events: Vec::new(),
                    closed_channel: false,
                },
                terminal,
            )
        }
    }

    impl BootPort for TraceBootPort {
        fn read_battery_voltage(&mut self) -> Result<Option<f64>, AlphaGhostError> {
            Ok(Some(12.6))
        }
        fn set_programming_voltage(
            &mut self,
            pin: i32,
            millivolts: i32,
        ) -> Result<(), AlphaGhostError> {
            self.vpp_events.push((pin, millivolts));
            Ok(())
        }
        fn open_kline(&mut self, _baud: u32) -> Result<(), AlphaGhostError> {
            Ok(())
        }
        fn set_baud(&mut self, _baud: u32) -> Result<(), AlphaGhostError> {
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
            let expected = self
                .expected_tx
                .pop_front()
                .expect("unexpected extra TX frame in mitsu_boot trace");
            assert_eq!(data, expected.as_slice(), "TX mismatch in mitsu_boot trace");
            if let Some(rx) = self.scripted_rx.pop_front() {
                self.rx_buf.extend(rx);
            }
            Ok(())
        }
        fn read_boot(&mut self, _timeout: Duration) -> Result<Vec<u8>, AlphaGhostError> {
            Ok(self.rx_buf.drain(..).collect())
        }
        fn close_boot_channel(&mut self) {
            self.closed_channel = true;
        }
    }

    #[test]
    fn bundled_open_kernel_is_non_empty_and_fits_u16() {
        assert!(!OPEN_KERNEL_SH7055.is_empty());
        assert!(OPEN_KERNEL_SH7055.len() <= u16::MAX as usize);
    }

    #[test]
    fn golden_trace_mitsu_boot_write_tune_slot_replays_byte_for_byte() {
        let trace = include_str!(
            "../../../tests/fixtures/alphaghost/golden/mitsu_boot/write_tune_slot.trace"
        );
        let (mut port, terminal) = TraceBootPort::from_trace(trace);
        let half1 = [0xA1u8; CHUNK_SIZE];
        let half2 = [0xB2u8; CHUNK_SIZE];

        let written = write_blocks(
            &mut port,
            &[(0x1000, &half1), (0x2000, &half2)],
            BootTiming::fast_for_test(),
        )
        .unwrap();

        assert_eq!(written, vec![(0x1000, 4096), (0x2000, 4096)]);
        assert_eq!(
            terminal["value"]["written"],
            serde_json::json!([[4096, 4096], [8192, 4096]])
        );
        assert!(port.expected_tx.is_empty());
        assert!(port.scripted_rx.is_empty());
    }

    #[test]
    fn golden_trace_mitsu_boot_vpp_refused_matches_exact_message() {
        let trace = include_str!(
            "../../../tests/fixtures/alphaghost/golden/mitsu_boot/vpp_refused.trace"
        );
        let (mut port, terminal) = TraceBootPort::from_trace(trace);

        let err = write_tune_slot_with_timing(
            &mut port,
            0x1000,
            &[0xFF; 8192],
            125_000,
            None,
            19_000,
            BootTiming::fast_for_test(),
        )
        .unwrap_err();

        assert_eq!(
            err,
            MitsuBootError::VppRefused(terminal["message"].as_str().unwrap().to_string())
        );
        assert!(port.vpp_events.is_empty(), "must refuse before touching Vpp");
    }

    #[test]
    fn vpp_guard_always_turns_vpp_off_and_closes_channel_on_error() {
        let mut port = TraceBootPort {
            expected_tx: VecDeque::new(),
            scripted_rx: VecDeque::new(),
            rx_buf: VecDeque::new(),
            vpp_events: Vec::new(),
            closed_channel: false,
        };
        {
            let mut guard = VppBootGuard::new(&mut port, vec![AUX_PIN]);
            guard
                .port_mut()
                .set_programming_voltage(AUX_PIN, FEPS_MV)
                .unwrap();
            // Simulate dropping on early error return without manual cleanup.
        }
        assert!(port.closed_channel);
        assert_eq!(
            port.vpp_events,
            vec![(AUX_PIN, FEPS_MV), (AUX_PIN, VOLTAGE_OFF)]
        );
    }
}
