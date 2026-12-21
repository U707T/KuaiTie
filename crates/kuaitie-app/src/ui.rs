//! Native interaction layer. All persistence goes through kuaitie-core; the
//! window never opens the original uTools LevelDB. No network is used.
use crate::view;
use crate::view::Palette;
use anyhow::{anyhow, bail, Context, Result};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Frame, Key, Layout, Margin, RichText, ScrollArea,
    Stroke, TextEdit, Ui, Vec2,
};
use kuaitie_core::{normalize_capture, Engine, Item, Tag};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MAIN_SCROLL: &str = "kuaitie-note-list";
const BATCH_SCROLL: &str = "kuaitie-batch-list";
const TAG_SCROLL: &str = "kuaitie-tag-list";
const SEARCH_ID: &str = "kuaite-search";
/// Decoded images above this pixel count are refused so a malformed backup
/// cannot allocate gigabytes of RGBA memory.
const MAX_IMAGE_PIXELS: u64 = 40_000_000;
/// Upper bound of decoded image edges (matches the texture loader guard).
const MAX_IMAGE_EDGE: u32 = 8192;
/// Textures uploaded per frame; the rest keep their placeholder until the
/// next frame so opening a page full of screenshots cannot stall the UI.
const TEXTURE_BUDGET: usize = 16;

