//! KuaiTie's headless engine. No window, runtime or network is required.
//! The uTools importer only reads the user's explicit backup files.

use anyhow::{anyhow, bail, Context, Result};
#[cfg(feature = "rusqlite")]
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const SCHEMA_VERSION: i64 = 1;
pub const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}
fn hex(bytes: &[u8]) -> String { bytes.iter().map(|b| format!("{b:02x}")).collect() }
pub fn sha256(bytes: &[u8]) -> String { hex(&Sha256::digest(bytes)) }
/// The original tag code is MD5 of its UTF-8 name, enabling lossless migration.
#[allow(clippy::chunks_exact_to_as_chunks)] // explicit RFC1321 block indexing keeps MSRV at 1.88
pub fn legacy_tag_code(name: &str) -> String {
    // RFC 1321, sufficient for identifiers; never used for authentication.
    const S: [u32; 64] = [7,12,17,22,7,12,17,22,7,12,17,22,7,12,17,22,5,9,14,20,5,9,14,20,5,9,14,20,5,9,14,20,4,11,16,23,4,11,16,23,4,11,16,23,4,11,16,23,6,10,15,21,6,10,15,21,6,10,15,21,6,10,15,21];
    const K: [u32; 64] = [0xd76aa478,0xe8c7b756,0x242070db,0xc1bdceee,0xf57c0faf,0x4787c62a,0xa8304613,0xfd469501,0x698098d8,0x8b44f7af,0xffff5bb1,0x895cd7be,0x6b901122,0xfd987193,0xa679438e,0x49b40821,0xf61e2562,0xc040b340,0x265e5a51,0xe9b6c7aa,0xd62f105d,0x02441453,0xd8a1e681,0xe7d3fbc8,0x21e1cde6,0xc33707d6,0xf4d50d87,0x455a14ed,0xa9e3e905,0xfcefa3f8,0x676f02d9,0x8d2a4c8a,0xfffa3942,0x8771f681,0x6d9d6122,0xfde5380c,0xa4beea44,0x4bdecfa9,0xf6bb4b60,0xbebfbc70,0x289b7ec6,0xeaa127fa,0xd4ef3085,0x04881d05,0xd9d4d039,0xe6db99e5,0x1fa27cf8,0xc4ac5665,0xf4292244,0x432aff97,0xab9423a7,0xfc93a039,0x655b59c3,0x8f0ccc92,0xffeff47d,0x85845dd1,0x6fa87e4f,0xfe2ce6e0,0xa3014314,0x4e0811a1,0xf7537e82,0xbd3af235,0x2ad7d2bb,0xeb86d391];
    let mut msg = name.as_bytes().to_vec();
    let bits = (msg.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 { msg.push(0); }
    msg.extend_from_slice(&bits.to_le_bytes());
    let (mut a0,mut b0,mut c0,mut d0) = (0x67452301u32,0xefcdab89,0x98badcfe,0x10325476);
    for chunk in msg.chunks_exact(64) {
        let m: Vec<u32> = chunk.chunks_exact(4).map(|b| u32::from_le_bytes([b[0],b[1],b[2],b[3]])).collect();
        let (mut a,mut b,mut c,mut d):(u32,u32,u32,u32)=(a0,b0,c0,d0);
        for i in 0..64 {
            let (f,g)=if i<16 {((b&c)|(!b&d),i)} else if i<32 {((d&b)|(!d&c),(5*i+1)%16)} else if i<48 {(b^c^d,(3*i+5)%16)} else {(c^(b|!d),(7*i)%16)};
            let tmp=d; d=c; c=b; b=b.wrapping_add(a.wrapping_add(f).wrapping_add(K[i]).wrapping_add(m[g]).rotate_left(S[i])); a=tmp;
        }
        a0=a0.wrapping_add(a); b0=b0.wrapping_add(b); c0=c0.wrapping_add(c); d0=d0.wrapping_add(d);
    }
    let mut bytes=[0u8;16]; bytes[..4].copy_from_slice(&a0.to_le_bytes()); bytes[4..8].copy_from_slice(&b0.to_le_bytes()); bytes[8..12].copy_from_slice(&c0.to_le_bytes()); bytes[12..].copy_from_slice(&d0.to_le_bytes()); hex(&bytes)
}

/// Faithful port of the original collection normalizer. Only trailing horizontal
/// whitespace is removed; indentation and CRLF are preserved.
#[cfg(feature = "rusqlite")]
pub fn normalize_capture(input: &str) -> String {
    let is_h = |c: char| matches!(c, ' ' | '\u{000c}' | '\t' | '\u{000b}' | '\u{00a0}' | '\u{1680}' | '\u{180e}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}');
    let is_js_space = |c: char| c.is_whitespace() || c == '\u{feff}';
    if !input.contains('\n') { return input.trim_matches(is_js_space).to_string(); }
    let mut lines: Vec<(&str, &str)> = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < input.len() {
        let c = input[i..].chars().next().unwrap();
        if c == '\r' || c == '\n' {
            let term = if c == '\r' && input[i + 1..].starts_with('\n') { i + 2 } else { i + 1 };
            lines.push((&input[start..i], &input[i..term])); start = term; i = term; continue;
        }
        i += c.len_utf8();
    }
    lines.push((&input[start..], ""));
    // /^\S/m: dedent only when every line starts in non-whitespace.
    let any_nonblank_line = lines.iter().any(|(body, _)| body.chars().next().is_some_and(|c| !is_js_space(c)));
    let mut common = usize::MAX;
    if !any_nonblank_line {
        // /^[^\S\n]+/gm matches horizontal whitespace after ^. It does not
        // match a line terminator, and blank lines are allowed only if they
        // still have indentation. If any line has none, no dedent occurs.
        let mut all_have_indent = true;
        for (body, _) in &lines {
            let n = body.chars().take_while(|c| is_h(*c)).count();
            if n == 0 { all_have_indent = false; break; }
            common = common.min(n);
        }
        if !all_have_indent { common = 0; } else if common == usize::MAX { common = 0; }
    }
    let mut out = String::with_capacity(input.len());
    for (body, term) in lines {
        let stripped: String;
        let body = if common > 0 {
            let n = body.chars().take_while(|c| is_h(*c)).count().min(common);
            stripped = body.chars().skip(n).collect(); &stripped
        } else { body };
        out.push_str(body.trim_end_matches(is_h));
        out.push_str(term);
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
        if self.kind=="image" { return self.remark.clone(); }
        if self.remark.is_empty() { return self.content.chars().take(200).collect(); }
        format!("{}\n\n{}",self.remark,self.content.chars().take(200).collect::<String>())
    }
    pub fn duplicate(&self,other:&Self)->bool { self.kind==other.kind && (if self.kind=="image" {self.image_digest==other.image_digest} else {self.content.trim()==other.content.trim()}) }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Tag { pub code: String, pub name: String, pub explain: String, pub icon: String, pub rev: String }
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Usage { pub item_id: String, pub count: i64, pub use_at_ms: i64, pub rev: String }
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Attachment { pub digest: String, pub mime: String, pub bytes: u64, pub sha256: String, pub rev: String }
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Pin { pub tag_code: String, pub item_ids: Vec<String> }
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Counts {
    pub items: usize, pub text: usize, pub images: usize, pub with_remark: usize, pub with_tags: usize,
    pub tag_links: usize, pub tags: usize, pub tags_used: usize, pub usage: usize, pub attachments: usize,
    pub referenced_attachments: usize, pub pins: usize, pub deleted_items: usize, pub deleted_tags: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Snapshot {
    pub schema: i64, pub exported_at: i64, pub items: Vec<Item>, pub tags: Vec<Tag>, pub usage: Vec<Usage>,
    pub attachments: Vec<Attachment>, pub pins: Vec<Pin>, pub deleted_items: Vec<String>, pub deleted_tags: Vec<String>,
}

#[derive(Deserialize)]
struct RawBackup {
    #[serde(rename="formatVersion")] format_version: i64,
    #[serde(rename="format")] format: String,
    tags: Vec<RawTag>, items: Vec<RawItem>, usage: Vec<RawUsage>, attachments: Vec<RawAttachment>, deleted: RawDeleted,
}
#[derive(Deserialize)]
struct RawTag { code: String, name: String, explain: Option<String>, icon: Option<String>, rev: Option<String>,  }
#[derive(Deserialize)]
struct RawItem {
    id: String, #[serde(rename="type")] kind: Option<String>, content: Option<String>, remark: Option<String>,
    #[serde(rename="contentType")] content_type: Option<String>, #[serde(rename="codeLang")] code_lang: Option<String>,
    #[serde(rename="createdMs")] created_ms: Option<i64>, rev: Option<String>, tags: Option<Vec<RawItemTag>>, image: Option<RawImageRef>,
}
#[derive(Deserialize)]
struct RawItemTag { code: String }
#[derive(Deserialize)]
struct RawImageRef { digest: String, #[serde(rename="contentType")] content_type: Option<String> }
#[derive(Deserialize)]
struct RawUsage { #[serde(rename="itemId")] item_id: String, count: i64, #[serde(rename="useAtMs")] use_at_ms: i64, rev: Option<String> }
#[derive(Deserialize)]
struct RawAttachment { digest: String, #[serde(rename="contentType")] content_type: Option<String>, length: Option<i64>, #[serde(rename="file")] file: Option<String>, sha256: Option<String> }
#[derive(Deserialize)]
struct RawDeleted { #[serde(rename="collectionTombstones")] items: Option<Vec<RawDeletedDoc>>, #[serde(rename="tagTombstones")] tags: Option<Vec<RawDeletedDoc>> }
#[derive(Deserialize)]
#[serde(untagged)]
enum RawDeletedDoc { Text(String), Obj { id: Option<String>, #[serde(rename="_id")] underscore_id: Option<String> } }
impl RawDeletedDoc { fn id(self) -> Option<String> { match self { Self::Text(s) => Some(s), Self::Obj { id, underscore_id } => id.or(underscore_id) } } }

#[cfg(feature = "rusqlite")]
fn valid_mime(mime: &str) -> bool { matches!(mime, "image/png"|"image/jpeg"|"image/jpg") }
fn image_inside(root: &Path, relative: &str) -> Result<PathBuf> {
    let relative = Path::new(relative);
    if relative.is_absolute() || relative.components().any(|c| matches!(c, Component::ParentDir|Component::RootDir|Component::Prefix(_))) { bail!("附件路径越过备份目录"); }
    let file = root.join(relative);
    let canonical = file.canonicalize().with_context(|| format!("无法读取附件 {}", relative.display()))?;
    if !canonical.starts_with(root) { bail!("附件解析到备份目录外"); }
    Ok(canonical)
}
#[cfg(feature = "rusqlite")]
fn decode_digest(digest: &str) -> Result<String> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let encoded = digest.strip_prefix("md5-").ok_or_else(|| anyhow!("附件摘要类型无效"))?;
    if encoded.len() != 24 || !encoded.ends_with("==") { bail!("附件摘要长度无效"); }
    let mut bytes = Vec::with_capacity(16);
    let raw = encoded.as_bytes();
    for i in (0..20).step_by(4) {
        let mut v = [0u32; 4];
        for j in 0..4 {
            v[j] = TABLE.iter().position(|x| *x == raw[i + j]).map(|x| x as u32).ok_or_else(|| anyhow!("附件摘要编码无效"))?;
        }
        let n = (v[0]<<18)|(v[1]<<12)|(v[2]<<6)|v[3];
        bytes.extend_from_slice(&[(n>>16) as u8,(n>>8) as u8,n as u8]);
    }
    // Last group: two alphabet characters + "==" => one final byte.
    let last = (TABLE.iter().position(|x|*x==raw[20]).ok_or_else(||anyhow!("附件摘要编码无效"))? as u32) << 2 | (TABLE.iter().position(|x|*x==raw[21]).ok_or_else(||anyhow!("附件摘要编码无效"))? as u32 >> 4);
    bytes.push(last as u8);
    if bytes.len()!=16 { bail!("附件摘要无效"); }
    Ok(hex(&bytes))
}
fn unique_insert<T: Eq + std::hash::Hash>(set: &mut HashSet<T>, value: T, what: &str) -> Result<()> { if !set.insert(value) { bail!("备份中有重复{what}"); } Ok(()) }

/// Imports the KuaiTie-readable backup, validating references and attachment
/// integrity before touching the database. No source file is ever modified.
#[cfg(feature = "rusqlite")]
pub fn read_legacy_backup(json: &Path) -> Result<Snapshot> {
    let root = json.parent().ok_or_else(|| anyhow!("备份缺少父目录"))?.canonicalize()?;
    let bytes = fs::read(json).with_context(|| format!("无法读取 {}", json.display()))?;
    let raw: RawBackup = serde_json::from_slice(&bytes).context("不是有效的 KuaiTie/uTools 备份 JSON")?;
    if raw.format != "utools-collection-backup" || raw.format_version != 1 { bail!("仅支持 KuaiTie/uTools 备份格式 1"); }
    let mut tag_codes = HashSet::new();
    let mut tag_names = HashSet::new();
    let mut tags = Vec::with_capacity(raw.tags.len());
    for t in raw.tags {
        if t.name.trim().is_empty() || t.name.chars().count() > 60 { bail!("标签名称长度无效"); }
        unique_insert(&mut tag_codes, t.code.clone(), "标签代码")?;
        unique_insert(&mut tag_names, t.name.clone(), "标签名称")?;
        tags.push(Tag { code: t.code, name: t.name, explain: t.explain.unwrap_or_default(), icon: t.icon.unwrap_or_default(), rev: t.rev.unwrap_or_default() });
    }
    let mut att_map = HashMap::new();
    let mut attachments = Vec::with_capacity(raw.attachments.len());
    let mut att_set = HashSet::new();
    for a in raw.attachments {
        let digest = decode_digest(&a.digest)?;
        let mime = a.content_type.ok_or_else(|| anyhow!("附件缺少类型"))?;
        if !valid_mime(&mime) { bail!("不支持的图片类型 {mime}"); }
        let len = a.length.ok_or_else(|| anyhow!("附件缺少长度"))?;
        if len <= 0 || len as u64 > MAX_IMAGE_BYTES { bail!("图片附件大小无效"); }
        let file = image_inside(&root, a.file.as_deref().ok_or_else(|| anyhow!("附件缺少路径"))?)?;
        let data = fs::read(&file)?;
        if data.len() as u64 != len as u64 || data.len() as u64 > MAX_IMAGE_BYTES { bail!("图片附件长度不一致"); }
        let actual = sha256(&data);
        if let Some(expected) = &a.sha256 { if expected.to_ascii_lowercase() != actual { bail!("图片附件 SHA-256 不一致"); } }
        if !att_set.insert(digest.clone()) { bail!("备份中有重复附件摘要"); }
        att_map.insert(digest.clone(), (mime.clone(), len as u64));
        attachments.push(Attachment { digest, mime, bytes: len as u64, sha256: actual, rev: String::new() });
    }
    let mut ids = HashSet::new();
    let mut content_set = HashSet::new();
    let mut items = Vec::with_capacity(raw.items.len());
    for i in raw.items {
        unique_insert(&mut ids, i.id.clone(), "条目 ID")?;
        if i.id.is_empty() || i.id.len() > 256 { bail!("条目 ID 长度无效"); }
        let created_ms = i.created_ms.ok_or_else(|| anyhow!("条目缺少创建时间"))?;
        let mut links = Vec::new();
        let mut link_set = HashSet::new();
        for link in i.tags.unwrap_or_default() {
            if !tag_codes.contains(&link.code) { bail!("条目引用不存在的标签"); }
            if link_set.insert(link.code.clone()) { links.push(link.code); }
        }
        let content = i.content.unwrap_or_default();
        let remark = i.remark.unwrap_or_default();
        if i.kind.as_deref()==Some("image") {
            let r = i.image.ok_or_else(|| anyhow!("图片条目缺少附件引用"))?;
            let mime = r.content_type.ok_or_else(|| anyhow!("图片条目缺少类型"))?;
            let (am,alen)=att_map.get(&r.digest).ok_or_else(|| anyhow!("图片条目引用不存在的附件"))?;
            if *am != mime || !valid_mime(&mime) { bail!("图片条目类型不一致"); }
            items.push(Item { id:i.id, kind:"image".into(), content:String::new(), remark, content_type:String::new(), code_lang:String::new(), created_ms, rev:i.rev.unwrap_or_default(), tags:links, image_digest:r.digest, image_mime:mime, image_bytes:*alen, use_count:0, last_used_ms:0 });
        } else {
            let trimmed = content.trim();
            if trimmed.is_empty() { bail!("文本条目内容为空"); }
            if !trimmed.is_empty() && !content_set.insert(trimmed.to_string()) { bail!("备份中有重复正文"); }
            items.push(Item { id:i.id, kind:"text".into(), content, remark, content_type:i.content_type.unwrap_or_default(), code_lang:i.code_lang.unwrap_or_default(), created_ms, rev:i.rev.unwrap_or_default(), tags:links, image_digest:String::new(), image_mime:String::new(), image_bytes:0, use_count:0, last_used_ms:0 });
        }
    }
    let mut usage = Vec::new();
    let mut used_items = HashSet::new();
    for u in raw.usage {
        if !ids.contains(&u.item_id) || !used_items.insert(u.item_id.clone()) { bail!("使用记录引用了无效条目"); }
        if u.count < 0 { bail!("使用次数无效"); }
        usage.push(Usage { item_id:u.item_id, count:u.count, use_at_ms:u.use_at_ms, rev:u.rev.unwrap_or_default() });
    }
    for i in &mut items { if let Some(u)=usage.iter().find(|u| u.item_id==i.id) { i.use_count=u.count; i.last_used_ms=u.use_at_ms; } }
    let deleted_items: Vec<String> = raw.deleted.items.unwrap_or_default().into_iter().filter_map(RawDeletedDoc::id).collect();
    let deleted_tags: Vec<String> = raw.deleted.tags.unwrap_or_default().into_iter().filter_map(RawDeletedDoc::id).collect();
    Ok(Snapshot { schema:1, exported_at:now_ms(), items, tags, usage, attachments, pins:Vec::new(), deleted_items, deleted_tags })
}

#[derive(Debug)]
pub struct ImportReport { pub counts: Counts, pub warnings: Vec<String> }
#[cfg(feature = "rusqlite")]
pub struct Engine { conn: Connection, root: PathBuf }

#[cfg(feature = "rusqlite")]
impl Engine {
    /// Opens the local database, creating schema on first use.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent)=path.parent() { fs::create_dir_all(parent)?; }
        let root = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        let conn=Connection::open(path).context("打开 KuaiTie 数据库失败")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch("PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")?;
        let mut e=Self{conn,root}; e.migrate()?; Ok(e)
    }
    pub fn open_in_memory() -> Result<Self> {
        let conn=Connection::open_in_memory()?; conn.execute_batch("PRAGMA foreign_keys=ON;")?;
        let mut e=Self{conn,root:std::env::temp_dir()}; e.migrate()?; Ok(e)
    }
    fn migrate(&mut self) -> Result<()> {
        let v: i64=self.conn.query_row("PRAGMA user_version",[],|r|r.get(0))?;
        if v>SCHEMA_VERSION { bail!("数据库版本比 KuaiTie 新"); }
        if v==0 {
            self.conn.execute_batch(include_str!("schema.sql"))?;
        }
        Ok(())
    }
    pub fn is_empty(&self)->Result<bool>{ Ok(self.conn.query_row("SELECT NOT EXISTS(SELECT 1 FROM items)",[],|r|r.get::<_,bool>(0))?) }
    pub fn integrity_check(&self)->Result<()> {
        let s:String=self.conn.query_row("PRAGMA integrity_check",[],|r|r.get(0))?;
        if s!="ok" { bail!("SQLite 完整性检查失败：{s}"); }
        let bad:i64=self.conn.query_row("SELECT COUNT(*) FROM items i WHERE i.kind='image' AND NOT EXISTS(SELECT 1 FROM attachments a WHERE a.digest=i.image_digest)",[],|r|r.get(0))?;
        if bad!=0 { bail!("发现 {bad} 条缺少附件的图片记录"); }
        let fk:i64=self.conn.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check",[],|r|r.get(0))?;
        if fk!=0 { bail!("数据库外键校验失败"); }
        Ok(())
    }
    pub fn counts(&self)->Result<Counts>{
        Ok(Counts {
            items: self.num("SELECT COUNT(*) FROM items")? as usize,
            text: self.num("SELECT COUNT(*) FROM items WHERE kind='text'")? as usize,
            images: self.num("SELECT COUNT(*) FROM items WHERE kind='image'")? as usize,
            with_remark: self.num("SELECT COUNT(*) FROM items WHERE remark<>''")? as usize,
            with_tags: self.num("SELECT COUNT(*) FROM item_tags GROUP BY item_id")? as usize,
            tag_links: self.num("SELECT COUNT(*) FROM item_tags")? as usize,
            tags: self.num("SELECT COUNT(*) FROM tags")? as usize,
            tags_used: self.num("SELECT COUNT(DISTINCT tag_code) FROM item_tags")? as usize,
            usage: self.num("SELECT COUNT(*) FROM usage_log")? as usize,
            attachments: self.num("SELECT COUNT(*) FROM attachments")? as usize,
            referenced_attachments: self.num("SELECT COUNT(DISTINCT image_digest) FROM items WHERE kind='image'")? as usize,
            pins: self.num("SELECT COUNT(*) FROM tag_pins")? as usize,
            deleted_items: self.num("SELECT COUNT(*) FROM deleted_items")? as usize,
            deleted_tags: self.num("SELECT COUNT(*) FROM deleted_tags")? as usize,
        })
    }
    fn num(&self,s:&str)->Result<i64>{Ok(self.conn.query_row(s,[],|r|r.get(0))?)}
    fn attachment_file(&self,digest:&str)->PathBuf { self.root.join("attachments").join(digest) }
    pub fn attachment_bytes(&self,digest:&str)->Result<Vec<u8>>{
        let exists:bool=self.conn.query_row("SELECT EXISTS(SELECT 1 FROM attachments WHERE digest=?)",[digest],|r|r.get(0))?;
        if !exists { bail!("附件不存在"); }
        let bytes=fs::read(self.attachment_file(digest))?;
        if sha256(&bytes)!=self.conn.query_row("SELECT sha256 FROM attachments WHERE digest=?",[digest],|r|r.get::<_,String>(0))? { bail!("附件校验失败"); }
        Ok(bytes)
    }
    pub fn import_file(&mut self,json:&Path)->Result<ImportReport>{
        let snap=read_legacy_backup(json)?;
        // Re-read only validated attachments; paths were already canonicalized.
        let root=json.parent().unwrap().canonicalize()?;
        let raw_bytes=fs::read(json)?; let raw:RawBackup=serde_json::from_slice(&raw_bytes)?;
        let mut data=HashMap::new();
        for a in raw.attachments { let digest=decode_digest(&a.digest)?; let bytes=fs::read(image_inside(&root,a.file.as_deref().unwrap())?)?; data.insert(digest,bytes); }
        self.replace_from(snap,&data)
    }
    fn replace_from(&mut self,snap:Snapshot,data:&HashMap<String,Vec<u8>>)->Result<ImportReport>{
        let previous=self.snapshot()?;
        let dir=self.root.join("attachments"); fs::create_dir_all(&dir)?;
        let mut staged:Vec<(PathBuf,PathBuf)>=Vec::new();
        let mut published:Vec<PathBuf>=Vec::new();
        for a in &snap.attachments {
            let bytes=data.get(&a.digest).ok_or_else(||anyhow!("缺少附件字节"))?;
            if bytes.len() as u64 != a.bytes || sha256(bytes)!=a.sha256 { bail!("导入过程中附件校验失败"); }
            let dest=self.attachment_file(&a.digest);
            if dest.exists() {
                let existing=fs::read(&dest)?;
                if sha256(&existing)!=a.sha256 { bail!("已有附件与备份摘要不一致，停止导入并保留原数据"); }
            } else {
                let tmp=dir.join(format!("{}.importing",a.digest));
                fs::write(&tmp,bytes)?;
                staged.push((tmp,dest));
            }
        }
        let commit_result=(||->Result<()>{
            let tx=self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            for t in ["item_tags","tag_pins","usage_log","deleted_items","deleted_tags","tags","attachments","items","fts_items"] { tx.execute(&format!("DELETE FROM {t}"),[])?; }
            for a in &snap.attachments { tx.execute("INSERT INTO attachments(digest,mime,bytes,sha256,rev) VALUES(?,?,?,?,?)",params![a.digest,a.mime,a.bytes as i64,a.sha256,a.rev])?; }
            for t in &snap.tags { tx.execute("INSERT INTO tags(code,name,explain,icon,rev) VALUES(?,?,?,?,?)",params![t.code,t.name,t.explain,t.icon,t.rev])?; }
            for i in &snap.items {
                tx.execute("INSERT INTO items(id,kind,content,remark,content_type,code_lang,created_ms,rev,image_digest,image_mime,image_bytes) VALUES(?,?,?,?,?,?,?,?,?,?,?)",params![i.id,i.kind,i.content,i.remark,i.content_type,i.code_lang,i.created_ms,i.rev,i.image_digest,i.image_mime,i.image_bytes as i64])?;
                for (rank,t) in i.tags.iter().enumerate() { tx.execute("INSERT INTO item_tags(item_id,tag_code,rank) VALUES(?,?,?)",params![i.id,t,rank as i64])?; }
                tx.execute("INSERT INTO fts_items(item_id,content,remark) VALUES(?,?,?)",params![i.id,i.content,i.remark])?;
            }
            for u in &snap.usage { tx.execute("INSERT INTO usage_log(item_id,count,use_at_ms,rev) VALUES(?,?,?,?)",params![u.item_id,u.count,u.use_at_ms,u.rev])?; }
            for d in &snap.deleted_items { tx.execute("INSERT INTO deleted_items(id) VALUES(?)",params![d])?; }
            for d in &snap.deleted_tags { tx.execute("INSERT INTO deleted_tags(id) VALUES(?)",params![d])?; }
            tx.execute("INSERT OR REPLACE INTO meta(key,value) VALUES('imported_at',?)",params![now_ms().to_string()])?;
            tx.commit()?; Ok(())
        })();
        if let Err(err)=commit_result {
            for (tmp,_) in &staged { let _=fs::remove_file(tmp); }
            return Err(err);
        }
        for (tmp,dest) in &staged {
            if let Err(err)=fs::rename(tmp,dest) {
                // A failed publish restores the previous database snapshot;
                // uncommitted-to-disk new blobs are removed. Content-addressed
                // names are never overwritten.
                for done in &published { let _=fs::remove_file(done); }
                for (tmp,_) in &staged { let _=fs::remove_file(tmp); }
                let rollback=self.restore_snapshot(previous,data);
                return Err(anyhow!("发布附件失败：{err}；回滚{}",if rollback.is_ok(){"成功"}else{"未完成，请使用导入前备份"}));
            }
            published.push(dest.clone());
        }
        let mut warnings=Vec::new();
        let unreferenced=snap.attachments.len()-snap.items.iter().filter(|i|i.kind=="image").map(|i|i.image_digest.clone()).collect::<HashSet<_>>().len();
        if unreferenced>0 { warnings.push(format!("保留了 {unreferenced} 个未被条目引用的原始附件")); }
        if !snap.deleted_items.is_empty() || !snap.deleted_tags.is_empty() { warnings.push("原备份的删除墓碑已保留在独立历史表里，不作为存活条目展示".into()); }
        Ok(ImportReport{counts:self.counts()?,warnings})
    }
    fn restore_snapshot(&mut self,snap:Snapshot,_data:&HashMap<String,Vec<u8>>)->Result<()>{
        let tx=self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for t in ["item_tags","tag_pins","usage_log","deleted_items","deleted_tags","tags","attachments","items","fts_items"] { tx.execute(&format!("DELETE FROM {t}"),[])?; }
        for a in &snap.attachments { tx.execute("INSERT INTO attachments(digest,mime,bytes,sha256,rev) VALUES(?,?,?,?,?)",params![a.digest,a.mime,a.bytes as i64,a.sha256,a.rev])?; }
        for t in &snap.tags { tx.execute("INSERT INTO tags(code,name,explain,icon,rev) VALUES(?,?,?,?,?)",params![t.code,t.name,t.explain,t.icon,t.rev])?; }
        for i in &snap.items {
            tx.execute("INSERT INTO items(id,kind,content,remark,content_type,code_lang,created_ms,rev,image_digest,image_mime,image_bytes) VALUES(?,?,?,?,?,?,?,?,?,?,?)",params![i.id,i.kind,i.content,i.remark,i.content_type,i.code_lang,i.created_ms,i.rev,i.image_digest,i.image_mime,i.image_bytes as i64])?;
            for (rank,t) in i.tags.iter().enumerate() { tx.execute("INSERT INTO item_tags(item_id,tag_code,rank) VALUES(?,?,?)",params![i.id,t,rank as i64])?; }
            tx.execute("INSERT INTO fts_items(item_id,content,remark) VALUES(?,?,?)",params![i.id,i.content,i.remark])?;
        }
        for u in &snap.usage { tx.execute("INSERT INTO usage_log(item_id,count,use_at_ms,rev) VALUES(?,?,?,?)",params![u.item_id,u.count,u.use_at_ms,u.rev])?; }
        for d in &snap.deleted_items { tx.execute("INSERT INTO deleted_items(id) VALUES(?)",params![d])?; }
        for d in &snap.deleted_tags { tx.execute("INSERT INTO deleted_tags(id) VALUES(?)",params![d])?; }
        tx.commit()?; Ok(())
    }

    pub fn snapshot(&self)->Result<Snapshot>{
        let mut st=self.conn.prepare("SELECT i.id,i.kind,i.content,i.remark,i.content_type,i.code_lang,i.created_ms,i.rev,i.image_digest,i.image_mime,i.image_bytes,COALESCE(u.count,0),COALESCE(u.use_at_ms,0) FROM items i LEFT JOIN usage_log u ON u.item_id=i.id ORDER BY i.created_ms DESC,i.id ASC")?;
        let mut items=st.query_map([],|r|Ok(Item{id:r.get(0)?,kind:r.get(1)?,content:r.get(2)?,remark:r.get(3)?,content_type:r.get(4)?,code_lang:r.get(5)?,created_ms:r.get(6)?,rev:r.get(7)?,image_digest:r.get(8)?,image_mime:r.get(9)?,image_bytes:r.get::<_,i64>(10)? as u64,tags:Vec::new(),use_count:r.get(11)?,last_used_ms:r.get(12)?}))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let mut ts=self.conn.prepare("SELECT item_id,tag_code FROM item_tags ORDER BY item_id,rank")?;
        let map:HashMap<String,Vec<String>>=ts.query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?.into_iter().fold(HashMap::new(),|mut m,(i,t)|{m.entry(i).or_insert_with(Vec::new).push(t);m});
        for i in &mut items { i.tags=map.get(&i.id).cloned().unwrap_or_default(); }
        let tags=self.conn.prepare("SELECT code,name,explain,icon,rev FROM tags ORDER BY name")?.query_map([],|r|Ok(Tag{code:r.get(0)?,name:r.get(1)?,explain:r.get(2)?,icon:r.get(3)?,rev:r.get(4)?}))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let usage=self.conn.prepare("SELECT item_id,count,use_at_ms,rev FROM usage_log ORDER BY use_at_ms DESC")?.query_map([],|r|Ok(Usage{item_id:r.get(0)?,count:r.get(1)?,use_at_ms:r.get(2)?,rev:r.get(3)?}))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let attachments=self.conn.prepare("SELECT digest,mime,bytes,sha256,rev FROM attachments ORDER BY digest")?.query_map([],|r|Ok(Attachment{digest:r.get(0)?,mime:r.get(1)?,bytes:r.get::<_,i64>(2)? as u64,sha256:r.get(3)?,rev:r.get(4)?}))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let mut ps=self.conn.prepare("SELECT p.tag_code,p.item_ids FROM tag_pins p")?;
        let pins=ps.query_map([],|r|Ok(Pin{tag_code:r.get(0)?,item_ids:r.get::<_,String>(1)?.split('\u{1f}').filter(|s|!s.is_empty()).map(str::to_string).collect()}))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let deleted_items=self.conn.prepare("SELECT id FROM deleted_items ORDER BY id")?.query_map([],|r|r.get(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let deleted_tags=self.conn.prepare("SELECT id FROM deleted_tags ORDER BY id")?.query_map([],|r|r.get(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Snapshot{schema:1,exported_at:now_ms(),items,tags,usage,attachments,pins,deleted_items,deleted_tags})
    }
    pub fn export_json(&self,path:&Path)->Result<()>{
        let tmp=path.with_extension("kuaite-exporting");
        fs::write(&tmp,serde_json::to_vec(&self.snapshot()?)?)?;
        fs::rename(&tmp,path)?; Ok(())
    }
    pub fn export_sqlite(&self,path:&Path)->Result<()>{
        if path.exists(){bail!("导出目标已存在，请选择新文件名");}
        self.conn.execute("VACUUM INTO ?1",[path.to_string_lossy().to_string()])?; Ok(())
    }
    pub fn get_item(&self,id:&str)->Result<Option<Item>>{ let snap=self.snapshot()?; Ok(snap.items.into_iter().find(|i|i.id==id)) }
    pub fn tags_with_counts(&self)->Result<Vec<(Tag,i64)>>{
        Ok(self.conn.prepare("SELECT t.code,t.name,t.explain,t.icon,t.rev,COUNT(it.item_id) FROM tags t LEFT JOIN item_tags it ON it.tag_code=t.code GROUP BY t.code ORDER BY t.name")?.query_map([],|r|Ok((Tag{code:r.get(0)?,name:r.get(1)?,explain:r.get(2)?,icon:r.get(3)?,rev:r.get(4)?},r.get(5)?)))?.collect::<rusqlite::Result<Vec<_>>>()?)
    }
    pub fn pin_ids(&self,tag:&str)->Result<Vec<String>>{ Ok(self.conn.query_row("SELECT item_ids FROM tag_pins WHERE tag_code=?",[tag],|r|r.get::<_,String>(0)).optional()?.unwrap_or_default().split('\u{1f}').filter(|s|!s.is_empty()).map(str::to_string).collect()) }
    pub fn set_pins(&self,tag:&str,ids:&[String])->Result<()>{
        if tag.is_empty()||tag=="empty" { bail!("请选择标签"); }
        if !ids.is_empty() && !self.tag_exists(tag)? { bail!("标签不存在"); }
        let ids=ids.join("\u{1f}");
        if ids.is_empty() { self.conn.execute("DELETE FROM tag_pins WHERE tag_code=?",[tag])?; } else { self.conn.execute("INSERT INTO tag_pins(tag_code,item_ids) VALUES(?,?) ON CONFLICT(tag_code) DO UPDATE SET item_ids=excluded.item_ids",params![tag,ids])?; }
        Ok(())
    }
    fn tag_exists(&self,code:&str)->Result<bool>{Ok(self.conn.query_row("SELECT EXISTS(SELECT 1 FROM tags WHERE code=?)",[code],|r|r.get(0))?)}
    /// Search is performed entirely in SQLite, including 16k+ notes. Every term
    /// must match either content or remark, case-insensitively for ASCII.
    pub fn query(&self,q:&str,tag:&str,limit:usize)->Result<Vec<Item>>{
        let mut snap=self.snapshot()?;
        let pins=if tag.is_empty()||tag=="empty" {Vec::new()} else {self.pin_ids(tag)?};
        snap.items.retain(|i|{
            if tag=="empty" { if !i.tags.is_empty(){return false;} } else if !tag.is_empty() && !i.tags.iter().any(|x|x==tag){return false;}
            if i.kind=="image" { // Same as original: images are searched by remark, not image pixels.
                let hay=i.remark.to_lowercase(); return q.split_whitespace().all(|t|hay.contains(&t.to_lowercase()));
            }
            let hay=format!("{}\n{}",i.content,i.remark).to_lowercase();
            q.split_whitespace().all(|t|hay.contains(&t.to_lowercase()))
        });
        // The original ranks by last-use time, not full-text score.
        snap.items.sort_by(|a,b|{
            let pa=pins.iter().position(|x|x==&a.id); let pb=pins.iter().position(|x|x==&b.id);
            pa.cmp(&pb).then_with(||b.last_used_ms.max(b.created_ms).cmp(&a.last_used_ms.max(a.created_ms))).then_with(||a.id.cmp(&b.id))
        });
        snap.items.truncate(limit); Ok(snap.items)
    }
    /// Add a text note. Caller can apply normalize_capture first when capturing.
    pub fn add_text(&self,content:&str,remark:&str,tags:&[String],code_lang:&str)->Result<Item>{
        let t=content.trim();
        if t.is_empty(){bail!("内容为空");}
        if self.conn.query_row("SELECT EXISTS(SELECT 1 FROM items WHERE kind='text' AND trim(content)=?)",[t],|r|r.get::<_,bool>(0))?{bail!("相同内容记录已存在！");}
        self.validate_tags(tags)?;
        let ms=now_ms();
        let mut id=format!("collection/collect/{ms}");
        while self.get_item(&id)?.is_some(){id.push('x');}
        let lang=if code_lang.is_empty(){String::new()} else {code_lang.to_string()};
        let rev="1-local";
        self.conn.execute_batch("SAVEPOINT kuaite_add_text")?;
        let result=(||->Result<()>{
            let tx=&self.conn;
            tx.execute("INSERT INTO items(id,kind,content,remark,content_type,code_lang,created_ms,rev,image_digest,image_mime,image_bytes) VALUES(?,'text',?,?,?,?,?,?, '', '',0)",params![id,content,remark.trim(),if lang.is_empty(){""}else{"code"},lang,ms,rev])?;
            for (rank,t) in tags.iter().enumerate(){tx.execute("INSERT INTO item_tags(item_id,tag_code,rank) VALUES(?,?,?)",params![id,t,rank as i64])?;}
            tx.execute("INSERT INTO fts_items(item_id,content,remark) VALUES(?,?,?)",params![id,content,remark.trim()])?;
            Ok(())
        })();
        if let Err(e)=result {let _=self.conn.execute_batch("ROLLBACK TO kuaite_add_text; RELEASE kuaite_add_text");return Err(e);}
        self.conn.execute_batch("RELEASE kuaite_add_text")?;
        self.get_item(&id)?.ok_or_else(||anyhow!("新增记录丢失"))
    }
    fn validate_tags(&self,tags:&[String])->Result<()>{
        let mut seen=HashSet::new();
        for t in tags { if !seen.insert(t) {bail!("标签重复");} if !self.tag_exists(t)? {bail!("标签不存在");} }
        Ok(())
    }
    pub fn update_item(&self,id:&str,content:&str,remark:&str,tags:&[String],code_lang:&str)->Result<Item>{
        let old=self.get_item(id)?.ok_or_else(||anyhow!("记录不存在"))?;
        let t=content.trim(); if t.is_empty(){bail!("内容为空");}
        if self.conn.query_row("SELECT EXISTS(SELECT 1 FROM items WHERE kind='text' AND trim(content)=? AND id<>?)",params![t,id],|r|r.get::<_,bool>(0))?{bail!("相同内容记录已存在！");}
        self.validate_tags(tags)?;
        let rev=format!("{}+local",old.rev.split('+').next().unwrap_or("1"));
        let lang=if code_lang.is_empty(){String::new()}else{code_lang.to_string()};
        let mut remove_digest=None;
        let tx=self.conn.unchecked_transaction()?;
        tx.execute("UPDATE items SET kind='text',content=?,remark=?,content_type=?,code_lang=?,rev=?,image_digest='',image_mime='',image_bytes=0 WHERE id=?",params![content,remark.trim(),if lang.is_empty(){""}else{"code"},lang,rev,id])?;
        if old.kind=="image" && !old.image_digest.is_empty() {
            let shared:i64=tx.query_row("SELECT COUNT(*) FROM items WHERE image_digest=?",[&old.image_digest],|r|r.get(0))?;
            if shared==0 { tx.execute("DELETE FROM attachments WHERE digest=?",[&old.image_digest])?; remove_digest=Some(old.image_digest.clone()); }
        }
        tx.execute("DELETE FROM item_tags WHERE item_id=?",[id])?;
        for (rank,t) in tags.iter().enumerate(){tx.execute("INSERT INTO item_tags(item_id,tag_code,rank) VALUES(?,?,?)",params![id,t,rank as i64])?;}
        tx.execute("DELETE FROM fts_items WHERE item_id=?",[id])?;
        tx.execute("INSERT INTO fts_items(item_id,content,remark) VALUES(?,?,?)",params![id,content,remark.trim()])?;
        tx.commit()?;
        if let Some(digest)=remove_digest { let _=fs::remove_file(self.attachment_file(&digest)); }
        self.get_item(id)?.ok_or_else(||anyhow!("编辑记录丢失"))
    }
    /// Convert a text note to an image or replace its image. A new blob is
    /// staged before commit and removed if the SQL update fails.
    pub fn update_image_item(&self,id:&str,bytes:&[u8],mime:&str,remark:&str,tags:&[String])->Result<Item>{
        let old=self.get_item(id)?.ok_or_else(||anyhow!("记录不存在"))?;
        if !valid_mime(mime){bail!("只支持 png、jpg 图片文件");}
        if bytes.len() as u64>MAX_IMAGE_BYTES{bail!("图片大小超过 10 M");}
        if mime=="image/png" && !bytes.starts_with(b"\x89PNG\r\n\x1a\n"){bail!("PNG 图片数据无效");}
        if mime!="image/png" && !bytes.starts_with(&[0xff,0xd8,0xff]){bail!("JPEG 图片数据无效");}
        if tags.is_empty()&&remark.trim().is_empty(){bail!("需要标签或备注，以便搜索记录的图片");}
        self.validate_tags(tags)?;
        let digest=sha256(bytes);
        let same=old.kind=="image" && old.image_digest==digest;
        if !same && self.conn.query_row("SELECT EXISTS(SELECT 1 FROM attachments WHERE digest=?)",[&digest],|r|r.get::<_,bool>(0))?{bail!("相同图片记录已存在！");}
        let mut new_blob=None;
        if !same {
            fs::create_dir_all(self.root.join("attachments"))?;
            let path=self.attachment_file(&digest); let temp=path.with_extension("adding");
            fs::write(&temp,bytes)?; fs::rename(&temp,&path)?; new_blob=Some(path);
        }
        let rev=format!("{}+local",old.rev.split('+').next().unwrap_or("1"));
        let mut remove_digest=None;
        let tx=match self.conn.unchecked_transaction(){Ok(t)=>t,Err(e)=>{if let Some(p)=new_blob{let _=fs::remove_file(p);}return Err(e.into());}};
        let result=(||->Result<()>{
            if !same { tx.execute("INSERT INTO attachments(digest,mime,bytes,sha256,rev) VALUES(?,?,?,?, '1-local')",params![digest,mime,bytes.len() as i64,digest])?; }
            tx.execute("UPDATE items SET kind='image',content='',remark=?,content_type='',code_lang='',rev=?,image_digest=?,image_mime=?,image_bytes=? WHERE id=?",params![remark.trim(),rev,digest,mime,bytes.len() as i64,id])?;
            tx.execute("DELETE FROM item_tags WHERE item_id=?",[id])?;
            for (rank,t) in tags.iter().enumerate(){tx.execute("INSERT INTO item_tags(item_id,tag_code,rank) VALUES(?,?,?)",params![id,t,rank as i64])?;}
            tx.execute("DELETE FROM fts_items WHERE item_id=?",[id])?;
            tx.execute("INSERT INTO fts_items(item_id,content,remark) VALUES(?,'',?)",params![id,remark.trim()])?;
            if old.kind=="image" && !same && !old.image_digest.is_empty() {
                let shared:i64=tx.query_row("SELECT COUNT(*) FROM items WHERE image_digest=?",[&old.image_digest],|r|r.get(0))?;
                if shared==0 { tx.execute("DELETE FROM attachments WHERE digest=?",[&old.image_digest])?; remove_digest=Some(old.image_digest.clone()); }
            }
            Ok(())
        })();
        if let Err(e)=result { drop(tx); if let Some(p)=new_blob{let _=fs::remove_file(p);} return Err(e); }
        tx.commit()?;
        if let Some(d)=remove_digest { let _=fs::remove_file(self.attachment_file(&d)); }
        self.get_item(id)?.ok_or_else(||anyhow!("编辑记录丢失"))
    }
    pub fn delete_items(&self,ids:&[String])->Result<usize>{
        let pins = self.conn.prepare("SELECT tag_code,item_ids FROM tag_pins")?.query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let mut removed_attachments = Vec::new();
        let tx=self.conn.unchecked_transaction()?; let mut count=0;
        for id in ids {
            let Some(i)=self.get_item(id)? else {continue;};
            tx.execute("DELETE FROM items WHERE id=?",[id])?;
            tx.execute("DELETE FROM usage_log WHERE item_id=?",[id])?;
            tx.execute("DELETE FROM fts_items WHERE item_id=?",[id])?;
            tx.execute("INSERT OR IGNORE INTO deleted_items(id) VALUES(?)",[id])?;
            for pin in &pins {
                let rest=pin.1.split('\u{1f}').filter(|s|!s.is_empty()&&*s!=id.as_str()).collect::<Vec<_>>().join("\u{1f}");
                if rest.is_empty(){tx.execute("DELETE FROM tag_pins WHERE tag_code=?",[pin.0.as_str()])?;}else{tx.execute("UPDATE tag_pins SET item_ids=? WHERE tag_code=?",params![rest,pin.0.as_str()])?;}
            }
            if i.kind=="image" && !i.image_digest.is_empty() {
                let shared:i64=tx.query_row("SELECT COUNT(*) FROM items WHERE image_digest=?",[&i.image_digest],|r|r.get(0))?;
                if shared==0 { tx.execute("DELETE FROM attachments WHERE digest=?",[&i.image_digest])?; removed_attachments.push(i.image_digest.clone()); }
            }
            count+=1;
        }
        tx.commit()?;
        for digest in removed_attachments { let _=fs::remove_file(self.attachment_file(&digest)); }
        Ok(count)
    }
    pub fn add_tag(&self,name:&str)->Result<Tag>{
        let name=name.trim(); self.validate_tag_name(name)?;
        if self.conn.query_row("SELECT EXISTS(SELECT 1 FROM tags WHERE name=?)",[name],|r|r.get::<_,bool>(0))?{bail!("已存在相同标签!");}
        let t=Tag{code:legacy_tag_code(name),name:name.to_string(),explain:"标签".into(),icon:"tag.png".into(),rev:"1-local".into()};
        if self.tag_exists(&t.code)?{bail!("标签代码冲突");}
        self.conn.execute("INSERT INTO tags(code,name,explain,icon,rev) VALUES(?,?,?,?,?)",params![t.code,t.name,t.explain,t.icon,t.rev])?; Ok(t)
    }
    fn validate_tag_name(&self,name:&str)->Result<()>{
        if name.is_empty(){bail!("标签为空");} if name.chars().count()>60{bail!("标签长度不能超过 60");} Ok(())
    }
    pub fn rename_tag(&self,old:&str,name:&str)->Result<Tag>{
        let name=name.trim(); self.validate_tag_name(name)?;
        let before=self.conn.query_row("SELECT name FROM tags WHERE code=?",[old],|r|r.get::<_,String>(0)).optional()?.ok_or_else(||anyhow!("标签不存在"))?;
        if before==name {return self.tags_with_counts()?.into_iter().find(|(t,_)|t.code==old).map(|(t,_)|t).ok_or_else(||anyhow!("标签不存在"));}
        if self.conn.query_row("SELECT EXISTS(SELECT 1 FROM tags WHERE name=?)",[name],|r|r.get::<_,bool>(0))?{bail!("已存在相同标签!");}
        let t=Tag{code:legacy_tag_code(name),name:name.into(),explain:"标签".into(),icon:"tag.png".into(),rev:"2-local".into()};
        if self.tag_exists(&t.code)?{bail!("标签代码冲突");}
        let tx=self.conn.unchecked_transaction()?;
        // ON UPDATE CASCADE keeps item links and pins. Explicit updates make
        // migration behavior identical even on older bundled SQLite builds.
        tx.execute("INSERT INTO tags(code,name,explain,icon,rev) VALUES(?,?,?,?,?)",params![t.code,t.name,t.explain,t.icon,t.rev])?;
        tx.execute("UPDATE item_tags SET tag_code=? WHERE tag_code=?",params![t.code,old])?;
        tx.execute("UPDATE tag_pins SET tag_code=? WHERE tag_code=?",params![t.code,old])?;
        tx.execute("DELETE FROM tags WHERE code=?",[old])?;
        tx.commit()?; Ok(t)
    }
    pub fn delete_tag(&self,code:&str)->Result<()>{
        if !self.tag_exists(code)?{bail!("标签不存在");}
        let tx=self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM item_tags WHERE tag_code=?",[code])?;
        tx.execute("DELETE FROM tag_pins WHERE tag_code=?",[code])?;
        tx.execute("DELETE FROM tags WHERE code=?",[code])?;
        tx.execute("INSERT OR IGNORE INTO deleted_tags(id) VALUES(?)",[format!("//feature/collection/{code}")])?;
        tx.commit()?; Ok(())
    }
    pub fn batch_add_tags(&self,ids:&[String],tags:&[String])->Result<usize>{
        self.validate_tags(tags)?; let tx=self.conn.unchecked_transaction()?; let mut n=0;
        for id in ids {
            if self.get_item(id)?.is_none(){bail!("记录不存在");}
            for t in tags { n+=tx.execute("INSERT OR IGNORE INTO item_tags(item_id,tag_code,rank) VALUES(?,?,?)",params![id,t,self.conn.query_row("SELECT COUNT(*) FROM item_tags WHERE item_id=?",[id],|r|r.get::<_,i64>(0))?])?; }
        }
        tx.commit()?; Ok(n)
    }
    pub fn record_use(&self,id:&str)->Result<i64>{
        if self.get_item(id)?.is_none(){bail!("记录不存在");}
        let now=now_ms();
        self.conn.execute("INSERT INTO usage_log(item_id,count,use_at_ms,rev) VALUES(?,1,?,'local') ON CONFLICT(item_id) DO UPDATE SET count=count+1,use_at_ms=excluded.use_at_ms,rev='local'",params![id,now])?;
        Ok(now)
    }
    /// Adds a PNG/JPEG from disk. The caller's original file is never changed.
    pub fn add_image(&self,file:&Path,remark:&str,tags:&[String])->Result<Item>{
        if tags.is_empty() && remark.trim().is_empty(){bail!("需要标签或备注，以便搜索记录的图片");}
        self.validate_tags(tags)?;
        let bytes=fs::read(file)?;
        let mime=if bytes.starts_with(b"\x89PNG\r\n\x1a\n"){"image/png"}else if bytes.starts_with(&[0xff,0xd8,0xff]){"image/jpeg"}else{bail!("只支持 png、jpg 图片文件");};
        self.add_image_bytes(&bytes,mime,remark,tags)
    }
    pub fn add_image_bytes(&self,bytes:&[u8],mime:&str,remark:&str,tags:&[String])->Result<Item>{
        if !valid_mime(mime){bail!("只支持 png、jpg 图片文件");}
        if bytes.len() as u64>MAX_IMAGE_BYTES{bail!("图片大小超过 10 M");}
        if mime=="image/png" && !bytes.starts_with(b"\x89PNG\r\n\x1a\n"){bail!("PNG 图片数据无效");}
        if mime!="image/png" && !bytes.starts_with(&[0xff,0xd8,0xff]){bail!("JPEG 图片数据无效");}
        if tags.is_empty()&&remark.trim().is_empty(){bail!("需要标签或备注，以便搜索记录的图片");}
        self.validate_tags(tags)?;
        let digest=sha256(bytes);
        let exists:bool=self.conn.query_row("SELECT EXISTS(SELECT 1 FROM attachments WHERE digest=?)",[&digest],|r|r.get(0))?;
        if exists {bail!("相同图片记录已存在！");}
        fs::create_dir_all(self.root.join("attachments"))?;
        let path=self.attachment_file(&digest); let temp=path.with_extension("adding");
        fs::write(&temp,bytes)?; fs::rename(&temp,&path)?;
        let ms=now_ms(); let mut id=format!("collection/collect/{ms}"); while self.get_item(&id)?.is_some(){id.push('x');}
        let tx=self.conn.unchecked_transaction()?;
        let insert=||->Result<()>{
            tx.execute("INSERT INTO attachments(digest,mime,bytes,sha256,rev) VALUES(?,?,?,?, '1-local')",params![digest,mime,bytes.len() as i64,digest])?;
            tx.execute("INSERT INTO items(id,kind,content,remark,content_type,code_lang,created_ms,rev,image_digest,image_mime,image_bytes) VALUES(?,'image','',?,'','',?,'1-local',?,?,?)",params![id,remark.trim(),ms,digest,mime,bytes.len() as i64])?;
            for (rank,t) in tags.iter().enumerate(){tx.execute("INSERT OR IGNORE INTO item_tags(item_id,tag_code,rank) VALUES(?,?,?)",params![id,t,rank as i64])?;}
            tx.execute("INSERT INTO fts_items(item_id,content,remark) VALUES(?,'',?)",params![id,remark.trim()])?;
            Ok(())
        };
        if let Err(e)=insert(){drop(tx);let _=fs::remove_file(path);return Err(e);}
        tx.commit()?; self.get_item(&id)?.ok_or_else(||anyhow!("新增图片丢失"))
    }
}

#[cfg(all(test, feature = "rusqlite"))]
mod tests {
    use super::*;
    #[test] fn legacy_hash_known_vectors(){assert_eq!(legacy_tag_code("abc"),"900150983cd24fb0d6963f7d28e17f72");assert_eq!(legacy_tag_code("中文标签"),"0fa804714d7b4b828f0b118ce78cef5b");}
    #[test] fn backup_b64(){assert_eq!(decode_digest("md5-BmqNPjcJXWVijL6TaC7USA==").unwrap(),"066a8d3e37095d65628cbe93682ed448");}
    #[test] fn normalizer_matches_javascript_original(){
        // Expected strings were produced by the actual original plugin regex
        // in Node.js, not guessed from Rust trim/lines behavior.
        assert_eq!(normalize_capture("  a \t\r\n  b  \r\n"),"a\r\nb\r\n");
        assert_eq!(normalize_capture("  a  \n    b   \n"),"a\n  b\n");
        assert_eq!(normalize_capture("  only  "),"only");
        assert_eq!(normalize_capture("\tfirst\n\t\tsecond  \n"),"first\n\tsecond\n");
        assert_eq!(normalize_capture("one\n\n two \n\n"),"one\n\n two\n\n");
        assert_eq!(normalize_capture("  first\n\tsecond \r\n\r\n")," first\nsecond\r\n\r\n");
        assert_eq!(normalize_capture("  \t a\r b \n c")," \t a\rb\nc");
        assert_eq!(normalize_capture("  \n  x \n  "),"\nx\n");
        assert_eq!(normalize_capture("\u{feff}  a  \u{3000}\n\u{00a0} b\u{00a0}\n")," a\nb\n");
        assert_eq!(normalize_capture("   "),"");
        assert_eq!(normalize_capture("\n\n"),"\n\n");
        assert_eq!(normalize_capture("a\u{2028} b \u{2028}c\u{2029}d\t"),"a\u{2028} b \u{2028}c\u{2029}d");
    }
    #[test] fn crud_and_search(){
        let e=Engine::open_in_memory().unwrap();
        let a=e.add_tag("Rust 语言").unwrap(); let b=e.add_tag("数据库").unwrap();
        let i=e.add_text("fn main() {}\r\n","例子", &[a.code.clone()], "rust").unwrap();
        assert!(e.add_text(" fn main() {} ","", &[],"").is_err());
        let found=e.query("MAIN","",100).unwrap();assert_eq!(found.len(),1);
        assert!(e.query("fn zzz","",100).unwrap().is_empty());
        assert!(e.query("main rust","",100).unwrap().is_empty());
        assert_eq!(e.query("main 例子","",100).unwrap().len(),1);
        assert_eq!(e.query("","empty",100).unwrap().len(),0);
        e.set_pins(&a.code,&[i.id.clone()]).unwrap(); assert_eq!(e.pin_ids(&a.code).unwrap(),vec![i.id.clone()]);
        let renamed=e.rename_tag(&a.code,"新名字").unwrap(); assert_eq!(e.pin_ids(&renamed.code).unwrap(),vec![i.id.clone()]);
        assert_eq!(e.record_use(&i.id).unwrap()>0,true);
        let updated=e.update_item(&i.id,"new body","r",&[b.code.clone()],"").unwrap(); assert_eq!(updated.tags,vec![b.code.clone()]); assert_eq!(updated.use_count,1);
        e.delete_tag(&b.code).unwrap(); assert_eq!(e.get_item(&i.id).unwrap().unwrap().tags.len(),0);
        assert_eq!(e.delete_items(&[i.id.clone()]).unwrap(),1); assert!(e.get_item(&i.id).unwrap().is_none());
    }
    #[test] fn image_round_trip_and_shared_blob(){
        let dir=std::env::temp_dir().join(format!("kuaitie-test-{}",now_ms())); fs::create_dir_all(&dir).unwrap();
        let e=Engine::open(&dir.join("k.db")).unwrap();
        let t=e.add_tag("截图").unwrap();
        let png=b"\x89PNG\r\n\x1a\nsynthetic-image";
        let i=e.add_image_bytes(png,"image/png","", &[t.code.clone()]).unwrap();
        assert_eq!(e.attachment_bytes(&i.image_digest).unwrap(),png);
        assert!(e.add_image_bytes(png,"image/png","",&[]).is_err());
        assert_eq!(e.counts().unwrap().referenced_attachments,1);
        e.integrity_check().unwrap(); e.delete_items(&[i.id]).unwrap();
        assert!(e.attachment_bytes(&i.image_digest).is_err());
        drop(e); fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn json_import_roundtrip_preserves_references_and_unreferenced_blobs(){
        let dir=std::env::temp_dir().join(format!("kuaite-import-test-{}",now_ms()));
        let bdir=dir.join("backup");fs::create_dir_all(bdir.join("attachments")).unwrap();
        let png1=b"\x89PNG\r\n\x1a\nfirst-synthetic-png";let png2=b"\x89PNG\r\n\x1a\nsecond-synthetic-png";
        fs::write(bdir.join("attachments/a.png"),png1).unwrap();fs::write(bdir.join("attachments/b.png"),png2).unwrap();
        let enc=|b:&[u8]| {let table=b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";let mut out=String::from("md5-");for ch in b.chunks(3){let n=((ch[0] as u32)<<16)|((ch.get(1).copied().unwrap_or(0) as u32)<<8)|(ch.get(2).copied().unwrap_or(0) as u32);out.push(table[((n>>18)&63) as usize] as char);out.push(table[((n>>12)&63) as usize] as char);out.push(if ch.len()>1{table[((n>>6)&63) as usize] as char}else{'='});out.push(if ch.len()>2{table[(n&63) as usize] as char}else{'='});}out};
        let d1=sha256(png1);let d2=sha256(png2);
        let doc=serde_json::json!({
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
        let file=bdir.join("backup.json");fs::write(&file,serde_json::to_vec(&doc).unwrap()).unwrap();
        let snap=read_legacy_backup(&file).unwrap();
        assert_eq!(snap.items.len(),2);assert_eq!(snap.items[0].tags,vec!["tag-a","tag-b"]);assert_eq!(snap.items[1].image_digest,d1);assert_eq!(snap.attachments.len(),2);assert_eq!(snap.deleted_items.len(),2);assert_eq!(snap.usage[0].count,7);
        let mut e=Engine::open(&dir.join("db/kuaitie.db")).unwrap();let report=e.import_file(&file).unwrap();
        assert_eq!(report.counts.items,2);assert_eq!(report.counts.text,1);assert_eq!(report.counts.images,1);assert_eq!(report.counts.tag_links,3);assert_eq!(report.counts.attachments,2);assert_eq!(report.counts.referenced_attachments,1);assert_eq!(report.counts.deleted_items,2);assert_eq!(report.counts.usage,1);
        assert_eq!(e.attachment_bytes(&d1).unwrap(),png1);assert_eq!(e.attachment_bytes(&d2).unwrap(),png2);assert_eq!(e.query("second note","",10).unwrap().len(),1);assert_eq!(e.query("SECOND note","tag-a",10).unwrap().len(),1);assert_eq!(e.query("second","tag-b",10).unwrap().len(),0);
        assert_eq!(e.get_item("collection/collect/1").unwrap().unwrap().use_count,7);assert_eq!(e.get_item("collection/collect/1").unwrap().unwrap().remark,"note");
        e.integrity_check().unwrap();
        // Corrupt a source attachment after import; application copy stays intact.
        fs::write(bdir.join("attachments/a.png"),b"modified source").unwrap();assert_eq!(e.attachment_bytes(&d1).unwrap(),png1);
        drop(e);let _=fs::remove_dir_all(&dir);
    }
    #[test]
    fn malformed_references_and_path_traversal_are_rejected_before_writes(){
        let dir=std::env::temp_dir().join(format!("kuaite-reject-test-{}",now_ms()));fs::create_dir_all(&dir).unwrap();
        let cases=[
            serde_json::json!({"format":"utools-collection-backup","formatVersion":1,"tags":[],"items":[{"id":"i","type":"text","content":"x","tags":[{"code":"missing"}]}],"usage":[],"attachments":[],"deleted":{}}),
            serde_json::json!({"format":"utools-collection-backup","formatVersion":1,"tags":[],"items":[{"id":"i","type":"text","content":"x","tags":[]},{"id":"i","type":"text","content":"y","tags":[]}],"usage":[],"attachments":[],"deleted":{}}),
            serde_json::json!({"format":"utools-collection-backup","formatVersion":1,"tags":[],"items":[{"id":"i","type":"image","image":{"digest":"00000000000000000000000000000000","contentType":"image/png"},"tags":[]}],"usage":[],"attachments":[],"deleted":{}}),
            serde_json::json!({"format":"other","formatVersion":1,"tags":[],"items":[],"usage":[],"attachments":[],"deleted":{}}),
        ];
        for (i,doc) in cases.iter().enumerate(){let p=dir.join(format!("{i}.json"));fs::write(&p,serde_json::to_vec(doc).unwrap()).unwrap();assert!(read_legacy_backup(&p).is_err());}
        let png=b"\x89PNG\r\n\x1a\npath-check";fs::write(dir.join("inside.png"),png).unwrap();
        let out=dir.join("outside.png");fs::write(&out,png).unwrap();
        let doc=serde_json::json!({"format":"utools-collection-backup","formatVersion":1,"tags":[],"items":[],"usage":[],"attachments":[{"digest":"AQEBAQEBAQEBAQEBAQEBAQ==","contentType":"image/png","length":png.len(),"file":"../outside.png","sha256":sha256(png)}],"deleted":{}});
        let p=dir.join("escape.json");fs::write(&p,serde_json::to_vec(&doc).unwrap()).unwrap();assert!(read_legacy_backup(&p).is_err());        let _=fs::remove_dir_all(&dir);
    }
}
