//! Haltech Platinum (BKTheta) Serial Communications Driver
//! Reverse engineered from Haltech ECU Manager 1.14 (`ECUManager.exe`)
//!
//! Target: Haltech Platinum Pro — product `MPC_Type_2` (5), variant `BKTheta` (21).
//! Designed for integration into LibreTune / AlphaTune.
//!
//! See `HALTECH_PLATINUM_SERIAL_PROTOCOL.md` for the full wire specification.
//!
//! Unlike the Haltech E6K (which uses a byte-at-a-time `0xFF`/`0xFE` handshake),
//! the Platinum protocol is **length-prefixed** with an additive 8-bit checksum:
//!
//! ```text
//! long form  : CMD REQID LEN [ADDR:4] PAYLOAD[LEN] CHK
//! short form : CMD REQID CHK
//! ```
//!
//! Both request *and* response frames are laid out this way; `LEN` never counts
//! the 4 address bytes. The link is synchronised by flushing `0xFF`, and the ECU
//! echoes `0xFF` while idle.

use std::fmt;
use std::io::{Read, Write};
use std::time::Duration;

// ---------------------------------------------------------------------------
// Protocol constants
// ---------------------------------------------------------------------------

/// Idle fill / link synchronisation byte.
pub const SYNC_BYTE: u8 = 0xFF;
/// "Unsupported / not available" payload marker.
pub const NACK_BYTE: u8 = 0xFE;
/// Bytes of `0xFF` flushed while the link is unsynchronised.
pub const SYNC_FILL_LEN: usize = 8;
/// `0xFF` bytes appended after every request.
pub const INTER_FRAME_PAD: usize = 2;
/// Command IDs above this are treated as noise by the resynchroniser.
pub const MAX_COMMAND_ID: u8 = 0x42;
/// Largest payload the ECU accepts in one request.
pub const MAX_DATA_SIZE: usize = 64;
/// Default response timeout (`SerialRequest.Timeout`).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(1000);
/// Fixed line speed of the Haltech CAN-USB (CP210x) adapter.
pub const SERIAL_BAUD: u32 = 57_600;
/// Size of the tune / calibration EEPROM image.
pub const EEPROM_SIZE: usize = 0x10000;

pub const CMD_ECU_ID: u8 = 0x01;
pub const CMD_EEPROM_READ: u8 = 0x03;
pub const CMD_EEPROM_WRITE: u8 = 0x04;
pub const CMD_RESET: u8 = 0x07;
pub const CMD_DATA: u8 = 0x0B;
pub const CMD_MULTI: u8 = 0x0C;
pub const CMD_FIRMWARE_ERASE: u8 = 0x20;
pub const CMD_IS_FIRMWARE_ERASED: u8 = 0x21;
pub const CMD_FIRMWARE_WRITE: u8 = 0x23;
pub const CMD_DATALOG_STATUS: u8 = 0x33;
pub const CMD_DATALOG_READ: u8 = 0x34;
pub const CMD_DATALOG_ERASE: u8 = 0x35;
pub const CMD_ECU_DESCRIPTORS: u8 = 0x36;
pub const CMD_SET_ECU_VARIANT: u8 = 0x37;
pub const CMD_DISABLE_RAM_LOAD: u8 = 0x38;
pub const CMD_REBOOT_BOOTCODE: u8 = 0x39;
pub const CMD_GET_CONSOLE: u8 = 0x40;
pub const CMD_SEND_CONSOLE: u8 = 0x41;
pub const CMD_BLACKLIST: u8 = 0x42;

// `0x0C` container sub-commands.
pub const SUB_SET_PASSWORD: u8 = 1;
pub const SUB_CHECK_PASSWORD: u8 = 2;
pub const SUB_GET_DTCS: u8 = 3;
pub const SUB_ERASE_DTCS: u8 = 4;
pub const SUB_EEPROM_RANGES: u8 = 5;
pub const SUB_CHIP_DESCRIPTORS: u8 = 6;
pub const SUB_INTERNAL_PROCESSES: u8 = 7;
pub const SUB_LONG_TERM_TRIM: u8 = 8;
pub const SUB_OBDII: u8 = 9;
pub const SUB_STATE_MACHINE: u8 = 10;
pub const SUB_DEVICE_INFO: u8 = 11;

/// Magic payload literals embedded in several commands.
pub const MAGIC_HALTECH: &[u8] = b"HALTECH";
pub const MAGIC_QUARTET: &[u8] = b"QUARTET";
pub const MAGIC_TRODOR: &[u8] = b"TRODOR";

/// `Products` enum — `MPC_Type_2` is the Platinum Pro / BKTheta platform.
pub const PRODUCT_MPC_TYPE_2: u8 = 5;
/// `Variants.BKTheta`.
pub const VARIANT_BKTHETA: u8 = 21;

/// `InternalProcessStatus`
pub const PROC_DEACTIVATED: u8 = 0;
pub const PROC_ACTIVATED: u8 = 1;
pub const PROC_NO_CHANGE: u8 = 2;
pub const PROC_NOT_AVAILABLE: u8 = 3;

/// Commands whose request carries an address but no data payload; their `LEN`
/// field declares how many bytes the ECU should return.
pub const ADDRESS_READ_CMDS: [u8; 2] = [CMD_EEPROM_READ, CMD_DATALOG_READ];

