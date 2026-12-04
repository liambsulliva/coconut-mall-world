//! Little-endian writes into a byte buffer at fixed offsets.

pub fn align_up(v: usize, a: usize) -> usize {
    (v + a - 1) & !(a - 1)
}

pub fn put(buf: &mut [u8], off: usize, bytes: &[u8]) {
    buf[off..off + bytes.len()].copy_from_slice(bytes);
}

pub fn put_u16(buf: &mut [u8], off: usize, v: u16) {
    put(buf, off, &v.to_le_bytes());
}

pub fn put_u32(buf: &mut [u8], off: usize, v: u32) {
    put(buf, off, &v.to_le_bytes());
}

pub fn put_u64(buf: &mut [u8], off: usize, v: u64) {
    put(buf, off, &v.to_le_bytes());
}

pub fn put_f32(buf: &mut [u8], off: usize, v: f32) {
    put(buf, off, &v.to_le_bytes());
}

pub fn u16_at(d: &[u8], o: usize) -> u16 {
    u16::from_le_bytes(d[o..o + 2].try_into().unwrap())
}

pub fn u32_at(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(d[o..o + 4].try_into().unwrap())
}

pub fn u64_at(d: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(d[o..o + 8].try_into().unwrap())
}

/// `_RLT` entries for pointer sites: runs of up to 255 consecutive u64 slots.
pub fn rlt_entries(sites: &[usize]) -> Vec<(u32, u16, u8, u8)> {
    let mut s = sites.to_vec();
    s.sort_unstable();
    s.dedup();
    let mut out = vec![];
    let mut i = 0;
    while i < s.len() {
        let mut n = 1;
        while i + n < s.len() && s[i + n] == s[i] + 8 * n && n < 255 {
            n += 1;
        }
        out.push((s[i] as u32, 1, n as u8, 0));
        i += n;
    }
    out
}

/// A `_RLT` block. Each section is (start, size, sites of the pointers into it).
pub fn rlt(rlt_pos: usize, sections: &[(usize, usize, Vec<usize>)]) -> Vec<u8> {
    let mut out = b"_RLT".to_vec();
    for v in [rlt_pos as u32, sections.len() as u32, 0] {
        out.extend(v.to_le_bytes());
    }
    let mut all = vec![];
    for (start, size, sites) in sections {
        let e = rlt_entries(sites);
        out.extend(0u64.to_le_bytes());
        for v in [*start as u32, *size as u32, all.len() as u32, e.len() as u32] {
            out.extend(v.to_le_bytes());
        }
        all.extend(e);
    }
    for (pos, structs, offsets, pad) in all {
        out.extend(pos.to_le_bytes());
        out.extend(structs.to_le_bytes());
        out.extend([offsets, pad]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_consecutive_sites() {
        assert_eq!(rlt_entries(&[0x30, 0x28, 0x38, 0x50, 0x28]), [(0x28, 1, 3, 0), (0x50, 1, 1, 0)]);
        let long: Vec<usize> = (0..300).map(|i| i * 8).collect();
        assert_eq!(rlt_entries(&long), [(0, 1, 255, 0), (255 * 8, 1, 45, 0)]);
    }
}
