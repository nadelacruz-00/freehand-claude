// No console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod menu;
mod notice;
mod shell;
mod updates;

fn main() {
    shell::run();
}