/// A stable list of original highlight.js language IDs/names for the editor.
pub const LANGS: &[(&str, &str)] = &[
    ("bash", "Bash"),
    ("c", "C"),
    ("cpp", "C++"),
    ("csharp", "C#"),
    ("css", "CSS"),
    ("diff", "Diff"),
    ("go", "Go"),
    ("html", "HTML, XML"),
    ("ini", "INI"),
    ("java", "Java"),
    ("javascript", "JavaScript"),
    ("json", "JSON"),
    ("kotlin", "Kotlin"),
    ("less", "Less"),
    ("lua", "Lua"),
    ("makefile", "Makefile"),
    ("markdown", "Markdown"),
    ("objectivec", "Objective-C"),
    ("perl", "Perl"),
    ("php", "PHP"),
    ("plaintext", "Plain text"),
    ("python", "Python"),
    ("r", "R"),
    ("ruby", "Ruby"),
    ("rust", "Rust"),
    ("scss", "SCSS"),
    ("shell", "Shell Session"),
    ("sql", "SQL"),
    ("swift", "Swift"),
    ("typescript", "TypeScript"),
    ("xml", "XML"),
    ("yaml", "YAML"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    All,
    Untagged,
    Tag,
}
impl Mode {
    fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Untagged => "empty",
            Self::Tag => "tag",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ViewMode {
    Normal,
    Trash,
    Import,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dialog {
    Note,
    Batch,
    Tag,
    DeleteItems,
    DeleteTag,
    Import,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToastKind {
    Info,
    Success,
    Warning,
    Error,
}
struct Toast {
    text: String,
    kind: ToastKind,
    until: Instant,
}
struct NoteForm {
    id: Option<String>,
    content: String,
    remark: String,
    selected_tags: Vec<String>,
    tag_query: String,
    lang_query: String,
    code_lang: String,
    lang_menu: bool,
    image: Option<ImageDraft>,
    original_image: bool,
    focus_pending: bool,
}
struct ImageDraft {
    rgba: Vec<u8>,
    width: usize,
    height: usize,
    png: Vec<u8>,
    mime: &'static str,
    tex: std::cell::OnceCell<egui::TextureHandle>,
}
impl ImageDraft {
    fn new(rgba: Vec<u8>, width: usize, height: usize, png: Vec<u8>, mime: &'static str) -> Self {
        Self {
            rgba,
            width,
            height,
            png,
            mime,
            tex: std::cell::OnceCell::new(),
        }
    }
    fn from_encoded(bytes: &[u8], mime: &'static str) -> Result<Self> {
        let decoded = image::load_from_memory(bytes).context("图片解码失败")?;
        check_image_size(decoded.width(), decoded.height())?;
        let rgba = decoded.to_rgba8();
        let (w, h) = rgba.dimensions();
        let mut png = Vec::new();
        {
            let enc = image::codecs::png::PngEncoder::new(&mut png);
            image::ImageEncoder::write_image(
                enc,
                rgba.as_raw(),
                w,
                h,
                image::ExtendedColorType::Rgba8,
            )?;
        }
        Ok(Self::new(
            rgba.into_raw(),
            w as usize,
            h as usize,
            png,
            mime,
        ))
    }
    fn from_file(path: &Path) -> Result<Self> {
        let meta = std::fs::metadata(path)?;
        if meta.len() > kuaitie_core::MAX_IMAGE_BYTES {
            return Err(anyhow!("图片大小超过 10 M"));
        }
        let bytes = std::fs::read(path)?;
        let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            "image/png"
        } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            "image/jpeg"
        } else {
            return Err(anyhow!("只支持 png、jpg 图片文件"));
        };
        let draft = Self::from_encoded(&bytes, mime)?;
        if draft.png.len() > kuaitie_core::MAX_IMAGE_BYTES as usize {
            return Err(anyhow!("图片大小超过 10 M"));
        }
        Ok(draft)
    }
    /// The editor preview texture is uploaded once per draft. Creating it per
    /// frame would re-upload the whole RGBA buffer on every repaint.
    fn texture(&self, ctx: &egui::Context) -> egui::TextureHandle {
        self.tex
            .get_or_init(|| {
                ctx.load_texture(
                    "kuaite-editor-image",
                    egui::ColorImage::from_rgba_unmultiplied([self.width, self.height], &self.rgba),
                    egui::TextureOptions::LINEAR,
                )
            })
            .clone()
    }
}

fn check_image_size(width: u32, height: u32) -> Result<()> {
    if width == 0 || height == 0 {
        bail!("图片尺寸无效");
    }
    if width > MAX_IMAGE_EDGE
        || height > MAX_IMAGE_EDGE
        || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS
    {
        bail!("图片尺寸过大（{}×{}），已跳过解码", width, height);
    }
    Ok(())
}

pub struct KuaiTie {
    engine: Option<Engine>,
    data_root: PathBuf,
    startup_error: Option<String>,
    items: Vec<Item>,
    tags: Vec<(Tag, i64)>,
    pins: HashMap<String, Vec<String>>,
    results: Vec<usize>,
    mode: Mode,
    tag_code: String,
    query: String,
    selected: usize,
    page: usize,
    batch: bool,
    batch_ids: HashSet<String>,
    view: ViewMode,
    dark: bool,
    preferred_theme: Option<bool>,
    dialog: Option<Dialog>,
    form: Option<NoteForm>,
    form_key: u64,
    tag_form: String,
    tag_edit: Option<String>,
    batch_form: String,
    batch_tag_query: String,
    delete_ids: Vec<String>,
    menu_note: Option<(String, egui::Pos2)>,
    menu_tag: Option<(String, egui::Pos2)>,
    toast: Option<Toast>,
    textures: HashMap<String, egui::TextureHandle>,
    code_cache: HashMap<String, std::sync::Arc<egui::Galley>>,
    hotkey: crate::platform::Hotkey,
    hotkey_input: String,
    hotkey_saved: bool,
    focus_search: bool,
    scroll_to_selected: bool,
    scroll_reset: bool,
    last_theme: Option<bool>,
    applied_theme: Option<bool>,
    show_help: bool,
    import_path: String,
    import_report: Option<String>,
    settings: Settings,
    storage_warning: Option<String>,
    capture_at: Option<Instant>,
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Settings {
    dark: Option<bool>,
    hotkey: String,
    hide_on_copy: bool,
    auto_paste: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            dark: None,
            hotkey: crate::hotkeys::DEFAULT_HOTKEY.into(),
            hide_on_copy: true,
            auto_paste: true,
        }
    }
}

fn load_settings(path: &Path) -> Settings {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

impl KuaiTie {
    pub fn new(cc: &eframe::CreationContext<'_>, args: Vec<String>) -> Result<Self> {
        let root = args
            .windows(2)
            .find(|w| w[0] == "--data")
            .map(|w| PathBuf::from(&w[1]))
            .unwrap_or_else(|| {
                std::env::var_os("KUAITE_DATA")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| default_data_root())
            });
        Self::new_with_root(&cc.egui_ctx, root)
    }
    pub fn new_with_root(ctx: &egui::Context, root: PathBuf) -> Result<Self> {
        view::install(ctx);
        let db_path = root.join("kuaitie.db");
        let settings = load_settings(&root.join("settings.json"));
        let preferred = settings
            .dark
            .or_else(|| ctx.system_theme().map(|t| t == egui::Theme::Dark));
        // A database that cannot be opened must still produce a window with the
        // reason: a native app that silently exits gives the user nothing to act
        // on (there is no console in the portable build).
        let mut startup_error = None;
        let mut engine = match Engine::open(&db_path) {
            Ok(e) => Some(e),
            Err(e) => {
                startup_error = Some(format!("无法打开数据库：{e:#}"));
                None
            }
        };
        if let Some(e) = engine.as_ref() {
            if let Err(err) = e.integrity_check() {
                startup_error = Some(format!("数据库校验失败：{err:#}"));
                engine = None;
            }
        }
        let mut app = Self {
            engine,
            data_root: root,
            startup_error,
            items: Vec::new(),
            tags: Vec::new(),
            pins: HashMap::new(),
            results: Vec::new(),
            mode: Mode::All,
            tag_code: String::new(),
            query: String::new(),
            selected: 0,
            page: 1,
            batch: false,
            batch_ids: HashSet::new(),
            view: ViewMode::Normal,
            dark: preferred.unwrap_or(false),
            preferred_theme: preferred,
            dialog: None,
            form: None,
            form_key: 0,
            tag_form: String::new(),
            tag_edit: None,
            batch_form: String::new(),
            batch_tag_query: String::new(),
            delete_ids: Vec::new(),
            menu_note: None,
            menu_tag: None,
            toast: None,
            textures: HashMap::new(),
            code_cache: HashMap::new(),
            hotkey: crate::platform::Hotkey::new(),
            hotkey_input: settings.hotkey.clone(),
            hotkey_saved: true,
            focus_search: true,
            scroll_to_selected: false,
            scroll_reset: true,
            last_theme: preferred,
            applied_theme: None,
            show_help: false,
            import_path: String::new(),
            import_report: None,
            settings,
            storage_warning: None,
            capture_at: None,
        };
        if let Err(e) = app.hotkey.register(&app.hotkey_input) {
            app.hotkey_saved = false;
            app.toast(ToastKind::Warning, format!("{e}；仍可使用窗口内快捷键"));
        }
        // A hidden window gets no OS paint events, but the global hotkey, the
        // deferred screenshot and the deferred paste all need `update` to run.
        // A 4 Hz waker keeps the event loop (and therefore `update`) alive.
        let wake = ctx.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(250));
            wake.request_repaint();
        });
        app.refresh();
        Ok(app)
    }
    fn toast(&mut self, kind: ToastKind, text: impl Into<String>) {
        self.toast = Some(Toast {
            text: text.into(),
            kind,
            until: Instant::now() + Duration::from_secs(4),
        });
    }
    fn error(&mut self, prefix: &str, e: anyhow::Error) {
        self.toast(ToastKind::Error, format!("{prefix}：{e:#}"));
    }
    fn refresh(&mut self) {
        let Some(e) = self.engine.as_ref() else {
            return;
        };
        let loaded = (|| -> Result<(Vec<Item>, Vec<(Tag, i64)>, HashMap<String, Vec<String>>)> {
            e.integrity_check()?;
            let tags = e.tags_with_counts()?;
            let mut pins = HashMap::new();
            for (t, _) in &tags {
                pins.insert(t.code.clone(), e.pin_ids(&t.code)?);
            }
            let results = e.query("", "", usize::MAX)?;
            Ok((results, tags, pins))
        })();
        match loaded {
            Ok((items, tags, pins)) => {
                self.items = items;
                self.tags = tags;
                self.pins = pins;
                self.apply_filter();
            }
            Err(e) => self.error("读取失败", e),
        }
    }
    fn active_tag(&self) -> &str {
        match self.mode {
            Mode::All => "",
            Mode::Untagged => "empty",
            Mode::Tag => &self.tag_code,
        }
    }
    fn apply_filter(&mut self) {
        // Indices, not clones: a 16k-note library would otherwise copy every
        // matching string on each keystroke.
        let mut rows: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, i)| item_matches(i, &self.query, self.mode, &self.tag_code))
            .map(|(n, _)| n)
            .collect();
        if self.mode == Mode::Tag {
            let pins = self.pins.get(&self.tag_code).cloned().unwrap_or_default();
            // `Option` orders `None` first, which would push pinned notes to the
            // bottom; unpinned rows must sort last, pinned ones in pin order.
            rows.sort_by_key(|n| {
                pins.iter()
                    .position(|id| id == &self.items[*n].id)
                    .unwrap_or(usize::MAX)
            });
        }
        self.results = rows;
        if self.selected >= self.results.len() {
            self.selected = 0;
        }
        let max = (self.results.len() + view::PAGE - 1) / view::PAGE;
        self.page = self.page.clamp(1, max.max(1));
    }
    /// Same ordering the engine produces: most recently used (falling back to
    /// creation time) first, ties broken by id for stability.
    fn sort_items(&mut self) {
        self.items.sort_by(|a, b| {
            b.last_used_ms
                .max(b.created_ms)
                .cmp(&a.last_used_ms.max(a.created_ms))
                .then_with(|| a.id.cmp(&b.id))
        });
    }
    fn result_at(&self, index: usize) -> Option<&Item> {
        self.results.get(index).and_then(|slot| self.items.get(*slot))
    }
    fn position_of(&self, id: &str) -> Option<usize> {
        self.results
            .iter()
            .position(|slot| self.items.get(*slot).is_some_and(|item| item.id == id))
    }
    fn selected_item(&self) -> Option<&Item> {
        self.result_at(self.selected)
    }
    fn show_pins(&self, id: &str) -> bool {
        self.pins
            .get(self.active_tag())
            .is_some_and(|v| v.contains(&id.to_string()))
    }
    fn pinned_ids(&self) -> Vec<String> {
        self.pins
            .get(self.active_tag())
            .cloned()
            .unwrap_or_default()
    }
    fn tag_label(&self, code: &str) -> String {
        self.tags
            .iter()
            .find(|(t, _)| t.code == code)
            .map(|(t, _)| t.name.clone())
            .unwrap_or_else(|| code.into())
    }
    fn tag_count(&self, code: &str) -> i64 {
        self.tags
            .iter()
            .find(|(t, _)| t.code == code)
            .map_or(0, |(_, n)| *n)
    }
    fn set_mode(&mut self, mode: Mode, tag: String) {
        self.mode = mode;
        self.tag_code = tag;
        self.batch = false;
        self.batch_ids.clear();
        self.menu_note = None;
        self.menu_tag = None;
        self.selected = 0;
        self.page = 1;
        self.apply_filter();
        self.scroll_to_selected = false;
        self.scroll_reset = true;
    }
    fn load_scroll_cleared(&mut self, _ctx: &egui::Context) {}

    fn set_query(&mut self, q: String) {
        self.query = q;
        self.selected = 0;
        self.page = 1;
        self.batch = false;
        self.batch_ids.clear();
        self.apply_filter();
    }
    fn select(&mut self, i: usize) {
        if i < self.results.len() {
            self.selected = i;
        }
    }
    fn load_textures(&mut self, ctx: &egui::Context) {
        let Some(e) = self.engine.as_ref() else {
            return;
        };
        // Only the rows that can be painted this frame need textures; keeping
        // every decoded image of a 16k-note library resident would blow up VRAM.
        let visible = self.page * view::PAGE;
        let needed: HashSet<&str> = self
            .results
            .iter()
            .take(visible)
            .filter_map(|slot| self.items.get(*slot))
            .filter(|i| i.kind == "image" && i.created_ms > 0)
            .map(|i| i.image_digest.as_str())
            .collect();
        self.textures.retain(|k, _| needed.contains(k.as_str()));
        let live: HashSet<&str> = self
            .results
            .iter()
            .filter_map(|slot| self.items.get(*slot))
            .map(|i| i.id.as_str())
            .collect();
        self.code_cache
            .retain(|k, _| live.contains(k.split(':').next().unwrap_or("")));
        if self.code_cache.len() > 128 {
            self.code_cache.clear();
        }
        if self.textures.len() > 96 {
            self.textures.clear();
        }
        let mut budget = TEXTURE_BUDGET;
        for digest in needed {
            if self.textures.contains_key(digest) {
                continue;
            }
            if budget == 0 {
                ctx.request_repaint();
                break;
            }
            budget -= 1;
            let loaded = e
                .attachment_bytes(digest)
                .ok()
                .and_then(|bytes| image::load_from_memory(&bytes).ok());
            if let Some(img) = loaded {
                let rgba = img.to_rgba8();
                let (w, h) = rgba.dimensions();
                if w > 0 && h > 0 && w <= 8192 && h <= 8192 {
                    let tex = ctx.load_texture(
                        format!("kuaite-img-{digest}"),
                        egui::ColorImage::from_rgba_unmultiplied(
                            [w as usize, h as usize],
                            rgba.as_raw(),
                        ),
                        egui::TextureOptions::LINEAR,
                    );
                    self.textures.insert(digest.to_string(), tex);
                }
            }
        }
    }
    fn commit_search(&mut self, ctx: &egui::Context) {
        let q = self.query.clone();
        let current = self.selected_item().map(|i| i.id.clone());
        self.set_query(q);
        if let Some(id) = current {
            self.selected = self.position_of(&id).unwrap_or(0);
        }
        if self.query.is_empty() {
            ctx.memory_mut(|m| {
                m.request_focus(egui::Id::new(SEARCH_ID));
            });
        }
    }
    fn copy(&mut self, ctx: &egui::Context, item: &Item, copy_line: Option<String>, paste: bool) {
        let Some(e) = self.engine.as_ref() else {
            return;
        };
        let result: Result<()> = (|| match item.kind.as_str() {
            "image" => {
                let bytes = e.attachment_bytes(&item.image_digest)?;
                let decoded = image::load_from_memory(&bytes).context("图片解码失败")?;
                check_image_size(decoded.width(), decoded.height())?;
                let rgba = decoded.to_rgba8();
                let (w, h) = rgba.dimensions();
                crate::platform::set_clipboard(crate::platform::ClipboardData::Image {
                    width: w as usize,
                    height: h as usize,
                    rgba: rgba.into_raw(),
                })
            }
            _ => crate::platform::set_clipboard(crate::platform::ClipboardData::Text(
                copy_line.clone().unwrap_or_else(|| item.content.clone()),
            )),
        })();
        match result {
            Ok(()) => {
                let copied = copy_line.is_none();
                if let Err(err) = e.record_use(&item.id) {
                    self.error("使用记录失败", err);
                }
                // Reloading the whole library after every paste costs a full
                // snapshot of 16k notes on the hot path. The only thing that
                // changed is this item's use counter, so patch it in memory and
                // restore the same ordering the database would produce.
                let selected_id = item.id.clone();
                let now_ms = kuaitie_core::now_ms_public();
                if let Some(stored) = self.items.iter_mut().find(|i| i.id == selected_id) {
                    stored.use_count += 1;
                    stored.last_used_ms = now_ms;
                }
                self.sort_items();
                self.apply_filter();
                if let Some(pos) = self.position_of(&selected_id) {
                    self.selected = pos;
                }
                if copied && self.settings.hide_on_copy {
                    // A hotkey-shown window is raised to always-on-top; drop that
                    // level again so the hidden window cannot stay above everything.
                    ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                        egui::WindowLevel::Normal,
                    ));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                }
                let injected =
                    copied && paste && self.settings.auto_paste && self.settings.hide_on_copy;
                if injected {
                    // `Visible(false)` is only applied after this frame returns, so
                    // injecting Ctrl+V here would type into KuaiTie's own window.
                    // A detached thread waits for the OS to leave the hidden window
                    // and then sends the keystroke to whatever now has focus.
                    let focused = ctx.input(|i| i.viewport().focused.unwrap_or(false));
                    let delay = if focused { 220 } else { 90 };
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(delay));
                        crate::platform::paste_foreground();
                    });
                }
                self.toast(
                    ToastKind::Success,
                    if copy_line.is_some() {
                        "该行文本已复制"
                    } else if injected {
                        "已复制并发送 Ctrl+V"
                    } else if paste {
                        "已复制（窗口未隐藏，未自动粘贴）"
                    } else {
                        "已复制"
                    },
                );
            }
            Err(e) => self.error("复制失败", e),
        }
    }
    fn open_new(&mut self) {
        self.dialog = Some(Dialog::Note);
        self.form_key += 1;
        self.form = Some(NoteForm {
            id: None,
            content: String::new(),
            remark: String::new(),
            selected_tags: if self.mode == Mode::Tag && !self.tag_code.is_empty() {
                vec![self.tag_code.clone()]
            } else {
                Vec::new()
            },
            tag_query: String::new(),
            lang_query: String::new(),
            code_lang: String::new(),
            lang_menu: false,
            image: None,
            original_image: false,
            focus_pending: true,
        });
    }
    fn open_edit(&mut self, id: &str) {
        let Some(item) = self.items.iter().find(|i| i.id == id).cloned() else {
            return;
        };
        let image = if item.kind == "image" {
            self.engine
                .as_ref()
                .and_then(|e| e.attachment_bytes(&item.image_digest).ok())
                .and_then(|b| {
                    ImageDraft::from_encoded(
                        &b,
                        if item.image_mime == "image/png" {
                            "image/png"
                        } else {
                            "image/jpeg"
                        },
                    )
                    .ok()
                })
        } else {
            None
        };
        self.form_key += 1;
        self.dialog = Some(Dialog::Note);
        self.menu_note = None;
        self.form = Some(NoteForm {
            id: Some(item.id),
            content: item.content,
            remark: item.remark,
            selected_tags: item.tags,
            code_lang: item.code_lang,
            tag_query: String::new(),
            lang_query: String::new(),
            lang_menu: false,
            image,
            original_image: item.kind == "image",
            focus_pending: true,
        });
    }
    fn save_form(&mut self, ctx: &egui::Context) {
        let Some(e) = self.engine.as_ref() else {
            self.toast(ToastKind::Error, "本地资料库不可用，无法保存");
            return;
        };
        let Some(form) = self.form.as_ref() else {
            return;
        };
        let result: Result<Option<String>> = (|| {
            if form.original_image && form.image.is_none() && form.id.is_some() {
                // The stored picture could not be decoded, so saving would
                // silently demote an image record to an empty text record.
                bail!("原图片无法解码，已取消保存；可删除该记录或重新选择图片");
            }
            if let Some(image) = &form.image {
                if form.id.is_none() || !form.original_image {
                    if let Some(id) = &form.id {
                        e.update_image_item(
                            id,
                            &image.png,
                            image.mime,
                            &form.remark,
                            &form.selected_tags,
                        )?;
                    } else {
                        e.add_image_bytes(
                            &image.png,
                            image.mime,
                            &form.remark,
                            &form.selected_tags,
                        )?;
                    }
                } else if let Some(id) = &form.id {
                    let old = e.get_item(id)?.ok_or_else(|| anyhow!("记录不存在"))?;
                    if old.remark != form.remark.trim() || old.tags != form.selected_tags {
                        // Only metadata changed: re-send the untouched original
                        // attachment so its digest (and any shared reference)
                        // stays valid instead of uploading a re-encoded PNG.
                        let bytes = e.attachment_bytes(&old.image_digest)?;
                        e.update_image_item(
                            id,
                            &bytes,
                            &old.image_mime,
                            &form.remark,
                            &form.selected_tags,
                        )?;
                    }
                }
                Ok(None)
            } else if let Some(id) = &form.id {
                e.update_item(
                    id,
                    &form.content,
                    &form.remark,
                    &form.selected_tags,
                    &form.code_lang,
                )?;
                Ok(Some(id.clone()))
            } else {
                Ok(Some(
                    e.add_text(
                        &form.content,
                        &form.remark,
                        &form.selected_tags,
                        &form.code_lang,
                    )?
                    .id,
                ))
            }
        })();
        match result {
            Ok(id) => {
                self.dialog = None;
                self.form = None;
                self.refresh();
                if let Some(id) = id {
                    if let Some(i) = self.position_of(&id) {
                        self.selected = i;
                    }
                }
                self.toast(ToastKind::Success, "记录已保存");
                ctx.memory_mut(|m| m.request_focus(egui::Id::new(SEARCH_ID)));
            }
            Err(e) => self.error("保存失败", e),
        }
    }
    fn delete_confirm(&mut self, ids: Vec<String>) {
        if ids.is_empty() {
            self.toast(ToastKind::Warning, "还未选中记录");
            return;
        }
        self.delete_ids = ids;
        self.dialog = Some(Dialog::DeleteItems);
    }
    fn delete_selected(&mut self) {
        let Some(e) = self.engine.as_ref() else {
            return;
        };
        let ids = std::mem::take(&mut self.delete_ids);
        match e.delete_items(&ids) {
            Ok(_) => {
                self.dialog = None;
                self.batch = false;
                self.batch_ids.clear();
                self.menu_note = None;
                self.refresh();
                self.toast(ToastKind::Success, "已删除所选记录");
            }
            Err(err) => self.error("删除失败", err),
        }
    }
    fn delete_tag_confirm(&mut self, code: &str) {
        self.tag_edit = Some(code.to_string());
        self.dialog = Some(Dialog::DeleteTag);
        self.menu_tag = None;
    }
    fn delete_tag_submit(&mut self) {
        let Some(code) = self.tag_edit.take() else {
            return;
        };
        let Some(e) = self.engine.as_ref() else {
            return;
        };
        match e.delete_tag(&code) {
            Ok(()) => {
                self.dialog = None;
                if self.tag_code == code {
                    self.mode = Mode::All;
                    self.tag_code.clear();
                }
                self.refresh();
                self.toast(ToastKind::Success, "已删除标签及其引用");
            }
            Err(err) => self.error("删除标签出错", err),
        }
    }
    fn save_tag(&mut self) {
        let Some(e) = self.engine.as_ref() else {
            return;
        };
        let r = if let Some(old) = self.tag_edit.clone() {
            e.rename_tag(&old, &self.tag_form)
        } else {
            e.add_tag(&self.tag_form)
        };
        match r {
            Ok(t) => {
                if self.tag_code != t.code && self.tag_edit.as_ref() == Some(&self.tag_code) {
                    self.tag_code = t.code.clone();
                }
                self.tag_edit = None;
                self.dialog = None;
                self.refresh();
                self.toast(ToastKind::Success, "标签已保存");
            }
            Err(err) => {
                self.toast(ToastKind::Error, format!("{err}"));
            }
        }
    }
    fn do_batch(&mut self) {
        let Some(e) = self.engine.as_ref() else {
            return;
        };
        let mut ids: Vec<String> = self.batch_ids.iter().cloned().collect();
        ids.sort();
        let selected = self.batch_form.trim();
        if selected.is_empty() {
            self.toast(ToastKind::Warning, "请选择要追加的标签");
            return;
        }
        match e.batch_add_tags(&ids, &[selected.to_string()]) {
            Ok(_) => {
                self.dialog = None;
                self.batch = false;
                self.batch_ids.clear();
                self.batch_form.clear();
                self.refresh();
                self.toast(ToastKind::Success, "已为所选记录追加标签");
            }
            Err(err) => self.error("批量编辑失败", err),
        }
    }
    fn pin(&mut self, id: &str) {
        let Some(e) = self.engine.as_ref() else {
            return;
        };
        if self.active_tag().is_empty() || self.mode == Mode::Untagged {
            return;
        }
        let mut ids = self.pinned_ids();
        if let Some(pos) = ids.iter().position(|x| x == id) {
            ids.remove(pos);
        }
        ids.insert(0, id.to_string());
        if let Err(err) = e.set_pins(self.active_tag(), &ids) {
            self.error("置顶失败", err);
        }
        self.menu_note = None;
        self.refresh();
    }
    fn unpin(&mut self, id: &str) {
        let Some(e) = self.engine.as_ref() else {
            return;
        };
        let ids: Vec<String> = self.pinned_ids().into_iter().filter(|x| x != id).collect();
        if let Err(err) = e.set_pins(self.active_tag(), &ids) {
            self.error("取消置顶失败", err);
        }
        self.menu_note = None;
        self.refresh();
    }
    fn save_settings(&mut self) {
        let path = self.data_root.join("settings.json");
        if let Some(parent) = path.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                self.storage_warning = Some(format!("设置目录创建失败：{e}"));
                return;
            }
        }
        if let Ok(bytes) = serde_json::to_vec_pretty(&self.settings) {
            let tmp = path.with_extension("saving");
            if let Err(e) = std::fs::write(&tmp, &bytes).and_then(|_| std::fs::rename(&tmp, &path))
            {
                self.storage_warning = Some(format!("设置未写入：{e}"));
            }
        }
    }
    fn choose_file(&mut self, ctx: &egui::Context) {
        let picked = rfd::FileDialog::new()
            .add_filter("图片", &["png", "jpg", "jpeg"])
            .set_title("选择图片")
            .pick_file();
        ctx.request_repaint();
        let Some(path) = picked else {
            return;
        };
        match ImageDraft::from_file(&path) {
            Ok(d) => {
                if let Some(form) = self.form.as_mut() {
                    if !form.content.is_empty() {
                        let c = std::mem::take(&mut form.content);
                        form.remark = format!(
                            "{} {}",
                            form.remark,
                            c.replace("\r\n", " ").replace('\n', " ").trim()
                        )
                        .trim()
                        .to_string();
                    }
                    form.image = Some(d);
                    // A newly picked file must be uploaded even when the record was
                    // opened as an existing image.
                    form.original_image = false;
                }
            }
            Err(e) => self.error("读取图片失败", e),
        }
    }
    fn capture(&mut self, ctx: &egui::Context) {
        #[cfg(windows)]
        {
            // Viewport commands take effect after this frame, so the grab itself
            // has to wait for the next one (see `poll_capture`). Capturing right
            // away would put KuaiTie's own window into the picture.
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.capture_at = Some(Instant::now() + Duration::from_millis(220));
            ctx.request_repaint_after(Duration::from_millis(230));
        }
        #[cfg(not(windows))]
        {
            let _ = ctx;
            self.toast(ToastKind::Warning, "屏幕截图仅支持 Windows");
        }
    }
    fn poll_capture(&mut self, ctx: &egui::Context) {
        let Some(at) = self.capture_at else {
            return;
        };
        if Instant::now() < at {
            ctx.request_repaint_after(Duration::from_millis(40));
            return;
        }
        self.capture_at = None;
        #[cfg(windows)]
        match crate::platform::capture_screen() {
            Ok((w, h, png, mime)) => {
                let decoded = image::load_from_memory(&png).ok().map(|i| i.to_rgba8());
                if let (Some(form), Some(rgba)) = (self.form.as_mut(), decoded) {
                    if !form.content.is_empty() {
                        let c = std::mem::take(&mut form.content);
                        form.remark = format!(
                            "{} {}",
                            form.remark,
                            c.replace("\r\n", " ").replace('\n', " ").trim()
                        )
                        .trim()
                        .to_string();
                    }
                    form.image = Some(ImageDraft::new(rgba.into_raw(), w, h, png, mime));
                    // The fresh capture replaces whatever was stored before.
                    form.original_image = false;
                }
            }
            Err(e) => self.error("屏幕截图失败", e),
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }
    fn start_import(&mut self, path: PathBuf) {
        if self.items.is_empty() {
            self.do_import(path);
            return;
        }
        // Import is a whole-database replacement. Preserve existing data before
        // replacement and make the user explicitly confirm the target path.
        self.import_path = path.to_string_lossy().to_string();
        self.dialog = Some(Dialog::Import);
        self.import_report = None;
    }
    fn do_import(&mut self, path: PathBuf) {
        if !self.items.is_empty() {
            // Never overwrite the only local copy. Keep a complete backup in
            // the app data directory before changing the database.
            let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
            let backup = self.data_root.join(format!("before-import-{stamp}.json"));
            let exported = match self.engine.as_ref() {
                Some(e) => e.export_json(&backup),
                None => return,
            };
            if let Err(err) = exported {
                self.error("导入前备份失败", err);
                return;
            }
        }
        let imported = match self.engine.as_mut() {
            Some(e) => e.import_file(&path),
            None => return,
        };
        match imported {
            Ok(report) => {
                self.dialog = None;
                self.view = ViewMode::Normal;
                self.mode = Mode::All;
                self.tag_code.clear();
                self.query.clear();
                self.refresh();
                self.import_report = Some(format!(
                    "已导入 {} 条记录、{} 个标签、{} 个附件。",
                    report.counts.items, report.counts.tags, report.counts.attachments
                ));
                self.toast(ToastKind::Success, "备份导入成功");
            }
            Err(err) => self.error("导入失败（原记录保留）", err),
        }
    }
    fn poll_hotkey(&mut self, ctx: &egui::Context) {
        // The id of a registered hotkey is `(modifier bits << 16) | code`, so it
        // has to be compared with the value returned by `HotKey::id`, not with a
        // constant of our own.
        let registered = self.hotkey.id;
        while let Ok(event) = global_hotkey::GlobalHotKeyEvent::receiver().try_recv() {
            if Some(event.id()) != registered
                || event.state() != global_hotkey::HotKeyState::Pressed
            {
                continue;
            }
            if self.dialog.is_some() {
                continue;
            }
            if ctx.input(|i| i.viewport().focused.unwrap_or(false)) {
                // Second press hides the window again ("再按一次隐藏").
                ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                    egui::WindowLevel::Normal,
                ));
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                continue;
            }
            if self.mode == Mode::Tag && !self.query.is_empty() {
                self.query.clear();
                self.apply_filter();
            }
            let pinned = self.pinned_ids();
            self.query.clear();
            self.apply_filter();
            let is_auto_pin = self.mode == Mode::Tag
                && self.results.len() == 1
                && pinned.len() == 1
                && pinned.first().map(String::as_str) == self.result_at(0).map(|i| i.id.as_str());
            self.batch = false;
            self.batch_ids.clear();
            self.menu_note = None;
            if is_auto_pin {
                if let Some(item) = self.result_at(0).cloned() {
                    self.copy(ctx, &item, None, true);
                }
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                    egui::WindowLevel::AlwaysOnTop,
                ));
                self.focus_search = true;
            }
        }
        let expired = self
            .toast
            .as_ref()
            .is_some_and(|t| Instant::now() >= t.until);
        if expired {
            self.toast = None;
            ctx.request_repaint_after(Duration::from_millis(300));
        }
    }
    fn keyboard(&mut self, ctx: &egui::Context) {
        if self.dialog.is_some() {
            return;
        }
        let search_focus = ctx.memory(|m| m.has_focus(egui::Id::new(SEARCH_ID)));
        let typing = ctx.wants_keyboard_input();
        let (enter, up, down, left, right, esc) = ctx.input(|i| {
            (
                i.key_pressed(Key::Enter),
                i.key_pressed(Key::ArrowUp),
                i.key_pressed(Key::ArrowDown),
                i.key_pressed(Key::ArrowLeft),
                i.key_pressed(Key::ArrowRight),
                i.key_pressed(Key::Escape),
            )
        });
        let mods = ctx.input(|i| i.modifiers);
        let new_shortcut = ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::N));
        let edit_shortcut = ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::E));
        // Never steal Delete/arrow keys from a focused text field, otherwise the
        // search box cannot be edited with Delete or the cursor keys.
        let del_shortcut = if typing {
            false
        } else {
            ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Delete))
        };
        let copy_shortcut = if !typing && !search_focus {
            ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::C))
        } else {
            false
        };
        let comma = ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::Comma));
        if comma {
            self.show_help = !self.show_help;
        }
        if copy_shortcut && !self.batch {
            if let Some(item) = self.selected_item().cloned() {
                self.copy(ctx, &item, None, false);
            }
            return;
        }
        if new_shortcut && !self.batch {
            self.open_new();
            return;
        }
        if edit_shortcut && !self.batch {
            if let Some(id) = self.selected_item().map(|i| i.id.clone()) {
                self.open_edit(&id);
            }
            return;
        }
        if self.batch {
            if esc {
                self.batch = false;
                self.batch_ids.clear();
            }
            return;
        }
        if self.view != ViewMode::Normal {
            return;
        }
        if search_focus && esc {
            if !self.query.is_empty() {
                self.set_query(String::new());
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
            return;
        }
        if self.menu_note.is_some() && esc {
            self.menu_note = None;
            return;
        }
        if esc && !typing {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            return;
        }
        if typing && !search_focus {
            return;
        }
        if !self.batch && !self.results.is_empty() {
            // Enter stays available while the search box has focus: the hint
            // text promises "回车粘贴" for the typed query.
            if enter && !mods.shift {
                if let Some(item) = self.selected_item().cloned() {
                    self.copy(ctx, &item, None, true);
                }
                return;
            }
            if !typing {
                if down || right {
                    if self.selected + 1 < self.results.len() {
                        self.selected += 1;
                        self.scroll_to_selected = true;
                    }
                } else if up || left {
                    self.selected = self.selected.saturating_sub(1);
                    self.scroll_to_selected = true;
                }
                if del_shortcut {
                    let id = match self.result_at(self.selected) {
                Some(item) => item.id.clone(),
                None => return,
            };
                    self.delete_confirm(vec![id]);
                    return;
                }
            }
        }
    }
    fn open_settings_menu(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let mut theme_toggle = false;
        let mut open_settings = false;
        let mut open_help = false;
        let mut export_json = false;
        let mut export_sqlite = false;
        let mut import = false;
        let mut quit = false;
        ui.menu_button(RichText::new("⋯").size(20.0), |ui| {
            ui.set_min_width(210.0);
            if ui.button("打开数据目录").clicked() {
                let root = self.data_root.clone();
                if let Err(e) = std::fs::create_dir_all(&root) {
                    self.storage_warning = Some(e.to_string());
                }
                open_settings = true;
                let _ = std::process::Command::new("explorer.exe")
                    .arg(&root)
                    .spawn();
                ui.close_menu();
            }
            if ui.button("导入 uTools / KuaiTie 备份…").clicked() {
                import = true;
                ui.close_menu();
            }
            ui.separator();
            if ui.button("导出 JSON 备份").clicked() {
                export_json = true;
                ui.close_menu();
            }
            if ui.button("导出 SQLite 查阅库").clicked() {
                export_sqlite = true;
                ui.close_menu();
            }
            ui.separator();
            if ui
                .button(if self.dark {
                    "切换为浅色界面"
                } else {
                    "切换为深色界面"
                })
                .clicked()
            {
                theme_toggle = true;
                ui.close_menu();
            }
            if ui.button("快捷键与粘贴设置").clicked() {
                open_settings = true;
                ui.close_menu();
            }
            if ui.button("使用说明  Ctrl+,").clicked() {
                open_help = true;
                ui.close_menu();
            }
            ui.separator();
            if ui.button("退出 KuaiTie").clicked() {
                quit = true;
                ui.close_menu();
            }
        });
        if theme_toggle {
            self.preferred_theme = Some(!self.dark);
            self.settings.dark = self.preferred_theme;
        }
        if open_help {
            self.show_help = true;
        }
        if import {
            let picked = rfd::FileDialog::new()
                .add_filter("KuaiTie / uTools JSON 备份", &["json"])
                .set_title("选择备份 JSON")
                .pick_file();
            if let Some(p) = picked {
                self.start_import(p);
            }
        }
        if export_json || export_sqlite {
            let dialog = rfd::FileDialog::new()
                .set_title(if export_json {
                    "导出 JSON 备份"
                } else {
                    "导出 SQLite 快照"
                })
                .set_file_name(if export_json {
                    format!(
                        "KuaiTie-{}.json",
                        chrono::Local::now().format("%Y%m%d-%H%M%S")
                    )
                } else {
                    format!(
                        "KuaiTie-{}.sqlite",
                        chrono::Local::now().format("%Y%m%d-%H%M%S")
                    )
                });
            let picked = if export_json {
                dialog.add_filter("JSON", &["json"]).save_file()
            } else {
                dialog.add_filter("SQLite", &["sqlite"]).save_file()
            };
            if let Some(p) = picked {
                if let Some(e) = self.engine.as_ref() {
                    let r = if export_json {
                        e.export_json(&p)
                    } else {
                        e.export_sqlite(&p)
                    };
                    match r {
                        Ok(()) => {
                            self.toast(ToastKind::Success, format!("已导出到 {}", p.display()))
                        }
                        Err(e) => self.error("导出失败", e),
                    }
                }
            }
        }
        if quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
    fn toolbar(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = view::palette(self.dark);
        ui.horizontal_centered(|ui| {
            let search = ui.add_sized(
                [(ui.available_width() - 220.0).max(140.0), 32.0],
                TextEdit::singleline(&mut self.query)
                    .id(egui::Id::new(SEARCH_ID))
                    .hint_text("搜索正文、备注或代码  /  回车粘贴")
                    .margin(Margin::symmetric(14, 6))
                    .vertical_align(Align::Center),
            );
            if self.focus_search {
                search.request_focus();
                self.focus_search = false;
            }
            if search.changed() {
                self.set_query(self.query.clone());
            }
            if search.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                self.commit_search(ctx);
            }
            ui.add_space(4.0);
            if view::chip(
                ui,
                if self.batch { "取消批量" } else { "批量" },
                if self.batch { p.selected } else { p.muted },
            )
            .clicked()
            {
                self.batch = !self.batch;
                self.batch_ids.clear();
                self.menu_note = None;
            }
            if ui
                .add_enabled(
                    self.batch,
                    egui::Button::new(format!("删除 {}", self.batch_ids.len())),
                )
                .clicked()
            {
                self.delete_confirm(self.batch_ids.iter().cloned().collect());
            }
            ui.separator();
            self.open_settings_menu(ctx, ui);
        });
    }
    fn sidebar(&mut self, ui: &mut Ui) {
        let p = view::palette(self.dark);
        let total = self.items.len();
        // Count items, not tag links: `tags_with_counts` counts one link per
        // tag, so summing it would under-report "无标签" for multi-tag notes.
        let untagged = self.items.iter().filter(|i| i.tags.is_empty()).count();
        ScrollArea::vertical()
            .id_salt(TAG_SCROLL)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                if self.tag_row(ui, "全部", total, self.mode == Mode::All, "▦") {
                    self.set_mode(Mode::All, String::new());
                }
                if self.tag_row(ui, "无标签", untagged, self.mode == Mode::Untagged, "◇") {
                    self.set_mode(Mode::Untagged, String::new());
                }
                ui.add_space(7.0);
                ui.separator();
                ui.add_space(3.0);
                let tags = self.tags.clone();
                for (tag, count) in &tags {
                    let selected = self.mode == Mode::Tag && self.tag_code == tag.code;
                    let text = if selected {
                        format!("{}  {}", tag.name, count)
                    } else {
                        tag.name.clone()
                    };
                    let row = ui.add(
                        egui::Button::new(RichText::new(text).size(13.0).color(if selected {
                            p.on_accent
                        } else {
                            p.muted
                        }))
                        .fill(if selected {
                            p.accent
                        } else {
                            Color32::TRANSPARENT
                        })
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(5))
                        .min_size(Vec2::new(ui.available_width(), 30.0))
                        .wrap_mode(egui::TextWrapMode::Truncate),
                    );
                    if row.clicked() {
                        self.set_mode(Mode::Tag, tag.code.clone());
                    }
                    if row.secondary_clicked() {
                        self.menu_tag = Some((tag.code.clone(), row.rect.right_top()));
                    }
                    let _ = count;
                }
            });
    }
    fn tag_row(
        &mut self,
        ui: &mut Ui,
        name: &str,
        count: usize,
        selected: bool,
        icon: &str,
    ) -> bool {
        let p = view::palette(self.dark);
        let row = ui.add(
            egui::Button::new(
                RichText::new(format!("{icon}  {name}  {count}"))
                    .size(13.5)
                    .color(if selected { p.on_accent } else { p.muted }),
            )
            .fill(if selected {
                p.accent
            } else {
                Color32::TRANSPARENT
            })
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(5))
            .min_size(Vec2::new(ui.available_width(), 34.0))
            .wrap_mode(egui::TextWrapMode::Truncate),
        );
        row.clicked()
    }
    fn normal_list(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = view::palette(self.dark);
        let shown = ((self.page * view::PAGE).min(self.results.len())) as f32;
        let slots: Vec<usize> = self
            .results
            .iter()
            .take(shown as usize)
            .cloned()
            .collect();
        let mut clicked = None;
        let mut double = None;
        let mut open_img = None;
        let mut toggled = None;
        let pinned = self.pinned_ids();
        let batch = self.batch;
        let selected = self.selected;
        let pointer = ui.input(|i| i.pointer.interact_pos());
        let mut secondary = None;
        let mut selected_rect = None;
        let mut output = ScrollArea::vertical()
            .id_salt(MAIN_SCROLL)
            .auto_shrink([false, false]);
        if self.scroll_reset {
            output = output.vertical_scroll_offset(0.0);
        }
        output.show(ui, |ui| {
            // Cards have per-item heights, so every card is laid out in order.
            // Guessing a fixed row height previously produced gaps, overlapping
            // hit areas and unreachable cards.
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 10.0;
            for (idx, slot) in slots.iter().enumerate() {
                let Some(item) = self.items.get(*slot) else {
                    continue;
                };
                let is_selected = idx == selected;
                let resp = view::note_card(
                    ui,
                    item,
                    view::CardState {
                        selected: is_selected,
                        pinned: pinned.contains(&item.id),
                        batch,
                        checked: self.batch_ids.contains(&item.id),
                        palette: p,
                        _marker: std::marker::PhantomData,
                    },
                    &self.textures,
                    &mut self.code_cache,
                );
                if resp.clicked {
                    clicked = Some(idx);
                }
                if resp.double_clicked {
                    double = Some(idx);
                }
                if resp.secondary_clicked {
                    secondary = Some(idx);
                }
                if resp.toggled {
                    toggled = Some(item.id.clone());
                }
                if resp.open_image {
                    open_img = Some(item.clone());
                }
                if is_selected {
                    selected_rect = Some(resp.rect);
                }
            }
            if self.scroll_to_selected {
                if let Some(rect) = selected_rect {
                    ui.scroll_to_rect(rect, None);
                }
            }
        });
        self.scroll_reset = false;
        self.scroll_to_selected = false;
        if let Some(idx) = secondary {
            self.selected = idx;
            if let Some(id) = self.result_at(idx).map(|item| item.id.clone()) {
                self.menu_note = Some((id.clone(), pointer.unwrap_or(egui::pos2(120.0, 120.0))));
            }
        }
        if let Some(idx) = clicked {
            self.selected = idx;
            self.scroll_to_selected = false;
        }
        if let Some(idx) = double {
            if !self.batch {
                if let Some(item) = self.result_at(idx).cloned() {
                    self.selected = idx;
                    self.copy(ctx, &item, None, true);
                }
            }
        }
        if self.batch {
            let toggle = toggled.or_else(|| {
                clicked.and_then(|idx| self.result_at(idx).map(|item| item.id.clone()))
            });
            if let Some(id) = toggle {
                if !self.batch_ids.remove(&id) {
                    self.batch_ids.insert(id);
                }
            }
        }
        if let Some(item) = open_img {
            if let Some(e) = self.engine.as_ref() {
                if let Ok(bytes) = e.attachment_bytes(&item.image_digest) {
                    let ext = if item.image_mime == "image/png" {
                        "png"
                    } else {
                        "jpg"
                    };
                    let target = self
                        .data_root
                        .join("preview")
                        .join(format!("{}.{ext}", item.image_digest));
                    if std::fs::create_dir_all(target.parent().unwrap()).is_ok()
                        && std::fs::write(&target, &bytes).is_ok()
                    {
                        let _ = std::process::Command::new("explorer.exe")
                            .arg(&target)
                            .spawn();
                    }
                }
            }
        }
        // Footer: how many rows are shown plus incremental paging.
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("{} / {} 条", shown as usize, self.results.len()))
                    .size(12.0)
                    .color(p.muted),
            );
            if shown < self.results.len() as f32 && ui.button("加载更多").clicked() {
                self.page += 1;
            }
        });
    }
    fn batch_list(&mut self, ui: &mut Ui) {
        let p = view::palette(self.dark);
        let total = self.results.len();
        let selected = self.batch_ids.len();
        let all = total > 0 && selected == total;
        let mut checked = all;
        if ui
            .checkbox(&mut checked, format!("全选  ·  已选 {selected} 条"))
            .changed()
        {
            self.batch_ids.clear();
            if checked {
                let ids: Vec<String> = self
                    .results
                    .iter()
                    .filter_map(|slot| self.items.get(*slot))
                    .map(|item| item.id.clone())
                    .collect();
                self.batch_ids.extend(ids);
            }
        }
        ui.separator();
        ScrollArea::vertical()
            .id_salt(BATCH_SCROLL)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let rows: Vec<usize> = self.results.clone();
                for item in rows.iter().filter_map(|slot| self.items.get(*slot)) {
                    let mut on = self.batch_ids.contains(&item.id);
                    let title = if item.kind == "image" {
                        if item.remark.is_empty() {
                            "（无备注图片）".to_string()
                        } else {
                            item.remark.clone()
                        }
                    } else {
                        normalize_capture(&item.content.chars().take(180).collect::<String>())
                    };
                    Frame::new()
                        .fill(p.card)
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::same(9))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                if ui.checkbox(&mut on, "").changed() {
                                    if on {
                                        self.batch_ids.insert(item.id.clone());
                                    } else {
                                        self.batch_ids.remove(&item.id);
                                    }
                                }
                                ui.vertical(|ui| {
                                    ui.label(
                                        RichText::new(view::truncate_chars(
                                            &title.replace('\n', "  "),
                                            95,
                                        ))
                                        .size(13.5),
                                    );
                                    if !item.remark.is_empty() && item.kind == "text" {
                                        ui.label(
                                            RichText::new(&item.remark).size(12.0).color(p.muted),
                                        );
                                    }
                                });
                            });
                        });
                    ui.add_space(6.0);
                }
            });
    }
    fn right_rail(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = view::palette(self.dark);
        let has = !self.results.is_empty() && self.view == ViewMode::Normal;
        ui.with_layout(Layout::top_down(Align::Center), |ui| {
            let send = ui
                .add_enabled(
                    has,
                    egui::Button::new(RichText::new("➤").size(19.0).color(p.on_accent))
                        .fill(p.accent)
                        .corner_radius(CornerRadius::same(22))
                        .min_size(Vec2::splat(44.0)),
                )
                .on_hover_text("执行粘贴（双击记录 / Enter）");
            if send.clicked() {
                if let Some(item) = self.selected_item().cloned() {
                    self.copy(ctx, &item, None, true);
                }
            }
            ui.add_space(12.0);
            let copy = ui
                .add_enabled(
                    has,
                    egui::Button::new(RichText::new("⧉").size(21.0).color(p.text))
                        .fill(p.card)
                        .corner_radius(CornerRadius::same(20))
                        .min_size(Vec2::splat(40.0)),
                )
                .on_hover_text("复制内容（Ctrl+C）");
            if copy.clicked() {
                if let Some(item) = self.selected_item().cloned() {
                    self.copy(ctx, &item, None, false);
                }
            }
            ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
                ui.add_space(6.0);
                if ui
                    .add(
                        egui::Button::new(RichText::new("✎").size(17.0))
                            .fill(p.card)
                            .corner_radius(CornerRadius::same(20))
                            .min_size(Vec2::splat(40.0)),
                    )
                    .on_hover_text("编辑记录（Ctrl+E）")
                    .clicked()
                {
                    if let Some(id) = self.selected_item().map(|i| i.id.clone()) {
                        self.open_edit(&id);
                    }
                }
                ui.add_space(12.0);
                if ui
                    .add_enabled(
                        has,
                        egui::Button::new(RichText::new("🗑").size(17.0))
                            .fill(p.card)
                            .corner_radius(CornerRadius::same(20))
                            .min_size(Vec2::splat(40.0)),
                    )
                    .on_hover_text("删除记录（Delete）")
                    .clicked()
                {
                    if let Some(id) = self.selected_item().map(|i| i.id.clone()) {
                        self.delete_confirm(vec![id]);
                    }
                }
                ui.add_space(12.0);
                if ui
                    .add_enabled(
                        self.mode == Mode::Tag,
                        egui::Button::new(RichText::new("📌").size(16.0))
                            .fill(p.card)
                            .corner_radius(CornerRadius::same(20))
                            .min_size(Vec2::splat(40.0)),
                    )
                    .on_hover_text("置顶当前标签下的选中记录")
                    .clicked()
                {
                    if let Some(id) = self.selected_item().map(|i| i.id.clone()) {
                        self.pin(&id);
                    }
                }
                ui.add_space(20.0);
                if ui
                    .add(
                        egui::Button::new(RichText::new("＋").size(23.0).color(p.on_accent))
                            .fill(p.accent)
                            .corner_radius(CornerRadius::same(22))
                            .min_size(Vec2::splat(44.0)),
                    )
                    .on_hover_text("新增记录（Ctrl+N）")
                    .clicked()
                {
                    self.open_new();
                }
            });
        });
    }
    fn main_view(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = view::palette(self.dark);
        match self.view {
            ViewMode::Normal => {
                if self.items.is_empty() {
                    ui.vertical_centered(|ui| {
                        ui.add_space(80.0);
                        ui.label(
                            RichText::new("把常用的文字、代码和图片，留在手边。")
                                .size(26.0)
                                .strong(),
                        );
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new("KuaiTie 是独立的原生快贴应用，数据只保存在你的电脑上。")
                                .size(14.0)
                                .color(p.muted),
                        );
                        ui.add_space(26.0);
                        ui.horizontal(|ui| {
                            ui.add_space((ui.available_width() - 280.0).max(0.0) / 2.0);
                            if ui
                                .add(
                                    egui::Button::new(RichText::new(" 导入现有备份 ").size(15.0))
                                        .fill(p.accent)
                                        .corner_radius(CornerRadius::same(8)),
                                )
                                .clicked()
                            {
                                let picked = rfd::FileDialog::new()
                                    .add_filter("KuaiTie / uTools JSON 备份", &["json"])
                                    .set_title("选择备份 JSON")
                                    .pick_file();
                                if let Some(path) = picked {
                                    self.do_import(path);
                                }
                            }
                            if ui.button("先新建一条记录").clicked() {
                                self.open_new();
                            }
                        });
                        ui.add_space(14.0);
                        if let Some(report) = &self.import_report {
                            ui.label(RichText::new(report).color(p.muted));
                        }
                    });
                } else if self.results.is_empty() {
                    ui.vertical_centered(|ui| {
                        ui.add_space(110.0);
                        ui.label(
                            RichText::new(if self.query.is_empty() {
                                "这个标签下还没有记录"
                            } else {
                                "没有找到匹配的记录"
                            })
                            .size(18.0)
                            .color(p.muted),
                        );
                        ui.add_space(12.0);
                        if !self.query.is_empty() {
                            if ui.button("清除搜索").clicked() {
                                self.set_query(String::new());
                            }
                        } else if ui.button("新增记录").clicked() {
                            self.open_new();
                        }
                    });
                } else {
                    self.normal_list(ctx, ui);
                }
            }
            ViewMode::Trash => {
                ui.heading("回收与整理");
                ui.add_space(12.0);
                view::status_banner(
                    ui,
                    "数据库完整性",
                    "每次启动、刷新和导入后检查外键、图片引用与 SQLite integrity_check。",
                    p,
                );
                ui.add_space(14.0);
                ui.label(format!("删除记录墓碑：{} 个", self.deleted_count(false)));
                ui.label(format!("删除标签墓碑：{} 个", self.deleted_count(true)));
                ui.add_space(12.0);
                ui.label(RichText::new("墓碑只保留原 ID，不包含被删正文，也不能还原原内容。原 uTools 备份文件始终未被改写。").color(p.muted));
            }
            ViewMode::Import => {}
        }
    }
    fn deleted_count(&self, _tag: bool) -> usize {
        self.engine
            .as_ref()
            .and_then(|e| e.snapshot().ok())
            .map_or(0, |s| s.deleted_items.len() + s.deleted_tags.len())
    }
    fn modal_shell(
        ctx: &egui::Context,
        id: &str,
        title: &str,
        width: f32,
        p: Palette,
        add: impl FnOnce(&mut Ui),
    ) {
        egui::Modal::new(egui::Id::new(id))
            .frame(
                Frame::new()
                    .fill(p.card)
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::same(22)),
            )
            .show(ctx, |ui| {
                ui.set_width(width);
                ui.label(RichText::new(title).size(18.0).strong());
                ui.add_space(12.0);
                add(ui);
            });
    }
    fn note_dialog(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = view::palette(self.dark);
        let options = self.tags.iter().map(|(t, _)| t.clone()).collect::<Vec<_>>();
        let names: HashMap<String, String> = options
            .iter()
            .map(|t| (t.code.clone(), t.name.clone()))
            .collect();
        let languages = LANGS;
        let mut remove_image = false;
        let mut pick_file = false;
        let mut capture = false;
        let mut save = false;
        let mut cancel = false;
        let mut remove_tag: Option<String> = None;
        let form_key = self.form_key;
        {
            let Some(form) = self.form.as_mut() else {
                return;
            };
            ui.label(RichText::new("标签").size(12.5).color(p.muted));
            ui.horizontal_wrapped(|ui| {
                for code in &form.selected_tags {
                    let b = view::chip(
                        ui,
                        &format!(
                            "{}  ×",
                            names.get(code).map(String::as_str).unwrap_or(code.as_str())
                        ),
                        p.accent,
                    )
                    .on_hover_text("点击移除标签");
                    if b.clicked() {
                        remove_tag = Some(code.clone());
                    }
                }
            });
            let filter = form.tag_query.to_lowercase();
            let candidates: Vec<&Tag> = options
                .iter()
                .filter(|t| {
                    !form.selected_tags.contains(&t.code)
                        && (filter.is_empty() || t.name.to_lowercase().contains(&filter))
                })
                .take(8)
                .collect();
            let tag_resp = ui.add(
                TextEdit::singleline(&mut form.tag_query)
                    .id_salt(("edit-tags", form_key))
                    .hint_text("筛选或输入新标签，Enter 添加")
                    .margin(Margin::symmetric(9, 6)),
            );
            if tag_resp.changed() {}
            if tag_resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                let new = form.tag_query.trim().to_string();
                if !new.is_empty()
                    && !form
                        .selected_tags
                        .iter()
                        .any(|c| names.get(c).map(String::as_str).unwrap_or(c.as_str()) == new)
                {
                    let code = options
                        .iter()
                        .find(|t| t.name == new)
                        .map(|t| t.code.clone())
                        .unwrap_or_else(|| kuaitie_core::legacy_tag_code(&new));
                    form.selected_tags.push(code);
                    form.tag_query.clear();
                    tag_resp.request_focus();
                }
            }
            if !candidates.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    for t in candidates {
                        if view::chip(ui, &t.name, p.muted).clicked() {
                            form.selected_tags.push(t.code.clone());
                            form.tag_query.clear();
                        }
                    }
                });
            }
            ui.add_space(8.0);
            let content_id = egui::Id::new(("kuaite-edit-content", form_key));
            if let Some(image) = &form.image {
                ui.label(
                    RichText::new(format!(
                        "图片 {} × {} · {} KB · 保存时只写入 KuaiTie 的附件目录",
                        image.width,
                        image.height,
                        image.png.len() / 1024
                    ))
                    .size(12.0)
                    .color(p.muted),
                );
                Frame::new()
                    .fill(p.bg)
                    .corner_radius(CornerRadius::same(7))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        let tex = image.texture(ctx);
                        let scale = (ui.available_width() / image.width as f32)
                            .min(280.0 / image.height as f32)
                            .max(0.02);
                        let size =
                            Vec2::new(image.width as f32 * scale, image.height as f32 * scale);
                        ui.centered_and_justified(|ui| {
                            ui.add(egui::Image::new((tex.id(), size)));
                        });
                    });
                if ui.button("移除图片，改为文本").clicked() {
                    remove_image = true;
                }
            } else {
                let h = (ctx.screen_rect().height() - 300.0).clamp(150.0, 330.0);
                let out = TextEdit::multiline(&mut form.content)
                    .id(content_id)
                    .hint_text("内容")
                    .lock_focus(true)
                    .desired_width(f32::INFINITY)
                    .desired_rows(8)
                    .min_size(Vec2::new(0.0, h))
                    .margin(Margin::symmetric(12, 10))
                    .show(ui);
                if form.focus_pending {
                    out.response.request_focus();
                    form.focus_pending = false;
                }
                if out.response.changed() {}
                // Preserve the original single-Ctrl+S save key even while typing.
                if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(Key::S)) {
                    save = true;
                }
                if out.response.has_focus()
                    && ctx
                        .input(|i| i.key_pressed(Key::Tab) && !i.modifiers.ctrl && !i.modifiers.alt)
                {
                    if let Some(range) = out.cursor_range {
                        let chars: Vec<char> = form.content.chars().collect();
                        let a = range.primary.ccursor.index.min(chars.len());
                        let b = range.secondary.ccursor.index.min(chars.len());
                        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                        let mut next = String::with_capacity(form.content.len() + 1);
                        next.extend(&chars[..lo]);
                        next.push('\t');
                        next.extend(&chars[hi..]);
                        form.content = next;
                        let cursor = egui::text::CCursor::new(lo + 1);
                        let mut state = out.state.clone();
                        state
                            .cursor
                            .set_char_range(Some(egui::text_selection::CCursorRange::one(cursor)));
                        state.store(ctx, out.response.id);
                        out.response.request_focus();
                    }
                    ctx.input_mut(|i| {
                        i.consume_key(egui::Modifiers::NONE, Key::Tab);
                    });
                }
                ui.horizontal(|ui| {
                    if ui
                        .button("图片文件")
                        .on_hover_text("选择 png、jpg、jpeg")
                        .clicked()
                    {
                        pick_file = true;
                    }
                    if ui.button("屏幕截图").clicked() {
                        capture = true;
                    }
                    ui.label(RichText::new("代码语言").size(12.0).color(p.muted));
                    let lang_title = LANGS
                        .iter()
                        .find(|(k, _)| *k == form.code_lang)
                        .map_or("无 / 纯文本", |(_, v)| *v);
                    let selected = ui
                        .add(egui::Button::new(format!("{} ▾", lang_title)))
                        .on_hover_text("选择编程语言后以等宽字体和只读着色预览");
                    if selected.clicked() {
                        form.lang_menu = !form.lang_menu;
                    }
                    if form.lang_menu {
                        egui::Window::new("代码语言选择")
                            .collapsible(false)
                            .resizable(false)
                            .max_height(340.0)
                            .show(ctx, |ui| {
                                ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                                    if ui
                                        .selectable_label(form.code_lang.is_empty(), "无 / 纯文本")
                                        .clicked()
                                    {
                                        form.code_lang.clear();
                                        form.lang_menu = false;
                                    }
                                    for (key, name) in languages {
                                        if ui
                                            .selectable_label(form.code_lang == *key, *name)
                                            .clicked()
                                        {
                                            form.code_lang = key.to_string();
                                            form.lang_menu = false;
                                        }
                                    }
                                });
                            });
                    }
                });
            }
            let remark_id = egui::Id::new(("kuaite-edit-remark", form_key));
            if ui
                .add(
                    TextEdit::singleline(&mut form.remark)
                        .id(remark_id)
                        .hint_text("备注（可选）")
                        .margin(Margin::symmetric(9, 6)),
                )
                .changed()
            {}
            ui.add_space(8.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let can_save = !form.content.is_empty() || form.image.is_some();
                if ui
                    .add_enabled(
                        can_save,
                        egui::Button::new(RichText::new("保存  Ctrl+S").color(p.on_accent))
                            .fill(p.accent)
                            .corner_radius(CornerRadius::same(7)),
                    )
                    .clicked()
                {
                    save = true;
                }
                if ui.button("取消").clicked() {
                    cancel = true;
                }
            });
            if let Some(code) = remove_tag {
                form.selected_tags.retain(|c| c != &code);
            }
            if remove_image {
                form.image = None;
                form.original_image = false;
                form.focus_pending = true;
            }
        }
        if pick_file {
            self.choose_file(ctx);
        }
        if capture {
            self.capture(ctx);
        }
        if cancel && self.dialog == Some(Dialog::Note) {
            self.dialog = None;
            self.form = None;
            ctx.memory_mut(|m| m.request_focus(egui::Id::new(SEARCH_ID)));
        }
        if save {
            self.save_form(ctx);
        }
    }
    fn tag_dialog(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = view::palette(self.dark);
        let mut ok = false;
        let mut cancel = false;
        ui.label(
            RichText::new(
                "标签名称最多 60 个字符；改名会保留现有条目关联，并更新置顶对应的标签代码。",
            )
            .size(12.5)
            .color(p.muted),
        );
        let resp = ui.add(
            TextEdit::singleline(&mut self.tag_form)
                .hint_text("标签名称")
                .char_limit(60)
                .margin(Margin::symmetric(9, 7)),
        );
        if !resp.has_focus() {
            resp.request_focus();
        }
        if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            ok = true;
        }
        ui.horizontal(|ui| {
            if ui
                .add(egui::Button::new(RichText::new("保存").color(p.on_accent)).fill(p.accent))
                .clicked()
            {
                ok = true;
            }
            if ui.button("取消").clicked() {
                cancel = true;
            }
        });
        if ok {
            self.save_tag();
        }
        if cancel {
            self.dialog = None;
            self.tag_edit = None;
        }
    }
    fn batch_dialog(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = view::palette(self.dark);
        let mut ok = false;
        let mut cancel = false;
        ui.label(format!(
            "为选中的 {} 条记录追加标签（保留原有标签）",
            self.batch_ids.len()
        ));
        let filter = self.batch_tag_query.to_lowercase();
        let mut select: Option<String> = None;
        egui::ComboBox::from_id_salt("batch-tag-picker")
            .selected_text(if self.batch_form.is_empty() {
                "选择已有标签".to_string()
            } else {
                self.tag_label(&self.batch_form)
            })
            .width(300.0)
            .show_ui(ui, |ui| {
                ui.add(TextEdit::singleline(&mut self.batch_tag_query).hint_text("筛选标签…"));
                for (t, _) in &self.tags {
                    if filter.is_empty() || t.name.to_lowercase().contains(&filter) {
                        if ui
                            .selectable_label(self.batch_form == t.code, &t.name)
                            .clicked()
                        {
                            select = Some(t.code.clone());
                        }
                    }
                }
            });
        if let Some(code) = select {
            self.batch_form = code;
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui
                .add(egui::Button::new(RichText::new("确定").color(p.on_accent)).fill(p.accent))
                .clicked()
            {
                ok = true;
            }
            if ui.button("取消").clicked() {
                cancel = true;
            }
        });
        if ok {
            self.do_batch();
        }
        if cancel {
            self.dialog = None;
            self.batch_form.clear();
        }
    }
    fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(kind) = self.dialog else {
            return;
        };
        let p = view::palette(self.dark);
        if ctx.input(|i| i.key_pressed(Key::Escape))
            && kind != Dialog::Note
            && kind != Dialog::Import
        {
            self.dialog = None;
            return;
        }
        match kind {
            Dialog::Note => {
                let title = if self.form.as_ref().is_some_and(|f| f.id.is_some()) {
                    "编辑记录"
                } else {
                    "新增记录"
                };
                let width = (ctx.screen_rect().width() - 70.0).clamp(360.0, 680.0);
                Self::modal_shell(ctx, "kuaite-note-dialog", title, width, p, |ui| {
                    self.note_dialog(ctx, ui)
                });
            }
            Dialog::Batch => {
                Self::modal_shell(ctx, "kuaite-batch-dialog", "批量编辑", 480.0, p, |ui| {
                    self.batch_dialog(ctx, ui)
                })
            }
            Dialog::Tag => {
                let title = if self.tag_edit.is_some() {
                    "修改标签"
                } else {
                    "新建标签"
                };
                Self::modal_shell(ctx, "kuaite-tag-dialog", title, 420.0, p, |ui| {
                    self.tag_dialog(ctx, ui)
                });
            }
            Dialog::DeleteItems => {
                let n = self.delete_ids.len();
                let ids = self.delete_ids.clone();
                let label = ids
                    .first()
                    .and_then(|id| self.items.iter().find(|i| &i.id == id))
                    .map(|i| {
                        if i.kind == "image" {
                            "该图片及其未共享的附件".to_string()
                        } else {
                            view::truncate_chars(i.content.trim().lines().next().unwrap_or(""), 72)
                        }
                    })
                    .unwrap_or_default();
                Self::modal_shell(
                    ctx,
                    "kuaite-delete-items",
                    "删除记录？",
                    420.0,
                    p,
                    |ui| {
                        ui.label(format!("将删除 {n} 条记录及对应使用记录。此操作不可撤销。"));
                        if n == 1 {
                            ui.add_space(6.0);
                            ui.label(RichText::new(label).color(p.muted));
                        }
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if ui
                                .add(
                                    egui::Button::new(RichText::new("删除").color(Color32::WHITE))
                                        .fill(p.selected),
                                )
                                .clicked()
                            {
                                self.delete_selected();
                            }
                            if ui.button("取消").clicked() {
                                self.dialog = None;
                            }
                        });
                    },
                );
            }
            Dialog::DeleteTag => {
                let code = self.tag_edit.clone().unwrap_or_default();
                let count = self.tag_count(&code);
                let name = self.tag_label(&code);
                Self::modal_shell(ctx, "kuaite-delete-tag", "删除标签？", 440.0, p, |ui| {
                    ui.label(format!("标签「{name}」关联 {count} 条记录。删除只移除标签和关联，记录正文、备注与图片仍会保留。"));
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add(egui::Button::new("删除标签").fill(p.selected))
                            .clicked()
                        {
                            self.delete_tag_submit();
                        }
                        if ui.button("取消").clicked() {
                            self.dialog = None;
                            self.tag_edit = None;
                        }
                    });
                });
            }
            Dialog::Import => {
                let path = self.import_path.clone();
                Self::modal_shell(
                    ctx,
                    "kuaite-import-confirm",
                    "导入会替换当前资料库",
                    520.0,
                    p,
                    |ui| {
                        ui.label("当前资料库已有记录。导入前 KuaiTie 会先在数据目录自动导出当前数据库的 JSON 备份，再以所选备份替换当前数据。原备份和 uTools 文件不会被改写。");
                        ui.add_space(8.0);
                        ui.label(RichText::new(&path).size(12.0).color(p.muted));
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("备份当前数据并导入").color(p.on_accent),
                                    )
                                    .fill(p.accent),
                                )
                                .clicked()
                            {
                                self.do_import(PathBuf::from(path));
                            }
                            if ui.button("取消").clicked() {
                                self.dialog = None;
                            }
                        });
                    },
                );
            }
        }
    }
    fn tag_menus(&mut self, ctx: &egui::Context) {
        if let Some((code, pos)) = self.menu_tag.clone() {
            let mut close = false;
            let mut edit = false;
            let mut delete = false;
            egui::Area::new(egui::Id::new("kuaite-tag-menu"))
                .order(egui::Order::Foreground)
                .fixed_pos(pos)
                .show(ctx, |ui| {
                    Frame::popup(ui.style()).show(ui, |ui| {
                        ui.set_min_width(140.0);
                        if ui.button("修改标签").clicked() {
                            edit = true;
                            ui.close_menu();
                        }
                        if ui.button("删除标签").clicked() {
                            delete = true;
                            ui.close_menu();
                        }
                        if ui.button("新建标签").clicked() {
                            close = true;
                            ui.close_menu();
                        }
                    });
                });
            if ctx.input(|i| i.pointer.secondary_clicked() || i.pointer.primary_clicked())
                && !ctx.is_pointer_over_area()
            {
                close = true;
            }
            if edit {
                self.tag_form = self.tag_label(&code);
                self.tag_edit = Some(code.clone());
                self.menu_tag = None;
                self.dialog = Some(Dialog::Tag);
            }
            if delete {
                self.delete_tag_confirm(&code);
            }
            if close {
                self.menu_tag = None;
                if self.dialog.is_none() {
                    self.tag_edit = None;
                    self.tag_form = String::new();
                    self.dialog = Some(Dialog::Tag);
                }
            }
        }
        if let Some((id, pos)) = self.menu_note.clone() {
            if self.batch {
                self.menu_note = None;
                return;
            }
            let mut action = String::new();
            egui::Area::new(egui::Id::new("kuaite-note-menu"))
                .order(egui::Order::Foreground)
                .fixed_pos(pos)
                .show(ctx, |ui| {
                    Frame::popup(ui.style()).show(ui, |ui| {
                        ui.set_min_width(160.0);
                        for (text, key) in [
                            ("执行粘贴", "paste"),
                            ("复制记录", "copy"),
                            ("编辑记录", "edit"),
                            ("删除记录", "delete"),
                        ] {
                            if ui.button(text).clicked() {
                                action = key.to_string();
                                ui.close_menu();
                            }
                        }
                        if self.mode == Mode::Tag {
                            if ui
                                .button(if self.show_pins(&id) {
                                    "取消置顶"
                                } else {
                                    "置顶记录"
                                })
                                .clicked()
                            {
                                action = "pin".to_string();
                                ui.close_menu();
                            }
                        }
                    });
                });
            if !action.is_empty() {
                if let Some(item) = self.items.iter().find(|i| i.id == id).cloned() {
                    match action.as_str() {
                        "paste" => self.copy(ctx, &item, None, true),
                        "copy" => self.copy(ctx, &item, None, false),
                        "edit" => self.open_edit(&id),
                        "delete" => self.delete_confirm(vec![id.clone()]),
                        "pin" => {
                            if self.show_pins(&id) {
                                self.unpin(&id);
                            } else {
                                self.pin(&id);
                            }
                        }
                        _ => {}
                    }
                    self.menu_note = None;
                }
            } else if ctx.input(|i| i.pointer.primary_clicked() || i.pointer.secondary_clicked())
                && !ctx.is_pointer_over_area()
            {
                self.menu_note = None;
            }
        }
    }
    fn overlays(&mut self, ctx: &egui::Context) {
        let p = view::palette(self.dark);
        if self.show_help {
            let mut open = self.show_help;
            let mut apply_hotkey = false;
            egui::Window::new("KuaiTie 快捷键与设置").collapsible(false).resizable(false).default_width(510.0).show(ctx,|ui|{
                ui.label(RichText::new("搜索与粘贴").strong().size(15.0));ui.label("全局热键唤出并聚焦搜索（默认 Ctrl+Alt+Space）；再按一次隐藏。");
                ui.label("Enter：复制选中记录并发送 Ctrl+V；Esc：清除搜索或隐藏窗口。");
                ui.label("↑ ↓ ← →：切换记录；Ctrl+C：仅复制，不自动粘贴；双击：执行粘贴。");
                ui.separator();ui.label(RichText::new("整理").strong().size(15.0));ui.label("Ctrl+N：新增；Ctrl+E：编辑；Delete：删除；Ctrl+,：打开本说明。");
                ui.label("批量：勾选记录后追加标签；只有“无标签”视图使用未分类筛选。");
                ui.label("标签置顶：进入具体标签，右键或点击右侧图钉。标签下仅一条置顶且全部置顶时，从外部唤出不搜索直接粘贴。");
                ui.separator();ui.label(RichText::new("全局热键").strong().size(15.0));
                ui.horizontal(|ui|{ui.add(TextEdit::singleline(&mut self.hotkey_input).hint_text("Ctrl+Alt+Space").desired_width(190.0));if ui.button("应用").clicked(){apply_hotkey=true;}});
                ui.label(RichText::new("格式：Ctrl / Alt / Shift + 字母、F1–F12 或 Space；仅当 KuaiTie 运行时生效。").size(12.0).color(p.muted));
                ui.checkbox(&mut self.settings.hide_on_copy,"复制后隐藏主窗口，返回之前使用的应用");ui.checkbox(&mut self.settings.auto_paste,"执行粘贴时发送 Ctrl+V（物理按住修饰键时跳过注入）");
                ui.separator();ui.label(RichText::new("隐私与迁移").strong().size(15.0));ui.label("不需要登录、联网或 uTools。数据文件位于本地数据目录；导入只读取指定 JSON 与图片附件。");ui.label("文本条目以纯文本显示，图片只解码 PNG / JPEG。备份中的删除墓碑作为历史保留，不显示为记录。");
                if ui.button("关闭").clicked(){open=false;}
            });
            self.show_help = open;
            if apply_hotkey {
                match self.hotkey.register(&self.hotkey_input) {
                    Ok(()) => {
                        self.hotkey_saved = true;
                        self.settings.hotkey = self.hotkey_input.clone();
                        self.save_settings();
                        self.toast(ToastKind::Success, "全局热键已更新");
                    }
                    Err(e) => self.toast(ToastKind::Warning, format!("{e}")),
                }
            } else if self.settings.hotkey != self.hotkey_input && self.hotkey.current.is_some() {
                self.hotkey_saved = false;
            }
        }
        if let Some(toast) = &self.toast {
            let color = match toast.kind {
                ToastKind::Info => p.accent,
                ToastKind::Success => Color32::from_rgb(56, 142, 60),
                ToastKind::Warning => Color32::from_rgb(237, 108, 2),
                ToastKind::Error => view::ERROR,
            };
            egui::Area::new(egui::Id::new("kuaite-toast"))
                .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -24.0))
                .interactable(false)
                .show(ctx, |ui| {
                    Frame::new()
                        .fill(if p.dark {
                            Color32::from_rgb(68, 69, 72)
                        } else {
                            Color32::from_rgb(50, 50, 52)
                        })
                        .stroke(Stroke::new(1.0, color))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(16, 10))
                        .show(ui, |ui| {
                            ui.label(RichText::new(&toast.text).size(13.0).color(Color32::WHITE));
                        });
                });
        }
    }
}

