//! The face models are loaded only if they are the verified files (SHA-256 pinned in `ml.rs`).

use std::path::{Path, PathBuf};

use acervo_win::ml::{verify_models, DETECTOR_FILE, EMBEDDER_FILE};

fn repo_models() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resources/models")
}

#[test]
fn the_shipped_models_pass_the_pinned_hashes() {
    verify_models(&repo_models()).expect("los modelos del repositorio son los verificados");
}

#[test]
fn a_modified_model_is_refused_before_it_is_loaded() {
    let dir = tempfile::tempdir().unwrap();
    for f in [DETECTOR_FILE, EMBEDDER_FILE] {
        std::fs::copy(repo_models().join(f), dir.path().join(f)).unwrap();
    }
    verify_models(dir.path()).unwrap();
    // One byte appended to the detector: same name, different model.
    let mut bytes = std::fs::read(dir.path().join(DETECTOR_FILE)).unwrap();
    bytes.push(0);
    std::fs::write(dir.path().join(DETECTOR_FILE), bytes).unwrap();
    let err = verify_models(dir.path()).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData, "{err}");
    assert!(err.to_string().contains(DETECTOR_FILE));
}
