# KuaiTie 使用速查

## 启动与数据

- 解压后直接运行 `KuaiTie.exe`。数据默认在 `%LOCALAPPDATA%\KuaiTie`；启动参数 `--data <目录>` 可指定独立资料库。
- 首次使用时从 ⋯ 菜单导入已导出的「备忘快贴」JSON。备份文件与图片可以留在原处，KuaiTie 仅读取它们。
- 运行 `KuaiTie.exe --version` 查看版本，不启动图形界面。CLI 的 `--help` 列出全部离线操作。

## 日常操作

| 动作 | 方法 |
|---|---|
| 搜索 | 输入正文/备注词；空格分隔的词全部需要匹配 |
| 仅复制 | 选中后 Ctrl+C，或右侧复制按钮 |
| 复制并粘贴 | 双击卡片、Enter 或右侧蓝色按钮 |
| 只复制某一行 | 鼠标选中文本，再单击该行 |
| 切换记录 | ↑↓←→；鼠标单击 |
| 新建/编辑 | Ctrl+N / Ctrl+E；或右侧按钮 |
| 删除 | Delete 或右侧按钮，在确认框确认 |
| 多选 | 点「批量」，逐项勾选；再选「批量设置标签」 |
| 标签 | 左侧单击筛选、右键修改/删除；底部或标签栏的 ＋ 新建 |
| 置顶 | 进入具体标签，右键记录或右侧图钉；再次选择取消 |
| 隐藏窗口 | Esc（搜索已有文字时先清空搜索），或全局热键 |

## 迁移边界

默认全局热键为 `Ctrl+Alt+Space`；它只在 KuaiTie 运行时生效。热键冲突可在 ⋯ →「快捷键与粘贴设置」修改。普通文本、多行代码缩进和 PNG/JPEG 可以迁移；uTools 插件调用入口、云同步、标签作为 uTools 外部命令等宿主特性没有直接等价物。KuaiTie 不写入原 uTools 数据库，所以原应用可以保留作独立备份。

## 命令行

```powershell
kuaitie-cli.exe verify --backup .\备忘快贴-备份.json --json
kuaitie-cli.exe import --backup .\备忘快贴-备份.json --data .\KuaiTieData
kuaitie-cli.exe info --data .\KuaiTieData
kuaitie-cli.exe search --data .\KuaiTieData --query "关键词" --limit 20
kuaitie-cli.exe export --data .\KuaiTieData --json .\KuaiTie-export.json
kuaitie-cli.exe export --data .\KuaiTieData --sqlite .\KuaiTie-export.sqlite
```

`verify` 只读；`import` 仅接受新建数据目录；`export` 不覆盖已有目标。SQLite 查阅库的正文在 `items`，标签关联在 `item_tags`，使用记录在 `usage_log`，附件元数据在 `attachments`；实际图片文件位于数据目录的 `attachments/<sha256>`。
