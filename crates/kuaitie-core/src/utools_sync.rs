//! Read-only conversion of the local uTools "备忘快贴" database.
//!
//! uTools stores the plugin in PouchDB's LevelDB layout below
//! `%APPDATA%\uTools\database\<id>`. The caller must copy a consistent
//! snapshot after uTools has fully exited; this module reads only that copy
//! and writes the format-1 JSON plus attachment files consumed by the
//! existing importer. It never opens the live database and never writes to
//! the uTools directory.

use crate::sha256;
use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

// PouchDB/leveldown encodes JavaScript strings as UTF-8, so the U+00FF
// sublevel separator is the two-byte sequence C3 BF in the on-disk keys.
const DOC_PREFIX: &[u8] = b"\xc3\xbfdocument-store\xc3\xbf";
const SEQ_PREFIX: &[u8] = b"\xc3\xbfby-sequence\xc3\xbf";
const BIN_PREFIX: &[u8] = b"\xc3\xbfattach-binary-store\xc3\xbf";
const LOG_BLOCK_SIZE: usize = 32768;
const LOG_HEADER_SIZE: usize = 7;
const SST_MAGIC: u64 = 0xdb4775248b80fb57;
const SST_FOOTER_SIZE: usize = 48;

#[derive(Debug)]
pub struct UtoolsBackupReport {
    pub source_documents: usize,
    pub items: usize,
    pub tags: usize,
    pub usage: usize,
    pub attachments: usize,
    pub deleted_items: usize,
    pub deleted_tags: usize,
    pub skipped_usage: usize,
    pub warnings: Vec<String>,
}

