//! Apexi Power FC / FC-Datalogit Serial Communication Protocol
//!
//! Provides packet framing, checksum validation, command building, and telemetry
//! decoding for Apexi Power FC ECUs connected via the FC-Box (FC-Datalogit interface).
//!
//! Protocol Architecture:
//! - Physical: 57600 baud, 8-N-1, RS-232 / USB Serial
//! - Checksum: Additive one's complement. The sum of all bytes in any valid packet
//!   modulo 256 is 0xFF: (Sum % 256) == 0xFF.
//! - Request: [CommandByte] [TotalPacketLen] [Payload...] [Checksum]
//! - Response: [0x02 STX] [TotalPacketLen] [StatusByte] [EchoedCommandByte] [Payload...] [Checksum]
//! - Single cell live write:
//!   - 8-bit: [0x31] [0x06] [IndexLow] [IndexHigh] [CellValue] [Checksum]
//!   - 16-bit: [0x32] [0x07] [IndexLow] [IndexHigh] [ValLow] [ValHigh] [Checksum]

use serde::{Deserialize, Serialize};
use std::io::{Read, Write};

pub mod dat_file;
pub use dat_file::*;

pub mod definition;
pub use definition::*;

pub mod templates;
pub use templates::*;

/// Fixed baud rate for FC-Box / Power FC communication
pub const POWERFC_BAUD_RATE: u32 = 57600;

/// Start-of-Packet delimiter byte for responses from the FC-Box
pub const POWERFC_STX_HEADER: u8 = 0x02;

/// Target sum modulo 256 for a valid Power FC packet
pub const POWERFC_CHECKSUM_TARGET: u8 = 0xFF;

/// Known Power FC / FC-Box Table & Command IDs
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum PowerFcCommand {
    /// Basic sensor telemetry query
    TelemetryBasic = 0x00,
    /// Single cell live update write (8-bit)
    WriteCell8Bit = 0x31,
    /// Single cell live update write (16-bit)
    WriteCell16Bit = 0x32,
    /// Calibration Settings Bank 3 ('3')
    SettingsBank3 = 0x33,
    /// Calibration Settings Bank 4 ('4')
    SettingsBank4 = 0x34,
    /// Calibration Settings Bank 5 ('5')
    SettingsBank5 = 0x35,
    /// Calibration Settings Bank 6 ('6')
    SettingsBank6 = 0x36,
    /// Calibration Settings Bank 9 ('9')
    SettingsBank9 = 0x39,
    /// Calibration Settings Bank 10 (':')
    SettingsBank10 = 0x3A,
    /// Calibration Settings Bank 11 (';')
    SettingsBank11 = 0x3B,
    /// Fuel Injection 20x20 map ('@', 24 bytes/chunk or full map)
    MapInj = 0x40,
    /// Ignition Timing Leading 20x20 map ('A', 24 bytes/chunk)
    MapIgn = 0x41,
    /// Base Fuel 20x20 map ('B', 16-bit, 0.004 ms/LSB)
    MapBase = 0x42,
    /// Auto-transmission map 1 ('C')
    MapLat1 = 0x43,
    /// Auto-transmission map 2 ('D')
    MapLat2 = 0x44,
    /// Knock & Auxiliary Settings ('K')
    KnockSettings = 0x4B,
    /// Dwell time vs RPM table ('Q')
    Dwell = 0x51,
    /// Auxiliary analog box inputs (AN1..AN8 on FC-Box)
    AuxAnalog = 0xAD,
    /// Advanced 32-byte Telemetry Stream
    TelemetryAdvanced = 0xDA,
}

impl PowerFcCommand {
    pub fn as_u8(self) -> u8 {
        self as u8
    }

    pub fn from_u8(val: u8) -> Option<Self> {
        match val {
            0x00 => Some(Self::TelemetryBasic),
            0x31 => Some(Self::WriteCell8Bit),
            0x32 => Some(Self::WriteCell16Bit),
            0x33 => Some(Self::SettingsBank3),
            0x34 => Some(Self::SettingsBank4),
            0x35 => Some(Self::SettingsBank5),
            0x36 => Some(Self::SettingsBank6),
            0x39 => Some(Self::SettingsBank9),
            0x3A => Some(Self::SettingsBank10),
            0x3B => Some(Self::SettingsBank11),
            0x40 => Some(Self::MapInj),
            0x41 => Some(Self::MapIgn),
            0x42 => Some(Self::MapBase),
            0x43 => Some(Self::MapLat1),
            0x44 => Some(Self::MapLat2),
            0x4B => Some(Self::KnockSettings),
            0x51 => Some(Self::Dwell),
            0xAD => Some(Self::AuxAnalog),
            0xDA => Some(Self::TelemetryAdvanced),
            _ => None,
        }
    }
}

