//! Desk E2E integration test against alphaGhost `native_sim` binaries.
//!
//! Gated on `ALPHAGHOST_NATIVE_SIM_BIN` so CI runs without the simulator binary
//! skip cleanly. When set, spawns the simulator on a free loopback TCP port,
//! connects via `Connection` over `TcpChannel`, and exercises:
//! - `S` signature -> `EcuType::AlphaGhost`
//! - `R` full page read
//! - `k` CRC32 match
//! - `O` realtime OCH read & INI evaluation
//! - `C` scalar/table byte write + readback
//! - `B` burn
//! - `k` CRC32 re-verify
//! - `~LH` / `~T` / `~Lh` diagnostic logger read + ACK drain + post-stop `O` read
//!
//! If `ALPHAGHOST_RECORD_TRACE` is set, writes decoded JSON-lines frame traces
//! to that path.

use std::fs;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use libretune_core::ini::{DataType, EcuDefinition, EcuType, Shape};
use libretune_core::protocol::commands::{BurnParams, WriteMemoryParams};
use libretune_core::protocol::stream::TcpChannel;
use libretune_core::protocol::{CommunicationChannel, Connection, ConnectionConfig, Packet};
use libretune_core::realtime::Evaluator;

struct SimProcess {
    child: Child,
}

impl Drop for SimProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn free_loopback_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().unwrap().port()
}

fn resolve_ini_path(bin_path: &str) -> PathBuf {
    if let Ok(explicit) = std::env::var("ALPHAGHOST_NATIVE_SIM_INI") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let name = Path::new(bin_path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    let full = bin_path.to_lowercase();
    let rel = if name.contains("h8539") || full.contains("h8539") {
        "speeduino_mitsu_h8539.ini"
    } else if name.contains("sh7052") || full.contains("sh7052") {
        "speeduino_sh7052_eclipse.ini"
    } else if name.contains("simk41") || full.contains("simk41") {
        "speeduino_c167_simk41.ini"
    } else {
        "speeduino_sh7055.ini"
    };
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/alphaghost/inis")
        .join(rel)
}

#[derive(Default)]
struct TraceBuffer {
    lines: Vec<String>,
    tx_partial: Vec<u8>,
    rx_partial: Vec<u8>,
}

impl TraceBuffer {
    fn push_step(&mut self, name: &str) {
        self.lines.push(format!(
            "{{\"type\":\"step\",\"name\":\"{}\"}}",
            escape_json(name)
        ));
    }

    fn record_bytes(&mut self, dir: &str, bytes: &[u8]) {
        let partial = if dir == "tx" {
            &mut self.tx_partial
        } else {
            &mut self.rx_partial
        };
        partial.extend_from_slice(bytes);

        loop {
            if partial.len() < 2 {
                break;
            }
            let payload_len = u16::from_be_bytes([partial[0], partial[1]]) as usize;
            if payload_len == 0 || payload_len > 8192 {
                partial.remove(0);
                continue;
            }
            let total_len = 2 + payload_len + 4;
            if partial.len() < total_len {
                break;
            }
            let frame: Vec<u8> = partial.drain(..total_len).collect();
            let crc_ok = Packet::from_bytes(&frame).is_ok();
            let first_byte = frame[2];
            let summary = if dir == "tx" {
                if first_byte.is_ascii_graphic() {
                    format!("cmd '{}'", first_byte as char)
                } else {
                    format!("cmd 0x{first_byte:02x}")
                }
            } else {
                format!("rc 0x{first_byte:02x}")
            };
            let hex_str = to_hex(&frame);
            self.lines.push(format!(
                "{{\"type\":\"frame\",\"dir\":\"{dir}\",\"payload_len\":{payload_len},\"crc_ok\":{crc_ok},\"summary\":\"{summary}\",\"hex\":\"{hex_str}\"}}"
            ));
        }
    }
}

fn escape_json(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

struct TracingTcpChannel {
    inner: TcpChannel,
    trace: Arc<Mutex<TraceBuffer>>,
}

impl Read for TracingTcpChannel {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n > 0 {
            self.trace.lock().unwrap().record_bytes("rx", &buf[..n]);
        }
        Ok(n)
    }
}

impl Write for TracingTcpChannel {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        if n > 0 {
            self.trace.lock().unwrap().record_bytes("tx", &buf[..n]);
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl CommunicationChannel for TracingTcpChannel {
    fn set_timeout(&mut self, timeout: Duration) -> io::Result<()> {
        self.inner.set_timeout(timeout)
    }

    fn clear_input_buffer(&mut self) -> io::Result<()> {
        self.inner.clear_input_buffer()
    }

    fn clear_output_buffer(&mut self) -> io::Result<()> {
        self.inner.clear_output_buffer()
    }

    fn try_clone(&self) -> io::Result<Box<dyn CommunicationChannel>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "try_clone not supported on TracingTcpChannel",
        ))
    }

    fn bytes_to_read(&mut self) -> io::Result<u32> {
        self.inner.bytes_to_read()
    }
}

