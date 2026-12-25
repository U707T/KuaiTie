# KuaiTie 使用速查

## 启动与数据

- 解压后直接运行 `KuaiTie.exe`。数据默认在 `%LOCALAPPDATA%\KuaiTie`；启动参数 `--data <目录>` 可指定独立资料库（也可用环境变量 `KUAITE_DATA`，`--data` 优先）。
- 首次使用时从 ⋯ 菜单导入已导出的「备忘快贴」JSON。备份文件与图片可以留在原处，KuaiTie 仅读取它们。
- 导入到**已有内容**的资料库时，应用会先在数据目录下生成 `before-import-<时间戳>-<毫秒>/`，内含替换前的完整副本 `kuaitie.db` 与 `attachments/`（连未被条目引用的图片也复制），备份成功后才替换。需要还原时：退出应用，把这个目录里的 `kuaitie.db` 与 `attachments/` 复制回数据目录覆盖同名内容。备份失败（磁盘满、权限不足）会中止整次导入，原库不动。
- 运行 `KuaiTie.exe --version` 查看版本，不启动图形界面。CLI 的 `--help` 列出全部离线操作。

## 从本机 uTools 同步

1. **先完全退出 uTools**（包括系统托盘中的常驻进程）。检测到 `uTools.exe` 仍在运行时，KuaiTie 会提示并中止，不会读取数据库。
2. 右上角「⋯」菜单 → **「从本机 uTools 同步…」**。同步只读取 `%APPDATA%\uTools\database` 中数据库的临时副本；uTools 源文件不会被修改。
3. 同步会复制该副本、按 uTools 8.0.2 的 PouchDB/LevelDB 布局转换「备忘快贴」数据、自动备份当前 KuaiTie 资料库，然后**全量覆盖**。KuaiTie 中新建或修改的内容不会保留；本次自动备份仍在数据目录的 `before-import-*` 文件夹中。
4. 弹窗会报告复制、读取转换、自动备份/覆盖的进度，以及最终写入的记录、标签、附件数量。若同步期间重新启动 uTools，复制完成后会检测到并取消。
5. 该同步只支持本次验证过的 uTools 8.0.2 数据布局；未来版本若改动 LevelDB 内容结构，同步会失败并保留 KuaiTie 原资料库，不会回退到旧的存量数据。
6. 同步覆盖条目、标签、使用记录和图片附件；标签置顶等 uTools 宿主状态不会同步。

## 日常操作

| 动作 | 方法 |
|---|---|
| 搜索 | 输入正文/备注词；空格分隔的词全部需要匹配（标签筛选在 SQLite 中完成） |
| 标签搜索 | 按 `Ctrl+Alt+Space` 呼出顶部悬浮条，并把剪贴板纯文本预填到标签搜索框。默认显示 **8 列 × 2 行、最多 16 个标签**；右上角「展开 (N)」显示全部匹配标签（可滚动），再点「收起」恢复。输入框按名称过滤（多词 AND），↑↓←→ 移动高亮（选中格落到前 16 个之外时自动展开），`Tab`/`Shift+Tab` 逐个走完全部标签并首尾循环，Enter 或单击进入该标签，Esc 先清空输入、再按一次隐藏。它只选标签，不列出条目、不解码图片 |
| 添加记录 | 按 `Ctrl+Alt+N` 打开新增表单，并将剪贴板纯文本预填到正文编辑框 |
| 仅复制 | 选中后 Ctrl+C，或右侧复制按钮 |
| 复制并粘贴 | 双击卡片、Enter 或右侧蓝色按钮 |
| 只复制某一行 | 鼠标选中文本，再单击该行 |
| 切换记录 | ↑↓←→；鼠标单击 |
| 新建/编辑 | Ctrl+N / Ctrl+E；或右侧按钮 |
| 删除 | Delete 或右侧按钮，在确认框确认 |
| 多选 | 点「批量」，逐项勾选；再选「批量设置标签」 |
| 标签 | 左侧单击筛选、右键修改/删除；底部或标签栏的 ＋ 新建 |
| 置顶 | 进入具体标签，右键记录或右侧图钉；再次选择取消 |
| 分页 | 每页 12 条；「加载更多」切到下一页，「上一页」返回；仅当前页正文驻留内存 |
| 隐藏窗口 | Esc（搜索已有文字时先清空搜索），或全局热键 |

