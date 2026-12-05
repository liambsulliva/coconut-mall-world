//! Mario Kart Wii `course.kmp`: start points, routes, checkpoints and object placements.

use std::collections::BTreeMap;

/// Entry size and big-endian layout of each section with known rows, with each field's name
/// and value count.
const ENTRY: &[(&str, usize, &str, &[(&str, usize)])] = &[
    ("KTPT", 0x1C, "3f3fhh", &[("pos", 3), ("rot", 3), ("id", 1), ("unk", 1)]),
    ("ENPT", 0x14, "3ffHBB", &[("pos", 3), ("width", 1), ("setting1", 1), ("setting2", 1), ("unk", 1)]),
    ("ITPT", 0x14, "3ffhh", &[("pos", 3), ("width", 1), ("setting1", 1), ("setting2", 1)]),
    ("CKPT", 0x14, "2f2f4B", &[("left", 2), ("right", 2), ("respawn", 1), ("type", 1), ("prev", 1), ("next", 1)]),
    (
        "GOBJ",
        0x3C,
        "HH3f3f3fH8HH",
        &[("id", 1), ("unk", 1), ("pos", 3), ("rot", 3), ("scale", 3), ("route", 1), ("settings", 8), ("flags", 1)],
    ),
    ("JGPT", 0x1C, "3f3fhh", &[("pos", 3), ("rot", 3), ("id", 1), ("range", 1)]),
    ("ENPH", 0x10, "BB6B6BBB", PATH),
    ("ITPH", 0x10, "BB6B6BBB", PATH),
    ("CKPH", 0x10, "BB6B6BBB", PATH),
];

const PATH: &[(&str, usize)] = &[("start", 1), ("length", 1), ("prev", 6), ("next", 6), ("flags", 1), ("unk", 1)];

/// One row: each field's values, in the file's order.
pub type Row = BTreeMap<&'static str, Vec<f64>>;

#[derive(Debug)]
pub enum Section {
    Rows(Vec<Row>),
    /// A section this reader has no layout for, by its entry count.
    Count(u16),
}

#[derive(Debug)]
pub struct Kmp {
    pub sections: Vec<(String, Section)>,
}

impl Kmp {
    pub fn rows(&self, magic: &str) -> &[Row] {
        match self.sections.iter().find(|(m, _)| m == magic) {
            Some((_, Section::Rows(r))) => r,
            _ => &[],
        }
    }

    /// The first start point (KTPT), which the start line sits on.
    pub fn start(&self) -> Option<[f64; 3]> {
        self.rows("KTPT").first().map(|r| vec3(r, "pos"))
    }
}

pub fn vec3(row: &Row, key: &str) -> [f64; 3] {
    let v = &row[key];
    [v[0], v[1], v[2]]
}

fn be<const N: usize>(d: &[u8], o: usize) -> Result<[u8; N], String> {
    d.get(o..o + N).map(|s| s.try_into().unwrap()).ok_or_else(|| format!("KMP: read past the end at {o:#x}"))
}

fn values(d: &[u8], mut o: usize, layout: &str) -> Result<Vec<f64>, String> {
    let mut out = vec![];
    let mut count = 0usize;
    for c in layout.chars() {
        if let Some(n) = c.to_digit(10) {
            count = count * 10 + n as usize;
            continue;
        }
        for _ in 0..count.max(1) {
            let (v, size) = match c {
                'f' => (f32::from_be_bytes(be(d, o)?) as f64, 4),
                'h' => (i16::from_be_bytes(be(d, o)?) as f64, 2),
                'H' => (u16::from_be_bytes(be(d, o)?) as f64, 2),
                'B' => (be::<1>(d, o)?[0] as f64, 1),
                _ => unreachable!("layout {layout}"),
            };
            out.push(v);
            o += size;
        }
        count = 0;
    }
    Ok(out)
}

pub fn parse(d: &[u8]) -> Result<Kmp, String> {
    if d.get(..4) != Some(b"RKMD") {
        return Err("not a KMP file".into());
    }
    let count = u16::from_be_bytes(be(d, 8)?);
    let header = u16::from_be_bytes(be(d, 10)?) as usize;
    let mut sections = vec![];
    for i in 0..count as usize {
        let off = header + u32::from_be_bytes(be(d, 0x10 + i * 4)?) as usize;
        let magic = String::from_utf8_lossy(&be::<4>(d, off)?).into_owned();
        let n = u16::from_be_bytes(be(d, off + 4)?);
        let Some(&(_, size, layout, names)) = ENTRY.iter().find(|e| e.0 == magic) else {
            sections.push((magic, Section::Count(n)));
            continue;
        };
        let mut rows = vec![];
        for j in 0..n as usize {
            let vals = values(d, off + 8 + j * size, layout)?;
            let mut rest = &vals[..];
            let mut row = Row::new();
            for &(name, len) in names {
                let (head, tail) = rest.split_at(len);
                row.insert(name, head.to_vec());
                rest = tail;
            }
            rows.push(row);
        }
        sections.push((magic, Section::Rows(rows)));
    }
    Ok(Kmp { sections })
}

