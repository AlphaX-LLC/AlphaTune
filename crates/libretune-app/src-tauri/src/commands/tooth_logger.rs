//! Tooth logging driven by the INI, and for as long as the user wants.
//!
//! The previous implementation invented its own protocol. For the tooth logger
//! it sent `H` and read the reply as data — but `H` is the INI's *startCommand*,
//! so the reply is empty and the log never begins. For the composite logger it
//! sent `O`, which is not a read command at all: it is the START command of a
//! different logger, `compositeLogger2`. It then decoded whatever came back
//! against a "2-byte count, then 2-byte tooth number, then time in 0.5 µs"
//! layout that appears nowhere in any INI.
//!
//! What the INI actually declares:
//!
//! ```text
//! loggerDef = tooth, "Tooth Logger", tooth
//!    startCommand    = "H"
//!    stopCommand     = "h"
//!    dataReadCommand = "T\$tsCanId\x01\xFC\x00\x01\xFC"
//!    continuousRead  = true
//!    dataReadyCondition = { toothLog1Ready == 1 }
//!    recordDef   = 0, 0, 4
//!    recordField = toothTime, "ToothTime", 0, 32, 1.0, "uS"
//! ```
//!
//! `continuousRead` is the reason TunerStudio logs for minutes and this logged
//! for half a second: 127 is the size of the ECU's buffer, not the length of a
//! log. The firmware refills it and raises `toothLog1Ready` again, so a caller
//! that reads once mistakes one bufferful for the hardware's limit.
//!
//! # This perturbs a running engine
//!
//! Tested on a Speeduino 202501 / ATmega2560: starting the tooth logger makes a
//! running engine misfire. The cost is in the firmware, not the host - `H` puts
//! it into logging mode and it then writes a record inside the trigger ISR on
//! every tooth, which delays the ignition and injection scheduling that shares
//! that path. Pacing the host reads was tried and does not help, because the
//! work happens whether anything reads or not.
//!
//! So this is a stationary diagnostic. It is genuinely useful for checking
//! trigger patterns, decoder setup and missing-tooth alignment while cranking
//! or at a steady idle, and it should not be used to chase a fault that only
//! appears under load - it will add a misfire to whatever is being hunted.
//! `start_tooth_capture` refuses above a conservative rpm for that reason.

use crate::AppState;
use libretune_core::ini::diagnostic_logger::DiagnosticLogger;
use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::Emitter;

/// Above this the logger is refused ON A LEGACY CONNECTION ONLY.
///
/// The misfire this guarded against was never the per-tooth ISR work - a bench
/// sweep held sync to 6,061 rpm with zero losses. It was the legacy transmit:
/// an unframed `T` reaches `sendToothLog_legacy`, which the firmware itself
/// marks `/* Blocking */` and which stalls the main loop for a measured 45 ms
/// per read - and ignition is scheduled from that loop. The CRC protocol's
/// framed path yields to the main loop every four bytes
/// (`SERIAL_TRANSMIT_TOOTH_INPROGRESS`), so it has no such stall and gets no
/// RPM limit, same as the reference tuning software.
const MAX_SAFE_RPM_LEGACY: f64 = 1500.0;

/// Set while a capture is running; cleared to ask it to stop.
static RUNNING: AtomicBool = AtomicBool::new(false);

/// One decoded record, with its fields under the names the INI gives them.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoggerRecord {
    /// Sequence number across the whole capture, not just this buffer.
    pub index: u64,
    /// Field name from the INI (`toothTime`, `refTime`, `priLevel`, …) to value,
    /// already scaled.
    pub fields: std::collections::HashMap<String, f64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureStatus {
    pub logger: String,
    pub records: u64,
    pub reads: u64,
    pub empty_reads: u64,
    pub running: bool,
    pub note: Option<String>,
}

/// Pick a logger by name, or the first tooth-type one.
fn choose<'a>(loggers: &'a [DiagnosticLogger], want: Option<&str>) -> Option<&'a DiagnosticLogger> {
    match want {
        Some(n) => loggers.iter().find(|l| l.name == n),
        None => loggers
            .iter()
            .find(|l| l.kind == "tooth")
            .or_else(|| loggers.first()),
    }
}

