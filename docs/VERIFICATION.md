# KuaiTie 验收记录

本文件记录**实际执行过**的检查。没有执行的项目明确标为“未验证”，不以代码阅读代替运行结果。

## 1. 构建环境

- 本机（Windows）**没有**安装或调用 Rust 工具链：`rustc` / `cargo` / `rustup` / `rustfmt` 均不在 PATH 中，仓库内也没有 `target/`。
- 全部 Rust 编译、格式检查、Clippy、单元测试、离屏界面渲染测试、release 构建、空目录冒烟与打包都在 GitHub Actions 的 `windows-latest` 托管 runner 上完成（工作流 `.github/workflows/ci.yml`）。
- 本地只执行：源码编辑、`actionlint` 校验工作流、`python -m py_compile`/运行合成备份生成器、下载并运行 CI 产物中的 CLI 做端到端验收。

## 2. CI 运行证据

首个全绿运行：**run [50874436711](https://github.com/U707T/KuaiTie/actions/runs/50874436711)**，提交 `879ff215`，步骤全部 `success`：

| 步骤 | 结果 |
|---|---|
| Guard tracked files（无凭据/数据库/真实备份） | success |
| Rust toolchain（runner only） | success |
| Format Rust sources on runner | success |
| Lint（`clippy -D clippy::correctness`） | success |
| Core tests（导入、搜索、标签、置顶、图片、规整算法） | success |
| App logic tests（离屏 egui 渲染 + 卡片/语法着色/缓存） | success |
| App unit tests（全局热键解析） | success |
| Build desktop and CLI（release） | success |
| CLI smoke test against synthetic fixtures | success |
| Package portable Windows app and CLI | success |
| upload-artifact | success |

该提交之后只做了两处**不改变语义**的改动（应用 CI 生成的 `rustfmt` 补丁；把 CLI 冒烟断言里的提示文案从“导入失败”同步为“无法导入”），并重新触发 CI 验证；以此提交为准。

工作流**不含**任何 `release`/`publish`/写权限步骤：本仓库只产出 Actions 制品，不自动创建 Release。

## 3. 制品

制品名 `KuaiTie-windows-x64`（便携 ZIP，约 38.2 MB），解压后：

| 文件 | 大小 | 说明 |
|---|---|---|
| `KuaiTie.exe` | 24,978,944 B | 原生桌面应用（eframe/egui + SQLite bundled） |
| `kuaitie-cli.exe` | 2,319,872 B | 导入/导出/校验/检索命令行 |
| `README.md`、`USAGE.md` | — | 使用与迁移说明 |
| `LICENSE`、`LICENSE.txt`、`JetBrainsMono-OFL.txt` | — | MIT 与两份 SIL OFL 1.1 字体许可 |

下载后的 SHA-256：

```text
475FBB16C782F94406BD85DED8C7AACF3F57E19E09C5E2B6AE4C26A27B285C8D  KuaiTie-windows-x64.zip
6B3DE2A649FED9140838306817F347249E560BD86D415F095C1A7523F65123A5  KuaiTie.exe
08A98489444D286A88EA4AAAC78E6D58808EC3636EC0FBCBFA718284ABC32340  kuaitie-cli.exe
```

## 4. 本地端到端验收（使用上面下载的制品）

```text
KuaiTie CLI 0.1.0
KuaiTie 0.1.0
```

- `verify --backup <合成备份>`：`ok=true`，8 条记录（4 文本 / 4 图片）、3 标签、4 附件、3 个被引用、7 条标签关联、2 条使用记录、2 个墓碑，用时 1 ms。
- `import` 到新目录：成功，保留 1 个未被引用的原始附件并保留墓碑；数据库完整性检查通过。
- `info`：`8 条记录（4 文本 / 4 图片），3 标签，2 次使用记录，4 附件（引用 3），0 个标签置顶`。
- `search --query KuaiTie`：命中 `collection/collect/1`（rust 代码条目）。
- 负向：重复正文备份被拒（退出码 1）；同一数据目录重复导入被拒；`export` 目标已存在被拒；`--json` 与 `--sqlite` 同用被拒；未知选项、缺参、`--limit abc`、`--limit 0`、不存在的数据目录均按预期报错并返回 1。

## 5. 已由自动化覆盖的行为

- 备份导入：字段校验、重复 ID/正文、标签与附件引用、路径穿越、附件长度与 SHA-256、未引用附件保留、墓碑与存活记录冲突拒绝、失败回滚（SQL 与已发布附件）、导入后 `integrity_check`。
- 内容寻址：同一张图在备份中出现多次只落一份；图片条目按内容摘要寻址；文本记录不占用附件外键。
- 规整算法：12 条由原插件 JS 函数在 Node.js 实测得到的样例逐一断言（含 CRLF、裸 CR、共同缩进、行尾横向空白、U+FEFF/U+3000、无换行 trim）。
- 数据操作：新增/编辑/删除/批量追加标签/标签改名与删除/置顶/使用记录/重复正文保护/图片共享与回收。
- 界面：离屏渲染两种主题（字体图集、CJK 排版）、文本/代码/图片卡片、批量勾选、置顶徽标、标签 chip；语法着色不改变原文（每段字节区间求和等于输入长度）。

## 6. 未验证（需真机或后续工作）

- 真实窗口交互：全局热键在真实 Windows 焦点/占用下的行为、隐藏后热键唤回、点击穿透与 AlwaysOnTop 视觉、粘贴注入到不同目标程序（含以管理员身份运行的目标会被 UIPI 拦截）。
- 截图在多显示器、混合 DPI、透明窗口场景下的实际画面与内存占用。
- 16k+ 条真实数据的流畅度与首次迁移耗时（CI 只用合成数据；本地未构建图形界面）。
- `Cargo.lock` 未提交，依赖解析以各次 CI 日志为准；首次成功后可固化并改回 `--locked`。
- 从真实「备忘快贴」备份（`备忘快贴-备份-20261222.json`，16,715 条 / 56 附件）的完整迁移未在本机执行；该文件含个人内容，未上传 CI。
