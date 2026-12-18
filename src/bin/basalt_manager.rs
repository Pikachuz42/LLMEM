//! Basalt Manager desktop app (same as `bman ui`).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

fn main() {
    std::process::exit(basalt_manager::gui::run(None).unwrap_or(1));
}
