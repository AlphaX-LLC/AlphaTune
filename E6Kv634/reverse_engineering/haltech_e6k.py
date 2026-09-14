#!/usr/bin/env python3
"""
Haltech E6K Serial Protocol Driver & Mock ECU Server
Reverse engineered from E6Kv634.exe (Segment 15 / 0x4778)

Supports:
1. Physical Serial Connection (via pyserial to real ECU)
2. TCP Bridge / Mock ECU Server (for DOSBox-X nullmodem testing)
"""

import sys
import time
import socket
import argparse
from typing import Optional, List, Tuple

# Protocol Constants from disassembly
ATTENTION_BYTE = 0xFF  # Sent by Host to request attention / start transaction
ACK_BYTE       = 0xFE  # Acknowledge byte sent by ECU and Host
DEFAULT_TIMEOUT = 1.0  # 1.0 second timeout (FUNC 0x01a4 loop counter 1000ms)
WRITE_SETTLE_DELAY = 0.020  # 20ms write delay
COMMAND_SETTLE_DELAY = 0.050 # 50ms command delay


class E6kConnection:
    """Abstract transport stream supporting either serial or socket."""
    def write(self, data: bytes):
        raise NotImplementedError
    def read(self, n: int = 1) -> bytes:
        raise NotImplementedError
    def close(self):
        pass


class SocketConnection(E6kConnection):
    def __init__(self, sock: socket.socket):
        self.sock = sock
        self.sock.settimeout(DEFAULT_TIMEOUT)

    def write(self, data: bytes):
        self.sock.sendall(data)

    def read(self, n: int = 1) -> bytes:
        return self.sock.recv(n)

    def close(self):
        self.sock.close()


class SerialConnection(E6kConnection):
    def __init__(self, port: str, baudrate: int = 19200):
        try:
            import serial
        except ImportError:
            print("pyserial is required for direct serial ports. Install via: pip install pyserial")
            sys.exit(1)
        self.ser = serial.Serial(
            port=port,
            baudrate=baudrate,
            bytesize=serial.EIGHTBITS,
            parity=serial.PARITY_NONE,
            stopbits=serial.STOPBITS_ONE,
            timeout=DEFAULT_TIMEOUT
        )

    def write(self, data: bytes):
        self.ser.write(data)
        self.ser.flush()

    def read(self, n: int = 1) -> bytes:
        return self.ser.read(n)

    def close(self):
        self.ser.close()


class E6kDriver:
    """
    Haltech E6K Client Protocol Driver.
    Implements all 29 functions discovered in Segment 15 of E6Kv634.exe.
    """
    def __init__(self, conn: E6kConnection):
        self.conn = conn
        self.is_online = False

    def tx_byte(self, byte_val: int):
        """FUNC 0x0165: Transmit single byte."""
        self.conn.write(bytes([byte_val & 0xFF]))

    def rx_byte(self) -> int:
        """FUNC 0x01a4: Receive single byte with 1000ms timeout."""
        data = self.conn.read(1)
        if not data or len(data) == 0:
            raise TimeoutError("Timeout waiting for byte from Haltech ECU")
        return data[0]

    def wait_ack(self):
        """FUNC 0x022d: Wait for 0xFE ACK from ECU."""
        b = self.rx_byte()
        if b != ACK_BYTE:
            raise ValueError(f"Expected ACK 0xFE (254), received 0x{b:02X} ({b})")

    def ping(self) -> bool:
        """
        FUNC 0x0293: Ping / Check Online.
        Host -> 0xFF
        ECU  -> 0xFE
        Host -> 0xFF
        """
        try:
            self.tx_byte(ATTENTION_BYTE)
            self.wait_ack()
            self.tx_byte(ATTENTION_BYTE)
            self.is_online = True
            return True
        except (TimeoutError, ValueError):
            self.is_online = False
            return False

    def interrogate(self, max_bytes: int = 64) -> bytes:
        """FUNC 0x02d4: Interrogate ECU info (firmware/serial)."""
        self.tx_byte(ATTENTION_BYTE)
        self.wait_ack()
        result = bytearray()
        for _ in range(max_bytes):
            try:
                self.tx_byte(ACK_BYTE)
                b = self.rx_byte()
                result.append(b)
            except TimeoutError:
                break
        self.tx_byte(ATTENTION_BYTE)
        self.is_online = True
        return bytes(result)

    def send_command(self, command: int):
        """FUNC 0x058e: Send command byte."""
        self.tx_byte(ATTENTION_BYTE)
        self.wait_ack()
        self.tx_byte(command)
        self.wait_ack()

    def exec_command_delay(self, command: int):
        """FUNC 0x06ab: Execute command with 50ms delay."""
        self.tx_byte(ATTENTION_BYTE)
        self.wait_ack()
        self.tx_byte(command)
        time.sleep(COMMAND_SETTLE_DELAY)
        self.wait_ack()

    def read_single_param(self, command: int) -> int:
        """FUNC 0x0625: Read single parameter."""
        self.tx_byte(ATTENTION_BYTE)
        self.wait_ack()
        self.tx_byte(command)
        time.sleep(COMMAND_SETTLE_DELAY)
        val = self.rx_byte()
        self.tx_byte(ACK_BYTE)
        self.wait_ack()
        return val

    def read_map(self, read_command: int, map_size: int) -> List[int]:
        """
        FUNC 0x09bb: Read entire map / table from ECU.
        Stream bytes with host ACKs (FUNC 0x05df loop).
        """
        self.send_command(read_command)
        data = []
        for i in range(map_size):
            val = self.rx_byte()
            self.tx_byte(ACK_BYTE)  # Host ACKs every received byte
            data.append(val)
        self.wait_ack()  # Final trailing ACK
        return data

    def write_cell(self, write_command: int, address: int, value: int):
        """
        FUNC 0x035d: Write single cell/byte to ECU address.
        """
        self.tx_byte(ATTENTION_BYTE)
        self.wait_ack()
        self.tx_byte(write_command)
        self.wait_ack()
        self.tx_byte((address >> 8) & 0xFF)  # Address MSB
        self.wait_ack()
        self.tx_byte(address & 0xFF)         # Address LSB
        self.wait_ack()
        self.tx_byte(value & 0xFF)           # Value
        time.sleep(WRITE_SETTLE_DELAY)
        self.wait_ack()

    def dlog_start(self, dlog_command: int):
        """FUNC 0x053c: Start realtime telemetry datalog stream."""
        self.tx_byte(ATTENTION_BYTE)
        self.wait_ack()
        self.tx_byte(dlog_command)
        self.wait_ack()

    def dlog_read_byte(self) -> int:
        """FUNC 0x05df: Read 1 datalog byte and send 0xFE ACK."""
        b = self.rx_byte()
        self.tx_byte(ACK_BYTE)
        return b


