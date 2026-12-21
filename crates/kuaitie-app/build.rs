// Build-time conversion only; no Rust toolchain is installed by this script.
use std::fs::File;
use std::io::Write;
use std::path::Path;

fn main() {
    // `rerun-if-changed` paths are resolved against the package root
    // (crates/kuaitie-app), so the shared brand asset needs two `..` steps.
    println!("cargo:rerun-if-changed=../../assets/kuaitie.png");
    println!("cargo:rerun-if-changed=build.rs");
    let out = std::env::var("OUT_DIR").expect("OUT_DIR");
    let input = File::open("../../assets/kuaitie.png").expect("brand icon");
    let mut decoder = png::Decoder::new(std::io::BufReader::new(input));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().expect("valid PNG");
    let mut rgba = vec![0; reader.output_buffer_size() as usize];
    let info = reader.next_frame(&mut rgba).expect("RGBA pixels");
    // eframe::icon_data::from_png_bytes decodes the same PNG to straight
    // (non-premultiplied) RGBA8, so this validation guards that exact layout.
    assert_eq!(info.color_type, png::ColorType::Rgba);
    assert_eq!(info.bit_depth, png::BitDepth::Eight);
    rgba.truncate(info.buffer_size());
    assert_eq!(rgba.len(), (info.width * info.height * 4) as usize);
    assert!(info.width > 0 && info.height > 0, "icon must not be empty");
    let mut f = File::create(Path::new(&out).join("icon.rgba")).expect("icon output");
    f.write_all(&rgba).expect("icon bytes");
    println!("cargo:rustc-env=KUAITE_ICON_W={}", info.width);
    println!("cargo:rustc-env=KUAITE_ICON_H={}", info.height);
}
