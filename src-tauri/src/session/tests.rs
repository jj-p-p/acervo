//! Tests of the import session: sections, folders and user decisions.

use super::*;
use acervo_core::model::{FileClass, Hash32, KeepRule, MediaKind, NearGroup, SourceFile, VersionKind};
use acervo_meta::TimeOrigin;
use acervo_meta::{Format, MediaMeta, RawKind, Timestamp};

const NOW: i64 = 1_800_000_000;

fn dt(y: i32, mo: u8, d: u8, h: u8, mi: u8, s: u8) -> DateTime {
    DateTime::new(y, mo, d, h, mi, s).unwrap()
}

fn file(path: &str, content: u32) -> Analyzed {
    let p = PathBuf::from(path);
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let class = acervo_core::scan::classify(&ext);
    let format = match class {
        FileClass::Media(MediaKind::Raw) => Some(Format::Raw(RawKind::TiffBased)),
        FileClass::Media(MediaKind::Video) => Some(Format::Mp4),
        FileClass::Media(MediaKind::Image) => Some(Format::Jpeg),
        _ => None,
    };
    Analyzed {
        file: SourceFile { path: p, size: 1000 + content as u64, mtime: Some(NOW - 86_400), ext, class },
        hash: Hash32([content as u8; 32]),
        meta: format.map(MediaMeta::empty),
        meta_error: None,
        sidecar_time: None,
        dhash: None,
        thumb_dims: None,
        content_id: content,
    }
}

/// Sony camera photo with date, dHash and dimensions.
fn shot(path: &str, content: u32, d: DateTime, w: u32, h: u32) -> Analyzed {
    let mut a = file(path, content);
    let m = a.meta.as_mut().unwrap();
    m.capture = Some(Timestamp {
        dt: d,
        basis: acervo_meta::TimeBasis::Local,
        offset_minutes: None,
        subsec_ms: None,
        origin: TimeOrigin::ExifOriginal,
    });
    m.make = Some("SONY".into());
    m.model = Some("ILCE-6000".into());
    m.software = Some("ILCE-6000 v3.20".into());
    m.width = Some(w);
    m.height = Some(h);
    a.dhash = Some(0x0F0F_0F0F_0F0F_0F0F);
    a.thumb_dims = Some((320, 213));
    a
}

fn session(analyzed: Vec<Analyzed>, sources: &[&str]) -> ImportSession {
    let analysis = Analysis { analyzed, ..Default::default() };
    ImportSession::new(
        sources.iter().map(PathBuf::from).collect(),
        ImportMode::Move,
        analysis,
        LibraryIndex::default(),
        RetentionPolicy::default(),
        Box::new(|u| DateTime::from_unix(u - 3 * 3600)),
        NOW,
    )
}

fn sources_of(p: &Page<Vec<PlanRow>>) -> Vec<String> {
    p.rows.iter().map(|r| r.source.clone()).collect()
}

/// RAW + its twin JPG + a loose photo + an identical copy of the loose one + one without a date.
fn sample() -> ImportSession {
    let d = dt(2019, 3, 12, 18, 42, 7);
    session(
        vec![
            shot(r"D:\Fotos\DSC0001.ARW", 1, d, 6000, 4000),
            shot(r"D:\Fotos\DSC0001.JPG", 2, d, 6000, 4000),
            shot(r"D:\Fotos\viaje\DSC0002.JPG", 3, dt(2019, 3, 13, 9, 0, 0), 6000, 4000),
            shot(r"D:\Fotos\viaje\copia\otra.jpg", 3, dt(2019, 3, 13, 9, 0, 0), 6000, 4000),
            file(r"D:\Fotos\raro.jpg", 5),
        ],
        &[r"D:\Fotos"],
    )
}

