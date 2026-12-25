//! Native interaction layer. All persistence goes through kuaitie-core; normal
//! use never touches uTools data. The explicit sync copies uTools to a temporary
//! snapshot and reads only that copy. No network is used.
use crate::utools_sync::{SyncEvent, SyncOutcome};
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
/// Tags shown by the collapsed quick palette (8 columns × 2 rows).
const QUICK_VISIBLE_TILES: usize = 16;
/// Fixed height of one batch-checklist row. `ScrollArea::show_rows` assumes
/// every row is exactly this tall, so the row content is clamped to it.
const BATCH_ROW_HEIGHT: f32 = 40.0;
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
    Sync,
    Settings,
    Help,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SyncPhase {
    Idle,
    Blocked,
    Running,
    Done,
    Failed,
}
struct SyncUi {
    phase: SyncPhase,
    label: String,
    fraction: f32,
    receiver: Option<std::sync::mpsc::Receiver<SyncEvent>>,
    outcome: Option<SyncOutcome>,
}
impl Default for SyncUi {
    fn default() -> Self {
        Self {
            phase: SyncPhase::Idle,
            label: String::new(),
            fraction: 0.0,
            receiver: None,
            outcome: None,
        }
    }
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
        check_image_bytes(bytes)?;
        check_encoded_dimensions(bytes)?;
        let decoded = image::load_from_memory(bytes).context("图片解码失败")?;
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

/// Decode guard shared by every attachment decode path. The byte limit is
/// checked before the decoder runs so a corrupt or oversized blob costs one
/// header read instead of a full (and possibly multi-gigabyte) decode.
fn check_image_bytes(bytes: &[u8]) -> Result<()> {
    if bytes.is_empty() {
        bail!("图片数据为空");
    }
    if bytes.len() as u64 > kuaitie_core::MAX_IMAGE_BYTES {
        bail!(
            "图片大小超过 {} M",
            kuaitie_core::MAX_IMAGE_BYTES / (1024 * 1024)
        );
    }
    Ok(())
}

/// Reads only the image header to enforce the pixel bound before decoding.
/// `into_dimensions` parses just the dimensions, so an oversized or truncated
/// attachment is rejected without allocating its RGBA buffer.
fn check_encoded_dimensions(bytes: &[u8]) -> Result<()> {
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .context("图片格式无效")?;
    let (width, height) = reader.into_dimensions().context("图片解码失败")?;
    check_image_size(width, height)
}

/// Stage the tag text currently typed in the editor as a selected tag.
/// An existing tag is referenced by code and the input is cleared; an unknown
/// name is returned through `create_tag` (the caller creates the row first,
/// because `save_form` validates tag foreign keys) and the typed text is kept
/// so a failed creation does not discard the user's draft.
fn commit_tag_draft(
    form: &mut NoteForm,
    options: &[Tag],
    names: &HashMap<String, String>,
    create_tag: &mut Option<String>,
) {
    let new = form.tag_query.trim().to_string();
    if new.is_empty() {
        return;
    }
    let already_selected = form
        .selected_tags
        .iter()
        .any(|c| names.get(c).map(String::as_str).unwrap_or(c.as_str()) == new);
    if already_selected {
        form.tag_query.clear();
        return;
    }
    match options.iter().find(|t| t.name == new) {
        Some(tag) => {
            form.selected_tags.push(tag.code.clone());
            form.tag_query.clear();
        }
        None => *create_tag = Some(new),
    }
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
    /// `id -> position in items`, rebuilt whenever `items` changes. Filtering
    /// runs on every keystroke, so recomputing it each time was wasted work on
    /// a 16k library.
    id_index: HashMap<String, usize>,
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
    /// Digests whose attachment could not be decoded. Without this, a corrupt
    /// blob would be re-read and re-decoded on every single paint.
    textures_failed: HashSet<String>,
    code_cache: HashMap<String, std::sync::Arc<egui::Galley>>,
    hotkey: crate::platform::Hotkey,
    hotkey_events: std::sync::mpsc::Receiver<crate::platform::HotkeyAction>,
    hotkey_saved: [bool; 2],
    /// Which shortcut row is waiting for the next key press (0 search, 1 add).
    hotkey_capture: Option<usize>,
    hotkey_message: Option<String>,
    tray: Option<crate::tray::Tray>,
    tray_events: std::sync::mpsc::Receiver<crate::tray::TrayEvent>,
    tray_available: bool,
    tray_error: Option<String>,
    main_menu_open: bool,
    window_pinned: bool,
    close_hint_shown: bool,
    allow_quit: bool,
    /// Authoritative application-side visibility. `ViewportInfo::focused` can
    /// remain stale after `Visible(false)`, so hotkey toggling must not rely on
    /// it alone to decide whether the overlay is currently on screen.
    window_visible: bool,
    /// Window currently presented: full library or the compact search palette.
    surface: Surface,
    /// Text typed into the quick-search palette. Kept separate from the main
    /// window's filter so closing the palette never changes the main view.
    quick_query: String,
    /// Indices into `tags` matching the quick query, in sidebar order.
    tag_matches: Vec<usize>,
    quick_selected: usize,
    quick_expanded: bool,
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
    import_path: String,
    import_report: Option<String>,
    sync: SyncUi,
    settings: Settings,
    storage_warning: Option<String>,
    capture_at: Option<Instant>,
    /// Outcomes of a scheduled Ctrl+V injection. The keystroke is sent from a
    /// detached thread after the window hides, so its result is collected on a
    /// later frame and reported as a toast.
    paste_reports: Vec<std::sync::mpsc::Receiver<bool>>,
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Settings {
    dark: Option<bool>,
    hotkey: String,
    hotkey_add: String,
    hide_on_copy: bool,
    auto_paste: bool,
    /// Closing the window hides it to the notification area instead of exiting.
    close_to_tray: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            dark: None,
            hotkey: crate::hotkeys::DEFAULT_HOTKEY.into(),
            hotkey_add: crate::hotkeys::DEFAULT_ADD_HOTKEY.into(),
            hide_on_copy: true,
            auto_paste: true,
            close_to_tray: true,
        }
    }
}

