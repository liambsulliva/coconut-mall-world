"""Write Mario Kart World BFRES v10.2.1 models (Model/*.bfres.zs).

Materials are copied from a shipped model (the donor), because the game hangs on a material
that lacks the DriveRefreshUber render info and shader parameters its own models carry.
"""

import bisect
import math
import os
import struct
import subprocess

from patricia import build_res_dic


def align_up(val, align):
    return (val + align - 1) & ~(align - 1)


def float_to_half(f):
    """Pack a Python float into an IEEE 754 binary16 u16."""
    try:
        return struct.unpack("<H", struct.pack("<e", f))[0]
    except OverflowError:
        return 0x7C00 if f > 0 else 0xFC00


def pack_10_10_10_2_snorm(x, y, z, w=0.0):
    """Pack (x, y, z, w) in [-1, 1] into nn::gfx 0x0e02 (R10G10B10A2_SNORM)."""
    def q10(v):
        iv = int(round(max(-1.0, min(1.0, v)) * 511.0))
        return iv & 0x3FF

    def q2(v):
        iv = int(round(max(-1.0, min(1.0, v))))
        return iv & 0x3

    return q10(x) | (q10(y) << 10) | (q10(z) << 20) | (q2(w) << 30)


def compute_tangents(positions, normals, uvs, indices):
    """Compute per-vertex unit tangents orthogonal to normals."""
    n = len(positions)
    tan = [[0.0, 0.0, 0.0] for _ in range(n)]
    for i in range(0, len(indices), 3):
        i0, i1, i2 = indices[i], indices[i + 1], indices[i + 2]
        p0, p1, p2 = positions[i0], positions[i1], positions[i2]
        u0, u1, u2 = uvs[i0], uvs[i1], uvs[i2]
        e1x, e1y, e1z = p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]
        e2x, e2y, e2z = p2[0] - p0[0], p2[1] - p0[1], p2[2] - p0[2]
        du1, dv1 = u1[0] - u0[0], u1[1] - u0[1]
        du2, dv2 = u2[0] - u0[0], u2[1] - u0[1]
        det = du1 * dv2 - du2 * dv1
        if abs(det) < 1e-8:
            continue
        inv = 1.0 / det
        tx = (dv2 * e1x - dv1 * e2x) * inv
        ty = (dv2 * e1y - dv1 * e2y) * inv
        tz = (dv2 * e1z - dv1 * e2z) * inv
        for k in (i0, i1, i2):
            tan[k][0] += tx
            tan[k][1] += ty
            tan[k][2] += tz

    out = []
    for i in range(n):
        nx, ny, nz = normals[i]
        tx, ty, tz = tan[i]
        # Gram-Schmidt orthogonalise against normal
        dot = nx * tx + ny * ty + nz * tz
        tx -= nx * dot
        ty -= ny * dot
        tz -= nz * dot
        mag = math.sqrt(tx * tx + ty * ty + tz * tz)
        if mag < 1e-6:
            # Fallback tangent perpendicular to normal
            if abs(ny) < 0.9:
                tx, ty, tz = nz, 0.0, -nx
            else:
                tx, ty, tz = 1.0, 0.0, 0.0
            mag = math.sqrt(tx * tx + ty * ty + tz * tz) or 1.0
        out.append((tx / mag, ty / mag, tz / mag))
    return out


