//! ECU password protection (`~K` 0x01 / 0x02 / 0x03) — ported from
//! `alphaGhost/tools/kline_bridge/ecu_auth.py`.
//!
//! Security invariant: passwords, peppers, and derived keys are never logged.

use std::fmt;
use std::time::Duration;

use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::protocol::CommunicationChannel;

use super::link::exchange_framed;
use super::AlphaGhostError;

pub const DEFAULT_PASSWORD: &str = "alphax";

pub const RC_OK: u8 = 0x00;
pub const RC_UNKNOWN: u8 = 0x83;
pub const RC_LOCKED: u8 = 0x90;
pub const RC_DENIED: u8 = 0x91;
pub const RC_LOCKOUT: u8 = 0x92;
pub const RC_BAD: u8 = 0x93;
pub const RC_WAIT: u8 = 0x94;
pub const RC_ENGINE: u8 = 0x95;

const AUTH_EXCHANGE_TIMEOUT: Duration = Duration::from_secs(2);
const WAIT_RETRY_DELAY: Duration = Duration::from_millis(1100);

/// 16-byte per-build ECU auth pepper parsed from `;@alphaGhost.authPepper`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Pepper(pub [u8; 16]);

impl Pepper {
    pub const fn new(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }
}

impl From<[u8; 16]> for Pepper {
    fn from(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }
}

impl fmt::Debug for Pepper {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Pepper").field(&"[REDACTED]").finish()
    }
}

/// Decoded `~K 0x01` seed query response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeedInfo {
    pub proto_ver: u8,
    pub unlocked: bool,
    pub seed: [u8; 8],
    pub salt: [u8; 4],
}

/// Result of a `~K` login attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginOutcome {
    Unlocked,
    AlreadyUnlocked,
}

/// Errors produced by ECU authentication operations.
#[derive(Error, Debug, Clone, PartialEq, Eq)]
pub enum AuthError {
    #[error("Wrong ECU password")]
    WrongPassword,

    #[error("ECU locked out after 3 failed attempts — power-cycle the ECU")]
    LockedOut,

    #[error("Old firmware without password protection")]
    OldFirmware,

    #[error("ECU busy / retry limit exceeded (WAIT 0x94)")]
    Wait,

    #[error("Stop the engine before changing the ECU password")]
    EngineRunning,

    #[error("ECU rejected auth command with return code 0x{0:02x}")]
    Bad(u8),

    #[error("Invalid password: {0}")]
    InvalidPassword(String),

    #[error("Auth I/O error: {0}")]
    Io(String),
}

impl From<AlphaGhostError> for AuthError {
    fn from(err: AlphaGhostError) -> Self {
        AuthError::Io(err.to_string())
    }
}

/// Validate password length (4–32) and printable ASCII (`0x20..=0x7E`).
/// Never includes the password itself in the returned error message.
pub fn check_password(pw: &str) -> Result<(), AuthError> {
    if !(4..=32).contains(&pw.len()) {
        return Err(AuthError::InvalidPassword(format!(
            "Password must be between 4 and 32 characters long (got {})",
            pw.len()
        )));
    }
    for (idx, b) in pw.bytes().enumerate() {
        if !(0x20..=0x7E).contains(&b) {
            return Err(AuthError::InvalidPassword(format!(
                "Password contains invalid non-ASCII or control byte at index {idx}"
            )));
        }
    }
    Ok(())
}

/// `key = SHA256(pepper || salt || password_ascii)[:8]`
pub fn derive_key(pw: &str, salt: &[u8; 4], pepper: &Pepper) -> [u8; 8] {
    let mut hasher = Sha256::new();
    hasher.update(pepper.as_bytes());
    hasher.update(salt);
    hasher.update(pw.as_bytes());
    let digest = hasher.finalize();
    let mut out = [0u8; 8];
    out.copy_from_slice(&digest[..8]);
    out
}

/// RFC 2104 HMAC-SHA256.
pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    const BLOCK_SIZE: usize = 64;
    let mut key_block = [0u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let hashed = Sha256::digest(key);
        key_block[..32].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }

    let mut ipad = [0x36u8; BLOCK_SIZE];
    let mut opad = [0x5Cu8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }

    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(msg);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    let outer_hash = outer.finalize();

    let mut out = [0u8; 32];
    out.copy_from_slice(&outer_hash);
    out
}

#[inline]
fn mix32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7FEB_352D);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846C_A68B);
    x ^= x >> 16;
    x
}

