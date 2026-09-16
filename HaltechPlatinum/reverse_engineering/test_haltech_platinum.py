#!/usr/bin/env python3
"""Self-test for the Haltech Platinum (BKTheta) driver against the mock ECU.

Runs the driver over a real TCP socket against `MockEcuServer`, so the framing,
checksum, synchronisation and workflow logic are all exercised end to end with
no hardware attached.

    python3 test_haltech_platinum.py
"""

import os
import sys
import threading
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import haltech_platinum as hp  # noqa: E402

PORT = 5599
FAILED = []


def check(name, cond, extra=""):
    print(f"{'PASS' if cond else 'FAIL'}  {name}{('  ' + str(extra)) if extra else ''}")
    if not cond:
        FAILED.append(name)


def main() -> int:
    # Seed the mock with a recognisable 64 KiB pattern.
    seed = bytes((i * 7 + (i >> 8)) & 0xFF for i in range(hp.EEPROM_SIZE))
    ecu = hp.MockEcu(eeprom=seed)
    srv = hp.MockEcuServer(port=PORT, ecu=ecu)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    time.sleep(0.4)

    drv = hp.HaltechPlatinumDriver(hp.SocketTransport("127.0.0.1", PORT))
    try:
        # --- link & identity ----------------------------------------------
        drv.sync()
        check("sync", True)

        desc = drv.get_descriptors()
        check("descriptor product", desc.product_id == 5, desc)
        check("descriptor variant", desc.variant == 21)
        check("descriptor firmware", desc.firmware == (1, 13, 0, 0), desc.firmware)
        check("descriptor serial", desc.serial != "", desc.serial)
        check("is_bk_theta", desc.is_bk_theta)

        eid = drv.get_ecu_id()
        check("ecu id", (eid.product_type, eid.firmware_series) == (5, 1), eid)

        # --- EEPROM read, including block boundaries -----------------------
        for addr, n in [(0, 1), (0, 64), (63, 2), (0x100, 32), (0xFFC0, 64)]:
            got = drv.read_eeprom(addr, n)
            check(f"read_eeprom {addr:#x}+{n}", got == seed[addr:addr + n])

        # --- full tune download --------------------------------------------
        image = drv.download_tune(progress=False)
        check("download_tune length", len(image) == hp.EEPROM_SIZE)
        check("download_tune content", image == seed)

        # --- change tracking ----------------------------------------------
        is_nack, _, ranges = drv.get_eeprom_ranges(reset_connection=True)
        check("ranges reset", not is_nack and ranges == [], f"nack={is_nack} n={len(ranges)}")

        # --- write path -----------------------------------------------------
        newblock = bytes(range(64))
        drv.set_ram_load(enable=False)
        drv.write_eeprom(0x200, newblock)
        drv.set_ram_load(enable=True)

        check("write applied", ecu.eeprom[0x200:0x240] == newblock)

        _, _, ranges = drv.get_eeprom_ranges()
        check("write tracked", any(r.address == 0x200 and r.length == 64 for r in ranges),
              [(hex(r.address), r.length) for r in ranges])

        _, _, ranges = drv.get_eeprom_ranges(reset_connection=False)
        check("incremental ranges", len(ranges) == 1 and ranges[0].address == 0x200,
              [(hex(r.address), r.length) for r in ranges])

        # --- realtime -------------------------------------------------------
        channels = [(384, 2), (385, 2), (230, 2)]
        values = drv.request_realtime(channels)
        check("realtime count", len(values) == 3, values)

        # >32 channels must split into batches transparently.
        vals = drv.request_realtime([(100 + i, 2) for i in range(40)])
        check("realtime split", len(vals) == 40)

        # --- datalog --------------------------------------------------------
        st = drv.get_datalog_status()
        check("datalog status size", st.total_size == 0x4000, st)
        log = drv.download_datalog()
        check("datalog download", len(log) == 0x1000, f"{len(log)} bytes")

        # --- diagnostics -----------------------------------------------------
        mil, stored, pending = drv.get_dtcs()
        check("dtcs", (mil, stored, pending) == (False, [], []))
        drv.erase_dtcs()
        drv.reset_long_term_trims(0xFFFF)

        # --- console ---------------------------------------------------------
        drv.send_console("hello")
        check("console roundtrip", drv.read_console() == "hello")

        # --- framing / checksum unit checks ---------------------------------
        f = hp.build_frame(0x03, 0x10, b"", address=0x1234, declared_len=8)
        check("read frame shape",
              f == bytes([0x03, 0x10, 0x08, 0x00, 0x00, 0x12, 0x34, 0x61]), f.hex(" "))
        check("short frame", hp.build_frame(0x36, 0x07, short=True) == bytes([0x36, 0x07, 0x3D]))
        check("checksum", hp.checksum(bytes([1, 2, 3])) == 6)
        check("checksum wraps", hp.checksum(bytes([0x80, 0x80])) == 0)

        bad = bytearray(f)
        bad[-1] ^= 0xFF
        try:
            hp.parse_response(bytes(bad), True)
            check("bad checksum rejected", False)
        except hp.ProtocolError:
            check("bad checksum rejected", True)

        # --- unsupported command yields NACK ---------------------------------
        _, _, _, data = drv.request(0x1F, b"")
        check("unknown cmd nack", bool(data) and data[0] == hp.NACK_BYTE, data.hex())
    finally:
        drv.close()
        srv.stop()

    print()
    if FAILED:
        print(f"{len(FAILED)} FAILED: {FAILED}")
        return 1
    print("ALL TESTS PASSED")
    return 0


if __name__ == "__main__":
    sys.exit(main())
