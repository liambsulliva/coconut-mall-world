"""Local unit tests for patricia.py and bntx.py (runs without game data)."""

import struct
import sys
import os

sys.path.insert(0, os.path.dirname(__file__))

from patricia import build_res_dic, lookup_res_dic
from bntx import build_bntx, tile_orin, untile_orin, gob_offset_orin, compute_block_height_log2


def test_patricia():
    names = ["_a0", "_n0", "bake_shadow0", "bake_light0", "bake_light1", "mix0", "Stage_CoconutMall_sh_road_Alb"]
    nodes = build_res_dic(names)
    assert len(nodes) == len(names) + 1
    for i, name in enumerate(names, start=1):
        assert lookup_res_dic(nodes, name) == i, f"lookup failed for {name}"
    assert lookup_res_dic(nodes, "missing") is None
    # Match shipped Nintendo nn::util::ResDic (right-to-left bytes, LSB first)
    attr_nodes = build_res_dic(["_p0", "_n0", "_t0", "_u0", "_u1"])
    assert [(r, l, ri) for r, l, ri, _ in attr_nodes] == [
        (-1, 5, 0),
        (4, 0, 4),
        (9, 3, 2),
        (10, 1, 3),
        (8, 2, 4),
        (0, 1, 5),
    ]


def test_orin_tile_roundtrip():
    seen = set()
    for y in range(8):
        for x in range(64):
            seen.add(gob_offset_orin(x, y))
    assert len(seen) == 512

    for w, h in [(1, 1), (4, 4), (32, 16), (64, 64), (128, 96), (256, 128)]:
        lin = bytes((i * 37 + 13) & 0xFF for i in range(w * h * 4))
        bh = 1 << compute_block_height_log2(h)
        tiled = tile_orin(lin, w * 4, h, bh)
        back = untile_orin(tiled, w * 4, h, bh)
        assert back == lin, f"round-trip failed for {w}x{h}"


def test_build_bntx_header():
    w, h = 64, 32
    rgba = bytes([200, 100, 50, 255] * (w * h))
    raw = build_bntx("Stage_CoconutMall_test_Alb", w, h, rgba, srgb=True, has_alpha=False)
    assert raw[:4] == b"BNTX"
    assert raw[0x20:0x24] == b"Ounc"
    cnt = struct.unpack_from("<I", raw, 0x24)[0]
    assert cnt == 1
    info_arr = struct.unpack_from("<Q", raw, 0x28)[0]
    brti = struct.unpack_from("<Q", raw, info_arr)[0]
    assert raw[brti:brti + 4] == b"BRTI"
    mip_cnt = struct.unpack_from("<H", raw, brti + 0x16)[0]
    assert mip_cnt == 7  # 64 -> 32 -> 16 -> 8 -> 4 -> 2 -> 1
    fmt, bw, bh = struct.unpack_from("<III", raw, brti + 0x1C), struct.unpack_from("<I", raw, brti + 0x24)[0], struct.unpack_from("<I", raw, brti + 0x28)[0]
    assert fmt[0] == 0x0B06
    assert bw == w and bh == h
    rlt_off = struct.unpack_from("<I", raw, 0x18)[0]
    assert raw[rlt_off:rlt_off + 4] == b"_RLT"
    tex_slot, view_slot = struct.unpack_from("<QQ", raw, brti + 0x80)
    assert tex_slot == brti + 0xA0 and view_slot == brti + 0x1A0
    sec1_cnt = struct.unpack_from("<I", raw, rlt_off + 0x10 + 0x18 + 0x14)[0]
    assert sec1_cnt == 2


if __name__ == "__main__":
    test_patricia()
    test_orin_tile_roundtrip()
    test_build_bntx_header()
    print("all local bntx/patricia tests passed")
