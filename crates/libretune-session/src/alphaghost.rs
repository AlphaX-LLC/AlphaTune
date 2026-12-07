//! alphaGhost ECU session orchestration: adapter discovery, authentication
//! (`~K`), link supervision, outage recovery, tune revert resolution, and
//! OpenPort 2.0 `Save Tune` (`tune_slot` + `mitsu_boot` / `h8_loader`).
//!
//! Security invariant: passwords, peppers, and derived keys are never logged.

use std::fmt;
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use libretune_core::ini::{EcuDefinition, EcuType, Endianness};
use libretune_core::protocol::alphaghost::openport2::BATTERY_PIN;
use libretune_core::protocol::alphaghost::{
    self, auth, h8_loader, mitsu_boot, profile_by_key_or_alias, profile_for_signature, tune_slot,
    AlphaGhostError, AlphaGhostLink, AuthError, KlineBackend, LinkState, LinkSupervisor,
    OpenPort2, OpenPortBootPort, OpenPortKlineBackend, Pepper, RecoveryOutcome, SaveTunePrepared,
    TargetProfile, TuneSaveVia,
};
use libretune_core::protocol::commands::{BurnParams, WriteMemoryParams};
use libretune_core::protocol::{
    CommunicationChannel, Connection, ConnectionConfig, ConnectionType, Packet, ProtocolError,
};
use libretune_core::realtime::Evaluator;
use libretune_core::tune::{TuneCache, TuneFile};

use crate::events::{Event, TuneSource};
use crate::signature::compare_signatures_with_prefix;
use crate::state::{clear_ecu_cancel_handle, set_ecu_cancel_handle};
use crate::types::{SignatureMatchType, SignatureMismatchInfo};
use crate::{Session, SessionError, SessionResult};

const KEYCHAIN_SERVICE: &str = "LibreTune";
const FRAMED_EXCHANGE_TIMEOUT: Duration = Duration::from_secs(2);
const WAIT_RETRY_DELAY: Duration = Duration::from_millis(1100);
const SAVE_TUNE_REBOOT_WAIT: Duration = Duration::from_millis(1500);
const MAX_AUTH_ATTEMPTS: u8 = 3;

static SALT_COUNTER: AtomicU64 = AtomicU64::new(1);

// ---------------------------------------------------------------------------
// Public adapter & request/response types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlphaGhostAdapterKind {
    OpenPort2,
    Kkl,
    Tcp,
    NativeSim,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlphaGhostAdapterInfo {
    pub kind: AlphaGhostAdapterKind,
    pub device: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AlphaGhostTransportKind {
    OpenPort2 {
        device: Option<String>,
        #[serde(default = "default_true")]
        auto_reconnect: bool,
    },
    Kkl {
        device: String,
    },
    Tcp {
        host: String,
        port: u16,
    },
    NativeSim,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlphaGhostConnectRequest {
    pub transport: AlphaGhostTransportKind,
    pub target_hint: Option<String>,
    pub preferred_baud: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum AlphaGhostConnectOutcome {
    Connected {
        signature: String,
        target: String,
        env: String,
        baud: u32,
        mismatch_info: Option<SignatureMismatchInfo>,
    },
    AuthRequired {
        target: String,
        proto_ver: u8,
        attempts_left: u8,
    },
    UnprotectedPrompt {
        target: String,
    },
}

// ---------------------------------------------------------------------------
// Transport adapters: SharedAlphaGhostChannel + ChannelKlineBackend
// ---------------------------------------------------------------------------

/// Wraps any [`CommunicationChannel`] (e.g. `TcpChannel` or test channel) as a
/// [`KlineBackend`] so TCP bridge and simulated links share the exact same
/// [`AlphaGhostLink`] / [`LinkSupervisor`] path as physical OpenPort2 / KKL.
struct ChannelKlineBackend {
    channel: Box<dyn CommunicationChannel>,
    baud: u32,
    rx_buf: Vec<u8>,
}

impl ChannelKlineBackend {
    fn new(channel: Box<dyn CommunicationChannel>, virtual_baud: u32) -> Self {
        Self {
            channel,
            baud: virtual_baud,
            rx_buf: Vec::new(),
        }
    }
}

impl KlineBackend for ChannelKlineBackend {
    fn baud(&self) -> u32 {
        self.baud
    }

    fn set_baud(&mut self, baud: u32) -> Result<(), AlphaGhostError> {
        self.baud = baud;
        Ok(())
    }

    fn write_bytes(&mut self, data: &[u8]) -> Result<(), AlphaGhostError> {
        self.channel.write_all(data)?;
        self.channel.flush()?;
        Ok(())
    }

    fn read_bytes(&mut self, timeout: Duration) -> Result<Vec<u8>, AlphaGhostError> {
        if !self.rx_buf.is_empty() {
            return Ok(std::mem::take(&mut self.rx_buf));
        }
        let _ = self.channel.set_timeout(timeout);
        let mut buf = [0u8; 1024];
        match self.channel.read(&mut buf) {
            Ok(0) => Ok(Vec::new()),
            Ok(n) => Ok(buf[..n].to_vec()),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(Vec::new())
            }
            Err(e) => Err(AlphaGhostError::Io(e)),
        }
    }

    fn bytes_available(&mut self) -> Result<usize, AlphaGhostError> {
        let avail = self.channel.bytes_to_read().unwrap_or(0) as usize;
        Ok(self.rx_buf.len() + avail)
    }

    fn clear_rx(&mut self) -> Result<(), AlphaGhostError> {
        self.rx_buf.clear();
        self.channel.clear_input_buffer()?;
        Ok(())
    }
}

/// Shared [`CommunicationChannel`] handle backed by `Arc<StdMutex<AlphaGhostLink>>`
/// so both [`Connection`] and [`LinkSupervisor`] operate on the same physical or
/// virtual link without double-opening serial ports.
struct SharedAlphaGhostChannel {
    link: Arc<StdMutex<AlphaGhostLink>>,
}

impl SharedAlphaGhostChannel {
    fn new(link: Arc<StdMutex<AlphaGhostLink>>) -> Self {
        Self { link }
    }
}

impl Read for SharedAlphaGhostChannel {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut guard = self.link.lock().unwrap_or_else(|e| e.into_inner());
        guard.read(buf)
    }
}

impl Write for SharedAlphaGhostChannel {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut guard = self.link.lock().unwrap_or_else(|e| e.into_inner());
        guard.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut guard = self.link.lock().unwrap_or_else(|e| e.into_inner());
        guard.flush()
    }
}

impl CommunicationChannel for SharedAlphaGhostChannel {
    fn set_timeout(&mut self, timeout: Duration) -> io::Result<()> {
        let mut guard = self.link.lock().unwrap_or_else(|e| e.into_inner());
        guard.set_timeout(timeout)
    }

    fn clear_input_buffer(&mut self) -> io::Result<()> {
        let mut guard = self.link.lock().unwrap_or_else(|e| e.into_inner());
        guard.clear_input_buffer()
    }

    fn clear_output_buffer(&mut self) -> io::Result<()> {
        let mut guard = self.link.lock().unwrap_or_else(|e| e.into_inner());
        guard.clear_output_buffer()
    }

    fn try_clone(&self) -> io::Result<Box<dyn CommunicationChannel>> {
        Ok(Box::new(Self {
            link: Arc::clone(&self.link),
        }))
    }

    fn bytes_to_read(&mut self) -> io::Result<u32> {
        let mut guard = self.link.lock().unwrap_or_else(|e| e.into_inner());
        guard.bytes_to_read()
    }
}

// ---------------------------------------------------------------------------
// Internal session state for alphaGhost
// ---------------------------------------------------------------------------

struct PendingAlphaGhostHandshake {
    profile: &'static TargetProfile,
    signature: String,
    env: String,
    pepper: Pepper,
    adapter_kind: AlphaGhostAdapterKind,
    openport2: Option<Arc<OpenPort2>>,
    link: Arc<StdMutex<AlphaGhostLink>>,
    preferred_baud: u32,
    is_virtual_baud: bool,
    attempts_left: u8,
    awaiting_unprotected_confirm: bool,
    test_battery_volts: Option<f64>,
}

impl fmt::Debug for PendingAlphaGhostHandshake {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingAlphaGhostHandshake")
            .field("target", &self.profile.key)
            .field("env", &self.env)
            .field("attempts_left", &self.attempts_left)
            .field(
                "awaiting_unprotected_confirm",
                &self.awaiting_unprotected_confirm,
            )
            .finish()
    }
}

pub struct AlphaGhostActiveLink {
    pub profile: &'static TargetProfile,
    pub signature: String,
    pub env: String,
    pepper: Pepper,
    pub adapter_kind: AlphaGhostAdapterKind,
    openport2: Option<Arc<OpenPort2>>,
    link: Arc<StdMutex<AlphaGhostLink>>,
    pub supervisor: LinkSupervisor,
    preferred_baud: u32,
    pub ram_only_dirty: bool,
    remembered_in_keychain: bool,
    relogin_required: bool,
    relogin_attempts_left: u8,
    reverted: Option<(u32, u32)>,
    local_page_snapshot: Option<Vec<u8>>,
    test_battery_volts: Option<f64>,
}

impl fmt::Debug for AlphaGhostActiveLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AlphaGhostActiveLink")
            .field("target", &self.profile.key)
            .field("env", &self.env)
            .field("adapter_kind", &self.adapter_kind)
            .field("ram_only_dirty", &self.ram_only_dirty)
            .field("relogin_required", &self.relogin_required)
            .field("reverted", &self.reverted)
            .finish()
    }
}

pub struct AlphaGhostSessionState {
    pending: Option<PendingAlphaGhostHandshake>,
    active: Option<AlphaGhostActiveLink>,
    /// Delay used after `AuthError::Wait` (`0x94`). Defaults to 1.1 s.
    wait_retry_delay: Duration,
    /// Test-only override for battery voltage when simulating OpenPort 2.0.
    test_battery_volts_override: Option<f64>,
}

impl Default for AlphaGhostSessionState {
    fn default() -> Self {
        Self {
            pending: None,
            active: None,
            wait_retry_delay: WAIT_RETRY_DELAY,
            test_battery_volts_override: None,
        }
    }
}

impl fmt::Debug for AlphaGhostSessionState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AlphaGhostSessionState")
            .field("has_pending", &self.pending.is_some())
            .field("has_active", &self.active.is_some())
            .finish()
    }
}

// ---------------------------------------------------------------------------
// Low-level framed helpers & keychain helpers (never log secrets!)
// ---------------------------------------------------------------------------

fn exchange_framed_on_channel<C: CommunicationChannel + ?Sized>(
    channel: &mut C,
    payload: &[u8],
    timeout: Duration,
) -> Result<(u8, Vec<u8>), AlphaGhostError> {
    channel.clear_input_buffer()?;
    let frame = Packet::new(payload.to_vec()).to_bytes();
    channel.write_all(&frame)?;
    channel.flush()?;

    let deadline = Instant::now() + timeout;
    let mut buf: Vec<u8> = Vec::new();
    let mut tmp = [0u8; 512];

    let mut read_more = |channel: &mut C,
                     buf: &mut Vec<u8>,
                     deadline: Instant|
     -> Result<(), AlphaGhostError> {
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
                    io::ErrorKind::TimedOut
                        | io::ErrorKind::WouldBlock
                        | io::ErrorKind::Interrupted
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
        return Err(AlphaGhostError::Protocol(
            "empty framed reply body".to_string(),
        ));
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

    let pkt = Packet::from_bytes(&buf[..total_len])
        .map_err(|e| AlphaGhostError::Protocol(format!("framed reply decode failed: {e}")))?;
    if pkt.payload.is_empty() {
        return Err(AlphaGhostError::Protocol(
            "empty decoded reply payload".to_string(),
        ));
    }
    Ok((pkt.payload[0], pkt.payload[1..].to_vec()))
}

fn read_signature_framed<C: CommunicationChannel + ?Sized>(
    channel: &mut C,
) -> Result<String, SessionError> {
    let (rc, data) = exchange_framed_on_channel(channel, b"S", FRAMED_EXCHANGE_TIMEOUT)
        .map_err(|e| SessionError::failed(format!("Failed to read ECU signature: {e}")))?;
    if rc != 0x00 {
        return Err(SessionError::failed(format!(
            "ECU rejected signature query with code 0x{rc:02x}"
        )));
    }
    let sig = String::from_utf8_lossy(&data).trim().to_string();
    if sig.is_empty() {
        return Err(SessionError::failed("ECU returned empty signature"));
    }
    Ok(sig)
}

fn extract_env_from_signature(sig: &str, profile: &TargetProfile) -> String {
    let parts: Vec<&str> = sig.trim().split('.').collect();
    if parts.len() == 7 && parts[0].eq_ignore_ascii_case("alphaghost") && !parts[5].is_empty() {
        return parts[5].to_string();
    }
    profile
        .envs
        .first()
        .copied()
        .unwrap_or(profile.key)
        .to_string()
}

fn keychain_entry(env: &str) -> Result<keyring::Entry, String> {
    let account = format!("alphaghost_ecu:{env}");
    keyring::Entry::new(KEYCHAIN_SERVICE, &account).map_err(|e| format!("keychain unavailable: {e}"))
}

/// Best-effort OS keychain save for an alphaGhost ECU password keyed by `<env>`.
/// Never logs the password.
pub fn save_ecu_password(env: &str, password: &str) -> Result<(), String> {
    let entry = keychain_entry(env)?;
    let _ = entry.delete_credential();
    entry
        .set_password(password)
        .map_err(|e| format!("keychain write failed: {e}"))
}

/// Read a remembered alphaGhost ECU password from the OS keychain by `<env>`.
pub fn load_ecu_password(env: &str) -> Option<String> {
    let entry = keychain_entry(env).ok()?;
    entry.get_password().ok()
}

/// Remove a remembered alphaGhost ECU password from the OS keychain.
pub fn delete_ecu_password(env: &str) {
    if let Ok(entry) = keychain_entry(env) {
        let _ = entry.delete_credential();
    }
}

fn generate_random_salt() -> [u8; 4] {
    #[cfg(unix)]
    if let Ok(mut file) = std::fs::File::open("/dev/urandom") {
        let mut buf = [0u8; 4];
        if file.read_exact(&mut buf).is_ok() {
            return buf;
        }
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15);
    let seq = SALT_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id() as u64;
    let mixed = nanos ^ seq.wrapping_mul(0xBF58_476D_1CE4_E5B9) ^ pid.rotate_left(17);
    (mixed as u32).to_be_bytes()
}

fn resolve_rpm_channel_name(def: &EcuDefinition) -> Option<String> {
    for candidate in ["rpm", "RPMValue"] {
        if def.output_channels.contains_key(candidate) {
            return Some(candidate.to_string());
        }
    }
    for key in def.output_channels.keys() {
        if key.eq_ignore_ascii_case("rpm") {
            return Some(key.clone());
        }
    }
    for key in def.output_channels.keys() {
        if key.eq_ignore_ascii_case("rpmvalue") {
            return Some(key.clone());
        }
    }
    None
}

fn encode_write_payload(endianness: Endianness, page: u16, offset: u16, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + data.len());
    out.push(b'C');
    let to_bytes = |v: u16| match endianness {
        Endianness::Big => v.to_be_bytes(),
        Endianness::Little => v.to_le_bytes(),
    };
    out.extend_from_slice(&to_bytes(page));
    out.extend_from_slice(&to_bytes(offset));
    out.extend_from_slice(&to_bytes(data.len() as u16));
    out.extend_from_slice(data);
    out
}

