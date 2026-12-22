# KuaiTie 使用速查

## 启动与数据

- 解压后直接运行 `KuaiTie.exe`。数据默认在 `%LOCALAPPDATA%\KuaiTie`；启动参数 `--data <目录>` 可指定独立资料库。
- 首次使用时从 ⋯ 菜单导入已导出的「备忘快贴」JSON。备份文件与图片可以留在原处，KuaiTie 仅读取它们。
- 运行 `KuaiTie.exe --version` 查看版本，不启动图形界面。CLI 的 `--help` 列出全部离线操作。

## 日常操作

| 动作 | 方法 |
|---|---|
| 搜索 | 输入正文/备注词；空格分隔的词全部需要匹配（标签筛选在 SQLite 中完成） |
| 标签搜索 | 按 `Ctrl+Alt+Space` 呼出顶部紧凑悬浮条，并将剪贴板纯文本预填到标签搜索框；按名称过滤标签，Enter/单击进入标签，↑↓ 选择，Esc 关闭；点标签或按 Tab 切换筛选 |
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
- `info` / `search` / `export` 要求数据目录里已有 `kuaitie.db`，不会新建空库；`export` 拒绝覆盖已存在的目标文件，`--json` 与 `--sqlite` 只能二选一。两种导出都先写同目录的 `*.kuaite-exporting` 临时文件再改名，失败不会留下半成品。
- 退出码：成功 `0`，任何错误 `1`；错误信息只写到 stderr，内容为本地路径与原因，不回显备份正文或附件字节。
- SQLite 查阅库的正文在 `items`，标签关联在 `item_tags`，使用记录在 `usage_log`，附件元数据在 `attachments`；图片文件在数据目录的 `attachments/<摘要>`——本地新增的图片以 SHA-256 命名，从备份迁移来的图片沿用原备份的 MD5 摘要。
- 数据目录也可用环境变量 `KUAITE_DATA` 指定，**命令行与应用（`KuaiTie.exe`）都支持**；两者都是 `--data` 优先，未给 `--data` 时才读取 `KUAITE_DATA`。