/// Commands transmitted in the 3-byte short form.
pub const SHORT_FORM_CMDS: [u8; 6] = [
    CMD_ECU_ID,
    CMD_RESET,
    CMD_IS_FIRMWARE_ERASED,
    CMD_DATALOG_STATUS,
    CMD_ECU_DESCRIPTORS,
    CMD_GET_CONSOLE,
];

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum PlatinumError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("timeout waiting for a response to command 0x{command:02X}")]
    Timeout { command: u8 },
    #[error("bad checksum: expected 0x{expected:02X}, frame carried 0x{actual:02X}")]
    Checksum { expected: u8, actual: u8 },
    #[error("malformed frame: {0}")]
    BadFrame(String),
    #[error("ECU returned NACK (0xFE) for {0}")]
    Nack(String),
    #[error("ECU refused to enter a writable state (internal EEPROM writes not halted)")]
    WriteRefused,
    #[error("image must be exactly {EEPROM_SIZE} bytes, got {0}")]
    BadImageSize(usize),
}

// ---------------------------------------------------------------------------
// Framing
// ---------------------------------------------------------------------------

/// Additive 8-bit checksum: the wrapping sum of the given bytes.
///
/// The frame checksum is this sum over every byte that precedes the checksum
/// byte itself, so callers verifying a complete frame pass `&frame[..len - 1]`.
pub fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |acc, b| acc.wrapping_add(*b))
}

/// A decoded frame (request or response).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub command: u8,
    pub request_id: u8,
    pub length: u8,
    pub address: Option<u32>,
    pub data: Vec<u8>,
}

impl Frame {
    /// Build a long-form request: `CMD REQID LEN [ADDR:4] PAYLOAD CHK`.
    ///
    /// `declared_len` overrides the length byte for the address-bearing read
    /// commands, which declare a return size while transmitting no payload.
    pub fn long(command: u8, request_id: u8, payload: &[u8],
                address: Option<u32>, declared_len: Option<u8>) -> Vec<u8> {
        let length = declared_len.unwrap_or(payload.len() as u8);
        let mut f = Vec::with_capacity(8 + payload.len());
        f.push(command);
        f.push(request_id);
        f.push(length);
        if let Some(addr) = address {
            f.extend_from_slice(&addr.to_be_bytes());
        }
        f.extend_from_slice(payload);
        f.push(checksum(&f));
        f
    }

    /// Build a short-form request: `CMD REQID (CMD + REQID)`.
    pub fn short(command: u8, request_id: u8) -> Vec<u8> {
        let chk = command.wrapping_add(request_id);
        vec![command, request_id, chk]
    }

    /// Decode a frame. `has_address` selects the 4-byte address field.
    pub fn parse(raw: &[u8], has_address: bool) -> Result<Frame, PlatinumError> {
        let header = if has_address { 7 } else { 3 };
        if raw.len() < header + 1 {
            return Err(PlatinumError::BadFrame(format!(
                "too short for {} header: {}",
                if has_address { "addressed" } else { "plain" },
                raw.len()
            )));
        }
        let expected = checksum(&raw[..raw.len() - 1]);
        let actual = raw[raw.len() - 1];
        if expected != actual {
            return Err(PlatinumError::Checksum { expected, actual });
        }
        let address = if has_address {
            Some(u32::from_be_bytes([raw[3], raw[4], raw[5], raw[6]]))
        } else {
            None
        };
        Ok(Frame {
            command: raw[0],
            request_id: raw[1],
            length: raw[2],
            address,
            data: raw[header..raw.len() - 1].to_vec(),
        })
    }

    /// Total on-wire size implied by the length byte.
    pub fn expected_size(command: u8, length: u8) -> usize {
        let has_address = command == CMD_EEPROM_READ
            || command == CMD_EEPROM_WRITE
            || command == CMD_DATALOG_READ
            || command == CMD_FIRMWARE_WRITE;
        length as usize + if has_address { 8 } else { 4 }
    }
}

// ---------------------------------------------------------------------------
// Decoded structures
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EcuId {
    pub product_type: u8,
    pub firmware_series: u8,
    pub firmware_version: u8,
}

/// The `0x36` descriptor frame — the handshake that gates every capability.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EcuDescriptor {
    pub product_id: u8,
    pub in_boot_mode: bool,
    pub boot_code_version: u8,
    pub firmware: (u8, u8, u8, u8),
    pub variant: u8,
    pub serial: String,
}

impl EcuDescriptor {
    pub fn product_name(&self) -> &'static str {
        match self.product_id {
            0 => "None",
            1 => "Interceptor",
            2 => "Reytec",
            3 => "Pro",
            5 => "MPC_Type_2",
            6 => "Sport",
            7 => "CANDevice",
            8 => "BigFoot",
            _ => "Unknown",
        }
    }

    /// True when the attached ECU is a Platinum (BKTheta / MPC_Type_2).
    pub fn is_bk_theta(&self) -> bool {
        self.variant == VARIANT_BKTHETA || self.product_id == PRODUCT_MPC_TYPE_2
    }
}

impl fmt::Display for EcuDescriptor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} (product {}, variant {}) fw {}.{}.{}.{} boot {} s/n {}{}",
            self.product_name(),
            self.product_id,
            self.variant,
            self.firmware.0,
            self.firmware.1,
            self.firmware.2,
            self.firmware.3,
            self.boot_code_version,
            self.serial,
            if self.in_boot_mode { " [BOOT MODE]" } else { "" }
        )
    }
}

/// A changed EEPROM region reported by `0x0C 05`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    pub address: u32,
    pub length: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DatalogStatus {
    pub status: u8,
    pub space_used: u32,
    pub total_size: u32,
    pub reboot_required: bool,
    pub active_profile: u8,
}

