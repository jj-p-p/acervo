//! Queries, facets, metadata editing, XMP and version families over a real library
//! in a temporary folder.

mod exec_support;

use acervo_core::adjust::{adjust_dates, DateAdjustment};
use acervo_core::execute::undo_batch;
use acervo_core::model::*;
use acervo_core::platform::StdFs;
use acervo_core::query::*;
use acervo_core::xmp;
use acervo_meta::Format as MFormat;
use exec_support::*;

/// Test library:
/// 1. Sony RAW 2019-03-12 with GPS in Chile.
/// 2. Canon JPG 2020-06-01.
/// 3. MTS video 2020-06-02.
/// 4. PNG without a date.
/// 5. Screenshot 2021-01-01.
fn library() -> (Env, Vec<i64>) {
    let env = Env::new();
    let mut b = PlanBuilder::default();
    let f1 = env.file("a.arw", b"1");
    let f2 = env.file("b.jpg", b"2");
    let f3 = env.file("c.mts", b"3");
    let f4 = env.file("d 50%_off.png", b"4");
    let f5 = env.file("Screenshot_1.png", b"5");
    b.import(
        analyzed(&f1, MediaKind::Raw, Some(gps_meta(raw_meta(Some(dt(2019, 3, 12, 18, 0, 0))), -33.45, -70.66))),
        "2019/03/2019-03-12 18.00.00.arw",
        Category::Dated,
        Some(dt(2019, 3, 12, 18, 0, 0)),
    );
    let mut canon = jpeg_meta(Some(dt(2020, 6, 1, 10, 0, 0)));
    canon.make = Some("Canon".into());
    canon.model = Some("Canon EOS 80D".into());
    b.import(
        analyzed(&f2, MediaKind::Image, Some(canon)),
        "2020/06/2020-06-01 10.00.00.jpg",
        Category::Dated,
        Some(dt(2020, 6, 1, 10, 0, 0)),
    );
    b.import(
        analyzed(&f3, MediaKind::Video, Some(video_meta(Some(dt(2020, 6, 2, 9, 0, 0))))),
        "2020/06/2020-06-02 09.00.00.mts",
        Category::Dated,
        Some(dt(2020, 6, 2, 9, 0, 0)),
    );
    b.import(
        analyzed(&f4, MediaKind::Image, Some(acervo_meta::MediaMeta::empty(MFormat::Png))),
        "Sin fecha/d 50%_off.png",
        Category::Undated,
        None,
    );
    b.import(
        analyzed(&f5, MediaKind::Image, None),
        "Capturas/2021/01/2021-01-01 08.00.00.png",
        Category::Screenshot,
        Some(dt(2021, 1, 1, 8, 0, 0)),
    );
    run(&env, &b, ImportMode::Copy, &StdFs);
    let ids = (1..=5).collect();
    (env, ids)
}

fn ids_of(env: &Env, q: MediaQuery) -> Vec<i64> {
    let q = MediaQuery { limit: if q.limit == 0 { 100 } else { q.limit }, ..q };
    query_items(&env.lib, &q).unwrap().items.into_iter().map(|i| i.id).collect()
}

fn q() -> MediaQuery {
    MediaQuery { limit: 100, ..Default::default() }
}

