//! Scripted in-memory ECU backend tests for the alphaGhost K-line transport.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::ini::{Endianness, ProtocolSettings};
use crate::protocol::{Connection, ConnectionConfig, Packet};

use super::kkl::KklStream;
use super::link::{AlphaGhostLink, KlineBackend};
use super::profiles::{MITSU_H8539, SH7055, SIMK41};
use super::{map_serial_open_error, AlphaGhostError};

fn frame_be(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + payload.len() + 4);
    out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    out.extend_from_slice(payload);
    let mut h = crc32fast::Hasher::new();
    h.update(payload);
    out.extend_from_slice(&h.finalize().to_be_bytes());
    out
}

struct ScriptedState {
    ecu_baud: Option<u32>,
    host_baud: u32,
    tx_log: Vec<Vec<u8>>,
    tx_times: Vec<Instant>,
    rx_queue: VecDeque<u8>,
    turnaround: Duration,
    last_rx: Option<Instant>,
    echo: bool,
    device_lost_after_rx_bytes: Option<usize>,
    rx_bytes_delivered: usize,
    signature: Vec<u8>,
}

/// Scripted in-memory K-line ECU backend implementing [`KlineBackend`].
struct ScriptedEcuBackend {
    state: Arc<Mutex<ScriptedState>>,
}

impl ScriptedEcuBackend {
    fn new(ecu_baud: Option<u32>, host_baud: u32, signature: &[u8]) -> Self {
        Self {
            state: Arc::new(Mutex::new(ScriptedState {
                ecu_baud,
                host_baud,
                tx_log: Vec::new(),
                tx_times: Vec::new(),
                rx_queue: VecDeque::new(),
                turnaround: Duration::ZERO,
                last_rx: None,
                echo: false,
                device_lost_after_rx_bytes: None,
                rx_bytes_delivered: 0,
                signature: signature.to_vec(),
            })),
        }
    }

    fn set_device_lost_after(&self, bytes: usize) {
        self.state.lock().unwrap().device_lost_after_rx_bytes = Some(bytes);
    }

    fn tx_log(&self) -> Vec<Vec<u8>> {
        self.state.lock().unwrap().tx_log.clone()
    }
}

impl KlineBackend for ScriptedEcuBackend {
    fn baud(&self) -> u32 {
        self.state.lock().unwrap().host_baud
    }

    fn set_baud(&mut self, baud: u32) -> Result<(), AlphaGhostError> {
        let mut st = self.state.lock().unwrap();
        st.host_baud = baud;
        st.rx_queue.clear();
        Ok(())
    }

    fn write_bytes(&mut self, data: &[u8]) -> Result<(), AlphaGhostError> {
        let turnaround = {
            let st = self.state.lock().unwrap();
            (st.turnaround, st.last_rx)
        };
        if !turnaround.0.is_zero() {
            if let Some(last) = turnaround.1 {
                let target = last + turnaround.0;
                let now = Instant::now();
                if target > now {
                    std::thread::sleep(target - now);
                }
            }
        }

        let mut st = self.state.lock().unwrap();
        st.tx_times.push(Instant::now());
        st.tx_log.push(data.to_vec());

        if st.echo {
            st.rx_queue.extend(data);
        }

        if st.ecu_baud == Some(st.host_baud) && data.len() >= 6 {
            let len = u16::from_be_bytes([data[0], data[1]]) as usize;
            if 2 + len + 4 == data.len() {
                let payload = &data[2..2 + len];
                let reply = match payload {
                    b"F" => Some(frame_be(b"\x00001")),
                    b"S" => {
                        let mut p = vec![0x00];
                        p.extend_from_slice(&st.signature);
                        Some(frame_be(&p))
                    }
                    _ => Some(frame_be(&[0x00])),
                };
                if let Some(r) = reply {
                    st.rx_queue.extend(r);
                }
            }
        }
        Ok(())
    }

