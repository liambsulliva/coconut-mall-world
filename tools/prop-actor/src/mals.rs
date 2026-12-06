//! Message archives, `Mals/<lang>/*.msarc`: SARCs of little-endian UTF-16 MSBTs. `rewrite`
//! sets chosen entries' text and keeps every other byte as shipped.

use std::collections::BTreeMap;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn u16_(d: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([d[o], d[o + 1]])
}

fn u32_(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(d[o..o + 4].try_into().unwrap())
}

fn put32(d: &mut [u8], o: usize, v: u32) {
    d[o..o + 4].copy_from_slice(&v.to_le_bytes())
}

fn align(v: usize, a: usize) -> usize {
    v.div_ceil(a) * a
}

/// A SARC with its header, node table and name table kept as bytes, and each file's data.
pub struct Sarc {
    head: Vec<u8>,
    nodes: usize,
    pub count: usize,
    pub files: Vec<Vec<u8>>,
    align: usize,
}

impl Sarc {
    pub fn parse(d: &[u8]) -> Result<Sarc> {
        if &d[0..4] != b"SARC" || u16_(d, 6) != 0xFEFF {
            return Err("not a little-endian SARC".into());
        }
        let data_off = u32_(d, 0x0C) as usize;
        let sfat = u16_(d, 4) as usize;
        let count = u16_(d, sfat + 6) as usize;
        let nodes = sfat + u16_(d, sfat + 4) as usize;
        let files: Vec<Vec<u8>> = (0..count)
            .map(|i| d[data_off + u32_(d, nodes + 16 * i + 8) as usize..data_off + u32_(d, nodes + 16 * i + 12) as usize].to_vec())
            .collect();
        // The alignment that places every file where the original put it.
        let fits = |a: usize| {
            let mut at = 0;
            (0..count).all(|i| {
                let ok = u32_(d, nodes + 16 * i + 8) as usize == align(at, a);
                at = u32_(d, nodes + 16 * i + 12) as usize;
                ok
            })
        };
        let a = [0x2000, 0x1000, 0x800, 0x400, 0x200, 0x100, 0x80, 0x40, 0x20, 0x10, 8, 4, 1].into_iter().find(|&a| fits(a)).ok_or("no alignment fits")?;
        Ok(Sarc { head: d[..data_off].to_vec(), nodes, count, files, align: a })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = self.head.clone();
        let data_off = out.len();
        let mut at = 0;
        for (i, f) in self.files.iter().enumerate() {
            let start = align(at, self.align);
            out.resize(data_off + start, 0);
            out.extend_from_slice(f);
            put32(&mut out, self.nodes + 16 * i + 8, start as u32);
            put32(&mut out, self.nodes + 16 * i + 12, (start + f.len()) as u32);
            at = start + f.len();
        }
        let len = out.len() as u32;
        put32(&mut out, 8, len);
        out
    }

    pub fn name(&self, i: usize) -> String {
        let h = &self.head;
        let attr = u32_(h, self.nodes + 16 * i + 4);
        let sfnt = self.nodes + 16 * self.count;
        let o = sfnt + 8 + 4 * (attr & 0xFFFF) as usize;
        let end = h[o..].iter().position(|&b| b == 0).map_or(h.len(), |e| o + e);
        String::from_utf8_lossy(&h[o..end]).into_owned()
    }
}

/// An MSBT's header and its sections in order, as (magic, data).
pub struct Msbt {
    head: Vec<u8>,
    sections: Vec<([u8; 4], Vec<u8>)>,
}

impl Msbt {
    pub fn parse(d: &[u8]) -> Result<Msbt> {
        if d.len() < 0x20 || &d[0..8] != b"MsgStdBn" || u16_(d, 8) != 0xFEFF || d[0x0C] != 1 {
            return Err("not a little-endian UTF-16 MSBT".into());
        }
        let n = u16_(d, 0x0E) as usize;
        let mut sections = vec![];
        let mut o = 0x20;
        for _ in 0..n {
            let size = u32_(d, o + 4) as usize;
            sections.push((d[o..o + 4].try_into()?, d[o + 0x10..o + 0x10 + size].to_vec()));
            o = align(o + 0x10 + size, 16);
        }
        Ok(Msbt { head: d[..0x20].to_vec(), sections })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = self.head.clone();
        for (magic, data) in &self.sections {
            out.extend_from_slice(magic);
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&[0; 8]);
            out.extend_from_slice(data);
            out.resize(align(out.len(), 16), 0xAB);
        }
        let len = out.len() as u32;
        put32(&mut out, 0x12, len);
        out
    }

    fn section(&self, magic: &[u8; 4]) -> Option<usize> {
        self.sections.iter().position(|(m, _)| m == magic)
    }

    /// Label name to string index.
    pub fn labels(&self) -> BTreeMap<String, usize> {
        let mut out = BTreeMap::new();
        let Some(s) = self.section(b"LBL1") else { return out };
        let d = &self.sections[s].1;
        for b in 0..u32_(d, 0) as usize {
            let (n, mut o) = (u32_(d, 4 + 8 * b) as usize, u32_(d, 8 + 8 * b) as usize);
            for _ in 0..n {
                let len = d[o] as usize;
                let name = String::from_utf8_lossy(&d[o + 1..o + 1 + len]).into_owned();
                out.insert(name, u32_(d, o + 1 + len) as usize);
                o += 1 + len + 4;
            }
        }
        out
    }

    /// Each string's UTF-16 units, without its terminator.
    pub fn texts(&self) -> Vec<Vec<u16>> {
        let Some(s) = self.section(b"TXT2") else { return vec![] };
        let d = &self.sections[s].1;
        let n = u32_(d, 0) as usize;
        (0..n)
            .map(|i| {
                let start = u32_(d, 4 + 4 * i) as usize;
                let end = if i + 1 < n { u32_(d, 8 + 4 * i) as usize } else { d.len() };
                let mut units: Vec<u16> = d[start..end].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                if units.last() == Some(&0) {
                    units.pop();
                }
                units
            })
            .collect()
    }

    fn set_texts(&mut self, texts: &[Vec<u16>]) {
        let s = self.section(b"TXT2").unwrap();
        let mut d = (texts.len() as u32).to_le_bytes().to_vec();
        let mut at = 4 + 4 * texts.len();
        let mut body = vec![];
        for t in texts {
            d.extend_from_slice(&(at as u32).to_le_bytes());
            for u in t.iter().chain([&0]) {
                body.extend_from_slice(&u.to_le_bytes());
            }
            at = 4 + 4 * texts.len() + body.len();
        }
        d.extend(body);
        self.sections[s].1 = d;
    }
}

