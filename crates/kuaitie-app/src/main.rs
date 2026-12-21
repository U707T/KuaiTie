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
        let options = eframe::NativeOptions {
            viewport: eframe::egui::ViewportBuilder::default()
                .with_title("KuaiTie · 快贴")
                .with_inner_size([1000.0, 680.0])
                .with_min_inner_size([720.0, 480.0])
                .with_icon(app_icon),
            ..Default::default()
        };
        eframe::run_native(
            "KuaiTie",
            options,
            Box::new(|cc| Ok(Box::new(ui::KuaiTie::new(cc, args)?))),
        )
        .map_err(|e| anyhow::anyhow!("桌面启动失败：{e}"))?;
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
