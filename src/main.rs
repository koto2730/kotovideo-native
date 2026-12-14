#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod approx_effect;
mod effects;
mod export;
mod fonts;
mod fs_tree;
mod media;
mod player;
mod probe;
mod project;
mod sequence;
mod sequence_export;
mod settings;
mod tracking;
mod ui;

use app::KotovideoApp;

fn main() -> eframe::Result {
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 800.0])
            .with_title("kotovideo-native"),
        ..Default::default()
    };
    eframe::run_native(
        "kotovideo-native",
        native_options,
        Box::new(|cc| {
            fonts::setup(&cc.egui_ctx);
            Ok(Box::new(KotovideoApp::default()))
        }),
    )
}
