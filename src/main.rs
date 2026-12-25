#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use portside::store::{Book, Data};
use portside::ui::App;

fn main() {
    // Never load a DLL from whatever folder the app happened to be started in.
    unsafe { windows_sys::Win32::System::LibraryLoader::SetDllDirectoryW(windows_sys::w!("")) };
    let r = Data::locate().map_err(|e| format!("{e:#}\n\nMove the Portside folder somewhere you can save files, such as Documents.")).and_then(|d| run(d).map_err(|e| e.to_string()));
    if let Err(e) = r {
        rfd::MessageDialog::new().set_level(rfd::MessageLevel::Error).set_title("Portside").set_description(e).show();
    }
}

fn run(data: Data) -> eframe::Result {
    // Only a look; `App::new` loads it properly and reports a damaged file.
    let book = std::fs::read(data.path("portside.json")).ok().and_then(|b| serde_json::from_slice::<Book>(&b).ok());
    let s = book.unwrap_or_default().settings;
    let icon = egui::IconData { rgba: include_bytes!("../assets/icon.rgba").to_vec(), width: 64, height: 64 };
    let viewport = egui::ViewportBuilder::default()
        .with_title("Portside")
        .with_icon(icon)
        .with_inner_size(s.window)
        .with_maximized(s.maximized)
        .with_min_inner_size([720.0, 460.0])
        .with_drag_and_drop(true);
    let options = eframe::NativeOptions { viewport, centered: true, clipboard_shortcuts: false, ..Default::default() };
    eframe::run_native("Portside", options, Box::new(move |cc| Ok(Box::new(App::new(&cc.egui_ctx, data)))))
}
