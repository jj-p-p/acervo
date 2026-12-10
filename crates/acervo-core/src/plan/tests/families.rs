//! Tests of families and retention policy (ADR-0015, ADR-0016).

use super::*;

fn px(mut a: Analyzed, w: u32, h: u32) -> Analyzed {
    let m = a.meta.as_mut().unwrap();
    m.width = Some(w);
    m.height = Some(h);
    a
}

fn sw(mut a: Analyzed, s: &str) -> Analyzed {
    a.meta.as_mut().unwrap().software = Some(s.into());
    a
}

const CAM: &str = "ILCE-6000 v3.20";
const RAW: &str = "C:/card/DSC01234.ARW";
const JPG: &str = "C:/card/DSC01234.JPG";
const LR: &str = "C:/lr/DSC01234-Edit.jpg";
const PS: &str = "C:/ps/copia web.jpg";
const S: &str = "2019/03/2019-03-12 18.42.07";

/// The family of the user's example: a RAW, its twin JPG, an export of the RAW (Lightroom, at
/// full resolution) and an export of the JPG (Photoshop, reduced for the web).
fn family() -> Vec<Analyzed> {
    vec![
        sw(px(raw(RAW, 1, d0()), 6024, 4024), CAM),
        sw(px(jpg(JPG, 2, d0()), 6000, 4000), CAM),
        sw(px(visual(jpg(LR, 3, d0()), H ^ 0b111, 6000, 4000), 6000, 4000), "Adobe Photoshop Lightroom Classic 12.0 (Windows)"),
        sw(px(visual(jpg(PS, 4, d0()), H ^ 0b11, 2048, 1365), 2048, 1365), "Adobe Photoshop 25.0 (Windows)"),
    ]
}

use KeepRule::{AsExtra, Always, Never};
use VersionKind::{CameraJpeg, Export as Exp, Raw, Resized as Res};

fn policy(priority: [VersionKind; 4], rules: [KeepRule; 4], max_extras: Option<u32>) -> RetentionPolicy {
    RetentionPolicy {
        priority: priority.to_vec(),
        raw: rules[0],
        camera_jpeg: rules[1],
        export: rules[2],
        resized: rules[3],
        max_extras,
    }
}

const STD: [VersionKind; 4] = [Raw, CameraJpeg, Exp, Res];

fn only_best() -> RetentionPolicy {
    policy(STD, [Never; 4], Some(0))
}
fn raw_plus_jpg() -> RetentionPolicy {
    policy(STD, [Always, Always, Never, Never], None)
}
fn best_plus_one() -> RetentionPolicy {
    policy(STD, [AsExtra; 4], Some(1))
}
fn only_jpg() -> RetentionPolicy {
    policy([CameraJpeg, Exp, Raw, Res], [Never; 4], Some(0))
}
fn everything() -> RetentionPolicy {
    policy(STD, [Always; 4], None)
}

fn run_with(an: &[Analyzed], f: impl FnOnce(&mut PlanDecisions)) -> Plan {
    let mut c = Ctx::new();
    f(&mut c.decisions);
    c.build(an)
}

fn run(p: RetentionPolicy) -> Plan {
    run_with(&family(), |d| d.policy = p)
}

/// Destination if it enters, or "class -> keeper" if it stays as a clone.
fn outcome(p: &Plan, src: &str) -> String {
    match &entry(p, src).action {
        PlanAction::Import { dest_rel, .. } => dest_rel.clone(),
        PlanAction::Exclude { reason, keeper, .. } => {
            format!("{reason:?} -> {}", keeper.map(|k| p.entries[k].source.to_string_lossy().into_owned()).unwrap_or_default())
        }
        a => panic!("{a:?}"),
    }
}

fn outcomes(p: &Plan) -> [String; 4] {
    [outcome(p, RAW), outcome(p, JPG), outcome(p, LR), outcome(p, PS)]
}

#[test]
fn preset_only_the_best() {
    let p = run(only_best());
    assert_eq!(
        outcomes(&p),
        [format!("{S}.arw"), format!("RawTwin -> {RAW}"), format!("Export -> {RAW}"), format!("Export -> {RAW}")]
    );
    assert_eq!(p.summary.raw_twins, 1);
    assert_eq!(p.summary.exports, 2);
    let clone_bytes: u64 = family()[1..].iter().map(|a| a.file.size).sum();
    assert_eq!(p.summary.clone_bytes, clone_bytes);
    // The default policy is this same one.
    assert_eq!(outcomes(&run(RetentionPolicy::default())), outcomes(&p));
}

