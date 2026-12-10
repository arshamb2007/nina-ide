#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent;
mod app;
mod config;
mod prompts;
mod theme;
mod tools;

use eframe::egui;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Nina IDE — Autonomous AI Coding Agent")
            .with_inner_size([1440.0, 880.0])
            .with_min_inner_size([960.0, 600.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Nina IDE",
        options,
        Box::new(|cc| Ok(Box::new(app::NinaApp::new(cc)))),
    )
}
