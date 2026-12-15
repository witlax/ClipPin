//! 性能基线：一个空白 eframe 窗口，用来区分「egui/GL 固定开销」和「面板自身开销」。
//! 用法：cargo run --release --example blank_window

use eframe::egui;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([560.0, 600.0]),
        ..Default::default()
    };
    eframe::run_native(
        "blank",
        options,
        Box::new(|_cc| Ok(Box::new(Blank))),
    )
}

struct Blank;

impl eframe::App for Blank {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.label("blank");
        });
    }
}