#[test]
fn every_filter_selects_exactly_its_items() {
    let (env, _) = library();
    assert_eq!(ids_of(&env, q()), vec![5, 3, 2, 1, 4], "fecha descendente, sin fecha al final");
    assert_eq!(ids_of(&env, MediaQuery { sort: Some("date_asc".into()), ..q() }), vec![1, 2, 3, 5, 4]);
    assert_eq!(ids_of(&env, MediaQuery { sort: Some("added_desc".into()), ..q() }), vec![5, 4, 3, 2, 1]);
    assert_eq!(ids_of(&env, MediaQuery { date_from: Some("2020-06-01".into()), date_to: Some("2020-06-01".into()), ..q() }), vec![2]);
    assert_eq!(ids_of(&env, MediaQuery { date_from: Some("2020-06-02".into()), ..q() }), vec![5, 3]);
    assert_eq!(ids_of(&env, MediaQuery { kinds: Some(vec!["raw".into(), "video".into()]), ..q() }), vec![3, 1]);
    assert_eq!(ids_of(&env, MediaQuery { categories: Some(vec!["undated".into()]), ..q() }), vec![4]);
    assert_eq!(ids_of(&env, MediaQuery { cameras: Some(vec!["Canon EOS 80D".into()]), ..q() }), vec![2], "el modelo ya trae la marca");
    assert_eq!(ids_of(&env, MediaQuery { cameras: Some(vec!["SONY ILCE-6000".into()]), ..q() }), vec![3, 1]);
    assert_eq!(ids_of(&env, MediaQuery { has_gps: Some(true), ..q() }), vec![1]);
    assert_eq!(ids_of(&env, MediaQuery { has_gps: Some(false), ..q() }).len(), 4);
    // Text: the user's wildcards are searched literally.
    assert_eq!(ids_of(&env, MediaQuery { text: Some("50%_".into()), ..q() }), vec![4]);
    assert_eq!(ids_of(&env, MediaQuery { text: Some("%".into()), ..q() }), vec![4]);
    assert!(ids_of(&env, MediaQuery { text: Some("inexistente".into()), ..q() }).is_empty());
    // Pagination.
    let r = query_items(&env.lib, &MediaQuery { limit: 2, offset: 1, ..Default::default() }).unwrap();
    assert_eq!(r.total, 5);
    assert_eq!(r.items.iter().map(|i| i.id).collect::<Vec<_>>(), vec![3, 2]);
}