#[test]
fn preset_raw_plus_camera_jpeg() {
    assert_eq!(
        outcomes(&run(raw_plus_jpg())),
        [format!("{S}.arw"), format!("{S} (jpg).jpg"), format!("Export -> {RAW}"), format!("Export -> {RAW}")]
    );
}

#[test]
fn preset_best_plus_one() {
    assert_eq!(
        outcomes(&run(best_plus_one())),
        [format!("{S}.arw"), format!("{S} (jpg).jpg"), format!("Export -> {RAW}"), format!("Export -> {RAW}")]
    );
}

#[test]
fn preset_only_jpg_makes_the_raw_a_clone_of_the_jpg() {
    assert_eq!(
        outcomes(&run(only_jpg())),
        [format!("RawDiscarded -> {JPG}"), format!("{S}.jpg"), format!("Export -> {JPG}"), format!("Export -> {JPG}")]
    );
}

#[test]
fn preset_every_version() {
    assert_eq!(
        outcomes(&run(everything())),
        [format!("{S}.arw"), format!("{S} (jpg).jpg"), format!("{S} (export).jpg"), format!("{S} (export 2).jpg")]
    );
}

#[test]
fn only_jpg_without_a_jpg_keeps_the_raw() {
    // Without a camera JPG or export, the RAW goes before the reduced one in priority.
    let wa = visual(px(file("C:/wa/IMG-20190312-WA0001.jpg", 9), 1600, 1068), H ^ 0b1, 1600, 1068);
    let an = vec![sw(px(raw(RAW, 1, d0()), 6024, 4024), CAM), wa];
    let p = run_with(&an, |d| d.policy = only_jpg());
    assert_eq!(outcome(&p, RAW), format!("{S}.arw"));
    assert_eq!(outcome(&p, "C:/wa/IMG-20190312-WA0001.jpg"), format!("Resized -> {RAW}"));
    // A RAW without a family always enters.
    let p = run_with(&an[..1], |d| d.policy = only_jpg());
    assert_eq!(outcome(&p, RAW), format!("{S}.arw"));
    assert!(entry(&p, RAW).family.is_none());
}

#[test]
fn max_extras_counts_the_always_versions() {
    let mk = |max| policy(STD, [Always, Always, AsExtra, Never], max);
    let o = outcomes(&run(mk(Some(1))));
    assert_eq!(o[1], format!("{S} (jpg).jpg"));
    assert_eq!(o[2], format!("Export -> {RAW}"));
    let o = outcomes(&run(mk(Some(2))));
    assert_eq!(o[2], format!("{S} (export).jpg"), "el export de más calidad primero");
    assert_eq!(o[3], format!("Export -> {RAW}"));
    let o = outcomes(&run(mk(None)));
    assert_eq!(o[3], format!("{S} (export 2).jpg"));
    // `always` is respected even if it exceeds the quota.
    let o = outcomes(&run(policy(STD, [Always; 4], Some(0))));
    assert_eq!(o[3], format!("{S} (export 2).jpg"));
}

#[test]
fn force_clone_never_leaves_a_family_without_versions() {
    let p = run_with(&family(), |d| {
        d.force_clone.insert(0);
    });
    assert_eq!(outcome(&p, RAW), format!("{S}.arw"));
    // If there is another kept version, the forced clone is respected and it becomes the master.
    let p = run_with(&family(), |d| {
        d.policy = raw_plus_jpg();
        d.force_clone.insert(0);
    });
    assert_eq!(outcomes(&p), [format!("RawDiscarded -> {JPG}"), format!("{S}.jpg"), format!("Export -> {JPG}"), format!("Export -> {JPG}")]);
}

#[test]
fn force_keep_and_forced_master_override_the_policy() {
    let p = run_with(&family(), |d| {
        d.force_keep.insert(3);
    });
    assert_eq!(outcome(&p, PS), format!("{S} (export).jpg"));
    assert_eq!(outcome(&p, LR), format!("Export -> {RAW}"));
    let p = run_with(&family(), |d| {
        d.forced_masters.insert(2);
    });
    assert_eq!(outcomes(&p), [format!("RawDiscarded -> {LR}"), format!("RawTwin -> {LR}"), format!("{S}.jpg"), format!("Export -> {LR}")]);
}

#[test]
fn invalid_policy_falls_back_to_the_default() {
    let bad = policy([Raw, Raw, Exp, Res], [Always; 4], None);
    assert!(!bad.is_valid());
    assert_eq!(outcomes(&run(bad)), outcomes(&run(only_best())));
    let short = RetentionPolicy { priority: vec![Raw], ..everything() };
    assert_eq!(outcomes(&run(short)), outcomes(&run(only_best())));
}