/// Chooses the most recently written uTools database below `database_root`.
///
/// uTools uses one LevelDB directory per local database. The old `default`
/// directory can remain after an upgrade, so the active one is the directory
/// whose files have the newest modification time.
pub fn find_utools_database(database_root: &Path) -> Result<PathBuf> {
    if !database_root.is_dir() {
        bail!("未找到 uTools 数据目录 {}", database_root.display());
    }
    let mut candidates: Vec<(SystemTime, PathBuf)> = Vec::new();
    for entry in fs::read_dir(database_root)
        .with_context(|| format!("无法读取 uTools 数据目录 {}", database_root.display()))?
    {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let dir = entry.path();
        if !dir.join("CURRENT").is_file() {
            continue;
        }
        let mut newest = SystemTime::UNIX_EPOCH;
        if let Ok(files) = fs::read_dir(&dir) {
            for file in files.flatten() {
                let name = file.file_name();
                let name = name.to_string_lossy();
                if !is_database_data_file(&*name) {
                    continue;
                }
                if let Ok(meta) = file.metadata() {
                    if let Ok(modified) = meta.modified() {
                        if modified > newest {
                            newest = modified;
                        }
                    }
                }
            }
        }
        candidates.push((newest, dir));
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let Some((_, dir)) = candidates.into_iter().next() else {
        bail!("未找到 uTools 数据库（{}）", database_root.display());
    };
    Ok(dir)
}

fn is_database_data_file(name: &str) -> bool {
    name == "CURRENT"
        || name.starts_with("MANIFEST-")
        || name.ends_with(".ldb")
        || name.ends_with(".sst")
        || name
            .strip_suffix(".log")
            .is_some_and(|stem| !stem.is_empty() && stem.bytes().all(|b| b.is_ascii_digit()))
}

/// Converts a copied uTools LevelDB snapshot into KuaiTie backup format 1.
pub fn write_utools_backup(
    snapshot_database: &Path,
    output_dir: &Path,
) -> Result<UtoolsBackupReport> {
    let logical = read_logical(snapshot_database).map_err(|err| {
        err.context(format!(
            "无法读取 uTools 数据库 {}",
            snapshot_database.display()
        ))
    })?;
    let (docs, bodies, binaries) = split_logical(&logical)?;
    drop(logical);
    if docs.is_empty() {
        bail!("uTools 数据库中没有备忘快贴数据");
    }
    fs::create_dir_all(output_dir.join("attachments"))
        .with_context(|| format!("无法创建同步临时目录 {}", output_dir.display()))?;
    write_backup(docs, bodies, binaries, output_dir)
}

#[derive(Debug)]
struct DocMeta {
    deleted: bool,
    winning_rev: String,
}

#[derive(Serialize)]
struct BackupFile {
    format: &'static str,
    #[serde(rename = "formatVersion")]
    format_version: u32,
    tags: Vec<TagOut>,
    items: Vec<ItemOut>,
    usage: Vec<UsageOut>,
    attachments: Vec<AttachmentOut>,
    deleted: DeletedOut,
}

#[derive(Serialize)]
struct TagOut {
    code: String,
    name: String,
    explain: String,
    icon: String,
    rev: String,
}

#[derive(Serialize)]
struct ItemOut {
    id: String,
    #[serde(rename = "type")]
    kind: &'static str,
    content: String,
    remark: String,
    #[serde(rename = "contentType")]
    content_type: String,
    #[serde(rename = "codeLang")]
    code_lang: String,
    #[serde(rename = "createdMs")]
    created_ms: i64,
    rev: String,
    tags: Vec<ItemTagOut>,
    #[serde(skip_serializing_if = "Option::is_none")]
    image: Option<ImageRefOut>,
}

#[derive(Serialize)]
struct ItemTagOut {
    code: String,
}

#[derive(Serialize)]
struct ImageRefOut {
    digest: String,
    #[serde(rename = "contentType")]
    content_type: String,
}

#[derive(Serialize)]
struct UsageOut {
    #[serde(rename = "itemId")]
    item_id: String,
    count: i64,
    #[serde(rename = "useAtMs")]
    use_at_ms: i64,
    rev: String,
}

#[derive(Serialize)]
struct AttachmentOut {
    digest: String,
    #[serde(rename = "contentType")]
    content_type: String,
    length: u64,
    file: String,
    sha256: String,
}

#[derive(Serialize)]
struct DeletedOut {
    #[serde(rename = "collectionTombstones")]
    items: Vec<String>,
    #[serde(rename = "tagTombstones")]
    tags: Vec<String>,
}

fn relevant_id(id: &str) -> bool {
    id.starts_with("collection/collect/")
        || id.starts_with("collection/use_collect/")
        || id.starts_with("collection/attachment/")
        || id.starts_with("//feature/collection/")
}

fn split_logical(
    logical: &HashMap<Vec<u8>, Vec<u8>>,
) -> Result<(
    HashMap<String, DocMeta>,
    HashMap<String, Value>,
    HashMap<String, Vec<u8>>,
)> {
    let mut docs: HashMap<String, DocMeta> = HashMap::new();
    for (key, value) in logical {
        let Some(rest) = key.strip_prefix(DOC_PREFIX) else {
            continue;
        };
        let id = std::str::from_utf8(rest).context("uTools 文档 ID 不是 UTF-8")?;
        if !relevant_id(id) {
            continue;
        }
        let meta = parse_meta(value, id)?;
        docs.insert(id.to_string(), meta);
    }

    let mut bodies: HashMap<String, Value> = HashMap::new();
    for (key, value) in logical {
        if !key.starts_with(SEQ_PREFIX) {
            continue;
        }
        let doc: Value = serde_json::from_slice(value).context("uTools 修订内容不是有效 JSON")?;
        let Some(id) = doc.get("_id").and_then(Value::as_str).map(str::to_owned) else {
            continue;
        };
        let Some(meta) = docs.get(&id) else {
            continue;
        };
        if meta.deleted {
            continue;
        }
        let Some(rev) = doc.get("_rev").and_then(Value::as_str) else {
            continue;
        };
        if rev == meta.winning_rev {
            let duplicate = bodies.insert(id.clone(), doc).is_some();
            if duplicate {
                bail!("uTools 文档出现重复的当前修订：{id}");
            }
        }
    }

    let mut binaries: HashMap<String, Vec<u8>> = HashMap::new();
    for (key, value) in logical {
        let Some(rest) = key.strip_prefix(BIN_PREFIX) else {
            continue;
        };
        let digest = std::str::from_utf8(rest).context("uTools 附件摘要不是 UTF-8")?;
        binaries.insert(digest.to_string(), value.clone());
    }
    Ok((docs, bodies, binaries))
}

fn parse_meta(value: &[u8], id: &str) -> Result<DocMeta> {
    let raw: Value = serde_json::from_slice(value)
        .with_context(|| format!("uTools 文档元数据不是有效 JSON：{id}"))?;
    let deleted = raw.get("deleted").and_then(Value::as_bool).unwrap_or(false);
    let winning_rev = raw
        .get("winningRev")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if !deleted && winning_rev.is_empty() {
        bail!("uTools 文档缺少当前修订：{id}");
    }
    Ok(DocMeta {
        deleted,
        winning_rev,
    })
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

fn live_body<'a>(id: &str, bodies: &'a HashMap<String, Value>) -> Result<&'a Value> {
    bodies
        .get(id)
        .ok_or_else(|| anyhow!("uTools 文档缺少当前正文：{id}"))
}

