mod app;
mod command;
mod config;
mod runner;
mod schema;
mod tunnel;

use app::HomelabApp;
use eframe::egui;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1120.0, 760.0])
            .with_min_inner_size([840.0, 560.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Homelab Infra GUI",
        options,
        Box::new(|cc| Ok(Box::new(HomelabApp::new(cc)))),
    )
}
