//! Lossless Mario Kart Wii `.brstm` (DSP-ADPCM) to Switch 2 `.bwav` converter.
//!
//! Both formats store Nintendo 4-bit DSP-ADPCM frames with 16 `i16` coefficients and identical
//! loop predictors, so conversion de-interleaves the BRSTM blocks into contiguous channel buffers
//! and writes a little-endian `BWAV` v1 header with CRC32.

use crate::le::{align_up, put_u16, put_u32};
use std::error::Error;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn be_u16(d: &[u8], o: usize) -> Result<u16> {
    Ok(u16::from_be_bytes(d.get(o..o + 2).ok_or("BRSTM truncated")?.try_into().unwrap()))
}

fn be_i16(d: &[u8], o: usize) -> Result<i16> {
    Ok(be_u16(d, o)? as i16)
}

fn be_u32(d: &[u8], o: usize) -> Result<u32> {
    Ok(u32::from_be_bytes(d.get(o..o + 4).ok_or("BRSTM truncated")?.try_into().unwrap()))
}

#[derive(Clone, Debug)]
struct AdpcmChannel {
    coefs: [i16; 16],
    loop_ps: u16,
    loop_yn1: i16,
    loop_yn2: i16,
    data: Vec<u8>,
}

/// Convert a Nintendo Wii `.brstm` DSP-ADPCM stream into a Switch 2 stereo `.bwav` stream.
/// When a Wii BRSTM has 4+ channels (multi-track mix), channels 0 and 1 (main stereo mix) are used.
pub fn brstm_to_bwav(brstm: &[u8]) -> Result<Vec<u8>> {
    if brstm.get(..4) != Some(b"RSTM") {
        return Err("not a BRSTM file".into());
    }
    let head_off = be_u32(brstm, 0x10)? as usize;
    if brstm.get(head_off..head_off + 4) != Some(b"HEAD") {
        return Err("BRSTM missing HEAD chunk".into());
    }
    let hb = head_off + 8;
    let info_off = hb + be_u32(brstm, hb + 0x04)? as usize;
    let chan_off = hb + be_u32(brstm, hb + 0x14)? as usize;

    let codec = *brstm.get(info_off).ok_or("BRSTM truncated stream info")?;
    if codec != 2 {
        return Err(format!("BRSTM codec {codec} is not DSP-ADPCM (expected 2)").into());
    }
    let loop_flag = brstm[info_off + 1] != 0;
    let total_ch = brstm[info_off + 2] as usize;
    if total_ch == 0 {
        return Err("BRSTM has 0 channels".into());
    }
    let sample_rate = be_u16(brstm, info_off + 4)? as u32;
    let loop_start = be_u32(brstm, info_off + 8)?;
    let num_samples = be_u32(brstm, info_off + 12)?;
    let data_abs = be_u32(brstm, info_off + 16)? as usize;
    let num_blocks = be_u32(brstm, info_off + 20)? as usize;
    let block_size = be_u32(brstm, info_off + 24)? as usize;
    let last_block_size = be_u32(brstm, info_off + 32)? as usize;
    let last_block_stride = be_u32(brstm, info_off + 40)? as usize;

    let out_ch = total_ch.min(2);
    let mut channels = Vec::with_capacity(out_ch);
    for c in 0..out_ch {
        let ch_entry = hb + be_u32(brstm, chan_off + 4 + 8 * c + 4)? as usize;
        let adpcm_entry = hb + be_u32(brstm, ch_entry + 4)? as usize;
        let mut coefs = [0i16; 16];
        for (i, slot) in coefs.iter_mut().enumerate() {
            *slot = be_i16(brstm, adpcm_entry + 2 * i)?;
        }
        let loop_ps = be_u16(brstm, adpcm_entry + 0x28)?;
        let loop_yn1 = be_i16(brstm, adpcm_entry + 0x2A)?;
        let loop_yn2 = be_i16(brstm, adpcm_entry + 0x2C)?;
        channels.push(AdpcmChannel {
            coefs,
            loop_ps,
            loop_yn1,
            loop_yn2,
            data: Vec::with_capacity(num_blocks * block_size),
        });
    }

    // De-interleave BRSTM blocks into contiguous per-channel DSP-ADPCM buffers.
    let mut cur = data_abs;
    for b in 0..num_blocks {
        let is_last = b + 1 == num_blocks;
        let (copy_sz, stride) = if is_last {
            (last_block_size, last_block_stride)
        } else {
            (block_size, block_size)
        };
        for (c, ch) in channels.iter_mut().enumerate() {
            let off = cur + c * stride;
            let slice = brstm
                .get(off..off + copy_sz)
                .ok_or_else(|| format!("BRSTM data block {b} ch {c} runs past EOF"))?;
            ch.data.extend_from_slice(slice);
        }
        cur += total_ch * stride;
    }

    // Lay out BWAV: 0x10 header + 0x4C per channel, padded to 0x40 for sample data.
    let data_start = align_up(0x10 + out_ch * 0x4C, 0x40);
    let mut offsets = Vec::with_capacity(out_ch);
    let mut pos = data_start;
    for ch in &channels {
        offsets.push(pos);
        pos = align_up(pos + ch.data.len(), 0x40);
    }
    let mut out = vec![0u8; pos];
    out[..4].copy_from_slice(b"BWAV");
    put_u16(&mut out, 0x04, 0xFEFF);
    put_u16(&mut out, 0x06, 0x0001);
    put_u16(&mut out, 0x0C, 0);
    put_u16(&mut out, 0x0E, out_ch as u16);

    for (c, (ch, &off)) in channels.iter().zip(&offsets).enumerate() {
        let h = 0x10 + c * 0x4C;
        put_u16(&mut out, h + 0x00, 1); // DSP-ADPCM
        put_u16(&mut out, h + 0x02, c as u16); // channel pan (0=L, 1=R)
        put_u32(&mut out, h + 0x04, sample_rate);
        put_u32(&mut out, h + 0x08, num_samples);
        put_u32(&mut out, h + 0x0C, num_samples);
        for (i, &coef) in ch.coefs.iter().enumerate() {
            put_u16(&mut out, h + 0x10 + 2 * i, coef as u16);
        }
        put_u32(&mut out, h + 0x30, off as u32);
        put_u32(&mut out, h + 0x34, off as u32);
        put_u32(&mut out, h + 0x38, u32::from(loop_flag));
        put_u32(&mut out, h + 0x3C, if loop_flag { num_samples } else { 0xFFFF_FFFF });
        put_u32(&mut out, h + 0x40, if loop_flag { loop_start } else { 0 });
        put_u16(&mut out, h + 0x44, if loop_flag { ch.loop_ps } else { 0 });
        put_u16(&mut out, h + 0x46, if loop_flag { ch.loop_yn1 as u16 } else { 0 });
        put_u16(&mut out, h + 0x48, if loop_flag { ch.loop_yn2 as u16 } else { 0 });
        out[off..off + ch.data.len()].copy_from_slice(&ch.data);
    }

    // Standard IEEE CRC32 over the concatenated unpadded channel sample buffers (matches shipped BWAV).
    let mut crc_data = Vec::with_capacity(channels.iter().map(|c| c.data.len()).sum());
    for ch in &channels {
        crc_data.extend_from_slice(&ch.data);
    }
    let crc = crc32(&crc_data);
    put_u32(&mut out, 0x08, crc);
    Ok(out)
}

