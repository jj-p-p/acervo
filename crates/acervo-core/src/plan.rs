//! Plan de importación: función pura del análisis y las decisiones del usuario (ADR-0003 a
//! ADR-0006). Mismo input, mismo plan, sin importar el orden de `analyzed`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use acervo_meta::TimeOrigin;

use crate::dates::resolve;
use crate::dedupe::preferred_copy;
use crate::model::{
    Analyzed, Category, CompanionKind, DateResolution, DateTime, ExclusionReason, FileClass, LibraryIndex,
    MediaKind, NearGroup, Plan, PlanAction, PlanDecisions, PlanEntry, PlanSummary,
};
use crate::naming::{
    base_stem, category_dir, is_screenshot, join_rel, normalize_ext, sanitize_stem, NameAllocator,
};
use crate::scan::is_under;

/// Diferencia máxima, en segundos, entre una imagen y su video de Live Photo.
pub const LIVE_PHOTO_MAX_SECONDS: i64 = 3;

pub struct PlanInput<'a> {
    pub analyzed: &'a [Analyzed],
    pub library: &'a LibraryIndex,
    /// `content_id` → item de la biblioteca con el mismo contenido (de `dedupe::confirm`).
    pub library_items_by_content: &'a HashMap<u32, i64>,
    pub near_groups: &'a [NearGroup],
    pub decisions: &'a PlanDecisions,
    pub utc_to_local: &'a dyn Fn(i64) -> DateTime,
    pub now_unix: i64,
    /// Archivos que no son medios ni compañeros (para el resumen).
    pub other_files: u64,
}

/// Destino intermedio de cada analizado antes de traducirse a `PlanAction`. Los índices son
/// de `analyzed`.
#[derive(Clone, Debug)]
enum Fate {
    Import { dest_rel: String, category: Category, date: Option<crate::model::ResolvedDate> },
    Exclude { reason: ExclusionReason, keeper: Option<usize>, library_item: Option<i64> },
    /// Duplicado de `of`: si `of` entra, se excluye como duplicado de él; si no, hereda su
    /// exclusión.
    Follow { of: usize },
    /// Compañero de `primary`: lo acompaña o hereda su exclusión.
    CompanionOf { primary: usize, kind: CompanionKind },
    /// Compañero sin principal: ni se importa ni se toca.
    Orphan,
}