#[test]
fn native_sim_full_protocol_roundtrip() {
    let bin_path = match std::env::var("ALPHAGHOST_NATIVE_SIM_BIN") {
        Ok(v) if !v.trim().is_empty() => v,
        _ => {
            eprintln!("SKIP: ALPHAGHOST_NATIVE_SIM_BIN is not set");
            return;
        }
    };

    let ini_path = resolve_ini_path(&bin_path);
    assert!(
        ini_path.exists(),
        "INI path does not exist: {}",
        ini_path.display()
    );
    let def = EcuDefinition::from_file(&ini_path).expect("parse alphaGhost INI");
    assert_eq!(def.ecu_type, EcuType::AlphaGhost);
    assert!(
        def.alphaghost_auth_pepper.is_some(),
        "expected alphaghost_auth_pepper in {}",
        ini_path.display()
    );

    let port = free_loopback_port();
    let ctrl_port = free_loopback_port();
    let child = Command::new(&bin_path)
        .arg("--port")
        .arg(port.to_string())
        .arg("--control-port")
        .arg(ctrl_port.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap_or_else(|e| panic!("failed to spawn {bin_path}: {e}"));
    let _sim_guard = SimProcess { child };

    let addr = format!("127.0.0.1:{port}");
    let deadline = Instant::now() + Duration::from_secs(5);
    let stream = loop {
        match TcpStream::connect_timeout(&addr.parse().unwrap(), Duration::from_millis(200)) {
            Ok(s) => break s,
            Err(e) => {
                if Instant::now() >= deadline {
                    panic!("timed out connecting to native_sim at {addr}: {e}");
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    };
    let _ = stream.set_nodelay(true);

    let trace = Arc::new(Mutex::new(TraceBuffer::default()));
    {
        let mut t = trace.lock().unwrap();
        t.lines.push(format!(
            "{{\"type\":\"meta\",\"sim_bin\":\"{}\",\"ini\":\"{}\",\"signature\":\"{}\"}}",
            escape_json(
                Path::new(&bin_path)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&bin_path)
            ),
            escape_json(
                ini_path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
            ),
            escape_json(&def.signature)
        ));
        t.push_step("handshake_signature");
    }

    let mut cfg = ConnectionConfig::default();
    cfg.timeout_ms = 2000;
    let mut conn = Connection::with_protocol(cfg, def.protocol.clone(), def.endianness);
    let channel = TracingTcpChannel {
        inner: TcpChannel::new(stream),
        trace: Arc::clone(&trace),
    };
    conn.connect_with_channel(Box::new(channel))
        .expect("connect_with_channel handshake should succeed");

    let sig = conn.signature().expect("ECU signature").to_string();
    assert!(
        sig.starts_with("alphaGhost."),
        "expected alphaGhost signature, got '{sig}'"
    );
    let detected = EcuType::detect(&sig, None);
    assert_eq!(detected, EcuType::AlphaGhost);
    conn.set_ecu_type(detected);

    // 1. Full page 0 read (`R`)
    trace.lock().unwrap().push_step("read_page_0");
    let page0 = conn.read_page(0).expect("read_page(0) should succeed");
    assert_eq!(page0.len(), def.page_sizes[0] as usize);

    // 2. CRC32 verify (`k`)
    trace.lock().unwrap().push_step("verify_page_0_crc_initial");
    conn.verify_page_crc(0, &page0)
        .expect("initial page 0 CRC should match");

    // 3. Realtime OCH read (`O`) + INI evaluation
    trace.lock().unwrap().push_step("realtime_och_read");
    let rt = conn
        .get_realtime_data()
        .expect("get_realtime_data should succeed");
    assert!(!rt.is_empty());
    let evaluated = Evaluator::new(&def).process(&rt, &def);
    assert!(
        evaluated.contains_key("rpm") || evaluated.contains_key("RPMValue"),
        "evaluated realtime channels should include rpm/RPMValue"
    );

    // 4. Scalar/table edit (`C`) + readback
    let target_offset = def
        .constants
        .values()
        .find(|c| {
            c.page == 0
                && matches!(c.shape, Shape::Scalar)
                && matches!(c.data_type, DataType::U08)
                && (c.offset as usize) < page0.len()
        })
        .map(|c| c.offset)
        .unwrap_or(0);
    let old_val = page0[target_offset as usize];
    let new_val = if old_val < 200 {
        old_val + 1
    } else {
        old_val - 1
    };

    trace.lock().unwrap().push_step("write_memory_edit");
    conn.write_memory(WriteMemoryParams {
        can_id: 0,
        page: 0,
        offset: target_offset,
        data: vec![new_val],
    })
    .expect("write_memory should succeed");

    let edited_page0 = conn.read_page(0).expect("read_page(0) after edit");
    assert_eq!(edited_page0[target_offset as usize], new_val);

    // 5. Burn (`B`) + CRC re-verify (`k`)
    trace.lock().unwrap().push_step("burn_page_0");
    conn.burn(BurnParams { can_id: 0, page: 0 })
        .expect("burn should succeed");

    trace.lock().unwrap().push_step("verify_page_0_crc_after_burn");
    conn.verify_page_crc(0, &edited_page0)
        .expect("post-burn page 0 CRC should match");

    // 6. Diagnostic tooth logger (`~LH` / `~T` / `~Lh`) + post-stop `O` poll
    let tooth_logger = def
        .diagnostic_loggers
        .iter()
        .find(|l| l.kind == "tooth")
        .expect("INI should define tooth logger");
    assert_eq!(tooth_logger.start_command, "~LH");
    assert_eq!(tooth_logger.data_read_command, "~T");
    assert_eq!(tooth_logger.stop_command, "~Lh");

    trace.lock().unwrap().push_step("tooth_logger_start_read_stop");
    let start_ack = conn
        .send_raw_bytes_with_response(b"~LH", Duration::from_secs(1))
        .expect("~LH start should return ACK");
    assert!(
        start_ack.is_empty(),
        "expected 0x00 ACK stripped to empty, got {start_ack:?}"
    );

    let tooth_payload = conn
        .send_raw_bytes_with_response(b"~T", Duration::from_secs(2))
        .expect("~T tooth read should succeed");
    assert!(
        tooth_payload.len() >= tooth_logger.header_len + tooth_logger.record_len,
        "expected at least one tooth record, got {} bytes",
        tooth_payload.len()
    );
    assert_eq!(
        (tooth_payload.len() - tooth_logger.header_len - tooth_logger.footer_len)
            % tooth_logger.record_len,
        0
    );

    let stop_ack = conn
        .send_raw_bytes_with_response(b"~Lh", Duration::from_secs(1))
        .expect("~Lh stop should return ACK");
    assert!(
        stop_ack.is_empty(),
        "expected 0x00 ACK stripped to empty, got {stop_ack:?}"
    );

    trace.lock().unwrap().push_step("post_logger_realtime_och");
    let rt_after = conn
        .get_realtime_data()
        .expect("realtime OCH poll after ~Lh must remain synchronized");
    assert_eq!(rt_after.len(), rt.len());

    conn.disconnect();

    if let Ok(trace_out) = std::env::var("ALPHAGHOST_RECORD_TRACE") {
        let trimmed = trace_out.trim();
        if !trimmed.is_empty() {
            let out_path = PathBuf::from(trimmed);
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent).expect("create trace output dir");
            }
            let content = trace.lock().unwrap().lines.join("\n") + "\n";
            fs::write(&out_path, content).expect("write trace file");
        }
    }
}