/// Execution status response codes returned in Byte 2 of the response frame
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PowerFcResponseCode {
    /// Command accepted, valid payload follows
    Ok = 0x00,
    /// Controller busy / retry requested
    ErrorRetry = 0x01,
    /// Invalid command or address
    ErrorInvalid = 0x02,
    /// ECU communication timeout
    ErrorTimeout = 0x03,
    /// FC-Box hardware interface error
    BoxInternalError = 0xF2,
}

impl PowerFcResponseCode {
    pub fn from_byte(b: u8) -> Result<Self, u8> {
        match b {
            0x00 => Ok(Self::Ok),
            0x01 => Ok(Self::ErrorRetry),
            0x02 => Ok(Self::ErrorInvalid),
            0x03 => Ok(Self::ErrorTimeout),
            0xF2 => Ok(Self::BoxInternalError),
            other => Err(other),
        }
    }
}

/// Errors encountered while transceiving or parsing Power FC packets
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
pub enum PowerFcError {
    #[error("Controller requested retry (busy)")]
    Retry,
    #[error("Invalid command or memory address")]
    Invalid,
    #[error("ECU timeout across mini-DIN bus")]
    Timeout,
    #[error("FC-Box hardware interface error")]
    BoxInternalError,
    #[error("Unknown controller status code: {0:#04X}")]
    UnknownStatus(u8),
    #[error("Packet checksum verification failed")]
    ChecksumError,
    #[error("Invalid STX header byte")]
    InvalidHeader,
    #[error("Packet length mismatch")]
    LengthMismatch,
    #[error("Echoed command byte did not match original request")]
    EchoMismatch,
    #[error("Packet buffer too short to parse")]
    PacketTooShort,
}

impl From<PowerFcResponseCode> for Result<(), PowerFcError> {
    fn from(code: PowerFcResponseCode) -> Self {
        match code {
            PowerFcResponseCode::Ok => Ok(()),
            PowerFcResponseCode::ErrorRetry => Err(PowerFcError::Retry),
            PowerFcResponseCode::ErrorInvalid => Err(PowerFcError::Invalid),
            PowerFcResponseCode::ErrorTimeout => Err(PowerFcError::Timeout),
            PowerFcResponseCode::BoxInternalError => Err(PowerFcError::BoxInternalError),
        }
    }
}

/// Computes the Power FC checksum byte for an outgoing packet.
///
/// Invariant: The sum of all packet bytes modulo 256 equals 0xFF.
/// Checksum = (0xFF - (Sum % 256)) & 0xFF.
pub fn powerfc_compute_checksum(buffer: &[u8]) -> u8 {
    let mut sum: u8 = 0;
    for &b in buffer {
        sum = sum.wrapping_add(b);
    }
    0xFF_u8.wrapping_sub(sum)
}

/// Validates an incoming response packet from the FC-Box.
///
/// Verifies:
/// 1. Length >= 5 (STX + Len + Status + EchoedCmd + Checksum)
/// 2. Header == 0x02 (STX)
/// 3. Length field matches buffer slice length
/// 4. Additive checksum across all bytes mod 256 == 0xFF
pub fn powerfc_verify_packet(packet: &[u8]) -> Result<(), PowerFcError> {
    if packet.len() < 5 {
        return Err(PowerFcError::PacketTooShort);
    }

    if packet[0] != POWERFC_STX_HEADER {
        return Err(PowerFcError::InvalidHeader);
    }

    if packet[1] as usize != packet.len() {
        return Err(PowerFcError::LengthMismatch);
    }

    let mut sum: u8 = 0;
    for &b in packet {
        sum = sum.wrapping_add(b);
    }

    if sum != POWERFC_CHECKSUM_TARGET {
        return Err(PowerFcError::ChecksumError);
    }

    Ok(())
}

