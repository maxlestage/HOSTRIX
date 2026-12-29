//! `hostrix-app`: the dashboard of HOSTRIX in a window, on a computer.

use hostrix_app::{App, Machine};

fn main() -> Result<(), String> {
    let folder = hostrix_app::folder().ok_or("no folder to keep the settings in: set HOME")?;
    let machine = Machine::new(&folder, hostrix_app::downloads(), hostrix_app::roots()?)?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("HOSTRIX")
            .with_app_id("hostrix-app")
            .with_inner_size([1100.0, 760.0])
            .with_min_inner_size([320.0, 480.0]),
        ..eframe::NativeOptions::default()
    };
    eframe::run_native(
        "hostrix-app",
        options,
        Box::new(|cc| Ok(Box::new(App::new(machine, &cc.egui_ctx)))),
    )
    .map_err(|error| error.to_string())
}