/// Read the settings file and report a parse failure instead of silently
/// replacing a damaged file with defaults (and then overwriting it on exit).
fn load_settings(path: &Path) -> (Settings, Option<String>) {
    match std::fs::read(path) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(settings) => (settings, None),
            Err(err) => {
                let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
                let quarantined = path.with_extension(format!("bad-{stamp}.json"));
                let note = match std::fs::rename(path, &quarantined) {
                    Ok(()) => format!(
                        "设置文件无法解析（{err}）；已备份为 {} 并恢复默认设置",
                        quarantined.display()
                    ),
                    Err(keep) => {
                        format!("设置文件无法解析（{err}）；备份副本失败（{keep}），将使用默认设置")
                    }
                };
                (Settings::default(), Some(note))
            }
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => (Settings::default(), None),
        Err(err) => (
            Settings::default(),
            Some(format!("无法读取设置文件：{err}；本次使用默认设置")),
        ),
    }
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
        let (settings, settings_warning) = load_settings(&root.join("settings.json"));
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
        let (hotkey_tx, hotkey_events) = std::sync::mpsc::channel();
        let hotkey = crate::platform::Hotkey::new(ctx.clone(), hotkey_tx);
        let (tray_tx, tray_events) = std::sync::mpsc::channel();
        let (tray, tray_error) = match crate::tray::Tray::new(ctx.clone(), tray_tx) {
            Ok(tray) => (Some(tray), None),
            Err(e) => (None, Some(e.to_string())),
        };
        let tray_available = tray.is_some();
        let mut app = Self {
            engine,
            data_root: root,
            startup_error,
            items: Vec::new(),
            bodies: HashMap::new(),
            tags: Vec::new(),
            pins: HashMap::new(),
            results: Vec::new(),
            id_index: HashMap::new(),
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
            preferred_theme: settings.dark,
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
            textures_failed: HashSet::new(),
            code_cache: HashMap::new(),
            hotkey,
            hotkey_events,
            hotkey_saved: [true, true],
            hotkey_capture: None,
            hotkey_message: None,
            tray,
            tray_events,
            tray_available,
            tray_error,
            main_menu_open: false,
            window_pinned: false,
            close_hint_shown: false,
            allow_quit: false,
            window_visible: true,
            surface: Surface::Main,
            quick_query: String::new(),
            tag_matches: Vec::new(),
            quick_selected: 0,
            quick_expanded: false,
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
            import_path: String::new(),
            import_report: None,
            sync: SyncUi::default(),
            settings,
            storage_warning: settings_warning,
            capture_at: None,
            paste_reports: Vec::new(),
        };
        let search_chord = app.settings.hotkey.clone();
        if let Err(e) = app.hotkey.register(0, &search_chord) {
            app.hotkey_saved[0] = false;
            app.toast(ToastKind::Warning, format!("{e}；请在设置中重新录入"));
        }
        let add_chord = app.settings.hotkey_add.clone();
        if let Err(e) = app.hotkey.register(1, &add_chord) {
            app.hotkey_saved[1] = false;
            app.toast(ToastKind::Warning, format!("{e}；窗口内仍可使用 Ctrl+N"));
        }
        if let Some(error) = app.tray_error.clone() {
            app.toast(ToastKind::Warning, format!("后台托盘不可用：{error}"));
        }
        if let Some(warning) = app.storage_warning.clone() {
            // Surface a damaged/unreadable settings file at startup as well as
            // in the settings sheet.
            app.toast(ToastKind::Warning, warning);
        }
        // Idle frames are event-driven: tray/hotkey threads request repaint,
        // while toasts and screenshot work schedule their own one-shot wakeups.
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
            // `integrity_check` walks the whole database and every attachment
            // directory entry. It used to run here, i.e. after every save,
            // delete, tag change and pin — hundreds of milliseconds of
            // main-thread stall on a real 16k library. It now runs once at
            // startup and after an import, where corruption can actually appear.
            let tags = e.tags_with_counts()?;
            let pins = e.all_pins()?;
            // Metadata only: `briefs` selects no body column at all, so the
            // 16 MB of note text in a real library is never loaded here.
            let items = e.briefs()?;
            let untagged = e.untagged_count()?;
            Ok((items, untagged, tags, pins))
        })();
        match loaded {
            Ok((items, untagged, tags, pins)) => {
                self.items = items;
                self.id_index.clear();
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
                // Rebuilt only when the metadata actually changed (refresh /
                // sort); typing used to rebuild this 16k-entry map per keystroke.
                if self.id_index.is_empty() && !self.items.is_empty() {
                    self.id_index = self
                        .items
                        .iter()
                        .enumerate()
                        .map(|(n, i)| (i.id.clone(), n))
                        .collect();
                }
                ids.iter()
                    .filter_map(|id| self.id_index.get(id.as_str()).copied())
                    .collect()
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
        // A filter change can leave the selection on a page that no longer
        // exists (or never did), so re-anchor the page; `load_bodies` below
        // then fills the new page's cache once.
        let _ = self.follow_selected_page();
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
        // Positions changed, so the cached id -> index map is stale.
        self.id_index.clear();
    }
    /// Load bodies for the first `view::QUICK_ROWS` matches, then build the
    /// rows. The rest of the library is never read: the palette only needs
    /// these few prefixes plus the total count (which SQL already computed).
    fn refresh_quick(&mut self) {
        let query = self.quick_query.trim().to_lowercase();
        let tokens: Vec<&str> = query.split_whitespace().collect();
        self.tag_matches.clear();
        if tokens.is_empty() {
            self.tag_matches.extend(0..self.tags.len());
        } else {
            for (idx, (tag, _)) in self.tags.iter().enumerate() {
                let name = tag.name.to_lowercase();
                if tokens.iter().all(|token| name.contains(token)) {
                    self.tag_matches.push(idx);
                }
            }
        }
        if self.tag_matches.is_empty() || self.quick_selected >= self.tag_matches.len() {
            self.quick_selected = 0;
        }
        self.quick_dirty = false;
    }
    fn result_at(&self, index: usize) -> Option<Item> {
        let brief = self
            .results
            .get(index)
            .and_then(|slot| self.items.get(*slot))?;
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
            self.bodies
                .get(&brief.id)
                .map(|body| brief.to_item(body.clone()))
        }
    }
    /// Resolve a note by id using the metadata projection and the body cache.
    fn item_by_id(&self, id: &str) -> Option<Item> {
        let brief = self.items.iter().find(|b| b.id == id)?;
        self.item_from_brief(brief)
            .or_else(|| self.engine.as_ref()?.get_item(id).ok().flatten())
    }
    fn result_brief(&self, index: usize) -> Option<&ItemBrief> {
        self.results
            .get(index)
            .and_then(|slot| self.items.get(*slot))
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
    fn set_query(&mut self, q: String) {
        self.query = q;
        self.selected = 0;
        self.page = 1;
        // Do not leave batch mode here: this runs on every keystroke, so typing
        // in the search box used to drop the whole multi-select silently.
        // `set_mode` is where an explicit view change clears the selection.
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
    /// Keep the page in sync with the selection.
    ///
    /// `selected` is an index into the whole result set while only one page is
    /// painted. Arrow keys used to advance past the last visible card without
    /// changing `page`, so the highlight vanished and the next Enter/Delete/
    /// Ctrl+E acted on a note the user could not see. `copy()` and `save_form`
    /// relocate the selection by id for the same reason.
    /// Returns `true` when the page actually changed, so the caller can reload
    /// the body cache for the new page.
    fn follow_selected_page(&mut self) -> bool {
        let page = self.selected / view::PAGE + 1;
        if page != self.page {
            self.page = page;
            self.scroll_reset = true;
            self.scroll_to_selected = true;
            return true;
        }
        false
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
        // A digest that already failed stays failed until its row scrolls out
        // of the visible page: retrying a corrupt blob every frame was the
        // actual cost, not the failed decode itself.
        self.textures_failed.retain(|k| needed.contains(k));
        // Only the rows that can be painted this frame can have a code galley;
        // collecting every one of 16k result ids per frame was wasted work.
        let mut live: HashSet<String> = HashSet::new();
        if self.surface == Surface::Main {
            let page_start = (self.page.saturating_sub(1)) * view::PAGE;
            let page_end = (page_start + view::PAGE).min(self.results.len());
            for idx in (page_start..page_end).chain(std::iter::once(self.selected)) {
                if let Some(brief) = self.result_brief(idx) {
                    live.insert(brief.id.clone());
                }
            }
        }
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
            if self.textures_failed.contains(digest) {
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
                .filter(|bytes| {
                    check_image_bytes(bytes).is_ok() && check_encoded_dimensions(bytes).is_ok()
                })
                .and_then(|bytes| image::load_from_memory(&bytes).ok());
            if let Some(img) = loaded {
                // Cards never display native-resolution images. Keeping a
                // bounded preview texture avoids pinning tens of megabytes of
                // GPU memory for a single 40MP attachment.
                let rgba = img.thumbnail(720, 480).to_rgba8();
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
            } else {
                // Remember the failure so this digest is not retried per frame.
                self.textures_failed.insert(digest.clone());
            }
        }
    }
    fn commit_search(&mut self, ctx: &egui::Context) {
        let q = self.query.clone();
        let current = self.selected_item().map(|i| i.id.clone());
        self.set_query(q);
        if let Some(id) = current {
            if let Some(pos) = self.position_of(&id) {
                self.selected = pos;
                if self.follow_selected_page() {
                    self.load_bodies();
                }
            }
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
                check_image_bytes(&bytes)?;
                check_encoded_dimensions(&bytes)?;
                let decoded = image::load_from_memory(&bytes).context("图片解码失败")?;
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
                    if self.follow_selected_page() {
                        self.load_bodies();
                    }
                }
                // Auto-paste has to return focus to the previous application.
                // Even if the user wants the library window to stay open after
                // a plain copy, an explicit paste request hides it so Ctrl+V is
                // delivered to the target window rather than to KuaiTie itself.
                let injected = copied && paste && self.settings.auto_paste;
                let hide_after_copy = copied && (self.settings.hide_on_copy || injected);
                if hide_after_copy {
                    self.hide_window(ctx);
                } else if copied && self.surface == Surface::Quick {
                    self.show_full_surface(ctx);
                }
                if injected {
                    // `Visible(false)` is only applied after this frame returns, so
                    // injecting Ctrl+V here would type into KuaiTie's own window.
                    // A detached thread waits for the OS to leave the hidden window
                    // and verifies that the target still has focus.
                    //
                    // The injection can legitimately fail (UIPI blocks input to an
                    // elevated target, or the user keeps a modifier held), so report
                    // it instead of pretending the paste happened.
                    let (report_tx, report_rx) = std::sync::mpsc::channel();
                    let target = crate::platform::paste_target();
                    self.paste_reports.push(report_rx);
                    let focused = ctx.input(|i| i.viewport().focused.unwrap_or(false));
                    let delay = if focused { 170 } else { 80 };
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(delay));
                        let _ = report_tx.send(crate::platform::paste_foreground(target));
                    });
                }
                self.toast(
                    ToastKind::Success,
                    if copy_line.is_some() {
                        "该行文本已复制"
                    } else if injected {
                        "已复制，正在尝试自动粘贴"
                    } else if paste {
                        "已复制，自动粘贴未开启"
                    } else {
                        "已复制"
                    },
                );
            }
            Err(e) => self.error("复制失败", e),
        }
    }
    fn open_new(&mut self) {
        self.open_new_with_content(String::new());
    }
    fn open_new_with_content(&mut self, content: String) {
        self.dialog = Some(Dialog::Note);
        self.form_key += 1;
        self.form = Some(NoteForm {
            id: None,
            content,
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
        let item = match self
            .engine
            .as_ref()
            .and_then(|e| e.get_item(id).ok().flatten())
        {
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
                // Every branch returns the saved id so the caller can select it
                // and follow it to its page; the image paths used to return
                // `None`, which left the selection (and the page) on whatever
                // row happened to be highlighted before the save.
                if form.id.is_none() || !form.original_image {
                    if let Some(id) = &form.id {
                        e.update_image_item(
                            id,
                            &image.png,
                            image.mime,
                            &form.remark,
                            &form.selected_tags,
                        )?;
                        Ok(Some(id.clone()))
                    } else {
                        let added = e.add_image_bytes(
                            &image.png,
                            image.mime,
                            &form.remark,
                            &form.selected_tags,
                        )?;
                        Ok(Some(added.id))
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
                    Ok(Some(id.clone()))
                } else {
                    Ok(None)
                }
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
                        if self.follow_selected_page() {
                            self.load_bodies();
                        }
                    } else {
                        // The saved note is filtered out (e.g. a new note that
                        // does not match the active tag or query), so there is
                        // no row to highlight; keep a valid index.
                        self.selected = 0;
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
        // Clone instead of `take`: on failure the dialog stays open and must
        // still know what to delete. Taking the ids turned a failed delete into
        // a "将删除 0 条记录" dialog whose retry returned Ok(0) and reported
        // success while nothing was deleted.
        let ids = self.delete_ids.clone();
        if ids.is_empty() {
            self.dialog = None;
            self.toast(ToastKind::Warning, "没有可删除的记录");
            return;
        }
        match e.delete_items(&ids) {
            Ok(_) => {
                self.delete_ids.clear();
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
        // Read the code without consuming it; see `delete_selected` for why a
        // failed operation must leave its target intact.
        let Some(code) = self.tag_edit.clone() else {
            return;
        };
        let Some(e) = self.engine.as_ref() else {
            return;
        };
        match e.delete_tag(&code) {
            Ok(()) => {
                self.tag_edit = None;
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
        if self.batch_ids.is_empty() {
            self.toast(ToastKind::Warning, "还没有勾选任何记录");
            return;
        }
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
                let msg = format!("设置目录创建失败：{e}");
                self.storage_warning = Some(msg.clone());
                self.toast(ToastKind::Warning, msg);
                return;
            }
        }
        let bytes = match serde_json::to_vec_pretty(&self.settings) {
            Ok(bytes) => bytes,
            Err(e) => {
                let msg = format!("设置序列化失败：{e}");
                self.storage_warning = Some(msg.clone());
                self.toast(ToastKind::Warning, msg);
                return;
            }
        };
        let tmp = path.with_extension("saving");
        if let Err(e) = std::fs::write(&tmp, &bytes).and_then(|_| std::fs::rename(&tmp, &path)) {
            // Written into a field nobody rendered, so a read-only data
            // directory used to swallow every preference change silently.
            let _ = std::fs::remove_file(&tmp);
            let msg = format!("设置未写入 {}：{e}", path.display());
            self.storage_warning = Some(msg.clone());
            self.toast(ToastKind::Warning, msg);
        } else {
            self.storage_warning = None;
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
            // Hide through the native helper: winit's `Visible(false)` can drop
            // the scheduled repaint that would trigger the capture, leaving the
            // window invisible and `capture_at` pending forever.
            self.window_visible = false;
            let hwnd = crate::platform::window::main();
            if hwnd != 0 {
                crate::platform::window::hide(hwnd);
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self.capture_at = Some(Instant::now() + Duration::from_millis(220));
            ctx.request_repaint_after(Duration::from_millis(230));
            ctx.request_repaint();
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
        // The dialog may have been cancelled (Esc, 取消, or another record
        // opened) during the 220 ms wait. Finish the pending capture cleanly
        // instead of grabbing the screen later and force-focusing the window
        // back onto a form the user already closed.
        if self.form.is_none() {
            self.capture_at = None;
            self.window_visible = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.request_repaint();
            return;
        }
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
        self.show_main_window(ctx);
    }
    fn start_import(&mut self, path: PathBuf) {
        match self.engine.as_ref().map(|e| e.is_empty()) {
            Some(Ok(true)) => return self.do_import(path),
            Some(Ok(false)) => {}
            Some(Err(err)) => return self.error("无法确认资料库状态", err),
            None => return self.toast(ToastKind::Error, "本地资料库不可用"),
        }
        // Import is a whole-database replacement. Preserve existing data before
        // replacement and make the user explicitly confirm the target path.
        self.import_path = path.to_string_lossy().to_string();
        self.dialog = Some(Dialog::Import);
        self.import_report = None;
    }
    fn do_import(&mut self, path: PathBuf) {
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S-%3f");
        let backup = self.data_root.join(format!("before-import-{stamp}"));
        let imported = match self.engine.as_mut() {
            Some(e) => e.import_protected(&path, &backup),
            None => return,
        };
        match imported {
            Ok(report) => {
                self.dialog = None;
                self.view = ViewMode::Normal;
                self.mode = Mode::All;
                self.tag_code.clear();
                self.query.clear();
                self.batch = false;
                self.batch_ids.clear();
                self.selected = 0;
                self.page = 1;
                self.code_cache.clear();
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
    fn utools_sync_active(&self) -> bool {
        self.sync.phase == SyncPhase::Running
    }
    fn begin_utools_sync(&mut self, ctx: &egui::Context) {
        self.main_menu_open = false;
        if self.sync.receiver.is_some() {
            return;
        }
        self.dialog = Some(Dialog::Sync);
        self.sync = SyncUi::default();
        self.sync.phase = SyncPhase::Running;
        self.sync.fraction = 0.02;
        self.sync.label = "正在确认 uTools 已完全退出…".to_string();
        if self.engine.is_none() {
            self.sync.phase = SyncPhase::Failed;
            self.sync.label = "本地资料库不可用，无法同步。".to_string();
            ctx.request_repaint();
            return;
        }
        match crate::platform::utools_running() {
            Ok(true) => {
                self.sync.phase = SyncPhase::Blocked;
                self.sync.label =
                    "检测到 uTools 正在运行。请先从系统托盘完全退出 uTools，再点「重新检测」。"
                        .to_string();
            }
            Ok(false) => match crate::utools_sync::spawn(&self.data_root) {
                Ok(receiver) => self.sync.receiver = Some(receiver),
                Err(err) => {
                    self.sync.phase = SyncPhase::Failed;
                    self.sync.label = format!("无法启动同步：{err:#}");
                }
            },
            Err(err) => {
                self.sync.phase = SyncPhase::Failed;
                self.sync.label = format!("无法确认 uTools 是否已退出：{err:#}");
            }
        }
        ctx.request_repaint();
    }
    fn poll_utools_sync(&mut self, ctx: &egui::Context) {
        let Some(receiver) = self.sync.receiver.take() else {
            return;
        };
        let mut keep_receiver = true;
        let mut connected = true;
        loop {
            match receiver.try_recv() {
                Ok(SyncEvent::Progress { label, fraction }) => {
                    self.sync.label = label;
                    self.sync.fraction = fraction.clamp(0.0, 1.0);
                    ctx.request_repaint();
                }
                Ok(SyncEvent::Done(outcome)) => {
                    self.sync.phase = SyncPhase::Done;
                    self.sync.fraction = 1.0;
                    self.sync.label = "同步完成".to_string();
                    self.finish_utools_sync(outcome);
                    keep_receiver = false;
                    connected = false;
                    ctx.request_repaint();
                    break;
                }
                Ok(SyncEvent::Failed(message)) => {
                    self.sync.phase = SyncPhase::Failed;
                    self.sync.label =
                        format!("{message}\nKuaiTie 原资料库没有被替换，uTools 源数据未被修改。");
                    keep_receiver = false;
                    ctx.request_repaint();
                    break;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    connected = false;
                    if self.sync.phase == SyncPhase::Running {
                        self.sync.phase = SyncPhase::Failed;
                        self.sync.label =
                            "同步线程意外结束，未能确认最终结果。请检查 KuaiTie 资料库；uTools 源数据未被修改。"
                                .to_string();
                    }
                    ctx.request_repaint();
                    break;
                }
            }
        }
        if keep_receiver && connected {
            self.sync.receiver = Some(receiver);
            ctx.request_repaint_after(Duration::from_millis(60));
        }
    }
    fn finish_utools_sync(&mut self, outcome: SyncOutcome) {
        self.view = ViewMode::Normal;
        self.mode = Mode::All;
        self.tag_code.clear();
        self.query.clear();
        self.batch = false;
        self.batch_ids.clear();
        self.selected = 0;
        self.page = 1;
        self.code_cache.clear();
        self.sync.outcome = Some(outcome);
        self.refresh();
    }
    fn poll_hotkey(&mut self, ctx: &egui::Context) {
        while let Ok(action) = self.hotkey_events.try_recv() {
            match action {
                crate::platform::HotkeyAction::Search => self.on_search_hotkey(ctx),
                crate::platform::HotkeyAction::Add => self.on_add_hotkey(ctx),
            }
        }
        // A failed injection must not look like a successful paste: the content
        // is on the clipboard, but the target never received Ctrl+V.
        let mut still_waiting = Vec::new();
        for rx in std::mem::take(&mut self.paste_reports) {
            match rx.try_recv() {
                Ok(true) => {}
                Ok(false) => self.toast(
                    ToastKind::Warning,
                    "内容已复制，但未能自动粘贴；请在目标窗口按 Ctrl+V（目标以管理员运行时会被系统拦截）",
                ),
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    still_waiting.push(rx);
                    ctx.request_repaint_after(Duration::from_millis(120));
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
            }
        }
        self.paste_reports = still_waiting;
        let expired = self
            .toast
            .as_ref()
            .is_some_and(|t| Instant::now() >= t.until);
        if expired {
            self.toast = None;
            ctx.request_repaint_after(Duration::from_millis(300));
        }
    }
    fn poll_tray(&mut self, ctx: &egui::Context) {
        while let Ok(event) = self.tray_events.try_recv() {
            match event {
                crate::tray::TrayEvent::ShowMain => {
                    if self.surface == Surface::Quick {
                        self.leave_quick(ctx);
                    } else {
                        self.show_full_surface(ctx);
                    }
                }
                crate::tray::TrayEvent::QuickSearch => self.on_search_hotkey(ctx),
                crate::tray::TrayEvent::AddNote => self.on_add_hotkey(ctx),
                crate::tray::TrayEvent::Settings => {
                    if self.surface == Surface::Quick {
                        self.leave_quick(ctx);
                    } else {
                        self.show_full_surface(ctx);
                    }
                    self.main_menu_open = false;
                    if self.dialog.is_none() {
                        self.hotkey_capture = None;
                        self.hotkey_message = None;
                        self.dialog = Some(Dialog::Settings);
                    }
                    ctx.request_repaint();
                }
                crate::tray::TrayEvent::Quit => self.quit_app(ctx),
            }
        }
    }
    fn request_close(&mut self, ctx: &egui::Context) {
        if self.settings.close_to_tray && self.tray_available {
            self.hide_window(ctx);
            if !self.close_hint_shown {
                self.close_hint_shown = true;
                if let Some(tray) = self.tray.as_ref() {
                    let hotkey = self.settings.hotkey.clone();
                    tray.notify(
                        "KuaiTie 仍在后台运行",
                        &format!("按 {hotkey} 可随时唤醒；右键托盘图标可退出。"),
                    );
                }
            }
        } else {
            self.quit_app(ctx);
        }
    }
    fn quit_app(&mut self, ctx: &egui::Context) {
        self.allow_quit = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
    fn open_settings_dialog(&mut self, ctx: &egui::Context) {
        self.main_menu_open = false;
        self.hotkey_capture = None;
        self.hotkey_message = None;
        if self.dialog.is_none() {
            self.dialog = Some(Dialog::Settings);
        } else {
            self.dialog = Some(Dialog::Settings);
        }
        ctx.request_repaint();
    }
    /// Global "add note" shortcut: open the editor in a fresh form. If the
    /// window is already focused, show/focus it; if hidden, restore it first.
    fn on_add_hotkey(&mut self, ctx: &egui::Context) {
        if self.dialog.is_some() {
            if !self.window_visible {
                self.show_main_window(ctx);
            }
            return;
        }
        if self.surface == Surface::Quick {
            self.leave_quick(ctx);
        }
        self.show_main_window(ctx);
        // A copied log or JSON dump can be tens of megabytes; pushing all of it
        // into a multi-line TextEdit makes every frame lay out that text and the
        // window appears to hang. Prefill a bounded prefix instead.
        let (content, clipped) = clip_clipboard_text(crate::platform::read_clipboard_text());
        self.open_new_with_content(content);
        if clipped {
            self.toast(
                ToastKind::Warning,
                format!(
                    "剪贴板内容过长，只预填了前 {} 个字符",
                    MAX_CLIPBOARD_PREFILL_CHARS
                ),
            );
        }
        ctx.request_repaint();
    }
    /// Global "search" shortcut: toggle the floating tag-search overlay. It is
    /// deliberately independent from the main library filter and returns to
    /// the previous application when hidden.
    fn on_search_hotkey(&mut self, ctx: &egui::Context) {
        if self.dialog.is_some() {
            if !self.window_visible {
                self.show_main_window(ctx);
            }
            return;
        }
        match crate::hotkeys::search_press_action(
            self.window_visible,
            self.surface == Surface::Quick,
        ) {
            crate::hotkeys::SearchPress::HideQuick => self.hide_window(ctx),
            crate::hotkeys::SearchPress::ShowQuick => {
                // The palette is a single-line tag filter; a large clipboard
                // would be rendered at 24 px every frame.
                let (query, clipped) = clip_clipboard_text_at(
                    crate::platform::read_clipboard_text(),
                    MAX_CLIPBOARD_PREFILL_CHARS_SMALL,
                );
                let query = query.replace(['\r', '\n'], " ");
                self.enter_quick(ctx);
                self.quick_query = query;
                self.quick_dirty = true;
                if clipped {
                    self.toast(ToastKind::Warning, "剪贴板内容过长，只预填了开头一段");
                }
                ctx.request_repaint();
            }
        }
    }
    fn apply_quick_size(&mut self, ctx: &egui::Context) {
        let monitor_h = ctx
            .input(|i| i.viewport().monitor_size.map(|m| m.y))
            .unwrap_or(900.0);
        let height = if self.quick_expanded {
            620.0_f32.min((monitor_h - 80.0).max(335.0))
        } else {
            335.0
        };
        // Lower the minimum before shrinking, then pin it to the new height.
        ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(Vec2::new(997.0, 200.0)));
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(997.0, height)));
        ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(Vec2::new(
            997.0, height,
        )));
        #[cfg(windows)]
        {
            let hwnd = crate::platform::window::main();
            let ppp = ctx.pixels_per_point();
            if hwnd != 0 && self.window_visible {
                crate::platform::window::place(hwnd, 997.0, height, 0.16, ppp);
            }
        }
    }
    fn show_quick_window(&mut self, ctx: &egui::Context) {
        self.window_visible = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
            egui::WindowLevel::AlwaysOnTop,
        ));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        #[cfg(windows)]
        {
            let hwnd = crate::platform::window::main();
            if hwnd != 0 {
                crate::platform::window::show(hwnd, true);
                crate::platform::window::focus(hwnd);
            }
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        self.quick_center_pending = true;
        ctx.request_repaint();
    }
    fn show_main_window(&mut self, ctx: &egui::Context) {
        self.window_visible = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(if self.window_pinned {
            egui::WindowLevel::AlwaysOnTop
        } else {
            egui::WindowLevel::Normal
        }));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        #[cfg(windows)]
        {
            let hwnd = crate::platform::window::main();
            if hwnd != 0 {
                crate::platform::window::show(hwnd, self.window_pinned);
                crate::platform::window::focus(hwnd);
            }
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.request_repaint();
    }
    fn hide_window(&mut self, ctx: &egui::Context) {
        self.window_visible = false;
        // A hidden window must not keep a popup/menu "open": the next show
        // would repaint it at a stale position, and the outside-click handler
        // could then act on a stale target.
        self.menu_note = None;
        self.menu_tag = None;
        self.main_menu_open = false;
        // Keep a hidden search TextEdit from scheduling its blinking-cursor
        // repaint loop while the main HWND is parked in the tray.
        ctx.memory_mut(|memory| memory.stop_text_input());
        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
            egui::WindowLevel::Normal,
        ));
        #[cfg(windows)]
        {
            let hwnd = crate::platform::window::main();
            if hwnd != 0 {
                crate::platform::window::hide(hwnd);
            }
            // Keep winit's viewport state aligned with the native SW_HIDE call;
            // the native wrapper still performs the actual hide/show operation.
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }
        #[cfg(not(windows))]
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        ctx.request_repaint();
    }
    /// Switch the single borderless window to the full library surface.
    fn show_full_surface(&mut self, ctx: &egui::Context) {
        self.surface = Surface::Main;
        self.quick_center_pending = false;
        self.main_menu_open = false;
        if self.window_quick != Some(false) {
            self.window_quick = Some(false);
            ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Resizable(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(Vec2::new(760.0, 540.0)));
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(1010.0, 739.0)));
            ctx.send_viewport_cmd(egui::ViewportCommand::Title("KuaiTie · 快贴".into()));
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
        self.menu_tag = None;
        self.main_menu_open = false;
        // A maximized main window would keep the compact overlay full-screen;
        // restore it before applying the 997×335 geometry.
        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(false));
        self.quick_query.clear();
        self.quick_selected = 0;
        self.quick_expanded = false;
        self.quick_focus = true;
        self.quick_scroll_to_selected = false;
        self.quick_dirty = true;
        if self.window_quick != Some(true) {
            self.window_quick = Some(true);
            ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Title("KuaiTie · 搜索".into()));
            ctx.send_viewport_cmd(egui::ViewportCommand::Resizable(false));
            self.quick_center_pending = true;
        }
        self.apply_quick_size(ctx);
        self.refresh_quick();
        self.show_quick_window(ctx);
    }
    /// Return from the overlay to the full library without losing its filter.
    fn leave_quick(&mut self, ctx: &egui::Context) {
        if self.surface == Surface::Quick {
            self.show_full_surface(ctx);
        }
    }
    fn open_tag_from_quick(&mut self, ctx: &egui::Context, code: String) {
        if self.surface == Surface::Quick {
            self.show_full_surface(ctx);
        } else {
            self.show_main_window(ctx);
        }
        self.set_mode(Mode::Tag, code);
        self.focus_search = true;
        self.quick_dirty = true;
        ctx.request_repaint();
    }
    fn toggle_quick_expanded(&mut self, ctx: &egui::Context) {
        self.quick_expanded = !self.quick_expanded;
        self.quick_scroll_to_selected = self.quick_expanded;
        self.apply_quick_size(ctx);
        ctx.request_repaint();
    }
    /// Keyboard behavior of the search grid: arrows move the tile highlight,
    /// Enter opens the highlighted tag, Esc clears the query or hides the
    /// overlay.
    fn quick_keyboard(&mut self, ctx: &egui::Context) {
        let enter = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
        let up = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowUp));
        let down = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowDown));
        // The palette's search box is a normal single-line editor: while it has
        // focus, Left/Right belong to the text cursor, not to the tag grid.
        // Consuming them unconditionally made it impossible to move the caret
        // inside the typed query.
        let editing = ctx.memory(|m| m.has_focus(egui::Id::new(QUICK_SEARCH_ID)));
        let left = if editing {
            false
        } else {
            ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowLeft))
        };
        let right = if editing {
            false
        } else {
            ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowRight))
        };
        let esc = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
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
        if self.quick_dirty {
            self.refresh_quick();
        }
        let total = self.tag_matches.len();
        if total == 0 {
            return;
        }
        if enter {
            if let Some(&idx) = self.tag_matches.get(self.quick_selected) {
                if let Some((tag, _)) = self.tags.get(idx) {
                    let code = tag.code.clone();
                    self.open_tag_from_quick(ctx, code);
                }
            }
            return;
        }
        // Tab / Shift+Tab are the only way to reach a tile that does not sit on
        // the arrow grid, so the palette walks the whole list with them and
        // wraps at both ends.
        let back_tab = ctx.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, Key::Tab));
        let forward_tab = if back_tab {
            false
        } else {
            ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Tab))
        };
        let cols = 8usize;
        // The collapsed palette paints at most 16 tiles and clamps the selection
        // back to that range at the end of the frame, so a move past tile 16 did
        // nothing visible ("按 ↓ 不动"). Any move that would land outside the
        // collapsed range expands the palette instead of being clamped away.
        let collapsed_limit = QUICK_VISIBLE_TILES.min(total);
        let mut selected = self.quick_selected;
        if forward_tab {
            selected = if selected + 1 >= total {
                0
            } else {
                selected + 1
            };
        } else if back_tab {
            selected = if selected == 0 {
                total - 1
            } else {
                selected - 1
            };
        } else if down {
            selected = (selected + cols).min(total - 1);
        } else if up {
            selected = selected.saturating_sub(cols);
        } else if right {
            selected = (selected + 1).min(total - 1);
        } else if left {
            selected = selected.saturating_sub(1);
        }
        if selected >= collapsed_limit && !self.quick_expanded {
            self.quick_expanded = true;
            self.apply_quick_size(ctx);
        }
        if selected != self.quick_selected {
            self.quick_selected = selected;
            self.quick_scroll_to_selected = true;
            ctx.request_repaint();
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
            self.main_menu_open = false;
            self.dialog = Some(Dialog::Help);
            return;
        }
        if esc && self.main_menu_open {
            self.main_menu_open = false;
            return;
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
        // Esc closes an open context menu first: it is the innermost surface,
        // and falling through to the search box (or to `hide_window`) hid the
        // whole app while the popup stayed open.
        if self.menu_note.is_some() && esc {
            self.menu_note = None;
            return;
        }
        if self.menu_tag.is_some() && esc {
            self.menu_tag = None;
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
                        if self.follow_selected_page() {
                            self.load_bodies();
                        }
                    }
                } else if up || left {
                    self.selected = self.selected.saturating_sub(1);
                    self.scroll_to_selected = true;
                    if self.follow_selected_page() {
                        self.load_bodies();
                    }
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
    /// Dropdown anchored under the titlebar hamburger icon.
    fn main_menu(&mut self, ctx: &egui::Context) {
        if !self.main_menu_open {
            return;
        }
        let p = view::palette(self.dark);
        let screen = ctx.screen_rect();
        let mut action: Option<&'static str> = None;
        let area = egui::Area::new(egui::Id::new("kuaite-main-menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(egui::pos2((screen.right() - 246.0).max(8.0), 68.0))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(p.card)
                    .stroke(Stroke::new(1.0_f32, p.line))
                    .corner_radius(CornerRadius::same(7))
                    .inner_margin(Margin::symmetric(6, 6))
                    .shadow(egui::epaint::Shadow {
                        offset: [0, 4],
                        blur: 18,
                        spread: 0,
                        color: Color32::from_black_alpha(48),
                    })
                    .show(ui, |ui| {
                        ui.set_min_width(222.0);
                        ui.label(RichText::new("KuaiTie · 快贴").size(11.5).color(p.muted));
                        ui.add_space(2.0);
                        let mut item =
                            |ui: &mut Ui, label: &str, key: &'static str, danger: bool| {
                                let color = if danger { view::ERROR } else { p.text };
                                let r = ui.add(
                                    egui::Button::new(RichText::new(label).size(13.5).color(color))
                                        .frame(false)
                                        .min_size(Vec2::new(222.0, 32.0))
                                        .corner_radius(CornerRadius::same(5)),
                                );
                                if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                    action = Some(key);
                                }
                            };
                        item(ui, "打开数据目录", "data", false);
                        item(ui, "导入 uTools / KuaiTie 备份…", "import", false);
                        item(ui, "从本机 uTools 同步…", "utools_sync", false);
                        item(ui, "导出 JSON 备份", "export_json", false);
                        item(ui, "导出 SQLite 查阅库", "export_sqlite", false);
                        ui.separator();
                        let theme_label = if self.dark {
                            "切换为浅色界面"
                        } else {
                            "切换为深色界面"
                        };
                        item(ui, theme_label, "theme", false);
                        item(ui, "快捷键与粘贴设置", "settings", false);
                        item(ui, "使用说明", "help", false);
                        ui.separator();
                        if self.tray_available {
                            item(ui, "隐藏到系统托盘", "hide", false);
                        }
                        item(ui, "退出 KuaiTie", "quit", true);
                    });
            });
        let rect = area.response.rect;
        let menu_button = egui::Rect::from_center_size(
            egui::pos2(screen.right() - 236.0, screen.top() + 36.0),
            Vec2::splat(34.0),
        );
        if let Some(pos) = ctx.input(|i| {
            if i.pointer.primary_pressed() {
                i.pointer.interact_pos()
            } else {
                None
            }
        }) {
            if !rect.contains(pos) && !menu_button.contains(pos) {
                self.main_menu_open = false;
                if action.is_none() {
                    return;
                }
            }
        }
        let Some(action) = action else {
            return;
        };
        self.main_menu_open = false;
        match action {
            "data" => {
                let root = self.data_root.clone();
                if let Err(e) = std::fs::create_dir_all(&root) {
                    self.storage_warning = Some(e.to_string());
                }
                let _ = std::process::Command::new("explorer.exe")
                    .arg(&root)
                    .spawn();
            }
            "import" => {
                let picked = rfd::FileDialog::new()
                    .add_filter("KuaiTie / uTools JSON 备份", &["json"])
                    .set_title("选择备份 JSON")
                    .pick_file();
                if let Some(path) = picked {
                    self.start_import(path);
                }
            }
            "utools_sync" => self.begin_utools_sync(ctx),
            "export_json" | "export_sqlite" => {
                let json = action == "export_json";
                self.export_with_dialog(json);
            }
            "theme" => {
                let next = !self.dark;
                self.preferred_theme = Some(next);
                self.settings.dark = Some(next);
                self.save_settings();
            }
            "settings" => self.open_settings_dialog(ctx),
            "help" => {
                self.hotkey_capture = None;
                self.dialog = Some(Dialog::Help);
            }
            "hide" => self.hide_window(ctx),
            "quit" => self.quit_app(ctx),
            _ => {}
        }
        ctx.request_repaint();
    }
    fn export_with_dialog(&mut self, json: bool) {
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
        let dialog = rfd::FileDialog::new()
            .set_title(if json {
                "导出 JSON 备份"
            } else {
                "导出 SQLite 快照"
            })
            .set_file_name(if json {
                format!("KuaiTie-{stamp}.json")
            } else {
                format!("KuaiTie-{stamp}.sqlite")
            });
        let picked = if json {
            dialog.add_filter("JSON", &["json"]).save_file()
        } else {
            dialog.add_filter("SQLite", &["sqlite"]).save_file()
        };
        let Some(path) = picked else {
            return;
        };
        let Some(engine) = self.engine.as_ref() else {
            return;
        };
        // The native save dialog already prompted the user to confirm replacing
        // an existing file, so honour that confirmation with an atomic rename.
        // (The CLI keeps its documented "never overwrite" behaviour.)
        let result = if json {
            engine.export_json_overwrite(&path)
        } else {
            engine.export_sqlite_overwrite(&path)
        };
        match result {
            Ok(()) => self.toast(ToastKind::Success, format!("已导出到 {}", path.display())),
            Err(e) => self.error("导出失败", e),
        }
    }
    /// Borderless custom titlebar replicating the reference: brand tile,
    /// rounded search field, menu/pin/minimise/maximise/close glyphs.
    fn titlebar(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = view::palette(self.dark);
        let width = ui.available_width();
        let (_, rect) = ui.allocate_space(Vec2::new(width, 80.0));
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::ZERO, p.bg);

        let logo_rect = egui::Rect::from_min_size(
            egui::pos2(rect.left() + 16.0, rect.top() + 16.0),
            Vec2::splat(40.0),
        );
        view::brand_icon(&painter, logo_rect, false);
        let logo = ui
            .interact(logo_rect, ui.id().with("kuaite-logo"), egui::Sense::click())
            .on_hover_text("KuaiTie · 快贴");
        if logo.clicked() {
            self.main_menu_open = !self.main_menu_open;
        }

        let search_rect = egui::Rect::from_min_size(
            egui::pos2(rect.left() + 70.0, rect.top() + 14.0),
            Vec2::new(375.0, 45.0),
        );
        painter.rect_filled(search_rect, CornerRadius::same(8), p.input);
        let search = ui.put(
            search_rect.shrink2(Vec2::new(12.0, 0.0)),
            TextEdit::singleline(&mut self.query)
                .id(egui::Id::new(SEARCH_ID))
                .frame(false)
                .font(view::font(15.5))
                .text_color(p.text)
                .hint_text(RichText::new("搜索（回车粘贴）").size(15.0).color(p.muted))
                .vertical_align(Align::Center)
                .desired_width(search_rect.width() - 24.0)
                .margin(Margin::symmetric(2, 0)),
        );
        if self.focus_search {
            search.request_focus();
            self.focus_search = false;
        }
        if search.changed() {
            // `commit_search` keeps the previously selected note selected when it
            // still matches; typing used to reset the selection to the first row
            // on every keystroke because only `set_query` was wired up.
            self.commit_search(ctx);
            self.main_menu_open = false;
        }

        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        for (kind, offset) in [
            ("menu", 236.0_f32),
            ("pin", 186.0),
            ("min", 136.0),
            ("max", 86.0),
            ("close", 36.0),
        ] {
            let center = egui::pos2(rect.right() - offset, rect.top() + 36.0);
            let hit = egui::Rect::from_center_size(center, Vec2::splat(34.0));
            let resp = ui
                .interact(
                    hit,
                    ui.id().with(("kuaite-title-icon", kind)),
                    egui::Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if resp.hovered() {
                painter.rect_filled(hit, CornerRadius::same(4), p.tag_hover);
            }
            let color = if kind == "pin" && self.window_pinned {
                view::AMBER
            } else if resp.hovered() {
                p.text
            } else {
                Color32::from_rgb(135, 135, 135)
            };
            paint_title_icon(&painter, kind, center, color, maximized);
            if resp.clicked() {
                match kind {
                    "menu" => self.main_menu_open = !self.main_menu_open,
                    "pin" => {
                        self.window_pinned = !self.window_pinned;
                        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                            if self.window_pinned {
                                egui::WindowLevel::AlwaysOnTop
                            } else {
                                egui::WindowLevel::Normal
                            },
                        ));
                    }
                    "min" => {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                    }
                    "max" => {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
                    }
                    "close" => self.request_close(ctx),
                    _ => {}
                }
            }
        }
        // Native drag: hands a pressed caption area to the OS move loop. Icon
        // buttons, search and brand tile keep their own click behaviour.
        let pressed = ctx.input(|i| i.pointer.primary_pressed());
        if pressed {
            if let Some(pos) = ctx.input(|i| i.pointer.interact_pos()) {
                let excludes_search = !search_rect.expand(4.0).contains(pos);
                let excludes_logo = !logo_rect.expand(4.0).contains(pos);
                let excludes_buttons = pos.x < rect.right() - 258.0;
                if rect.contains(pos) && excludes_search && excludes_logo && excludes_buttons {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
            }
        }
    }
    /// Virtualised original-style tag sidebar. Only visible rows are laid out,
    /// so 13k+ labels do not create a widget for every tag on every frame.
    fn sidebar(&mut self, ui: &mut Ui) {
        let p = view::palette(self.dark);
        let footer_h = 47.0_f32;
        let panel = ui.max_rect();
        let footer_rect = egui::Rect::from_min_max(
            egui::pos2(panel.left(), panel.bottom() - footer_h),
            panel.max,
        );
        let scroll_h = (panel.height() - footer_h).max(40.0);
        let mut clicked_mode: Option<Mode> = None;
        let mut clicked_tag: Option<String> = None;
        let mut secondary: Option<(String, egui::Pos2)> = None;
        let tags = &self.tags;
        let mode = self.mode;
        let tag_code = self.tag_code.as_str();
        ScrollArea::vertical()
            .id_salt(TAG_SCROLL)
            .max_height(scroll_h)
            .auto_shrink([false, false])
            .show_viewport(ui, |ui, viewport| {
                let width = ui.available_width();
                let wrap_w = (width - 34.0).max(80.0);
                let mut total_h = 8.0;
                for (tag, _) in tags.iter() {
                    total_h += sidebar_row_height(&tag.name, wrap_w);
                }
                total_h += 80.0 + 10.0;
                let (_, area) = ui.allocate_space(Vec2::new(width, total_h));
                let origin = area.min;
                let painter = ui.painter_at(ui.clip_rect());
                let mut off = 4.0_f32;

                for (is_all, label, selected) in [
                    (true, "全部", mode == Mode::All),
                    (false, "无标签", mode == Mode::Untagged),
                ] {
                    let row = egui::Rect::from_min_size(
                        egui::pos2(origin.x, origin.y + off),
                        Vec2::new(width, 40.0),
                    );
                    if off + 40.0 >= viewport.min.y - 8.0 && off <= viewport.max.y + 8.0 {
                        if selected {
                            paint_selected_gradient(&painter, row, p);
                        }
                        let color = if selected { Color32::WHITE } else { p.muted };
                        paint_sidebar_special_icon(
                            &painter,
                            egui::pos2(row.left() + 30.0, row.center().y),
                            is_all,
                            color,
                        );
                        painter.text(
                            egui::pos2(row.left() + 52.0, row.center().y),
                            Align2::LEFT_CENTER,
                            label,
                            view::font(14.0),
                            color,
                        );
                        let resp = ui.interact(
                            row,
                            ui.id().with(("kuaite-sidebar-mode", label)),
                            egui::Sense::click(),
                        );
                        if resp.clicked() {
                            clicked_mode = Some(if is_all { Mode::All } else { Mode::Untagged });
                        }
                    }
                    off += 40.0;
                }
                for (idx, (tag, _)) in tags.iter().enumerate() {
                    let name = tag.name.replace(['\r', '\n'], " ");
                    let h = sidebar_row_height(&name, wrap_w);
                    if off + h >= viewport.min.y - 4.0 && off <= viewport.max.y + 4.0 {
                        let row = egui::Rect::from_min_size(
                            egui::pos2(origin.x, origin.y + off),
                            Vec2::new(width, h),
                        );
                        let selected = mode == Mode::Tag && tag_code == tag.code;
                        let resp = ui.interact(
                            row,
                            ui.id().with(("kuaite-sidebar-tag", idx)),
                            egui::Sense::click(),
                        );
                        if selected {
                            paint_selected_gradient(&painter, row, p);
                        } else if resp.hovered() {
                            painter.rect_filled(row, CornerRadius::same(4), p.tag_hover);
                        }
                        let color = if selected {
                            Color32::WHITE
                        } else if resp.hovered() {
                            p.text
                        } else {
                            p.muted
                        };
                        let galley = ui.fonts(|f| f.layout(name, view::font(13.0), color, wrap_w));
                        painter.galley(
                            egui::pos2(row.left() + 16.0, row.top() + 8.0),
                            galley,
                            color,
                        );
                        if resp.clicked() {
                            clicked_tag = Some(tag.code.clone());
                        }
                        if resp.secondary_clicked() {
                            secondary = Some((tag.code.clone(), row.right_top()));
                        }
                    }
                    off += h;
                }
            });

        if let Some(code) = clicked_tag {
            self.set_mode(Mode::Tag, code);
        } else if let Some(next) = clicked_mode {
            self.set_mode(next, String::new());
        }
        if let Some((code, pos)) = secondary {
            // Only one context menu may be open; the note menu used to stay
            // visible underneath a tag menu opened later.
            self.menu_note = None;
            self.menu_tag = Some((code, pos));
        }

        // Footer: new / edit / delete tag, matching the three grey outline
        // icons at the bottom of the reference sidebar.
        let painter = ui.painter_at(footer_rect);
        painter.line_segment(
            [
                egui::pos2(footer_rect.left() + 8.0, footer_rect.top()),
                egui::pos2(footer_rect.right() - 8.0, footer_rect.top()),
            ],
            Stroke::new(1.0_f32, p.line),
        );
        for x in [panel.left() + 52.0, panel.left() + 90.0] {
            painter.line_segment(
                [
                    egui::pos2(x, footer_rect.top() + 13.0),
                    egui::pos2(x, footer_rect.bottom() - 13.0),
                ],
                Stroke::new(1.0_f32, p.line),
            );
        }
        let disabled = if self.dark {
            Color32::from_rgb(82, 83, 86)
        } else {
            Color32::from_rgb(187, 187, 187)
        };
        let can_edit = self.mode == Mode::Tag;
        let mut footer_action: Option<&'static str> = None;
        for (kind, dx, enabled) in [
            ("add", 30.0_f32, true),
            ("edit", 72.0, can_edit),
            ("delete", 113.0, can_edit),
        ] {
            let center = egui::pos2(panel.left() + dx, footer_rect.center().y);
            let hit = egui::Rect::from_center_size(center, Vec2::splat(32.0));
            let resp = ui
                .interact(
                    hit,
                    ui.id().with(("kuaite-sidebar-footer", kind)),
                    egui::Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if resp.hovered() && enabled {
                painter.rect_filled(hit, CornerRadius::same(6), p.tag_hover);
            }
            let color = if enabled { p.muted } else { disabled };
            paint_action_icon(&painter, kind, center, 18.0, color);
            if resp.clicked() && enabled {
                footer_action = Some(kind);
            }
        }
        match footer_action {
            Some("add") => {
                self.tag_edit = None;
                self.tag_form.clear();
                self.dialog = Some(Dialog::Tag);
            }
            Some("edit") if self.mode == Mode::Tag => {
                let code = self.tag_code.clone();
                self.tag_form = self.tag_label(&code);
                self.tag_edit = Some(code);
                self.dialog = Some(Dialog::Tag);
            }
            Some("delete") if self.mode == Mode::Tag => {
                let code = self.tag_code.clone();
                self.delete_tag_confirm(&code);
            }
            _ => {}
        }
    }
    fn normal_list(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = view::palette(self.dark);
        let page = self.page;
        let pages = self.results.len().div_ceil(view::PAGE).max(1);
        let page_start = page.saturating_sub(1) * view::PAGE;
        let page_end = (page_start + view::PAGE).min(self.results.len());
        let slots: Vec<usize> = (page_start..page_end)
            .filter_map(|idx| self.results.get(idx).copied())
            .collect();
        let mut clicked = None;
        let mut double = None;
        let mut open_img = None;
        let pinned = self.pinned_ids();
        let selected = self.selected;
        let pointer = ui.input(|i| i.pointer.interact_pos());
        let mut secondary = None;
        let mut selected_rect = None;
        let mut go_page = None;
        let mut output = ScrollArea::vertical()
            .id_salt(MAIN_SCROLL)
            .auto_shrink([false, false]);
        if self.scroll_reset {
            output = output.vertical_scroll_offset(0.0);
        }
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
                        batch: false,
                        checked: false,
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
                if resp.open_image {
                    open_img = Some(item.clone());
                }
                if is_selected {
                    selected_rect = Some(resp.rect);
                }
            }
            if scroll_to_selected {
                if let Some(rect) = selected_rect {
                    ui.scroll_to_rect(rect.expand(4.0), None);
                }
            }
            if pages > 1 {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.add_space(12.0);
                    let prev = ui.add_enabled(
                        page > 1,
                        egui::Button::new(RichText::new("‹ 上一页").size(12.0).color(p.muted))
                            .frame(false),
                    );
                    if prev.clicked() {
                        go_page = Some(page - 1);
                    }
                    ui.label(
                        RichText::new(format!(
                            "第 {} / {} 页 · 共 {} 条",
                            page,
                            pages,
                            self.results.len()
                        ))
                        .size(11.5)
                        .color(p.muted),
                    );
                    let next = ui.add_enabled(
                        page < pages,
                        egui::Button::new(RichText::new("下一页 ›").size(12.0).color(p.muted))
                            .frame(false),
                    );
                    if next.clicked() {
                        go_page = Some(page + 1);
                    }
                });
            }
        });
        self.scroll_reset = false;
        self.scroll_to_selected = false;
        if let Some(next) = go_page {
            if next != self.page {
                self.page = next;
                self.selected = (next - 1) * view::PAGE;
                self.scroll_reset = true;
                self.scroll_to_selected = false;
                self.menu_note = None;
                self.load_bodies();
                ctx.request_repaint();
                return;
            }
        }
        self.load_bodies();
        if let Some(idx) = secondary {
            self.selected = idx;
            if let Some(id) = self.result_at(idx).map(|item| item.id.clone()) {
                self.menu_tag = None;
                self.menu_note = Some((id, pointer.unwrap_or(egui::pos2(120.0, 120.0))));
            }
            self.main_menu_open = false;
        }
        if let Some(idx) = clicked {
            self.selected = idx;
            self.menu_note = None;
            self.main_menu_open = false;
        }
        if let Some(idx) = double {
            if let Some(item) = self.result_at(idx) {
                self.selected = idx;
                self.copy(ctx, &item, None, true);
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
    }
    fn batch_list(&mut self, ui: &mut Ui) {
        let total = self.results.len();
        // Count only selected rows that are actually in the current result set.
        // The old `selected == total` compared a set that may still hold ids from
        // another filter, which flipped the "全选" checkbox at random.
        let selected = self
            .results
            .iter()
            .filter(|slot| {
                self.items
                    .get(**slot)
                    .is_some_and(|b| self.batch_ids.contains(&b.id))
            })
            .count();
        let all = total > 0 && selected == total;
        let mut checked = all;
        if ui
            .checkbox(&mut checked, format!("全选  ·  已选 {selected} 条"))
            .changed()
        {
            if checked {
                let ids: Vec<String> = self
                    .results
                    .iter()
                    .filter_map(|slot| self.items.get(*slot))
                    .map(|item| item.id.clone())
                    .collect();
                self.batch_ids.extend(ids);
            } else {
                for slot in &self.results {
                    if let Some(b) = self.items.get(*slot) {
                        self.batch_ids.remove(&b.id);
                    }
                }
            }
        }
        ui.separator();
        // Titles for the batch checklist come from the same bounded body cache
        // as the main list (only the current page is resident). Rows outside
        // that page show their remark/id until the page changes; this avoids
        // reading every body of a 16k library while the checklist is open.
        //
        // The rows are virtualised with `show_rows` like the sidebar: building
        // one Frame + checkbox + labels for every result meant ~16k widget
        // layouts per frame on a real library, which froze the checklist.
        // Row data (id/kind/remark) is borrowed per visible row instead of being
        // cloned for the whole result set on every frame.
        let page_start = (self.page.saturating_sub(1)) * view::PAGE;
        let page_end = (page_start + view::PAGE).min(total);
        let results = &self.results;
        let items = &self.items;
        let bodies = &self.bodies;
        let batch_ids = &self.batch_ids;
        let mut toggled: Option<(String, bool)> = None;
        ScrollArea::vertical()
            .id_salt(BATCH_SCROLL)
            .auto_shrink([false, false])
            .show_rows(ui, BATCH_ROW_HEIGHT, total, |ui, range| {
                for idx in range {
                    let Some(brief) = results.get(idx).and_then(|slot| items.get(*slot)) else {
                        continue;
                    };
                    let id = brief.id.as_str();
                    let remark = brief.remark.as_str();
                    let title = if brief.kind == "image" {
                        if remark.is_empty() {
                            "（无备注图片）".to_string()
                        } else {
                            remark.to_string()
                        }
                    } else if (page_start..page_end).contains(&idx) {
                        let body = bodies.get(id).map(String::as_str).unwrap_or("");
                        normalize_capture(&body.chars().take(180).collect::<String>())
                    } else if remark.is_empty() {
                        "（正文按需载入）".to_string()
                    } else {
                        remark.to_string()
                    };
                    let mut on = batch_ids.contains(id);
                    // One fixed-height line per row: `show_rows` relies on a
                    // constant height, and a second wrapped label made rows
                    // taller than the stride (overlapping/mis-clicked rows).
                    let line = format!(
                        "{:>3}. {}",
                        idx + 1,
                        view::truncate_chars(&title.replace('\n', "  "), 95)
                    );
                    ui.allocate_ui_with_layout(
                        Vec2::new(ui.available_width(), BATCH_ROW_HEIGHT),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            if ui.checkbox(&mut on, "").changed() {
                                toggled = Some((id.to_string(), on));
                            }
                            // `truncate` keeps the row on one line: a wrapped
                            // label would grow past BATCH_ROW_HEIGHT and the
                            // virtualised rows would no longer line up.
                            ui.add(egui::Label::new(RichText::new(line).size(13.5)).truncate());
                        },
                    );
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
        let (rect, _) = ui.allocate_exact_size(ui.available_size(), egui::Sense::hover());
        let painter = ui.painter_at(rect);
        let cx = rect.center().x;
        let has = !self.results.is_empty() && self.view == ViewMode::Normal && !self.batch;
        let batch_enabled = self.batch || self.results.len() >= 2;
        // The rail used to place its buttons at fixed offsets from the top, so
        // shrinking the window (min inner height is 540) pushed 编辑/删除/批量
        // below the clip rect where they were neither drawn nor clickable.
        // Anchor the primary actions to the top and the rest to the bottom so
        // every button stays reachable at every allowed height.
        let buttons = [
            ("send", rect.top() + 33.0, has, true),
            ("copy", rect.top() + 98.0, has, false),
            ("add", rect.bottom() - 158.0, true, true),
            ("edit", rect.bottom() - 93.0, has, false),
            ("delete", rect.bottom() - 28.0, has, false),
            ("batch", rect.top() + 163.0, batch_enabled, false),
        ];
        let mut action: Option<&'static str> = None;
        for (kind, cy, enabled, primary) in buttons {
            let center = egui::pos2(cx, cy);
            let hit = egui::Rect::from_center_size(center, Vec2::splat(46.0));
            let resp = ui
                .interact(
                    hit,
                    ui.id().with(("kuaite-rail", kind)),
                    egui::Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if enabled || (kind == "batch" && self.batch) {
                painter.circle_filled(
                    center + Vec2::new(0.0, 1.5),
                    23.0,
                    Color32::from_black_alpha(14),
                );
                painter.circle_filled(
                    center + Vec2::new(0.0, 1.0),
                    22.0,
                    Color32::from_black_alpha(18),
                );
            }
            let batch_active = kind == "batch" && self.batch;
            let is_primary = primary || batch_active;
            let fill = if is_primary {
                if enabled || batch_active {
                    p.accent
                } else {
                    p.accent.gamma_multiply(0.45)
                }
            } else if resp.hovered() && enabled {
                p.tag_hover
            } else {
                p.rail
            };
            painter.circle_filled(center, 21.5, fill);
            let icon = if is_primary {
                p.on_accent
            } else if enabled {
                if self.dark {
                    Color32::from_rgb(232, 232, 232)
                } else {
                    Color32::from_rgb(29, 29, 29)
                }
            } else if self.dark {
                Color32::from_rgb(96, 97, 100)
            } else {
                Color32::from_rgb(151, 151, 155)
            };
            paint_action_icon(&painter, kind, center, 43.0, icon);
            if resp.clicked() && (enabled || batch_active) {
                action = Some(kind);
            }
        }
        if let Some(kind) = action {
            match kind {
                "send" => {
                    if let Some(item) = self.selected_item() {
                        self.copy(ctx, &item, None, true);
                    }
                }
                "copy" => {
                    if let Some(item) = self.selected_item() {
                        self.copy(ctx, &item, None, false);
                    }
                }
                "add" => {
                    self.open_new();
                    self.main_menu_open = false;
                }
                "edit" => {
                    if let Some(id) = self.selected_item().map(|i| i.id.clone()) {
                        self.open_edit(&id);
                    }
                }
                "delete" => {
                    if let Some(id) = self.selected_item().map(|i| i.id.clone()) {
                        self.delete_confirm(vec![id]);
                    }
                }
                "batch" => {
                    self.batch = !self.batch;
                    self.batch_ids.clear();
                    self.menu_note = None;
                    self.menu_tag = None;
                    self.main_menu_open = false;
                    self.scroll_to_selected = false;
                }
                _ => {}
            }
        }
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
    /// NOTE tombstones when `tags == false`, tag tombstones when `true`.
    /// The old version ignored the flag and returned the sum, so both rows of
    /// the panel always showed the same (wrong) number.
    fn deleted_count(&self, tags: bool) -> usize {
        self.engine
            .as_ref()
            .and_then(|e| e.tombstone_counts().ok())
            .map_or(0, |(notes, tags_)| if tags { tags_ } else { notes })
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
        let mut create_tag: Option<String> = None;
        let form_key = self.form_key;
        {
            let Some(form) = self.form.as_mut() else {
                return;
            };
            let tag_resp = Frame::new()
                .fill(p.card)
                .stroke(Stroke::new(1.0_f32, p.line))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(Margin::symmetric(12, 20))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for code in &form.selected_tags {
                            let b = view::chip(
                                ui,
                                &format!(
                                    "{}  ×",
                                    names.get(code).map(String::as_str).unwrap_or(code.as_str())
                                ),
                                p.muted,
                            )
                            .on_hover_text("点击移除标签");
                            if b.clicked() {
                                remove_tag = Some(code.clone());
                            }
                        }
                        ui.add(
                            TextEdit::singleline(&mut form.tag_query)
                                .id_salt(("edit-tags", form_key))
                                .frame(false)
                                .font(view::font(15.0))
                                .hint_text("标签（可直接在 uTools 中搜索使用）")
                                .desired_width(ui.available_width().max(180.0)),
                        )
                    })
                })
                .inner
                .inner;
            let filter = form.tag_query.to_lowercase();
            let candidates: Vec<&Tag> = options
                .iter()
                .filter(|t| {
                    !form.selected_tags.contains(&t.code)
                        && !filter.is_empty()
                        && t.name.to_lowercase().contains(&filter)
                })
                .take(8)
                .collect();
            if tag_resp.changed() {}
            let entered = tag_resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if entered {
                commit_tag_draft(form, &options, &names, &mut create_tag);
                tag_resp.request_focus();
            }
            if !filter.is_empty() && !candidates.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    for t in candidates {
                        if view::chip(ui, &t.name, p.muted).clicked() {
                            form.selected_tags.push(t.code.clone());
                            form.tag_query.clear();
                        }
                    }
                });
            }
            ui.add_space(26.0);
            let content_id = egui::Id::new(("kuaite-edit-content", form_key));
            // The save chord belongs to the whole dialog. It used to be checked
            // inside the text branch only, so Ctrl+S did nothing while an image
            // record was open even though the button promised "保存 Ctrl+S".
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::S)) {
                save = true;
            }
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
                // Original form: the content box takes the remaining dialog
                // height (up to 300px), with the footer inside it. Leave room
                // for the tag row, remark, save buttons and modal margins so
                // a small window never clips the top of the dialog.
                let h = (ctx.screen_rect().height() - 477.0).clamp(150.0, 300.0);
                Frame::new()
                    .fill(p.card)
                    .stroke(Stroke::new(1.5_f32, p.accent))
                    .corner_radius(CornerRadius::same(5))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        // The original plugin keeps the content box at a fixed
                        // height and scrolls inside it. A bare multiline
                        // TextEdit instead grows to the full body height, so a
                        // long note pushed the footer and the top of the dialog
                        // off-screen. Cap the editor with a vertical ScrollArea
                        // so only the text scrolls.
                        let out = ScrollArea::vertical()
                            .id_salt(("kuaite-edit-content-scroll", form_key))
                            .max_height(h)
                            .drag_to_scroll(false)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                TextEdit::multiline(&mut form.content)
                                    .id(content_id)
                                    .hint_text("内容")
                                    .frame(false)
                                    .lock_focus(true)
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(8)
                                    .min_size(Vec2::new(0.0, h))
                                    .margin(Margin::symmetric(12, 10))
                                    .show(ui)
                            })
                            .inner;
                        if form.focus_pending {
                            out.response.request_focus();
                            form.focus_pending = false;
                        }
                        if out.response.changed() {}
                        if out.response.has_focus()
                            && ctx.input(|i| {
                                i.key_pressed(Key::Tab) && !i.modifiers.ctrl && !i.modifiers.alt
                            })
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
                                state.cursor.set_char_range(Some(
                                    egui::text_selection::CCursorRange::one(cursor),
                                ));
                                state.store(ctx, out.response.id);
                                out.response.request_focus();
                            }
                            ctx.input_mut(|i| {
                                i.consume_key(egui::Modifiers::NONE, Key::Tab);
                            });
                        }
                        // Original form: dashed divider above the footer, inside
                        // the bordered content box, so the body scrolls above
                        // it.
                        let (sep_rect, _) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), 1.0),
                            egui::Sense::hover(),
                        );
                        let sep_y = sep_rect.center().y;
                        let mut x = sep_rect.left();
                        while x < sep_rect.right() {
                            let x2 = (x + 3.0).min(sep_rect.right());
                            ui.painter().line_segment(
                                [egui::pos2(x, sep_y), egui::pos2(x2, sep_y)],
                                Stroke::new(1.0_f32, p.line),
                            );
                            x += 5.0;
                        }
                        ui.add_space(4.0);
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
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let lang_title = LANGS
                                    .iter()
                                    .find(|(k, _)| *k == form.code_lang)
                                    .map_or("内容若为代码 — 选择编程语言", |(_, v)| *v);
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
                                            ScrollArea::vertical().max_height(260.0).show(
                                                ui,
                                                |ui| {
                                                    if ui
                                                        .selectable_label(
                                                            form.code_lang.is_empty(),
                                                            "无 / 纯文本",
                                                        )
                                                        .clicked()
                                                    {
                                                        form.code_lang.clear();
                                                        form.lang_menu = false;
                                                    }
                                                    for (key, name) in languages {
                                                        if ui
                                                            .selectable_label(
                                                                form.code_lang == *key,
                                                                *name,
                                                            )
                                                            .clicked()
                                                        {
                                                            form.code_lang = key.to_string();
                                                            form.lang_menu = false;
                                                        }
                                                    }
                                                },
                                            );
                                        });
                                }
                            });
                        });
                    });
            }
            ui.add_space(26.0);
            let remark_id = egui::Id::new(("kuaite-edit-remark", form_key));
            if ui
                .add(
                    TextEdit::singleline(&mut form.remark)
                        .id(remark_id)
                        .hint_text("备注（可选）")
                        .desired_width(f32::INFINITY)
                        .margin(Margin::symmetric(12, 8))
                        .min_size(Vec2::new(0.0, 58.0)),
                )
                .changed()
            {}
            ui.add_space(26.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let can_save = !form.content.is_empty() || form.image.is_some();
                if ui
                    .add_enabled(
                        can_save,
                        egui::Button::new(RichText::new("保存  Ctrl+S").color(p.on_accent))
                            .fill(p.accent)
                            .corner_radius(CornerRadius::same(7))
                            .min_size(Vec2::new(150.0, 42.0)),
                    )
                    .clicked()
                {
                    save = true;
                }
                if ui
                    .add(egui::Button::new("取消").min_size(Vec2::new(86.0, 42.0)))
                    .clicked()
                {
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
        // The Save button and Ctrl+S are only known after the tag field has been
        // drawn above, so a label typed and then saved (instead of confirmed
        // with Enter) has to be committed here as well. Previously this ran
        // before `save` was set, so "type a label, click Save" silently dropped
        // the draft tag.
        if save {
            if let Some(form) = self.form.as_mut() {
                if !form.tag_query.trim().is_empty() {
                    commit_tag_draft(form, &options, &names, &mut create_tag);
                }
            }
        }
        // A failed tag creation must not fall through to saving the note
        // without that tag: the dialog stays open with the typed draft intact.
        let mut tag_failed = false;
        if let Some(name) = create_tag {
            let created = self.engine.as_ref().map(|e| e.add_tag(&name));
            match created {
                Some(Ok(tag)) => {
                    if let Some(form) = self.form.as_mut() {
                        form.selected_tags.push(tag.code.clone());
                        form.tag_query.clear();
                    }
                    self.refresh();
                }
                Some(Err(err)) => {
                    tag_failed = true;
                    self.error("创建标签失败", err);
                }
                None => {
                    tag_failed = true;
                    self.toast(ToastKind::Error, "本地资料库不可用，无法创建标签");
                }
            }
        }
        if pick_file {
            self.choose_file(ctx);
        }
        if capture {
            self.capture(ctx);
        }
        if cancel && self.dialog == Some(Dialog::Note) {
            // If a screenshot was pending, the window is hidden; restore it
            // immediately so cancelling never leaves the app invisible.
            let had_capture = self.capture_at.take().is_some();
            if had_capture && !self.window_visible {
                self.show_main_window(ctx);
            }
            self.dialog = None;
            self.form = None;
            ctx.memory_mut(|m| m.request_focus(egui::Id::new(SEARCH_ID)));
        }
        if save && !tag_failed {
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
    fn apply_hotkey(&mut self, slot: usize, label: &str) {
        let Some(chord) = crate::hotkeys::parse(label) else {
            self.hotkey_message = Some("快捷键格式无效".into());
            return;
        };
        if !chord.ctrl && !chord.alt && !chord.shift {
            self.hotkey_message = Some("请同时按住 Ctrl、Alt 或 Shift".into());
            return;
        }
        let other = if slot == 0 {
            self.settings.hotkey_add.as_str()
        } else {
            self.settings.hotkey.as_str()
        };
        if crate::hotkeys::parse(other) == Some(chord) {
            self.hotkey_message = Some("两个全局快捷键不能相同".into());
            return;
        }
        match self.hotkey.register(slot, label) {
            Ok(()) => {
                self.hotkey_saved[slot] = true;
                if slot == 0 {
                    self.settings.hotkey = label.to_string();
                } else {
                    self.settings.hotkey_add = label.to_string();
                }
                self.save_settings();
                self.hotkey_message = Some(format!("已保存并生效：{label}"));
                self.toast(ToastKind::Success, format!("快捷键已更新为 {label}"));
            }
            Err(e) => {
                // Only the rollback case keeps a working chord. Any other error
                // means this slot may now have no registered hotkey at all, yet
                // the row kept showing "● 已生效" because the flag remained true.
                self.hotkey_saved[slot] = e.to_string().contains("已恢复原热键");
                self.hotkey_message = Some(format!("{e}"));
                self.toast(ToastKind::Warning, format!("{e}"));
            }
        }
    }
    fn reset_hotkeys(&mut self) {
        let old_search = self.settings.hotkey.clone();
        let old_add = self.settings.hotkey_add.clone();
        let ok_search = self
            .hotkey
            .register(0, crate::hotkeys::DEFAULT_SEARCH_HOTKEY)
            .is_ok();
        let ok_add = ok_search
            && self
                .hotkey
                .register(1, crate::hotkeys::DEFAULT_ADD_HOTKEY)
                .is_ok();
        if ok_search && ok_add {
            self.settings.hotkey = crate::hotkeys::DEFAULT_SEARCH_HOTKEY.into();
            self.settings.hotkey_add = crate::hotkeys::DEFAULT_ADD_HOTKEY.into();
            self.hotkey_saved = [true, true];
            self.save_settings();
            self.hotkey_message = Some("已恢复默认快捷键".into());
            self.toast(ToastKind::Success, "已恢复默认快捷键");
        } else {
            if old_search != crate::hotkeys::DEFAULT_SEARCH_HOTKEY {
                let _ = self.hotkey.register(0, &old_search);
            }
            if old_add != crate::hotkeys::DEFAULT_ADD_HOTKEY {
                let _ = self.hotkey.register(1, &old_add);
            }
            self.hotkey_message = Some("默认快捷键被其他程序占用，未恢复；原有设置保持不变".into());
            self.toast(ToastKind::Warning, "无法恢复默认快捷键，原设置保留");
        }
    }
    fn hotkey_setting_row(&mut self, ui: &mut Ui, slot: usize, title: &str, desc: &str) {
        let p = view::palette(self.dark);
        let value = if slot == 0 {
            self.settings.hotkey.clone()
        } else {
            self.settings.hotkey_add.clone()
        };
        let capturing = self.hotkey_capture == Some(slot);
        let active = self.hotkey_saved[slot];
        let mut clicked = false;
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new(title).size(14.0).strong().color(p.text));
                ui.label(RichText::new(desc).size(12.0).color(p.muted));
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = if capturing {
                    "请按下快捷键…"
                } else {
                    value.as_str()
                };
                let button =
                    egui::Button::new(RichText::new(label).size(13.0).color(if capturing {
                        p.on_accent
                    } else {
                        p.text
                    }))
                    .fill(if capturing { p.accent } else { p.input })
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(7))
                    .min_size(Vec2::new(164.0, 34.0));
                if ui
                    .add(button)
                    .on_hover_text("点击后直接按下新快捷键；Esc 取消")
                    .clicked()
                {
                    clicked = true;
                }
                let dot_color = if active {
                    p.success
                } else {
                    Color32::from_rgb(237, 108, 2)
                };
                ui.label(
                    RichText::new(if active {
                        "● 已生效"
                    } else {
                        "● 未生效"
                    })
                    .size(11.5)
                    .color(dot_color),
                );
            });
        });
        if clicked {
            self.hotkey_capture = if capturing { None } else { Some(slot) };
            self.hotkey_message = None;
        }
    }
    /// Dedicated settings sheet. It is opened by the titlebar menu, the tray
    /// menu, the avatar in the search overlay and the old sidebar status entry.
    fn settings_dialog(&mut self, ctx: &egui::Context) {
        let p = view::palette(self.dark);
        // ---- shortcut recording -------------------------------------------------
        if let Some(slot) = self.hotkey_capture {
            let events = ctx.input(|i| i.events.clone());
            for event in events {
                if let egui::Event::Key {
                    key,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } = event
                {
                    if key == Key::Escape && !modifiers.ctrl && !modifiers.alt && !modifiers.shift {
                        self.hotkey_capture = None;
                        self.hotkey_message = Some("已取消快捷键录入".into());
                        break;
                    }
                    if let Some(name) = hotkey_key_name(key) {
                        if !modifiers.ctrl && !modifiers.alt && !modifiers.shift {
                            self.hotkey_message =
                                Some("请同时按住 Ctrl、Alt 或 Shift 再按主键".into());
                            continue;
                        }
                        let mut parts: Vec<&str> = Vec::new();
                        if modifiers.ctrl {
                            parts.push("Ctrl");
                        }
                        if modifiers.alt {
                            parts.push("Alt");
                        }
                        if modifiers.shift {
                            parts.push("Shift");
                        }
                        parts.push(name);
                        let label = parts.join("+");
                        self.hotkey_capture = None;
                        self.apply_hotkey(slot, &label);
                        break;
                    }
                }
            }
        }
        let screen = ctx.screen_rect();
        let width = (screen.width() - 80.0).clamp(360.0, 640.0);
        let body_max = (screen.height() - 190.0).max(220.0);
        let mut close = false;
        let mut reset = false;
        let mut open_dir = false;
        let mut import = false;
        let mut export_json = false;
        let mut export_sqlite = false;
        egui::Modal::new(egui::Id::new("kuaite-settings-dialog"))
            .frame(
                Frame::new()
                    .fill(p.card)
                    .stroke(Stroke::new(1.0_f32, p.line))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::ZERO),
            )
            .show(ctx, |ui| {
                ui.set_width(width);
                Frame::new()
                    .inner_margin(Margin::symmetric(24, 18))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(RichText::new("设置").size(21.0).strong().color(p.text));
                                ui.label(
                                    RichText::new("KuaiTie · 快捷键、粘贴与后台运行")
                                        .size(12.0)
                                        .color(p.muted),
                                );
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let x = ui.add(
                                    egui::Button::new(RichText::new("×").size(22.0).color(p.muted))
                                        .frame(false)
                                        .min_size(Vec2::splat(30.0)),
                                );
                                if x.on_hover_text("关闭设置").clicked() {
                                    close = true;
                                }
                            });
                        });
                    });
                ui.separator();
                ScrollArea::vertical()
                    .id_salt("kuaite-settings-scroll")
                    .max_height(body_max)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        Frame::new()
                            .inner_margin(Margin::symmetric(24, 12))
                            .show(ui, |ui| {
                                ui.set_width((width - 48.0).max(220.0));
                                settings_heading(ui, "快捷键", p);
                                self.hotkey_setting_row(
                                    ui,
                                    0,
                                    "快速搜索",
                                    "在任何窗口唤出标签搜索浮层；再按一次隐藏。",
                                );
                                ui.add_space(8.0);
                                self.hotkey_setting_row(
                                    ui,
                                    1,
                                    "添加记录",
                                    "直接打开新增记录表单，并自动聚焦内容输入框。",
                                );
                                ui.add_space(8.0);
                                ui.horizontal_wrapped(|ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(RichText::new("恢复默认快捷键").size(12.5))
                                                .fill(p.input)
                                                .stroke(Stroke::NONE)
                                                .corner_radius(CornerRadius::same(6)),
                                        )
                                        .clicked()
                                    {
                                        reset = true;
                                    }
                                    if let Some(message) = &self.hotkey_message {
                                        let color = if message.starts_with("已") {
                                            p.success
                                        } else {
                                            Color32::from_rgb(220, 112, 20)
                                        };
                                        ui.label(
                                            RichText::new(message).size(12.0).color(color),
                                        );
                                    }
                                });
                                ui.label(
                                    RichText::new("点击右侧快捷键后直接按下新组合。支持 Ctrl / Alt / Shift 加字母、数字、F1–F12 或 Space；两个热键不能相同。")
                                        .size(11.5)
                                        .color(p.muted),
                                );

                                ui.add_space(14.0);
                                ui.separator();
                                ui.add_space(12.0);
                                settings_heading(ui, "粘贴", p);
                                let mut paste_changed = false;
                                paste_changed |= setting_toggle_row(
                                    ui,
                                    p,
                                    "复制后隐藏窗口",
                                    "复制或粘贴后窗口缩回托盘，回到之前使用的应用。",
                                    &mut self.settings.hide_on_copy,
                                );
                                ui.add_space(8.0);
                                paste_changed |= setting_toggle_row(
                                    ui,
                                    p,
                                    "复制后自动粘贴",
                                    "确认写入剪贴板后发送 Ctrl+V。需要粘贴时会自动隐藏 KuaiTie 以回到目标窗口。",
                                    &mut self.settings.auto_paste,
                                );
                                if paste_changed {
                                    self.save_settings();
                                }

                                ui.add_space(14.0);
                                ui.separator();
                                ui.add_space(12.0);
                                settings_heading(ui, "后台运行", p);
                                let mut tray_changed = false;
                                tray_changed |= setting_toggle_row(
                                    ui,
                                    p,
                                    "关闭窗口后常驻托盘",
                                    "点击关闭、Alt+F4 或 Esc 只隐藏主窗口；全局热键与托盘菜单继续在后台工作。",
                                    &mut self.settings.close_to_tray,
                                );
                                if tray_changed {
                                    self.save_settings();
                                }
                                if self.tray_available {
                                    ui.label(
                                        RichText::new("托盘图标：左键打开主界面，右键可快速搜索、添加记录或彻底退出。托盘菜单的「退出 KuaiTie」会结束后台进程。")
                                            .size(11.5)
                                            .color(p.muted),
                                    );
                                } else {
                                    ui.label(
                                        RichText::new(format!(
                                            "系统托盘不可用：{}。关闭窗口仍会退出。",
                                            self.tray_error.as_deref().unwrap_or("未知原因")
                                        ))
                                        .size(12.0)
                                        .color(view::ERROR),
                                    );
                                }

                                ui.add_space(14.0);
                                ui.separator();
                                ui.add_space(12.0);
                                settings_heading(ui, "外观", p);
                                let current = self.preferred_theme;
                                let mut chosen: Option<Option<bool>> = None;
                                ui.horizontal(|ui| {
                                    for (label, value) in [
                                        ("跟随系统", None),
                                        ("浅色", Some(false)),
                                        ("深色", Some(true)),
                                    ] {
                                        let active = current == value;
                                        let b = egui::Button::new(
                                            RichText::new(label)
                                                .size(12.5)
                                                .color(if active { p.on_accent } else { p.text }),
                                        )
                                        .fill(if active { p.accent } else { p.input })
                                        .stroke(Stroke::NONE)
                                        .corner_radius(CornerRadius::same(7))
                                        .min_size(Vec2::new(86.0, 32.0));
                                        if ui.add(b).clicked() {
                                            chosen = Some(value);
                                        }
                                    }
                                });
                                if let Some(value) = chosen {
                                    if value != current {
                                        self.preferred_theme = value;
                                        self.settings.dark = value;
                                        // Force the next frame to re-evaluate the
                                        // system theme when switching back to
                                        // "follow system" (value == None).
                                        if value.is_none() {
                                            self.last_theme = None;
                                        }
                                        self.save_settings();
                                    }
                                }

                                ui.add_space(14.0);
                                ui.separator();
                                ui.add_space(12.0);
                                settings_heading(ui, "数据与备份", p);
                                ui.label(
                                    RichText::new(format!("本地数据目录：{}", self.data_root.display()))
                                        .size(12.0)
                                        .color(p.muted),
                                );
                                if let Some(warning) = self.storage_warning.clone() {
                                    ui.label(
                                        RichText::new(warning)
                                            .size(12.0)
                                            .color(view::ERROR),
                                    );
                                }
                                ui.add_space(4.0);
                                ui.horizontal_wrapped(|ui| {
                                    let data_button = |ui: &mut Ui, label: &str| -> bool {
                                        ui.add(
                                            egui::Button::new(RichText::new(label).size(12.0))
                                                .fill(p.input)
                                                .stroke(Stroke::NONE)
                                                .corner_radius(CornerRadius::same(6)),
                                        )
                                        .clicked()
                                    };
                                    if data_button(ui, "打开数据目录") {
                                        open_dir = true;
                                    }
                                    if data_button(ui, "导入备份…") {
                                        import = true;
                                    }
                                    if data_button(ui, "导出 JSON") {
                                        export_json = true;
                                    }
                                    if data_button(ui, "导出 SQLite") {
                                        export_sqlite = true;
                                    }
                                });
                                ui.label(
                                    RichText::new("所有记录、标签和设置只保存在本机，不使用网络或账号。")
                                        .size(11.5)
                                        .color(p.muted),
                                );
                                ui.add_space(8.0);
                                if ui
                                    .add(
                                        egui::Button::new(RichText::new("关闭").size(13.0).color(p.on_accent))
                                            .fill(p.accent)
                                            .stroke(Stroke::NONE)
                                            .corner_radius(CornerRadius::same(7))
                                            .min_size(Vec2::new(84.0, 34.0)),
                                    )
                                    .clicked()
                                {
                                    close = true;
                                }
                            });
                    });
            });
        if reset {
            self.reset_hotkeys();
        }
        if close {
            self.dialog = None;
            self.hotkey_capture = None;
        }
        if open_dir {
            let root = self.data_root.clone();
            let _ = std::fs::create_dir_all(&root);
            let _ = std::process::Command::new("explorer.exe")
                .arg(&root)
                .spawn();
        }
        if import {
            self.dialog = None;
            self.hotkey_capture = None;
            let picked = rfd::FileDialog::new()
                .add_filter("KuaiTie / uTools JSON 备份", &["json"])
                .set_title("选择备份 JSON")
                .pick_file();
            if let Some(path) = picked {
                self.start_import(path);
            }
        }
        if export_json || export_sqlite {
            self.dialog = None;
            self.hotkey_capture = None;
            self.export_with_dialog(export_json);
        }
    }
    fn help_dialog(&mut self, ctx: &egui::Context) {
        let p = view::palette(self.dark);
        let mut close = false;
        let mut open_settings = false;
        Self::modal_shell(ctx, "kuaite-help-dialog", "使用说明", 600.0, p, |ui| {
            ScrollArea::vertical()
                .id_salt("kuaite-help-scroll")
                .max_height((ctx.screen_rect().height() - 230.0).max(220.0))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    settings_heading(ui, "主界面", p);
                    for line in [
                        "Enter / 双击 / 蓝色发送按钮：复制选中记录并自动粘贴。",
                        "Ctrl+C 或灰色复制按钮：只复制；Ctrl+N：新增；Ctrl+E：编辑；Delete：删除。",
                        "↑ ↓ ← → 切换记录；右键记录可置顶、复制、编辑或删除。",
                        "Esc 清除搜索或隐藏窗口；Ctrl+, 打开本说明。",
                    ] {
                        ui.label(RichText::new(line).size(12.5).color(p.text));
                    }
                    ui.add_space(10.0);
                    settings_heading(ui, "标签搜索浮层", p);
                    for line in [
                        "默认 Ctrl+Alt+Space 在任何应用中唤出；再次按下隐藏。",
                        "输入关键词即时筛选标签，匹配文字以橙色标记；↑ ↓ ← → 移动选中项。",
                        "Enter 或单击标签：打开主界面并筛选该标签下的记录。",
                        "「展开 (数量)」显示全部匹配标签；「收起」回到两行网格。",
                        "Esc 先清空关键词，再按一次隐藏浮层。",
                    ] {
                        ui.label(RichText::new(line).size(12.5).color(p.text));
                    }
                    ui.add_space(10.0);
                    settings_heading(ui, "后台常驻与托盘", p);
                    ui.label(RichText::new("关闭主窗口后 KuaiTie 默认驻留系统托盘，全局热键仍然有效。左键托盘图标打开主界面；右键菜单可打开设置、搜索、添加记录或彻底退出。可在设置中关闭常驻，让关闭按钮直接退出。").size(12.5).color(p.text));
                    ui.add_space(10.0);
                    settings_heading(ui, "数据与隐私", p);
                    ui.label(RichText::new("KuaiTie 不登录、不联网、不写入 uTools 数据库。记录、标签和图片保存在本地数据目录；设置文件为 settings.json。备份导入前会自动导出当前资料库。").size(12.5).color(p.muted));
                    ui.label(RichText::new("菜单「从本机 uTools 同步…」会先要求完全退出 uTools，再只读复制并转换其数据；替换 KuaiTie 资料库前也会自动备份当前资料库。").size(12.5).color(p.muted));
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add(egui::Button::new(RichText::new("快捷键与粘贴设置").size(12.5).color(p.on_accent)).fill(p.accent).stroke(Stroke::NONE).corner_radius(CornerRadius::same(7)))
                            .clicked()
                        {
                            open_settings = true;
                        }
                        if ui.button("关闭").clicked() {
                            close = true;
                        }
                    });
                });
        });
        if open_settings {
            self.open_settings_dialog(ctx);
        } else if close {
            self.dialog = None;
        }
    }
    fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(kind) = self.dialog else {
            return;
        };
        let p = view::palette(self.dark);
        let escape_blocked =
            kind == Dialog::Import || (kind == Dialog::Sync && self.utools_sync_active());
        if ctx.input(|i| i.key_pressed(Key::Escape)) && !escape_blocked {
            if kind == Dialog::Settings && self.hotkey_capture.is_some() {
                // The settings sheet consumes Escape to cancel recording.
            } else {
                self.hotkey_capture = None;
                self.dialog = None;
                if kind == Dialog::Sync {
                    self.sync = SyncUi::default();
                }
                if kind == Dialog::Note {
                    // A pending screenshot has hidden the window; cancelling must
                    // bring it straight back instead of waiting for the capture
                    // timer to fire into a dialog that no longer exists.
                    if self.capture_at.take().is_some() && !self.window_visible {
                        self.show_main_window(ctx);
                    }
                    self.form = None;
                    ctx.memory_mut(|m| m.request_focus(egui::Id::new(SEARCH_ID)));
                }
                return;
            }
        }
        match kind {
            Dialog::Settings => self.settings_dialog(ctx),
            Dialog::Help => self.help_dialog(ctx),
            Dialog::Note => {
                let id = egui::Id::new("kuaite-note-dialog");
                let width = (ctx.screen_rect().width() - 52.0).max(320.0);
                egui::Modal::new(id)
                    .area(egui::Modal::default_area(id).anchor(Align2::CENTER_BOTTOM, Vec2::ZERO))
                    .frame(
                        Frame::new()
                            .fill(p.card)
                            .inner_margin(Margin::symmetric(26, 22)),
                    )
                    .show(ctx, |ui| {
                        ui.set_width(width);
                        self.note_dialog(ctx, ui);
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
                        ui.label("将替换当前资料库。导入前会将数据库和图片完整备份到数据目录的 before-import-时间戳 文件夹；如需还原，请退出应用后复制回原位置。原始备份不会被改写。");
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
            Dialog::Sync => self.utools_sync_dialog(ctx, p),
        }
    }
    fn utools_sync_dialog(&mut self, ctx: &egui::Context, p: Palette) {
        let phase = self.sync.phase;
        let mut close = false;
        let mut retry = false;
        Self::modal_shell(
            ctx,
            "kuaite-utools-sync",
            "从本机 uTools 同步（全量覆盖）",
            560.0,
            p,
            |ui| {
                ui.label(
                    RichText::new(
                        "将读取本机 uTools「备忘快贴」的当前数据，并在自动备份 KuaiTie 资料库后全量覆盖。uTools 源数据只读，不会被修改。",
                    )
                    .size(12.5)
                    .color(p.muted),
                );
                ui.add_space(10.0);
                match phase {
                    SyncPhase::Idle => {}
                    SyncPhase::Blocked => {
                        ui.label(RichText::new(&self.sync.label).size(13.0).color(p.text));
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if ui
                                .add(
                                    egui::Button::new(RichText::new("重新检测").color(p.on_accent))
                                        .fill(p.accent),
                                )
                                .clicked()
                            {
                                retry = true;
                            }
                            if ui.button("关闭").clicked() {
                                close = true;
                            }
                        });
                    }
                    SyncPhase::Running => {
                        ui.label(RichText::new(&self.sync.label).size(13.0).color(p.text));
                        ui.add_space(10.0);
                        let (bar, _) =
                            ui.allocate_exact_size(Vec2::new(520.0, 8.0), egui::Sense::hover());
                        let painter = ui.painter();
                        painter.rect_filled(bar, CornerRadius::same(4), p.line);
                        let fraction = self.sync.fraction.clamp(0.0, 1.0);
                        let filled_width = bar.width() * fraction;
                        if filled_width > 0.0 {
                            let filled = egui::Rect::from_min_size(
                                bar.min,
                                Vec2::new(filled_width, bar.height()),
                            );
                            painter.rect_filled(filled, CornerRadius::same(4), p.accent);
                        }
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!("{:.0}%", fraction * 100.0))
                                .size(11.5)
                                .color(p.muted),
                        );
                    }
                    SyncPhase::Done => {
                        if let Some(outcome) = &self.sync.outcome {
                            let counts = &outcome.import.counts;
                            ui.label(
                                RichText::new(
                                    "同步完成，KuaiTie 资料库已全量替换为本机 uTools 当前数据。",
                                )
                                .size(14.0)
                                .strong()
                                .color(p.text),
                            );
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(format!(
                                    "已写入 {} 条记录、{} 个标签、{} 个附件。",
                                    counts.items, counts.tags, counts.attachments
                                ))
                                .size(12.5)
                                .color(p.text),
                            );
                            if let Some(dir) = &outcome.before_import {
                                ui.label(
                                    RichText::new(format!("同步前自动备份：{}", dir.display()))
                                        .size(11.5)
                                        .color(p.muted),
                                );
                            } else {
                                ui.label(
                                    RichText::new("原 KuaiTie 资料库为空，没有生成旧库备份。")
                                        .size(11.5)
                                        .color(p.muted),
                                );
                            }
                            for warning in outcome
                                .source
                                .warnings
                                .iter()
                                .chain(outcome.import.warnings.iter())
                            {
                                ui.label(RichText::new(warning).size(11.5).color(p.muted));
                            }
                            ui.label(
                                RichText::new("uTools 源数据只读，未被修改。")
                                    .size(11.5)
                                    .color(p.muted),
                            );
                        }
                        ui.add_space(12.0);
                        if ui
                            .add(
                                egui::Button::new(RichText::new("关闭").color(p.on_accent))
                                    .fill(p.accent),
                            )
                            .clicked()
                        {
                            close = true;
                        }
                    }
                    SyncPhase::Failed => {
                        ui.label(
                            RichText::new("同步失败")
                                .size(14.0)
                                .strong()
                                .color(view::ERROR),
                        );
                        ui.add_space(6.0);
                        ui.label(RichText::new(&self.sync.label).size(12.5).color(p.text));
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if ui
                                .add(
                                    egui::Button::new(RichText::new("重试").color(p.on_accent))
                                        .fill(p.accent),
                                )
                                .clicked()
                            {
                                retry = true;
                            }
                            if ui.button("关闭").clicked() {
                                close = true;
                            }
                        });
                    }
                }
            },
        );
        if retry {
            self.begin_utools_sync(ctx);
        } else if close {
            self.dialog = None;
            self.sync = SyncUi::default();
        }
    }
    fn tag_menus(&mut self, ctx: &egui::Context) {
        if let Some((code, pos)) = self.menu_tag.clone() {
            let mut close = false;
            let mut edit = false;
            let mut delete = false;
            // "新建标签" and "clicked outside" both used to set `close`, so a
            // click anywhere else on the window opened the new-tag dialog.
            let mut new_tag = false;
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
                            new_tag = true;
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
                self.menu_note = None;
                self.dialog = Some(Dialog::Tag);
            }
            if delete {
                self.delete_tag_confirm(&code);
            }
            if new_tag {
                self.menu_tag = None;
                if self.dialog.is_none() {
                    self.tag_edit = None;
                    self.tag_form = String::new();
                    self.dialog = Some(Dialog::Tag);
                }
            }
            if close {
                self.menu_tag = None;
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
    /// Floating tag search modelled after the supplied 997×335 reference:
    /// large quiet search line, circular avatar, "搜索结果 / 展开 (N)" header
    /// and an eight-column grid of orange bookmark tiles. Collapsed shows two
    /// rows; expanding reveals every matching tag in a virtualised scroller.
    fn quick_view(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = view::palette(self.dark);
        let rect = ui.max_rect();
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::ZERO, p.bg);

        let input_rect = egui::Rect::from_min_size(
            egui::pos2(rect.left() + 18.0, rect.top() + 10.0),
            Vec2::new((rect.width() - 96.0).max(160.0), 48.0),
        );
        let edit = ui.put(
            input_rect,
            TextEdit::singleline(&mut self.quick_query)
                .id(egui::Id::new(QUICK_SEARCH_ID))
                .frame(false)
                .font(view::font(24.0))
                .text_color(p.text)
                .hint_text(RichText::new("搜索标签…").size(20.0).color(p.muted))
                .vertical_align(Align::Center)
                .margin(Margin::ZERO)
                .desired_width(input_rect.width()),
        );
        if self.quick_focus {
            edit.request_focus();
            self.quick_focus = false;
        }
        if edit.changed() {
            self.quick_selected = 0;
            self.quick_dirty = true;
            self.quick_scroll_to_selected = true;
        }

        // Neutral circular account placeholder. KuaiTie has no account or
        // cloud profile; clicking it opens the local settings sheet instead.
        let avatar = egui::Rect::from_center_size(
            egui::pos2(rect.right() - 32.0, rect.top() + 32.0),
            Vec2::splat(40.0),
        );
        let avatar_resp = ui
            .interact(
                avatar,
                ui.id().with("kuaite-quick-avatar"),
                egui::Sense::click(),
            )
            .on_hover_text("设置");
        painter.circle_filled(avatar.center(), 20.0, Color32::from_rgb(246, 246, 248));
        painter.circle_stroke(
            avatar.center(),
            19.5,
            Stroke::new(1.0_f32, Color32::from_rgb(222, 223, 230)),
        );
        let person = Color32::from_rgb(46, 47, 54);
        painter.circle_filled(avatar.center() + Vec2::new(0.0, -4.0), 6.5, person);
        painter.with_clip_rect(avatar).circle_filled(
            avatar.center() + Vec2::new(0.0, 15.0),
            12.0,
            person,
        );
        if avatar_resp.clicked() {
            self.show_full_surface(ctx);
            self.open_settings_dialog(ctx);
            return;
        }

        if self.quick_dirty {
            self.refresh_quick();
        }
        let query = self.quick_query.trim().to_string();
        let total = self.tag_matches.len();
        let heading = if query.is_empty() {
            "全部标签"
        } else {
            "搜索结果"
        };
        painter.text(
            egui::pos2(rect.left() + 16.0, rect.top() + 82.0),
            Align2::LEFT_CENTER,
            heading,
            view::font(15.0),
            p.text,
        );
        let toggle_label = if self.quick_expanded {
            "收起".to_string()
        } else {
            format!("展开 ({total})")
        };
        let toggle_rect = egui::Rect::from_min_max(
            egui::pos2(rect.right() - 260.0, rect.top() + 64.0),
            egui::pos2(rect.right() - 24.0, rect.top() + 96.0),
        );
        let toggle = ui
            .interact(
                toggle_rect,
                ui.id().with("kuaite-quick-expand"),
                egui::Sense::click(),
            )
            .on_hover_text("展开或收起全部匹配标签");
        painter.text(
            egui::pos2(toggle_rect.right(), toggle_rect.center().y),
            Align2::RIGHT_CENTER,
            &toggle_label,
            view::font(15.5),
            if toggle.hovered() { p.text } else { p.muted },
        );
        if toggle.clicked() {
            self.toggle_quick_expanded(ctx);
            ctx.request_repaint();
        }

        let grid_top = rect.top() + 101.0;
        let grid_h = (rect.bottom() - grid_top).max(80.0);
        if total == 0 {
            let message = if query.is_empty() {
                "资料库里还没有标签".to_string()
            } else {
                format!("没有找到包含「{query}」的标签")
            };
            painter.text(
                egui::pos2(rect.center().x, grid_top + 70.0),
                Align2::CENTER_CENTER,
                message,
                view::font(15.0),
                p.muted,
            );
            return;
        }
        let shown = if self.quick_expanded {
            total
        } else {
            total.min(QUICK_VISIBLE_TILES)
        };
        let rows = shown.div_ceil(8);
        let selected = self.quick_selected;
        let scroll_to_selected = self.quick_scroll_to_selected;
        let tags = &self.tags;
        let matches = &self.tag_matches;
        let expanded = self.quick_expanded;
        let selected_bg = if self.dark {
            Color32::from_rgb(68, 69, 73)
        } else {
            Color32::from_rgb(215, 215, 217)
        };
        let hover_bg = if self.dark {
            Color32::from_rgb(57, 58, 61)
        } else {
            Color32::from_rgb(235, 235, 237)
        };
        let highlight = if self.dark {
            Color32::from_rgb(255, 183, 77)
        } else {
            Color32::from_rgb(239, 143, 30)
        };
        let mut chosen: Option<usize> = None;
        let cell_h = 113.0_f32;
        ScrollArea::vertical()
            .id_salt(QUICK_SCROLL)
            .max_height(grid_h)
            .auto_shrink([false, false])
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show_viewport(ui, |ui, viewport| {
                let width = ui.available_width();
                let pad_left = 15.0_f32;
                let cell_w = ((width - pad_left - 12.0) / 8.0).max(64.0);
                let (_, area) = ui.allocate_space(Vec2::new(width, rows as f32 * cell_h));
                let origin = area.min;
                let painter = ui.painter_at(ui.clip_rect());
                let first_row = ((viewport.min.y / cell_h).floor().max(0.0) as usize).min(rows);
                let last_row = (((viewport.max.y / cell_h).ceil() as usize) + 1).min(rows);
                for row in first_row..last_row {
                    for col in 0..8 {
                        let idx = row * 8 + col;
                        if idx >= shown {
                            break;
                        }
                        let Some(&tag_idx) = matches.get(idx) else {
                            continue;
                        };
                        let Some((tag, _)) = tags.get(tag_idx) else {
                            continue;
                        };
                        let cell = egui::Rect::from_min_size(
                            egui::pos2(
                                origin.x + pad_left + col as f32 * cell_w,
                                origin.y + row as f32 * cell_h,
                            ),
                            Vec2::new(cell_w, cell_h),
                        );
                        let resp = ui
                            .interact(
                                cell,
                                ui.id().with(("kuaite-quick-tag", tag.code.as_str())),
                                egui::Sense::click(),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand);
                        if idx == selected {
                            painter.rect_filled(cell, CornerRadius::same(8), selected_bg);
                        } else if resp.hovered() {
                            painter.rect_filled(cell, CornerRadius::same(8), hover_bg);
                        }
                        let icon_rect = egui::Rect::from_center_size(
                            egui::pos2(cell.center().x, cell.top() + 32.5),
                            Vec2::splat(45.0),
                        );
                        view::brand_icon(&painter, icon_rect, true);
                        let name = tag.name.replace(['\r', '\n'], " ");
                        let galley =
                            quick_label_galley(ui, &name, &query, cell_w - 8.0, p.text, highlight);
                        painter.galley(
                            egui::pos2(cell.center().x - galley.size().x / 2.0, cell.top() + 66.0),
                            galley,
                            p.text,
                        );
                        if idx == selected && scroll_to_selected {
                            ui.scroll_to_rect(cell, None);
                        }
                        if resp.clicked() || resp.double_clicked() {
                            chosen = Some(idx);
                        }
                    }
                }
            });
        self.quick_scroll_to_selected = false;
        if let Some(idx) = chosen {
            self.quick_selected = idx;
            if let Some(&tag_idx) = self.tag_matches.get(idx) {
                if let Some((tag, _)) = self.tags.get(tag_idx) {
                    let code = tag.code.clone();
                    self.open_tag_from_quick(ctx, code);
                }
            }
        }
        // Expanded lists keep keyboard selection responsive to wheel scrolling.
        if !expanded && self.quick_selected >= shown {
            self.quick_selected = shown.saturating_sub(1);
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
                    .stroke(Stroke::new(1.0_f32, color))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(16, 10))
                    .show(ui, |ui| {
                        ui.label(RichText::new(&toast.text).size(13.0).color(Color32::WHITE));
                    });
            });
        let remaining = toast.until.saturating_duration_since(Instant::now());
        if !remaining.is_zero() {
            ctx.request_repaint_after(remaining);
        }
    }
    fn overlays(&mut self, ctx: &egui::Context) {
        if let Some(toast) = &self.toast {
            let p = view::palette(self.dark);
            self.toast_overlay(ctx, toast, p);
        }
    }
}

