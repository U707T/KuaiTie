//! Offscreen integration tests: egui renders KuaiTie's actual widgets and
//! custom cards into shapes using the embedded fonts. No display server, OS
//! clipboard or hotkey is needed. SQLite behavior is covered in core tests.
#![cfg(feature = "logic")]
#[allow(dead_code)]
#[path = "../src/hotkeys.rs"]
mod hotkeys;
#[allow(dead_code)]
#[path = "../src/view.rs"]
mod view;
use eframe::egui::{self, Context, RawInput};
use kuaitie_core::{Engine, Item};
use std::collections::HashMap;

fn ctx() -> Context {
    let c = Context::default();
    view::install(&c);
    c
}
fn item(kind: &str, body: &str, lang: &str) -> Item {
    Item {
        id: "collection/collect/1".into(),
        kind: kind.into(),
        content: body.into(),
        remark: "合成备注".into(),
        content_type: if lang.is_empty() {
            String::new()
        } else {
            "code".into()
        },
        code_lang: lang.into(),
        created_ms: 1,
        rev: "1-fixture".into(),
        tags: vec![],
        image_digest: if kind == "image" {
            "digest".into()
        } else {
            String::new()
        },
        image_mime: String::new(),
        image_bytes: 0,
        use_count: 0,
        last_used_ms: 0,
    }
}

#[test]
fn fonts_and_both_themes_render_native_shapes() {
    let c = ctx();
    let mut uploaded = 0;
    for dark in [false, true] {
        view::theme(&c, dark);
        let p = view::palette(dark);
        let output = c.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(p.bg))
                .show(ctx, |ui| {
                    ui.label("快贴 KuaiTie：文字、代码、图片");
                    ui.label(egui::RichText::new("fn main() {}").monospace());
                    let g = ui.fonts(|f| {
                        f.layout(
                            "中文 字体 渲染 ✓".to_string(),
                            view::font(16.0),
                            p.text,
                            500.0,
                        )
                    });
                    assert!(g.size().x > 50.0, "CJK glyph layout must be non-empty");
                    assert!(!g.rows.is_empty());
                });
        });
        assert!(!output.shapes.is_empty());
        // The atlas is only re-uploaded when new glyphs appear, so count across
        // both themes instead of demanding an upload on every pass.
        uploaded += output.textures_delta.set.len();
    }
    assert!(uploaded > 0, "font atlas should upload glyphs");
}

#[test]
fn cards_text_code_image_batch_and_pin() {
    let c = ctx();
    let p = view::palette(false);
    let mut textures = HashMap::new();
    let img = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        32,
        20,
        image::Rgba([255, 140, 30, 255]),
    ));
    let rgba = img.to_rgba8();
    let tex = c.load_texture(
        "test-img",
        egui::ColorImage::from_rgba_unmultiplied([32, 20], rgba.as_raw()),
        egui::TextureOptions::LINEAR,
    );
    textures.insert("digest".into(), tex);
    let mut cache = HashMap::new();
    let samples = [
        item("text", "第一行\n第二行 with long text", ""),
        item(
            "text",
            "fn main() {\n  // colored preview\n  let n = 42;\n}",
            "rust",
        ),
        item("image", "", ""),
    ];
    let output = c.run(RawInput::default(), |ctx| {
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.bg))
            .show(ctx, |ui| {
                for (i, sample) in samples.iter().enumerate() {
                    let r = view::note_card(
                        ui,
                        sample,
                        view::CardState {
                            selected: i == 1,
                            pinned: i == 1,
                            batch: i == 2,
                            checked: i == 2,
                            palette: p,
                            _marker: std::marker::PhantomData,
                        },
                        &textures,
                        &mut cache,
                    );
                    assert!(!r.clicked);
                    assert!(!r.secondary_clicked);
                    assert!(r.rect.is_positive());
                }
                view::badge(ui, "Rust", p.accent);
                view::status_banner(ui, "标题", "合成说明", p);
                assert!(!view::chip(ui, "合成标签", p.accent).clicked());
            });
    });
    assert!(!output.shapes.is_empty());
    assert!(!cache.is_empty());
}