#[test]
fn tags_rating_favorite_people_and_place_filters() {
    let (env, _) = library();
    update_items(&env.lib, &[1, 2], &ItemPatch { add_tags: Some(vec!["Viaje".into(), " playa ".into()]), ..Default::default() }).unwrap();
    update_items(
        &env.lib,
        &[2],
        &ItemPatch { rating: Some(4), favorite: Some(true), description: Some("Atardecer".into()), ..Default::default() },
    )
    .unwrap();
    let tags = tags_list(&env.lib).unwrap();
    assert_eq!(tags.iter().map(|t| (t.name.as_str(), t.count)).collect::<Vec<_>>(), vec![("playa", 2), ("Viaje", 2)]);
    let viaje = tags.iter().find(|t| t.name == "Viaje").unwrap().id;
    let playa = tags.iter().find(|t| t.name == "playa").unwrap().id;
    // "viaje" in another case reuses the tag.
    update_items(&env.lib, &[3], &ItemPatch { add_tags: Some(vec!["viaje".into()]), ..Default::default() }).unwrap();
    assert_eq!(ids_of(&env, MediaQuery { tag_ids: Some(vec![viaje]), ..q() }), vec![3, 2, 1]);
    assert_eq!(ids_of(&env, MediaQuery { tag_ids: Some(vec![viaje, playa]), ..q() }), vec![2, 1], "todas deben estar");
    assert_eq!(ids_of(&env, MediaQuery { min_rating: Some(4), ..q() }), vec![2]);
    assert_eq!(ids_of(&env, MediaQuery { favorite: Some(true), ..q() }), vec![2]);
    assert_eq!(ids_of(&env, MediaQuery { text: Some("atardecer".into()), ..q() }), vec![2]);
    assert_eq!(ids_of(&env, MediaQuery { text: Some("PLAYA viaje".into()), ..q() }), vec![2, 1]);

    env.lib.db().set_place(1, Some("Santiago"), Some("RM"), Some("Chile"), Some("CL")).unwrap();
    assert_eq!(ids_of(&env, MediaQuery { country: Some("Chile".into()), ..q() }), vec![1]);
    assert_eq!(ids_of(&env, MediaQuery { city: Some("Santiago".into()), ..q() }), vec![1]);

    let faces = env
        .lib
        .db()
        .insert_faces(
            2,
            &[acervo_core::db::faces::NewFace {
                x: 0.1,
                y: 0.1,
                w: 0.2,
                h: 0.2,
                score: 0.9,
                landmarks: [0.0; 10],
                embedding: vec![1.0; 128],
                frame_ms: None,
            }],
        )
        .unwrap();
    let ana = env.lib.db().person_create("Ana").unwrap();
    env.lib.db().faces_assign(&faces, Some(ana)).unwrap();
    assert_eq!(ids_of(&env, MediaQuery { person_ids: Some(vec![ana]), ..q() }), vec![2]);
    assert_eq!(ids_of(&env, MediaQuery { text: Some("ana".into()), ..q() }), vec![2]);

    // Removing the last occurrence of a tag deletes it.
    update_items(&env.lib, &[1, 2], &ItemPatch { remove_tag_ids: Some(vec![playa]), ..Default::default() }).unwrap();
    assert!(tags_list(&env.lib).unwrap().iter().all(|t| t.id != playa));

    let f = facets(&env.lib).unwrap();
    assert_eq!(f.cameras[0].value, "SONY ILCE-6000");
    assert_eq!(f.cameras[0].count, 2);
    assert_eq!(f.people[0].label, "Ana");
    assert_eq!(f.countries[0].value, "Chile");
    assert_eq!(f.cities[0].label, "Santiago, Chile");
    assert_eq!(f.years.iter().map(|y| y.value.as_str()).collect::<Vec<_>>(), vec!["2021", "2020", "2019"]);

    let tl = timeline(&env.lib, &q()).unwrap();
    assert_eq!(
        tl,
        vec![
            MonthBucket { year: 2021, month: 1, count: 1 },
            MonthBucket { year: 2020, month: 6, count: 2 },
            MonthBucket { year: 2019, month: 3, count: 1 },
        ]
    );
    // The timeline follows the direction of the query, like the grid.
    let asc = timeline(&env.lib, &MediaQuery { sort: Some("date_asc".into()), ..q() }).unwrap();
    assert_eq!(asc.iter().map(|b| (b.year, b.month)).collect::<Vec<_>>(), vec![(2019, 3), (2020, 6), (2021, 1)]);
    assert!(timeline(&env.lib, &MediaQuery { sort: Some("x".into()), ..q() }).is_err());
}

#[test]
fn people_found_in_videos_filter_like_photos_and_combine_with_the_kind() {
    use acervo_core::db::faces::NewFace;
    let (env, _) = library();
    let face = |frame_ms: Option<u64>| NewFace {
        x: 0.1,
        y: 0.1,
        w: 0.2,
        h: 0.2,
        score: 0.9,
        landmarks: [0.0; 10],
        embedding: vec![1.0; 128],
        frame_ms,
    };
    // Item 2: photo. Item 3: MTS video with Ana's face at second 12 and Luis's.
    let in_photo = env.lib.db().insert_faces(2, &[face(None)]).unwrap();
    let in_video = env.lib.db().insert_faces(3, &[face(Some(12_000)), face(Some(30_000))]).unwrap();
    let ana = env.lib.db().person_create("Ana").unwrap();
    let luis = env.lib.db().person_create("Luis").unwrap();
    env.lib.db().faces_assign(&[in_photo[0], in_video[0]], Some(ana)).unwrap();
    env.lib.db().faces_assign(&[in_video[1]], Some(luis)).unwrap();

    assert_eq!(ids_of(&env, MediaQuery { person_ids: Some(vec![ana]), ..q() }), vec![3, 2]);
    assert_eq!(
        ids_of(&env, MediaQuery { person_ids: Some(vec![ana]), kinds: Some(vec!["video".into()]), ..q() }),
        vec![3],
        "videos de Ana"
    );
    assert_eq!(ids_of(&env, MediaQuery { person_ids: Some(vec![ana]), kinds: Some(vec!["image".into()]), ..q() }), vec![2], "fotos de Ana");
    assert_eq!(ids_of(&env, MediaQuery { person_ids: Some(vec![ana, luis]), ..q() }), vec![3], "los dos juntos solo en el video");
    assert!(ids_of(&env, MediaQuery { person_ids: Some(vec![luis]), kinds: Some(vec!["image".into()]), ..q() }).is_empty());

    let f = facets(&env.lib).unwrap();
    let ana_facet = f.people.iter().find(|p| p.label == "Ana").unwrap();
    assert_eq!(ana_facet.count, 2, "la faceta cuenta la foto y el video");

    let detail = item_detail(&env.lib, 3).unwrap();
    let times: Vec<(Option<u64>, Option<String>)> = detail.faces.iter().map(|f| (f.frame_ms, f.person_name.clone())).collect();
    assert_eq!(times, vec![(Some(12_000), Some("Ana".into())), (Some(30_000), Some("Luis".into()))]);
    assert_eq!(item_detail(&env.lib, 2).unwrap().faces[0].frame_ms, None);
}

