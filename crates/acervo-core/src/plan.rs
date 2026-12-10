//! Import plan: a pure function of the analysis and the user's decisions (ADR-0003 to
//! ADR-0006). Same input, same plan, regardless of the order of `analyzed`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use acervo_meta::TimeOrigin;

use crate::dates::resolve;
use crate::dedupe::preferred_copy;
use crate::model::{
    Analyzed, Category, CompanionKind, DateResolution, DateSource, DateTime, ExclusionReason, FileClass,
    LibraryFile, LibraryIndex, FamilyRef, KeepRule, MediaKind, NearGroup, Plan, PlanAction, PlanDecisions,
    PlanEntry, PlanSummary, ResolvedDate, RetentionPolicy, SourceFile, VersionKind,
};
use crate::naming::{
    base_stem, category_dir, is_screenshot, join_rel, normalize_ext, sanitize_stem, NameAllocator,
};
use crate::scan::is_under;

/// Maximum difference, in seconds, between an image and its Live Photo video.
pub const LIVE_PHOTO_MAX_SECONDS: i64 = 3;

pub struct PlanInput<'a> {
    pub analyzed: &'a [Analyzed],
    pub library: &'a LibraryIndex,
    /// `content_id` → library item with the same content (from `dedupe::confirm`).
    pub library_items_by_content: &'a HashMap<u32, i64>,
    pub near_groups: &'a [NearGroup],
    pub decisions: &'a PlanDecisions,
    pub utc_to_local: &'a dyn Fn(i64) -> DateTime,
    pub now_unix: i64,
    /// Files that are neither media nor companions (for the summary).
    pub other_files: u64,
}

/// Intermediate destination of each analyzed file before it is translated to `PlanAction`. The indexes are
/// of `analyzed`.
#[derive(Clone, Debug)]
enum Fate {
    Import { dest_rel: String, category: Category, date: Option<crate::model::ResolvedDate> },
    Exclude { reason: ExclusionReason, keeper: Option<usize>, library_item: Option<i64> },
    /// Duplicate of `of`: if `of` enters, it is excluded as a duplicate of it; otherwise it inherits its
    /// exclusion.
    Follow { of: usize },
    /// Companion of `primary`: accompanies it or inherits its exclusion.
    CompanionOf { primary: usize, kind: CompanionKind },
    /// Companion without a primary: it is neither imported nor touched.
    Orphan,
}

#[derive(Clone, Debug)]
enum Final {
    Import { dest_rel: String, category: Category, date: Option<crate::model::ResolvedDate> },
    Companion { primary: usize, kind: CompanionKind, dest_rel: String },
    Exclude { reason: ExclusionReason, keeper: Option<usize>, library_item: Option<i64> },
    Orphan,
}

/// Library item seen as an analyzed file, to compare it with new files under
/// the same family rules (ADR-0015). The path is only its source name: its stem is the
/// one RAW + JPG twins are paired by.
fn library_analyzed(f: &LibraryFile, content_id: u32) -> Option<Analyzed> {
    let kind = f.kind?;
    let ext = f.rel_path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    let mut meta = acervo_meta::MediaMeta::empty(f.format.unwrap_or(acervo_meta::Format::Unknown));
    meta.capture = f.exif_capture.map(|(dt, subsec_ms)| acervo_meta::Timestamp {
        dt,
        basis: acervo_meta::TimeBasis::Local,
        offset_minutes: None,
        subsec_ms,
        origin: TimeOrigin::ExifOriginal,
    });
    meta.make = f.make.clone();
    meta.model = f.model.clone();
    meta.serial = f.serial.clone();
    meta.software = f.software.clone();
    meta.width = f.width;
    meta.height = f.height;
    let name = if f.original_name.is_empty() {
        f.rel_path.rsplit('/').next().unwrap_or("").to_string()
    } else {
        f.original_name.clone()
    };
    Some(Analyzed {
        file: SourceFile { path: PathBuf::from(name), size: f.size, mtime: None, ext, class: FileClass::Media(kind) },
        hash: f.hash,
        meta: Some(meta),
        meta_error: None,
        sidecar_time: None,
        dhash: f.dhash,
        thumb_dims: f.thumb_dims,
        content_id,
    })
}

/// Folder, stem, category and date a library item is named with: the
/// extra versions added to it take its stem with a label.
fn library_naming(f: &LibraryFile) -> (String, String, Category, Option<ResolvedDate>) {
    let stem_rel = crate::db::rel_stem(&f.rel_path);
    let (dir, stem) = stem_rel.rsplit_once('/').unwrap_or(("", stem_rel));
    let date = f.capture.map(|dt| ResolvedDate { dt, source: f.date_source.unwrap_or(DateSource::Exif) });
    let category = f.category.unwrap_or(if date.is_some() { Category::Dated } else { Category::Undated });
    (dir.to_string(), stem.to_string(), category, date)
}

fn lower_stem(p: &Path) -> String {
    p.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_lowercase()
}

fn dir_key(p: &Path) -> String {
    p.parent().map(|d| d.to_string_lossy().replace('/', "\\").to_lowercase()).unwrap_or_default()
}

fn path_order(a: &Path, b: &Path) -> std::cmp::Ordering {
    a.to_string_lossy()
        .to_lowercase()
        .cmp(&b.to_string_lossy().to_lowercase())
        .then_with(|| a.cmp(b))
}

fn is_jpeg_like(ext: &str) -> bool {
    matches!(ext, "jpg" | "jpeg" | "jpe" | "jfif" | "heic" | "heif" | "hif")
}

fn norm(s: &Option<String>) -> Option<String> {
    s.as_ref().map(|v| v.trim().to_lowercase()).filter(|v| !v.is_empty())
}

/// Maximum Hamming distance between the dHashes of a RAW and its twin JPG.
pub const TWIN_MAX_DISTANCE: u32 = 12;
/// Maximum relative difference in aspect ratio between a RAW and its twin JPG.
pub const TWIN_ASPECT_TOLERANCE: f64 = 0.02;

/// EXIF capture date (original or, if missing, digitized) and subsecond, to compare
/// twins.
fn exif_capture(a: &Analyzed) -> Option<(DateTime, Option<u16>)> {
    let m = a.meta.as_ref()?;
    m.capture
        .filter(|t| t.origin == TimeOrigin::ExifOriginal)
        .or(m.digitized.filter(|t| t.origin == TimeOrigin::ExifDigitized))
        .map(|t| (t.dt, t.subsec_ms))
}

fn ratio(d: (u32, u32)) -> Option<f64> {
    (d.0 > 0 && d.1 > 0).then(|| d.0 as f64 / d.1 as f64)
}

