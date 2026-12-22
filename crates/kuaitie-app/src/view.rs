//! Rendering and pure presentation helpers. The test-only `logic` feature
//! builds this module with egui alone (no OS, SQLite or network services).
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontFamily, FontId, Galley, Layout, Margin, Rect,
    RichText, Sense, Stroke, Vec2,
};
#[allow(unused_imports)]
use kuaitie_core::{Item, Tag};
use std::collections::BTreeMap;
use std::sync::Arc;

pub const PAGE: usize = 12;
/// Original `handleMainPush` renders at most six rows in the quick list.
pub const QUICK_ROWS: usize = 6;
pub const AMBER: Color32 = Color32::from_rgb(250, 159, 35);
pub const ERROR: Color32 = Color32::from_rgb(211, 47, 47);

/// A complete palette keeps KuaiTie legible in both themes; the primary accent
/// and selected-card color follow the original collection plugin.
#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    pub bg: Color32,
    pub card: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub line: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub selected: Color32,
    pub input: Color32,
    pub tag_hover: Color32,
}
pub fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            dark,
            bg: Color32::from_rgb(48, 49, 51),
            card: Color32::from_rgb(56, 57, 59),
            text: Color32::from_rgb(240, 240, 240),
            muted: Color32::from_rgb(183, 183, 183),
            line: Color32::from_rgb(82, 83, 86),
            accent: Color32::from_rgb(144, 202, 249),
            on_accent: Color32::from_rgb(17, 31, 46),
            selected: Color32::from_rgb(244, 143, 177),
            input: Color32::from_rgb(64, 65, 68),
            tag_hover: Color32::from_rgb(70, 71, 75),
        }
    } else {
        Palette {
            dark,
            bg: Color32::from_rgb(244, 244, 244),
            card: Color32::WHITE,
            text: Color32::from_rgb(38, 38, 38),
            muted: Color32::from_rgb(119, 119, 119),
            line: Color32::from_rgb(230, 230, 230),
            accent: Color32::from_rgb(63, 81, 181),
            on_accent: Color32::WHITE,
            selected: Color32::from_rgb(245, 0, 87),
            input: Color32::from_rgb(242, 242, 242),
            tag_hover: Color32::from_rgb(232, 232, 232),
        }
    }
}

pub fn install(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let regular = include_bytes!("../../../assets/SourceHanSansSC-Regular.otf");
    fonts.font_data.insert(
        "KuaiTie CJK".into(),
        Arc::new(egui::FontData::from_static(regular)),
    );
    fonts.font_data.insert(
        "KuaiTie Mono".into(),
        Arc::new(egui::FontData::from_static(include_bytes!(
            "../../../assets/JetBrainsMono-Regular.ttf"
        ))),
    );
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "KuaiTie CJK".into());
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .insert(0, "KuaiTie Mono".into());
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .push("KuaiTie CJK".into());
    ctx.set_fonts(fonts);
    ctx.all_styles_mut(|s| {
        use egui::{FontId, TextStyle};
        s.text_styles = BTreeMap::from([
            (
                TextStyle::Small,
                FontId::new(11.0, FontFamily::Proportional),
            ),
            (TextStyle::Body, FontId::new(14.0, FontFamily::Proportional)),
            (
                TextStyle::Button,
                FontId::new(14.0, FontFamily::Proportional),
            ),
            (
                TextStyle::Heading,
                FontId::new(21.0, FontFamily::Proportional),
            ),
            (
                TextStyle::Monospace,
                FontId::new(13.0, FontFamily::Monospace),
            ),
        ]);
        s.spacing.item_spacing = Vec2::new(8.0, 6.0);
        s.spacing.button_padding = Vec2::new(10.0, 6.0);
        s.spacing.interact_size.y = 32.0;
        s.spacing.window_margin = Margin::same(18);
        s.visuals.window_corner_radius = CornerRadius::same(10);
        s.visuals.menu_corner_radius = CornerRadius::same(7);
        s.visuals.window_shadow = egui::epaint::Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_black_alpha(75),
        };
        s.visuals.popup_shadow = egui::epaint::Shadow {
            offset: [0, 4],
            blur: 14,
            spread: 0,
            color: Color32::from_black_alpha(58),
        };
    });
    theme(ctx, false);
}
pub fn theme(ctx: &egui::Context, dark: bool) {
    use egui::{Theme, ThemePreference};
    ctx.set_theme(if dark {
        ThemePreference::Dark
    } else {
        ThemePreference::Light
    });
    for is_dark in [false, true] {
        let p = palette(is_dark);
        let mut v = if is_dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        v.panel_fill = p.bg;
        v.window_fill = p.card;
        v.extreme_bg_color = p.input;
        v.faint_bg_color = p.input;
        v.window_stroke = Stroke::new(1.0_f32, p.line);
        v.override_text_color = Some(p.text);
        v.selection.bg_fill = p.accent.gamma_multiply(0.38);
        v.selection.stroke = Stroke::new(1.0_f32, p.accent);
        v.hyperlink_color = p.accent;
        v.widgets.noninteractive.bg_fill = p.card;
        v.widgets.noninteractive.weak_bg_fill = p.card;
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.line);
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text);
        v.widgets.inactive.bg_fill = p.input;
        v.widgets.inactive.weak_bg_fill = p.input;
        v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, p.line);
        v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, p.text);
        v.widgets.hovered.bg_fill = p.tag_hover;
        v.widgets.hovered.weak_bg_fill = p.tag_hover;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.accent);
        v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, p.text);
        v.widgets.active.bg_fill = p.accent;
        v.widgets.active.weak_bg_fill = p.accent;
        v.widgets.active.bg_stroke = Stroke::new(1.0_f32, p.accent);
        v.widgets.active.fg_stroke = Stroke::new(1.0_f32, p.on_accent);
        for w in [
            &mut v.widgets.noninteractive,
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            w.corner_radius = CornerRadius::same(6);
            w.expansion = 0.0;
        }
        ctx.set_visuals_of(if is_dark { Theme::Dark } else { Theme::Light }, v);
    }
}
pub fn font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}
pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