#[test]
fn sections_partition_the_plan() {
    let s = sample();
    let all: u64 = ["import", "duplicates", "raw_twins", "exports", "resized", "undated", "screenshots", "companions", "excluded"]
        .iter()
        .map(|sec| s.rows(sec, 0, 100).unwrap().total)
        .sum();
    assert_eq!(all, s.plan.entries.len() as u64, "cada entrada cae en exactamente una sección");
    assert_eq!(sources_of(&s.rows("raw_twins", 0, 10).unwrap()), vec![r"D:\Fotos\DSC0001.JPG"]);
    let dups = s.rows("duplicates", 0, 10).unwrap();
    assert_eq!(dups.total, 1);
    assert_eq!(dups.rows[0].reason, Some(ExclusionReason::Duplicate));
    assert!(dups.rows[0].keeper.as_deref().unwrap().ends_with("DSC0002.JPG"), "{:?}", dups.rows[0].keeper);
    let undated = s.rows("undated", 0, 10).unwrap();
    assert_eq!(sources_of(&undated), vec![r"D:\Fotos\raro.jpg"]);
    assert!(undated.rows[0].suggestion.is_some(), "los sin fecha llevan la sugerencia de la fecha de modificación");
    let imports = s.rows("import", 0, 10).unwrap();
    assert!(imports.rows.iter().all(|r| r.dest.is_some() && r.capture.is_some() && r.date_source.is_some()));
    assert!(s.rows("nada", 0, 10).is_err());
}

#[test]
fn rows_paginate_and_errors_have_their_own_section() {
    let mut s = sample();
    let all = s.rows("import", 0, 100).unwrap();
    let page = s.rows("import", 1, 1).unwrap();
    assert_eq!(page.total, all.total);
    assert_eq!(page.rows, all.rows[1..2].to_vec());
    s.analysis.errors.push((PathBuf::from(r"D:\Fotos\roto.jpg"), "acceso denegado".into()));
    let e = s.rows("errors", 0, 10).unwrap();
    assert_eq!(e.total, 1);
    assert_eq!(e.rows[0].error.as_deref(), Some("acceso denegado"));
    assert_eq!(s.view(0).errors, 1);
}

