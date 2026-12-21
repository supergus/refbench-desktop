//! Native RefBench desktop GUI. Audio stays 100% local.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;

use eframe::egui;

fn main() -> eframe::Result<()> {
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size(refbench_app::DEFAULT_INNER_SIZE)
        .with_min_inner_size(refbench_app::MIN_INNER_SIZE)
        .with_title("RefBench")
        .with_drag_and_drop(true);
    match refbench_app::decode_app_icon() {
        Ok(icon) => {
            viewport = viewport.with_icon(egui::IconData {
                rgba: icon.rgba,
                width: icon.width,
                height: icon.height,
            });
        }
        Err(err) => eprintln!("{err}"),
    }
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    let initial_paths: Vec<std::path::PathBuf> = std::env::args_os()
        .skip(1)
        .map(std::path::PathBuf::from)
        .collect();
    eframe::run_native(
        "RefBench",
        options,
        Box::new(move |cc| {
            refbench_app::theme::apply(&cc.egui_ctx);
            Ok(Box::new(app::RefBenchApp::with_paths(initial_paths)))
        }),
    )
}