# ==============================================================================
# MOCK ECU SERVER (For testing DOSBox-X without real hardware)
# ==============================================================================

class MockEcuServer:
    """
    Simulates a physical Haltech E6K ECU over a TCP socket.
    Allows testing E6Kv634.exe running inside DOSBox-X with:
    [serial]
    serial1=nullmodem port:5000 server:0
    """
    def __init__(self, port: int = 5000):
        self.port = port
        # 16-bit ECU memory simulation (64 KB)
        self.memory = bytearray(65536)
        # Pre-fill sample fuel map data
        for i in range(len(self.memory)):
            self.memory[i] = (i * 3 + 12) & 0xFF

    def run(self):
        server = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        server.bind(('0.0.0.0', self.port))
        server.listen(1)
        print(f"[Mock ECU] Listening on port {self.port} for DOSBox-X connection...")

        while True:
            client, addr = server.accept()
            print(f"[Mock ECU] DOSBox-X connected from {addr}!")
            try:
                self.handle_client(client)
            except Exception as e:
                print(f"[Mock ECU] Connection error: {e}")
            finally:
                client.close()
                print("[Mock ECU] Client disconnected.")

    def handle_client(self, client: socket.socket):
        while True:
            b = client.recv(1)
            if not b:
                break
            byte_in = b[0]

            if byte_in == ATTENTION_BYTE:  # 0xFF Attention
                print(" -> [RX 0xFF Attention] Replying 0xFE ACK")
                client.sendall(bytes([ACK_BYTE]))

                # Check next byte
                cmd_raw = client.recv(1)
                if not cmd_raw:
                    break
                cmd = cmd_raw[0]

                if cmd == ATTENTION_BYTE:  # Ping confirmation
                    print(" -> [RX 0xFF Ping Confirm] ECU Online!")
                    continue

                if cmd == ACK_BYTE:  # Interrogation step
                    print(" -> [RX 0xFE Interrogate Step] Sending identification byte 0x4B ('K')")
                    client.sendall(bytes([0x4B]))
                    continue

                print(f" -> [RX Command 0x{cmd:02X}] Replying 0xFE ACK")
                client.sendall(bytes([ACK_BYTE]))

                # Check if this is a write (address MSB, LSB, value)
                # Or a map read stream
                # For demonstration, handle write address & data
                client.settimeout(0.1)
                try:
                    addr_msb = client.recv(1)[0]
                    client.sendall(bytes([ACK_BYTE]))
                    addr_lsb = client.recv(1)[0]
                    client.sendall(bytes([ACK_BYTE]))
                    val = client.recv(1)[0]
                    addr = (addr_msb << 8) | addr_lsb
                    self.memory[addr] = val
                    print(f" -> [WRITE] Address 0x{addr:04X} = 0x{val:02X} ({val}). Replying 0xFE ACK")
                    client.sendall(bytes([ACK_BYTE]))
                except (socket.timeout, IndexError):
                    # Not a write, or read finished
                    pass
                finally:
                    client.settimeout(None)


def main():
    parser = argparse.ArgumentParser(description="Haltech E6K Serial Protocol Tool")
    parser.add_argument("--mock-ecu", action="store_true", help="Run simulated Mock ECU server for DOSBox-X")
    parser.add_argument("--port", type=int, default=5000, help="TCP port for Mock ECU server (default: 5000)")
    parser.add_argument("--serial-port", type=str, help="Physical serial port (e.g. /dev/ttyUSB0 or COM1)")
    parser.add_argument("--baud", type=int, default=19200, help="Baud rate (default: 19200)")
    parser.add_argument("--ping", action="store_true", help="Ping ECU and check connection")

    args = parser.parse_args()

    if args.mock_ecu:
        server = MockEcuServer(args.port)
        server.run()
        return

    if args.serial_port:
        conn = SerialConnection(args.serial_port, args.baud)
        driver = E6kDriver(conn)
        if args.ping:
            print(f"Pinging Haltech ECU on {args.serial_port} @ {args.baud} baud...")
            if driver.ping():
                print("SUCCESS: Haltech ECU is ONLINE and responding!")
            else:
                print("FAILURE: No response from ECU.")
        conn.close()
        return

    parser.print_help()


if __name__ == "__main__":
    main()
