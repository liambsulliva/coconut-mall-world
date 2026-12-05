//! Inspect Mario Kart World BFRES/BNTX files and Wii BRRES files.

use crate::le::{u16_at, u32_at, u64_at};
use mkwtrack::io::read_file;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn be_u16(d: &[u8], o: usize) -> u16 {
    u16::from_be_bytes(d[o..o + 2].try_into().unwrap())
}

fn be_u32(d: &[u8], o: usize) -> u32 {
    u32::from_be_bytes(d[o..o + 4].try_into().unwrap())
}

fn be_i32(d: &[u8], o: usize) -> i32 {
    i32::from_be_bytes(d[o..o + 4].try_into().unwrap())
}

fn r_str(d: &[u8], off: usize) -> String {
    if off == 0 || off + 2 > d.len() {
        return String::new();
    }
    let n = u16_at(d, off) as usize;
    let end = (off + 2 + n).min(d.len());
    String::from_utf8_lossy(&d[off + 2..end]).into_owned()
}

fn r_dict(d: &[u8], off: usize) -> Vec<String> {
    if off == 0 || off + 8 > d.len() {
        return vec![];
    }
    let count = (u32_at(d, off + 4) as usize).min(65536);
    (1..=count)
        .map(|i| r_str(d, u64_at(d, off + 8 + 16 * i + 8) as usize))
        .collect()
}

fn find_romfs(base: &Path, update: &Path, rel: &str) -> Option<PathBuf> {
    [update, base].into_iter().map(|r| r.join(rel)).find(|p| p.exists())
}

pub fn inspect_bfres(path: &Path) -> Result<()> {
    let d = read_file(path)?;
    println!("=== BFRES: {} ({} bytes) ===", path.display(), d.len());
    let magic = String::from_utf8_lossy(&d[..8]);
    let ver = u32_at(&d, 8);
    let bom = u16_at(&d, 0x0C);
    let align_shift = d[0x0E];
    let addr_size = d[0x0F];
    let name_off = u32_at(&d, 0x10) as usize;
    let rlt_off = u32_at(&d, 0x18) as usize;
    let file_size = u32_at(&d, 0x1C);
    println!(
        "magic={magic:?} ver={ver:#010x} (v{}.{}.{}) bom={bom:#06x} align=1<<{align_shift} addr_sz={addr_size} rlt={rlt_off:#x} file_size={file_size:#x}",
        ver >> 16,
        (ver >> 8) & 0xFF,
        ver & 0xFF,
    );
    let fname = if name_off >= 2 { r_str(&d, name_off - 2) } else { String::new() };
    println!("file_name={fname:?} (raw_off={name_off:#x})");

    let m_off = u64_at(&d, 0x28) as usize;
    let m_dict = u64_at(&d, 0x30) as usize;
    let mem_pool = u64_at(&d, 0xA8) as usize;
    let buf_info_off = u64_at(&d, 0xB0) as usize;
    let m_cnt = u16_at(&d, 0xDC);
    println!("models={m_cnt} fmdl_off={m_off:#x} fmdl_dict={m_dict:#x} mem_pool={mem_pool:#x} buf_info={buf_info_off:#x}");
    if buf_info_off != 0 {
        println!(
            "buf_info: flags={:#x} size={:#x} data_off={:#x}",
            u32_at(&d, buf_info_off),
            u32_at(&d, buf_info_off + 4),
            u64_at(&d, buf_info_off + 8),
        );
    }
    if rlt_off != 0 && rlt_off + 12 <= d.len() {
        println!(
            "RLT: magic={:?} pos={:#x} sections={}",
            String::from_utf8_lossy(&d[rlt_off..rlt_off + 4]),
            u32_at(&d, rlt_off + 4),
            u32_at(&d, rlt_off + 8),
        );
    }
    if m_cnt == 0 {
        return Ok(());
    }
    let m = m_off;
    let m_name = r_str(&d, u64_at(&d, m + 8) as usize);
    let skel = u64_at(&d, m + 0x18) as usize;
    let fvtx_arr = u64_at(&d, m + 0x20) as usize;
    let fshp_arr = u64_at(&d, m + 0x28) as usize;
    let fmat_arr = u64_at(&d, m + 0x38) as usize;
    let (nvtx, nshp, nmat) = (u16_at(&d, m + 0x68) as usize, u16_at(&d, m + 0x6A) as usize, u16_at(&d, m + 0x6C) as usize);
    println!("FMDL[0]: name={m_name:?} skel={skel:#x} nvtx={nvtx} nshp={nshp} nmat={nmat}");
    if skel != 0 {
        println!(
            "  FSKL: bones={} smooth={} rigid={}",
            u16_at(&d, skel + 0x38),
            u16_at(&d, skel + 0x3A),
            u16_at(&d, skel + 0x3C),
        );
    }
    for i in 0..nvtx.min(5) {
        let vb = fvtx_arr + i * 0x58;
        let attrs_off = u64_at(&d, vb + 8) as usize;
        let nattr = d[vb + 0x4C] as usize;
        let nbuf = d[vb + 0x4D];
        let nverts = u32_at(&d, vb + 0x50);
        let attrs: Vec<String> = (0..nattr)
            .map(|a| {
                let ao = attrs_off + a * 0x10;
                format!(
                    "{}({:#06x}@b{}+{})",
                    r_str(&d, u64_at(&d, ao) as usize),
                    u32_at(&d, ao + 8),
                    u16_at(&d, ao + 14),
                    u16_at(&d, ao + 12),
                )
            })
            .collect();
        println!("  FVTX[{i}]: verts={nverts} bufs={nbuf} attrs={attrs:?}");
    }
    for i in 0..nshp.min(5) {
        let sh = fshp_arr + i * 0x60;
        let sname = r_str(&d, u64_at(&d, sh + 8) as usize);
        let (mat_i, bone_i) = (u16_at(&d, sh + 0x52), u16_at(&d, sh + 0x54));
        let (skin, nmesh) = (d[sh + 0x5A], d[sh + 0x5B]);
        let mesh_off = u64_at(&d, sh + 0x18) as usize;
        println!(
            "  FSHP[{i}]: name={sname:?} mat={mat_i} bone={bone_i} skin={skin} lods={nmesh} lod0=(prim={} ifmt={} cnt={} base={})",
            u32_at(&d, mesh_off + 0x24),
            u32_at(&d, mesh_off + 0x28),
            u32_at(&d, mesh_off + 0x2C),
            u32_at(&d, mesh_off + 0x30),
        );
    }
    let mut shown = 0;
    for i in 0..nmat {
        let mat = fmat_arr + i * 0xB0;
        let mat_name = r_str(&d, u64_at(&d, mat + 8) as usize);
        let sh_info = u64_at(&d, mat + 0x10) as usize;
        let sh_assign = if sh_info != 0 { u64_at(&d, sh_info) as usize } else { 0 };
        let sh_arch = if sh_assign != 0 { r_str(&d, u64_at(&d, sh_assign) as usize) } else { String::new() };
        let sh_model = if sh_assign != 0 { r_str(&d, u64_at(&d, sh_assign + 8) as usize) } else { String::new() };
        let ntex = d[mat + 0xA3] as usize;
        let tex_off = u64_at(&d, mat + 0x20) as usize;
        let texs: Vec<String> = (0..ntex).map(|k| r_str(&d, u64_at(&d, tex_off + 8 * k) as usize)).collect();
        let samps = r_dict(&d, u64_at(&d, mat + 0x38) as usize);
        let ri_keys = if sh_assign != 0 { r_dict(&d, u64_at(&d, sh_assign + 0x18) as usize) } else { vec![] };
        let ri_infos = if sh_assign != 0 { u64_at(&d, sh_assign + 0x10) as usize } else { 0 };
        let (ri_vals, ri_cnts, ri_offs) = (u64_at(&d, mat + 0x40) as usize, u64_at(&d, mat + 0x48) as usize, u64_at(&d, mat + 0x50) as usize);
        let mut ri_map = BTreeMap::new();
        if ri_vals != 0 && ri_cnts != 0 && ri_offs != 0 {
            for (k, kname) in ri_keys.into_iter().enumerate() {
                let ty = d[ri_infos + 16 * k + 8];
                let cnt = u16_at(&d, ri_cnts + 4 * k);
                if ty == 2 && cnt > 0 {
                    let vo = u16_at(&d, ri_offs + 2 * k) as usize;
                    ri_map.insert(kname, r_str(&d, u64_at(&d, ri_vals + vo) as usize));
                }
            }
        }
        let is_cutout = ri_map.get("gsys_alpha_test_enable").is_some_and(|v| v == "true")
            || ri_map.get("gsys_render_state_mode").is_some_and(|v| v == "mask");
        if shown < 5 || (is_cutout && shown < 8) {
            shown += 1;
            let pairs: Vec<_> = samps.into_iter().zip(texs).collect();
            println!("  FMAT[{i}]: name={mat_name:?} arch={sh_arch:?} sh={sh_model:?} cutout={is_cutout} pairs={pairs:?} ri={ri_map:?}");
        }
    }
    Ok(())
}

