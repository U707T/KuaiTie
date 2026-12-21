use anyhow::{anyhow, bail, Result};
use kuaitie_core::{normalize_capture, Engine, Counts, Snapshot};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

fn usage() -> &'static str {
    "KuaiTie CLI 0.1.0 — 所有操作仅作用于你指定的本地文件\n\n\
用法: kuaitie-cli <命令> [选项]\n\
  import --backup <JSON> --data <目录>   校验并导入兼容备份（新建数据库）\n\
  info --data <目录> [--json]            数据统计及数据库完整性\n\
  verify --backup <JSON> [--json]        仅只读校验备份与图片（不创建数据库）\n\
  search --data <目录> [--query Q] [--tag CODE|empty] [--limit N] [--json]\n\
  normalize [--text TEXT | --file FILE]   查看原插件规整算法的结果\n\
  export --data <目录> --json <文件>     导出可移植 JSON\n\
  export --data <目录> --sqlite <文件>   导出一致性 SQLite 快照\n\
  --help / --version\n\n\
导入不会修改原始备份或任何 uTools 文件。默认数据目录由桌面应用选择。"
}

fn flag(args:&[String],key:&str)->Result<Option<String>>{
    if let Some(pos)=args.iter().position(|s|s==key){
        let value=args.get(pos+1).ok_or_else(||anyhow!("{key} 缺少参数"))?;
        if value.starts_with("--"){bail!("{key} 缺少参数");}
        Ok(Some(value.clone()))
    } else if let Some(arg)=args.iter().find(|s|s.starts_with(&format!("{key}="))){
        Ok(Some(arg[key.len()+1..].to_string()))
    } else { Ok(None) }
}
fn required(args:&[String],key:&str)->Result<String>{flag(args,key)?.ok_or_else(||anyhow!("缺少 {key}"))}
fn print_json<T:serde::Serialize>(v:&T)->Result<()>{println!("{}",serde_json::to_string_pretty(v)?);Ok(())}
fn data_dir(args:&[String])->Result<PathBuf>{Ok(PathBuf::from(required(args,"--data")?).join("kuaitie.db"))}
fn main(){
    if let Err(e)=run(){eprintln!("错误: {e:#}");std::process::exit(1);}
}
fn run()->Result<()> {
    let args:Vec<String>=env::args().skip(1).collect();
    let Some(command)=args.first() else {println!("{}",usage());return Ok(());};
    if matches!(command.as_str(),"--help"|"-h"|"help"){println!("{}",usage());return Ok(());}
    if matches!(command.as_str(),"--version"|"-V"|"version"){println!("KuaiTie CLI {}",env!("CARGO_PKG_VERSION"));return Ok(());}
    let tail=&args[1..];
    match command.as_str(){
        "verify"=>{
            let p=PathBuf::from(required(tail,"--backup")?); let start=Instant::now();
            let snap=kuaitie_core::read_legacy_backup(&p)?;
            let item_ids:std::collections::HashSet<&str>=snap.items.iter().map(|i|i.id.as_str()).collect();
            let tag_codes:std::collections::HashSet<&str>=snap.tags.iter().map(|i|i.code.as_str()).collect();
            let usage_ids:std::collections::HashSet<&str>=snap.usage.iter().map(|i|i.item_id.as_str()).collect();
            if item_ids.len()!=snap.items.len() || usage_ids.len()!=snap.usage.len() {bail!("条目或使用记录有重复");}
            let refs:std::collections::HashSet<&str>=snap.items.iter().filter_map(|i|if i.kind=="image"{Some(i.image_digest.as_str())}else{None}).collect();
            let report=serde_json::json!({"ok":true,"counts":{"items":snap.items.len(),"text":snap.items.iter().filter(|i|i.kind=="text").count(),"images":refs.len(),"remarks":snap.items.iter().filter(|i|!i.remark.is_empty()).count(),"with_tags":snap.items.iter().filter(|i|!i.tags.is_empty()).count(),"tag_links":snap.items.iter().map(|i|i.tags.len()).sum::<usize>(),"tags":snap.tags.len(),"usage":snap.usage.len(),"attachments":snap.attachments.len(),"referenced_attachments":refs.len(),"deleted_items":snap.deleted_items.len(),"deleted_tags":snap.deleted_tags.len()},"elapsed_ms":start.elapsed().as_millis(),"note":"仅校验兼容 JSON 的字段、引用和附件 SHA-256；不验证备份导出时的原始 MD5 或原 uTools 数据库"});
            if tail.iter().any(|x|x=="--json"){print_json(&report)?;}else{println!("只读校验通过：{} 条记录，{} 个标签，{} 张引用图片，用时 {} ms",snap.items.len(),snap.tags.len(),refs.len(),start.elapsed().as_millis());}
            let _=(item_ids,tag_codes);
        }
        "import"=>{
            let p=PathBuf::from(required(tail,"--backup")?); let db=data_dir(tail)?;
            if db.exists(){bail!("目标数据库已存在；为保护现有数据，导入只写入新数据目录");}
            let start=Instant::now(); let mut e=Engine::open(&db)?;
            let report=e.import_file(&p)?; e.integrity_check()?;
            if tail.iter().any(|x|x=="--json"){print_json(&report.counts)?;}else{println!("导入完成（{} ms）：{} 条记录（{} 文本 / {} 图片），{} 标签，{} 使用记录，{} 附件（含 {} 未引用），{} 删除墓碑",start.elapsed().as_millis(),report.counts.items,report.counts.text,report.counts.images,report.counts.tags,report.counts.usage,report.counts.attachments,report.counts.attachments-report.counts.referenced_attachments,report.counts.deleted_items+report.counts.deleted_tags);for w in report.warnings{println!("  {w}");}}
        }
        "info"=>{
            let e=Engine::open(&data_dir(tail)?)?; e.integrity_check()?; let c:Counts=e.counts()?;
            if tail.iter().any(|x|x=="--json"){print_json(&c)?;}else{println!("KuaiTie 数据库完整：{} 条记录（{} 文本 / {} 图片），{} 标签，{} 次使用记录，{} 附件（引用 {}），{} 个标签置顶",c.items,c.text,c.images,c.tags,c.usage,c.attachments,c.referenced_attachments,c.pins);}
        }
        "search"=>{
            let e=Engine::open(&data_dir(tail)?)?;
            let q=flag(tail,"--query")?.unwrap_or_default(); let tag=flag(tail,"--tag")?.unwrap_or_default();
            let limit=flag(tail,"--limit")?.map(|s|s.parse::<usize>()).transpose()?.unwrap_or(20);
            let rows=e.query(&q,&tag,limit)?;
            if tail.iter().any(|x|x=="--json"){print_json(&rows)?;}else{for row in rows{println!("{}  [{}] {}",row.id,if row.kind=="image"{"图片"}else{row.code_lang.as_str()},if row.kind=="image"{row.remark.as_str()}else{row.content.lines().next().unwrap_or("")});}}
        }
        "normalize"=>{
            let text=if let Some(t)=flag(tail,"--text")?{t}else if let Some(file)=flag(tail,"--file")?{fs::read_to_string(file)?}else{bail!("需要 --text 或 --file");};
            print!("{}",normalize_capture(&text));
        }
        "export"=>{
            let e=Engine::open(&data_dir(tail)?)?;
            if let Some(p)=flag(tail,"--json")?{e.export_json(&PathBuf::from(p))?;println!("已导出 JSON 快照");}
            else if let Some(p)=flag(tail,"--sqlite")?{e.export_sqlite(&PathBuf::from(p))?;println!("已导出 SQLite 快照");}
            else{bail!("需要 --json 或 --sqlite");}
        }
        _=>bail!("未知命令 {command}；使用 --help 查看说明"),
    }
    Ok(())
}

#[allow(dead_code)]
fn _snapshot_type_check(s:&Snapshot)->usize{s.items.len()}
