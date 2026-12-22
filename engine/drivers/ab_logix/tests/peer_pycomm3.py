#!/usr/bin/env python3
"""pycomm3 (1.2.14, MIT) as an independent Logix client for tests/peer.rs (D-509). Two jobs, no network, one JSON object on stdout.

    peer_pycomm3.py paths  <name> ...         the request path pycomm3 builds for each name, as hex (no network)
    peer_pycomm3.py lint   <hex of 8 bytes> ...  what pycomm3's Wall Clock Time reading makes of a 64-bit count (no network)

pycomm3 is a client people run against real ControlLogix and CompactLogix controllers; it knows nothing of opentag.
"""
import datetime
import json
import struct
import sys

from pycomm3.cip import ULINT
from pycomm3.packets.util import tag_request_path

mode = sys.argv[1]

if mode == "paths":
    # PADDED_EPATH.encode(..., length=True): the length in words, then the segments
    print(json.dumps({n: tag_request_path(n, {}, False).hex() for n in sys.argv[2:]}))

elif mode == "lint":
    out = {}
    for h in sys.argv[2:]:
        raw = bytes.fromhex(h)
        # logix_driver.LogixDriver.get_plc_time: the Wall Clock Time object answers a ULINT of microseconds, and
        # `datetime(1970, 1, 1) + timedelta(microseconds=...)` is the time it shows; set_plc_time sends time.time() * 1e6
        us = ULINT.decode(__import__("io").BytesIO(raw))
        try:
            t = datetime.datetime(1970, 1, 1) + datetime.timedelta(microseconds=us)
            out[h] = {"us": us, "iso": t.strftime("%Y-%m-%dT%H:%M:%S.%f")}
        except OverflowError:
            out[h] = {"us": us, "error": "outside datetime"}
    print(json.dumps(out))

else:
    sys.exit(f"unknown mode {mode}")