## 迁移边界

默认全局热键：快速搜索 `Ctrl+Alt+Space`、添加记录 `Ctrl+Alt+N`；只在 KuaiTie 运行时生效。热键冲突可在 ⋯ →「快捷键与粘贴设置」修改。普通文本、多行代码缩进和 PNG/JPEG 可以迁移；uTools 插件调用入口、云同步、标签作为 uTools 外部命令等宿主特性没有直接等价物。KuaiTie 不写入原 uTools 数据库，所以原应用可以保留作独立备份。

## 命令行

```powershell
kuaitie-cli.exe verify --backup .\备忘快贴-备份.json --json
kuaitie-cli.exe import --backup .\备忘快贴-备份.json --data .\KuaiTieData
kuaitie-cli.exe info --data .\KuaiTieData
kuaitie-cli.exe search --data .\KuaiTieData --query "关键词" --limit 20
kuaitie-cli.exe export --data .\KuaiTieData --json .\KuaiTie-export.json
kuaitie-cli.exe export --data .\KuaiTieData --sqlite .\KuaiTie-export.sqlite
```

选项写成 `--key value` 或 `--key=value` 等价；同一选项重复指定、未知选项、`--limit` 非正整数都会直接报错，而不是静默使用默认值。

- `verify` 只读，不创建数据库；`import` 只接受「备忘快贴」的 uTools 备份格式 1，且只写入新的空目录（目标已有 `kuaitie.db` 或目录非空即拒绝；上次失败留下的空 `attachments/` 不算）。导入失败会删除本次创建的数据库文件和空 `attachments/`，同一目录可以直接重试。KuaiTie 自己 `export --json` 生成的快照不能作为导入源。
- `info` / `search` / `export` 要求数据目录里已有 `kuaitie.db`，用 SQLite 只读连接打开：**不会创建数据库，也不会迁移/重建旧库**。只接受版本 2 与当前版本（3）的库；更老的 v1 库会报「不支持此数据库版本」，需要先用 `KuaiTie.exe` 打开一次完成升级，或继续用旧版 CLI。注意只读打开 WAL 库时 SQLite 仍可能在数据目录生成或更新 `kuaitie.db-shm` / `kuaitie.db-wal` 两个伴随文件（这是 SQLite 的 WAL 索引文件，不是库内容改动），因此在只读介质上应先把 `kuaitie.db` 复制出来再查。
- `export` 拒绝覆盖已存在的目标文件，`--json` 与 `--sqlite` 只能二选一。两种导出都在目标**同一目录**先写 `.kt-<pid>-<毫秒>-<序号>.tmp` 临时文件，再用**硬链接**发布成目标文件（Windows 上 `rename` 会覆盖已有文件，硬链接不会）；失败会删除临时文件，目标文件不会被写成半成品。临时文件与目标同目录，所以不存在跨盘问题；但 FAT32/exFAT、部分网络盘不支持硬链接，这些位置会在发布时报错，请换到普通本地 NTFS 目录。
- 退出码：成功 `0`，任何错误 `1`；错误信息只写到 stderr，内容为本地路径与原因，不回显备份正文或附件字节。
- SQLite 查阅库的正文在 `items`，标签关联在 `item_tags`，使用记录在 `usage_log`，附件元数据在 `attachments`；图片文件在数据目录的 `attachments/<摘要>`，文件名一律是**文件字节的 SHA-256**（本地新增与备份迁移都相同）。旧备份里的 `md5-<base64>` 只作为引用别名参与匹配，导入后不再作为文件名使用。
- 数据目录也可用环境变量 `KUAITE_DATA` 指定，**命令行与应用（`KuaiTie.exe`）都支持**；两者都是 `--data` 优先，未给 `--data` 时才读取 `KUAITE_DATA`。