/// Builds a standard outgoing request packet.
///
/// Frame structure:
/// - [0]: Command Byte
/// - [1]: Total Packet Length (cmd + len + payload + checksum)
/// - [2..N-2]: Payload bytes
/// - [N-1]: Checksum byte
pub fn powerfc_build_request(cmd: u8, payload: Option<&[u8]>) -> Vec<u8> {
    let payload_bytes = payload.unwrap_or(&[]);
    let total_len = (payload_bytes.len() + 3) as u8;

    let mut packet = Vec::with_capacity(total_len as usize);
    packet.push(cmd);
    packet.push(total_len);
    packet.extend_from_slice(payload_bytes);

    let checksum = powerfc_compute_checksum(&packet);
    packet.push(checksum);

    packet
}

/// Builds an 8-bit single cell update packet for live map tuning.
///
/// Format:
/// - `[0]`: Command Byte `0x31` ('1')
/// - `[1]`: Total Length `0x06`
/// - `[2]`: LinearIndex Low Byte
/// - `[3]`: LinearIndex High Byte
/// - `[4]`: CellValue
/// - `[5]`: Checksum Byte
///
/// Row and Col are 1-indexed (1..=20). Linear index is `(row - 1) * 20 + (col - 1)`.
pub fn powerfc_build_cell_write_8bit(row: u8, col: u8, cell_value: u8) -> [u8; 6] {
    let r = (row.max(1) - 1) as u16;
    let c = (col.max(1) - 1) as u16;
    let linear_index = r * 20 + c;

    let mut packet = [
        PowerFcCommand::WriteCell8Bit.as_u8(),
        0x06,
        (linear_index & 0xFF) as u8,
        ((linear_index >> 8) & 0xFF) as u8,
        cell_value,
        0,
    ];

    packet[5] = powerfc_compute_checksum(&packet[..5]);
    packet
}

/// Builds a 16-bit single cell update packet for live Base Map tuning.
///
/// Format:
/// - `[0]`: Command Byte `0x32` ('2')
/// - `[1]`: Total Length `0x07`
/// - `[2]`: LinearIndex Low Byte
/// - `[3]`: LinearIndex High Byte
/// - `[4]`: CellValue Low Byte
/// - `[5]`: CellValue High Byte
/// - `[6]`: Checksum Byte
///
/// Row and Col are 1-indexed (1..=20). Linear index is `(row - 1) * 20 + (col - 1)`.
pub fn powerfc_build_cell_write_16bit(row: u8, col: u8, cell_value_16: u16) -> [u8; 7] {
    let r = (row.max(1) - 1) as u16;
    let c = (col.max(1) - 1) as u16;
    let linear_index = r * 20 + c;

    let mut packet = [
        PowerFcCommand::WriteCell16Bit.as_u8(),
        0x07,
        (linear_index & 0xFF) as u8,
        ((linear_index >> 8) & 0xFF) as u8,
        (cell_value_16 & 0xFF) as u8,
        ((cell_value_16 >> 8) & 0xFF) as u8,
        0,
    ];

    packet[6] = powerfc_compute_checksum(&packet[..6]);
    packet
}

/// Parses an incoming response packet from the FC-Box.
///
/// Validates the STX header (0x02), length, checksum invariant (sum mod 256 == 0xFF),
/// controller status byte, and echoes command byte.
/// Returns a slice to the payload data on success.
pub fn powerfc_parse_response(
    packet: &[u8],
    expected_cmd: u8,
) -> Result<&[u8], PowerFcError> {
    powerfc_verify_packet(packet)?;

    match PowerFcResponseCode::from_byte(packet[2]) {
        Ok(code) => {
            let res: Result<(), PowerFcError> = code.into();
            res?;
        }
        Err(status) => return Err(PowerFcError::UnknownStatus(status)),
    }

    if packet[3] != expected_cmd {
        return Err(PowerFcError::EchoMismatch);
    }

    // Payload starts at byte 4 and extends to packet.len() - 1 (excluding checksum)
    let payload_len = packet.len() - 5;
    Ok(&packet[4..4 + payload_len])
}

