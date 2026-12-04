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

/// `inspect <romfs_base> <romfs_update> <wii_dir>` (or one `.bfres[.zs]` / `.bntx[.zs]` / `.brres` file).
pub fn inspect(args: &[String]) -> Result<()> {
    if let [single] = args {
        let p = Path::new(single);
        if single.ends_with(".brres") {
            return inspect_brres(p);
        }
        if single.contains(".bntx") {
            return inspect_bntx(p);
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