#[test]
fn edits_write_the_sidecar_and_validate_input() {
    let (env, _) = library();
    update_items(
        &env.lib,
        &[2],
        &ItemPatch { rating: Some(3), add_tags: Some(vec!["a<b>".into()]), description: Some("Hola & chao".into()), ..Default::default() },
    )
    .unwrap();
    let path = env.lib.abs("2020/06/2020-06-01 10.00.00.xmp");
    let x = xmp::parse(&std::fs::read_to_string(&path).unwrap());
    assert_eq!(x.rating, 3);
    assert_eq!(x.tags, vec!["a<b>".to_string()]);
    assert_eq!(x.description, "Hola & chao");
    assert_eq!(x.date, None, "la fecha de EXIF no se repite en el XMP");
    // The original file never changes.
    assert_eq!(std::fs::read(env.lib.abs("2020/06/2020-06-01 10.00.00.jpg")).unwrap(), b"2");

    assert!(update_items(&env.lib, &[2], &ItemPatch { rating: Some(6), ..Default::default() }).is_err());
    assert!(update_items(&env.lib, &[2], &ItemPatch { add_tags: Some(vec!["  ".into()]), ..Default::default() }).is_err());
    assert!(update_items(&env.lib, &[999], &ItemPatch { rating: Some(1), ..Default::default() }).is_err());
    // An error leaves no half-done changes.
    assert!(update_items(&env.lib, &[2, 999], &ItemPatch { rating: Some(5), ..Default::default() }).is_err());
    assert_eq!(item_detail(&env.lib, 2).unwrap().summary.rating, 3);
}

#[test]
fn tag_rename_merges_and_delete_updates_sidecars() {
    let (env, _) = library();
    update_items(&env.lib, &[1], &ItemPatch { add_tags: Some(vec!["mar".into()]), ..Default::default() }).unwrap();
    update_items(&env.lib, &[2], &ItemPatch { add_tags: Some(vec!["playa".into()]), ..Default::default() }).unwrap();
    let tags = tags_list(&env.lib).unwrap();
    let mar = tags.iter().find(|t| t.name == "mar").unwrap().id;
    tag_rename(&env.lib, mar, "playa").unwrap();
    let tags = tags_list(&env.lib).unwrap();
    assert_eq!(tags.len(), 1);
    assert_eq!(tags[0].count, 2);
    let x = xmp::parse(&std::fs::read_to_string(env.lib.abs("2019/03/2019-03-12 18.00.00.xmp")).unwrap());
    assert_eq!(x.tags, vec!["playa".to_string()]);
    tag_delete(&env.lib, tags[0].id).unwrap();
    let x = xmp::parse(&std::fs::read_to_string(env.lib.abs("2019/03/2019-03-12 18.00.00.xmp")).unwrap());
    assert!(x.tags.is_empty());
}

