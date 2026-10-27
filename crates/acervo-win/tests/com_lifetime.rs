//! Regresión: un motor de caras creado y destruido en un hilo que termina no debe dejar
//! colgadas las fábricas de WinRT que `windows-rs` guarda en estáticos, para el siguiente
//! motor creado en otro hilo. Va en su propio binario y con una sola prueba para que ningún
//! otro hilo mantenga vivo el MTA por casualidad (con el error, el proceso termina con
//! STATUS_ACCESS_VIOLATION).

use std::path::PathBuf;

use acervo_core::platform::FaceEngine;
use acervo_win::WinFaceEngine;

#[test]
fn engines_survive_the_threads_that_created_them_ending() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../resources/models");
    assert!(
        dir.join(acervo_win::ml::DETECTOR_FILE).is_file(),
        "faltan los modelos en {}: ejecuta `python scripts/fetch-models.py`",
        dir.display()
    );
    let d1 = dir.clone();
    std::thread::spawn(move || {
        let e = WinFaceEngine::new(&d1, false).unwrap();
        e.embed(&vec![0.0; 3 * 112 * 112]).unwrap();
    })
    .join()
    .unwrap();
    std::thread::spawn(move || {
        let e = WinFaceEngine::new(&dir, true).unwrap();
        e.detect(&vec![0.0; 3 * 640 * 640]).unwrap();
    })
    .join()
    .unwrap();
}
