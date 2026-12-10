// A release build is a graphical interface app: Windows must not open a console for it.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    acervo_app::run()
}
