//! [`AlphaGhostLink`] — `CommunicationChannel` over OpenPort 2.0, KKL, or a
//! scripted test backend.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

use crate::protocol::CommunicationChannel;

use super::profiles::TargetProfile;
use super::AlphaGhostError;

/// Abstract K-line physical transport backend wrapped by [`AlphaGhostLink`].
pub trait KlineBackend: Send {
    fn baud(&self) -> u32;
    fn set_baud(&mut self, baud: u32) -> Result<(), AlphaGhostError>;
    fn write_bytes(&mut self, data: &[u8]) -> Result<(), AlphaGhostError>;
    fn read_bytes(&mut self, timeout: Duration) -> Result<Vec<u8>, AlphaGhostError>;
    fn bytes_available(&mut self) -> Result<usize, AlphaGhostError>;
    fn clear_rx(&mut self) -> Result<(), AlphaGhostError>;

    fn read_battery_voltage(&mut self) -> Result<Option<f64>, AlphaGhostError> {
        Ok(None)
    }

    fn is_lost(&self) -> bool {
        false
    }

    fn set_turnaround(&mut self, _turnaround: Duration) {}

    fn try_clone_backend(&self) -> io::Result<Box<dyn KlineBackend>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "KlineBackend clone not supported for this adapter",
        ))
    }
}

/// High-level K-line link implementing [`CommunicationChannel`] for `Connection`.
pub struct AlphaGhostLink {
    profile: &'static TargetProfile,
    backend: Box<dyn KlineBackend>,
    timeout: Duration,
    rx_buf: VecDeque<u8>,
    turnaround_override: Option<Duration>,
}

impl AlphaGhostLink {
    pub fn new(profile: &'static TargetProfile, mut backend: Box<dyn KlineBackend>) -> Self {
        let baud = backend.baud();
        backend.set_turnaround(Duration::from_millis(profile.turnaround_for_baud(baud)));
        Self {
            profile,
            backend,
            timeout: Duration::from_millis(2000),
            rx_buf: VecDeque::new(),
            turnaround_override: None,
        }
    }

