//! Read files from a Wii WBFS image (standard encrypted DATA partition + FST).
//!
//! No keys are stored in the repository; callers pass the 16-byte Wii common key via
//! `--key-hex` or `MKW_WII_COMMON_KEY`.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const SBOX: [u8; 256] = [
    0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab, 0x76,
    0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4, 0x72, 0xc0,
    0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71, 0xd8, 0x31, 0x15,
    0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2, 0xeb, 0x27, 0xb2, 0x75,
    0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6, 0xb3, 0x29, 0xe3, 0x2f, 0x84,
    0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb, 0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf,
    0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45, 0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8,
    0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5, 0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2,
    0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44, 0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73,
    0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a, 0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb,
    0xe0, 0x32, 0x3a, 0x0a, 0x49, 0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79,
    0xe7, 0xc8, 0x37, 0x6d, 0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08,
    0xba, 0x78, 0x25, 0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a,
    0x70, 0x3e, 0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e,
    0xe1, 0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
    0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb, 0x16,
];

const INV_SBOX: [u8; 256] = [
    0x52, 0x09, 0x6a, 0xd5, 0x30, 0x36, 0xa5, 0x38, 0xbf, 0x40, 0xa3, 0x9e, 0x81, 0xf3, 0xd7, 0xfb,
    0x7c, 0xe3, 0x39, 0x82, 0x9b, 0x2f, 0xff, 0x87, 0x34, 0x8e, 0x43, 0x44, 0xc4, 0xde, 0xe9, 0xcb,
    0x54, 0x7b, 0x94, 0x32, 0xa6, 0xc2, 0x23, 0x3d, 0xee, 0x4c, 0x95, 0x0b, 0x42, 0xfa, 0xc3, 0x4e,
    0x08, 0x2e, 0xa1, 0x66, 0x28, 0xd9, 0x24, 0xb2, 0x76, 0x5b, 0xa2, 0x49, 0x6d, 0x8b, 0xd1, 0x25,
    0x72, 0xf8, 0xf6, 0x64, 0x86, 0x68, 0x98, 0x16, 0xd4, 0xa4, 0x5c, 0xcc, 0x5d, 0x65, 0xb6, 0x92,
    0x6c, 0x70, 0x48, 0x50, 0xfd, 0xed, 0xb9, 0xda, 0x5e, 0x15, 0x46, 0x57, 0xa7, 0x8d, 0x9d, 0x84,
    0x90, 0xd8, 0xab, 0x00, 0x8c, 0xbc, 0xd3, 0x0a, 0xf7, 0xe4, 0x58, 0x05, 0xb8, 0xb3, 0x45, 0x06,
    0xd0, 0x2c, 0x1e, 0x8f, 0xca, 0x3f, 0x0f, 0x02, 0xc1, 0xaf, 0xbd, 0x03, 0x01, 0x13, 0x8a, 0x6b,
    0x3a, 0x91, 0x11, 0x41, 0x4f, 0x67, 0xdc, 0xea, 0x97, 0xf2, 0xcf, 0xce, 0xf0, 0xb4, 0xe6, 0x73,
    0x96, 0xac, 0x74, 0x22, 0xe7, 0xad, 0x35, 0x85, 0xe2, 0xf9, 0x37, 0xe8, 0x1c, 0x75, 0xdf, 0x6e,
    0x47, 0xf1, 0x1a, 0x71, 0x1d, 0x29, 0xc5, 0x89, 0x6f, 0xb7, 0x62, 0x0e, 0xaa, 0x18, 0xbe, 0x1b,
    0xfc, 0x56, 0x3e, 0x4b, 0xc6, 0xd2, 0x79, 0x20, 0x9a, 0xdb, 0xc0, 0xfe, 0x78, 0xcd, 0x5a, 0xf4,
    0x1f, 0xdd, 0xa8, 0x33, 0x88, 0x07, 0xc7, 0x31, 0xb1, 0x12, 0x10, 0x59, 0x27, 0x80, 0xec, 0x5f,
    0x60, 0x51, 0x7f, 0xa9, 0x19, 0xb5, 0x4a, 0x0d, 0x2d, 0xe5, 0x7a, 0x9f, 0x93, 0xc9, 0x9c, 0xef,
    0xa0, 0xe0, 0x3b, 0x4d, 0xae, 0x2a, 0xf5, 0xb0, 0xc8, 0xeb, 0xbb, 0x3c, 0x83, 0x53, 0x99, 0x61,
    0x17, 0x2b, 0x04, 0x7e, 0xba, 0x77, 0xd6, 0x26, 0xe1, 0x69, 0x14, 0x63, 0x55, 0x21, 0x0c, 0x7d,
];

const RCON: [u8; 10] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36];