pub(crate) fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::le::{u16_at, u32_at};

    #[test]
    fn converts_synthetic_brstm_to_bwav() {
        let mut rstm = vec![0u8; 0x200];
        rstm[..4].copy_from_slice(b"RSTM");
        rstm[0x10..0x14].copy_from_slice(&0x40u32.to_be_bytes());
        let h = 0x40;
        rstm[h..h + 4].copy_from_slice(b"HEAD");
        let hb = h + 8;
        rstm[hb + 4..hb + 8].copy_from_slice(&0x18u32.to_be_bytes()); // info_off
        rstm[hb + 0x14..hb + 0x18].copy_from_slice(&0x50u32.to_be_bytes()); // chan_off
        let info = hb + 0x18;
        rstm[info] = 2; // DSP-ADPCM
        rstm[info + 1] = 1; // loop
        rstm[info + 2] = 2; // stereo
        rstm[info + 4..info + 6].copy_from_slice(&32000u16.to_be_bytes());
        rstm[info + 8..info + 12].copy_from_slice(&14u32.to_be_bytes()); // loop_start
        rstm[info + 12..info + 16].copy_from_slice(&28u32.to_be_bytes()); // num_samples
        rstm[info + 16..info + 20].copy_from_slice(&0x180u32.to_be_bytes()); // data_abs
        rstm[info + 20..info + 24].copy_from_slice(&1u32.to_be_bytes()); // num_blocks
        rstm[info + 24..info + 28].copy_from_slice(&16u32.to_be_bytes()); // block_size
        rstm[info + 32..info + 36].copy_from_slice(&16u32.to_be_bytes()); // last_block_size
        rstm[info + 40..info + 44].copy_from_slice(&16u32.to_be_bytes()); // last_block_stride

        let ct = hb + 0x50;
        rstm[ct] = 2;
        for c in 0..2usize {
            let entry_rel = 0x68 + c * 8;
            let adpcm_rel = 0x80 + c * 0x30;
            rstm[ct + 4 + 8 * c + 4..ct + 4 + 8 * c + 8].copy_from_slice(&(entry_rel as u32).to_be_bytes());
            rstm[hb + entry_rel + 4..hb + entry_rel + 8].copy_from_slice(&(adpcm_rel as u32).to_be_bytes());
            rstm[hb + adpcm_rel..hb + adpcm_rel + 2].copy_from_slice(&((100 + c) as i16).to_be_bytes());
        }
        rstm[0x180..0x190].fill(0xAA);
        rstm[0x190..0x1A0].fill(0xBB);

        let bwav = brstm_to_bwav(&rstm).unwrap();
        assert_eq!(&bwav[..4], b"BWAV");
        assert_eq!(u16_at(&bwav, 0x0E), 2);
        assert_eq!(u32_at(&bwav, 0x10 + 0x04), 32000);
        assert_eq!(u32_at(&bwav, 0x10 + 0x30), 0xC0);
        assert_eq!(u32_at(&bwav, 0x5C + 0x30), 0x100);
        assert_eq!(&bwav[0xC0..0xD0], &[0xAA; 16]);
        assert_eq!(&bwav[0x100..0x110], &[0xBB; 16]);
    }
}
