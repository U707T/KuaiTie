//! KuaiTie's headless engine. No window, runtime or network is required.
//! The uTools importer only reads the user's explicit backup files.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(feature = "rusqlite")]
use anyhow::{anyhow, bail, Context, Result};
#[cfg(feature = "rusqlite")]
use rusqlite::{params, Connection, OptionalExtension};
#[cfg(feature = "rusqlite")]
use std::collections::{HashMap, HashSet};
#[cfg(feature = "rusqlite")]
use std::fs;
#[cfg(feature = "rusqlite")]
use std::path::{Component, Path, PathBuf};
#[cfg(feature = "rusqlite")]
use std::sync::atomic::{AtomicU64, Ordering};

/// v3 drops the write-only `fts_items` table (see `migrate`).
pub const SCHEMA_VERSION: i64 = 3;
pub const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
/// Import-time bound for a legacy label; the editor still caps new ones at 60.
pub const MAX_TAG_NAME_CHARS: usize = 512;

/// Only this export shape is importable; KuaiTie's own `--json` snapshot is a
/// different, read-only document.
const BACKUP_FORMAT: &str = "utools-collection-backup";
const BACKUP_VERSION: i64 = 1;
/// The duplicate check compares a Rust-trimmed probe against stored text, so the
/// SQL side has to strip exactly the characters `str::trim` strips: the Unicode
/// `White_Space` set. Listing only the six ASCII blanks let `"abc\u{3000}"` and
/// `"abc"` coexist as two visually identical notes, which the original plugin
/// (a plain `trim()`) would have rejected.
#[cfg(feature = "rusqlite")]
const SQL_TRIM_SET: &str = "\
    char(9)||char(10)||char(11)||char(12)||char(13)||char(32)||char(133)||char(160)||\
    char(5760)||char(8192)||char(8193)||char(8194)||char(8195)||char(8196)||char(8197)||\
    char(8198)||char(8199)||char(8200)||char(8201)||char(8202)||char(8232)||char(8233)||\
    char(8239)||char(8287)||char(12288)";
#[cfg(feature = "rusqlite")]
const WIPE_TABLES: [&str; 8] = [
    "item_tags",
    "tag_pins",
    "usage_log",
    "deleted_items",
    "deleted_tags",
    "tags",
    "attachments",
    "items",
];