class _BinaryBuilder:
    """Append-only binary buffer that tracks u64 pointer sites for _RLT."""

    def __init__(self):
        self.buf = bytearray()
        self.ptrs = []  # absolute offsets of u64 pointers to relocate
        self.strings = {}  # str -> absolute offset of u16-len-prefixed string
        self._str_order = []

    def pos(self):
        return len(self.buf)

    def align(self, n):
        rem = len(self.buf) % n
        if rem:
            self.buf.extend(b"\x00" * (n - rem))

    def reserve(self, size, align=8):
        self.align(align)
        off = len(self.buf)
        self.buf.extend(b"\x00" * size)
        return off

    def write(self, off, data):
        self.buf[off:off + len(data)] = data

    def write_ptr(self, off, target):
        struct.pack_into("<Q", self.buf, off, target)
        if target != 0:
            self.ptrs.append(off)

    def intern_str(self, s):
        if s not in self.strings:
            self.strings[s] = None
            self._str_order.append(s)
        return s

    def emit_string_pool(self):
        """Emit the _STR block; return its offset and the offset just past the last string."""
        self.align(8)
        pool_off = self.pos()
        # _STR header, as shipped models have it: magic, next block, block size (patched once the
        # file is laid out), padding, string count. The strings start at +0x14.
        self.buf.extend(b"\x00" * 0x14)
        # Always emit empty string first for _DIC root nodes and header +0xD0
        if "" in self._str_order:
            self._str_order.remove("")
        self._str_order.insert(0, "")
        self.strings[""] = None
        for s in self._str_order:
            self.align(2)
            off = self.pos()
            self.strings[s] = off
            raw = s.encode("utf-8")
            self.buf.extend(struct.pack("<H", len(raw)) + raw + b"\x00")
        pool_end = self.pos()
        non_empty = sum(1 for s in self._str_order if s != "")
        struct.pack_into("<4sIIII", self.buf, pool_off, b"_STR", 0, 0, 0, non_empty)
        return pool_off, pool_end

    def emit_dict(self, names):
        """Emit a _DIC Patricia trie and return its absolute offset (and list of (ptr_off, name))."""
        self.align(8)
        off = self.pos()
        nodes = build_res_dic(names)
        self.buf.extend(b"\x00\x00\x00\x00")
        self.buf.extend(struct.pack("<I", len(nodes) - 1))
        str_fixups = []
        for i, (ref_bit, left, right, name) in enumerate(nodes):
            node_off = self.pos()
            self.buf.extend(struct.pack("<iHHQ", ref_bit, left, right, 0))
            self.intern_str(name)
            str_fixups.append((node_off + 8, name))
        return off, str_fixups


def _rlt_entries(sites):
    entries = []
    sites = sorted(set(sites))
    i = 0
    while i < len(sites):
        start = sites[i]
        count = 1
        while i + count < len(sites) and sites[i + count] == start + 8 * count and count < 255:
            count += 1
        entries.append((start, 1, count, 0))
        i += count
    return entries


def _build_rlt(rlt_pos, sections, buf, ptr_offsets):
    """Build _RLT. Each section lists the pointers that point into it, as shipped models do.

    sections: (start, size) pairs; a pointer belongs to the last section whose start it reaches.
    """
    groups = [[] for _ in sections]
    for site in set(ptr_offsets):
        target = struct.unpack_from("<Q", buf, site)[0]
        k = max(i for i, (start, _) in enumerate(sections) if start <= target)
        groups[k].append(site)
    out = bytearray()
    out += b"_RLT"
    out += struct.pack("<III", rlt_pos, len(sections), 0)
    all_entries = []
    for (start, size), sites in zip(sections, groups):
        entries = _rlt_entries(sites)
        out += struct.pack("<QIIII", 0, start, size, len(all_entries), len(entries))
        all_entries.extend(entries)
    for pos, struct_cnt, off_cnt, pad_cnt in all_entries:
        out += struct.pack("<IHBB", pos, struct_cnt, off_cnt, pad_cnt)
    return bytes(out)


def _u64(d, o):
    return struct.unpack_from("<Q", d, o)[0]


def _str_at(d, o):
    n = struct.unpack_from("<H", d, o)[0]
    return d[o + 2:o + 2 + n].decode("utf-8")