/// Text with control tags shown as `<group.type>`.
pub fn show(units: &[u16]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < units.len() {
        match units[i] {
            0x0E if i + 3 < units.len() => {
                out += &format!("<{}.{}>", units[i + 1], units[i + 2]);
                i += 4 + units[i + 3] as usize / 2;
            }
            0x0F if i + 2 < units.len() => {
                out += &format!("</{}.{}>", units[i + 1], units[i + 2]);
                i += 3;
            }
            u => {
                out.push(char::from_u32(u as u32).unwrap_or('?'));
                i += 1;
            }
        }
    }
    out
}

/// How many leading units of `t` are control tags, such as the condensed-font tag in front of
/// the `(adjust)` names.
fn leading_tags(t: &[u16]) -> usize {
    let mut tags = 0;
    while t.get(tags) == Some(&0x0E) && tags + 3 < t.len() {
        tags += 4 + t[tags + 3] as usize / 2;
    }
    tags.min(t.len())
}

/// Every labelled entry of a message archive as (MSBT file, label, text with tags shown).
pub fn entries(raw: &[u8]) -> Result<Vec<(String, String, String)>> {
    let sarc = Sarc::parse(raw)?;
    let mut out = vec![];
    for i in 0..sarc.count {
        let Ok(m) = Msbt::parse(&sarc.files[i]) else { continue };
        let texts = m.texts();
        for (label, &ti) in &m.labels() {
            out.push((sarc.name(i), label.clone(), show(&texts[ti])));
        }
    }
    Ok(out)
}

/// `raw` with each entry labelled in `labels` reading `text` after its leading control tags,
/// and how many entries changed; `None` when none did. Every other file, section and entry
/// keeps its bytes, which is checked by reading the result back.
pub fn rewrite(raw: &[u8], labels: &[&str], text: &str) -> Result<Option<(Vec<u8>, usize)>> {
    let new: Vec<u16> = text.encode_utf16().collect();
    let mut sarc = Sarc::parse(raw)?;
    if sarc.to_bytes() != raw {
        return Err("rebuilding the archive unchanged doesn't give back the same bytes".into());
    }
    let mut changed: Vec<(usize, Vec<Vec<u16>>)> = vec![];
    let mut count = 0;
    for i in 0..sarc.count {
        let Ok(mut m) = Msbt::parse(&sarc.files[i]) else { continue };
        if m.to_bytes() != sarc.files[i] {
            return Err(format!("{}: rebuilding unchanged doesn't give back the same bytes", sarc.name(i)).into());
        }
        let mut texts = m.texts();
        let mut hit = false;
        for (label, &ti) in &m.labels() {
            let want: Vec<u16> = texts[ti][..leading_tags(&texts[ti])].iter().chain(&new).copied().collect();
            if labels.contains(&label.as_str()) && texts[ti] != want {
                texts[ti] = want;
                count += 1;
                hit = true;
            }
        }
        if hit {
            m.set_texts(&texts);
            sarc.files[i] = m.to_bytes();
            changed.push((i, texts));
        }
    }
    if changed.is_empty() {
        return Ok(None);
    }
    let bytes = sarc.to_bytes();
    let (back, orig) = (Sarc::parse(&bytes)?, Sarc::parse(raw)?);
    for i in 0..orig.count {
        if back.name(i) != orig.name(i) {
            return Err(format!("file {i} renamed").into());
        }
        match changed.iter().find(|c| c.0 == i) {
            None if back.files[i] != orig.files[i] => return Err(format!("{}: changed unexpectedly", orig.name(i)).into()),
            None => {}
            Some((_, texts)) => {
                let (a, b) = (Msbt::parse(&back.files[i])?, Msbt::parse(&orig.files[i])?);
                if a.texts() != *texts || a.labels() != b.labels() {
                    return Err(format!("{}: reads back wrong", orig.name(i)).into());
                }
                for (s, ((ma, da), (mb, db))) in a.sections.iter().zip(&b.sections).enumerate() {
                    if ma != mb || (ma != b"TXT2" && da != db) {
                        return Err(format!("{}: section {s} differs", orig.name(i)).into());
                    }
                }
            }
        }
    }
    Ok(Some((bytes, count)))
}