/// Send a logger control command (`startCommand` / `stopCommand`).
///
/// Modern `msEnvelope_1.0` / alphaGhost ECUs reply with a 7-byte framed `0x00`
/// ACK packet to `~LH`/`~LJ`/`~Lh`/`~Lj`; sending with `send_raw_bytes` leaves
/// that ACK in the RX buffer and desynchronizes `~T` and subsequent `O` polls.
fn send_logger_control(
    conn: &mut libretune_core::protocol::Connection,
    cmd: &[u8],
    modern: bool,
    timeout: std::time::Duration,
) -> Result<(), String> {
    if cmd.is_empty() {
        return Ok(());
    }
    if modern {
        let reply = conn
            .send_raw_bytes_with_response(cmd, timeout)
            .map_err(|e| e.to_string())?;
        if let Some(&first) = reply.first() {
            let code = libretune_core::protocol::ResponseCode::from_byte(first);
            if code.is_error() {
                return Err(format!("ECU status 0x{first:02x} ({})", code.message()));
            }
        }
        Ok(())
    } else {
        conn.send_raw_bytes(cmd).map_err(|e| e.to_string())
    }
}

/// Start a capture and keep reading until `stop_tooth_capture` is called.
///
/// Records are emitted in batches on the `tooth-log-records` event as they
/// arrive, so a long capture does not have to be held in memory here or waited
/// on by the caller.
#[tauri::command]
pub async fn start_tooth_capture(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    logger_name: Option<String>,
    max_seconds: Option<u64>,
) -> Result<CaptureStatus, String> {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Err("A capture is already running".into());
    }
    let result = run_capture(&app, &state, logger_name, max_seconds).await;
    RUNNING.store(false, Ordering::SeqCst);
    result
}

/// Ask a running capture to finish. It stops after the read in flight.
#[tauri::command]
pub fn stop_tooth_capture() -> bool {
    RUNNING.swap(false, Ordering::SeqCst)
}

