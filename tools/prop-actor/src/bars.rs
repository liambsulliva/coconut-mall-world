//! `BARS` sound archives: a CRC32-sorted table of `AMTA` metadata + `BWAV` prefetch pairs.

use crate::le::{put_f32, put_u32, u16_at, u32_at};
use std::error::Error;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub struct Entry {
    pub hash: u32,
    pub amta: usize,
    pub bwav: usize,
}

pub fn entries(d: &[u8]) -> Result<Vec<Entry>> {
    if d.get(..4) != Some(b"BARS") {
        return Err("not a BARS file".into());
    }
    let n = u32_at(d, 0x0C) as usize;
    let pairs = 0x10 + 4 * n;
    Ok((0..n)
        .map(|i| Entry { hash: u32_at(d, 0x10 + 4 * i), amta: u32_at(d, pairs + 8 * i) as usize, bwav: u32_at(d, pairs + 8 * i + 4) as usize })
        .collect())
}

/// `inspect bars FILE NAME`: header fields and hex of every entry whose AMTA names NAME.
pub fn inspect(d: &[u8], name: &str) -> Result<()> {
    let es = entries(d)?;
    println!("BARS size={:#x} ver={:#06x} entries={}", u32_at(d, 4), u16_at(d, 0x0A), es.len());
    let mut sorted: Vec<usize> = es.iter().flat_map(|e| [e.amta, e.bwav]).filter(|&o| o != 0xFFFF_FFFF).collect();
    sorted.push(d.len());
    sorted.sort();
    let next = |o: usize| *sorted.iter().find(|&&s| s > o).unwrap();
    for e in &es {
        let amta = &d[e.amta..next(e.amta)];
        let want = format!("{name}\0");
        if !amta.windows(want.len()).any(|w| w == want.as_bytes()) {
            continue;
        }
        println!("== hash {:08x} amta {:#x} (len {:#x}) bwav {:#x} (len {:#x})", e.hash, e.amta, amta.len(), e.bwav, if e.bwav == 0xFFFF_FFFF { 0 } else { next(e.bwav) - e.bwav });
        hex(amta, e.amta);
        if e.bwav != 0xFFFF_FFFF {
            hex(&d[e.bwav..(e.bwav + 0x100).min(next(e.bwav))], e.bwav);
        }
    }
    Ok(())
}

fn hex(b: &[u8], base: usize) {
    for (i, row) in b.chunks(16).enumerate() {
        let h: Vec<String> = row.iter().map(|x| format!("{x:02x}")).collect();
        let a: String = row.iter().map(|&x| if (0x20..0x7f).contains(&x) { x as char } else { '.' }).collect();
        println!("{:08x}: {:<48} {a}", base + 16 * i, h.join(" "));
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// The entry whose AMTA names `name` (its own name and markers sit in the AMTA string table).
fn entry_for<'a>(d: &[u8], es: &'a [Entry], name: &str) -> Result<&'a Entry> {
    let want = format!("{name}\0");
    let mut ends: Vec<usize> = es.iter().flat_map(|e| [e.amta, e.bwav]).filter(|&o| o != 0xFFFF_FFFF).collect();
    ends.push(d.len());
    ends.sort();
    es.iter()
        .find(|e| {
            let end = *ends.iter().find(|&&s| s > e.amta).unwrap();
            find(&d[e.amta..end], want.as_bytes()).is_some()
        })
        .ok_or_else(|| format!("BARS has no AMTA for {name}").into())
}

/// The vanilla prefetch BWAV for `name`.
pub fn prefetch_of<'a>(d: &'a [u8], name: &str) -> Result<&'a [u8]> {
    let es = entries(d)?;
    let e = entry_for(d, &es, name)?;
    let end = es.iter().flat_map(|x| [x.amta, x.bwav]).filter(|&o| o > e.bwav && o != 0xFFFF_FFFF).min().unwrap_or(d.len());
    Ok(&d[e.bwav..end])
}