#[test]
fn family_refs_and_families_api() {
    let an = family();
    let p = run_with(&an, |d| d.policy = raw_plus_jpg());
    let refs: Vec<Option<FamilyRef>> = [RAW, JPG, LR, PS].iter().map(|s| entry(&p, s).family).collect();
    assert_eq!(
        refs,
        vec![
            Some(FamilyRef { id: 1, kind: Raw, master: true, library_item: None }),
            Some(FamilyRef { id: 1, kind: CameraJpeg, master: false, library_item: None }),
            Some(FamilyRef { id: 1, kind: Exp, master: false, library_item: None }),
            Some(FamilyRef { id: 1, kind: Exp, master: false, library_item: None }),
        ]
    );
    let mut d = PlanDecisions { policy: raw_plus_jpg(), ..Default::default() };
    d.force_keep.insert(3);
    let p = Ctx { decisions: d.clone(), ..Ctx::new() }.build(&an);
    let fams = families(&p, &an, &d);
    assert_eq!(fams.len(), 1);
    let m = &fams[0].members;
    assert_eq!(m.len(), 4);
    assert_eq!((m[0].index, m[0].master, m[0].kept, m[0].reason), (0, true, true, None));
    let by_index = |i: usize| m.iter().find(|x| x.index == i).unwrap();
    assert_eq!((by_index(1).kind, by_index(1).kept, by_index(1).manual), (CameraJpeg, true, false));
    assert_eq!((by_index(2).kept, by_index(2).reason), (false, Some(ExclusionReason::Export)));
    assert_eq!((by_index(3).kept, by_index(3).manual), (true, true));
}

#[test]
fn identical_copies_of_members_are_duplicates_and_belong_to_the_family() {
    let mut an = family();
    an.push(sw(px(jpg("D:/respaldo/DSC01234.JPG", 2, d0()), 6000, 4000), CAM));
    an.push(sw(px(raw("D:/respaldo/DSC01234.ARW", 1, d0()), 6024, 4024), CAM));
    let p = run_with(&an, |d| d.policy = raw_plus_jpg());
    assert_eq!(outcome(&p, "D:/respaldo/DSC01234.ARW"), format!("Duplicate -> {RAW}"));
    assert_eq!(outcome(&p, "D:/respaldo/DSC01234.JPG"), format!("Duplicate -> {JPG}"));
    assert_eq!(entry(&p, "D:/respaldo/DSC01234.JPG").family.unwrap().kind, CameraJpeg);
    // Copy of a clone: it inherits the clone's class and points to the master.
    let p = run_with(&an, |d| d.policy = only_best());
    assert_eq!(outcome(&p, "D:/respaldo/DSC01234.JPG"), format!("RawTwin -> {RAW}"));
}

#[test]
fn burst_of_three_camera_originals_has_no_clones() {
    let shot = |path: &str, c: u32, h: u64| sw(px(visual(exif(file(path, c), d0(), Some("SONY"), Some("ILCE-6000")), h, 6000, 4000), 6000, 4000), CAM);
    let an = vec![shot("C:/b/DSC1.JPG", 1, H), shot("C:/b/DSC2.JPG", 2, H ^ 1), shot("C:/b/DSC3.JPG", 3, H ^ 2)];
    let p = plan(&an);
    for s in ["C:/b/DSC1.JPG", "C:/b/DSC2.JPG", "C:/b/DSC3.JPG"] {
        assert!(matches!(entry(&p, s).action, PlanAction::Import { .. }), "{s}");
        assert!(entry(&p, s).family.is_none());
    }
}

#[test]
fn whatsapp_copy_of_a_large_jpg_is_resized() {
    let master = sw(px(visual(exif(file("C:/cam/DSC9.JPG", 1), d0(), Some("SONY"), Some("ILCE-6000")), H, 6000, 4000), 6000, 4000), CAM);
    let wa = px(visual(file("C:/wa/IMG-20190312-WA0007.jpg", 2), H ^ 0b111, 1600, 1067), 1600, 1067);
    let p = plan(&[master, wa]);
    assert_eq!(outcome(&p, "C:/wa/IMG-20190312-WA0007.jpg"), "Resized -> C:/cam/DSC9.JPG");
    assert_eq!(p.summary.resized, 1);
    // Same resolution: it is not reduced.
    let master = sw(px(visual(exif(file("C:/cam/DSC9.JPG", 1), d0(), Some("SONY"), Some("ILCE-6000")), H, 6000, 4000), 6000, 4000), CAM);
    let same = px(visual(file("C:/wa/x.jpg", 2), H ^ 0b111, 6000, 4000), 6000, 4000);
    assert!(matches!(entry(&plan(&[master, same]), "C:/wa/x.jpg").action, PlanAction::Import { .. }));
}