#[derive(Clone, Debug)]
enum Final {
    Import { dest_rel: String, category: Category, date: Option<crate::model::ResolvedDate> },
    Companion { primary: usize, kind: CompanionKind, dest_rel: String },
    Exclude { reason: ExclusionReason, keeper: Option<usize>, library_item: Option<i64> },
    Orphan,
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

/// Distancia de Hamming máxima entre los dHash de un RAW y su JPG gemelo.
pub const TWIN_MAX_DISTANCE: u32 = 12;
/// Diferencia relativa máxima de proporción entre un RAW y su JPG gemelo.
pub const TWIN_ASPECT_TOLERANCE: f64 = 0.02;

/// Fecha EXIF de captura (original o, si falta, digitalizada) y subsegundo, para comparar
/// gemelos.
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

/// Condiciones 2 a 6 de ADR-0005 (la raíz, condición 1, se comprueba fuera). Ante cualquier
/// duda devuelve `false`: el JPG se importa como foto independiente y nunca se pierde.
fn is_raw_twin(jpg: &Analyzed, raw: &Analyzed) -> bool {
    // 2. Misma fecha EXIF al segundo, en ambos; mismo subsegundo si ambos lo tienen.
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
    // 3. Misma marca y modelo, presentes en ambos.
    let (Some(a), Some(b), Some(c), Some(d)) = (norm(&mj.make), norm(&mr.make), norm(&mj.model), norm(&mr.model)) else {
        return false;
    };
    if a != b || c != d {
        return false;
    }
    // 4. Mismo número de serie si ambos lo tienen.
    if let (Some(a), Some(b)) = (norm(&mj.serial), norm(&mr.serial)) {
        if a != b {
            return false;
        }
    }
    // 5. Software del JPG ausente o igual al del RAW.
    let software_ok = match (norm(&mj.software), norm(&mr.software)) {
        (None, _) => true,
        (Some(sj), Some(sr)) => sj == sr,
        (Some(_), None) => false,
    };
    if !software_ok {
        return false;
    }
    // 6. Verificación visual: dHash cercano y proporción igual (o invertida, por si el códec
    //    RAW no aplica la orientación).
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

// Los índices recorren a la vez `analyzed`, `fate` y otros vectores paralelos.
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

    // Fechas por contenido, con todas las copias como evidencia.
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

    // Medios por carpeta y raíz (para compañeros y Live Photos).
    let mut media_by_dir_stem: HashMap<(String, String), Vec<usize>> = HashMap::new();
    for i in 0..n {
        if is_media(i) {
            media_by_dir_stem.entry((dir_key(&an[i].file.path), lower_stem(&an[i].file.path))).or_default().push(i);
        }
    }
    for v in media_by_dir_stem.values_mut() {
        v.sort_by(|&a, &b| path_order(&an[a].file.path, &an[b].file.path));
    }

    // 2. Live Photos: video MOV/MP4 junto a una imagen (no RAW) con la misma raíz.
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
                match (date_of(i), date_of(j)) {
                    (Some(a), Some(b)) => (a.dt.to_unix() - b.dt.to_unix()).abs() <= LIVE_PHOTO_MAX_SECONDS,
                    _ => true,
                }
            }
        });
        if let Some(j) = photo {
            fate[i] = Some(Fate::CompanionOf { primary: j, kind: CompanionKind::LiveVideo });
            live.insert(i);
        }
    }

    // 3. Clases de contenido: guardián, ya en biblioteca, duplicados.
    let discarded_content: HashSet<u32> = input
        .decisions
        .discard_near
        .iter()
        .filter(|&&i| i < n)
        .map(|&i| an[i].content_id)
        .collect();
    let mut keepers: Vec<usize> = Vec::new();
    for (content, members) in &by_content {
        let open: Vec<usize> = members.iter().copied().filter(|&i| fate[i].is_none()).collect();
        if open.is_empty() {
            continue;
        }
        // Contenido de un video de Live Photo: las demás copias lo siguen.
        if let Some(&l) = members.iter().find(|&&i| live.contains(&i)) {
            for i in open {
                fate[i] = Some(Fate::Follow { of: l });
            }
            continue;
        }
        let k = open[0];
        if let Some(&item) = input.library_items_by_content.get(content) {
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

    // 4. Parecidas descartadas: el guardián cede ante otro miembro del grupo que sí entra.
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

    // 5. Gemelos RAW + JPG/HEIC. El RAW puede estar en cualquier carpeta; vale si entra en
    //    este lote o si su contenido ya está en la biblioteca.
    let mut raws_by_stem: HashMap<String, Vec<usize>> = HashMap::new();
    for i in 0..n {
        if !is_media(i) || kind(i) != Some(MediaKind::Raw) || excluded_dir(i) {
            continue;
        }
        let c = an[i].content_id;
        let raw_kept = input.library_items_by_content.contains_key(&c)
            || keeper_of_content
                .get(&c)
                .map(|&k| fate[k].is_none())
                .unwrap_or(false);
        if raw_kept {
            raws_by_stem.entry(lower_stem(&an[i].file.path)).or_default().push(i);
        }
    }
    for v in raws_by_stem.values_mut() {
        v.sort_by(|&a, &b| path_order(&an[a].file.path, &an[b].file.path));
    }
    for &k in &keepers {
        if fate[k].is_some() || kind(k) != Some(MediaKind::Image) {
            continue;
        }
        // Un JPG se empareja con un único contenido RAW: si cumple con dos RAW distintos
        // (p. ej. cinco `_DSC0003` de cámaras o tarjetas distintas), no se empareja con ninguno.
        let members = &by_content[&an[k].content_id];
        let mut matched: Vec<usize> = members
            .iter()
            .filter(|&&j| is_jpeg_like(&an[j].file.ext))
            .flat_map(|&j| {
                raws_by_stem
                    .get(&lower_stem(&an[j].file.path))
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(move |&r| is_raw_twin(&an[j], &an[r]))
            })
            .collect();
        matched.sort_by(|&a, &b| path_order(&an[a].file.path, &an[b].file.path));
        let distinct: HashSet<u32> = matched.iter().map(|&r| an[r].content_id).collect();
        let twin_raw = if distinct.len() == 1 { matched.first().copied() } else { None };
        if let Some(r) = twin_raw {
            let c = an[r].content_id;
            fate[k] = Some(match input.library_items_by_content.get(&c) {
                Some(&item) => Fate::Exclude { reason: ExclusionReason::RawTwin, keeper: None, library_item: Some(item) },
                None => Fate::Exclude { reason: ExclusionReason::RawTwin, keeper: keeper_of_content.get(&c).copied(), library_item: None },
            });
        }
    }

    // 6. Nombres de los que entran, en orden determinista (ADR-0003).
    struct Pending {
        i: usize,
        dir: String,
        base: String,
        category: Category,
        date: Option<crate::model::ResolvedDate>,
    }
    let mut pending: Vec<Pending> = Vec::new();
    for &k in &keepers {
        if fate[k].is_some() {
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
            a.file.path.to_string_lossy().to_lowercase(),
            a.file.path.clone(),
        )
    };
    pending.sort_by_cached_key(sort_key);
    let mut alloc = NameAllocator::new(&input.library.taken_stems);
    for p in pending {
        let stem = alloc.allocate(&p.dir, &p.base);
        let dest_rel = join_rel(&p.dir, &stem, &normalize_ext(&an[p.i].file.ext));
        fate[p.i] = Some(Fate::Import { dest_rel, category: p.category, date: p.date });
    }

    // 7. Compañeros.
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
                // `nombre.ext.xmp` apunta a un archivo concreto; `raiz.xmp` prefiere el RAW.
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

    // 8. Resolver seguimientos y compañeros.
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
                    Final::Exclude { reason, keeper, library_item } => Final::Exclude { reason, keeper, library_item },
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
    // Destino de los compañeros: raíz del principal + extensión propia; si dos compañeros
    // chocan, el segundo (en orden de ruta) queda huérfano.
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

    // 9. Entradas en orden de ruta e índices de entrada.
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
                if media {
                    match reason {
                        ExclusionReason::Duplicate => summary.duplicates += 1,
                        ExclusionReason::AlreadyInLibrary => summary.already_in_library += 1,
                        ExclusionReason::RawTwin => summary.raw_twins += 1,
                        ExclusionReason::NearDuplicateDiscarded => summary.near_discarded += 1,
                        ExclusionReason::ExcludedFolder => summary.excluded_folder += 1,
                    }
                }
                PlanAction::Exclude { reason, keeper: keeper.and_then(|k| entry_of[k]), library_item }
            }
            Final::Orphan => unreachable!(),
        };
        entries.push(PlanEntry { source_index: i, source: a.file.path.clone(), size: a.file.size, hash: a.hash, action });
    }
    summary.other_files += (n - kept.len()) as u64;

    Plan { entries, near_groups: input.near_groups.to_vec(), summary }
}

/// Carpetas con medios (directamente dentro), con su cantidad y si están excluidas, en
/// orden de ruta. Sirve para la vista de carpetas de la revisión.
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