async fn run_capture(
    app: &tauri::AppHandle,
    state: &tauri::State<'_, AppState>,
    logger_name: Option<String>,
    max_seconds: Option<u64>,
) -> Result<CaptureStatus, String> {
    let (logger, start_cmd, read_cmd, stop_cmd) = {
        let def_guard = state.definition.lock().await;
        let def = def_guard.as_ref().ok_or("Definition not loaded")?;
        let logger = choose(&def.diagnostic_loggers, logger_name.as_deref())
            .ok_or("This INI declares no diagnostic loggers")?
            .clone();
        if logger.data_read_command.is_empty() {
            return Err(format!(
                "'{}' declares no dataReadCommand; there is nothing to read with",
                logger.name
            ));
        }
        let vals = std::collections::HashMap::new();
        let start =
            crate::commands::tune_io::parse_command_string(def, &logger.start_command, &vals)?;
        let read =
            crate::commands::tune_io::parse_command_string(def, &logger.data_read_command, &vals)?;
        let stop =
            crate::commands::tune_io::parse_command_string(def, &logger.stop_command, &vals)?;
        (logger, start, read, stop)
    };

    // Refuse on a spinning engine. Logging is done inside the trigger ISR, so
    // it delays spark and injection scheduling - measured as misfiring on a
    // running car. Cranking and idle are fine and are where this is useful.
    {
        let rt = crate::commands::realtime_get::get_realtime_data(state.clone())
            .await
            .unwrap_or_default();
        let rpm = rt.get("rpm").copied().unwrap_or(0.0);
        let modern = {
            let conn_guard = state.connection.lock().await;
            conn_guard.as_ref().is_some_and(|c| c.is_modern_protocol())
        };
        if !modern && rpm > MAX_SAFE_RPM_LEGACY {
            return Err(format!(
                "Refusing to start the tooth logger at {rpm:.0} rpm on the legacy                  protocol: its blocking transmit stalls the ECU main loop ~45 ms                  per read, and ignition is scheduled from that loop - a measured                  misfire mechanism. Reconnect with the CRC protocol to log at any                  RPM, or stay below {MAX_SAFE_RPM_LEGACY:.0} rpm on legacy."
            ));
        }
    }

    let mut conn_guard = state.connection.lock().await;
    let conn = conn_guard.as_mut().ok_or("Not connected to ECU")?;

    tracing::info!(
        logger = %logger.name,
        continuous = logger.continuous_read,
        record_len = logger.record_len,
        "tooth capture starting"
    );
    let modern = conn.is_modern_protocol();
    let ack_timeout = std::time::Duration::from_millis(500);
    send_logger_control(conn, &start_cmd, modern, ack_timeout)
        .map_err(|e| format!("Failed to start '{}': {e}", logger.name))?;

    let timeout = std::time::Duration::from_millis(logger.data_read_timeout_ms.max(500));
    // PACE THE READS. Without this the loop re-reads as fast as the serial
    // round-trip allows, which on a 16 MHz ATmega2560 starves the main loop
    // that schedules ignition and injection - observed as misfiring on a
    // running engine, which is not an acceptable cost for a diagnostic.
    //
    // The buffer holds `record_len`-sized records and fills at the tooth rate;
    // at idle that is about two seconds. Reading several times a second gains
    // nothing and costs the ECU real time, so wait between reads and let the
    // buffer do its job.
    let min_interval = std::time::Duration::from_millis(250);
    let mut last_read = std::time::Instant::now() - min_interval;
    let deadline =
        max_seconds.map(|s| std::time::Instant::now() + std::time::Duration::from_secs(s));
    let (mut records, mut reads, mut empty) = (0u64, 0u64, 0u64);
    let mut batch: Vec<LoggerRecord> = Vec::new();
    let mut note = None;
    let mut last_payload: Option<Vec<u8>> = None;

    loop {
        if !RUNNING.load(Ordering::SeqCst) {
            break;
        }
        if deadline.is_some_and(|d| std::time::Instant::now() >= d) {
            note = Some(format!(
                "stopped at the {}s limit",
                max_seconds.unwrap_or(0)
            ));
            break;
        }

        let since = last_read.elapsed();
        if since < min_interval {
            std::thread::sleep(min_interval - since);
        }
        last_read = std::time::Instant::now();

        let payload = match conn.send_raw_bytes_with_response(&read_cmd, timeout) {
            Ok(p) => p,
            Err(e) => {
                note = Some(format!("read failed after {reads} reads: {e}"));
                break;
            }
        };
        if modern
            && !payload.is_empty()
            && payload.len() < logger.header_len + logger.record_len + logger.footer_len
        {
            let code = libretune_core::protocol::ResponseCode::from_byte(payload[0]);
            if code.is_error() {
                note = Some(format!(
                    "ECU returned error status 0x{:02x} ({}) on '{}'",
                    payload[0],
                    code.message(),
                    logger.name
                ));
                break;
            }
        }
        reads += 1;

        let n = logger.record_count(payload.len());
        if n == 0 {
            empty += 1;
            // The ECU refills between reads; an empty buffer means "not ready
            // yet", not "finished". Give it a moment rather than spinning.
            if empty > 200 {
                note = Some("no data after 200 empty reads - is the engine running?".into());
                break;
            }
            continue;
        }
        // The ECU serves whatever its buffer holds; if we poll again before it
        // refills (or after it stops filling), the same bytes come back and
        // decoding them again duplicates every record. Same-bytes is "not
        // ready", exactly like an empty read.
        if last_payload.as_deref() == Some(payload.as_slice()) {
            empty += 1;
            if empty > 200 {
                note = Some("buffer stopped refilling - same data on every read".into());
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            continue;
        }
        last_payload = Some(payload.clone());
        empty = 0;

        let mut real = 0usize;
        for i in 0..n {
            let off = logger.header_len + i * logger.record_len;
            let rec = &payload[off..off + logger.record_len];
            // A zero-filled record is the firmware saying "nothing logged",
            // not a tooth that took no time. Keeping them reports thousands of
            // captured teeth from a stationary engine.
            if logger.is_empty_record(rec) {
                continue;
            }
            batch.push(LoggerRecord {
                index: records,
                fields: logger.decode(rec).into_iter().collect(),
            });
            records += 1;
            real += 1;
        }
        if real == 0 {
            // A full buffer of zeros counts as not-ready, same as a short read.
            empty += 1;
            if empty > 200 {
                note = Some(
                    "buffer keeps coming back empty - the crank must be turning                      for the logger to record anything"
                        .into(),
                );
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            continue;
        }
        if batch.len() >= 256 {
            let _ = app.emit("tooth-log-records", &batch);
            batch.clear();
        }

        // A logger that does not refill has given everything it has.
        if !logger.continuous_read {
            note = Some("logger does not declare continuousRead; one buffer only".into());
            break;
        }
    }

    if !batch.is_empty() {
        let _ = app.emit("tooth-log-records", &batch);
    }
    if !stop_cmd.is_empty() {
        let _ = send_logger_control(conn, &stop_cmd, modern, ack_timeout);
    }
    tracing::info!(records, reads, "tooth capture finished");

    Ok(CaptureStatus {
        logger: logger.name,
        records,
        reads,
        empty_reads: empty,
        running: false,
        note,
    })
}

/// What this INI offers, so a UI can present the choice rather than guess.
#[tauri::command]
pub async fn list_diagnostic_loggers(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<DiagnosticLogger>, String> {
    let def_guard = state.definition.lock().await;
    let def = def_guard.as_ref().ok_or("Definition not loaded")?;
    Ok(def.diagnostic_loggers.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use libretune_core::ini::{Endianness, ProtocolSettings};
    use libretune_core::protocol::{
        CommunicationChannel, Connection, ConnectionConfig, Packet,
    };
    use std::collections::VecDeque;
    use std::io::{self, Read, Write};
    use std::sync::{Arc, Mutex};

    struct ScriptedChannel {
        rx: Arc<Mutex<VecDeque<u8>>>,
        tx_frames: Arc<Mutex<Vec<Vec<u8>>>>,
    }

    impl ScriptedChannel {
        fn new(responses: Vec<Vec<u8>>) -> (Self, Arc<Mutex<VecDeque<u8>>>, Arc<Mutex<Vec<Vec<u8>>>>) {
            let mut buf = VecDeque::new();
            for frame in responses {
                buf.extend(frame);
            }
            let rx = Arc::new(Mutex::new(buf));
            let tx_frames = Arc::new(Mutex::new(Vec::new()));
            (
                Self {
                    rx: Arc::clone(&rx),
                    tx_frames: Arc::clone(&tx_frames),
                },
                rx,
                tx_frames,
            )
        }
    }

    impl Read for ScriptedChannel {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            let mut rx = self.rx.lock().unwrap();
            if rx.is_empty() {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "empty"));
            }
            let n = out.len().min(rx.len());
            for byte in out.iter_mut().take(n) {
                *byte = rx.pop_front().unwrap();
            }
            Ok(n)
        }
    }

    impl Write for ScriptedChannel {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.tx_frames.lock().unwrap().push(buf.to_vec());
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl CommunicationChannel for ScriptedChannel {
        fn set_timeout(&mut self, _timeout: std::time::Duration) -> io::Result<()> {
            Ok(())
        }

        fn clear_input_buffer(&mut self) -> io::Result<()> {
            Ok(())
        }

        fn clear_output_buffer(&mut self) -> io::Result<()> {
            Ok(())
        }

        fn try_clone(&self) -> io::Result<Box<dyn CommunicationChannel>> {
            Ok(Box::new(Self {
                rx: Arc::clone(&self.rx),
                tx_frames: Arc::clone(&self.tx_frames),
            }))
        }

        fn bytes_to_read(&mut self) -> io::Result<u32> {
            Ok(self.rx.lock().unwrap().len() as u32)
        }
    }

    fn modern_conn_with_replies(replies: Vec<Vec<u8>>) -> (Connection, Arc<Mutex<VecDeque<u8>>>) {
        let mut proto = ProtocolSettings::default();
        proto.message_envelope_format = Some("msEnvelope_1.0".to_string());
        proto.query_command = "S".to_string();
        let mut conn = Connection::with_protocol(ConnectionConfig::default(), proto, Endianness::Big);
        // Handshake sends `S`, then we run logger commands.
        let mut all_replies = vec![Packet::new(b"\x00alphaGhost.gamma.2026.12.06.sh7055.1".to_vec()).to_bytes()];
        all_replies.extend(replies);
        let (chan, rx, _) = ScriptedChannel::new(all_replies);
        conn.connect_with_channel(Box::new(chan)).unwrap();
        (conn, rx)
    }

    #[test]
    fn logger_control_drains_modern_ack_before_subsequent_poll() {
        let ack_start = Packet::new(vec![0x00]).to_bytes();
        let tooth_reply = Packet::new(vec![0x00, 0x00, 0x00, 0x04, 0x94]).to_bytes();
        let ack_stop = Packet::new(vec![0x00]).to_bytes();
        let och_reply = Packet::new(vec![0x00, 0xAA, 0xBB]).to_bytes();

        assert_eq!(ack_start.len(), 7);
        assert_eq!(ack_stop.len(), 7);

        let (mut conn, rx) = modern_conn_with_replies(vec![ack_start, tooth_reply, ack_stop, och_reply]);
        assert!(conn.is_modern_protocol());

        send_logger_control(&mut conn, b"~LH", true, std::time::Duration::from_millis(500)).unwrap();
        let tooth = conn
            .send_raw_bytes_with_response(b"~T", std::time::Duration::from_millis(500))
            .unwrap();
        assert_eq!(tooth, vec![0x00, 0x00, 0x04, 0x94]);

        send_logger_control(&mut conn, b"~Lh", true, std::time::Duration::from_millis(500)).unwrap();
        let och = conn
            .send_raw_bytes_with_response(b"O", std::time::Duration::from_millis(500))
            .unwrap();
        assert_eq!(och, vec![0xAA, 0xBB]);
        assert!(rx.lock().unwrap().is_empty());
    }

    #[test]
    fn logger_control_surfaces_nonzero_status_error() {
        let err_reply = Packet::new(vec![0x90]).to_bytes();
        let (mut conn, _) = modern_conn_with_replies(vec![err_reply]);
        let err = send_logger_control(&mut conn, b"~LH", true, std::time::Duration::from_millis(500))
            .expect_err("non-zero status must fail");
        assert!(err.contains("0x90"));
    }
}