pub fn inspect_bntx(path: &Path) -> Result<()> {
    let d = read_file(path)?;
    println!("=== BNTX: {} ({} bytes) ===", path.display(), d.len());
    let ver = u32_at(&d, 8);
    let bom = u16_at(&d, 0x0C);
    let align_shift = d[0x0E];
    let rlt_off = u32_at(&d, 0x18);
    let file_size = u32_at(&d, 0x1C);
    let target = String::from_utf8_lossy(&d[0x20..0x24]);
    let count = u32_at(&d, 0x24);
    let (info_arr, brtd_off, dict_off) = (u64_at(&d, 0x28) as usize, u64_at(&d, 0x30), u64_at(&d, 0x38));
    println!(
        "magic={:?} ver={ver:#010x} bom={bom:#06x} align=1<<{align_shift} rlt={rlt_off:#x} file_size={file_size:#x} target={target:?} count={count}",
        String::from_utf8_lossy(&d[..8]),
    );
    println!("info_arr={info_arr:#x} brtd={brtd_off:#x} dict={dict_off:#x}");
    if count > 0 {
        let p = u64_at(&d, info_arr) as usize;
        let (flags, dim) = (d[p + 0x10], d[p + 0x11]);
        let (tile_mode, swizzle, mip_cnt) = (u16_at(&d, p + 0x12), u16_at(&d, p + 0x14), u16_at(&d, p + 0x16));
        let (fmt, w, h, depth, arr_cnt) = (
            u32_at(&d, p + 0x1C),
            u32_at(&d, p + 0x24),
            u32_at(&d, p + 0x28),
            u32_at(&d, p + 0x2C),
            u32_at(&d, p + 0x30),
        );
        let (blk_h, layout2) = (u32_at(&d, p + 0x34), u32_at(&d, p + 0x38));
        let (img_size, img_align) = (u32_at(&d, p + 0x50), u32_at(&d, p + 0x54));
        let ch = &d[p + 0x58..p + 0x5C];
        let img_dim = d[p + 0x5C];
        let name = r_str(&d, u64_at(&d, p + 0x60) as usize);
        let mips_off = u64_at(&d, p + 0x70) as usize;
        let mips: Vec<String> = (0..mip_cnt as usize).map(|m| format!("{:#x}", u64_at(&d, mips_off + 8 * m))).collect();
        println!(
            "BRTI[0]: name={name:?} flags={flags:#x} dim={dim} tile={tile_mode} swiz={swizzle} mips={mip_cnt} fmt={fmt:#06x} {w}x{h}x{depth} arr={arr_cnt} blk_h={blk_h:#x} layout2={layout2:#x} img_sz={img_size:#x} align={img_align:#x} ch={ch:?} img_dim={img_dim}",
        );
        println!("  mip_offsets={mips:?}");
    }
    Ok(())
}

fn scan_bntx_formats(romfs_dir: &Path, limit: usize) -> Result<()> {
    let tex_dir = romfs_dir.join("Tex");
    if !tex_dir.is_dir() {
        return Ok(());
    }
    let mut names: Vec<String> = fs::read_dir(&tex_dir)?
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.ends_with(".bntx.zs"))
        .collect();
    names.sort();
    names.truncate(limit);
    let mut fmts: BTreeMap<u32, usize> = BTreeMap::new();
    let mut tiles: BTreeMap<u16, usize> = BTreeMap::new();
    for fn_name in &names {
        let d = read_file(&tex_dir.join(fn_name))?;
        let info_arr = u64_at(&d, 0x28) as usize;
        let p = u64_at(&d, info_arr) as usize;
        *tiles.entry(u16_at(&d, p + 0x12)).or_default() += 1;
        *fmts.entry(u32_at(&d, p + 0x1C)).or_default() += 1;
    }
    println!("=== Sampled {} BNTX in {} ===", names.len(), tex_dir.display());
    let fmt_str: BTreeMap<String, usize> = fmts.into_iter().map(|(k, v)| (format!("{k:#x}"), v)).collect();
    println!("formats: {fmt_str:?}");
    println!("tile_modes: {tiles:?}");
    Ok(())
}

fn brres_group(d: &[u8], off: usize) -> Vec<(String, usize)> {
    let count = be_u32(d, off + 4) as usize;
    (1..=count)
        .map(|i| {
            let e = off + 8 + i * 16;
            let name_ptr = be_u32(d, e + 8) as usize;
            let data_ptr = be_u32(d, e + 12) as usize;
            let n = off + name_ptr;
            let len = be_u32(d, n - 4) as usize;
            (String::from_utf8_lossy(&d[n..n + len]).into_owned(), off + data_ptr)
        })
        .collect()
}

pub fn inspect_brres(path: &Path) -> Result<()> {
    let d = fs::read(path)?;
    println!("=== BRRES: {} ({} bytes) ===", path.display(), d.len());
    let root = be_u16(&d, 0x0C) as usize;
    let folders: BTreeMap<String, usize> = brres_group(&d, root + 8).into_iter().collect();
    let sec_names = [
        "defs", "bones", "verts", "norms", "colors", "uvs",
        "fur_v", "fur_l", "mats", "shaders", "objs", "tex_links", "plt_links", "userdata",
    ];
    if let Some(&off) = folders.get("3DModels(NW4R)") {
        for (mname, moff) in brres_group(&d, off) {
            let magic = String::from_utf8_lossy(&d[moff..moff + 4]);
            let ver = be_u32(&d, moff + 8);
            println!("  MDL0 {mname:?}: magic={magic:?} ver={ver}");
            for (i, sn) in sec_names.iter().enumerate() {
                let so = be_i32(&d, moff + 0x10 + i * 4);
                if so > 0 {
                    let cnt = be_u32(&d, (moff as isize + so as isize) as usize + 4);
                    println!("    {sn}: {cnt} entries");
                }
            }
        }
    }
    if let Ok(br) = crate::brres::load(&d) {
        for m in &br.models {
            let mut lo = [f64::INFINITY; 3];
            let mut hi = [f64::NEG_INFINITY; 3];
            let mut nv = 0;
            let mut nt = 0;
            for o in &m.objects {
                nv += o.positions.len();
                nt += o.indices.len() / 3;
                for p in &o.positions {
                    for a in 0..3 {
                        lo[a] = lo[a].min(p[a]);
                        hi[a] = hi[a].max(p[a]);
                    }
                }
            }
            println!("  parsed MDL0 {:?}: objs={} verts={} tris={} min={lo:?} max={hi:?}", m.name, m.objects.len(), nv, nt);
            for (k, dr) in m.draws.iter().enumerate() {
                let mat = &m.materials[dr.mat_id as usize];
                let obj = &m.objects[dr.obj_id as usize];
                println!(
                    "    draw[{k:2}] {} obj={:?} tris={} mat={:?} cutout={} texs={:?}",
                    if dr.xlu { "XLU" } else { "OPA" },
                    obj.name,
                    obj.indices.len() / 3,
                    mat.name,
                    mat.cutout,
                    mat.textures,
                );
            }
        }
    }
    if let Some(&off) = folders.get("Textures(NW4R)") {
        let texs = brres_group(&d, off);
        let mut fmts: BTreeMap<&str, usize> = BTreeMap::new();
        for (_, toff) in &texs {
            let fmt = be_u32(&d, toff + 0x20);
            let name = match fmt {
                0 => "I4",
                1 => "I8",
                2 => "IA4",
                3 => "IA8",
                4 => "RGB565",
                5 => "RGB5A3",
                6 => "RGBA8",
                8 => "CI4",
                9 => "CI8",
                10 => "CI14X2",
                14 => "CMPR",
                _ => "OTHER",
            };
            *fmts.entry(name).or_default() += 1;
        }
        println!("  TEX0 ({} textures): formats={fmts:?}", texs.len());
    }
    Ok(())
}