#[test]
fn whatsapp_copy_of_a_burst_frame_matches_two_masters_and_is_kept() {
    let shot = |path: &str, c: u32, h: u64| sw(px(visual(exif(file(path, c), d0(), Some("SONY"), Some("ILCE-6000")), h, 6000, 4000), 6000, 4000), CAM);
    let wa = px(visual(file("C:/wa/IMG-WA0001.jpg", 9), H ^ 0b10, 1600, 1067), 1600, 1067);
    let p = plan(&[shot("C:/b/DSC1.JPG", 1, H), shot("C:/b/DSC2.JPG", 2, H ^ 1), wa]);
    assert!(matches!(entry(&p, "C:/wa/IMG-WA0001.jpg").action, PlanAction::Import { .. }));
}

#[test]
fn companion_of_a_clone_stays_out_and_is_never_a_clone() {
    let mut an = family();
    an.push(file("C:/lr/DSC01234-Edit.xmp", 50));
    let p = plan(&an);
    // Review, finding 3: it stays in place with its own reason (points to its primary).
    assert_eq!(outcome(&p, "C:/lr/DSC01234-Edit.xmp"), format!("CompanionOfExcluded -> {LR}"));
    let p = run_with(&an, |d| d.policy = everything());
    assert_eq!(dest(&p, "C:/lr/DSC01234-Edit.xmp"), format!("{S} (export).xmp"));
}

#[test]
fn near_groups_drop_family_clones() {
    let mut c = Ctx::new();
    c.near = vec![NearGroup { id: 7, members: vec![1, 2] }, NearGroup { id: 8, members: vec![0, 3] }];
    let p = c.build(&family());
    assert!(p.near_groups.is_empty());
    assert_eq!(p.summary.near_groups, 0);
}

#[test]
fn families_are_independent_of_input_order() {
    for pol in [only_best(), raw_plus_jpg(), only_jpg(), everything()] {
        let an = family();
        let mut rev = an.clone();
        rev.reverse();
        let a = run_with(&an, |d| d.policy = pol.clone());
        let b = run_with(&rev, |d| d.policy = pol.clone());
        assert_eq!(outcomes(&a), outcomes(&b));
        let fams = |p: &Plan| -> Vec<(PathBuf, Option<FamilyRef>)> { p.entries.iter().map(|e| (e.source.clone(), e.family)).collect() };
        assert_eq!(fams(&a), fams(&b));
    }
}

fn cam_jpg(path: &str, c: u32, h: u64, w: u32, hh: u32) -> Analyzed {
    sw(px(visual(exif(file(path, c), d0(), Some("SONY"), Some("ILCE-6000")), h, w, hh), w, hh), CAM)
}

#[test]
fn export_and_resized_distance_bounds() {
    let m = || cam_jpg("C:/cam/A.JPG", 1, H, 6000, 4000);
    let exp = |h: u64| sw(px(visual(exif(file("C:/e/x.jpg", 2), d0(), Some("SONY"), Some("ILCE-6000")), h, 3000, 2000), 3000, 2000), "GIMP 2.10");
    assert_eq!(outcome(&plan(&[m(), exp(H ^ 0xFFF)]), "C:/e/x.jpg"), "Export -> C:/cam/A.JPG");
    assert!(matches!(entry(&plan(&[m(), exp(H ^ 0x1FFF)]), "C:/e/x.jpg").action, PlanAction::Import { .. }));
    let wa = |h: u64| px(visual(file("C:/wa/y.jpg", 3), h, 1600, 1067), 1600, 1067);
    // The master has an EXIF date: the rescaled threshold is 3 (review, finding 6).
    assert_eq!(outcome(&plan(&[m(), wa(H ^ 0x7)]), "C:/wa/y.jpg"), "Resized -> C:/cam/A.JPG");
    assert!(matches!(entry(&plan(&[m(), wa(H ^ 0xF)]), "C:/wa/y.jpg").action, PlanAction::Import { .. }));
}

#[test]
fn two_edits_without_a_camera_original_are_not_clones_of_each_other() {
    let ed = |path: &str, c: u32, s: &str| sw(px(visual(exif(file(path, c), d0(), Some("SONY"), Some("ILCE-6000")), H, 6000, 4000), 6000, 4000), s);
    let p = plan(&[ed("C:/a/x.jpg", 1, "Adobe Lightroom"), ed("C:/b/y.jpg", 2, "Snapseed 2.0")]);
    assert!(matches!(entry(&p, "C:/a/x.jpg").action, PlanAction::Import { .. }));
    assert!(matches!(entry(&p, "C:/b/y.jpg").action, PlanAction::Import { .. }));
}