fn write_backup(
    docs: HashMap<String, DocMeta>,
    bodies: HashMap<String, Value>,
    binaries: HashMap<String, Vec<u8>>,
    output_dir: &Path,
) -> Result<UtoolsBackupReport> {
    let mut ids: Vec<&str> = docs.keys().map(String::as_str).collect();
    ids.sort_unstable();
    let source_documents = docs.len();

    let mut tags: Vec<TagOut> = Vec::new();
    let mut deleted_tags: Vec<String> = Vec::new();
    let mut live_tag_codes: HashSet<String> = HashSet::new();
    let mut live_tag_names: HashSet<String> = HashSet::new();
    for id in ids
        .iter()
        .filter(|id| id.starts_with("//feature/collection/"))
    {
        let meta = docs.get(*id).expect("id came from docs");
        if meta.deleted {
            deleted_tags.push(id.to_string());
            continue;
        }
        let body = live_body(*id, &bodies)?;
        let code = text(body, "code");
        if code.trim().is_empty() {
            bail!("uTools 标签缺少代码：{id}");
        }
        let name = body
            .get("cmds")
            .and_then(Value::as_array)
            .and_then(|cmds| cmds.first())
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if name.is_empty() {
            bail!("uTools 标签缺少名称：{id}");
        }
        if name.chars().count() > crate::MAX_TAG_NAME_CHARS {
            bail!("uTools 标签名称过长：{id}");
        }
        if !live_tag_codes.insert(code.to_string()) {
            bail!("uTools 标签代码重复：{code}");
        }
        if !live_tag_names.insert(name.clone()) {
            bail!("uTools 标签名称重复：{name}");
        }
        let rev = text(body, "_rev");
        tags.push(TagOut {
            code: code.to_string(),
            name,
            explain: text(body, "explain").to_string(),
            icon: text(body, "icon").to_string(),
            rev: if rev.is_empty() {
                meta.winning_rev.clone()
            } else {
                rev.to_string()
            },
        });
    }

    let mut attachments: Vec<AttachmentOut> = Vec::new();
    let mut attachment_digests: HashSet<String> = HashSet::new();
    let mut live_attachment_docs: HashSet<String> = HashSet::new();
    for id in ids
        .iter()
        .filter(|id| id.starts_with("collection/attachment/"))
    {
        let meta = docs.get(*id).expect("id came from docs");
        if meta.deleted {
            continue;
        }
        let body = live_body(*id, &bodies)?;
        let attached = body
            .get("_attachments")
            .and_then(Value::as_object)
            .ok_or_else(|| anyhow!("uTools 附件文档缺少 _attachments：{id}"))?;
        if attached.is_empty() {
            bail!("uTools 附件文档没有附件：{id}");
        }
        let doc_digest = id
            .strip_prefix("collection/attachment/")
            .unwrap_or("")
            .to_string();
        live_attachment_docs.insert(doc_digest);
        for info in attached.values() {
            let digest = info
                .get("digest")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("uTools 附件缺少摘要：{id}"))?;
            let mime = info
                .get("content_type")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("uTools 附件缺少类型：{id}"))?;
            let declared = info
                .get("length")
                .and_then(Value::as_u64)
                .ok_or_else(|| anyhow!("uTools 附件缺少长度：{id}"))?;
            let raw = binaries
                .get(digest)
                .ok_or_else(|| anyhow!("uTools 附件缺少二进制内容：{id}"))?;
            if raw.len() as u64 != declared {
                bail!("uTools 附件长度不一致：{id}");
            }
            if raw.len() as u64 > crate::MAX_IMAGE_BYTES {
                bail!("uTools 附件超过图片大小上限：{id}");
            }
            let ext = match mime {
                "image/png" => "png",
                "image/jpeg" | "image/jpg" => "jpg",
                other => bail!("不支持的 uTools 图片类型 {other}：{id}"),
            };
            if !attachment_digests.insert(digest.to_string()) {
                continue;
            }
            let digest_sha = sha256(raw);
            let rel = format!("attachments/{digest_sha}.{ext}");
            let target = output_dir.join(&rel);
            if !target.exists() {
                fs::write(&target, raw)
                    .with_context(|| format!("无法写出 uTools 图片附件 {}", target.display()))?;
            }
            attachments.push(AttachmentOut {
                digest: digest.to_string(),
                content_type: mime.to_string(),
                length: declared,
                file: rel,
                sha256: digest_sha,
            });
        }
    }
    attachments.sort_by(|a, b| a.digest.cmp(&b.digest));

    let mut items: Vec<ItemOut> = Vec::new();
    let mut deleted_items: Vec<String> = Vec::new();
    let mut live_items: HashSet<String> = HashSet::new();
    for id in ids
        .iter()
        .filter(|id| id.starts_with("collection/collect/"))
    {
        let meta = docs.get(*id).expect("id came from docs");
        if meta.deleted {
            deleted_items.push(id.to_string());
            continue;
        }
        let body = live_body(*id, &bodies)?;
        let created = id
            .strip_prefix("collection/collect/")
            .and_then(|suffix| suffix.parse::<i64>().ok())
            .ok_or_else(|| anyhow!("uTools 条目 ID 中没有创建时间：{id}"))?;

        let mut item_tags: Vec<ItemTagOut> = Vec::new();
        let mut seen_links: HashSet<&str> = HashSet::new();
        if let Some(links) = body.get("tags").and_then(Value::as_array) {
            for link in links {
                let code = link
                    .as_str()
                    .ok_or_else(|| anyhow!("uTools 条目标签格式无效：{id}"))?;
                if !live_tag_codes.contains(code) {
                    bail!("uTools 条目 {id} 引用了不存在的标签 {code}");
                }
                if seen_links.insert(code) {
                    item_tags.push(ItemTagOut {
                        code: code.to_string(),
                    });
                }
            }
        }

        let image = match body.get("image") {
            Some(Value::Object(object)) => {
                let digest = object.get("digest").and_then(Value::as_str).unwrap_or("");
                if digest.is_empty() {
                    bail!("uTools 图片条目缺少附件摘要：{id}");
                }
                let lookup = digest.to_ascii_lowercase();
                if !live_attachment_docs.contains(&lookup) {
                    bail!("uTools 图片条目引用了不存在的附件：{id}");
                }
                Some(ImageRefOut {
                    digest: lookup,
                    content_type: object
                        .get("contentType")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                })
            }
            Some(Value::Null) | None => None,
            Some(_) => bail!("uTools 图片字段格式无效：{id}"),
        };
        let rev = text(body, "_rev");
        items.push(ItemOut {
            id: id.to_string(),
            kind: if image.is_some() { "image" } else { "text" },
            content: text(body, "content").to_string(),
            remark: text(body, "remark").to_string(),
            content_type: text(body, "contentType").to_string(),
            code_lang: text(body, "codeLang").to_string(),
            created_ms: created,
            rev: if rev.is_empty() {
                meta.winning_rev.clone()
            } else {
                rev.to_string()
            },
            image,
            tags: item_tags,
        });
        live_items.insert(id.to_string());
    }
    deleted_items.sort();

    let mut usage: Vec<UsageOut> = Vec::new();
    let mut skipped_usage = 0usize;
    for id in ids
        .iter()
        .filter(|id| id.starts_with("collection/use_collect/"))
    {
        let meta = docs.get(*id).expect("id came from docs");
        if meta.deleted {
            continue;
        }
        let suffix = id.strip_prefix("collection/use_collect/").unwrap_or("");
        let item_id = format!("collection/collect/{suffix}");
        if !live_items.contains(&item_id) {
            skipped_usage += 1;
            continue;
        }
        let body = live_body(*id, &bodies)?;
        let count = body.get("count").and_then(Value::as_i64).unwrap_or(0);
        if count < 0 {
            bail!("uTools 使用次数无效：{id}");
        }
        let use_at_ms = body.get("useAt").and_then(Value::as_i64).unwrap_or(0);
        let rev = text(body, "_rev");
        usage.push(UsageOut {
            item_id,
            count,
            use_at_ms,
            rev: if rev.is_empty() {
                meta.winning_rev.clone()
            } else {
                rev.to_string()
            },
        });
    }
    usage.sort_by(|a, b| a.item_id.cmp(&b.item_id));
    deleted_tags.sort();

    let warnings = if skipped_usage > 0 {
        vec![format!("忽略了 {skipped_usage} 条指向已删除条目的使用记录")]
    } else {
        Vec::new()
    };
    let backup = BackupFile {
        format: "utools-collection-backup",
        format_version: 1,
        tags,
        items,
        usage,
        attachments,
        deleted: DeletedOut {
            items: deleted_items,
            tags: deleted_tags,
        },
    };
    let report = UtoolsBackupReport {
        source_documents,
        items: backup.items.len(),
        tags: backup.tags.len(),
        usage: backup.usage.len(),
        attachments: backup.attachments.len(),
        deleted_items: backup.deleted.items.len(),
        deleted_tags: backup.deleted.tags.len(),
        skipped_usage,
        warnings,
    };

    let json_path = output_dir.join("backup.json");
    if json_path.exists() {
        bail!("同步临时备份已存在：{}", json_path.display());
    }
    let temp_path = output_dir.join("backup.json.tmp");
    {
        let file = fs::File::create(&temp_path)
            .with_context(|| format!("无法创建 {}", temp_path.display()))?;
        let mut writer = BufWriter::new(file);
        serde_json::to_writer(&mut writer, &backup).context("写入 uTools 备份 JSON 失败")?;
        writer.flush()?;
    }
    fs::rename(&temp_path, &json_path)
        .with_context(|| format!("无法完成 uTools 备份 JSON {}", json_path.display()))?;
    Ok(report)
}