pub fn inspect_phive(path: &Path) -> Result<()> {
    let d = read_file(path)?;
    println!("=== PHIVE: {} ({} bytes) ===", path.display(), d.len());
    let ph = mkwtrack::phive::Phive::parse(&d)?;
    println!("sections: {}", ph.sections.len());
    for (i, sec) in ph.sections.iter().enumerate() {
        let is_tag0 = sec.len() >= 8 && &sec[4..8] == b"TAG0";
        println!("  sec[{i}]: {} bytes{}", sec.len(), if is_tag0 { " (TAG0)" } else { "" });
        if !is_tag0 && sec.len() <= 256 {
            let hex: Vec<String> = sec.iter().take(64).map(|b| format!("{b:02x}")).collect();
            println!("    hex: {}", hex.join(" "));
        }
        if is_tag0 {
            let tag = mkwtrack::hktag::Tagfile::parse(sec)?;
            println!("    tagfile: data={} bytes, types={}, items={}", tag.data.len(), tag.types.len(), tag.items.len());
            for (idx, it) in tag.items.iter().enumerate().skip(1) {
                if idx > 10 && idx + 5 < tag.items.len() {
                    if idx == 11 {
                        println!("    ... ({} items omitted)", tag.items.len() - 16);
                    }
                    continue;
                }
                let ty = &tag.types[it.ty];
                println!(
                    "    item[{idx}]: kind={:#x} off={:#x} count={} size={} ty={}",
                    it.kind,
                    it.offset,
                    it.count,
                    tag.size_of(it.ty),
                    ty.name,
                );
            }
            for (ti, ty) in tag.types.iter().enumerate().skip(1) {
                if ty.members.is_empty() {
                    continue;
                }
                let parent_name = if ty.parent != 0 { tag.types[ty.parent].name.as_str() } else { "-" };
                println!("    type[{ti}] {} (parent={}, size={:?}):", ty.name, parent_name, ty.size);
                for m in &ty.members {
                    println!("      +{:#04x} {}: {}", m.offset, m.name, tag.types[m.ty].name);
                }
            }
            if let Some(root) = tag.items.get(1) {
                if tag.types[root.ty].name == "hknpMeshShape" {
                    let o = root.offset;
                    let hex: Vec<String> = tag.data[o..o + tag.size_of(root.ty).min(256)]
                        .chunks(16)
                        .enumerate()
                        .map(|(r, c)| {
                            let b: Vec<String> = c.iter().map(|x| format!("{x:02x}")).collect();
                            format!("      +{:#04x}: {}", r * 16, b.join(" "))
                        })
                        .collect();
                    println!("    hknpMeshShape raw:\n{}", hex.join("\n"));
                    if let Ok((gs_off, gs_ty)) = tag.field(root.ty, &["geometrySections"]) {
                        let (start, count) = tag.rel_view(o + gs_off)?;
                        println!("    geometrySections: start={start:#x} count={count} field_ty={}", tag.types[gs_ty].name);
                        for gsi in 0..count.min(3) {
                            let gs_item_ty = tag.types[gs_ty].args.first().map_or(0, |a| a.1);
                            let gs_sz = tag.size_of(gs_item_ty);
                            let gs = start + gsi * gs_sz;
                            println!("    GeometrySection[{gsi}] (size={gs_sz}):");
                            if let Ok((bvh_off, _)) = tag.member(gs_item_ty, "sectionBvh") {
                                let (bs, bn) = tag.rel_view(gs + bvh_off)?;
                                println!("      sectionBvh: start={bs:#x} count={bn}");
                                for k in 0..bn.min(4) {
                                    let no = bs + k * 28;
                                    let hex: Vec<String> = tag.data[no..no + 28].iter().map(|b| format!("{b:02x}")).collect();
                                    println!("        node[{k}]: {}", hex.join(" "));
                                }
                            }
                            if let Ok((pr_off, _)) = tag.member(gs_item_ty, "primitives") {
                                let (ps, pn) = tag.rel_view(gs + pr_off)?;
                                print!("      primitives: start={ps:#x} count={pn}: ");
                                for k in 0..pn.min(8) {
                                    print!("{:?} ", &tag.data[ps + k * 4..ps + k * 4 + 4]);
                                }
                                println!();
                            }
                            if let Ok((vb_off, _)) = tag.member(gs_item_ty, "vertexBuffer") {
                                let (vs, vn) = tag.rel_view(gs + vb_off)?;
                                let so_off = tag.member(gs_item_ty, "sectionOffset")?.0;
                                let so = [tag.i32(gs + so_off)?, tag.i32(gs + so_off + 4)?, tag.i32(gs + so_off + 8)?];
                                println!("      vertexBuffer: start={vs:#x} count={vn} (so={so:?})");
                                for k in 0..(vn / 6).min(6) {
                                    let vo = vs + k * 6;
                                    let q = [tag.u16(vo)?, tag.u16(vo + 2)?, tag.u16(vo + 4)?];
                                    let w = [0, 1, 2].map(|a| (so[a] as f64 + q[a] as f64) / 512.0);
                                    println!("        v[{k}]: q={q:?} -> [{:.3}, {:.3}, {:.3}]", w[0], w[1], w[2]);
                                }
                            }
                            if let Ok((ib_off, _)) = tag.member(gs_item_ty, "interiorPrimitiveBitField") {
                                let (is, in_) = tag.rel_view(gs + ib_off)?;
                                println!("      interiorPrimitiveBitField: start={is:#x} count={in_} bytes={:02x?}", &tag.data[is..is + in_.min(8)]);
                            }
                            if let Ok((bs_off, _)) = tag.member(gs_item_ty, "bitScale8Inv") {
                                println!("      bitScale8Inv={:?}", tag.f32s::<3>(gs + bs_off)?);
                            }
                            if let Ok((bo_off, _)) = tag.member(gs_item_ty, "bitOffset") {
                                println!(
                                    "      bitOffset=[{}, {}, {}]",
                                    tag.u16(gs + bo_off)? as i16,
                                    tag.u16(gs + bo_off + 2)? as i16,
                                    tag.u16(gs + bo_off + 4)? as i16,
                                );
                            }
                        }
                        if count > 0 {
                            if let Ok((st_off, _)) = tag.member(root.ty, "shapeTagTable") {
                                let (ss, sn) = tag.rel_view(o + st_off)?;
                                println!("    shapeTagTable: start={ss:#x} count={sn}");
                                for k in 0..sn {
                                    if k >= 5 && k + 5 < sn {
                                        continue;
                                    }
                                    let e = ss + k * 8;
                                    let key = tag.u32(e)?;
                                    println!("      [{k}] key={key:#x} (>>9={} prim={}) tag={}", key >> 9, (key & 0x1FF) >> 1, tag.u16(e + 4)?);
                                }
                            }
                            let gs_item_ty = tag.types[gs_ty].args.first().map_or(0, |a| a.1);
                            let gs_sz = tag.size_of(gs_item_ty);
                            let mut seen_pn = std::collections::BTreeSet::new();
                            let pr_off = tag.member(gs_item_ty, "primitives")?.0;
                            let bvh_off = tag.member(gs_item_ty, "sectionBvh")?.0;
                            for gsi in 0..count {
                                let gs = start + gsi * gs_sz;
                                let (_, pn) = tag.rel_view(gs + pr_off)?;
                                if seen_pn.insert(pn) {
                                    let (bs, bn) = tag.rel_view(gs + bvh_off)?;
                                    let mut nodes = vec![];
                                    for k in 0..bn.min(4) {
                                        let no = bs + k * 28;
                                        nodes.push(format!("{:02x?}", &tag.data[no + 24..no + 28]));
                                    }
                                    println!("    prim_count={pn} example sec[{gsi}]: bvh_cnt={bn} data={nodes:?}");
                                }
                            }
                            if let Ok((tl_off, _)) = tag.field(root.ty, &["topLevelTree", "nodes"]) {
                                let (ts, tn) = tag.rel_array(o + tl_off)?;
                                println!("    topLevelTree: start={ts:#x} count={tn}");
                                for k in 0..tn.min(3) {
                                    let no = ts + k * 128;
                                    let lx = tag.f32s::<4>(no)?;
                                    let hx = tag.f32s::<4>(no + 16)?;
                                    let ly = tag.f32s::<4>(no + 32)?;
                                    let hy = tag.f32s::<4>(no + 48)?;
                                    let lz = tag.f32s::<4>(no + 64)?;
                                    let hz = tag.f32s::<4>(no + 80)?;
                                    let data = [tag.u32(no + 96)?, tag.u32(no + 100)?, tag.u32(no + 104)?, tag.u32(no + 108)?];
                                    let flags = tag.u8(no + 0x74)?;
                                    let depth = tag.u8(no + 0x75)?;
                                    let parent = tag.u32(no + 0x78)?;
                                    let leaves = tag.u32(no + 0x7c)?;
                                    println!("      tl[{k}]: flags={flags:#x} depth={depth} parent={parent} leaves={leaves} data={data:?}");
                                    println!("        x=[{lx:?}..{hx:?}] y=[{ly:?}..{hy:?}] z=[{lz:?}..{hz:?}]");
                                }
                            }
                        }
                    }
                    if let Ok((pm_off, _)) = tag.member(root.ty, "primitiveMapping") {
                        println!("    primitiveMapping ptr={:?}", tag.rel_ptr(o + pm_off)?);
                    }
                }
            }
        }
    }
    Ok(())
}