#[test]
fn rebuild_from_sidecars_restores_user_metadata() {
    let (env, _) = library();
    update_items(&env.lib, &[2], &ItemPatch { rating: Some(5), add_tags: Some(vec!["boda".into()]), ..Default::default() }).unwrap();
    // Simulates losing the database: rating and tags are erased.
    env.lib.db().conn().execute_batch("UPDATE items SET rating = 0; DELETE FROM item_tags; DELETE FROM tags;").unwrap();
    assert_eq!(xmp::rebuild_from_sidecars(&env.lib).unwrap(), 1);
    let d = item_detail(&env.lib, 2).unwrap();
    assert_eq!(d.summary.rating, 5);
    assert_eq!(d.tags.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), vec!["boda"]);
}

/// RAW family + camera JPG + export, with an excluded rescaled clone.
fn family_library() -> (Env, PlanBuilder) {
    let env = Env::new();
    let mut b = PlanBuilder::default();
    let raw = env.file("DSC1.ARW", b"raw");
    let jpg = env.file("DSC1.JPG", b"jpg");
    let exp = env.file("export/DSC1-editada.jpg", b"export");
    let wa = env.file("whatsapp/IMG-WA0001.jpg", b"reducida");
    let other = env.file("otra.jpg", b"otra");
    let d = Some(dt(2019, 3, 12, 18, 42, 7));
    let r = b.import(analyzed(&raw, MediaKind::Raw, Some(raw_meta(d))), "2019/03/2019-03-12 18.42.07.arw", Category::Dated, d);
    let j = b.import(analyzed(&jpg, MediaKind::Image, Some(jpeg_meta(d))), "2019/03/2019-03-12 18.42.07 (jpg).jpg", Category::Dated, d);
    let e = b.import(analyzed(&exp, MediaKind::Image, Some(jpeg_meta(d))), "2019/03/2019-03-12 18.42.07 (export).jpg", Category::Dated, d);
    let w = b.exclude(analyzed(&wa, MediaKind::Image, None), ExclusionReason::Resized, Some(r));
    b.import(analyzed(&other, MediaKind::Image, None), "2019/03/2019-03-12 20.00.00.jpg", Category::Dated, Some(dt(2019, 3, 12, 20, 0, 0)));
    b.family(r, 7, VersionKind::Raw, true);
    b.family(j, 7, VersionKind::CameraJpeg, false);
    b.family(e, 7, VersionKind::Export, false);
    b.family(w, 7, VersionKind::Resized, false);
    (env, b)
}