fn read_logical(database: &Path) -> Result<HashMap<Vec<u8>, Vec<u8>>> {
    let current = fs::read_to_string(database.join("CURRENT"))
        .with_context(|| format!("无法读取 uTools CURRENT（{}）", database.display()))?;
    let manifest_name = current.trim();
    if manifest_name.is_empty() {
        bail!("uTools CURRENT 文件为空");
    }
    let manifest = fs::read(database.join(manifest_name)).with_context(|| {
        format!(
            "无法读取 uTools 数据库清单 {}",
            database.join(manifest_name).display()
        )
    })?;
    let mut files: HashSet<u64> = HashSet::new();
    for record in read_log_records(&manifest)? {
        apply_version_edit(&record, &mut files)?;
    }
    let mut best: HashMap<Vec<u8>, (u64, Option<Vec<u8>>)> = HashMap::new();
    for number in files {
        let mut found = None;
        for ext in ["ldb", "sst"] {
            let path = database.join(format!("{number:06}.{ext}"));
            if path.is_file() {
                found = Some(path);
                break;
            }
        }
        let path = found.ok_or_else(|| anyhow!("uTools 数据库缺少表文件 {number}"))?;
        read_sst(&path, &mut best)
            .map_err(|err| err.context(format!("无法读取 uTools 数据表 {}", path.display())))?;
    }
    let mut logs: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(database)
        .with_context(|| format!("无法列出 uTools 数据库 {}", database.display()))?
    {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Some(stem) = name.strip_suffix(".log") else {
            continue;
        };
        if !stem.is_empty() && stem.bytes().all(|b| b.is_ascii_digit()) {
            logs.push(entry.path());
        }
    }
    logs.sort();
    for path in logs {
        let data =
            fs::read(&path).with_context(|| format!("无法读取 uTools 日志 {}", path.display()))?;
        for record in read_log_records(&data)? {
            apply_write_batch(&record, &mut best)
                .map_err(|err| err.context(format!("无法解析 uTools 日志 {}", path.display())))?;
        }
    }
    Ok(best
        .into_iter()
        .filter_map(|(key, (_, value))| value.map(|value| (key, value)))
        .collect())
}

