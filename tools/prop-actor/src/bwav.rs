//! Mario Kart Wii `.brstm` (DSP-ADPCM) to Switch 2 `.bwav` converter.
//!
//! Shipped BGM streams are 48 kHz and the game plays them at that rate whatever the header says,
//! so Wii 32 kHz streams are decoded, resampled and re-encoded as DSP-ADPCM.

use crate::le::{align_up, put_u16, put_u32, u16_at, u32_at};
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

/// Decoded PCM channels with their rate and loop start.
pub struct Stream {
    pub rate: u32,
    pub loop_start: Option<usize>,
    pub channels: Vec<Vec<i16>>,
}

impl Stream {
    pub fn samples(&self) -> usize {
        self.channels.first().map_or(0, Vec::len)
    }

    pub fn loudness(&self) -> f64 {
        let chs: Vec<Vec<f32>> = self.channels.iter().map(|c| c.iter().map(|&v| v as f32).collect()).collect();
        crate::dsp::loudness(&chs)
    }

    pub fn gained(&self, gain_db: f64) -> Stream {
        let g = 10f64.powf(gain_db / 20.0);
        let channels = self.channels.iter().map(|c| c.iter().map(|&v| (v as f64 * g).round().clamp(-32768.0, 32767.0) as i16).collect()).collect();
        Stream { rate: self.rate, loop_start: self.loop_start, channels }
    }

    /// Resample to `rate`, keeping the loop seamless.
    pub fn convert(&self, rate: u32) -> Stream {
        let ratio = rate as f64 / self.rate as f64;
        let channels = self
            .channels
            .iter()
            .map(|c| {
                let x: Vec<f32> = c.iter().map(|&v| v as f32).collect();
                crate::dsp::resample(&x, self.rate, rate, self.loop_start).iter().map(|&v| v.round().clamp(-32768.0, 32767.0) as i16).collect()
            })
            .collect();
        Stream { rate, loop_start: self.loop_start.map(|l| (l as f64 * ratio).round() as usize), channels }
    }
}

/// Decode a Nintendo Wii `.brstm` DSP-ADPCM stream. Of a 4+ channel (multi-track) stream, only
/// channels 0 and 1, the main stereo mix, are kept.
pub fn read_brstm(brstm: &[u8]) -> Result<Stream> {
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
    let rate = be_u16(brstm, info_off + 4)? as u32;
    let loop_start = be_u32(brstm, info_off + 8)? as usize;
    let num_samples = be_u32(brstm, info_off + 12)? as usize;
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
        // De-interleave this channel's share of every block.
        let mut data = Vec::with_capacity(num_blocks * block_size);
        let mut cur = data_abs;
        for b in 0..num_blocks {
            let (copy_sz, stride) = if b + 1 == num_blocks { (last_block_size, last_block_stride) } else { (block_size, block_size) };
            let off = cur + c * stride;
            data.extend_from_slice(brstm.get(off..off + copy_sz).ok_or_else(|| format!("BRSTM data block {b} ch {c} runs past EOF"))?);
            cur += total_ch * stride;
        }
        channels.push(crate::dsp::decode(&data, &coefs, num_samples));
    }
    Ok(Stream { rate, loop_start: loop_flag.then_some(loop_start), channels })
}

/// Decode a DSP-ADPCM `.bwav`.
pub fn read_bwav(d: &[u8]) -> Result<Stream> {
    if d.get(..4) != Some(b"BWAV") {
        return Err("not a BWAV file".into());
    }
    let n = u16_at(d, 0x0E) as usize;
    let mut channels = vec![];
    let (mut rate, mut loop_start) = (0, None);
    for c in 0..n {
        let h = 0x10 + c * 0x4C;
        if u16_at(d, h) != 1 {
            return Err("BWAV codec is not DSP-ADPCM".into());
        }
        rate = u32_at(d, h + 0x04);
        let samples = u32_at(d, h + 0x08) as usize;
        let mut coefs = [0i16; 16];
        for (i, slot) in coefs.iter_mut().enumerate() {
            *slot = u16_at(d, h + 0x10 + 2 * i) as i16;
        }
        let off = u32_at(d, h + 0x34) as usize;
        if u32_at(d, h + 0x38) != 0 {
            loop_start = Some(u32_at(d, h + 0x40) as usize);
        }
        channels.push(crate::dsp::decode(&d[off..], &coefs, samples));
    }
    Ok(Stream { rate, loop_start, channels })
}

