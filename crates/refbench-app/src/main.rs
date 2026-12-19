//! Native RefBench desktop GUI. Audio stays 100% local.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;

use eframe::egui;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([760.0, 680.0])
            .with_min_inner_size([620.0, 540.0])
            .with_title("RefBench")
            .with_drag_and_drop(true),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "RefBench",
        options,
        Box::new(|cc| {
            refbench_app::theme::apply(&cc.egui_ctx);
            Ok(Box::new(app::RefBenchApp::new()))
        }),
    )
}