fn relevant_key(key: &[u8]) -> bool {
    key.starts_with(DOC_PREFIX) || key.starts_with(SEQ_PREFIX) || key.starts_with(BIN_PREFIX)
}

fn consider(
    best: &mut HashMap<Vec<u8>, (u64, Option<Vec<u8>>)>,
    user_key: &[u8],
    sequence: u64,
    value: Option<&[u8]>,
) {
    if !relevant_key(user_key) {
        return;
    }
    match best.get_mut(user_key) {
        Some((old_sequence, old_value)) => {
            if sequence > *old_sequence {
                *old_sequence = sequence;
                *old_value = value.map(|bytes| bytes.to_vec());
            }
        }
        None => {
            best.insert(
                user_key.to_vec(),
                (sequence, value.map(|bytes| bytes.to_vec())),
            );
        }
    }
}

fn apply_version_edit(record: &[u8], files: &mut HashSet<u64>) -> Result<()> {
    let mut pos = 0usize;
    while pos < record.len() {
        let tag = read_varint(record, &mut pos)?;
        match tag {
            1 => {
                read_length_prefixed(record, &mut pos)?;
            }
            2 | 3 | 4 | 9 => {
                read_varint(record, &mut pos)?;
            }
            5 => {
                read_varint(record, &mut pos)?;
                read_length_prefixed(record, &mut pos)?;
            }
            6 => {
                read_varint(record, &mut pos)?;
                let number = read_varint(record, &mut pos)?;
                files.remove(&number);
            }
            7 => {
                read_varint(record, &mut pos)?;
                let number = read_varint(record, &mut pos)?;
                read_varint(record, &mut pos)?;
                read_length_prefixed(record, &mut pos)?;
                read_length_prefixed(record, &mut pos)?;
                files.insert(number);
            }
            other => bail!("不支持的 uTools 数据库清单标签 {other}"),
        }
    }
    Ok(())
}

fn apply_write_batch(
    record: &[u8],
    best: &mut HashMap<Vec<u8>, (u64, Option<Vec<u8>>)>,
) -> Result<()> {
    if record.len() < 12 {
        bail!("uTools 日志中的写入批次过短");
    }
    let mut sequence_bytes = [0u8; 8];
    sequence_bytes.copy_from_slice(&record[..8]);
    let sequence_start = u64::from_le_bytes(sequence_bytes);
    let mut count_bytes = [0u8; 4];
    count_bytes.copy_from_slice(&record[8..12]);
    let count = u32::from_le_bytes(count_bytes);
    let mut pos = 12usize;
    for offset in 0..count {
        let tag = *record
            .get(pos)
            .ok_or_else(|| anyhow!("uTools 写入批次提前结束"))?;
        pos += 1;
        let key = read_length_prefixed(record, &mut pos)?;
        let value = match tag {
            0 => None,
            1 => Some(read_length_prefixed(record, &mut pos)?),
            other => bail!("不支持的 uTools 写入批次类型 {other}"),
        };
        consider(best, key, sequence_start.wrapping_add(offset as u64), value);
    }
    if pos != record.len() {
        bail!("uTools 写入批次有多余字节");
    }
    Ok(())
}

fn read_sst(path: &Path, best: &mut HashMap<Vec<u8>, (u64, Option<Vec<u8>>)>) -> Result<()> {
    let data = fs::read(path)?;
    if data.len() < SST_FOOTER_SIZE {
        bail!("uTools 数据表过短");
    }
    let footer = &data[data.len() - SST_FOOTER_SIZE..];
    let mut magic_bytes = [0u8; 8];
    magic_bytes.copy_from_slice(&footer[40..48]);
    if u64::from_le_bytes(magic_bytes) != SST_MAGIC {
        bail!("uTools 数据表尾标识无效");
    }
    let mut footer_pos = 0usize;
    let _metaindex = read_block_handle(&footer[..40], &mut footer_pos)?;
    let index = read_block_handle(&footer[..40], &mut footer_pos)?;
    let (index_block, index_end) = read_block(&data, index.0, index.1)?;
    let mut handles: Vec<(usize, usize)> = Vec::new();
    for_each_block_entry(&index_block, index_end, |_key, value| {
        let mut pos = 0usize;
        let handle = read_block_handle(value, &mut pos)?;
        if pos != value.len() {
            bail!("uTools 数据表索引有多余字节");
        }
        handles.push(handle);
        Ok(())
    })?;
    for (offset, size) in handles {
        let (block, entries_end) = read_block(&data, offset, size)?;
        for_each_block_entry(&block, entries_end, |internal_key, value| {
            if internal_key.len() < 8 {
                bail!("uTools 数据表键过短");
            }
            let mut tag_bytes = [0u8; 8];
            tag_bytes.copy_from_slice(&internal_key[internal_key.len() - 8..]);
            let tag = u64::from_le_bytes(tag_bytes);
            let sequence = tag >> 8;
            let typ = (tag & 0xff) as u8;
            let user_key = &internal_key[..internal_key.len() - 8];
            match typ {
                0 => consider(best, user_key, sequence, None),
                1 => consider(best, user_key, sequence, Some(value)),
                other => bail!("uTools 数据表值类型无效 {other}"),
            }
            Ok(())
        })?;
    }
    Ok(())
}

