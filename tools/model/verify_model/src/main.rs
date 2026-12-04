use std::path::Path;

fn main() {
    let paths: Vec<String> = std::env::args().skip(1).collect();
    assert!(!paths.is_empty(), "usage: verify-model FILE.bfres.zs...");
    for p in &paths {
        let raw = mkwtrack::io::read_file(Path::new(p)).unwrap_or_else(|e| panic!("{p}: read failed: {e}"));
        let m = mkwtrack::bfres::load_model(&raw).unwrap_or_else(|e| panic!("{p}: parse failed: {e}"));
        let verts: usize = m.parts.iter().map(|x| x.positions.len()).sum();
        println!("{p}: {} parts, {verts} vertices, min {:?}, max {:?}", m.parts.len(), m.min, m.max);
    }
}