fn mix_color(a: Color32, b: Color32, amount: f32) -> Color32 {
    let t = amount.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| {
        (x as f32 + (y as f32 - x as f32) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

/// Original sidebar selection: opaque green on the left fading to the canvas
/// colour near the right edge.
fn paint_selected_gradient(painter: &egui::Painter, rect: egui::Rect, p: Palette) {
    let steps = 36;
    let extent = rect.width() * 0.90;
    for i in 0..steps {
        let t0 = i as f32 / steps as f32;
        let t1 = (i + 1) as f32 / steps as f32;
        let alpha = (1.0 - (t0 + t1) * 0.5 * 0.90).clamp(0.0, 1.0);
        let color = mix_color(p.bg, p.success, alpha);
        let piece = egui::Rect::from_min_max(
            egui::pos2(rect.left() + extent * t0, rect.top()),
            egui::pos2(rect.left() + extent * t1 + 0.7, rect.bottom()),
        );
        painter.rect_filled(piece, CornerRadius::ZERO, color);
    }
}

/// Conservative wrapped-line estimate for a tag label. Predictions round up
/// slightly (wrap width 178, lines 21px) so the real galley always fits in the
/// virtualised row and never overlaps its neighbour.
fn sidebar_row_height(name: &str, max_width: f32) -> f32 {
    let size = 13.0_f32;
    let mut lines = 1usize;
    let mut used = 0.0_f32;
    for ch in name.chars() {
        if ch == '\n' || ch == '\r' {
            lines += 1;
            used = 0.0;
            continue;
        }
        let w = if ch == ' ' {
            size * 0.34
        } else if ch.is_ascii() {
            size * 0.60
        } else {
            size
        };
        if used > 0.0 && used + w > max_width {
            lines += 1;
            used = 0.0;
        }
        used += w;
    }
    lines as f32 * 21.0 + 16.0
}

fn paint_sidebar_special_icon(
    painter: &egui::Painter,
    center: egui::Pos2,
    all: bool,
    color: Color32,
) {
    if all {
        for (dx, dy) in [(-7.0_f32, -7.0_f32), (1.0, -7.0), (-7.0, 1.0), (1.0, 1.0)] {
            let sq = egui::Rect::from_min_size(
                egui::pos2(center.x + dx, center.y + dy),
                Vec2::splat(6.0),
            );
            painter.rect_filled(sq, CornerRadius::same(1), color);
        }
    } else {
        let pts: Vec<egui::Pos2> = [
            (-8.0, -6.0),
            (-1.0, -6.0),
            (8.0, 0.0),
            (-1.0, 6.0),
            (-8.0, 6.0),
            (-8.0, -6.0),
        ]
        .into_iter()
        .map(|(dx, dy)| egui::pos2(center.x + dx, center.y + dy))
        .collect();
        painter.add(egui::Shape::line(pts, Stroke::new(1.7_f32, color)));
        painter.circle_filled(center + Vec2::new(0.5, 0.0), 1.4, color);
    }
}

/// Outline icons for the custom caption buttons. Keeping them as line art
/// avoids relying on emoji fonts (which render inconsistently on Windows).
fn paint_title_icon(
    painter: &egui::Painter,
    kind: &str,
    center: egui::Pos2,
    color: Color32,
    maximized: bool,
) {
    let stroke = Stroke::new(1.6_f32, color);
    let seg = |a: (f32, f32), b: (f32, f32)| {
        painter.line_segment(
            [
                egui::pos2(center.x + a.0, center.y + a.1),
                egui::pos2(center.x + b.0, center.y + b.1),
            ],
            stroke,
        );
    };
    match kind {
        "menu" => {
            for dy in [-5.0_f32, 0.0, 5.0] {
                seg((-7.5, dy), (7.5, dy));
            }
        }
        "min" => seg((-7.5, 0.0), (7.5, 0.0)),
        "max" if maximized => {
            let back = egui::Rect::from_min_max(
                egui::pos2(center.x - 5.0, center.y - 7.5),
                egui::pos2(center.x + 7.5, center.y + 5.0),
            );
            painter.rect_stroke(
                back,
                CornerRadius::same(1),
                stroke,
                egui::StrokeKind::Inside,
            );
            seg((-7.5, -5.0), (5.0, -5.0));
            seg((-7.5, -5.0), (-7.5, 7.5));
            seg((-7.5, 7.5), (5.0, 7.5));
            seg((5.0, 7.5), (5.0, 5.0));
        }
        "max" => {
            let frame = egui::Rect::from_min_max(
                egui::pos2(center.x - 7.5, center.y - 7.5),
                egui::pos2(center.x + 7.5, center.y + 7.5),
            );
            painter.rect_stroke(
                frame,
                CornerRadius::same(1),
                stroke,
                egui::StrokeKind::Inside,
            );
        }
        "close" => {
            seg((-6.0, -6.0), (6.0, 6.0));
            seg((6.0, -6.0), (-6.0, 6.0));
        }
        "pin" => {
            let pts: Vec<egui::Pos2> = [
                (-3.5, -8.5),
                (3.5, -8.5),
                (3.0, -2.0),
                (6.0, 1.0),
                (6.0, 2.5),
                (-6.0, 2.5),
                (-6.0, 1.0),
                (-3.0, -2.0),
                (-3.5, -8.5),
            ]
            .into_iter()
            .map(|(dx, dy)| egui::pos2(center.x + dx, center.y + dy))
            .collect();
            painter.add(egui::Shape::line(pts, Stroke::new(1.5_f32, color)));
            seg((0.0, 2.5), (0.0, 10.0));
        }
        _ => {}
    }
}

/// Material-like action glyphs used on the round rail buttons and the small
/// sidebar footer. `diameter` sets the normalised drawing scale.
fn paint_action_icon(
    painter: &egui::Painter,
    kind: &str,
    center: egui::Pos2,
    diameter: f32,
    color: Color32,
) {
    let s = diameter / 43.0;
    let pt = |x: f32, y: f32| egui::pos2(center.x + x * s, center.y + y * s);
    let stroke = |w: f32| Stroke::new(w * s, color);
    let fill_poly = |points: &[(f32, f32)]| {
        let p = points.iter().map(|&(x, y)| pt(x, y)).collect::<Vec<_>>();
        painter.add(egui::Shape::convex_polygon(p, color, Stroke::NONE));
    };
    match kind {
        "send" => {
            fill_poly(&[(-9.5, -8.5), (10.5, 0.0), (-3.0, 0.0)]);
            fill_poly(&[(-3.0, 0.0), (10.5, 0.0), (-9.5, 8.5)]);
        }
        "add" => {
            painter.line_segment([pt(-8.0, 0.0), pt(8.0, 0.0)], stroke(1.8));
            painter.line_segment([pt(0.0, -8.0), pt(0.0, 8.0)], stroke(1.8));
        }
        "copy" => {
            let back = egui::Rect::from_min_max(pt(-8.5, -8.5), pt(4.5, 5.5));
            let front = egui::Rect::from_min_max(pt(-3.5, -3.5), pt(9.5, 9.5));
            painter.rect_stroke(
                back,
                CornerRadius::same(1),
                stroke(1.8),
                egui::StrokeKind::Inside,
            );
            painter.rect_stroke(
                front,
                CornerRadius::same(1),
                stroke(1.8),
                egui::StrokeKind::Inside,
            );
        }
        "edit" => {
            painter.line_segment([pt(-7.0, 7.0), pt(6.5, -6.5)], stroke(2.9));
            fill_poly(&[(-9.5, 9.5), (-7.0, 3.5), (-3.5, 7.0)]);
        }
        "delete" => {
            painter.line_segment([pt(-7.0, -5.0), pt(7.0, -5.0)], stroke(1.8));
            painter.line_segment([pt(-3.0, -8.0), pt(3.0, -8.0)], stroke(1.8));
            let body = egui::Rect::from_min_max(pt(-5.0, -4.0), pt(5.0, 8.0));
            painter.rect_stroke(
                body,
                CornerRadius::same(1),
                stroke(1.8),
                egui::StrokeKind::Inside,
            );
            painter.line_segment([pt(-2.2, 0.0), pt(2.2, 4.2)], stroke(1.7));
            painter.line_segment([pt(2.2, 0.0), pt(-2.2, 4.2)], stroke(1.7));
        }
        "batch" => {
            let check1 = vec![pt(-9.0, -4.0), pt(-6.0, -1.0), pt(-1.0, -6.5)];
            let check2 = vec![pt(-9.0, 4.0), pt(-6.0, 7.0), pt(-1.0, 1.5)];
            painter.add(egui::Shape::line(check1, stroke(1.8)));
            painter.add(egui::Shape::line(check2, stroke(1.8)));
            painter.line_segment([pt(2.0, -4.0), pt(9.0, -4.0)], stroke(1.8));
            painter.line_segment([pt(2.0, 4.0), pt(9.0, 4.0)], stroke(1.8));
        }
        _ => {}
    }
}

/// One-line, width-clipped tag label with every occurrence of the typed
/// keyword painted in the warm highlight colour.
fn quick_label_galley(
    ui: &Ui,
    text: &str,
    query: &str,
    max_width: f32,
    normal: Color32,
    highlight: Color32,
) -> std::sync::Arc<egui::Galley> {
    let font = view::font(15.0);
    let max_width = max_width.max(24.0);
    let chars: Vec<char> = text.chars().collect();
    let mut end = chars.len();
    let measure = |s: String| -> f32 {
        ui.painter()
            .layout_no_wrap(s, font.clone(), normal)
            .size()
            .x
    };
    if !chars.is_empty() && measure(chars.iter().collect()) > max_width {
        let mut lo = 0usize;
        let mut hi = chars.len();
        while lo < hi {
            let mid = (lo + hi + 1) / 2;
            let mut sample: String = chars[..mid].iter().collect();
            sample.push('…');
            if measure(sample) <= max_width {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        end = lo;
    }
    let mut shown: Vec<char> = chars[..end].to_vec();
    if end < chars.len() {
        shown.push('…');
    }
    let mut marks = vec![false; shown.len()];
    let folded: Vec<char> = shown.iter().map(|c| c.to_ascii_lowercase()).collect();
    for token in query.split_whitespace() {
        let needle: Vec<char> = token.chars().map(|c| c.to_ascii_lowercase()).collect();
        if needle.is_empty() || needle.len() > folded.len() {
            continue;
        }
        for start in 0..=(folded.len() - needle.len()) {
            if folded[start..start + needle.len()] == needle[..] {
                for mark in &mut marks[start..start + needle.len()] {
                    *mark = true;
                }
            }
        }
    }
    let mut job = egui::text::LayoutJob::default();
    let mut start = 0usize;
    while start < shown.len() {
        let mut stop = start + 1;
        while stop < shown.len() && marks[stop] == marks[start] {
            stop += 1;
        }
        let mut fmt = egui::text::TextFormat::default();
        fmt.font_id = font.clone();
        fmt.color = if marks[start] { highlight } else { normal };
        let part: String = shown[start..stop].iter().collect();
        job.append(&part, 0.0, fmt);
        start = stop;
    }
    ui.fonts(|f| f.layout_job(job))
}

fn settings_heading(ui: &mut Ui, title: &str, p: Palette) {
    ui.label(RichText::new(title).size(14.5).strong().color(p.text));
    ui.add_space(3.0);
}

fn setting_toggle_row(ui: &mut Ui, p: Palette, title: &str, desc: &str, value: &mut bool) -> bool {
    let mut changed = false;
    let full_w = ui.available_width().max(180.0);
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            Vec2::new((full_w - 54.0).max(120.0), 0.0),
            Layout::top_down(Align::Min),
            |ui| {
                ui.set_width((full_w - 54.0).max(120.0));
                ui.label(RichText::new(title).size(14.0).strong().color(p.text));
                ui.label(RichText::new(desc).size(12.0).color(p.muted));
            },
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if view::switch(ui, value).changed() {
                changed = true;
            }
        });
    });
    changed
}

/// Map egui's logical key to the name accepted by `hotkeys::parse`.
fn hotkey_key_name(key: Key) -> Option<&'static str> {
    Some(match key {
        Key::A => "A",
        Key::B => "B",
        Key::C => "C",
        Key::D => "D",
        Key::E => "E",
        Key::F => "F",
        Key::G => "G",
        Key::H => "H",
        Key::I => "I",
        Key::J => "J",
        Key::K => "K",
        Key::L => "L",
        Key::M => "M",
        Key::N => "N",
        Key::O => "O",
        Key::P => "P",
        Key::Q => "Q",
        Key::R => "R",
        Key::S => "S",
        Key::T => "T",
        Key::U => "U",
        Key::V => "V",
        Key::W => "W",
        Key::X => "X",
        Key::Y => "Y",
        Key::Z => "Z",
        Key::Num0 => "0",
        Key::Num1 => "1",
        Key::Num2 => "2",
        Key::Num3 => "3",
        Key::Num4 => "4",
        Key::Num5 => "5",
        Key::Num6 => "6",
        Key::Num7 => "7",
        Key::Num8 => "8",
        Key::Num9 => "9",
        Key::Space => "Space",
        Key::F1 => "F1",
        Key::F2 => "F2",
        Key::F3 => "F3",
        Key::F4 => "F4",
        Key::F5 => "F5",
        Key::F6 => "F6",
        Key::F7 => "F7",
        Key::F8 => "F8",
        Key::F9 => "F9",
        Key::F10 => "F10",
        Key::F11 => "F11",
        Key::F12 => "F12",
        _ => return None,
    })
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

/// Clipboard text is prefilled into the note editor; a huge clipboard (a copied
/// log, a JSON dump) would otherwise be laid out by egui on every frame.
const MAX_CLIPBOARD_PREFILL_CHARS: usize = 20_000;
/// The quick palette is a single-line filter, so it takes a much shorter prefix.
const MAX_CLIPBOARD_PREFILL_CHARS_SMALL: usize = 200;

fn clip_clipboard_text(text: Option<String>) -> (String, bool) {
    clip_clipboard_text_at(text, MAX_CLIPBOARD_PREFILL_CHARS)
}

/// Truncate on a char boundary so multi-byte text is never split. Returns the
/// text and whether it had to be shortened.
fn clip_clipboard_text_at(text: Option<String>, limit: usize) -> (String, bool) {
    let Some(text) = text else {
        return (String::new(), false);
    };
    if text.chars().count() <= limit {
        return (text, false);
    }
    (text.chars().take(limit).collect(), true)
}

impl eframe::App for KuaiTie {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        let c = view::palette(self.dark).bg;
        c.to_normalized_gamma_f32()
    }
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        #[cfg(windows)]
        {
            if let Some(hwnd) = crate::platform::window::hwnd_of(frame) {
                crate::platform::window::set_main(hwnd);
            }
        }
        // Poll before the close/hidden early returns: the sync worker keeps
        // running after the window is hidden to the tray and must still be able
        // to deliver its completion report.
        self.poll_utools_sync(ctx);
        // Closing the OS window is intercepted and turned into "hide to tray"
        // unless the user chose Quit or disabled background residence.
        let close_requested = ctx.input(|i| i.viewport().close_requested());
        if close_requested && !self.allow_quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.request_close(ctx);
            return;
        }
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
            // Keep the cached "system theme" in step with the explicit choice.
            // Otherwise switching light → follow-system while the system is
            // dark matched the stale cache, skipped the update, and left the
            // window light until the next restart.
            self.last_theme = Some(dark);
        }
        if self.applied_theme != Some(self.dark) {
            view::theme(ctx, self.dark);
            self.applied_theme = Some(self.dark);
        }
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
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
            {
                let _ = f.write_all(line.as_bytes());
            }
        }
        self.poll_tray(ctx);
        self.poll_hotkey(ctx);
        self.poll_capture(ctx);
        // The custom title-bar minimize button only minimizes the native
        // viewport; unlike close-to-tray it does not change `window_visible`.
        // Do not rebuild or paint the library in either background state. Keep
        // a slow wake-up so restore/hotkey state is picked up even if the
        // backend does not issue an immediate redraw on restore. This used to
        // spin the UI thread at ~15% CPU because eframe 0.31.1 polled for a
        // RedrawRequested event that Windows never delivers to a hidden
        // window; the patched eframe in vendor/eframe paints such windows
        // directly and throttles them instead of busy-looping.
        let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        if !self.window_visible || minimized {
            ctx.request_repaint_after(Duration::from_secs(1));
            return;
        }
        let p = view::palette(self.dark);

        if self.surface == Surface::Quick {
            if self.quick_center_pending {
                let monitor = ctx.input(|i| i.viewport().monitor_size);
                if let Some(m) = monitor {
                    let height = if self.quick_expanded {
                        620.0_f32
                    } else {
                        335.0
                    };
                    #[cfg(windows)]
                    {
                        let hwnd = crate::platform::window::main();
                        if hwnd != 0 {
                            crate::platform::window::place(
                                hwnd,
                                997.0,
                                height,
                                0.16,
                                ctx.pixels_per_point(),
                            );
                        }
                    }
                    #[cfg(not(windows))]
                    {
                        let x = ((m.x - 997.0) * 0.5).max(0.0);
                        let y = ((m.y - height) * 0.16).max(0.0);
                        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(
                            x, y,
                        )));
                    }
                    let _ = m;
                    self.quick_center_pending = false;
                }
            }
            self.quick_keyboard(ctx);
            if self.quick_dirty {
                self.refresh_quick();
            }
            egui::CentralPanel::default()
                .frame(Frame::new().fill(p.bg).inner_margin(Margin::ZERO))
                .show(ctx, |ui| self.quick_view(ctx, ui));
            if let Some(toast) = &self.toast {
                self.toast_overlay(ctx, toast, p);
            }
            return;
        }

        self.load_bodies();
        self.load_textures(ctx);
        self.keyboard(ctx);
        borderless_resize(self, ctx);

        egui::TopBottomPanel::top("kuaite-titlebar")
            .exact_height(80.0)
            .frame(Frame::new().fill(p.bg).inner_margin(Margin::ZERO))
            .show(ctx, |ui| self.titlebar(ctx, ui));

        if !self.batch {
            egui::SidePanel::left("kuaite-sidebar")
                .resizable(false)
                .exact_width(218.0)
                .frame(Frame::new().fill(p.bg).inner_margin(Margin::ZERO))
                .show(ctx, |ui| self.sidebar(ui));
        } else {
            egui::SidePanel::left("kuaite-sidebar-batch")
                .resizable(false)
                .exact_width(218.0)
                .frame(Frame::new().fill(p.bg).inner_margin(Margin::ZERO))
                .show(ctx, |ui| {
                    ui.add_space(16.0);
                    ui.horizontal(|ui| {
                        ui.add_space(16.0);
                        ui.label(RichText::new("批量编辑").size(17.0).strong().color(p.text));
                    });
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.add_space(16.0);
                        ui.label(
                            RichText::new(format!("已选 {} 条记录", self.batch_ids.len()))
                                .size(13.0)
                                .color(p.muted),
                        );
                    });
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        ui.add_space(16.0);
                        if ui
                            .add(
                                egui::Button::new(RichText::new("批量设置标签").color(p.on_accent))
                                    .fill(p.accent)
                                    .corner_radius(CornerRadius::same(7)),
                            )
                            .clicked()
                        {
                            self.batch_form.clear();
                            self.batch_tag_query.clear();
                            self.dialog = Some(Dialog::Batch);
                        }
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.add_space(16.0);
                        if ui.button("全选当前结果").clicked() {
                            for slot in &self.results {
                                if let Some(b) = self.items.get(*slot) {
                                    self.batch_ids.insert(b.id.clone());
                                }
                            }
                        }
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.add_space(16.0);
                        if ui.button("退出批量").clicked() {
                            self.batch = false;
                            self.batch_ids.clear();
                        }
                    });
                });
        }

        egui::SidePanel::right("kuaite-actions")
            .resizable(false)
            .exact_width(92.0)
            .frame(Frame::new().fill(p.bg).inner_margin(Margin::ZERO))
            .show(ctx, |ui| self.right_rail(ctx, ui));

        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg).inner_margin(Margin {
                left: 3,
                right: 33,
                top: 2,
                bottom: 8,
            }))
            .show(ctx, |ui| {
                if let Some(err) = &self.startup_error {
                    view::status_banner(
                        ui,
                        "无法打开本地资料库",
                        &format!("{err}。原始文件没有被修改。请检查目录权限或使用其他数据目录。"),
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
        self.main_menu(ctx);
        self.overlays(ctx);
    }
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Drop the published HWND: the hotkey and tray threads outlive this
        // call briefly, and a recycled handle would target another window.
        #[cfg(windows)]
        crate::platform::window::clear_main();
        self.save_settings();
    }
}

/// Borderless windows have no OS non-client resize border. Keep a narrow hit
/// target on the outer edge and delegate the actual resize to egui.
fn borderless_resize(app: &KuaiTie, ctx: &egui::Context) {
    if app.surface != Surface::Main || ctx.input(|i| i.viewport().maximized.unwrap_or(false)) {
        return;
    }
    let screen = ctx.screen_rect();
    let edge = 7.0;
    let Some(pos) = ctx.input(|i| i.pointer.interact_pos()) else {
        return;
    };
    let west = pos.x <= screen.left() + edge;
    let east = pos.x >= screen.right() - edge;
    let north = pos.y <= screen.top() + edge;
    let south = pos.y >= screen.bottom() - edge;
    let direction = match (north, south, west, east) {
        (true, _, true, _) => Some(egui::viewport::ResizeDirection::NorthWest),
        (true, _, _, true) => Some(egui::viewport::ResizeDirection::NorthEast),
        (_, true, true, _) => Some(egui::viewport::ResizeDirection::SouthWest),
        (_, true, _, true) => Some(egui::viewport::ResizeDirection::SouthEast),
        (true, _, _, _) => Some(egui::viewport::ResizeDirection::North),
        (_, true, _, _) => Some(egui::viewport::ResizeDirection::South),
        (_, _, true, _) => Some(egui::viewport::ResizeDirection::West),
        (_, _, _, true) => Some(egui::viewport::ResizeDirection::East),
        _ => None,
    };
    let Some(direction) = direction else { return };
    let cursor =
        match direction {
            egui::viewport::ResizeDirection::North | egui::viewport::ResizeDirection::South => {
                egui::CursorIcon::ResizeVertical
            }
            egui::viewport::ResizeDirection::East | egui::viewport::ResizeDirection::West => {
                egui::CursorIcon::ResizeHorizontal
            }
            egui::viewport::ResizeDirection::NorthWest
            | egui::viewport::ResizeDirection::SouthEast => egui::CursorIcon::ResizeNwSe,
            egui::viewport::ResizeDirection::NorthEast
            | egui::viewport::ResizeDirection::SouthWest => egui::CursorIcon::ResizeNeSw,
        };
    ctx.set_cursor_icon(cursor);
    if ctx.input(|i| i.pointer.primary_pressed()) {
        ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(direction));
    }
}
