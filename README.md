# KuaiTie · 快贴

KuaiTie 是对 uTools「备忘快贴」的独立 Rust 原生重写：本地优先、无需登录、无需 uTools 运行。文字、代码片段和图片都可统一检索；在搜索框按 Enter 即可复制并自动粘贴到上一个应用。项目与 uTools 官方无关；uTools 原插件只作为行为参考，没有修改、注入或卸载它。

![KuaiTie 图标](assets/kuaitie.png)

## 获取 Windows 版本

在 [GitHub Actions](https://github.com/U707T/KuaiTie/actions/workflows/ci.yml) 查看每次构建的实际结果。通过时，该次运行页面的 **Artifacts → KuaiTie-windows-x64** 提供便携 ZIP。解压到独立目录，运行 `KuaiTie.exe`；不需要 Rust、Node.js、管理员权限或联网。

本仓库不自动发布 Release。本地只做源码编辑和轻量静态检查；Rust 编译、格式检查、Clippy、单元测试、离屏界面渲染测试及 Windows 可执行文件构建都由 GitHub Actions 托管 runner 完成，本项目的构建流程不需要在本机安装或调用 Rust 工具链。依赖版本已在 `Cargo.lock` 中锁定（`Cargo.toml` 给出版本要求），CI 的 clippy、测试与 release 构建都使用 `--locked`，依赖漂移会直接让构建失败。

## 从「备忘快贴」迁移

1. 首次打开 KuaiTie，选择「导入现有备份」，指定之前导出的 **`备忘快贴-备份-20261222.json`**。不需要把附件复制到应用目录，KuaiTie 只读取 JSON 所指向的附件。
2. 导入先校验再写入：检查记录 ID、标签引用、附件路径与 SHA-256，在数据库事务中提交，并做 SQLite 完整性检查。个人内容不上传，也不作为仓库测试数据。
3. 图片附件原样写入 KuaiTie 自己的数据目录（默认 `%LOCALAPPDATA%\KuaiTie\attachments`），数据库为同目录的 `kuaitie.db`。原 JSON、原图片和原 uTools 目录始终只读。
4. 备份中未引用的附件也保留；原插件的使用记录和删除墓碑（历史 ID）分别保存。墓碑不作为存活记录显示，也不会被重新当作正文展示。
5. 如需从其他程序读取数据，可用 ZIP 中的 `kuaitie-cli.exe export --data <数据目录> --json <输出文件>`（只读快照，目标文件已存在时会拒绝覆盖）；SQLite 导出适合离线查询，附件不在 SQLite 内。`import` 只接受「备忘快贴」导出的 uTools 备份格式 1，KuaiTie 自己的 JSON / SQLite 导出**不能**作为导入源；需要完整恢复时直接复制数据目录（`kuaitie.db` 与 `attachments/`）。

也可以指定隔离的数据目录：`KuaiTie.exe --data D:\path\to\data`，或设置环境变量 `KUAITE_DATA`。导入到已有资料库之前，应用会先把当前资料库导出到数据目录下的 `before-import-<时间戳>.json` 再执行替换；源备份文件始终只读，不会被修改或删除。

## 已实现的功能

| 原插件行为 | KuaiTie 原生实现 |
|---|---|
| 全部 / 无标签 / 标签筛选 | 独立左侧标签栏，显示条目数，支持新建、右键改名与删除；按标签过滤在 SQLite 中完成 |
| 搜索正文或备注、空格分词 | 多词 AND 匹配，正文/备注均参与；不搜索图片像素。图片只按备注匹配 |
| 按最近使用时间排序 | 保留原始使用时间/次数，复制/粘贴会更新本地使用记录 |
| 12 条分页与加载更多 | 每页 12 条，按实际卡片高度顺序排版；「加载更多」切到下一页，「上一页」返回，仅当前页载入正文 |
| 文本、代码、图片三种记录 | 多行纯文本、可选语言的只读着色代码预览、PNG/JPEG 图片预览 |
| 新增/编辑记录 | 标签、备注、内容、语言、图片选择/截屏；支持 Ctrl+S 与 Tab 输入制表符 |
| 重复内容保护 | 文本正文去首尾空白后查重；图片按完整文件摘要查重；同图不重复占用附件 |
| 右键操作、双击粘贴 | 粘贴、复制、编辑、删除、置顶/取消置顶；右侧固定操作栏 |
| 批量编辑 | 全选、多选、批量追加标签（不误删原有标签） |
| 标签置顶 | 置顶有独立持久记录；单条置顶且当前标签只有这一条时，热键唤起直接粘贴 |
| 快捷操作 | Enter 粘贴，Ctrl+C 仅复制，Ctrl+N 新建，Ctrl+E 编辑，Delete 删除，Esc 清除/隐藏；快速搜索热键呼出紧凑悬浮搜索条 |
| 全局热键 | 标签搜索 `Ctrl+Alt+Space`（剪贴板文字预填标签搜索框）；添加记录 `Ctrl+Alt+N`（剪贴板文字预填新记录正文） |
| 悬浮条标签搜索 | 悬浮条内点标签或按 Tab 切换标签筛选（全部 → 各标签 → 全部），可与关键词组合，类似 uTools 按标签搜索 |
| 按需渲染 | 列表只保留元数据（ItemBrief，不含正文），正文只为当前页/可见条目按需从 SQLite 读取；快速搜索只读前 6 条前缀，不加载全部正文 |
| 原“默默记录”的内容规整 | 保留共同缩进与 CRLF 的规则按原脚本移植，并通过原函数输出交叉验证 |
| 数据安全 | 事务、外键、完整性检查、导入前备份、原子设置文件；没有遥测、云同步或网络调用 |

### 与原 uTools 版本的边界

- KuaiTie 是**独立应用**，不是可以装回 uTools 的 `.asar` 插件；没有 uTools 的超级面板、`onPluginEnter` 事件或跨设备同步。原来在 uTools 中直接用标签唤起的功能由 KuaiTie 的全局热键 + 搜索 + 标签置顶替代。
- 两个全局热键：快速搜索默认 **Ctrl+Alt+Space**，添加记录默认 **Ctrl+Alt+N**，均可在设置中修改为 Ctrl/Alt/Shift 加字母、F1–F12 或 Space；两者不能相同。注册失败（通常被其他程序占用）会在应用内提示，并保留手动快捷键。
- 自动粘贴只对**上一个应用**发送 Ctrl+V；若目标以管理员身份运行，Windows 的 UIPI 可能拦截普通权限进程的输入。此时内容已在剪贴板，可手动粘贴。应用不会提权，也不会修改系统设置。
- 图像仅支持原备份涉及的 PNG/JPEG；图片上限沿用原插件 10 MB，解码前另外限制边长与像素总量。屏幕截图依赖 Windows GDI，覆盖虚拟桌面（含多显示器与负原点），超过内存上限时回退主屏；不是带标注的截图工具，失败不影响文本记录。
- 文本和代码按纯文本安全渲染；没有执行代码、解析 HTML 或运行备份中脚本。代码着色是轻量只读词法高亮，不是 highlight.js 的完整语言支持。
- 数据是本地 SQLite，不兼容写回 uTools 的 LevelDB；两个应用不会同时写同一个库。原 uTools 版本升级或恢复仍按原始备份说明独立处理。
- 删除为本地逻辑墓碑 + 实际移除正文/附件，不提供回收站还原。导入到已有库的替换有前置备份；删除标签仅断开关联，不删除条目。

详见 [验收记录](docs/VERIFICATION.md)。

## 显示与排障

应用默认使用 OpenGL（Glow）以降低常驻内存；若 OpenGL 无法启动会自动回退到 wgpu（DirectX 12）。远程桌面或虚拟显示适配器下若出现白屏，可用 `set KUAITE_RENDERER=wgpu` 强制使用 wgpu，或用 `set KUAITE_RENDERER=glow` 强制使用 OpenGL 后重启。发布版为 Windows GUI 子系统程序，不会额外弹出控制台窗口；`KuaiTie.exe --version` 会尝试附着到调用方终端输出。

## 隐私与凭据

仓库仅包含代码、开放许可字体、图标、合成测试样例生成器，以及 `reference/` 下原插件的公开脚本（只作行为参考，不在 MIT 授权范围内，也不进入构建或发布产物）。真实备份、数据库、使用记录、图片及任何 Token 都不进入 Git。应用没有网络客户端或分析 SDK。字体与许可见 `assets/`。

## 工程结构

```text
crates/kuaitie-core    SQLite 存储、旧备份校验/导入、搜索、规整算法
crates/kuaitie-app     eframe/egui 原生界面、卡片、Windows 热键/剪贴板/GDI
crates/kuaitie-cli     无界面导入、导出、只读校验和检索
reference/             原插件公开脚本和 manifest 的只读行为参考（不参与构建与打包）
docs/                  使用说明与迁移边界
scripts/               合成备份生成器（含必须被拒绝的重复正文负向样本）
.github/workflows/     仅 runner 上的编译、测试、打包
```

## 授权

代码采用 MIT；中文字体为 Adobe Source Han Sans（SIL OFL 1.1），等宽字体为 JetBrains Mono（SIL OFL 1.1）。`reference/` 的原插件脚本及图标版权属于其原作者，仅用于互操作和行为对照，不包含在自研 MIT 授权范围内，也不打包进 KuaiTie 产物。
