//! KuaiTie is a native Windows application. Source and tests are built only
//! on CI, never by installing or invoking Rust on the user's computer.
mod hotkeys;
#[cfg(feature = "desktop")]
mod platform;
#[cfg(feature = "desktop")]
mod ui;
#[cfg(feature = "desktop")]
mod view;
#[cfg(all(feature = "logic", not(feature = "desktop")))]
#[path = "view.rs"]
mod view;

#[cfg(feature = "desktop")]
struct BareApp;
#[cfg(feature = "desktop")]
impl eframe::App for BareApp {
    fn clear_color(&self, _v: &eframe::egui::Visuals) -> [f32; 4] {
        [0.1, 0.1, 0.1, 1.0]
    }
    fn update(&mut self, ctx: &eframe::egui::Context, _f: &mut eframe::Frame) {
        eframe::egui::CentralPanel::default().show(ctx, |ui| {
            let rect = ui.max_rect();
            ui.painter()
                .rect_filled(rect, 0.0, eframe::egui::Color32::from_rgb(220, 30, 30));
            ui.painter().text(
                rect.center(),
                eframe::egui::Align2::CENTER_CENTER,
                "BARE OK",
                eframe::egui::FontId::proportional(48.0),
                eframe::egui::Color32::WHITE,
            );
        });
        ctx.request_repaint();
    }
}

fn main() -> anyhow::Result<()> {
    #[cfg(feature = "desktop")]
    {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if args.iter().any(|x| x == "--version") {
            println!("KuaiTie {}", env!("CARGO_PKG_VERSION"));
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
        let make_options = |renderer: eframe::Renderer, icon: eframe::egui::IconData| {
            eframe::NativeOptions {
                viewport: eframe::egui::ViewportBuilder::default()
                    .with_title("KuaiTie · 快贴")
                    .with_inner_size([1000.0, 680.0])
                    .with_min_inner_size([720.0, 480.0])
                    .with_icon(icon),
                renderer,
                ..Default::default()
            }
        };
        if std::env::var_os("KUAITE_BARE").is_some() {
            eframe::run_native(
                "KuaiTie bare",
                make_options(eframe::Renderer::Glow, app_icon.clone()),
                Box::new(|_cc| Ok(Box::new(BareApp))),
            )
            .map_err(|e| anyhow::anyhow!("裸界面启动失败：{e}"))?;
            return Ok(());
        }
        let preferred = if prefer_wgpu { eframe::Renderer::Wgpu } else { eframe::Renderer::Glow };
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