#[test]
fn folders_count_media_below_each_folder_up_to_the_source() {
    let mut s = sample();
    let f = s.folders();
    let count = |p: &str| f.iter().find(|x| x.path == p).map(|x| x.count);
    assert_eq!(count(r"D:\Fotos"), Some(5));
    assert_eq!(count(r"D:\Fotos\viaje"), Some(2));
    assert_eq!(count(r"D:\Fotos\viaje\copia"), Some(1));
    assert_eq!(count(r"D:\"), None, "no sube más allá de la carpeta de origen");
    s.set_excluded_dirs(vec![PathBuf::from(r"D:\Fotos\viaje")]);
    let f = s.folders();
    assert!(f.iter().find(|x| x.path == r"D:\Fotos\viaje\copia").unwrap().excluded);
    assert!(!f.iter().find(|x| x.path == r"D:\Fotos").unwrap().excluded);
    assert_eq!(s.plan.summary.excluded_folder, 2);
}

#[test]
fn keeping_the_twin_and_the_invariant_of_at_least_one_version() {
    let mut s = sample();
    let fams = s.families(0, 10, None);
    assert_eq!(fams.total, 1);
    let fam = &fams.rows[0];
    let raw = fam.members.iter().find(|m| m.kind == VersionKind::Raw).unwrap();
    let jpg = fam.members.iter().find(|m| m.kind == VersionKind::CameraJpeg).unwrap();
    assert!(raw.master && raw.kept && !jpg.kept, "por defecto solo la mejor versión");
    let (ri, ji) = (raw.index, jpg.index);

    // Removing the only kept version is rejected and leaves everything as it was.
    let before = s.decisions.clone();
    assert!(s.set_member_kept(ri, Some(false)).is_err());
    assert_eq!(s.decisions, before);

    // Keeping the JPG by hand: it enters as an extra version and is marked as manual.
    s.set_member_kept(ji, Some(true)).unwrap();
    let fam = &s.families(0, 10, None).rows[0];
    let jpg = fam.members.iter().find(|m| m.index == ji).unwrap();
    assert!(jpg.kept && jpg.manual);
    // Now the RAW can be removed.
    s.set_member_kept(ri, Some(false)).unwrap();
    // Going back to the policy undoes the manual decision.
    s.set_member_kept(ri, None).unwrap();
    s.set_member_kept(ji, None).unwrap();
    assert_eq!(s.decisions.force_keep.len() + s.decisions.force_clone.len(), 0);
    assert!(s.set_member_kept(-1, Some(true)).is_err());
    assert!(s.set_member_kept(99, Some(true)).is_err());
}

#[test]
fn choosing_the_master_by_hand() {
    let mut s = sample();
    let fam = s.families(0, 10, None).rows[0].clone();
    let jpg = fam.members.iter().find(|m| m.kind == VersionKind::CameraJpeg).unwrap().index;
    s.set_master(fam.id, jpg).unwrap();
    let fam2 = &s.families(0, 10, None).rows[0];
    let m = fam2.members.iter().find(|m| m.master).unwrap();
    assert_eq!(m.index, jpg);
    assert!(s.set_master(fam.id, 4).is_err(), "la foto sin fecha no es de esta familia");
    assert!(s.set_master(999, jpg).is_err());
}

#[test]
fn retention_policy_changes_the_plan_and_rejects_invalid_ones() {
    let mut s = sample();
    let kept_before = s.plan.summary.to_import;
    let mut p = RetentionPolicy { camera_jpeg: KeepRule::Always, max_extras: None, ..Default::default() };
    s.set_retention(p.clone()).unwrap();
    assert_eq!(s.plan.summary.to_import, kept_before + 1, "RAW + JPG");
    assert_eq!(s.view(0).retention, p);
    p.priority.pop();
    assert!(s.set_retention(p).is_err());
    assert_eq!(s.plan.summary.to_import, kept_before + 1, "una política inválida no cambia nada");
}

#[test]
fn near_decisions_are_validated_per_group() {
    let d1 = dt(2020, 1, 1, 10, 0, 0);
    let d2 = dt(2020, 1, 1, 10, 0, 1);
    let mut s = {
        let a = vec![shot(r"D:\r\a.jpg", 1, d1, 6000, 4000), shot(r"D:\r\b.jpg", 2, d2, 6000, 4000), file(r"D:\r\c.jpg", 3)];
        let analysis = Analysis { analyzed: a, near_groups: vec![NearGroup { id: 7, members: vec![0, 1] }], ..Default::default() };
        ImportSession::new(
            vec![PathBuf::from(r"D:\r")],
            ImportMode::Copy,
            analysis,
            LibraryIndex::default(),
            RetentionPolicy::default(),
            Box::new(DateTime::from_unix),
            NOW,
        )
    };
    assert_eq!(s.near_groups().len(), 1);
    assert!(s.set_near_decision(7, &[2]).is_err(), "el 2 no es del grupo");
    assert!(s.set_near_decision(8, &[0]).is_err());
    s.set_near_decision(7, &[1]).unwrap();
    assert_eq!(s.plan.summary.near_discarded, 1);
    let g = &s.near_groups()[0];
    assert!(g.members.iter().find(|m| m.index == 1).unwrap().discarded);
    // It replaces the group's previous decision.
    s.set_near_decision(7, &[0]).unwrap();
    assert!(s.decisions.discard_near.contains(&0) && !s.decisions.discard_near.contains(&1));
    s.set_near_decision(7, &[]).unwrap();
    assert_eq!(s.plan.summary.near_discarded, 0);
}

#[test]
fn companions_of_an_excluded_file_and_discarded_raws_appear_under_excluded() {
    // The twin JPG's .xmp is left out with its own reason; with "Solo el JPG", the discarded
    // RAW too. Both must appear in "excluded" and the partition remain complete.
    let d = dt(2019, 3, 12, 18, 42, 7);
    let mut s = session(
        vec![
            shot(r"D:\Fotos\DSC0001.ARW", 1, d, 6000, 4000),
            shot(r"D:\Fotos\DSC0001.JPG", 2, d, 6000, 4000),
            file(r"D:\Fotos\DSC0001.JPG.xmp", 9),
        ],
        &[r"D:\Fotos"],
    );
    let all = |s: &ImportSession| -> u64 {
        ["import", "duplicates", "raw_twins", "exports", "resized", "undated", "screenshots", "companions", "excluded"]
            .iter()
            .map(|sec| s.rows(sec, 0, 100).unwrap().total)
            .sum()
    };
    assert_eq!(all(&s), s.plan.entries.len() as u64);
    let ex = s.rows("excluded", 0, 10).unwrap();
    assert_eq!(sources_of(&ex), vec![r"D:\Fotos\DSC0001.JPG.xmp"]);
    assert_eq!(ex.rows[0].reason, Some(ExclusionReason::CompanionOfExcluded));
    assert_eq!(s.plan.summary.companions_excluded, 1);

    s.set_retention(RetentionPolicy {
        priority: vec![VersionKind::CameraJpeg, VersionKind::Export, VersionKind::Raw, VersionKind::Resized],
        ..RetentionPolicy::default()
    })
    .unwrap();
    assert_eq!(all(&s), s.plan.entries.len() as u64);
    let ex = s.rows("excluded", 0, 10).unwrap();
    assert!(ex.rows.iter().any(|r| r.reason == Some(ExclusionReason::RawDiscarded)), "{:?}", sources_of(&ex));
}

#[test]
fn a_session_only_belongs_to_the_library_opening_it_was_made_for() {
    let mut s = session(vec![file(r"D:\F\a.jpg", 1)], &[r"D:\F"]);
    let root = PathBuf::from(r"E:\Biblioteca");
    assert!(s.check_owner(&root, 3).is_err(), "sin dueño no se acepta");
    s.owner = Some(SessionOwner { root: root.clone(), generation: 3 });
    assert!(s.check_owner(&root, 3).is_ok());
    assert!(s.check_owner(&root, 4).is_err(), "otra apertura de la misma biblioteca");
    assert!(s.check_owner(Path::new(r"E:\Otra"), 3).is_err(), "otra biblioteca");
}

#[test]
fn files_are_found_by_content_hash() {
    let s = session(vec![file(r"D:\F\a.jpg", 1), file(r"D:\F\b.jpg", 2), file(r"D:\F\c.jpg", 2)], &[r"D:\F"]);
    assert_eq!(s.analyzed_by_hash(&Hash32([2; 32])).unwrap().file.path, PathBuf::from(r"D:\F\b.jpg"), "el primero");
    assert_eq!(s.analyzed_by_hash(&Hash32([1; 32])).unwrap().file.path, PathBuf::from(r"D:\F\a.jpg"));
    assert!(s.analyzed_by_hash(&Hash32([9; 32])).is_none());
}

#[test]
fn families_can_be_filtered_by_clone_class_so_pages_match_the_filter() {
    let mut s = sample();
    assert_eq!(s.families(0, 10, None).total, 1);
    assert_eq!(s.families(0, 10, Some(ExclusionReason::RawTwin)).total, 1, "el JPG gemelo es clon");
    assert_eq!(s.families(0, 10, Some(ExclusionReason::Export)).total, 0);
    assert!(s.families(0, 10, Some(ExclusionReason::Export)).rows.is_empty());
    // Keeping the JPG by hand: it is no longer a clone and the family stops appearing with that filter.
    let ji = s.families(0, 10, None).rows[0].members.iter().find(|m| m.kind == VersionKind::CameraJpeg).unwrap().index;
    s.set_member_kept(ji, Some(true)).unwrap();
    assert_eq!(s.families(0, 10, Some(ExclusionReason::RawTwin)).total, 0);
}