/// Telemetry structure holding unpacked physical sensor readings from Power FC
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PowerFcTelemetry {
    /// Engine RPM
    pub rpm: u16,
    /// Primary injector duty cycle percentage (0.0 - 100.0%)
    pub inj_duty_pct: f32,
    /// Knock sensor index level (0 - 100+)
    pub knock: u8,
    /// Engine coolant temperature in Celsius
    pub water_temp_c: i16,
    /// Intake air temperature in Celsius
    pub air_temp_c: i16,
    /// Battery voltage in Volts
    pub battery_volts: f32,
    /// Vehicle speed in km/h
    pub speed_kph: u16,
    /// Throttle position sensor voltage in Volts
    pub throttle_v: f32,
    /// Manifold pressure sensor / PIM voltage in Volts
    pub maf_voltage: f32,
    /// Calculated manifold boost pressure in kg/cm^2
    pub boost_kg_cm2: f32,
}

/// Parses a telemetry payload returned by Power FC command `0xDA` or `0x00`.
///
/// Sensor scaling formulas reverse engineered from FC-Edit:
/// - RPM: Big-endian 16-bit at bytes 0..1
/// - Injector Duty: byte 2 * 0.1%
/// - Knock: byte 3 (raw index)
/// - Water Temp: byte 4 - 80 °C
/// - Intake Air Temp: byte 5 - 80 °C
/// - Battery Voltage: byte 6 * 0.005 V
/// - Vehicle Speed: byte 7 km/h
/// - Throttle Voltage: byte 8 * 0.005 V
/// - PIM Voltage: byte 9 * 0.005 V
/// - Boost kg/cm^2: (byte 9 * 0.005) - 1.0 kg/cm^2
pub fn powerfc_parse_telemetry(payload: &[u8]) -> Option<PowerFcTelemetry> {
    if payload.len() < 10 {
        return None;
    }

    let rpm = ((payload[0] as u16) << 8) | (payload[1] as u16);
    let inj_duty_pct = (payload[2] as f32) * 0.1;
    let knock = payload[3];
    let water_temp_c = (payload[4] as i16) - 80;
    let air_temp_c = (payload[5] as i16) - 80;
    let battery_volts = (payload[6] as f32) * 0.005;
    let speed_kph = payload[7] as u16;
    let throttle_v = (payload[8] as f32) * 0.005;
    let maf_voltage = (payload[9] as f32) * 0.005;
    let boost_kg_cm2 = maf_voltage - 1.0;

    Some(PowerFcTelemetry {
        rpm,
        inj_duty_pct,
        knock,
        water_temp_c,
        air_temp_c,
        battery_volts,
        speed_kph,
        throttle_v,
        maf_voltage,
        boost_kg_cm2,
    })
}

/// Transceives a single packet over a serial port: sends request and waits for valid response.
pub fn powerfc_transceive_packet(
    port: &mut Box<dyn serialport::SerialPort>,
    cmd: u8,
    payload: Option<&[u8]>,
    timeout: std::time::Duration,
) -> Result<Vec<u8>, PowerFcError> {
    let req = powerfc_build_request(cmd, payload);
    port.set_timeout(timeout).map_err(|_| PowerFcError::Timeout)?;
    port.write_all(&req).map_err(|_| PowerFcError::Timeout)?;
    port.flush().map_err(|_| PowerFcError::Timeout)?;

    // Read header [0x02, Length]
    let mut header = [0u8; 2];
    port.read_exact(&mut header).map_err(|_| PowerFcError::Timeout)?;
    if header[0] != POWERFC_STX_HEADER {
        return Err(PowerFcError::InvalidHeader);
    }
    let total_len = header[1] as usize;
    if total_len < 5 {
        return Err(PowerFcError::PacketTooShort);
    }
    let mut packet = vec![0u8; total_len];
    packet[0] = header[0];
    packet[1] = header[1];
    port.read_exact(&mut packet[2..]).map_err(|_| PowerFcError::Timeout)?;

    let payload_slice = powerfc_parse_response(&packet, cmd)?;
    Ok(payload_slice.to_vec())
}