fn compute_diff_ranges(ecu: &[u8], local: &[u8], max_chunk: usize) -> Vec<(u16, Vec<u8>)> {
    let len = ecu.len().min(local.len());
    let chunk_cap = max_chunk.max(1);
    let mut ranges = Vec::new();
    let mut i = 0usize;
    while i < len {
        if ecu[i] == local[i] {
            i += 1;
            continue;
        }
        let start = i;
        while i < len && ecu[i] != local[i] && (i - start) < chunk_cap {
            i += 1;
        }
        ranges.push((start as u16, local[start..i].to_vec()));
    }
    if local.len() > len {
        let mut pos = len;
        while pos < local.len() {
            let end = (pos + chunk_cap).min(local.len());
            ranges.push((pos as u16, local[pos..end].to_vec()));
            pos = end;
        }
    }
    ranges
}

fn resolve_tcp_addr(host: &str, port: u16) -> Result<std::net::SocketAddr, SessionError> {
    (host, port)
        .to_socket_addrs()
        .map_err(|e| SessionError::failed(format!("Cannot resolve {host}:{port}: {e}")))?
        .next()
        .ok_or_else(|| SessionError::failed(format!("No address found for {host}:{port}")))
}

fn login_with_single_wait_retry(
    link: &mut AlphaGhostLink,
    password: &str,
    pepper: &Pepper,
    wait_delay: Duration,
) -> Result<alphaghost::LoginOutcome, AuthError> {
    match auth::login(link, password, pepper) {
        Err(AuthError::Wait) => {
            if !wait_delay.is_zero() {
                std::thread::sleep(wait_delay);
            }
            auth::login(link, password, pepper)
        }
        other => other,
    }
}

fn resolve_profile_hint(hint: Option<&str>) -> Option<&'static TargetProfile> {
    let h = hint?.trim();
    if h.is_empty() || h.eq_ignore_ascii_case("auto") {
        return None;
    }
    profile_by_key_or_alias(h)
}

struct OpenedPhysicalLink {
    link: AlphaGhostLink,
    openport2: Option<Arc<OpenPort2>>,
    profile: &'static TargetProfile,
    signature: String,
}

fn open_physical_link(
    transport: &AlphaGhostTransportKind,
    target_hint: Option<&str>,
) -> Result<OpenedPhysicalLink, SessionError>
{
    let explicit_profile = resolve_profile_hint(target_hint);
    match transport {
        AlphaGhostTransportKind::OpenPort2 {
            device,
            auto_reconnect,
        } => {
            let op = Arc::new(
                OpenPort2::open(device.as_deref(), *auto_reconnect)
                    .map_err(|e| SessionError::failed(e.to_string()))?,
            );
            let probe_profile = explicit_profile.unwrap_or(&alphaghost::SH7055);
            let backend = OpenPortKlineBackend::from_arc(Arc::clone(&op), probe_profile.start_baud)
                .map_err(|e| SessionError::failed(e.to_string()))?;
            let mut link = AlphaGhostLink::new(probe_profile, Box::new(backend));

            let found_baud = if explicit_profile.is_some() {
                link.locate(Duration::from_millis(200))
                    .map_err(|e| SessionError::failed(e.to_string()))?
            } else {
                let mut found = None;
                for baud in alphaghost::auto_probe_bauds() {
                    link.set_baud(baud)
                        .map_err(|e| SessionError::failed(e.to_string()))?;
                    if exchange_framed_on_channel(&mut link, b"F", Duration::from_millis(200)).is_ok()
                    {
                        found = Some(baud);
                        break;
                    }
                }
                found
            };

            let Some(baud) = found_baud else {
                return Err(SessionError::failed(
                    "alphaGhost ECU did not respond to K-line probe on OpenPort 2.0",
                ));
            };
            link.set_baud(baud)
                .map_err(|e| SessionError::failed(e.to_string()))?;
            let signature = read_signature_framed(&mut link)?;
            let profile = profile_for_signature(&signature)
                .or(explicit_profile)
                .ok_or_else(|| {
                    SessionError::failed(format!(
                        "Connected ECU signature '{signature}' is not a supported alphaGhost target"
                    ))
                })?;

            // Re-wrap with the authoritative resolved profile so max_frame / turnaround / endianness match.
            let mut resolved_backend =
                OpenPortKlineBackend::from_arc(Arc::clone(&op), baud)
                    .map_err(|e| SessionError::failed(e.to_string()))?;
            resolved_backend.set_turnaround(Duration::from_millis(profile.turnaround_for_baud(baud)));
            let resolved_link = AlphaGhostLink::new(profile, Box::new(resolved_backend));
            Ok(OpenedPhysicalLink {
                link: resolved_link,
                openport2: Some(op),
                profile,
                signature,
            })
        }
        AlphaGhostTransportKind::Kkl { device } => {
            let probe_profile = explicit_profile.unwrap_or(&alphaghost::SH7055);
            let mut backend = alphaghost::KklBackend::open(device, probe_profile.start_baud)
                .map_err(|e| SessionError::failed(e.to_string()))?;
            backend.set_turnaround(Duration::from_millis(
                probe_profile.turnaround_for_baud(probe_profile.start_baud),
            ));
            let mut link = AlphaGhostLink::new(probe_profile, Box::new(backend));

            let found_baud = if explicit_profile.is_some() {
                link.locate(Duration::from_millis(200))
                    .map_err(|e| SessionError::failed(e.to_string()))?
            } else {
                let mut found = None;
                for baud in alphaghost::auto_probe_bauds() {
                    link.set_baud(baud)
                        .map_err(|e| SessionError::failed(e.to_string()))?;
                    if exchange_framed_on_channel(&mut link, b"F", Duration::from_millis(200)).is_ok()
                    {
                        found = Some(baud);
                        break;
                    }
                }
                found
            };

            let Some(baud) = found_baud else {
                return Err(SessionError::failed(
                    "alphaGhost ECU did not respond to K-line probe on KKL serial port",
                ));
            };
            link.set_baud(baud)
                .map_err(|e| SessionError::failed(e.to_string()))?;
            let signature = read_signature_framed(&mut link)?;
            let profile = profile_for_signature(&signature)
                .or(explicit_profile)
                .ok_or_else(|| {
                    SessionError::failed(format!(
                        "Connected ECU signature '{signature}' is not a supported alphaGhost target"
                    ))
                })?;

            // Keep existing serial handle when profile matches; otherwise re-wrap via ChannelKlineBackend
            // preserving the open KklBackend without closing/reopening the serial port.
            if link.profile().key == profile.key {
                Ok(OpenedPhysicalLink {
                    link,
                    openport2: None,
                    profile,
                    signature,
                })
            } else {
                link.set_turnaround_override(Some(Duration::from_millis(
                    profile.turnaround_for_baud(baud),
                )));
                let adapted = ChannelKlineBackend::new(Box::new(link), baud);
                Ok(OpenedPhysicalLink {
                    link: AlphaGhostLink::new(profile, Box::new(adapted)),
                    openport2: None,
                    profile,
                    signature,
                })
            }
        }
        AlphaGhostTransportKind::Tcp { host, port } => {
            let addr = resolve_tcp_addr(host, *port)?;
            let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3))
                .map_err(|e| SessionError::failed(format!("TCP connect failed: {e}")))?;
            let _ = stream.set_nodelay(true);
            let mut tcp = libretune_core::protocol::stream::TcpChannel::new(stream);
            let signature = read_signature_framed(&mut tcp)?;
            let profile = profile_for_signature(&signature)
                .or(explicit_profile)
                .ok_or_else(|| {
                    SessionError::failed(format!(
                        "Connected ECU signature '{signature}' is not a supported alphaGhost target"
                    ))
                })?;
            let backend = ChannelKlineBackend::new(Box::new(tcp), profile.preferred_baud);
            Ok(OpenedPhysicalLink {
                link: AlphaGhostLink::new(profile, Box::new(backend)),
                openport2: None,
                profile,
                signature,
            })
        }
        AlphaGhostTransportKind::NativeSim => Err(SessionError::failed(
            "NativeSim transport requires an injected channel (use connect_alphaghost_with_channel)",
        )),
    }
}

// ---------------------------------------------------------------------------
// Session methods
// ---------------------------------------------------------------------------

impl Session {
    /// Discover connected Tactrix OpenPort 2.0 devices and KKL serial ports.
    pub fn list_alphaghost_adapters(&self) -> Vec<AlphaGhostAdapterInfo> {
        let mut out = Vec::new();
        for dev in alphaghost::list_openport_devices() {
            out.push(AlphaGhostAdapterInfo {
                kind: AlphaGhostAdapterKind::OpenPort2,
                device: dev.clone(),
                label: format!("Tactrix OpenPort 2.0 ({dev})"),
            });
        }
        for port in alphaghost::list_kkl_ports() {
            let detail = match (&port.manufacturer, &port.product) {
                (Some(m), Some(p)) if !m.is_empty() && !p.is_empty() => format!("{m} {p}"),
                (_, Some(p)) if !p.is_empty() => p.clone(),
                (Some(m), _) if !m.is_empty() => m.clone(),
                _ => "KKL Serial".to_string(),
            };
            out.push(AlphaGhostAdapterInfo {
                kind: AlphaGhostAdapterKind::Kkl,
                device: port.name.clone(),
                label: format!("{} — {detail}", port.name),
            });
        }
        out
    }

    /// Read battery voltage in Volts from an OpenPort 2.0 adapter (`None` for KKL/TCP/sim).
    pub async fn probe_alphaghost_voltage(
        &self,
        transport: AlphaGhostTransportKind,
    ) -> SessionResult<Option<f32>> {
        match transport {
            AlphaGhostTransportKind::OpenPort2 { device, .. } => {
                // If already connected over OpenPort 2.0, read from the active handle to avoid PortBusy.
                let active_op = {
                    let guard = self.alphaghost.lock().await;
                    guard
                        .active
                        .as_ref()
                        .and_then(|a| a.openport2.clone())
                        .or_else(|| guard.pending.as_ref().and_then(|p| p.openport2.clone()))
                };
                if let Some(op) = active_op {
                    let matches_device = device
                        .as_deref()
                        .map(|d| op.device_path() == d)
                        .unwrap_or(true);
                    if matches_device {
                        let v = tokio::task::spawn_blocking(move || op.read_voltage(BATTERY_PIN))
                            .await
                            .map_err(|e| format!("Voltage probe task failed: {e}"))?
                            .map_err(|e| e.to_string())?;
                        return Ok(Some(v as f32));
                    }
                }

                let v = tokio::task::spawn_blocking(move || -> Result<f64, AlphaGhostError> {
                    let op = OpenPort2::open(device.as_deref(), false)?;
                    let volts = op.read_voltage(BATTERY_PIN)?;
                    op.close();
                    Ok(volts)
                })
                .await
                .map_err(|e| format!("Voltage probe task failed: {e}"))?
                .map_err(|e| e.to_string())?;
                Ok(Some(v as f32))
            }
            AlphaGhostTransportKind::Kkl { .. }
            | AlphaGhostTransportKind::Tcp { .. }
            | AlphaGhostTransportKind::NativeSim => Ok(None),
        }
    }

    /// Connect to an alphaGhost ECU via OpenPort 2.0, KKL serial, or TCP bridge.
    ///
    /// Native K-line transports (`OpenPort2`, `Kkl`) are gated by
    /// `settings.alphaghost_native_enabled`; TCP bridge is not gated.
    pub async fn connect_alphaghost(
        &self,
        request: AlphaGhostConnectRequest,
    ) -> SessionResult<AlphaGhostConnectOutcome> {
        let is_native_kline = matches!(
            request.transport,
            AlphaGhostTransportKind::OpenPort2 { .. } | AlphaGhostTransportKind::Kkl { .. }
        );
        if is_native_kline && !self.load_settings().alphaghost_native_enabled {
            return Err(SessionError::failed(
                "alphaGhost native K-line transport is disabled in settings (enable alphaghost_native_enabled to use OpenPort 2.0 or KKL)",
            ));
        }

        let target_hint = request.target_hint.clone();
        let transport = request.transport.clone();
        let is_virtual_baud = matches!(transport, AlphaGhostTransportKind::Tcp { .. });
        let adapter_kind = match &transport {
            AlphaGhostTransportKind::OpenPort2 { .. } => AlphaGhostAdapterKind::OpenPort2,
            AlphaGhostTransportKind::Kkl { .. } => AlphaGhostAdapterKind::Kkl,
            AlphaGhostTransportKind::Tcp { .. } => AlphaGhostAdapterKind::Tcp,
            AlphaGhostTransportKind::NativeSim => AlphaGhostAdapterKind::NativeSim,
        };

        let OpenedPhysicalLink {
            link,
            openport2,
            profile,
            signature,
        } =
            tokio::task::spawn_blocking(move || open_physical_link(&transport, target_hint.as_deref()))
                .await
                .map_err(|e| SessionError::failed(format!("Connect task failed: {e}")))??;

        self.begin_alphaghost_handshake(
            link,
            openport2,
            profile,
            signature,
            adapter_kind,
            request.preferred_baud,
            is_virtual_baud,
        )
        .await
    }

