//! Plain KKL (FTDI / CH340 + K-line transceiver) half-duplex serial backend.
//!
//! Ported from `alphaGhost/tools/ecu_plugins/adapter_serial/transport.py`:
//! - Removes the K-line TX echo from the RX stream via [`EchoCanceller`].
//! - Enforces the per-target half-duplex turnaround guard (`TurnaroundGuard`)
//!   after the last RX byte before the next TX.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::time::{Duration, Instant};

use serialport::SerialPort;

use super::link::KlineBackend;
use super::{map_serial_open_error, AlphaGhostError};

/// Removes the half-duplex echo of transmitted bytes from the receive stream.
#[derive(Debug, Default)]
pub struct EchoCanceller {
    pending: VecDeque<u8>,
    collisions: u64,
}

impl EchoCanceller {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record transmitted bytes whose echo is expected back in order.
    pub fn sent(&mut self, data: &[u8]) {
        self.pending.extend(data);
    }

    /// Strip matching pending echo bytes from `data`, returning only ECU reply bytes.
    ///
    /// A mismatch while an echo is pending indicates a bus collision or out-of-sync
    /// stream: the remaining pending echo queue is cleared and `collisions` increments.
    pub fn received(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len());
        for &b in data {
            if let Some(&expected) = self.pending.front() {
                if expected == b {
                    self.pending.pop_front();
                    continue;
                }
                self.collisions += 1;
                self.pending.clear();
            }
            out.push(b);
        }
        out
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    pub fn collisions(&self) -> u64 {
        self.collisions
    }

    pub fn clear(&mut self) {
        self.pending.clear();
    }
}

/// Half-duplex turnaround guard: waits `turnaround` after the last RX byte
/// before allowing the next TX.
#[derive(Debug, Default)]
pub struct TurnaroundGuard {
    turnaround: Duration,
    last_rx: Option<Instant>,
}

impl TurnaroundGuard {
    pub fn new(turnaround: Duration) -> Self {
        Self {
            turnaround,
            last_rx: None,
        }
    }

    pub fn set_turnaround(&mut self, turnaround: Duration) {
        self.turnaround = turnaround;
    }

    pub fn turnaround(&self) -> Duration {
        self.turnaround
    }

    pub fn record_rx(&mut self) {
        self.last_rx = Some(Instant::now());
    }

    pub fn record_rx_at(&mut self, when: Instant) {
        self.last_rx = Some(when);
    }

    /// Sleep for any remaining turnaround window since `last_rx`.
    pub fn wait_before_tx(&self) {
        if self.turnaround.is_zero() {
            return;
        }
        if let Some(last) = self.last_rx {
            let target = last + self.turnaround;
            let now = Instant::now();
            if target > now {
                std::thread::sleep(target - now);
            }
        }
    }

    pub fn reset(&mut self) {
        self.last_rx = None;
    }
}

/// Generic half-duplex K-line stream wrapping any `Read + Write + Send` transport.
///
/// Used both by [`KklBackend`] over a real `serialport::SerialPort` and by the
/// in-memory echo simulator in `sim.rs`.
pub struct KklStream<S> {
    inner: S,
    baud: u32,
    echo: EchoCanceller,
    guard: TurnaroundGuard,
    rx_buf: VecDeque<u8>,
}

impl<S: Read + Write + Send> KklStream<S> {
    pub fn new(inner: S, baud: u32, turnaround: Duration) -> Self {
        Self {
            inner,
            baud,
            echo: EchoCanceller::new(),
            guard: TurnaroundGuard::new(turnaround),
            rx_buf: VecDeque::new(),
        }
    }

    pub fn inner(&self) -> &S {
        &self.inner
    }

    pub fn inner_mut(&mut self) -> &mut S {
        &mut self.inner
    }

    pub fn echo(&self) -> &EchoCanceller {
        &self.echo
    }

    pub fn turnaround(&self) -> Duration {
        self.guard.turnaround()
    }

    pub fn set_turnaround(&mut self, turnaround: Duration) {
        self.guard.set_turnaround(turnaround);
    }

    pub fn write_kline(&mut self, data: &[u8]) -> Result<(), AlphaGhostError> {
        if data.is_empty() {
            return Ok(());
        }
        self.guard.wait_before_tx();
        self.echo.sent(data);
        self.inner.write_all(data)?;
        self.inner.flush()?;
        Ok(())
    }