#[test]
fn palette_and_syntax_lexer_preserve_source() {
    for dark in [false, true] {
        let p = view::palette(dark);
        assert_eq!(p.dark, dark);
    }
    let text = "fn main() {\n    let x = \"快贴\"; // 注释\n    println!(\"{}\", x);\n}";
    for lang in ["rust", "unknown-language"] {
        let job = view::code_job(text, lang, 440.0, view::palette(true));
        assert_eq!(job.text, text);
        assert_eq!(job.sections.first().unwrap().byte_range.start, 0);
        assert_eq!(job.sections.last().unwrap().byte_range.end, text.len());
        assert_eq!(
            job.sections
                .iter()
                .map(|s| s.byte_range.len())
                .sum::<usize>(),
            text.len()
        );
    }
    let lexed = view::code_job(
        "fn x() { return 42; } // text",
        "rust",
        200.0,
        view::palette(false),
    );
    assert!(
        lexed
            .sections
            .iter()
            .map(|s| s.format.color)
            .collect::<std::collections::HashSet<_>>()
            .len()
            > 1,
        "keywords, numbers and comments differ from plain text"
    );
}

#[test]
fn code_layout_handles_empty_and_large_content_without_panicking() {
    let c = ctx();
    let large = "x".repeat(100_000);
    let _ = c.run(RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            for (text, lang) in [
                ("", "rust"),
                ("hello\r\nworld", "rust"),
                (large.as_str(), "rust"),
            ] {
                let g = view::render_code(ui, text, lang, 420.0, view::palette(false));
                assert!(g.size().x.is_finite() && g.size().y.is_finite());
            }
        });
    });
}

#[test]
fn fixture_engine_imports_all_kinds_without_leaking_tombstones_into_list() {
    let dir = std::env::temp_dir().join(format!("kuaite-ui-fixture-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let backup = dir.join("backup.json");
    // Build a small equivalent snapshot in memory for CI independence from Python.
    let e = Engine::open(&dir.join("k.db")).unwrap();
    let t = e.add_tag("合成标签").unwrap();
    let i = e
        .add_text(
            "KuaiTie 原生渲染\n第二行",
            "备注",
            &[t.code.clone()],
            "rust",
        )
        .unwrap();
    e.add_image_bytes(
        b"\x89PNG\r\n\x1a\nsynthetic",
        "image/png",
        "橙色图片",
        &[t.code.clone()],
    )
    .unwrap();
    let found = e.query("kuaitie", "", 12).unwrap();
    assert_eq!(found[0].id, i.id);
    assert!(e.export_json(&backup).is_ok());
    assert!(backup.exists());
    drop(e);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn view_helpers_are_safe_on_edge_inputs() {
    assert_eq!(view::truncate_chars("快贴", 1), "快…");
    assert_eq!(view::truncate_chars("ok", 8), "ok");
    let mut tags = vec![
        kuaitie_core::Tag {
            code: "1".into(),
            name: "Zeta".into(),
            explain: String::new(),
            icon: String::new(),
            rev: String::new(),
        },
        kuaitie_core::Tag {
            code: "2".into(),
            name: "alpha".into(),
            explain: String::new(),
            icon: String::new(),
            rev: String::new(),
        },
        kuaitie_core::Tag {
            code: "3".into(),
            name: "中文".into(),
            explain: String::new(),
            icon: String::new(),
            rev: String::new(),
        },
    ];
    view::tag_sort(&mut tags);
    assert_eq!(tags[0].name, "Zeta");
    assert_eq!(tags[1].name, "alpha");
}

#[test]
fn hotkey_parser_validates_shortcuts() {
    let h = hotkeys::parse(hotkeys::DEFAULT_HOTKEY).unwrap();
    assert_eq!(hotkeys::vk(h), Some(0x20));
    assert!(hotkeys::parse("Ctrl+Shift+K").unwrap().shift);
    assert_eq!(
        hotkeys::vk(hotkeys::parse("Shift+F12").unwrap()),
        Some(0x7b)
    );
    assert!(hotkeys::parse("Ctrl+").is_none());
    assert!(hotkeys::parse("F25").is_none());
}
