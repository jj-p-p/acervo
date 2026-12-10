//! Regressions from the independent review (findings 3, 4, 5 and 6) on the plan.

use super::*;

#[test]
fn companions_of_a_raw_twin_never_inherit_its_clone_class() {
    // Finding 3: DSC1.JPG is a twin; its .xmp is left out with its own reason and the .MOV without a
    // readable date is not a Live Photo: it is imported as an independent video.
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
    // With a date 2 s apart: Live Photo (companion).
    let live = video_time(file("C:/i/IMG_1.MOV", 2), dt(2019, 3, 12, 18, 42, 9), TimeOrigin::AppleCreationDate);
    let p = plan(&[photo.clone(), live]);
    assert!(matches!(entry(&p, "C:/i/IMG_1.MOV").action, PlanAction::Companion { kind: CompanionKind::LiveVideo, .. }));
    // Without a date: independent video.
    let p = plan(&[photo.clone(), file("C:/i/IMG_1.MOV", 2)]);
    assert!(matches!(entry(&p, "C:/i/IMG_1.MOV").action, PlanAction::Import { .. }));
    // The photo without a date and the video with a date: neither.
    let p = plan(&[file("C:/i/IMG_1.HEIC", 1), video_time(file("C:/i/IMG_1.MOV", 2), d, TimeOrigin::AppleCreationDate)]);
    assert!(matches!(entry(&p, "C:/i/IMG_1.MOV").action, PlanAction::Import { .. }));
}