fn ratio_close(a: f64, b: f64) -> bool {
    (a - b).abs() / a.max(b) <= TWIN_ASPECT_TOLERANCE
}

/// Conditions 2 to 6 of ADR-0005 (the stem, condition 1, is checked outside). In case of any
/// doubt it returns `false`: the JPG is imported as an independent photo and is never lost.
fn is_raw_twin(jpg: &Analyzed, raw: &Analyzed) -> bool {
    // 2. Same EXIF date to the second, in both; same subsecond if both have it.
    let (Some((tj, sj)), Some((tr, sr))) = (exif_capture(jpg), exif_capture(raw)) else {
        return false;
    };
    if tj != tr {
        return false;
    }
    if let (Some(a), Some(b)) = (sj, sr) {
        if a != b {
            return false;
        }
    }
    let (mj, mr) = (jpg.meta.as_ref().unwrap(), raw.meta.as_ref().unwrap());
    // 3. Same make and model, present in both.
    let (Some(a), Some(b), Some(c), Some(d)) = (norm(&mj.make), norm(&mr.make), norm(&mj.model), norm(&mr.model)) else {
        return false;
    };
    if a != b || c != d {
        return false;
    }
    // 4. Same serial number if both have it.
    if let (Some(a), Some(b)) = (norm(&mj.serial), norm(&mr.serial)) {
        if a != b {
            return false;
        }
    }
    // 5. JPG software absent or equal to the RAW's.
    let software_ok = match (norm(&mj.software), norm(&mr.software)) {
        (None, _) => true,
        (Some(sj), Some(sr)) => sj == sr,
        (Some(_), None) => false,
    };
    if !software_ok {
        return false;
    }
    // 6. Visual verification: close dHash and equal aspect ratio (or inverted, in case the RAW
    //    codec does not apply the orientation).
    let (Some(hj), Some(hr), Some(dj), Some(dr)) = (jpg.dhash, raw.dhash, jpg.thumb_dims, raw.thumb_dims) else {
        return false;
    };
    if crate::phash::hamming(hj, hr) > TWIN_MAX_DISTANCE {
        return false;
    }
    let (Some(rj), Some(rr)) = (ratio(dj), ratio(dr)) else {
        return false;
    };
    ratio_close(rj, rr) || ratio_close(rj, 1.0 / rr)
}

/// Maximum Hamming distance between the dHashes of an export and its master.
pub const EXPORT_MAX_DISTANCE: u32 = 12;
/// Maximum Hamming distance between the dHashes of a rescaled version and its master.
pub const RESIZED_MAX_DISTANCE: u32 = 6;
/// Same, when the master has an EXIF capture date: stricter, because a shot from a
/// burst that survives only as a WhatsApp copy looks a lot like its neighbors (independent
/// review, finding 6).
pub const RESIZED_MAX_DISTANCE_DATED_MASTER: u32 = 3;

fn pixels(a: &Analyzed) -> Option<u64> {
    let m = a.meta.as_ref()?;
    match (m.width, m.height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => Some(w as u64 * h as u64),
        _ => None,
    }
}

fn has_camera(a: &Analyzed) -> bool {
    a.meta.as_ref().is_some_and(|m| norm(&m.make).is_some() && norm(&m.model).is_some())
}

/// Camera `Software` (or absent): contains the make or model, mentions firmware or is
/// just a version number (iOS writes "16.1"). Any other is an editor.
fn camera_like_software(a: &Analyzed) -> bool {
    let Some(m) = a.meta.as_ref() else { return true };
    let Some(sw) = norm(&m.software) else { return true };
    let mentions = |v: &Option<String>| norm(v).is_some_and(|v| sw.contains(&v));
    mentions(&m.model)
        || mentions(&m.make)
        || sw.contains("firmware")
        || sw.contains("ver.")
        || sw.chars().all(|c| c.is_ascii_digit() || c == '.' || c == ' ')
}

/// `c` is an original from the same camera as `m`: declares the same make and model and its
/// `Software` is a camera's and does not contradict the master's.
fn same_camera_original(c: &Analyzed, m: &Analyzed) -> bool {
    let (Some(mc), Some(mm)) = (c.meta.as_ref(), m.meta.as_ref()) else { return false };
    if !has_camera(c) || !has_camera(m) || norm(&mc.make) != norm(&mm.make) || norm(&mc.model) != norm(&mm.model) {
        return false;
    }
    if !camera_like_software(c) {
        return false;
    }
    match (norm(&mc.software), norm(&mm.software)) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    }
}

/// `c` is derived from `m` (ADR-0015): fewer pixels, or `Software` different from the master's
/// camera one, or it lacks the camera the master declares, or it is a JPEG versus another format
/// (or the master is RAW). Two camera originals never are: a JPG from the same camera with
/// camera `Software` can only be a twin of a RAW (by stem and other conditions) or an independent
/// photo, even if it has another format or fewer pixels (bursts, the camera's JPG
/// size; independent review, finding 4).
fn is_derived(c: &Analyzed, m: &Analyzed) -> bool {
    if same_camera_original(c, m) {
        return false;
    }
    if let (Some(pc), Some(pm)) = (pixels(c), pixels(m)) {
        if pc < pm {
            return true;
        }
    }
    let (mc, mm) = (c.meta.as_ref(), m.meta.as_ref());
    let sw_c = mc.and_then(|x| norm(&x.software));
    let sw_m = mm.and_then(|x| norm(&x.software));
    if sw_c.is_some() && sw_c != sw_m && camera_like_software(m) {
        return true;
    }
    if has_camera(m) && !has_camera(c) {
        return true;
    }
    if let (Some(fc), Some(fm)) = (mc.map(|x| x.format), mm.map(|x| x.format)) {
        if fc != fm && (m.media_kind() == Some(MediaKind::Raw) || fc == acervo_meta::Format::Jpeg) {
            return true;
        }
    }
    false
}

fn visual_match(c: &Analyzed, m: &Analyzed, max_distance: u32, allow_inverse: bool) -> bool {
    let (Some(hc), Some(hm), Some(dc), Some(dm)) = (c.dhash, m.dhash, c.thumb_dims, m.thumb_dims) else {
        return false;
    };
    if crate::phash::hamming(hc, hm) > max_distance {
        return false;
    }
    let (Some(rc), Some(rm)) = (ratio(dc), ratio(dm)) else {
        return false;
    };
    ratio_close(rc, rm) || (allow_inverse && ratio_close(rc, 1.0 / rm))
}