/// Encode a stream as a Switch 2 `BWAV` v1 file: 0x10 header, 0x4C per channel, then each
/// channel's DSP-ADPCM frames contiguous and 0x40-aligned, with a CRC32 of the frames.
pub fn build(s: &Stream) -> Vec<u8> {
    let samples = s.samples();
    let enc: Vec<crate::dsp::Encoded> = s.channels.iter().map(|c| crate::dsp::encode(c, s.loop_start.unwrap_or(0))).collect();
    let data_start = align_up(0x10 + enc.len() * 0x4C, 0x40);
    let mut offsets = Vec::with_capacity(enc.len());
    let mut pos = data_start;
    for ch in &enc {
        offsets.push(pos);
        pos = align_up(pos + ch.data.len(), 0x40);
    }
    let mut out = vec![0u8; pos];
    out[..4].copy_from_slice(b"BWAV");
    put_u16(&mut out, 0x04, 0xFEFF);
    put_u16(&mut out, 0x06, 0x0001);
    put_u16(&mut out, 0x0E, enc.len() as u16);
    for (c, (ch, &off)) in enc.iter().zip(&offsets).enumerate() {
        let h = 0x10 + c * 0x4C;
        put_u16(&mut out, h, 1); // DSP-ADPCM
        put_u16(&mut out, h + 0x02, c as u16); // channel pan (0=L, 1=R)
        put_u32(&mut out, h + 0x04, s.rate);
        put_u32(&mut out, h + 0x08, samples as u32);
        put_u32(&mut out, h + 0x0C, samples as u32);
        for (i, &coef) in ch.coefs.iter().enumerate() {
            put_u16(&mut out, h + 0x10 + 2 * i, coef as u16);
        }
        put_u32(&mut out, h + 0x30, off as u32);
        put_u32(&mut out, h + 0x34, off as u32);
        put_u32(&mut out, h + 0x38, u32::from(s.loop_start.is_some()));
        put_u32(&mut out, h + 0x3C, if s.loop_start.is_some() { samples as u32 } else { 0xFFFF_FFFF });
        if let Some(ls) = s.loop_start {
            put_u32(&mut out, h + 0x40, ls as u32);
            put_u16(&mut out, h + 0x44, ch.loop_ps);
            put_u16(&mut out, h + 0x46, ch.loop_yn1 as u16);
            put_u16(&mut out, h + 0x48, ch.loop_yn2 as u16);
        }
        out[off..off + ch.data.len()].copy_from_slice(&ch.data);
    }
    // Standard IEEE CRC32 over the concatenated unpadded channel frames (matches shipped BWAV).
    let crc_data: Vec<u8> = enc.iter().flat_map(|c| c.data.iter().copied()).collect();
    put_u32(&mut out, 0x08, crc32(&crc_data));
    out
}

/// The prefetch copy a `BARS` archive keeps of a stream's opening: the same header flagged as
/// prefetch (`+0x0C` = 1), each channel's first `prefetch_samples`, and per channel the stream
/// file's data offset at `+0x30` beside this copy's own at `+0x34`.
pub fn prefetch(full: &[u8], prefetch_samples: usize) -> Vec<u8> {
    let n = u16_at(full, 0x0E) as usize;
    let bytes = prefetch_samples.div_ceil(crate::dsp::FRAME_SAMPLES) * 8;
    let data_start = align_up(0x10 + n * 0x4C, 0x40);
    let stride = align_up(bytes, 0x40);
    let mut out = vec![0u8; data_start + n * stride];
    out[..0x10 + n * 0x4C].copy_from_slice(&full[..0x10 + n * 0x4C]);
    put_u16(&mut out, 0x0C, 1);
    for c in 0..n {
        let h = 0x10 + c * 0x4C;
        let src = u32_at(full, h + 0x30) as usize;
        let total = u32_at(full, h + 0x08) as usize;
        put_u32(&mut out, h + 0x0C, prefetch_samples.min(total) as u32);
        let dst = data_start + c * stride;
        put_u32(&mut out, h + 0x34, dst as u32);
        let take = bytes.min(full.len() - src);
        out[dst..dst + take].copy_from_slice(&full[src..src + take]);
    }
    out
}

/// A copy of `bwav` (a stream or its prefetch) with every channel's frames zeroed, which decodes
/// to silence, and the CRC updated to match.
pub fn silence(bwav: &[u8]) -> Vec<u8> {
    let mut out = bwav.to_vec();
    let n = u16_at(bwav, 0x0E) as usize;
    let mut crc_len = 0;
    for c in 0..n {
        let h = 0x10 + c * 0x4C;
        let samples = u32_at(bwav, h + 0x08) as usize;
        let held = if u16_at(bwav, 0x0C) == 1 { u32_at(bwav, h + 0x0C) as usize } else { samples };
        let off = u32_at(bwav, h + 0x34) as usize;
        let bytes = (held.div_ceil(crate::dsp::FRAME_SAMPLES) * 8).min(out.len() - off);
        out[off..off + bytes].fill(0);
        crc_len += samples.div_ceil(crate::dsp::FRAME_SAMPLES) * 8;
    }
    put_u32(&mut out, 0x08, crc32(&vec![0u8; crc_len]));
    out
}

/// Convert a Wii `.brstm` into a 48 kHz Switch 2 `.bwav`.
pub fn brstm_to_bwav(brstm: &[u8]) -> Result<Vec<u8>> {
    Ok(build(&read_brstm(brstm)?.convert(48000)))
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
        assert_eq!(u32_at(&bwav, 0x10 + 0x04), 48000);
        assert_eq!(u32_at(&bwav, 0x10 + 0x08), 42);
        assert_eq!(u32_at(&bwav, 0x10 + 0x40), 21);
        assert_eq!(u32_at(&bwav, 0x10 + 0x30), 0xC0);
        let pre = prefetch(&bwav, 14);
        assert_eq!(u16_at(&pre, 0x0C), 1);
        assert_eq!(u32_at(&pre, 0x10 + 0x0C), 14);
        assert_eq!(u32_at(&pre, 0x5C + 0x30), u32_at(&bwav, 0x5C + 0x30));
        assert_eq!(&pre[0xC0..0xC8], &bwav[0xC0..0xC8]);
    }
}
