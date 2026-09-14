//! Haltech E6K Serial Communications Driver
//! Reconstructed from E6Kv634.exe (Segment 15 / 0x4778)
//!
//! Compatible with Haltech E6K, E6X, E6S, and F9 ECUs.
//! Designed for integration into LibreTune / AlphaTune.

use std::io::{Read, Write};
use std::time::{Duration, Instant};

/// Protocol constants identified in the E6Kv634 disassembly
pub const ATTENTION_BYTE: u8 = 0xFF; // Sent by Host to wake or initiate transaction
pub const ACK_BYTE: u8 = 0xFE;       // Acknowledgment byte sent by ECU and Host
pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(1000); // 1000ms byte timeout
pub const WRITE_SETTLE_DELAY: Duration = Duration::from_millis(20); // 20ms write delay
pub const COMMAND_SETTLE_DELAY: Duration = Duration::from_millis(50); // 50ms command delay

/// Supported baud rates and their corresponding 8250/16550 UART divisor latches
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum E6kBaudRate {
    Baud38400 = 38400, // Divisor 3 (CLI switch: /3)
    Baud19200 = 19200, // Divisor 6 (Default)
    Baud9600 = 9600,   // Divisor 12 (CLI switch: /9)
    Baud4800 = 4800,   // Divisor 24 (CLI switch: /4)
    Baud2400 = 2400,   // Divisor 48
    Baud1200 = 1200,   // Divisor 96
}

impl Default for E6kBaudRate {
    fn default() -> Self {
        E6kBaudRate::Baud19200
    }
}

