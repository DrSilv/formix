#![windows_subsystem = "windows"]

mod app;
mod fat32;
mod storage;

use eframe::egui;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Formix – Datenträger formatieren & partitionieren")
            .with_inner_size([1000.0, 660.0])
            .with_min_inner_size([780.0, 500.0])
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../assets/formix-256.png"))
                    .unwrap_or_default(),
            ),
        ..Default::default()
    };
    eframe::run_native(
        "Formix",
        options,
        Box::new(|cc| Ok(Box::new(app::FormixApp::new(cc)))),
    )
}