/// Overwrite `name`'s prefetch BWAV in place, zero-padding a shorter one so nothing else moves.
pub fn replace_prefetch(d: &mut [u8], name: &str, prefetch: &[u8]) -> Result<()> {
    let old = prefetch_of(d, name)?;
    let (off, len) = (old.as_ptr() as usize - d.as_ptr() as usize, old.len());
    if len < prefetch.len() {
        return Err(format!("{name}: prefetch grew from {len:#x} to {:#x} bytes", prefetch.len()).into());
    }
    d[off..off + len].fill(0);
    d[off..off + prefetch.len()].copy_from_slice(prefetch);
    Ok(())
}

/// Point `name`'s AMTA at a replacement stream of `samples` samples looping from `loop_start`,
/// and swap in its prefetch copy (same size as the vanilla one, so nothing else moves).
///
/// The MINF music info holds the loop points, the tempo, a beat grid and bar grid in sample
/// positions and the transition markers; the MARK section repeats the markers. Positions scale
/// with the stream length, so transitions keep their relative place in the new track.
pub fn patch_stream(d: &mut [u8], name: &str, samples: u32, loop_start: Option<u32>, prefetch: &[u8]) -> Result<()> {
    let es = entries(d)?;
    let e = entry_for(d, &es, name)?;
    let amta = e.amta;
    replace_prefetch(d, name, prefetch)?;

    let size = u32_at(d, amta + 8) as usize;
    let end = amta + size;
    let minf = amta + find(&d[amta..end], b"MINF").ok_or("AMTA has no MINF")?;
    let old_len = u32_at(d, minf + 0x1C).max(1);
    let f = samples as f64 / old_len as f64;
    let scale = |d: &mut [u8], o: usize| -> Result<()> {
        if o + 4 > end {
            return Err(format!("{name}: AMTA position at {o:#x} lies past its end {end:#x}").into());
        }
        let v = u32_at(d, o);
        if v != 0xFFFF_FFFF {
            put_u32(d, o, ((v as f64 * f).round() as u32).min(samples));
        }
        Ok(())
    };
    put_u32(d, minf + 0x18, loop_start.unwrap_or(0));
    put_u32(d, minf + 0x1C, samples);
    scale(d, minf + 0x20)?; // first downbeat, after any pickup
    let bpm = f32::from_le_bytes(d[minf + 0x24..minf + 0x28].try_into().unwrap()) / f as f32;
    put_f32(d, minf + 0x24, bpm);

    // MINF+0x38 holds three offsets, each relative to its own field (0 = absent): the beat grid
    // (u16 count, then sample and beat-in-bar pairs, its tempo 8 bytes before), the bar grid
    // (u16 count, then sample positions) and the markers (u32 count, name pairs, then rows
    // ending in a sample position).
    let [beats, bars, marks] = [0, 1, 2].map(|i| {
        let field = minf + 0x38 + 4 * i;
        match u32_at(d, field) {
            0 => None,
            o => Some(field + o as usize),
        }
    });
    if let Some(beats) = beats {
        put_f32(d, beats - 8, bpm);
        for i in 0..u16_at(d, beats) as usize {
            scale(d, beats + 4 + 8 * i)?;
        }
    }
    if let Some(bars) = bars {
        for i in 0..u16_at(d, bars) as usize {
            scale(d, bars + 4 + 4 * i)?;
        }
    }
    if let Some(marks) = marks {
        let count = u32_at(d, marks) as usize;
        let rows = marks + 4 + 8 * count;
        for i in 0..count {
            scale(d, rows + 12 * i + 8)?;
        }
    }

    let mark = amta + u32_at(d, amta + 0x14) as usize;
    if mark != amta {
        for i in 0..u32_at(d, mark) as usize {
            let row = mark + 4 + 16 * i;
            scale(d, row + 8)?;
            scale(d, row + 12)?;
        }
    }
    Ok(())
}
