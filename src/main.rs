mod app;
mod audio;
mod cache;
mod config;
mod covers;
mod db;
mod i18n;
mod lyrics;
mod media_keys;
mod models;
mod soundcloud;
mod storage;
mod theme;
mod youtube;

use app::MusicApp;
use eframe::egui;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1000.0, 700.0])
            .with_min_inner_size([780.0, 540.0])
            .with_title("NMB Music Player"),
        ..Default::default()
    };
    eframe::run_native(
        "NMB Music Player",
        options,
        Box::new(|cc| {
            let theme = storage::load_config().theme;
            theme.apply(&cc.egui_ctx);
            let ctx = cc.egui_ctx.clone();
            Ok(Box::new(MusicApp::new(theme, ctx)))
        }),
    )
}

// nikita hello