fn read_block(data: &[u8], offset: usize, size: usize) -> Result<(Vec<u8>, usize)> {
    let end = offset
        .checked_add(size)
        .ok_or_else(|| anyhow!("uTools 数据块偏移溢出"))?;
    let trailer_end = end
        .checked_add(5)
        .ok_or_else(|| anyhow!("uTools 数据块偏移溢出"))?;
    if trailer_end > data.len() {
        bail!("uTools 数据块超出文件");
    }
    let raw = &data[offset..end];
    let compression = data[end];
    let block = match compression {
        0 => raw.to_vec(),
        1 => snappy_decompress(raw)?,
        other => bail!("不支持的 uTools 数据块压缩类型 {other}"),
    };
    if block.len() < 4 {
        bail!("uTools 数据块过短");
    }
    let mut restart_bytes = [0u8; 4];
    restart_bytes.copy_from_slice(&block[block.len() - 4..]);
    let restart_count = u32::from_le_bytes(restart_bytes) as usize;
    let restart_size = restart_count
        .checked_mul(4)
        .ok_or_else(|| anyhow!("uTools 数据块重启表溢出"))?;
    let entries_end = block
        .len()
        .checked_sub(4)
        .and_then(|n| n.checked_sub(restart_size))
        .ok_or_else(|| anyhow!("uTools 数据块重启表无效"))?;
    Ok((block, entries_end))
}

fn for_each_block_entry(
    block: &[u8],
    entries_end: usize,
    mut each: impl FnMut(&[u8], &[u8]) -> Result<()>,
) -> Result<()> {
    let mut pos = 0usize;
    let mut previous: Vec<u8> = Vec::new();
    while pos < entries_end {
        let shared = read_varint(block, &mut pos)? as usize;
        let non_shared = read_varint(block, &mut pos)? as usize;
        let value_len = read_varint(block, &mut pos)? as usize;
        if shared > previous.len() {
            bail!("uTools 数据块键前缀无效");
        }
        let key_end = pos
            .checked_add(non_shared)
            .filter(|end| *end <= entries_end)
            .ok_or_else(|| anyhow!("uTools 数据块键超出范围"))?;
        let value_end = key_end
            .checked_add(value_len)
            .filter(|end| *end <= entries_end)
            .ok_or_else(|| anyhow!("uTools 数据块值超出范围"))?;
        let mut key: Vec<u8> = Vec::with_capacity(shared + non_shared);
        key.extend_from_slice(&previous[..shared]);
        key.extend_from_slice(&block[pos..key_end]);
        each(&key, &block[key_end..value_end])?;
        previous = key;
        pos = value_end;
    }
    if pos != entries_end {
        bail!("uTools 数据块条目未对齐");
    }
    Ok(())
}

fn read_block_handle(data: &[u8], pos: &mut usize) -> Result<(usize, usize)> {
    let offset = read_varint(data, pos)?;
    let size = read_varint(data, pos)?;
    let offset = usize::try_from(offset).map_err(|_| anyhow!("uTools 数据块偏移过大"))?;
    let size = usize::try_from(size).map_err(|_| anyhow!("uTools 数据块大小过大"))?;
    Ok((offset, size))
}

fn read_length_prefixed<'a>(data: &'a [u8], pos: &mut usize) -> Result<&'a [u8]> {
    let len = read_varint(data, pos)?;
    let len = usize::try_from(len).map_err(|_| anyhow!("uTools 数据字段过长"))?;
    let end = (*pos)
        .checked_add(len)
        .filter(|end| *end <= data.len())
        .ok_or_else(|| anyhow!("uTools 数据字段超出范围"))?;
    let slice = &data[*pos..end];
    *pos = end;
    Ok(slice)
}

fn read_varint(data: &[u8], pos: &mut usize) -> Result<u64> {
    let mut result = 0u64;
    let mut shift = 0u32;
    for _ in 0..10 {
        let byte = *data
            .get(*pos)
            .ok_or_else(|| anyhow!("uTools 变长整数提前结束"))?;
        *pos += 1;
        result |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(result);
        }
        shift += 7;
    }
    bail!("uTools 变长整数过长");
}

