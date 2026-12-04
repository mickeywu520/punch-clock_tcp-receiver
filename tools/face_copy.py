#!/usr/bin/env python3
"""SOYAL 8FH face-template probe/copy (test-only).

Verifies PDF 2.29.15~2.29.18 on real hardware:
  0x31 count, 0x33 upload(read), 0x32 delete, 0x34 download(write).

No product code is touched. Stdlib only (uses tools/soyal_proto.py).

Examples (stop the receiver first: the clock allows one master session):
  python tools/face_copy.py count --host 192.168.1.127 --addr 5
  python tools/face_copy.py read  --host 192.168.1.127 --addr 5 --out face5.bin
  python tools/face_copy.py write --host 192.168.1.128 --addr 6 --in face5.bin --yes
  python tools/face_copy.py roundtrip --src-host 192.168.1.127 --src-addr 5 \
      --dst-host 192.168.1.128 --dst-addr 6 --yes
"""

import argparse
import struct
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import soyal_proto as sp  # noqa: E402

FACE_CMD = 0x8F
SUB_COUNT = 0x31
SUB_DELETE = 0x32
SUB_UPLOAD = 0x33
SUB_DOWNLOAD = 0x34
TEMPLATE_SIZE = 784
CHUNK = 200
GAP_SECS = 0.5
ACK = 0x04
DATA = 0x03


def _count_packet(addr: int, sub: int = SUB_COUNT) -> bytes:
    data = bytes([sub]) + struct.pack(">I", addr)
    return sp.build_large(0x01, FACE_CMD, data)


def _upload_packet(addr: int, offset: int, size: int) -> bytes:
    data = bytes([SUB_UPLOAD]) + struct.pack(">I", addr) + struct.pack(">HH", offset, size)
    return sp.build_large(0x01, FACE_CMD, data)


def _delete_packet(addr: int) -> bytes:
    data = bytes([SUB_DELETE]) + struct.pack(">I", addr) + struct.pack(">I", addr)
    return sp.build_short(0x01, FACE_CMD, data)


def _download_packet(addr: int, offset: int, chunk: bytes) -> bytes:
    data = (
        bytes([SUB_DOWNLOAD])
        + struct.pack(">I", addr)
        + struct.pack(">H", TEMPLATE_SIZE)
        + struct.pack(">H", offset)
        + struct.pack(">H", len(chunk))
        + chunk
    )
    return sp.build_large(0x01, FACE_CMD, data)


def count(client, addr: int, sub: int = SUB_COUNT) -> int:
    r = client.request(_count_packet(addr, sub))
    if r.cmd != DATA:
        raise sp.SoyalError(f"sub 0x{sub:02X} reply 0x{r.cmd:02X} ({r.echo_name})")
    if len(r.data) < 3:
        raise sp.SoyalError(f"sub 0x{sub:02X} short reply: {r.data.hex(' ')}")
    return struct.unpack(">H", r.data[-2:])[0]


def try_count(client, addr: int):
    """PDF table says 0x31 but the example packet uses 0x21; try both."""
    for sub in (SUB_COUNT, 0x21):
        try:
            n = count(client, addr, sub)
            print(f"  face count (sub 0x{sub:02X}) = {n}")
            return n
        except sp.SoyalError as e:
            print(f"  count sub 0x{sub:02X} failed: {e}")
    return None


def read_face(client, addr: int) -> bytes:
    out = bytearray()
    offset = 0
    while offset < TEMPLATE_SIZE:
        size = min(CHUNK, TEMPLATE_SIZE - offset)
        r = client.request(_upload_packet(addr, offset, size))
        if r.cmd != DATA:
            raise sp.SoyalError(f"0x33 reply 0x{r.cmd:02X} ({r.echo_name})")
        payload = r.data[1:]  # first byte = source id
        if len(payload) < size:
            raise sp.SoyalError(
                f"0x33 chunk at {offset}: got {len(payload)}, want {size}"
            )
        out += payload[:size]
        offset += size
        print(f"  read {offset}/{TEMPLATE_SIZE}")
        if offset < TEMPLATE_SIZE:
            time.sleep(GAP_SECS)
    return bytes(out)


def delete_face(client, addr: int) -> bool:
    r = client.request(_delete_packet(addr))
    ok = r.cmd == ACK
    print(f"  delete face addr={addr}: 0x{r.cmd:02X} ({r.echo_name})")
    return ok


def write_face(client, addr: int, blob: bytes) -> None:
    if len(blob) != TEMPLATE_SIZE:
        raise sp.SoyalError(f"template must be {TEMPLATE_SIZE} bytes, got {len(blob)}")
    # PDF: "Before download face ID must delete enrolled face ID first."
    delete_face(client, addr)
    offset = 0
    while offset < TEMPLATE_SIZE:
        chunk = blob[offset : offset + CHUNK]
        r = client.request(_download_packet(addr, offset, chunk))
        if r.cmd != ACK:
            raise sp.SoyalError(
                f"0x34 chunk at {offset}: 0x{r.cmd:02X} ({r.echo_name})"
            )
        offset += len(chunk)
        print(f"  write {offset}/{TEMPLATE_SIZE}")
        if offset < TEMPLATE_SIZE:
            time.sleep(GAP_SECS)


