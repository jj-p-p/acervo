//! Regression: a face engine created and destroyed in a thread that ends must not leave
//! dangling the WinRT factories `windows-rs` stores in statics, for the next
//! engine created in another thread. It goes in its own binary and with a single test so that no
//! other thread keeps the MTA alive by chance (with the bug, the process ends with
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
