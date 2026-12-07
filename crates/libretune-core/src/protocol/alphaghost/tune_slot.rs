//! Tune-slot preparation (`cmdSaveTune` + `~Y` 0x01 / 0x02) ported from
//! `alphaGhost/tools/ecu_plugins/adapter_openport/transport.py:266-360`.

use std::time::{Duration, Instant};

use thiserror::Error;

use crate::protocol::CommunicationChannel;

use super::link::exchange_framed;
use super::profiles::{TargetProfile, TuneSaveVia};
use super::AlphaGhostError;

/// Speeduino/alphaGhost `cmdSaveTune` payload (`Tools -> Save Tune to ECU Storage`).
pub const CMD_SAVE_TUNE: &[u8] = b"E\x0e\x00";

const QUERY_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_POLL_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(500);
const MAX_CONSISTENCY_ATTEMPTS: usize = 4;

/// Decoded `~Y 0x01` slot descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TuneSlotInfo {
    pub state: u8,
    pub slot: u8,
    pub address: u32,
    pub length: u16,
    pub sequence: u32,
    pub crc: u32,
}

/// Consistent tune slot image read from the ECU's RAM staging area.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TuneSlotData {
    pub info: TuneSlotInfo,
    pub data: Vec<u8>,
}

/// Outcome of preparing a tune slot from the ECU.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveTunePrepared {
    Ready(TuneSlotData),
    FirmwareSelfSaved,
    NothingToSave,
}

/// Errors produced while preparing a tune slot from the ECU.
#[derive(Error, Debug, Clone, PartialEq, Eq)]
pub enum TuneSlotError {
    #[error("Refused tune save: engine is running ({0} RPM)")]
    EngineRunning(u16),

    #[error("ECU is still busy preparing tune save after timeout")]
    BusyTimeout,

    #[error("Could not read a consistent tune slot after {MAX_CONSISTENCY_ATTEMPTS} attempts")]
    InconsistentSlot,

    #[error("Target `{0}` does not support host-driven tune save")]
    UnsupportedTarget(String),

    #[error("Tune slot protocol error: {0}")]
    Protocol(String),

    #[error("Tune slot I/O error: {0}")]
    Io(String),
}

impl From<AlphaGhostError> for TuneSlotError {
    fn from(err: AlphaGhostError) -> Self {
        TuneSlotError::Io(err.to_string())
    }
}

/// Parse the 16-byte `~Y 0x01` reply body (after the `0x00` return code).
pub fn parse_slot_info(data: &[u8]) -> Result<TuneSlotInfo, TuneSlotError> {
    if data.len() < 16 {
        return Err(TuneSlotError::Protocol(format!(
            "~Y 0x01 reply too short: {} bytes (expected 16)",
            data.len()
        )));
    }
    Ok(TuneSlotInfo {
        state: data[0],
        slot: data[1],
        address: u32::from_be_bytes([data[2], data[3], data[4], data[5]]),
        length: u16::from_be_bytes([data[6], data[7]]),
        sequence: u32::from_be_bytes([data[8], data[9], data[10], data[11]]),
        crc: u32::from_be_bytes([data[12], data[13], data[14], data[15]]),
    })
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut h = crc32fast::Hasher::new();
    h.update(bytes);
    h.finalize()
}

/// Validate the read tune-slot payload against `info` and target layout
/// (SH two-half header vs H8 `SPTN` header).
pub fn verify_tune_slot_consistency(is_h8: bool, info: &TuneSlotInfo, slot_data: &[u8]) -> bool {
    let length = info.length as usize;
    if slot_data.len() != length {
        return false;
    }
    if is_h8 {
        if slot_data.len() != 4096 || &slot_data[0..4] != b"SPTN" {
            return false;
        }
        let ver = u16::from_be_bytes([slot_data[4], slot_data[5]]);
        let plen = u16::from_be_bytes([slot_data[6], slot_data[7]]) as usize;
        if ver != 1 || plen == 0 || plen > length.saturating_sub(12) {
            return false;
        }
        let stored_crc = u32::from_be_bytes([
            slot_data[8 + plen],
            slot_data[9 + plen],
            slot_data[10 + plen],
            slot_data[11 + plen],
        ]);
        crc32(&slot_data[8..8 + plen]) == info.crc && stored_crc == info.crc
    } else {
        if length < 32 || !length.is_multiple_of(2) {
            return false;
        }
        let half = length / 2;
        if crc32(&slot_data[..half]) != info.crc {
            return false;
        }
        let header = &slot_data[half..half + 16];
        let header_crc = u32::from_be_bytes([header[8], header[9], header[10], header[11]]);
        header_crc == info.crc
    }
}