    /// Poll `inner` with non-blocking/timed reads until either non-echo RX bytes
    /// are available or `timeout` expires.
    pub fn read_kline(&mut self, timeout: Duration) -> Result<Vec<u8>, AlphaGhostError> {
        if !self.rx_buf.is_empty() {
            return Ok(self.rx_buf.drain(..).collect());
        }

        let deadline = Instant::now() + timeout;
        let mut buf = [0u8; 512];
        loop {
            match self.inner.read(&mut buf) {
                Ok(0) => {
                    if Instant::now() >= deadline {
                        return Ok(Vec::new());
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                Ok(n) => {
                    self.guard.record_rx();
                    let cleaned = self.echo.received(&buf[..n]);
                    if !cleaned.is_empty() {
                        return Ok(cleaned);
                    }
                    // All received bytes were TX echo; keep waiting up to deadline.
                    if Instant::now() >= deadline {
                        return Ok(Vec::new());
                    }
                }
                Err(ref e)
                    if e.kind() == std::io::ErrorKind::TimedOut
                        || e.kind() == std::io::ErrorKind::WouldBlock =>
                {
                    if Instant::now() >= deadline {
                        return Ok(Vec::new());
                    }
                }
                Err(e) => return Err(AlphaGhostError::Io(e)),
            }
        }
    }

    pub fn drain_echo_from_slice(&mut self, raw: &[u8]) {
        if !raw.is_empty() {
            self.guard.record_rx();
            let cleaned = self.echo.received(raw);
            self.rx_buf.extend(cleaned);
        }
    }

    pub fn clear_rx_state(&mut self) {
        self.rx_buf.clear();
        self.echo.clear();
    }
}

/// Real OS serial-port KKL K-line backend.
pub struct KklBackend {
    stream: KklStream<Box<dyn SerialPort>>,
}

impl KklBackend {
    /// Open a plain KKL serial port at `baud` (8N1, no flow control).
    pub fn open(device: &str, baud: u32) -> Result<Self, AlphaGhostError> {
        let mut port = serialport::new(device, baud)
            .timeout(Duration::from_millis(20))
            .open()
            .map_err(|e| map_serial_open_error(device, e))?;

        port.set_data_bits(serialport::DataBits::Eight)
            .map_err(|e| AlphaGhostError::Io(std::io::Error::other(e.to_string())))?;
        port.set_parity(serialport::Parity::None)
            .map_err(|e| AlphaGhostError::Io(std::io::Error::other(e.to_string())))?;
        port.set_stop_bits(serialport::StopBits::One)
            .map_err(|e| AlphaGhostError::Io(std::io::Error::other(e.to_string())))?;
        port.set_flow_control(serialport::FlowControl::None)
            .map_err(|e| AlphaGhostError::Io(std::io::Error::other(e.to_string())))?;
        let _ = port.clear(serialport::ClearBuffer::All);

        Ok(Self {
            stream: KklStream::new(port, baud, Duration::ZERO),
        })
    }

    fn pull_available(&mut self) -> Result<(), AlphaGhostError> {
        let avail = self
            .stream
            .inner_mut()
            .bytes_to_read()
            .map_err(|e| AlphaGhostError::Io(std::io::Error::other(e.to_string())))?
            as usize;
        if avail == 0 {
            return Ok(());
        }
        let mut buf = vec![0u8; avail.min(4096)];
        match self.stream.inner_mut().read(&mut buf) {
            Ok(0) => Ok(()),
            Ok(n) => {
                self.stream.drain_echo_from_slice(&buf[..n]);
                Ok(())
            }
            Err(ref e)
                if e.kind() == std::io::ErrorKind::TimedOut
                    || e.kind() == std::io::ErrorKind::WouldBlock =>
            {
                Ok(())
            }
            Err(e) => Err(AlphaGhostError::Io(e)),
        }
    }
}

impl KlineBackend for KklBackend {
    fn baud(&self) -> u32 {
        self.stream.baud
    }

    fn set_baud(&mut self, baud: u32) -> Result<(), AlphaGhostError> {
        if baud != self.stream.baud {
            self.stream
                .inner_mut()
                .set_baud_rate(baud)
                .map_err(|e| AlphaGhostError::Io(std::io::Error::other(e.to_string())))?;
            self.stream.baud = baud;
        }
        std::thread::sleep(Duration::from_millis(10));
        self.clear_rx()?;
        Ok(())
    }

    fn write_bytes(&mut self, data: &[u8]) -> Result<(), AlphaGhostError> {
        self.stream.write_kline(data)
    }

    fn read_bytes(&mut self, timeout: Duration) -> Result<Vec<u8>, AlphaGhostError> {
        self.stream.read_kline(timeout)
    }

    fn bytes_available(&mut self) -> Result<usize, AlphaGhostError> {
        self.pull_available()?;
        Ok(self.stream.rx_buf.len())
    }

    fn clear_rx(&mut self) -> Result<(), AlphaGhostError> {
        let _ = self.stream.inner_mut().clear(serialport::ClearBuffer::Input);
        self.stream.clear_rx_state();
        Ok(())
    }

    fn set_turnaround(&mut self, turnaround: Duration) {
        self.stream.set_turnaround(turnaround);
    }
}