pub fn now_ms_public() -> i64 {
    now_ms()
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
pub fn sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}
/// The original tag code is MD5 of its UTF-8 name, enabling lossless migration.
pub fn legacy_tag_code(name: &str) -> String {
    // RFC 1321, sufficient for identifiers; never used for authentication.
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];
    let mut msg = name.as_bytes().to_vec();
    let bits = (msg.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_le_bytes());
    let (mut a0, mut b0, mut c0, mut d0) = (0x67452301u32, 0xefcdab89, 0x98badcfe, 0x10325476);
    for chunk in msg.chunks_exact(64) {
        let m: Vec<u32> = chunk
            .chunks_exact(4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
        let (mut a, mut b, mut c, mut d): (u32, u32, u32, u32) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = if i < 16 {
                ((b & c) | (!b & d), i)
            } else if i < 32 {
                ((d & b) | (!d & c), (5 * i + 1) % 16)
            } else if i < 48 {
                (b ^ c ^ d, (3 * i + 5) % 16)
            } else {
                (c ^ (b | !d), (7 * i) % 16)
            };
            let tmp = d;
            d = c;
            c = b;
            b = b.wrapping_add(
                a.wrapping_add(f)
                    .wrapping_add(K[i])
                    .wrapping_add(m[g])
                    .rotate_left(S[i]),
            );
            a = tmp;
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut bytes = [0u8; 16];
    bytes[..4].copy_from_slice(&a0.to_le_bytes());
    bytes[4..8].copy_from_slice(&b0.to_le_bytes());
    bytes[8..12].copy_from_slice(&c0.to_le_bytes());
    bytes[12..].copy_from_slice(&d0.to_le_bytes());
    hex(&bytes)
}

/// Horizontal (in-line) whitespace: what JavaScript's `\s` accepts minus the
/// line terminators `\n`, `\r`, `\u2028` and `\u2029`. U+FEFF counts as blank
/// here, matching the original plugin's `[^\S\n]` class.
fn is_h_space(c: char) -> bool {
    matches!(
        c,
        ' ' | '\t' | '\u{000b}' | '\u{000c}' | '\u{00a0}' | '\u{1680}' | '\u{180e}' | '\u{2000}'
            ..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}
/// The `String.prototype.trim` character set: Unicode White_Space plus U+FEFF,
/// but *not* U+0085 (NEL): Rust's `char::is_whitespace` counts it, ECMAScript's
/// `trim()` does not, so using it directly would strip text the original plugin
/// kept.
fn is_js_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

/// Splits text into (line body, line terminator) pairs using the same line
/// terminators as JavaScript's `/^/m`: CRLF, CR, LF, U+2028 and U+2029.
/// Splits text into (line body, line terminator) pairs. JavaScript's `/^/m`
/// and `$`/m anchors only break on CRLF, CR and LF for the plugin's regexes
/// (U+2028/U+2029 are whitespace there but do not terminate these matches).
fn split_js_lines(input: &str) -> Vec<(&str, &str)> {
    let bytes = input.as_bytes();
    let mut lines: Vec<(&str, &str)> = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < input.len() {
        let Some(c) = input[i..].chars().next() else {
            break;
        };
        let end = match c {
            '\r' => {
                if bytes.get(i + 1) == Some(&b'\n') {
                    i + 2
                } else {
                    i + 1
                }
            }
            '\n' => i + 1,
            _ => {
                i += c.len_utf8();
                continue;
            }
        };
        lines.push((&input[start..i], &input[i..end]));
        start = end;
        i = end;
    }
    lines.push((&input[start..], ""));
    lines
}

/// Faithful port of the original plugin's capture normalizer, calibrated
/// against the real JavaScript regexes in Node.js (12 oracle cases):
///
/// * without a line feed the whole string is `trim()`med;
/// * otherwise, when no line begins with a non-whitespace character, the
///   smallest indentation among lines that actually carry indentation is
///   removed from every line;
/// * every line then loses its trailing horizontal whitespace, including when
///   no indentation was removed.
pub fn normalize_capture(input: &str) -> String {
    if !input.contains('\n') {
        return input.trim_matches(is_js_space).to_string();
    }
    let lines = split_js_lines(input);
    let any_nonblank_line = lines
        .iter()
        .any(|(body, _)| body.chars().next().is_some_and(|c| !is_js_space(c)));
    let mut common = 0usize;
    if !any_nonblank_line {
        common = usize::MAX;
        for (body, _) in &lines {
            let indent = body.chars().take_while(|c| is_h_space(*c)).count();
            if indent > 0 {
                common = common.min(indent);
            }
        }
        if common == usize::MAX {
            common = 0;
        }
    }
    let mut out = String::with_capacity(input.len());
    for (body, terminator) in &lines {
        let dedented: String;
        let body = if common > 0 {
            let remove = body
                .chars()
                .take_while(|c| is_h_space(*c))
                .count()
                .min(common);
            dedented = body.chars().skip(remove).collect();
            dedented.as_str()
        } else {
            body
        };
        out.push_str(body.trim_end_matches(is_h_space));
        out.push_str(terminator);
    }
    out
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub kind: String,
    pub content: String,
    pub remark: String,
    pub content_type: String,
    pub code_lang: String,
    pub created_ms: i64,
    pub rev: String,
    pub tags: Vec<String>,
    pub image_digest: String,
    pub image_mime: String,
    pub image_bytes: u64,
    pub use_count: i64,
    pub last_used_ms: i64,
}
impl Item {
    /// Shared by the desktop card and the original uTools main-push list.
    pub fn summary(&self) -> String {
        if self.kind == "image" {
            return self.remark.clone();
        }
        if self.remark.is_empty() {
            return self.content.chars().take(200).collect();
        }
        format!(
            "{}\n\n{}",
            self.remark,
            self.content.chars().take(200).collect::<String>()
        )
    }
    pub fn duplicate(&self, other: &Self) -> bool {
        self.kind == other.kind
            && (if self.kind == "image" {
                self.image_digest == other.image_digest
            } else {
                self.content.trim() == other.content.trim()
            })
    }
}
/// List-only projection of a note. It deliberately has no `content`: the
/// desktop list keeps 16k+ of these in memory and fetches full bodies only
/// for the cards currently loaded, so rendering never depends on loading the
/// whole library into RAM.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ItemBrief {
    pub id: String,
    pub kind: String,
    pub remark: String,
    pub code_lang: String,
    pub created_ms: i64,
    pub rev: String,
    pub tags: Vec<String>,
    pub image_digest: String,
    pub image_mime: String,
    pub image_bytes: u64,
    pub use_count: i64,
    pub last_used_ms: i64,
}
impl ItemBrief {
    /// Combine a brief with a body fetched on demand into the full record the
    /// card renderer and editor expect.
    pub fn to_item(&self, content: String) -> Item {
        Item {
            id: self.id.clone(),
            kind: self.kind.clone(),
            content,
            remark: self.remark.clone(),
            content_type: String::new(),
            code_lang: self.code_lang.clone(),
            created_ms: self.created_ms,
            rev: self.rev.clone(),
            tags: self.tags.clone(),
            image_digest: self.image_digest.clone(),
            image_mime: self.image_mime.clone(),
            image_bytes: self.image_bytes,
            use_count: self.use_count,
            last_used_ms: self.last_used_ms,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Tag {
    pub code: String,
    pub name: String,
    pub explain: String,
    pub icon: String,
    pub rev: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Usage {
    pub item_id: String,
    pub count: i64,
    pub use_at_ms: i64,
    pub rev: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Attachment {
    pub digest: String,
    pub mime: String,
    pub bytes: u64,
    pub sha256: String,
    pub rev: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Pin {
    pub tag_code: String,
    pub item_ids: Vec<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Counts {
    pub items: usize,
    pub text: usize,
    pub images: usize,
    pub with_remark: usize,
    pub with_tags: usize,
    pub tag_links: usize,
    pub tags: usize,
    pub tags_used: usize,
    pub usage: usize,
    pub attachments: usize,
    pub referenced_attachments: usize,
    pub pins: usize,
    pub deleted_items: usize,
    pub deleted_tags: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Snapshot {
    pub schema: i64,
    pub exported_at: i64,
    pub items: Vec<Item>,
    pub tags: Vec<Tag>,
    pub usage: Vec<Usage>,
    pub attachments: Vec<Attachment>,
    pub pins: Vec<Pin>,
    pub deleted_items: Vec<String>,
    pub deleted_tags: Vec<String>,
}

#[derive(Deserialize)]
struct RawBackup {
    #[serde(rename = "formatVersion")]
    format_version: i64,
    #[serde(rename = "format")]
    format: String,
    #[serde(default)]
    tags: Vec<RawTag>,
    #[serde(default)]
    items: Vec<RawItem>,
    #[serde(default)]
    usage: Vec<RawUsage>,
    #[serde(default)]
    attachments: Vec<RawAttachment>,
    #[serde(default)]
    deleted: RawDeleted,
}
#[derive(Deserialize)]
struct RawTag {
    code: String,
    name: String,
    explain: Option<String>,
    icon: Option<String>,
    rev: Option<String>,
}
#[derive(Deserialize)]
struct RawItem {
    id: String,
    #[serde(rename = "type")]
    kind: Option<String>,
    content: Option<String>,
    remark: Option<String>,
    #[serde(rename = "contentType")]
    content_type: Option<String>,
    #[serde(rename = "codeLang")]
    code_lang: Option<String>,
    #[serde(rename = "createdMs")]
    created_ms: Option<i64>,
    rev: Option<String>,
    tags: Option<Vec<RawItemTag>>,
    image: Option<RawImageRef>,
}
#[derive(Deserialize)]
struct RawItemTag {
    code: String,
}
#[derive(Deserialize)]
struct RawImageRef {
    digest: String,
    #[serde(rename = "contentType")]
    content_type: Option<String>,
}
#[derive(Deserialize)]
struct RawUsage {
    #[serde(rename = "itemId")]
    item_id: String,
    count: i64,
    #[serde(rename = "useAtMs")]
    use_at_ms: i64,
    rev: Option<String>,
}
#[derive(Deserialize)]
struct RawAttachment {
    digest: String,
    #[serde(rename = "contentType")]
    content_type: Option<String>,
    length: Option<i64>,
    #[serde(rename = "file")]
    file: Option<String>,
    sha256: Option<String>,
}
#[derive(Deserialize, Default)]
struct RawDeleted {
    #[serde(rename = "collectionTombstones")]
    items: Option<Vec<RawDeletedDoc>>,
    #[serde(rename = "tagTombstones")]
    tags: Option<Vec<RawDeletedDoc>>,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum RawDeletedDoc {
    Text(String),
    Obj {
        id: Option<String>,
        #[serde(rename = "_id")]
        underscore_id: Option<String>,
    },
}
impl RawDeletedDoc {
    fn id(self) -> Option<String> {
        match self {
            Self::Text(s) => Some(s),
            Self::Obj { id, underscore_id } => id.or(underscore_id),
        }
    }
}

#[cfg(feature = "rusqlite")]
fn valid_mime(mime: &str) -> bool {
    matches!(mime, "image/png" | "image/jpeg" | "image/jpg")
}

/// Resolves an attachment path from the backup JSON and proves it stays inside
/// the backup directory (symlinks included) before anything is read.
#[cfg(feature = "rusqlite")]
fn image_inside(root: &Path, relative: &str) -> Result<PathBuf> {
    let relative_path = Path::new(relative);
    if relative_path.as_os_str().is_empty() {
        bail!("附件路径为空");
    }
    if relative_path.is_absolute()
        || relative_path
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        bail!("附件路径越过备份目录");
    }
    // A colon inside a component is an NTFS alternate data stream on Windows,
    // so `a.png:hidden` would read bytes that are not the visible file.
    if relative.contains(':') {
        bail!("附件路径包含非法字符");
    }
    let file = root.join(relative_path);
    let canonical = file
        .canonicalize()
        .with_context(|| format!("无法读取附件 {}", relative_path.display()))?;
    if !canonical.starts_with(root) {
        bail!("附件解析到备份目录外");
    }
    if !canonical.is_file() {
        bail!("附件不是普通文件 {}", relative_path.display());
    }
    Ok(canonical)
}

/// Decodes the original plugin's `md5-<base64>` attachment id. That id is only
/// an opaque reference: blobs themselves are addressed by their SHA-256.
#[cfg(feature = "rusqlite")]
fn decode_digest(digest: &str) -> Result<String> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let encoded = digest
        .strip_prefix("md5-")
        .ok_or_else(|| anyhow!("附件摘要类型无效"))?;
    if encoded.len() != 24 || !encoded.ends_with("==") {
        bail!("附件摘要长度无效");
    }
    let mut bytes = Vec::with_capacity(16);
    let raw = encoded.as_bytes();
    for i in (0..20).step_by(4) {
        let mut v = [0u32; 4];
        for j in 0..4 {
            v[j] = TABLE
                .iter()
                .position(|x| *x == raw[i + j])
                .map(|x| x as u32)
                .ok_or_else(|| anyhow!("附件摘要编码无效"))?;
        }
        let n = (v[0] << 18) | (v[1] << 12) | (v[2] << 6) | v[3];
        bytes.extend_from_slice(&[(n >> 16) as u8, (n >> 8) as u8, n as u8]);
    }
    // Last group: two alphabet characters + "==" => one final byte.
    let last = (TABLE
        .iter()
        .position(|x| *x == raw[20])
        .ok_or_else(|| anyhow!("附件摘要编码无效"))? as u32)
        << 2
        | (TABLE
            .iter()
            .position(|x| *x == raw[21])
            .ok_or_else(|| anyhow!("附件摘要编码无效"))? as u32
            >> 4);
    bytes.push(last as u8);
    if bytes.len() != 16 {
        bail!("附件摘要无效");
    }
    Ok(hex(&bytes))
}
#[cfg(feature = "rusqlite")]
fn unique_insert<T: Eq + std::hash::Hash>(
    set: &mut HashSet<T>,
    value: T,
    what: &str,
) -> Result<()> {
    if !set.insert(value) {
        bail!("备份中有重复{what}");
    }
    Ok(())
}
/// Tombstones are a set of deleted ids, so repeats are merged instead of
/// turning the whole import into a primary-key error.
#[cfg(feature = "rusqlite")]
fn tombstone_ids(list: Option<Vec<RawDeletedDoc>>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for doc in list.unwrap_or_default() {
        if let Some(id) = doc.id() {
            if !id.is_empty() && seen.insert(id.clone()) {
                out.push(id);
            }
        }
    }
    out
}
#[cfg(feature = "rusqlite")]
fn bump_rev(rev: &str) -> String {
    // The revision doubles as the UI's syntax-highlight cache key, so it must
    // change on every edit. Splitting off the old suffix gave the same string
    // for the second and every later edit ("1-x+local" forever), which left the
    // card rendering a stale galley.
    let base = rev.split('+').next().unwrap_or("");
    let base = if base.is_empty() { "1" } else { base };
    let counter = rev
        .rsplit('+')
        .next()
        .and_then(|suffix| suffix.strip_prefix("local."))
        .and_then(|n| n.parse::<u64>().ok())
        .unwrap_or(0);
    format!("{base}+local.{}", counter + 1)
}

/// Imports the KuaiTie-readable backup, validating references and attachment
/// integrity before touching the database. No source file is ever modified.
#[cfg(feature = "rusqlite")]
pub fn read_legacy_backup(json: &Path) -> Result<Snapshot> {
    read_backup_parts(json).map(|(snap, _)| snap)
}

/// Parses and validates a backup exactly once. The returned blob paths are the
/// canonicalized files that were just validated, so the import can never read a
/// different file than the one it verified.
#[cfg(feature = "rusqlite")]
fn read_backup_parts(json: &Path) -> Result<(Snapshot, HashMap<String, PathBuf>)> {
    let parent = json
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let root = parent
        .canonicalize()
        .with_context(|| format!("无法定位备份目录 {}", parent.display()))?;
    let bytes = fs::read(json).with_context(|| format!("无法读取 {}", json.display()))?;
    let raw: RawBackup =
        serde_json::from_slice(&bytes).context("不是有效的 KuaiTie/uTools 备份 JSON")?;
    if raw.format != BACKUP_FORMAT || raw.format_version != BACKUP_VERSION {
        bail!("仅支持 KuaiTie/uTools 备份格式 1");
    }

    let mut tag_codes = HashSet::new();
    let mut tag_names = HashSet::new();
    let mut tags = Vec::with_capacity(raw.tags.len());
    for t in raw.tags {
        let name = t.name.trim().to_string();
        // The editor keeps new labels under 60 characters, but older data and
        // the original plugin's own imports contain longer names; refuse only
        // what is clearly corrupt so a real backup is never rejected.
        if name.is_empty() || name.chars().count() > MAX_TAG_NAME_CHARS {
            bail!("标签名称长度无效");
        }
        if t.code.trim().is_empty() || t.code.chars().count() > 256 {
            bail!("标签代码长度无效");
        }
        unique_insert(&mut tag_codes, t.code.clone(), "标签代码")?;
        unique_insert(&mut tag_names, name.clone(), "标签名称")?;
        tags.push(Tag {
            code: t.code,
            name,
            explain: t.explain.unwrap_or_default(),
            icon: t.icon.unwrap_or_default(),
            rev: t.rev.unwrap_or_default(),
        });
    }

    // Blobs are content addressed: identical bytes always share one SHA-256, so
    // a backup that repeats a blob stores it once. Every id the backup may use
    // to point at those bytes is aliased to that hash.
    let mut attachments: Vec<Attachment> = Vec::with_capacity(raw.attachments.len());
    let mut alias: HashMap<String, String> = HashMap::new();
    let mut files: HashMap<String, PathBuf> = HashMap::new();
    let mut known: HashMap<String, (String, u64)> = HashMap::new();
    for a in raw.attachments {
        let legacy_id = decode_digest(&a.digest)?;
        let mime = a.content_type.ok_or_else(|| anyhow!("附件缺少类型"))?;
        if !valid_mime(&mime) {
            bail!("不支持的图片类型 {mime}");
        }
        let declared = a.length.ok_or_else(|| anyhow!("附件缺少长度"))?;
        if declared <= 0 || declared as u64 > MAX_IMAGE_BYTES {
            bail!("图片附件大小无效");
        }
        let relative = a.file.as_deref().ok_or_else(|| anyhow!("附件缺少路径"))?;
        let file = image_inside(&root, relative)?;
        // Check the size on disk before reading, so a hostile path can never
        // make the importer allocate an unbounded buffer.
        let on_disk = fs::metadata(&file)
            .with_context(|| format!("无法读取附件 {}", file.display()))?
            .len();
        if on_disk == 0 || on_disk > MAX_IMAGE_BYTES || on_disk != declared as u64 {
            bail!("图片附件长度不一致");
        }
        let data = fs::read(&file).with_context(|| format!("无法读取附件 {}", file.display()))?;
        if data.len() as u64 != declared as u64 {
            bail!("图片附件长度不一致");
        }
        let digest = sha256(&data);
        if let Some(expected) = &a.sha256 {
            if !expected.eq_ignore_ascii_case(&digest) {
                bail!("图片附件 SHA-256 不一致");
            }
        }
        // The declared MIME is not enough: a backup could label arbitrary bytes
        // as PNG, they would be registered as an attachment, and the image card
        // would then fail to decode for good. Require the same magic bytes the
        // local "add image" path already requires.
        let magic_ok = if mime == "image/png" {
            data.starts_with(b"\x89PNG\r\n\x1a\n")
        } else {
            data.starts_with(&[0xff, 0xd8, 0xff])
        };
        if !magic_ok {
            bail!("图片附件数据不是有效的 {} 文件", mime);
        }
        match known.get(&digest) {
            Some((known_mime, known_len)) => {
                if *known_mime != mime || *known_len != data.len() as u64 {
                    bail!("同一附件内容出现类型或长度不一致的记录");
                }
            }
            None => {
                known.insert(digest.clone(), (mime.clone(), data.len() as u64));
                files.insert(digest.clone(), file);
                attachments.push(Attachment {
                    digest: digest.clone(),
                    mime: mime.clone(),
                    bytes: data.len() as u64,
                    sha256: digest.clone(),
                    rev: String::new(),
                });
            }
        }
        for key in [a.digest.clone(), legacy_id, digest.clone()] {
            if let Some(previous) = alias.insert(key.clone(), digest.clone()) {
                if previous != digest {
                    bail!("备份中的附件摘要 {key} 指向了不同内容");
                }
            }
        }
    }

    let mut ids = HashSet::new();
    let mut bodies = HashSet::new();
    let mut items = Vec::with_capacity(raw.items.len());
    for i in raw.items {
        if i.id.is_empty() || i.id.chars().count() > 256 {
            bail!("条目 ID 长度无效");
        }
        unique_insert(&mut ids, i.id.clone(), "条目 ID")?;
        let created_ms = i.created_ms.ok_or_else(|| anyhow!("条目缺少创建时间"))?;
        let mut links: Vec<String> = Vec::new();
        let mut link_set = HashSet::new();
        for link in i.tags.unwrap_or_default() {
            if !tag_codes.contains(&link.code) {
                bail!("条目引用不存在的标签 {}", link.code);
            }
            if link_set.insert(link.code.clone()) {
                links.push(link.code);
            }
        }
        let remark = i.remark.unwrap_or_default().trim().to_string();
        let content = i.content.unwrap_or_default();
        // An unknown `type` used to fall through to the text branch, which then
        // silently dropped the attachment reference and kept an empty note
        // nobody could find. Refuse it instead of losing data quietly.
        let kind = match i.kind.as_deref() {
            None | Some("") | Some("text") => "text",
            Some("image") => "image",
            Some(other) => bail!("未知条目类型 {other}"),
        };
        if kind == "image" {
            let reference = i.image.ok_or_else(|| anyhow!("图片条目缺少附件引用"))?;
            let digest = alias
                .get(&reference.digest)
                .cloned()
                .ok_or_else(|| anyhow!("图片条目引用不存在的附件 {}", reference.digest))?;
            let (mime, len) = known
                .get(&digest)
                .cloned()
                .ok_or_else(|| anyhow!("图片条目引用不存在的附件"))?;
            if let Some(declared) = reference.content_type {
                if !declared.is_empty() && declared != mime {
                    bail!("图片条目类型与附件不一致：{}", i.id);
                }
            }
            items.push(Item {
                id: i.id,
                kind: "image".into(),
                content,
                remark,
                content_type: String::new(),
                code_lang: String::new(),
                created_ms,
                rev: i.rev.unwrap_or_default(),
                tags: links,
                image_digest: digest,
                image_mime: mime,
                image_bytes: len,
                use_count: 0,
                last_used_ms: 0,
            });
        } else {
            // Historical data can contain whitespace-only notes (for example a
            // record that was emptied later). They are kept instead of dropped,
            // and they never participate in the duplicate-body check, because
            // many such notes legitimately share the empty body.
            let body = content.trim();
            if !body.is_empty() && !bodies.insert(body.to_string()) {
                // Keep refusing the whole backup (the original plugin's capture
                // path deduplicated too, and `verify` must agree with `import`),
                // but say which record collided so the user can fix the source
                // JSON instead of facing an opaque refusal.
                bail!(
                    "备份中有重复正文：条目 {} 与前面某条记录的正文相同；请在源备份中区分这两条记录后重试",
                    i.id
                );
            }
            items.push(Item {
                id: i.id,
                kind: "text".into(),
                content,
                remark,
                content_type: i.content_type.unwrap_or_default(),
                code_lang: i.code_lang.unwrap_or_default(),
                created_ms,
                rev: i.rev.unwrap_or_default(),
                tags: links,
                image_digest: String::new(),
                image_mime: String::new(),
                image_bytes: 0,
                use_count: 0,
                last_used_ms: 0,
            });
        }
    }

    let mut usage = Vec::with_capacity(raw.usage.len());
    let mut used: HashMap<String, (i64, i64)> = HashMap::new();
    for u in raw.usage {
        if !ids.contains(&u.item_id) {
            bail!("使用记录引用了无效条目 {}", u.item_id);
        }
        if u.count < 0 {
            bail!("使用次数无效");
        }
        if used
            .insert(u.item_id.clone(), (u.count, u.use_at_ms))
            .is_some()
        {
            bail!("使用记录重复引用同一条目");
        }
        usage.push(Usage {
            item_id: u.item_id,
            count: u.count,
            use_at_ms: u.use_at_ms,
            rev: u.rev.unwrap_or_default(),
        });
    }
    for item in &mut items {
        if let Some((count, at)) = used.get(&item.id) {
            item.use_count = *count;
            item.last_used_ms = *at;
        }
    }

    let deleted_items = tombstone_ids(raw.deleted.items);
    // The backup stores a tag tombstone under its uTools document id
    // (`//feature/collection/<md5>`), while a live tag is keyed by the bare
    // md5. Normalise so the conflict check below can actually match, and so
    // the table holds one shape instead of two.
    let deleted_tags: Vec<String> = tombstone_ids(raw.deleted.tags)
        .into_iter()
        .map(|id| {
            id.strip_prefix("//feature/collection/")
                .map(str::to_string)
                .unwrap_or(id)
        })
        .collect();
    // A record that is both alive and tombstoned cannot be imported faithfully:
    // keeping it would leak a deleted note into the list, dropping it would lose
    // data silently, so the backup is refused instead.
    for d in &deleted_items {
        if ids.contains(d) {
            bail!("条目 {d} 同时出现在删除墓碑和存活列表");
        }
    }
    let live_codes: HashSet<String> = tags.iter().map(|t| t.code.clone()).collect();
    for d in &deleted_tags {
        if live_codes.contains(d) {
            bail!("标签 {d} 同时出现在删除墓碑和存活列表");
        }
    }

    let snapshot = Snapshot {
        schema: SCHEMA_VERSION,
        exported_at: now_ms(),
        items,
        tags,
        usage,
        attachments,
        pins: Vec::new(),
        deleted_items,
        deleted_tags,
    };
    Ok((snapshot, files))
}

#[derive(Debug)]
pub struct ImportReport {
    pub counts: Counts,
    pub warnings: Vec<String>,
}

/// All mutations run inside one of these. At the outermost level it is a real
/// `BEGIN IMMEDIATE` so writers serialise; inside an already open transaction it
/// degrades to a named SAVEPOINT, so nesting never triggers SQLite's
/// "cannot start a transaction within a transaction" and never loses the outer
/// transaction. Dropping without `commit()` rolls back.
#[cfg(feature = "rusqlite")]
struct Tx<'a> {
    conn: &'a Connection,
    name: &'static str,
    top_level: bool,
    done: bool,
}
#[cfg(feature = "rusqlite")]
impl<'a> Tx<'a> {
    fn begin(conn: &'a Connection, name: &'static str) -> Result<Self> {
        let top_level = conn.is_autocommit();
        if top_level {
            conn.execute_batch("BEGIN IMMEDIATE")?;
        } else {
            conn.execute_batch(&format!("SAVEPOINT {name}"))?;
        }
        Ok(Self {
            conn,
            name,
            top_level,
            done: false,
        })
    }
    fn commit(mut self) -> Result<()> {
        // Run the actual COMMIT first: SQLite keeps the transaction open when
        // COMMIT fails (busy writer, disk full, deferred foreign key), so the
        // flag must only claim "finished" after the statement succeeded.
        // Otherwise `Drop` skips the ROLLBACK and every later write degrades to
        // a SAVEPOINT inside a transaction that is never committed: the UI
        // reports success while the process exits and the rows vanish.
        let result = if self.top_level {
            self.conn.execute_batch("COMMIT")
        } else {
            self.conn.execute_batch(&format!("RELEASE {}", self.name))
        };
        match result {
            Ok(()) => {
                self.done = true;
                Ok(())
            }
            Err(err) => {
                // Leave `done` false so Drop performs the rollback, and make it
                // explicit here as well in case the caller keeps the
                // connection: a half-finished transaction must not survive.
                if self.top_level {
                    let _ = self.conn.execute_batch("ROLLBACK");
                } else {
                    let _ = self.conn.execute_batch(&format!(
                        "ROLLBACK TO {}; RELEASE {}",
                        self.name, self.name
                    ));
                }
                self.done = true;
                Err(err.into())
            }
        }
    }
    fn connection(&self) -> &'a Connection {
        self.conn
    }
}
#[cfg(feature = "rusqlite")]
impl std::ops::Deref for Tx<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        self.conn
    }
}
#[cfg(feature = "rusqlite")]
impl Drop for Tx<'_> {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        if self.top_level {
            let _ = self.conn.execute_batch("ROLLBACK");
        } else {
            let _ = self
                .conn
                .execute_batch(&format!("ROLLBACK TO {}; RELEASE {}", self.name, self.name));
        }
    }
}

/// Writes a whole snapshot into an empty schema: wipe, attachments, tags, items,
/// links, full-text rows, usage and tombstones. Shared by the importer and the
/// rollback path so both always agree.
#[cfg(feature = "rusqlite")]
fn write_snapshot(conn: &Connection, snap: &Snapshot) -> Result<()> {
    for table in WIPE_TABLES {
        conn.execute(&format!("DELETE FROM {table}"), [])?;
    }
    for a in &snap.attachments {
        conn.execute(
            "INSERT INTO attachments(digest,mime,bytes,sha256,rev) VALUES(?,?,?,?,?)",
            params![a.digest, a.mime, a.bytes as i64, a.sha256, a.rev],
        )?;
    }
    for t in &snap.tags {
        conn.execute(
            "INSERT INTO tags(code,name,explain,icon,rev) VALUES(?,?,?,?,?)",
            params![t.code, t.name, t.explain, t.icon, t.rev],
        )?;
    }
    for i in &snap.items {
        let digest = if i.image_digest.is_empty() {
            None
        } else {
            Some(i.image_digest.as_str())
        };
        conn.execute("INSERT INTO items(id,kind,content,remark,content_type,code_lang,created_ms,rev,image_digest,image_mime,image_bytes) VALUES(?,?,?,?,?,?,?,?,?,?,?)",
            params![i.id, i.kind, i.content, i.remark, i.content_type, i.code_lang, i.created_ms, i.rev, digest, i.image_mime, i.image_bytes as i64])?;
        for (rank, tag) in i.tags.iter().enumerate() {
            conn.execute(
                "INSERT INTO item_tags(item_id,tag_code,rank) VALUES(?,?,?)",
                params![i.id, tag, rank as i64],
            )?;
        }
    }
    for u in &snap.usage {
        conn.execute(
            "INSERT INTO usage_log(item_id,count,use_at_ms,rev) VALUES(?,?,?,?)",
            params![u.item_id, u.count, u.use_at_ms, u.rev],
        )?;
    }
    for d in &snap.deleted_items {
        conn.execute(
            "INSERT OR IGNORE INTO deleted_items(id) VALUES(?)",
            params![d],
        )?;
    }
    for d in &snap.deleted_tags {
        conn.execute(
            "INSERT OR IGNORE INTO deleted_tags(id) VALUES(?)",
            params![d],
        )?;
    }
    // WIPE_TABLES clears `tag_pins`, so a snapshot that carries pins has to
    // write them back. Without this, the rollback path used when publishing
    // attachments fails reported "回滚成功" while silently dropping every pin.
    for p in &snap.pins {
        if p.item_ids.is_empty() {
            continue;
        }
        conn.execute(
            "INSERT OR REPLACE INTO tag_pins(tag_code,item_ids) VALUES(?,?)",
            params![p.tag_code, p.item_ids.join("\u{1f}")],
        )?;
    }
    Ok(())
}

#[cfg(feature = "rusqlite")]
fn row_to_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<Item> {
    Ok(Item {
        id: row.get(0)?,
        kind: row.get(1)?,
        content: row.get(2)?,
        remark: row.get(3)?,
        content_type: row.get(4)?,
        code_lang: row.get(5)?,
        created_ms: row.get(6)?,
        rev: row.get(7)?,
        image_digest: row.get(8)?,
        image_mime: row.get(9)?,
        image_bytes: row.get::<_, i64>(10)? as u64,
        tags: Vec::new(),
        use_count: row.get(11)?,
        last_used_ms: row.get(12)?,
    })
}

#[cfg(feature = "rusqlite")]
fn row_to_brief(row: &rusqlite::Row<'_>) -> rusqlite::Result<ItemBrief> {
    Ok(ItemBrief {
        id: row.get(0)?,
        kind: row.get(1)?,
        remark: row.get(2)?,
        code_lang: row.get(3)?,
        created_ms: row.get(4)?,
        rev: row.get(5)?,
        tags: Vec::new(),
        image_digest: row.get(6)?,
        image_mime: row.get(7)?,
        image_bytes: row.get::<_, i64>(8)? as u64,
        use_count: row.get(9)?,
        last_used_ms: row.get(10)?,
    })
}

/// Private scratch directory for in-memory engines, so their content-addressed
/// blobs never collide with another engine or with the shared temp root.
#[cfg(feature = "rusqlite")]
fn unique_temp_root() -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("kuaitie-memory-{}-{seq}", std::process::id()))
}