    /// Connect over an already-open [`CommunicationChannel`] (TCP bridge or `native_sim`/tests).
    /// Not gated by `alphaghost_native_enabled`.
    pub async fn connect_alphaghost_with_channel(
        &self,
        request: AlphaGhostConnectRequest,
        mut channel: Box<dyn CommunicationChannel>,
    ) -> SessionResult<AlphaGhostConnectOutcome> {
        let adapter_kind = match &request.transport {
            AlphaGhostTransportKind::OpenPort2 { .. } => AlphaGhostAdapterKind::OpenPort2,
            AlphaGhostTransportKind::Kkl { .. } => AlphaGhostAdapterKind::Kkl,
            AlphaGhostTransportKind::Tcp { .. } => AlphaGhostAdapterKind::Tcp,
            AlphaGhostTransportKind::NativeSim => AlphaGhostAdapterKind::NativeSim,
        };
        let explicit_profile = resolve_profile_hint(request.target_hint.as_deref());
        let signature = read_signature_framed(channel.as_mut())?;
        let profile = profile_for_signature(&signature)
            .or(explicit_profile)
            .ok_or_else(|| {
                SessionError::failed(format!(
                    "Connected ECU signature '{signature}' is not a supported alphaGhost target"
                ))
            })?;
        let virtual_baud = request
            .preferred_baud
            .filter(|b| profile.switchable_bauds.contains(b))
            .unwrap_or(profile.preferred_baud);
        let backend = ChannelKlineBackend::new(channel, virtual_baud);
        let link = AlphaGhostLink::new(profile, Box::new(backend));

        self.begin_alphaghost_handshake(
            link,
            None,
            profile,
            signature,
            adapter_kind,
            request.preferred_baud,
            true,
        )
        .await
    }

