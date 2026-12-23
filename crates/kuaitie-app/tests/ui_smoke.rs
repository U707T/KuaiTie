//! Offscreen integration tests: egui renders KuaiTie's actual widgets and
//! custom cards into shapes using the embedded fonts. No display server, OS
//! clipboard or hotkey is needed. SQLite behavior is covered in core tests.
//!
//! These tests inspect the *painted* output (text runs and textured meshes),
//! not just "some shape exists": a card that silently stops drawing its body,
//! its remark or its pin badge fails the suite instead of passing because the
//! panel background happened to be non-empty.
//!
//! Coverage note: the floating tag palette (`ui.rs` quick surface: 8-column
//! grid, 展开/收起, Tab cycling, Esc) is state-machine code in `ui.rs`, which
//! this `logic`-only test target does not compile. It is verified manually (see
//! docs/VERIFICATION.md) and must not be claimed as covered here.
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

/// Every string egui actually laid out for painting, including shapes grouped
/// in `Shape::Vec`. Comparing this list is what proves a widget rendered its
/// content instead of merely allocating space.
fn painted_text(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
    fn walk(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
        match shape {
            egui::epaint::Shape::Text(text) => out.push(text.galley.text().to_owned()),
            egui::epaint::Shape::Vec(inner) => {
                for nested in inner {
                    walk(nested, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for clipped in shapes {
        walk(&clipped.shape, &mut out);
    }
    out
}

/// True when at least one textured mesh was emitted (image cards) rather than
/// only rects and text.
fn has_textured_mesh(shapes: &[egui::epaint::ClippedShape]) -> bool {
    fn walk(shape: &egui::epaint::Shape) -> bool {
        match shape {
            egui::epaint::Shape::Mesh(_) => true,
            egui::epaint::Shape::Vec(inner) => inner.iter().any(walk),
            _ => false,
        }
    }
    shapes.iter().any(|clipped| walk(&clipped.shape))
}

#[test]
fn fonts_and_both_themes_render_cjk_text() {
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
        let texts = painted_text(&output.shapes);
        assert!(
            texts.iter().any(|t| t.contains("快贴 KuaiTie")),
            "the CJK label must be painted, got {texts:?}"
        );
        // The atlas is only re-uploaded when new glyphs appear, so count across
        // both themes instead of demanding an upload on every pass.
        uploaded += output.textures_delta.set.len();
    }
    assert!(uploaded > 0, "font atlas should upload glyphs");
}

#[test]
fn cards_paint_body_remark_pin_badge_and_image_texture() {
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
    let texts = painted_text(&output.shapes);
    assert!(
        texts.iter().any(|t| t.contains("第一行")),
        "the text card must paint its body, got {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t.contains("fn main()")),
        "the code card must paint its body, got {texts:?}"
    );
    assert!(
        texts.iter().filter(|t| t.contains("合成备注")).count() >= 3,
        "every card with a remark must paint it, got {texts:?}"
    );
    assert_eq!(
        texts.iter().filter(|t| t.trim() == "置顶").count(),
        1,
        "only the pinned card may paint the pin badge, got {texts:?}"
    );
    for expected in ["Rust", "合成标签", "标题", "合成说明"] {
        assert!(
            texts.iter().any(|t| t.contains(expected)),
            "expected painted text {expected:?}, got {texts:?}"
        );
    }
    assert!(
        has_textured_mesh(&output.shapes),
        "the image card must paint its texture, not a placeholder"
    );
    assert!(!cache.is_empty(), "code previews must be cached");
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

/// Imports a backup that carries both tombstone shapes and proves the tombstones
/// land in their own tables without ever showing up in the live list.
#[test]
fn import_keeps_tombstones_out_of_the_live_list() {
    let dir = std::env::temp_dir().join(format!(
        "kuaite-ui-tombstone-{}-{}",
        std::process::id(),
        kuaitie_core::now_ms_public()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let backup = dir.join("backup.json");
    let tag_code = "a".repeat(32);
    let dead_tag = format!("//feature/collection/{}", "d".repeat(32));
    let doc = serde_json::json!({
        "format": "utools-collection-backup",
        "formatVersion": 1,
        "tags": [{"code": tag_code, "name": "合成标签", "explain": "标签", "icon": "tag.png"}],
        "items": [{
            "id": "collection/collect/live",
            "type": "text",
            "content": "KuaiTie 存活记录",
            "remark": "合成备注",
            "createdMs": 1,
            "rev": "1-fixture",
            "tags": [{"code": tag_code}]
        }],
        "usage": [],
        "attachments": [],
        "deleted": {
            "collectionTombstones": [
                "collection/collect/deleted",
                {"_id": "collection/collect/deleted2"}
            ],
            "tagTombstones": [{"_id": dead_tag}]
        }
    });
    std::fs::write(&backup, serde_json::to_vec(&doc).unwrap()).unwrap();

    let mut e = Engine::open(&dir.join("k.db")).unwrap();
    let report = e.import_file(&backup).unwrap();
    assert_eq!(report.counts.items, 1, "only the live note may be imported");
    assert_eq!(report.counts.deleted_items, 2, "both tombstone shapes kept");
    assert_eq!(report.counts.deleted_tags, 1);

    let live: Vec<String> = e.briefs().unwrap().into_iter().map(|b| b.id).collect();
    assert_eq!(live, vec!["collection/collect/live".to_string()]);
    assert!(
        !live.iter().any(|id| id.contains("deleted")),
        "tombstoned ids must not reach the list: {live:?}"
    );
    // The tombstoned ids are not searchable either, and the live note is.
    assert!(e.query("deleted", "", 10).unwrap().is_empty());
    assert_eq!(e.query("KuaiTie", "", 10).unwrap().len(), 1);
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
    // The add-note chord must stay distinct from the search chord.
    assert_ne!(
        hotkeys::parse(hotkeys::DEFAULT_ADD_HOTKEY),
        hotkeys::parse(hotkeys::DEFAULT_HOTKEY)
    );
}