fn read_log_records(data: &[u8]) -> Result<Vec<Vec<u8>>> {
    let mut records = Vec::new();
    let mut partial: Option<Vec<u8>> = None;
    let mut pos = 0usize;
    while pos < data.len() {
        let remaining = LOG_BLOCK_SIZE - (pos % LOG_BLOCK_SIZE);
        if remaining < LOG_HEADER_SIZE {
            pos += remaining;
            continue;
        }
        if pos + LOG_HEADER_SIZE > data.len() {
            break;
        }
        let length = u16::from_le_bytes([data[pos + 4], data[pos + 5]]) as usize;
        let kind = data[pos + 6];
        pos += LOG_HEADER_SIZE;
        if kind == 0 {
            if length != 0 {
                bail!("uTools 日志记录类型无效");
            }
            pos += remaining - LOG_HEADER_SIZE;
            continue;
        }
        if length > remaining - LOG_HEADER_SIZE {
            bail!("uTools 日志记录越过数据块");
        }
        if pos + length > data.len() {
            break;
        }
        let payload = &data[pos..pos + length];
        pos += length;
        match kind {
            1 => {
                if partial.is_some() {
                    bail!("uTools 日志记录不完整");
                }
                records.push(payload.to_vec());
            }
            2 => {
                if partial.is_some() {
                    bail!("uTools 日志记录不完整");
                }
                partial = Some(payload.to_vec());
            }
            3 => {
                partial
                    .as_mut()
                    .ok_or_else(|| anyhow!("uTools 日志记录缺少前半段"))?
                    .extend_from_slice(payload);
            }
            4 => {
                let mut record = partial
                    .take()
                    .ok_or_else(|| anyhow!("uTools 日志记录缺少前半段"))?;
                record.extend_from_slice(payload);
                records.push(record);
            }
            other => bail!("不支持的 uTools 日志记录类型 {other}"),
        }
    }
    Ok(records)
}

fn snappy_decompress(data: &[u8]) -> Result<Vec<u8>> {
    let mut pos = 0usize;
    let expected = usize::try_from(read_varint(data, &mut pos)?)
        .map_err(|_| anyhow!("uTools Snappy 数据过长"))?;
    if expected > 64 * 1024 * 1024 {
        bail!("uTools Snappy 解压大小异常");
    }
    let mut out: Vec<u8> = Vec::with_capacity(expected);
    while pos < data.len() {
        let tag = data[pos];
        pos += 1;
        match tag & 3 {
            0 => {
                let mut len = (tag >> 2) as usize;
                if len < 60 {
                    len += 1;
                } else {
                    let extra = len - 59;
                    if pos + extra > data.len() {
                        bail!("uTools Snappy 字面量长度不完整");
                    }
                    let mut value = 0usize;
                    for (index, byte) in data[pos..pos + extra].iter().enumerate() {
                        value |= usize::from(*byte) << (8 * index);
                    }
                    pos += extra;
                    len = value
                        .checked_add(1)
                        .ok_or_else(|| anyhow!("uTools Snappy 字面量过长"))?;
                }
                let end = pos
                    .checked_add(len)
                    .filter(|end| *end <= data.len())
                    .ok_or_else(|| anyhow!("uTools Snappy 字面量超出范围"))?;
                out.extend_from_slice(&data[pos..end]);
                pos = end;
            }
            kind => {
                let (len, offset) = match kind {
                    1 => {
                        let len = usize::from((tag >> 2) & 0x7) + 4;
                        let next = *data
                            .get(pos)
                            .ok_or_else(|| anyhow!("uTools Snappy 复制偏移不完整"))?;
                        pos += 1;
                        let offset = (usize::from(tag & 0xe0) << 3) | usize::from(next);
                        (len, offset)
                    }
                    2 => {
                        if pos + 2 > data.len() {
                            bail!("uTools Snappy 复制偏移不完整");
                        }
                        let len = usize::from(tag >> 2) + 1;
                        let offset = usize::from(u16::from_le_bytes([data[pos], data[pos + 1]]));
                        pos += 2;
                        (len, offset)
                    }
                    _ => {
                        if pos + 4 > data.len() {
                            bail!("uTools Snappy 复制偏移不完整");
                        }
                        let len = usize::from(tag >> 2) + 1;
                        let mut bytes = [0u8; 4];
                        bytes.copy_from_slice(&data[pos..pos + 4]);
                        pos += 4;
                        (len, u32::from_le_bytes(bytes) as usize)
                    }
                };
                if offset == 0 || offset > out.len() {
                    bail!("uTools Snappy 复制偏移无效");
                }
                for _ in 0..len {
                    let byte = out[out.len() - offset];
                    out.push(byte);
                }
            }
        }
    }
    if out.len() != expected {
        bail!("uTools Snappy 解压长度不一致");
    }
    Ok(out)
}