    fn read_bytes(&mut self, timeout: Duration) -> Result<Vec<u8>, AlphaGhostError> {
        let mut st = self.state.lock().unwrap();
        if st.rx_queue.is_empty() {
            drop(st);
            std::thread::sleep(timeout.min(Duration::from_millis(5)));
            return Ok(Vec::new());
        }

        if let Some(limit) = st.device_lost_after_rx_bytes {
            if st.rx_bytes_delivered >= limit {
                return Err(AlphaGhostError::DeviceLost(
                    "simulated OpenPort unplug mid-frame".to_string(),
                ));
            }
            let remaining = limit - st.rx_bytes_delivered;
            let take = remaining.min(st.rx_queue.len());
            let chunk: Vec<u8> = st.rx_queue.drain(..take).collect();
            st.rx_bytes_delivered += chunk.len();
            st.last_rx = Some(Instant::now());
            return Ok(chunk);
        }

        let chunk: Vec<u8> = st.rx_queue.drain(..).collect();
        st.last_rx = Some(Instant::now());
        Ok(chunk)
    }

    fn bytes_available(&mut self) -> Result<usize, AlphaGhostError> {
        let st = self.state.lock().unwrap();
        if let Some(limit) = st.device_lost_after_rx_bytes {
            if st.rx_bytes_delivered >= limit {
                return Err(AlphaGhostError::DeviceLost(
                    "simulated OpenPort unplug mid-frame".to_string(),
                ));
            }
        }
        Ok(st.rx_queue.len())
    }

    fn clear_rx(&mut self) -> Result<(), AlphaGhostError> {
        self.state.lock().unwrap().rx_queue.clear();
        Ok(())
    }

    fn set_turnaround(&mut self, turnaround: Duration) {
        self.state.lock().unwrap().turnaround = turnaround;
    }

    fn try_clone_backend(&self) -> io::Result<Box<dyn KlineBackend>> {
        Ok(Box::new(ScriptedEcuBackend {
            state: Arc::clone(&self.state),
        }))
    }
}

/// In-memory echoing half-duplex wire (`Read + Write`) driving `KklStream` directly.
struct EchoingWire {
    rx: VecDeque<u8>,
    tx_times: Vec<Instant>,
    rx_times: Vec<Instant>,
    signature: Vec<u8>,
}

impl EchoingWire {
    fn new(signature: &[u8]) -> Self {
        Self {
            rx: VecDeque::new(),
            tx_times: Vec::new(),
            rx_times: Vec::new(),
            signature: signature.to_vec(),
        }
    }
}

impl Write for EchoingWire {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.tx_times.push(Instant::now());
        // Half-duplex K-line echoes every TX byte back into RX before ECU reply.
        self.rx.extend(buf);
        if buf.len() >= 6 {
            let len = u16::from_be_bytes([buf[0], buf[1]]) as usize;
            if 2 + len + 4 == buf.len() {
                let payload = &buf[2..2 + len];
                if payload == b"S" {
                    let mut resp = vec![0x00];
                    resp.extend_from_slice(&self.signature);
                    self.rx.extend(frame_be(&resp));
                } else if payload == b"F" {
                    self.rx.extend(frame_be(b"\x00001"));
                }
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Read for EchoingWire {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.rx.is_empty() {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "empty"));
        }
        // Deliver in small chunks so EchoCanceller sees split echo + reply boundary.
        let n = buf.len().min(3).min(self.rx.len());
        for slot in &mut buf[..n] {
            *slot = self.rx.pop_front().unwrap();
        }
        self.rx_times.push(Instant::now());
        Ok(n)
    }
}

struct KklStreamBackend {
    stream: KklStream<EchoingWire>,
    baud: u32,
}

impl KlineBackend for KklStreamBackend {
    fn baud(&self) -> u32 {
        self.baud
    }

    fn set_baud(&mut self, baud: u32) -> Result<(), AlphaGhostError> {
        self.baud = baud;
        Ok(())
    }

    fn write_bytes(&mut self, data: &[u8]) -> Result<(), AlphaGhostError> {
        self.stream.write_kline(data)
    }

    fn read_bytes(&mut self, timeout: Duration) -> Result<Vec<u8>, AlphaGhostError> {
        self.stream.read_kline(timeout)
    }

    fn bytes_available(&mut self) -> Result<usize, AlphaGhostError> {
        // Drain one pending batch through EchoCanceller if data sits in wire.
        let mut tmp = [0u8; 256];
        while let Ok(n) = self.stream.inner_mut().read(&mut tmp) {
            if n == 0 {
                break;
            }
            self.stream.drain_echo_from_slice(&tmp[..n]);
        }
        Ok(0)
    }