    pub fn profile(&self) -> &'static TargetProfile {
        self.profile
    }

    pub fn baud(&self) -> u32 {
        self.backend.baud()
    }

    pub fn set_baud(&mut self, baud: u32) -> Result<(), AlphaGhostError> {
        self.rx_buf.clear();
        self.backend.set_baud(baud)?;
        let turnaround = self
            .turnaround_override
            .unwrap_or_else(|| Duration::from_millis(self.profile.turnaround_for_baud(baud)));
        self.backend.set_turnaround(turnaround);
        Ok(())
    }

    pub fn set_turnaround_override(&mut self, turnaround: Option<Duration>) {
        self.turnaround_override = turnaround;
        let eff = turnaround
            .unwrap_or_else(|| Duration::from_millis(self.profile.turnaround_for_baud(self.baud())));
        self.backend.set_turnaround(eff);
    }

    pub fn read_battery_voltage(&mut self) -> Result<Option<f64>, AlphaGhostError> {
        self.backend.read_battery_voltage()
    }

    pub fn is_lost(&self) -> bool {
        self.backend.is_lost()
    }

    pub fn needs_keepalive(&self) -> bool {
        self.profile.needs_keepalive(self.baud())
    }

    /// Probe the ECU with a framed `F` command at `start_baud` (or current baud)
    /// and then across the profile's `switchable_bauds`, returning the baud rate
    /// at which the ECU answered with a valid CRC-32 frame.
    pub fn locate(&mut self, probe_timeout: Duration) -> Result<Option<u32>, AlphaGhostError> {
        let mut rates = vec![self.baud()];
        if !rates.contains(&self.profile.start_baud) {
            rates.push(self.profile.start_baud);
        }
        for &b in self.profile.switchable_bauds {
            if !rates.contains(&b) {
                rates.push(b);
            }
        }

        let probe_frame = build_framed_packet(b"F");
        for baud in rates {
            self.set_baud(baud)?;
            self.backend.clear_rx()?;
            self.backend.write_bytes(&probe_frame)?;

            if self.wait_for_valid_frame(probe_timeout)? {
                return Ok(Some(baud));
            }
        }
        Ok(None)
    }

    fn wait_for_valid_frame(&mut self, timeout: Duration) -> Result<bool, AlphaGhostError> {
        let deadline = Instant::now() + timeout;
        let mut buf: Vec<u8> = Vec::new();
        loop {
            if let Some(frame_end) = try_consume_valid_frame(&buf) {
                // Keep any trailing bytes after the probe reply if present.
                if frame_end < buf.len() {
                    self.rx_buf.extend(&buf[frame_end..]);
                }
                return Ok(true);
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(false);
            }
            let chunk = self.backend.read_bytes(deadline - now)?;
            if chunk.is_empty() {
                if Instant::now() >= deadline {
                    return Ok(false);
                }
                std::thread::sleep(Duration::from_millis(2));
                continue;
            }
            buf.extend_from_slice(&chunk);
            // Resync past leading garbage bytes if length is impossible.
            while buf.len() >= 2 {
                let len = u16::from_be_bytes([buf[0], buf[1]]) as usize;
                if len == 0 || len > 1024 {
                    buf.remove(0);
                } else {
                    break;
                }
            }
        }
    }

    /// Check frame size against `profile.max_frame`.
    ///
    /// For valid `msEnvelope_1.0` frames (`<len:2BE><payload><crc32:4BE>`), the
    /// payload length is checked against `profile.max_frame` (so e.g. H8 with
    /// `blockingFactor = 64` allows 64-byte payloads even though the wire
    /// envelope adds 6 bytes). Unframed raw writes are checked by buffer length.
    fn check_frame_limit(&self, buf: &[u8]) -> Result<(), AlphaGhostError> {
        let effective_len = if buf.len() >= 6 {
            let declared = u16::from_be_bytes([buf[0], buf[1]]) as usize;
            if 2 + declared + 4 == buf.len() {
                declared
            } else {
                buf.len()
            }
        } else {
            buf.len()
        };

        if effective_len > self.profile.max_frame {
            tracing::error!(
                target = self.profile.key,
                frame_len = effective_len,
                max_frame = self.profile.max_frame,
                "Refusing oversized alphaGhost frame"
            );
            return Err(AlphaGhostError::FrameTooLarge {
                len: effective_len,
                max: self.profile.max_frame,
            });
        }
        Ok(())
    }
}

pub(crate) fn build_framed_packet(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + payload.len() + 4);
    out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    out.extend_from_slice(payload);
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(payload);
    out.extend_from_slice(&hasher.finalize().to_be_bytes());
    out
}

/// Send one `msEnvelope_1.0` framed request over `channel` and read the framed
/// `(return_code, data)` reply within `timeout`.
pub(crate) fn exchange_framed<C: CommunicationChannel + ?Sized>(
    channel: &mut C,
    payload: &[u8],
    timeout: Duration,
) -> Result<(u8, Vec<u8>), AlphaGhostError> {
    channel.clear_input_buffer()?;
    let req = build_framed_packet(payload);
    channel.write_all(&req)?;
    channel.flush()?;

    let deadline = Instant::now() + timeout;
    let mut buf: Vec<u8> = Vec::new();
    let mut tmp = [0u8; 512];

    let mut read_more = |channel: &mut C, buf: &mut Vec<u8>, deadline: Instant| -> Result<(), AlphaGhostError> {
        let now = Instant::now();
        if now >= deadline {
            return Err(AlphaGhostError::Timeout(
                "timed out waiting for framed ECU reply".to_string(),
            ));
        }
        let rem = deadline - now;
        let _ = channel.set_timeout(rem.min(Duration::from_millis(200)));
        match channel.read(&mut tmp) {
            Ok(0) => {
                if Instant::now() >= deadline {
                    return Err(AlphaGhostError::Timeout(
                        "timed out waiting for framed ECU reply".to_string(),
                    ));
                }
                std::thread::sleep(Duration::from_millis(2));
                Ok(())
            }
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                Ok(())
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                if Instant::now() >= deadline {
                    return Err(AlphaGhostError::Timeout(
                        "timed out waiting for framed ECU reply".to_string(),
                    ));
                }
                std::thread::sleep(Duration::from_millis(2));
                Ok(())
            }
            Err(e) => Err(AlphaGhostError::Io(e)),
        }
    };

    while buf.len() < 2 {
        read_more(channel, &mut buf, deadline)?;
    }
    let body_len = u16::from_be_bytes([buf[0], buf[1]]) as usize;
    if body_len == 0 {
        return Err(AlphaGhostError::Protocol("empty framed reply body".to_string()));
    }
    if body_len > 4096 {
        return Err(AlphaGhostError::Protocol(format!(
            "framed reply length {body_len} exceeds 4096"
        )));
    }

    let total_len = 2 + body_len + 4;
    while buf.len() < total_len {
        read_more(channel, &mut buf, deadline)?;
    }

    let body = &buf[2..2 + body_len];
    let expected_crc = u32::from_be_bytes([
        buf[2 + body_len],
        buf[3 + body_len],
        buf[4 + body_len],
        buf[5 + body_len],
    ]);
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(body);
    let actual_crc = hasher.finalize();
    if actual_crc != expected_crc {
        return Err(AlphaGhostError::Protocol(format!(
            "reply CRC mismatch: computed {actual_crc:08x} != expected {expected_crc:08x}"
        )));
    }

    Ok((body[0], body[1..].to_vec()))
}