/// Export (ADR-0015): same EXIF capture (and subsecond if both have it), same camera
/// (if the clone declares it, equal to the master's; same serial if both have it), same
/// image and derived.
fn is_export(c: &Analyzed, m: &Analyzed) -> bool {
    let (Some((tc, sc)), Some((tm, sm))) = (exif_capture(c), exif_capture(m)) else {
        return false;
    };
    if tc != tm {
        return false;
    }
    if let (Some(a), Some(b)) = (sc, sm) {
        if a != b {
            return false;
        }
    }
    let (mc, mm) = (c.meta.as_ref().unwrap(), m.meta.as_ref().unwrap());
    if has_camera(c) && (!has_camera(m) || norm(&mc.make) != norm(&mm.make) || norm(&mc.model) != norm(&mm.model)) {
        return false;
    }
    if let (Some(a), Some(b)) = (norm(&mc.serial), norm(&mm.serial)) {
        if a != b {
            return false;
        }
    }
    let raw_master = m.media_kind() == Some(MediaKind::Raw);
    visual_match(c, m, EXPORT_MAX_DISTANCE, raw_master) && is_derived(c, m)
}

/// Rescaled (ADR-0015): no capture date in common, same image (dHash ≤ 6, aspect ratio
/// within 2 %) and strictly fewer pixels than the master.
fn is_resized(c: &Analyzed, m: &Analyzed) -> bool {
    if exif_capture(c).is_some() && exif_capture(m).is_some() {
        return false;
    }
    let (Some(pc), Some(pm)) = (pixels(c), pixels(m)) else {
        return false;
    };
    if pc >= pm {
        return false;
    }
    let raw_master = m.media_kind() == Some(MediaKind::Raw);
    let max = if exif_capture(m).is_some() { RESIZED_MAX_DISTANCE_DATED_MASTER } else { RESIZED_MAX_DISTANCE };
    visual_match(c, m, max, raw_master)
}

type RankKey = (bool, bool, bool, std::cmp::Reverse<u64>, std::cmp::Reverse<u64>, usize, String, PathBuf);

/// Order of preference to be master (smallest first): RAW, with camera, no editor,
/// more pixels, larger file, shorter path.
fn master_rank(a: &Analyzed) -> RankKey {
    let p = a.file.path.to_string_lossy();
    (
        a.media_kind() != Some(MediaKind::Raw),
        !has_camera(a),
        !camera_like_software(a),
        std::cmp::Reverse(pixels(a).unwrap_or(0)),
        std::cmp::Reverse(a.file.size),
        p.chars().count(),
        p.to_lowercase(),
        a.file.path.clone(),
    )
}

/// Candidate for a family: a content (its preferred copy and all its copies outside
/// excluded folders) that enters or is already in the library.
struct Cand {
    rep: usize,
    members: Vec<usize>,
    library: Option<i64>,
}

/// Verdict of a level: `None` if there were no matches, `Some(Some(..))` with a single
/// master, `Some(None)` if it matched several (ambiguous: it is a clone of none).
type Verdict = Option<Option<(usize, ExclusionReason)>>;

fn decide(matches: &[usize], reason: ExclusionReason) -> Verdict {
    match matches {
        [] => None,
        [one] => Some(Some((*one, reason))),
        _ => Some(None),
    }
}

/// Member of a family for the interface (ADR-0016).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FamilyMember {
    /// Index in `Analyzed`.
    pub index: usize,
    pub kind: VersionKind,
    /// Enters the library (master or extra version).
    pub kept: bool,
    pub master: bool,
    /// The user decided it by hand (chosen master, keep or clone).
    pub manual: bool,
    /// Kind of clone if it is not kept (`Duplicate` for identical copies).
    pub reason: Option<ExclusionReason>,
}

/// Family of a photo for the interface (ADR-0015/0016).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Family {
    pub id: u32,
    /// Library item acting as master, if the family revolves around one.
    pub library_item: Option<i64>,
    /// Master first (if it is in the plan), then the rest in path order.
    pub members: Vec<FamilyMember>,
}

pub fn is_clone_reason(r: ExclusionReason) -> bool {
    matches!(
        r,
        ExclusionReason::Duplicate
            | ExclusionReason::RawTwin
            | ExclusionReason::RawDiscarded
            | ExclusionReason::Export
            | ExclusionReason::Resized
    )
}

/// Families of the plan (those with more than one member), by id. Each lists all its members:
/// the master first and then the rest in path order, including identical copies.
pub fn families(plan: &Plan, analyzed: &[Analyzed], decisions: &PlanDecisions) -> Vec<Family> {
    let manual: HashSet<u32> = decisions
        .forced_masters
        .iter()
        .chain(&decisions.force_keep)
        .chain(&decisions.force_clone)
        .filter(|&&i| i < analyzed.len())
        .map(|&i| analyzed[i].content_id)
        .collect();
    let mut by_id: BTreeMap<u32, Family> = BTreeMap::new();
    for e in &plan.entries {
        let Some(f) = e.family else { continue };
        let fam = by_id.entry(f.id).or_insert_with(|| Family { id: f.id, library_item: f.library_item, members: Vec::new() });
        let (kept, reason) = match e.action {
            PlanAction::Exclude { reason, library_item, .. } => {
                if library_item.is_some() {
                    fam.library_item = library_item;
                }
                (false, Some(reason))
            }
            _ => (true, None),
        };
        fam.members.push(FamilyMember {
            index: e.source_index,
            kind: f.kind,
            kept,
            master: f.master,
            manual: manual.contains(&analyzed[e.source_index].content_id),
            reason,
        });
    }
    // The entries are already in path order: it is enough to put the master first.
    by_id
        .into_values()
        .map(|mut f| {
            f.members.sort_by_key(|m| !m.master);
            f
        })
        .collect()
}

