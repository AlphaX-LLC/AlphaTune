//! Link supervisor state machine, speed switching, keepalive, rate capping,
//! and outage recovery (`transport.py` + `kline_bridge.py` without realtime
//! cache stand-in).
//!
//! Security invariant: passwords and auth peppers are never logged.

use std::collections::VecDeque;
use std::fmt;
use std::time::{Duration, Instant};

use crate::ini::Endianness;

use super::auth::{self, AuthError, Pepper};
use super::link::{exchange_framed, AlphaGhostLink};
use super::profiles::TargetProfile;
use super::AlphaGhostError;

/// Realtime request unanswered timeout before declaring an ECU outage.
pub const RT_TIMEOUT: Duration = Duration::from_millis(300);

/// Cooldown between attempts to switch back to `preferred_baud` after a failure.
pub const SWITCH_RETRY: Duration = Duration::from_secs(10);

/// Keepalive probe interval at non-default bauds (ECU drops back after ~2 s idle).
pub const KEEPALIVE_INTERVAL: Duration = Duration::from_millis(900);

/// Default recovery grace window while waiting for the ECU to reboot/answer.
pub const RECOVERY_GRACE: Duration = Duration::from_secs(15);

const SPEED_SWITCH_TIMEOUT: Duration = Duration::from_millis(500);
const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_millis(120);
const DEFAULT_IO_TIMEOUT: Duration = Duration::from_secs(2);

/// In-memory credentials held for automatic re-login after ECU power-cycle/brownout.
#[derive(Clone)]
pub struct AuthCredentials {
    pub password: String,
    pub pepper: Pepper,
}

impl fmt::Debug for AuthCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthCredentials")
            .field("password", &"[REDACTED]")
            .field("pepper", &self.pepper)
            .finish()
    }
}

/// Current state of the supervised alphaGhost K-line link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    Connected { baud: u32 },
    Reconnecting,
    ReloginFailed,
    TuneReverted { ecu_crc: u32, local_crc: u32 },
    Disconnected,
}

/// Terminal outcome of [`LinkSupervisor::recover`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryOutcome {
    Connected { baud: u32 },
    ReloginFailed,
    TuneReverted { ecu_crc: u32, local_crc: u32 },
}

/// Supervises an [`AlphaGhostLink`]: baud switching, keepalives, H8 realtime
/// rate limiting, outage recovery with auto-relogin and flat-page CRC check,
/// and held user writes.
pub struct LinkSupervisor {
    profile: &'static TargetProfile,
    state: LinkState,
    preferred_baud: u32,
    credentials: Option<AuthCredentials>,
    local_page_crc: Option<(u16, u32)>,
    last_ecu_rx: Instant,
    last_rt_sent: Option<Instant>,
    pending_rt_since: Option<Instant>,
    next_switch_retry: Option<Instant>,
    pending_writes: VecDeque<Vec<u8>>,
    keepalive_interval: Duration,
    rt_timeout: Duration,
    switch_retry: Duration,
    recovery_grace: Duration,
    probe_timeout: Duration,
}

impl LinkSupervisor {
    pub fn new(profile: &'static TargetProfile) -> Self {
        Self {
            profile,
            state: LinkState::Connected {
                baud: profile.start_baud,
            },
            preferred_baud: profile.preferred_baud,
            credentials: None,
            local_page_crc: None,
            last_ecu_rx: Instant::now(),
            last_rt_sent: None,
            pending_rt_since: None,
            next_switch_retry: None,
            pending_writes: VecDeque::new(),
            keepalive_interval: KEEPALIVE_INTERVAL,
            rt_timeout: RT_TIMEOUT,
            switch_retry: SWITCH_RETRY,
            recovery_grace: RECOVERY_GRACE,
            probe_timeout: DEFAULT_PROBE_TIMEOUT,
        }
    }