pub fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() > max {
        format!("{}…", text.chars().take(max).collect::<String>())
    } else {
        text.to_string()
    }
}
pub fn tag_sort(tags: &mut [Tag]) {
    // Original: if either label starts with an ASCII letter compare ASCII
    // strings; otherwise compare Chinese/other text with the locale collator.
    tags.sort_by(|a, b| {
        let ascii = |s: &str| s.chars().next().is_some_and(|c| c.is_ascii_alphabetic());
        if ascii(&a.name) || ascii(&b.name) {
            a.name.cmp(&b.name)
        } else {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| a.name.cmp(&b.name))
        }
    });
}
/// Pure read-only syntax lexer. Input is drawn as text, never HTML or script.
pub fn code_job(text: &str, lang: &str, width: f32, p: Palette) -> egui::text::LayoutJob {
    use egui::text::{LayoutJob, TextFormat, TextWrapping};
    let f = mono(12.4);
    let normal = TextFormat {
        font_id: f.clone(),
        color: p.text,
        ..Default::default()
    };
    let mut job = LayoutJob::simple(String::new(), f.clone(), p.text, width);
    job.wrap = TextWrapping {
        max_width: width,
        ..Default::default()
    };
    let lang = lang.to_ascii_lowercase();
    let comments = matches!(
        lang.as_str(),
        "javascript"
            | "typescript"
            | "rust"
            | "c"
            | "cpp"
            | "c++"
            | "java"
            | "csharp"
            | "c#"
            | "go"
            | "python"
            | "json"
            | "bash"
            | "shell"
            | "sql"
    );
    let hash_comments = matches!(lang.as_str(), "python" | "bash" | "shell");
    let keywords:Vec<&str>=match lang.as_str(){
        "rust"=>"fn let mut pub struct enum impl trait match if else for while loop return use mod const static type async await move where crate self Self unsafe".split(' ').collect(),
        "python"=>"def class import from as if elif else for while return try except finally with lambda yield async await in is not and or None True False pass break continue".split(' ').collect(),
        "sql"=>"SELECT FROM WHERE JOIN ON GROUP BY ORDER HAVING LIMIT OFFSET INSERT UPDATE DELETE SET INTO VALUES CREATE TABLE AS AND OR NOT NULL DISTINCT COUNT AVG SUM CASE WHEN THEN END ROUND".split(' ').collect(),
        "javascript"|"typescript"=>"function const let var class import from export default return if else for while new async await try catch throw switch case break typeof extends".split(' ').collect(),
        _=>"fn class struct public private static void int char bool if else for while return const let function import from".split(' ').collect()};
    let keyword_color = if p.dark {
        Color32::from_rgb(134, 190, 247)
    } else {
        Color32::from_rgb(0, 92, 197)
    };
    let str_color = if p.dark {
        Color32::from_rgb(165, 214, 165)
    } else {
        Color32::from_rgb(3, 47, 98)
    };
    let comment_color = if p.dark {
        Color32::from_rgb(149, 168, 146)
    } else {
        Color32::from_rgb(106, 115, 125)
    };
    let number_color = if p.dark {
        Color32::from_rgb(242, 182, 137)
    } else {
        Color32::from_rgb(0, 92, 197)
    };
    let emit = |job: &mut LayoutJob, from: usize, to: usize, color: Color32| {
        if to > from {
            let mut fmt = normal.clone();
            fmt.color = color;
            job.append(&text[from..to], 0.0, fmt);
        }
    };
    let bytes = text.as_bytes();
    let mut i = 0;
    let mut start = 0;
    while i < bytes.len() {
        let ch = bytes[i] as char;
        let next = bytes.get(i + 1).copied().map(char::from);
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        if comments
            && ((ch == '/' && next == Some('/'))
                || (hash_comments && ch == '#')
                || (lang == "sql" && ch == '-' && next == Some('-')))
        {
            emit(&mut job, start, i, normal.color);
            let end = bytes[i..]
                .iter()
                .position(|&b| b == b'\n')
                .map_or(bytes.len(), |x| i + x);
            emit(&mut job, i, end, comment_color);
            i = end;
            start = i;
            continue;
        }
        if comments && lang == "sql" && ch == '/' && next == Some('*') {
            emit(&mut job, start, i, normal.color);
            let end = text[i + 2..]
                .find("*/")
                .map_or(bytes.len(), |x| i + 2 + x + 2);
            emit(&mut job, i, end, comment_color);
            i = end;
            start = i;
            continue;
        }
        if ch == '"' || ch == '\'' || ch == '`' {
            emit(&mut job, start, i, normal.color);
            let mut j = i + 1;
            while j < bytes.len() && (bytes[j] as char) != ch && bytes[j] != b'\n' {
                if bytes[j] == b'\\' {
                    j += 1;
                }
                j += 1;
            }
            let end = (j + 1).min(bytes.len());
            emit(&mut job, i, end, str_color);
            i = end;
            start = i;
            continue;
        }
        if ch.is_ascii_digit() && (i == 0 || !(bytes[i - 1] as char).is_ascii_alphabetic()) {
            emit(&mut job, start, i, normal.color);
            let mut j = i + 1;
            while j < bytes.len()
                && matches!(bytes[j],b'0'..=b'9'|b'.'|b'x'|b'a'..=b'f'|b'A'..=b'F'|b'_')
            {
                j += 1;
            }
            emit(&mut job, i, j, number_color);
            i = j;
            start = i;
            continue;
        }
        if ch.is_ascii_alphabetic() || ch == '_' {
            let mut j = i + 1;
            while j < bytes.len()
                && ((bytes[j] as char).is_ascii_alphanumeric() || bytes[j] == b'_')
            {
                j += 1;
            }
            let word = &text[i..j];
            let color = if keywords.iter().any(|k| k.eq_ignore_ascii_case(word)) {
                keyword_color
            } else {
                normal.color
            };
            emit(&mut job, start, i, normal.color);
            emit(&mut job, i, j, color);
            i = j;
            start = i;
            continue;
        }
        i += 1;
    }
    emit(&mut job, start, text.len(), normal.color);
    job
}
pub fn render_code(ui: &egui::Ui, text: &str, lang: &str, width: f32, p: Palette) -> Arc<Galley> {
    ui.fonts(|fonts| fonts.layout_job(code_job(text, lang, width, p)))
}