/// Register the small Unicode-aware substring predicate used by `query` and
/// `search_ids`. SQLite's own `lower()`/`LIKE` only fold ASCII, while the
/// original plugin used a case-insensitive JavaScript RegExp over the whole
/// string; keeping the predicate in Rust gives both the same semantics
/// (`str::to_lowercase` + substring). SQLite calls it once per row, so body
/// text is never collected into a process-wide in-memory snapshot.
#[cfg(feature = "rusqlite")]
fn register_search_functions(conn: &Connection) -> Result<()> {
    use rusqlite::functions::FunctionFlags;
    conn.create_scalar_function(
        "kuaitie_has",
        2,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let raw = ctx.get_raw(0);
            let hay = raw.as_str().unwrap_or("");
            let raw = ctx.get_raw(1);
            let needle = raw.as_str().unwrap_or("");
            if needle.is_empty() {
                return Ok(false);
            }
            // Fast path for the common ASCII query: SQLite's `lower` only folds
            // ASCII, and for an ASCII needle the folded haystack is enough to
            // decide without allocating a second lowercase copy of the term.
            if needle.is_ascii() && hay.is_ascii() {
                // Both sides ASCII: byte-wise folding is exact and avoids two
                // Unicode-lowercase allocations for the common Latin case.
                Ok(hay
                    .to_ascii_lowercase()
                    .contains(&needle.to_ascii_lowercase()))
            } else {
                // Full Unicode lowercasing matches the original JS `/i`
                // RegExp: `İ` folds to `i` + combining dot, `Ä` to `ä`.
                Ok(hay.to_lowercase().contains(&needle.to_lowercase()))
            }
        },
    )?;
    Ok(())
}

#[cfg(feature = "rusqlite")]
pub struct Engine {
    conn: Connection,
    root: PathBuf,
    ephemeral: bool,
}

