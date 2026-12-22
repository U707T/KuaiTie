# reference/ — 原插件行为参考，不参与构建

本目录只保存 uTools「备忘快贴」原插件的公开脚本与 manifest，用它交叉核对行为，**不是本项目的源码，也不在 MIT 授权范围内**。

| 文件 | 来源 | 用途 |
|---|---|---|
| `plugin.json` | 原插件 manifest | 核对命令入口、`mainPush` 列表与字段命名 |
| `index.html` / `original-main.min.js` | 原插件前端脚本 | 核对内容规整（dedent/CRLF）、标签代码与摘要规则的原始实现 |
| `preload.js` | 原插件 preload | 核对附件摘要格式（`md5-` + MD5 的 base64）、图片类型与 10 MB 上限 |
| `original-style.css` | 原插件样式表（从打包脚本抽出，仅作布局对照） | 核对卡片圆角、间距、按钮位置与深色配色 |

## 边界

- 版权属于原插件作者；此处仅作互操作与行为对照之用，不构成再授权。
- 仓库内没有任何代码 `include_str!` / `include_bytes!` / `build.rs` 引用本目录，CI 打包步骤也只复制 `target/release` 的可执行文件与 `README.md`、`LICENSE`、`docs/USAGE.md`、`assets/*` 许可文件。因此本目录**不会**进入任何发布产物。
- 不要把这些脚本复制进 `crates/`，也不要让应用在运行时加载它们；KuaiTie 只使用自己实现的 Rust 逻辑（见 `crates/kuaitie-core`）。
- 本目录不含真实备份、数据库、图片或任何凭据。