/// Parse `POTI` (object route point lists) from a KMP file.
pub fn parse_poti(d: &[u8]) -> Result<Vec<Vec<[f64; 3]>>, String> {
    if d.get(..4) != Some(b"RKMD") {
        return Err("not a KMP file".into());
    }
    let count = u16::from_be_bytes(be(d, 8)?);
    let header = u16::from_be_bytes(be(d, 10)?) as usize;
    for i in 0..count as usize {
        let off = header + u32::from_be_bytes(be(d, 0x10 + i * 4)?) as usize;
        if &be::<4>(d, off)? != b"POTI" {
            continue;
        }
        let n_routes = u16::from_be_bytes(be(d, off + 4)?) as usize;
        let mut cur = off + 8;
        let mut routes = Vec::with_capacity(n_routes);
        for _ in 0..n_routes {
            let n_pts = u16::from_be_bytes(be(d, cur)?) as usize;
            cur += 4;
            let mut pts = Vec::with_capacity(n_pts);
            for _ in 0..n_pts {
                let x = f32::from_be_bytes(be(d, cur)?) as f64;
                let y = f32::from_be_bytes(be(d, cur + 4)?) as f64;
                let z = f32::from_be_bytes(be(d, cur + 8)?) as f64;
                pts.push([x, y, z]);
                cur += 16;
            }
            routes.push(pts);
        }
        return Ok(routes);
    }
    Ok(vec![])
}

/// Per-axis min and max of a point set.
pub fn extents(points: impl IntoIterator<Item = [f64; 3]>) -> ([f64; 3], [f64; 3]) {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for p in points {
        for i in 0..3 {
            lo[i] = lo[i].min(p[i]);
            hi[i] = hi[i].max(p[i]);
        }
    }
    (lo, hi)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A KMP with one start point, two enemy points and an unknown section.
    pub fn sample() -> Vec<u8> {
        let mut d = vec![0u8; 0x10];
        d[..4].copy_from_slice(b"RKMD");
        d[8..10].copy_from_slice(&4u16.to_be_bytes());
        d[10..12].copy_from_slice(&0x20u16.to_be_bytes());
        let sections = {
            let mut s = vec![];
            let mut ktpt = b"KTPT\x00\x01\x00\x00".to_vec();
            for v in [10.0f32, 20.0, -30.0, 0.0, 90.0, 0.0] {
                ktpt.extend(v.to_be_bytes());
            }
            ktpt.extend((-1i16).to_be_bytes());
            ktpt.extend(0i16.to_be_bytes());
            s.push(ktpt);
            let mut enpt = b"ENPT\x00\x02\x00\x00".to_vec();
            for (x, y, z) in [(1.0f32, 2.0, 3.0), (-4.0, 5.0, 6.5)] {
                for v in [x, y, z, 12.0] {
                    enpt.extend(v.to_be_bytes());
                }
                enpt.extend(7u16.to_be_bytes());
                enpt.extend([1, 2]);
            }
            s.push(enpt);
            let mut ckpt = b"CKPT\x00\x01\x00\x00".to_vec();
            for v in [1.0f32, 2.0, 3.0, 4.0] {
                ckpt.extend(v.to_be_bytes());
            }
            ckpt.extend([5, 0, 0xFF, 1]);
            s.push(ckpt);
            s.push(b"AREA\x00\x04\x00\x00".to_vec());
            s
        };
        let mut body: Vec<u8> = vec![];
        let mut offs = vec![];
        for s in &sections {
            offs.push(body.len() as u32);
            body.extend(s);
        }
        for o in offs {
            d.extend(o.to_be_bytes());
        }
        d.extend(body);
        d
    }

    #[test]
    fn parses_rows_and_counts() {
        let k = parse(&sample()).unwrap();
        assert_eq!(k.start(), Some([10.0, 20.0, -30.0]));
        assert_eq!(k.rows("KTPT")[0]["id"], [-1.0]);
        let enpt = k.rows("ENPT");
        assert_eq!(enpt.len(), 2);
        assert_eq!(enpt[1]["width"], [12.0]);
        assert_eq!(enpt[1]["setting1"], [7.0]);
        assert_eq!(enpt[1]["unk"], [2.0]);
        let ckpt = &k.rows("CKPT")[0];
        assert_eq!((&ckpt["right"], &ckpt["prev"], &ckpt["next"]), (&vec![3.0, 4.0], &vec![255.0], &vec![1.0]));
        assert!(matches!(k.sections[3], (ref m, Section::Count(4)) if m == "AREA"));
        let (lo, hi) = extents(enpt.iter().map(|r| vec3(r, "pos")));
        assert_eq!((lo, hi), ([-4.0, 2.0, 3.0], [1.0, 5.0, 6.5]));
        assert!(parse(b"nope").is_err());
    }
}