pub fn inspect_byml(path: &Path) -> Result<()> {
    let d = read_file(path)?;
    let (root, ver) = mkwtrack::byml::from_bytes(&d)?;
    println!("=== BYML: {} (v{ver}, {} bytes) ===", path.display(), d.len());
    if let mkwtrack::byml::Byml::Map(m) = &root {
        let keys: Vec<_> = m.keys().collect();
        println!("top keys: {keys:?}");
        if let Some(mkwtrack::byml::Byml::Array(actors)) = m.get("Actors") {
            let mut by_name: BTreeMap<String, usize> = BTreeMap::new();
            for a in actors {
                *by_name.entry(a.str_or("Name", "?").to_string()).or_default() += 1;
            }
            println!("Actors: {} total, {} unique names", actors.len(), by_name.len());
            for (k, v) in &by_name {
                if k.contains("Start") || k.contains("Area") || k.contains("System") || k.contains("CTrk") || k.contains("ItemBox") || k.contains("Rescue") || k.contains("Valley") || by_name.len() <= 30 {
                    println!("  {v:4} x {k}");
                }
            }
            for k in ["StartPosition", "Area_CourseAreaCube", "System_CoursePoint", "SystemObj_RescueArea_00", "SystemObj_ValleyArea_00", "CmnObj_CTrkPart000_A_00"] {
                if let Some(a) = actors.iter().find(|a| a.str_or("Name", "") == k) {
                    println!("  sample {k}: {}", serde_json::to_string(&mkwtrack::typedjson::to_json(a))?);
                }
            }
            let starts: Vec<_> = actors.iter().filter(|a| a.str_or("Name", "") == "StartPosition").collect();
            if !starts.is_empty() {
                println!("  StartPositions ({}):", starts.len());
                for (i, s) in starts.iter().enumerate().take(6) {
                    println!("    [{i}] T={:?} R={:?} Dyn={:?}", s.get("Translate"), s.get("Rotate"), s.get("Dynamic"));
                }
            }
        }
        if let Some(mkwtrack::byml::Byml::Array(rails)) = m.get("Rails") {
            println!("Rails: {}", rails.len());
            for r in rails.iter().take(6) {
                let pts = r.array("Points");
                let first = pts.first().and_then(|p| p.get("Translation"));
                let last_links = pts.last().map(|p| p.array("Links").len()).unwrap_or(0);
                println!(
                    "  rail {:?} closed={:?} pts={} last_links={} first={first:?}",
                    r.str_or("Name", ""),
                    r.get("IsClosed"),
                    pts.len(),
                    last_links,
                );
            }
            if let Some(r) = rails.iter().find(|r| r.str_or("Name", "") == "LapPathGraph") {
                if let Some(p0) = r.array("Points").first() {
                    println!("  LapPathGraph pt[0]: {}", serde_json::to_string(&mkwtrack::typedjson::to_json(p0))?);
                }
            }
        }
        if let Some(c) = m.get("Collects") {
            println!("Collects: {c:?}");
        }
    }
    Ok(())
}

pub fn inspect_sarc(path: &Path, filter: &str) -> Result<()> {
    let d = read_file(path)?;
    let files = mkwtrack::sarc::read(&d)?;
    println!("=== SARC: {} ({} files, filter={filter:?}) ===", path.display(), files.len());
    for (name, data) in &files {
        if name.contains(filter) {
            let (root, _) = mkwtrack::byml::from_bytes(data)?;
            println!("  {name}: {}", serde_json::to_string(&mkwtrack::typedjson::to_json(&root))?);
        }
    }
    Ok(())
}

