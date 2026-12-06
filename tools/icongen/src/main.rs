//! Rendert assets/formix.svg in PNGs und eine Windows-.ico (PNG-komprimiert).
//! Aufruf: cargo run --release -- <svg> <ausgabeordner>

use resvg::{tiny_skia, usvg};

fn render(tree: &usvg::Tree, size: u32) -> Vec<u8> {
    let mut pixmap = tiny_skia::Pixmap::new(size, size).unwrap();
    let scale = size as f32 / tree.size().width();
    resvg::render(tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    pixmap.encode_png().unwrap()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let svg = std::fs::read_to_string(&args[1]).expect("SVG lesen");
    let out = std::path::Path::new(&args[2]);
    let tree = usvg::Tree::from_str(&svg, &usvg::Options::default()).expect("SVG parsen");

    const SIZES: [u32; 8] = [16, 20, 24, 32, 40, 48, 64, 256];
    let pngs: Vec<Vec<u8>> = SIZES.iter().map(|&s| render(&tree, s)).collect();

    let mut ico = Vec::new();
    ico.extend_from_slice(&[0, 0, 1, 0]);
    ico.extend_from_slice(&(SIZES.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * SIZES.len() as u32;
    for (s, png) in SIZES.iter().zip(&pngs) {
        let dim = if *s >= 256 { 0 } else { *s as u8 };
        ico.extend_from_slice(&[dim, dim, 0, 0]);
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&32u16.to_le_bytes());
        ico.extend_from_slice(&(png.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for png in &pngs {
        ico.extend_from_slice(png);
    }
    std::fs::write(out.join("formix.ico"), ico).unwrap();
    std::fs::write(out.join("formix-256.png"), render(&tree, 256)).unwrap();
    std::fs::write(out.join("formix-512.png"), render(&tree, 512)).unwrap();
    println!("ok");
}