    /// Connect using a pre-constructed [`AlphaGhostLink`] (used for scripted K-line tests).
    pub async fn connect_alphaghost_with_link(
        &self,
        request: AlphaGhostConnectRequest,
        mut link: AlphaGhostLink,
        openport2: Option<Arc<OpenPort2>>,
    ) -> SessionResult<AlphaGhostConnectOutcome> {
        let adapter_kind = match &request.transport {
            AlphaGhostTransportKind::OpenPort2 { .. } => AlphaGhostAdapterKind::OpenPort2,
            AlphaGhostTransportKind::Kkl { .. } => AlphaGhostAdapterKind::Kkl,
            AlphaGhostTransportKind::Tcp { .. } => AlphaGhostAdapterKind::Tcp,
            AlphaGhostTransportKind::NativeSim => AlphaGhostAdapterKind::NativeSim,
        };
        let is_native_kline = matches!(
            request.transport,
            AlphaGhostTransportKind::OpenPort2 { .. } | AlphaGhostTransportKind::Kkl { .. }
        );
        if is_native_kline && !self.load_settings().alphaghost_native_enabled {
            return Err(SessionError::failed(
                "alphaGhost native K-line transport is disabled in settings (enable alphaghost_native_enabled to use OpenPort 2.0 or KKL)",
            ));
        }

        let signature = read_signature_framed(&mut link)?;
        let profile = profile_for_signature(&signature)
            .or_else(|| resolve_profile_hint(request.target_hint.as_deref()))
            .unwrap_or_else(|| link.profile());

        self.begin_alphaghost_handshake(
            link,
            openport2,
            profile,
            signature,
            adapter_kind,
            request.preferred_baud,
            false,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn begin_alphaghost_handshake(
        &self,
        link: AlphaGhostLink,
        openport2: Option<Arc<OpenPort2>>,
        profile: &'static TargetProfile,
        signature: String,
        adapter_kind: AlphaGhostAdapterKind,
        preferred_baud_override: Option<u32>,
        is_virtual_baud: bool,
    ) -> SessionResult<AlphaGhostConnectOutcome> {
        if EcuType::detect(&signature, None) != EcuType::AlphaGhost {
            return Err(SessionError::failed(format!(
                "Connected ECU signature '{signature}' is not an alphaGhost firmware"
            )));
        }

        // Check loaded INI pepper BEFORE querying ~K or attempting login.
        let pepper_bytes = {
            let def_guard = self.definition.lock().await;
            def_guard.as_ref().and_then(|d| d.alphaghost_auth_pepper)
        };
        let Some(pepper_raw) = pepper_bytes else {
            return Err(SessionError::failed(
                "Load the INI that matches this firmware build",
            ));
        };
        let pepper = Pepper::new(pepper_raw);
        let env = extract_env_from_signature(&signature, profile);
        let preferred_baud = preferred_baud_override
            .filter(|b| profile.switchable_bauds.contains(b))
            .unwrap_or(profile.preferred_baud);

        let shared_link = Arc::new(StdMutex::new(link));
        let seed_res = {
            let link_clone = Arc::clone(&shared_link);
            tokio::task::spawn_blocking(move || {
                let mut guard = link_clone.lock().unwrap_or_else(|e| e.into_inner());
                auth::get_seed(&mut *guard)
            })
            .await
            .map_err(|e| SessionError::failed(format!("Seed query task failed: {e}")))?
        };

        let test_battery_volts = self.alphaghost.lock().await.test_battery_volts_override;
        let pending = PendingAlphaGhostHandshake {
            profile,
            signature,
            env,
            pepper,
            adapter_kind,
            openport2,
            link: shared_link,
            preferred_baud,
            is_virtual_baud,
            attempts_left: MAX_AUTH_ATTEMPTS,
            awaiting_unprotected_confirm: false,
            test_battery_volts,
        };

        match seed_res {
            Ok(info) if info.unlocked => {
                self.finish_alphaghost_connect(pending, None, false).await
            }
            Ok(info) => {
                let target = profile.key.to_string();
                let mut ag = self.alphaghost.lock().await;
                ag.pending = Some(pending);
                drop(ag);
                self.host.emit(Event::AlphaGhostAuthRequired {
                    target: target.clone(),
                    proto_ver: info.proto_ver,
                    attempts_left: MAX_AUTH_ATTEMPTS,
                });
                Ok(AlphaGhostConnectOutcome::AuthRequired {
                    target,
                    proto_ver: info.proto_ver,
                    attempts_left: MAX_AUTH_ATTEMPTS,
                })
            }
            Err(AuthError::OldFirmware) => {
                if profile.allow_unprotected {
                    self.finish_alphaghost_connect(pending, None, false).await
                } else {
                    let target = profile.key.to_string();
                    let mut pending = pending;
                    pending.awaiting_unprotected_confirm = true;
                    let mut ag = self.alphaghost.lock().await;
                    ag.pending = Some(pending);
                    drop(ag);
                    self.host.emit(Event::AlphaGhostAuthUnprotectedPrompt {
                        target: target.clone(),
                    });
                    Ok(AlphaGhostConnectOutcome::UnprotectedPrompt { target })
                }
            }
            Err(AuthError::LockedOut) => {
                self.host.emit(Event::AlphaGhostAuthLockedOut);
                Err(SessionError::failed(AuthError::LockedOut.to_string()))
            }
            Err(e) => Err(SessionError::failed(e.to_string())),
        }
    }

    /// Submit a password for a pending alphaGhost login (or post-outage relogin failure).
    /// Never logs `password` or any derived key.
    pub async fn submit_alphaghost_password(
        &self,
        password: String,
        remember: bool,
    ) -> SessionResult<AlphaGhostConnectOutcome> {
        enum AuthTarget {
            Pending {
                link: Arc<StdMutex<AlphaGhostLink>>,
                pepper: Pepper,
                wait_delay: Duration,
            },
            Relogin {
                link: Arc<StdMutex<AlphaGhostLink>>,
                pepper: Pepper,
                wait_delay: Duration,
            },
        }

        let target = {
            let ag = self.alphaghost.lock().await;
            if let Some(p) = ag.pending.as_ref() {
                if p.awaiting_unprotected_confirm {
                    return Err(SessionError::failed(
                        "Pending connection is awaiting unprotected confirmation, not a password",
                    ));
                }
                AuthTarget::Pending {
                    link: Arc::clone(&p.link),
                    pepper: p.pepper,
                    wait_delay: ag.wait_retry_delay,
                }
            } else if let Some(a) = ag.active.as_ref().filter(|a| a.relogin_required) {
                AuthTarget::Relogin {
                    link: Arc::clone(&a.link),
                    pepper: a.pepper,
                    wait_delay: ag.wait_retry_delay,
                }
            } else {
                return Err(SessionError::failed(
                    "No pending alphaGhost authentication request",
                ));
            }
        };

        let (link_arc, pepper, wait_delay, is_relogin) = match target {
            AuthTarget::Pending {
                link,
                pepper,
                wait_delay,
            } => (link, pepper, wait_delay, false),
            AuthTarget::Relogin {
                link,
                pepper,
                wait_delay,
            } => (link, pepper, wait_delay, true),
        };

        let pw_for_blocking = password.clone();
        let login_res = tokio::task::spawn_blocking(move || {
            let mut guard = link_arc.lock().unwrap_or_else(|e| e.into_inner());
            login_with_single_wait_retry(&mut guard, &pw_for_blocking, &pepper, wait_delay)
        })
        .await
        .map_err(|e| SessionError::failed(format!("Auth task failed: {e}")))?;

        match login_res {
            Ok(_outcome) => {
                if password == auth::DEFAULT_PASSWORD {
                    self.host.emit(Event::AlphaGhostDefaultPasswordInUse);
                }
                if !is_relogin {
                    let pending = {
                        let mut ag = self.alphaghost.lock().await;
                        ag.pending.take().ok_or_else(|| {
                            SessionError::failed("Pending alphaGhost connection disappeared")
                        })?
                    };
                    let mut remembered_in_keychain = false;
                    if remember && save_ecu_password(&pending.env, &password).is_ok() {
                        remembered_in_keychain = true;
                    }
                    self.finish_alphaghost_connect(pending, Some(password), remembered_in_keychain)
                        .await
                } else {
                    {
                        let mut ag = self.alphaghost.lock().await;
                        if let Some(active) = ag.active.as_mut() {
                            active.supervisor.set_credentials(password.clone(), pepper);
                            active.relogin_required = false;
                            active.relogin_attempts_left = MAX_AUTH_ATTEMPTS;
                            if remember && save_ecu_password(&active.env, &password).is_ok() {
                                active.remembered_in_keychain = true;
                            }
                        }
                    }
                    let outcome = self.recover_alphaghost_link().await?;
                    let ag = self.alphaghost.lock().await;
                    let active = ag.active.as_ref().ok_or_else(|| {
                        SessionError::failed("Active alphaGhost connection disappeared")
                    })?;
                    let baud = match outcome {
                        RecoveryOutcome::Connected { baud } => baud,
                        _ => active.preferred_baud,
                    };
                    Ok(AlphaGhostConnectOutcome::Connected {
                        signature: active.signature.clone(),
                        target: active.profile.key.to_string(),
                        env: active.env.clone(),
                        baud,
                        mismatch_info: None,
                    })
                }
            }
            Err(AuthError::WrongPassword) => {
                let (attempts_left, warning) = {
                    let mut ag = self.alphaghost.lock().await;
                    let slot = if is_relogin {
                        ag.active
                            .as_mut()
                            .map(|a| &mut a.relogin_attempts_left)
                    } else {
                        ag.pending.as_mut().map(|p| &mut p.attempts_left)
                    };
                    let left = if let Some(counter) = slot {
                        *counter = counter.saturating_sub(1);
                        *counter
                    } else {
                        0
                    };
                    let warn = if left == 1 {
                        Some("One try left before lockout".to_string())
                    } else {
                        None
                    };
                    if left == 0 && !is_relogin {
                        ag.pending = None;
                    }
                    (left, warn)
                };
                if attempts_left == 0 {
                    self.host.emit(Event::AlphaGhostAuthLockedOut);
                    return Err(SessionError::failed(AuthError::LockedOut.to_string()));
                }
                self.host.emit(Event::AlphaGhostAuthFailed {
                    attempts_left,
                    warning,
                });
                Err(SessionError::failed(AuthError::WrongPassword.to_string()))
            }
            Err(AuthError::LockedOut) => {
                {
                    let mut ag = self.alphaghost.lock().await;
                    if is_relogin {
                        if let Some(a) = ag.active.as_mut() {
                            a.relogin_attempts_left = 0;
                        }
                    } else {
                        ag.pending = None;
                    }
                }
                self.host.emit(Event::AlphaGhostAuthLockedOut);
                Err(SessionError::failed(AuthError::LockedOut.to_string()))
            }
            Err(e) => Err(SessionError::failed(e.to_string())),
        }
    }

    /// Cancel a pending alphaGhost authentication or unprotected-ECU prompt.
    pub async fn cancel_alphaghost_auth(&self) -> SessionResult<()> {
        let mut ag = self.alphaghost.lock().await;
        if let Some(pending) = ag.pending.take() {
            if let Some(op) = pending.openport2 {
                op.close();
            }
        }
        Ok(())
    }

    /// Confirm proceeding with an unprotected (`~K` -> `0x83`) alphaGhost ECU.
    pub async fn confirm_alphaghost_unprotected(&self) -> SessionResult<AlphaGhostConnectOutcome> {
        let pending = {
            let mut ag = self.alphaghost.lock().await;
            let Some(p) = ag.pending.take() else {
                return Err(SessionError::failed(
                    "No pending alphaGhost connection awaiting unprotected confirmation",
                ));
            };
            if !p.awaiting_unprotected_confirm {
                ag.pending = Some(p);
                return Err(SessionError::failed(
                    "Pending alphaGhost connection requires password authentication",
                ));
            }
            p
        };
        self.finish_alphaghost_connect(pending, None, false).await
    }

    async fn finish_alphaghost_connect(
        &self,
        pending: PendingAlphaGhostHandshake,
        password: Option<String>,
        remembered_in_keychain: bool,
    ) -> SessionResult<AlphaGhostConnectOutcome> {
        let mut supervisor = LinkSupervisor::new(pending.profile);
        supervisor.set_preferred_baud(pending.preferred_baud);
        if let Some(pw) = password {
            supervisor.set_credentials(pw, pending.pepper);
        }

        let active_baud = if !pending.is_virtual_baud {
            let link_arc = Arc::clone(&pending.link);
            let target_baud = pending.preferred_baud;
            let (sup, baud) = tokio::task::spawn_blocking(move || {
                let mut guard = link_arc.lock().unwrap_or_else(|e| e.into_inner());
                let b = supervisor.switch_speed(&mut guard, target_baud)?;
                Ok::<_, AlphaGhostError>((supervisor, b))
            })
            .await
            .map_err(|e| SessionError::failed(format!("Speed switch task failed: {e}")))?
            .map_err(|e| SessionError::failed(e.to_string()))?;
            supervisor = sup;
            baud
        } else {
            pending.preferred_baud
        };

        let (protocol_settings, endianness, expected_sig, expected_prefix, page_sizes) = {
            let def_guard = self.definition.lock().await;
            match def_guard.as_ref() {
                Some(def) => {
                    let mut protocol = def.protocol.clone();
                    if !def.query_command.is_empty() {
                        protocol.query_command = def.query_command.clone();
                    }
                    (
                        Some(protocol),
                        def.endianness,
                        Some(def.signature.clone()),
                        def.signature_prefix.clone(),
                        def.page_sizes.clone(),
                    )
                }
                None => (None, pending.profile.endianness, None, None, Vec::new()),
            }
        };

        let mismatch_info = if let Some(ref expected) = expected_sig {
            let match_type = compare_signatures_with_prefix(
                &pending.signature,
                expected,
                expected_prefix.as_deref(),
            );
            if match_type != SignatureMatchType::Exact {
                let matching_inis =
                    crate::signature::find_matching_inis_from_state(self, &pending.signature).await;
                let current_ini_path = self.load_settings().last_ini_path;
                let info = SignatureMismatchInfo {
                    ecu_signature: pending.signature.clone(),
                    ini_signature: expected.clone(),
                    match_type,
                    current_ini_path,
                    matching_inis,
                };
                self.host.emit(Event::SignatureMismatch(info.clone()));
                Some(info)
            } else {
                None
            }
        } else {
            None
        };

        let _transition = self.connection_transition.lock().await;
        let generation = self.connection_generation.load(Ordering::SeqCst);

        let shared_channel = SharedAlphaGhostChannel::new(Arc::clone(&pending.link));
        let cfg = ConnectionConfig {
            connection_type: ConnectionType::Serial,
            baud_rate: active_baud,
            ..Default::default()
        };
        let mut conn = match protocol_settings {
            Some(p) => Connection::with_protocol(cfg, p, endianness),
            None => Connection::new(cfg),
        };
        conn.set_ecu_type(EcuType::AlphaGhost);
        conn.connect_with_channel(Box::new(shared_channel))
            .map_err(|e| SessionError::failed(format!("Connection handshake failed: {e}")))?;

        // Read page 0 (when defined in INI) to seed TuneCache and LinkSupervisor CRC baseline.
        let mut page0_bytes = None;
        if page_sizes.first().copied().unwrap_or(0) > 0 {
            let data = conn
                .read_page(0)
                .map_err(|e| SessionError::failed(format!("Failed to read ECU page 0: {e}")))?;
            supervisor.set_local_page_bytes(&data);
            page0_bytes = Some(data);
        }

        if let Some(ref data) = page0_bytes {
            {
                let mut cache_guard = self.tune_cache.lock().await;
                if cache_guard.is_none() {
                    if let Some(def) = self.definition.lock().await.as_ref() {
                        *cache_guard = Some(TuneCache::from_definition(def));
                    }
                }
                if let Some(cache) = cache_guard.as_mut() {
                    cache.load_page(0, data.clone());
                }
            }
            {
                let mut tune_guard = self.current_tune.lock().await;
                let tune = tune_guard
                    .get_or_insert_with(|| TuneFile::new(&pending.signature));
                tune.pages.insert(0, data.clone());
            }
        }

        set_ecu_cancel_handle(conn.cancel_handle());
        {
            let mut conn_guard = self.connection.lock().await;
            if self.connection_generation.load(Ordering::SeqCst) != generation {
                conn.disconnect();
                return Err(SessionError::failed("Connection was cancelled by disconnect"));
            }
            *conn_guard = Some(conn);
        }

        let signature_out = pending.signature.clone();
        let target_out = pending.profile.key.to_string();
        let env_out = pending.env.clone();

        {
            let mut ag = self.alphaghost.lock().await;
            ag.active = Some(AlphaGhostActiveLink {
                profile: pending.profile,
                signature: pending.signature,
                env: pending.env,
                pepper: pending.pepper,
                adapter_kind: pending.adapter_kind,
                openport2: pending.openport2,
                link: pending.link,
                supervisor,
                preferred_baud: pending.preferred_baud,
                ram_only_dirty: false,
                remembered_in_keychain,
                relogin_required: false,
                relogin_attempts_left: MAX_AUTH_ATTEMPTS,
                reverted: None,
                local_page_snapshot: page0_bytes,
                test_battery_volts: pending.test_battery_volts,
            });
        }

        Ok(AlphaGhostConnectOutcome::Connected {
            signature: signature_out,
            target: target_out,
            env: env_out,
            baud: active_baud,
            mismatch_info,
        })
    }

    /// Disconnect an active alphaGhost session and clear all link/auth state.
    pub async fn disconnect_alphaghost(&self) -> SessionResult<()> {
        let _transition = self.connection_transition.lock().await;
        self.connection_generation.fetch_add(1, Ordering::SeqCst);
        {
            let mut conn_guard = self.connection.lock().await;
            if let Some(conn) = conn_guard.as_mut() {
                conn.disconnect();
            }
            *conn_guard = None;
            clear_ecu_cancel_handle();
        }
        let mut ag = self.alphaghost.lock().await;
        ag.pending = None;
        if let Some(active) = ag.active.take() {
            if let Some(op) = active.openport2 {
                op.close();
            }
        }
        Ok(())
    }

    /// Read live engine RPM using the loaded INI's `rpm` / `RPMValue` output channel
    /// (never hardcoded offset 14).
    pub async fn read_live_rpm_via_ini(&self) -> SessionResult<f64> {
        let (def_clone, rpm_channel_name) = {
            let def_guard = self.definition.lock().await;
            let def = def_guard
                .as_ref()
                .ok_or_else(|| SessionError::failed("No ECU INI definition loaded"))?;
            let ch_name = resolve_rpm_channel_name(def).ok_or_else(|| {
                SessionError::failed("Loaded INI does not define an RPM output channel")
            })?;
            (def.clone(), ch_name)
        };

        let raw_rt = {
            let mut conn_guard = self.connection.lock().await;
            let conn = conn_guard
                .as_mut()
                .ok_or_else(|| SessionError::failed("Not connected to ECU"))?;
            conn.get_realtime_data()
                .map_err(|e| SessionError::failed(format!("Failed to read realtime data: {e}")))?
        };

        let values = Evaluator::new(&def_clone).process(&raw_rt, &def_clone);
        let rpm = values.get(&rpm_channel_name).copied().ok_or_else(|| {
            SessionError::failed(format!(
                "Failed to decode RPM from INI output channel '{rpm_channel_name}'"
            ))
        })?;
        Ok(rpm)
    }

    /// Change the ECU password (`~K 0x03`). Checks live RPM == 0 via the loaded INI's
    /// RPM channel, maps `0x95` (`EngineRunning`) to `"Stop the engine first"`, and
    /// updates in-memory credentials & remembered keychain entry on success.
    /// Never logs `old_pw` or `new_pw`.
    pub async fn change_alphaghost_password(
        &self,
        old_pw: String,
        new_pw: String,
    ) -> SessionResult<()> {
        auth::check_password(&new_pw).map_err(|e| SessionError::failed(e.to_string()))?;

        let (link_arc, pepper) = {
            let ag = self.alphaghost.lock().await;
            let active = ag
                .active
                .as_ref()
                .ok_or_else(|| SessionError::failed("Not connected to an alphaGhost ECU"))?;
            (Arc::clone(&active.link), active.pepper)
        };

        let rpm = self.read_live_rpm_via_ini().await?;
        if rpm != 0.0 {
            return Err(SessionError::failed("Stop the engine first"));
        }

        let new_salt = generate_random_salt();
        let old_pw_owned = old_pw.clone();
        let new_pw_owned = new_pw.clone();
        let res = tokio::task::spawn_blocking(move || {
            let mut guard = link_arc.lock().unwrap_or_else(|e| e.into_inner());
            auth::change_password(&mut *guard, &old_pw_owned, &new_pw_owned, &pepper, &new_salt)
        })
        .await
        .map_err(|e| SessionError::failed(format!("Password change task failed: {e}")))?;

        match res {
            Ok(()) => {
                let mut ag = self.alphaghost.lock().await;
                if let Some(active) = ag.active.as_mut() {
                    active.supervisor.set_credentials(new_pw.clone(), pepper);
                    let has_keychain_entry =
                        active.remembered_in_keychain || load_ecu_password(&active.env).is_some();
                    if has_keychain_entry && save_ecu_password(&active.env, &new_pw).is_ok() {
                        active.remembered_in_keychain = true;
                    }
                }
                if new_pw == auth::DEFAULT_PASSWORD {
                    self.host.emit(Event::AlphaGhostDefaultPasswordInUse);
                }
                Ok(())
            }
            Err(AuthError::EngineRunning) => Err(SessionError::failed("Stop the engine first")),
            Err(e) => Err(SessionError::failed(e.to_string())),
        }
    }

    /// Burn page `page` to ECU RAM/flash and emit `AlphaGhostTuneStorageState`
    /// (`ram_only: true`) for targets whose persistent save goes through `Kernel` / `Loader`.
    pub async fn burn_alphaghost(&self, page: u8) -> SessionResult<()> {
        {
            let mut conn_guard = self.connection.lock().await;
            let conn = conn_guard
                .as_mut()
                .ok_or_else(|| SessionError::failed("Not connected to ECU"))?;
            conn.burn(BurnParams { can_id: 0, page })
                .map_err(|e| SessionError::failed(format!("Burn failed: {e}")))?;
        }
        self.note_alphaghost_burn_succeeded().await
    }

    /// Update alphaGhost storage state and local CRC baseline after a `B` burn succeeds.
    pub async fn note_alphaghost_burn_succeeded(&self) -> SessionResult<()> {
        let page0 = {
            let cache_guard = self.tune_cache.lock().await;
            cache_guard
                .as_ref()
                .and_then(|c| c.get_page(0).map(|s| s.to_vec()))
        };

        let event_to_emit = {
            let mut ag = self.alphaghost.lock().await;
            let Some(active) = ag.active.as_mut() else {
                return Ok(());
            };
            if let Some(ref p0) = page0 {
                active.supervisor.set_local_page_bytes(p0);
                active.local_page_snapshot = Some(p0.clone());
            }
            match active.profile.tune_save_via {
                TuneSaveVia::Kernel | TuneSaveVia::Loader => {
                    active.ram_only_dirty = true;
                    Some(Event::AlphaGhostTuneStorageState {
                        ram_only: true,
                        status_text: "In ECU RAM — not saved to ECU storage".to_string(),
                    })
                }
                TuneSaveVia::FirmwareSelf => {
                    active.ram_only_dirty = false;
                    Some(Event::AlphaGhostTuneStorageState {
                        ram_only: false,
                        status_text: "Saved to ECU storage".to_string(),
                    })
                }
                TuneSaveVia::None => None,
            }
        };

        if let Some(ev) = event_to_emit {
            self.host.emit(ev);
        }
        Ok(())
    }

    /// Minimum realtime polling interval in ms if the active alphaGhost target caps
    /// realtime frequency (e.g. `100` ms for 10 Hz on `mitsu_h8539`).
    pub async fn alphaghost_realtime_interval_ms(&self) -> Option<u64> {
        let ag = self.alphaghost.lock().await;
        ag.active
            .as_ref()
            .and_then(|a| a.supervisor.realtime_min_interval())
            .map(|d| d.as_millis().max(1) as u64)
    }

    /// Send a user write immediately if connected, or queue it in `LinkSupervisor`
    /// while `Reconnecting` so recovery replays it in FIFO order after CRC verify.
    /// Returns `Ok(true)` if sent now, `Ok(false)` if held for replay.
    pub async fn queue_or_send_alphaghost_write(
        &self,
        page: u8,
        offset: u16,
        data: &[u8],
    ) -> SessionResult<bool> {
        let held = {
            let mut ag = self.alphaghost.lock().await;
            let active = ag
                .active
                .as_mut()
                .ok_or_else(|| SessionError::failed("Not connected to an alphaGhost ECU"))?;
            let payload =
                encode_write_payload(active.profile.endianness, page as u16, offset, data);
            active.supervisor.hold_write_if_reconnecting(payload).is_ok()
        };

        if held {
            if let Some(cache) = self.tune_cache.lock().await.as_mut() {
                let _ = cache.write_bytes(page, offset, data);
            }
            return Ok(false);
        }

        {
            let mut conn_guard = self.connection.lock().await;
            let conn = conn_guard
                .as_mut()
                .ok_or_else(|| SessionError::failed("Not connected to ECU"))?;
            conn.write_memory(WriteMemoryParams {
                can_id: 0,
                page,
                offset,
                data: data.to_vec(),
            })
            .map_err(|e| SessionError::failed(format!("Write failed: {e}")))?;
        }

        if let Some(cache) = self.tune_cache.lock().await.as_mut() {
            let _ = cache.write_bytes(page, offset, data);
            if let Some(p0) = cache.get_page(0).map(|s| s.to_vec()) {
                let mut ag = self.alphaghost.lock().await;
                if let Some(active) = ag.active.as_mut() {
                    active.supervisor.set_local_page_bytes(&p0);
                    active.local_page_snapshot = Some(p0);
                }
            }
        }
        Ok(true)
    }

    /// Run one supervised realtime poll (honoring H8 10 Hz rate cap and outage
    /// detection). Triggers recovery automatically if `0x90` (`RC_LOCKED`) or an
    /// outage timeout occurs.
    pub async fn poll_alphaghost_realtime(&self) -> SessionResult<Vec<u8>> {
        let wait = {
            let mut ag = self.alphaghost.lock().await;
            let active = ag
                .active
                .as_mut()
                .ok_or_else(|| SessionError::failed("Not connected to an alphaGhost ECU"))?;
            let w = active.supervisor.realtime_wait_needed(Instant::now());
            if w.is_zero() {
                active.supervisor.note_realtime_sent(Instant::now());
            }
            w
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
            let mut ag = self.alphaghost.lock().await;
            if let Some(active) = ag.active.as_mut() {
                active.supervisor.note_realtime_sent(Instant::now());
            }
        }

        let rt_res = {
            let mut conn_guard = self.connection.lock().await;
            let conn = conn_guard
                .as_mut()
                .ok_or_else(|| SessionError::failed("Not connected to ECU"))?;
            conn.get_realtime_data()
        };

        match rt_res {
            Ok(bytes) => {
                let mut ag = self.alphaghost.lock().await;
                if let Some(active) = ag.active.as_mut() {
                    active.supervisor.note_ecu_rx(Some(0x00), Instant::now());
                }
                Ok(bytes)
            }
            Err(ProtocolError::EcuStatusError { code, message }) => {
                let need_recover = {
                    let mut ag = self.alphaghost.lock().await;
                    ag.active
                        .as_mut()
                        .map(|a| a.supervisor.note_ecu_rx(Some(code), Instant::now()))
                        .unwrap_or(false)
                };
                if need_recover {
                    let _ = self.recover_alphaghost_link().await;
                }
                Err(SessionError::failed(format!(
                    "ECU status 0x{code:02x}: {message}"
                )))
            }
            Err(e) => {
                let need_recover = {
                    let mut ag = self.alphaghost.lock().await;
                    if let Some(active) = ag.active.as_mut() {
                        if active.supervisor.check_outage(Instant::now()) {
                            true
                        } else if matches!(e, ProtocolError::ProtocolError(_)) {
                            // `Connection::get_realtime_data` reports a 1-byte `0x90`
                            // RC_LOCKED reply as an OCH length mismatch; probe `~K 0x01`
                            // so locked ECUs enter recovery immediately.
                            let link_arc = Arc::clone(&active.link);
                            let unlocked = tokio::task::spawn_blocking(move || {
                                let mut guard = link_arc.lock().unwrap_or_else(|e| e.into_inner());
                                auth::get_seed(&mut *guard).map(|s| s.unlocked)
                            })
                            .await
                            .ok()
                            .and_then(|r| r.ok());
                            if unlocked == Some(false) {
                                active
                                    .supervisor
                                    .note_ecu_rx(Some(auth::RC_LOCKED), Instant::now())
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                };
                if need_recover {
                    let _ = self.recover_alphaghost_link().await;
                }
                Err(SessionError::failed(e.to_string()))
            }
        }
    }

    /// Run one keepalive / speed-switch-retry supervisor tick.
    pub async fn alphaghost_keepalive_tick(&self) -> SessionResult<bool> {
        let mut ag = self.alphaghost.lock().await;
        let Some(active) = ag.active.as_mut() else {
            return Ok(false);
        };
        let now = Instant::now();
        let link_arc = Arc::clone(&active.link);
        let current_baud = link_arc.lock().unwrap_or_else(|e| e.into_inner()).baud();

        if active.supervisor.should_retry_speed_switch(current_baud, now) {
            let mut link_guard = link_arc.lock().unwrap_or_else(|e| e.into_inner());
            let _ = active
                .supervisor
                .switch_speed(&mut link_guard, active.preferred_baud);
        }

        let sent = {
            let mut link_guard = link_arc.lock().unwrap_or_else(|e| e.into_inner());
            active
                .supervisor
                .poll_keepalive(&mut link_guard, Instant::now())
                .map_err(|e| SessionError::failed(e.to_string()))?
        };
        let became_reconnecting = matches!(active.supervisor.state(), LinkState::Reconnecting);
        drop(ag);

        if became_reconnecting {
            let _ = self.recover_alphaghost_link().await?;
        }
        Ok(sent)
    }

    /// Run the link supervisor outage recovery sequence:
    /// emit `AlphaGhostReconnecting` -> `LinkSupervisor::recover` (locate ->
    /// auto-relogin -> baud restore -> flat-page CRC check -> replay held writes).
    pub async fn recover_alphaghost_link(&self) -> SessionResult<RecoveryOutcome> {
        self.host.emit(Event::AlphaGhostReconnecting);

        // Extract link and run blocking recover without holding the tokio mutex across spawn_blocking.
        let (link_arc, mut supervisor, profile_key) = {
            let mut ag = self.alphaghost.lock().await;
            let active = ag
                .active
                .as_mut()
                .ok_or_else(|| SessionError::failed("Not connected to an alphaGhost ECU"))?;
            // Move supervisor out temporarily using a placeholder, then restore after recover.
            let mut tmp = LinkSupervisor::new(active.profile);
            std::mem::swap(&mut tmp, &mut active.supervisor);
            (Arc::clone(&active.link), tmp, active.profile.key)
        };

        let recover_res = tokio::task::spawn_blocking(move || {
            let mut link_guard = link_arc.lock().unwrap_or_else(|e| e.into_inner());
            let outcome = supervisor.recover(&mut link_guard);
            (supervisor, outcome)
        })
        .await
        .map_err(|e| SessionError::failed(format!("Recovery task failed: {e}")))?;

        let (supervisor, outcome_res) = recover_res;
        let outcome = match outcome_res {
            Ok(o) => o,
            Err(e) => {
                let mut ag = self.alphaghost.lock().await;
                if let Some(active) = ag.active.as_mut() {
                    active.supervisor = supervisor;
                }
                return Err(SessionError::failed(e.to_string()));
            }
        };

        let post_event = {
            let mut ag = self.alphaghost.lock().await;
            let active = ag
                .active
                .as_mut()
                .ok_or_else(|| SessionError::failed("Active alphaGhost state missing"))?;
            active.supervisor = supervisor;
            match outcome {
                RecoveryOutcome::Connected { .. } => {
                    active.relogin_required = false;
                    active.reverted = None;
                    None
                }
                RecoveryOutcome::ReloginFailed => {
                    active.relogin_required = true;
                    active.relogin_attempts_left = MAX_AUTH_ATTEMPTS;
                    let proto_ver = {
                        let mut link_guard =
                            active.link.lock().unwrap_or_else(|e| e.into_inner());
                        auth::get_seed(&mut *link_guard)
                            .map(|s| s.proto_ver)
                            .unwrap_or(1)
                    };
                    Some(Event::AlphaGhostAuthRequired {
                        target: profile_key.to_string(),
                        proto_ver,
                        attempts_left: MAX_AUTH_ATTEMPTS,
                    })
                }
                RecoveryOutcome::TuneReverted {
                    ecu_crc,
                    local_crc,
                } => {
                    active.reverted = Some((ecu_crc, local_crc));
                    Some(Event::AlphaGhostTuneReverted {
                        ecu_crc,
                        local_crc,
                    })
                }
            }
        };

        if let Some(ev) = post_event {
            self.host.emit(ev);
        } else if matches!(outcome, RecoveryOutcome::Connected { .. }) {
            // Refresh local CRC snapshot after any held writes were replayed.
            let page0 = {
                let mut conn_guard = self.connection.lock().await;
                if let Some(conn) = conn_guard.as_mut() {
                    conn.read_page(0).ok()
                } else {
                    None
                }
            };
            if let Some(p0) = page0 {
                if let Some(cache) = self.tune_cache.lock().await.as_mut() {
                    cache.load_page(0, p0.clone());
                }
                let mut ag = self.alphaghost.lock().await;
                if let Some(active) = ag.active.as_mut() {
                    active.supervisor.set_local_page_bytes(&p0);
                    active.local_page_snapshot = Some(p0);
                }
            }
        }

        Ok(outcome)
    }

    /// Resolve a `TuneReverted` condition detected during outage recovery.
    ///
    /// - `resend_local == true`: reads current ECU page 0, writes differing byte
    ///   ranges with `C` (`write_memory`), burns (`B`), replays any held writes,
    ///   and updates storage status.
    /// - `resend_local == false`: re-reads ECU page 0 into `TuneCache`,
    ///   `current_tune`, and the supervisor CRC baseline without touching the ECU.
    pub async fn resolve_alphaghost_tune_revert(&self, resend_local: bool) -> SessionResult<()> {
        let (profile, local_bytes, pending_writes, link_arc, preferred_baud) = {
            let mut ag = self.alphaghost.lock().await;
            let active = ag
                .active
                .as_mut()
                .ok_or_else(|| SessionError::failed("Not connected to an alphaGhost ECU"))?;
            let local = if let Some(cache) = self.tune_cache.lock().await.as_ref() {
                cache.get_page(0).map(|s| s.to_vec())
            } else {
                None
            }
            .or_else(|| active.local_page_snapshot.clone());

            let held = active.supervisor.take_pending_writes();
            (
                active.profile,
                local,
                held,
                Arc::clone(&active.link),
                active.preferred_baud,
            )
        };

        let ecu_bytes = {
            let mut conn_guard = self.connection.lock().await;
            let conn = conn_guard
                .as_mut()
                .ok_or_else(|| SessionError::failed("Not connected to ECU"))?;
            conn.read_page(0)
                .map_err(|e| SessionError::failed(format!("Failed to read ECU page 0: {e}")))?
        };

        if !resend_local {
            {
                let mut cache_guard = self.tune_cache.lock().await;
                if let Some(cache) = cache_guard.as_mut() {
                    cache.load_page(0, ecu_bytes.clone());
                }
            }
            {
                let mut tune_guard = self.current_tune.lock().await;
                if let Some(tune) = tune_guard.as_mut() {
                    tune.pages.insert(0, ecu_bytes.clone());
                }
            }
            *self.tune_modified.lock().await = false;

            {
                let mut ag = self.alphaghost.lock().await;
                if let Some(active) = ag.active.as_mut() {
                    active.supervisor.set_local_page_bytes(&ecu_bytes);
                    active.local_page_snapshot = Some(ecu_bytes);
                    active.reverted = None;
                    active.ram_only_dirty = false;
                    let mut link_guard = active.link.lock().unwrap_or_else(|e| e.into_inner());
                    let _ = active.supervisor.switch_speed(&mut link_guard, preferred_baud);
                }
            }
            self.host.emit(Event::TuneLoaded(TuneSource::Project));
            self.host.emit(Event::AlphaGhostTuneStorageState {
                ram_only: false,
                status_text: "Saved to ECU storage".to_string(),
            });
            return Ok(());
        }

        let local = local_bytes.ok_or_else(|| {
            SessionError::failed("No local tune page available to resend to ECU")
        })?;
        let chunk_limit = profile.max_frame.saturating_sub(16).max(16);
        let diff_ranges = compute_diff_ranges(&ecu_bytes, &local, chunk_limit);

        {
            let mut conn_guard = self.connection.lock().await;
            let conn = conn_guard
                .as_mut()
                .ok_or_else(|| SessionError::failed("Not connected to ECU"))?;
            for (offset, slice) in diff_ranges {
                conn.write_memory(WriteMemoryParams {
                    can_id: 0,
                    page: 0,
                    offset,
                    data: slice,
                })
                .map_err(|e| SessionError::failed(format!("Failed to resend tune range: {e}")))?;
            }
            conn.burn(BurnParams { can_id: 0, page: 0 })
                .map_err(|e| SessionError::failed(format!("Failed to burn resent tune: {e}")))?;
        }

        if !pending_writes.is_empty() {
            let link_clone = Arc::clone(&link_arc);
            tokio::task::spawn_blocking(move || -> Result<(), AlphaGhostError> {
                let mut link_guard = link_clone.lock().unwrap_or_else(|e| e.into_inner());
                for payload in pending_writes {
                    let (rc, _) =
                        exchange_framed_on_channel(&mut *link_guard, &payload, FRAMED_EXCHANGE_TIMEOUT)?;
                    if rc != 0x00 {
                        return Err(AlphaGhostError::Protocol(format!(
                            "replayed write returned error 0x{rc:02x}"
                        )));
                    }
                }
                Ok(())
            })
            .await
            .map_err(|e| SessionError::failed(format!("Replay task failed: {e}")))?
            .map_err(|e| SessionError::failed(e.to_string()))?;
        }

        // Refresh baseline from ECU (reflects resent local + any replayed held writes).
        let final_page0 = {
            let mut conn_guard = self.connection.lock().await;
            if let Some(conn) = conn_guard.as_mut() {
                conn.read_page(0).unwrap_or(local)
            } else {
                local
            }
        };

        {
            let mut ag = self.alphaghost.lock().await;
            if let Some(active) = ag.active.as_mut() {
                active.supervisor.set_local_page_bytes(&final_page0);
                active.local_page_snapshot = Some(final_page0);
                active.reverted = None;
                let mut link_guard = active.link.lock().unwrap_or_else(|e| e.into_inner());
                let _ = active.supervisor.switch_speed(&mut link_guard, preferred_baud);
            }
        }

        self.note_alphaghost_burn_succeeded().await
    }

    /// Persist RAM tune changes to non-volatile ECU storage (`Save Tune`).
    ///
    /// Gated on:
    /// - Connected + `EcuType::AlphaGhost`
    /// - Engine stopped (`RPM == 0` via the loaded INI's `rpm`/`RPMValue` channel)
    /// - OpenPort 2.0 adapter with battery >= 11.0 V (for `Kernel` / `Loader`), OR
    ///   `FirmwareSelf` (SH7052 Eclipse). KKL is rejected.
    pub async fn save_alphaghost_tune(&self, vpp_confirmed: bool) -> SessionResult<()> {
        let (profile, adapter_kind, openport2, link_arc, preferred_baud, test_battery_volts) = {
            let conn_guard = self.connection.lock().await;
            let conn = conn_guard
                .as_ref()
                .ok_or_else(|| SessionError::failed("Not connected to ECU"))?;
            if conn.ecu_type() != EcuType::AlphaGhost {
                return Err(SessionError::failed(
                    "Save Tune is only supported for alphaGhost ECUs",
                ));
            }
            drop(conn_guard);

            let ag = self.alphaghost.lock().await;
            let active = ag
                .active
                .as_ref()
                .ok_or_else(|| SessionError::failed("Not connected to an alphaGhost ECU"))?;
            (
                active.profile,
                active.adapter_kind,
                active.openport2.clone(),
                Arc::clone(&active.link),
                active.preferred_baud,
                active
                    .test_battery_volts
                    .or(ag.test_battery_volts_override),
            )
        };

        match profile.tune_save_via {
            TuneSaveVia::None => {
                return Err(SessionError::failed(format!(
                    "Target '{}' does not support host-driven tune save",
                    profile.key
                )));
            }
            TuneSaveVia::Kernel | TuneSaveVia::Loader => {
                if adapter_kind != AlphaGhostAdapterKind::OpenPort2 {
                    return Err(SessionError::failed(
                        "Save Tune requires an OpenPort 2.0 adapter",
                    ));
                }
            }
            TuneSaveVia::FirmwareSelf => {}
        }

        // Check live RPM == 0 via INI output channel (NOT hardcoded offset 14).
        let rpm = self.read_live_rpm_via_ini().await?;
        if rpm != 0.0 {
            return Err(SessionError::failed(format!(
                "Stop the engine before saving tune ({rpm:.0} RPM)"
            )));
        }

        if matches!(
            profile.tune_save_via,
            TuneSaveVia::Kernel | TuneSaveVia::Loader
        ) {
            let volts = if let Some(v) = test_battery_volts {
                Some(v)
            } else if let Some(ref op) = openport2 {
                let op_clone = Arc::clone(op);
                let v = tokio::task::spawn_blocking(move || op_clone.read_voltage(BATTERY_PIN))
                    .await
                    .map_err(|e| SessionError::failed(format!("Voltage check failed: {e}")))?
                    .map_err(|e| SessionError::failed(e.to_string()))?;
                Some(v)
            } else {
                None
            };

            if let Some(v) = volts {
                if v < mitsu_boot::MIN_BATTERY_VOLTS {
                    return Err(SessionError::failed(format!(
                        "Battery voltage {v:.1} V is below minimum {:.1} V required for Save Tune",
                        mitsu_boot::MIN_BATTERY_VOLTS
                    )));
                }
            } else {
                return Err(SessionError::failed(
                    "Save Tune requires an OpenPort 2.0 adapter",
                ));
            }
        }

        self.host.emit(Event::AlphaGhostSaveTuneProgress {
            stage: "prepare".to_string(),
            percent: 10,
            message: "Preparing tune slot in ECU RAM...".to_string(),
        });

        let link_for_prepare = Arc::clone(&link_arc);
        let prepared = tokio::task::spawn_blocking(move || {
            let mut guard = link_for_prepare.lock().unwrap_or_else(|e| e.into_inner());
            tune_slot::prepare_tune_slot(&mut *guard, profile, true)
        })
        .await
        .map_err(|e| SessionError::failed(format!("Tune slot prepare task failed: {e}")))?
        .map_err(|e| SessionError::failed(e.to_string()))?;

        let slot_data = match prepared {
            SaveTunePrepared::FirmwareSelfSaved | SaveTunePrepared::NothingToSave => {
                self.host.emit(Event::AlphaGhostSaveTuneProgress {
                    stage: "complete".to_string(),
                    percent: 100,
                    message: "Saved to ECU storage".to_string(),
                });
                {
                    let mut ag = self.alphaghost.lock().await;
                    if let Some(active) = ag.active.as_mut() {
                        active.ram_only_dirty = false;
                    }
                }
                self.host.emit(Event::AlphaGhostTuneStorageState {
                    ram_only: false,
                    status_text: "Saved to ECU storage".to_string(),
                });
                return Ok(());
            }
            SaveTunePrepared::Ready(data) => data,
        };

        let op = openport2.ok_or_else(|| {
            SessionError::failed("Save Tune requires an OpenPort 2.0 adapter")
        })?;
        let settings = self.load_settings();
        let kernel_override = settings
            .alphaghost_sh7055_kernel_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let loader_override = settings
            .alphaghost_h8_loader_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);

        self.host.emit(Event::AlphaGhostSaveTuneProgress {
            stage: "flash".to_string(),
            percent: 45,
            message: "Writing tune slot to ECU storage...".to_string(),
        });

        let op_for_boot = Arc::clone(&op);
        let save_via = profile.tune_save_via;
        tokio::task::spawn_blocking(move || -> Result<(), SessionError> {
            let mut boot_port = OpenPortBootPort::new(&op_for_boot);
            match save_via {
                TuneSaveVia::Kernel => {
                    mitsu_boot::write_tune_slot(
                        &mut boot_port,
                        slot_data.info.address,
                        &slot_data.data,
                        preferred_baud,
                        kernel_override.as_deref(),
                        mitsu_boot::FEPS_MV,
                    )
                    .map_err(|e| SessionError::failed(e.to_string()))?;
                }
                TuneSaveVia::Loader => {
                    h8_loader::write_tune_slot(
                        &mut boot_port,
                        vpp_confirmed,
                        preferred_baud,
                        &slot_data.data,
                        loader_override.as_deref(),
                    )
                    .map_err(|e| SessionError::failed(e.to_string()))?;
                }
                _ => {}
            }
            Ok(())
        })
        .await
        .map_err(|e| SessionError::failed(format!("Flash task failed: {e}")))??;

        self.host.emit(Event::AlphaGhostSaveTuneProgress {
            stage: "reconnect".to_string(),
            percent: 80,
            message: "Waiting for ECU reset and reconnecting...".to_string(),
        });

        tokio::time::sleep(SAVE_TUNE_REBOOT_WAIT).await;

        let link_for_reopen = Arc::clone(&link_arc);
        let op_for_reopen = Arc::clone(&op);
        tokio::task::spawn_blocking(move || -> Result<(), AlphaGhostError> {
            let mut backend = OpenPortKlineBackend::from_arc(op_for_reopen, profile.start_baud)?;
            backend.set_turnaround(Duration::from_millis(
                profile.turnaround_for_baud(profile.start_baud),
            ));
            let fresh_link = AlphaGhostLink::new(profile, Box::new(backend));
            let mut guard = link_for_reopen.lock().unwrap_or_else(|e| e.into_inner());
            *guard = fresh_link;
            Ok(())
        })
        .await
        .map_err(|e| SessionError::failed(format!("Reconnect task failed: {e}")))?
        .map_err(|e| SessionError::failed(e.to_string()))?;

        self.recover_alphaghost_link().await?;

        {
            let mut ag = self.alphaghost.lock().await;
            if let Some(active) = ag.active.as_mut() {
                active.ram_only_dirty = false;
            }
        }
        self.host.emit(Event::AlphaGhostSaveTuneProgress {
            stage: "complete".to_string(),
            percent: 100,
            message: "Saved to ECU storage".to_string(),
        });
        self.host.emit(Event::AlphaGhostTuneStorageState {
            ram_only: false,
            status_text: "Saved to ECU storage".to_string(),
        });
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Test helpers (available in crate tests and `test-support` feature)
    // -----------------------------------------------------------------------

    #[cfg(any(test, feature = "test-support"))]
    pub async fn set_alphaghost_test_timings(&self, wait_retry_delay: Duration) {
        let mut ag = self.alphaghost.lock().await;
        ag.wait_retry_delay = wait_retry_delay;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn set_alphaghost_test_battery_volts(&self, volts: Option<f64>) {
        let mut ag = self.alphaghost.lock().await;
        ag.test_battery_volts_override = volts;
        if let Some(active) = ag.active.as_mut() {
            active.test_battery_volts = volts;
        }
    }
}

// ---------------------------------------------------------------------------
// Comprehensive unit tests using Session::for_test() and RecordingHost
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::RecordingHost;
    use libretune_core::protocol::alphaghost::profiles::{
        MITSU_H8539, SH7052_ECLIPSE, SH7055, SIMK41,
    };
    use std::collections::VecDeque;

    const TEST_PEPPER_HEX: &str = "000102030405060708090a0b0c0d0e0f";
    const TEST_PEPPER: Pepper =
        Pepper::new([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
    const TEST_SEED: [u8; 8] = [0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7, 0xA8];
    const TEST_SALT: [u8; 4] = [0x11, 0x22, 0x33, 0x44];

    fn make_test_ini(sig: &str, with_pepper: bool, rpm_offset: u16, page_size: u16) -> EcuDefinition {
        let pepper_line = if with_pepper {
            format!(";@alphaGhost.authPepper = {TEST_PEPPER_HEX}\n")
        } else {
            String::new()
        };
        let ini = format!(
            r#"
{pepper_line}[MegaTune]
signature = "{sig}"
queryCommand = "S"

[Constants]
endianness = big
nPages = 1
pageSize = {page_size}
pageIdentifier = "\x00\x00"
pageReadCommand = "R%2i%2o%2c"
pageValueWrite = "C%2i%2o%2c%v"
pageChunkWrite = "C%2i%2o%2c%v"
burnCommand = "B%2i"
crc32CheckCommand = "k%2i%2o%2c"
blockingFactor = 251
messageEnvelopeFormat = msEnvelope_1.0
delayAfterPortOpen = 0
pageActivationDelay = 0
dummy = scalar, U08, 0, "", 1, 0, 0, 255, 0

[OutputChannels]
ochGetCommand = "O%2o%2c"
ochBlockSize = 32
rpm = scalar, U16, {rpm_offset}, "rpm", 1.000, 0.000
"#
        );
        EcuDefinition::from_str(&ini).expect("test INI should parse")
    }

    #[derive(Clone)]
    struct MockEcuState {
        signature: String,
        proto_ver: u8,
        old_firmware: bool,
        unlocked: bool,
        locked_out: bool,
        password: String,
        pepper: Pepper,
        failed_attempts: u8,
        wait_responses_left: u8,
        page0: Vec<u8>,
        rt_block: Vec<u8>,
        lock_on_next_rt: bool,
        revert_to_page0: Option<Vec<u8>>,
        burn_count: usize,
        tx_commands: Vec<Vec<u8>>,
        tune_save_self: bool,
    }

    impl MockEcuState {
        fn new(signature: &str, password: &str, page_size: usize) -> Self {
            Self {
                signature: signature.to_string(),
                proto_ver: 0x01,
                old_firmware: false,
                unlocked: false,
                locked_out: false,
                password: password.to_string(),
                pepper: TEST_PEPPER,
                failed_attempts: 0,
                wait_responses_left: 0,
                page0: vec![0x11; page_size],
                rt_block: vec![0u8; 32],
                lock_on_next_rt: false,
                revert_to_page0: None,
                burn_count: 0,
                tx_commands: Vec::new(),
                tune_save_self: false,
            }
        }

        fn handle_payload(&mut self, payload: &[u8]) -> Vec<u8> {
            self.tx_commands.push(payload.to_vec());
            if payload == b"S" {
                let mut rep = vec![0x00];
                rep.extend_from_slice(self.signature.as_bytes());
                return rep;
            }
            if payload == b"F" {
                return b"\x00001".to_vec();
            }
            if payload == b"~K\x01" {
                if self.old_firmware {
                    return vec![auth::RC_UNKNOWN];
                }
                if self.locked_out {
                    return vec![auth::RC_LOCKOUT];
                }
                let mut rep = vec![0x00, self.proto_ver, u8::from(self.unlocked)];
                rep.extend_from_slice(&TEST_SEED);
                rep.extend_from_slice(&TEST_SALT);
                return rep;
            }
            if payload.starts_with(b"~K\x02") && payload.len() == 11 {
                if self.locked_out {
                    return vec![auth::RC_LOCKOUT];
                }
                if self.wait_responses_left > 0 {
                    self.wait_responses_left -= 1;
                    return vec![auth::RC_WAIT];
                }
                let key = auth::derive_key(&self.password, &TEST_SALT, &self.pepper);
                let expected = auth::login_response(&key, &TEST_SEED, self.proto_ver);
                if payload[3..11] == expected {
                    self.unlocked = true;
                    self.failed_attempts = 0;
                    return vec![0x00];
                } else {
                    self.failed_attempts += 1;
                    if self.failed_attempts >= 3 {
                        self.locked_out = true;
                        return vec![auth::RC_LOCKOUT];
                    }
                    return vec![auth::RC_DENIED];
                }
            }
            if payload.starts_with(b"~K\x03") && payload.len() == 23 {
                // Check RPM at offset 14 or configured rt_block: in mock we accept if unlocked,
                // unless caller set any non-zero bytes in rt_block for EngineRunning simulation.
                if !self.unlocked {
                    return vec![auth::RC_LOCKED];
                }
                if self.rt_block.iter().any(|&b| b != 0) {
                    return vec![auth::RC_ENGINE];
                }
                return vec![0x00];
            }
            if payload.starts_with(b"O") && payload.len() == 5 {
                if self.lock_on_next_rt {
                    self.lock_on_next_rt = false;
                    self.unlocked = false;
                    if let Some(reverted) = self.revert_to_page0.take() {
                        self.page0 = reverted;
                    }
                    return vec![auth::RC_LOCKED];
                }
                let off = u16::from_be_bytes([payload[1], payload[2]]) as usize;
                let len = u16::from_be_bytes([payload[3], payload[4]]) as usize;
                let mut rep = vec![0x00];
                let end = (off + len).min(self.rt_block.len());
                if off < end {
                    rep.extend_from_slice(&self.rt_block[off..end]);
                }
                return rep;
            }
            if payload.starts_with(b"R") && payload.len() == 7 {
                let off = u16::from_be_bytes([payload[3], payload[4]]) as usize;
                let len = u16::from_be_bytes([payload[5], payload[6]]) as usize;
                let mut rep = vec![0x00];
                let end = (off + len).min(self.page0.len());
                if off < end {
                    rep.extend_from_slice(&self.page0[off..end]);
                }
                return rep;
            }
            if payload.starts_with(b"C") && payload.len() >= 7 {
                let off = u16::from_be_bytes([payload[3], payload[4]]) as usize;
                let len = u16::from_be_bytes([payload[5], payload[6]]) as usize;
                let data = &payload[7..];
                let copy_len = len.min(data.len()).min(self.page0.len().saturating_sub(off));
                self.page0[off..off + copy_len].copy_from_slice(&data[..copy_len]);
                return vec![0x00];
            }
            if payload.starts_with(b"B") {
                self.burn_count += 1;
                return vec![0x00];
            }
            if payload.starts_with(b"k") && payload.len() == 7 {
                let len = u16::from_be_bytes([payload[5], payload[6]]) as usize;
                let slice = &self.page0[..len.min(self.page0.len())];
                let crc = crc32_compute(slice);
                let mut rep = vec![0x00];
                rep.extend_from_slice(&crc.to_be_bytes());
                return rep;
            }
            if payload == tune_slot::CMD_SAVE_TUNE {
                return vec![0x00];
            }
            if payload == b"~Y\x01" {
                if self.tune_save_self {
                    return vec![0x83];
                }
                return vec![0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            }
            vec![0x00]
        }
    }

    fn crc32_compute(data: &[u8]) -> u32 {
        // Packet::to_bytes appends the raw CRC-32 of the payload (unlike Packet::new().crc).
        let framed = Packet::new(data.to_vec()).to_bytes();
        let n = framed.len();
        u32::from_be_bytes([framed[n - 4], framed[n - 3], framed[n - 2], framed[n - 1]])
    }

    struct MockEcuChannel {
        ecu: Arc<StdMutex<MockEcuState>>,
        rx_buf: VecDeque<u8>,
        tx_buf: Vec<u8>,
    }

    impl MockEcuChannel {
        fn new(ecu: Arc<StdMutex<MockEcuState>>) -> Self {
            Self {
                ecu,
                rx_buf: VecDeque::new(),
                tx_buf: Vec::new(),
            }
        }
    }

    impl Read for MockEcuChannel {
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

    impl Write for MockEcuChannel {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.tx_buf.extend_from_slice(buf);
            if self.tx_buf.len() >= 6 {
                let len = u16::from_be_bytes([self.tx_buf[0], self.tx_buf[1]]) as usize;
                if self.tx_buf.len() >= 2 + len + 4 {
                    let frame: Vec<u8> = self.tx_buf.drain(..2 + len + 4).collect();
                    let pkt = Packet::from_bytes(&frame)
                        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
                    let reply_payload = self
                        .ecu
                        .lock()
                        .unwrap()
                        .handle_payload(&pkt.payload);
                    let reply_frame = Packet::new(reply_payload).to_bytes();
                    self.rx_buf.extend(reply_frame);
                }
            }
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl CommunicationChannel for MockEcuChannel {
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

    struct MockKlineBackend {
        ecu: Arc<StdMutex<MockEcuState>>,
        rx_buf: VecDeque<u8>,
        tx_buf: Vec<u8>,
        host_baud: u32,
    }

    impl MockKlineBackend {
        fn new(ecu: Arc<StdMutex<MockEcuState>>, host_baud: u32) -> Self {
            Self {
                ecu,
                rx_buf: VecDeque::new(),
                tx_buf: Vec::new(),
                host_baud,
            }
        }
    }

    impl KlineBackend for MockKlineBackend {
        fn baud(&self) -> u32 {
            self.host_baud
        }
        fn set_baud(&mut self, baud: u32) -> Result<(), AlphaGhostError> {
            self.host_baud = baud;
            Ok(())
        }
        fn write_bytes(&mut self, data: &[u8]) -> Result<(), AlphaGhostError> {
            self.tx_buf.extend_from_slice(data);
            if self.tx_buf.len() >= 6 {
                let len = u16::from_be_bytes([self.tx_buf[0], self.tx_buf[1]]) as usize;
                if self.tx_buf.len() >= 2 + len + 4 {
                    let frame: Vec<u8> = self.tx_buf.drain(..2 + len + 4).collect();
                    let pkt = Packet::from_bytes(&frame)
                        .map_err(|e| AlphaGhostError::Protocol(e.to_string()))?;
                    let reply_payload = self
                        .ecu
                        .lock()
                        .unwrap()
                        .handle_payload(&pkt.payload);
                    let reply_frame = Packet::new(reply_payload).to_bytes();
                    self.rx_buf.extend(reply_frame);
                }
            }
            Ok(())
        }
        fn read_bytes(&mut self, _timeout: Duration) -> Result<Vec<u8>, AlphaGhostError> {
            Ok(self.rx_buf.drain(..).collect())
        }
        fn bytes_available(&mut self) -> Result<usize, AlphaGhostError> {
            Ok(self.rx_buf.len())
        }
        fn clear_rx(&mut self) -> Result<(), AlphaGhostError> {
            self.rx_buf.clear();
            Ok(())
        }
    }

    #[tokio::test]
    async fn native_kline_is_gated_by_settings_default_false() {
        let session = Session::for_test();
        assert!(!session.load_settings().alphaghost_native_enabled);

        for transport in [
            AlphaGhostTransportKind::OpenPort2 {
                device: None,
                auto_reconnect: true,
            },
            AlphaGhostTransportKind::Kkl {
                device: "/dev/ttyUSB0".into(),
            },
        ] {
            let err = session
                .connect_alphaghost(AlphaGhostConnectRequest {
                    transport,
                    target_hint: None,
                    preferred_baud: None,
                })
                .await
                .expect_err("native transport must be gated when alphaghost_native_enabled is false");
            assert!(
                err.to_string().contains("alphaghost_native_enabled"),
                "unexpected error: {err}"
            );
        }
    }

    #[tokio::test]
    async fn missing_pepper_in_ini_rejects_without_attempting_login() {
        let sig = "alphaGhost.gamma.2026.12.06.sh7055.2930920473";
        let host = RecordingHost::new();
        let session = Session::new(Arc::clone(&host) as Arc<dyn crate::Host>);
        *session.definition.lock().await = Some(make_test_ini(sig, false, 14, 64));

        let ecu = Arc::new(StdMutex::new(MockEcuState::new(sig, "secret12", 64)));
        let ch = Box::new(MockEcuChannel::new(Arc::clone(&ecu)));

        let err = session
            .connect_alphaghost_with_channel(
                AlphaGhostConnectRequest {
                    transport: AlphaGhostTransportKind::NativeSim,
                    target_hint: None,
                    preferred_baud: None,
                },
                ch,
            )
            .await
            .expect_err("missing authPepper must fail");
        assert_eq!(
            err.to_string(),
            "Load the INI that matches this firmware build"
        );
        // Ensure no ~K login frames were sent.
        let txs = &ecu.lock().unwrap().tx_commands;
        assert!(
            !txs.iter().any(|c| c.starts_with(b"~K")),
            "must not send ~K when pepper is missing: {txs:?}"
        );
        assert!(host.events().is_empty());
    }

    #[tokio::test]
    async fn auth_wrong_password_warning_lockout_and_success_with_default_password() {
        let sig = "alphaGhost.gamma.2026.12.06.sh7055.2930920473";
        let host = RecordingHost::new();
        let session = Session::new(Arc::clone(&host) as Arc<dyn crate::Host>);
        *session.definition.lock().await = Some(make_test_ini(sig, true, 14, 64));

        // 1) Wrong password -> 2 attempts left -> 2nd wrong password warning -> 3rd lockout
        let ecu = Arc::new(StdMutex::new(MockEcuState::new(sig, "secret12", 64)));
        let outcome = session
            .connect_alphaghost_with_channel(
                AlphaGhostConnectRequest {
                    transport: AlphaGhostTransportKind::NativeSim,
                    target_hint: None,
                    preferred_baud: None,
                },
                Box::new(MockEcuChannel::new(Arc::clone(&ecu))),
            )
            .await
            .unwrap();
        assert_eq!(
            outcome,
            AlphaGhostConnectOutcome::AuthRequired {
                target: "sh7055".into(),
                proto_ver: 1,
                attempts_left: 3,
            }
        );

        let e1 = session
            .submit_alphaghost_password("wrong1".into(), false)
            .await
            .unwrap_err();
        assert!(e1.to_string().contains("Wrong ECU password"));

        let e2 = session
            .submit_alphaghost_password("wrong2".into(), false)
            .await
            .unwrap_err();
        assert!(e2.to_string().contains("Wrong ECU password"));

        let e3 = session
            .submit_alphaghost_password("wrong3".into(), false)
            .await
            .unwrap_err();
        assert!(e3.to_string().contains("locked out"));

        let events = host.events();
        assert!(events.contains(&Event::AlphaGhostAuthRequired {
            target: "sh7055".into(),
            proto_ver: 1,
            attempts_left: 3,
        }));
        assert!(events.contains(&Event::AlphaGhostAuthFailed {
            attempts_left: 2,
            warning: None,
        }));
        assert!(events.contains(&Event::AlphaGhostAuthFailed {
            attempts_left: 1,
            warning: Some("One try left before lockout".into()),
        }));
        assert!(events.contains(&Event::AlphaGhostAuthLockedOut));

        // 2) Success with default password "alphax" emits AlphaGhostDefaultPasswordInUse
        let host2 = RecordingHost::new();
        let session2 = Session::new(Arc::clone(&host2) as Arc<dyn crate::Host>);
        *session2.definition.lock().await = Some(make_test_ini(sig, true, 14, 64));
        let ecu2 = Arc::new(StdMutex::new(MockEcuState::new(sig, "alphax", 64)));
        session2
            .connect_alphaghost_with_channel(
                AlphaGhostConnectRequest {
                    transport: AlphaGhostTransportKind::NativeSim,
                    target_hint: None,
                    preferred_baud: None,
                },
                Box::new(MockEcuChannel::new(Arc::clone(&ecu2))),
            )
            .await
            .unwrap();
        let ok_res = session2
            .submit_alphaghost_password("alphax".into(), false)
            .await
            .unwrap();
        assert!(matches!(ok_res, AlphaGhostConnectOutcome::Connected { .. }));
        assert!(host2
            .events()
            .contains(&Event::AlphaGhostDefaultPasswordInUse));
    }

    #[tokio::test]
    async fn wait_0x94_retries_after_delay_and_succeeds() {
        let sig = "alphaGhost.gamma.2026.12.06.sh7055.2930920473";
        let session = Session::for_test();
        session.set_alphaghost_test_timings(Duration::ZERO).await;
        *session.definition.lock().await = Some(make_test_ini(sig, true, 14, 64));

        let mut st = MockEcuState::new(sig, "secret12", 64);
        // auth::login loops 3x on RC_WAIT, so 3 WAITs exhaust auth::login and trigger our single retry.
        st.wait_responses_left = 3;
        let ecu = Arc::new(StdMutex::new(st));

        session
            .connect_alphaghost_with_channel(
                AlphaGhostConnectRequest {
                    transport: AlphaGhostTransportKind::NativeSim,
                    target_hint: None,
                    preferred_baud: None,
                },
                Box::new(MockEcuChannel::new(Arc::clone(&ecu))),
            )
            .await
            .unwrap();

        let outcome = session
            .submit_alphaghost_password("secret12".into(), false)
            .await
            .expect("retry after Wait should succeed");
        assert!(matches!(outcome, AlphaGhostConnectOutcome::Connected { .. }));
    }

    #[tokio::test]
    async fn unprotected_c167_continues_automatically_while_sh7055_prompts() {
        // C167 allows unprotected
        let c167_sig = "alphaGhost.gamma.2026.12.06.c167_simk41.999999";
        let host = RecordingHost::new();
        let session = Session::new(Arc::clone(&host) as Arc<dyn crate::Host>);
        *session.definition.lock().await = Some(make_test_ini(c167_sig, true, 14, 64));
        let mut st_c167 = MockEcuState::new(c167_sig, "alphax", 64);
        st_c167.old_firmware = true;
        let outcome = session
            .connect_alphaghost_with_channel(
                AlphaGhostConnectRequest {
                    transport: AlphaGhostTransportKind::NativeSim,
                    target_hint: None,
                    preferred_baud: None,
                },
                Box::new(MockEcuChannel::new(Arc::new(StdMutex::new(st_c167)))),
            )
            .await
            .unwrap();
        assert!(matches!(
            outcome,
            AlphaGhostConnectOutcome::Connected { ref target, .. } if target == "simk41"
        ));
        assert!(!host
            .events()
            .iter()
            .any(|e| matches!(e, Event::AlphaGhostAuthUnprotectedPrompt { .. })));

        // SH7055 prompts user confirmation on 0x83
        let sh_sig = "alphaGhost.gamma.2026.12.06.sh7055.2930920473";
        let host2 = RecordingHost::new();
        let session2 = Session::new(Arc::clone(&host2) as Arc<dyn crate::Host>);
        *session2.definition.lock().await = Some(make_test_ini(sh_sig, true, 14, 64));
        let mut st_sh = MockEcuState::new(sh_sig, "alphax", 64);
        st_sh.old_firmware = true;
        let outcome2 = session2
            .connect_alphaghost_with_channel(
                AlphaGhostConnectRequest {
                    transport: AlphaGhostTransportKind::NativeSim,
                    target_hint: None,
                    preferred_baud: None,
                },
                Box::new(MockEcuChannel::new(Arc::new(StdMutex::new(st_sh)))),
            )
            .await
            .unwrap();
        assert_eq!(
            outcome2,
            AlphaGhostConnectOutcome::UnprotectedPrompt {
                target: "sh7055".into()
            }
        );
        assert!(host2
            .events()
            .contains(&Event::AlphaGhostAuthUnprotectedPrompt {
                target: "sh7055".into()
            }));

        let confirmed = session2.confirm_alphaghost_unprotected().await.unwrap();
        assert!(matches!(confirmed, AlphaGhostConnectOutcome::Connected { .. }));
    }

    #[tokio::test]
    async fn reconnect_relogin_held_writes_and_tune_reverted_resolution() {
        let sig = "alphaGhost.gamma.2026.12.06.sh7055.2930920473";
        let host = RecordingHost::new();
        let session = Session::new(Arc::clone(&host) as Arc<dyn crate::Host>);
        *session.definition.lock().await = Some(make_test_ini(sig, true, 14, 64));

        let mut st = MockEcuState::new(sig, "secret12", 64);
        st.page0 = vec![0x22; 64];
        let ecu = Arc::new(StdMutex::new(st));

        session
            .connect_alphaghost_with_channel(
                AlphaGhostConnectRequest {
                    transport: AlphaGhostTransportKind::NativeSim,
                    target_hint: None,
                    preferred_baud: None,
                },
                Box::new(MockEcuChannel::new(Arc::clone(&ecu))),
            )
            .await
            .unwrap();
        session
            .submit_alphaghost_password("secret12".into(), false)
            .await
            .unwrap();

        // 1) Normal edit + burn emits ram_only storage state on SH7055
        assert!(session
            .queue_or_send_alphaghost_write(0, 4, &[0x55, 0x66])
            .await
            .unwrap());
        session.burn_alphaghost(0).await.unwrap();
        assert!(host.events().contains(&Event::AlphaGhostTuneStorageState {
            ram_only: true,
            status_text: "In ECU RAM — not saved to ECU storage".into(),
        }));

        // 2) Simulate ECU reset/outage WITHOUT tune revert -> auto-relogin + held write replay
        {
            let mut ag = session.alphaghost.lock().await;
            let active = ag.active.as_mut().unwrap();
            active.supervisor.note_ecu_rx(Some(auth::RC_LOCKED), Instant::now());
            assert_eq!(active.supervisor.state(), LinkState::Reconnecting);
        }
        ecu.lock().unwrap().unlocked = false;
        // Queue write while reconnecting
        let sent_now = session
            .queue_or_send_alphaghost_write(0, 8, &[0x77, 0x88])
            .await
            .unwrap();
        assert!(!sent_now, "write during Reconnecting must be held");

        let outcome = session.recover_alphaghost_link().await.unwrap();
        assert!(matches!(outcome, RecoveryOutcome::Connected { .. }));
        assert_eq!(&ecu.lock().unwrap().page0[8..10], &[0x77, 0x88]);
        assert!(host.events().contains(&Event::AlphaGhostReconnecting));
        // Auto-relogin succeeded silently: no extra AuthRequired event emitted after initial connect.
        assert_eq!(
            host.events()
                .iter()
                .filter(|e| matches!(e, Event::AlphaGhostAuthRequired { .. }))
                .count(),
            1
        );

        // 3) Simulate ECU power-cycle that reverted RAM back to 0x11 -> TuneReverted!
        ecu.lock().unwrap().unlocked = false;
        ecu.lock().unwrap().page0 = vec![0x11; 64];
        let outcome2 = session.recover_alphaghost_link().await.unwrap();
        assert!(matches!(outcome2, RecoveryOutcome::TuneReverted { .. }));
        assert!(host
            .events()
            .iter()
            .any(|e| matches!(e, Event::AlphaGhostTuneReverted { .. })));
        // Must NOT silently overwrite ECU RAM before resolve_alphaghost_tune_revert!
        assert_eq!(ecu.lock().unwrap().page0[4], 0x11);

        // User chooses to resend local tune -> writes differing ranges + burns
        session
            .resolve_alphaghost_tune_revert(true)
            .await
            .unwrap();
        assert_eq!(&ecu.lock().unwrap().page0[4..6], &[0x55, 0x66]);
        assert_eq!(&ecu.lock().unwrap().page0[8..10], &[0x77, 0x88]);
    }

    #[tokio::test]
    async fn save_tune_and_password_change_check_ini_rpm_not_offset_14_and_gate_adapter_and_voltage()
    {
        // Define RPM at offset 20 (NOT offset 14!) to prove INI channel lookup is used.
        let sig = "alphaGhost.gamma.2026.12.06.sh7055.2930920473";
        let host = RecordingHost::new();
        let session = Session::new(Arc::clone(&host) as Arc<dyn crate::Host>);
        *session.definition.lock().await = Some(make_test_ini(sig, true, 20, 64));

        let mut st = MockEcuState::new(sig, "secret12", 64);
        st.unlocked = true;
        // Put 0 at offset 14, and 1200 RPM at offset 20!
        st.rt_block[14..16].copy_from_slice(&0u16.to_be_bytes());
        st.rt_block[20..22].copy_from_slice(&1200u16.to_be_bytes());
        let ecu = Arc::new(StdMutex::new(st));

        // 1) KKL rejected for Save Tune
        session.with_settings(|s| s.alphaghost_native_enabled = true);
        let kkl_link = AlphaGhostLink::new(
            &SH7055,
            Box::new(MockKlineBackend::new(Arc::clone(&ecu), SH7055.start_baud)),
        );
        session
            .connect_alphaghost_with_link(
                AlphaGhostConnectRequest {
                    transport: AlphaGhostTransportKind::Kkl {
                        device: "/dev/ttyUSB0".into(),
                    },
                    target_hint: None,
                    preferred_baud: None,
                },
                kkl_link,
                None,
            )
            .await
            .unwrap();

        let err_kkl = session.save_alphaghost_tune(true).await.unwrap_err();
        assert_eq!(
            err_kkl.to_string(),
            "Save Tune requires an OpenPort 2.0 adapter"
        );

        // 2) change_alphaghost_password rejects running engine using offset 20 (not offset 14!)
        let err_pw_rpm = session
            .change_alphaghost_password("secret12".into(), "newpass99".into())
            .await
            .unwrap_err();
        assert_eq!(err_pw_rpm.to_string(), "Stop the engine first");

        // 3) OpenPort 2.0 with running engine (offset 20) rejected for Save Tune
        let op_link = AlphaGhostLink::new(
            &SH7055,
            Box::new(MockKlineBackend::new(Arc::clone(&ecu), SH7055.start_baud)),
        );
        session
            .connect_alphaghost_with_link(
                AlphaGhostConnectRequest {
                    transport: AlphaGhostTransportKind::OpenPort2 {
                        device: None,
                        auto_reconnect: true,
                    },
                    target_hint: None,
                    preferred_baud: None,
                },
                op_link,
                None,
            )
            .await
            .unwrap();
        session.set_alphaghost_test_battery_volts(Some(12.6)).await;
        let err_save_rpm = session.save_alphaghost_tune(true).await.unwrap_err();
        assert!(
            err_save_rpm.to_string().contains("1200 RPM"),
            "expected RPM error from offset 20, got: {err_save_rpm}"
        );

        // 4) Stop engine, set battery < 11.0 V -> rejected
        ecu.lock().unwrap().rt_block[20..22].copy_from_slice(&0u16.to_be_bytes());
        session.set_alphaghost_test_battery_volts(Some(10.4)).await;
        let err_volts = session.save_alphaghost_tune(true).await.unwrap_err();
        assert!(
            err_volts.to_string().contains("10.4 V") && err_volts.to_string().contains("11.0 V"),
            "expected low battery error, got: {err_volts}"
        );

        // 5) Password change succeeds when RPM == 0
        session
            .change_alphaghost_password("secret12".into(), "newpass99".into())
            .await
            .expect("password change at 0 RPM should succeed");
    }

    #[tokio::test]
    async fn sh7052_firmware_self_save_tune_succeeds_and_h8_caps_realtime_at_10hz() {
        let eclipse_sig = "alphaGhost.gamma.2026.12.06.sh7052_eclipse.2930920473";
        let host = RecordingHost::new();
        let session = Session::new(Arc::clone(&host) as Arc<dyn crate::Host>);
        *session.definition.lock().await = Some(make_test_ini(eclipse_sig, true, 14, 64));

        let mut st = MockEcuState::new(eclipse_sig, "secret12", 64);
        st.unlocked = true;
        st.tune_save_self = true;
        let ecu = Arc::new(StdMutex::new(st));
        session
            .connect_alphaghost_with_channel(
                AlphaGhostConnectRequest {
                    transport: AlphaGhostTransportKind::NativeSim,
                    target_hint: None,
                    preferred_baud: None,
                },
                Box::new(MockEcuChannel::new(Arc::clone(&ecu))),
            )
            .await
            .unwrap();

        session.save_alphaghost_tune(false).await.unwrap();
        assert!(host.events().contains(&Event::AlphaGhostTuneStorageState {
            ram_only: false,
            status_text: "Saved to ECU storage".into(),
        }));

        // H8/539F 10 Hz cap check
        let h8_sig = "alphaGhost.gamma.2026.12.06.mitsu_h8539.123456";
        let session_h8 = Session::for_test();
        *session_h8.definition.lock().await = Some(make_test_ini(h8_sig, true, 14, 64));
        let mut st_h8 = MockEcuState::new(h8_sig, "secret12", 64);
        st_h8.unlocked = true;
        session_h8
            .connect_alphaghost_with_channel(
                AlphaGhostConnectRequest {
                    transport: AlphaGhostTransportKind::NativeSim,
                    target_hint: None,
                    preferred_baud: None,
                },
                Box::new(MockEcuChannel::new(Arc::new(StdMutex::new(st_h8)))),
            )
            .await
            .unwrap();
        assert_eq!(session_h8.alphaghost_realtime_interval_ms().await, Some(100));
        let _ = MITSU_H8539;
        let _ = SH7052_ECLIPSE;
        let _ = SIMK41;
    }

    #[tokio::test]
    async fn relogin_failure_prompts_and_revert_keep_ecu_rereads_and_cancel_clears_pending() {
        let sig = "alphaGhost.gamma.2026.12.06.sh7055.2930920473";
        let host = RecordingHost::new();
        let session = Session::new(Arc::clone(&host) as Arc<dyn crate::Host>);
        // Use RPMValue (like real alphaGhost INIs) at offset 22.
        let ini = format!(
            r#"
;@alphaGhost.authPepper = {TEST_PEPPER_HEX}
[MegaTune]
signature = "{sig}"
queryCommand = "S"

[Constants]
endianness = big
nPages = 1
pageSize = 64
pageIdentifier = "\x00\x00"
pageReadCommand = "R%2i%2o%2c"
pageValueWrite = "C%2i%2o%2c%v"
pageChunkWrite = "C%2i%2o%2c%v"
burnCommand = "B%2i"
blockingFactor = 251
messageEnvelopeFormat = msEnvelope_1.0
delayAfterPortOpen = 0
pageActivationDelay = 0
dummy = scalar, U08, 0, "", 1, 0, 0, 255, 0

[OutputChannels]
ochGetCommand = "O%2o%2c"
ochBlockSize = 32
RPMValue = scalar, U16, 22, "rpm", 1.000, 0.000
"#
        );
        *session.definition.lock().await = Some(EcuDefinition::from_str(&ini).unwrap());

        // 1) Cancel pending auth
        let ecu_cancel = Arc::new(StdMutex::new(MockEcuState::new(sig, "secret12", 64)));
        session
            .connect_alphaghost_with_channel(
                AlphaGhostConnectRequest {
                    transport: AlphaGhostTransportKind::NativeSim,
                    target_hint: None,
                    preferred_baud: None,
                },
                Box::new(MockEcuChannel::new(ecu_cancel)),
            )
            .await
            .unwrap();
        session.cancel_alphaghost_auth().await.unwrap();
        assert!(session
            .submit_alphaghost_password("secret12".into(), false)
            .await
            .is_err());

        // 2) Connect already unlocked (no in-memory password), then ECU locks & reverts -> ReloginFailed
        let mut st = MockEcuState::new(sig, "secret12", 64);
        st.unlocked = true;
        st.page0 = vec![0x33; 64];
        st.rt_block[22..24].copy_from_slice(&0u16.to_be_bytes());
        let ecu = Arc::new(StdMutex::new(st));
        session
            .connect_alphaghost_with_channel(
                AlphaGhostConnectRequest {
                    transport: AlphaGhostTransportKind::NativeSim,
                    target_hint: None,
                    preferred_baud: None,
                },
                Box::new(MockEcuChannel::new(Arc::clone(&ecu))),
            )
            .await
            .unwrap();
        assert_eq!(session.read_live_rpm_via_ini().await.unwrap(), 0.0);

        // Next realtime poll triggers RC_LOCKED (0x90) -> recovery -> ReloginFailed (since no stored pw)
        {
            let mut st_guard = ecu.lock().unwrap();
            st_guard.lock_on_next_rt = true;
            st_guard.revert_to_page0 = Some(vec![0x44; 64]);
        }
        let _rt_err = session.poll_alphaghost_realtime().await.unwrap_err();
        assert!(host.events().contains(&Event::AlphaGhostReconnecting));
        assert!(host.events().contains(&Event::AlphaGhostAuthRequired {
            target: "sh7055".into(),
            proto_ver: 1,
            attempts_left: 3,
        }));

        // User submits password to complete relogin -> detects TuneReverted!
        let _ = session
            .submit_alphaghost_password("secret12".into(), false)
            .await
            .unwrap();
        assert!(host
            .events()
            .iter()
            .any(|e| matches!(e, Event::AlphaGhostTuneReverted { .. })));

        // Keep ECU tune (resend_local = false) -> re-reads ECU page 0 (0x44) into TuneCache
        session.resolve_alphaghost_tune_revert(false).await.unwrap();
        let cache_guard = session.tune_cache.lock().await;
        let p0 = cache_guard.as_ref().unwrap().get_page(0).unwrap();
        assert_eq!(p0[0], 0x44);

        // Voltage probe on KKL/TCP returns None
        assert_eq!(
            session
                .probe_alphaghost_voltage(AlphaGhostTransportKind::Kkl {
                    device: "/dev/ttyUSB0".into()
                })
                .await
                .unwrap(),
            None
        );
    }
}
