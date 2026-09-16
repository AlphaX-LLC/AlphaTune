#!/usr/bin/env python3
"""
Haltech Platinum (BKTheta) Serial Protocol Driver & Mock ECU Server

Reverse engineered from Haltech ECU Manager 1.14 (`ECUManager.exe`).
See HALTECH_PLATINUM_SERIAL_PROTOCOL.md for the full specification.

Target device: Haltech Platinum Pro, product `MPC_Type_2` (5), variant `BKTheta` (21).

Supports:
  1. Physical serial connection (pyserial) to a real ECU via the Haltech CAN-USB
     adapter, which enumerates as a CP210x virtual COM port (e.g. /dev/ttyUSB0).
  2. TCP transport (for a nullmodem / socat bridge).
  3. A mock ECU over TCP, so the driver can be exercised with no hardware.

Usage:
    python3 haltech_platinum.py --mock-ecu --listen 5000          # terminal A
    python3 haltech_platinum.py --tcp localhost:5000 --info       # terminal B
    python3 haltech_platinum.py --port /dev/ttyUSB0 --dump-tune tune.bin
"""

from __future__ import annotations

import argparse
import socket
import struct
import sys
import threading
import time
from dataclasses import dataclass, field
from typing import Dict, List, Optional, Sequence, Tuple

# ---------------------------------------------------------------------------
# Protocol constants (recovered from com.Haltech.ECUManager.Core.SerialComs)
# ---------------------------------------------------------------------------

SYNC_BYTE = 0xFF                 # link synchronisation / idle fill
NACK_BYTE = 0xFE                 # "unsupported / not available" payload marker

SYNC_FILL_LEN = 8                # WriteSyncBytes() sends 8 x 0xFF
INTER_FRAME_PAD = 2              # 2 x 0xFF appended after every request
MAX_COMMAND_ID = 0x42            # IDs above this are treated as noise by the resync
MAX_DATA_SIZE = 64               # MaxDataSize: largest payload per request
DEFAULT_TIMEOUT = 1.0            # SerialRequest.Timeout = 1000 ms
WRITE_TIMEOUT = 0.2
LOOP_CADENCE = 0.030             # 30 ms processing loop

EEPROM_SIZE = 0x10000            # 64 KiB tune image
SERIAL_BAUD = 57600

# Command IDs
CMD_ECU_ID = 0x01
CMD_EEPROM_READ = 0x03
CMD_EEPROM_WRITE = 0x04
CMD_RESET = 0x07
CMD_DATA = 0x0B
CMD_MULTI = 0x0C
CMD_FIRMWARE_ERASE = 0x20
CMD_IS_FIRMWARE_ERASED = 0x21
CMD_FIRMWARE_WRITE = 0x23
CMD_DATALOG_READ = 0x34
CMD_DATALOG_ERASE = 0x35
CMD_ECU_DESCRIPTORS = 0x36
CMD_SET_ECU_VARIANT = 0x37
CMD_DISABLE_RAM_LOAD = 0x38
CMD_REBOOT_BOOTCODE = 0x39
CMD_DATALOG_STATUS = 0x33
CMD_GET_CONSOLE = 0x40
CMD_SEND_CONSOLE = 0x41
CMD_BLACKLIST = 0x42

# Multi-command (0x0C) sub-commands
SUB_SET_PASSWORD = 1
SUB_CHECK_PASSWORD = 2
SUB_GET_DTCS = 3
SUB_ERASE_DTCS = 4
SUB_EEPROM_RANGES = 5
SUB_CHIP_DESCRIPTORS = 6
SUB_INTERNAL_PROCESSES = 7
SUB_LONG_TERM_TRIM = 8
SUB_OBDII = 9
SUB_STATE_MACHINE = 10
SUB_DEVICE_INFO = 11

# Magic payload strings
MAGIC_HALTECH = b"HALTECH"
MAGIC_QUARTET = b"QUARTET"
MAGIC_TRODOR = b"TRODOR"

# Products / variants
PRODUCT_NAMES = {
    0: "None", 1: "Interceptor", 2: "Reytec", 3: "Pro",
    5: "MPC_Type_2", 6: "Sport", 7: "CANDevice", 8: "BigFoot",
}
BKTHETA_VARIANT = 21
MPC_TYPE_2_PRODUCT = 5

# InternalProcessStatus
PROC_DEACTIVATED, PROC_ACTIVATED, PROC_NOCHANGE, PROC_NA = 0, 1, 2, 3


class ProtocolError(RuntimeError):
    """Raised on framing, checksum or ECU-reported failures."""


class Timeout(ProtocolError):
    """Raised when a request receives no matching response in time."""


# ---------------------------------------------------------------------------
# Framing helpers
# ---------------------------------------------------------------------------

def checksum(data: bytes) -> int:
    """Additive 8-bit checksum: the wrapping sum of ``data``.

    A frame carries this sum over every byte that precedes the checksum byte,
    so verifying a complete frame means calling ``checksum(frame[:-1])``.
    """
    return sum(data) & 0xFF


