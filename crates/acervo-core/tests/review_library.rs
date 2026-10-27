//! El índice de la biblioteca lleva lo que el plan necesita para reconocer clones de lo ya
//! importado (error A de las pruebas de punta a punta). Solo carpetas temporales.

mod exec_support;

use acervo_core::model::*;
use acervo_core::platform::StdFs;
use exec_support::*;

#[test]
fn the_index_carries_family_data_of_imported_items() {
    let env = Env::new();
    let mut b = PlanBuilder::default();
    let raw = env.file("tarjeta/_DSC0003.ARW", b"raw");
    let mut a = analyzed(&raw, MediaKind::Raw, Some(raw_meta(Some(dt(2020, 5, 1, 10, 0, 0)))));
    a.thumb_dims = Some((213, 320));
    b.import(a, "2020/05/2020-05-01 10.00.00.arw", Category::Dated, Some(dt(2020, 5, 1, 10, 0, 0)));
    run(&env, &b, ImportMode::Copy, &StdFs);

    let idx = env.lib.index().unwrap();
    let f = &idx.files[0];
    assert_eq!(f.original_name, "_DSC0003.ARW");
    assert_eq!(f.kind, Some(MediaKind::Raw));
    assert!(matches!(f.format, Some(Format::Raw(_))));
    assert_eq!(f.exif_capture, Some((dt(2020, 5, 1, 10, 0, 0), None)));
    assert_eq!(f.capture, Some(dt(2020, 5, 1, 10, 0, 0)));
    assert_eq!(f.category, Some(Category::Dated));
    assert_eq!(f.make.as_deref(), Some("SONY"));
    assert_eq!(f.model.as_deref(), Some("ILCE-6000"));
    assert_eq!((f.width, f.height), (Some(6000), Some(4000)));
    assert_eq!(f.dhash, Some(0x0123_4567_89ab_cdef));
    assert_eq!(f.thumb_dims, Some((213, 320)));
    assert!(f.is_master);
}