class DonorMaterials:
    """Materials of a shipped BFRES, copied with everything they point to.

    The _RLT lists every pointer in the file, so a block runs from one pointer target to the
    next. Strings go into the new file's string pool and every other block is copied byte for
    byte, so each new material gets its own copy of the donor's render info, shader options and
    parameters, samplers and runtime slots.
    """

    def __init__(self, path):
        d = subprocess.check_output(["zstd", "-dc", path]) if path.endswith(".zs") else open(path, "rb").read()
        self.d = d
        rlt = struct.unpack_from("<I", d, 0x18)[0]
        nsec = struct.unpack_from("<I", d, rlt + 8)[0]
        sections = [struct.unpack_from("<QIIII", d, rlt + 0x10 + 0x18 * i) for i in range(nsec)]
        self.sec0_end = sections[0][2]
        entries = rlt + 0x10 + 0x18 * nsec
        self.ptrs = set()
        for i in range(sum(s[4] for s in sections)):
            pos, structs, offsets, pad = struct.unpack_from("<IHBB", d, entries + 8 * i)
            for k in range(structs):
                for j in range(offsets):
                    self.ptrs.add(pos + k * (offsets + pad) * 8 + 8 * j)
        self.targets = sorted({_u64(d, p) for p in self.ptrs})
        # Header +0xD0 points at the first string, 0x14 bytes into _STR; +0xD8 is the block's size.
        pool = _u64(d, 0xD0) - 0x14
        self.pool = (pool, pool + struct.unpack_from("<I", d, 0xD8)[0])
        fmdl = _u64(d, 0x28)
        fmat = _u64(d, fmdl + 0x38)
        count = struct.unpack_from("<H", d, fmdl + 0x6C)[0]
        self.materials = {}
        for i in range(count):
            off = fmat + 0xB0 * i
            self.materials[_str_at(d, _u64(d, off + 8))] = off

    def samplers(self, name):
        return self._dict_names(_u64(self.d, self.materials[name] + 0x38))

    def _dict_names(self, off):
        n = struct.unpack_from("<I", self.d, off + 4)[0]
        return [_str_at(self.d, _u64(self.d, off + 8 + 16 * i + 8)) for i in range(1, n + 1)]

    def _block_end(self, t):
        i = bisect.bisect_right(self.targets, t)
        end = self.targets[i] if i < len(self.targets) else self.sec0_end
        if t < self.pool[0]:
            end = min(end, self.pool[0])
        return min(end, self.sec0_end)

    def _clone(self, b, fix_str, t, memo):
        """Copy the block at donor offset t; return ("str", text) or ("off", new offset)."""
        if self.pool[0] <= t < self.pool[1]:
            return ("str", _str_at(self.d, t))
        if t in memo:
            return memo[t]
        size = self._block_end(t) - t
        base = b.reserve(size + t % 8, align=8)
        new = base + t % 8
        b.write(new, self.d[t:t + size])
        memo[t] = ("off", new)
        self._fix_ptrs(b, fix_str, t, new, size, memo)
        return memo[t]

    def _fix_ptrs(self, b, fix_str, t, new, size, memo):
        for p in range(t + (-t % 8), t + size, 8):
            if p not in self.ptrs:
                continue
            target = _u64(self.d, p)
            struct.pack_into("<Q", b.buf, new + p - t, 0)
            if not target:
                continue
            kind, val = self._clone(b, fix_str, target, memo)
            if kind == "str":
                fix_str(new + p - t, val)
            else:
                b.write_ptr(new + p - t, val)

    def shared_assign(self, b, fix_str):
        """The model-level ShaderAssign (FMDL +0x48), which every material's ShaderInfo shares."""
        if getattr(self, "_assign_for", None) is not b:
            src = _u64(self.d, _u64(self.d, 0x28) + 0x48)
            self._assign_for = b
            self._assign = (src, self._clone(b, fix_str, src, {})[1])
        return self._assign

    def clone_material(self, b, fix_str, fmat_off, donor_name, name, textures, index):
        src = self.materials[donor_name]
        assign_src, assign = self.shared_assign(b, fix_str)
        b.write(fmat_off, self.d[src:src + 0xB0])
        self._fix_ptrs(b, fix_str, src, fmat_off, 0xB0, {assign_src: ("off", assign)})
        fix_str(fmat_off + 0x08, name)
        unknown = set(textures) - set(self.samplers(donor_name))
        if unknown:
            raise ValueError(f"{donor_name} has no sampler {sorted(unknown)}")
        # Texture names follow sampler order, as in the shipped models.
        tex_arr = _u64(b.buf, fmat_off + 0x20)
        for k, sampler in enumerate(self.samplers(donor_name)):
            if sampler in textures:
                fix_str(tex_arr + 8 * k, textures[sampler])
        struct.pack_into("<H", b.buf, fmat_off + 0xA0, index)