#[cfg(feature = "rusqlite")]
impl Drop for Engine {
    fn drop(&mut self) {
        if self.ephemeral {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
}

#[cfg(feature = "rusqlite")]
impl Engine {
    /// Opens the local database, creating schema on first use.
    pub fn open(path: &Path) -> Result<Self> {
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
        if let Some(parent) = parent {
            fs::create_dir_all(parent)
                .with_context(|| format!("无法创建数据目录 {}", parent.display()))?;
        }
        let root = parent
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let conn = Connection::open(path).context("打开 KuaiTie 数据库失败")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(
            "PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;",
        )?;
        register_search_functions(&conn)?;
        let mut engine = Self {
            conn,
            root,
            ephemeral: false,
        };
        engine.migrate()?;
        Ok(engine)
    }
    pub fn open_in_memory() -> Result<Self> {
        let root = unique_temp_root();
        fs::create_dir_all(&root)?;
        let conn = Connection::open_in_memory()?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch("PRAGMA foreign_keys=ON;")?;
        register_search_functions(&conn)?;
        let mut engine = Self {
            conn,
            root,
            ephemeral: true,
        };
        engine.migrate()?;
        Ok(engine)
    }
    fn migrate(&mut self) -> Result<()> {
        let version: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version > SCHEMA_VERSION {
            bail!("数据库版本比 KuaiTie 新");
        }
        if version == 0 {
            self.conn.execute_batch(include_str!("schema.sql"))?;
        }
        // v1 declared `image_digest` NOT NULL with `''` for text notes, which the
        // attachments foreign key refuses. Repair any database that still carries
        // that shape, including one left behind by an interrupted first start.
        if self.items_digest_is_not_null()? {
            self.rebuild_items_nullable()?;
        }
        // v2 kept an FTS5 table that was written on every mutation but never
        // queried: it duplicated every note body on disk for no benefit.
        self.drop_dead_fts()?;
        self.set_version()?;
        Ok(())
    }
    fn drop_dead_fts(&self) -> Result<()> {
        let exists: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='fts_items'",
            [],
            |r| r.get(0),
        )?;
        if exists != 0 {
            self.conn.execute_batch("DROP TABLE fts_items")?;
        }
        Ok(())
    }
    fn set_version(&self) -> Result<()> {
        self.conn
            .execute_batch(&format!("PRAGMA user_version={SCHEMA_VERSION}"))?;
        Ok(())
    }
    fn items_digest_is_not_null(&self) -> Result<bool> {
        let not_null: i64 = self.conn.query_row(
            "SELECT COALESCE((SELECT \"notnull\" FROM pragma_table_info('items') WHERE name='image_digest'), 0)",
            [], |r| r.get(0))?;
        Ok(not_null != 0)
    }
    /// v1 stored `''` in `items.image_digest`, which the attachments foreign key
    /// rejects for every text note. v2 stores NULL instead, so the key only
    /// applies to real images. SQLite cannot drop NOT NULL in place, so the
    /// table is rebuilt with foreign keys off and then re-verified.
    fn rebuild_items_nullable(&mut self) -> Result<()> {
        self.conn.execute_batch("PRAGMA foreign_keys=OFF")?;
        let result = (|| -> Result<()> {
            let tx = Tx::begin(&self.conn, "kuaite_migrate")?;
            tx.execute_batch("DROP TABLE IF EXISTS items_v2")?;
            tx.execute_batch("CREATE TABLE items_v2(
                id TEXT PRIMARY KEY, kind TEXT NOT NULL CHECK(kind IN ('text','image')),
                content TEXT NOT NULL DEFAULT '', remark TEXT NOT NULL DEFAULT '',
                content_type TEXT NOT NULL DEFAULT '', code_lang TEXT NOT NULL DEFAULT '',
                created_ms INTEGER NOT NULL, rev TEXT NOT NULL DEFAULT '',
                image_digest TEXT DEFAULT NULL, image_mime TEXT NOT NULL DEFAULT '',
                image_bytes INTEGER NOT NULL DEFAULT 0,
                FOREIGN KEY(image_digest) REFERENCES attachments(digest) DEFERRABLE INITIALLY DEFERRED)")?;
            tx.execute_batch("INSERT INTO items_v2(id,kind,content,remark,content_type,code_lang,created_ms,rev,image_digest,image_mime,image_bytes)
                SELECT id,kind,content,remark,content_type,code_lang,created_ms,rev,NULLIF(image_digest,''),image_mime,image_bytes FROM items")?;
            tx.execute_batch("DROP TABLE items")?;
            tx.execute_batch("ALTER TABLE items_v2 RENAME TO items")?;
            tx.execute_batch(
                "CREATE INDEX IF NOT EXISTS idx_items_created ON items(created_ms DESC,id)",
            )?;
            tx.execute_batch("CREATE INDEX IF NOT EXISTS idx_items_image ON items(image_digest)")?;
            let bad: i64 =
                tx.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
                    r.get(0)
                })?;
            if bad != 0 {
                bail!("迁移后外键校验失败");
            }
            tx.commit()
        })();
        self.conn.execute_batch("PRAGMA foreign_keys=ON")?;
        result
    }
    pub fn is_empty(&self) -> Result<bool> {
        Ok(self
            .conn
            .query_row("SELECT NOT EXISTS(SELECT 1 FROM items)", [], |r| {
                r.get::<_, bool>(0)
            })?)
    }
    pub fn integrity_check(&self) -> Result<()> {
        let status: String = self
            .conn
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        if status != "ok" {
            bail!("SQLite 完整性检查失败：{status}");
        }
        let orphan_images: i64 = self.conn.query_row("SELECT COUNT(*) FROM items i WHERE i.kind='image' AND (i.image_digest IS NULL OR NOT EXISTS(SELECT 1 FROM attachments a WHERE a.digest=i.image_digest))", [], |r| r.get(0))?;
        if orphan_images != 0 {
            bail!("发现 {orphan_images} 条缺少附件的图片记录");
        }
        let stray_digest: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM items WHERE kind='text' AND image_digest IS NOT NULL",
            [],
            |r| r.get(0),
        )?;
        if stray_digest != 0 {
            bail!("发现 {stray_digest} 条文本记录仍然带着附件引用");
        }
        let broken: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
                    r.get(0)
                })?;
        if broken != 0 {
            bail!("数据库外键校验失败");
        }
        // The database alone cannot tell that a blob file was deleted or left
        // half-published by an interrupted import; the UI only found out when
        // the user opened that card. Listing the digests costs one directory
        // read, not a full blob read.
        let dir = self.root.join("attachments");
        if let Ok(entries) = fs::read_dir(&dir) {
            let present: HashSet<String> = entries
                .flatten()
                .filter(|e| e.path().is_file())
                .filter_map(|e| e.file_name().into_string().ok())
                .collect();
            let mut missing: Vec<String> = Vec::new();
            let mut stmt = self.conn.prepare("SELECT digest FROM attachments")?;
            let digests = stmt.query_map([], |r| r.get::<_, String>(0))?;
            for digest in digests {
                let digest = digest?;
                if !present.contains(&digest) {
                    missing.push(digest);
                }
            }
            if !missing.is_empty() {
                missing.sort();
                let shown = missing
                    .iter()
                    .take(3)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("、");
                bail!(
                    "发现 {} 个附件文件缺失（{}…），可用同一份备份重新导入修复",
                    missing.len(),
                    shown
                );
            }
        }
        Ok(())
    }
    pub fn counts(&self) -> Result<Counts> {
        Ok(Counts {
            items: self.num("SELECT COUNT(*) FROM items")? as usize,
            text: self.num("SELECT COUNT(*) FROM items WHERE kind='text'")? as usize,
            images: self.num("SELECT COUNT(*) FROM items WHERE kind='image'")? as usize,
            with_remark: self.num("SELECT COUNT(*) FROM items WHERE remark<>''")? as usize,
            with_tags: self.num("SELECT COUNT(DISTINCT item_id) FROM item_tags")? as usize,
            tag_links: self.num("SELECT COUNT(*) FROM item_tags")? as usize,
            tags: self.num("SELECT COUNT(*) FROM tags")? as usize,
            tags_used: self.num("SELECT COUNT(DISTINCT tag_code) FROM item_tags")? as usize,
            usage: self.num("SELECT COUNT(*) FROM usage_log")? as usize,
            attachments: self.num("SELECT COUNT(*) FROM attachments")? as usize,
            referenced_attachments: self.num("SELECT COUNT(DISTINCT image_digest) FROM items WHERE kind='image' AND image_digest IS NOT NULL")? as usize,
            pins: self.num("SELECT COUNT(*) FROM tag_pins")? as usize,
            deleted_items: self.num("SELECT COUNT(*) FROM deleted_items")? as usize,
            deleted_tags: self.num("SELECT COUNT(*) FROM deleted_tags")? as usize,
        })
    }
    fn num(&self, sql: &str) -> Result<i64> {
        Ok(self.conn.query_row(sql, [], |r| r.get(0))?)
    }
    /// Tombstone totals as `(notes, tags)`. Counting with `COUNT(*)` avoids
    /// the full `snapshot()` that the deleted-items panel used to run twice
    /// per frame (it materialised every body, tag and attachment row).
    pub fn tombstone_counts(&self) -> Result<(usize, usize)> {
        Ok((
            self.num("SELECT COUNT(*) FROM deleted_items")? as usize,
            self.num("SELECT COUNT(*) FROM deleted_tags")? as usize,
        ))
    }
    fn attachment_file(&self, digest: &str) -> PathBuf {
        self.root.join("attachments").join(digest)
    }
    fn attachment_exists(&self, digest: &str) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM attachments WHERE digest=?)",
            params![digest],
            |r| r.get::<_, bool>(0),
        )?)
    }
    /// Whether a *note* already shows this image. Checking `attachments` alone
    /// was wrong: the importer deliberately keeps blobs that no note references
    /// and warns about them, so afterwards "相同图片记录已存在！" fired for an
    /// image the user could not find anywhere in the list.
    fn image_is_used(&self, digest: &str) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM items WHERE image_digest=?)",
            params![digest],
            |r| r.get::<_, bool>(0),
        )?)
    }
    pub fn attachment_bytes(&self, digest: &str) -> Result<Vec<u8>> {
        let expected: String = self
            .conn
            .query_row(
                "SELECT sha256 FROM attachments WHERE digest=?",
                params![digest],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| anyhow!("附件不存在"))?;
        let bytes = fs::read(self.attachment_file(digest))
            .with_context(|| format!("附件文件缺失：{digest}"))?;
        if sha256(&bytes) != expected {
            bail!("附件校验失败");
        }
        Ok(bytes)
    }
    pub fn import_file(&mut self, json: &Path) -> Result<ImportReport> {
        let (snapshot, files) = read_backup_parts(json)?;
        self.replace_from(snapshot, &files)
    }
    /// Replaces the whole database with a validated snapshot. Blobs are staged
    /// first, the SQL commit happens second and only then are the staged blobs
    /// published, so a failure at any step keeps the previous data usable.
    fn replace_from(
        &self,
        snapshot: Snapshot,
        files: &HashMap<String, PathBuf>,
    ) -> Result<ImportReport> {
        let previous = self.snapshot()?;
        let dir = self.root.join("attachments");
        fs::create_dir_all(&dir)?;
        let mut staged: Vec<(PathBuf, PathBuf)> = Vec::new();
        let mut published: Vec<PathBuf> = Vec::new();
        // Staging runs before the SQL transaction, so every early return in this
        // loop used to leave its already-written `<digest>.importing` files (up
        // to 10 MB each) in the attachment directory with nothing to clean them.
        let staged_result = (|| -> Result<()> {
            for a in &snapshot.attachments {
                let source = files
                    .get(&a.digest)
                    .ok_or_else(|| anyhow!("缺少附件字节"))?;
                let bytes = fs::read(source)
                    .with_context(|| format!("无法读取附件 {}", source.display()))?;
                if bytes.len() as u64 != a.bytes || sha256(&bytes) != a.sha256 {
                    bail!("导入过程中附件校验失败");
                }
                let dest = self.attachment_file(&a.digest);
                if dest.exists() {
                    let existing = fs::read(&dest)?;
                    if sha256(&existing) != a.sha256 {
                        bail!("已有附件与备份摘要不一致，停止导入并保留原数据");
                    }
                } else {
                    let temp = dir.join(format!("{}.importing", a.digest));
                    fs::write(&temp, &bytes)?;
                    staged.push((temp, dest));
                }
            }
            Ok(())
        })();
        if let Err(err) = staged_result {
            for (temp, _) in &staged {
                let _ = fs::remove_file(temp);
            }
            return Err(err);
        }
        let imported = self.import_rows(&snapshot);
        if let Err(err) = imported {
            for (temp, _) in &staged {
                let _ = fs::remove_file(temp);
            }
            return Err(err);
        }
        for (temp, dest) in &staged {
            if let Err(err) = fs::rename(temp, dest) {
                for done in &published {
                    let _ = fs::remove_file(done);
                }
                for (temp, _) in &staged {
                    let _ = fs::remove_file(temp);
                }
                let rollback = self.restore_snapshot(&previous);
                return Err(anyhow!(
                    "发布附件失败：{err}；回滚{}",
                    if rollback.is_ok() {
                        "成功"
                    } else {
                        "未完成，请使用导入前备份"
                    }
                ));
            }
            published.push(dest.clone());
        }
        let referenced: HashSet<&str> = snapshot
            .items
            .iter()
            .filter(|i| i.kind == "image" && !i.image_digest.is_empty())
            .map(|i| i.image_digest.as_str())
            .collect();
        let unreferenced = snapshot.attachments.len().saturating_sub(referenced.len());
        let mut warnings = Vec::new();
        if unreferenced > 0 {
            warnings.push(format!("保留了 {unreferenced} 个未被条目引用的原始附件"));
        }
        if !snapshot.deleted_items.is_empty() || !snapshot.deleted_tags.is_empty() {
            warnings.push("原备份的删除墓碑已保留在独立历史表里，不作为存活条目展示".into());
        }
        Ok(ImportReport {
            counts: self.counts()?,
            warnings,
        })
    }
    fn import_rows(&self, snapshot: &Snapshot) -> Result<()> {
        let tx = Tx::begin(&self.conn, "kuaite_import")?;
        write_snapshot(tx.connection(), snapshot)?;
        tx.execute("INSERT INTO meta(key,value) VALUES('imported_at',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![now_ms().to_string()])?;
        tx.commit()
    }
    fn restore_snapshot(&self, snapshot: &Snapshot) -> Result<()> {
        let tx = Tx::begin(&self.conn, "kuaite_restore")?;
        write_snapshot(tx.connection(), snapshot)?;
        tx.commit()
    }

    pub fn snapshot(&self) -> Result<Snapshot> {
        let mut item_stmt = self.conn.prepare("SELECT i.id,i.kind,i.content,i.remark,i.content_type,i.code_lang,i.created_ms,i.rev,COALESCE(i.image_digest,''),i.image_mime,i.image_bytes,COALESCE(u.count,0),COALESCE(u.use_at_ms,0) FROM items i LEFT JOIN usage_log u ON u.item_id=i.id ORDER BY i.created_ms DESC,i.id ASC")?;
        let mut items: Vec<Item> = item_stmt
            .query_map([], row_to_item)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut tag_stmt = self
            .conn
            .prepare("SELECT item_id,tag_code FROM item_tags ORDER BY item_id,rank")?;
        let links: Vec<(String, String)> = tag_stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut by_item: HashMap<String, Vec<String>> = HashMap::new();
        for (item_id, tag_code) in links {
            by_item.entry(item_id).or_default().push(tag_code);
        }
        for item in &mut items {
            item.tags = by_item.remove(&item.id).unwrap_or_default();
        }
        let tags = self
            .conn
            .prepare("SELECT code,name,explain,icon,rev FROM tags ORDER BY name")?
            .query_map([], |r| {
                Ok(Tag {
                    code: r.get(0)?,
                    name: r.get(1)?,
                    explain: r.get(2)?,
                    icon: r.get(3)?,
                    rev: r.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let usage = self
            .conn
            .prepare("SELECT item_id,count,use_at_ms,rev FROM usage_log ORDER BY use_at_ms DESC")?
            .query_map([], |r| {
                Ok(Usage {
                    item_id: r.get(0)?,
                    count: r.get(1)?,
                    use_at_ms: r.get(2)?,
                    rev: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let attachments = self
            .conn
            .prepare("SELECT digest,mime,bytes,sha256,rev FROM attachments ORDER BY digest")?
            .query_map([], |r| {
                Ok(Attachment {
                    digest: r.get(0)?,
                    mime: r.get(1)?,
                    bytes: r.get::<_, i64>(2)? as u64,
                    sha256: r.get(3)?,
                    rev: r.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut pin_stmt = self
            .conn
            .prepare("SELECT tag_code,item_ids FROM tag_pins")?;
        let pin_rows: Vec<(String, String)> = pin_stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let pins: Vec<Pin> = pin_rows
            .into_iter()
            .map(|(tag_code, item_ids)| Pin {
                tag_code,
                item_ids: split_pin(&item_ids),
            })
            .collect();
        let deleted_items: Vec<String> = self
            .conn
            .prepare("SELECT id FROM deleted_items ORDER BY id")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let deleted_tags: Vec<String> = self
            .conn
            .prepare("SELECT id FROM deleted_tags ORDER BY id")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Snapshot {
            schema: SCHEMA_VERSION,
            exported_at: now_ms(),
            items,
            tags,
            usage,
            attachments,
            pins,
            deleted_items,
            deleted_tags,
        })
    }
    /// Lightweight list of every live note: metadata and tags only, never the
    /// body. The desktop list holds this projection instead of a full snapshot,
    /// then loads bodies for the visible page on demand (`items_by_ids`).
    pub fn briefs(&self) -> Result<Vec<ItemBrief>> {
        let mut stmt = self.conn.prepare("SELECT i.id,i.kind,i.remark,i.code_lang,i.created_ms,i.rev,COALESCE(i.image_digest,''),i.image_mime,i.image_bytes,COALESCE(u.count,0),COALESCE(u.use_at_ms,0) FROM items i LEFT JOIN usage_log u ON u.item_id=i.id ORDER BY MAX(COALESCE(u.use_at_ms,0),i.created_ms) DESC, i.id ASC")?;
        let mut items: Vec<ItemBrief> = stmt
            .query_map([], row_to_brief)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut by_item: HashMap<String, Vec<String>> = HashMap::new();
        {
            let mut tag_stmt = self
                .conn
                .prepare("SELECT item_id,tag_code FROM item_tags ORDER BY item_id,rank")?;
            let mut rows = tag_stmt.query([])?;
            while let Some(row) = rows.next()? {
                let item_id: String = row.get(0)?;
                let tag_code: String = row.get(1)?;
                by_item.entry(item_id).or_default().push(tag_code);
            }
        }
        for item in &mut items {
            item.tags = by_item.remove(&item.id).unwrap_or_default();
        }
        Ok(items)
    }
    /// Fetch bodies for a small set of ids. Unknown ids are skipped. This is
    /// the only per-note text read on the rendering path.
    pub fn bodies(&self, ids: &[String]) -> Result<HashMap<String, String>> {
        let mut out = HashMap::with_capacity(ids.len());
        if ids.is_empty() {
            return Ok(out);
        }
        // Chunked at 500 ids keeps the SQL under SQLite's variable limit even
        // when a caller asks for every id.
        for chunk in ids.chunks(500) {
            let placeholders = std::iter::repeat("?")
                .take(chunk.len())
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!("SELECT id,content FROM items WHERE id IN ({placeholders})");
            let mut stmt = self.conn.prepare(&sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter()))?;
            while let Some(row) = rows.next()? {
                out.insert(row.get::<_, String>(0)?, row.get::<_, String>(1)?);
            }
        }
        Ok(out)
    }
    /// Build the `WHERE` fragment for a filter: every whitespace-separated
    /// term must occur in the note body (or remark), case-insensitively with
    /// Unicode lowercasing. Images match their remark only, as in the
    /// original plugin. Terms are escaped for `instr` by using the SQL
    /// function instead of LIKE, so `%`, `_` and regex metacharacters are
    /// literal.
    fn search_clause(q: &str) -> (String, Vec<String>) {
        let terms: Vec<String> = q.split_whitespace().map(str::to_string).collect();
        let mut sql = String::new();
        for _ in &terms {
            sql.push_str(" AND (kuaitie_has(CASE WHEN i.kind='image' THEN i.remark ELSE i.content || char(10) || i.remark END, ?))");
        }
        (sql, terms)
    }
    /// Matching ids for the main list, in the same order `query` uses, with
    /// the same tag filter. This runs inside SQLite so the app does not keep
    /// every note body in RAM just to type a search term.
    pub fn search_ids(&self, q: &str, tag: &str, limit: usize) -> Result<Vec<String>> {
        let (clause, terms) = Self::search_clause(q);
        let mut sql = String::from("SELECT i.id FROM items i WHERE 1=1");
        let mut params: Vec<rusqlite::types::Value> = Vec::new();
        if tag == "empty" {
            sql.push_str(" AND NOT EXISTS(SELECT 1 FROM item_tags it WHERE it.item_id=i.id)");
        } else if !tag.is_empty() {
            sql.push_str(
                " AND EXISTS(SELECT 1 FROM item_tags it WHERE it.item_id=i.id AND it.tag_code=?)",
            );
            params.push(tag.to_string().into());
        }
        sql.push_str(&clause);
        params.extend(terms.into_iter().map(rusqlite::types::Value::from));
        let pins = if tag.is_empty() || tag == "empty" {
            Vec::new()
        } else {
            self.pin_ids(tag)?
        };
        // Order in SQL by recency; pinned ids are applied after, exactly as
        // `query` does, so the two APIs cannot disagree on order.
        sql.push_str(" ORDER BY MAX(COALESCE((SELECT u.use_at_ms FROM usage_log u WHERE u.item_id=i.id),0),i.created_ms) DESC, i.id ASC");
        let mut stmt = self.conn.prepare(&sql)?;
        let mut ids: Vec<String> = stmt
            .query_map(rusqlite::params_from_iter(params.iter()), |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if !pins.is_empty() {
            let rank = |id: &str| {
                pins.iter()
                    .position(|pinned| pinned.as_str() == id)
                    .unwrap_or(usize::MAX)
            };
            ids.sort_by(|a, b| rank(a).cmp(&rank(b)));
        }
        ids.truncate(limit);
        Ok(ids)
    }
    /// Count notes with no tag at all, for the sidebar. `tags_with_counts`
    /// counts one link per tag and therefore cannot answer this.
    pub fn untagged_count(&self) -> Result<usize> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM items i WHERE NOT EXISTS(SELECT 1 FROM item_tags it WHERE it.item_id=i.id)",
            [],
            |r| r.get(0),
        )?;
        Ok(n as usize)
    }
    pub fn export_json(&self, path: &Path) -> Result<()> {
        let temp = path.with_extension("kuaite-exporting");
        fs::write(&temp, serde_json::to_vec(&self.snapshot()?)?)?;
        fs::rename(&temp, path)?;
        Ok(())
    }
    pub fn export_sqlite(&self, path: &Path) -> Result<()> {
        if path.exists() {
            bail!("导出目标已存在，请选择新文件名");
        }
        self.conn.execute(
            "VACUUM INTO ?1",
            params![path.to_string_lossy().to_string()],
        )?;
        Ok(())
    }
    pub fn get_item(&self, id: &str) -> Result<Option<Item>> {
        let found = {
            let mut item_stmt = self.conn.prepare("SELECT i.id,i.kind,i.content,i.remark,i.content_type,i.code_lang,i.created_ms,i.rev,COALESCE(i.image_digest,''),i.image_mime,i.image_bytes,COALESCE(u.count,0),COALESCE(u.use_at_ms,0) FROM items i LEFT JOIN usage_log u ON u.item_id=i.id WHERE i.id=?")?;
            let mut rows = item_stmt.query_map(params![id], row_to_item)?;
            rows.next().transpose()?
        };
        let Some(mut item) = found else {
            return Ok(None);
        };
        let tags = {
            let mut tag_stmt = self
                .conn
                .prepare("SELECT tag_code FROM item_tags WHERE item_id=? ORDER BY rank")?;
            let rows: Vec<String> = tag_stmt
                .query_map(params![id], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        item.tags = tags;
        Ok(Some(item))
    }
    fn item_brief(&self, id: &str) -> Result<Option<(String, String)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT kind,COALESCE(image_digest,'') FROM items WHERE id=?",
                params![id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?)
    }
    /// Duplicate detection for text notes. The probe is already Rust-trimmed and
    /// SQLite compares against the same character set, which is what the
    /// original plugin's `content.trim() === trimmed` check did.
    fn text_exists(&self, trimmed: &str, except: Option<&str>) -> Result<bool> {
        let found = match except {
            Some(id) => self.conn.query_row(
                &format!("SELECT EXISTS(SELECT 1 FROM items WHERE kind='text' AND trim(content,{SQL_TRIM_SET})=? AND id<>?)"),
                params![trimmed, id], |r| r.get::<_, bool>(0))?,
            None => self.conn.query_row(
                &format!("SELECT EXISTS(SELECT 1 FROM items WHERE kind='text' AND trim(content,{SQL_TRIM_SET})=?)"),
                params![trimmed], |r| r.get::<_, bool>(0))?,
        };
        Ok(found)
    }
    pub fn tags_with_counts(&self) -> Result<Vec<(Tag, i64)>> {
        Ok(self.conn.prepare("SELECT t.code,t.name,t.explain,t.icon,t.rev,COUNT(it.item_id) FROM tags t LEFT JOIN item_tags it ON it.tag_code=t.code GROUP BY t.code ORDER BY t.name")?
            .query_map([], |r| Ok((Tag { code: r.get(0)?, name: r.get(1)?, explain: r.get(2)?, icon: r.get(3)?, rev: r.get(4)? }, r.get(5)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }
    pub fn pin_ids(&self, tag: &str) -> Result<Vec<String>> {
        let stored: Option<String> = self
            .conn
            .query_row(
                "SELECT item_ids FROM tag_pins WHERE tag_code=?",
                params![tag],
                |r| r.get(0),
            )
            .optional()?;
        Ok(split_pin(&stored.unwrap_or_default()))
    }
    /// Every pin list in one query. `refresh()` used to call `pin_ids` once per
    /// tag, which on a migrated library meant ~13k round trips per save.
    pub fn all_pins(&self) -> Result<HashMap<String, Vec<String>>> {
        let mut stmt = self
            .conn
            .prepare("SELECT tag_code,item_ids FROM tag_pins")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = HashMap::new();
        for row in rows {
            let (code, ids) = row?;
            out.insert(code, split_pin(&ids));
        }
        Ok(out)
    }
    /// Pinned ids follow the list order the caller sends. Ids that no longer
    /// exist are dropped so a pin list can never dangle.
    pub fn set_pins(&self, tag: &str, ids: &[String]) -> Result<()> {
        if tag.is_empty() || tag == "empty" {
            bail!("请选择标签");
        }
        let mut seen = HashSet::new();
        let mut kept: Vec<String> = Vec::new();
        for id in ids {
            if !seen.insert(id.as_str()) {
                continue;
            }
            if self.item_brief(id)?.is_some() {
                kept.push(id.clone());
            }
        }
        if kept.is_empty() {
            self.conn
                .execute("DELETE FROM tag_pins WHERE tag_code=?", params![tag])?;
            return Ok(());
        }
        if !self.tag_exists(tag)? {
            bail!("标签不存在");
        }
        self.conn.execute("INSERT INTO tag_pins(tag_code,item_ids) VALUES(?,?) ON CONFLICT(tag_code) DO UPDATE SET item_ids=excluded.item_ids", params![tag, kept.join("\u{1f}")])?;
        Ok(())
    }
    fn tag_exists(&self, code: &str) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM tags WHERE code=?)",
            params![code],
            |r| r.get::<_, bool>(0),
        )?)
    }
    /// Search is performed on a consistent snapshot so a 16k+ note library and
    /// multi-term queries cannot disagree with the visible list. Every term must
    /// match content or remark, case-insensitively (Unicode lowercasing, the
    /// same folding the original JavaScript RegExp used); images match their
    /// remark only. Pinned notes come first in pin order, then the most
    /// recently used or created notes.
    pub fn query(&self, q: &str, tag: &str, limit: usize) -> Result<Vec<Item>> {
        let (clause, terms) = Self::search_clause(q);
        let mut sql = String::from("SELECT i.id,i.kind,i.content,i.remark,i.content_type,i.code_lang,i.created_ms,i.rev,COALESCE(i.image_digest,''),i.image_mime,i.image_bytes,COALESCE(u.count,0),COALESCE(u.use_at_ms,0) FROM items i LEFT JOIN usage_log u ON u.item_id=i.id WHERE 1=1");
        let mut params: Vec<rusqlite::types::Value> = Vec::new();
        if tag == "empty" {
            sql.push_str(" AND NOT EXISTS(SELECT 1 FROM item_tags it WHERE it.item_id=i.id)");
        } else if !tag.is_empty() {
            sql.push_str(
                " AND EXISTS(SELECT 1 FROM item_tags it WHERE it.item_id=i.id AND it.tag_code=?)",
            );
            params.push(tag.to_string().into());
        }
        sql.push_str(&clause);
        params.extend(terms.into_iter().map(rusqlite::types::Value::from));
        sql.push_str(" ORDER BY MAX(COALESCE(u.use_at_ms,0),i.created_ms) DESC, i.id ASC");
        // Pins are re-ordered in Rust and may sit anywhere in recency order, so
        // the SQL bound is only safe when there are none. Without it, CLI
        // `search` (default `--limit 20`) materialised every matching body —
        // the whole library on a broad query — before throwing the rest away.
        let pins = if tag.is_empty() || tag == "empty" {
            Vec::new()
        } else {
            self.pin_ids(tag)?
        };
        if pins.is_empty() {
            sql.push_str(" LIMIT ?");
            params.push((limit.min(i64::MAX as usize) as i64).into());
        }
        let mut stmt = self.conn.prepare(&sql)?;
        let mut items: Vec<Item> = stmt
            .query_map(rusqlite::params_from_iter(params.iter()), row_to_item)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        if !pins.is_empty() {
            let rank = |id: &str| {
                pins.iter()
                    .position(|pinned| pinned.as_str() == id)
                    .unwrap_or(usize::MAX)
            };
            items.sort_by_key(|item| rank(&item.id));
        }
        items.truncate(limit);
        // Attach tags only to the rows actually returned. A broad query on a
        // 16k library no longer runs one tag query per matched note.
        if !items.is_empty() {
            let mut tag_stmt = self
                .conn
                .prepare("SELECT tag_code FROM item_tags WHERE item_id=? ORDER BY rank")?;
            for item in &mut items {
                item.tags = tag_stmt
                    .query_map(params![&item.id], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
            }
        }
        Ok(items)
    }
    /// Add a text note. Callers normally pass `normalize_capture` output.
    pub fn add_text(
        &self,
        content: &str,
        remark: &str,
        tags: &[String],
        code_lang: &str,
    ) -> Result<Item> {
        let trimmed = content.trim();
        if trimmed.is_empty() {
            bail!("内容为空");
        }
        if self.text_exists(trimmed, None)? {
            bail!("相同内容记录已存在！");
        }
        self.validate_tags(tags)?;
        let remark = remark.trim();
        let content_type = if code_lang.is_empty() { "" } else { "code" };
        let ms = now_ms();
        let mut id = format!("collection/collect/{ms}");
        while self.item_brief(&id)?.is_some() {
            id.push('x');
        }
        let tx = Tx::begin(&self.conn, "kuaite_add_text")?;
        tx.execute("INSERT INTO items(id,kind,content,remark,content_type,code_lang,created_ms,rev,image_digest,image_mime,image_bytes) VALUES(?,'text',?,?,?,?,?,'1-local',NULL,'',0)",
            params![id, content, remark, content_type, code_lang, ms])?;
        for (rank, tag) in tags.iter().enumerate() {
            tx.execute(
                "INSERT INTO item_tags(item_id,tag_code,rank) VALUES(?,?,?)",
                params![id, tag, rank as i64],
            )?;
        }
        tx.commit()?;
        self.get_item(&id)?.ok_or_else(|| anyhow!("新增记录丢失"))
    }
    fn validate_tags(&self, tags: &[String]) -> Result<()> {
        let mut seen = HashSet::new();
        for tag in tags {
            if !seen.insert(tag.as_str()) {
                bail!("标签重复");
            }
            if !self.tag_exists(tag)? {
                bail!("标签不存在");
            }
        }
        Ok(())
    }
    pub fn update_item(
        &self,
        id: &str,
        content: &str,
        remark: &str,
        tags: &[String],
        code_lang: &str,
    ) -> Result<Item> {
        let old = self.get_item(id)?.ok_or_else(|| anyhow!("记录不存在"))?;
        let trimmed = content.trim();
        if trimmed.is_empty() {
            bail!("内容为空");
        }
        if self.text_exists(trimmed, Some(id))? {
            bail!("相同内容记录已存在！");
        }
        self.validate_tags(tags)?;
        let remark = remark.trim();
        let content_type = if code_lang.is_empty() { "" } else { "code" };
        let rev = bump_rev(&old.rev);
        let tx = Tx::begin(&self.conn, "kuaite_update_item")?;
        tx.execute("UPDATE items SET kind='text',content=?,remark=?,content_type=?,code_lang=?,rev=?,image_digest=NULL,image_mime='',image_bytes=0 WHERE id=?",
            params![content, remark, content_type, code_lang, rev, id])?;
        let mut drop_digest: Option<String> = None;
        if old.kind == "image" && !old.image_digest.is_empty() {
            let shared: i64 = tx.query_row(
                "SELECT COUNT(*) FROM items WHERE image_digest=?",
                params![old.image_digest],
                |r| r.get(0),
            )?;
            if shared == 0 {
                tx.execute(
                    "DELETE FROM attachments WHERE digest=?",
                    params![old.image_digest],
                )?;
                drop_digest = Some(old.image_digest.clone());
            }
        }
        tx.execute("DELETE FROM item_tags WHERE item_id=?", params![id])?;
        for (rank, tag) in tags.iter().enumerate() {
            tx.execute(
                "INSERT INTO item_tags(item_id,tag_code,rank) VALUES(?,?,?)",
                params![id, tag, rank as i64],
            )?;
        }
        if let Err(err) = tx.commit() {
            if let Some(path) = new_blob.take() {
                let _ = fs::remove_file(path);
            }
            return Err(err);
        }
        if let Some(digest) = drop_digest {
            let _ = fs::remove_file(self.attachment_file(&digest));
        }
        self.get_item(id)?.ok_or_else(|| anyhow!("编辑记录丢失"))
    }
    /// Convert a text note to an image or replace its image. The new blob is
    /// written only once the bytes are known, and removed again if the SQL side
    /// fails, so a failed edit never leaves an orphan file behind.
    pub fn update_image_item(
        &self,
        id: &str,
        bytes: &[u8],
        mime: &str,
        remark: &str,
        tags: &[String],
    ) -> Result<Item> {
        let old = self.get_item(id)?.ok_or_else(|| anyhow!("记录不存在"))?;
        if !valid_mime(mime) {
            bail!("只支持 png、jpg 图片文件");
        }
        if bytes.is_empty() {
            bail!("图片数据为空");
        }
        if bytes.len() as u64 > MAX_IMAGE_BYTES {
            bail!("图片大小超过 10 M");
        }
        if mime == "image/png" && !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            bail!("PNG 图片数据无效");
        }
        if mime != "image/png" && !bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            bail!("JPEG 图片数据无效");
        }
        let remark = remark.trim();
        if tags.is_empty() && remark.is_empty() {
            bail!("需要标签或备注，以便搜索记录的图片");
        }
        self.validate_tags(tags)?;
        let digest = sha256(bytes);
        let same = old.kind == "image" && old.image_digest == digest;
        if !same && self.image_is_used(&digest)? {
            bail!("相同图片记录已存在！");
        }
        let mut new_blob: Option<PathBuf> = None;
        if !same {
            fs::create_dir_all(self.root.join("attachments"))?;
            let path = self.attachment_file(&digest);
            let temp = path.with_extension("adding");
            // An orphan blob left by an earlier import may already be on disk;
            // in that case only the `attachments` row is missing, so do not
            // rewrite (or later delete) a file that is still the same bytes.
            if !path.exists() {
                if let Err(err) = fs::write(&temp, bytes).and_then(|_| fs::rename(&temp, &path)) {
                    let _ = fs::remove_file(&temp);
                    return Err(err.into());
                }
                new_blob = Some(path);
            }
        }
        let rev = bump_rev(&old.rev);
        let tx = match Tx::begin(&self.conn, "kuaite_update_image") {
            Ok(tx) => tx,
            Err(err) => {
                if let Some(path) = new_blob.take() {
                    let _ = fs::remove_file(path);
                }
                return Err(err);
            }
        };
        let mut drop_digest: Option<String> = None;
        let result = (|| -> Result<()> {
            if !same {
                tx.execute("INSERT OR IGNORE INTO attachments(digest,mime,bytes,sha256,rev) VALUES(?,?,?,?,'1-local')",
                    params![digest, mime, bytes.len() as i64, digest])?;
            }
            tx.execute("UPDATE items SET kind='image',content='',remark=?,content_type='',code_lang='',rev=?,image_digest=?,image_mime=?,image_bytes=? WHERE id=?",
                params![remark, rev, digest, mime, bytes.len() as i64, id])?;
            tx.execute("DELETE FROM item_tags WHERE item_id=?", params![id])?;
            for (rank, tag) in tags.iter().enumerate() {
                tx.execute(
                    "INSERT INTO item_tags(item_id,tag_code,rank) VALUES(?,?,?)",
                    params![id, tag, rank as i64],
                )?;
            }
            if old.kind == "image" && !same && !old.image_digest.is_empty() {
                let shared: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM items WHERE image_digest=?",
                    params![old.image_digest],
                    |r| r.get(0),
                )?;
                if shared == 0 {
                    tx.execute(
                        "DELETE FROM attachments WHERE digest=?",
                        params![old.image_digest],
                    )?;
                    drop_digest = Some(old.image_digest.clone());
                }
            }
            Ok(())
        })();
        if let Err(err) = result {
            drop(tx);
            if let Some(path) = new_blob.take() {
                let _ = fs::remove_file(path);
            }
            return Err(err);
        }
        if let Err(err) = tx.commit() {
            if let Some(path) = new_blob.take() {
                let _ = fs::remove_file(path);
            }
            return Err(err);
        }
        if let Some(digest) = drop_digest {
            let _ = fs::remove_file(self.attachment_file(&digest));
        }
        self.get_item(id)?.ok_or_else(|| anyhow!("编辑记录丢失"))
    }
    /// Deletes notes, keeps tombstones, drops now unused blobs and rewrites the
    /// pin lists once from the pre-delete state so deleting several notes at a
    /// time can never resurrect an id.
    pub fn delete_items(&self, ids: &[String]) -> Result<usize> {
        let pin_rows: Vec<(String, String)> = self
            .conn
            .prepare("SELECT tag_code,item_ids FROM tag_pins")?
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let pins: Vec<(String, Vec<String>)> = pin_rows
            .into_iter()
            .map(|(code, ids)| (code, split_pin(&ids)))
            .collect();
        let tx = Tx::begin(&self.conn, "kuaite_delete_items")?;
        let mut removed: HashSet<String> = HashSet::new();
        let mut removed_attachments: Vec<String> = Vec::new();
        let mut count = 0usize;
        for id in ids {
            if removed.contains(id.as_str()) {
                continue;
            }
            let Some((kind, digest)) = self.item_brief(id)? else {
                continue;
            };
            tx.execute("DELETE FROM items WHERE id=?", params![id])?;
            tx.execute("DELETE FROM usage_log WHERE item_id=?", params![id])?;
            tx.execute(
                "INSERT OR IGNORE INTO deleted_items(id) VALUES(?)",
                params![id],
            )?;
            if kind == "image" && !digest.is_empty() {
                let shared: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM items WHERE image_digest=?",
                    params![digest],
                    |r| r.get(0),
                )?;
                if shared == 0 {
                    tx.execute("DELETE FROM attachments WHERE digest=?", params![digest])?;
                    removed_attachments.push(digest);
                }
            }
            removed.insert(id.clone());
            count += 1;
        }
        for (code, pinned) in &pins {
            let kept: Vec<&str> = pinned
                .iter()
                .filter(|id| !removed.contains(id.as_str()))
                .map(|id| id.as_str())
                .collect();
            if kept.len() == pinned.len() {
                continue;
            }
            if kept.is_empty() {
                tx.execute("DELETE FROM tag_pins WHERE tag_code=?", params![code])?;
            } else {
                tx.execute(
                    "UPDATE tag_pins SET item_ids=? WHERE tag_code=?",
                    params![kept.join("\u{1f}"), code],
                )?;
            }
        }
        tx.commit()?;
        for digest in removed_attachments {
            let _ = fs::remove_file(self.attachment_file(&digest));
        }
        Ok(count)
    }
    pub fn add_tag(&self, name: &str) -> Result<Tag> {
        let name = name.trim();
        self.validate_tag_name(name)?;
        if self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM tags WHERE name=?)",
            params![name],
            |r| r.get::<_, bool>(0),
        )? {
            bail!("已存在相同标签!");
        }
        let tag = Tag {
            code: legacy_tag_code(name),
            name: name.to_string(),
            explain: "标签".into(),
            icon: "tag.png".into(),
            rev: "1-local".into(),
        };
        if self.tag_exists(&tag.code)? {
            bail!("标签代码冲突");
        }
        self.conn.execute(
            "INSERT INTO tags(code,name,explain,icon,rev) VALUES(?,?,?,?,?)",
            params![tag.code, tag.name, tag.explain, tag.icon, tag.rev],
        )?;
        Ok(tag)
    }
    fn validate_tag_name(&self, name: &str) -> Result<()> {
        if name.is_empty() {
            bail!("标签为空");
        }
        if name.chars().count() > 60 {
            bail!("标签长度不能超过 60");
        }
        Ok(())
    }
    /// Renaming creates the new code (MD5 of the new name) and moves the links
    /// and pin list in one transaction, so no note can be orphaned.
    pub fn rename_tag(&self, old: &str, name: &str) -> Result<Tag> {
        let name = name.trim();
        self.validate_tag_name(name)?;
        let (before, old_explain, old_icon, old_rev): (String, String, String, String) = self
            .conn
            .query_row(
                "SELECT name,explain,icon,rev FROM tags WHERE code=?",
                params![old],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?
            .ok_or_else(|| anyhow!("标签不存在"))?;
        if before == name {
            return self
                .tags_with_counts()?
                .into_iter()
                .find(|(t, _)| t.code == old)
                .map(|(t, _)| t)
                .ok_or_else(|| anyhow!("标签不存在"));
        }
        if self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM tags WHERE name=?)",
            params![name],
            |r| r.get::<_, bool>(0),
        )? {
            bail!("已存在相同标签!");
        }
        // Keep the imported metadata: a rename is not supposed to reset the
        // label's own description/icon or invent a different rev scheme.
        let tag = Tag {
            code: legacy_tag_code(name),
            name: name.to_string(),
            explain: old_explain,
            icon: old_icon,
            rev: bump_rev(&old_rev),
        };
        if self.tag_exists(&tag.code)? {
            bail!("标签代码冲突");
        }
        let tx = Tx::begin(&self.conn, "kuaite_rename_tag")?;
        // ON UPDATE CASCADE already covers this; the explicit statements keep the
        // behaviour identical on older bundled SQLite builds.
        tx.execute(
            "INSERT INTO tags(code,name,explain,icon,rev) VALUES(?,?,?,?,?)",
            params![tag.code, tag.name, tag.explain, tag.icon, tag.rev],
        )?;
        tx.execute(
            "UPDATE item_tags SET tag_code=? WHERE tag_code=?",
            params![tag.code, old],
        )?;
        tx.execute(
            "UPDATE tag_pins SET tag_code=? WHERE tag_code=?",
            params![tag.code, old],
        )?;
        tx.execute("DELETE FROM tags WHERE code=?", params![old])?;
        tx.commit()?;
        Ok(tag)
    }
    pub fn delete_tag(&self, code: &str) -> Result<()> {
        if !self.tag_exists(code)? {
            bail!("标签不存在");
        }
        let tx = Tx::begin(&self.conn, "kuaite_delete_tag")?;
        tx.execute("DELETE FROM item_tags WHERE tag_code=?", params![code])?;
        tx.execute("DELETE FROM tag_pins WHERE tag_code=?", params![code])?;
        tx.execute("DELETE FROM tags WHERE code=?", params![code])?;
        tx.execute(
            "INSERT OR IGNORE INTO deleted_tags(id) VALUES(?)",
            params![code],
        )?;
        tx.commit()?;
        Ok(())
    }
    pub fn batch_add_tags(&self, ids: &[String], tags: &[String]) -> Result<usize> {
        self.validate_tags(tags)?;
        let tx = Tx::begin(&self.conn, "kuaite_batch_tags")?;
        let mut added = 0usize;
        for id in ids {
            if self.item_brief(id)?.is_none() {
                bail!("记录不存在");
            }
            for tag in tags {
                let rank: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM item_tags WHERE item_id=?",
                    params![id],
                    |r| r.get(0),
                )?;
                added += tx.execute(
                    "INSERT OR IGNORE INTO item_tags(item_id,tag_code,rank) VALUES(?,?,?)",
                    params![id, tag, rank],
                )?;
            }
        }
        tx.commit()?;
        Ok(added)
    }
    pub fn record_use(&self, id: &str) -> Result<i64> {
        if self.item_brief(id)?.is_none() {
            bail!("记录不存在");
        }
        let now = now_ms();
        self.conn.execute("INSERT INTO usage_log(item_id,count,use_at_ms,rev) VALUES(?,1,?,'local') ON CONFLICT(item_id) DO UPDATE SET count=count+1,use_at_ms=excluded.use_at_ms,rev='local'", params![id, now])?;
        Ok(now)
    }
    /// Adds a PNG/JPEG from disk. The caller's original file is never changed and
    /// is never read past the 10 MB limit.
    pub fn add_image(&self, file: &Path, remark: &str, tags: &[String]) -> Result<Item> {
        let meta =
            fs::metadata(file).with_context(|| format!("无法读取图片 {}", file.display()))?;
        if !meta.is_file() {
            bail!("不是图片文件 {}", file.display());
        }
        if meta.len() > MAX_IMAGE_BYTES {
            bail!("图片大小超过 10 M");
        }
        let bytes = fs::read(file).with_context(|| format!("无法读取图片 {}", file.display()))?;
        if bytes.len() as u64 > MAX_IMAGE_BYTES {
            bail!("图片大小超过 10 M");
        }
        let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            "image/png"
        } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            "image/jpeg"
        } else {
            bail!("只支持 png、jpg 图片文件");
        };
        self.add_image_bytes(&bytes, mime, remark, tags)
    }
    pub fn add_image_bytes(
        &self,
        bytes: &[u8],
        mime: &str,
        remark: &str,
        tags: &[String],
    ) -> Result<Item> {
        if !valid_mime(mime) {
            bail!("只支持 png、jpg 图片文件");
        }
        if bytes.is_empty() {
            bail!("图片数据为空");
        }
        if bytes.len() as u64 > MAX_IMAGE_BYTES {
            bail!("图片大小超过 10 M");
        }
        if mime == "image/png" && !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            bail!("PNG 图片数据无效");
        }
        if mime != "image/png" && !bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            bail!("JPEG 图片数据无效");
        }
        let remark = remark.trim();
        if tags.is_empty() && remark.is_empty() {
            bail!("需要标签或备注，以便搜索记录的图片");
        }
        self.validate_tags(tags)?;
        let digest = sha256(bytes);
        if self.image_is_used(&digest)? {
            bail!("相同图片记录已存在！");
        }
        fs::create_dir_all(self.root.join("attachments"))?;
        let path = self.attachment_file(&digest);
        let temp = path.with_extension("adding");
        let reused = self.attachment_exists(&digest)?;
        if reused {
            // The importer keeps unreferenced blobs on purpose, so this file can
            // already exist while no note points at it. Reuse it instead of
            // failing on the primary key.
            if !path.exists() {
                if let Err(err) = fs::write(&temp, bytes).and_then(|_| fs::rename(&temp, &path)) {
                    let _ = fs::remove_file(&temp);
                    return Err(err.into());
                }
            }
        } else {
            // A failed write/rename leaves the partial file behind; clean it up on
            // every early exit instead of leaking up to 10 MB per attempt.
            if let Err(err) = fs::write(&temp, bytes).and_then(|_| fs::rename(&temp, &path)) {
                let _ = fs::remove_file(&temp);
                return Err(err.into());
            }
        }
        let ms = now_ms();
        let mut id = format!("collection/collect/{ms}");
        while self.item_brief(&id)?.is_some() {
            id.push('x');
        }
        let tx = match Tx::begin(&self.conn, "kuaite_add_image") {
            Ok(tx) => tx,
            Err(err) => {
                if !reused {
                    let _ = fs::remove_file(&path);
                }
                return Err(err);
            }
        };
        let result = (|| -> Result<()> {
            if !reused {
                tx.execute(
                    "INSERT INTO attachments(digest,mime,bytes,sha256,rev) VALUES(?,?,?,?,'1-local')",
                    params![digest, mime, bytes.len() as i64, digest],
                )?;
            }
            tx.execute("INSERT INTO items(id,kind,content,remark,content_type,code_lang,created_ms,rev,image_digest,image_mime,image_bytes) VALUES(?,'image','',?,'','',?,'1-local',?,?,?)",
                params![id, remark, ms, digest, mime, bytes.len() as i64])?;
            for (rank, tag) in tags.iter().enumerate() {
                tx.execute(
                    "INSERT INTO item_tags(item_id,tag_code,rank) VALUES(?,?,?)",
                    params![id, tag, rank as i64],
                )?;
            }
            Ok(())
        })();
        if let Err(err) = result {
            drop(tx);
            if !reused {
                let _ = fs::remove_file(&path);
            }
            return Err(err);
        }
        if let Err(err) = tx.commit() {
            // The transaction rolled back, so the freshly published blob is not
            // referenced by anything; drop it instead of leaving an orphan.
            if !reused {
                let _ = fs::remove_file(&path);
            }
            return Err(err);
        }
        self.get_item(&id)?.ok_or_else(|| anyhow!("新增图片丢失"))
    }
}

