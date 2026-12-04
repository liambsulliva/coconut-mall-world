"""Inspect Mario Kart World BFRES/BNTX files and Wii BRRES files on the Mac.

usage: python3 -I tools/model/inspect_formats.py <romfs_base> <romfs_update> <wii_dir>
"""

import os
import struct
import subprocess
import sys


def read_zs(path):
    if path.endswith(".zs"):
        return subprocess.check_output(["zstd", "-dc", path])
    with open(path, "rb") as fh:
        return fh.read()


def find_romfs(base, update, rel):
    for root in (update, base):
        p = os.path.join(root, rel)
        if os.path.exists(p):
            return p
    return None


def r_str(d, off):
    if off == 0 or off >= len(d):
        return ""
    n = struct.unpack_from("<H", d, off)[0]
    return d[off + 2:off + 2 + n].decode("utf-8", "replace")


def r_dict(d, off):
    if off == 0 or off >= len(d):
        return []
    count = struct.unpack_from("<I", d, off + 4)[0]
    out = []
    for i in range(1, min(count, 65536) + 1):
        name_off = struct.unpack_from("<Q", d, off + 8 + 16 * i + 8)[0]
        out.append(r_str(d, name_off))
    return out


def inspect_bfres(path):
    d = read_zs(path)
    print(f"=== BFRES: {path} ({len(d)} bytes) ===")
    magic = d[:8]
    ver = struct.unpack_from("<I", d, 8)[0]
    bom = struct.unpack_from("<H", d, 0x0C)[0]
    align_shift = d[0x0E]
    addr_size = d[0x0F]
    name_off = struct.unpack_from("<I", d, 0x10)[0]
    rlt_off = struct.unpack_from("<I", d, 0x18)[0]
    file_size = struct.unpack_from("<I", d, 0x1C)[0]
    print(
        f"magic={magic!r} ver={ver:#010x} (v{ver>>16}.{(ver>>8)&0xff}.{ver&0xff}) "
        f"bom={bom:#06x} align=1<<{align_shift} addr_sz={addr_size} "
        f"rlt={rlt_off:#x} file_size={file_size:#x}"
    )
    print(f"file_name={r_str(d, name_off - 2 if name_off >= 2 else 0)!r} (raw_off={name_off:#x})")

    # Section offsets and counts
    m_off = struct.unpack_from("<Q", d, 0x28)[0]
    m_dict = struct.unpack_from("<Q", d, 0x30)[0]
    buf_info_off = struct.unpack_from("<Q", d, 0xB0)[0]
    str_pool_off = struct.unpack_from("<Q", d, 0xA8)[0]
    m_cnt = struct.unpack_from("<H", d, 0xDC)[0]
    print(
        f"models={m_cnt} fmdl_off={m_off:#x} fmdl_dict={m_dict:#x} "
        f"str_pool={str_pool_off:#x} buf_info={buf_info_off:#x}"
    )
    if buf_info_off:
        bf_flags, bf_size = struct.unpack_from("<II", d, buf_info_off)
        bf_data_off = struct.unpack_from("<Q", d, buf_info_off + 8)[0]
        print(f"buf_info: flags={bf_flags:#x} size={bf_size:#x} data_off={bf_data_off:#x}")
    if rlt_off and rlt_off < len(d):
        rlt_magic = d[rlt_off:rlt_off + 4]
        rlt_pos, rlt_sec_cnt = struct.unpack_from("<II", d, rlt_off + 4)
        print(f"RLT: magic={rlt_magic!r} pos={rlt_pos:#x} sections={rlt_sec_cnt}")

    if m_cnt > 0:
        m = m_off
        m_name = r_str(d, struct.unpack_from("<Q", d, m + 8)[0])
        skel = struct.unpack_from("<Q", d, m + 0x18)[0]
        fvtx_arr = struct.unpack_from("<Q", d, m + 0x20)[0]
        fshp_arr = struct.unpack_from("<Q", d, m + 0x28)[0]
        fmat_arr = struct.unpack_from("<Q", d, m + 0x38)[0]
        nvtx, nshp, nmat = struct.unpack_from("<HHH", d, m + 0x68)
        print(f"FMDL[0]: name={m_name!r} skel={skel:#x} nvtx={nvtx} nshp={nshp} nmat={nmat}")
        if skel:
            nbone = struct.unpack_from("<H", d, skel + 0x38)[0]
            nsmooth, nrigid = struct.unpack_from("<HH", d, skel + 0x3A)
            print(f"  FSKL: bones={nbone} smooth={nsmooth} rigid={nrigid}")
        for i in range(min(nvtx, 5)):
            vb = fvtx_arr + i * 0x58
            attrs_off = struct.unpack_from("<Q", d, vb + 8)[0]
            nattr = d[vb + 0x4C]
            nbuf = d[vb + 0x4D]
            nverts = struct.unpack_from("<I", d, vb + 0x50)[0]
            attrs = []
            for a in range(nattr):
                ao = attrs_off + a * 0x10
                aname = r_str(d, struct.unpack_from("<Q", d, ao)[0])
                afmt, aoff, abuf = struct.unpack_from("<IHH", d, ao + 8)
                attrs.append(f"{aname}({afmt:#06x}@b{abuf}+{aoff})")
            print(f"  FVTX[{i}]: verts={nverts} bufs={nbuf} attrs={attrs}")
        for i in range(min(nshp, 5)):
            sh = fshp_arr + i * 0x60
            sname = r_str(d, struct.unpack_from("<Q", d, sh + 8)[0])
            mat_i, bone_i = struct.unpack_from("<HH", d, sh + 0x52)
            skin = d[sh + 0x5A]
            nmesh = d[sh + 0x5B]
            mesh_off = struct.unpack_from("<Q", d, sh + 0x18)[0]
            idx_off, prim, ifmt, icnt, base_v = struct.unpack_from("<5I", d, mesh_off + 0x20)
            print(
                f"  FSHP[{i}]: name={sname!r} mat={mat_i} bone={bone_i} skin={skin} "
                f"lods={nmesh} lod0=(prim={prim} ifmt={ifmt} cnt={icnt} base={base_v})"
            )
        # Inspect first 5 materials and any cutout materials
        shown = 0
        for i in range(nmat):
            mat = fmat_arr + i * 0xB0
            mat_name = r_str(d, struct.unpack_from("<Q", d, mat + 8)[0])
            sh_info = struct.unpack_from("<Q", d, mat + 0x10)[0]
            sh_assign = struct.unpack_from("<Q", d, sh_info)[0] if sh_info else 0
            sh_arch = r_str(d, struct.unpack_from("<Q", d, sh_assign)[0]) if sh_assign else ""
            sh_model = r_str(d, struct.unpack_from("<Q", d, sh_assign + 8)[0]) if sh_assign else ""
            ntex = d[mat + 0xA3]
            tex_off = struct.unpack_from("<Q", d, mat + 0x20)[0]
            texs = [r_str(d, struct.unpack_from("<Q", d, tex_off + 8 * k)[0]) for k in range(ntex)]
            samp_dict = r_dict(d, struct.unpack_from("<Q", d, mat + 0x38)[0])
            # render info
            ri_keys = r_dict(d, struct.unpack_from("<Q", d, sh_assign + 0x18)[0]) if sh_assign else []
            ri_infos = struct.unpack_from("<Q", d, sh_assign + 0x10)[0] if sh_assign else 0
            ri_vals, ri_cnts, ri_offs = struct.unpack_from("<QQQ", d, mat + 0x40)
            ri_map = {}
            if ri_vals and ri_cnts and ri_offs:
                for k, kname in enumerate(ri_keys):
                    ty = d[ri_infos + 16 * k + 8]
                    cnt = struct.unpack_from("<H", d, ri_cnts + 4 * k)[0]
                    if ty == 2 and cnt > 0:
                        vo = struct.unpack_from("<H", d, ri_offs + 2 * k)[0]
                        ri_map[kname] = r_str(d, struct.unpack_from("<Q", d, ri_vals + vo)[0])
            is_cutout = (
                ri_map.get("gsys_alpha_test_enable") == "true"
                or ri_map.get("gsys_render_state_mode") == "mask"
            )
            if shown < 5 or (is_cutout and shown < 8):
                shown += 1
                pairs = list(zip(samp_dict, texs))
                print(
                    f"  FMAT[{i}]: name={mat_name!r} arch={sh_arch!r} sh={sh_model!r} "
                    f"cutout={is_cutout} pairs={pairs} ri={ri_map}"
                )


