//! alphaGhost native K-line transport (OpenPort 2.0 CDC-ACM & KKL serial).
//!
//! Provides a [`CommunicationChannel`] implementation ([`AlphaGhostLink`]) that
//! wraps either a Tactrix OpenPort 2.0 adapter speaking its USB CDC-ACM ASCII
//! protocol or a plain KKL half-duplex serial cable with echo removal and
//! per-MCU turnaround timing.

pub mod auth;
pub mod h8_loader;
pub mod kkl;
pub mod link;
pub mod mitsu_boot;
pub mod openport2;
pub mod profiles;
#[cfg(test)]
mod sim;
pub mod supervisor;
pub mod tune_slot;

use crate::protocol::{list_ports, PortInfo, ProtocolError};
use thiserror::Error;

pub use auth::{AuthError, LoginOutcome, Pepper, SeedInfo};
pub use h8_loader::{H8Identity, H8LoaderClient, H8LoaderError};
pub use kkl::{EchoCanceller, KklBackend, KklStream, TurnaroundGuard};
pub use link::{AlphaGhostLink, KlineBackend};
pub use mitsu_boot::{BootPort, MitsuBootError, OpenPortBootPort, VppBootGuard};
pub use openport2::{FrameParser, Message, OpenPort2, OpenPortKlineBackend};
pub use profiles::{
    all_profiles, auto_probe_bauds, profile_by_key_or_alias, profile_for_signature, TargetProfile,
    TuneSaveVia, MITSU_H8539, SH7052_ECLIPSE, SH7055, SIMK41,
};
pub use supervisor::{
    AuthCredentials, LinkState, LinkSupervisor, RecoveryOutcome, KEEPALIVE_INTERVAL,
    RECOVERY_GRACE, RT_TIMEOUT, SWITCH_RETRY,
};
pub use tune_slot::{SaveTunePrepared, TuneSlotData, TuneSlotError, TuneSlotInfo};

/// Errors produced by the alphaGhost K-line transport layer.
#[derive(Error, Debug)]
pub enum AlphaGhostError {
    #[error("Adapter port is busy — close kline_bridge, rusEFI console, or flasher first ({0})")]
    PortBusy(String),

    #[error("Adapter disconnected: {0}")]
    DeviceLost(String),

    #[error("Adapter not found: {0}")]
    NotFound(String),

    #[error("Adapter protocol error: {0}")]
    Protocol(String),

    #[error("Adapter timeout: {0}")]
    Timeout(String),

    #[error("Frame length {len} exceeds target max_frame {max}")]
    FrameTooLarge { len: usize, max: usize },

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

impl From<AlphaGhostError> for ProtocolError {
    fn from(err: AlphaGhostError) -> Self {
        match err {
            AlphaGhostError::Timeout(_) => ProtocolError::Timeout,
            AlphaGhostError::PortBusy(msg)
            | AlphaGhostError::DeviceLost(msg)
            | AlphaGhostError::NotFound(msg) => ProtocolError::ConnectionFailed(msg),
            AlphaGhostError::Protocol(msg) => ProtocolError::ProtocolError(msg),
            AlphaGhostError::FrameTooLarge { len, max } => ProtocolError::ProtocolError(format!(
                "frame length {len} exceeds target max_frame {max}"
            )),
            AlphaGhostError::Io(e) => ProtocolError::IoError(e),
        }
    }
}

/// Map a `serialport` open error into an [`AlphaGhostError`], turning OS
/// port-busy conditions into a clear, actionable message.
pub(crate) fn map_serial_open_error(port: &str, err: serialport::Error) -> AlphaGhostError {
    let desc_lower = err.description.to_lowercase();
    let is_busy = matches!(
        err.kind,
        serialport::ErrorKind::Io(
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::ResourceBusy
        )
    ) || desc_lower.contains("busy")
        || desc_lower.contains("in use")
        || desc_lower.contains("already open")
        || (cfg!(windows) && desc_lower.contains("access is denied"));

    if is_busy {
        return AlphaGhostError::PortBusy(format!("{port}: {}", err.description));
    }

    if matches!(
        err.kind,
        serialport::ErrorKind::NoDevice
            | serialport::ErrorKind::Io(std::io::ErrorKind::NotFound)
    ) {
        return AlphaGhostError::NotFound(format!("{port}: {}", err.description));
    }

    AlphaGhostError::Io(std::io::Error::other(format!(
        "{port}: {}",
        err.description
    )))
}

/// Which physical adapter to open for an [`AlphaGhostLink`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdapterSpec {
    /// Tactrix OpenPort 2.0 (or clone) over CDC-ACM USB serial.
    OpenPort2 {
        /// Specific device path (e.g. `/dev/serial/by-id/...` or `/dev/ttyACM0`),
        /// or `None` to auto-discover the first OpenPort 2.0.
        device: Option<String>,
        /// Automatically wait for USB re-enumeration and restore the K-line
        /// channel if the adapter drops off during engine cranking.
        auto_reconnect: bool,
    },
    /// Plain half-duplex K-line serial cable (KKL / FTDI + transceiver).
    Kkl {
        /// Serial port path (e.g. `/dev/ttyUSB0` or `COM3`).
        device: String,
    },
}

/// Open an [`AlphaGhostLink`] for `profile` using the specified `adapter`.
pub fn open_link(
    profile: &'static TargetProfile,
    adapter: AdapterSpec,
) -> Result<AlphaGhostLink, AlphaGhostError> {
    let backend: Box<dyn KlineBackend> = match adapter {
        AdapterSpec::OpenPort2 {
            device,
            auto_reconnect,
        } => {
            let op = OpenPort2::open(device.as_deref(), auto_reconnect)?;
            let mut be = OpenPortKlineBackend::new(op, profile.start_baud)?;
            be.set_turnaround(std::time::Duration::from_millis(
                profile.turnaround_for_baud(profile.start_baud),
            ));
            Box::new(be)
        }
        AdapterSpec::Kkl { device } => {
            let mut be = KklBackend::open(&device, profile.start_baud)?;
            be.set_turnaround(std::time::Duration::from_millis(
                profile.turnaround_for_baud(profile.start_baud),
            ));
            Box::new(be)
        }
    };

    Ok(AlphaGhostLink::new(profile, backend))
}

/// Discover connected Tactrix OpenPort 2.0 CDC-ACM device paths.
pub fn list_openport_devices() -> Vec<String> {
    openport2::list_devices()
}

/// List serial ports usable with a plain KKL K-line cable.
pub fn list_kkl_ports() -> Vec<PortInfo> {
    list_ports()
}