/// `DataLoggingStatus`
pub const DATALOG_NONE: u8 = 0;
pub const DATALOG_LOGGING: u8 = 1;
pub const DATALOG_FINISHED: u8 = 2;
pub const DATALOG_FULL: u8 = 3;
pub const DATALOG_ERASING: u8 = 4;

// ---------------------------------------------------------------------------
// Driver
// ---------------------------------------------------------------------------

/// Haltech Platinum (BKTheta) serial driver.
///
/// `T` is any byte stream (a serial port, a TCP nullmodem bridge, or the test
/// mock). The caller is responsible for configuring the underlying port for
/// 57600 8N1 and for setting a read timeout.
pub struct PlatinumDriver<T: Read + Write> {
    stream: T,
    request_id: u8,
    timeout: Duration,
}

impl<T: Read + Write> PlatinumDriver<T> {
    pub fn new(stream: T) -> Self {
        Self { stream, request_id: 0, timeout: DEFAULT_TIMEOUT }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Consume the driver, returning the underlying stream.
    pub fn into_inner(self) -> T {
        self.stream
    }

    // -- low level ---------------------------------------------------------

    fn next_id(&mut self) -> u8 {
        self.request_id = self.request_id.wrapping_add(1);
        if self.request_id == 0 {
            self.request_id = 1;
        }
        self.request_id
    }

    fn read_byte(&mut self) -> Result<u8, PlatinumError> {
        let mut b = [0u8; 1];
        match self.stream.read_exact(&mut b) {
            Ok(()) => Ok(b[0]),
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                Err(PlatinumError::Timeout { command: 0 })
            }
            Err(e) => Err(PlatinumError::Io(e)),
        }
    }

