//! Regresiones de la revisión independiente sobre "Eliminar clones" (hallazgos 3 y 5): un
//! compañero nunca es candidato, y los RAW descartados tienen su propia clase. Solo carpetas
//! temporales.

mod exec_support;

use acervo_core::model::*;
use acervo_core::platform::StdFs;
use acervo_core::release::*;
use exec_support::*;

#[test]
fn companions_are_never_release_candidates_in_any_class() {
    let env = Env::new();
    let mut b = PlanBuilder::default();
    let raw = env.file("tarjeta/DSC1.ARW", b"raw original");
    let twin = env.file("tarjeta/DSC1.JPG", b"jpg gemelo");
    let twin_xmp = env.file("tarjeta/DSC1.JPG.xmp", b"<x:xmpmeta/> ediciones");
    let video = env.file("tarjeta/C0001.MP4", b"video");
    let xml = env.file("tarjeta/C0001M01.XML", b"<xml/>");
    let d = Some(dt(2019, 3, 12, 18, 42, 7));
    let r = b.import(analyzed(&raw, MediaKind::Raw, Some(raw_meta(d))), "2019/03/2019-03-12 18.42.07.arw", Category::Dated, d);
    b.exclude(analyzed(&twin, MediaKind::Image, None), ExclusionReason::RawTwin, Some(r));
    // Un registro con la clase y el conservado del principal (como hacía el plan antes de la
    // corrección): aun así no debe proponerse.
    b.exclude(companion(&twin_xmp, CompanionKind::Xmp), ExclusionReason::RawTwin, Some(r));
    let v = b.import(analyzed(&video, MediaKind::Video, None), "2021/07/2021-07-01 09.00.00.mp4", Category::Dated, Some(dt(2021, 7, 1, 9, 0, 0)));
    b.companion(companion(&xml, CompanionKind::SonyXml), v, CompanionKind::SonyXml, "2021/07/2021-07-01 09.00.00.xml");
    let report = run(&env, &b, ImportMode::Copy, &StdFs);

    let all = release_candidates(&env.lib, report.batch_id, &ALL_CLASSES).unwrap();
    let paths: Vec<&str> = all.iter().map(|c| c.original.as_str()).collect();
    assert!(!paths.iter().any(|p| p.ends_with(".xmp")), "{paths:?}");
    assert!(!paths.iter().any(|p| p.ends_with(".XML")), "{paths:?}");
    // Los medios sí: el gemelo y los dos originales copiados.
    assert_eq!(all.len(), 3, "{paths:?}");
}

#[test]
fn discarded_raws_have_their_own_class() {
    let env = Env::new();
    let mut b = PlanBuilder::default();
    let raw = env.file("tarjeta/DSC1.ARW", b"raw original");
    let jpg = env.file("tarjeta/DSC1.JPG", b"jpg conservado");
    let d = Some(dt(2019, 3, 12, 18, 42, 7));
    let j = b.import(analyzed(&jpg, MediaKind::Image, Some(jpeg_meta(d))), "2019/03/2019-03-12 18.42.07.jpg", Category::Dated, d);
    b.exclude(analyzed(&raw, MediaKind::Raw, None), ExclusionReason::RawDiscarded, Some(j));
    let report = run(&env, &b, ImportMode::Copy, &StdFs);
    assert!(release_candidates(&env.lib, report.batch_id, &[ReleaseClass::RawTwins]).unwrap().is_empty());
    let c = release_candidates(&env.lib, report.batch_id, &[ReleaseClass::RawDiscarded]).unwrap();
    assert_eq!(c.len(), 1);
    assert!(c[0].original.ends_with("DSC1.ARW"));
    assert_eq!(c[0].keeper_hash, b.analyzed[j].hash, "lo conservado es el JPG");
    assert_eq!(serde_json::to_string(&ReleaseClass::RawDiscarded).unwrap(), "\"raw_discarded\"");
}
