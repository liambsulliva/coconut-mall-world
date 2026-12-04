"""Write Mario Kart World BFRES v10.2.1 models (Model/Stage_*.bfres.zs).

Supports both standalone FMAT generation and donor-template FMAT cloning from a
shipped Stage_*.bfres.zs so Mario Kart World's DriveRefreshUber shader parameters
stay intact.
"""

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
        """Emit the _STR block and return (str_pool_off, dict[str -> abs_off])."""
        self.align(8)
        pool_off = self.pos()
        # _STR header: 0x18 bytes (magic, size, size, pad8, count)
        self.buf.extend(b"\x00" * 0x18)
        # Always emit empty string first for _DIC root nodes
        if "" not in self.strings:
            self._str_order.insert(0, "")
            self.strings[""] = None
        for s in self._str_order:
            self.align(2)
            off = self.pos()
            self.strings[s] = off
            raw = s.encode("utf-8")
            self.buf.extend(struct.pack("<H", len(raw)) + raw + b"\x00")
        self.align(8)
        pool_size = self.pos() - pool_off
        non_empty = sum(1 for s in self._str_order if s != "")
        struct.pack_into("<4sIIQI", self.buf, pool_off, b"_STR", pool_size, pool_size, 0, non_empty)
        return pool_off

    def emit_dict(self, names):
        """Emit a _DIC Patricia trie and return its absolute offset (and list of (ptr_off, name))."""
        self.align(8)
        off = self.pos()
        nodes = build_res_dic(names)
        self.buf.extend(b"_DIC")
        self.buf.extend(struct.pack("<I", len(nodes) - 1))
        str_fixups = []
        for i, (ref_bit, left, right, name) in enumerate(nodes):
            node_off = self.pos()
            self.buf.extend(struct.pack("<iHHQ", ref_bit, left, right, 0))
            self.intern_str(name)
            str_fixups.append((node_off + 8, name))
        return off, str_fixups


def _build_rlt(rlt_pos, sec0_size, buf_pos, buf_size, ptr_offsets):
    entries = []
    if ptr_offsets:
        sorted_offs = sorted(set(ptr_offsets))
        i = 0
        while i < len(sorted_offs):
            start = sorted_offs[i]
            count = 1
            while i + count < len(sorted_offs) and sorted_offs[i + count] == start + 8 * count and count < 255:
                count += 1
            entries.append((start, 1, count, 0))
            i += count

    out = bytearray()
    out += b"_RLT"
    out += struct.pack("<III", rlt_pos, 2, 0)
    out += struct.pack("<QIIII", 0, 0, sec0_size, 0, len(entries))
    out += struct.pack("<QIIII", 0, buf_pos, buf_size, len(entries), 0)
    for pos, struct_cnt, off_cnt, pad_cnt in entries:
        out += struct.pack("<IHBB", pos, struct_cnt, off_cnt, pad_cnt)
    return bytes(out)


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


