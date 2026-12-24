# eframe 0.31.1（含隐藏窗口重绘修复）

原样复制自 crates.io 的 eframe 0.31.1（MIT OR Apache-2.0），删掉了测试、示例与
`.cargo_vcs_info.json`，经根目录 `Cargo.toml` 的 `[patch.crates-io]` 替换。

补丁移植自上游 eframe 0.34.3 对 egui#7776 / #5229 的修复：Windows 上隐藏（或
最小化）的窗口收不到 `WM_PAINT`，winit 的 `request_redraw()` 因此永远等不到
`RedrawRequested`。eframe 0.31.1 在到期重绘时把事件循环设为 `ControlFlow::Poll`
并等待该事件，于是后台隐藏的窗口在 UI 线程上满核空转（约一个核 100%），而窗口
可见时不会发生。KuaiTie 的隐藏到托盘 / 最小化路径正是这样。

- `src/native/winit_integration.rs`：新增 `is_invisible_or_minimized()`，用
  `Window::is_visible()` / `Window::is_minimized()` 判断。
- `src/native/run.rs`：`check_redraw_requests()` 遇到不可见或最小化的窗口不再
  调用 `request_redraw()` 并设为 `Poll`，而是直接 `run_ui_and_paint()`（让
  `Visible(true)` 等 viewport 命令仍能处理），再把这些窗口的下次重绘时间限制在
  `INVISIBLE_WINDOW_REPAINT_INTERVAL`（100ms）之后；`user_event` 收到来自隐藏
  窗口的 `RequestRepaint` 时同样至少推迟 100ms。事件循环在没有待处理重绘时回到
  `Wait`，隐藏期间 CPU 空闲。

未改应用逻辑（`App::update` 仍会运行，由 KuaiTie 自己在隐藏/最小化时早退）。保留
`#![warn(missing_docs)]`，新增项已带文档。

升级 eframe 时：若上游已包含上述修复，删除 `vendor/eframe` 和根 `Cargo.toml`
的 `[patch.crates-io]` 与 `exclude` 条目即可，并重新生成 `Cargo.lock`。