/// Protocol `0x02` keyed 64-bit MAC, bit-exact with `ecu_auth.light_mac8`.
pub fn light_mac8(key: &[u8], msg: &[u8]) -> [u8; 8] {
    assert!(!key.is_empty(), "light_mac8 needs a non-empty key");
    let mut lane_a: u32 = 0x811C_9DC5;
    let mut lane_b: u32 = 0x9E37_79B9;

    for &k_byte in key {
        let k = k_byte as u32;
        lane_a = (lane_a ^ k).wrapping_mul(0x0100_0193);
        lane_b = (lane_b ^ k).rotate_left(7).wrapping_mul(0x85EB_CA6B);
    }

    for (i, &m_byte) in msg.iter().enumerate() {
        let k = key[i % key.len()] as u32;
        let m = m_byte as u32;
        lane_a = (lane_a ^ m).wrapping_mul(0x0100_0193);
        lane_a ^= k.wrapping_mul(0x9E37_79B9);
        lane_b = lane_b
            .wrapping_add(m)
            .wrapping_add(k << 8)
            .rotate_left(11)
            .wrapping_mul(0x85EB_CA6B);
        lane_b ^= lane_a;
    }

    let length = msg.len() as u32;
    lane_a = mix32(lane_a ^ length);
    lane_b = mix32(lane_b.wrapping_add(length));

    let mut out = [0u8; 8];
    out[..4].copy_from_slice(&lane_a.to_be_bytes());
    out[4..].copy_from_slice(&lane_b.to_be_bytes());
    out
}

fn mac8(key: &[u8; 8], msg: &[u8], proto_ver: u8) -> [u8; 8] {
    if proto_ver == 0x02 {
        light_mac8(key, msg)
    } else {
        let full = hmac_sha256(key, msg);
        let mut out = [0u8; 8];
        out.copy_from_slice(&full[..8]);
        out
    }
}

/// `response = MAC(key, "AUTH" || seed)[:8]` (HMAC-SHA256 for `0x01`, `light_mac8` for `0x02`).
pub fn login_response(key: &[u8; 8], seed: &[u8; 8], proto_ver: u8) -> [u8; 8] {
    let mut msg = [0u8; 4 + 8];
    msg[..4].copy_from_slice(b"AUTH");
    msg[4..].copy_from_slice(seed);
    mac8(key, &msg, proto_ver)
}

/// `S_new || enc_key || tag` (20 bytes) for `~K 0x03`.
pub fn change_payload(
    old_key: &[u8; 8],
    seed: &[u8; 8],
    new_salt: &[u8; 4],
    new_key: &[u8; 8],
    proto_ver: u8,
) -> [u8; 20] {
    let mut pad_msg = [0u8; 4 + 8];
    pad_msg[..4].copy_from_slice(b"CHGK");
    pad_msg[4..].copy_from_slice(seed);
    let pad = mac8(old_key, &pad_msg, proto_ver);

    let mut enc_key = [0u8; 8];
    for i in 0..8 {
        enc_key[i] = new_key[i] ^ pad[i];
    }

    let mut tag_msg = [0u8; 4 + 8 + 4 + 8];
    tag_msg[..4].copy_from_slice(b"CHGT");
    tag_msg[4..12].copy_from_slice(seed);
    tag_msg[12..16].copy_from_slice(new_salt);
    tag_msg[16..24].copy_from_slice(&enc_key);
    let tag = mac8(old_key, &tag_msg, proto_ver);

    let mut out = [0u8; 20];
    out[..4].copy_from_slice(new_salt);
    out[4..12].copy_from_slice(&enc_key);
    out[12..20].copy_from_slice(&tag);
    out
}

/// Parse the 14-byte `~K 0x01` payload (after the `0x00` return code).
pub fn parse_seed_info(data: &[u8]) -> Result<SeedInfo, AuthError> {
    if data.len() != 14 {
        return Err(AuthError::Io(format!(
            "invalid seed reply length: {} (expected 14)",
            data.len()
        )));
    }
    let proto_ver = data[0];
    if proto_ver != 0x01 && proto_ver != 0x02 {
        return Err(AuthError::Bad(proto_ver));
    }
    let unlocked = data[1] == 1;
    let mut seed = [0u8; 8];
    let mut salt = [0u8; 4];
    seed.copy_from_slice(&data[2..10]);
    salt.copy_from_slice(&data[10..14]);
    Ok(SeedInfo {
        proto_ver,
        unlocked,
        seed,
        salt,
    })
}

fn map_error_rc(rc: u8) -> AuthError {
    match rc {
        RC_UNKNOWN => AuthError::OldFirmware,
        RC_DENIED => AuthError::WrongPassword,
        RC_LOCKOUT => AuthError::LockedOut,
        RC_WAIT => AuthError::Wait,
        RC_ENGINE => AuthError::EngineRunning,
        other => AuthError::Bad(other),
    }
}

