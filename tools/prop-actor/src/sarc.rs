//! Rebuilds a SARC archive in the layout the game's GymlArchive packs use.

use std::collections::BTreeMap;

fn name_hash(name: &str, key: u32) -> u32 {
    name.bytes().fold(0u32, |h, c| h.wrapping_mul(key).wrapping_add(c as i8 as i32 as u32))
}

/// The largest power of two (up to 0x1000) that every file start in `original` is aligned to.
pub fn alignment(original: &[u8]) -> usize {
    let u16le = |o: usize| u16::from_le_bytes([original[o], original[o + 1]]) as usize;
    let u32le = |o: usize| u32::from_le_bytes(original[o..o + 4].try_into().unwrap()) as usize;
    let sfat = u16le(4);
    let data_off = u32le(0x0C);
    let count = u16le(sfat + 6);
    let nodes = sfat + u16le(sfat + 4);
    let mut align = 0x1000;
    for i in 0..count {
        let start = data_off + u32le(nodes + 16 * i + 8);
        while start % align != 0 {
            align /= 2;
        }
    }
    align.max(4)
}

pub fn build(files: &BTreeMap<String, Vec<u8>>, align: usize) -> Vec<u8> {
    let key = 0x65;
    let mut order: Vec<(&String, &Vec<u8>)> = files.iter().collect();
    order.sort_by_key(|(n, _)| name_hash(n, key));
    let mut names = vec![];
    let mut name_offs = vec![];
    for (n, _) in &order {
        name_offs.push(names.len() / 4);
        names.extend_from_slice(n.as_bytes());
        names.push(0);
        while names.len() % 4 != 0 {
            names.push(0);
        }
    }
    let sfat = 0x14;
    let sfnt = sfat + 0x0C + 16 * order.len();
    let mut data_off = sfnt + 8 + names.len();
    data_off = data_off.div_ceil(align) * align;
    let mut blob: Vec<u8> = vec![];
    let mut ranges = vec![];
    for (_, d) in &order {
        while blob.len() % align != 0 {
            blob.push(0);
        }
        let s = blob.len();
        blob.extend_from_slice(d);
        ranges.push((s, blob.len()));
    }
    let mut out = vec![];
    out.extend_from_slice(b"SARC");
    out.extend_from_slice(&0x14u16.to_le_bytes());
    out.extend_from_slice(&0xFEFFu16.to_le_bytes());
    out.extend_from_slice(&((data_off + blob.len()) as u32).to_le_bytes());
    out.extend_from_slice(&(data_off as u32).to_le_bytes());
    out.extend_from_slice(&0x0100u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(b"SFAT");
    out.extend_from_slice(&0x0Cu16.to_le_bytes());
    out.extend_from_slice(&(order.len() as u16).to_le_bytes());
    out.extend_from_slice(&key.to_le_bytes());
    for (i, (n, _)) in order.iter().enumerate() {
        out.extend_from_slice(&name_hash(n, key).to_le_bytes());
        out.extend_from_slice(&(0x0100_0000u32 | name_offs[i] as u32).to_le_bytes());
        out.extend_from_slice(&(ranges[i].0 as u32).to_le_bytes());
        out.extend_from_slice(&(ranges[i].1 as u32).to_le_bytes());
    }
    out.extend_from_slice(b"SFNT");
    out.extend_from_slice(&8u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&names);
    out.resize(data_off, 0);
    out.extend_from_slice(&blob);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_mkwtrack() {
        let mut files = BTreeMap::new();
        files.insert("Gyml/A.bgyml".to_string(), b"abc".to_vec());
        files.insert("Gyml/B.bgyml".to_string(), vec![7; 33]);
        let bytes = build(&files, 8);
        assert_eq!(mkwtrack::sarc::read(&bytes).unwrap(), files);
        assert_eq!(alignment(&bytes) % 8, 0);
    }
}
