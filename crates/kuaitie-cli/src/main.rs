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
导入不会修改原始备份或任何 uTools 文件。默认数据目录由桌面应用选择。"
}

/// Reads an option in either `--key value` or `--key=value` form. Both forms are
/// equivalent; specifying the same option twice is rejected instead of silently
/// using one of them.
fn flag(args: &[String], key: &str) -> Result<Option<String>> {
    let mut seen = args
        .iter()
        .filter(|s| s.as_str() == key || s.starts_with(&format!("{key}=")));
    let next = seen.next();
    if seen.next().is_some() {
        bail!("{key} 重复指定");
    }
    if next.is_some() {
        if let Some(pos) = args.iter().position(|s| s == key) {
            let value = args.get(pos + 1).ok_or_else(|| anyhow!("{key} 缺少参数"))?;
            if value.starts_with("--") {
                bail!("{key} 缺少参数");
            }
            return Ok(Some(value.clone()));
        }
        if let Some(arg) = args.iter().find(|s| s.starts_with(&format!("{key}="))) {
            return Ok(Some(arg.as_str()[key.len() + 1..].to_string()));
        }
    }
    Ok(None)
}
fn has(args: &[String], key: &str) -> bool {
    args.iter()
        .any(|s| s.as_str() == key || s.starts_with(&format!("{key}=")))
}
fn required(args: &[String], key: &str) -> Result<String> {
    flag(args, key)?.ok_or_else(|| anyhow!("缺少 {key}"))
}
/// Rejects unknown `--options` so a typo cannot be silently ignored.
fn only_flags(args: &[String], allowed: &[&str]) -> Result<()> {
    for arg in args {
        if !arg.starts_with("--") {
            continue;
        }
        let key = arg.split('=').next().unwrap_or(arg.as_str());
        if !allowed.contains(&key) {
            bail!("未知选项 {key}；用 --help 查看可用选项");
        }
    }
    Ok(())
}
fn print_json<T: serde::Serialize>(v: &T) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(v)?);
    Ok(())
}
fn data_root(args: &[String]) -> Result<PathBuf> {
    let raw = required(args, "--data")?;
    if raw.trim().is_empty() {
        bail!("--data 需要非空目录");
    }
    let root = PathBuf::from(raw);
    if root.exists() && !root.is_dir() {
        bail!("--data 指向的是文件，需要目录");
    }
    Ok(root)
}
fn data_dir(args: &[String]) -> Result<PathBuf> {
    Ok(data_root(args)?.join("kuaitie.db"))
}
/// Read paths never create a database: an empty `--data` is a user error, not a
/// silent empty library.
fn open_existing(args: &[String]) -> Result<Engine> {
    let db = data_dir(args)?;
    if !db.exists() {
        bail!("数据目录里没有 kuaitie.db：{}", db.display());
    }
    Engine::open(&db)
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
/// Removes only the database files created by the current failed `import`; the
/// user's existing data and the source backup are never touched.
fn remove_fresh_db(db: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let mut name = db.as_os_str().to_os_string();
        name.push(suffix);
        let _ = fs::remove_file(PathBuf::from(name));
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
    let json_out = has(tail, "--json");
    match command.as_str() {
        "verify" => {
            only_flags(tail, &["--backup", "--json"])?;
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
            only_flags(tail, &["--backup", "--data", "--json"])?;
            let p = PathBuf::from(required(tail, "--backup")?);
            let root = data_root(tail)?;
            let db = root.join("kuaitie.db");
            for existing in ["kuaitie.db", "kuaitie.db-wal", "kuaitie.db-shm"] {
                if root.join(existing).exists() {
                    bail!("目标数据目录已有数据库（{existing}）；为保护现有数据，导入只写入新目录");
                }
            }
            if root.is_dir() {
                let mut entries = fs::read_dir(&root)?;
                if entries.next().is_some() {
                    bail!(
                        "目标目录 {} 非空；请指定新的空目录，避免与现有文件混用",
                        root.display()
                    );
                }
            }
            let start = Instant::now();
            // The database file is guaranteed to be absent here; anything this
            // command creates is removed again when the import is rejected.
            let mut e = match Engine::open(&db) {
                Ok(e) => e,
                Err(err) => {
                    remove_fresh_db(&db);
                    return Err(err);
                }
            };
            let report = match e.import_file(&p).with_context(|| {
                "无法导入（只接受 uTools 备份格式 1；KuaiTie 自己的 --json 导出是只读快照，不是导入源）"
            }) {
                Ok(r) => r,
                Err(err) => {
                    drop(e);
                    remove_fresh_db(&db);
                    return Err(err);
                }
            };
            e.integrity_check()?;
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
            only_flags(tail, &["--data", "--json"])?;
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
            only_flags(tail, &["--data", "--query", "--tag", "--limit", "--json"])?;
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
            only_flags(tail, &["--text", "--file"])?;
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
            only_flags(tail, &["--data", "--json", "--sqlite"])?;
            let json_target = target_file(tail, "--json")?;
            let sqlite_target = target_file(tail, "--sqlite")?;
            let e = open_existing(tail)?;
            match (json_target, sqlite_target) {
                (Some(_), Some(_)) => bail!("--json 与 --sqlite 只能选一个"),
                (None, None) => bail!("需要 --json <文件> 或 --sqlite <文件>"),
                (Some(target), None) => {
                    refuse_overwrite(&target)?;
                    e.export_json(&target)?;
                    println!("已导出 JSON 快照");
                }
                (None, Some(target)) => {
                    refuse_overwrite(&target)?;
                    e.export_sqlite(&target)?;
                    println!("已导出 SQLite 快照");
                }
            }
        }
        other => bail!("未知命令 {other}；使用 --help 查看说明"),
    }
    Ok(())
}