def inspect_bntx(path):
    d = read_zs(path)
    print(f"=== BNTX: {path} ({len(d)} bytes) ===")
    magic = d[:8]
    ver = struct.unpack_from("<I", d, 8)[0]
    bom = struct.unpack_from("<H", d, 0x0C)[0]
    align_shift = d[0x0E]
    addr_size = d[0x0F]
    rlt_off = struct.unpack_from("<I", d, 0x18)[0]
    file_size = struct.unpack_from("<I", d, 0x1C)[0]
    target = d[0x20:0x24]
    count = struct.unpack_from("<I", d, 0x24)[0]
    info_arr, brtd_off, dict_off = struct.unpack_from("<QQQ", d, 0x28)
    print(
        f"magic={magic!r} ver={ver:#010x} bom={bom:#06x} align=1<<{align_shift} "
        f"rlt={rlt_off:#x} file_size={file_size:#x} target={target!r} count={count}"
    )
    print(f"info_arr={info_arr:#x} brtd={brtd_off:#x} dict={dict_off:#x}")
    if count > 0:
        p = struct.unpack_from("<Q", d, info_arr)[0]
        flags = d[p + 0x10]
        dim = d[p + 0x11]
        tile_mode, swizzle, mip_cnt = struct.unpack_from("<HHH", d, p + 0x12)
        samples, fmt, access_flags, w, h, depth, arr_cnt = struct.unpack_from("<7I", d, p + 0x18)
        blk_h, layout2 = struct.unpack_from("<II", d, p + 0x34)
        img_size, img_align = struct.unpack_from("<II", d, p + 0x50)
        ch = list(d[p + 0x58:p + 0x5C])
        img_dim = d[p + 0x5C]
        name = r_str(d, struct.unpack_from("<Q", d, p + 0x60)[0])
        mips_off = struct.unpack_from("<Q", d, p + 0x70)[0]
        mips = [struct.unpack_from("<Q", d, mips_off + 8 * m)[0] for m in range(mip_cnt)]
        print(
            f"BRTI[0]: name={name!r} flags={flags:#x} dim={dim} tile={tile_mode} swiz={swizzle} "
            f"mips={mip_cnt} fmt={fmt:#06x} {w}x{h}x{depth} arr={arr_cnt} "
            f"blk_h={blk_h:#x} layout2={layout2:#x} img_sz={img_size:#x} align={img_align:#x} "
            f"ch={ch} img_dim={img_dim}"
        )
        print(f"  mip_offsets={[hex(x) for x in mips]}")


