# KuaiTie 验收记录

本文件记录**实际执行过**的检查。没有执行的项目明确标为“未验证”，不以代码阅读代替运行结果。

## 1. 构建环境

- 本机（Windows）**没有**安装或调用 Rust 工具链：`rustc` / `cargo` / `rustup` / `rustfmt` 均不在 PATH 中，仓库内也没有 `target/`。
- 全部 Rust 编译、格式检查、Clippy、单元测试、离屏界面渲染测试、release 构建、空目录冒烟与打包都在 GitHub Actions 的 `windows-latest` 托管 runner 上完成（工作流 `.github/workflows/ci.yml`）。
- 本地只执行：源码编辑、`actionlint` 校验工作流、`python -m py_compile`/运行合成备份生成器、下载并运行 CI 产物中的 CLI 做端到端验收。
- 本机**没有** rustfmt：工作区必须是 rustfmt-clean，CI 的 `cargo fmt --all --check` 是硬门禁；本地只能靠逐行宽度核对（rustfmt 默认 100 列，CJK 按双宽计）与括号/`use`/类型复核来保证。

## 2. CI 运行证据

首个全绿运行：**run [50874436711](https://github.com/U707T/KuaiTie/actions/runs/50874436711)**，提交 `879ff215`；修复真实备份暴露的两处兼容问题后，**run [50878840460](https://github.com/U707T/KuaiTie/actions/runs/50878840460)**（提交 `2caf3b0`）再次全绿。两次运行的全部步骤均为 `success`：

| 步骤 | 结果 |
|---|---|
| Guard tracked files（无凭据/数据库/真实备份） | success |
| Rust toolchain（runner only） | success |
| Format Rust sources on runner（现为 `Format check (rustfmt, read-only)`） | success |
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

### 2.1 全量审查修复后的验证（本轮）

本轮按功能链把 `kuaitie-core` / `kuaitie-app` / `kuaitie-cli` 与 CI、文档全部读了一遍，修复项见第 9 节。最终提交及结果：

```text
run 51383553469  提交 e488049  success（全部步骤 success，无失败 job）
  Format check (rustfmt, read-only)              success
  Lint workspace / Lint app UI tests             success
  Core tests（23 passed）                        success
  App logic tests / offscreen rendering（10 passed）  success
  App unit tests（3 passed）                     success
  Build desktop and CLI (release)                success
  CLI smoke test against synthetic fixtures      success
  Package portable Windows app and CLI           success
```

前几轮在该提交之前失败过 4 次，原因都可复现且已修掉，留作记录：`Format check` 两次（新增的 rustfmt 门禁抓到未格式化代码，已应用 CI 生成的 `rustfmt-patch`）、一次 `E0425`（我给一个不写附件的函数加了 `new_blob` 清理）、一次 CLI 冒烟失败（`create_new` 预留数据库前没有先建目标目录）。

## 3. 制品

制品名 `KuaiTie-windows-x64`（便携 ZIP）。下表是首个全绿运行（run 50878840460）的制品内容与大小；锁定哈希那一节对应更晚的 run 50904801978，因此 `KuaiTie.exe` 的体积随代码增长（24,978,944 → 28,898,816 B），以该节给出的哈希与体积为准：

| 文件 | 大小（run 50878840460） | 说明 |
|---|---|---|
| `KuaiTie.exe` | 24,978,944 B | 原生桌面应用（eframe/egui + SQLite bundled） |
| `kuaitie-cli.exe` | 2,319,872 B | 导入/导出/校验/检索命令行 |
| `README.md`、`USAGE.md` | — | 使用与迁移说明 |
| `LICENSE`、`LICENSE.txt`、`JetBrainsMono-OFL.txt` | — | MIT 与两份 SIL OFL 1.1 字体许可 |

下载后的 SHA-256：

以最终提交（`461b234`，结果集索引化；`Cargo.lock` 已固化并用 `--locked` 构建）的 run [50904801978](https://github.com/U707T/KuaiTie/actions/runs/50904801978) 制品为准：

```text
7961BF52C6154C78BFCEF01B8D17B083CEB80CBB4418181382B9C2DFB2B7A76F  KuaiTie-windows-x64.zip
B12F2D3751A0A0BC80BD9779DC9C9B6FC5345D6F8A2F56F05CE2FB105D9C7E07  KuaiTie.exe（28,898,816 B）
70FD4658771DA20EF84F78024F3366408EC561BDEB4F586799231DAE7507188A  kuaitie-cli.exe（2,319,872 B）
```

依赖已锁定：`Cargo.lock` 由 CI 首次解析后提交进仓库（`eframe 0.31.1` / `wgpu 24.0.5` / `rusqlite 0.32.1` 等），此后 clippy、测试与 release 构建全部带 `--locked`。锁文件只固定依赖版本，**不固定编译器版本**（`rust-toolchain.toml` 是 `channel = "stable"`），因此同一提交在不同时间构建出的二进制哈希可能不同；上表的哈希只对应那一次运行。

## 4. 本地端到端验收（使用上面下载的制品）

```text
KuaiTie CLI 0.1.0
KuaiTie 0.1.0
```

- `verify --backup <合成备份>`：`ok=true`，8 条记录（4 文本 / 4 图片）、3 标签、4 附件、3 个被引用、7 条标签关联、2 条使用记录、2 个墓碑，用时 1 ms。
- `import` 到新目录：成功，保留 1 个未被引用的原始附件并保留墓碑；数据库完整性检查通过。
- `info`：`8 条记录（4 文本 / 4 图片），3 标签，2 次使用记录，4 附件（引用 3），0 个标签置顶`。
- `info` / `search` / `export` 现在走 SQLite 只读连接（`open_read_only`）：不建库、不升级旧库，只接受 `user_version` 2–3 的库；只读打开 WAL 库时 SQLite 仍会生成/更新同目录的 `kuaitie.db-shm` 与 `kuaitie.db-wal`，这是 WAL 索引文件，不是对库内容的修改。
- `search --query KuaiTie`：命中 `collection/collect/1`（rust 代码条目）。
- 负向：重复正文备份被拒（退出码 1）；同一数据目录重复导入被拒；`export` 目标已存在被拒；`--json` 与 `--sqlite` 同用被拒；未知选项、缺参、`--limit abc`、`--limit 0`、不存在的数据目录均按预期报错并返回 1。

### 4.1 真实「备忘快贴」备份迁移（只读源）

源文件：`备忘快贴-备份-20261222.json`（16,715 条，个人数据，未上传、未提交、未改动）。

```text
verify: ok=true, 338 ms
  16715 items / 16661 text / 54 image / 13581 tags / 16667 tag_links
  7710 usage / 56 attachments / 54 referenced / 349+11 tombstones
import: ok=true, 4.6 s
  与 verify 完全一致；保留 2 个未被引用的原始附件，墓碑保留
  源文件 SHA-256 导入前后一致（788F3734…）
info:  16715 条记录（16661 文本 / 54 图片），13581 标签，7710 次使用记录，
       56 附件（引用 54），0 个标签置顶
search "完数" / "SELECT score"：命中预期条目
磁盘：attachments 56 个文件 3.79 MB；kuaitie.db 65.8 MB；共 57 个文件 66.5 MB
export --sqlite：items 16715 / tags 13581 / integrity_check = ok
```

这一步发现并修掉了两个**只有真实数据才会暴露**的问题：

1. 旧标签中有 4 个名称长度 61–62 字符（编辑器上限 60），导入器原先整份拒绝 → 改为导入允许至 512 字符，编辑器仍限制 60；
2. 有一条历史记录的正文只有空白字符，原导入器拒绝整份备份 → 改为保留该记录，且不参与“重复正文”判定。

两者都补了回归测试（`whitespace_only_text_note_is_preserved_on_import` 等）。

### 4.2 原生界面启动冒烟

以隔离数据目录启动 `KuaiTie.exe --data <临时目录>`，不触碰用户真实资料库：

- 窗口标题为 `KuaiTie · 快贴`，进程存活，工作集约 113 MB、17 个线程，说明 eframe/egui、内嵌中文字体、SQLite 与全局热键初始化均成功（初始化失败会直接退出）。
- 首次启动创建 `kuaitie.db`（含 WAL）。
- 用 `taskkill` 发送正常关闭请求后进程退出，并写出 `settings.json`：`{"dark":null,"hotkey":"Ctrl+Alt+Space","hotkey_add":"Ctrl+Alt+N","hide_on_copy":true,"auto_paste":true,"close_to_tray":true}`（这是**当时**那版代码写出的键集；现在多了 `hotkey_add` 与 `close_to_tray`，旧文件因 `#[serde(default)]` 仍可读）。

窗口内的实际交互（点按、粘贴、截图、热键唤醒）仍需人工确认，见第 6 节。

### 4.3 环境备注

本机把制品解压到仓库内 `dist/expanded/` 时，该目录继承了工作区的一条 `Everyone:(DENY)` 访问控制项，导致任何进程都无法在其中新建子目录（`os error 5`）。同一 ZIP 解压到 `%TEMP%` 后一切正常，因此这是本机目录权限现象，不是程序缺陷。**交付 ZIP 请解压到可写的普通目录**（例如 `D:\Apps\KuaiTie`）。

### 4.4 窗口显示：本机无法用截图判定

在这台机器上（当前桌面由虚拟显示适配器 `GameViewer Virtual Display` / `OrayIddDriver` 驱动），对 KuaiTie 窗口做 GDI 截屏或 `PrintWindow` 都只得到白色客户区；同一时刻截取 Firefox 窗口正常（9,418 种颜色），说明截屏链路本身可用。为区分“应用没画”与“驱动没合成”，我临时加过一个**只有一行文字的裸 eframe 窗口**和**整屏红色矩形**做对照：两者同样截出白色，因此这是该虚拟显示下的呈现/合成问题，不能据此判定应用界面异常。相关一次性调试代码已在提交 `6a64841` 前移除。

期间顺带确认并修掉两个真实缺陷：

1. 应用原为 console 子系统，双击会多出一个黑色控制台窗口 → 改为 `windows_subsystem = "windows"`，并让 `--version` 通过 `AttachConsole` 输出到调用方终端；
2. 渲染后端改为**默认 OpenGL（Glow），无法启动时自动回退 wgpu（DX12）**，可用 `KUAITE_RENDERER=glow|wgpu` 强制指定单个后端，便于在远程/虚拟显示环境里切换。以代码为准：`crates/kuaitie-app/src/main.rs` 的默认后端是 Glow，回退目标是 Wgpu；强制指定时不再回退。

界面视觉验收需要在**物理显示器**（或在远程工具里关闭虚拟显示适配器后）进行；其余行为均已由测试与 CLI 端到端覆盖。


### 4.5 最终制品的进程级确认

用 run 50899212252 的制品、以真实迁移库（16,715 条）启动并枚举该进程的全部顶层窗口。
需要说明后端：那次运行早于「默认 Glow」的改动（`f90fe62` 起默认后端为 OpenGL），当时的默认就是 prefer wgpu，因此 **wgpu 是默认选中的，不是用 `KUAITE_RENDERER` 强制的**；下面的窗口类名只反映**当时**的默认配置，不代表现版本会默认走 wgpu：

```text
Window Class              vis=True    <- 主窗口，标题 "KuaiTie · 快贴"
global_hotkey_app         vis=False   <- 全局热键管理器已初始化
wgpu Device Class ...     vis=False   <- 当时默认后端为 wgpu(DX12)；现版本默认 Glow
Winit Thread Event Target vis=True
MSCTFIME UI / IME         vis=False
（没有 ConsoleWindowClass -> 已确认不再弹出黑色控制台）
工作集 ≈ 384 MB；关闭后 settings.json 正常写出
```

要分清它能证明什么：窗口、热键、渲染后端、SQLite、设置持久化都真的初始化成功；它**不能**证明画面内容正确，那仍然受 4.4 的虚拟显示限制。


### 4.6 全局热键与复制链路的系统级验证

热键（不依赖界面判读）：应用运行前后分别用 `RegisterHotKey(0, id, MOD_CONTROL|MOD_ALT, VK_SPACE)` 尝试占用同一个组合键：

```text
启动前：ok=True   err=0        -> 组合键空闲
运行中：ok=False  err=1409     -> 已被 KuaiTie 注册占用
退出后：ok=True   err=0        -> 已正确释放
```

这说明默认热键 `Ctrl+Alt+Space` 真的注册成功，并在退出时释放（此前一次测试误报冲突，是本机一个残留的 KuaiTie 测试实例占着，已清理）。

复制链路（Enter = 粘贴首条）：先往剪贴板写入哨兵值，启动应用并聚焦，发送一次 Enter，然后读回剪贴板：

```text
clipboard_changed = True
剪贴板内容 = 列表首条备忘的正文（与库内最新记录一致，长度按实际记录）
```

这条验证覆盖了「键盘事件 → 选中项 → 写剪贴板 → 记录使用次数 → 隐藏窗口 → 注入 Ctrl+V」整条路径，也说明窗口确实接收并处理了输入事件。
## 5. 已由自动化覆盖的行为

- 备份导入：字段校验、重复 ID/正文、标签与附件引用、路径穿越、附件长度与 SHA-256、未引用附件保留、墓碑与存活记录冲突拒绝、失败回滚（SQL 与已发布附件）、导入后 `integrity_check`。
- 内容寻址：同一张图在备份中出现多次只落一份；图片条目按内容摘要寻址；文本记录不占用附件外键。
- 规整算法：12 条由原插件 JS 函数在 Node.js 实测得到的样例逐一断言（含 CRLF、裸 CR、共同缩进、行尾横向空白、U+FEFF/U+3000、无换行 trim）。
- 数据操作：新增/编辑/删除/批量追加标签/标签改名与删除/置顶/使用记录/重复正文保护/图片共享与回收。
- 界面：离屏渲染两种主题（字体图集、CJK 排版）、文本/代码/图片卡片、置顶徽标、标签 chip、状态条；断言检查**实际画出的文本与纹理**（卡片正文、备注、「置顶」徽标只出现一次、图片走纹理网格、语言标签与 chip 文案），而不只是「有 shape、没 panic」。语法着色不改变原文（每段字节区间求和等于输入长度）。
- 导入墓碑：`tests/ui_smoke.rs` 用含两种墓碑形状（纯字符串与 `{_id}`）的备份走真实 `import_file`，断言墓碑计数正确、只有存活条目进列表、且墓碑 id 既搜不到也不出现在 `briefs()` 里。
- 不再声称离屏测试覆盖「批量勾选」与悬浮条：批量清单与悬浮条都是 `ui.rs` 里的状态机代码，`logic` 特性的测试目标不编译 `ui.rs`，这部分只有下文的键盘路径描述与真机人工确认。

## 6. 未验证（需真机或后续工作）

- 真实窗口交互：全局热键在真实 Windows 焦点/占用下的行为、隐藏后热键唤回、点击穿透与 AlwaysOnTop 视觉、粘贴注入到不同目标程序（含以管理员身份运行的目标会被 UIPI 拦截）。
- 截图在多显示器、混合 DPI、透明窗口场景下的实际画面与内存占用。
- 16k+ 条真实数据的**人工手感**（迁移耗时与常驻内存已实测，见 4.1 与第 7 节；滚动与击键的体感仍需你在物理屏幕上确认）。
- ~~`Cargo.lock` 未提交~~：已由 CI 解析后提交，构建改为 `--locked`；后续升级依赖需显式更新锁文件。
- 真实备份迁移已在本机执行并通过（见 4.1）；该文件含个人内容，未上传 CI，也未提交进仓库。

## 7. 性能工作记录

已实施：

- 结果集改为**下标集合**（`Vec<usize>`），只有可见卡片才取实体。此前每次键入都会把命中的 16k 条记录连同字符串整体克隆一遍；现在逐键只做字段匹配 + 下标收集，列表按索引取项，不再每行 `items.iter().find(...)`。
- 复制/粘贴热路径**只更新内存中的使用计数并按数据库同样的规则重排**，不再整库重载（此前每次粘贴触发一次 16k 行快照）。
- 贴图与代码渲染缓存按可见页裁剪，纹理上限 96 张、解码上限 8192px / 40 MP。

实测（真实 16,715 条库，最终制品）：工作集 ≈ 357 MB（索引化前 384 MB），私有内存 ≈ 337 MB，17 线程，关闭正常。当次运行的后端是 wgpu（见 4.5 的说明，现版本默认 Glow），因此剩余占用里包含当时的 wgpu 驱动映射与内嵌 CJK 字体图集，而不是结果集。

仍可继续的方向（未实施）：让列表只保留摘要、正文按需从 SQLite 读取，可把常驻内存再压到几十 MB；代价是滚动时增加查询与缓存逻辑。

## 8. 按需渲染、双热键与悬浮搜索条（run 50981407983，提交 884349f）

本轮改动全部通过 GitHub Actions（runner 上编译/测试，本机未安装或调用 Rust）：

| 步骤 | 结果 |
|---|---|
| Guard tracked files / Cache / Toolchain / Format | success |
| Lint（`cargo clippy --locked --workspace --all-targets -- -D clippy::correctness`） | success |
| Core tests（新增 Unicode 大小写、通配符字面量、briefs/bodies 与 search_ids 一致性、仅备注搜索等回归） | success |
| App logic tests（离屏 egui 渲染） | success |
| App unit tests（热键解析含默认添加热键） | success |
| Build desktop and CLI（release） | success |
| CLI smoke test against synthetic fixtures | success |
| Package portable Windows app and CLI | success |
| upload-artifact ×2 | success |

最终制品（run [50981407983](https://github.com/U707T/KuaiTie/actions/runs/50981407983)）：

```text
C99EB5AFEAEB4A398DA6118477AD5D19680FAED2AFBB49CF3256B968B10AB598  KuaiTie-windows-x64.zip
99C2B3380F30AC2A0CEF1563505721E686DD5A7981B7258B80C8264FD75C6F66  KuaiTie.exe（28,989,952 B）
C6072B5357DC9DF75F469CCB370ED3BED3F83D77D41A6677D224CE70D5BA6C85  kuaitie-cli.exe（2,347,520 B）
```

本机用最终制品做的进程级验证（隔离数据目录，不触碰真实库）：

```text
启动后进程存活，标题 KuaiTie · 快贴，工作集约 261 MB
RegisterHotKey 探测（Ctrl+Alt+Space / Ctrl+Alt+N）：
  启动前：0 / 0（空闲）
  运行中：1409 / 1409（均被 KuaiTie 注册占用）
  退出后：0 / 0（均已释放）
```

实现要点：

- **两个全局热键**：`Ctrl+Alt+Space` 呼出快速搜索悬浮条，`Ctrl+Alt+N` 直接打开新增记录表单；两者都可在设置中修改，且拒绝相同组合；注册失败会回滚到旧热键。
- **悬浮条（按当前代码更正）**：单窗口切换到 Quick surface，宽度固定 997，高度收起 335、展开 620（上限再按显示器高度收窄），定位到屏幕上方居中。内容是**标签网格**：默认 8 列 × 2 行（`QUICK_VISIBLE_TILES = 16`），右上角「展开 (N) / 收起」在全部匹配标签的可滚动网格之间切换；每格是图标 + 标签名（按查询高亮），没有条目正文、不解码图片。它**不**是早先记录的「640×420 + 最多 6 条结果行 + 标签 chips」——那是更早一版实现，`view::QUICK_ROWS = 6` 现在只剩注释里的引用，不再驱动悬浮条。
- **键盘**：↑↓←→ 移动高亮（收起状态下选中格落到前 16 个之外时自动展开，方向键与 Tab 都算），`Tab`/`Shift+Tab` 逐个走完全部标签并首尾循环，Enter 或单击进入该标签（同时切回主窗口）；Esc 先清空查询，再按一次隐藏。只选标签、不输关键词时，由主窗口按该标签在 SQLite 里过滤并列出条目。
- **按需渲染/读取**：`Engine::briefs()` 只取元数据与标签（不含正文），界面常驻的是 `Vec<ItemBrief>`；`Engine::bodies(ids)` 只为当前页（12 条）和选中项按需取正文，翻页后旧页正文被丢弃。列表只布局当前页，「加载更多 / 上一页」切换页。代码高亮 galley 与图片纹理只针对当前页生成/上传；快速条完全不触发图片解码。
- **搜索下推 SQLite**：`Engine::search_ids()` / `query()` 用 Rust 注册的 `kuaitie_has` 标量函数（Unicode 小写 + 子串，`%`、`_` 等按字面匹配）在 SQL 内过滤并排序，只返回匹配 id；`query()` 仅给最终返回的行附加标签。`untagged_count()` 用 SQL 统计无标签条目。
- 说明：16,715 条真实库本机用 Python 复现同一 UDF 做只读基准，单关键词约 150–160 ms（冷读约 740 ms）；列表加载与输入不再搬运/复制全部正文。

本机虚拟显示适配器（GameViewer/OrayIdd）下 GPU 窗口的 GDI 截图仍为空白（裸 eframe 对照同样如此），悬浮条的实际像素外观需在物理显示器确认；进程、热键占用与离屏 egui 渲染由上述自动化覆盖。

## 9. 全量审查后的修复清单（提交 e488049）

只列**改了什么、为什么**，验证状态见上一节。均为代码/流程修复，没有引入新依赖，也没有改变「本地不编译、不下载 Rust」的分工。

数据安全与一致性：

- 替换已有资料库前，先在同一把写锁内生成 `before-import-<时间戳>/` 完整副本（`kuaitie.db` + 全部 `attachments/`，含未被引用的图片），失败即中止并清理半成品。原先只导出 JSON，而那个 JSON 又**不能**被 `import` 读回，等于没有可用备份。
- 附件文件在提交行之前发布，且只删除**本次调用创建**的文件；导入/保存失败或另一个写者并发写入时，不会误删已存在的附件。重复正文与 id 分配移入写事务内部。
- 导出改为「同目录唯一临时文件 + 硬链接发布」（桌面端保存对话框确认后才用 rename 覆盖）；`VACUUM INTO` 失败不会留下半成品再触发「目标已存在」。
- CLI 的 `info` / `search` / `export` 以**只读**方式打开：不再隐式迁移库、不建 WAL/-shm、不改写只想查阅的库。
- 导入校验新增：条目 id 含 `\u{1f}`（置顶分隔符）拒绝、文本条目带图片引用拒绝、附件路径含 NTFS 数据流冒号拒绝、图片字节与声明格式不符拒绝。
- `Tx::commit` 先执行 COMMIT 再标记完成；COMMIT 失败会显式回滚，不会让后续写入退化成一个永不提交的 SAVEPOINT。`write_snapshot` 补写 `tag_pins`，回滚不再丢置顶。

界面与平台：

- 选中项越页：方向键/复制/保存后让页码跟随选中项，不再出现「高亮消失、Enter 却粘贴了看不见的那条」。
- 删除/删标签失败时保留目标集合，重试不会再报「已删除 0 条」；标签删除对话框也不再卡死。
- 图片记录里 Ctrl+S 生效；输入框里没回车的标签在保存时提交，创建失败则保留草稿不保存记录。
- Esc 先关右键菜单（原先会直接把窗口收进托盘），右键菜单互斥；窗口隐藏时统一清理浮层状态。
- 主题「跟随系统」不再因过期缓存被忽略；设置写入失败立即提示；损坏的 `settings.json` 被隔离备份而不是静默覆盖。
- 截图：取消/关闭对话框都会恢复窗口；截图走原生隐藏，避免 winit 隐藏后丢帧导致窗口一直不可见；编码后超过 10 MB 直接报错而不是等到保存才失败；像素转换原地完成，峰值内存减半。
- 批量清单虚拟化（固定行高），16k 条库不再每帧建上万控件；「全选」只统计当前结果集。
- 自动粘贴改为**先记录目标窗口、注入前复核前台窗口仍是它**；失败提示「已复制，请手动 Ctrl+V」而不是谎报成功。

性能：`refresh()` 不再每次保存都跑全库 `integrity_check` 与「每标签一次」置顶查询（改为一次 `all_pins()`）；删除只写不读的 FTS5 表（schema v3），库体积与导入时间下降。

CLI / CI / 文档：CLI 支持 `KUAITE_DATA`、拒绝重复与未知参数、错误带路径上下文、失败导入清理目录后可重试；CI 的 `cargo fmt --check` 成为硬门禁、`ui_smoke` 纳入 clippy、拒绝用例分离 stdout/stderr、缓存 key 含 `Cargo.lock`、制品只上传 ZIP 与校验文件、`SHA256SUMS.txt` 改为标准两列；测试夹具规则与 core 上限对齐；README/USAGE 按实际行为改写（悬浮条是标签网格、置顶不会自动粘贴、默认渲染后端是 Glow）。

## 10. 后台空闲高 CPU 修复（eframe 隐藏窗口重绘补丁）

**现象与根因（用 `ec6639c` 的 CI 制品进程级实测）**：窗口通过关闭到托盘（`WM_CLOSE` → `hide_window`）隐藏后，KuaiTie 的 UI 线程持续满核运行，5 秒内进程 `TotalProcessorTime` 增加约 4.9 秒（约一个核 100%，任务管理器里随采样窗口表现为持续十几个百分点）；窗口在前台时反而只有约 8 fps 的空闲重绘。最小化到任务栏未出现满核，但隐藏后日志帧数停止增长，说明后台没有正常的绘制节奏。

根因在 eframe 0.31.1 的事件循环：Windows 上 `ShowWindow(SW_HIDE)` 的窗口收不到 `WM_PAINT`，winit 的 `request_redraw()`（`RedrawWindow(..., RDW_INTERNALPAINT)`）因此永远不会产生 `RedrawRequested`。eframe 的 `check_redraw_requests()` 到期后把事件循环设为 `ControlFlow::Poll` 并等待该事件，下一次 `new_events`/`ResumeTimeReached` 再次进入同一逻辑，循环永不入睡。应用代码在隐藏分支里每秒一次的 `request_repaint_after(1s)` 恰好不断触发这条路径，于是后台常驻约一个核。

**修复**：

- 把 eframe 0.31.1 源码放入 `vendor/eframe/`（MIT/Apache-2.0，保留上游许可与 README，删测试/示例），通过根 `Cargo.toml` 的 `[patch.crates-io]` 替换 crates.io 版本；`Cargo.lock` 中 `eframe` 条目去掉 registry 来源与校验和。它不加入 workspace，避免被当成本仓库代码检查格式/测试，说明见 `vendor/eframe/PATCHES.md`。
- 移植上游 eframe 0.34.3 对 egui#7776 / #5229 的修复：`check_redraw_requests()` 遇到 `is_visible() == Some(false)` 或 `is_minimized() == Some(true)` 的窗口不再调用 `request_redraw()` 并设为 `Poll`，而是直接 `run_ui_and_paint()`（让 `Visible(true)` 等 viewport 命令仍能处理），再把这些窗口的下次重绘时间限制在 100ms 之后；`UserEvent::RequestRepaint` 对隐藏窗口同样至少推迟 100ms；没有待处理重绘时事件循环回到 `ControlFlow::Wait`。
- `crates/kuaitie-app/src/ui.rs` 保留隐藏/最小化分支每秒一次的 `request_repaint_after(1s)` 作为恢复兜底；在补丁后的 eframe 中它只会触发每秒一次的隐藏窗口直接重绘（不再进入 `Poll` 忙循环），CPU 接近空闲。热键、托盘菜单与截图恢复仍通过原生 `ShowWindow` + `ctx.request_repaint()` / winit 窗口事件唤醒。

**验证**：本地未安装、未调用任何 Rust 工具链；格式、Clippy、测试（core 23 / app 10 / unit 3）、release 构建、CLI 冒烟与打包由 CI 完成，代码提交 `aa6085f` 的 run [51535830196](https://github.com/U707T/KuaiTie/actions/runs/51535830196) 全绿。随后下载该 run 的 `KuaiTie-windows-x64` 制品，用隔离数据目录做进程级测量（`KUAITE_DIAG` 记录帧数，`TotalProcessorTime` 测 CPU）：

```text
可见前台空闲 8s：CPU 453 ms，63 帧（约 7.9 fps，启动后含首屏布局）
可见前台稳定后 10s：CPU 0 ms，78 帧（约 7.8 fps）
关闭到托盘隐藏 10s：CPU 16 ms，10 帧（只剩每秒一次的恢复兜底重绘）
热键唤醒：窗口可见、帧日志恢复增长，之后空闲 8s CPU 406 ms / 64 帧
最小化 10s：CPU 0 ms，0 帧；热键可恢复
```

修复前同一测量为隐藏后 5s 内 CPU 约 4.9s（约一个核 100%），修复后为 10s 共 16 ms（约 0.16%）。隐藏时 10 帧来自保留的每秒一次兜底重绘，不再进入 `Poll` 忙循环；帧日志在隐藏时几乎不增长，符合预期。

## 11. 从本机 uTools 同步菜单（本轮）

实现位于 `crates/kuaitie-core/src/utools_sync.rs` 与 `crates/kuaitie-app/src/utools_sync.rs`：菜单「从本机 uTools 同步…」要求在完全退出 `uTools.exe` 后，把 `%APPDATA%\uTools\database` 中最近的数据库目录复制为临时快照，只读解析 PouchDB/LevelDB，生成备份格式 1，再调用现有的自动备份 + 全量覆盖导入。源 uTools 目录不会被写入。

### 本次实际执行的本地检查

- 对 **uTools 8.0.2** 真实数据库做只读快照核对：`collection/collect` 16,996 条（存活 16,799，墓碑 197）、标签存活 13,648、使用记录存活 7,735、附件存活 57（55 个被图片条目引用）。所有标签引用可解析；57 个附件二进制齐全、长度一致且全部为 PNG（文件头有效）；没有重复正文或重复标签名，`kuaitie-cli verify` 的导入前校验可以通过。
- 用独立的 Python LevelDB/PouchDB 只读原型从上述快照生成了 27,247,951 字节的格式 1 JSON 和 57 个附件；用**上一版 CI 制品**中的 `kuaitie-cli.exe verify` 得到 `ok=true`（16,799 条记录、13,648 个标签、57 个附件、7,735 条使用记录），并用同一 `import` 导入空目录后 `info` 计数一致。该原型是验证数据映射的临时工具，不进入仓库或发布产物。
- 用 SQLite WAL 双连接测试验证了「主窗口连接保持打开、后台第二个连接做完写事务并回滚/提交」时的读取与 `VACUUM INTO` 备份可行；这是后台同步线程复用 `import_protected` 的前提。
- 改动的 Rust 文件通过独立 `rustfmt` WASM（`@scalar/rust-fmt 0.5.0`，rustfmt 1.10.0，不走本机 Rust 工具链）的语法解析和格式检查；没有在本地执行 `cargo`、`rustc`、Clippy 或 Rust 测试。

### CI 验证

- 2026-12-25 推送 `main` 的构建提交 `2c1820fa`（run `51795731633`）通过全部 CI 步骤：`cargo fmt --all --check`、workspace 与 `ui_smoke` 的 Clippy、core 单测 26 项、App 离屏 UI 测试 10 项、App 单测 3 项、release 桌面端与 CLI 构建、CLI 冒烟测试，以及便携 ZIP 与 SHA256SUMS 打包；`KuaiTie-windows-x64` 制品已上传。前两次推送分别因 uTools 文档 ID 借用与测试时间戳字面量越界在 Clippy 步骤失败，修复后本次通过。

### 尚未验证（需要真机）

- 真实 GUI 上的菜单触发、uTools 进程拦截、同步进度弹窗、自动备份目录确认，以及从 uTools 同步后 KuaiTie 的实际展示与图片读取。
- 同步线程中「第二个 Engine 对同一 WAL 库执行 `import_protected`」的 Rust 端到端路径（SQLite 行为已用双连接原型核对）。