// The indexes walk `analyzed`, `fate` and other parallel vectors at once.
#[allow(clippy::needless_range_loop)]
pub fn build(input: &PlanInput) -> Plan {
    let an = input.analyzed;
    let n = an.len();
    let mut fate: Vec<Option<Fate>> = vec![None; n];

    let is_media = |i: usize| matches!(an[i].file.class, FileClass::Media(_));
    let kind = |i: usize| an[i].media_kind();
    let excluded_dir = |i: usize| input.decisions.excluded_dirs.iter().any(|d| is_under(&an[i].file.path, d));

    // 1. Carpetas excluidas.
    for i in 0..n {
        if is_media(i) && excluded_dir(i) {
            fate[i] = Some(Fate::Exclude { reason: ExclusionReason::ExcludedFolder, keeper: None, library_item: None });
        }
    }

    // Dates per content, with all copies as evidence.
    let mut by_content: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for i in 0..n {
        if is_media(i) {
            by_content.entry(an[i].content_id).or_default().push(i);
        }
    }
    for members in by_content.values_mut() {
        members.sort_by(|&a, &b| preferred_copy(&an[a].file.path, &an[b].file.path));
    }
    let dates: HashMap<u32, DateResolution> = by_content
        .iter()
        .map(|(c, m)| {
            let copies: Vec<&Analyzed> = m.iter().map(|&i| &an[i]).collect();
            (*c, resolve(&copies, input.utc_to_local, input.now_unix))
        })
        .collect();
    let date_of = |i: usize| dates.get(&an[i].content_id).and_then(|r| r.date);

    // Media by folder and stem (for companions and Live Photos).
    let mut media_by_dir_stem: HashMap<(String, String), Vec<usize>> = HashMap::new();
    for i in 0..n {
        if is_media(i) {
            media_by_dir_stem.entry((dir_key(&an[i].file.path), lower_stem(&an[i].file.path))).or_default().push(i);
        }
    }
    for v in media_by_dir_stem.values_mut() {
        v.sort_by(|&a, &b| path_order(&an[a].file.path, &an[b].file.path));
    }

    // 2. Live Photos: MOV/MP4 video next to an image (not RAW) with the same stem.
    let mut live: HashSet<usize> = HashSet::new();
    for i in 0..n {
        if !is_media(i) || fate[i].is_some() || kind(i) != Some(MediaKind::Video) {
            continue;
        }
        if !matches!(an[i].file.ext.as_str(), "mov" | "mp4" | "qt") {
            continue;
        }
        let key = (dir_key(&an[i].file.path), lower_stem(&an[i].file.path));
        let Some(cands) = media_by_dir_stem.get(&key) else { continue };
        let photo = cands.iter().copied().find(|&j| {
            j != i && kind(j) == Some(MediaKind::Image) && fate[j].is_none() && {
                // Without a date on either one there is no way to know they are the same shot:
                // the video is independent (review, finding 3).
                match (date_of(i), date_of(j)) {
                    (Some(a), Some(b)) => (a.dt.to_unix() - b.dt.to_unix()).abs() <= LIVE_PHOTO_MAX_SECONDS,
                    _ => false,
                }
            }
        });
        if let Some(j) = photo {
            fate[i] = Some(Fate::CompanionOf { primary: j, kind: CompanionKind::LiveVideo });
            live.insert(i);
        }
    }

    // 3. Content classes: keeper, already in library, duplicates.
    let discarded_content: HashSet<u32> = input
        .decisions
        .discard_near
        .iter()
        .filter(|&&i| i < n)
        .map(|&i| an[i].content_id)
        .collect();
    let mut keepers: Vec<usize> = Vec::new();
    let mut library_reps: Vec<(usize, i64)> = Vec::new();
    for (content, members) in &by_content {
        let open: Vec<usize> = members.iter().copied().filter(|&i| fate[i].is_none()).collect();
        if open.is_empty() {
            continue;
        }
        // Content of a Live Photo video: the other copies follow it.
        if let Some(&l) = members.iter().find(|&&i| live.contains(&i)) {
            for i in open {
                fate[i] = Some(Fate::Follow { of: l });
            }
            continue;
        }
        let k = open[0];
        if let Some(&item) = input.library_items_by_content.get(content) {
            library_reps.push((k, item));
            for i in open {
                fate[i] = Some(Fate::Exclude {
                    reason: ExclusionReason::AlreadyInLibrary,
                    keeper: None,
                    library_item: Some(item),
                });
            }
            continue;
        }
        for &i in &open[1..] {
            fate[i] = Some(Fate::Follow { of: k });
        }
        keepers.push(k);
    }

    // 4. Dismissed look-alikes: the keeper yields to another member of the group that does enter.
    let keeper_of_content: HashMap<u32, usize> = keepers.iter().map(|&k| (an[k].content_id, k)).collect();
    for &k in &keepers {
        if !discarded_content.contains(&an[k].content_id) {
            continue;
        }
        let Some(group) = input
            .near_groups
            .iter()
            .find(|g| g.members.iter().any(|&m| m < n && an[m].content_id == an[k].content_id))
        else {
            continue;
        };
        let kept = group.members.iter().filter(|&&m| m < n).find_map(|&m| {
            let c = an[m].content_id;
            if discarded_content.contains(&c) {
                None
            } else {
                keeper_of_content.get(&c).copied()
            }
        });
        if let Some(kept) = kept {
            fate[k] = Some(Fate::Exclude {
                reason: ExclusionReason::NearDuplicateDiscarded,
                keeper: Some(kept),
                library_item: None,
            });
        }
    }

    // 5. Families: master and clones (ADR-0015). Each content that enters (or is already in the
    //    library) is a candidate; they are walked from best to worst master and each is compared
    //    only against the masters already chosen, by levels: RAW twin, export,
    //    rescaled. If at a level it matches a single master it is its clone; with two or more it is
    //    a clone of none. Library ones can only be masters.
    let photo = |i: usize| matches!(kind(i), Some(MediaKind::Image | MediaKind::Raw));
    let members_of = |k: usize| -> Vec<usize> {
        by_content[&an[k].content_id].iter().copied().filter(|&i| !excluded_dir(i)).collect()
    };
    // Library items: family masters (or those without a family) are
    // anchored members; their extra versions only count for the quota and the names. Those that
    // have no copy in this batch enter as virtual "analyzed" files, with index ≥ n.
    let lib_by_item: HashMap<i64, &LibraryFile> = input.library.files.iter().map(|f| (f.item_id, f)).collect();
    let lib_anchor_ok = |item: i64| lib_by_item.get(&item).is_none_or(|f| f.family_id.is_none() || f.is_master);
    let represented: HashSet<i64> = library_reps.iter().map(|&(_, item)| item).collect();
    let mut next_content = an.iter().map(|a| a.content_id).max().map_or(0, |m| m.saturating_add(1));
    let mut virtuals: Vec<(Analyzed, i64)> = Vec::new();
    let mut lib_files: Vec<&LibraryFile> = input.library.files.iter().collect();
    lib_files.sort_by_key(|f| f.item_id);
    for f in lib_files {
        if represented.contains(&f.item_id)
            || !matches!(f.kind, Some(MediaKind::Image | MediaKind::Raw))
            || !lib_anchor_ok(f.item_id)
        {
            continue;
        }
        if let Some(a) = library_analyzed(f, next_content) {
            next_content = next_content.saturating_add(1);
            virtuals.push((a, f.item_id));
        }
    }
    let all: Vec<&Analyzed> = an.iter().chain(virtuals.iter().map(|(a, _)| a)).collect();
    let mut cands: Vec<Cand> = Vec::new();
    for &k in &keepers {
        if fate[k].is_none() && photo(k) {
            cands.push(Cand { rep: k, members: members_of(k), library: None });
        }
    }
    for &(k, item) in &library_reps {
        if photo(k) && lib_anchor_ok(item) {
            cands.push(Cand { rep: k, members: members_of(k), library: Some(item) });
        }
    }
    for (v, (_, item)) in virtuals.iter().enumerate() {
        cands.push(Cand { rep: n + v, members: vec![n + v], library: Some(*item) });
    }
    // The library first: its items are fixed masters and the new ones are compared against them.
    cands.sort_by_cached_key(|c| (c.library.is_none(), master_rank(all[c.rep])));
    // Library name of each anchored candidate, to name their new versions.
    let lib_name: HashMap<usize, (String, String, Category, Option<ResolvedDate>)> = cands
        .iter()
        .filter_map(|c| c.library.and_then(|item| lib_by_item.get(&item)).map(|f| (c.rep, library_naming(f))))
        .collect();
    // Extra versions the family of each anchor item already has in the library.
    let lib_extras_of = |item: i64| -> usize {
        let Some(fid) = lib_by_item.get(&item).and_then(|f| f.family_id) else { return 0 };
        input.library.files.iter().filter(|f| f.family_id == Some(fid) && !f.is_master).count()
    };
    let mut clone_of: Vec<Option<(usize, ExclusionReason)>> = vec![None; cands.len()];
    let mut masters_by_stem: HashMap<String, Vec<usize>> = HashMap::new();
    let mut masters_by_time: HashMap<DateTime, Vec<usize>> = HashMap::new();
    let mut masters_by_block: HashMap<(usize, u8), Vec<usize>> = HashMap::new();
    for ci in 0..cands.len() {
        let c = all[cands[ci].rep];
        let mut verdict: Verdict = None;
        if cands[ci].library.is_none() {
            // Level 1: RAW twin, by the stem of any copy.
            let mut twins: Vec<usize> = Vec::new();
            if kind(cands[ci].rep) == Some(MediaKind::Image) {
                for &j in cands[ci].members.iter().filter(|&&j| is_jpeg_like(&an[j].file.ext)) {
                    let stem = lower_stem(&an[j].file.path);
                    // The stem index is the only filter of condition 1 of ADR-0005; the
                    // copies of a RAW have the same metadata, any one is enough.
                    for &mi in masters_by_stem.get(&stem).into_iter().flatten() {
                        let ok = cands[mi].members.iter().any(|&r| is_raw_twin(&an[j], all[r]));
                        if ok && !twins.contains(&mi) {
                            twins.push(mi);
                        }
                    }
                }
            }
            verdict = decide(&twins, ExclusionReason::RawTwin);
            // Level 2: export, among masters with the same capture.
            if verdict.is_none() {
                let exports: Vec<usize> = exif_capture(c)
                    .and_then(|(dt, _)| masters_by_time.get(&dt))
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|&mi| is_export(c, all[cands[mi].rep]))
                    .collect();
                verdict = decide(&exports, ExclusionReason::Export);
            }
            // Level 3: rescaled, among masters that share a dHash block (with
            // distance ≤ 6 at least two of the eight blocks coincide).
            if verdict.is_none() {
                let mut resized: Vec<usize> = Vec::new();
                if let Some(h) = c.dhash {
                    for b in 0..8 {
                        for &mi in masters_by_block.get(&(b, (h >> (b * 8)) as u8)).into_iter().flatten() {
                            if !resized.contains(&mi) && is_resized(c, all[cands[mi].rep]) {
                                resized.push(mi);
                            }
                        }
                    }
                }
                verdict = decide(&resized, ExclusionReason::Resized);
            }
        }
        if let Some(Some(found)) = verdict {
            clone_of[ci] = Some(found);
            continue;
        }
        // No matches or ambiguous: it is the master of its own family.
        let m = all[cands[ci].rep];
        if m.media_kind() == Some(MediaKind::Raw) {
            let mut stems: Vec<String> = cands[ci].members.iter().map(|&r| lower_stem(&all[r].file.path)).collect();
            stems.sort();
            stems.dedup();
            for s in stems {
                masters_by_stem.entry(s).or_default().push(ci);
            }
        }
        if let Some((dt, _)) = exif_capture(m) {
            masters_by_time.entry(dt).or_default().push(ci);
        }
        if let Some(h) = m.dhash {
            for b in 0..8 {
                masters_by_block.entry((b, (h >> (b * 8)) as u8)).or_default().push(ci);
            }
        }
    }

    // 5b. Retention policy (ADR-0016). The previous detection builds each family around
    //     its anchor (the best master candidate); here each member is classified by version
    //     kind and the policy decides the master and what is kept. Manual decisions
    //     (chosen master, keep, clone) override the policy, but no family
    //     is left without versions.
    let policy = if input.decisions.policy.is_valid() {
        input.decisions.policy.clone()
    } else {
        RetentionPolicy::default()
    };
    let contents_of = |set: &std::collections::BTreeSet<usize>| -> HashSet<u32> {
        set.iter().filter(|&&i| i < n).map(|&i| an[i].content_id).collect()
    };
    let forced = contents_of(&input.decisions.forced_masters);
    let force_keep = contents_of(&input.decisions.force_keep);
    let force_clone = contents_of(&input.decisions.force_clone);
    let mut fam_members: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for ci in 0..cands.len() {
        if let Some((mi, _)) = clone_of[ci] {
            fam_members.entry(mi).or_default().push(ci);
        }
    }
    let priority_of = |k: VersionKind| policy.priority.iter().position(|&p| p == k).unwrap_or(usize::MAX);
    // Order of preference within the policy: kind according to `priority`, then quality.
    let order_key = |ci: usize, k: VersionKind| {
        let a = all[cands[ci].rep];
        let p = a.file.path.to_string_lossy();
        (
            priority_of(k),
            std::cmp::Reverse(pixels(a).unwrap_or(0)),
            std::cmp::Reverse(a.file.size),
            p.chars().count(),
            p.to_lowercase(),
        )
    };
    // Family per content: (anchor, kind, is master).
    let mut family_of_content: HashMap<u32, (usize, VersionKind, bool)> = HashMap::new();
    // Versiones extra conservadas: rep → (rep del maestro, tipo).
    let mut extra_of: HashMap<usize, (usize, VersionKind)> = HashMap::new();
    // Anchor → master's rep (the anchor itself if it is in the library).
    let mut family_master: HashMap<usize, usize> = HashMap::new();
    for (&anchor, clones) in &fam_members {
        let has_raw = all[cands[anchor].rep].media_kind() == Some(MediaKind::Raw);
        let anchor_kind = if has_raw {
            VersionKind::Raw
        } else if camera_like_software(all[cands[anchor].rep]) {
            VersionKind::CameraJpeg
        } else {
            VersionKind::Export
        };
        let mut members: Vec<(usize, VersionKind)> = vec![(anchor, anchor_kind)];
        for &ci in clones {
            let k = match clone_of[ci].unwrap().1 {
                ExclusionReason::RawTwin => VersionKind::CameraJpeg,
                ExclusionReason::Resized => VersionKind::Resized,
                _ => VersionKind::Export,
            };
            members.push((ci, k));
        }
        // Exclusion class of a clone according to its kind (a RAW discarded in favor of its JPG stays
        // as the JPG's `RawDiscarded`, with its own class and review; a camera JPG, as
        // `RawTwin` if there is a RAW or `Export`).
        let reason_for = |k: VersionKind| match k {
            VersionKind::Raw => ExclusionReason::RawDiscarded,
            VersionKind::CameraJpeg if has_raw => ExclusionReason::RawTwin,
            VersionKind::CameraJpeg | VersionKind::Export => ExclusionReason::Export,
            VersionKind::Resized => ExclusionReason::Resized,
            VersionKind::Enhanced => ExclusionReason::Export,
        };
        let content = |ci: usize| all[cands[ci].rep].content_id;
        let library_master = cands[anchor].library;

        // Master: the one chosen by hand or the first according to the policy. With the anchor in the
        // library, the master is it and cannot be changed.
        let mut ordered = members.clone();
        ordered.sort_by_key(|&(ci, k)| order_key(ci, k));
        let mut master = if library_master.is_some() {
            anchor
        } else {
            ordered.iter().find(|&&(ci, _)| forced.contains(&content(ci))).unwrap_or(&ordered[0]).0
        };
        let mut kept: Vec<usize> = vec![master];
        for &(ci, k) in &ordered {
            if ci != master && policy.rule(k) == KeepRule::Always {
                kept.push(ci);
            }
        }
        // The extra versions the family already has in the library take up quota.
        let mut extras = kept.len() - 1 + library_master.map_or(0, lib_extras_of);
        for &(ci, k) in &ordered {
            if ci != master
                && !kept.contains(&ci)
                && policy.rule(k) == KeepRule::AsExtra
                && policy.max_extras.is_none_or(|max| (extras as u64) < max as u64)
            {
                kept.push(ci);
                extras += 1;
            }
        }
        for &(ci, _) in &ordered {
            if force_keep.contains(&content(ci)) && !kept.contains(&ci) {
                kept.push(ci);
            }
        }
        for &(ci, _) in &ordered {
            let lib_anchor = library_master.is_some() && ci == anchor;
            if force_clone.contains(&content(ci)) && kept.len() > 1 && !lib_anchor {
                kept.retain(|&x| x != ci);
            }
        }
        if !kept.contains(&master) {
            master = ordered.iter().find(|&&(ci, _)| kept.contains(&ci)).unwrap().0;
        }
        family_master.insert(anchor, cands[master].rep);

        for &(ci, k) in &members {
            let rep = cands[ci].rep;
            family_of_content.insert(content(ci), (anchor, k, ci == master && library_master.is_none()));
            if library_master.is_some() && ci == anchor {
                continue;
            }
            if ci == master {
                fate[rep] = None;
            } else if kept.contains(&ci) {
                // Extra version: named with the master's stem (also if the master is already
                // in the library).
                fate[rep] = None;
                extra_of.insert(rep, (cands[master].rep, k));
            } else {
                fate[rep] = Some(match library_master {
                    Some(item) => Fate::Exclude { reason: reason_for(k), keeper: None, library_item: Some(item) },
                    None => Fate::Exclude { reason: reason_for(k), keeper: Some(cands[master].rep), library_item: None },
                });
            }
        }
    }

    // 6. Names of those that enter, in deterministic order (ADR-0003).
    struct Pending {
        i: usize,
        dir: String,
        base: String,
        category: Category,
        date: Option<crate::model::ResolvedDate>,
    }
    let mut pending: Vec<Pending> = Vec::new();
    for &k in &keepers {
        if fate[k].is_some() || extra_of.contains_key(&k) {
            continue;
        }
        let res = dates.get(&an[k].content_id).copied().unwrap_or(DateResolution { date: None, suggestion: None });
        let members = &by_content[&an[k].content_id];
        let screenshot = members.iter().any(|&m| {
            let name = an[m].file.path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            is_screenshot(name, an[m].meta.as_ref())
        });
        let category = match (res.date, screenshot) {
            (None, _) => Category::Undated,
            (Some(_), true) => Category::Screenshot,
            (Some(_), false) => Category::Dated,
        };
        let date = res.date;
        let dir = category_dir(category, date.as_ref().map(|d| &d.dt));
        let base = match &date {
            Some(d) => base_stem(&d.dt),
            None => sanitize_stem(an[k].file.path.file_stem().and_then(|s| s.to_str()).unwrap_or("")),
        };
        pending.push(Pending { i: k, dir, base, category, date });
    }
    let sort_key = |p: &Pending| {
        let a = &an[p.i];
        let m = a.meta.as_ref();
        (
            p.dir.to_lowercase(),
            p.base.to_lowercase(),
            m.and_then(|m| m.capture).and_then(|t| t.subsec_ms),
            m.and_then(|m| norm(&m.make)),
            m.and_then(|m| norm(&m.model)),
            m.and_then(|m| norm(&m.serial)),
            // Name before folder: those of the same day without a time (`IMG-20201120-WA0015`,
            // `-WA0016`...) get `_2`, `_3`... in the order of their original name.
            a.file.path.file_name().map(|n| n.to_string_lossy().to_lowercase()),
            a.file.path.to_string_lossy().to_lowercase(),
            a.file.path.clone(),
        )
    };
    pending.sort_by_cached_key(sort_key);
    let mut alloc = NameAllocator::new(&input.library.taken_stems);
    let mut named: HashMap<usize, (String, String, Category, Option<crate::model::ResolvedDate>)> = HashMap::new();
    for p in pending {
        let stem = alloc.allocate(&p.dir, &p.base);
        let dest_rel = join_rel(&p.dir, &stem, &normalize_ext(&an[p.i].file.ext));
        fate[p.i] = Some(Fate::Import { dest_rel, category: p.category, date: p.date });
        named.insert(p.i, (p.dir, stem, p.category, p.date));
    }
    // Extra versions: master's stem with a label (`(jpg)`, `(export)`, `(export 2)`,
    // `(reducida)`, `(raw)`), in master, priority and quality order.
    let mut extras: Vec<(usize, usize, VersionKind)> = extra_of.iter().map(|(&r, &(m, k))| (r, m, k)).collect();
    extras.sort_by_cached_key(|&(r, m, k)| {
        let a = &an[r];
        let p = a.file.path.to_string_lossy();
        (
            all[m].file.path.to_string_lossy().to_lowercase(),
            priority_of(k),
            std::cmp::Reverse(pixels(a).unwrap_or(0)),
            std::cmp::Reverse(a.file.size),
            p.chars().count(),
            p.to_lowercase(),
        )
    });
    for (r, m, k) in extras {
        let (dir, stem, category, date) = match named.get(&m).or_else(|| lib_name.get(&m)) {
            Some(v) => v.clone(),
            // Without a named master there is no stem to label: it is named as its own photo.
            None => {
                let res = dates.get(&an[r].content_id).copied().unwrap_or(DateResolution { date: None, suggestion: None });
                let category = if res.date.is_some() { Category::Dated } else { Category::Undated };
                let dir = category_dir(category, res.date.as_ref().map(|d| &d.dt));
                let base = match &res.date {
                    Some(d) => base_stem(&d.dt),
                    None => sanitize_stem(an[r].file.path.file_stem().and_then(|s| s.to_str()).unwrap_or("")),
                };
                let stem = alloc.allocate(&dir, &base);
                let dest_rel = join_rel(&dir, &stem, &normalize_ext(&an[r].file.ext));
                fate[r] = Some(Fate::Import { dest_rel, category, date: res.date });
                continue;
            }
        };
        let label = match k {
            VersionKind::Raw => "raw",
            VersionKind::CameraJpeg => "jpg",
            VersionKind::Export => "export",
            VersionKind::Resized => "reducida",
            VersionKind::Enhanced => crate::enhance::ENHANCED_LABEL,
        };
        // First free label with respect to what is already in the library and in the batch:
        // `(export)`, `(export 2)`, `(export 3)`...
        let mut count = 1u32;
        let base = loop {
            let b = if count == 1 { format!("{stem} ({label})") } else { format!("{stem} ({label} {count})") };
            if !alloc.is_taken(&dir, &b) {
                break b;
            }
            count += 1;
        };
        let extra_stem = alloc.allocate(&dir, &base);
        let dest_rel = join_rel(&dir, &extra_stem, &normalize_ext(&an[r].file.ext));
        fate[r] = Some(Fate::Import { dest_rel, category, date });
    }

    // 7. Companions.
    for i in 0..n {
        let FileClass::Companion(ck) = an[i].file.class else { continue };
        let path = &an[i].file.path;
        let dir = dir_key(path);
        let stem = lower_stem(path);
        let find = |stem: &str, want: &dyn Fn(usize) -> bool| -> Option<usize> {
            let cands = media_by_dir_stem.get(&(dir.clone(), stem.to_string()))?;
            let mut v: Vec<usize> = cands.iter().copied().filter(|&j| want(j)).collect();
            v.sort_by_key(|&j| match kind(j) {
                Some(MediaKind::Raw) => 0,
                Some(MediaKind::Video) => 1,
                _ => 2,
            });
            v.first().copied()
        };
        let primary = match ck {
            CompanionKind::SonyXml => stem
                .strip_suffix("m01")
                .and_then(|s| find(s, &|j| kind(j) == Some(MediaKind::Video))),
            CompanionKind::Xmp => {
                // `name.ext.xmp` points to a specific file; `stem.xmp` prefers the RAW.
                let full = media_by_dir_stem.values().flatten().copied().find(|&j| {
                    dir_key(&an[j].file.path) == dir
                        && an[j].file.path.file_name().and_then(|s| s.to_str()).map(|s| s.to_lowercase()) == Some(stem.clone())
                });
                full.or_else(|| find(&stem, &|_| true))
            }
            _ => find(&stem, &|_| true),
        };
        fate[i] = Some(match primary {
            Some(p) if !live.contains(&p) => Fate::CompanionOf { primary: p, kind: ck },
            _ => Fate::Orphan,
        });
    }

    // 8. Resolve follow-ups and companions.
    let mut finals: Vec<Option<Final>> = vec![None; n];
    fn resolve_final(i: usize, fate: &[Option<Fate>], finals: &mut [Option<Final>], depth: u32) -> Final {
        if let Some(f) = &finals[i] {
            return f.clone();
        }
        let f = if depth > 8 {
            Final::Orphan
        } else {
            match fate[i].clone().unwrap_or(Fate::Orphan) {
                Fate::Import { dest_rel, category, date } => Final::Import { dest_rel, category, date },
                Fate::Exclude { reason, keeper, library_item } => Final::Exclude { reason, keeper, library_item },
                Fate::Orphan => Final::Orphan,
                Fate::Follow { of } => match resolve_final(of, fate, finals, depth + 1) {
                    Final::Import { .. } | Final::Companion { .. } => {
                        Final::Exclude { reason: ExclusionReason::Duplicate, keeper: Some(of), library_item: None }
                    }
                    Final::Exclude { reason, keeper, library_item } => Final::Exclude { reason, keeper, library_item },
                    Final::Orphan => Final::Orphan,
                },
                Fate::CompanionOf { primary, kind } => match resolve_final(primary, fate, finals, depth + 1) {
                    Final::Import { dest_rel, .. } => Final::Companion { primary, kind, dest_rel },
                    // The companion of something left out does not inherit its clone class: it stays in
                    // its place and is never proposed for deletion (review, finding 3).
                    Final::Exclude { .. } => Final::Exclude {
                        reason: ExclusionReason::CompanionOfExcluded,
                        keeper: Some(primary),
                        library_item: None,
                    },
                    Final::Companion { .. } | Final::Orphan => Final::Orphan,
                },
            }
        };
        finals[i] = Some(f.clone());
        f
    }
    for i in 0..n {
        resolve_final(i, &fate, &mut finals, 0);
    }
    // Destination of companions: the primary's stem + own extension; if two companions
    // collide, the second (in path order) becomes an orphan.
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| path_order(&an[a].file.path, &an[b].file.path));
    let mut used_companion_dests: HashSet<String> = HashSet::new();
    for &i in &order {
        if let Some(Final::Companion { primary, kind, dest_rel }) = finals[i].clone() {
            let (dir, file) = dest_rel.rsplit_once('/').unwrap_or(("", dest_rel.as_str()));
            let primary_stem = file.rsplit_once('.').map(|(s, _)| s).unwrap_or(file);
            let dest = join_rel(dir, primary_stem, &normalize_ext(&an[i].file.ext));
            if dest.eq_ignore_ascii_case(&dest_rel) || !used_companion_dests.insert(dest.to_lowercase()) {
                finals[i] = Some(Final::Orphan);
            } else {
                finals[i] = Some(Final::Companion { primary, kind, dest_rel: dest });
            }
        }
    }

    // 9. Entries in path order and entry indexes.
    let mut entry_of: Vec<Option<usize>> = vec![None; n];
    let mut kept: Vec<usize> = Vec::new();
    for &i in &order {
        if !matches!(finals[i], Some(Final::Orphan) | None) {
            entry_of[i] = Some(kept.len());
            kept.push(i);
        }
    }
    let mut summary = PlanSummary {
        scanned: n as u64 + input.other_files,
        other_files: input.other_files,
        near_groups: input.near_groups.len() as u64,
        ..PlanSummary::default()
    };
    // Family ids in path order of the master (or of the anchor in the library).
    let mut fam_keys: Vec<(usize, usize)> = family_master.iter().map(|(&a, &m)| (a, m)).collect();
    fam_keys.sort_by(|x, y| path_order(&all[x.1].file.path, &all[y.1].file.path));
    let family_ids: HashMap<usize, u32> = fam_keys.iter().enumerate().map(|(n, &(a, _))| (a, n as u32 + 1)).collect();

    let mut entries = Vec::with_capacity(kept.len());
    for &i in &kept {
        let a = &an[i];
        let media = is_media(i);
        let action = match finals[i].clone().unwrap() {
            Final::Import { dest_rel, category, date } => {
                summary.to_import += 1;
                summary.to_import_bytes += a.file.size;
                match category {
                    Category::Undated => summary.undated += 1,
                    Category::Screenshot => summary.screenshots += 1,
                    Category::Dated => {}
                }
                match kind(i) {
                    Some(MediaKind::Image) => summary.images += 1,
                    Some(MediaKind::Raw) => summary.raws += 1,
                    Some(MediaKind::Video) => summary.videos += 1,
                    None => {}
                }
                PlanAction::Import { dest_rel, category, date }
            }
            Final::Companion { primary, kind, dest_rel } => {
                summary.companions += 1;
                summary.to_import_bytes += a.file.size;
                PlanAction::Companion { primary: entry_of[primary].expect("principal sin entrada"), kind, dest_rel }
            }
            Final::Exclude { reason, keeper, library_item } => {
                if reason == ExclusionReason::CompanionOfExcluded {
                    summary.companions_excluded += 1;
                }
                if media && is_clone_reason(reason) {
                    summary.clone_bytes += a.file.size;
                }
                if media {
                    match reason {
                        ExclusionReason::Duplicate => summary.duplicates += 1,
                        ExclusionReason::AlreadyInLibrary => summary.already_in_library += 1,
                        ExclusionReason::RawTwin => summary.raw_twins += 1,
                        ExclusionReason::RawDiscarded => summary.raw_discarded += 1,
                        ExclusionReason::CompanionOfExcluded => {}
                        ExclusionReason::Export => summary.exports += 1,
                        ExclusionReason::Resized => summary.resized += 1,
                        ExclusionReason::NearDuplicateDiscarded => summary.near_discarded += 1,
                        ExclusionReason::ExcludedFolder => summary.excluded_folder += 1,
                    }
                }
                PlanAction::Exclude { reason, keeper: keeper.and_then(|k| entry_of[k]), library_item }
            }
            Final::Orphan => unreachable!(),
        };
        // Family: all members that enter or are clones (also their identical copies).
        let in_family = match &action {
            PlanAction::Import { .. } => true,
            PlanAction::Exclude { reason, .. } => is_clone_reason(*reason),
            PlanAction::Companion { .. } => false,
        };
        let family = if media && in_family {
            family_of_content.get(&a.content_id).map(|&(anchor, kind, is_master)| FamilyRef {
                library_item: cands[anchor].library,
                id: family_ids[&anchor],
                kind,
                master: is_master && matches!(action, PlanAction::Import { .. }),
            })
        } else {
            None
        };
        entries.push(PlanEntry {
            source_index: i,
            source: a.file.path.clone(),
            size: a.file.size,
            hash: a.hash,
            action,
            family,
        });
    }
    summary.other_files += (n - kept.len()) as u64;

    // Look-alikes continue for what was not left as a clone of another photo (bursts): the family
    // clones are removed from each group and groups left with a single member are discarded.
    let family_clone = |m: usize| {
        matches!(
            finals.get(m),
            Some(Some(Final::Exclude {
                reason: ExclusionReason::RawTwin
                    | ExclusionReason::RawDiscarded
                    | ExclusionReason::Export
                    | ExclusionReason::Resized,
                ..
            }))
        )
    };
    let near_groups: Vec<NearGroup> = input
        .near_groups
        .iter()
        .map(|g| NearGroup { id: g.id, members: g.members.iter().copied().filter(|&m| m < n && !family_clone(m)).collect() })
        .filter(|g| g.members.len() > 1)
        .collect();
    summary.near_groups = near_groups.len() as u64;

    Plan { entries, near_groups, summary }
}

/// Folders with media (directly inside), with their count and whether they are excluded, in
/// path order. Used for the folders view of the review.
pub fn folders(analyzed: &[Analyzed], decisions: &PlanDecisions) -> Vec<(PathBuf, u64, bool)> {
    let mut map: BTreeMap<String, (PathBuf, u64)> = BTreeMap::new();
    for a in analyzed {
        if !matches!(a.file.class, FileClass::Media(_)) {
            continue;
        }
        let Some(dir) = a.file.path.parent() else { continue };
        map.entry(dir.to_string_lossy().to_lowercase()).or_insert_with(|| (dir.to_path_buf(), 0)).1 += 1;
    }
    map.into_values()
        .map(|(d, c)| {
            let ex = decisions.excluded_dirs.iter().any(|e| is_under(&d, e));
            (d, c, ex)
        })
        .collect()
}

#[cfg(test)]
mod tests;
