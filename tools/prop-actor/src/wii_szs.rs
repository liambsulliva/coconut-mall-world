//! Unpack a Mario Kart Wii course archive (.szs) and summarise what it holds.

use serde_json::{json, Map, Value};
use std::{collections::BTreeMap, fs, path::Path};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn be_u16(d: &[u8], o: usize) -> u16 {
    u16::from_be_bytes(d[o..o + 2].try_into().unwrap())
}

fn be_u32(d: &[u8], o: usize) -> u32 {
    u32::from_be_bytes(d[o..o + 4].try_into().unwrap())
}

/// Decompress a Yaz0 stream, returning the input unchanged if it lacks the `Yaz0` header.
pub fn yaz0(data: &[u8]) -> Result<Vec<u8>> {
    if data.len() < 16 || &data[..4] != b"Yaz0" {
        return Ok(data.to_vec());
    }
    let size = be_u32(data, 4) as usize;
    let mut out = Vec::with_capacity(size);
    let mut src = 16;
    while out.len() < size {
        let flags = *data.get(src).ok_or("truncated Yaz0 flags")?;
        src += 1;
        for bit in (0..8).rev() {
            if out.len() >= size {
                break;
            }
            if (flags >> bit) & 1 != 0 {
                out.push(*data.get(src).ok_or("truncated Yaz0 literal")?);
                src += 1;
                continue;
            }
            let b1 = *data.get(src).ok_or("truncated Yaz0 pair")?;
            let b2 = *data.get(src + 1).ok_or("truncated Yaz0 pair")?;
            src += 2;
            let back = (((b1 & 0x0F) as usize) << 8 | (b2 as usize)) + 1;
            let count = match b1 >> 4 {
                0 => {
                    let extra = *data.get(src).ok_or("truncated Yaz0 length")?;
                    src += 1;
                    extra as usize + 0x12
                }
                n => n as usize + 2,
            };
            if back > out.len() {
                return Err("Yaz0 backreference past start of output".into());
            }
            let start = out.len() - back;
            for i in 0..count {
                let b = out[start + i];
                out.push(b);
            }
        }
    }
    Ok(out)
}

/// Extract `(relative_path, bytes)` entries from a Nintendo U8 archive.
pub fn u8_files(data: &[u8]) -> Result<Vec<(String, Vec<u8>)>> {
    if data.len() < 16 || be_u32(data, 0) != 0x55AA_382D {
        return Err("not a U8 archive".into());
    }
    let root = be_u32(data, 4) as usize;
    let total = be_u32(data, root + 8) as usize;
    let strings = root + total * 12;
    let mut files = vec![];
    let mut dirs: Vec<(usize, String)> = vec![];
    for i in 1..total {
        while dirs.last().is_some_and(|(end, _)| i >= *end) {
            dirs.pop();
        }
        let o = root + i * 12;
        let word = be_u32(data, o);
        let off = be_u32(data, o + 4) as usize;
        let size = be_u32(data, o + 8) as usize;
        let n = strings + (word & 0x00FF_FFFF) as usize;
        let end = data[n..].iter().position(|&b| b == 0).ok_or("unterminated U8 name")? + n;
        let name = String::from_utf8_lossy(&data[n..end]).into_owned();
        if word >> 24 == 1 {
            dirs.push((size, name));
            continue;
        }
        let mut parts: Vec<&str> = dirs.iter().map(|(_, d)| d.as_str()).collect();
        parts.push(&name);
        files.push((parts.join("/"), data[off..off + size].to_vec()));
    }
    Ok(files)
}

fn brres_group(data: &[u8], off: usize) -> BTreeMap<String, usize> {
    let count = be_u32(data, off + 4) as usize;
    let mut entries = BTreeMap::new();
    for i in 1..=count {
        let e = off + 8 + i * 16;
        let name_ptr = be_u32(data, e + 8) as usize;
        let data_ptr = be_u32(data, e + 12) as usize;
        let n = off + name_ptr;
        let len = be_u32(data, n - 4) as usize;
        let name = String::from_utf8_lossy(&data[n..n + len]).into_owned();
        entries.insert(name, off + data_ptr);
    }
    entries
}

fn brres_groups(data: &[u8]) -> Option<BTreeMap<String, Vec<String>>> {
    if data.len() < 0x10 || &data[..4] != b"bres" {
        return None;
    }
    let root = be_u16(data, 0x0C) as usize;
    let mut out = BTreeMap::new();
    for (folder, off) in brres_group(data, root + 8) {
        let names: Vec<String> = brres_group(data, off).into_keys().collect();
        out.insert(folder, names);
    }
    Some(out)
}

