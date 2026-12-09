#!/usr/bin/env python3
# Module: hexface.tools.color_reference
# Purpose: Generate fixed independent numerical color fixtures with the host reference CMM.
# Created: 2026-12-08
# Architecture: Validation only. ctypes calls installed Little CMS; Hexface never links this
# library. Literal ICC records and standard source chromaticities are independent of HexTk math.

import argparse
import ctypes as c
import hashlib
import itertools
import json
import math
from pathlib import Path
import struct

ROOT = Path(__file__).resolve().parents[1]
DESTINATION = ROOT / "apps/hexface/tests/fixtures/color-reference.json"
RGB_DOUBLE = (1 << 22) | (4 << 16) | (3 << 3)
RELATIVE_COLORIMETRIC = 1
NO_CACHE_NO_OPTIMIZATION = 0x0040 | 0x0100
CHANNEL_MAX = 255
TOLERANCE = 3


class xyY(c.Structure):
    _fields_ = [("x", c.c_double), ("y", c.c_double), ("Y", c.c_double)]


class Primaries(c.Structure):
    _fields_ = [("red", xyY), ("green", xyY), ("blue", xyY)]


def reference_api():
    api = c.CDLL("liblcms2.so.2")
    signatures = {
        "cmsGetEncodedCMMversion": (c.c_int, []),
        "cmsCreate_sRGBProfile": (c.c_void_p, []),
        "cmsReadTag": (c.c_void_p, [c.c_void_p, c.c_uint32]),
        "cmsCreateRGBProfile": (c.c_void_p, [c.POINTER(xyY), c.POINTER(Primaries), c.POINTER(c.c_void_p)]),
        "cmsOpenProfileFromMem": (c.c_void_p, [c.c_void_p, c.c_uint32]),
        "cmsCloseProfile": (c.c_int, [c.c_void_p]),
        "cmsCreateTransform": (c.c_void_p, [c.c_void_p, c.c_uint32, c.c_void_p, c.c_uint32, c.c_uint32, c.c_uint32]),
        "cmsDoTransform": (None, [c.c_void_p, c.c_void_p, c.c_void_p, c.c_uint32]),
        "cmsDeleteTransform": (None, [c.c_void_p]),
    }
    for name, (result, arguments) in signatures.items():
        function = getattr(api, name)
        function.restype = result
        function.argtypes = arguments
    return api


def matrix_profile(gamma):
    def fixed(value):
        return struct.pack(">i", round(value * 65536))

    def xyz(values):
        return b"XYZ \0\0\0\0" + b"".join(fixed(value) for value in values)

    # D50-adapted, deliberately rounded reference matrix exercises nonidentity conversion.
    tags = [(b"rXYZ", xyz([.4361, .2225, .0139])),
            (b"gXYZ", xyz([.3851, .7169, .0971])),
            (b"bXYZ", xyz([.1431, .0606, .7141])),
            (b"wtpt", xyz([.9642, 1, .8249]))]
    curve = b"curv\0\0\0\0" + struct.pack(">I", int(gamma is not None))
    if gamma is not None:
        curve += struct.pack(">H", gamma)
    tags += [(name, curve) for name in [b"rTRC", b"gTRC", b"bTRC"]]
    header_bytes, count_bytes, record_bytes = 128, 4, 12
    payload = bytearray(header_bytes + count_bytes + len(tags) * record_bytes)
    payload[8] = 2
    for offset, value in [(12, b"mntr"), (16, b"RGB "), (20, b"XYZ "), (36, b"acsp")]:
        payload[offset:offset + 4] = value
    payload[68:80] = b"".join(fixed(value) for value in [.9642, 1, .8249])
    payload[128:132] = struct.pack(">I", len(tags))
    for index, (name, tag) in enumerate(tags):
        offset = header_bytes + count_bytes + index * record_bytes
        payload[offset:offset + record_bytes] = name + struct.pack(">II", len(payload), len(tag))
        payload += tag
        payload += b"\0" * (-len(payload) % 4)
    payload[:4] = struct.pack(">I", len(payload))
    return bytes(payload)


def generate():
    api = reference_api()
    srgb = api.cmsCreate_sRGBProfile()
    assert srgb
    curve = api.cmsReadTag(srgb, int.from_bytes(b"rTRC", "big"))
    curves = (c.c_void_p * 3)(curve, curve, curve)
    white = xyY(.3127, .3290, 1)
    primaries = Primaries(xyY(.680, .320, 1), xyY(.265, .690, 1), xyY(.150, .060, 1))
    p3 = api.cmsCreateRGBProfile(c.byref(white), c.byref(primaries), curves)
    assert p3
    # All 256 neutral levels, cube vertices/midpoints and asymmetric clipping/near-black samples.
    samples = sorted(set([(n, n, n) for n in range(256)] +
                         list(itertools.product([0, 64, 128, 192, 255], repeat=3)) +
                         [(1, 2, 3), (10, 11, 12), (180, 50, 60), (250, 8, 127)]))
    result = {
        "schema_version": 1,
        "generator": "tools/hexface_color_reference.py",
        "oracle": "installed Little CMS liblcms2.so.2; reference data only, no runtime dependency",
        "oracle_version": api.cmsGetEncodedCMMversion(),
        "intent": "relative-colorimetric",
        "capture_stage": "straight RGB8 transform before scanout calibration",
        "tolerance_rgb8": TOLERANCE,
        "alpha": "copied exactly by Hexface; RGB transformed independently including alpha zero",
        "profiles": [],
    }
    try:
        for name, gamma in [("linear", None), ("gamma2", 512), ("gamma1", 256)]:
            raw = matrix_profile(gamma)
            memory = c.create_string_buffer(raw)
            output = api.cmsOpenProfileFromMem(memory, len(raw))
            assert output
            record = {"name": name, "profile_hex": raw.hex(),
                      "profile_sha256": hashlib.sha256(raw).hexdigest(), "sources": []}
            try:
                for source_name, source in [("srgb", srgb), ("display-p3", p3)]:
                    transform = api.cmsCreateTransform(source, RGB_DOUBLE, output, RGB_DOUBLE,
                                                       RELATIVE_COLORIMETRIC, NO_CACHE_NO_OPTIMIZATION)
                    assert transform
                    rows = []
                    try:
                        for rgb in samples:
                            source_values = (c.c_double * 3)(*(value / CHANNEL_MAX for value in rgb))
                            destination = (c.c_double * 3)()
                            api.cmsDoTransform(transform, source_values, destination, 1)
                            expected = [math.floor(min(1, max(0, value)) * CHANNEL_MAX + .5)
                                        for value in destination]
                            rows.append({"input": rgb, "expected": expected})
                    finally:
                        api.cmsDeleteTransform(transform)
                    record["sources"].append({"name": source_name, "samples": rows})
            finally:
                api.cmsCloseProfile(output)
            result["profiles"].append(record)
    finally:
        api.cmsCloseProfile(p3)
        api.cmsCloseProfile(srgb)
    return json.dumps(result, indent=2) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="verify current host oracle reproduces the fixture")
    arguments = parser.parse_args()
    expected = generate()
    if arguments.check:
        assert DESTINATION.read_text() == expected, "Reference changed; review oracle/version/numeric changes"
    else:
        DESTINATION.parent.mkdir(parents=True, exist_ok=True)
        DESTINATION.write_text(expected)
    print("Verified reference corpus" if arguments.check else "Generated reference corpus", DESTINATION)


if __name__ == "__main__":
    main()