impl E6kBaudRate {
    pub fn uart_divisor(&self) -> u16 {
        match self {
            E6kBaudRate::Baud38400 => 3,
            E6kBaudRate::Baud19200 => 6,
            E6kBaudRate::Baud9600 => 12,
            E6kBaudRate::Baud4800 => 24,
            E6kBaudRate::Baud2400 => 48,
            E6kBaudRate::Baud1200 => 96,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum E6kError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Timeout waiting for ECU response")]
    Timeout,
    #[error("Protocol error: expected ACK (0xFE), received 0x{0:02X}")]
    BadAck(u8),
    #[error("ECU reported offline / connection lost")]
    Offline,
    #[error("Cell index {index} out of bounds for map size {size}")]
    OutOfBounds { index: u16, size: u16 },
}

/// Haltech E6K Serial Driver
pub struct E6kDriver<T: Read + Write> {
    stream: T,
    baud_rate: E6kBaudRate,
    is_online: bool,
    timeout: Duration,
}

impl<T: Read + Write> E6kDriver<T> {
    /// Corresponds to FUNC 0x0001 (Driver_Create) + FUNC 0x006c (Init_UART)
    pub fn new(stream: T, baud_rate: E6kBaudRate) -> Self {
        Self {
            stream,
            baud_rate,
            is_online: false,
            timeout: DEFAULT_TIMEOUT,
        }
    }

    pub fn baud_rate(&self) -> E6kBaudRate {
        self.baud_rate
    }

    /// Corresponds to FUNC 0x07ce (Is_Online)
    pub fn is_online(&self) -> bool {
        self.is_online
    }

    /// Corresponds to FUNC 0x07b6 (Set_Offline)
    pub fn set_offline(&mut self) {
        self.is_online = false;
    }

    /// Transmit a single byte to the ECU.
    /// Corresponds to FUNC 0x0165 (TX_Byte).
    pub fn tx_byte(&mut self, b: u8) -> Result<(), E6kError> {
        self.stream.write_all(&[b])?;
        self.stream.flush()?;
        Ok(())
    }

    /// Receive a single byte from the ECU with timeout.
    /// Corresponds to FUNC 0x01a4 (RX_Byte).
    pub fn rx_byte(&mut self) -> Result<u8, E6kError> {
        let start = Instant::now();
        let mut buf = [0u8; 1];

        loop {
            match self.stream.read(&mut buf) {
                Ok(1) => return Ok(buf[0]),
                Ok(0) => {
                    if start.elapsed() > self.timeout {
                        return Err(E6kError::Timeout);
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if start.elapsed() > self.timeout {
                        return Err(E6kError::Timeout);
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(e) => return Err(E6kError::Io(e)),
            }
        }
    }

    /// Wait for the ECU to send an ACK byte (0xFE).
    /// Corresponds to FUNC 0x022d (Wait_Ack).
    pub fn wait_ack(&mut self) -> Result<(), E6kError> {
        let byte = self.rx_byte()?;
        if byte == ACK_BYTE {
            Ok(())
        } else {
            Err(E6kError::BadAck(byte))
        }
    }

    /// Ping the ECU to verify connection.
    /// Corresponds to FUNC 0x0293 (Ping_ECU).
    /// Protocol:
    ///   Host -> 0xFF (Attention)
    ///   ECU  -> 0xFE (ACK)
    ///   Host -> 0xFF (Confirm)
    pub fn ping(&mut self) -> Result<bool, E6kError> {
        self.tx_byte(ATTENTION_BYTE)?;
        match self.wait_ack() {
            Ok(()) => {
                self.tx_byte(ATTENTION_BYTE)?;
                self.is_online = true;
                Ok(true)
            }
            Err(_) => {
                self.is_online = false;
                Ok(false)
            }
        }
    }

    /// Connect and interrogate ECU info (firmware version, serial number).
    /// Corresponds to FUNC 0x02d4 (Interrogate_ECU).
    pub fn interrogate(&mut self, buffer: &mut [u8]) -> Result<usize, E6kError> {
        self.tx_byte(ATTENTION_BYTE)?;
        self.wait_ack()?;

        let mut read_bytes = 0;
        for byte_ref in buffer.iter_mut() {
            self.tx_byte(ACK_BYTE)?;
            match self.rx_byte() {
                Ok(b) => {
                    *byte_ref = b;
                    read_bytes += 1;
                }
                Err(_) => break,
            }
        }

        // Close interrogation sequence with 0xFF attention
        let _ = self.tx_byte(ATTENTION_BYTE);
        self.is_online = true;
        Ok(read_bytes)
    }

    /// Send a command byte to the ECU.
    /// Corresponds to FUNC 0x058e (Send_Command).
    /// Protocol:
    ///   Host -> 0xFF
    ///   ECU  -> 0xFE
    ///   Host -> command
    ///   ECU  -> 0xFE
    pub fn send_command(&mut self, command: u8) -> Result<(), E6kError> {
        self.tx_byte(ATTENTION_BYTE)?;
        self.wait_ack()?;
        self.tx_byte(command)?;
        self.wait_ack()?;
        Ok(())
    }

    /// Execute a command with delay.
    /// Corresponds to FUNC 0x06ab (Exec_Command_Delay).
    pub fn exec_command_delay(&mut self, command: u8) -> Result<(), E6kError> {
        self.tx_byte(ATTENTION_BYTE)?;
        self.wait_ack()?;
        self.tx_byte(command)?;
        std::thread::sleep(COMMAND_SETTLE_DELAY);
        self.wait_ack()?;
        Ok(())
    }

    /// Read a single parameter value from the ECU.
    /// Corresponds to FUNC 0x0625 (Read_Single_Param).
    pub fn read_single_param(&mut self, command: u8) -> Result<u8, E6kError> {
        self.tx_byte(ATTENTION_BYTE)?;
        self.wait_ack()?;
        self.tx_byte(command)?;
        std::thread::sleep(COMMAND_SETTLE_DELAY);
        let val = self.rx_byte()?;
        self.tx_byte(ACK_BYTE)?;
        self.wait_ack()?;
        Ok(val)
    }

    /// Read an entire map or table from the ECU.
    /// Corresponds to FUNC 0x09bb (Read_Map).
    ///
    /// # Arguments
    /// * `read_command` - Opcode for the requested page / map
    /// * `map_size`     - Number of cells/bytes to read
    /// * `progress_cb`  - Optional callback receiving (bytes_read, total_bytes)
    pub fn read_map<F>(
        &mut self,
        read_command: u8,
        map_size: usize,
        mut progress_cb: Option<F>,
    ) -> Result<Vec<u8>, E6kError>
    where
        F: FnMut(usize, usize),
    {
        // 1. Initiate read transaction via Send_Command (FUNC 0x058e)
        self.send_command(read_command)?;

        let mut data = Vec::with_capacity(map_size);

        // 2. Stream bytes with step-and-wait ACK (FUNC 0x05df loop)
        for i in 0..map_size {
            let byte = self.rx_byte()?;
            self.tx_byte(ACK_BYTE)?; // Host ACKs every received byte
            data.push(byte);

            if let Some(ref mut cb) = progress_cb {
                cb(i + 1, map_size);
            }
        }

        // 3. Final trailing ACK from ECU
        self.wait_ack()?;

        Ok(data)
    }

    /// Write a single cell or byte to the ECU.
    /// Corresponds to FUNC 0x035d (Write_Cell).
    ///
    /// # Protocol:
    ///   Host -> 0xFF
    ///   ECU  -> 0xFE
    ///   Host -> write_command
    ///   ECU  -> 0xFE
    ///   Host -> address MSB (addr >> 8)
    ///   ECU  -> 0xFE
    ///   Host -> address LSB (addr & 0xFF)
    ///   ECU  -> 0xFE
    ///   Host -> data_value
    ///   [20ms settle delay]
    ///   ECU  -> 0xFE
    pub fn write_cell(
        &mut self,
        write_command: u8,
        address: u16,
        value: u8,
    ) -> Result<(), E6kError> {
        // 1. Wakeup
        self.tx_byte(ATTENTION_BYTE)?;
        self.wait_ack()?;

        // 2. Write command
        self.tx_byte(write_command)?;
        self.wait_ack()?;

        // 3. Address MSB
        let addr_msb = ((address >> 8) & 0xFF) as u8;
        self.tx_byte(addr_msb)?;
        self.wait_ack()?;

        // 4. Address LSB
        let addr_lsb = (address & 0xFF) as u8;
        self.tx_byte(addr_lsb)?;
        self.wait_ack()?;

        // 5. Data value
        self.tx_byte(value)?;
        std::thread::sleep(WRITE_SETTLE_DELAY);

        // 6. Confirmation ACK
        self.wait_ack()?;

        Ok(())
    }

    /// Start the realtime telemetry datalog stream.
    /// Corresponds to FUNC 0x053c (Dlog_Start).
    pub fn dlog_start(&mut self, dlog_command: u8) -> Result<(), E6kError> {
        self.tx_byte(ATTENTION_BYTE)?;
        self.wait_ack()?;
        self.tx_byte(dlog_command)?;
        self.wait_ack()?;
        Ok(())
    }

    /// Read one telemetry byte from continuous datalog stream and ACK it.
    /// Corresponds to FUNC 0x05df (Dlog_Read_Byte).
    pub fn dlog_read_byte(&mut self) -> Result<u8, E6kError> {
        let b = self.rx_byte()?;
        self.tx_byte(ACK_BYTE)?; // Immediately ACK byte so ECU sends next
        Ok(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    struct MockSerial {
        input: Cursor<Vec<u8>>,
        output: Vec<u8>,
    }

    impl MockSerial {
        fn new(input_bytes: Vec<u8>) -> Self {
            Self {
                input: Cursor::new(input_bytes),
                output: Vec::new(),
            }
        }
    }

    impl Read for MockSerial {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.input.read(buf)
        }
    }

    impl Write for MockSerial {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.output.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn test_ping_success() {
        // ECU responds with 0xFE ACK
        let mock = MockSerial::new(vec![ACK_BYTE]);
        let mut driver = E6kDriver::new(mock, E6kBaudRate::Baud19200);

        assert!(driver.ping().unwrap());
        assert_eq!(driver.stream.output, vec![ATTENTION_BYTE, ATTENTION_BYTE]);
        assert!(driver.is_online());
    }

    #[test]
    fn test_write_cell_protocol() {
        // ECU responds 0xFE to: Attention, WriteCmd, AddrMSB, AddrLSB, and Value
        let mock = MockSerial::new(vec![ACK_BYTE, ACK_BYTE, ACK_BYTE, ACK_BYTE, ACK_BYTE]);
        let mut driver = E6kDriver::new(mock, E6kBaudRate::Baud19200);

        let write_cmd = 0x10;
        let address = 0x0124;
        let value = 0x7F;

        driver.write_cell(write_cmd, address, value).unwrap();

        assert_eq!(
            driver.stream.output,
            vec![
                ATTENTION_BYTE, // 0xFF
                0x10,           // Command
                0x01,           // Address MSB
                0x24,           // Address LSB
                0x7F            // Value
            ]
        );
    }

    #[test]
    fn test_read_map_protocol() {
        // ECU responds:
        // 1. 0xFE (Attention ACK)
        // 2. 0xFE (Command ACK)
        // 3. 0x11, 0x22, 0x33 (3 data bytes)
        // 4. 0xFE (Trailing ACK)
        let mock = MockSerial::new(vec![ACK_BYTE, ACK_BYTE, 0x11, 0x22, 0x33, ACK_BYTE]);
        let mut driver = E6kDriver::new(mock, E6kBaudRate::Baud19200);

        let data = driver.read_map(0x05, 3, None::<fn(usize, usize)>).unwrap();

        assert_eq!(data, vec![0x11, 0x22, 0x33]);
        assert_eq!(
            driver.stream.output,
            vec![
                ATTENTION_BYTE, // 0xFF
                0x05,           // Read Command
                ACK_BYTE,       // ACK for byte 1
                ACK_BYTE,       // ACK for byte 2
                ACK_BYTE        // ACK for byte 3
            ]
        );
    }
}
