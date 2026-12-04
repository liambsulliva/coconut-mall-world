"""Write Nintendo Switch 2 (Ounc) BNTX v4.1.1 textures with Orin block-linear tiling.

Outputs R8G8B8A8_SRGB (0x0b06) or R8G8B8A8_UNORM (0x0b01) with full mipmaps and a
valid _RLT relocation table so both mkwtrack and Mario Kart World load the texture.
"""

import os
import struct
import subprocess

from patricia import build_res_dic

FMT_R8G8B8A8_UNORM = 0x0B01
FMT_R8G8B8A8_SRGB = 0x0B06


def align_up(val, align):
    return (val + align - 1) & ~(align - 1)


def gob_offset_orin(x, y):
    """Byte offset of (x, y) inside a 64x8-byte Orin GOB (matches bntx.rs)."""
    return (x // 32) * 256 + (y // 4) * 128 + ((x % 32) // 16) * 64 + (y % 4) * 16 + (x % 16)


def compute_block_height_log2(height_rows):
    """Pick Tegra/Orin block_height_log2 (0..4) for a mip0 surface of `height_rows` rows."""
    bh = 16  # max 16 GOBs = 128 rows
    while bh > 1 and height_rows <= (bh // 2) * 8:
        bh //= 2
    return bh.bit_length() - 1


def mip_block_height(base_block_height_log2, height_rows):
    bh = 1 << base_block_height_log2
    while bh > 1 and height_rows <= (bh // 2) * 8:
        bh //= 2
    return bh


def tile_orin(linear, width_bytes, rows, block_height):
    """Tile a row-major surface (`rows` x `width_bytes`) into Orin block-linear layout."""
    gobs_wide = (width_bytes + 63) // 64
    block_rows = 8 * block_height
    blocks_tall = (rows + block_rows - 1) // block_rows
    block_bytes = 512 * block_height
    out = bytearray(blocks_tall * gobs_wide * block_bytes)
    mv_in = memoryview(linear)
    for y in range(rows):
        row_base = (y // block_rows) * gobs_wide * block_bytes + ((y % block_rows) // 8) * 512
        y_mod8 = y & 7
        src_row = y * width_bytes
        for x in range(0, width_bytes, 16):
            dst = row_base + (x // 64) * block_bytes + gob_offset_orin(x & 63, y_mod8)
            n = min(16, width_bytes - x)
            out[dst:dst + n] = mv_in[src_row + x:src_row + x + n]
    return bytes(out)


def untile_orin(tiled, width_bytes, rows, block_height):
    """Inverse of tile_orin, used for unit-test round-trip checks."""
    gobs_wide = (width_bytes + 63) // 64
    block_rows = 8 * block_height
    block_bytes = 512 * block_height
    out = bytearray(width_bytes * rows)
    for y in range(rows):
        row_base = (y // block_rows) * gobs_wide * block_bytes + ((y % block_rows) // 8) * 512
        y_mod8 = y & 7
        dst_row = y * width_bytes
        for x in range(0, width_bytes, 16):
            src = row_base + (x // 64) * block_bytes + gob_offset_orin(x & 63, y_mod8)
            n = min(16, width_bytes - x)
            out[dst_row + x:dst_row + x + n] = tiled[src:src + n]
    return bytes(out)


def downsample_rgba(rgba, w, h):
    """2x2 box-filter downsample of an RGBA8 image."""
    nw = max(1, w // 2)
    nh = max(1, h // 2)
    out = bytearray(nw * nh * 4)
    for y in range(nh):
        y0 = min(y * 2, h - 1)
        y1 = min(y * 2 + 1, h - 1)
        for x in range(nw):
            x0 = min(x * 2, w - 1)
            x1 = min(x * 2 + 1, w - 1)
            i00 = (y0 * w + x0) * 4
            i10 = (y0 * w + x1) * 4
            i01 = (y1 * w + x0) * 4
            i11 = (y1 * w + x1) * 4
            dst = (y * nw + x) * 4
            for c in range(4):
                out[dst + c] = (rgba[i00 + c] + rgba[i10 + c] + rgba[i01 + c] + rgba[i11 + c] + 2) >> 2
    return bytes(out), nw, nh


def build_mips_rgba(rgba, w, h):
    """Generate full mipmap chain down to 1x1."""
    mips = [(rgba, w, h)]
    cur, cw, ch = rgba, w, h
    while cw > 1 or ch > 1:
        cur, cw, ch = downsample_rgba(cur, cw, ch)
        mips.append((cur, cw, ch))
    return mips


def _rlt_entries(ptr_offsets):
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
    return entries


def build_rlt(rlt_pos, sec0_size, brtd_pos, brtd_size, sec0_ptrs, sec1_ptrs):
    """Build a Nintendo _RLT relocation table for 2 sections (headers + BRTD).

    sec0_ptrs holds pointer sites targeting section 0; sec1_ptrs holds sites targeting BRTD.
    """
    e0 = _rlt_entries(sec0_ptrs)
    e1 = _rlt_entries(sec1_ptrs)

    out = bytearray()
    out += b"_RLT"
    out += struct.pack("<III", rlt_pos, 2, 0)
    # Section 0: headers (0..sec0_size)
    out += struct.pack("<QIIII", 0, 0, sec0_size, 0, len(e0))
    # Section 1: BRTD texture data
    out += struct.pack("<QIIII", 0, brtd_pos, brtd_size, len(e0), len(e1))
    for pos, struct_cnt, off_cnt, pad_cnt in e0 + e1:
        out += struct.pack("<IHBB", pos, struct_cnt, off_cnt, pad_cnt)
    return bytes(out)


def build_bntx(name, width, height, rgba, srgb=True, has_alpha=True):
    """Build a complete Switch 2 (Ounc) BNTX v4.1.1 binary for one 2D RGBA8 texture."""
    assert len(rgba) == width * height * 4, f"expected {width*height*4} bytes, got {len(rgba)}"
    fmt = FMT_R8G8B8A8_SRGB if srgb else FMT_R8G8B8A8_UNORM
    mips = build_mips_rgba(rgba, width, height)
    mip_count = len(mips)
    bh_log2 = compute_block_height_log2(height)

    # Tile all mips and pack them sequentially (512-byte aligned per mip)
    tiled_mips = []
    mip_rel_offsets = []
    cur_off = 0
    for m_rgba, mw, mh in mips:
        bh = mip_block_height(bh_log2, mh)
        tiled = tile_orin(m_rgba, mw * 4, mh, bh)
        mip_rel_offsets.append(cur_off)
        tiled_mips.append(tiled)
        cur_off = align_up(cur_off + len(tiled), 512)
    image_size = cur_off

    # Layout of section 0:
    # 0x00: BNTX header (0x20)
    # 0x20: Ounc container header (0x38)
    # 0x58: info_ptr_array (0x08)
    # 0x60: _STR block
    # ... : _DIC block (aligned to 8)
    # ... : BRTI block (0xA0 bytes, aligned to 8)
    # ... : mip_offsets array (8 * mip_count, aligned to 8)
    # brtd_off: BRTD header (0x10) so brtd_off + 0x10 is aligned to 0x200!
    info_arr_off = 0x58
    str_block_off = 0x60

    # Build _STR with "" (for root) and `name` (0x14-byte header, matching vanilla BNTX)
    name_bytes = name.encode("utf-8")
    str_payload = bytearray()
    # String 0: empty string for _DIC root
    empty_str_off = str_block_off + 0x14
    str_payload += struct.pack("<H", 0) + b"\x00\x00"
    # String 1: texture name
    name_str_off = str_block_off + 0x14 + len(str_payload)
    str_payload += struct.pack("<H", len(name_bytes)) + name_bytes + b"\x00"
    if len(str_payload) & 1:
        str_payload += b"\x00"
    str_block_size = align_up(0x14 + len(str_payload), 8)
    str_block = bytearray()
    str_block += b"_STR"
    str_block += struct.pack("<IIII", str_block_size, str_block_size, 0, 1)
    str_block += str_payload
    str_block += b"\x00" * (str_block_size - len(str_block))

    dict_off = str_block_off + str_block_size
    dic_nodes = build_res_dic([name])
    dict_block = bytearray()
    dict_block += b"_DIC"
    dict_block += struct.pack("<I", len(dic_nodes) - 1)
    sec0_ptrs = []
    for i, (ref_bit, left, right, n) in enumerate(dic_nodes):
        node_off = dict_off + 8 + i * 16
        s_off = empty_str_off if i == 0 else name_str_off
        dict_block += struct.pack("<iHHQ", ref_bit, left, right, s_off)
        sec0_ptrs.append(node_off + 8)

    brti_off = align_up(dict_off + len(dict_block), 8)
    str_span = brti_off - str_block_off
    struct.pack_into("<II", str_block, 4, str_span, str_span)
    brti_size = 0xA0
    tex_slot_off = brti_off + brti_size
    view_slot_off = tex_slot_off + 0x100
    mips_arr_off = view_slot_off + 0x100
    mips_arr_size = mip_count * 8
    sec0_end = align_up(mips_arr_off + mips_arr_size, 8)

    # BRTD data must start at a 512-byte boundary, so BRTD header sits at (aligned - 0x10)
    brtd_data_off = align_up(sec0_end + 0x10, 0x200)
    brtd_off = brtd_data_off - 0x10
    brtd_size = 0x10 + image_size

    rlt_off = align_up(brtd_off + brtd_size, 0x200)

    # Record all u64 pointers by target section for _RLT
    # Section 0 pointers: Ounc info_arr (0x28), dict (0x38), info_ptr_array[0],
    # BRTI name (+0x60), parent (+0x68), mips_arr (+0x70), tex_slot (+0x80), view_slot (+0x88)
    sec0_ptrs.extend([
        0x28, 0x38, info_arr_off,
        brti_off + 0x60, brti_off + 0x68, brti_off + 0x70,
        brti_off + 0x80, brti_off + 0x88,
    ])
    # Section 1 pointers (into BRTD): Ounc brtd_off (0x30) and all mip_offsets entries
    sec1_ptrs = [0x30] + [mips_arr_off + 8 * m for m in range(mip_count)]

    rlt_bytes = build_rlt(rlt_off, sec0_end, brtd_off, brtd_size, sec0_ptrs, sec1_ptrs)
    file_size = rlt_off + len(rlt_bytes)

    buf = bytearray(file_size)

    # 0x00: BNTX header
    struct.pack_into(
        "<8sIHBBIHHII",
        buf,
        0,
        b"BNTX\x00\x00\x00\x00",
        0x00040101,
        0xFEFF,
        9,              # alignment = 1 << 9 (512)
        0x40,           # addr_size = 64
        name_str_off + 2,
        0,              # flags
        str_block_off,  # first block offset (_STR)
        rlt_off,
        file_size,
    )

    # 0x20: Ounc container header
    struct.pack_into(
        "<4sIQQQ",
        buf,
        0x20,
        b"Ounc",
        1,
        info_arr_off,
        brtd_off,
        dict_off,
    )

    # 0x58: info_ptr_array
    struct.pack_into("<Q", buf, info_arr_off, brti_off)

    # _STR and _DIC
    buf[str_block_off:str_block_off + len(str_block)] = str_block
    buf[dict_off:dict_off + len(dict_block)] = dict_block

    # BRTI
    channels = (2, 3, 4, 5) if has_alpha else (2, 3, 4, 1)
    brti_span = brtd_off - brti_off
    struct.pack_into(
        "<4sIQBBHHH7III",
        buf,
        brti_off,
        b"BRTI",
        brti_span,
        brti_span,
        0x09,           # flags (matches shipped Ounc BNTX)
        2,              # dim = 2D
        0,              # tile_mode = block linear
        0,              # swizzle
        mip_count,
        1,              # multi_sample_count
        fmt,
        0x21,           # access_flags (matches shipped Ounc BNTX)
        width,
        height,
        1,              # depth
        1,              # array_count
        bh_log2,        # texture_layout
        0x00010007,     # texture_layout2
    )
    struct.pack_into(
        "<II5B",
        buf,
        brti_off + 0x50,
        image_size,
        0x200,
        channels[0],
        channels[1],
        channels[2],
        channels[3],
        1,              # image_dimension = 2D
    )
    struct.pack_into(
        "<QQQ",
        buf,
        brti_off + 0x60,
        name_str_off,
        0x20,           # parent_off = Ounc container
        mips_arr_off,
    )
    struct.pack_into("<QQ", buf, brti_off + 0x80, tex_slot_off, view_slot_off)

    # mip_offsets
    for m, rel in enumerate(mip_rel_offsets):
        struct.pack_into("<Q", buf, mips_arr_off + 8 * m, brtd_data_off + rel)

    # BRTD
    struct.pack_into("<4sIQ", buf, brtd_off, b"BRTD", 0, brtd_size)
    for rel, tiled in zip(mip_rel_offsets, tiled_mips):
        off = brtd_data_off + rel
        buf[off:off + len(tiled)] = tiled

    # _RLT
    buf[rlt_off:rlt_off + len(rlt_bytes)] = rlt_bytes
    return bytes(buf)


def write_bntx_zs(path, name, width, height, rgba, srgb=True, has_alpha=True):
    raw = build_bntx(name, width, height, rgba, srgb=srgb, has_alpha=has_alpha)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    if path.endswith(".zs"):
        compressed = subprocess.check_output(["zstd", "-16", "-c"], input=raw)
        with open(path, "wb") as fh:
            fh.write(compressed)
    else:
        with open(path, "wb") as fh:
            fh.write(raw)
    return len(raw)
