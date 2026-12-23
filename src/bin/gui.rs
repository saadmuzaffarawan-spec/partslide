//! The PartSlide window: a disk map and one sentence, "Give 20 GB from D: to C:".
#![cfg_attr(not(test), windows_subsystem = "windows")]

#[cfg(windows)]
#[path = "../gui/mod.rs"]
mod gui;

#[cfg(windows)]
fn main() -> eframe::Result {
    gui::main()
}

#[cfg(not(windows))]
fn main() {}