    fn clear_rx(&mut self) -> Result<(), AlphaGhostError> {
        self.stream.clear_rx_state();
        Ok(())
    }

    fn set_turnaround(&mut self, turnaround: Duration) {
        self.stream.set_turnaround(turnaround);
    }
}

#[test]
fn echo_removal_strips_kline_echo_and_preserves_ecu_reply() {
    let sig = b"alphaGhost.gamma.2026.12.06.c167_simk41.123456";
    let wire = EchoingWire::new(sig);
    let mut kkl = KklStream::new(wire, 10_417, Duration::ZERO);

    let req = frame_be(b"S");
    kkl.write_kline(&req).unwrap();

    // Read until full framed reply arrives (first reads consume echo bytes).
    let mut collected = Vec::new();
    for _ in 0..32 {
        let chunk = kkl.read_kline(Duration::from_millis(20)).unwrap();
        if !chunk.is_empty() {
            collected.extend(chunk);
        }
        if collected.len() == 2 + 1 + sig.len() + 4 {
            break;
        }
    }

    assert_eq!(collected, frame_be(&[&[0x00][..], &sig[..]].concat()));
    assert_eq!(kkl.echo().pending_len(), 0);
    assert_eq!(kkl.echo().collisions(), 0);
}

#[test]
fn c167_turnaround_timing_obeys_slow_and_fast_thresholds() {
    let sig = b"alphaGhost.gamma.2026.12.06.c167_simk41.123456";
    let wire = EchoingWire::new(sig);
    let backend = KklStreamBackend {
        stream: KklStream::new(wire, 10_417, Duration::from_millis(10)),
        baud: 10_417,
    };
    let mut link = AlphaGhostLink::new(&SIMK41, Box::new(backend));

    // At 10,417 baud, turnaround is 10 ms after last RX byte before next TX.
    link.write_all(&frame_be(b"F")).unwrap();
    let mut buf = [0u8; 64];
    let _ = link.read(&mut buf).unwrap();
    let after_rx = Instant::now();
    link.write_all(&frame_be(b"F")).unwrap();
    let slow_elapsed = after_rx.elapsed();
    assert!(
        slow_elapsed >= Duration::from_millis(9),
        "expected >= 10ms turnaround at 10417 baud (with timer tolerance), got {:?}",
        slow_elapsed
    );

    // Switching to >= 38,462 baud drops turnaround to 3 ms.
    let _ = link.read(&mut buf).unwrap();
    link.set_baud(38_462).unwrap();
    link.write_all(&frame_be(b"F")).unwrap();
    let _ = link.read(&mut buf).unwrap();
    let after_fast_rx = Instant::now();
    link.write_all(&frame_be(b"F")).unwrap();
    let fast_elapsed = after_fast_rx.elapsed();
    assert!(
        fast_elapsed >= Duration::from_millis(2),
        "expected >= 3ms turnaround at 38462 baud, got {:?}",
        fast_elapsed
    );
    assert!(
        fast_elapsed < Duration::from_millis(10),
        "fast turnaround should stay below 10ms slow guard, got {:?}",
        fast_elapsed
    );
}

#[test]
fn locate_probes_start_baud_then_switchable_bauds() {
    let sig = b"alphaGhost.gamma.2026.12.06.sh7055.2584195076";
    let backend = ScriptedEcuBackend::new(Some(125_000), 62_500, sig);
    let state = Arc::clone(&backend.state);
    let mut link = AlphaGhostLink::new(&SH7055, Box::new(backend));

    let found = link.locate(Duration::from_millis(15)).unwrap();
    assert_eq!(found, Some(125_000));
    assert_eq!(link.baud(), 125_000);
    assert!(link.needs_keepalive());

    // First probe went to 62_500 (start_baud), second to 125_000.
    assert_eq!(state.lock().unwrap().tx_log.len(), 2);

    // Silent ECU across all switchable bauds returns Ok(None).
    let silent = ScriptedEcuBackend::new(None, 62_500, sig);
    let mut silent_link = AlphaGhostLink::new(&SH7055, Box::new(silent));
    assert_eq!(silent_link.locate(Duration::from_millis(5)).unwrap(), None);
}