#[inline]
fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            p ^= a;
        }
        let hi = a & 0x80;
        a <<= 1;
        if hi != 0 {
            a ^= 0x1b;
        }
        b >>= 1;
    }
    p
}

fn expand_key(key: &[u8; 16]) -> [[u8; 16]; 11] {
    let mut rk = [[0u8; 16]; 11];
    rk[0] = *key;
    for r in 1..=10 {
        let prev = rk[r - 1];
        let mut t = [
            SBOX[prev[13] as usize] ^ RCON[r - 1],
            SBOX[prev[14] as usize],
            SBOX[prev[15] as usize],
            SBOX[prev[12] as usize],
        ];
        for c in 0..4 {
            for i in 0..4 {
                rk[r][c * 4 + i] = prev[c * 4 + i] ^ t[i];
            }
            t.copy_from_slice(&rk[r][c * 4..c * 4 + 4]);
        }
    }
    rk
}

fn aes128_decrypt_block(rk: &[[u8; 16]; 11], block: &mut [u8; 16]) {
    for i in 0..16 {
        block[i] ^= rk[10][i];
    }
    for r in (1..10).rev() {
        // InvShiftRows
        let s = *block;
        block[1] = s[13];
        block[5] = s[1];
        block[9] = s[5];
        block[13] = s[9];
        block[2] = s[10];
        block[6] = s[14];
        block[10] = s[2];
        block[14] = s[6];
        block[3] = s[7];
        block[7] = s[11];
        block[11] = s[15];
        block[15] = s[3];
        // InvSubBytes
        for b in block.iter_mut() {
            *b = INV_SBOX[*b as usize];
        }
        // AddRoundKey
        for i in 0..16 {
            block[i] ^= rk[r][i];
        }
        // InvMixColumns
        for c in 0..4 {
            let i = c * 4;
            let (s0, s1, s2, s3) = (block[i], block[i + 1], block[i + 2], block[i + 3]);
            block[i] = gf_mul(s0, 0x0e) ^ gf_mul(s1, 0x0b) ^ gf_mul(s2, 0x0d) ^ gf_mul(s3, 0x09);
            block[i + 1] = gf_mul(s0, 0x09) ^ gf_mul(s1, 0x0e) ^ gf_mul(s2, 0x0b) ^ gf_mul(s3, 0x0d);
            block[i + 2] = gf_mul(s0, 0x0d) ^ gf_mul(s1, 0x09) ^ gf_mul(s2, 0x0e) ^ gf_mul(s3, 0x0b);
            block[i + 3] = gf_mul(s0, 0x0b) ^ gf_mul(s1, 0x0d) ^ gf_mul(s2, 0x09) ^ gf_mul(s3, 0x0e);
        }
    }
    // Final round (no InvMixColumns)
    let s = *block;
    block[1] = s[13];
    block[5] = s[1];
    block[9] = s[5];
    block[13] = s[9];
    block[2] = s[10];
    block[6] = s[14];
    block[10] = s[2];
    block[14] = s[6];
    block[3] = s[7];
    block[7] = s[11];
    block[11] = s[15];
    block[15] = s[3];
    for b in block.iter_mut() {
        *b = INV_SBOX[*b as usize];
    }
    for i in 0..16 {
        block[i] ^= rk[0][i];
    }
}

fn aes128_cbc_decrypt(key: &[u8; 16], iv: &[u8; 16], data: &mut [u8]) {
    let rk = expand_key(key);
    let mut prev = *iv;
    for chunk in data.chunks_exact_mut(16) {
        let mut ct = [0u8; 16];
        ct.copy_from_slice(chunk);
        let mut pt = ct;
        aes128_decrypt_block(&rk, &mut pt);
        for i in 0..16 {
            chunk[i] = pt[i] ^ prev[i];
        }
        prev = ct;
    }
}

fn be_u16(b: &[u8], o: usize) -> u16 {
    u16::from_be_bytes([b[o], b[o + 1]])
}

fn be_u32(b: &[u8], o: usize) -> u32 {
    u32::from_be_bytes(b[o..o + 4].try_into().unwrap())
}

pub fn parse_hex_key(hex: &str) -> Result<[u8; 16], String> {
    let clean: String = hex.chars().filter(|c| !c.is_whitespace()).collect();
    if clean.len() != 32 {
        return Err(format!("expected 32 hex chars for AES-128 key, got {}", clean.len()));
    }
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = u8::from_str_radix(&clean[i * 2..i * 2 + 2], 16)
            .map_err(|_| format!("invalid hex byte at {}", i * 2))?;
    }
    Ok(out)
}

