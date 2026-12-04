"""Read a Mario Kart Wii course.kmp into plain Python lists.

usage: python3 -I tools/kmp/kmp.py course.kmp            prints section counts and extents
"""

import json
import struct
import sys

ENTRY = {
    "KTPT": (0x1C, ">3f3fhh", ["pos", "rot", "id", "unk"]),
    "ENPT": (0x14, ">3ffHBB", ["pos", "width", "setting1", "setting2", "unk"]),
    "ITPT": (0x14, ">3ffhh", ["pos", "width", "setting1", "setting2"]),
    "CKPT": (0x14, ">2f2f4B", ["left", "right", "respawn", "type", "prev", "next"]),
    "GOBJ": (0x3C, ">HH3f3f3fH8HH", ["id", "unk", "pos", "rot", "scale", "route", "settings", "flags"]),
    "JGPT": (0x1C, ">3f3fhh", ["pos", "rot", "id", "range"]),
    "ENPH": (0x10, ">BB6B6BBB", ["start", "length", "prev", "next", "flags", "unk"]),
    "ITPH": (0x10, ">BB6B6BBB", ["start", "length", "prev", "next", "flags", "unk"]),
    "CKPH": (0x10, ">BB6B6BBB", ["start", "length", "prev", "next", "flags", "unk"]),
}
SIZES = {"pos": 3, "rot": 3, "scale": 3, "left": 2, "right": 2, "prev": 6, "next": 6, "settings": 8}


def parse(data):
    assert data[:4] == b"RKMD", "not a KMP file"
    count, header = struct.unpack_from(">HH", data, 8)
    out = {}
    for i in range(count):
        off = header + struct.unpack_from(">I", data, 0x10 + i * 4)[0]
        magic = data[off:off + 4].decode()
        n = struct.unpack_from(">H", data, off + 4)[0]
        if magic not in ENTRY:
            out[magic] = n
            continue
        size, fmt, names = ENTRY[magic]
        rows = []
        for j in range(n):
            vals = list(struct.unpack_from(fmt, data, off + 8 + j * size))
            row = {}
            for name in names:
                k = SIZES.get(name, 1)
                row[name] = vals[:k] if k > 1 else vals[0]
                vals = vals[k:]
            rows.append(row)
        out[magic] = rows
    return out


def extents(points):
    xs, ys, zs = zip(*points)
    return {"min": [min(xs), min(ys), min(zs)], "max": [max(xs), max(ys), max(zs)]}


if __name__ == "__main__":
    k = parse(open(sys.argv[1], "rb").read())
    print({m: (len(v) if isinstance(v, list) else v) for m, v in k.items()})
    print("ENPT extents", json.dumps(extents([p["pos"] for p in k["ENPT"]])))
    print("start", k["KTPT"][0])
