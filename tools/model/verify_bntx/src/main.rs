use mkwtrack::bntx;
use std::path::Path;

fn main() {
    let mod_dir = std::env::args().nth(1).expect("usage: verify-bntx <mod_dir>");
    let root = Path::new(&mod_dir);
    let tex_dir = root.join("Tex");
    let mut files: Vec<String> = std::fs::read_dir(&tex_dir)
        .expect("read Tex/")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".bntx.zs"))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no .bntx.zs files in {}", tex_dir.display());

    let mut passed = 0usize;
    for f in &files {
        let name = f.strip_suffix(".bntx.zs").unwrap();
        let path = tex_dir.join(f);
        let raw = mkwtrack::io::read_file(&path).unwrap_or_else(|e| panic!("{f}: read failed: {e}"));
        let textures = bntx::parse(&raw).unwrap_or_else(|e| panic!("{f}: parse failed: {e}"));
        assert_eq!(textures.len(), 1, "{f}: expected 1 texture");
        let t = &textures[0];
        assert!(t.orin, "{f}: expected Ounc/Orin layout");
        assert_eq!(t.name, name, "{f}: internal BRTI name mismatch");

        let full = bntx::decode(&raw, t, 4096).unwrap_or_else(|e| panic!("{f}: decode full failed: {e}"));
        assert_eq!((full.width, full.height), (t.width, t.height));
        assert_eq!(full.rgba.len(), (full.width * full.height * 4) as usize);

        let small = bntx::decode(&raw, t, 64).unwrap_or_else(|e| panic!("{f}: decode mip failed: {e}"));
        assert!(small.width <= 64 && small.height <= 64);

        // Also test bntx::load directly via romfs root
        let via_load = bntx::load(root, name, 4096).unwrap_or_else(|e| panic!("{f}: bntx::load failed: {e}"));
        assert_eq!(via_load.rgba, full.rgba);
        passed += 1;
    }
    println!("mkwtrack verified {passed}/{} BNTX textures in {}", files.len(), tex_dir.display());
}