pub struct WbfsDisc {
    file: File,
    wbfs_sec_sz: u64,
    wlba: Vec<u16>,
    data_part_off: u64,
    data_off: u64,
    title_key: [u8; 16],
    cached_cluster: Option<(u64, Vec<u8>)>,
}

pub struct FstEntry {
    pub path: String,
    pub offset: u64,
    pub size: u32,
}

impl WbfsDisc {
    pub fn open(path: &Path, common_key: &[u8; 16]) -> Result<Self, String> {
        let mut file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut hdr = [0u8; 0x200];
        file.read_exact(&mut hdr).map_err(|e| format!("wbfs header: {e}"))?;
        if &hdr[..4] != b"WBFS" {
            return Err("not a WBFS file".into());
        }
        let hd_sec_sz = 1u64 << hdr[8];
        let wbfs_sec_sz = 1u64 << hdr[9];
        if hdr[12] == 0 {
            return Err("WBFS slot 0 is empty".into());
        }
        // Disc info for slot 0 starts at hd_sec_sz; 0x100 bytes of disc header followed by wlba_table.
        let n_wbfs_sec = (4_699_979_776u64.div_ceil(wbfs_sec_sz)).max(2300) as usize;
        let mut disc_info = vec![0u8; 0x100 + n_wbfs_sec * 2];
        file.seek(SeekFrom::Start(hd_sec_sz)).map_err(|e| format!("seek slot0: {e}"))?;
        file.read_exact(&mut disc_info).map_err(|e| format!("read slot0: {e}"))?;
        if be_u32(&disc_info, 0x18) != 0x5D1C_9EA3 {
            return Err("slot 0 is not a Wii disc".into());
        }
        let wlba: Vec<u16> = (0..n_wbfs_sec).map(|i| be_u16(&disc_info, 0x100 + i * 2)).collect();
        let mut disc = Self {
            file,
            wbfs_sec_sz,
            wlba,
            data_part_off: 0,
            data_off: 0,
            title_key: [0; 16],
            cached_cluster: None,
        };
        // Find DATA partition (type 0) in Wii partition table at 0x40000.
        let mut ptab = [0u8; 32];
        disc.read_raw_disc(0x40000, &mut ptab)?;
        let mut found = None;
        for g in 0..4 {
            let count = be_u32(&ptab, g * 8) as usize;
            let off = (be_u32(&ptab, g * 8 + 4) as u64) << 2;
            if count == 0 || off == 0 {
                continue;
            }
            let mut entries = vec![0u8; count * 8];
            disc.read_raw_disc(off, &mut entries)?;
            for i in 0..count {
                let p_off = (be_u32(&entries, i * 8) as u64) << 2;
                let p_type = be_u32(&entries, i * 8 + 4);
                if p_type == 0 {
                    found = Some(p_off);
                    break;
                }
            }
            if found.is_some() {
                break;
            }
        }
        let part_off = found.ok_or("no DATA partition in Wii disc")?;
        let mut phdr = [0u8; 0x2C0];
        disc.read_raw_disc(part_off, &mut phdr)?;
        let mut title_key = [0u8; 16];
        title_key.copy_from_slice(&phdr[0x1BF..0x1CF]);
        let mut iv = [0u8; 16];
        iv[..8].copy_from_slice(&phdr[0x1DC..0x1E4]);
        aes128_cbc_decrypt(common_key, &iv, &mut title_key);
        let data_off = (be_u32(&phdr, 0x2B8) as u64) << 2;
        disc.data_part_off = part_off;
        disc.data_off = data_off;
        disc.title_key = title_key;
        Ok(disc)
    }

    fn read_raw_disc(&mut self, mut v_off: u64, mut dst: &mut [u8]) -> Result<(), String> {
        while !dst.is_empty() {
            let lba = (v_off / self.wbfs_sec_sz) as usize;
            let in_sec = v_off % self.wbfs_sec_sz;
            let take = ((self.wbfs_sec_sz - in_sec) as usize).min(dst.len());
            let blk = *self.wlba.get(lba).ok_or_else(|| format!("disc offset {v_off:#x} out of range"))?;
            if blk == 0 {
                dst[..take].fill(0);
            } else {
                let f_off = (blk as u64) * self.wbfs_sec_sz + in_sec;
                self.file.seek(SeekFrom::Start(f_off)).map_err(|e| format!("seek {f_off:#x}: {e}"))?;
                self.file.read_exact(&mut dst[..take]).map_err(|e| format!("read {f_off:#x}: {e}"))?;
            }
            v_off += take as u64;
            dst = &mut dst[take..];
        }
        Ok(())
    }