    pub fn profile(&self) -> &'static TargetProfile {
        self.profile
    }

    pub fn state(&self) -> LinkState {
        self.state
    }

    pub fn set_preferred_baud(&mut self, baud: u32) {
        self.preferred_baud = baud;
    }

    pub fn set_credentials(&mut self, password: impl Into<String>, pepper: Pepper) {
        self.credentials = Some(AuthCredentials {
            password: password.into(),
            pepper,
        });
    }

    pub fn clear_credentials(&mut self) {
        self.credentials = None;
    }

    pub fn set_local_page_crc(&mut self, page_size: u16, crc: u32) {
        self.local_page_crc = Some((page_size, crc));
    }

    pub fn set_local_page_bytes(&mut self, page: &[u8]) {
        let mut h = crc32fast::Hasher::new();
        h.update(page);
        self.local_page_crc = Some((page.len() as u16, h.finalize()));
    }

    pub fn set_timings(
        &mut self,
        keepalive_interval: Duration,
        rt_timeout: Duration,
        switch_retry: Duration,
        recovery_grace: Duration,
        probe_timeout: Duration,
    ) {
        self.keepalive_interval = keepalive_interval;
        self.rt_timeout = rt_timeout;
        self.switch_retry = switch_retry;
        self.recovery_grace = recovery_grace;
        self.probe_timeout = probe_timeout;
    }

    pub fn next_switch_retry(&self) -> Option<Instant> {
        self.next_switch_retry
    }

    /// Hold a user-initiated write payload while `Reconnecting`, or return
    /// `Err(payload)` when the link is not reconnecting so callers know to send immediately.
    pub fn hold_write_if_reconnecting(&mut self, payload: Vec<u8>) -> Result<(), Vec<u8>> {
        if matches!(self.state, LinkState::Reconnecting) {
            self.pending_writes.push_back(payload);
            Ok(())
        } else {
            Err(payload)
        }
    }

    /// Enqueue a write payload unconditionally (e.g. deferred during outage handling).
    pub fn queue_write(&mut self, payload: Vec<u8>) {
        self.pending_writes.push_back(payload);
    }

    pub fn pending_write_count(&self) -> usize {
        self.pending_writes.len()
    }

    pub fn take_pending_writes(&mut self) -> Vec<Vec<u8>> {
        self.pending_writes.drain(..).collect()
    }

    /// Minimum spacing between realtime polls (`1.0 / max_realtime_hz`), if capped.
    pub fn realtime_min_interval(&self) -> Option<Duration> {
        self.profile
            .max_realtime_hz
            .filter(|&hz| hz > 0.0)
            .map(|hz| Duration::from_secs_f64(1.0 / hz))
    }

    /// Remaining wait before the next realtime poll may be sent at `now`.
    pub fn realtime_wait_needed(&self, now: Instant) -> Duration {
        let Some(interval) = self.realtime_min_interval() else {
            return Duration::ZERO;
        };
        let Some(last) = self.last_rt_sent else {
            return Duration::ZERO;
        };
        let target = last + interval;
        target.saturating_duration_since(now)
    }

    /// Sleep until the realtime rate cap permits sending, then record send time.
    pub fn wait_for_realtime_slot(&mut self) {
        let wait = self.realtime_wait_needed(Instant::now());
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
        self.note_realtime_sent(Instant::now());
    }

    pub fn note_realtime_sent(&mut self, now: Instant) {
        self.last_rt_sent = Some(now);
        if self.pending_rt_since.is_none() {
            self.pending_rt_since = Some(now);
        }
    }

    /// Record an ECU reply; returns `true` if `RC_LOCKED (0x90)` triggered `Reconnecting`.
    pub fn note_ecu_rx(&mut self, return_code: Option<u8>, now: Instant) -> bool {
        self.last_ecu_rx = now;
        self.pending_rt_since = None;
        if return_code == Some(auth::RC_LOCKED) {
            self.state = LinkState::Reconnecting;
            return true;
        }
        false
    }

    /// Check whether an in-flight realtime request has exceeded `RT_TIMEOUT`.
    pub fn check_outage(&mut self, now: Instant) -> bool {
        if matches!(self.state, LinkState::Reconnecting) {
            return true;
        }
        if let Some(since) = self.pending_rt_since {
            if now.saturating_duration_since(since) >= self.rt_timeout {
                self.state = LinkState::Reconnecting;
                return true;
            }
        }
        false
    }

    /// Whether a keepalive `F` probe should be emitted now.
    pub fn should_send_keepalive(&self, current_baud: u32, now: Instant) -> bool {
        matches!(self.state, LinkState::Connected { .. })
            && self.profile.needs_keepalive(current_baud)
            && self.pending_rt_since.is_none()
            && now.saturating_duration_since(self.last_ecu_rx) >= self.keepalive_interval
    }

    /// Whether `SWITCH_RETRY` has elapsed since the last failed speed switch.
    pub fn should_retry_speed_switch(&self, current_baud: u32, now: Instant) -> bool {
        matches!(self.state, LinkState::Connected { .. })
            && self.profile.switchable_bauds.contains(&self.preferred_baud)
            && current_baud != self.preferred_baud
            && self.next_switch_retry.is_some_and(|t| now >= t)
    }

    /// Emit `F` if `should_send_keepalive` is true; returns `Ok(true)` when a
    /// keepalive succeeded, `Ok(false)` if not needed or if it transitioned to `Reconnecting`.
    pub fn poll_keepalive(
        &mut self,
        link: &mut AlphaGhostLink,
        now: Instant,
    ) -> Result<bool, AlphaGhostError> {
        if !self.should_send_keepalive(link.baud(), now) {
            return Ok(false);
        }
        match exchange_framed(link, b"F", self.probe_timeout) {
            Ok((rc, _)) => {
                if rc == auth::RC_LOCKED {
                    self.state = LinkState::Reconnecting;
                    Ok(false)
                } else {
                    self.last_ecu_rx = Instant::now();
                    Ok(true)
                }
            }
            Err(AlphaGhostError::DeviceLost(msg)) => Err(AlphaGhostError::DeviceLost(msg)),
            Err(_) => {
                self.state = LinkState::Reconnecting;
                Ok(false)
            }
        }
    }

    /// Negotiate `~z 0x03 <baud:4 BE>` and verify with `F`, falling back to
    /// `profile.default_baud` on failure and setting `SWITCH_RETRY`.
    pub fn switch_speed(
        &mut self,
        link: &mut AlphaGhostLink,
        target_baud: u32,
    ) -> Result<u32, AlphaGhostError> {
        if !self.profile.switchable_bauds.contains(&target_baud) {
            return Ok(link.baud());
        }

        let found = match link.locate(self.probe_timeout)? {
            Some(b) => b,
            None => {
                return Err(AlphaGhostError::Timeout(
                    "ECU did not respond during speed discovery".to_string(),
                ));
            }
        };

        if found == target_baud {
            self.state = LinkState::Connected { baud: target_baud };
            self.next_switch_retry = None;
            self.last_ecu_rx = Instant::now();
            return Ok(target_baud);
        }

        let mut req = Vec::with_capacity(7);
        req.extend_from_slice(b"~z\x03");
        req.extend_from_slice(&target_baud.to_be_bytes());

        let switch_ok = match exchange_framed(link, &req, SPEED_SWITCH_TIMEOUT) {
            Ok((0x00, reply)) if reply.len() >= 4 && reply[..4] == target_baud.to_be_bytes() => {
                true
            }
            Ok((rc, reply)) => {
                tracing::warn!(
                    target = self.profile.key,
                    rc,
                    reply_len = reply.len(),
                    requested_baud = target_baud,
                    "ECU rejected or echoed unexpected speed switch reply"
                );
                false
            }
            Err(e) => {
                tracing::warn!(
                    target = self.profile.key,
                    requested_baud = target_baud,
                    error = %e,
                    "ECU did not accept speed switch"
                );
                false
            }
        };

        if !switch_ok {
            self.next_switch_retry = Some(Instant::now() + self.switch_retry);
            self.state = LinkState::Connected { baud: found };
            return Ok(found);
        }

        std::thread::sleep(Duration::from_millis(20));
        link.set_baud(target_baud)?;

        for _ in 0..3 {
            if exchange_framed(link, b"F", self.probe_timeout).is_ok() {
                self.state = LinkState::Connected { baud: target_baud };
                self.next_switch_retry = None;
                self.last_ecu_rx = Instant::now();
                return Ok(target_baud);
            }
        }

        tracing::warn!(
            target = self.profile.key,
            requested_baud = target_baud,
            fallback_baud = self.profile.default_baud,
            "No answer after speed switch; falling back to default_baud"
        );
        link.set_baud(self.profile.default_baud)?;
        let _ = exchange_framed(link, b"F", self.probe_timeout);
        self.next_switch_retry = Some(Instant::now() + self.switch_retry);
        self.state = LinkState::Connected {
            baud: self.profile.default_baud,
        };
        Ok(self.profile.default_baud)
    }

    /// Run the outage recovery sequence:
    /// 1. `locate()` within `recovery_grace` (>= 15 s default).
    /// 2. `~K 0x01` + auto-relogin with in-memory credentials.
    /// 3. Speed switch back to `preferred_baud`.
    /// 4. Flat-page CRC check (`k 0x0000 0x0000 <pageSize>`) against local image.
    /// 5. Replay held writes in FIFO order.
    pub fn recover(&mut self, link: &mut AlphaGhostLink) -> Result<RecoveryOutcome, AlphaGhostError> {
        self.state = LinkState::Reconnecting;
        let deadline = Instant::now() + self.recovery_grace;
        let mut found = None;
        loop {
            match link.locate(self.probe_timeout) {
                Ok(Some(baud)) => {
                    found = Some(baud);
                    break;
                }
                Ok(None) => {}
                Err(AlphaGhostError::DeviceLost(msg)) => {
                    return Err(AlphaGhostError::DeviceLost(msg));
                }
                Err(_) => {}
            }
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            std::thread::sleep((deadline - now).min(Duration::from_millis(25)));
        }

        if found.is_none() {
            return Err(AlphaGhostError::Timeout(
                "ECU did not respond within recovery grace period".to_string(),
            ));
        }

        // Check lock state and auto-relogin if needed.
        match auth::get_seed(link) {
            Ok(info) if !info.unlocked => {
                let Some(creds) = self.credentials.clone() else {
                    self.state = LinkState::ReloginFailed;
                    return Ok(RecoveryOutcome::ReloginFailed);
                };
                match auth::login(link, &creds.password, &creds.pepper) {
                    Ok(_) | Err(AuthError::OldFirmware) => {}
                    Err(AuthError::WrongPassword) | Err(AuthError::LockedOut) => {
                        self.state = LinkState::ReloginFailed;
                        return Ok(RecoveryOutcome::ReloginFailed);
                    }
                    Err(e) => return Err(AlphaGhostError::Protocol(e.to_string())),
                }
            }
            Ok(_) | Err(AuthError::OldFirmware) => {}
            Err(AuthError::LockedOut) => {
                self.state = LinkState::ReloginFailed;
                return Ok(RecoveryOutcome::ReloginFailed);
            }
            Err(e) => return Err(AlphaGhostError::Protocol(e.to_string())),
        }

        // Restore preferred baud.
        let active_baud = self.switch_speed(link, self.preferred_baud)?;

        // Flat-page CRC check.
        if let Some((page_size, local_crc)) = self.local_page_crc {
            let cmd = build_flat_page_crc_command(self.profile.endianness, page_size);
            let (rc, data) = exchange_framed(link, &cmd, DEFAULT_IO_TIMEOUT)?;
            if rc != 0x00 || data.len() < 4 {
                return Err(AlphaGhostError::Protocol(format!(
                    "unexpected 'k' CRC reply: rc=0x{rc:02x}, len={}",
                    data.len()
                )));
            }
            let ecu_crc = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
            if ecu_crc != local_crc {
                self.state = LinkState::TuneReverted { ecu_crc, local_crc };
                return Ok(RecoveryOutcome::TuneReverted { ecu_crc, local_crc });
            }
        }

        self.state = LinkState::Connected { baud: active_baud };
        self.last_ecu_rx = Instant::now();
        self.pending_rt_since = None;

        while let Some(payload) = self.pending_writes.pop_front() {
            let (rc, _) = exchange_framed(link, &payload, DEFAULT_IO_TIMEOUT)?;
            if rc != 0x00 {
                return Err(AlphaGhostError::Protocol(format!(
                    "replayed write returned error 0x{rc:02x}"
                )));
            }
            self.last_ecu_rx = Instant::now();
        }

        Ok(RecoveryOutcome::Connected { baud: active_baud })
    }
}

/// Build `k <page=0:2> <offset=0:2> <size:2>` honoring target wire endianness.
pub fn build_flat_page_crc_command(endianness: Endianness, page_size: u16) -> [u8; 7] {
    let size_bytes = match endianness {
        Endianness::Big => page_size.to_be_bytes(),
        Endianness::Little => page_size.to_le_bytes(),
    };
    [b'k', 0x00, 0x00, 0x00, 0x00, size_bytes[0], size_bytes[1]]
}