def build_frame(cmd: int, req_id: int, payload: bytes = b"",
                address: Optional[int] = None, short: bool = False,
                declared_len: Optional[int] = None) -> bytes:
    """Build a request frame.

    Short form is ``CMD REQID CHK``; long form is
    ``CMD REQID LEN [ADDR:4] PAYLOAD CHK``.

    Note that LEN never counts the 4 address bytes. For the address-bearing
    *read* commands (``0x03``/``0x34``) LEN declares the number of bytes the ECU
    should return while no payload is transmitted, so ``declared_len`` is used to
    override the value derived from ``payload``.
    """
    if short:
        body = bytes([cmd, req_id])
        return body + bytes([(cmd + req_id) & 0xFF])

    length = len(payload) if declared_len is None else declared_len
    frame = bytearray([cmd, req_id, length & 0xFF])
    if address is not None:
        frame += struct.pack(">I", address & 0xFFFFFFFF)
    frame += payload
    frame.append(sum(frame) & 0xFF)
    return bytes(frame)


#: Commands whose request carries a 4-byte address but *no* data payload.
#: Their LEN field declares how many bytes to return, not how many are sent.
ADDRESS_READ_CMDS = frozenset({CMD_EEPROM_READ, CMD_DATALOG_READ})


def parse_response(frame: bytes, has_address: bool) -> Tuple[int, int, int, Optional[int], bytes]:
    """Split a response frame into (cmd, req_id, length, address, data)."""
    if len(frame) < 4:
        raise ProtocolError(f"response too short: {frame.hex()}")
    cmd, req_id, length = frame[0], frame[1], frame[2]
    idx = 3
    address = None
    if has_address:
        if len(frame) < 7:
            raise ProtocolError(f"address-bearing response too short: {frame.hex()}")
        address = struct.unpack(">I", frame[3:7])[0]
        idx = 7
    data = frame[idx:-1]
    if checksum(frame[:-1]) != frame[-1]:
        raise ProtocolError(f"bad checksum: {frame.hex()}")
    return cmd, req_id, length, address, data


# ---------------------------------------------------------------------------
# Transports
# ---------------------------------------------------------------------------

class Transport:
    """Abstract byte-stream transport."""

    def write(self, data: bytes) -> None:
        raise NotImplementedError

    def read(self, n: int) -> bytes:
        raise NotImplementedError

    def close(self) -> None:
        pass


class SocketTransport(Transport):
    def __init__(self, host: str, port: int, timeout: float = DEFAULT_TIMEOUT):
        self.sock = socket.create_connection((host, port), timeout=timeout)
        self.sock.settimeout(timeout)
        self.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)

    def write(self, data: bytes) -> None:
        self.sock.sendall(data)

    def read(self, n: int) -> bytes:
        return self.sock.recv(n)

    def close(self) -> None:
        self.sock.close()


class SerialTransport(Transport):
    def __init__(self, port: str, baudrate: int = SERIAL_BAUD,
                 timeout: float = DEFAULT_TIMEOUT):
        try:
            import serial  # noqa: WPS433 (optional dependency)
        except ImportError:
            sys.exit("pyserial is required for --port. Install with: pip install pyserial")
        self.ser = serial.Serial(
            port=port,
            baudrate=baudrate,
            bytesize=serial.EIGHTBITS,
            parity=serial.PARITY_NONE,
            stopbits=serial.STOPBITS_ONE,
            timeout=timeout,
            write_timeout=WRITE_TIMEOUT,
        )

    def write(self, data: bytes) -> None:
        self.ser.write(data)
        self.ser.flush()

    def read(self, n: int) -> bytes:
        return self.ser.read(n)

    def close(self) -> None:
        self.ser.close()


# ---------------------------------------------------------------------------
# Driver
# ---------------------------------------------------------------------------

@dataclass
class EcuDescriptor:
    product_id: int = 0
    in_boot_mode: bool = False
    boot_code_version: int = 0
    firmware: Tuple[int, int, int, int] = (0, 0, 0, 0)
    variant: int = 0
    serial: str = ""

    @property
    def product_name(self) -> str:
        return PRODUCT_NAMES.get(self.product_id, f"Unknown({self.product_id})")

    @property
    def is_bk_theta(self) -> bool:
        return self.variant == BKTHETA_VARIANT or self.product_id == MPC_TYPE_2_PRODUCT

    def __str__(self) -> str:
        fw = ".".join(str(x) for x in self.firmware)
        return (f"{self.product_name} (product {self.product_id}, variant {self.variant}) "
                f"fw {fw} boot {self.boot_code_version} s/n {self.serial}"
                f"{' [BOOT MODE]' if self.in_boot_mode else ''}")


@dataclass
class DatalogStatus:
    status: int = 0
    space_used: int = 0
    total_size: int = 0
    reboot_required: bool = False
    active_profile: int = 0
    aux_devices: bytes = b""


@dataclass
class EcuId:
    product_type: int = 0
    firmware_series: int = 0
    firmware_version: int = 0


@dataclass
class Range:
    address: int
    length: int


