//! rpdf: a PDF reader and editor drawn on the CPU, opening the files named on the command line.
//!
//! A release build is linked as a window application, so double-clicking it opens the window and
//! no console; a debug build keeps the console, where the log and a startup error are readable.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::path::PathBuf;

fn main() {
    let paths: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    if let Err(why) = pdfcraft_ui_cpui::run(paths) {
        // Without a console there is nowhere to print: the person who double-clicked the program
        // gets the reason in a dialog, and a terminal run still reads it on standard error.
        eprintln!("rpdf: {why}");
        let _ = rfd::MessageDialog::new()
            .set_title("rpdf")
            .set_description(format!("The window could not be opened: {why}"))
            .set_level(rfd::MessageLevel::Error)
            .set_buttons(rfd::MessageButtons::Ok)
            .show();
        std::process::exit(1);
    }
}