#[test]
fn only_jpg_policy_discards_the_raw_with_its_own_truthful_reason() {
    // Finding 5: the discarded RAW cannot be left as "JPG gemelo".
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

#[test]
fn a_burst_frame_jpg_is_never_an_export_of_another_frames_raw() {
    // Finding 4: burst without subsecond; DSC0002 survives only as a JPG.
    let d = d0();
    let p = plan(&[raw("C:/a/DSC0001.ARW", 1, d), jpg("C:/a/DSC0001.JPG", 2, d), jpg("C:/a/DSC0002.JPG", 3, d)]);
    assert_eq!(excluded(&p, "C:/a/DSC0001.JPG").0, ExclusionReason::RawTwin);
    assert!(matches!(entry(&p, "C:/a/DSC0002.JPG").action, PlanAction::Import { .. }));
    // Also if the camera JPG is smaller (JPG size configured in the camera).
    let small = {
        let mut a = jpg("C:/a/DSC0003.JPG", 4, d);
        let m = a.meta.as_mut().unwrap();
        m.width = Some(3008);
        m.height = Some(2000);
        a
    };
    let mut big_raw = raw("C:/a/DSC0001.ARW", 1, d);
    big_raw.meta.as_mut().unwrap().width = Some(6000);
    big_raw.meta.as_mut().unwrap().height = Some(4000);
    let p = plan(&[big_raw, small]);
    assert!(matches!(entry(&p, "C:/a/DSC0003.JPG").action, PlanAction::Import { .. }));
}

#[test]
fn an_edited_export_of_the_raw_is_still_an_export() {
    // The fix must not turn off the rule: a JPG with editor Software is still an export.
    let d = d0();
    let mut lr = jpg("C:/lr/DSC0001-Edit.jpg", 2, d);
    lr.meta.as_mut().unwrap().software = Some("Adobe Photoshop Lightroom Classic 13.0".into());
    let p = plan(&[raw("C:/a/DSC0001.ARW", 1, d), lr]);
    assert_eq!(excluded(&p, "C:/lr/DSC0001-Edit.jpg").0, ExclusionReason::Export);
}

#[test]
fn resized_needs_a_closer_match_when_the_master_has_a_capture_date() {
    // Finding 6. Master with EXIF: distance 3 yes, 4 no.
    let master = |p: &str| {
        let mut a = jpg(p, 1, d0());
        let m = a.meta.as_mut().unwrap();
        m.width = Some(6000);
        m.height = Some(4000);
        a
    };
    let wa = |h: u64| {
        let mut a = visual(file("C:/wa/IMG-WA0001.jpg", 9), h, 6000, 4000);
        let m = a.meta.as_mut().unwrap();
        m.width = Some(1600);
        m.height = Some(1067);
        a
    };
    let base = H ^ 0b1111;
    let p = plan(&[master("C:/c/DSC1.JPG"), wa(base ^ 0b111)]);
    assert_eq!(excluded(&p, "C:/wa/IMG-WA0001.jpg").0, ExclusionReason::Resized);
    let p = plan(&[master("C:/c/DSC1.JPG"), wa(base ^ 0b1111)]);
    assert!(matches!(entry(&p, "C:/wa/IMG-WA0001.jpg").action, PlanAction::Import { .. }));
    // Master without EXIF date: the threshold of 6 is kept.
    let undated = |p: &str| {
        let mut a = visual(file(p, 1), base, 6000, 4000);
        let m = a.meta.as_mut().unwrap();
        m.width = Some(6000);
        m.height = Some(4000);
        a
    };
    let p = plan(&[undated("C:/c/foto.jpg"), wa(base ^ 0b11_1111)]);
    assert_eq!(excluded(&p, "C:/wa/IMG-WA0001.jpg").0, ExclusionReason::Resized);
    let p = plan(&[undated("C:/c/foto.jpg"), wa(base ^ 0b111_1111)]);
    assert!(matches!(entry(&p, "C:/wa/IMG-WA0001.jpg").action, PlanAction::Import { .. }));
}

// ------------------------------------------------------------------ biblioteca existente (A y B)

/// RAW of shot `d0` that is already in the library as master of family `family`.
fn library_raw(item: i64, family: Option<i64>) -> LibraryFile {
    let mut f = LibraryFile::basic(item, "2019/03/2019-03-12 18.42.07.arw", 5000, Hash32([200; 32]));
    f.original_name = "DSC1.ARW".into();
    f.kind = Some(MediaKind::Raw);
    f.format = Some(Format::Raw(RawKind::TiffBased));
    f.category = Some(Category::Dated);
    f.capture = Some(d0());
    f.date_source = Some(DateSource::Exif);
    f.exif_capture = Some((d0(), None));
    f.make = Some("SONY".into());
    f.model = Some("ILCE-6000".into());
    f.dhash = Some(H);
    f.thumb_dims = Some((4000, 6000));
    f.family_id = family;
    f.is_master = true;
    f
}

fn with_library(files: Vec<LibraryFile>) -> Ctx {
    let mut ctx = Ctx::new();
    for f in &files {
        ctx.library.taken_stems.insert(crate::db::rel_stem(&f.rel_path).to_lowercase());
    }
    ctx.library.files = files;
    ctx
}

fn keep_all() -> RetentionPolicy {
    RetentionPolicy {
        raw: KeepRule::Always,
        camera_jpeg: KeepRule::Always,
        export: KeepRule::Always,
        resized: KeepRule::Always,
        max_extras: None,
        ..RetentionPolicy::default()
    }
}

#[test]
fn a_twin_of_a_raw_already_in_the_library_is_detected_later() {
    let ctx = with_library(vec![library_raw(7, None)]);
    let p = ctx.build(&[jpg("C:/n/DSC1.JPG", 2, d0())]);
    assert_eq!(excluded(&p, "C:/n/DSC1.JPG"), (ExclusionReason::RawTwin, None, Some(7)));
    // Another shot with the same name but another date is not a twin.
    let p = ctx.build(&[jpg("C:/n/DSC1.JPG", 2, dt(2020, 1, 1, 0, 0, 0))]);
    assert!(matches!(entry(&p, "C:/n/DSC1.JPG").action, PlanAction::Import { .. }));
}

#[test]
fn a_kept_new_version_joins_the_library_family_with_the_next_free_label() {
    let mut extra = library_raw(8, Some(3));
    extra.rel_path = "2019/03/2019-03-12 18.42.07 (jpg).jpg".into();
    extra.kind = Some(MediaKind::Image);
    extra.is_master = false;
    extra.version_kind = Some(VersionKind::CameraJpeg);
    let mut ctx = with_library(vec![library_raw(7, Some(3)), extra]);
    ctx.decisions.policy = keep_all();
    let p = ctx.build(&[jpg("C:/n/DSC1.JPG", 2, d0())]);
    assert_eq!(dest(&p, "C:/n/DSC1.JPG"), "2019/03/2019-03-12 18.42.07 (jpg 2).jpg");
    let f = entry(&p, "C:/n/DSC1.JPG").family.expect("se une a la familia");
    assert_eq!(f.library_item, Some(7));
    assert!(!f.master);
}

#[test]
fn library_versions_count_against_max_extras() {
    // The family already has an extra version in the library and the policy allows one.
    let mut extra = library_raw(8, Some(3));
    extra.rel_path = "2019/03/2019-03-12 18.42.07 (jpg).jpg".into();
    extra.is_master = false;
    let mut ctx = with_library(vec![library_raw(7, Some(3)), extra]);
    ctx.decisions.policy = RetentionPolicy {
        raw: KeepRule::AsExtra,
        camera_jpeg: KeepRule::AsExtra,
        export: KeepRule::AsExtra,
        resized: KeepRule::AsExtra,
        max_extras: Some(1),
        ..RetentionPolicy::default()
    };
    let p = ctx.build(&[jpg("C:/n/DSC1.JPG", 2, d0())]);
    assert_eq!(excluded(&p, "C:/n/DSC1.JPG").0, ExclusionReason::RawTwin);
}

#[test]
fn only_library_masters_anchor_families() {
    // An extra version in the library (not a master) is not an anchor: a new JPG of the same
    // shot is compared with the RAW master, not with it.
    let mut extra = library_raw(8, Some(3));
    extra.rel_path = "2019/03/2019-03-12 18.42.07 (export).jpg".into();
    extra.original_name = "DSC1-Edit.jpg".into();
    extra.kind = Some(MediaKind::Image);
    extra.format = Some(Format::Jpeg);
    extra.software = Some("Adobe Photoshop Lightroom Classic 13.0".into());
    extra.is_master = false;
    let ctx = with_library(vec![extra.clone(), library_raw(7, Some(3))]);
    let p = ctx.build(&[jpg("C:/n/DSC1.JPG", 2, d0())]);
    assert_eq!(excluded(&p, "C:/n/DSC1.JPG"), (ExclusionReason::RawTwin, None, Some(7)));
    // Without the master in the index, the extra version alone anchors nothing.
    let ctx = with_library(vec![extra]);
    let p = ctx.build(&[jpg("C:/n/DSC1.JPG", 2, d0())]);
    assert!(matches!(entry(&p, "C:/n/DSC1.JPG").action, PlanAction::Import { .. }));
}