def scan_bntx_formats(romfs_dir, limit=200):
    tex_dir = os.path.join(romfs_dir, "Tex")
    if not os.path.isdir(tex_dir):
        return
    fmts = {}
    tiles = {}
    names = sorted(os.listdir(tex_dir))[:limit]
    for fn in names:
        if not fn.endswith(".bntx.zs"):
            continue
        d = read_zs(os.path.join(tex_dir, fn))
        info_arr = struct.unpack_from("<Q", d, 0x28)[0]
        p = struct.unpack_from("<Q", d, info_arr)[0]
        tile_mode = struct.unpack_from("<H", d, p + 0x12)[0]
        fmt = struct.unpack_from("<I", d, p + 0x1C)[0]
        fmts[fmt] = fmts.get(fmt, 0) + 1
        tiles[tile_mode] = tiles.get(tile_mode, 0) + 1
    print(f"=== Sampled {len(names)} BNTX in {tex_dir} ===")
    print("formats:", {hex(k): v for k, v in sorted(fmts.items())})
    print("tile_modes:", tiles)


def inspect_brres(path):
    d = open(path, "rb").read()
    print(f"=== BRRES: {path} ({len(d)} bytes) ===")
    root = struct.unpack_from(">H", d, 0x0C)[0]

    def group(off):
        count = struct.unpack_from(">I", d, off + 4)[0]
        entries = []
        for i in range(1, count + 1):
            e = off + 8 + i * 16
            name_ptr, data_ptr = struct.unpack_from(">II", d, e + 8)
            n = off + name_ptr
            length = struct.unpack_from(">I", d, n - 4)[0]
            entries.append((d[n:n + length].decode("ascii", "replace"), off + data_ptr))
        return entries

    folders = dict(group(root + 8))
    if "3DModels(NW4R)" in folders:
        for mname, moff in group(folders["3DModels(NW4R)"]):
            magic = d[moff:moff + 4]
            ver = struct.unpack_from(">I", d, moff + 8)[0]
            # MDL0 v11 sections: 14 offsets starting at +0x10
            secs = struct.unpack_from(">14i", d, moff + 0x10)
            hdr_off = moff + 0x10 + 14 * 4
            # In MDL0 v11, header info is after section offsets + name_off
            name_off = struct.unpack_from(">i", d, hdr_off)[0]
            print(f"  MDL0 {mname!r}: magic={magic!r} ver={ver}")
            sec_names = [
                "defs", "bones", "verts", "norms", "colors", "uvs",
                "fur_v", "fur_l", "mats", "shaders", "objs", "tex_links", "plt_links", "userdata"
            ]
            for sn, so in zip(sec_names, secs):
                if so > 0:
                    cnt = struct.unpack_from(">I", d, moff + so + 4)[0]
                    print(f"    {sn}: {cnt} entries")
    if "Textures(NW4R)" in folders:
        fmt_names = {
            0: "I4", 1: "I8", 2: "IA4", 3: "IA8", 4: "RGB565",
            5: "RGB5A3", 6: "RGBA8", 8: "CI4", 9: "CI8", 10: "CI14X2", 14: "CMPR"
        }
        fmts = {}
        texs = group(folders["Textures(NW4R)"])
        for tname, toff in texs:
            ver = struct.unpack_from(">I", d, toff + 8)[0]
            w, h, fmt, mips = struct.unpack_from(">HHII", d, toff + 0x1C)
            fn = fmt_names.get(fmt, str(fmt))
            fmts[fn] = fmts.get(fn, 0) + 1
        print(f"  TEX0 ({len(texs)} textures): formats={fmts}")


def main():
    base, update, wii_dir = sys.argv[1], sys.argv[2], sys.argv[3]
    p = find_romfs(base, update, "Model/Stage_MooMooFarm.Stage_MooMooFarm_A.bfres.zs")
    if p:
        inspect_bfres(p)
    else:
        print("Stage_MooMooFarm_A not found!")
    # Pick a MooMooFarm albedo texture
    t = find_romfs(base, update, "Tex/Stage_MooMooFarm_A_RetainingPlate_00_Alb.bntx.zs")
    if t:
        inspect_bntx(t)
    scan_bntx_formats(base, limit=200)
    for fn in ("course_model.brres", "vrcorn_model.brres"):
        bp = os.path.join(wii_dir, fn)
        if os.path.exists(bp):
            inspect_brres(bp)


if __name__ == "__main__":
    main()