class HaltechPlatinumDriver:
    """Host-side implementation of the Haltech Platinum (BKTheta) protocol."""

    def __init__(self, transport: Transport, verbose: bool = False):
        self.t = transport
        self.verbose = verbose
        self._req_id = 0
        self._rx = bytearray()
        self.descriptor: Optional[EcuDescriptor] = None

    # -- low level ---------------------------------------------------------

    def _next_id(self) -> int:
        self._req_id = (self._req_id + 1) & 0xFF
        if self._req_id == 0:
            self._req_id = 1
        return self._req_id

    def _log(self, msg: str) -> None:
        if self.verbose:
            print(f"[plt] {msg}", file=sys.stderr)

    def _fill(self, n: int) -> None:
        """Read exactly n more bytes from the transport into the RX buffer."""
        deadline = time.monotonic() + DEFAULT_TIMEOUT
        while len(self._rx) < n:
            if time.monotonic() > deadline:
                raise Timeout(f"timed out waiting for {n} bytes (have {len(self._rx)})")
            try:
                chunk = self.t.read(max(1, n - len(self._rx)))
            except (socket.timeout, TimeoutError):
                continue
            if not chunk:
                raise Timeout("transport closed")
            self._rx += chunk

    def _resync(self) -> None:
        """Drop bytes until the stream is positioned on a plausible frame header.

        The ECU interleaves 0xFF idle fill; a command ID must be in 1..0x42.
        """
        while True:
            self._fill(1)
            b = self._rx[0]
            if 1 <= b <= MAX_COMMAND_ID:
                return
            self._rx.pop(0)

    def request(self, cmd: int, payload: bytes = b"", address: Optional[int] = None,
                short: bool = False, expect_address: Optional[bool] = None,
                retries: int = 3,
                declared_len: Optional[int] = None) -> Tuple[int, int, Optional[int], bytes]:
        """Send one request and return (req_id, length, address, data).

        Retries the whole transaction on timeout when ``retries`` > 0.
        """
        last: Optional[Exception] = None
        for attempt in range(retries + 1):
            try:
                return self._request_once(cmd, payload, address, short, expect_address,
                                          declared_len)
            except Timeout as exc:
                last = exc
                self._log(f"timeout on cmd 0x{cmd:02X} (attempt {attempt + 1}), resyncing")
                self._rx.clear()
                self.sync()
        raise Timeout(f"cmd 0x{cmd:02X} failed after {retries + 1} attempts: {last}")

    def _request_once(self, cmd: int, payload: bytes, address: Optional[int],
                      short: bool, expect_address: Optional[bool],
                      declared_len: Optional[int] = None) -> Tuple[int, int, Optional[int], bytes]:
        req_id = self._next_id()
        frame = build_frame(cmd, req_id, payload, address, short, declared_len)
        self._log(f"TX {frame.hex(' ')}")
        self.t.write(frame + bytes([SYNC_BYTE]) * INTER_FRAME_PAD)

        has_address = address is not None if expect_address is None else expect_address

        deadline = time.monotonic() + DEFAULT_TIMEOUT
        while True:
            if time.monotonic() > deadline:
                raise Timeout(f"no response to cmd 0x{cmd:02X}")
            self._resync()
            if len(self._rx) < 3:
                self._fill(3)
            rcmd, rreq, rlen = self._rx[0], self._rx[1], self._rx[2]
            total = rlen + (8 if has_address else 4)
            self._fill(total)
            frame = bytes(self._rx[:total])
            del self._rx[:total]

            if rcmd != cmd or rreq != req_id:
                self._log(f"RX {frame.hex(' ')} (stale/unmatched, ignoring)")
                continue
            self._log(f"RX {frame.hex(' ')}")
            _, _, length, addr, data = parse_response(frame, has_address)
            return req_id, length, addr, data

    # -- link --------------------------------------------------------------

    def sync(self, timeout: float = 2.0) -> None:
        """Flush 0xFF until the ECU answers with 0xFF (link synchronised)."""
        self._log("synchronising")
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            self.t.write(bytes([SYNC_BYTE]) * SYNC_FILL_LEN)
            try:
                self._fill(1)
            except Timeout:
                continue
            b = self._rx[0]
            if b == SYNC_BYTE:
                self._rx.clear()
                self._log("link synchronised")
                return
            self._rx.clear()
        raise Timeout("could not synchronise with the ECU")

    # -- identity ----------------------------------------------------------

    def get_ecu_id(self) -> EcuId:
        _, _, _, data = self.request(CMD_ECU_ID, short=True)
        if len(data) < 3:
            raise ProtocolError(f"short ECU ID response: {data.hex()}")
        return EcuId(product_type=data[0], firmware_series=data[1], firmware_version=data[2])

    def get_descriptors(self, retries: int = 8) -> EcuDescriptor:
        """Read the 0x36 descriptor frame — the handshake that gates everything."""
        last: Optional[Exception] = None
        for _ in range(retries):
            try:
                _, _, _, data = self.request(CMD_ECU_DESCRIPTORS, short=True, retries=0)
                break
            except (Timeout, ProtocolError) as exc:
                last = exc
        else:
            raise ProtocolError(f"handshake failed after {retries} attempts: {last}")

        if len(data) < 14:
            raise ProtocolError(f"descriptor payload too short: {data.hex()}")
        desc = EcuDescriptor(
            product_id=data[0],
            in_boot_mode=(data[1] == 1),
            boot_code_version=data[2],
            firmware=(data[3], data[4], data[5], data[6]),
            variant=data[7],
            serial="".join(f"{b:02d}" for b in data[8:14]),
        )
        self.descriptor = desc
        return desc

    def get_chip_descriptors(self) -> List[Tuple[int, int, int]]:
        """Internal chip inventory: (chip type, field, field)."""
        _, _, _, data = self.request(CMD_MULTI, bytes([SUB_CHIP_DESCRIPTORS]), retries=2)
        chips = []
        for i in range(0, len(data) - 3, 4):
            ctype = struct.unpack_from("<H", data, i)[0]
            a, b = data[i + 2], data[i + 3]
            if a != 0xFF or b != 0xFF:
                chips.append((ctype, a, b))
        return chips

    # -- EEPROM (tune) -----------------------------------------------------

    def read_eeprom(self, address: int, length: int) -> bytes:
        if not 0 < length <= MAX_DATA_SIZE:
            raise ValueError(f"length must be 1..{MAX_DATA_SIZE}")
        _, _, addr, data = self.request(CMD_EEPROM_READ, address=address,
                                        expect_address=True, declared_len=length)
        if addr != address:
            raise ProtocolError(f"address echo mismatch: {addr:#x} != {address:#x}")
        if len(data) != length:
            raise ProtocolError(f"short read: asked {length}, got {len(data)}")
        return data

    def write_eeprom(self, address: int, data: bytes) -> None:
        """Write one block. The ECU echoes the request verbatim as the ACK."""
        if not 0 < len(data) <= MAX_DATA_SIZE:
            raise ValueError(f"block must be 1..{MAX_DATA_SIZE} bytes")
        self.request(CMD_EEPROM_WRITE, payload=data, address=address,
                     expect_address=True)

    def get_eeprom_ranges(self, changes_counter: int = 0,
                          reset_connection: bool = False) -> Tuple[bool, int, List[Range]]:
        """Ask which EEPROM regions changed.

        Returns (is_nack, changes_counter, ranges). ``is_nack`` means the ECU
        rejected the counter and a full download is required.
        """
        payload = bytes([SUB_EEPROM_RANGES, 1 if reset_connection else 0]) + \
            struct.pack(">I", changes_counter & 0xFFFFFFFF)
        _, _, _, data = self.request(CMD_MULTI, payload)

        if len(data) == 2 and data[0] == NACK_BYTE:
            return True, 0, []
        if len(data) < 5:
            raise ProtocolError(f"short range response: {data.hex()}")

        counter = struct.unpack(">I", data[1:5])[0]
        ranges: List[Range] = []
        body = data[5:]                      # 6 bytes per record
        for i in range(len(body) // 6):
            r = body[i * 6:i * 6 + 6]
            address = struct.unpack(">I", r[0:4])[0]
            # A record is {u32 address, u16 length} — the only interpretation
            # that is self-consistent with both the 6-byte stride and the
            # (len - 8) / 6 record count.
            #
            # WARNING: ECU Manager 1.14 reads the length from r[5] and r[6]
            # (i.e. one byte late, reaching into the following record). That
            # cannot be right for every record, so it is treated here as an
            # off-by-one in the vendor tool. This field is the single place
            # where the reference implementation is internally inconsistent and
            # *must* be validated against real hardware — see
            # HALTECH_PLATINUM_SERIAL_PROTOCOL.md §11 item 3.
            length = struct.unpack(">H", r[4:6])[0]
            ranges.append(Range(address, length))
        return False, counter, ranges

    def set_ram_load(self, enable: bool) -> None:
        """Inhibit (enable=False) or allow (enable=True) RAM load.

        Inhibiting is mandatory before writing EEPROM so the ECU's internal
        processes don't overwrite the freshly written calibration.

        The frame is ``38 REQID 01 flag CHK`` — a *single* payload byte where
        ``1`` inhibits and ``0`` allows RAM load.
        """
        self.request(CMD_DISABLE_RAM_LOAD, bytes([0 if enable else 1]))

    def set_internal_processes(self, eeprom_writes: int, safe_mode: int = PROC_NOCHANGE,
                               retries: int = 10) -> bool:
        for _ in range(retries):
            _, _, _, data = self.request(
                CMD_MULTI, bytes([SUB_INTERNAL_PROCESSES, eeprom_writes, safe_mode]))
            if len(data) >= 2 and data[0] == NACK_BYTE:
                return True
            if all(b in (PROC_NA, eeprom_writes, safe_mode) for b in data[2:]):
                return True
        return False

    def download_tune(self, size: int = EEPROM_SIZE,
                      progress: bool = True) -> bytes:
        """Read the whole tune image, using the change counter to skip unchanged
        regions when the ECU supports it."""
        image = bytearray(size)
        full = False
        counter = 0
        try:
            is_nack, counter, ranges = self.get_eeprom_ranges(reset_connection=True)
            full = is_nack or not ranges
        except ProtocolError:
            full = True

        if full:
            ranges = [Range(0, size)]

        total = sum(r.length for r in ranges)
        done = 0
        for r in ranges:
            offset = 0
            while offset < r.length:
                n = min(MAX_DATA_SIZE, r.length - offset)
                addr = r.address + offset
                image[addr:addr + n] = self.read_eeprom(addr, n)
                offset += n
                done += n
                if progress and total:
                    pct = 100 * done // total
                    print(f"\r  downloading {pct:3d}% ({done}/{total} bytes)", end="",
                          file=sys.stderr)
        if progress:
            print(file=sys.stderr)
        return bytes(image)

    def upload_tune(self, image: bytes, current: Optional[bytes] = None,
                    progress: bool = True) -> int:
        """Burn a tune image, writing only blocks that differ.

        Returns the number of blocks actually written.
        """
        if len(image) != EEPROM_SIZE:
            raise ValueError(f"image must be exactly {EEPROM_SIZE} bytes, got {len(image)}")

        self.set_ram_load(enable=False)
        if not self.set_internal_processes(PROC_DEACTIVATED):
            raise ProtocolError("ECU refused to halt internal EEPROM writes")

        written = 0
        try:
            for addr in range(0, EEPROM_SIZE, MAX_DATA_SIZE):
                block = image[addr:addr + MAX_DATA_SIZE]
                if current is not None and current[addr:addr + MAX_DATA_SIZE] == block:
                    continue
                self.write_eeprom(addr, block)
                written += 1
                if progress:
                    pct = 100 * (addr + len(block)) // EEPROM_SIZE
                    print(f"\r  uploading   {pct:3d}%  ({written} blocks)", end="",
                          file=sys.stderr)
        finally:
            if progress:
                print(file=sys.stderr)
            self.set_ram_load(enable=True)
            self.set_internal_processes(PROC_ACTIVATED)
        return written

    # -- realtime ----------------------------------------------------------

    def request_realtime(self, channels: Sequence[Tuple[int, int]]) -> List[int]:
        """Request live channel values.

        ``channels`` is a sequence of (channel_type, byte_count) pairs. Returns
        values in the same order. The protocol allows up to 32 channels or 64
        payload bytes per frame, so longer lists are split automatically.
        """
        results: List[int] = []
        batch: List[Tuple[int, int]] = []
        batch_bytes = 0

        def flush() -> None:
            nonlocal batch, batch_bytes
            if not batch:
                return
            payload = b"".join(struct.pack(">H", c[0]) for c in batch)
            _, _, _, data = self.request(CMD_DATA, payload)
            pos = 0
            for _, width in batch:
                value = 0
                for j in range(width):
                    value = (value << 8) | data[pos + j]
                results.append(value)
                pos += width
            batch, batch_bytes = [], 0

        for ctype, width in channels:
            if batch and (len(batch) >= 32 or batch_bytes + width > MAX_DATA_SIZE):
                flush()
            batch.append((ctype, width))
            batch_bytes += width
        flush()
        return results

    def get_datalog_status(self) -> DatalogStatus:
        _, _, _, data = self.request(CMD_DATALOG_STATUS, short=True)
        if len(data) < 9:
            raise ProtocolError(f"short datalog status: {data.hex()}")
        return DatalogStatus(
            status=data[0],
            space_used=struct.unpack(">I", data[1:5])[0],
            total_size=struct.unpack(">I", data[5:9])[0],
            reboot_required=len(data) > 9 and data[9] == 1,
            active_profile=data[10] if len(data) > 10 else 0,
            aux_devices=bytes(data[11:]) if len(data) > 11 else b"",
        )

    def read_datalog(self, address: int, length: int) -> Optional[bytes]:
        """Read a datalog block. Returns None at end-of-log (LEN == 0)."""
        _, _, _, data = self.request(CMD_DATALOG_READ, address=address,
                                     expect_address=True, declared_len=length)
        return None if not data else data

    def download_datalog(self, address: int = 0, block: int = MAX_DATA_SIZE
                         ) -> bytes:
        out = bytearray()
        while True:
            chunk = self.read_datalog(address, block)
            if chunk is None:
                break
            out += chunk
            address += len(chunk)
            if len(chunk) < block:
                break
        return bytes(out)

    def erase_datalog(self) -> None:
        self.request(CMD_DATALOG_ERASE, MAGIC_HALTECH)

    # -- diagnostics & misc ------------------------------------------------

    def get_dtcs(self) -> Tuple[bool, List[int], List[int]]:
        """Returns (mil, stored_dtcs, pending_dtcs)."""
        _, _, _, data = self.request(CMD_MULTI, bytes([SUB_GET_DTCS]))
        if not data or data[0] == NACK_BYTE:
            return False, [], []
        mil = data[0] == 1
        stored_n = data[1]
        pending_n = data[2]
        body = data[3:]
        stored = [struct.unpack_from(">H", body, 2 * i)[0] for i in range(stored_n)]
        pending = [struct.unpack_from(">H", body, 2 * (stored_n + i))[0]
                   for i in range(pending_n)]
        return mil, stored, pending

    def erase_dtcs(self) -> None:
        self.request(CMD_MULTI, bytes([SUB_ERASE_DTCS]))

    def reset_long_term_trims(self, flags: int = 0xFFFF) -> None:
        self.request(CMD_MULTI, bytes([SUB_LONG_TERM_TRIM]) + struct.pack(">H", flags))

    def read_console(self) -> Optional[str]:
        _, _, _, data = self.request(CMD_GET_CONSOLE, short=True)
        if len(data) < 2:
            return None
        length = data[0]
        if length <= 1:
            return None
        return bytes(data[2:2 + length - 1]).decode("ascii", "replace")

    def send_console(self, message: str) -> None:
        self.request(CMD_SEND_CONSOLE, message.encode("ascii"))

    def reset_ecu(self) -> None:
        """Best-effort reset. See §11.1 — do not wait for a response."""
        req_id = self._next_id()
        frame = bytes([CMD_RESET, CMD_RESET, (CMD_RESET * 2) & 0xFF])
        self.t.write(frame + bytes([SYNC_BYTE]) * INTER_FRAME_PAD)
        self._rx.clear()

    def reboot_to_bootcode(self) -> None:
        self.request(CMD_REBOOT_BOOTCODE, MAGIC_QUARTET)

    def set_ecu_variant(self, variant: int) -> None:
        self.request(CMD_SET_ECU_VARIANT, MAGIC_TRODOR + bytes([variant]))

    def set_blacklist(self, enable: bool) -> None:
        self.request(CMD_BLACKLIST, bytes([0xE1 if enable else 0xE0]))

    def close(self) -> None:
        self.t.close()


# ---------------------------------------------------------------------------
# Mock ECU
# ---------------------------------------------------------------------------

class MockEcu:
    """A minimal Haltech Platinum emulator.

    Implements enough of the protocol to exercise the driver without hardware:
    synchronisation, the 0x36 descriptor, EEPROM read/write, change-counter
    ranges, realtime channels, datalog status, DTCs and the console channel.
    """

    def __init__(self, eeprom: Optional[bytes] = None,
                 descriptor: Optional[EcuDescriptor] = None):
        self.eeprom = bytearray(eeprom or bytes(EEPROM_SIZE))
        self.descriptor = descriptor or EcuDescriptor(
            product_id=MPC_TYPE_2_PRODUCT,
            in_boot_mode=False,
            boot_code_version=1,
            firmware=(1, 13, 0, 0),
            variant=BKTHETA_VARIANT,
            serial="012345678901",
        )
        self.changes_counter = 1
        self.changed: List[Range] = []
        self.ram_load_inhibited = False
        self.internal_writes = PROC_ACTIVATED
        self.password_locked = False
        self.console: List[str] = []
        self.datalog_status = 0
        self.datalog_size = 0x4000
        self.datalog_used = 0x1000
        self.reset_count = 0
        self._rx = bytearray()

    # -- helpers -----------------------------------------------------------

    @staticmethod
    def _frame(cmd: int, req_id: int, payload: bytes, address: Optional[int]) -> bytes:
        body = bytearray([cmd, req_id, len(payload)])
        if address is not None:
            body += struct.pack(">I", address)
        body += payload
        body.append(sum(body) & 0xFF)
        return bytes(body)

    def _mark_changed(self, addr: int, length: int) -> None:
        self.changed.append(Range(addr, length))
        self.changes_counter += 1

    # -- dispatch ----------------------------------------------------------

    def handle(self, data: bytes) -> bytes:
        """Feed raw bytes in; return raw bytes to send back."""
        self._rx += data
        out = bytearray()

        # Mirror the host's 0xFF handshake: echo sync fill.
        while self._rx and self._rx[0] == SYNC_BYTE:
            self._rx.pop(0)
            out.append(SYNC_BYTE)

        while self._rx:
            cmd = self._rx[0]
            if cmd < 1 or cmd > MAX_COMMAND_ID:
                self._rx.pop(0)
                continue
            if len(self._rx) < 3:
                break

            # Short-form commands carry no LEN byte.
            if cmd in (CMD_ECU_ID, CMD_RESET, CMD_IS_FIRMWARE_ERASED,
                       CMD_DATALOG_STATUS, CMD_ECU_DESCRIPTORS, CMD_GET_CONSOLE):
                if len(self._rx) < 3:
                    break
                frame = bytes(self._rx[:3])
                del self._rx[:3]
                resp = self._dispatch(cmd, frame[1], b"", None)
                if resp:
                    out += resp
                continue

            length = self._rx[2]
            has_addr = cmd in (CMD_EEPROM_READ, CMD_EEPROM_WRITE,
                               CMD_DATALOG_READ, CMD_FIRMWARE_WRITE)
            if cmd in ADDRESS_READ_CMDS:
                # Read requests carry the address but no data; LEN declares how
                # many bytes the ECU should return.
                total = 8
                req_data_len = 0
            else:
                total = length + (8 if has_addr else 4)
                req_data_len = length
            if len(self._rx) < total:
                break
            frame = bytes(self._rx[:total])
            del self._rx[:total]

            req_id = frame[1]
            address = struct.unpack(">I", frame[3:7])[0] if has_addr else None
            payload = frame[7:7 + req_data_len] if has_addr else frame[3:3 + req_data_len]
            resp = self._dispatch(cmd, req_id, payload, address, length)
            if resp:
                out += resp

        return bytes(out)

    def _dispatch(self, cmd: int, req_id: int, payload: bytes,
                  address: Optional[int], req_len: Optional[int] = None) -> bytes:
        if cmd == CMD_ECU_DESCRIPTORS:
            d = self.descriptor
            body = bytes([d.product_id, 1 if d.in_boot_mode else 0, d.boot_code_version,
                          d.firmware[0], d.firmware[1], d.firmware[2], d.firmware[3],
                          d.variant]) + bytes(
                int(d.serial[i:i + 2]) for i in range(0, 12, 2))
            return self._frame(cmd, req_id, body, None)

        if cmd == CMD_ECU_ID:
            return self._frame(cmd, req_id, bytes([5, 1, 13]), None)

        if cmd == CMD_EEPROM_READ:
            assert address is not None
            length = req_len if req_len is not None else len(payload)
            if self.password_locked:
                # A locked tune answers with a bare 6-byte frame.
                return self._frame(cmd, req_id, bytes([0x00, 0x00]), address)
            return self._frame(cmd, req_id, bytes(self.eeprom[address:address + length]),
                               address)

        if cmd == CMD_EEPROM_WRITE:
            assert address is not None
            # A calibration write always lands; the RAM-load inhibit and the
            # internal-process halt exist to stop the ECU clobbering it
            # afterwards, not to gate the write itself.
            self.eeprom[address:address + len(payload)] = payload
            self._mark_changed(address, len(payload))
            # The ECU echoes the request verbatim.
            return self._frame(cmd, req_id, payload, address)

        if cmd == CMD_DISABLE_RAM_LOAD:
            # 38 REQID 01 flag CHK ; 1 = inhibit RAM load, 0 = allow
            self.ram_load_inhibited = payload[:1] == b"\x01"
            return self._frame(cmd, req_id, payload, None)

        if cmd == CMD_DATA:
            values = bytearray()
            for i in range(0, len(payload), 2):
                channel = struct.unpack_from(">H", payload, i)[0]
                theta = time.monotonic()
                # Deterministic synthetic values.
                values += struct.pack(">H", (channel * 7919 + int(theta * 100)) & 0xFFFF)
            return self._frame(cmd, req_id, bytes(values), None)

        if cmd == CMD_DATALOG_STATUS:
            body = bytes([self.datalog_status]) + struct.pack(">I", self.datalog_used) \
                + struct.pack(">I", self.datalog_size) + bytes([0, 0, 0x10, 0x00, 0x00])
            return self._frame(cmd, req_id, body, None)

        if cmd == CMD_DATALOG_READ:
            assert address is not None
            length = req_len if req_len is not None else len(payload)
            remaining = max(0, self.datalog_used - address)
            n = min(length, remaining)
            # LEN == 0 signals end-of-log.
            chunk = bytes((address + i) & 0xFF for i in range(n))
            return self._frame(cmd, req_id, chunk, address)

        if cmd == CMD_DATALOG_ERASE:
            self.datalog_status = 0
            self.datalog_used = 0
            return self._frame(cmd, req_id, payload, None)

        if cmd == CMD_RESET:
            self.reset_count += 1
            return b""       # reset is fire-and-forget

        if cmd == CMD_MULTI:
            return self._dispatch_multi(cmd, req_id, payload)

        if cmd == CMD_GET_CONSOLE:
            if self.console:
                msg = self.console.pop(0).encode("ascii")
                return self._frame(cmd, req_id, bytes([len(msg) + 1, 1]) + msg, None)
            return self._frame(cmd, req_id, bytes([1, 0]), None)

        if cmd == CMD_SEND_CONSOLE:
            self.console.append(payload.decode("ascii", "replace"))
            return self._frame(cmd, req_id, payload, None)

        # Unknown / unsupported: NACK
        return self._frame(cmd, req_id, bytes([NACK_BYTE]), None)

    def _dispatch_multi(self, cmd: int, req_id: int, payload: bytes) -> bytes:
        if not payload:
            return self._frame(cmd, req_id, bytes([NACK_BYTE]), None)
        sub = payload[0]
        tail = payload[1:]

        if sub == SUB_EEPROM_RANGES:
            reset = bool(tail[0]) if tail else False
            counter = struct.unpack(">I", tail[1:5])[0] if len(tail) >= 5 else 0
            if reset:
                self.changed.clear()
            if counter and counter != self.changes_counter:
                return self._frame(cmd, req_id, bytes([sub, NACK_BYTE]), None)
            body = bytes([sub]) + struct.pack(">I", self.changes_counter)
            for r in self.changed:
                # {u32 address, u16 length}
                body += struct.pack(">I", r.address) + struct.pack(">H", r.length)
            return self._frame(cmd, req_id, body, None)

        if sub == SUB_CHIP_DESCRIPTORS:
            body = bytes([sub]) + bytes([1, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF])
            return self._frame(cmd, req_id, body, None)

        if sub == SUB_GET_DTCS:
            return self._frame(cmd, req_id, bytes([sub, 0, 0, 0]), None)

        if sub == SUB_ERASE_DTCS:
            return self._frame(cmd, req_id, bytes([sub, 1]), None)

        if sub == SUB_INTERNAL_PROCESSES:
            self.internal_writes = tail[0] if tail else PROC_NOCHANGE
            body = bytes([sub, self.internal_writes, tail[1] if len(tail) > 1
                          else PROC_NOCHANGE])
            return self._frame(cmd, req_id, body, None)

        if sub == SUB_SET_PASSWORD or sub == SUB_CHECK_PASSWORD:
            return self._frame(cmd, req_id, bytes([sub, 3]), None)

        return self._frame(cmd, req_id, bytes([sub, NACK_BYTE]), None)


class MockEcuServer:
    """TCP server exposing a MockEcu (one client at a time)."""

    def __init__(self, host: str = "127.0.0.1", port: int = 5000,
                 ecu: Optional[MockEcu] = None, verbose: bool = False):
        self.host = host
        self.port = port
        self.ecu = ecu or MockEcu()
        self.verbose = verbose
        self._stop = threading.Event()

    def serve_forever(self) -> None:
        srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        srv.bind((self.host, self.port))
        srv.listen(1)
        print(f"Mock Haltech Platinum (BKTheta) listening on {self.host}:{self.port}",
              file=sys.stderr)
        print(f"  {self.ecu.descriptor}", file=sys.stderr)
        srv.settimeout(1.0)
        try:
            while not self._stop.is_set():
                try:
                    conn, addr = srv.accept()
                except socket.timeout:
                    continue
                print(f"client connected from {addr}", file=sys.stderr)
                conn.settimeout(DEFAULT_TIMEOUT)
                self._serve_client(conn)
                print("client disconnected", file=sys.stderr)
        finally:
            srv.close()

    def _serve_client(self, conn: socket.socket) -> None:
        try:
            while not self._stop.is_set():
                try:
                    data = conn.recv(4096)
                except socket.timeout:
                    continue
                if not data:
                    return
                if self.verbose:
                    print(f"RX {data.hex(' ')}", file=sys.stderr)
                reply = self.ecu.handle(data)
                if reply:
                    if self.verbose:
                        print(f"TX {reply.hex(' ')}", file=sys.stderr)
                    conn.sendall(reply)
        except OSError:
            pass
        finally:
            conn.close()

    def stop(self) -> None:
        self._stop.set()


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------

def open_transport(args) -> Transport:
    if args.port:
        return SerialTransport(args.port)
    if args.tcp:
        host, _, port = args.tcp.partition(":")
        return SocketTransport(host or "127.0.0.1", int(port or 5000))
    sys.exit("specify --port <serial device> or --tcp host:port")


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--port", help="serial device, e.g. /dev/ttyUSB0")
    p.add_argument("--tcp", help="host:port TCP transport")
    p.add_argument("--mock-ecu", action="store_true",
                   help="run a mock ECU server instead of talking to hardware")
    p.add_argument("--listen", type=int, default=5000,
                   help="mock ECU TCP port (default 5000)")
    p.add_argument("--host", default="127.0.0.1", help="mock ECU bind address")
    p.add_argument("--info", action="store_true", help="print ECU identity and exit")
    p.add_argument("--dump-tune", metavar="FILE", help="download tune image to FILE")
    p.add_argument("--upload-tune", metavar="FILE", help="burn tune image from FILE")
    p.add_argument("--read", metavar="ADDR:LEN", help="read EEPROM, e.g. 0x100:16")
    p.add_argument("--realtime", metavar="CH[,CH...]",
                   help="poll realtime channels (decimal/hex), e.g. 384,385")
    p.add_argument("--dtcs", action="store_true", help="read fault codes")
    p.add_argument("--console", action="store_true", help="drain the console channel")
    p.add_argument("-v", "--verbose", action="store_true", help="log every frame")
    args = p.parse_args()

    if args.mock_ecu:
        MockEcuServer(host=args.host, port=args.listen, verbose=args.verbose).serve_forever()
        return 0

    drv = HaltechPlatinumDriver(open_transport(args), verbose=args.verbose)
    try:
        drv.sync()
        desc = drv.get_descriptors()
        print(f"ECU: {desc}")
        print(f"ECU ID: {drv.get_ecu_id()}")

        if args.info and not any([args.dump_tune, args.upload_tune, args.read,
                                  args.realtime, args.dtcs, args.console]):
            return 0

        if args.dump_tune:
            image = drv.download_tune()
            with open(args.dump_tune, "wb") as fh:
                fh.write(image)
            print(f"wrote {len(image)} bytes to {args.dump_tune}")

        if args.upload_tune:
            with open(args.upload_tune, "rb") as fh:
                image = fh.read()
            written = drv.upload_tune(image)
            print(f"burned {written} blocks")

        if args.read:
            addr_s, _, len_s = args.read.partition(":")
            addr, length = int(addr_s, 0), int(len_s, 0) or 1
            data = drv.read_eeprom(addr, length)
            print(f"{addr:#06x}: {data.hex(' ')}")

        if args.realtime:
            channels = [(int(c, 0), 2) for c in args.realtime.split(",")]
            values = drv.request_realtime(channels)
            for (ctype, _), value in zip(channels, values):
                print(f"  channel {ctype} = {value}")

        if args.dtcs:
            mil, stored, pending = drv.get_dtcs()
            print(f"MIL={'on' if mil else 'off'} stored={stored} pending={pending}")

        if args.console:
            for _ in range(20):
                msg = drv.read_console()
                if msg is None:
                    break
                print(f"  {msg}")
        return 0
    finally:
        drv.close()


if __name__ == "__main__":
    sys.exit(main())