/// Query `~K 0x01` seed/lock/protocol information from the ECU.
pub fn get_seed<C: CommunicationChannel + ?Sized>(channel: &mut C) -> Result<SeedInfo, AuthError> {
    let (rc, data) = exchange_framed(channel, b"~K\x01", AUTH_EXCHANGE_TIMEOUT)?;
    if rc != RC_OK {
        return Err(map_error_rc(rc));
    }
    parse_seed_info(&data)
}

/// Authenticate to the ECU with `password` and `pepper` (`~K 0x01` -> `~K 0x02`).
pub fn login<C: CommunicationChannel + ?Sized>(
    channel: &mut C,
    password: &str,
    pepper: &Pepper,
) -> Result<LoginOutcome, AuthError> {
    login_with_wait_delay(channel, password, pepper, WAIT_RETRY_DELAY)
}

pub(crate) fn login_with_wait_delay<C: CommunicationChannel + ?Sized>(
    channel: &mut C,
    password: &str,
    pepper: &Pepper,
    wait_delay: Duration,
) -> Result<LoginOutcome, AuthError> {
    for _ in 0..3 {
        let info = get_seed(channel)?;
        if info.unlocked {
            return Ok(LoginOutcome::AlreadyUnlocked);
        }
        let key = derive_key(password, &info.salt, pepper);
        let resp = login_response(&key, &info.seed, info.proto_ver);
        let mut payload = [0u8; 3 + 8];
        payload[..3].copy_from_slice(b"~K\x02");
        payload[3..].copy_from_slice(&resp);

        let (rc, _) = exchange_framed(channel, &payload, AUTH_EXCHANGE_TIMEOUT)?;
        match rc {
            RC_OK => return Ok(LoginOutcome::Unlocked),
            RC_WAIT => {
                if !wait_delay.is_zero() {
                    std::thread::sleep(wait_delay);
                }
            }
            other => return Err(map_error_rc(other)),
        }
    }
    Err(AuthError::Wait)
}