#[cfg(all(test, feature = "rusqlite"))]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_dir(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "kuaite-utools-sync-test-{name}-{}-{}",
            std::process::id(),
            crate::now_ms_public()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn snappy_literals_and_overlapping_copies_decode() {
        let literal = [5u8, 0x10, b'h', b'e', b'l', b'l', b'o'];
        assert_eq!(snappy_decompress(&literal).unwrap(), b"hello".to_vec());
        let copy = [6u8, 0x00, b'a', 0x05, 1u8];
        assert_eq!(snappy_decompress(&copy).unwrap(), b"aaaaaa".to_vec());
    }

    #[test]
    fn log_records_accept_a_full_record_and_a_truncated_tail() {
        let payload = b"record";
        let mut data = Vec::new();
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        data.push(1);
        data.extend_from_slice(payload);
        let records = read_log_records(&data).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0], payload.to_vec());

        data.push(7);
        let records = read_log_records(&data).unwrap();
        assert_eq!(records.len(), 1);
    }

    #[test]
    fn builds_format_one_backup_with_images_usage_and_tombstones() {
        let dir = temp_dir("format-one");
        let backup_dir = dir.join("backup");
        fs::create_dir_all(backup_dir.join("attachments")).unwrap();

        let tag_code = "a".repeat(32);
        let tag_id = format!("//feature/collection/{tag_code}");
        let dead_tag_code = "b".repeat(32);
        let dead_tag_id = format!("//feature/collection/{dead_tag_code}");
        let text_id = "collection/collect/1700000000001".to_string();
        let image_id = "collection/collect/1700000000002".to_string();
        let deleted_id = "collection/collect/deleted".to_string();
        let attachment_hex = "0".repeat(32);
        let attachment_id = format!("collection/attachment/{attachment_hex}");
        let attachment_digest = "md5-AAAAAAAAAAAAAAAAAAAAAA==";
        let usage_id = "collection/use_collect/1700000000001".to_string();

        let mut docs = HashMap::new();
        docs.insert(
            tag_id.clone(),
            DocMeta {
                deleted: false,
                winning_rev: "1-tag".into(),
            },
        );
        docs.insert(
            dead_tag_id.clone(),
            DocMeta {
                deleted: true,
                winning_rev: "2-dead".into(),
            },
        );
        docs.insert(
            text_id.clone(),
            DocMeta {
                deleted: false,
                winning_rev: "3-text".into(),
            },
        );
        docs.insert(
            image_id.clone(),
            DocMeta {
                deleted: false,
                winning_rev: "1-image".into(),
            },
        );
        docs.insert(
            deleted_id.clone(),
            DocMeta {
                deleted: true,
                winning_rev: "2-deleted".into(),
            },
        );
        docs.insert(
            attachment_id.clone(),
            DocMeta {
                deleted: false,
                winning_rev: "1-attachment".into(),
            },
        );
        docs.insert(
            usage_id.clone(),
            DocMeta {
                deleted: false,
                winning_rev: "1-usage".into(),
            },
        );

        let mut bodies = HashMap::new();
        bodies.insert(
            tag_id.clone(),
            json!({
                "_id": tag_id.clone(),
                "_rev": "1-tag",
                "code": tag_code.clone(),
                "cmds": ["合成标签"],
                "explain": "标签",
                "icon": "tag.png"
            }),
        );
        bodies.insert(
            text_id.clone(),
            json!({
                "_id": text_id.clone(),
                "_rev": "3-text",
                "content": "first",
                "remark": "note",
                "contentType": "code",
                "codeLang": "json",
                "tags": [tag_code.clone()]
            }),
        );
        bodies.insert(
            image_id.clone(),
            json!({
                "_id": image_id.clone(),
                "_rev": "1-image",
                "remark": "picture",
                "tags": [tag_code],
                "image": {"digest": attachment_hex.clone(), "contentType": "image/png"}
            }),
        );
        bodies.insert(
            attachment_id.clone(),
            json!({
                "_id": attachment_id.clone(),
                "_rev": "1-attachment",
                "_attachments": {
                    "0": {
                        "digest": attachment_digest,
                        "content_type": "image/png",
                        "length": 8,
                        "revpos": 1
                    }
                }
            }),
        );
        bodies.insert(
            usage_id.clone(),
            json!({
                "_id": usage_id.clone(),
                "_rev": "1-usage",
                "count": 2,
                "useAt": 1700000000100_i64
            }),
        );

        let mut binaries = HashMap::new();
        binaries.insert(attachment_digest.to_string(), b"\x89PNG\r\n\x1a\n".to_vec());

        let report = write_backup(docs, bodies, binaries, &backup_dir).unwrap();
        assert_eq!(report.source_documents, 7);
        assert_eq!(report.items, 2);
        assert_eq!(report.tags, 1);
        assert_eq!(report.attachments, 1);
        assert_eq!(report.usage, 1);
        assert_eq!(report.deleted_items, 1);
        assert_eq!(report.deleted_tags, 1);
        assert_eq!(report.skipped_usage, 0);

        let snapshot = crate::read_legacy_backup(&backup_dir.join("backup.json")).unwrap();
        assert_eq!(snapshot.items.len(), 2);
        assert_eq!(snapshot.tags.len(), 1);
        assert_eq!(snapshot.usage.len(), 1);
        assert_eq!(snapshot.attachments.len(), 1);
        assert_eq!(snapshot.deleted_items, vec![deleted_id]);
        assert_eq!(snapshot.deleted_tags, vec![dead_tag_code]);
        assert_eq!(snapshot.items[0].use_count, 2);
        fs::remove_dir_all(dir).unwrap();
    }
}