    fn read_exact(&mut self, buf: &mut [u8]) -> Result<(), PlatinumError> {
        match self.stream.read_exact(buf) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                Err(PlatinumError::Timeout { command: 0 })
            }
            Err(e) => Err(PlatinumError::Io(e)),
        }
    }

    /// Drop bytes until positioned on a plausible command byte (1..=0x42).
    fn resync(&mut self) -> Result<u8, PlatinumError> {
        loop {
            let b = self.read_byte()?;
            if b >= 1 && b <= MAX_COMMAND_ID {
                return Ok(b);
            }
        }
    }

    /// Flush `0xFF` until the ECU answers `0xFF`.
    pub fn sync(&mut self) -> Result<(), PlatinumError> {
        for _ in 0..64 {
            self.stream.write_all(&[SYNC_BYTE; SYNC_FILL_LEN])?;
            self.stream.flush()?;
            if self.read_byte()? == SYNC_BYTE {
                return Ok(());
            }
        }
        Err(PlatinumError::Timeout { command: 0 })
    }

    /// Send a request and return the matching response frame.
    pub fn request(
        &mut self,
        command: u8,
        payload: &[u8],
        address: Option<u32>,
        declared_len: Option<u8>,
    ) -> Result<Frame, PlatinumError> {
        let request_id = self.next_id();
        let frame = if SHORT_FORM_CMDS.contains(&command) {
            Frame::short(command, request_id)
        } else {
            Frame::long(command, request_id, payload, address, declared_len)
        };

        self.stream.write_all(&frame)?;
        self.stream.write_all(&[SYNC_BYTE; INTER_FRAME_PAD])?;
        self.stream.flush()?;

        // Read the header, then the remainder implied by LEN.
        let seen = self.resync()?;
        let mut header = [0u8; 3];
        header[0] = seen;
        self.read_exact(&mut header[1..])?;

        let has_address = Frame::expected_size(seen, header[2])
            != header[2] as usize + 4;
        let total = Frame::expected_size(seen, header[2]);
        let mut raw = vec![0u8; total];
        raw[..3].copy_from_slice(&header);
        self.read_exact(&mut raw[3..])?;

        let response = Frame::parse(&raw, has_address)?;
        if response.command != command || response.request_id != request_id {
            return Err(PlatinumError::BadFrame(format!(
                "unexpected response cmd 0x{:02X} id {} (wanted 0x{:02X} id {})",
                response.command, response.request_id, command, request_id
            )));
        }
        Ok(response)
    }

    // -- identity ----------------------------------------------------------

    pub fn get_ecu_id(&mut self) -> Result<EcuId, PlatinumError> {
        let f = self.request(CMD_ECU_ID, &[], None, None)?;
        if f.data.len() < 3 {
            return Err(PlatinumError::BadFrame("short ECU ID response".into()));
        }
        Ok(EcuId {
            product_type: f.data[0],
            firmware_series: f.data[1],
            firmware_version: f.data[2],
        })
    }

    /// Read the `0x36` descriptor. This is the handshake that gates everything.
    pub fn get_descriptors(&mut self) -> Result<EcuDescriptor, PlatinumError> {
        let f = self.request(CMD_ECU_DESCRIPTORS, &[], None, None)?;
        if f.data.len() < 14 {
            return Err(PlatinumError::BadFrame(format!(
                "descriptor payload is {} bytes, need >= 14",
                f.data.len()
            )));
        }
        let d = &f.data;
        Ok(EcuDescriptor {
            product_id: d[0],
            in_boot_mode: d[1] == 1,
            boot_code_version: d[2],
            firmware: (d[3], d[4], d[5], d[6]),
            variant: d[7],
            serial: (8..14).map(|i| format!("{:02}", d[i])).collect(),
        })
    }

    // -- EEPROM ------------------------------------------------------------

    /// Read up to [`MAX_DATA_SIZE`] bytes from the tune image.
    pub fn read_eeprom(&mut self, address: u32, length: usize) -> Result<Vec<u8>, PlatinumError> {
        if length == 0 || length > MAX_DATA_SIZE {
            return Err(PlatinumError::BadFrame(format!(
                "read length {} out of range 1..={}",
                length, MAX_DATA_SIZE
            )));
        }
        let f = self.request(CMD_EEPROM_READ, &[], Some(address), Some(length as u8))?;
        if f.address != Some(address) {
            return Err(PlatinumError::BadFrame(format!(
                "address echo mismatch: {:?} != {:#010X}",
                f.address, address
            )));
        }
        if f.data.len() != length {
            return Err(PlatinumError::BadFrame(format!(
                "short read: asked {}, got {}",
                length,
                f.data.len()
            )));
        }
        Ok(f.data)
    }

    /// Write one block. The ECU echoes the request verbatim as its ACK.
    pub fn write_eeprom(&mut self, address: u32, data: &[u8]) -> Result<(), PlatinumError> {
        if data.is_empty() || data.len() > MAX_DATA_SIZE {
            return Err(PlatinumError::BadFrame(format!(
                "write block size {} out of range 1..={}",
                data.len(),
                MAX_DATA_SIZE
            )));
        }
        self.request(CMD_EEPROM_WRITE, data, Some(address), None)?;
        Ok(())
    }

    /// Inhibit (`enable = false`) or allow (`enable = true`) RAM load.
    ///
    /// Inhibiting is **mandatory** before writing the EEPROM so the ECU's
    /// internal processes do not overwrite the fresh calibration.
    ///
    /// The frame is `38 REQID 01 flag CHK` — a single payload byte where `1`
    /// inhibits and `0` allows RAM load.
    pub fn set_ram_load(&mut self, enable: bool) -> Result<(), PlatinumError> {
        self.request(CMD_DISABLE_RAM_LOAD, &[if enable { 0 } else { 1 }], None, None)?;
        Ok(())
    }

    /// Halt or resume the ECU's internal EEPROM writes. Returns whether it stuck.
    pub fn set_internal_processes(&mut self, eeprom_writes: u8) -> Result<bool, PlatinumError> {
        for _ in 0..10 {
            let f = self.request(
                CMD_MULTI,
                &[SUB_INTERNAL_PROCESSES, eeprom_writes, PROC_NO_CHANGE],
                None,
                None,
            )?;
            if f.data.first() == Some(&NACK_BYTE) {
                return Ok(true);
            }
            if f.data[1..]
                .iter()
                .all(|b| *b == PROC_NOT_AVAILABLE || *b == eeprom_writes || *b == PROC_NO_CHANGE)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Ask which regions of the tune changed.
    ///
    /// Returns `(is_nack, change_counter, ranges)`. `is_nack == true` means the
    /// ECU rejected our counter and a full download is required.
    pub fn get_eeprom_ranges(
        &mut self,
        changes_counter: u32,
        reset_connection: bool,
    ) -> Result<(bool, u32, Vec<Range>), PlatinumError> {
        let mut payload = vec![SUB_EEPROM_RANGES, if reset_connection { 1 } else { 0 }];
        payload.extend_from_slice(&changes_counter.to_be_bytes());
        let f = self.request(CMD_MULTI, &payload, None, None)?;

        if f.data.len() == 2 && f.data[0] == NACK_BYTE {
            return Ok((true, 0, Vec::new()));
        }
        if f.data.len() < 5 {
            return Err(PlatinumError::BadFrame(format!(
                "short range response: {} bytes",
                f.data.len()
            )));
        }
        let counter = u32::from_be_bytes([f.data[1], f.data[2], f.data[3], f.data[4]]);
        let body = &f.data[5..];
        let mut ranges = Vec::with_capacity(body.len() / 6);
        for r in body.chunks_exact(6) {
            // `{u32 address, u16 length}` — see protocol spec §11 item 3: the
            // vendor tool reads the length one byte late, which is treated here
            // as an off-by-one. Validate against real hardware.
            ranges.push(Range {
                address: u32::from_be_bytes([r[0], r[1], r[2], r[3]]),
                length: u16::from_be_bytes([r[4], r[5]]),
            });
        }
        Ok((false, counter, ranges))
    }

    /// Read `length` bytes starting at `address` into `image`.
    fn read_into(&mut self, image: &mut [u8], address: u32, length: usize)
        -> Result<(), PlatinumError> {
        let mut offset = 0usize;
        while offset < length {
            let n = (length - offset).min(MAX_DATA_SIZE);
            let addr = address + offset as u32;
            let block = self.read_eeprom(addr, n)?;
            let start = addr as usize;
            image[start..start + n].copy_from_slice(&block);
            offset += n;
        }
        Ok(())
    }

    /// Download the whole tune image, using change tracking where possible.
    ///
    /// Note that a full image (64 KiB) cannot be expressed as a single
    /// [`Range`] because the range length field is only 16 bits, so the full
    /// case bypasses ranges entirely.
    pub fn download_tune(&mut self, size: usize) -> Result<Vec<u8>, PlatinumError> {
        let mut image = vec![0u8; size];

        let ranges = match self.get_eeprom_ranges(0, true) {
            Ok((false, _, r)) if !r.is_empty() => r,
            // NACK, no deltas, or a failed query -> full download.
            _ => {
                self.read_into(&mut image, 0, size)?;
                return Ok(image);
            }
        };

        for range in ranges {
            self.read_into(&mut image, range.address, range.length as usize)?;
        }
        Ok(image)
    }

    /// Burn a tune image, transmitting only blocks that differ from `current`.
    ///
    /// Returns the number of blocks written. Performs the mandatory
    /// RAM-load-inhibit / internal-process-halt sequence around the write.
    pub fn upload_tune(
        &mut self,
        image: &[u8],
        current: Option<&[u8]>,
    ) -> Result<usize, PlatinumError> {
        if image.len() != EEPROM_SIZE {
            return Err(PlatinumError::BadImageSize(image.len()));
        }

        self.set_ram_load(false)?;
        let halted = self.set_internal_processes(PROC_DEACTIVATED)?;

        let mut written = 0usize;
        let result = (|| -> Result<(), PlatinumError> {
            if !halted {
                return Err(PlatinumError::WriteRefused);
            }
            let mut address = 0usize;
            while address < EEPROM_SIZE {
                let n = MAX_DATA_SIZE.min(EEPROM_SIZE - address);
                let block = &image[address..address + n];
                let unchanged = current
                    .map(|c| c.len() >= address + n && &c[address..address + n] == block)
                    .unwrap_or(false);
                if !unchanged {
                    self.write_eeprom(address as u32, block)?;
                    written += 1;
                }
                address += n;
            }
            Ok(())
        })();

        // Always try to restore ECU state, even on failure.
        let _ = self.set_ram_load(true);
        let _ = self.set_internal_processes(PROC_ACTIVATED);
        result?;
        Ok(written)
    }

    // -- realtime ----------------------------------------------------------

    /// Request live channel values.
    ///
    /// `channels` is a slice of `(channel_type, byte_count)` pairs; values come
    /// back in the same order. Batches are split at 32 channels / 64 bytes.
    pub fn request_realtime(
        &mut self,
        channels: &[(u16, u8)],
    ) -> Result<Vec<i32>, PlatinumError> {
        let mut values = Vec::with_capacity(channels.len());
        let mut start = 0usize;

        while start < channels.len() {
            let mut end = start;
            let mut bytes = 0usize;
            while end < channels.len() && end - start < 32 {
                let w = channels[end].1 as usize;
                if bytes + w > MAX_DATA_SIZE {
                    break;
                }
                bytes += w;
                end += 1;
            }
            if end == start {
                return Err(PlatinumError::BadFrame("channel wider than 64 bytes".into()));
            }

            let mut payload = Vec::with_capacity((end - start) * 2);
            for (channel, _) in &channels[start..end] {
                payload.extend_from_slice(&channel.to_be_bytes());
            }
            let f = self.request(CMD_DATA, &payload, None, None)?;

            let mut pos = 0usize;
            for (_, width) in &channels[start..end] {
                let w = *width as usize;
                if pos + w > f.data.len() {
                    return Err(PlatinumError::BadFrame("truncated realtime payload".into()));
                }
                let mut v: i32 = 0;
                for j in 0..w {
                    v = (v << 8) | f.data[pos + j] as i32;
                }
                values.push(v);
                pos += w;
            }
            start = end;
        }
        Ok(values)
    }

    pub fn get_datalog_status(&mut self) -> Result<DatalogStatus, PlatinumError> {
        let f = self.request(CMD_DATALOG_STATUS, &[], None, None)?;
        if f.data.len() < 9 {
            return Err(PlatinumError::BadFrame("short datalog status".into()));
        }
        Ok(DatalogStatus {
            status: f.data[0],
            space_used: u32::from_be_bytes([f.data[1], f.data[2], f.data[3], f.data[4]]),
            total_size: u32::from_be_bytes([f.data[5], f.data[6], f.data[7], f.data[8]]),
            reboot_required: f.data.get(9) == Some(&1),
            active_profile: f.data.get(10).copied().unwrap_or(0),
        })
    }

    /// Read a datalog block. `Ok(None)` means end-of-log (`LEN == 0`).
    pub fn read_datalog(&mut self, address: u32, length: usize) -> Result<Option<Vec<u8>>, PlatinumError> {
        let f = self.request(CMD_DATALOG_READ, &[], Some(address), Some(length as u8))?;
        Ok(if f.data.is_empty() { None } else { Some(f.data) })
    }

    /// Read the whole datalog by walking it in `block`-sized strides.
    pub fn download_datalog(&mut self, mut address: u32, block: usize) -> Result<Vec<u8>, PlatinumError> {
        let mut out = Vec::new();
        loop {
            match self.read_datalog(address, block)? {
                None => break,
                Some(chunk) => {
                    let short = chunk.len() < block;
                    address += chunk.len() as u32;
                    out.extend_from_slice(&chunk);
                    if short {
                        break;
                    }
                }
            }
        }
        Ok(out)
    }

    pub fn erase_datalog(&mut self) -> Result<(), PlatinumError> {
        self.request(CMD_DATALOG_ERASE, MAGIC_HALTECH, None, None)?;
        Ok(())
    }

    // -- diagnostics -------------------------------------------------------

    /// Read fault codes: `(MIL, stored, pending)`. `Ok(None)` = unsupported.
    pub fn get_dtcs(&mut self) -> Result<Option<(bool, Vec<u16>, Vec<u16>)>, PlatinumError> {
        let f = self.request(CMD_MULTI, &[SUB_GET_DTCS], None, None)?;
        if f.data.is_empty() || f.data[0] == NACK_BYTE {
            return Ok(None);
        }
        let mil = f.data[0] == 1;
        let stored_n = f.data[1] as usize;
        let pending_n = f.data[2] as usize;
        let body = &f.data[3..];
        let mut stored = Vec::with_capacity(stored_n);
        let mut pending = Vec::with_capacity(pending_n);
        for i in 0..stored_n {
            let o = 2 * i;
            stored.push(u16::from_be_bytes([body[o], body[o + 1]]));
        }
        for i in 0..pending_n {
            let o = 2 * (stored_n + i);
            pending.push(u16::from_be_bytes([body[o], body[o + 1]]));
        }
        Ok(Some((mil, stored, pending)))
    }

    pub fn erase_dtcs(&mut self) -> Result<(), PlatinumError> {
        self.request(CMD_MULTI, &[SUB_ERASE_DTCS], None, None)?;
        Ok(())
    }

    /// Reset long-term trims. Flags: `Fuel = 1`, `Knock = 2`, `All = 0xFFFF`.
    pub fn reset_long_term_trims(&mut self, flags: u16) -> Result<(), PlatinumError> {
        let mut payload = vec![SUB_LONG_TERM_TRIM];
        payload.extend_from_slice(&flags.to_be_bytes());
        self.request(CMD_MULTI, &payload, None, None)?;
        Ok(())
    }

    pub fn read_console(&mut self) -> Result<Option<String>, PlatinumError> {
        let f = self.request(CMD_GET_CONSOLE, &[], None, None)?;
        if f.data.len() < 2 || f.data[0] <= 1 {
            return Ok(None);
        }
        let n = f.data[0] as usize - 1;
        let end = (2 + n).min(f.data.len());
        Ok(Some(
            f.data[2..end].iter().map(|b| *b as char).collect::<String>(),
        ))
    }

    pub fn send_console(&mut self, message: &str) -> Result<(), PlatinumError> {
        self.request(CMD_SEND_CONSOLE, message.as_bytes(), None, None)?;
        Ok(())
    }

    /// Best-effort ECU reset.
    ///
    /// The vendor tool writes the *command id* where the request tag belongs
    /// (see protocol spec §11 item 1), so this cannot be matched reliably;
    /// treat it as fire-and-forget.
    pub fn reset_ecu(&mut self) -> Result<(), PlatinumError> {
        let frame = vec![CMD_RESET, CMD_RESET, CMD_RESET.wrapping_mul(2)];
        self.stream.write_all(&frame)?;
        self.stream.write_all(&[SYNC_BYTE; INTER_FRAME_PAD])?;
        self.stream.flush()?;
        Ok(())
    }

    pub fn reboot_to_bootcode(&mut self) -> Result<(), PlatinumError> {
        self.request(CMD_REBOOT_BOOTCODE, MAGIC_QUARTET, None, None)?;
        Ok(())
    }

    pub fn set_ecu_variant(&mut self, variant: u8) -> Result<(), PlatinumError> {
        let mut payload = MAGIC_TRODOR.to_vec();
        payload.push(variant);
        self.request(CMD_SET_ECU_VARIANT, &payload, None, None)?;
        Ok(())
    }

    pub fn set_blacklist(&mut self, enable: bool) -> Result<(), PlatinumError> {
        self.request(CMD_BLACKLIST, &[if enable { 0xE1 } else { 0xE0 }], None, None)?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// A scripted ECU.
    ///
    /// Bytes written by the driver accumulate in `rx` and are parsed as complete
    /// frames (frame + 2 trailing `0xFF` pad bytes). Leading `0xFF` idle fill is
    /// echoed back, exactly like the real ECU, so `sync()` succeeds. Responses
    /// are queued in `out` and drained by `read`.
    struct MockEcu {
        eeprom: Vec<u8>,
        rx: Vec<u8>,
        out: VecDeque<u8>,
        changes_counter: u32,
        changed: Vec<Range>,
        ram_load_inhibited: bool,
    }

    impl MockEcu {
        fn new() -> Self {
            let eeprom = (0..EEPROM_SIZE)
                .map(|i| ((i * 7 + (i >> 8)) & 0xFF) as u8)
                .collect();
            Self {
                eeprom,
                rx: Vec::new(),
                out: VecDeque::new(),
                changes_counter: 1,
                changed: Vec::new(),
                ram_load_inhibited: false,
            }
        }

        fn emit(&mut self, command: u8, request_id: u8, data: &[u8], address: Option<u32>) {
            let mut f = vec![command, request_id, data.len() as u8];
            if let Some(a) = address {
                f.extend_from_slice(&a.to_be_bytes());
            }
            f.extend_from_slice(data);
            f.push(checksum(&f));
            self.out.extend(f);
        }

        fn emit_nack(&mut self, command: u8, request_id: u8) {
            self.emit(command, request_id, &[NACK_BYTE], None);
        }

        /// Consume as many complete requests as are currently buffered.
        fn pump(&mut self) {
            loop {
                // Idle fill: echo it back.
                while self.rx.first() == Some(&SYNC_BYTE) {
                    self.rx.remove(0);
                    self.out.push_back(SYNC_BYTE);
                }
                if self.rx.len() < 3 {
                    return;
                }
                let command = self.rx[0];
                if command < 1 || command > MAX_COMMAND_ID {
                    self.rx.remove(0);
                    continue;
                }

                // Short form is 3 bytes plus the 2 pad bytes.
                if SHORT_FORM_CMDS.contains(&command) {
                    if self.rx.len() < 3 + INTER_FRAME_PAD {
                        return;
                    }
                    let request_id = self.rx[1];
                    self.handle_short(command, request_id);
                    self.rx.drain(0..3 + INTER_FRAME_PAD);
                    continue;
                }

                let length = self.rx[2] as usize;
                // Address-bearing *read* requests are always 8 bytes: LEN
                // declares the return size and no payload is transmitted.
                let has_addr = command == CMD_EEPROM_READ
                    || command == CMD_EEPROM_WRITE
                    || command == CMD_DATALOG_READ
                    || command == CMD_FIRMWARE_WRITE;
                let total = if ADDRESS_READ_CMDS.contains(&command) {
                    has_addr as usize * 4 + 4
                } else {
                    Frame::expected_size(command, self.rx[2])
                };
                if self.rx.len() < total + INTER_FRAME_PAD {
                    return;
                }
                let raw: Vec<u8> = self.rx[0..total].to_vec();
                self.rx.drain(0..total + INTER_FRAME_PAD);
                self.handle_long(command, &raw, length);
            }
        }

        fn handle_short(&mut self, command: u8, request_id: u8) {
            match command {
                CMD_ECU_DESCRIPTORS => {
                    let d = [
                        PRODUCT_MPC_TYPE_2, 0, 1, 1, 13, 0, 0, VARIANT_BKTHETA, 1, 2, 3, 4, 5, 6,
                    ];
                    self.emit(command, request_id, &d, None);
                }
                CMD_ECU_ID => {
                    self.emit(command, request_id, &[PRODUCT_MPC_TYPE_2, 1, 13], None)
                }
                CMD_DATALOG_STATUS => {
                    let mut d = vec![DATALOG_NONE];
                    d.extend_from_slice(&0x1234u32.to_be_bytes());
                    d.extend_from_slice(&0x4000u32.to_be_bytes());
                    d.extend_from_slice(&[0, 0]);
                    self.emit(command, request_id, &d, None);
                }
                CMD_GET_CONSOLE => self.emit(command, request_id, &[1, 0], None),
                CMD_RESET => {} // fire-and-forget: no response
                _ => self.emit_nack(command, request_id),
            }
        }

        fn handle_long(&mut self, command: u8, raw: &[u8], length: usize) {
            let request_id = raw[1];
            let has_addr = command == CMD_EEPROM_READ
                || command == CMD_EEPROM_WRITE
                || command == CMD_DATALOG_READ
                || command == CMD_FIRMWARE_WRITE;
            let address = if has_addr {
                Some(u32::from_be_bytes([raw[3], raw[4], raw[5], raw[6]]))
            } else {
                None
            };
            // Address-bearing read commands declare a return size in LEN but
            // transmit no payload.
            let data_start = if has_addr { 7 } else { 3 };
            let payload: Vec<u8> = if ADDRESS_READ_CMDS.contains(&command) {
                Vec::new()
            } else {
                raw[data_start..data_start + length].to_vec()
            };

            match command {
                CMD_EEPROM_READ => {
                    let a = address.unwrap() as usize;
                    let d = self.eeprom[a..a + length].to_vec();
                    self.emit(command, request_id, &d, address);
                }
                CMD_EEPROM_WRITE => {
                    let a = address.unwrap() as usize;
                    self.eeprom[a..a + payload.len()].copy_from_slice(&payload);
                    self.changed.push(Range {
                        address: a as u32,
                        length: payload.len() as u16,
                    });
                    self.changes_counter += 1;
                    // The ECU echoes the request verbatim as the ACK.
                    self.emit(command, request_id, &payload, address);
                }
                CMD_DISABLE_RAM_LOAD => {
                    self.ram_load_inhibited = payload.first() == Some(&1);
                    self.emit(command, request_id, &payload, None);
                }
                CMD_DATA => {
                    let mut d = Vec::new();
                    for i in (0..payload.len()).step_by(2) {
                        let ch = u16::from_be_bytes([payload[i], payload[i + 1]]);
                        d.extend_from_slice(&ch.wrapping_mul(2).to_be_bytes());
                    }
                    self.emit(command, request_id, &d, None);
                }
                CMD_MULTI => {
                    let sub = payload[0];
                    match sub {
                        SUB_EEPROM_RANGES => {
                            if payload.get(1) == Some(&1) {
                                self.changed.clear();
                            }
                            let mut d = vec![sub];
                            d.extend_from_slice(&self.changes_counter.to_be_bytes());
                            for r in &self.changed {
                                d.extend_from_slice(&r.address.to_be_bytes());
                                d.extend_from_slice(&r.length.to_be_bytes());
                            }
                            self.emit(command, request_id, &d, None);
                        }
                        SUB_GET_DTCS => self.emit(command, request_id, &[sub, 0, 0, 0], None),
                        SUB_INTERNAL_PROCESSES => {
                            self.emit(command, request_id, &[sub, payload[1], payload[2]], None)
                        }
                        _ => self.emit(command, request_id, &[sub, NACK_BYTE], None),
                    }
                }
                _ => self.emit_nack(command, request_id),
            }
        }
    }

    impl Read for MockEcu {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = buf.len().min(self.out.len());
            for slot in buf.iter_mut().take(n) {
                *slot = self.out.pop_front().unwrap();
            }
            Ok(n)
        }
    }

    impl Write for MockEcu {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.rx.extend_from_slice(buf);
            self.pump();
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn driver() -> PlatinumDriver<MockEcu> {
        PlatinumDriver::new(MockEcu::new())
    }

    #[test]
    fn checksum_is_additive() {
        assert_eq!(checksum(&[1, 2, 3]), 6);
        // Wraps modulo 256.
        assert_eq!(checksum(&[0xFF, 0xFF, 0xFE]), 0xFC);
        assert_eq!(checksum(&[0x80, 0x80]), 0x00);
    }

    #[test]
    fn long_frame_layout() {
        // Address-bearing read: LEN declares the return size, no payload sent.
        let f = Frame::long(CMD_EEPROM_READ, 0x10, &[], Some(0x1234), Some(8));
        assert_eq!(f, vec![0x03, 0x10, 0x08, 0x00, 0x00, 0x12, 0x34, 0x61]);
        assert_eq!(f.len(), 8);
    }

    #[test]
    fn short_frame_layout() {
        assert_eq!(Frame::short(CMD_ECU_DESCRIPTORS, 0x07), vec![0x36, 0x07, 0x3D]);
    }

    #[test]
    fn frame_sizes() {
        assert_eq!(Frame::expected_size(CMD_EEPROM_READ, 64), 72);
        assert_eq!(Frame::expected_size(CMD_EEPROM_WRITE, 64), 72);
        assert_eq!(Frame::expected_size(CMD_DATA, 10), 14);
    }

    #[test]
    fn parse_rejects_bad_checksum() {
        let mut raw = Frame::long(CMD_EEPROM_READ, 1, &[], Some(0), Some(4));
        let last = raw.len() - 1;
        raw[last] ^= 0xFF;
        assert!(matches!(
            Frame::parse(&raw, true),
            Err(PlatinumError::Checksum { .. })
        ));
    }

    #[test]
    fn synchronises_and_identifies_bk_theta() {
        let mut d = driver();
        d.sync().unwrap();
        let desc = d.get_descriptors().unwrap();
        assert_eq!(desc.product_id, PRODUCT_MPC_TYPE_2);
        assert_eq!(desc.variant, VARIANT_BKTHETA);
        assert_eq!(desc.firmware, (1, 13, 0, 0));
        assert!(desc.is_bk_theta());
        assert_eq!(desc.product_name(), "MPC_Type_2");
    }

    #[test]
    fn reads_eeprom_including_block_boundaries() {
        let mut d = driver();
        d.sync().unwrap();
        for (addr, n) in [(0usize, 1usize), (0, 64), (63, 2), (0x100, 32), (0xFFC0, 64)] {
            let got = d.read_eeprom(addr as u32, n).unwrap();
            let expected: Vec<u8> = (addr..addr + n)
                .map(|i| ((i * 7 + (i >> 8)) & 0xFF) as u8)
                .collect();
            assert_eq!(got, expected, "mismatch at {:#X}+{}", addr, n);
        }
    }

    #[test]
    fn downloads_full_tune() {
        let mut d = driver();
        d.sync().unwrap();
        let image = d.download_tune(EEPROM_SIZE).unwrap();
        assert_eq!(image.len(), EEPROM_SIZE);
        for (i, b) in image.iter().enumerate().step_by(997) {
            assert_eq!(*b, ((i * 7 + (i >> 8)) & 0xFF) as u8, "at offset {}", i);
        }
    }

    #[test]
    fn download_works_when_change_tracking_is_unsupported() {
        // NACK from 0x0C 05 must fall back to a full read rather than erroring.
        let mut d = driver();
        d.sync().unwrap();
        let (nack, _, ranges) = d.get_eeprom_ranges(0, true).unwrap();
        assert!(!nack);
        assert!(ranges.is_empty());
        assert_eq!(d.download_tune(128).unwrap().len(), 128);
    }

    #[test]
    fn writes_and_tracks_changes() {
        let mut d = driver();
        d.sync().unwrap();
        d.set_ram_load(false).unwrap();
        d.write_eeprom(0x200, &[0xAA; 64]).unwrap();
        d.set_ram_load(true).unwrap();

        let (_, _, ranges) = d.get_eeprom_ranges(0, false).unwrap();
        assert_eq!(ranges, vec![Range { address: 0x200, length: 64 }]);
    }

    #[test]
    fn upload_only_writes_changed_blocks() {
        let mut d = driver();
        d.sync().unwrap();
        let mut image = d.download_tune(EEPROM_SIZE).unwrap();
        // Identical image -> zero writes.
        assert_eq!(d.upload_tune(&image, Some(&image.clone())).unwrap(), 0);
        // Mutate one block -> exactly one write.
        image[0x400] ^= 0xFF;
        let current = d.download_tune(EEPROM_SIZE).unwrap();
        assert_eq!(d.upload_tune(&image, Some(&current)).unwrap(), 1);
    }

    #[test]
    fn upload_rejects_wrong_size() {
        let mut d = driver();
        d.sync().unwrap();
        assert!(matches!(
            d.upload_tune(&[0u8; 10], None),
            Err(PlatinumError::BadImageSize(10))
        ));
    }

    #[test]
    fn realtime_batches_requests() {
        let mut d = driver();
        d.sync().unwrap();
        let channels: Vec<(u16, u8)> = (384..384 + 40).map(|c| (c, 2)).collect();
        let values = d.request_realtime(&channels).unwrap();
        assert_eq!(values.len(), 40);
        assert_eq!(values[0], 384 * 2);
        assert_eq!(values[39], (384 + 39) * 2);
    }

    #[test]
    fn reads_datalog_status_and_dtcs() {
        let mut d = driver();
        d.sync().unwrap();
        let st = d.get_datalog_status().unwrap();
        assert_eq!(st.total_size, 0x4000);
        assert_eq!(st.space_used, 0x1234);
        let (mil, stored, pending) = d.get_dtcs().unwrap().unwrap();
        assert!(!mil);
        assert!(stored.is_empty() && pending.is_empty());
    }

    #[test]
    fn short_console_response_means_no_message() {
        let mut d = driver();
        d.sync().unwrap();
        assert_eq!(d.read_console().unwrap(), None);
    }
}