/// Change the ECU password (`~K 0x03`) after authenticating with `old_pw`.
pub fn change_password<C: CommunicationChannel + ?Sized>(
    channel: &mut C,
    old_pw: &str,
    new_pw: &str,
    pepper: &Pepper,
    new_salt: &[u8; 4],
) -> Result<(), AuthError> {
    check_password(new_pw)?;
    login(channel, old_pw, pepper)?;
    let info = get_seed(channel)?;
    let old_key = derive_key(old_pw, &info.salt, pepper);
    let new_key = derive_key(new_pw, new_salt, pepper);
    let cp = change_payload(&old_key, &info.seed, new_salt, &new_key, info.proto_ver);

    let mut payload = [0u8; 3 + 20];
    payload[..3].copy_from_slice(b"~K\x03");
    payload[3..].copy_from_slice(&cp);

    let (rc, _) = exchange_framed(channel, &payload, AUTH_EXCHANGE_TIMEOUT)?;
    if rc == RC_OK {
        Ok(())
    } else {
        Err(map_error_rc(rc))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::io::{self, Read, Write};

    fn decode_hex(s: &str) -> Vec<u8> {
        assert_eq!(s.len() % 2, 0);
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    fn encode_hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    struct TraceReplayChannel {
        expected_tx: VecDeque<Vec<u8>>,
        scripted_rx: VecDeque<Vec<u8>>,
        rx_buf: VecDeque<u8>,
        tx_buf: Vec<u8>,
    }

    impl TraceReplayChannel {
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
                    tx_buf: Vec::new(),
                },
                terminal,
            )
        }
    }

    impl Read for TraceReplayChannel {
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

    impl Write for TraceReplayChannel {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.tx_buf.extend_from_slice(buf);
            let expected = self
                .expected_tx
                .pop_front()
                .expect("unexpected extra TX frame");
            assert_eq!(
                encode_hex(&self.tx_buf),
                encode_hex(&expected),
                "TX frame mismatch"
            );
            self.tx_buf.clear();
            if let Some(rx) = self.scripted_rx.pop_front() {
                self.rx_buf.extend(rx);
            }
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl CommunicationChannel for TraceReplayChannel {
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

    #[test]
    fn pepper_debug_is_redacted() {
        let pepper = Pepper::new([0xAA; 16]);
        let dbg = format!("{pepper:?}");
        assert!(dbg.contains("REDACTED"));
        assert!(!dbg.contains("170"));
        assert!(!dbg.contains("aa"));
    }

    #[test]
    fn check_password_enforces_length_and_ascii_and_never_echoes_secret() {
        assert!(check_password("abcd").is_ok());
        assert!(check_password(&"x".repeat(32)).is_ok());

        let short_err = check_password("abc").unwrap_err().to_string();
        assert!(!short_err.contains("abc"));

        let long_pw = "secret_too_long_12345678901234567";
        let long_err = check_password(long_pw).unwrap_err().to_string();
        assert!(!long_err.contains("secret_too_long"));

        let ctrl_err = check_password("hunter2\nxyz").unwrap_err().to_string();
        assert!(!ctrl_err.contains("hunter2") && !ctrl_err.contains("xyz"));

        assert!(matches!(
            check_password("café"),
            Err(AuthError::InvalidPassword(_))
        ));
    }

    #[test]
    fn kat_vectors_match_ecu_auth_py() {
        // Generated directly from python3 tools/kline_bridge/ecu_auth.py
        let pepper = Pepper::new([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
        let seed: [u8; 8] = [0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7, 0xA8];
        let salt: [u8; 4] = [0x11, 0x22, 0x33, 0x44];

        let k_alphax = derive_key("alphax", &salt, &pepper);
        assert_eq!(
            encode_hex(&login_response(&k_alphax, &seed, 0x01)),
            "1dbcc2869b8af4b5"
        );
        assert_eq!(
            encode_hex(&login_response(&k_alphax, &seed, 0x02)),
            "753ce561ab5a3f02"
        );

        let mac_key = decode_hex("0123456789abcdef");
        assert_eq!(encode_hex(&light_mac8(&mac_key, b"")), "62cae5ea2b01d0cd");
        assert_eq!(
            encode_hex(&light_mac8(
                &mac_key,
                &decode_hex("41555448a1a2a3a4a5a6a7a8")
            )),
            "aeede3e7e4d6d7ac"
        );
        assert_eq!(
            encode_hex(&light_mac8(
                &mac_key,
                &decode_hex("4348474ba1a2a3a4a5a6a7a8")
            )),
            "24c818e5a96fcb03"
        );
        assert_eq!(
            encode_hex(&light_mac8(
                &mac_key,
                &decode_hex("43484754a1a2a3a4a5a6a7a811223344123456789abcdef0")
            )),
            "1771317afe318823"
        );

        let old_key: [u8; 8] = decode_hex("0123456789abcdef").try_into().unwrap();
        let new_salt: [u8; 4] = [0xCA, 0xFE, 0xBA, 0xBE];
        let new_key: [u8; 8] = decode_hex("fedcba9876543210").try_into().unwrap();
        assert_eq!(
            encode_hex(&change_payload(&old_key, &seed, &new_salt, &new_key, 0x01)),
            "cafebabef22ad8141860b5f280d7fd565e54aadb"
        );
        assert_eq!(
            encode_hex(&change_payload(&old_key, &seed, &new_salt, &new_key, 0x02)),
            "cafebabeda14a27ddf3bf913046ed6be71a6b8d8"
        );
    }

    #[test]
    fn golden_traces_ecu_auth_replay_byte_for_byte() {
        let pepper = Pepper::new([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
        let cases: &[(&str, &str, Result<LoginOutcome, AuthError>)] = &[
            (
                include_str!("../../../tests/fixtures/alphaghost/golden/ecu_auth/login_ok.trace"),
                "secret123",
                Ok(LoginOutcome::Unlocked),
            ),
            (
                include_str!(
                    "../../../tests/fixtures/alphaghost/golden/ecu_auth/login_wrong_pw.trace"
                ),
                "badpass",
                Err(AuthError::WrongPassword),
            ),
            (
                include_str!(
                    "../../../tests/fixtures/alphaghost/golden/ecu_auth/login_locked_out.trace"
                ),
                "secret123",
                Err(AuthError::LockedOut),
            ),
            (
                include_str!(
                    "../../../tests/fixtures/alphaghost/golden/ecu_auth/login_old_fw.trace"
                ),
                "secret123",
                Err(AuthError::OldFirmware),
            ),
            (
                include_str!(
                    "../../../tests/fixtures/alphaghost/golden/ecu_auth/login_h8_proto2.trace"
                ),
                "secret123",
                Ok(LoginOutcome::Unlocked),
            ),
        ];

        for (trace, password, expected) in cases {
            let (mut ch, terminal) = TraceReplayChannel::from_trace(trace);
            let actual = login(&mut ch, password, &pepper);
            assert_eq!(&actual, expected, "terminal: {terminal}");
            assert!(
                ch.expected_tx.is_empty(),
                "unconsumed TX frames in trace: {terminal}"
            );
            assert!(
                ch.scripted_rx.is_empty(),
                "unconsumed RX frames in trace: {terminal}"
            );
        }
    }
}
