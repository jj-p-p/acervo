//! Regresiones de la revisión independiente (hallazgos 3, 4, 5 y 6) sobre el plan.

use super::*;

#[test]
fn companions_of_a_raw_twin_never_inherit_its_clone_class() {
    // Hallazgo 3: DSC1.JPG es gemelo; su .xmp queda fuera con razón propia y el .MOV sin
    // fecha legible no es Live Photo: se importa como video independiente.
    let d = d0();
    let an = vec![
        raw("C:/a/DSC1.ARW", 1, d),
        jpg("C:/a/DSC1.JPG", 2, d),
        file("C:/a/DSC1.JPG.xmp", 3),
        file("C:/a/DSC1.MOV", 4),
    ];
    let p = plan(&an);
    assert_eq!(excluded(&p, "C:/a/DSC1.JPG").0, ExclusionReason::RawTwin);
    assert_eq!(
        excluded(&p, "C:/a/DSC1.JPG.xmp"),
        (ExclusionReason::CompanionOfExcluded, Some("C:/a/DSC1.JPG".into()), None)
    );
    assert!(matches!(entry(&p, "C:/a/DSC1.MOV").action, PlanAction::Import { .. }));
    assert!(!is_clone_reason(ExclusionReason::CompanionOfExcluded));
}

#[test]
fn a_video_without_date_is_never_a_live_photo() {
    let d = d0();
    let photo = exif(file("C:/i/IMG_1.HEIC", 1), d, Some("Apple"), Some("iPhone 12"));
    // Con fecha a 2 s: Live Photo (compañero).
    let live = video_time(file("C:/i/IMG_1.MOV", 2), dt(2019, 3, 12, 18, 42, 9), TimeOrigin::AppleCreationDate);
    let p = plan(&[photo.clone(), live]);
    assert!(matches!(entry(&p, "C:/i/IMG_1.MOV").action, PlanAction::Companion { kind: CompanionKind::LiveVideo, .. }));
    // Sin fecha: video independiente.
    let p = plan(&[photo.clone(), file("C:/i/IMG_1.MOV", 2)]);
    assert!(matches!(entry(&p, "C:/i/IMG_1.MOV").action, PlanAction::Import { .. }));
    // La foto sin fecha y el video con fecha: tampoco.
    let p = plan(&[file("C:/i/IMG_1.HEIC", 1), video_time(file("C:/i/IMG_1.MOV", 2), d, TimeOrigin::AppleCreationDate)]);
    assert!(matches!(entry(&p, "C:/i/IMG_1.MOV").action, PlanAction::Import { .. }));
}

#[test]
fn only_jpg_policy_discards_the_raw_with_its_own_truthful_reason() {
    // Hallazgo 5: el RAW descartado no puede quedar como "JPG gemelo".
    let d = d0();
    let mut ctx = Ctx::new();
    ctx.decisions.policy = RetentionPolicy {
        priority: vec![VersionKind::CameraJpeg, VersionKind::Export, VersionKind::Raw, VersionKind::Resized],
        ..RetentionPolicy::default()
    };
    let p = ctx.build(&[raw("C:/a/DSC1.ARW", 1, d), jpg("C:/a/DSC1.JPG", 2, d)]);
    assert_eq!(excluded(&p, "C:/a/DSC1.ARW"), (ExclusionReason::RawDiscarded, Some("C:/a/DSC1.JPG".into()), None));
    assert!(matches!(entry(&p, "C:/a/DSC1.JPG").action, PlanAction::Import { .. }));
    assert_eq!(p.summary.raw_discarded, 1);
    assert_eq!(p.summary.raw_twins, 0);
    assert!(is_clone_reason(ExclusionReason::RawDiscarded));
}