/// Pin lists are stored as `\u{1f}` separated item ids.
#[cfg(feature = "rusqlite")]
fn split_pin(stored: &str) -> Vec<String> {
    stored
        .split('\u{1f}')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

#[cfg(all(test, feature = "rusqlite"))]
mod tests {
    use super::*;
    #[test]
    fn legacy_hash_known_vectors() {
        assert_eq!(legacy_tag_code("abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            legacy_tag_code("中文标签"),
            "0fa804714d7b4b828f0b118ce78cef5b"
        );
    }
    #[test]
    fn backup_b64() {
        assert_eq!(
            decode_digest("md5-BmqNPjcJXWVijL6TaC7USA==").unwrap(),
            "066a8d3e37095d65628cbe93682ed448"
        );
    }
    #[test]
    fn normalizer_matches_javascript_original() {
        // Expected strings were produced by the original plugin regex
        // in Node.js, not guessed from Rust trim/lines behavior.
        assert_eq!(normalize_capture("  a \t\r\n  b  \r\n"), "a\r\nb\r\n");
        assert_eq!(normalize_capture("  a  \n    b   \n"), "a\n  b\n");
        assert_eq!(normalize_capture("  only  "), "only");
        assert_eq!(
            normalize_capture("\tfirst\n\t\tsecond  \n"),
            "first\n\tsecond\n"
        );
        assert_eq!(normalize_capture("one\n\n two \n\n"), "one\n\n two\n\n");
        assert_eq!(
            normalize_capture("  first\n\tsecond \r\n\r\n"),
            " first\nsecond\r\n\r\n"
        );
        assert_eq!(normalize_capture("  \t a\r b \n c"), " \t a\rb\nc");
        assert_eq!(normalize_capture("  \n  x \n  "), "\nx\n");
        assert_eq!(
            normalize_capture("\u{feff}  a  \u{3000}\n\u{00a0} b\u{00a0}\n"),
            " a\nb\n"
        );
        assert_eq!(normalize_capture("   "), "");
        assert_eq!(normalize_capture("\n\n"), "\n\n");
        assert_eq!(
            normalize_capture("a\u{2028} b \u{2028}c\u{2029}d\t"),
            "a\u{2028} b \u{2028}c\u{2029}d"
        );
    }
    #[test]
    fn crud_and_search() {
        let e = Engine::open_in_memory().unwrap();
        let a = e.add_tag("Rust 语言").unwrap();
        let b = e.add_tag("数据库").unwrap();
        let i = e
            .add_text("fn main() {}\r\n", "例子", &[a.code.clone()], "rust")
            .unwrap();
        assert!(e.add_text(" fn main() {} ", "", &[], "").is_err());
        let found = e.query("MAIN", "", 100).unwrap();
        assert_eq!(found.len(), 1);
        assert!(e.query("fn zzz", "", 100).unwrap().is_empty());
        assert!(e.query("main rust", "", 100).unwrap().is_empty());
        assert_eq!(e.query("main 例子", "", 100).unwrap().len(), 1);
        assert_eq!(e.query("", "empty", 100).unwrap().len(), 0);
        e.set_pins(&a.code, &[i.id.clone()]).unwrap();
        assert_eq!(e.pin_ids(&a.code).unwrap(), vec![i.id.clone()]);
        let renamed = e.rename_tag(&a.code, "新名字").unwrap();
        assert_eq!(e.pin_ids(&renamed.code).unwrap(), vec![i.id.clone()]);
        assert!(e.record_use(&i.id).unwrap() > 0);
        let updated = e
            .update_item(&i.id, "new body", "r", &[b.code.clone()], "")
            .unwrap();
        assert_eq!(updated.tags, vec![b.code.clone()]);
        assert_eq!(updated.use_count, 1);
        e.delete_tag(&b.code).unwrap();
        assert_eq!(e.get_item(&i.id).unwrap().unwrap().tags.len(), 0);
        assert_eq!(e.delete_items(&[i.id.clone()]).unwrap(), 1);
        assert!(e.get_item(&i.id).unwrap().is_none());
        assert_eq!(e.counts().unwrap().pins, 0);
        assert_eq!(e.counts().unwrap().deleted_items, 1);
    }
    #[test]
    fn image_round_trip_and_shared_blob() {
        let dir = std::env::temp_dir().join(format!("kuaitie-test-{}", now_ms()));
        fs::create_dir_all(&dir).unwrap();
        let e = Engine::open(&dir.join("k.db")).unwrap();
        let t = e.add_tag("截图").unwrap();
        let png = b"\x89PNG\r\n\x1a\nsynthetic-image";
        let i = e
            .add_image_bytes(png, "image/png", "", &[t.code.clone()])
            .unwrap();
        assert_eq!(i.image_digest, sha256(png));
        assert_eq!(e.attachment_bytes(&i.image_digest).unwrap(), png.to_vec());
        assert!(e.add_image_bytes(png, "image/png", "", &[]).is_err());
        assert_eq!(e.counts().unwrap().referenced_attachments, 1);
        e.integrity_check().unwrap();
        e.delete_items(&[i.id.clone()]).unwrap();
        assert!(e.attachment_bytes(&i.image_digest).is_err());
        e.integrity_check().unwrap();
        drop(e);
        fs::remove_dir_all(&dir).unwrap();
    }
    #[test]
    fn whitespace_only_text_note_is_preserved_on_import() {
        let dir = std::env::temp_dir().join(format!("kuaitie-empty-note-{}", now_ms()));
        let bdir = dir.join("backup");
        fs::create_dir_all(&bdir).unwrap();
        let doc = serde_json::json!({
            "format": "utools-collection-backup",
            "formatVersion": 1,
            "tags": [{"code": "tag-a", "name": "旧标签"}],
            "attachments": [],
            "items": [
                {"id": "collection/collect/1", "type": "text", "content": "   \r\n ", "remark": "只有备注", "createdMs": 10, "tags": [{"code": "tag-a"}]},
                {"id": "collection/collect/2", "type": "text", "content": "   ", "createdMs": 11, "tags": []}
            ],
            "usage": [],
            "deleted": {}
        });
        let file = bdir.join("backup.json");
        fs::write(&file, serde_json::to_vec(&doc).unwrap()).unwrap();
        let mut e = Engine::open(&dir.join("k.db")).unwrap();
        let report = e.import_file(&file).unwrap();
        assert_eq!(report.counts.text, 2);
        assert_eq!(e.query("只有备注", "", 10).unwrap().len(), 1);
        e.integrity_check().unwrap();
        drop(e);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_engine_reports_zero_counts() {
        let e = Engine::open_in_memory().unwrap();
        let c = e.counts().unwrap();
        assert_eq!(c.items, 0);
        assert_eq!(c.with_tags, 0);
        assert_eq!(c.tag_links, 0);
        assert_eq!(c.attachments, 0);
        assert!(e.query("x", "", 10).unwrap().is_empty());
        e.integrity_check().unwrap();
    }
    #[test]
    fn pins_sort_first_and_multi_delete_keeps_pin_lists() {
        let e = Engine::open_in_memory().unwrap();
        let t = e.add_tag("置顶").unwrap();
        // Pins only apply to a tag view, which is how the UI uses them.
        let a = e.add_text("置顶条目甲", "", &[t.code.clone()], "").unwrap();
        let b = e.add_text("普通条目乙", "", &[t.code.clone()], "").unwrap();
        let c = e.add_text("置顶条目丙", "", &[t.code.clone()], "").unwrap();
        e.set_pins(&t.code, &[a.id.clone(), c.id.clone()]).unwrap();
        let rows = e.query("", &t.code, 10).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].id, a.id);
        assert_eq!(rows[1].id, c.id);
        assert_eq!(rows[2].id, b.id);
        assert_eq!(e.delete_items(&[a.id.clone(), c.id.clone()]).unwrap(), 2);
        assert!(e.pin_ids(&t.code).unwrap().is_empty());
        assert_eq!(e.counts().unwrap().pins, 0);
        e.set_pins(&t.code, &[b.id.clone()]).unwrap();
        assert_eq!(e.pin_ids(&t.code).unwrap(), vec![b.id.clone()]);
    }
    #[test]
    fn json_import_roundtrip_preserves_references_and_unreferenced_blobs() {
        let dir = std::env::temp_dir().join(format!("kuaite-import-test-{}", now_ms()));
        let bdir = dir.join("backup");
        fs::create_dir_all(bdir.join("attachments")).unwrap();
        let png1 = b"\x89PNG\r\n\x1a\nfirst-synthetic-png";
        let png2 = b"\x89PNG\r\n\x1a\nsecond-synthetic-png";
        fs::write(bdir.join("attachments/a.png"), png1).unwrap();
        fs::write(bdir.join("attachments/b.png"), png2).unwrap();
        let enc = |b: &[u8]| {
            let table = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let mut out = String::from("md5-");
            for ch in b.chunks(3) {
                let n = ((ch[0] as u32) << 16)
                    | ((ch.get(1).copied().unwrap_or(0) as u32) << 8)
                    | (ch.get(2).copied().unwrap_or(0) as u32);
                out.push(table[((n >> 18) & 63) as usize] as char);
                out.push(table[((n >> 12) & 63) as usize] as char);
                out.push(if ch.len() > 1 {
                    table[((n >> 6) & 63) as usize] as char
                } else {
                    '='
                });
                out.push(if ch.len() > 2 {
                    table[(n & 63) as usize] as char
                } else {
                    '='
                });
            }
            out
        };
        let d1 = sha256(png1);
        let d2 = sha256(png2);
        let doc = serde_json::json!({
            "format":"utools-collection-backup","formatVersion":1,
            "tags":[{"code":"tag-a","name":"合成标签","explain":"标签","icon":"tag.png"},{"code":"tag-b","name":"第二个标签"}],
            "attachments":[
                {"digest":enc(&[1u8;16]),"contentType":"image/png","length":png1.len(),"file":"attachments/a.png","sha256":d1,"md5Verified":false},
                {"digest":enc(&[2u8;16]),"contentType":"image/png","length":png2.len(),"file":"attachments/b.png","sha256":d2}
            ],
            "items":[
                {"id":"collection/collect/1","type":"text","content":"first\r\n  second","remark":"  note  ","codeLang":"rust","createdMs":123,"rev":"1-a","tags":[{"code":"tag-a"},{"code":"tag-a"},{"code":"tag-b"}]},
                {"id":"collection/collect/2","type":"image","image":{"digest":d1,"contentType":"image/png"},"remark":"pic","createdMs":124,"tags":[{"code":"tag-a"}]}
            ],
            "usage":[{"itemId":"collection/collect/1","count":7,"useAtMs":555}],
            "deleted":{"collectionTombstones":["collection/collect/deleted",{"id":"collection/collect/deleted2"}],"tagTombstones":["//feature/collection/dead"]}
        });
        let file = bdir.join("backup.json");
        fs::write(&file, serde_json::to_vec(&doc).unwrap()).unwrap();
        let snap = read_legacy_backup(&file).unwrap();
        assert_eq!(snap.items.len(), 2);
        assert_eq!(snap.items[0].tags, vec!["tag-a", "tag-b"]);
        assert_eq!(snap.items[1].image_digest, d1);
        assert_eq!(snap.attachments.len(), 2);
        assert_eq!(snap.deleted_items.len(), 2);
        assert_eq!(snap.usage[0].count, 7);
        let mut e = Engine::open(&dir.join("db/kuaitie.db")).unwrap();
        let report = e.import_file(&file).unwrap();
        assert_eq!(report.counts.items, 2);
        assert_eq!(report.counts.text, 1);
        assert_eq!(report.counts.images, 1);
        assert_eq!(report.counts.tag_links, 3);
        assert_eq!(report.counts.attachments, 2);
        assert_eq!(report.counts.referenced_attachments, 1);
        assert_eq!(report.counts.deleted_items, 2);
        assert_eq!(report.counts.usage, 1);
        assert_eq!(e.attachment_bytes(&d1).unwrap(), png1.to_vec());
        assert_eq!(e.attachment_bytes(&d2).unwrap(), png2.to_vec());
        assert_eq!(e.query("second note", "", 10).unwrap().len(), 1);
        assert_eq!(e.query("SECOND note", "tag-a", 10).unwrap().len(), 1);
        assert_eq!(e.query("second", "tag-b", 10).unwrap().len(), 1);
        assert_eq!(e.query("pic", "tag-a", 10).unwrap().len(), 1);
        assert_eq!(
            e.get_item("collection/collect/1")
                .unwrap()
                .unwrap()
                .use_count,
            7
        );
        assert_eq!(
            e.get_item("collection/collect/1").unwrap().unwrap().remark,
            "note"
        );
        e.integrity_check().unwrap();
        // Corrupt a source attachment after import; application copy stays intact.
        fs::write(bdir.join("attachments/a.png"), b"modified source").unwrap();
        assert_eq!(e.attachment_bytes(&d1).unwrap(), png1.to_vec());
        drop(e);
        let _ = fs::remove_dir_all(&dir);
    }
    #[test]
    fn malformed_references_and_path_traversal_are_rejected_before_writes() {
        let dir = std::env::temp_dir().join(format!("kuaite-reject-test-{}", now_ms()));
        fs::create_dir_all(&dir).unwrap();
        let cases = [
            serde_json::json!({"format":"utools-collection-backup","formatVersion":1,"tags":[],"items":[{"id":"i","type":"text","content":"x","createdMs":1,"tags":[{"code":"missing"}]}],"usage":[],"attachments":[],"deleted":{}}),
            serde_json::json!({"format":"utools-collection-backup","formatVersion":1,"tags":[],"items":[{"id":"i","type":"text","content":"x","createdMs":1,"tags":[]},{"id":"i","type":"text","content":"y","createdMs":2,"tags":[]}],"usage":[],"attachments":[],"deleted":{}}),
            serde_json::json!({"format":"utools-collection-backup","formatVersion":1,"tags":[],"items":[{"id":"i","type":"image","image":{"digest":"00000000000000000000000000000000","contentType":"image/png"},"createdMs":1,"tags":[]}],"usage":[],"attachments":[],"deleted":{}}),
            serde_json::json!({"format":"other","formatVersion":1,"tags":[],"items":[],"usage":[],"attachments":[],"deleted":{}}),
            // A tombstoned id must not also be imported as a live record.
            serde_json::json!({"format":"utools-collection-backup","formatVersion":1,"tags":[],"items":[{"id":"i","type":"text","content":"x","createdMs":1,"tags":[]}],"usage":[],"attachments":[],"deleted":{"collectionTombstones":["i"]}}),
            // A backup without a `deleted` section is still a valid backup.
            serde_json::json!({"format":"utools-collection-backup","formatVersion":1,"tags":[],"items":[{"id":"i","type":"text","content":"x","createdMs":1,"tags":[]}]}),
        ];
        for (i, doc) in cases.iter().enumerate() {
            let p = dir.join(format!("{i}.json"));
            fs::write(&p, serde_json::to_vec(doc).unwrap()).unwrap();
            if i == 5 {
                assert!(read_legacy_backup(&p).is_ok());
            } else {
                assert!(read_legacy_backup(&p).is_err());
            }
        }
        let png = b"\x89PNG\r\n\x1a\npath-check";
        fs::write(dir.join("inside.png"), png).unwrap();
        let out = dir.join("outside.png");
        fs::write(&out, png).unwrap();
        // Valid digest so the rejection has to come from the path traversal check.
        let doc = serde_json::json!({"format":"utools-collection-backup","formatVersion":1,"tags":[],"items":[],"usage":[],"attachments":[{"digest":"md5-AQEBAQEBAQEBAQEBAQEBAQ==","contentType":"image/png","length":png.len(),"file":"../outside.png","sha256":sha256(png)}],"deleted":{}});
        let p = dir.join("escape.json");
        fs::write(&p, serde_json::to_vec(&doc).unwrap()).unwrap();
        assert!(read_legacy_backup(&p).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
    /// The duplicate probe trims with Rust's Unicode `trim()`, so the SQL side
    /// must fold the same characters; U+3000 and NBSP tails are common after
    /// pasting from a IME or a web page.
    #[test]
    fn duplicate_body_check_agrees_on_unicode_whitespace() {
        let e = Engine::open_in_memory().unwrap();
        e.add_text("abc\u{3000}", "", &[], "").unwrap();
        assert!(e.add_text("abc", "", &[], "").is_err());
        let e2 = Engine::open_in_memory().unwrap();
        e2.add_text("x\u{00a0}", "", &[], "").unwrap();
        assert!(e2.add_text("x", "", &[], "").is_err());
        // `add_text` trims with Rust's `str::trim`, which does strip U+0085
        // (NEL), so the SQL side must strip it as well or the two sides drift.
        // (`normalize_capture` deliberately differs: ECMAScript's `trim()` keeps
        // NEL, and that function mirrors the original plugin byte for byte.)
        let e3 = Engine::open_in_memory().unwrap();
        e3.add_text("y\u{85}", "", &[], "").unwrap();
        assert!(e3.add_text("y", "", &[], "").is_err());
    }
    /// The revision is the syntax-highlight cache key, so every edit must change
    /// it; a constant suffix left the card showing the first galley forever.
    #[test]
    fn every_edit_bumps_the_revision() {
        let e = Engine::open_in_memory().unwrap();
        let item = e.add_text("first body", "", &[], "rust").unwrap();
        let first = e
            .update_item(&item.id, "second body", "", &[], "rust")
            .unwrap();
        let second = e
            .update_item(&item.id, "third body", "", &[], "rust")
            .unwrap();
        assert_ne!(item.rev, first.rev);
        assert_ne!(first.rev, second.rev);
    }
    /// `write_snapshot` wipes `tag_pins`; the rollback path therefore has to
    /// write the saved pins back or a failed import silently drops them.
    #[test]
    fn snapshot_round_trip_keeps_pins() {
        let e = Engine::open_in_memory().unwrap();
        let tag = e.add_tag("置顶测试").unwrap();
        let item = e
            .add_text("pinned body", "", &[tag.code.clone()], "")
            .unwrap();
        e.set_pins(&tag.code, &[item.id.clone()]).unwrap();
        let snap = e.snapshot().unwrap();
        assert_eq!(snap.pins.len(), 1);
        assert_eq!(snap.pins[0].item_ids, vec![item.id.clone()]);
        let target = Engine::open_in_memory().unwrap();
        target.restore_snapshot(&snap).unwrap();
        assert_eq!(target.pin_ids(&tag.code).unwrap(), vec![item.id.clone()]);
        // The pin survives the wipe-and-rewrite cycle a rollback performs.
        target.restore_snapshot(&snap).unwrap();
        assert_eq!(target.pin_ids(&tag.code).unwrap(), vec![item.id.clone()]);
    }
    #[test]
    fn an_unreferenced_attachment_does_not_block_adding_that_image() {
        // The importer keeps blobs that no note references. Adding a note with
        // exactly those bytes must succeed and reuse the existing attachment.
        let e = Engine::open_in_memory().unwrap();
        let png = b"\x89PNG\r\n\x1a\norphan-blob";
        let digest = sha256(png);
        // Publish a blob first, then register it as an unreferenced attachment
        // without going through `add_image_bytes` (which would create a note).
        fs::create_dir_all(e.root.join("attachments")).unwrap();
        fs::write(e.attachment_file(&digest), png).unwrap();
        e.conn
            .execute(
                "INSERT INTO attachments(digest,mime,bytes,sha256,rev) VALUES(?,'image/png',?,?,'')",
                params![digest, png.len() as i64, digest],
            )
            .unwrap();
        let item = e
            .add_image_bytes(png, "image/png", "孤儿附件", &[])
            .unwrap();
        assert_eq!(item.image_digest, digest);
        assert!(e.add_image_bytes(png, "image/png", "again", &[]).is_err());
    }
    #[test]
    fn unicode_case_folding_terms_and_literal_wildcards() {
        let e = Engine::open_in_memory().unwrap();
        let a = e
            .add_text("Straße mit Ümlaut 100%_literal", "Äußerung", &[], "")
            .unwrap();
        // Unicode lowercasing matches the original JS `/i` behavior better
        // than SQLite's ASCII-only LIKE/lower: accented letters fold (`Ä` to
        // `ä`), LIKE metacharacters are literal terms, and like JavaScript
        // `/i`, `ß` does not equal `ss`.
        assert!(e.query("STRASSE", "", 10).unwrap().is_empty());
        assert_eq!(e.query("straße", "", 10).unwrap().len(), 1);
        // U+0130 lowercases to "i" + combining dot: an ASCII-only fast path
        // would miss this, so the Unicode branch is required whenever either
        // side is non-ASCII.
        let dotted = e.add_text("İSTANBUL", "", &[], "").unwrap();
        assert_eq!(e.query("i̇stanbul", "", 10).unwrap()[0].id, dotted.id);
        assert_eq!(e.query("äußerung", "", 10).unwrap().len(), 1);
        assert_eq!(e.query("100%_literal", "", 10).unwrap().len(), 1);
        assert_eq!(e.query("%", "", 10).unwrap().len(), 1);
        assert_eq!(e.query("_", "", 10).unwrap().len(), 1);
        assert!(e.query("Ümlaut 100%", "", 10).unwrap().len() == 1);
        assert!(e.query("umlaut", "", 10).unwrap().is_empty());
        assert_eq!(e.query("straße mit", "", 10).unwrap()[0].id, a.id);
        assert!(e.query("STRASSE mit", "", 10).unwrap().is_empty());
        // Search only matches body or remark, never ids.
        assert!(e.query("collection", "", 10).unwrap().is_empty());
    }
    #[test]
    fn briefs_and_bodies_match_snapshot_and_search_ids_agree_with_query() {
        let e = Engine::open_in_memory().unwrap();
        let tag = e.add_tag("工作").unwrap();
        let other = e.add_tag("其他").unwrap();
        let a = e
            .add_text("alpha body one", "备注一", &[tag.code.clone()], "rust")
            .unwrap();
        let b = e.add_text("Beta alpha body", "", &[], "").unwrap();
        let c = e
            .add_text("gamma", "", &[tag.code.clone(), other.code.clone()], "")
            .unwrap();
        e.record_use(&c.id).unwrap();
        e.set_pins(&tag.code, &[a.id.clone()]).unwrap();
        let briefs = e.briefs().unwrap();
        let snap = e.snapshot().unwrap();
        assert_eq!(briefs.len(), snap.items.len());
        for brief in &briefs {
            let full = snap.items.iter().find(|i| i.id == brief.id).unwrap();
            assert_eq!(brief.tags, full.tags);
            assert_eq!(brief.remark, full.remark);
            assert_eq!(brief.code_lang, full.code_lang);
            assert_eq!(brief.last_used_ms, full.last_used_ms);
        }
        // The projection has no body field at all; bodies are fetched by id.
        let bodies = e
            .bodies(&[a.id.clone(), c.id.clone(), "missing".into()])
            .unwrap();
        assert_eq!(
            bodies.get(&a.id).map(String::as_str),
            Some("alpha body one")
        );
        assert_eq!(bodies.get(&c.id).map(String::as_str), Some("gamma"));
        assert_eq!(bodies.len(), 2);
        assert!(e.bodies(&[]).unwrap().is_empty());
        for (q, tag) in [
            ("", ""),
            ("alpha", ""),
            ("ALPHA", ""),
            ("alpha 备注", ""),
            ("", "empty"),
            ("", tag.code.as_str()),
            ("alpha", tag.code.as_str()),
            ("gamma", other.code.as_str()),
            ("nomatch", ""),
        ] {
            let by_query: Vec<String> = e
                .query(q, tag, 100)
                .unwrap()
                .into_iter()
                .map(|i| i.id)
                .collect();
            let by_ids = e.search_ids(q, tag, 100).unwrap();
            assert_eq!(
                by_query, by_ids,
                "query/search_ids diverged for q={q:?} tag={tag:?}"
            );
        }
        // Limit and tag counts are applied in SQL, not by truncating the wrong order.
        let all_ids = e.search_ids("", "", 100).unwrap();
        assert_eq!(e.search_ids("", "", 1).unwrap(), vec![all_ids[0].clone()]);
        assert_eq!(e.untagged_count().unwrap(), 1);
        assert_eq!(e.query("alpha", tag.code.as_str(), 1).unwrap()[0].id, a.id);
        let _ = &b;
    }
    #[test]
    fn images_search_only_remark_and_text_does_not_match_old_remark_join() {
        let e = Engine::open_in_memory().unwrap();
        let img = e
            .add_image_bytes(b"\x89PNG\r\n\x1a\nsearch", "image/png", "橙色图片", &[])
            .unwrap();
        assert_eq!(e.query("橙色", "", 10).unwrap().len(), 1);
        assert!(e.query("image/png", "", 10).unwrap().is_empty());
        assert_eq!(e.query("橙色", "", 10).unwrap()[0].id, img.id);
        // Terms cannot span the boundary between remark and body as one token.
        let a = e.add_text("bodyonly", "remarkonly", &[], "").unwrap();
        assert!(e.query("remarkonlybodyonly", "", 10).unwrap().is_empty());
        assert_eq!(e.query("remarkonly bodyonly", "", 10).unwrap()[0].id, a.id);
    }
}
