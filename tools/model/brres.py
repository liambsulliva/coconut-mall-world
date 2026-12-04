"""Pure-Python Wii BRRES / MDL0 (v11) / TEX0 decoder for Mario Kart Wii courses."""

import struct


def _read_cstr(data, off):
    if off <= 0 or off >= len(data):
        return ""
    end = data.index(b"\x00", off)
    return data[off:end].decode("ascii", "replace")


def _read_group(data, off):
    count = struct.unpack_from(">I", data, off + 4)[0]
    entries = []
    for i in range(1, count + 1):
        e = off + 8 + i * 16
        name_ptr, data_ptr = struct.unpack_from(">II", data, e + 8)
        n = off + name_ptr
        length = struct.unpack_from(">I", data, n - 4)[0]
        name = data[n:n + length].decode("ascii", "replace")
        entries.append((name, off + data_ptr))
    return entries


def _rgb565(v):
    r = ((v >> 11) & 0x1F) * 255 // 31
    g = ((v >> 5) & 0x3F) * 255 // 63
    b = (v & 0x1F) * 255 // 31
    return r, g, b


def decode_tex0(data, off):
    """Decode a Wii TEX0 texture to (width, height, rgba_bytes, has_alpha)."""
    assert data[off:off + 4] == b"TEX0", "not a TEX0"
    data_off = struct.unpack_from(">i", data, off + 0x10)[0]
    w, h, fmt, _mips = struct.unpack_from(">HHII", data, off + 0x1C)
    src = off + data_off
    out = bytearray(w * h * 4)
    has_alpha = False

    def put(x, y, r, g, b, a):
        nonlocal has_alpha
        if x < w and y < h:
            idx = (y * w + x) * 4
            out[idx] = r
            out[idx + 1] = g
            out[idx + 2] = b
            out[idx + 3] = a
            if a < 255:
                has_alpha = True

    if fmt == 0:  # I4 (8x8)
        p = src
        for ty in range(0, h, 8):
            for tx in range(0, w, 8):
                for y in range(8):
                    for x in range(0, 8, 2):
                        b = data[p]
                        p += 1
                        v0 = (b >> 4) * 17
                        v1 = (b & 0xF) * 17
                        put(tx + x, ty + y, v0, v0, v0, 255)
                        put(tx + x + 1, ty + y, v1, v1, v1, 255)
    elif fmt == 1:  # I8 (8x4)
        p = src
        for ty in range(0, h, 4):
            for tx in range(0, w, 8):
                for y in range(4):
                    for x in range(8):
                        v = data[p]
                        p += 1
                        put(tx + x, ty + y, v, v, v, 255)
    elif fmt == 2:  # IA4 (8x4)
        p = src
        for ty in range(0, h, 4):
            for tx in range(0, w, 8):
                for y in range(4):
                    for x in range(8):
                        b = data[p]
                        p += 1
                        a = (b >> 4) * 17
                        v = (b & 0xF) * 17
                        put(tx + x, ty + y, v, v, v, a)
    elif fmt == 3:  # IA8 (4x4)
        p = src
        for ty in range(0, h, 4):
            for tx in range(0, w, 4):
                for y in range(4):
                    for x in range(4):
                        a, v = data[p], data[p + 1]
                        p += 2
                        put(tx + x, ty + y, v, v, v, a)
    elif fmt == 4:  # RGB565 (4x4)
        p = src
        for ty in range(0, h, 4):
            for tx in range(0, w, 4):
                for y in range(4):
                    for x in range(4):
                        v = struct.unpack_from(">H", data, p)[0]
                        p += 2
                        r, g, b = _rgb565(v)
                        put(tx + x, ty + y, r, g, b, 255)
    elif fmt == 5:  # RGB5A3 (4x4)
        p = src
        for ty in range(0, h, 4):
            for tx in range(0, w, 4):
                for y in range(4):
                    for x in range(4):
                        v = struct.unpack_from(">H", data, p)[0]
                        p += 2
                        if v & 0x8000:
                            r = ((v >> 10) & 0x1F) * 255 // 31
                            g = ((v >> 5) & 0x1F) * 255 // 31
                            b = (v & 0x1F) * 255 // 31
                            a = 255
                        else:
                            a = ((v >> 12) & 0x7) * 255 // 7
                            r = ((v >> 8) & 0xF) * 17
                            g = ((v >> 4) & 0xF) * 17
                            b = (v & 0xF) * 17
                        put(tx + x, ty + y, r, g, b, a)
    elif fmt == 6:  # RGBA8 (4x4, two 32-byte blocks AR + GB)
        p = src
        for ty in range(0, h, 4):
            for tx in range(0, w, 4):
                ar = p
                gb = p + 32
                p += 64
                for y in range(4):
                    for x in range(4):
                        i = (y * 4 + x) * 2
                        a, r = data[ar + i], data[ar + i + 1]
                        g, b = data[gb + i], data[gb + i + 1]
                        put(tx + x, ty + y, r, g, b, a)
    elif fmt == 14:  # CMPR (8x8 tiles of 2x2 DXT1 sub-blocks)
        p = src
        for ty in range(0, h, 8):
            for tx in range(0, w, 8):
                for sy in (0, 4):
                    for sx in (0, 4):
                        c0, c1 = struct.unpack_from(">HH", data, p)
                        r0, g0, b0 = _rgb565(c0)
                        r1, g1, b1 = _rgb565(c1)
                        if c0 > c1:
                            pal = (
                                (r0, g0, b0, 255),
                                (r1, g1, b1, 255),
                                ((2 * r0 + r1) // 3, (2 * g0 + g1) // 3, (2 * b0 + b1) // 3, 255),
                                ((r0 + 2 * r1) // 3, (g0 + 2 * g1) // 3, (b0 + 2 * b1) // 3, 255),
                            )
                        else:
                            pal = (
                                (r0, g0, b0, 255),
                                (r1, g1, b1, 255),
                                ((r0 + r1) // 2, (g0 + g1) // 2, (b0 + b1) // 2, 255),
                                (0, 0, 0, 0),
                            )
                        for row in range(4):
                            bits = data[p + 4 + row]
                            for col in range(4):
                                idx = (bits >> (6 - 2 * col)) & 3
                                pr, pg, pb, pa = pal[idx]
                                put(tx + sx + col, ty + sy + row, pr, pg, pb, pa)
                        p += 8
    else:
        raise ValueError(f"Unsupported Wii TEX0 format: {fmt}")

    return w, h, bytes(out), has_alpha


def _read_vec_array(data, off, comps_if_0, comps_if_1):
    data_off = struct.unpack_from(">i", data, off + 0x08)[0]
    is_full, comp_type = struct.unpack_from(">II", data, off + 0x14)
    divisor, stride, count = struct.unpack_from(">BBH", data, off + 0x1C)
    comps = comps_if_1 if is_full else comps_if_0
    fmt_map = {0: "B", 1: "b", 2: "H", 3: "h", 4: "f"}
    c_fmt = fmt_map[comp_type]
    scale = 1.0 / (1 << divisor) if comp_type != 4 else 1.0
    s_fmt = ">" + c_fmt * comps
    base = off + data_off
    out = []
    for i in range(count):
        vals = struct.unpack_from(s_fmt, data, base + i * stride)
        if comp_type != 4:
            vals = tuple(v * scale for v in vals)
        out.append(vals)
    return out


def _parse_draw_list(data, off):
    """Parse MDL0 DrawOpa / DrawXlu bytecode -> list of (mat_id, obj_id, node_id)."""
    draws = []
    p = off
    while p < len(data):
        op = data[p]
        if op == 0x00:
            p += 1
        elif op == 0x01:
            break
        elif op == 0x02:
            p += 5
        elif op == 0x03:
            cnt = data[p + 3]
            p += 4 + cnt * 6
        elif op == 0x04:
            mat_id, obj_id, node_id = struct.unpack_from(">HHH", data, p + 1)
            draws.append((mat_id, obj_id, node_id))
            p += 8
        elif op in (0x05, 0x06):
            p += 5
        else:
            break
    return draws


def _parse_material(data, off):
    name_off = struct.unpack_from(">i", data, off + 0x08)[0]
    name = _read_cstr(data, off + name_off)
    flags = struct.unpack_from(">I", data, off + 0x10)[0]
    cull_mode = struct.unpack_from(">I", data, off + 0x18)[0]
    # 1 when depth is tested before texturing; alpha-tested (cutout) materials test after.
    early_z = data[off + 0x1C]
    num_layers, layer_off = struct.unpack_from(">Ii", data, off + 0x2C)
    textures = []
    if 0 < num_layers <= 16 and layer_off > 0 and off + layer_off + num_layers * 0x34 <= len(data):
        for i in range(num_layers):
            lo = off + layer_off + i * 0x34
            tname_off = struct.unpack_from(">i", data, lo)[0]
            tname = _read_cstr(data, lo + tname_off)
            wrap_s, wrap_t = struct.unpack_from(">II", data, lo + 0x18)
            textures.append({"name": tname, "wrap_s": wrap_s, "wrap_t": wrap_t})
    return {
        "name": name,
        "is_xlu": bool(flags & 1),
        "cull_mode": cull_mode,
        "cutout": early_z == 0,
        "textures": textures,
    }


def _parse_object(data, off, vert_arrays, norm_arrays, uv_arrays):
    cp_lo, cp_hi, _xf = struct.unpack_from(">III", data, off + 0x0C)
    _prim_buf, prim_cmd, prim_rel = struct.unpack_from(">IIi", data, off + 0x24)
    name_off = struct.unpack_from(">i", data, off + 0x38)[0]
    name = _read_cstr(data, off + name_off)
    vert_id, norm_id, _c0_id, _c1_id = struct.unpack_from(">hhhh", data, off + 0x48)
    uv_ids = struct.unpack_from(">8h", data, off + 0x50)

    pos_arr = vert_arrays[vert_id] if vert_id >= 0 else None
    nrm_arr = norm_arrays[norm_id] if norm_id >= 0 else None
    uv0_arr = uv_arrays[uv_ids[0]] if uv_ids[0] >= 0 else None

    # Decode VCD field sizes
    has_pnmtx = bool(cp_lo & 1)
    tex_mtx_count = sum(1 for b in range(1, 9) if (cp_lo >> b) & 1)
    pos_mode = (cp_lo >> 9) & 3
    nrm_mode = (cp_lo >> 11) & 3
    c0_mode = (cp_lo >> 13) & 3
    c1_mode = (cp_lo >> 15) & 3
    uv_modes = [(cp_hi >> (2 * i)) & 3 for i in range(8)]

    def read_idx(p, mode):
        if mode == 0:
            return None, p
        if mode == 2:
            return data[p], p + 1
        if mode == 3:
            return struct.unpack_from(">H", data, p)[0], p + 2
        raise ValueError(f"Direct GX vertex mode ({mode}) not supported in object {name!r}")

    positions = []
    normals = []
    uvs = []
    indices = []
    vert_map = {}

    def emit_vert(pi, ni, ui):
        key = (pi, ni, ui)
        idx = vert_map.get(key)
        if idx is not None:
            return idx
        idx = len(positions)
        vert_map[key] = idx
        if pos_arr is not None and pi is not None:
            pv = pos_arr[pi]
            positions.append((pv[0], pv[1], pv[2] if len(pv) > 2 else 0.0))
        else:
            positions.append((0.0, 0.0, 0.0))
        if nrm_arr is not None and ni is not None:
            nv = nrm_arr[ni]
            normals.append((nv[0], nv[1], nv[2]))
        else:
            normals.append((0.0, 1.0, 0.0))
        if uv0_arr is not None and ui is not None:
            uv = uv0_arr[ui]
            uvs.append((uv[0], uv[1] if len(uv) > 1 else 0.0))
        else:
            uvs.append((0.0, 0.0))
        return idx

    p = off + 0x24 + prim_rel
    end = p + prim_cmd
    while p < end:
        cmd = data[p]
        p += 1
        if cmd == 0x00:
            continue
        prim_type = cmd & 0xF8
        if prim_type not in (0x80, 0x90, 0x98, 0xA0):
            break
        vcount = struct.unpack_from(">H", data, p)[0]
        p += 2
        prim_verts = []
        for _ in range(vcount):
            if has_pnmtx:
                p += 1
            p += tex_mtx_count
            pi, p = read_idx(p, pos_mode)
            ni, p = read_idx(p, nrm_mode)
            _, p = read_idx(p, c0_mode)
            _, p = read_idx(p, c1_mode)
            u0 = None
            for u_i, um in enumerate(uv_modes):
                uv_idx, p = read_idx(p, um)
                if u_i == 0:
                    u0 = uv_idx
            prim_verts.append(emit_vert(pi, ni, u0))

        # GX front-face is CW; reverse to CCW for Switch/NVN2
        if prim_type == 0x90:  # TRIANGLES
            for i in range(0, len(prim_verts) - 2, 3):
                indices.extend((prim_verts[i], prim_verts[i + 2], prim_verts[i + 1]))
        elif prim_type == 0x98:  # TRIANGLE_STRIP
            for i in range(len(prim_verts) - 2):
                a, b, c = prim_verts[i], prim_verts[i + 1], prim_verts[i + 2]
                if a == b or b == c or a == c:
                    continue
                if i & 1:
                    indices.extend((a, b, c))
                else:
                    indices.extend((a, c, b))
        elif prim_type == 0xA0:  # TRIANGLE_FAN
            a = prim_verts[0]
            for i in range(1, len(prim_verts) - 1):
                indices.extend((a, prim_verts[i + 1], prim_verts[i]))
        elif prim_type == 0x80:  # QUADS
            for i in range(0, len(prim_verts) - 3, 4):
                a, b, c, d = prim_verts[i:i + 4]
                indices.extend((a, c, b, a, d, c))

    # Compute smooth face normals if the Wii object had no normal array
    if nrm_arr is None and indices:
        acc = [[0.0, 0.0, 0.0] for _ in range(len(positions))]
        for i in range(0, len(indices), 3):
            ia, ib, ic = indices[i], indices[i + 1], indices[i + 2]
            ax, ay, az = positions[ia]
            bx, by, bz = positions[ib]
            cx, cy, cz = positions[ic]
            ux, uy, uz = bx - ax, by - ay, bz - az
            vx, vy, vz = cx - ax, cy - ay, cz - az
            nx = uy * vz - uz * vy
            ny = uz * vx - ux * vz
            nz = ux * vy - uy * vx
            for k in (ia, ib, ic):
                acc[k][0] += nx
                acc[k][1] += ny
                acc[k][2] += nz
        for i, (nx, ny, nz) in enumerate(acc):
            mag = (nx * nx + ny * ny + nz * nz) ** 0.5
            if mag > 1e-8:
                normals[i] = (nx / mag, ny / mag, nz / mag)

    return {
        "name": name,
        "positions": positions,
        "normals": normals,
        "uvs": uvs,
        "indices": indices,
        "has_source_normals": nrm_arr is not None,
    }


def load_brres_textures(path):
    """Load and decode all TEX0 textures from a Wii BRRES file."""
    with open(path, "rb") as fh:
        data = fh.read()
    assert data[:4] == b"bres", f"Not a BRRES file: {path}"
    root = struct.unpack_from(">H", data, 0x0C)[0]
    folders = dict(_read_group(data, root + 8))

    textures = {}
    if "Textures(NW4R)" in folders:
        for tname, toff in _read_group(data, folders["Textures(NW4R)"]):
            w, h, rgba, has_alpha = decode_tex0(data, toff)
            textures[tname] = {
                "name": tname,
                "width": w,
                "height": h,
                "rgba": rgba,
                "has_alpha": has_alpha,
            }
    return textures


def load_brres(path):
    """Load all models and decoded textures from a Wii BRRES file."""
    with open(path, "rb") as fh:
        data = fh.read()
    assert data[:4] == b"bres", f"Not a BRRES file: {path}"
    root = struct.unpack_from(">H", data, 0x0C)[0]
    folders = dict(_read_group(data, root + 8))

    textures = {}
    if "Textures(NW4R)" in folders:
        for tname, toff in _read_group(data, folders["Textures(NW4R)"]):
            w, h, rgba, has_alpha = decode_tex0(data, toff)
            textures[tname] = {
                "name": tname,
                "width": w,
                "height": h,
                "rgba": rgba,
                "has_alpha": has_alpha,
            }

    models = {}
    if "3DModels(NW4R)" in folders:
        for mname, moff in _read_group(data, folders["3DModels(NW4R)"]):
            assert data[moff:moff + 4] == b"MDL0"
            ver = struct.unpack_from(">I", data, moff + 8)[0]
            assert ver == 11, f"Expected MDL0 v11, got v{ver}"
            secs = struct.unpack_from(">14i", data, moff + 0x10)

            vert_arrays = [
                _read_vec_array(data, o, 2, 3)
                for _, o in (_read_group(data, moff + secs[2]) if secs[2] > 0 else [])
            ]
            norm_arrays = [
                _read_vec_array(data, o, 3, 9)
                for _, o in (_read_group(data, moff + secs[3]) if secs[3] > 0 else [])
            ]
            uv_arrays = [
                _read_vec_array(data, o, 1, 2)
                for _, o in (_read_group(data, moff + secs[5]) if secs[5] > 0 else [])
            ]
            materials = [
                _parse_material(data, o)
                for _, o in (_read_group(data, moff + secs[8]) if secs[8] > 0 else [])
            ]
            objects = [
                _parse_object(data, o, vert_arrays, norm_arrays, uv_arrays)
                for _, o in (_read_group(data, moff + secs[10]) if secs[10] > 0 else [])
            ]

            draws = []
            if secs[0] > 0:
                defs = dict(_read_group(data, moff + secs[0]))
                for dname, is_xlu in (("DrawOpa", False), ("DrawXlu", True)):
                    if dname in defs:
                        for mat_id, obj_id, node_id in _parse_draw_list(data, defs[dname]):
                            draws.append({
                                "mat_id": mat_id,
                                "obj_id": obj_id,
                                "node_id": node_id,
                                "is_xlu": is_xlu,
                            })
            models[mname] = {
                "name": mname,
                "materials": materials,
                "objects": objects,
                "draws": draws,
            }

    return {"models": models, "textures": textures}