#[test]
fn missing_camera_alone_makes_a_copy_derived() {
    let m = cam_jpg("C:/cam/A.JPG", 1, H, 6000, 4000);
    let mut c = cam_jpg("C:/x/B.JPG", 2, H ^ 1, 6000, 4000);
    let meta = c.meta.as_mut().unwrap();
    meta.make = None;
    meta.model = None;
    meta.software = None;
    assert_eq!(outcome(&plan(&[m, c]), "C:/x/B.JPG"), "Export -> C:/cam/A.JPG");
}

#[test]
fn heic_original_is_not_derived_from_a_jpg_of_the_same_camera() {
    let j = cam_jpg("C:/cam/A.JPG", 1, H, 6000, 4000);
    let mut h = cam_jpg("C:/cam/A2.HEIC", 2, H ^ 1, 6000, 4000);
    h.meta.as_mut().unwrap().format = Format::Heif;
    h.file.size = 10;
    let p = plan(&[j, h]);
    assert!(matches!(entry(&p, "C:/cam/A2.HEIC").action, PlanAction::Import { .. }));
}

#[test]
fn smaller_copy_with_another_capture_time_is_not_resized() {
    let m = cam_jpg("C:/cam/A.JPG", 1, H, 6000, 4000);
    let other = px(visual(exif(file("C:/x/B.jpg", 2), dt(2020, 1, 1, 0, 0, 0), None, None), H ^ 1, 1600, 1067), 1600, 1067);
    assert!(matches!(entry(&plan(&[m, other]), "C:/x/B.jpg").action, PlanAction::Import { .. }));
}

#[test]
fn rotated_copy_of_a_jpg_master_is_not_resized() {
    let m = cam_jpg("C:/cam/A.JPG", 1, H, 6000, 4000);
    let rot = px(visual(file("C:/x/B.jpg", 2), H ^ 1, 1067, 1600), 1067, 1600);
    assert!(matches!(entry(&plan(&[m, rot]), "C:/x/B.jpg").action, PlanAction::Import { .. }));
}

#[test]
fn raw_anchors_the_family_even_without_known_pixels() {
    let r = sw(raw(RAW, 1, d0()), CAM);
    let j = sw(px(jpg(JPG, 2, d0()), 6000, 4000), CAM);
    let p = plan(&[r, j]);
    assert_eq!(outcome(&p, JPG), format!("RawTwin -> {RAW}"));
}

#[test]
fn only_the_family_master_entry_is_flagged_master() {
    let mut an = family();
    an.push(sw(px(raw("D:/respaldo/DSC01234.ARW", 1, d0()), 6024, 4024), CAM));
    let p = plan(&an);
    assert!(entry(&p, RAW).family.unwrap().master);
    assert!(!entry(&p, "D:/respaldo/DSC01234.ARW").family.unwrap().master);
    assert_eq!(entry(&p, "D:/respaldo/DSC01234.ARW").family.unwrap().kind, Raw);
}

/// Parity with the interface: the same cases that `src/lib/retention.test.ts` evaluates with the
/// TypeScript replica of the ADR-0016 rule. If one of the two implementations changes and
/// the other does not, one of the two tests fails.
#[test]
fn retention_matches_the_interface_cases() {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Case {
        name: String,
        policy: RetentionPolicy,
        forced_master: Option<usize>,
        master: usize,
        kept: Vec<usize>,
    }
    let cases: Vec<Case> = serde_json::from_str(include_str!("../../../../../src/lib/retention-cases.json")).unwrap();
    assert!(cases.len() >= 10);
    // Same order as EXAMPLE_FAMILY: 0 RAW, 1 JPG, 2 export of the RAW, 3 export of the JPG.
    let srcs = [RAW, JPG, LR, PS];
    for c in cases {
        let p = run_with(&family(), |d| {
            d.policy = c.policy.clone();
            if let Some(m) = c.forced_master {
                d.forced_masters.insert(m);
            }
        });
        let kept: Vec<usize> =
            (0..4).filter(|&i| matches!(entry(&p, srcs[i]).action, PlanAction::Import { .. })).collect();
        assert_eq!(kept, c.kept, "{}", c.name);
        let master = (0..4).find(|&i| entry(&p, srcs[i]).family.is_some_and(|f| f.master));
        assert_eq!(master, Some(c.master), "{}", c.name);
    }
}
