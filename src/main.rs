use eframe::egui;

mod app;
mod capture;
mod discovery;
mod network;
mod remote_keyboard;
mod remote_mouse;
mod unattended;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1000.0, 700.0])
            .with_min_inner_size([500.0, 400.0]),
        ..Default::default()
    };
    eframe::run_native(
        "127Desk",
        options,
        Box::new(|cc| {
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            Ok(Box::new(app::Desktop::new(&cc.egui_ctx)))
        }),
    )
}