def open_client(host: str, port: int, timeout: float):
    client = sp.SoyalClient(host, port, timeout)
    client.connect()
    return client


def addr_arg(s: str) -> int:
    try:
        v = int(s, 0)
    except ValueError:
        raise argparse.ArgumentTypeError(f"bad address: {s}")
    if not 1 <= v <= 0xFFFFFFFF:
        raise argparse.ArgumentTypeError("address must be 1..4294967295")
    return v


def selftest() -> int:
    # PDF 2.29.17 example: addr 0x378, offset 0, 200 bytes.
    want = bytes.fromhex("ff 00 5a a5 00 0d 01 8f 33 00 00 03 78 00 00 00 c8 f1 f7")
    got = _upload_packet(0x378, 0, 200)
    assert got == want, f"0x33 packet mismatch:\n had {got.hex(' ')}\nwant {want.hex(' ')}"
    # PDF 2.29.18 example header: addr 0x378, total 0x0310, offset 0, 200 bytes.
    got = _download_packet(0x378, 0, bytes(200))
    assert got[:21] == bytes.fromhex(
        "ff 00 5a a5 00 d7 01 8f 34 00 00 03 78 03 10 00 00 00 c8 00 00"
    ), got[:21].hex(" ")
    assert len(got) == 6 + 0xD7
    # 0x31 and 0x32 layouts (strip header and checksum).
    assert _count_packet(1)[6:-2] == bytes.fromhex("01 8f 31 00 00 00 01")
    assert _count_packet(1, 0x21)[6:-2] == bytes.fromhex("01 8f 21 00 00 00 01")
    assert _delete_packet(1000)[2:-2] == bytes.fromhex(
        "01 8f 32 00 00 03 e8 00 00 03 e8"
    )
    print("selftest OK")
    return 0


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__)
    sub = p.add_subparsers(dest="cmd", required=True)

    def common(sp_):
        sp_.add_argument("--host", required=True)
        sp_.add_argument("--port", type=int, default=1621)
        sp_.add_argument("--did", type=int, default=1)
        sp_.add_argument("--timeout", type=float, default=5.0)

    c = sub.add_parser("count")
    common(c)
    c.add_argument("--addr", type=addr_arg, required=True)

    r = sub.add_parser("read")
    common(r)
    r.add_argument("--addr", type=addr_arg, required=True)
    r.add_argument("--out", required=True)

    w = sub.add_parser("write")
    common(w)
    w.add_argument("--addr", type=addr_arg, required=True)
    w.add_argument("--in", dest="inp", required=True)
    w.add_argument("--yes", action="store_true")

    t = sub.add_parser("roundtrip")
    t.add_argument("--src-host", required=True)
    t.add_argument("--src-addr", type=addr_arg, required=True)
    t.add_argument("--dst-host", required=True)
    t.add_argument("--dst-addr", type=addr_arg, required=True)
    t.add_argument("--port", type=int, default=1621)
    t.add_argument("--did", type=int, default=1)
    t.add_argument("--timeout", type=float, default=5.0)
    t.add_argument("--yes", action="store_true")

    sub.add_parser("selftest")
    args = p.parse_args()

    if args.cmd == "selftest":
        return selftest()

    if args.cmd == "count":
        with open_client(args.host, args.port, args.timeout) as client:
            n = try_count(client, args.addr)
        return 0 if n is not None else 1

    if args.cmd == "read":
        with open_client(args.host, args.port, args.timeout) as client:
            n = try_count(client, args.addr)
            if n == 0:
                print("no face enrolled at this address")
                return 1
            if n is None:
                print("count unavailable; trying 0x33 directly")
            blob = read_face(client, args.addr)
        Path(args.out).write_bytes(blob)
        print(f"saved {len(blob)} bytes -> {args.out}")
        return 0

    if args.cmd == "write":
        if not args.yes:
            print("refusing to write without --yes")
            return 2
        blob = Path(args.inp).read_bytes()
        with open_client(args.host, args.port, args.timeout) as client:
            write_face(client, args.addr, blob)
            back = read_face(client, args.addr)
        print("read-back match:", back == blob)
        return 0 if back == blob else 1

    if args.cmd == "roundtrip":
        if not args.yes:
            print("refusing to write without --yes")
            return 2
        with open_client(args.src_host, args.port, args.timeout) as client:
            n = try_count(client, args.src_addr)
            if n == 0:
                print("no face on source address")
                return 1
            if n is None:
                print("count unavailable; trying 0x33 directly")
            blob = read_face(client, args.src_addr)
            print(f"source template: {len(blob)} bytes")
        with open_client(args.dst_host, args.port, args.timeout) as client:
            write_face(client, args.dst_addr, blob)
            back = read_face(client, args.dst_addr)
        print("read-back match:", back == blob)
        print("next: test face recognition on the destination clock")
        return 0 if back == blob else 1

    return 2


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except sp.SoyalError as e:
        print(f"error: {e}", file=sys.stderr)
        raise SystemExit(1)