/// Connects to an Apexi Power FC via FC-Box at 57600 baud and downloads the live ECU calibration.
pub fn download_powerfc_tune_from_serial(port_name: &str) -> Result<PowerFcTune, String> {
    let mut port = serialport::new(port_name, POWERFC_BAUD_RATE)
        .timeout(std::time::Duration::from_millis(2000))
        .open()
        .map_err(|e| format!("Could not open serial port '{}': {}", port_name, e))?;

    let _ = port.clear(serialport::ClearBuffer::All);

    // Send probe / wake-up
    let _ = port.write_all(b"?");
    let _ = port.flush();
    std::thread::sleep(std::time::Duration::from_millis(100));
    let _ = port.clear(serialport::ClearBuffer::Input);

    // Query Injection Map (CMD_MAP_INJ = 0x40)
    let inj_payload = powerfc_transceive_packet(&mut port, PowerFcCommand::MapInj as u8, None, std::time::Duration::from_millis(2500))
        .map_err(|e| format!("Failed to read Fuel Injection Map: {}", e))?;

    // Query Ignition Map (CMD_MAP_IGN = 0x41)
    let ign_payload = powerfc_transceive_packet(&mut port, PowerFcCommand::MapIgn as u8, None, std::time::Duration::from_millis(2500))
        .map_err(|e| format!("Failed to read Ignition Leading Map: {}", e))?;

    // Query Base Fuel Map (CMD_MAP_BASE = 0x42)
    let base_payload = powerfc_transceive_packet(&mut port, PowerFcCommand::MapBase as u8, None, std::time::Duration::from_millis(2500))
        .map_err(|e| format!("Failed to read Base Fuel Map: {}", e))?;

    let mut tune = PowerFcTune {
        platform: "PowerFC_ECU".to_string(),
        ..Default::default()
    };

    if inj_payload.len() >= 400 {
        for r in 0..20 {
            let offset = r * 20;
            tune.inj_map[r].copy_from_slice(&inj_payload[offset..offset + 20]);
        }
    }
    if ign_payload.len() >= 400 {
        for r in 0..20 {
            let offset = r * 20;
            tune.ign_leading[r].copy_from_slice(&ign_payload[offset..offset + 20]);
        }
    }
    if base_payload.len() >= 800 {
        for r in 0..20 {
            for c in 0..20 {
                let idx = r * 20 + c;
                tune.base_fuel[r][c] = u16::from_le_bytes([base_payload[idx * 2], base_payload[idx * 2 + 1]]);
            }
        }
    }

    Ok(tune)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_powerfc_checksum_calculation() {
        // Read Fuel Injection Map (0x40) request:
        // [0x40, 0x03] -> checksum should be 0xFF - (0x40 + 0x03) = 0xFF - 0x43 = 0xBC
        let bytes = [0x40, 0x03];
        let ck = powerfc_compute_checksum(&bytes);
        assert_eq!(ck, 0xBC);

        // Sum of all 3 bytes modulo 256 must equal 0xFF
        let sum: u8 = (0x40_u8).wrapping_add(0x03).wrapping_add(ck);
        assert_eq!(sum, 0xFF);
    }

    #[test]
    fn test_powerfc_build_request() {
        let req = powerfc_build_request(PowerFcCommand::MapInj.as_u8(), None);
        assert_eq!(req.len(), 3);
        assert_eq!(req[0], 0x40);
        assert_eq!(req[1], 0x03);
        assert_eq!(req[2], 0xBC);

        // Verify with powerfc_verify_packet (note: verify expects STX response, but checksum invariant holds)
        let sum: u8 = req.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
        assert_eq!(sum, 0xFF);
    }

    #[test]
    fn test_powerfc_build_cell_write_8bit() {
        // Row 5, Col 10, Value 115
        // Linear index = (5 - 1) * 20 + (10 - 1) = 4 * 20 + 9 = 89 = 0x0059
        let pkt = powerfc_build_cell_write_8bit(5, 10, 115);
        assert_eq!(pkt.len(), 6);
        assert_eq!(pkt[0], 0x31); // CMD_WRITE_CELL_8BIT
        assert_eq!(pkt[1], 0x06); // Total len
        assert_eq!(pkt[2], 89);   // Index low
        assert_eq!(pkt[3], 0);    // Index high
        assert_eq!(pkt[4], 115);  // Value

        // Invariant: sum of all bytes == 0xFF
        let sum: u8 = pkt.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
        assert_eq!(sum, 0xFF);
    }

    #[test]
    fn test_powerfc_build_cell_write_16bit() {
        // Row 5, Col 10, Value 3250 (0x0CB2)
        // Linear index = 89 (0x0059)
        let pkt = powerfc_build_cell_write_16bit(5, 10, 3250);
        assert_eq!(pkt.len(), 7);
        assert_eq!(pkt[0], 0x32); // CMD_WRITE_CELL_16BIT
        assert_eq!(pkt[1], 0x07); // Total len
        assert_eq!(pkt[2], 0x59); // Index low
        assert_eq!(pkt[3], 0x00); // Index high
        assert_eq!(pkt[4], 0xB2); // Val low
        assert_eq!(pkt[5], 0x0C); // Val high

        // Invariant: sum of all bytes == 0xFF
        let sum: u8 = pkt.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
        assert_eq!(sum, 0xFF);
    }

    #[test]
    fn test_powerfc_parse_response_success() {
        // Simulated valid response for CMD_MAP_INJ (0x40) with 4 bytes payload
        let mut sim_response = vec![
            POWERFC_STX_HEADER, // 0x02
            9,                  // Total len
            PowerFcResponseCode::Ok as u8, // 0x00
            0x40,               // Echoed command
            0x10, 0x20, 0x30, 0x40, // Payload
            0,                  // Checksum placeholder
        ];
        sim_response[8] = powerfc_compute_checksum(&sim_response[..8]);

        let payload = powerfc_parse_response(&sim_response, 0x40).expect("Valid response");
        assert_eq!(payload, &[0x10, 0x20, 0x30, 0x40]);
    }

    #[test]
    fn test_powerfc_parse_response_errors() {
        // Broken checksum
        let bad_chk = vec![0x02, 0x05, 0x00, 0x40, 0x00];
        assert_eq!(
            powerfc_parse_response(&bad_chk, 0x40),
            Err(PowerFcError::ChecksumError)
        );

        // Wrong echo command
        let mut echo_mismatch = vec![0x02, 0x05, 0x00, 0x41, 0x00];
        echo_mismatch[4] = powerfc_compute_checksum(&echo_mismatch[..4]);
        assert_eq!(
            powerfc_parse_response(&echo_mismatch, 0x40),
            Err(PowerFcError::EchoMismatch)
        );

        // Controller error status (0x01 = retry)
        let mut busy_resp = vec![0x02, 0x05, 0x01, 0x40, 0x00];
        busy_resp[4] = powerfc_compute_checksum(&busy_resp[..4]);
        assert_eq!(
            powerfc_parse_response(&busy_resp, 0x40),
            Err(PowerFcError::Retry)
        );
    }

    #[test]
    fn test_powerfc_telemetry_decoding() {
        // Match sample raw payload from powerfc_serial.c
        let sample = [
            0x13, 0x88, // RPM: 5000 (0x1388)
            0x1E,       // InjDuty: 30 -> 3.0%
            0x04,       // Knock: 4
            0xA5,       // WaterTemp: 165 - 80 = 85 C
            0x78,       // AirTemp: 120 - 80 = 40 C
            0x8C,       // BatV: 140 * 0.005 = 0.70 V
            0x50,       // Speed: 80 km/h
            0x80,       // TPS: 128 * 0.005 = 0.64 V
            0xFA,       // PIM / MAF: 250 * 0.005 = 1.25 V -> Boost = 0.25 kg/cm^2
            0x00,
        ];

        let telem = powerfc_parse_telemetry(&sample).expect("Decoded telemetry");
        assert_eq!(telem.rpm, 5000);
        assert!((telem.inj_duty_pct - 3.0).abs() < 1e-3);
        assert_eq!(telem.knock, 4);
        assert_eq!(telem.water_temp_c, 85);
        assert_eq!(telem.air_temp_c, 40);
        assert!((telem.battery_volts - 0.70).abs() < 1e-3);
        assert_eq!(telem.speed_kph, 80);
        assert!((telem.throttle_v - 0.64).abs() < 1e-3);
        assert!((telem.maf_voltage - 1.25).abs() < 1e-3);
        assert!((telem.boost_kg_cm2 - 0.25).abs() < 1e-3);
    }
}
