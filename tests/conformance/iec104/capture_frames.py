#!/usr/bin/env python3
"""Capture ASDUs from the lib60870-C test station (engine/drivers/iec104/tests/lib60870_peer) with a plain socket and
write them, with what the station was told to send (peer.c), to frames/lib60870.json.

    engine/drivers/iec104/tests/lib60870_peer/build.sh /tmp/peer
    TZ=UTC /tmp/peer/iec104-peer 24040 &
    python3 tests/conformance/iec104/capture_frames.py 24040 > tests/conformance/iec104/frames/lib60870.json

The expected values come from peer.c, not from opentag's codec. lib60870 is a GPL-3.0 test peer; only the bytes it sent
are stored here.
"""
import json
import socket
import sys
import time

port = int(sys.argv[1])
s = socket.create_connection(("127.0.0.1", port), timeout=5)
buf = b""


def frames():
    global buf
    while True:
        while len(buf) >= 2 and len(buf) >= 2 + buf[1]:
            f, buf = buf[: 2 + buf[1]], buf[2 + buf[1]:]
            yield f
        buf += s.recv(4096)


def send_i(vs, vr, asdu):
    s.sendall(bytes([0x68, 4 + len(asdu)]) + ((vs << 1).to_bytes(2, "little")) + ((vr << 1).to_bytes(2, "little")) + asdu)


s.sendall(bytes([0x68, 4, 0x07, 0, 0, 0]))
it = frames()
assert next(it)[2] == 0x0B
out = []
vr = 0
vs = 0


def run(asdu, until_cause=10):
    global vr, vs
    send_i(vs, vr, asdu)
    vs += 1
    got = []
    for f in it:
        if f[2] & 1 == 0:
            vr += 1
            s.sendall(bytes([0x68, 4, 1, 0]) + (vr << 1).to_bytes(2, "little"))
            body = f[6:]
            if body[2] & 0x3F == 3:
                continue
            got.append(body.hex())
            if body[0] in (100, 101) and body[2] & 0x3F in (until_cause, 46) or body[0] in (100, 101) and body[2] & 0x40:
                break
    return got


gi1 = run(bytes([100, 1, 6, 0, 1, 0, 0, 0, 0, 20]))
gi9 = run(bytes([100, 1, 6, 0, 9, 0, 0, 0, 0, 20]))
gi2 = run(bytes([100, 1, 6, 0, 2, 0, 0, 0, 0, 20]))
ci1 = run(bytes([101, 1, 6, 0, 1, 0, 0, 0, 0, 5]))
# one spontaneous ASDU, sent once a second
spont = None
t0 = time.time()
while spont is None and time.time() - t0 < 10:
    for f in it:
        if f[2] & 1 == 0:
            vr += 1
            s.sendall(bytes([0x68, 4, 1, 0]) + (vr << 1).to_bytes(2, "little"))
            if f[6 + 2] & 0x3F == 3:
                spont = f[6:].hex()
                break
json.dump({"gi_ca1": gi1, "gi_ca9": gi9, "gi_ca2": gi2, "ci_ca1": ci1, "spontaneous": spont}, sys.stdout, indent=1)
print()
