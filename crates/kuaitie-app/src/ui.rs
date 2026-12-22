//! Native interaction layer. All persistence goes through kuaitie-core; the
//! window never opens the original uTools LevelDB. No network is used.
use crate::view;
use crate::view::Palette;
use anyhow::{anyhow, bail, Context, Result};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Frame, Key, Layout, Margin, RichText, ScrollArea,
    Stroke, TextEdit, Ui, Vec2,
};
use kuaitie_core::{normalize_capture, Engine, Item, ItemBrief, Tag};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MAIN_SCROLL: &str = "kuaitie-note-list";
const BATCH_SCROLL: &str = "kuaitie-batch-list";
const TAG_SCROLL: &str = "kuaitie-tag-list";
const SEARCH_ID: &str = "kuaite-search";
const QUICK_SEARCH_ID: &str = "kuaite-quick-search";
const QUICK_SCROLL: &str = "kuaite-quick-list";
/// Minimum horizontal space for one compact quick-search row.
const QUICK_WINDOW_WIDTH: f32 = 640.0;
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
/// The original uTools plugin had two distinct presentation paths: a compact
/// list pushed by the host (max six rows, body prefix only) and the full
/// plugin window. KuaiTie keeps the same split as two windows/modes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Surface {
    /// Full library window: sidebar, actions, paging and dialogs.
    Main,
    /// Quick search palette opened by the search hotkey. Only a compact list
    /// of at most six rows is built; no sidebar or full card is rendered.
    Quick,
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
/// One visible row of the quick-search palette. `tags` is the original single
/// badge: "图像" for images, the language display name for code, else none.
struct QuickRow {
    id: String,
    badge: Option<String>,
    tags: Vec<String>,
    text: String,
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
    /// All live notes, metadata only (no body). The list is filtered from this
    /// projection; bodies live in `bodies` for the visible page only.
    items: Vec<ItemBrief>,
    /// On-demand body cache keyed by note id. It holds the current page's
    /// texts plus the few quick-search prefixes that were loaded; older pages
    /// are dropped by `load_bodies`.
    bodies: HashMap<String, String>,
    tags: Vec<(Tag, i64)>,
    pins: HashMap<String, Vec<String>>,
    results: Vec<usize>,
    untagged: usize,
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
    hotkey_search_input: String,
    hotkey_add_input: String,
    hotkey_saved: [bool; 2],
    /// Window currently presented: full library or the compact search palette.
    surface: Surface,
    /// Text typed into the quick-search palette. Kept separate from the main
    /// window's filter so closing the palette never changes the main view.
    quick_query: String,
    quick_rows: Vec<QuickRow>,
    quick_total: usize,
    quick_truncated: bool,
    quick_selected: usize,
    /// Tag code selected in the quick bar ("" = all tags). Clicking a tag
    /// chip or pressing Tab cycles the tag filter, like uTools tag search.
    quick_tag: String,
    quick_focus: bool,
    quick_dirty: bool,
    quick_scroll_to_selected: bool,
    /// Size/level state of the single OS window. One viewport is resized and
    /// retitled when switching between the compact and full surfaces.
    window_quick: Option<bool>,
    /// One-shot request to center the quick palette near the top of the
    /// monitor on first show.
    quick_center_pending: bool,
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
    hotkey_add: String,
    hide_on_copy: bool,
    auto_paste: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            dark: None,
            hotkey: crate::hotkeys::DEFAULT_HOTKEY.into(),
            hotkey_add: crate::hotkeys::DEFAULT_ADD_HOTKEY.into(),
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
            bodies: HashMap::new(),
            tags: Vec::new(),
            pins: HashMap::new(),
            results: Vec::new(),
            untagged: 0,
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
            hotkey_search_input: settings.hotkey.clone(),
            hotkey_add_input: settings.hotkey_add.clone(),
            hotkey_saved: [true, true],
            surface: Surface::Main,
            quick_query: String::new(),
            quick_rows: Vec::new(),
            quick_total: 0,
            quick_truncated: false,
            quick_selected: 0,
            quick_tag: String::new(),
            quick_focus: false,
            quick_dirty: false,
            quick_scroll_to_selected: false,
            window_quick: None,
            quick_center_pending: false,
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
        if let Err(e) = app.hotkey.register(0, &app.hotkey_search_input) {
            app.hotkey_saved[0] = false;
            app.toast(ToastKind::Warning, format!("{e}；仍可使用窗口内快捷键"));
        }
        if let Err(e) = app.hotkey.register(1, &app.hotkey_add_input) {
            app.hotkey_saved[1] = false;
            app.toast(ToastKind::Warning, format!("{e}；仍可使用 Ctrl+N 新增"));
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
        let loaded = (|| -> Result<(Vec<ItemBrief>, usize, Vec<(Tag, i64)>, HashMap<String, Vec<String>>)> {
            e.integrity_check()?;
            let tags = e.tags_with_counts()?;
            let mut pins = HashMap::new();
            for (t, _) in &tags {
                pins.insert(t.code.clone(), e.pin_ids(&t.code)?);
            }
            // Metadata only: `briefs` selects no body column at all, so the
            // 16 MB of note text in a real library is never loaded here.
            let items = e.briefs()?;
            let untagged = e.untagged_count()?;
            Ok((items, untagged, tags, pins))
        })();
        match loaded {
            Ok((items, untagged, tags, pins)) => {
                self.items = items;
                self.untagged = untagged;
                self.tags = tags;
                self.pins = pins;
                self.bodies.clear();
                self.apply_filter();
                self.quick_dirty = true;
                if self.surface == Surface::Quick {
                    self.refresh_quick();
                }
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
        // Filtering and searching happen in SQLite: only matching ids come
        // back, already in pinned/recency order. No body is read here.
        let tag = self.active_tag().to_string();
        let found = self
            .engine
            .as_ref()
            .map(|e| e.search_ids(&self.query, &tag, usize::MAX));
        let rows: Vec<usize> = match found {
            Some(Ok(ids)) => {
                let positions: HashMap<&str, usize> = self
                    .items
                    .iter()
                    .enumerate()
                    .map(|(n, i)| (i.id.as_str(), n))
                    .collect();
                ids.iter().filter_map(|id| positions.get(id.as_str()).copied()).collect()
            }
            Some(Err(err)) => {
                self.error("搜索失败", err);
                Vec::new()
            }
            None => Vec::new(),
        };
        self.results = rows;
        if self.selected >= self.results.len() {
            self.selected = 0;
        }
        let max = (self.results.len() + view::PAGE - 1) / view::PAGE;
        self.page = self.page.clamp(1, max.max(1));
        self.load_bodies();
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
    /// Load bodies for the first `view::QUICK_ROWS` matches, then build the
    /// rows. The rest of the library is never read: the palette only needs
    /// these few prefixes plus the total count (which SQL already computed).
    fn refresh_quick(&mut self) {
        let q = self.quick_query.trim().to_string();
        if q.is_empty() && self.quick_tag.is_empty() {
            // Original `handleMainPush` returns nothing for an empty query;
            // selecting a tag chip alone still lists that tag's notes.
            self.quick_rows.clear();
            self.quick_total = 0;
            self.quick_truncated = false;
            self.quick_dirty = false;
            return;
        }
        let fetched: Result<(Vec<String>, HashMap<String, String>)> = (|| {
            let e = self.engine.as_ref().ok_or_else(|| anyhow!("本地资料库不可用"))?;
            let matched = e.search_ids(&q, &self.quick_tag, usize::MAX)?;
            let head: Vec<String> = matched.iter().take(view::QUICK_ROWS).cloned().collect();
            let text_ids: Vec<String> = head
                .iter()
                .filter_map(|id| self.items.iter().find(|b| &b.id == id))
                .filter(|b| b.kind != "image")
                .map(|b| b.id.clone())
                .collect();
            let loaded = e.bodies(&text_ids)?;
            Ok((matched, loaded))
        })();
        let (matched, loaded) = match fetched {
            Ok(v) => v,
            Err(err) => {
                self.error("搜索失败", err);
                return;
            }
        };
        for (k, v) in &loaded {
            self.bodies.insert(k.clone(), v.clone());
        }
        let total = matched.len();
        let mut rows: Vec<QuickRow> = Vec::new();
        for id in matched.iter().take(view::QUICK_ROWS) {
            let Some(brief) = self.items.iter().find(|b| &b.id == id) else {
                continue;
            };
            let badge = if brief.kind == "image" {
                Some("图像".to_string())
            } else if !brief.code_lang.is_empty() {
                Some(
                    LANGS
                        .iter()
                        .find(|(k, _)| *k == brief.code_lang)
                        .map_or(brief.code_lang.clone(), |(_, name)| (*name).to_string()),
                )
            } else {
                None
            };
            let text = if brief.kind == "image" {
                brief.remark.clone()
            } else {
                loaded
                    .get(id)
                    .map(|body| body.chars().take(200).collect::<String>())
                    .unwrap_or_default()
            };
            let tags: Vec<String> = brief
                .tags
                .iter()
                .map(|code| self.tag_label(code))
                .collect();
            rows.push(QuickRow {
                id: id.clone(),
                badge,
                tags,
                text,
            });
        }
        let truncated = total > view::QUICK_ROWS;
        if truncated {
            rows.truncate(view::QUICK_ROWS - 1);
        }
        if self.quick_selected >= rows.len() {
            self.quick_selected = rows.len().saturating_sub(1);
        }
        self.quick_rows = rows;
        self.quick_total = total;
        self.quick_truncated = truncated;
        self.quick_dirty = false;
    }
    fn result_at(&self, index: usize) -> Option<Item> {
        let brief = self.results.get(index).and_then(|slot| self.items.get(*slot))?;
        self.item_from_brief(brief).or_else(|| {
            // Not on the cached page (e.g. keyboard navigation after "load
            // more"): fetch just this one note directly from SQLite.
            self.engine.as_ref()?.get_item(&brief.id).ok().flatten()
        })
    }
    /// Resolve a brief to a full record by combining it with the on-demand
    /// body cache. Returns `None` when the body is not cached (should not
    /// happen for rows that are about to be painted; they are loaded first).
    fn item_from_brief(&self, brief: &ItemBrief) -> Option<Item> {
        if brief.kind == "image" {
            Some(brief.to_item(String::new()))
        } else {
            self.bodies.get(&brief.id).map(|body| brief.to_item(body.clone()))
        }
    }
    /// Resolve a note by id using the metadata projection and the body cache.
    fn item_by_id(&self, id: &str) -> Option<Item> {
        let brief = self.items.iter().find(|b| b.id == id)?;
        self.item_from_brief(brief).or_else(|| {
            self.engine.as_ref()?.get_item(id).ok().flatten()
        })
    }
    fn result_brief(&self, index: usize) -> Option<&ItemBrief> {
        self.results.get(index).and_then(|slot| self.items.get(*slot))
    }
    fn position_of(&self, id: &str) -> Option<usize> {
        self.results
            .iter()
            .position(|slot| self.items.get(*slot).is_some_and(|item| item.id == id))
    }
    fn selected_item(&self) -> Option<Item> {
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
    /// Ensure the body cache holds the text for the rows that can be painted
    /// now: the current page (from `page - 1` to `page`), and always the
    /// selected row. Older pages are dropped so memory stays bounded no matter
    /// how large the library or the accumulated "load more" count is.
    fn load_bodies(&mut self) {
        let page_start = (self.page.saturating_sub(1)) * view::PAGE;
        let mut needed: Vec<String> = Vec::new();
        for idx in page_start..self.results.len().min(self.page * view::PAGE) {
            if let Some(brief) = self.result_brief(idx) {
                if brief.kind != "image" {
                    needed.push(brief.id.clone());
                }
            }
        }
        if let Some(brief) = self.result_brief(self.selected) {
            if brief.kind != "image" {
                needed.push(brief.id.clone());
            }
        }
        needed.sort();
        needed.dedup();
        let mut have = std::mem::take(&mut self.bodies);
        let missing: Vec<String> = needed
            .iter()
            .filter(|id| !have.contains_key(*id))
            .cloned()
            .collect();
        if missing.is_empty() {
            self.bodies = have;
            return;
        }
        let loaded = match self.engine.as_ref() {
            Some(e) => e.bodies(&missing),
            None => {
                self.bodies = have;
                return;
            }
        };
        match loaded {
            Ok(loaded) => {
                have.extend(loaded);
                let keep: HashSet<&str> = needed.iter().map(String::as_str).collect();
                have.retain(|id, _| keep.contains(id.as_str()));
                self.bodies = have;
            }
            Err(err) => {
                self.bodies = have;
                self.error("读取正文失败", err);
            }
        }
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
        // Only image rows that can actually be painted this frame need a
        // texture. In the quick palette images never decode at all: the
        // original main-push list only shows their remark text.
        let mut needed: HashSet<String> = HashSet::new();
        if self.surface == Surface::Main {
            let page_start = (self.page.saturating_sub(1)) * view::PAGE;
            for idx in page_start..self.results.len().min(self.page * view::PAGE) {
                if let Some(i) = self.result_brief(idx) {
                    if i.kind == "image" && i.created_ms > 0 {
                        needed.insert(i.image_digest.clone());
                    }
                }
            }
        }
        self.textures.retain(|k, _| needed.contains(k));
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
        for digest in &needed {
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
                    self.textures.insert(digest.clone(), tex);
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
                self.quick_dirty = true;
                if self.surface == Surface::Quick {
                    self.refresh_quick();
                    if let Some(pos) = self.quick_rows.iter().position(|r| r.id == selected_id) {
                        self.quick_selected = pos;
                    }
                }
                if copied && self.settings.hide_on_copy {
                    // A hotkey-shown window is raised to always-on-top; drop that
                    // level again so the hidden window cannot stay above everything.
                    self.hide_window(ctx);
                }
                if copied && self.surface == Surface::Quick && !self.settings.hide_on_copy {
                    // Quick palette never stays as a full library after a copy
                    // when hiding is disabled: it closes back to the caller's
                    // main view, preserving the filter.
                    self.show_full_surface(ctx);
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
        // Editing loads the single note directly from SQLite, so notes that
        // are not on the current page (and therefore have no cached body)
        // can still be edited without a full-library reload.
        let item = match self.engine.as_ref().and_then(|e| e.get_item(id).ok().flatten()) {
            Some(item) => item,
            None => return,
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
        // Each registered HotKey reports `HotKey::id()`; compare against the
        // ids we stored for the search slot (0) and the add slot (1).
        let search_id = self.hotkey.id(0);
        let add_id = self.hotkey.id(1);
        let mut events = Vec::new();
        while let Ok(event) = global_hotkey::GlobalHotKeyEvent::receiver().try_recv() {
            if event.state() == global_hotkey::HotKeyState::Pressed {
                events.push(event.id());
            }
        }
        for id in events {
            if Some(id) == add_id {
                self.on_add_hotkey(ctx);
            } else if Some(id) == search_id {
                self.on_search_hotkey(ctx);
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
    /// Global "add note" shortcut: open the editor in a fresh form. If the
    /// window is already focused, show/focus it; if hidden, restore it first.
    fn on_add_hotkey(&mut self, ctx: &egui::Context) {
        if self.dialog.is_some() {
            return;
        }
        if self.surface == Surface::Quick {
            self.leave_quick(ctx);
        }
        self.show_main_window(ctx);
        self.open_new();
        ctx.request_repaint();
    }
    /// Global "search" shortcut: original `handleMainPush` behavior. Opens the
    /// compact quick-search palette with an empty query; typing filters the
    /// body/remark in SQLite and shows at most six compact rows.
    fn on_search_hotkey(&mut self, ctx: &egui::Context) {
        if self.dialog.is_some() {
            return;
        }
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(false));
        if focused && self.surface == Surface::Quick {
            // Second press hides the palette ("再按一次隐藏").
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(egui::WindowLevel::Normal));
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            return;
        }
        self.enter_quick(ctx);
    }
    fn show_main_window(&mut self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
            egui::WindowLevel::AlwaysOnTop,
        ));
    }
    fn hide_window(&mut self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(egui::WindowLevel::Normal));
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
    }
    /// Switch the single window to the full library surface.
    fn show_full_surface(&mut self, ctx: &egui::Context) {
        self.surface = Surface::Main;
        self.quick_center_pending = false;
        if self.window_quick != Some(false) {
            self.window_quick = Some(false);
            ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Title("KuaiTie · 快贴".into()));
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(1000.0, 680.0)));
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(Vec2::new(720.0, 480.0)));
        }
        self.show_main_window(ctx);
        self.load_bodies();
        self.focus_search = true;
    }
    fn enter_quick(&mut self, ctx: &egui::Context) {
        self.surface = Surface::Quick;
        self.dialog = None;
        self.batch = false;
        self.menu_note = None;
        self.quick_query.clear();
        self.quick_tag.clear();
        self.quick_selected = 0;
        self.quick_focus = true;
        self.quick_scroll_to_selected = false;
        if self.window_quick != Some(true) {
            self.window_quick = Some(true);
            ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Title("KuaiTie · 快速搜索".into()));
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(640.0, 420.0)));
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(Vec2::new(460.0, 300.0)));
            // Floating bar near the top-center of the monitor, like uTools'
            // main-push window. The next frame's viewport info has the final
            // monitor size; centering is applied once below if available.
            self.quick_center_pending = true;
        }
        self.refresh_quick();
        self.show_main_window(ctx);
        ctx.request_repaint();
    }
    /// Return from the quick palette to the full library window without
    /// losing the user's main-list filter.
    fn leave_quick(&mut self, ctx: &egui::Context) {
        if self.surface == Surface::Quick {
            self.show_full_surface(ctx);
        }
    }
    /// Keyboard behavior of the original main-push list: ↑/↓ (also ←/→ and
    /// Ctrl+J/K) move the highlight, Enter pastes the highlighted row, Esc
    /// hides. Ctrl+N opens the full new-note editor.
    fn quick_keyboard(&mut self, ctx: &egui::Context) {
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
        let new_shortcut = ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::N));
        let tab = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Tab));
        let (j, k) = ctx.input(|i| {
            (
                i.key_pressed(Key::J) && !i.modifiers.ctrl && !i.modifiers.alt,
                i.key_pressed(Key::K) && !i.modifiers.ctrl && !i.modifiers.alt,
            )
        });
        if tab {
            // Cycle tag filter: all -> each tag -> all. This is the keyboard
            // equivalent of uTools' feature/tag sub-menu inside quick search.
            let codes: Vec<String> = self.tags.iter().map(|(t, _)| t.code.clone()).collect();
            let current = codes.iter().position(|c| c == &self.quick_tag);
            self.quick_tag = match current {
                None => codes.first().cloned().unwrap_or_default(),
                Some(i) if i + 1 < codes.len() => codes[i + 1].clone(),
                _ => String::new(),
            };
            self.quick_selected = 0;
            self.quick_dirty = true;
        }
        if new_shortcut {
            self.leave_quick(ctx);
            self.open_new();
            return;
        }
        if esc {
            if !self.quick_query.is_empty() {
                self.quick_query.clear();
                self.quick_selected = 0;
                self.quick_dirty = true;
            } else {
                self.hide_window(ctx);
            }
            return;
        }
        if self.quick_rows.is_empty() {
            return;
        }
        if enter {
            if let Some(row) = self.quick_rows.get(self.quick_selected) {
                let id = row.id.clone();
                if let Some(item) = self.item_by_id(&id) {
                    self.copy(ctx, &item, None, true);
                }
            }
            return;
        }
        if down || right || j {
            if self.quick_selected + 1 < self.quick_rows.len() {
                self.quick_selected += 1;
                self.quick_scroll_to_selected = true;
            }
        } else if up || left || k {
            self.quick_selected = self.quick_selected.saturating_sub(1);
            self.quick_scroll_to_selected = true;
        }
    }
    fn keyboard(&mut self, ctx: &egui::Context) {
        if self.dialog.is_some() {
            return;
        }
        if self.surface == Surface::Quick {
            self.quick_keyboard(ctx);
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
            if let Some(item) = self.selected_item() {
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
                self.hide_window(ctx);
            }
            return;
        }
        if self.menu_note.is_some() && esc {
            self.menu_note = None;
            return;
        }
        if esc && !typing {
            self.hide_window(ctx);
            return;
        }
        if typing && !search_focus {
            return;
        }
        if !self.batch && !self.results.is_empty() {
            // Enter stays available while the search box has focus: the hint
            // text promises "回车粘贴" for the typed query.
            if enter && !mods.shift {
                if let Some(item) = self.selected_item() {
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
        // `untagged_count()` answers this in SQL without scanning bodies.
        let untagged = self.untagged;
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
        // Paint only the current page. "加载更多" advances `page`; earlier
        // pages scroll out of the virtual range and are replaced rather than
        // accumulated, so neither bodies nor laid-out galleys grow without
        // bound. The original appended pages, but every card above the new
        // page would have to stay laid out; the user-visible unit is still
        // the same 12-row page.
        let page_start = self.page.saturating_sub(1) * view::PAGE;
        let page_end = (page_start + view::PAGE).min(self.results.len());
        let slots: Vec<usize> = (page_start..page_end)
            .filter_map(|idx| self.results.get(idx).copied())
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
        // The bodies needed here were fetched by `load_bodies` before paint;
        // a missing body (e.g. deleted concurrently) skips the card rather
        // than inventing an empty one.
        // Pre-resolve the small page into owned records before the paint
        // closure so the closure borrows the local vectors instead of `self`.
        let cards: Vec<(usize, Item)> = slots
            .iter()
            .enumerate()
            .filter_map(|(local, slot)| {
                let brief = self.items.get(*slot)?;
                Some((page_start + local, self.item_from_brief(brief)?))
            })
            .collect();
        let textures = &self.textures;
        let code_cache = &mut self.code_cache;
        let batch_ids = &self.batch_ids;
        let scroll_to_selected = self.scroll_to_selected;
        output.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 10.0;
            for (idx, item) in &cards {
                let idx = *idx;
                let is_selected = idx == selected;
                let resp = view::note_card(
                    ui,
                    item,
                    view::CardState {
                        selected: is_selected,
                        pinned: pinned.contains(&item.id),
                        batch,
                        checked: batch_ids.contains(&item.id),
                        palette: p,
                        _marker: std::marker::PhantomData,
                    },
                    textures,
                    code_cache,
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
            if scroll_to_selected {
                if let Some(rect) = selected_rect {
                    ui.scroll_to_rect(rect, None);
                }
            }
        });
        self.scroll_reset = false;
        self.scroll_to_selected = false;
        // A scroll-to-selected may have moved the selection into the visible
        // window; make sure its body is available for the next paint.
        self.load_bodies();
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
                if let Some(item) = self.result_at(idx) {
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
                RichText::new(format!(
                    "第 {} / {} 页 · 共 {} 条",
                    self.page,
                    self.results.len().div_ceil(view::PAGE).max(1),
                    self.results.len()
                ))
                    .size(12.0)
                    .color(p.muted),
            );
            let pages = self.results.len().div_ceil(view::PAGE).max(1);
            if self.page > 1 && ui.button("上一页").clicked() {
                self.page -= 1;
                self.selected = (self.page - 1) * view::PAGE;
                self.scroll_reset = true;
            }
            if self.page < pages && ui.button("加载更多").clicked() {
                self.page += 1;
                self.selected = (self.page - 1) * view::PAGE;
                self.scroll_reset = true;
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
        // Titles for the batch checklist come from the same bounded body cache
        // as the main list (only the current page is resident). Rows outside
        // that page show their remark/id until the page changes; this avoids
        // reading every body of a 16k library while the checklist is open.
        let page_start = (self.page.saturating_sub(1)) * view::PAGE;
        let page_end = (page_start + view::PAGE).min(total);
        let rows: Vec<(usize, ItemBrief, String)> = (0..total)
            .filter_map(|idx| {
                let brief = self.results.get(idx).and_then(|slot| self.items.get(*slot))?;
                let title = if brief.kind == "image" {
                    if brief.remark.is_empty() {
                        "（无备注图片）".to_string()
                    } else {
                        brief.remark.clone()
                    }
                } else if (page_start..page_end).contains(&idx) {
                    let body = self.bodies.get(&brief.id).map(String::as_str).unwrap_or("");
                    normalize_capture(&body.chars().take(180).collect::<String>())
                } else {
                    if brief.remark.is_empty() {
                        "（正文按需载入）".to_string()
                    } else {
                        brief.remark.clone()
                    }
                };
                Some((idx, brief.clone(), title))
            })
            .collect();
        let mut toggled: Option<(String, bool)> = None;
        let batch_ids = &self.batch_ids;
        ScrollArea::vertical()
            .id_salt(BATCH_SCROLL)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (idx, brief, title) in &rows {
                    let mut on = batch_ids.contains(&brief.id);
                    let title_text = title.replace('\n', "  ");
                    let remark = brief.remark.clone();
                    let kind = brief.kind.clone();
                    Frame::new()
                        .fill(p.card)
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::same(9))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                if ui.checkbox(&mut on, "").changed() {
                                    toggled = Some((brief.id.clone(), on));
                                }
                                ui.vertical(|ui| {
                                    ui.label(
                                        RichText::new(format!(
                                            "{:>3}. {}",
                                            idx + 1,
                                            view::truncate_chars(&title_text, 95)
                                        ))
                                        .size(13.5),
                                    );
                                    if !remark.is_empty() && kind == "text" {
                                        ui.label(RichText::new(&remark).size(12.0).color(p.muted));
                                    }
                                });
                            });
                        });
                    ui.add_space(6.0);
                }
            });
        if let Some((id, on)) = toggled {
            if on {
                self.batch_ids.insert(id);
            } else {
                self.batch_ids.remove(&id);
            }
        }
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
                if let Some(item) = self.selected_item() {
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
                if let Some(item) = self.selected_item() {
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
                            let body = self
                                .engine
                                .as_ref()
                                .and_then(|e| e.bodies(std::slice::from_ref(&i.id)).ok())
                                .and_then(|m| m.get(&i.id).cloned())
                                .unwrap_or_default();
                            view::truncate_chars(body.trim().lines().next().unwrap_or(""), 72)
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
                if let Some(item) = self.item_by_id(&id) {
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
    /// Compact quick-search palette: title bar with search box, at most six
    /// rows, and the original "共搜索到 N 条记录，查看更多..." hint. No sidebar,
    /// no full cards, no image decoding; only the text needed for the prefix
    /// of each visible row was loaded by `refresh_quick`.
    fn quick_view(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = view::palette(self.dark);
        let mut leave = false;
        let empty_query = self.quick_query.trim().is_empty() && self.quick_tag.is_empty();
        Frame::new()
            .fill(p.bg)
            .inner_margin(Margin::symmetric(14, 12))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("备忘搜索").size(15.0).strong());
                    ui.label(RichText::new("KuaiTie").size(11.5).color(p.accent));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(egui::Button::new(RichText::new("打开主界面").size(11.5).color(p.muted)).frame(false))
                            .clicked()
                        {
                            leave = true;
                        }
                    });
                });
                ui.add_space(6.0);
                let edit = ui.add_sized(
                    [ui.available_width(), 34.0],
                    TextEdit::singleline(&mut self.quick_query)
                        .id(egui::Id::new(QUICK_SEARCH_ID))
                        .hint_text("搜索正文或备注，Tab 切换标签筛选…")
                        .margin(Margin::symmetric(10, 6)),
                );
                if self.quick_focus {
                    edit.request_focus();
                    self.quick_focus = false;
                }
                if edit.changed() {
                    self.quick_selected = 0;
                    self.quick_scroll_to_selected = false;
                    self.quick_dirty = true;
                }
                // Tag chips: clicking filters the quick list by that tag;
                // "全部" clears the filter. This is the floating-bar version
                // of uTools' tag feature list.
                let mut new_tag: Option<String> = None;
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if view::chip(ui, "全部", if self.quick_tag.is_empty() { p.accent } else { p.muted }).clicked() {
                        new_tag = Some(String::new());
                    }
                    let tags: Vec<(String, String)> = self
                        .tags
                        .iter()
                        .map(|(t, _)| (t.code.clone(), t.name.clone()))
                        .collect();
                    for (code, name) in tags.into_iter().take(18) {
                        let selected = self.quick_tag == code;
                        if view::chip(ui, &name, if selected { p.accent } else { p.muted }).clicked() {
                            new_tag = Some(if selected { String::new() } else { code });
                        }
                    }
                });
                if let Some(code) = new_tag {
                    self.quick_tag = code;
                    self.quick_selected = 0;
                    self.quick_dirty = true;
                }
                ui.add_space(4.0);
                ui.separator();
            });
        if leave {
            self.leave_quick(ctx);
            return;
        }
        let rows = std::mem::take(&mut self.quick_rows);
        let truncated = self.quick_truncated;
        let total = self.quick_total;
        let selected = self.quick_selected;
        let scroll_to_selected = self.quick_scroll_to_selected;
        let mut chosen: Option<usize> = None;
        let mut rects: Vec<Option<egui::Rect>> = vec![None; rows.len()];
        let mut scroll = ScrollArea::vertical()
            .id_salt(QUICK_SCROLL)
            .auto_shrink([false, false]);
        if scroll_to_selected {
            scroll = scroll.max_height((ui.available_height() - 30.0).max(80.0));
        }
        scroll.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            if empty_query {
                ui.add_space(18.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("输入关键词搜索快贴").size(14.0).color(p.muted));
                    ui.label(RichText::new("Enter 粘贴 · Esc 关闭").size(11.5).color(p.muted));
                });
            } else if rows.is_empty() {
                ui.add_space(18.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("没有找到匹配的记录").size(14.0).color(p.muted));
                });
            } else {
                for (idx, row) in rows.iter().enumerate() {
                    let is_sel = idx == selected;
                    let bg = if is_sel { p.accent.gamma_multiply(0.16) } else { p.card };
                    let border = if is_sel { p.accent } else { p.line };
                    let r = Frame::new()
                        .fill(bg)
                        .stroke(Stroke::new(if is_sel { 1.5_f32 } else { 1.0_f32 }, border))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                if let Some(badge) = &row.badge {
                                    let color = if badge == "图像" { view::AMBER } else { p.accent };
                                    let _ = view::chip(ui, badge, color);
                                    ui.add_space(2.0);
                                }
                                let flat = row.text.replace(['\r', '\n'], " ");
                                let text = if flat.is_empty() { "（空）" } else { flat.as_str() };
                                ui.add(
                                    egui::Label::new(RichText::new(text).size(13.5).color(p.text))
                                        .truncate(),
                                );
                            });
                            if !row.tags.is_empty() {
                                ui.add_space(2.0);
                                ui.horizontal_wrapped(|ui| {
                                    for tag in &row.tags {
                                        let _ = view::chip(ui, &format!("#{tag}"), p.muted);
                                    }
                                });
                            }
                        })
                        .response
                        .interact(egui::Sense::click());
                    rects[idx] = Some(r.rect);
                    if r.clicked() || r.double_clicked() {
                        chosen = Some(idx);
                    }
                }
                if truncated {
                    ui.add_space(2.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new(format!("共搜索到 {} 条记录，查看更多...", total))
                                .size(12.0)
                                .color(p.muted),
                        );
                    });
                }
            }
            if scroll_to_selected {
                if let Some(rect) = rects.get(selected).and_then(|r| *r) {
                    ui.scroll_to_rect(rect, None);
                }
            }
        });
        self.quick_scroll_to_selected = false;
        self.quick_rows = rows;
        if let Some(idx) = chosen {
            self.quick_selected = idx;
            if let Some(row) = self.quick_rows.get(idx) {
                let id = row.id.clone();
                if let Some(item) = self.item_by_id(&id) {
                    self.copy(ctx, &item, None, true);
                }
            }
        }
        ui.add_space(2.0);
        if !empty_query && !self.quick_rows.is_empty() {
            ui.label(
                RichText::new(format!("{} 条匹配 · Enter 粘贴 · ↑↓ 选择 · Tab 切换标签 · Esc 关闭", self.quick_total))
                    .size(11.0)
                    .color(p.muted),
            );
        }
        if self.quick_dirty {
            self.refresh_quick();
        }
    }
    fn toast_overlay(&self, ctx: &egui::Context, toast: &Toast, p: Palette) {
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
    fn overlays(&mut self, ctx: &egui::Context) {
        let p = view::palette(self.dark);
        if self.show_help {
            let mut open = self.show_help;
            let mut apply_hotkey = false;
            egui::Window::new("KuaiTie 快捷键与设置").collapsible(false).resizable(false).default_width(510.0).show(ctx,|ui|{
                ui.label(RichText::new("搜索与粘贴").strong().size(15.0));ui.label("快速搜索热键（默认 Ctrl+Alt+Space）打开紧凑悬浮搜索条：只查正文和备注，最多显示 6 条，可点标签或 Tab 切换标签筛选，Enter 粘贴；再按一次隐藏。");
                ui.label("添加快捷热键（默认 Ctrl+Alt+N）直接打开新增记录表单。");
                ui.label("Enter：复制选中记录并发送 Ctrl+V；Esc：清除搜索或隐藏窗口。");
                ui.label("↑ ↓ ← →：切换记录；Ctrl+C：仅复制，不自动粘贴；双击：执行粘贴。");
                ui.separator();ui.label(RichText::new("整理").strong().size(15.0));ui.label("Ctrl+N：新增；Ctrl+E：编辑；Delete：删除；Ctrl+,：打开本说明。");
                ui.label("批量：勾选记录后追加标签；只有“无标签”视图使用未分类筛选。");
                ui.label("标签置顶：进入具体标签，右键或点击右侧图钉。标签下仅一条置顶且全部置顶时，从外部唤出不搜索直接粘贴。");
                ui.separator();ui.label(RichText::new("全局热键").strong().size(15.0));
                ui.horizontal(|ui|{ui.label("快速搜索");ui.add(TextEdit::singleline(&mut self.hotkey_search_input).hint_text("Ctrl+Alt+Space").desired_width(170.0));});
                ui.horizontal(|ui|{ui.label("添加记录");ui.add(TextEdit::singleline(&mut self.hotkey_add_input).hint_text("Ctrl+Alt+N").desired_width(170.0));if ui.button("应用").clicked(){apply_hotkey=true;}});
                ui.label(RichText::new("格式：Ctrl / Alt / Shift + 字母、F1–F12 或 Space；仅当 KuaiTie 运行时生效。").size(12.0).color(p.muted));
                ui.checkbox(&mut self.settings.hide_on_copy,"复制后隐藏主窗口，返回之前使用的应用");ui.checkbox(&mut self.settings.auto_paste,"执行粘贴时发送 Ctrl+V（物理按住修饰键时跳过注入）");
                ui.separator();ui.label(RichText::new("隐私与迁移").strong().size(15.0));ui.label("不需要登录、联网或 uTools。数据文件位于本地数据目录；导入只读取指定 JSON 与图片附件。");ui.label("文本条目以纯文本显示，图片只解码 PNG / JPEG。备份中的删除墓碑作为历史保留，不显示为记录。");
                if ui.button("关闭").clicked(){open=false;}
            });
            self.show_help = open;
            if apply_hotkey {
                let mut all_ok = true;
                let mut messages: Vec<String> = Vec::new();
                let inputs = [
                    (0usize, self.hotkey_search_input.clone()),
                    (1usize, self.hotkey_add_input.clone()),
                ];
                for (slot, input) in inputs {
                    match self.hotkey.register(slot, &input) {
                        Ok(()) => {
                            self.hotkey_saved[slot] = true;
                            if slot == 0 {
                                self.settings.hotkey = input;
                            } else {
                                self.settings.hotkey_add = input;
                            }
                        }
                        Err(e) => {
                            all_ok = false;
                            self.hotkey_saved[slot] = false;
                            messages.push(format!("{e}"));
                        }
                    }
                }
                if all_ok {
                    self.save_settings();
                    self.toast(ToastKind::Success, "全局热键已更新");
                } else {
                    self.toast(ToastKind::Warning, messages.join("；"));
                }
            } else {
                if self.settings.hotkey != self.hotkey_search_input && self.hotkey.has(0) {
                    self.hotkey_saved[0] = false;
                }
                if self.settings.hotkey_add != self.hotkey_add_input && self.hotkey.has(1) {
                    self.hotkey_saved[1] = false;
                }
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
        if self.surface == Surface::Quick {
            if self.quick_center_pending {
                let monitor = ctx.input(|i| i.viewport().monitor_size);
                if let Some(m) = monitor {
                    let x = ((m.x - 640.0) * 0.5).max(0.0);
                    let y = ((m.y - 420.0) * 0.18).max(0.0);
                    ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(x, y)));
                    self.quick_center_pending = false;
                }
            }
            self.quick_keyboard(ctx);
            if self.quick_dirty {
                self.refresh_quick();
            }
            let p = view::palette(self.dark);
            egui::CentralPanel::default()
                .frame(Frame::new().fill(p.bg).inner_margin(Margin::same(0)))
                .show(ctx, |ui| self.quick_view(ctx, ui));
            if let Some(toast) = &self.toast {
                self.toast_overlay(ctx, toast, p);
            }
            return;
        }
        self.load_bodies();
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
                                            if self.hotkey_saved.iter().all(|ok| *ok) { "●" } else { "!" }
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