pub fn inspect_mall_details(wii_dir: &Path, romfs: &Path) -> Result<()> {
    let kmp = crate::kmp::parse(&fs::read(wii_dir.join("course.kmp"))?)?;
    let origin = kmp.start().unwrap_or([0.0; 3]);
    let s = crate::convert::SCALE;
    let to_local = |p: [f64; 3]| [(p[0] - origin[0]) * s[0], (p[1] - origin[1]) * s[1], (p[2] - origin[2]) * s[2]];

    println!("=== KMP GOBJs (escalators, cars, fountains, specials) ===");
    for (i, r) in kmp.rows("GOBJ").iter().enumerate() {
        let id = r["id"][0] as u16;
        if matches!(id, 0x0003 | 0x000a | 0x000b | 0x006f | 0x00cc | 0x00e7 | 0x00e8 | 0x0145 | 0x0146 | 0x0160 | 0x0165 | 0x0181 | 0x0185 | 0x025e | 0x0260) {
            let p = to_local(crate::kmp::vec3(r, "pos"));
            let rot = crate::kmp::vec3(r, "rot");
            let sc = crate::kmp::vec3(r, "scale");
            let route = r["route"][0] as i32;
            let sets: Vec<u16> = r["settings"].iter().map(|&v| v as u16).collect();
            println!(
                "  GOBJ[{i:3}] id={id:#06x} local=[{:.1},{:.1},{:.1}] rot=[{:.0},{:.0},{:.0}] sc=[{:.2},{:.2},{:.2}] route={route} sets={sets:?}",
                p[0], p[1], p[2], rot[0], rot[1], rot[2], sc[0], sc[1], sc[2]
            );
        }
    }

    println!("=== KMP POTI routes 0..3 ===");
    let potis = crate::kmp::parse_poti(&fs::read(wii_dir.join("course.kmp"))?)?;
    for (ri, pts) in potis.iter().take(4).enumerate() {
        let lp: Vec<[f64; 3]> = pts.iter().map(|&p| to_local(p)).collect();
        println!("  POTI[{ri}] ({} pts): {lp:.1?}", lp.len());
    }

    println!("=== water_m Z clusters ===");
    let br = crate::brres::load(&fs::read(wii_dir.join("course_model.brres"))?)?;
    for m in &br.models {
        for (di, dr) in m.draws.iter().enumerate() {
            let mat = &m.materials[dr.mat_id as usize];
            let obj = &m.objects[dr.obj_id as usize];
            let mut lo = [f64::INFINITY; 3];
            let mut hi = [f64::NEG_INFINITY; 3];
            for p in &obj.positions {
                let q = to_local(*p);
                for a in 0..3 {
                    lo[a] = lo[a].min(q[a]);
                    hi[a] = hi[a].max(q[a]);
                }
            }
            println!(
                "  draw[{di:2}] {} mat={:?} cutout={} texs={:?} tris={} y=[{:.1},{:.1}] z=[{:.1},{:.1}] has_uv1={}",
                if dr.xlu { "XLU" } else { "OPA" },
                mat.name,
                mat.cutout,
                mat.textures,
                obj.indices.len() / 3,
                lo[1], hi[1], lo[2], hi[2],
                obj.has_uv1,
            );
            if obj.has_uv1 {
                let rng = |arr: &[[f64; 2]]| {
                    let (mut x0, mut x1, mut y0, mut y1) = (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
                    for p in arr {
                        x0 = x0.min(p[0]); x1 = x1.max(p[0]);
                        y0 = y0.min(p[1]); y1 = y1.max(p[1]);
                    }
                    (x0, x1, y0, y1)
                };
                let (u0a, u0b, v0a, v0b) = rng(&obj.uvs);
                let (u1a, u1b, v1a, v1b) = rng(&obj.uv1);
                println!("    uv0=[{u0a:.2}..{u0b:.2}, {v0a:.2}..{v0b:.2}]  uv1=[{u1a:.2}..{u1b:.2}, {v1a:.2}..{v1b:.2}]");
            }
            if mat.name == "water_m" {
                let (mut a_n, mut a_y0, mut a_y1) = (0usize, f64::INFINITY, f64::NEG_INFINITY);
                let (mut b_n, mut b_y0, mut b_y1) = (0usize, f64::INFINITY, f64::NEG_INFINITY);
                for p in &obj.positions {
                    let q = to_local(*p);
                    if q[2] < -570.0 {
                        a_n += 1; a_y0 = a_y0.min(q[1]); a_y1 = a_y1.max(q[1]);
                    } else {
                        b_n += 1; b_y0 = b_y0.min(q[1]); b_y1 = b_y1.max(q[1]);
                    }
                }
                println!("    water_m z<-570 (fountain1): verts={a_n} y=[{a_y0:.1},{a_y1:.1}]; z>=-570 (fountain2): verts={b_n} y=[{b_y0:.1},{b_y1:.1}]");
            }
        }
    }

    println!("=== escalator.kcl bbox & flags ===");
    let esc_tris = crate::kcl::parse(&fs::read(wii_dir.join("escalator.kcl"))?)?;
    let mut elo = [f64::INFINITY; 3];
    let mut ehi = [f64::NEG_INFINITY; 3];
    let mut eflags: BTreeMap<u16, usize> = BTreeMap::new();
    for t in &esc_tris {
        *eflags.entry(t.flag & 0x1F).or_default() += 1;
        for v in &t.v {
            for a in 0..3 {
                elo[a] = elo[a].min(v[a] * s[a]);
                ehi[a] = ehi[a].max(v[a] * s[a]);
            }
        }
    }
    println!("  escalator.kcl: {} tris, scaled min={elo:.1?}, max={ehi:.1?}, flags={eflags:?}", esc_tris.len());

    println!("=== Moving Mobcar + linked Rails in Race_WestCity_A_00 / Race_Central_A_00 / Race_ToadFactory_A_00 ===");
    for fname in ["Race_WestCity_A_00[Game03].bcett.byml.zs", "Race_Central_A_00[Game03].bcett.byml.zs", "Race_ToadFactory_A_00[Game03].bcett.byml.zs"] {
        let p = romfs.join("Banc").join(fname);
        if !p.exists() { continue; }
        let (doc, _) = mkwtrack::byml::from_bytes(&read_file(&p)?)?;
        let mut shown = 0;
        for a in doc.array("Actors") {
            let n = a.str_or("Name", "");
            if n.contains("Mobcar") && a.get("Links").is_some() {
                println!("  {fname} {n}: {}", serde_json::to_string(&mkwtrack::typedjson::to_json(a))?);
                if let Some(mkwtrack::byml::Byml::Array(links)) = a.get("Links") {
                    for l in links {
                        if let Some(dst) = l.u64_of("Dst") {
                            for r in doc.array("Rails") {
                                if r.u64_of("Hash") == Some(dst) || r.array("Points").iter().any(|pt| pt.u64_of("Hash") == Some(dst)) {
                                    println!("    linked Rail name={:?} hash={:?} closed={:?} gyaml={:?} pts={}", r.str_or("Name", ""), r.u64_of("Hash"), r.get("IsClosed"), r.get("Gyaml"), r.array("Points").len());
                                    if let Some(pt0) = r.array("Points").first() {
                                        println!("    pt[0]: {}", serde_json::to_string(&mkwtrack::typedjson::to_json(pt0))?);
                                    }
                                }
                            }
                        }
                    }
                }
                shown += 1;
                if shown >= 2 { break; }
            }
        }
        println!("  {fname} Rail names:");
        let mut rnames: BTreeMap<String, usize> = BTreeMap::new();
        for r in doc.array("Rails") {
            *rnames.entry(format!("{} (gyml={})", r.str_or("Name", ""), r.str_or("Gyaml", ""))).or_default() += 1;
        }
        for (k, v) in rnames {
            if k.contains("Mob") || k.contains("Car") || k.contains("Move") || k.contains("Traffic") || k.contains("Rail") {
                println!("    {v:3} x {k}");
            }
        }
    }

    println!("=== RSDB Actor search (Fountain/Conveyor/Belt/Escalator/WaterJet/DashBoard) ===");
    let (rsdb, _) = mkwtrack::byml::from_bytes(&read_file(&romfs.join("RSDB/Actor.Product.180.rstbl.byml.zs"))?)?;
    for row in rsdb.as_array().map(Vec::as_slice).unwrap_or(&[]) {
        let id = row.str_or("__RowId", "");
        if ["Fountain", "Conveyor", "Belt", "Escalator", "DashBoard", "Geyser", "Jet", "Splash"].iter().any(|k| id.contains(k)) {
            println!("  RSDB: {id}");
        }
    }

    println!("=== course.kcl wall/road X near GOBJ[62] (z=-260..-295, y=4..16) ===");
    let ckcl = crate::kcl::parse(&fs::read(wii_dir.join("course.kcl"))?)?;
    let mut xs_left = vec![];
    let mut xs_right = vec![];
    for t in &ckcl {
        let mut c = [0.0; 3];
        for v in &t.v {
            let l = to_local(*v);
            for a in 0..3 { c[a] += l[a] / 3.0; }
        }
        if (-295.0..-260.0).contains(&c[2]) && (4.0..18.0).contains(&c[1]) && c[0].abs() < 40.0 {
            if c[0] < 0.0 { xs_left.push((c[0], t.flag & 0x1F)); } else { xs_right.push((c[0], t.flag & 0x1F)); }
        }
    }
    xs_left.sort_by(|a, b| a.0.total_cmp(&b.0));
    xs_right.sort_by(|a, b| a.0.total_cmp(&b.0));
    println!("  left tris ({}): min={:.1?} max={:.1?}", xs_left.len(), xs_left.first(), xs_left.last());
    println!("  right tris ({}): min={:.1?} max={:.1?}", xs_right.len(), xs_right.first(), xs_right.last());
    Ok(())
}

pub fn inspect_extra(romfs: &Path) -> Result<()> {
    // 1. Verify BWAV CRC32 exact range on vanilla BGM_Stage_MooMooFarm.bwav.
    let bp = romfs.join("Sound/Resource/Stream/BGM_Stage_MooMooFarm.bwav");
    if bp.exists() {
        let d = fs::read(&bp)?;
        let want = u32_at(&d, 8);
        let mut zeroed = d.clone();
        zeroed[8..12].fill(0);
        let samples = u32_at(&d, 0x18) as usize;
        let ch_bytes = (samples / 14) * 8 + if samples % 14 > 0 { 1 + (samples % 14).div_ceil(2) } else { 0 };
        let ch0_off = u32_at(&d, 0x40) as usize;
        let ch1_off = u32_at(&d, 0x8C) as usize;
        let mut concat = Vec::with_capacity(ch_bytes * 2);
        concat.extend_from_slice(&d[ch0_off..ch0_off + ch_bytes]);
        concat.extend_from_slice(&d[ch1_off..(ch1_off + ch_bytes).min(d.len())]);
        println!(
            "BWAV CRC want={want:#010x} (ch_bytes={ch_bytes:#x} ch1_end={:#x} len={:#x}):\n  ch0+ch1_nopad={:#010x}\n  ch0_only={:#010x}\n  hdr_0x10..0xC0={:#010x}\n  hdr_0x10..0xA8={:#010x}\n  all_zeroed={:#010x}",
            ch1_off + ch_bytes,
            d.len(),
            crate::bwav::crc32(&concat),
            crate::bwav::crc32(&d[ch0_off..ch0_off + ch_bytes]),
            crate::bwav::crc32(&d[0x10..0xC0]),
            crate::bwav::crc32(&d[0x10..0xA8]),
            crate::bwav::crc32(&zeroed),
        );
    }
    // 2. Inspect rail-following actors in Race_MooMooFarm, Race_ToadFactory, Race_WestCity, Race_PeachBeach.
    for fname in [
        "Race_MooMooFarm_A_00[Game03].bcett.byml.zs",
        "Race_ToadFactory_A_00[Game03].bcett.byml.zs",
        "Race_WestCity_A_00[Game03].bcett.byml.zs",
        "Race_PeachBeach_A_00[Game03].bcett.byml.zs",
    ] {
        let p = romfs.join("Banc").join(fname);
        if !p.exists() { continue; }
        let (doc, _) = mkwtrack::byml::from_bytes(&read_file(&p)?)?;
        let mut printed = 0;
        for a in doc.array("Actors") {
            let n = a.str_or("Name", "");
            let interesting = n.contains("Mobcar") || n.contains("Forklift") || n.contains("Cow") || n.contains("Fountain") || n.contains("Geyser");
            if interesting && (a.get("Links").is_some() || a.get("Dynamic").is_some() || n.contains("Fountain") || n.contains("Geyser") || n.contains("Forklift")) {
                println!("{fname} ACTOR {n}: {}", serde_json::to_string(&mkwtrack::typedjson::to_json(a))?);
                if let Some(mkwtrack::byml::Byml::Array(links)) = a.get("Links") {
                    for l in links {
                        if let Some(dst) = l.u64_of("Dst") {
                            for r in doc.array("Rails") {
                                if r.u64_of("Hash") == Some(dst) || r.array("Points").iter().any(|pt| pt.u64_of("Hash") == Some(dst)) {
                                    println!("  -> RAIL name={:?} gyaml={:?} closed={:?} dyn={:?} pts={}", r.str_or("Name", ""), r.get("Gyaml"), r.get("IsClosed"), r.get("Dynamic"), r.array("Points").len());
                                    if let Some(pt) = r.array("Points").first() {
                                        println!("     pt0: {}", serde_json::to_string(&mkwtrack::typedjson::to_json(pt))?);
                                    }
                                }
                            }
                        }
                    }
                }
                printed += 1;
                if printed >= 6 { break; }
            }
        }
    }
    Ok(())
}

pub fn inspect_pixels(path: &Path) -> Result<()> {
    let raw = read_file(path)?;
    let list = mkwtrack::bntx::parse(&raw)?;
    let tex = mkwtrack::bntx::decode(&raw, &list[0], 2048)?;
    let (mut sr, mut sg, mut sb, mut sa) = (0u64, 0u64, 0u64, 0u64);
    let mut mn = [255u8; 4];
    let mut mx = [0u8; 4];
    let mut non_zero_a = 0usize;
    let n = (tex.rgba.len() / 4).max(1);
    for px in tex.rgba.chunks_exact(4) {
        sr += px[0] as u64;
        sg += px[1] as u64;
        sb += px[2] as u64;
        sa += px[3] as u64;
        if px[3] > 0 { non_zero_a += 1; }
        for i in 0..4 {
            mn[i] = mn[i].min(px[i]);
            mx[i] = mx[i].max(px[i]);
        }
    }
    println!(
        "{}: {}x{} mean=[{},{},{},{}] min={mn:?} max={mx:?} non_zero_a={non_zero_a}/{n}",
        path.file_name().unwrap().to_string_lossy(),
        tex.width,
        tex.height,
        sr / n as u64,
        sg / n as u64,
        sb / n as u64,
        sa / n as u64,
    );
    Ok(())
}

/// `inspect wii-mats BRRES`: each material's draw list, alpha test and textures (with alpha).
fn inspect_wii_materials(path: &Path) -> Result<()> {
    let raw = fs::read(path)?;
    let br = crate::brres::load(&raw)?;
    let alpha: std::collections::BTreeMap<String, bool> = crate::brres::load_textures(&raw)?.into_iter().map(|(n, t)| (n, t.has_alpha)).collect();
    for m in &br.models {
        let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
        for o in &m.objects {
            for p in &o.positions {
                for k in 0..3 {
                    lo[k] = lo[k].min(p[k]);
                    hi[k] = hi[k].max(p[k]);
                }
            }
        }
        println!("model {} objects={} min {lo:.0?} max {hi:.0?}", m.name, m.objects.len());
        let mut seen = std::collections::BTreeSet::new();
        for d in &m.draws {
            let mat = &m.materials[d.mat_id as usize];
            if !seen.insert((d.mat_id, d.xlu)) {
                continue;
            }
            let tris: usize = m.draws.iter().filter(|x| x.mat_id == d.mat_id).map(|x| m.objects[x.obj_id as usize].indices.len() / 3).sum();
            let tex: Vec<String> = mat.textures.iter().map(|t| format!("{t}{}", if alpha.get(t) == Some(&true) { "(a)" } else { "" })).collect();
            println!("{:<14} {} cutout={} tris={tris:<5} {:?} wrap {:?} srt {:?}", mat.name, if d.xlu { "XLU" } else { "opa" }, mat.cutout, tex, mat.wraps, mat.srts);
        }
    }
    Ok(())
}

/// `inspect donors ROMFS OPAQUE CUTOUT`: shipped models with a material for each comma-separated
/// sampler list, since every material of a converted model must come from one donor model.
fn inspect_donors(romfs: &Path, opaque: &str, cutout: &str) -> Result<()> {
    let want = |s: &str| s.split(',').map(str::to_string).collect::<Vec<_>>();
    let (opaque, cutout) = (want(opaque), want(cutout));
    let mut paths: Vec<PathBuf> = fs::read_dir(romfs.join("Model"))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("CmnObj_") && n.ends_with("_A.bfres.zs")))
        .collect();
    paths.sort();
    for p in paths {
        // A few shipped models (no materials, animation-only) don't parse as donors; skip them.
        let Ok(Some(line)) = std::panic::catch_unwind(|| {
            let donor = crate::bfres_writer::Donor::load(&p).ok()?;
            let pick = |want: &[String]| donor.materials.keys().find(|m| donor.samplers(m) == want).cloned();
            let (o, c) = (pick(&opaque)?, pick(&cutout)?);
            let name = p.file_name()?.to_string_lossy().into_owned();
            Some(format!("{} | {o} {:?} | {c} {:?} | attrs {:?}", name.split('.').next()?, donor.textures(&o), donor.textures(&c), donor.vertex_attrs()))
        }) else { continue };
        println!("{line}");
    }
    Ok(())
}

