use anyhow::{anyhow, bail, Context, Result};
use kuaitie_core::{normalize_capture, Counts, Engine};
use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

fn usage() -> &'static str {
    "KuaiTie CLI — 所有操作仅作用于你指定的本地文件\n\n\
用法: kuaitie-cli <命令> [选项]\n\
  import --backup <JSON> --data <目录>   校验并导入 uTools 备份格式 1（只写入新目录）\n\
  info --data <目录> [--json]            数据统计及数据库完整性\n\
  verify --backup <JSON> [--json]        仅只读校验备份与图片（不创建数据库）\n\
  search --data <目录> [--query Q] [--tag CODE|empty] [--limit N] [--json]\n\
  normalize [--text TEXT | --file FILE]   查看原插件规整算法的结果\n\
  export --data <目录> --json <文件>     导出便于外部读取的 JSON 快照\n\
  export --data <目录> --sqlite <文件>   导出一致性 SQLite 快照\n\
  --help / --version\n\n\
选项可写成 --key value 或 --key=value，两种写法等价；重复指定同一选项会报错。\n\
info / search / export 要求数据目录里已有 kuaitie.db；import 只写入新的空目录。\n\
export 不会覆盖已有目标文件。JSON 导出是只读快照，不能作为 import 的输入源。\n\
退出码：成功 0，任何错误 1（错误打印到 stderr，只包含本地路径与原因）。\n\
导入不会修改原始备份或任何 uTools 文件。数据目录也可用环境变量 KUAITE_DATA 指定，\n\
--data 优先。"
}