fn item_matches(item: &Item, query: &str, mode: Mode, tag: &str) -> bool {
    let tag_ok = match mode {
        Mode::All => true,
        Mode::Untagged => item.tags.is_empty(),
        Mode::Tag => item.tags.iter().any(|t| t == tag),
    };
    if !tag_ok {
        return false;
    }
    let hay = if item.kind == "image" {
        item.remark.to_lowercase()
    } else {
        format!("{}\n{}", item.content, item.remark).to_lowercase()
    };
    query
        .split_whitespace()
        .all(|term| hay.contains(&term.to_lowercase()))
}
fn default_data_root() -> PathBuf {
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        PathBuf::from(local).join("KuaiTie")
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(".kuaite-data")
    }
}
impl eframe::App for KuaiTie {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        let c = view::palette(self.dark).bg;
        c.to_normalized_gamma_f32()
    }
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.preferred_theme.is_none() {
            if let Some(system) = ctx.system_theme() {
                let dark = system == egui::Theme::Dark;
                if self.last_theme != Some(dark) {
                    self.dark = dark;
                    self.last_theme = Some(dark);
                }
            }
        }
        if let Some(dark) = self.preferred_theme {
            self.dark = dark;
        }
        // Re-installing the palette every frame forces egui to rebuild its
        // style objects on each repaint for no visual change.
        if self.applied_theme != Some(self.dark) {
            view::theme(ctx, self.dark);
            self.applied_theme = Some(self.dark);
        }
        // Temporary diagnostics: KUAITE_DIAG=<file> appends one line per frame
        // so a blank window can be told apart from "update never runs".
        if let Ok(path) = std::env::var("KUAITE_DIAG") {
            let line = format!(
                "frame screen={:?} ppp={} items={} tags={} results={} startup_error={}\n",
                ctx.screen_rect(),
                ctx.pixels_per_point(),
                self.items.len(),
                self.tags.len(),
                self.results.len(),
                self.startup_error.is_some()
            );
            use std::io::Write as _;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
                let _ = f.write_all(line.as_bytes());
            }
        }
        self.load_scroll_cleared(ctx);
        self.poll_hotkey(ctx);
        self.poll_capture(ctx);
        self.load_textures(ctx);
        self.keyboard(ctx);
        let p = view::palette(self.dark);
                egui::TopBottomPanel::top("kuaite-topbar")
                    .frame(
                        Frame::new()
                            .fill(p.bg)
                            .inner_margin(Margin::symmetric(14, 10)),
                    )
                    .show(ctx, |ui| self.toolbar(ctx, ui));
                egui::SidePanel::left("kuaite-sidebar")
                    .resizable(true)
                    .default_width(182.0)
                    .width_range(148.0..=310.0)
                    .frame(
                        Frame::new()
                            .fill(p.bg)
                            .inner_margin(Margin::symmetric(10, 8)),
                    )
                    .show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("快贴").size(18.0).strong());
                            ui.label(RichText::new("KuaiTie").size(12.0).color(p.accent));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .add(
                                        egui::Button::new("＋")
                                            .frame(false)
                                            .min_size(Vec2::splat(25.0)),
                                    )
                                    .on_hover_text("新建标签")
                                    .clicked()
                                {
                                    self.tag_edit = None;
                                    self.tag_form.clear();
                                    self.dialog = Some(Dialog::Tag);
                                }
                                if ui
                                    .add_enabled(
                                        self.mode == Mode::Tag,
                                        egui::Button::new("✎")
                                            .frame(false)
                                            .min_size(Vec2::splat(25.0)),
                                    )
                                    .on_hover_text("修改当前标签")
                                    .clicked()
                                {
                                    if let Some(code) = self
                                        .tags
                                        .iter()
                                        .find(|(t, _)| t.code == self.tag_code)
                                        .map(|(t, _)| t.code.clone())
                                    {
                                        self.tag_form = self.tag_label(&code);
                                        self.tag_edit = Some(code);
                                        self.dialog = Some(Dialog::Tag);
                                    }
                                }
                            });
                        });
                        ui.add_space(3.0);
                        ui.separator();
                        ui.add_space(4.0);
                        self.sidebar(ui);
                        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                            ui.label(
                                RichText::new(format!(
                                    "{} 条 · {} 个标签",
                                    self.items.len(),
                                    self.tags.len()
                                ))
                                .size(11.0)
                                .color(p.muted),
                            )
                            .on_hover_text("本地 SQLite 存储 · 独立于 uTools");
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("本地资料库  ›").size(11.5).color(p.muted),
                                    )
                                    .frame(false),
                                )
                                .on_hover_text("数据完整性检查与回收信息")
                                .clicked()
                            {
                                self.view = if self.view == ViewMode::Trash {
                                    ViewMode::Normal
                                } else {
                                    ViewMode::Trash
                                };
                                self.scroll_reset = true;
                            }
                            ui.add_space(2.0);
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(format!(
                                            "{}  {}",
                                            if self.settings.auto_paste {
                                                "粘贴模式"
                                            } else {
                                                "仅复制模式"
                                            },
                                            if self.hotkey_saved { "●" } else { "!" }
                                        ))
                                        .size(11.5)
                                        .color(p.muted),
                                    )
                                    .frame(false),
                                )
                                .on_hover_text("点击打开粘贴与全局热键设置")
                                .clicked()
                            {
                                self.show_help = true;
                            }
                        });
                    });
                egui::SidePanel::right("kuaite-actions")
                    .exact_width(70.0)
                    .frame(
                        Frame::new()
                            .fill(p.bg)
                            .inner_margin(Margin::symmetric(8, 16)),
                    )
                    .show(ctx, |ui| self.right_rail(ctx, ui));
                egui::TopBottomPanel::bottom("kuaite-status")
                    .frame(
                        Frame::new()
                            .fill(p.bg)
                            .inner_margin(Margin::symmetric(14, 5)),
                    )
                    .show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            let context = match self.mode {
                                Mode::All => "全部".to_string(),
                                Mode::Untagged => "无标签".to_string(),
                                Mode::Tag => format!("标签 · {}", self.tag_label(&self.tag_code)),
                            };
                            ui.label(RichText::new(context).size(11.5).color(p.muted));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(if self.query.is_empty() {
                                        "Enter 粘贴 · Ctrl+C 仅复制 · Ctrl+E 编辑 · Ctrl+N 新增"
                                            .to_string()
                                    } else {
                                        format!("匹配 {} 条 · Esc 清除搜索", self.results.len())
                                    })
                                    .size(11.0)
                                    .color(p.muted),
                                );
                            });
                        });
                    });
                egui::CentralPanel::default()
                    .frame(
                        Frame::new()
                            .fill(p.bg)
                            .inner_margin(Margin::symmetric(8, 8)),
                    )
                    .show(ctx, |ui| {
                        if let Some(err) = &self.startup_error {
                            view::status_banner(
                                ui,
                                "无法打开本地资料库",
                                &format!(
                                    "{err}。原始文件没有被修改。请检查目录权限或使用其他数据目录。"
                                ),
                                p,
                            );
                        } else if self.batch {
                            self.batch_list(ui);
                        } else {
                            self.main_view(ctx, ui);
                        }
                    });
        self.tag_menus(ctx);
        self.dialogs(ctx);
        self.overlays(ctx);
    }
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_settings();
    }
}