def _mesh_bounds(positions):
    if not positions:
        return (0.0, 0.0, 0.0), (0.0, 0.0, 0.0), 0.0
    xs = [p[0] for p in positions]
    ys = [p[1] for p in positions]
    zs = [p[2] for p in positions]
    cx = 0.5 * (min(xs) + max(xs))
    cy = 0.5 * (min(ys) + max(ys))
    cz = 0.5 * (min(zs) + max(zs))
    ex = 0.5 * (max(xs) - min(xs))
    ey = 0.5 * (max(ys) - min(ys))
    ez = 0.5 * (max(zs) - min(zs))
    radius = math.sqrt(ex * ex + ey * ey + ez * ez)
    return (cx, cy, cz), (ex, ey, ez), radius


def build_bfres(file_name, model_name, parts, donor):
    """Build a BFRES v10.2.1 binary from a list of mesh parts.

    Each part dict has:
      name: str (unique shape/material suffix)
      material: str (unique material name)
      donor_material: str (the donor's material to copy)
      textures: dict[str, str] (sampler name -> texture name, replacing the donor's)
      positions: list[(x, y, z)]
      normals: list[(nx, ny, nz)]
      uvs: list[(u, v)]
      indices: list[int]
    """
    b = _BinaryBuilder()
    str_fixups = []

    def fix_str(ptr_off, text):
        b.intern_str(text)
        str_fixups.append((ptr_off, text))

    # 0x00..0xF0: BFRES v10.2.1 file header
    hdr_off = b.reserve(0xF0, align=8)
    assert hdr_off == 0
    fix_str(0x20, file_name)

    # FMDL (0x78 bytes) + FMDL _DIC + BufferInfo (0x20 bytes)
    fmdl_off = b.reserve(0x78, align=8)
    fmdl_dict_off, f = b.emit_dict([model_name])
    str_fixups.extend(f)
    buf_info_off = b.reserve(0x20, align=8)

    b.write_ptr(0x28, fmdl_off)
    b.write_ptr(0x30, fmdl_dict_off)
    b.write_ptr(0xB0, buf_info_off)
    struct.pack_into("<H", b.buf, 0xDC, 1)  # 1 model

    # FSKL (1 identity root bone)
    fskl_off = b.reserve(0x40, align=8)
    bone_arr_off = b.reserve(0x58, align=8)
    bone_dict_off, f = b.emit_dict(["Root"])
    str_fixups.extend(f)

    struct.pack_into("<4sI", b.buf, fskl_off, b"FSKL", 0x00001100)
    b.write_ptr(fskl_off + 0x08, bone_dict_off)
    b.write_ptr(fskl_off + 0x10, bone_arr_off)
    struct.pack_into("<HHH", b.buf, fskl_off + 0x38, 1, 0, 0)

    # Bone 0 ("Root"): identity transform, parent = -1, flags = 0x1000 (Euler XYZ)
    fix_str(bone_arr_off + 0x00, "Root")
    struct.pack_into(
        "<HhhhhhI3f4f3f",
        b.buf,
        bone_arr_off + 0x20,
        0,          # index
        -1,         # parent
        -1,         # smooth_mtx
        -1,         # rigid_mtx
        -1,         # billboard
        0,          # user_data_cnt
        0x0F001001, # flags: visible, Euler XYZ, identity transform
        1.0, 1.0, 1.0,
        0.0, 0.0, 0.0, 1.0,
        0.0, 0.0, 0.0,
    )

    nparts = len(parts)
    fvtx_arr_off = b.reserve(nparts * 0x58, align=8)
    fshp_arr_off = b.reserve(nparts * 0x60, align=8)
    fshp_dict_off, f = b.emit_dict([p["name"] for p in parts])
    str_fixups.extend(f)
    fmat_arr_off = b.reserve(nparts * 0xB0, align=8)
    fmat_dict_off, f = b.emit_dict([p["material"] for p in parts])
    str_fixups.extend(f)

    # Pointers to the memory pool, which follows the GPU buffer; patched once that is placed.
    mempool_sites = [0xA8]

    # The GPU buffer holds every index buffer, then every vertex buffer, as shipped models do.
    idx_blobs = []
    for part in parts:
        n = len(part["positions"])
        fmt = "I" if n > 65535 else "H"
        idx_blobs.append(struct.pack(f"<{len(part['indices'])}{fmt}", *part["indices"]))
    idx_rels = []
    gpu_buf = bytearray()
    for blob in idx_blobs:
        gpu_buf.extend(b"\x00" * (-len(gpu_buf) % 8))
        idx_rels.append(len(gpu_buf))
        gpu_buf.extend(blob)
    gpu_buf.extend(b"\x00" * (-len(gpu_buf) % 8))
    idx_total = len(gpu_buf)

    # Shared attribute spec matching CmnObj_BridgeRailroadWL000 and GBA Peach Circuit:
    # _p0: 0x1805 (R32G32B32_FLOAT)  @ +0
    # _n0: 0x0e02 (R10G10B10A2_SNORM) @ +12
    # _t0: 0x0e02 (R10G10B10A2_SNORM) @ +16
    # _u0: 0x1205 (R16G16_FLOAT)     @ +20
    # _u1: 0x1205 (R16G16_FLOAT)     @ +24
    # Stride = 28 bytes
    ATTR_SPEC = [
        ("_p0", 0x1805, 0, 0),
        ("_n0", 0x0E02, 12, 0),
        ("_t0", 0x0E02, 16, 0),
        ("_u0", 0x1205, 20, 0),
        ("_u1", 0x1205, 24, 0),
    ]
    VTX_STRIDE = 28
    half_05 = float_to_half(0.5)

    for idx, part in enumerate(parts):
        positions = part["positions"]
        normals = part["normals"]
        uvs = part["uvs"]
        indices = part["indices"]
        nverts = len(positions)
        ninds = len(indices)

        tangents = compute_tangents(positions, normals, uvs, indices)

        gpu_buf.extend(b"\x00" * (-len(gpu_buf) % 8))
        vtx_data_rel = len(gpu_buf)
        vtx_bytes = bytearray(nverts * VTX_STRIDE)
        for v in range(nverts):
            px, py, pz = positions[v]
            nx, ny, nz = normals[v]
            tx, ty, tz = tangents[v]
            u, vv = uvs[v]
            struct.pack_into(
                "<3fII4H",
                vtx_bytes,
                v * VTX_STRIDE,
                px, py, pz,
                pack_10_10_10_2_snorm(nx, ny, nz, 0.0),
                pack_10_10_10_2_snorm(tx, ty, tz, 1.0),
                float_to_half(u), float_to_half(vv),
                half_05, half_05,
            )
        gpu_buf.extend(vtx_bytes)
        vtx_buf_size = len(vtx_bytes)

        idx_data_rel = idx_rels[idx]
        idx_fmt = 2 if nverts > 65535 else 1
        idx_buf_size = len(idx_blobs[idx])

        # --- Emit FVTX ---
        fvtx_off = fvtx_arr_off + idx * 0x58
        attr_arr_off = b.reserve(len(ATTR_SPEC) * 0x10, align=8)
        attr_dict_off, f = b.emit_dict([a[0] for a in ATTR_SPEC])
        str_fixups.extend(f)
        buf_size_off = b.reserve(0x10, align=8)
        buf_stride_off = b.reserve(0x10, align=8)
        gfx_buffer_off = b.reserve(0x48, align=8)
        user_buffer_off = b.reserve(0x08, align=8)

        for a_i, (aname, afmt, aoff, abuf) in enumerate(ATTR_SPEC):
            ao = attr_arr_off + a_i * 0x10
            fix_str(ao, aname)
            struct.pack_into("<IHH", b.buf, ao + 8, afmt, aoff, abuf)
        struct.pack_into("<I", b.buf, buf_size_off, vtx_buf_size)
        struct.pack_into("<I", b.buf, buf_stride_off, VTX_STRIDE)

        struct.pack_into("<4sI", b.buf, fvtx_off, b"FVTX", 0)
        b.write_ptr(fvtx_off + 0x08, attr_arr_off)
        b.write_ptr(fvtx_off + 0x10, attr_dict_off)
        mempool_sites.append(fvtx_off + 0x18)
        b.write_ptr(fvtx_off + 0x20, gfx_buffer_off)
        b.write_ptr(fvtx_off + 0x28, user_buffer_off)
        b.write_ptr(fvtx_off + 0x30, buf_size_off)
        b.write_ptr(fvtx_off + 0x38, buf_stride_off)
        struct.pack_into(
            "<IBBHII",
            b.buf,
            fvtx_off + 0x48,
            vtx_data_rel,
            len(ATTR_SPEC),
            1,          # 1 buffer
            idx,        # section_idx
            nverts,
            0x00080000, # skin_weight_count 0; byte +0x56 is 8 in every shipped model
        )

        # --- Emit FSHP (4 LODs sharing LOD0's index data, matching CmnObj LodInfo2) ---
        lod_count = 4
        fshp_off = fshp_arr_off + idx * 0x60
        mesh_arr_off = b.reserve(lod_count * 0x38, align=8)
        mesh_gfx_arr_off = b.reserve(lod_count * 0x48, align=8)
        submesh_arr_off = b.reserve(lod_count * 0x08, align=8)
        idx_size_arr_off = b.reserve(lod_count * 0x10, align=8)
        bbox_off = b.reserve(24 * 2 * lod_count, align=8)
        bsphere_off = b.reserve(4 * lod_count, align=8)

        center, extent, radius = _mesh_bounds(positions)
        for lod in range(lod_count):
            mesh_off = mesh_arr_off + lod * 0x38
            mesh_gfx_off = mesh_gfx_arr_off + lod * 0x48
            submesh_off = submesh_arr_off + lod * 0x08
            idx_size_info_off = idx_size_arr_off + lod * 0x10
            struct.pack_into("<II", b.buf, submesh_off, 0, ninds)
            struct.pack_into("<I", b.buf, idx_size_info_off, idx_buf_size)
            for k in range(2):
                struct.pack_into("<6f", b.buf, bbox_off + (lod * 2 + k) * 24, *center, *extent)
            struct.pack_into("<f", b.buf, bsphere_off + lod * 4, radius)

            b.write_ptr(mesh_off + 0x00, submesh_off)
            mempool_sites.append(mesh_off + 0x08)
            b.write_ptr(mesh_off + 0x10, mesh_gfx_off)
            b.write_ptr(mesh_off + 0x18, idx_size_info_off)
            struct.pack_into(
                "<5IHH",
                b.buf,
                mesh_off + 0x20,
                idx_data_rel,
                3,          # prim_type = Triangles
                idx_fmt,
                ninds,
                0,          # base_vertex
                1,          # submesh_count
                0,
            )

        struct.pack_into("<4sI", b.buf, fshp_off, b"FSHP", 0x00000002)
        fix_str(fshp_off + 0x08, part["name"])
        b.write_ptr(fshp_off + 0x10, fvtx_off)
        b.write_ptr(fshp_off + 0x18, mesh_arr_off)
        b.write_ptr(fshp_off + 0x38, bbox_off)
        b.write_ptr(fshp_off + 0x40, bsphere_off)
        struct.pack_into(
            "<HHHHHBBBBH",
            b.buf,
            fshp_off + 0x50,
            idx,        # section_idx
            idx,        # mat_idx
            0,          # bone_idx
            idx,        # vtx_buf_idx
            0,          # skin_bone_idx_cnt
            0,          # max_vtx_skin
            lod_count,  # mesh_count
            0,          # key_shape_cnt
            0,          # target_attr_cnt
            0,
        )

        # --- Emit FMAT: a copy of the part's donor material ---
        fmat_off = fmat_arr_off + idx * 0xB0
        donor.clone_material(b, fix_str, fmat_off, part["donor_material"], part["material"], part["textures"], idx)

    # Populate FMDL header
    struct.pack_into("<4sI", b.buf, fmdl_off, b"FMDL", 0)
    fix_str(fmdl_off + 0x08, model_name)
    fix_str(fmdl_off + 0x10, "")
    b.write_ptr(fmdl_off + 0x18, fskl_off)
    b.write_ptr(fmdl_off + 0x20, fvtx_arr_off)
    b.write_ptr(fmdl_off + 0x28, fshp_arr_off)
    b.write_ptr(fmdl_off + 0x30, fshp_dict_off)
    b.write_ptr(fmdl_off + 0x38, fmat_arr_off)
    b.write_ptr(fmdl_off + 0x40, fmat_dict_off)
    b.write_ptr(fmdl_off + 0x48, donor.shared_assign(b, fix_str)[1])
    struct.pack_into("<HHHHHHI", b.buf, fmdl_off + 0x68, nparts, nparts, nparts, 1, 0, 0, 0)

    # Emit _STR and resolve all string pointers
    str_pool_off, sec0_end = b.emit_string_pool()
    b.write_ptr(0xD0, str_pool_off + 0x14)
    struct.pack_into("<I", b.buf, 0xD8, sec0_end - str_pool_off)
    for ptr_off, text in str_fixups:
        b.write_ptr(ptr_off, b.strings[text])

    # GPU buffer aligned to 4096 bytes, then the memory pool the game builds at load
    b.align(4096)
    buf_data_off = b.pos()
    buf_aligned_size = align_up(len(gpu_buf), 4096)
    b.buf.extend(gpu_buf)
    b.buf.extend(b"\x00" * (buf_aligned_size - len(gpu_buf)))
    mempool_off = b.reserve(0x120, align=8)
    for site in mempool_sites:
        b.write_ptr(site, mempool_off)

    # Populate BufferInfo
    struct.pack_into("<II", b.buf, buf_info_off, 0x24, buf_aligned_size)
    b.write_ptr(buf_info_off + 8, buf_data_off)

    # Emit _RLT
    b.align(8)
    rlt_off = b.pos()
    struct.pack_into("<I", b.buf, str_pool_off + 8, rlt_off - str_pool_off)
    sections = [
        (0, sec0_end),
        (buf_data_off, idx_total),
        (buf_data_off + idx_total, buf_aligned_size - idx_total),
        (mempool_off, 0),
        (mempool_off, 0x120),
        (rlt_off, 0),
    ]
    rlt_bytes = _build_rlt(rlt_off, sections, b.buf, b.ptrs)
    b.buf.extend(rlt_bytes)
    file_size = len(b.buf)

    # Populate BFRES file header
    fname_str_off = b.strings[file_name]
    struct.pack_into(
        "<8sIHBBIHHII",
        b.buf,
        0,
        b"FRES    ",
        0x000A0201,     # v10.2.1
        0xFEFF,
        12,             # alignment = 1 << 12 (4096)
        0,
        fname_str_off + 2,
        0,
        str_pool_off & 0xFFFF,  # first block; shipped tools keep only the low 16 bits
        rlt_off,
        file_size,
    )
    return bytes(b.buf)


def write_bfres_zs(path, file_name, model_name, parts, donor):
    raw = build_bfres(file_name, model_name, parts, donor)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    if path.endswith(".zs"):
        compressed = subprocess.check_output(["zstd", "-16", "-c"], input=raw)
        with open(path, "wb") as fh:
            fh.write(compressed)
    else:
        with open(path, "wb") as fh:
            fh.write(raw)
    return len(raw)