fn kmp_summary(data: &[u8]) -> Option<BTreeMap<String, u16>> {
    if data.len() < 0x10 || &data[..4] != b"RKMD" {
        return None;
    }
    let count = be_u16(data, 8) as usize;
    let header = be_u16(data, 10) as usize;
    let mut out = BTreeMap::new();
    for i in 0..count {
        let off = header + be_u32(data, 0x10 + i * 4) as usize;
        let magic = String::from_utf8_lossy(&data[off..off + 4]).into_owned();
        out.insert(magic, be_u16(data, off + 4));
    }
    Some(out)
}

fn kcl_summary(data: &[u8]) -> Option<Value> {
    if data.len() < 16 {
        return None;
    }
    let pos = be_u32(data, 0);
    let nrm = be_u32(data, 4);
    let tri = be_u32(data, 8);
    let octree = be_u32(data, 12);
    Some(json!({
        "vertices": (nrm - pos) / 12,
        "triangles": (octree - tri - 0x10) / 0x10 + 1,
    }))
}

/// `unpack COURSE.szs OUT_DIR`: unpacks every file under `OUT_DIR` and writes `OUT_DIR/summary.json`.
pub fn unpack(args: &[String]) -> Result<()> {
    let [src, out_dir] = args else {
        return Err("usage: prop-actor unpack COURSE.szs OUT_DIR".into());
    };
    let out_root = Path::new(out_dir);
    let data = yaz0(&fs::read(src)?)?;
    let mut files_map = Map::new();
    for (raw_path, blob) in u8_files(&data)? {
        let rel = raw_path.trim_start_matches(['.', '/']);
        let dest = out_root.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&dest, &blob)?;
        let mut info = Map::new();
        info.insert("bytes".into(), json!(blob.len()));
        if rel.ends_with(".brres") {
            if let Some(groups) = brres_groups(&blob) {
                info.insert("brres".into(), json!(groups));
            }
        } else if rel.ends_with(".kmp") {
            if let Some(kmp) = kmp_summary(&blob) {
                info.insert("kmp".into(), json!(kmp));
            }
        } else if rel.ends_with(".kcl") {
            if let Some(kcl) = kcl_summary(&blob) {
                info.insert("kcl".into(), kcl);
            }
        }
        files_map.insert(rel.to_owned(), Value::Object(info));
    }
    let source = Path::new(src).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let summary = json!({ "source": source, "files": files_map });
    let text = serde_json::to_string_pretty(&summary)?;
    fs::create_dir_all(out_root)?;
    fs::write(out_root.join("summary.json"), &text)?;
    println!("{text}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decompresses_yaz0_literals_and_runs() {
        // Output: "ABABABAB" (8 bytes) encoded as literals 'A','B' then back=2, count=6 (nibble=4).
        let mut raw = b"Yaz0".to_vec();
        raw.extend(8u32.to_be_bytes());
        raw.extend([0u8; 8]);
        raw.push(0b1100_0000); // 2 literals, then 1 backreference
        raw.extend(b"AB");
        raw.push((4 << 4) | 0); // count = 4 + 2 = 6, back high = 0
        raw.push(1);            // back = 1 + 1 = 2
        assert_eq!(yaz0(&raw).unwrap(), b"ABABABAB");
    }

    #[test]
    fn unpacks_u8_archive() {
        // Minimal U8 with root, one dir "sub", one file "sub/a.bin" containing b"hi".
        let mut d = vec![];
        d.extend(0x55AA_382Du32.to_be_bytes());
        d.extend(0x20u32.to_be_bytes()); // root node offset
        d.extend(0x40u32.to_be_bytes()); // header size
        d.extend(0x60u32.to_be_bytes()); // data offset
        d.resize(0x20, 0);
        // Strings at 0x20 + 3*12 = 0x44: "\0sub\0a.bin\0"
        let s_sub = 1u32;
        let s_file = 5u32;
        // Node 0: root (total = 3)
        d.extend((1u32 << 24).to_be_bytes());
        d.extend(0u32.to_be_bytes());
        d.extend(3u32.to_be_bytes());
        // Node 1: dir "sub" (end = 3)
        d.extend(((1u32 << 24) | s_sub).to_be_bytes());
        d.extend(0u32.to_be_bytes());
        d.extend(3u32.to_be_bytes());
        // Node 2: file "a.bin" at 0x60, len 2
        d.extend(s_file.to_be_bytes());
        d.extend(0x60u32.to_be_bytes());
        d.extend(2u32.to_be_bytes());
        d.extend(b"\0sub\0a.bin\0");
        d.resize(0x60, 0);
        d.extend(b"hi");
        assert_eq!(u8_files(&d).unwrap(), vec![("sub/a.bin".into(), b"hi".to_vec())]);
    }
}