def build_bfres(file_name, model_name, parts):
    """Build a BFRES v10.2.1 binary from a list of mesh parts.

    Each part dict has:
      name: str (unique shape/material suffix)
      material: str (unique material name)
      texture: str | None (albedo texture name, e.g. 'Cm_sh_road_Alb')
      cutout: bool (alpha-tested mask material)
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
    fskl_off = b.reserve(0x48, align=8)
    bone_arr_off = b.reserve(0x58, align=8)
    bone_dict_off, f = b.emit_dict(["Root"])
    str_fixups.extend(f)

    struct.pack_into("<4sI", b.buf, fskl_off, b"FSKL", 0x00001000)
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
        0,          # rigid_mtx
        -1,         # billboard
        0,          # user_data_cnt
        0x00001000, # flags (Euler XYZ)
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

    # Pack vertex and index buffers into one binary blob (placed after _STR at 4096-byte alignment)
    gpu_buf = bytearray()
    total_verts = 0

    # Shared attribute spec matching Stage_MooMooFarm_A FVTX[1]:
    # _p0: 0x1805 (R32G32B32_FLOAT) @ +0
    # _u0: 0x1705 (R32G32_FLOAT)    @ +12
    # _n0: 0x0e02 (R10G10B10A2_SNORM) @ +20
    # _t0: 0x0e02 (R10G10B10A2_SNORM) @ +24
    # _u1: 0x1205 (R16G16_FLOAT)    @ +28
    # Stride = 32 bytes
    ATTR_SPEC = [
        ("_p0", 0x1805, 0, 0),
        ("_u0", 0x1705, 12, 0),
        ("_n0", 0x0E02, 20, 0),
        ("_t0", 0x0E02, 24, 0),
        ("_u1", 0x1205, 28, 0),
    ]
    VTX_STRIDE = 32
    half_05 = float_to_half(0.5)

    for idx, part in enumerate(parts):
        positions = part["positions"]
        normals = part["normals"]
        uvs = part["uvs"]
        indices = part["indices"]
        nverts = len(positions)
        ninds = len(indices)
        total_verts += nverts

        tangents = compute_tangents(positions, normals, uvs, indices)

        # Append vertex buffer (8-byte aligned)
        if len(gpu_buf) & 7:
            gpu_buf.extend(b"\x00" * (8 - (len(gpu_buf) & 7)))
        vtx_data_rel = len(gpu_buf)
        vtx_bytes = bytearray(nverts * VTX_STRIDE)
        for v in range(nverts):
            px, py, pz = positions[v]
            nx, ny, nz = normals[v]
            tx, ty, tz = tangents[v]
            u, vv = uvs[v]
            struct.pack_into(
                "<5fIIHH",
                vtx_bytes,
                v * VTX_STRIDE,
                px, py, pz,
                u, vv,
                pack_10_10_10_2_snorm(nx, ny, nz, 0.0),
                pack_10_10_10_2_snorm(tx, ty, tz, 1.0),
                half_05, half_05,
            )
        gpu_buf.extend(vtx_bytes)
        vtx_buf_size = len(vtx_bytes)

        # Append index buffer (8-byte aligned)
        if len(gpu_buf) & 7:
            gpu_buf.extend(b"\x00" * (8 - (len(gpu_buf) & 7)))
        idx_data_rel = len(gpu_buf)
        use_u32 = nverts > 65535
        if use_u32:
            idx_fmt = 2
            idx_bytes = struct.pack(f"<{ninds}I", *indices)
        else:
            idx_fmt = 1
            idx_bytes = struct.pack(f"<{ninds}H", *indices)
        gpu_buf.extend(idx_bytes)
        idx_buf_size = len(idx_bytes)

        # --- Emit FVTX ---
        fvtx_off = fvtx_arr_off + idx * 0x58
        attr_arr_off = b.reserve(len(ATTR_SPEC) * 0x10, align=8)
        attr_dict_off, f = b.emit_dict([a[0] for a in ATTR_SPEC])
        str_fixups.extend(f)
        buf_size_off = b.reserve(0x10, align=8)
        buf_stride_off = b.reserve(0x10, align=8)

        for a_i, (aname, afmt, aoff, abuf) in enumerate(ATTR_SPEC):
            ao = attr_arr_off + a_i * 0x10
            fix_str(ao, aname)
            struct.pack_into("<IHH", b.buf, ao + 8, afmt, aoff, abuf)
        struct.pack_into("<I", b.buf, buf_size_off, vtx_buf_size)
        struct.pack_into("<I", b.buf, buf_stride_off, VTX_STRIDE)

        struct.pack_into("<4sI", b.buf, fvtx_off, b"FVTX", 0)
        b.write_ptr(fvtx_off + 0x08, attr_arr_off)
        b.write_ptr(fvtx_off + 0x10, attr_dict_off)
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
            0,          # skin_weight_count
        )

        # --- Emit FSHP ---
        fshp_off = fshp_arr_off + idx * 0x60
        mesh_off = b.reserve(0x38, align=8)
        submesh_off = b.reserve(0x08, align=8)
        idx_size_info_off = b.reserve(0x10, align=8)
        bbox_off = b.reserve(24 * 2, align=8)  # 1 mesh bbox + 1 submesh bbox
        bsphere_off = b.reserve(4, align=8)

        struct.pack_into("<II", b.buf, submesh_off, 0, ninds)
        struct.pack_into("<I", b.buf, idx_size_info_off, idx_buf_size)
        center, extent, radius = _mesh_bounds(positions)
        for k in range(2):
            struct.pack_into("<6f", b.buf, bbox_off + k * 24, *center, *extent)
        struct.pack_into("<f", b.buf, bsphere_off, radius)

        b.write_ptr(mesh_off + 0x00, submesh_off)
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
        b.write_ptr(fshp_off + 0x18, mesh_off)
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
            1,          # mesh_count (LOD0)
            0,          # key_shape_cnt
            0,          # target_attr_cnt
            0,
        )

        # --- Emit FMAT ---
        fmat_off = fmat_arr_off + idx * 0xB0
        tex_name = part.get("texture")
        is_cutout = bool(part.get("cutout", False))

        # ShaderInfo -> ShaderAssign with RenderInfo definitions
        sh_info_off = b.reserve(0x18, align=8)
        sh_assign_off = b.reserve(0x60, align=8)
        ri_keys = ["gsys_alpha_test_enable", "gsys_render_state_mode"]
        ri_vals_list = ["true" if is_cutout else "false", "mask" if is_cutout else "opaque"]
        ri_infos_off = b.reserve(len(ri_keys) * 0x10, align=8)
        ri_dict_off, f = b.emit_dict(ri_keys)
        str_fixups.extend(f)
        ri_vals_off = b.reserve(len(ri_keys) * 8, align=8)
        ri_cnts_off = b.reserve(len(ri_keys) * 4, align=8)
        ri_offs_off = b.reserve(len(ri_keys) * 2, align=8)

        for k, (kname, kval) in enumerate(zip(ri_keys, ri_vals_list)):
            fix_str(ri_infos_off + k * 0x10, kname)
            struct.pack_into("<B", b.buf, ri_infos_off + k * 0x10 + 8, 2)  # type 2 = string
            fix_str(ri_vals_off + k * 8, kval)
            struct.pack_into("<H", b.buf, ri_cnts_off + k * 4, 1)
            struct.pack_into("<H", b.buf, ri_offs_off + k * 2, k * 8)

        fix_str(sh_assign_off + 0x00, "DriveRefreshUber")
        fix_str(sh_assign_off + 0x08, "DriveRefreshMaterial")
        b.write_ptr(sh_assign_off + 0x10, ri_infos_off)
        b.write_ptr(sh_assign_off + 0x18, ri_dict_off)
        b.write_ptr(sh_info_off + 0x00, sh_assign_off)

        # Textures & Samplers
        if tex_name:
            tex_arr_off = b.reserve(8, align=8)
            fix_str(tex_arr_off, tex_name)
            samp_arr_off = b.reserve(0x20, align=8)
            samp_dict_off, f = b.emit_dict(["_a0"])
            str_fixups.extend(f)
            ntex = 1
        else:
            tex_arr_off = 0
            samp_arr_off = 0
            samp_dict_off = 0
            ntex = 0

        struct.pack_into("<4sI", b.buf, fmat_off, b"FMAT", 1)  # flags=1 (visible)
        fix_str(fmat_off + 0x08, part["material"])
        b.write_ptr(fmat_off + 0x10, sh_info_off)
        if tex_arr_off:
            b.write_ptr(fmat_off + 0x20, tex_arr_off)
            b.write_ptr(fmat_off + 0x30, samp_arr_off)
            b.write_ptr(fmat_off + 0x38, samp_dict_off)
        b.write_ptr(fmat_off + 0x40, ri_vals_off)
        b.write_ptr(fmat_off + 0x48, ri_cnts_off)
        b.write_ptr(fmat_off + 0x50, ri_offs_off)
        struct.pack_into("<H", b.buf, fmat_off + 0x9C, idx)
        struct.pack_into("<BB", b.buf, fmat_off + 0xA2, ntex, ntex)  # sampler_cnt, tex_cnt

    # Populate FMDL header
    struct.pack_into("<4sI", b.buf, fmdl_off, b"FMDL", 0)
    fix_str(fmdl_off + 0x08, model_name)
    b.write_ptr(fmdl_off + 0x18, fskl_off)
    b.write_ptr(fmdl_off + 0x20, fvtx_arr_off)
    b.write_ptr(fmdl_off + 0x28, fshp_arr_off)
    b.write_ptr(fmdl_off + 0x30, fshp_dict_off)
    b.write_ptr(fmdl_off + 0x38, fmat_arr_off)
    b.write_ptr(fmdl_off + 0x40, fmat_dict_off)
    struct.pack_into("<HHHHII", b.buf, fmdl_off + 0x68, nparts, nparts, nparts, 0, total_verts, 0)

    # Emit _STR and resolve all string pointers
    str_pool_off = b.emit_string_pool()
    b.write_ptr(0xA8, str_pool_off)
    for ptr_off, text in str_fixups:
        b.write_ptr(ptr_off, b.strings[text])

    # Section 1: GPU buffer aligned to 4096 bytes
    sec0_end = b.pos()
    b.align(4096)
    buf_data_off = b.pos()
    buf_aligned_size = align_up(len(gpu_buf), 4096)
    b.buf.extend(gpu_buf)
    b.buf.extend(b"\x00" * (buf_aligned_size - len(gpu_buf)))

    # Populate BufferInfo
    struct.pack_into("<II", b.buf, buf_info_off, 0x24, buf_aligned_size)
    b.write_ptr(buf_info_off + 8, buf_data_off)

    # Emit _RLT
    b.align(8)
    rlt_off = b.pos()
    rlt_bytes = _build_rlt(rlt_off, sec0_end, buf_data_off, buf_aligned_size, b.ptrs)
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
        0x20,
        rlt_off,
        file_size,
    )
    return bytes(b.buf)


def write_bfres_zs(path, file_name, model_name, parts):
    raw = build_bfres(file_name, model_name, parts)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    if path.endswith(".zs"):
        compressed = subprocess.check_output(["zstd", "-16", "-c"], input=raw)
        with open(path, "wb") as fh:
            fh.write(compressed)
    else:
        with open(path, "wb") as fh:
            fh.write(raw)
    return len(raw)