#[test]
fn max_frame_rejects_oversized_and_accepts_profile_limit() {
    // H8: max_frame = 64
    let be_h8 = ScriptedEcuBackend::new(Some(62_500), 62_500, b"alphaGhost");
    let state_h8 = Arc::clone(&be_h8.state);
    let mut h8_link = AlphaGhostLink::new(&MITSU_H8539, Box::new(be_h8));

    // Valid 63-byte payload (69 bytes with msEnvelope_1.0 framing) succeeds.
    assert!(h8_link.write_all(&frame_be(&[0x55; 63])).is_ok());
    // 65-byte payload exceeds H8 max_frame (64) and must be refused before hitting backend.
    let before = state_h8.lock().unwrap().tx_log.len();
    let err = h8_link.write_all(&frame_be(&[0x55; 65])).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(state_h8.lock().unwrap().tx_log.len(), before);

    // SH7055: max_frame = 256
    let be_sh = ScriptedEcuBackend::new(Some(62_500), 62_500, b"alphaGhost");
    let mut sh_link = AlphaGhostLink::new(&SH7055, Box::new(be_sh));
    assert!(sh_link.write_all(&frame_be(&[0x11; 256])).is_ok());
    assert_eq!(
        sh_link.write_all(&frame_be(&[0x11; 257])).unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );

    // SIMK41: max_frame = 517
    let be_c167 = ScriptedEcuBackend::new(Some(10_417), 10_417, b"alphaGhost");
    let mut c167_link = AlphaGhostLink::new(&SIMK41, Box::new(be_c167));
    assert!(c167_link.write_all(&frame_be(&[0x22; 517])).is_ok());
    assert_eq!(
        c167_link.write_all(&frame_be(&[0x22; 518])).unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
}

#[test]
fn device_lost_mid_frame_propagates_clean_error_through_connection() {
    let sig = b"alphaGhost.gamma.2026.12.06.sh7055.2584195076";
    let backend = ScriptedEcuBackend::new(Some(62_500), 62_500, sig);
    // Deliver only 4 bytes of the framed 'S' reply, then simulate USB unplug.
    backend.set_device_lost_after(4);
    let link = AlphaGhostLink::new(&SH7055, Box::new(backend));

    let mut proto = ProtocolSettings::default();
    proto.query_command = "S".to_string();
    proto.message_envelope_format = Some("msEnvelope_1.0".to_string());
    let mut conn = Connection::with_protocol(ConnectionConfig::default(), proto, Endianness::Big);
    conn.set_ecu_type(crate::ini::EcuType::AlphaGhost);

    let err = conn
        .connect_with_channel(Box::new(link))
        .expect_err("mid-frame DeviceLost must abort connect");
    assert!(
        err.to_string().contains("failed") || err.to_string().contains("Serial"),
        "unexpected error: {err}"
    );
}

#[test]
fn connection_connects_over_alphaghost_link_and_reads_signature() {
    let sig = b"alphaGhost.gamma.2026.12.06.sh7055.2584195076";
    let backend = ScriptedEcuBackend::new(Some(62_500), 62_500, sig);
    let tx_probe = ScriptedEcuBackend {
        state: Arc::clone(&backend.state),
    };
    let link = AlphaGhostLink::new(&SH7055, Box::new(backend));

    let mut proto = ProtocolSettings::default();
    proto.query_command = "S".to_string();
    proto.message_envelope_format = Some("msEnvelope_1.0".to_string());
    let mut conn = Connection::with_protocol(ConnectionConfig::default(), proto, Endianness::Big);
    conn.set_ecu_type(crate::ini::EcuType::AlphaGhost);

    conn.connect_with_channel(Box::new(link)).unwrap();
    assert_eq!(
        conn.signature(),
        Some("alphaGhost.gamma.2026.12.06.sh7055.2584195076")
    );
    assert!(conn.is_modern_protocol());
    assert_eq!(tx_probe.tx_log().len(), 1);
    assert_eq!(
        tx_probe.tx_log()[0],
        Packet::new(b"S".to_vec()).to_bytes_ordered(crate::protocol::EnvelopeOrder::BigEndian)
    );
}

#[test]
fn busy_port_error_message_names_conflicting_tools() {
    let err = map_serial_open_error(
        "/dev/ttyACM0",
        serialport::Error::new(
            serialport::ErrorKind::Io(io::ErrorKind::ResourceBusy),
            "Device or resource busy",
        ),
    );
    let msg = err.to_string();
    assert!(
        msg.contains("Adapter port is busy — close kline_bridge, rusEFI console, or flasher first"),
        "got: {msg}"
    );
}

// --- Supervisor outage/recovery/rate-cap simulation tests ---

struct SimEcuState {
    ecu_baud: Option<u32>,
    host_baud: u32,
    silent_probes_remaining: usize,
    locked: bool,
    seed: [u8; 8],
    salt: [u8; 4],
    expected_key: [u8; 8],
    ecu_crc: u32,
    rx_queue: VecDeque<u8>,
    tx_payloads: Vec<Vec<u8>>,
    keepalive_count: usize,
}

struct SupervisorSimBackend {
    state: Arc<Mutex<SimEcuState>>,
}

impl SupervisorSimBackend {
    fn new(
        ecu_baud: u32,
        host_baud: u32,
        locked: bool,
        password: &str,
        pepper: super::auth::Pepper,
        ecu_crc: u32,
    ) -> Self {
        let salt = [0x11, 0x22, 0x33, 0x44];
        let seed = [0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7, 0xA8];
        let expected_key = super::auth::derive_key(password, &salt, &pepper);
        Self {
            state: Arc::new(Mutex::new(SimEcuState {
                ecu_baud: Some(ecu_baud),
                host_baud,
                silent_probes_remaining: 0,
                locked,
                seed,
                salt,
                expected_key,
                ecu_crc,
                rx_queue: VecDeque::new(),
                tx_payloads: Vec::new(),
                keepalive_count: 0,
            })),
        }
    }
}

impl KlineBackend for SupervisorSimBackend {
    fn baud(&self) -> u32 {
        self.state.lock().unwrap().host_baud
    }

    fn set_baud(&mut self, baud: u32) -> Result<(), AlphaGhostError> {
        let mut st = self.state.lock().unwrap();
        st.host_baud = baud;
        st.rx_queue.clear();
        Ok(())
    }

    fn write_bytes(&mut self, data: &[u8]) -> Result<(), AlphaGhostError> {
        let mut st = self.state.lock().unwrap();
        if data.len() < 6 {
            return Ok(());
        }
        let len = u16::from_be_bytes([data[0], data[1]]) as usize;
        if 2 + len + 4 != data.len() {
            return Ok(());
        }
        let payload = data[2..2 + len].to_vec();
        st.tx_payloads.push(payload.clone());

        if st.silent_probes_remaining > 0 {
            st.silent_probes_remaining -= 1;
            return Ok(());
        }

        if st.ecu_baud != Some(st.host_baud) {
            return Ok(());
        }

        let reply = match payload.as_slice() {
            b"F" => {
                st.keepalive_count += 1;
                Some(frame_be(b"\x00001"))
            }
            b"~K\x01" => {
                let mut rep = vec![0x00, 0x01, u8::from(!st.locked)];
                rep.extend_from_slice(&st.seed);
                rep.extend_from_slice(&st.salt);
                Some(frame_be(&rep))
            }
            p if p.starts_with(b"~K\x02") && p.len() == 11 => {
                let want = super::auth::login_response(&st.expected_key, &st.seed, 0x01);
                if p[3..11] == want {
                    st.locked = false;
                    Some(frame_be(&[super::auth::RC_OK]))
                } else {
                    Some(frame_be(&[super::auth::RC_DENIED]))
                }
            }
            p if p.starts_with(b"~z\x03") && p.len() == 7 => {
                let new_baud = u32::from_be_bytes([p[3], p[4], p[5], p[6]]);
                st.ecu_baud = Some(new_baud);
                let mut rep = vec![0x00];
                rep.extend_from_slice(&new_baud.to_be_bytes());
                Some(frame_be(&rep))
            }
            p if p.starts_with(b"k") && p.len() == 7 => {
                if st.locked {
                    Some(frame_be(&[super::auth::RC_LOCKED]))
                } else {
                    let mut rep = vec![0x00];
                    rep.extend_from_slice(&st.ecu_crc.to_be_bytes());
                    Some(frame_be(&rep))
                }
            }
            _ => {
                if st.locked {
                    Some(frame_be(&[super::auth::RC_LOCKED]))
                } else {
                    Some(frame_be(&[0x00]))
                }
            }
        };

        if let Some(r) = reply {
            st.rx_queue.extend(r);
        }
        Ok(())
    }

    fn read_bytes(&mut self, timeout: Duration) -> Result<Vec<u8>, AlphaGhostError> {
        let mut st = self.state.lock().unwrap();
        if st.rx_queue.is_empty() {
            drop(st);
            std::thread::sleep(timeout.min(Duration::from_millis(2)));
            return Ok(Vec::new());
        }
        Ok(st.rx_queue.drain(..).collect())
    }

    fn bytes_available(&mut self) -> Result<usize, AlphaGhostError> {
        Ok(self.state.lock().unwrap().rx_queue.len())
    }

    fn clear_rx(&mut self) -> Result<(), AlphaGhostError> {
        self.state.lock().unwrap().rx_queue.clear();
        Ok(())
    }
}

#[test]
fn supervisor_recovers_rebooted_locked_ecu_restores_125000_and_replays_writes_in_order() {
    use super::auth::Pepper;
    use super::supervisor::{LinkState, LinkSupervisor, RecoveryOutcome};

    let pepper = Pepper::new([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
    let page = vec![0x5Au8; 288];
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&page);
    let local_crc = hasher.finalize();

    // ECU rebooted locked at default_baud (62_500) while host was at 125_000;
    // simulate 2 silent probe attempts before ECU wakes up.
    let be = SupervisorSimBackend::new(62_500, 125_000, true, "secret123", pepper, local_crc);
    let state = Arc::clone(&be.state);
    state.lock().unwrap().silent_probes_remaining = 2;

    let mut link = AlphaGhostLink::new(&SH7055, Box::new(be));
    let mut sup = LinkSupervisor::new(&SH7055);
    sup.set_timings(
        Duration::from_millis(900),
        Duration::from_millis(300),
        Duration::from_secs(10),
        Duration::from_secs(2),
        Duration::from_millis(10),
    );
    sup.set_credentials("secret123", pepper);
    sup.set_local_page_bytes(&page);

    // Trigger outage via RT_TIMEOUT (300 ms).
    let t0 = Instant::now();
    sup.note_realtime_sent(t0);
    assert!(!sup.check_outage(t0 + Duration::from_millis(200)));
    assert!(sup.check_outage(t0 + Duration::from_millis(300)));
    assert_eq!(sup.state(), LinkState::Reconnecting);

    // Queue user-initiated writes while Reconnecting.
    assert!(sup.hold_write_if_reconnecting(b"W\x00\x01".to_vec()).is_ok());
    assert!(sup.hold_write_if_reconnecting(b"W\x00\x02".to_vec()).is_ok());
    assert!(sup.hold_write_if_reconnecting(b"B".to_vec()).is_ok());
    assert_eq!(sup.pending_write_count(), 3);

    let outcome = sup.recover(&mut link).unwrap();
    assert_eq!(outcome, RecoveryOutcome::Connected { baud: 125_000 });
    assert_eq!(sup.state(), LinkState::Connected { baud: 125_000 });
    assert_eq!(link.baud(), 125_000);
    assert_eq!(sup.pending_write_count(), 0);

    // Verify auth unlocked, speed restored to 125000, CRC checked, and held writes replayed in FIFO order.
    let st = state.lock().unwrap();
    assert!(!st.locked);
    assert_eq!(st.ecu_baud, Some(125_000));
    let n = st.tx_payloads.len();
    assert_eq!(
        &st.tx_payloads[n - 3..],
        &[b"W\x00\x01".to_vec(), b"W\x00\x02".to_vec(), b"B".to_vec()]
    );
}

#[test]
fn supervisor_fires_tune_reverted_on_crc_mismatch_and_relogin_failed_on_wrong_pw() {
    use super::auth::Pepper;
    use super::supervisor::{LinkState, LinkSupervisor, RecoveryOutcome};

    let pepper = Pepper::new([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);

    // 1. CRC mismatch -> TuneReverted (triggered via 0x90 RC_LOCKED).
    let be_crc = SupervisorSimBackend::new(62_500, 62_500, true, "secret123", pepper, 0xDEAD_BEEF);
    let mut link_crc = AlphaGhostLink::new(&SH7055, Box::new(be_crc));
    let mut sup_crc = LinkSupervisor::new(&SH7055);
    sup_crc.set_timings(
        Duration::from_millis(900),
        Duration::from_millis(300),
        Duration::from_secs(10),
        Duration::from_secs(2),
        Duration::from_millis(10),
    );
    sup_crc.set_credentials("secret123", pepper);
    sup_crc.set_local_page_crc(288, 0x1234_5678);

    assert!(sup_crc.note_ecu_rx(Some(super::auth::RC_LOCKED), Instant::now()));
    assert_eq!(sup_crc.state(), LinkState::Reconnecting);
    let outcome = sup_crc.recover(&mut link_crc).unwrap();
    assert_eq!(
        outcome,
        RecoveryOutcome::TuneReverted {
            ecu_crc: 0xDEAD_BEEF,
            local_crc: 0x1234_5678
        }
    );
    assert_eq!(
        sup_crc.state(),
        LinkState::TuneReverted {
            ecu_crc: 0xDEAD_BEEF,
            local_crc: 0x1234_5678
        }
    );

    // 2. Wrong password -> ReloginFailed.
    let be_pw = SupervisorSimBackend::new(62_500, 62_500, true, "secret123", pepper, 0x1234_5678);
    let mut link_pw = AlphaGhostLink::new(&SH7055, Box::new(be_pw));
    let mut sup_pw = LinkSupervisor::new(&SH7055);
    sup_pw.set_timings(
        Duration::from_millis(900),
        Duration::from_millis(300),
        Duration::from_secs(10),
        Duration::from_secs(2),
        Duration::from_millis(10),
    );
    sup_pw.set_credentials("wrong_pw", pepper);

    let outcome_pw = sup_pw.recover(&mut link_pw).unwrap();
    assert_eq!(outcome_pw, RecoveryOutcome::ReloginFailed);
    assert_eq!(sup_pw.state(), LinkState::ReloginFailed);
}

#[test]
fn supervisor_enforces_h8_10hz_realtime_throttle_and_keepalive_policy() {
    use super::supervisor::LinkSupervisor;

    // H8 10 Hz throttling (100 ms minimum interval).
    let mut h8_sup = LinkSupervisor::new(&MITSU_H8539);
    assert_eq!(
        h8_sup.realtime_min_interval(),
        Some(Duration::from_millis(100))
    );
    let t0 = Instant::now();
    assert_eq!(h8_sup.realtime_wait_needed(t0), Duration::ZERO);
    h8_sup.note_realtime_sent(t0);
    assert_eq!(
        h8_sup.realtime_wait_needed(t0 + Duration::from_millis(40)),
        Duration::from_millis(60)
    );
    assert_eq!(
        h8_sup.realtime_wait_needed(t0 + Duration::from_millis(100)),
        Duration::ZERO
    );

    // Actual sleep check over 2 consecutive slots (>= 95 ms elapsed).
    let start = Instant::now();
    h8_sup.wait_for_realtime_slot();
    h8_sup.wait_for_realtime_slot();
    assert!(
        start.elapsed() >= Duration::from_millis(95),
        "expected >= 100ms spacing on H8, got {:?}",
        start.elapsed()
    );

    // Keepalive policy: only at non-default switchable baud after idle threshold.
    let sh_sup = LinkSupervisor::new(&SH7055);
    let base = Instant::now();
    assert!(!sh_sup.should_send_keepalive(62_500, base + Duration::from_secs(2)));
    assert!(!sh_sup.should_send_keepalive(125_000, base + Duration::from_millis(500)));
    assert!(sh_sup.should_send_keepalive(125_000, base + Duration::from_millis(950)));
}