#[test]
fn families_are_stored_grouped_and_listed_master_first() {
    let (env, b) = family_library();
    run(&env, &b, ImportMode::Copy, &StdFs);
    let all = query_items(&env.lib, &q()).unwrap();
    assert_eq!(all.total, 4);
    let raw = all.items.iter().find(|i| i.kind == "raw").unwrap();
    assert_eq!(raw.version_count, 3);
    assert_eq!(raw.version_kind, Some(VersionKind::Raw));
    let fid = raw.family_id.unwrap();
    assert!(all.items.iter().filter(|i| i.family_id == Some(fid)).count() == 3);
    let loose = all.items.iter().find(|i| i.name == "2019-03-12 20.00.00.jpg").unwrap();
    assert_eq!((loose.family_id, loose.version_count, loose.version_kind), (None, 1, None));

    let grouped = query_items(&env.lib, &MediaQuery { group_versions: Some(true), ..q() }).unwrap();
    assert_eq!(grouped.total, 2, "una fila por familia y los sueltos");
    assert!(grouped.items.iter().any(|i| i.id == raw.id));

    let jpg = all.items.iter().find(|i| i.version_kind == Some(VersionKind::CameraJpeg)).unwrap();
    let d = item_detail(&env.lib, jpg.id).unwrap();
    assert_eq!(d.versions.len(), 3);
    assert!(d.versions[0].master);
    assert_eq!(d.versions[0].id, raw.id);
    assert_eq!(d.versions.iter().filter(|v| v.master).count(), 1);

    // The clone is recorded with its family and its kind.
    let (fam, kind): (Option<i64>, Option<String>) =
        env.lib.db().conn().query_row("SELECT family_id, version_kind FROM excluded", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(fam, Some(fid));
    assert_eq!(kind.as_deref(), Some("resized"));
}

#[test]
fn a_family_joins_its_member_already_in_the_library() {
    let (env, b) = family_library();
    run(&env, &b, ImportMode::Copy, &StdFs);
    let fid: i64 = env.lib.db().conn().query_row("SELECT family_id FROM items WHERE kind = 'raw'", [], |r| r.get(0)).unwrap();
    // Second import: another export of the same shot; the RAW is already in the library.
    let mut b2 = PlanBuilder::default();
    let raw_again = env.file("tarjeta2/DSC1.ARW", b"raw");
    let exp2 = env.file("export2/DSC1-bn.jpg", b"export blanco y negro");
    let r = b2.exclude(analyzed(&raw_again, MediaKind::Raw, None), ExclusionReason::AlreadyInLibrary, None);
    if let PlanAction::Exclude { library_item, .. } = &mut b2.plan.entries[r].action {
        *library_item = Some(1);
    }
    let e = b2.import(
        analyzed(&exp2, MediaKind::Image, None),
        "2019/03/2019-03-12 18.42.07 (export 2).jpg",
        Category::Dated,
        Some(dt(2019, 3, 12, 18, 42, 7)),
    );
    b2.family(r, 1, VersionKind::Raw, true);
    b2.family(e, 1, VersionKind::Export, false);
    run(&env, &b2, ImportMode::Copy, &StdFs);
    let new_fid: i64 =
        env.lib.db().conn().query_row("SELECT family_id FROM items WHERE rel_path LIKE '%(export 2)%'", [], |r| r.get(0)).unwrap();
    assert_eq!(new_fid, fid);
    let raw_id: i64 = env.lib.db().conn().query_row("SELECT id FROM items WHERE kind = 'raw'", [], |r| r.get(0)).unwrap();
    assert_eq!(item_detail(&env.lib, raw_id).unwrap().versions.len(), 4);
}

#[test]
fn adjusting_one_version_renames_the_whole_family_together() {
    let (env, b) = family_library();
    run(&env, &b, ImportMode::Copy, &StdFs);
    let jpg_id: i64 = env.lib.db().conn().query_row("SELECT id FROM items WHERE version_kind = 'camera_jpeg'", [], |r| r.get(0)).unwrap();
    let rep = adjust_dates(&env.lib, &[jpg_id], &DateAdjustment::Shift { seconds: 3600 }, &StdFs).unwrap();
    assert_eq!(rep.renamed, 3, "{:?}", rep.problems);
    let names: Vec<String> = {
        let conn = env.lib.db().conn();
        let mut s = conn.prepare("SELECT rel_path FROM items WHERE family_id IS NOT NULL ORDER BY is_master DESC, id").unwrap();
        s.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
    };
    assert_eq!(
        names,
        vec![
            "2019/03/2019-03-12 19.42.07.arw".to_string(),
            "2019/03/2019-03-12 19.42.07 (jpg).jpg".to_string(),
            "2019/03/2019-03-12 19.42.07 (export).jpg".to_string(),
        ]
    );
    for n in &names {
        assert!(env.lib.abs(n).exists(), "{n}");
    }
    // The family holds and undoing returns everything together.
    let fams: i64 =
        env.lib.db().conn().query_row("SELECT COUNT(DISTINCT family_id) FROM items WHERE family_id IS NOT NULL", [], |r| r.get(0)).unwrap();
    assert_eq!(fams, 1);
    let undo = undo_batch(&env.lib, rep.batch_id, &StdFs, &no_progress).unwrap();
    assert!(undo.problems.is_empty(), "{:?}", undo.problems);
    assert!(env.lib.abs("2019/03/2019-03-12 18.42.07 (jpg).jpg").exists());
    assert!(env.lib.abs("2019/03/2019-03-12 18.42.07.arw").exists());
}
