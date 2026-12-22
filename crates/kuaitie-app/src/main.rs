#![cfg_attr(all(windows, feature = "desktop"), windows_subsystem = "windows")]
//! KuaiTie is a native Windows application. Source and tests are built only
//! on CI, never by installing or invoking Rust on the user's computer.
mod hotkeys;
#[cfg(feature = "desktop")]
mod platform;
#[cfg(feature = "desktop")]
mod tray;
#[cfg(feature = "desktop")]
mod ui;
#[cfg(feature = "desktop")]
mod view;
#[cfg(all(feature = "logic", not(feature = "desktop")))]
#[path = "view.rs"]
mod view;

/// Release builds use the Windows GUI subsystem, so a console launched with
/// `KuaiTie --version` gets no stdout by default. Attach to the caller's console
/// (when there is one) and write there; without a console this is a no-op.
#[cfg(all(windows, feature = "desktop"))]
fn print_to_console(text: &str) {
    use std::io::Write;
    use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
    if let Ok(mut out) = std::fs::OpenOptions::new().write(true).open("CONOUT$") {
        let _ = writeln!(out, "{text}");
    }
}

fn main() -> anyhow::Result<()> {
    #[cfg(feature = "desktop")]
    {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if args.iter().any(|x| x == "--version") {
            print_to_console(&format!("KuaiTie {}", env!("CARGO_PKG_VERSION")));
            return Ok(());
        }
        let app_icon =
            eframe::icon_data::from_png_bytes(include_bytes!("../../../assets/kuaitie.png"))
                .map_err(|e| anyhow::anyhow!("应用图标无效：{e}"))?;
        // Virtual/remote display adapters (common on laptops driven through a
        // remote-desktop tool) can accept an OpenGL context and then present
        // nothing, leaving a white window. Prefer the wgpu backend there and
        // fall back to OpenGL if wgpu cannot start; KUAITE_RENDERER=glow|wgpu
        // forces one backend for troubleshooting.
        let forced = std::env::var("KUAITE_RENDERER").unwrap_or_default();
        let prefer_wgpu = forced != "glow";
        let make_options =
            |renderer: eframe::Renderer, icon: eframe::egui::IconData| eframe::NativeOptions {
                viewport: eframe::egui::ViewportBuilder::default()
                    .with_title("KuaiTie · 快贴")
                    .with_decorations(false)
                    .with_inner_size([1010.0, 739.0])
                    .with_min_inner_size([760.0, 540.0])
                    .with_icon(icon),
                renderer,
                ..Default::default()
            };
        let preferred = if prefer_wgpu {
            eframe::Renderer::Wgpu
        } else {
            eframe::Renderer::Glow
        };
        let first = eframe::run_native(
            "KuaiTie",
            make_options(preferred, app_icon.clone()),
            Box::new(|cc| Ok(Box::new(ui::KuaiTie::new(cc, args.clone())?))),
        );
        if let Err(err) = first {
            if prefer_wgpu {
                // Retry once with OpenGL so a driver without a usable DX12
                // adapter still gets a window.
                eframe::run_native(
                    "KuaiTie",
                    make_options(eframe::Renderer::Glow, app_icon),
                    Box::new(|cc| Ok(Box::new(ui::KuaiTie::new(cc, args.clone())?))),
                )
                .map_err(|e| anyhow::anyhow!("桌面启动失败（wgpu: {err}；glow: {e}）"))?;
            } else {
                return Err(anyhow::anyhow!("桌面启动失败：{err}"));
            }
        }
    }
    #[cfg(not(feature = "desktop"))]
    {
        // `logic`-only builds compile the pure helpers plus the offscreen UI
        // tests; there is no window to open in that configuration.
        println!(
            "KuaiTie {}（本次构建未启用 desktop 特性，无桌面界面）",
            env!("CARGO_PKG_VERSION")
        );
    }
    Ok(())
}
