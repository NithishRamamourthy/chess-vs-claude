// Hide the console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod ai;
mod app;
mod board3d;
mod checker;
mod claude;
mod clock;
mod game;
mod history;
mod level;
mod openings;
mod pgn;
mod reach;
mod settings;
mod sound;

use std::sync::Arc;

use eframe::egui::{self, FontData, FontDefinitions, FontFamily};

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Chess vs Claude")
            .with_inner_size([1180.0, 800.0])
            .with_min_inner_size([820.0, 600.0])
            .with_drag_and_drop(true),
        // Smooth edges for the 3D pieces.
        multisampling: 4,
        ..Default::default()
    };
    eframe::run_native(
        "Chess vs Claude",
        options,
        Box::new(|cc| {
            install_fonts(&cc.egui_ctx);
            Ok(Box::new(app::ChessApp::new()))
        }),
    )
}

/// The default egui fonts have no chess glyphs, so ship DejaVu Sans for the pieces.
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "dejavu".to_owned(),
        Arc::new(FontData::from_static(include_bytes!("../assets/DejaVuSans.ttf"))),
    );
    fonts
        .families
        .insert(FontFamily::Name("pieces".into()), vec!["dejavu".to_owned()]);
    // Also a fallback for normal text, so ♔, ⏮ etc. render in labels.
    for fam in [FontFamily::Proportional, FontFamily::Monospace] {
        if let Some(list) = fonts.families.get_mut(&fam) {
            list.push("dejavu".to_owned());
        }
    }
    ctx.set_fonts(fonts);
}