/// `inspect <romfs_base> <romfs_update> <wii_dir>` (or one file, or `<file.sarc.zs> <filter>`).
pub fn inspect(args: &[String]) -> Result<()> {
    if let [cmd, rest @ ..] = args {
        if cmd == "pixels" {
            for p in rest {
                inspect_pixels(Path::new(p))?;
            }
            return Ok(());
        }
    }
    if let [cmd, dir, rail] = args {
        if cmd == "rail-links" {
            // For every race file: the named rail's point count and each explicit link as
            // `from -> to` point indices, to learn how branches are written.
            let mut paths: Vec<PathBuf> = fs::read_dir(dir)?.filter_map(|e| e.ok().map(|e| e.path())).collect();
            paths.sort();
            for p in paths {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
                if !name.starts_with("Race_") || !name.ends_with(".bcett.byml.zs") {
                    continue;
                }
                let Ok(raw) = read_file(&p) else { continue };
                let Ok((root, _)) = mkwtrack::byml::from_bytes(&raw) else { continue };
                for r in root.array("Rails").iter().filter(|r| r.str_or("Name", "") == rail) {
                    let pts = r.array("Points");
                    let index: std::collections::BTreeMap<u64, usize> = pts.iter().enumerate().filter_map(|(i, p)| p.u64_of("Hash").map(|h| (h, i))).collect();
                    let links: Vec<String> = pts
                        .iter()
                        .enumerate()
                        .flat_map(|(i, p)| p.array("Links").iter().map(move |l| (i, l.u64_of("Dst"))).collect::<Vec<_>>())
                        .map(|(i, d)| format!("{i}->{}", d.and_then(|d| index.get(&d)).map_or("?".into(), |j| j.to_string())))
                        .collect();
                    if links.len() > 1 {
                        println!("{name}: {} points, links {}", pts.len(), links.join(" "));
                    }
                }
            }
            return Ok(());
        }
    }
    if let [cmd, file, rail] = args {
        if cmd == "rail" {
            // One rail of a race file as JSON: point count and its first two points.
            let (root, _) = mkwtrack::byml::from_bytes(&read_file(Path::new(file))?)?;
            for r in root.array("Rails") {
                if r.str_or("Name", "") == rail {
                    let pts = r.array("Points");
                    println!("{rail}: {} points", pts.len());
                    let mut bare = r.clone();
                    bare.insert("Points", mkwtrack::byml::Byml::Array(vec![]));
                    println!("rail: {}", serde_json::to_string(&mkwtrack::typedjson::to_json(&bare))?.chars().take(1500).collect::<String>());
                    for (i, p) in pts.iter().enumerate().filter(|(i, p)| *i < 2 || p.get("Links").is_some()).take(6) {
                        print!("[{i}] ");
                        println!("{}", serde_json::to_string(&mkwtrack::typedjson::to_json(p))?);
                    }
                }
            }
            return Ok(());
        }
    }
    if let [cmd, dir, filter @ ..] = args {
        if cmd == "phive-mats" {
            let filter = filter.first().map(String::as_str);
            // Every distinct (section 1, section 2) material row across shipped mesh shapes,
            // with how many files use it and a few of their names.
            let mut rows: std::collections::BTreeMap<(String, String), Vec<String>> = Default::default();
            let mut paths: Vec<PathBuf> = fs::read_dir(dir)?.filter_map(|e| e.ok().map(|e| e.path())).collect();
            paths.sort();
            for p in paths {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
                if !name.ends_with(".bphsh.zs") {
                    continue;
                }
                let Ok(raw) = read_file(&p) else { continue };
                let Ok(ph) = mkwtrack::phive::Phive::parse(&raw) else { continue };
                if ph.sections.len() < 3 {
                    continue;
                }
                let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
                for (a, b) in ph.sections[1].chunks(16).zip(ph.sections[2].chunks(16)) {
                    if let Some(f) = filter {
                        if name.contains(f) {
                            println!("{name}: {} {}", hex(a), hex(b));
                        }
                    }
                    rows.entry((hex(a), hex(b))).or_default().push(name.split('.').next().unwrap_or("").to_string());
                }
            }
            for ((a, b), names) in rows {
                let mut uniq = names.clone();
                uniq.dedup();
                println!("{a} {b} {:>5} {}", names.len(), uniq.iter().take(6).cloned().collect::<Vec<_>>().join(","));
            }
            return Ok(());
        }
    }
    if let [cmd, file] = args {
        if cmd == "wii-mats" {
            return inspect_wii_materials(Path::new(file));
        }
        if cmd == "gobj-raw" {
            let k = crate::kmp::parse(&fs::read(file)?)?;
            for r in k.rows("GOBJ") {
                println!("id {:#06x} pos {:.0?} rot {:.0?}", r["id"][0] as u16, crate::kmp::vec3(r, "pos"), crate::kmp::vec3(r, "rot"));
            }
            return Ok(());
        }
        if cmd == "kcl-flags" {
            let mut counts = std::collections::BTreeMap::new();
            for t in crate::kcl::parse(&fs::read(file)?)? {
                *counts.entry(t.flag).or_insert(0usize) += 1;
            }
            for (f, n) in counts {
                println!("{f:#06x} (type {:#04x}) {n:>6} -> {:?}", f & 0x1f, crate::kcl::classify(f));
            }
            return Ok(());
        }
        if cmd == "kcl-pillars" {
            // Pillar-shaped groups per KCL type (in Wii units, so the 8 m test is scaled up).
            let s = 1.0 / crate::convert::SCALE[0];
            let tris: Vec<crate::phive_writer::CollisionTri> = crate::kcl::parse(&fs::read(file)?)?
                .iter()
                .map(|t| crate::phive_writer::CollisionTri { v: t.v.map(|p| p.map(|x| x / s)), tag: t.flag & 0x1f })
                .collect();
            let types: std::collections::BTreeSet<u16> = tris.iter().map(|t| t.tag).collect();
            for ty in types {
                for g in crate::convert::near_pillars(&tris, |t| t.tag == ty) {
                    let c = [0, 1, 2].map(|k| g.0.iter().map(|&i| tris[i].v.iter().map(|v| v[k]).sum::<f64>()).sum::<f64>() / (3 * g.0.len()) as f64 * s);
                    println!("near type {ty:#04x} {:>3} tris at {c:.0?} size {:.1?} m", g.0.len(), g.1);
                }
                for g in crate::convert::pillar_groups(&tris, |t| t.tag == ty) {
                    let c = [0, 1, 2].map(|k| g.iter().map(|&i| tris[i].v.iter().map(|v| v[k]).sum::<f64>()).sum::<f64>() / (3 * g.len()) as f64 * s);
                    println!("type {ty:#04x} {:>3} tris at {c:.0?} -> {:?}", g.len(), crate::kcl::classify(ty));
                }
            }
            return Ok(());
        }
        if cmd == "kcl-tris" {
            for t in crate::kcl::parse(&fs::read(file)?)? {
                let n = {
                    let (a, b) = ([0, 1, 2].map(|k| t.v[1][k] - t.v[0][k]), [0, 1, 2].map(|k| t.v[2][k] - t.v[0][k]));
                    let c = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
                    let l = (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt().max(1e-9);
                    c.map(|v| v / l)
                };
                println!("flag {:#06x} n [{:.2} {:.2} {:.2}] {:.0?}", t.flag, n[0], n[1], n[2], t.v);
            }
            return Ok(());
        }
    }
    if let [cmd, file, z, x0, x1, axis @ ..] = args {
        if cmd == "kcl-scan" {
            let swap = axis.first().is_some_and(|a| a == "z");
            // Floor heights across x at one z, to find openings left for objects.
            let tris = crate::kcl::parse(&fs::read(file)?)?;
            let (fixed, t0, t1): (f64, f64, f64) = (z.parse()?, x0.parse()?, x1.parse()?);
            let mut t = t0;
            while t <= t1 {
                let (x, z) = if swap { (fixed, t) } else { (t, fixed) };
                let mut hits = vec![];
                for tri in &tris {
                    let [a, b, c] = tri.v;
                    let d = (b[2] - c[2]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[2] - c[2]);
                    if d.abs() < 1e-9 {
                        continue;
                    }
                    let l1 = ((b[2] - c[2]) * (x - c[0]) + (c[0] - b[0]) * (z - c[2])) / d;
                    let l2 = ((c[2] - a[2]) * (x - c[0]) + (a[0] - c[0]) * (z - c[2])) / d;
                    let l3 = 1.0 - l1 - l2;
                    if l1 >= 0.0 && l2 >= 0.0 && l3 >= 0.0 {
                        hits.push(format!("{:.0}/{:#x}", l1 * a[1] + l2 * b[1] + l3 * c[1], tri.flag & 0x1f));
                    }
                }
                println!("{t:>7.0}: {}", hits.join(" "));
                t += 150.0;
            }
            return Ok(());
        }
    }
    if let [cmd, brres, want, set, out] = args {
        if cmd == "wii-paint" {
            // Top-down render of one material's triangles, texture sampled through uv0 or uv1
            // and alpha-blended over grey, to check which UV set lays a decal out sensibly.
            let raw = fs::read(brres)?;
            let br = crate::brres::load(&raw)?;
            let texs = crate::brres::load_textures(&raw)?;
            let mut tris = vec![];
            for m in &br.models {
                for d in &m.draws {
                    let (mat, o) = (&m.materials[d.mat_id as usize], &m.objects[d.obj_id as usize]);
                    if mat.name != *want {
                        continue;
                    }
                    let tex = mat.textures.iter().find(|t| !t.contains("shadow")).and_then(|t| texs.get(t)).ok_or("no texture")?;
                    let uv = if set == "1" { &o.uv1 } else { &o.uvs };
                    for t in o.indices.chunks_exact(3) {
                        tris.push((t.iter().map(|&i| (o.positions[i as usize], uv[i as usize])).collect::<Vec<_>>(), tex));
                    }
                }
            }
            let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
            for (v, _) in &tris {
                for (p, _) in v {
                    for (k, a) in [0, 2].into_iter().enumerate() {
                        lo[k] = lo[k].min(p[a]);
                        hi[k] = hi[k].max(p[a]);
                    }
                }
            }
            let n = 1600usize;
            let cell = (hi[0] - lo[0]).max(hi[1] - lo[1]) / n as f64;
            let mut img = vec![90u8; n * n * 4];
            for (v, tex) in &tris {
                let [a, b, c] = [&v[0], &v[1], &v[2]];
                let d = (b.0[2] - c.0[2]) * (a.0[0] - c.0[0]) + (c.0[0] - b.0[0]) * (a.0[2] - c.0[2]);
                if d.abs() < 1e-9 {
                    continue;
                }
                let bx = |k: usize| [a.0[k], b.0[k], c.0[k]];
                let (xs, zs) = (bx(0), bx(2));
                let px = |x: f64| ((x - lo[0]) / cell) as usize;
                let pz = |z: f64| ((z - lo[1]) / cell) as usize;
                for iz in pz(zs.iter().cloned().fold(f64::MAX, f64::min))..=pz(zs.iter().cloned().fold(f64::MIN, f64::max)).min(n - 1) {
                    for ix in px(xs.iter().cloned().fold(f64::MAX, f64::min))..=px(xs.iter().cloned().fold(f64::MIN, f64::max)).min(n - 1) {
                        let (x, z) = (lo[0] + (ix as f64 + 0.5) * cell, lo[1] + (iz as f64 + 0.5) * cell);
                        let w0 = ((b.0[2] - c.0[2]) * (x - c.0[0]) + (c.0[0] - b.0[0]) * (z - c.0[2])) / d;
                        let w1 = ((c.0[2] - a.0[2]) * (x - c.0[0]) + (a.0[0] - c.0[0]) * (z - c.0[2])) / d;
                        let w2 = 1.0 - w0 - w1;
                        if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                            continue;
                        }
                        let u = w0 * a.1[0] + w1 * b.1[0] + w2 * c.1[0];
                        let vv = w0 * a.1[1] + w1 * b.1[1] + w2 * c.1[1];
                        let tx = ((u.rem_euclid(1.0)) * tex.width as f64) as usize % tex.width as usize;
                        let ty = ((vv.rem_euclid(1.0)) * tex.height as f64) as usize % tex.height as usize;
                        let s = &tex.rgba[(ty * tex.width as usize + tx) * 4..][..4];
                        let o = (iz * n + ix) * 4;
                        let al = s[3] as u32;
                        for k in 0..3 {
                            img[o + k] = ((s[k] as u32 * al + img[o + k] as u32 * (255 - al)) / 255) as u8;
                        }
                        img[o + 3] = 255;
                    }
                }
            }
            for i in 0..n * n {
                img[i * 4 + 3] = 255;
            }
            let mut enc = png::Encoder::new(fs::File::create(out)?, n as u32, n as u32);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header()?.write_image_data(&img)?;
            println!("{} tris, x {:.0}..{:.0} z {:.0}..{:.0}", tris.len(), lo[0], hi[0], lo[1], hi[1]);
            return Ok(());
        }
    }
    if let [cmd, brres, x, z] = args {
        if cmd == "wii-at" {
            // Every model triangle above or below one point: material, object and height.
            let (x, z): (f64, f64) = (x.parse()?, z.parse()?);
            let br = crate::brres::load(&fs::read(brres)?)?;
            for m in &br.models {
                for d in &m.draws {
                    let (mat, o) = (&m.materials[d.mat_id as usize], &m.objects[d.obj_id as usize]);
                    for t in o.indices.chunks_exact(3) {
                        let v = [0, 1, 2].map(|k| o.positions[t[k] as usize]);
                        if let Some(y) = crate::kcl::floor_at_any(&[crate::kcl::Triangle { v, flag: 0 }], x, z) {
                            println!("{:<14} {:<12} y {y:.0}", mat.name, o.name);
                        }
                    }
                }
            }
            return Ok(());
        }
    }
    if let [cmd, brres, kcl, out] = args {
        if cmd == "roof-map" {
            // Top-down map, 250 units a pixel: floor with model geometry overhead is grey, open
            // floor is red, and floor under glass is blue. Holes in a roof show as red inside grey.
            let br = crate::brres::load(&fs::read(brres)?)?;
            let tris = crate::kcl::parse(&fs::read(kcl)?)?;
            let (x0, z0, cell, w, h) = (-80000.0f64, -80000.0f64, 250.0f64, 640usize, 640usize);
            let mut floor = vec![f64::NAN; w * h];
            for t in &tris {
                if !matches!(crate::kcl::classify(t.flag), Some(crate::kcl::Surface::Road | crate::kcl::Surface::OffRoad | crate::kcl::Surface::Boost)) {
                    continue;
                }
                let lo = [0, 2].map(|k| t.v.iter().map(|v| v[k]).fold(f64::MAX, f64::min));
                let hi = [0, 2].map(|k| t.v.iter().map(|v| v[k]).fold(f64::MIN, f64::max));
                let (cx0, cx1) = (((lo[0] - x0) / cell).floor().max(0.0) as usize, (((hi[0] - x0) / cell).ceil() as usize).min(w - 1));
                let (cz0, cz1) = (((lo[1] - z0) / cell).floor().max(0.0) as usize, (((hi[1] - z0) / cell).ceil() as usize).min(h - 1));
                for cz in cz0..=cz1 {
                    for cx in cx0..=cx1 {
                        let (x, z) = (x0 + (cx as f64 + 0.5) * cell, z0 + (cz as f64 + 0.5) * cell);
                        if let Some(y) = crate::kcl::floor_at(std::slice::from_ref(t), x, z, 0.0, 1e9) {
                            let f = &mut floor[cz * w + cx];
                            if f.is_nan() || y < *f {
                                *f = y;
                            }
                        }
                    }
                }
            }
            // 0 = nothing overhead, 1 = opaque cover, 2 = glass only.
            let mut cover = vec![0u8; w * h];
            for m in &br.models {
                for d in &m.draws {
                    let (mat, o) = (&m.materials[d.mat_id as usize], &m.objects[d.obj_id as usize]);
                    if matches!(mat.name.as_str(), "spot_m" | "ef_dushBoard" | "water_m" | "ef_sea") {
                        continue;
                    }
                    let glass = mat.name == "glass_m";
                    for t in o.indices.chunks_exact(3) {
                        let v = [0, 1, 2].map(|k| o.positions[t[k] as usize]);
                        let lo = [0, 2].map(|k| v.iter().map(|p| p[k]).fold(f64::MAX, f64::min));
                        let hi = [0, 2].map(|k| v.iter().map(|p| p[k]).fold(f64::MIN, f64::max));
                        let miny = v.iter().map(|p| p[1]).fold(f64::MAX, f64::min);
                        let (cx0, cx1) = (((lo[0] - x0) / cell).floor().max(0.0) as usize, (((hi[0] - x0) / cell).ceil() as usize).min(w - 1));
                        let (cz0, cz1) = (((lo[1] - z0) / cell).floor().max(0.0) as usize, (((hi[1] - z0) / cell).ceil() as usize).min(h - 1));
                        let fake = crate::kcl::Triangle { v, flag: 0 };
                        let flipped = crate::kcl::Triangle { v: [v[0], v[2], v[1]], flag: 0 };
                        for cz in cz0..=cz1 {
                            for cx in cx0..=cx1 {
                                let i = cz * w + cx;
                                if floor[i].is_nan() || miny < floor[i] + 800.0 {
                                    continue;
                                }
                                let (x, z) = (x0 + (cx as f64 + 0.5) * cell, z0 + (cz as f64 + 0.5) * cell);
                                let hit = [&fake, &flipped].iter().any(|t| crate::kcl::floor_at_any(std::slice::from_ref(*t), x, z).is_some());
                                if hit {
                                    cover[i] = if !glass { 1 } else if cover[i] == 0 { 2 } else { cover[i] };
                                }
                            }
                        }
                    }
                }
            }
            let mut rgba = vec![0u8; w * h * 4];
            for i in 0..w * h {
                let c = if floor[i].is_nan() { [0, 0, 0] } else { [[230, 40, 40], [150, 150, 150], [60, 90, 230]][cover[i] as usize] };
                rgba[i * 4..i * 4 + 4].copy_from_slice(&[c[0], c[1], c[2], 255]);
            }
            let mut enc = png::Encoder::new(fs::File::create(out)?, w as u32, h as u32);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header()?.write_image_data(&rgba)?;
            println!("x0 {x0} z0 {z0} cell {cell}: pixel (px, pz) = Wii ({x0} + px*{cell}, {z0} + pz*{cell})");
            return Ok(());
        }
    }
    if let [cmd, file, want] = args {
        if cmd == "wii-srt" {
            // Each layer's wrap modes and texture SRT for one material (MDL0 v11 layout).
            let d = fs::read(file)?;
            let br = crate::brres::load(&d)?;
            for m in &br.models {
                for (i, mat) in m.materials.iter().enumerate() {
                    if mat.name != *want {
                        continue;
                    }
                    let off = m.material_offsets[i];
                    let be32 = |o: usize| u32::from_be_bytes(d[o..o + 4].try_into().unwrap());
                    let f = |o: usize| f32::from_bits(be32(o));
                    let (n, lo) = (be32(off + 0x2C) as usize, off + be32(off + 0x30) as usize);
                    println!("{} cull {} flags {:#010x} mode {}", mat.name, be32(off + 0x18), be32(off + 0x1A8), be32(off + 0x1AC));
                    for l in 0..n {
                        let lay = lo + l * 0x34;
                        let s = off + 0x1B0 + l * 0x14;
                        println!(
                            "  layer {l} {} wrap {} {} scale [{} {}] rot {} trans [{} {}]",
                            mat.textures.get(l).map_or("", String::as_str),
                            be32(lay + 0x18),
                            be32(lay + 0x1C),
                            f(s),
                            f(s + 4),
                            f(s + 8),
                            f(s + 12),
                            f(s + 16)
                        );
                    }
                }
            }
            return Ok(());
        }
        if cmd == "wii-tris" {
            // Triangles of one material: centroid and unit normal in Wii units.
            let br = crate::brres::load(&fs::read(file)?)?;
            for m in &br.models {
                for d in &m.draws {
                    let (mat, o) = (&m.materials[d.mat_id as usize], &m.objects[d.obj_id as usize]);
                    if mat.name != *want {
                        continue;
                    }
                    for t in o.indices.chunks_exact(3) {
                        let [a, b, c] = [0, 1, 2].map(|k| o.positions[t[k] as usize]);
                        let (e1, e2) = ([0, 1, 2].map(|k| b[k] - a[k]), [0, 1, 2].map(|k| c[k] - a[k]));
                        let n = [e1[1] * e2[2] - e1[2] * e2[1], e1[2] * e2[0] - e1[0] * e2[2], e1[0] * e2[1] - e1[1] * e2[0]];
                        let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-9);
                        let cen = [0, 1, 2].map(|k| (a[k] + b[k] + c[k]) / 3.0);
                        let uvc = |uv: &[[f64; 2]]| if uv.is_empty() { [0.0, 0.0] } else { [0, 1].map(|j| (uv[t[0] as usize][j] + uv[t[1] as usize][j] + uv[t[2] as usize][j]) / 3.0) };
                        println!("{:<20} c {cen:>8.0?} n [{:.2} {:.2} {:.2}] miny {:.0} uv0 {:.3?} uv1 {:.3?}", o.name, n[0] / l, n[1] / l, n[2] / l, a[1].min(b[1]).min(c[1]), uvc(&o.uvs), uvc(&o.uv1));
                    }
                }
            }
            return Ok(());
        }
    }
    if let [cmd, file, out] = args {
        if cmd == "wii-tex" {
            // Dump every texture to PNG and each material's UV ranges, for checking by eye.
            let raw = fs::read(file)?;
            fs::create_dir_all(out)?;
            for (name, t) in crate::brres::load_textures(&raw)? {
                let mut enc = png::Encoder::new(fs::File::create(Path::new(out).join(format!("{name}.png")))?, t.width, t.height);
                enc.set_color(png::ColorType::Rgba);
                enc.set_depth(png::BitDepth::Eight);
                enc.write_header()?.write_image_data(&t.rgba)?;
            }
            let br = crate::brres::load(&raw)?;
            for m in &br.models {
                for d in &m.draws {
                    let (mat, o) = (&m.materials[d.mat_id as usize], &m.objects[d.obj_id as usize]);
                    let range = |uv: &[[f64; 2]]| {
                        let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
                        for p in uv {
                            for k in 0..2 {
                                lo[k] = lo[k].min(p[k]);
                                hi[k] = hi[k].max(p[k]);
                            }
                        }
                        format!("{lo:.2?}..{hi:.2?}")
                    };
                    println!("{:<14} {:<24} uv0 {} uv1 {}", mat.name, o.name, range(&o.uvs), if o.has_uv1 { range(&o.uv1) } else { "-".into() });
                }
            }
            return Ok(());
        }
    }
    if let [cmd, file, name] = args {
        if cmd == "bars" {
            return crate::bars::inspect(&fs::read(file)?, name);
        }
    }
    if let [cmd, romfs] = args {
        if cmd == "extra" {
            return inspect_extra(Path::new(romfs));
        }
    }
    if let [cmd, romfs, opaque, cutout] = args {
        if cmd == "donors" {
            return inspect_donors(Path::new(romfs), opaque, cutout);
        }
    }
    if let [cmd, wii_dir, romfs] = args {
        if cmd == "mall" {
            return inspect_mall_details(Path::new(wii_dir), Path::new(romfs));
        }
    }
    if let [sarc_path, filter] = args {
        if sarc_path.contains(".sarc") {
            return inspect_sarc(Path::new(sarc_path), filter);
        }
    }
    if let [single] = args {
        let p = Path::new(single);
        if single.ends_with(".brres") {
            return inspect_brres(p);
        }
        if single.contains(".bntx") {
            return inspect_bntx(p);
        }
        if single.contains(".bphsh") || single.contains(".bphsc") {
            return inspect_phive(p);
        }
        if single.contains(".byml") || single.contains(".bgyml") {
            return inspect_byml(p);
        }
        return inspect_bfres(p);
    }
    let [base, update, wii_dir] = args else {
        return Err("usage: prop-actor inspect <romfs_base> <romfs_update> <wii_dir> | <file>".into());
    };
    let (base, update, wii_dir) = (Path::new(base), Path::new(update), Path::new(wii_dir));
    match find_romfs(base, update, "Model/Stage_MooMooFarm.Stage_MooMooFarm_A.bfres.zs") {
        Some(p) => inspect_bfres(&p)?,
        None => println!("Stage_MooMooFarm_A not found!"),
    }
    if let Some(t) = find_romfs(base, update, "Tex/Stage_MooMooFarm_A_RetainingPlate_00_Alb.bntx.zs") {
        inspect_bntx(&t)?;
    }
    scan_bntx_formats(base, 200)?;
    for fn_name in ["course_model.brres", "vrcorn_model.brres"] {
        let bp = wii_dir.join(fn_name);
        if bp.exists() {
            inspect_brres(&bp)?;
        }
    }
    Ok(())
}
