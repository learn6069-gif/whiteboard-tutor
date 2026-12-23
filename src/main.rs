mod ai;
mod app;
mod audio;
mod board;
mod calc;
mod figure;
mod config;
mod document;
mod lesson;
mod mathtext;
mod mech;
mod ece;
mod tutor;
mod tools;
mod geom;
mod compile;
mod prompt;
mod expr;
mod scene;
mod search;
mod symbols;
mod extras;
mod history;
mod handout;


fn main() -> eframe::Result {
    // Optional: documents (pdf/images) or saved lessons (.json) to open on start.
    let startup: Vec<std::path::PathBuf> = std::env::args_os().skip(1).map(Into::into).collect();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Whiteboard Tutor")
            .with_inner_size([1480.0, 900.0])
            .with_min_inner_size([900.0, 600.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native("Whiteboard Tutor", options, Box::new(move |cc| Ok(Box::new(app::App::new(cc, startup)))))
}
