//! Background orchestration for the explicit "sync from uTools" menu action.
//!
//! The source uTools database is copied to a temporary snapshot and only that
//! copy is read. KuaiTie is replaced through the same protected import used by
//! the backup importer, which keeps an automatic before-import copy first.

use anyhow::{anyhow, bail, Context, Result};
use kuaitie_core::{Engine, ImportReport};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{SystemTime, UNIX_EPOCH};

pub struct SyncOutcome {
    pub source: kuaitie_core::UtoolsBackupReport,
    pub import: ImportReport,
    pub before_import: Option<PathBuf>,
}

pub enum SyncEvent {
    Progress { label: String, fraction: f32 },
    Done(SyncOutcome),
    Failed(String),
}

struct TempRoot {
    path: PathBuf,
}

impl TempRoot {
    fn new() -> Result<Self> {
        let base = std::env::temp_dir();
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_millis());
        for attempt in 0..100 {
            let path = base.join(format!(
                "kuaite-utools-sync-{}-{millis}-{attempt}",
                std::process::id()
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(err) => {
                    return Err(anyhow::Error::new(err)
                        .context(format!("无法创建 uTools 同步临时目录 {}", path.display())));
                }
            }
        }
        bail!("无法创建 uTools 同步临时目录");
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Starts a background sync and returns the events it produces.
pub fn spawn(data_root: &Path) -> Result<Receiver<SyncEvent>> {
    let (sender, receiver) = mpsc::channel();
    let root = data_root.to_path_buf();
    std::thread::Builder::new()
        .name("kuaite-utools-sync".into())
        .spawn(move || {
            if let Err(err) = run(&root, &sender) {
                let _ = sender.send(SyncEvent::Failed(format!("{err:#}")));
            }
        })
        .context("无法启动 uTools 同步线程")?;
    Ok(receiver)
}

fn progress(sender: &Sender<SyncEvent>, label: &str, fraction: f32) {
    let _ = sender.send(SyncEvent::Progress {
        label: label.to_string(),
        fraction,
    });
}

fn run(data_root: &Path, sender: &Sender<SyncEvent>) -> Result<()> {
    progress(sender, "正在确认 uTools 已完全退出…", 0.02);
    if crate::platform::utools_running()? {
        bail!("检测到 uTools 正在运行。请先从系统托盘完全退出 uTools，再重新同步。");
    }

    progress(sender, "正在定位 uTools 数据库…", 0.06);
    let database_root = utools_database_root()?;
    let source = kuaitie_core::find_utools_database(&database_root)?;

    progress(sender, "正在复制 uTools 数据库快照…", 0.12);
    let temp = TempRoot::new()?;
    let copied = temp.path.join("database");
    copy_database(&source, &copied)?;
    if crate::platform::utools_running()? {
        bail!("同步期间检测到 uTools 启动，已取消（KuaiTie 原资料未修改）");
    }

    progress(sender, "正在读取 备忘快贴 数据并生成备份…", 0.25);
    let backup_dir = temp.path.join("backup");
    let source_report = kuaitie_core::write_utools_backup(&copied, &backup_dir)?;

    progress(sender, "正在自动备份 KuaiTie 当前资料库并全量覆盖…", 0.75);
    let db_path = data_root.join("kuaitie.db");
    if !db_path.is_file() {
        bail!("KuaiTie 资料库不存在：{}", db_path.display());
    }
    let mut engine =
        Engine::open(&db_path).map_err(|err| err.context("无法打开 KuaiTie 资料库"))?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S-%3f");
    let before = data_root.join(format!("before-import-{stamp}"));
    let backup_json = backup_dir.join("backup.json");
    let import = engine
        .import_protected(&backup_json, &before)
        .map_err(|err| {
            if before.is_dir() {
                err.context(format!(
                    "全量覆盖 KuaiTie 资料库失败；原资料库自动备份保留在 {}",
                    before.display()
                ))
            } else {
                err.context("全量覆盖 KuaiTie 资料库失败")
            }
        })?;
    let before_import = before.exists().then_some(before);
    drop(engine);
    let outcome = SyncOutcome {
        source: source_report,
        import,
        before_import,
    };
    let _ = sender.send(SyncEvent::Done(outcome));
    Ok(())
}

fn utools_database_root() -> Result<PathBuf> {
    let appdata = std::env::var_os("APPDATA")
        .ok_or_else(|| anyhow!("无法读取 APPDATA，找不到 uTools 数据目录"))?;
    Ok(PathBuf::from(appdata).join("uTools").join("database"))
}

fn copy_database(source: &Path, destination: &Path) -> Result<()> {
    fs::create_dir_all(destination)
        .with_context(|| format!("无法创建快照目录 {}", destination.display()))?;
    let mut copied = 0usize;
    for entry in fs::read_dir(source)
        .with_context(|| format!("无法列出 uTools 数据库 {}", source.display()))?
    {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name();
        let text = name.to_string_lossy();
        let wanted = &*text == "CURRENT"
            || text.starts_with("MANIFEST-")
            || text.ends_with(".ldb")
            || text.ends_with(".sst")
            || text
                .strip_suffix(".log")
                .is_some_and(|stem| !stem.is_empty() && stem.bytes().all(|b| b.is_ascii_digit()));
        if !wanted {
            continue;
        }
        let target = destination.join(&name);
        fs::copy(entry.path(), &target)
            .with_context(|| format!("无法复制 uTools 数据文件 {}", entry.path().display()))?;
        copied += 1;
    }
    if copied == 0 {
        bail!(
            "uTools 数据库目录中没有可复制的数据文件：{}",
            source.display()
        );
    }
    Ok(())
}
