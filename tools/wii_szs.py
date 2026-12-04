"""Unpack a Mario Kart Wii course archive (.szs) and summarise what it holds.

usage: python3 -I tools/wii_szs.py COURSE.szs OUT_DIR

Writes every file in the archive under OUT_DIR and OUT_DIR/summary.json, which lists the
models and textures in each BRRES, the KMP section counts and the KCL triangle count.
"""

import json
import os
import struct
import sys


def yaz0(data):
    if data[:4] != b"Yaz0":
        return data
    size = struct.unpack_from(">I", data, 4)[0]
    out = bytearray()
    src = 16
    while len(out) < size:
        flags = data[src]
        src += 1
        for bit in range(7, -1, -1):
            if len(out) >= size:
                break
            if flags >> bit & 1:
                out.append(data[src])
                src += 1
                continue
            b1, b2 = data[src], data[src + 1]
            src += 2
            back = ((b1 & 0x0F) << 8 | b2) + 1
            count = b1 >> 4
            if count == 0:
                count = data[src] + 0x12
                src += 1
            else:
                count += 2
            start = len(out) - back
            for i in range(count):
                out.append(out[start + i])
    return bytes(out)


def u8_files(data):
    assert struct.unpack_from(">I", data, 0)[0] == 0x55AA382D, "not a U8 archive"
    root = struct.unpack_from(">I", data, 4)[0]
    total = struct.unpack_from(">I", data, root + 8)[0]
    strings = root + total * 12
    files = []
    dirs = []
    for i in range(1, total):
        while dirs and i >= dirs[-1][0]:
            dirs.pop()
        word, off, size = struct.unpack_from(">III", data, root + i * 12)
        n = strings + (word & 0xFFFFFF)
        name = data[n:data.index(b"\0", n)].decode("ascii")
        if word >> 24 == 1:
            dirs.append((size, name))
            continue
        files.append(("/".join([d[1] for d in dirs] + [name]), data[off:off + size]))
    return files


def brres_groups(data):
    if data[:4] != b"bres":
        return None
    root = struct.unpack_from(">H", data, 0x0C)[0]

    def group(off):
        count = struct.unpack_from(">I", data, off + 4)[0]
        entries = {}
        for i in range(1, count + 1):
            e = off + 8 + i * 16
            name_ptr, data_ptr = struct.unpack_from(">II", data, e + 8)
            n = off + name_ptr
            length = struct.unpack_from(">I", data, n - 4)[0]
            entries[data[n:n + length].decode("ascii", "replace")] = off + data_ptr
        return entries

    out = {}
    for folder, off in group(root + 8).items():
        out[folder] = sorted(group(off))
    return out


KMP_SECTIONS = ["KTPT", "ENPT", "ENPH", "ITPT", "ITPH", "CKPT", "CKPH", "GOBJ", "POTI", "AREA", "CAME", "JGPT", "CNPT", "MSPT", "STGI"]


def kmp_summary(data):
    if data[:4] != b"RKMD":
        return None
    count, header = struct.unpack_from(">HH", data, 8)
    out = {}
    for i in range(count):
        off = header + struct.unpack_from(">I", data, 0x10 + i * 4)[0]
        magic = data[off:off + 4].decode("ascii", "replace")
        out[magic] = struct.unpack_from(">H", data, off + 4)[0]
    return out


def kcl_summary(data):
    pos, nrm, tri, octree = struct.unpack_from(">IIII", data, 0)
    return {"vertices": (nrm - pos) // 12, "triangles": (octree - tri - 0x10) // 0x10 + 1}


def main():
    src, out_dir = sys.argv[1], sys.argv[2]
    data = yaz0(open(src, "rb").read())
    summary = {"source": os.path.basename(src), "files": {}}
    for path, blob in u8_files(data):
        path = path.lstrip("./")
        dest = os.path.join(out_dir, path)
        os.makedirs(os.path.dirname(dest) or out_dir, exist_ok=True)
        with open(dest, "wb") as fh:
            fh.write(blob)
        info = {"bytes": len(blob)}
        if path.endswith(".brres"):
            info["brres"] = brres_groups(blob)
        elif path.endswith(".kmp"):
            info["kmp"] = kmp_summary(blob)
        elif path.endswith(".kcl"):
            info["kcl"] = kcl_summary(blob)
        summary["files"][path] = info
    with open(os.path.join(out_dir, "summary.json"), "w") as fh:
        json.dump(summary, fh, indent=1)
    print(json.dumps(summary, indent=1))


if __name__ == "__main__":
    main()
