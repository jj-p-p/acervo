// Una compilación release es una app de interfaz gráfica: Windows no debe abrirle consola.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    acervo_app::run()
}