pub fn copy_feedback(_text: &str, ok: bool) -> (String, Color32) {
    (
        if ok { "已复制" } else { "复制失败" }.to_string(),
        if ok {
            Color32::from_rgb(46, 125, 50)
        } else {
            ERROR
        },
    )
}

/// Custom note card, used with either SQLite data or synthetic preview data.
pub struct CardState<'a> {
    pub selected: bool,
    pub pinned: bool,
    pub batch: bool,
    pub checked: bool,
    pub palette: Palette,
    pub _marker: std::marker::PhantomData<&'a Item>,
}
pub struct CardResponse {
    pub clicked: bool,
    pub double_clicked: bool,
    pub secondary_clicked: bool,
    pub toggled: bool,
    pub copy_line: Option<String>,
    pub open_image: bool,
    pub rect: Rect,
}
pub fn note_card(
    ui: &mut egui::Ui,
    item: &Item,
    state: CardState<'_>,
    textures: &std::collections::HashMap<String, egui::TextureHandle>,
    code_cache: &mut std::collections::HashMap<String, Arc<Galley>>,
) -> CardResponse {
    let p = state.palette;
    let mut response = CardResponse {
        clicked: false,
        double_clicked: false,
        secondary_clicked: false,
        toggled: false,
        copy_line: None,
        open_image: false,
        rect: Rect::NOTHING,
    };
    ui.horizontal(|ui| {
        if state.batch {
            ui.allocate_ui_with_layout(
                Vec2::new(160.0, 32.0),
                Layout::right_to_left(Align::Center),
                |ui| {
                    let mut checked = state.checked;
                    if ui.checkbox(&mut checked, "").changed() {
                        response.toggled = true;
                    }
                    ui.add_space(8.0);
                },
            );
        }
        let bg = if state.selected && state.batch {
            p.selected
        } else {
            p.accent
        };
        let avail = (ui.available_width() - 4.0).max(160.0);
        let fill = p.card;
        let frame = egui::Frame::new()
            .fill(fill)
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::same(0));
        let result = frame.show(ui, |ui| {
            ui.set_width(avail);
            let height = if item.kind == "image" {
                if item.remark.is_empty() {
                    126.0
                } else {
                    148.0
                }
            } else {
                let content = if item.code_lang.is_empty() {
                    item.content.chars().take(1000).collect::<String>()
                } else {
                    item.content.chars().take(1400).collect::<String>()
                };
                let font = if item.code_lang.is_empty() {
                    font(14.0)
                } else {
                    mono(12.4)
                };
                let galley = ui
                    .painter()
                    .layout(content, font, p.text, (avail - 20.0).max(80.0));
                galley.size().y.clamp(28.0, 200.0)
                    + 21.0
                    + (if item.remark.is_empty() { 0.0 } else { 27.0 })
                    + (if item.code_lang.is_empty() { 0.0 } else { 6.0 })
            };
            let desired = Vec2::new(avail, height);
            let sense = if state.batch {
                Sense::click()
            } else {
                Sense::click_and_drag()
            };
            let (rect, card_response) = ui.allocate_exact_size(desired, sense);
            let painter = ui.painter_at(rect);
            if item.kind == "image" {
                if let Some(tex) = textures.get(&item.image_digest) {
                    let mut scale =
                        ((avail - 16.0) / tex.size()[0] as f32).min(200.0 / tex.size()[1] as f32);
                    if !scale.is_finite() || scale <= 0.0 {
                        scale = 1.0;
                    }
                    let size =
                        Vec2::new(tex.size()[0] as f32 * scale, tex.size()[1] as f32 * scale);
                    let pos = egui::pos2(rect.center().x - size.x / 2.0, rect.top() + 4.0);
                    let image_rect = Rect::from_min_size(pos, size);
                    painter.image(
                        tex.id(),
                        image_rect,
                        Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                    let btn = Rect::from_min_size(
                        egui::pos2(rect.right() - 34.0, rect.top() + 8.0),
                        Vec2::splat(26.0),
                    );
                    if ui
                        .interact(btn, ui.id().with("open_image"), Sense::click())
                        .on_hover_text("打开图片")
                        .clicked()
                    {
                        response.open_image = true;
                    }
                    painter.rect_filled(btn, CornerRadius::same(13), p.card.gamma_multiply(0.92));
                    painter.text(
                        btn.center(),
                        Align2::CENTER_CENTER,
                        "↗",
                        font(17.0),
                        p.muted,
                    );
                } else {
                    painter.text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        "图片暂不可用",
                        font(13.0),
                        p.muted,
                    );
                }
            } else if item.code_lang.is_empty() {
                let galley = ui.fonts(|f| {
                    f.layout(
                        item.content.chars().take(1000).collect::<String>(),
                        font(14.0),
                        p.text,
                        (avail - 20.0).max(80.0),
                    )
                });
                let clip = rect.shrink2(Vec2::new(10.0, 9.0));
                let visible = galley.clone();
                painter.with_clip_rect(clip).galley(
                    egui::pos2(rect.left() + 10.0, rect.top() + 9.0),
                    visible,
                    p.text,
                );
            } else {
                let key = format!("{}:{}:{}", item.id, item.rev, (avail as u32));
                let galley = code_cache
                    .entry(key)
                    .or_insert_with(|| {
                        render_code(
                            ui,
                            &item.content,
                            &item.code_lang,
                            (avail - 22.0).max(80.0),
                            p,
                        )
                    })
                    .clone();
                let clip = Rect::from_min_max(
                    egui::pos2(rect.left() + 1.0, rect.top() + 1.0),
                    egui::pos2(rect.right() - 1.0, rect.bottom() - 1.0),
                );
                painter.with_clip_rect(clip).galley(
                    egui::pos2(rect.left() + 11.0, rect.top() + 8.0),
                    galley,
                    p.text,
                );
            }
            if !item.remark.is_empty() {
                let sep_y = rect.bottom() - 27.0;
                painter.line_segment(
                    [
                        egui::pos2(rect.left() + 10.0, sep_y),
                        egui::pos2(rect.right() - 10.0, sep_y),
                    ],
                    Stroke::new(1.0_f32, p.line),
                );
                let remark = truncate_chars(&item.remark, 80);
                let clipped = painter.with_clip_rect(Rect::from_min_max(
                    egui::pos2(rect.left() + 1.0, sep_y),
                    egui::pos2(rect.right() - 1.0, rect.bottom()),
                ));
                clipped.text(
                    egui::pos2(rect.left() + 10.0, sep_y + 5.0),
                    Align2::LEFT_TOP,
                    remark,
                    font(12.0),
                    p.muted,
                );
            }
            if state.pinned {
                let badge = Rect::from_min_size(
                    egui::pos2(rect.right() - 40.0, rect.top() + 4.0),
                    Vec2::new(34.0, 20.0),
                );
                painter.rect_filled(badge, CornerRadius::same(4), p.card);
                painter.rect_stroke(
                    badge,
                    CornerRadius::same(4),
                    Stroke::new(1.0_f32, AMBER),
                    egui::StrokeKind::Inside,
                );
                painter.text(
                    badge.center(),
                    Align2::CENTER_CENTER,
                    "置顶",
                    font(11.0),
                    AMBER,
                );
            }
            card_response
        });
        let inner = result.inner;
        response.clicked |= inner.clicked();
        response.double_clicked |= inner.double_clicked();
        response.secondary_clicked |= inner.secondary_clicked();
        response.rect = inner.rect;
        // Draw the focus ring outside the content so it never covers text.
        let stroke = Stroke::new(2.0_f32, bg);
        ui.painter().rect_stroke(
            inner.rect.expand(1.0),
            CornerRadius::same(6),
            stroke,
            egui::StrokeKind::Outside,
        );
    });
    response
}

pub fn badge(ui: &mut egui::Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.13))
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(7, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(12.0).color(color));
        });
}
pub fn status_banner(ui: &mut egui::Ui, title: &str, detail: &str, p: Palette) {
    egui::Frame::new()
        .fill(p.accent.gamma_multiply(0.09))
        .stroke(Stroke::new(1.0_f32, p.accent.gamma_multiply(0.35)))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.label(RichText::new(title).strong().size(15.0));
            ui.add_space(2.0);
            ui.label(RichText::new(detail).size(12.5).color(p.muted));
        });
}

pub fn chip(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    let b = egui::Button::new(RichText::new(text).size(12.0).color(color))
        .fill(color.gamma_multiply(0.09))
        .stroke(Stroke::new(1.0_f32, color.gamma_multiply(0.28)))
        .corner_radius(CornerRadius::same(5))
        .min_size(Vec2::new(0.0, 24.0));
    ui.add(b)
}