    pub fn read_partition(&mut self, mut p_off: u64, mut dst: &mut [u8]) -> Result<(), String> {
        const PAYLOAD: u64 = 0x7C00;
        const CLUSTER: u64 = 0x8000;
        while !dst.is_empty() {
            let c_idx = p_off / PAYLOAD;
            let in_c = (p_off % PAYLOAD) as usize;
            let take = ((PAYLOAD as usize) - in_c).min(dst.len());
            let need = match &self.cached_cluster {
                Some((idx, _)) if *idx == c_idx => false,
                _ => true,
            };
            if need {
                let mut raw = vec![0u8; CLUSTER as usize];
                let raw_off = self.data_part_off + self.data_off + c_idx * CLUSTER;
                self.read_raw_disc(raw_off, &mut raw)?;
                let mut iv = [0u8; 16];
                iv.copy_from_slice(&raw[0x3D0..0x3E0]);
                let mut payload = raw[0x400..].to_vec();
                aes128_cbc_decrypt(&self.title_key, &iv, &mut payload);
                self.cached_cluster = Some((c_idx, payload));
            }
            let payload = &self.cached_cluster.as_ref().unwrap().1;
            dst[..take].copy_from_slice(&payload[in_c..in_c + take]);
            p_off += take as u64;
            dst = &mut dst[take..];
        }
        Ok(())
    }

    pub fn list_files(&mut self) -> Result<Vec<FstEntry>, String> {
        let mut hdr = [0u8; 0x440];
        self.read_partition(0, &mut hdr)?;
        if be_u32(&hdr, 0x18) != 0x5D1C_9EA3 {
            return Err("partition decryption failed (wrong Wii common key?)".into());
        }
        let fst_off = (be_u32(&hdr, 0x424) as u64) << 2;
        let fst_sz = (be_u32(&hdr, 0x428) as usize) << 2;
        let mut fst = vec![0u8; fst_sz];
        self.read_partition(fst_off, &mut fst)?;
        let total = be_u32(&fst, 8) as usize;
        let str_base = total * 12;
        let mut out = Vec::new();
        let mut stack: Vec<(String, usize)> = Vec::new();
        for idx in 1..total {
            while stack.last().is_some_and(|(_, end)| idx >= *end) {
                stack.pop();
            }
            let e = &fst[idx * 12..idx * 12 + 12];
            let is_dir = e[0] != 0;
            let name_off = ((e[1] as usize) << 16) | ((e[2] as usize) << 8) | (e[3] as usize);
            let s_start = str_base + name_off;
            let s_end = fst[s_start..].iter().position(|&b| b == 0).map_or(fst.len(), |p| s_start + p);
            let name = String::from_utf8_lossy(&fst[s_start..s_end]).into_owned();
            let full = if stack.is_empty() {
                name.clone()
            } else {
                let mut p = String::new();
                for (d, _) in &stack {
                    p.push_str(d);
                    p.push('/');
                }
                p.push_str(&name);
                p
            };
            if is_dir {
                let next_sib = be_u32(e, 8) as usize;
                stack.push((name, next_sib));
            } else {
                let offset = (be_u32(e, 4) as u64) << 2;
                let size = be_u32(e, 8);
                out.push(FstEntry { path: full, offset, size });
            }
        }
        Ok(out)
    }

    pub fn read_file(&mut self, entry: &FstEntry) -> Result<Vec<u8>, String> {
        let mut buf = vec![0u8; entry.size as usize];
        self.read_partition(entry.offset, &mut buf)?;
        Ok(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aes128_cbc_matches_nist_vector() {
        // NIST SP 800-38A F.2.2 CBC-AES128.Decrypt (first 2 blocks)
        let key = parse_hex_key("2b7e151628aed2a6abf7158809cf4f3c").unwrap();
        let iv = parse_hex_key("000102030405060708090a0b0c0d0e0f").unwrap();
        let mut buf = [
            0x76, 0x49, 0xab, 0xac, 0x81, 0x19, 0xb2, 0x46, 0xce, 0xe9, 0x8e, 0x9b, 0x12, 0xe9, 0x19, 0x7d,
            0x50, 0x86, 0xcb, 0x9b, 0x50, 0x72, 0x19, 0xee, 0x95, 0xdb, 0x11, 0x3a, 0x91, 0x76, 0x78, 0xb2,
        ];
        aes128_cbc_decrypt(&key, &iv, &mut buf);
        let expected = [
            0x6b, 0xc1, 0xbe, 0xe2, 0x2e, 0x40, 0x9f, 0x96, 0xe9, 0x3d, 0x7e, 0x11, 0x73, 0x93, 0x17, 0x2a,
            0xae, 0x2d, 0x8a, 0x57, 0x1e, 0x03, 0xac, 0x9c, 0x9e, 0xb7, 0x6f, 0xac, 0x45, 0xaf, 0x8e, 0x51,
        ];
        assert_eq!(buf, expected);
    }
}