/// Counts both spellings of one option, `--key value` and `--key=value`, so any
/// call site can reject a duplicate the same way. `flag` is called once per
/// option and rescans `args`, so the count has to happen inside it.
fn option_hits(args: &[String], key: &str) -> usize {
    let with_equals = format!("{key}=");
    let mut hits = 0;
    for arg in args {
        if arg.as_str() == key || arg.starts_with(&with_equals) {
            hits += 1;
        }
    }
    hits
}
/// Reads an option in either `--key value` or `--key=value` form. Both forms are
/// equivalent; specifying the same option twice is rejected instead of silently
/// using one of them.
fn flag(args: &[String], key: &str) -> Result<Option<String>> {
    let hits = option_hits(args, key);
    if hits > 1 {
        bail!("选项 {key} 重复指定");
    }
    if hits == 0 {
        return Ok(None);
    }
    let with_equals = format!("{key}=");
    if let Some(pos) = args.iter().position(|s| s == key) {
        let value = match args.get(pos + 1) {
            Some(value) => value,
            None => bail!("选项 {key} 缺少取值"),
        };
        if value.starts_with("--") {
            bail!("选项 {key} 缺少取值");
        }
        return Ok(Some(value.clone()));
    }
    if let Some(arg) = args.iter().find(|s| s.starts_with(&with_equals)) {
        let value = arg.as_str()[key.len() + 1..].to_string();
        // `--key=` and `--key=--value` must be rejected exactly like the spaced
        // form instead of being taken as an empty or garbage value.
        if value.is_empty() || value.starts_with("--") {
            bail!("选项 {key} 缺少取值");
        }
        return Ok(Some(value));
    }
    Ok(None)
}
/// `--json` usually carries no value, so its duplicate check cannot go through
/// `flag()`; count both spellings here so `--json --json` is rejected like any
/// other option. Rejecting `--json=value` needs the per-command knowledge of
/// whether that switch takes a value (`export --json <file>` does), so that
/// check lives in `only_flags` instead of here.
fn has_once(args: &[String], key: &str) -> Result<bool> {
    let hits = option_hits(args, key);
    if hits > 1 {
        bail!("选项 {key} 重复指定");
    }
    Ok(hits == 1)
}
fn required(args: &[String], key: &str) -> Result<String> {
    flag(args, key)?.ok_or_else(|| anyhow!("缺少 {key}"))
}
/// Rejects unknown `--options` and leftover positional tokens so a typo cannot be
/// silently ignored. `valueless` lists the options of this command that never
/// take a value (`--json` everywhere it appears), and it decides whether the
/// token after an option is that option's value or a stray positional argument.
fn only_flags(args: &[String], allowed: &[&str], valueless: &[&str]) -> Result<()> {
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if !arg.starts_with("--") {
            bail!("未知参数 {arg}；用 --help 查看可用选项");
        }
        let key = arg.split('=').next().unwrap_or(arg.as_str());
        if !allowed.contains(&key) {
            bail!("未知选项 {key}；用 --help 查看可用选项");
        }
        if valueless.contains(&key) && arg.contains('=') {
            bail!("选项 {key} 不接受取值");
        }
        i += 1;
        // A bare `--key` owns the next token as its value; `--key=value` already
        // carries it, and a valueless switch such as `--json` owns nothing.
        if !arg.contains('=') && !valueless.contains(&key) {
            if i < args.len() && !args[i].starts_with("--") {
                i += 1;
            }
        }
    }
    Ok(())
}
fn print_json<T: serde::Serialize>(v: &T) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(v)?);
    Ok(())
}
fn data_root(args: &[String]) -> Result<PathBuf> {
    let root = match flag(args, "--data")? {
        Some(raw) => {
            if raw.trim().is_empty() {
                bail!("--data 需要非空目录");
            }
            PathBuf::from(raw)
        }
        None => default_data_root()?,
    };
    if root.exists() && !root.is_dir() {
        bail!("--data 指向的是文件，需要目录");
    }
    Ok(root)
}
/// `--data` wins; `KUAITE_DATA` is the fallback the desktop application already
/// documents, so a missing flag must not be fatal when the variable is set.
fn default_data_root() -> Result<PathBuf> {
    match env::var_os("KUAITE_DATA") {
        Some(value) if !value.to_string_lossy().trim().is_empty() => Ok(PathBuf::from(value)),
        _ => bail!("缺少 --data（可改用环境变量 KUAITE_DATA 指定数据目录）"),
    }
}
fn data_dir(args: &[String]) -> Result<PathBuf> {
    Ok(data_root(args)?.join("kuaitie.db"))
}
/// Read paths never create a database: an empty `--data` is a user error, not a
/// silent empty library. The open is read-only so inspection and export can
/// never migrate, create or otherwise write the user's library.
fn open_existing(args: &[String]) -> Result<Engine> {
    let db = data_dir(args)?;
    if !db.exists() {
        bail!("数据目录里没有 kuaitie.db：{}", db.display());
    }
    Engine::open_read_only(&db).with_context(|| format!("无法打开数据库 {}", db.display()))
}
fn target_file(args: &[String], key: &str) -> Result<Option<PathBuf>> {
    match flag(args, key)? {
        None => Ok(None),
        Some(raw) => {
            if raw.trim().is_empty() {
                bail!("{key} 需要非空文件名");
            }
            Ok(Some(PathBuf::from(raw)))
        }
    }
}
fn refuse_overwrite(path: &Path) -> Result<()> {
    if path.exists() {
        bail!(
            "导出目标 {} 已存在；为保护现有文件，请换一个新文件名",
            path.display()
        );
    }
    Ok(())
}
/// Removes the database files of a failed `import`.
///
/// Call this only after `reserve_new_db` succeeded: that exclusive creation is
/// what proves *this* run created the database. A database that already existed
/// is never deleted, and the source backup is never touched.
fn remove_created_db(db: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let mut name = db.as_os_str().to_os_string();
        name.push(suffix);
        let _ = fs::remove_file(PathBuf::from(name));
    }
}
/// True only for the empty `attachments/` folder an earlier rejected `import`
/// left behind. Such a leftover is not user data, so it must not keep the same
/// target directory unusable forever.
fn is_stale_empty_attachments(entry: &fs::DirEntry) -> bool {
    if entry.file_name().to_str() != Some("attachments") {
        return false;
    }
    if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
        return false;
    }
    match fs::read_dir(entry.path()) {
        Ok(mut entries) => entries.next().is_none(),
        Err(_) => false,
    }
}
/// Reserves the new database file with `create_new`, which fails instead of
/// opening when anything already exists at that path. A successful call proves
/// *this* run created the file, so failure cleanup may delete it; a database
/// that already existed is never removed.
fn reserve_new_db(db: &Path) -> Result<()> {
    match fs::OpenOptions::new().write(true).create_new(true).open(db) {
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            bail!("目标数据目录已有数据库（kuaitie.db）；为保护现有数据，导入只写入新目录");
        }
        Err(err) => Err(err).with_context(|| format!("无法创建数据库 {}", db.display())),
    }
}
fn main() {
    if let Err(e) = run() {
        eprintln!("错误: {e:#}");
        std::process::exit(1);
    }
}
fn run() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(command) = args.first() else {
        println!("{}", usage());
        return Ok(());
    };
    if matches!(command.as_str(), "--help" | "-h" | "help") {
        println!("{}", usage());
        return Ok(());
    }
    if matches!(command.as_str(), "--version" | "-V" | "version") {
        println!("KuaiTie CLI {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let tail = &args[1..];
    if tail.iter().any(|a| a == "--help" || a == "-h") {
        println!("{}", usage());
        return Ok(());
    }
    let json_out = has_once(tail, "--json")?;
    match command.as_str() {
        "verify" => {
            only_flags(tail, &["--backup", "--json"], &["--json"])?;
            let p = PathBuf::from(required(tail, "--backup")?);
            let start = Instant::now();
            let snap = kuaitie_core::read_legacy_backup(&p)
                .with_context(|| format!("校验失败 {}", p.display()))?;
            let mut item_ids: HashSet<&str> = HashSet::new();
            for i in &snap.items {
                if !item_ids.insert(i.id.as_str()) {
                    bail!("条目 ID 重复");
                }
            }
            let mut usage_ids: HashSet<&str> = HashSet::new();
            for u in &snap.usage {
                if !usage_ids.insert(u.item_id.as_str()) {
                    bail!("使用记录重复引用同一条目");
                }
            }
            let counts = Counts {
                items: snap.items.len(),
                text: snap.items.iter().filter(|i| i.kind == "text").count(),
                images: snap.items.iter().filter(|i| i.kind == "image").count(),
                with_remark: snap.items.iter().filter(|i| !i.remark.is_empty()).count(),
                with_tags: snap.items.iter().filter(|i| !i.tags.is_empty()).count(),
                tag_links: snap.items.iter().map(|i| i.tags.len()).sum(),
                tags: snap.tags.len(),
                tags_used: snap
                    .items
                    .iter()
                    .flat_map(|i| i.tags.iter())
                    .collect::<HashSet<_>>()
                    .len(),
                usage: snap.usage.len(),
                attachments: snap.attachments.len(),
                referenced_attachments: snap
                    .items
                    .iter()
                    .filter(|i| i.kind == "image")
                    .map(|i| i.image_digest.as_str())
                    .collect::<HashSet<_>>()
                    .len(),
                pins: snap.pins.len(),
                deleted_items: snap.deleted_items.len(),
                deleted_tags: snap.deleted_tags.len(),
            };
            if json_out {
                print_json(&serde_json::json!({
                    "ok": true,
                    "counts": &counts,
                    "elapsed_ms": start.elapsed().as_millis() as u64,
                    "note": "仅校验兼容 JSON 的字段、引用和附件 SHA-256；不验证备份导出时的原始 MD5 或原 uTools 数据库"
                }))?;
            } else {
                println!(
                    "只读校验通过：{} 条记录（{} 文本 / {} 图片），{} 个标签，{} 张引用图片，{} 个附件（{} 未引用），用时 {} ms",
                    counts.items,
                    counts.text,
                    counts.images,
                    counts.tags,
                    counts.referenced_attachments,
                    counts.attachments,
                    counts.attachments - counts.referenced_attachments,
                    start.elapsed().as_millis()
                );
            }
        }
        "import" => {
            only_flags(tail, &["--backup", "--data", "--json"], &["--json"])?;
            let p = PathBuf::from(required(tail, "--backup")?);
            let root = data_root(tail)?;
            let db = root.join("kuaitie.db");
            for existing in ["kuaitie.db", "kuaitie.db-wal", "kuaitie.db-shm"] {
                if root.join(existing).exists() {
                    bail!("目标数据目录已有数据库（{existing}）；为保护现有数据，导入只写入新目录");
                }
            }
            if root.is_dir() {
                // A previous rejected import can leave an empty `attachments/`
                // behind; ignore exactly that leftover (and only while empty)
                // so retrying into the same directory is not refused forever.
                let mut others = 0usize;
                for entry in fs::read_dir(&root)? {
                    let entry = entry?;
                    if !is_stale_empty_attachments(&entry) {
                        others += 1;
                    }
                }
                if others > 0 {
                    bail!(
                        "目标目录 {} 非空；请指定新的空目录，避免与现有文件混用",
                        root.display()
                    );
                }
            }
            let start = Instant::now();
            // `reserve_new_db` opens the file directly, so the directory has to
            // exist first; this is also the only thing the old `Engine::open`
            // call did before reserving.
            fs::create_dir_all(&root)
                .with_context(|| format!("无法创建数据目录 {}", root.display()))?;
            // Exclusive creation: `create_new` fails if any database file is
            // already there, so this process either owns the new database or
            // stops before touching anything. Only an owned database is ever
            // deleted on failure.
            reserve_new_db(&db)?;
            let mut e = match Engine::open(&db) {
                Ok(e) => e,
                Err(err) => {
                    remove_created_db(&db);
                    return Err(err).with_context(|| format!("无法创建数据库 {}", db.display()));
                }
            };
            let report = match e.import_file(&p).with_context(|| {
                "无法导入（只接受 uTools 备份格式 1；KuaiTie 自己的 --json 导出是只读快照，不是导入源）"
            }) {
                Ok(r) => r,
                Err(err) => {
                    drop(e);
                    remove_created_db(&db);
                    // `import_file` creates `attachments/` before it validates
                    // and stages blobs. `remove_dir` only removes it when it is
                    // empty, so real attachment data is never deleted here — it
                    // just stops a rejected import from making this directory
                    // look permanently non-empty.
                    let _ = fs::remove_dir(root.join("attachments"));
                    return Err(err);
                }
            };
            e.integrity_check()
                .with_context(|| format!("完整性检查失败 {}", db.display()))?;
            if json_out {
                print_json(&serde_json::json!({
                    "ok": true,
                    "elapsed_ms": start.elapsed().as_millis() as u64,
                    "counts": &report.counts,
                    "warnings": &report.warnings
                }))?;
            } else {
                println!(
                    "导入完成（{} ms）：{} 条记录（{} 文本 / {} 图片），{} 标签，{} 使用记录，{} 附件（含 {} 未引用），{} 删除墓碑",
                    start.elapsed().as_millis(),
                    report.counts.items,
                    report.counts.text,
                    report.counts.images,
                    report.counts.tags,
                    report.counts.usage,
                    report.counts.attachments,
                    report.counts.attachments - report.counts.referenced_attachments,
                    report.counts.deleted_items + report.counts.deleted_tags
                );
                for w in &report.warnings {
                    println!("  {w}");
                }
            }
        }
        "info" => {
            only_flags(tail, &["--data", "--json"], &["--json"])?;
            let e = open_existing(tail)?;
            e.integrity_check()?;
            let c: Counts = e.counts()?;
            if json_out {
                print_json(&c)?;
            } else {
                println!(
                    "KuaiTie 数据库完整：{} 条记录（{} 文本 / {} 图片），{} 标签，{} 次使用记录，{} 附件（引用 {}），{} 个标签置顶",
                    c.items,
                    c.text,
                    c.images,
                    c.tags,
                    c.usage,
                    c.attachments,
                    c.referenced_attachments,
                    c.pins
                );
            }
        }
        "search" => {
            let allowed = &["--data", "--query", "--tag", "--limit", "--json"];
            only_flags(tail, allowed, &["--json"])?;
            let e = open_existing(tail)?;
            let q = flag(tail, "--query")?.unwrap_or_default();
            let tag = flag(tail, "--tag")?.unwrap_or_default();
            let limit = match flag(tail, "--limit")? {
                None => 20usize,
                Some(raw) => {
                    let n = raw
                        .trim()
                        .parse::<usize>()
                        .map_err(|_| anyhow!("--limit 需要正整数，收到 {raw:?}"))?;
                    if n == 0 {
                        bail!("--limit 需要大于 0");
                    }
                    n
                }
            };
            let rows = e.query(&q, &tag, limit)?;
            if json_out {
                print_json(&rows)?;
            } else {
                for row in rows {
                    println!(
                        "{}  [{}] {}",
                        row.id,
                        if row.kind == "image" {
                            "图片"
                        } else {
                            row.code_lang.as_str()
                        },
                        if row.kind == "image" {
                            row.remark.as_str()
                        } else {
                            row.content.lines().next().unwrap_or("")
                        }
                    );
                }
            }
        }
        "normalize" => {
            only_flags(tail, &["--text", "--file"], &[])?;
            let text = match (flag(tail, "--text")?, flag(tail, "--file")?) {
                (Some(_), Some(_)) => bail!("--text 与 --file 只能选一个"),
                (Some(t), None) => t,
                (None, Some(file)) => {
                    fs::read_to_string(&file).with_context(|| format!("无法读取 {file}"))?
                }
                (None, None) => bail!("需要 --text 或 --file"),
            };
            print!("{}", normalize_capture(&text));
        }
        "export" => {
            // Every export option takes a value, so none is valueless.
            only_flags(tail, &["--data", "--json", "--sqlite"], &[])?;
            let json_target = target_file(tail, "--json")?;
            let sqlite_target = target_file(tail, "--sqlite")?;
            let e = open_existing(tail)?;
            match (json_target, sqlite_target) {
                (Some(_), Some(_)) => bail!("--json 与 --sqlite 只能选一个"),
                (None, None) => bail!("需要 --json <文件> 或 --sqlite <文件>"),
                (Some(target), None) => {
                    refuse_overwrite(&target)?;
                    e.export_json(&target)
                        .with_context(|| format!("无法导出到 {}", target.display()))?;
                    println!("已导出 JSON 快照");
                }
                (None, Some(target)) => {
                    refuse_overwrite(&target)?;
                    // Core publishes exports atomically (temp file + hard link),
                    // so no CLI-side staging is needed or wanted here.
                    e.export_sqlite(&target)
                        .with_context(|| format!("无法导出到 {}", target.display()))?;
                    println!("已导出 SQLite 快照");
                }
            }
        }
        other => bail!("未知命令 {other}；使用 --help 查看说明"),
    }
    Ok(())
}