fn query_slot_info<C: CommunicationChannel + ?Sized>(
    channel: &mut C,
) -> Result<Result<TuneSlotInfo, u8>, TuneSlotError> {
    let (rc, data) = exchange_framed(channel, b"~Y\x01", QUERY_TIMEOUT)?;
    if rc != 0x00 {
        return Ok(Err(rc));
    }
    Ok(Ok(parse_slot_info(&data)?))
}

/// Prepare a tune slot from the ECU using `cmdSaveTune` (when `request_save` is true)
/// and `~Y 0x01` / `~Y 0x02`.
pub fn prepare_tune_slot<C: CommunicationChannel + ?Sized>(
    channel: &mut C,
    profile: &TargetProfile,
    request_save: bool,
) -> Result<SaveTunePrepared, TuneSlotError> {
    prepare_tune_slot_with_timing(
        channel,
        profile,
        request_save,
        DEFAULT_POLL_TIMEOUT,
        DEFAULT_POLL_INTERVAL,
    )
}

pub(crate) fn prepare_tune_slot_with_timing<C: CommunicationChannel + ?Sized>(
    channel: &mut C,
    profile: &TargetProfile,
    request_save: bool,
    poll_timeout: Duration,
    poll_interval: Duration,
) -> Result<SaveTunePrepared, TuneSlotError> {
    if matches!(profile.tune_save_via, TuneSaveVia::None) {
        return Err(TuneSlotError::UnsupportedTarget(profile.key.to_string()));
    }

    channel
        .clear_input_buffer()
        .map_err(|e| TuneSlotError::Io(e.to_string()))?;

    if request_save {
        let (rc, _) = exchange_framed(channel, CMD_SAVE_TUNE, QUERY_TIMEOUT)?;
        if rc != 0x00 {
            return Err(TuneSlotError::Protocol(format!(
                "cmdSaveTune returned error 0x{rc:02x}"
            )));
        }
    }

    match query_slot_info(channel)? {
        Err(0x83) => return Ok(SaveTunePrepared::FirmwareSelfSaved),
        Err(rc) => {
            return Err(TuneSlotError::Protocol(format!(
                "~Y 0x01 returned error 0x{rc:02x}"
            )));
        }
        Ok(_) => {}
    }

    let is_h8 = matches!(profile.tune_save_via, TuneSaveVia::Loader);
    let chunk_size: usize = if is_h8 { 64 } else { 256 };

    for _attempt in 0..MAX_CONSISTENCY_ATTEMPTS {
        let deadline = Instant::now() + poll_timeout;
        let info = loop {
            if !poll_interval.is_zero() {
                std::thread::sleep(poll_interval);
            }
            let cur = match query_slot_info(channel)? {
                Ok(i) => i,
                Err(0x83) => return Ok(SaveTunePrepared::FirmwareSelfSaved),
                Err(rc) => {
                    return Err(TuneSlotError::Protocol(format!(
                        "~Y 0x01 returned error 0x{rc:02x}"
                    )));
                }
            };
            if cur.state != 2 || Instant::now() >= deadline {
                break cur;
            }
        };

        if info.state == 2 {
            return Err(TuneSlotError::BusyTimeout);
        }
        if info.state == 0 {
            return Ok(SaveTunePrepared::NothingToSave);
        }

        // Check engine RPM (offset 14, 2 bytes BE).
        let (rc, rt) = exchange_framed(channel, b"O\x00\x0e\x00\x02", QUERY_TIMEOUT)?;
        if rc != 0x00 || rt.len() < 2 {
            return Err(TuneSlotError::Protocol(format!(
                "RPM check failed: rc=0x{rc:02x}, len={}",
                rt.len()
            )));
        }
        let rpm = u16::from_be_bytes([rt[0], rt[1]]);
        if rpm != 0 {
            return Err(TuneSlotError::EngineRunning(rpm));
        }

        let length = info.length as usize;
        let mut slot_data = Vec::with_capacity(length);
        let mut off = 0usize;
        while off < length {
            let take = chunk_size.min(length - off);
            let mut req_vec = Vec::with_capacity(7);
            req_vec.extend_from_slice(b"~Y\x02");
            req_vec.extend_from_slice(&(off as u16).to_be_bytes());
            req_vec.extend_from_slice(&(take as u16).to_be_bytes());
            let (rc, chunk) = exchange_framed(channel, &req_vec, QUERY_TIMEOUT)?;
            if rc != 0x00 {
                return Err(TuneSlotError::Protocol(format!(
                    "~Y 0x02 at offset {off} returned error 0x{rc:02x}"
                )));
            }
            slot_data.extend_from_slice(&chunk);
            off += take;
        }

        let second = match query_slot_info(channel)? {
            Ok(i) => i,
            Err(rc) => {
                return Err(TuneSlotError::Protocol(format!(
                    "second ~Y 0x01 returned error 0x{rc:02x}"
                )));
            }
        };

        let same_descriptor = (
            second.slot,
            second.address,
            second.length,
            second.sequence,
            second.crc,
        ) == (
            info.slot,
            info.address,
            info.length,
            info.sequence,
            info.crc,
        );

        if same_descriptor && verify_tune_slot_consistency(is_h8, &info, &slot_data) {
            return Ok(SaveTunePrepared::Ready(TuneSlotData {
                info,
                data: slot_data,
            }));
        }
    }

    Err(TuneSlotError::InconsistentSlot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::alphaghost::link::build_framed_packet;
    use crate::protocol::alphaghost::profiles::{MITSU_H8539, SH7052_ECLIPSE, SH7055, SIMK41};
    use std::collections::VecDeque;
    use std::io::{self, Read, Write};

    struct ScriptedTuneSlotChannel {
        expected_and_replies: VecDeque<(Vec<u8>, Vec<u8>)>,
        rx_buf: VecDeque<u8>,
    }

    impl ScriptedTuneSlotChannel {
        fn new(pairs: Vec<(Vec<u8>, Vec<u8>)>) -> Self {
            Self {
                expected_and_replies: pairs.into(),
                rx_buf: VecDeque::new(),
            }
        }
    }

    impl Read for ScriptedTuneSlotChannel {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.rx_buf.is_empty() {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "empty"));
            }
            let n = buf.len().min(self.rx_buf.len());
            for slot in &mut buf[..n] {
                *slot = self.rx_buf.pop_front().unwrap();
            }
            Ok(n)
        }
    }

    impl Write for ScriptedTuneSlotChannel {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let (exp_tx, rx) = self
                .expected_and_replies
                .pop_front()
                .expect("unexpected TX in tune_slot test");
            assert_eq!(buf, exp_tx.as_slice());
            self.rx_buf.extend(rx);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl CommunicationChannel for ScriptedTuneSlotChannel {
        fn set_timeout(&mut self, _timeout: Duration) -> io::Result<()> {
            Ok(())
        }
        fn clear_input_buffer(&mut self) -> io::Result<()> {
            self.rx_buf.clear();
            Ok(())
        }
        fn clear_output_buffer(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn try_clone(&self) -> io::Result<Box<dyn CommunicationChannel>> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "clone"))
        }
        fn bytes_to_read(&mut self) -> io::Result<u32> {
            Ok(self.rx_buf.len() as u32)
        }
    }

    fn slot_info_reply(state: u8, slot: u8, addr: u32, len: u16, seq: u32, crc: u32) -> Vec<u8> {
        let mut p = vec![0x00, state, slot];
        p.extend_from_slice(&addr.to_be_bytes());
        p.extend_from_slice(&len.to_be_bytes());
        p.extend_from_slice(&seq.to_be_bytes());
        p.extend_from_slice(&crc.to_be_bytes());
        build_framed_packet(&p)
    }

    #[test]
    fn sh7052_firmware_self_saved_returns_on_0x83() {
        let mut ch = ScriptedTuneSlotChannel::new(vec![
            (
                build_framed_packet(CMD_SAVE_TUNE),
                build_framed_packet(&[0x00]),
            ),
            (
                build_framed_packet(b"~Y\x01"),
                build_framed_packet(&[0x83]),
            ),
        ]);
        let res =
            prepare_tune_slot_with_timing(&mut ch, &SH7052_ECLIPSE, true, Duration::from_millis(10), Duration::ZERO)
                .unwrap();
        assert_eq!(res, SaveTunePrepared::FirmwareSelfSaved);
    }

    #[test]
    fn sh7055_polls_busy_then_reads_and_verifies_two_half_slot() {
        let mut slot = vec![0xA1u8; 8192];
        let crc = crc32(&slot[..4096]);
        slot[4096..4104].copy_from_slice(&[0u8; 8]);
        slot[4104..4108].copy_from_slice(&crc.to_be_bytes());

        let mut pairs = vec![
            (
                build_framed_packet(CMD_SAVE_TUNE),
                build_framed_packet(&[0x00]),
            ),
            (
                build_framed_packet(b"~Y\x01"),
                slot_info_reply(2, 1, 0x1000, 8192, 7, crc),
            ),
            (
                build_framed_packet(b"~Y\x01"),
                slot_info_reply(2, 1, 0x1000, 8192, 7, crc),
            ),
            (
                build_framed_packet(b"~Y\x01"),
                slot_info_reply(1, 1, 0x1000, 8192, 7, crc),
            ),
            (
                build_framed_packet(b"O\x00\x0e\x00\x02"),
                build_framed_packet(&[0x00, 0x00, 0x00]),
            ),
        ];
        for off in (0..8192usize).step_by(256) {
            let mut req = Vec::from(b"~Y\x02".as_slice());
            req.extend_from_slice(&(off as u16).to_be_bytes());
            req.extend_from_slice(&256u16.to_be_bytes());
            let mut rep = vec![0x00];
            rep.extend_from_slice(&slot[off..off + 256]);
            pairs.push((build_framed_packet(&req), build_framed_packet(&rep)));
        }
        pairs.push((
            build_framed_packet(b"~Y\x01"),
            slot_info_reply(1, 1, 0x1000, 8192, 7, crc),
        ));

        let mut ch = ScriptedTuneSlotChannel::new(pairs);
        let res = prepare_tune_slot_with_timing(
            &mut ch,
            &SH7055,
            true,
            Duration::from_millis(50),
            Duration::ZERO,
        )
        .unwrap();

        match res {
            SaveTunePrepared::Ready(ready) => {
                assert_eq!(ready.info.address, 0x1000);
                assert_eq!(ready.info.length, 8192);
                assert_eq!(ready.data, slot);
            }
            other => panic!("unexpected result: {other:?}"),
        }
    }

    #[test]
    fn h8_verifies_sptn_header_and_uses_64_byte_chunks() {
        let mut slot = vec![0xFFu8; 4096];
        let payload = vec![0x42u8; 512];
        let crc = crc32(&payload);
        slot[0..4].copy_from_slice(b"SPTN");
        slot[4..6].copy_from_slice(&1u16.to_be_bytes());
        slot[6..8].copy_from_slice(&512u16.to_be_bytes());
        slot[8..520].copy_from_slice(&payload);
        slot[520..524].copy_from_slice(&crc.to_be_bytes());

        let mut pairs = vec![
            (
                build_framed_packet(b"~Y\x01"),
                slot_info_reply(1, 0, 0x13000, 4096, 3, crc),
            ),
            (
                build_framed_packet(b"~Y\x01"),
                slot_info_reply(1, 0, 0x13000, 4096, 3, crc),
            ),
            (
                build_framed_packet(b"O\x00\x0e\x00\x02"),
                build_framed_packet(&[0x00, 0x00, 0x00]),
            ),
        ];
        for off in (0..4096usize).step_by(64) {
            let mut req = Vec::from(b"~Y\x02".as_slice());
            req.extend_from_slice(&(off as u16).to_be_bytes());
            req.extend_from_slice(&64u16.to_be_bytes());
            let mut rep = vec![0x00];
            rep.extend_from_slice(&slot[off..off + 64]);
            pairs.push((build_framed_packet(&req), build_framed_packet(&rep)));
        }
        pairs.push((
            build_framed_packet(b"~Y\x01"),
            slot_info_reply(1, 0, 0x13000, 4096, 3, crc),
        ));

        let mut ch = ScriptedTuneSlotChannel::new(pairs);
        let res = prepare_tune_slot_with_timing(
            &mut ch,
            &MITSU_H8539,
            false,
            Duration::from_millis(50),
            Duration::ZERO,
        )
        .unwrap();
        assert!(matches!(res, SaveTunePrepared::Ready(d) if d.data == slot));
    }

    #[test]
    fn refuses_engine_running_and_nothing_to_save_and_unsupported_target() {
        assert!(matches!(
            prepare_tune_slot_with_timing(
                &mut ScriptedTuneSlotChannel::new(vec![]),
                &SIMK41,
                false,
                Duration::from_millis(10),
                Duration::ZERO,
            ),
            Err(TuneSlotError::UnsupportedTarget(_))
        ));

        let mut ch_nothing = ScriptedTuneSlotChannel::new(vec![
            (
                build_framed_packet(b"~Y\x01"),
                slot_info_reply(0, 0, 0, 0, 0, 0),
            ),
            (
                build_framed_packet(b"~Y\x01"),
                slot_info_reply(0, 0, 0, 0, 0, 0),
            ),
        ]);
        assert_eq!(
            prepare_tune_slot_with_timing(
                &mut ch_nothing,
                &SH7055,
                false,
                Duration::from_millis(10),
                Duration::ZERO,
            )
            .unwrap(),
            SaveTunePrepared::NothingToSave
        );

        let mut ch_rpm = ScriptedTuneSlotChannel::new(vec![
            (
                build_framed_packet(b"~Y\x01"),
                slot_info_reply(1, 1, 0x1000, 8192, 1, 0),
            ),
            (
                build_framed_packet(b"~Y\x01"),
                slot_info_reply(1, 1, 0x1000, 8192, 1, 0),
            ),
            (
                build_framed_packet(b"O\x00\x0e\x00\x02"),
                build_framed_packet(&[0x00, 0x03, 0x84]), // 900 rpm
            ),
        ]);
        assert_eq!(
            prepare_tune_slot_with_timing(
                &mut ch_rpm,
                &SH7055,
                false,
                Duration::from_millis(10),
                Duration::ZERO,
            ),
            Err(TuneSlotError::EngineRunning(900))
        );
    }
}