fn try_consume_valid_frame(buf: &[u8]) -> Option<usize> {
    if buf.len() < 7 {
        return None;
    }
    let len = u16::from_be_bytes([buf[0], buf[1]]) as usize;
    if len == 0 || len > 1024 || buf.len() < 2 + len + 4 {
        return None;
    }
    let body = &buf[2..2 + len];
    let crc = u32::from_be_bytes([
        buf[2 + len],
        buf[3 + len],
        buf[4 + len],
        buf[5 + len],
    ]);
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(body);
    if hasher.finalize() == crc {
        Some(2 + len + 4)
    } else {
        None
    }
}

fn map_backend_io_err(err: AlphaGhostError) -> io::Error {
    match err {
        AlphaGhostError::DeviceLost(msg) => io::Error::new(io::ErrorKind::ConnectionReset, msg),
        AlphaGhostError::Timeout(msg) => io::Error::new(io::ErrorKind::TimedOut, msg),
        AlphaGhostError::FrameTooLarge { len, max } => io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("frame length {len} exceeds target max_frame {max}"),
        ),
        AlphaGhostError::PortBusy(msg) => io::Error::new(io::ErrorKind::ResourceBusy, msg),
        AlphaGhostError::NotFound(msg) => io::Error::new(io::ErrorKind::NotFound, msg),
        AlphaGhostError::Protocol(msg) => io::Error::new(io::ErrorKind::InvalidData, msg),
        AlphaGhostError::Io(e) => e,
    }
}

impl Read for AlphaGhostLink {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.rx_buf.is_empty() {
            let chunk = self
                .backend
                .read_bytes(self.timeout)
                .map_err(map_backend_io_err)?;
            if chunk.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "alphaGhost K-line read timed out",
                ));
            }
            self.rx_buf.extend(chunk);
        }
        let n = buf.len().min(self.rx_buf.len());
        for slot in &mut buf[..n] {
            *slot = self.rx_buf.pop_front().unwrap();
        }
        Ok(n)
    }
}

impl Write for AlphaGhostLink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.check_frame_limit(buf).map_err(map_backend_io_err)?;
        self.backend.write_bytes(buf).map_err(map_backend_io_err)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl CommunicationChannel for AlphaGhostLink {
    fn set_timeout(&mut self, timeout: Duration) -> io::Result<()> {
        self.timeout = timeout;
        Ok(())
    }

    fn clear_input_buffer(&mut self) -> io::Result<()> {
        self.rx_buf.clear();
        self.backend.clear_rx().map_err(map_backend_io_err)
    }

    fn clear_output_buffer(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn try_clone(&self) -> io::Result<Box<dyn CommunicationChannel>> {
        let cloned = self.backend.try_clone_backend()?;
        Ok(Box::new(AlphaGhostLink {
            profile: self.profile,
            backend: cloned,
            timeout: self.timeout,
            rx_buf: VecDeque::new(),
            turnaround_override: self.turnaround_override,
        }))
    }

    fn bytes_to_read(&mut self) -> io::Result<u32> {
        let backend_avail = self
            .backend
            .bytes_available()
            .map_err(map_backend_io_err)?;
        Ok((self.rx_buf.len() + backend_avail) as u32)
    }
}
