//! Sesión de importación en memoria: el análisis, las decisiones del usuario y el plan, que se
//! recalcula ante cada decisión. Todo aquí es lógica pura (sin ventana ni disco) para poder
//! probarla: la capa de comandos solo la invoca y serializa lo que devuelve.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use acervo_core::db::{fmt_capture, kind_str};
use acervo_core::model::{
    Analyzed, Category, DateSource, DateTime, ExclusionReason, ImportMode, LibraryIndex, Plan, PlanAction,
    PlanDecisions, PlanSummary, RetentionPolicy,
};
use acervo_core::pipeline::Analysis;
use acervo_core::plan::{self, PlanInput};
use acervo_core::scan::is_under;
use acervo_meta::TimeBasis;
use serde::Serialize;

pub type UtcToLocal = dyn Fn(i64) -> DateTime + Send + Sync;

/// Una carpeta de origen para la revisión (incluye lo que hay debajo).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceFolder {
    pub path: String,
    pub count: u64,
    pub excluded: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanView {
    pub mode: ImportMode,
    pub retention: RetentionPolicy,
    pub sources: Vec<String>,
    pub summary: PlanSummary,
    pub folders: Vec<SourceFolder>,
    pub bytes_needed: u64,
    pub bytes_free: u64,
    pub errors: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanRow {
    pub index: i64,
    pub source: String,
    pub size: u64,
    pub hash: String,
    pub kind: Option<&'static str>,
    pub dest: Option<String>,
    pub capture: Option<String>,
    pub date_source: Option<DateSource>,
    pub reason: Option<ExclusionReason>,
    pub keeper: Option<String>,
    pub suggestion: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NearMember {
    pub index: usize,
    pub source: String,
    pub hash: String,
    pub size: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub capture: Option<String>,
    pub camera: Option<String>,
    pub discarded: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NearGroupView {
    pub id: u32,
    pub members: Vec<NearMember>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FamilyMemberView {
    /// Índice en el análisis; -1 para el maestro que ya está en la biblioteca.
    pub index: i64,
    pub source: String,
    pub hash: String,
    pub size: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub capture: Option<String>,
    pub camera: Option<String>,
    pub software: Option<String>,
    pub kind: acervo_core::model::VersionKind,
    pub master: bool,
    pub kept: bool,
    pub manual: bool,
    pub reason: Option<ExclusionReason>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloneFamilyView {
    pub id: u32,
    pub members: Vec<FamilyMemberView>,
}

/// Página de resultados: total y la porción pedida.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page<T> {
    pub total: u64,
    pub rows: T,
}

/// Secciones de la revisión (contrato `PlanSection`).
pub const SECTIONS: [&str; 10] =
    ["import", "duplicates", "raw_twins", "exports", "resized", "undated", "screenshots", "companions", "excluded", "errors"];

/// Biblioteca a la que pertenece una sesión: raíz y generación de la apertura (ADR-0024).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionOwner {
    pub root: PathBuf,
    pub generation: u64,
}

pub struct ImportSession {
    pub sources: Vec<PathBuf>,
    pub mode: ImportMode,
    pub analysis: Analysis,
    pub library: LibraryIndex,
    pub decisions: PlanDecisions,
    pub plan: Plan,
    utc_to_local: Box<UtcToLocal>,
    now_unix: i64,
    /// Biblioteca para la que se analizó; un plan nunca se ejecuta en otra.
    pub owner: Option<SessionOwner>,
    /// Índice del análisis por contenido, para el protocolo (miniaturas de la revisión).
    by_hash: HashMap<acervo_core::model::Hash32, usize>,
}

fn camera(a: &Analyzed) -> Option<String> {
    let m = a.meta.as_ref()?;
    match (m.make.as_deref(), m.model.as_deref()) {
        (Some(make), Some(model)) if model.to_lowercase().contains(&make.to_lowercase()) => Some(model.to_string()),
        (Some(make), Some(model)) => Some(format!("{make} {model}")),
        (None, Some(model)) => Some(model.to_string()),
        (Some(make), None) => Some(make.to_string()),
        (None, None) => None,
    }
}

impl ImportSession {
    pub fn new(
        sources: Vec<PathBuf>,
        mode: ImportMode,
        analysis: Analysis,
        library: LibraryIndex,
        policy: RetentionPolicy,
        utc_to_local: Box<UtcToLocal>,
        now_unix: i64,
    ) -> Self {
        let decisions = PlanDecisions { policy, ..Default::default() };
        let mut by_hash = HashMap::with_capacity(analysis.analyzed.len());
        for (i, a) in analysis.analyzed.iter().enumerate() {
            by_hash.entry(a.hash).or_insert(i);
        }
        let mut s = Self {
            sources,
            mode,
            analysis,
            library,
            decisions,
            plan: Plan::default(),
            utc_to_local,
            now_unix,
            owner: None,
            by_hash,
        };
        s.replan();
        s
    }

    /// Archivo analizado con ese contenido (el primero), sin recorrer todo el análisis.
    pub fn analyzed_by_hash(&self, hash: &acervo_core::model::Hash32) -> Option<&Analyzed> {
        self.by_hash.get(hash).and_then(|&i| self.analysis.analyzed.get(i))
    }

    /// Comprueba que la sesión sea de la biblioteca abierta ahora (misma raíz y misma
    /// apertura). Una sesión sin dueño no se acepta.
    pub fn check_owner(&self, root: &Path, generation: u64) -> Result<(), String> {
        match &self.owner {
            Some(o) if o.generation == generation && o.root == root => Ok(()),
            _ => Err("el plan de importación es de otra biblioteca o de una apertura anterior; vuelve a analizar".into()),
        }
    }

    /// Recalcula el plan con las decisiones actuales.
    pub fn replan(&mut self) {
        let tz = &self.utc_to_local;
        let f = |u: i64| tz(u);
        let input = PlanInput {
            analyzed: &self.analysis.analyzed,
            library: &self.library,
            library_items_by_content: &self.analysis.library_items_by_content,
            near_groups: &self.analysis.near_groups,
            decisions: &self.decisions,
            utc_to_local: &f,
            now_unix: self.now_unix,
            other_files: self.analysis.others.len() as u64,
        };
        self.plan = plan::build(&input);
    }

    fn capture_of(&self, i: usize) -> Option<String> {
        let a = self.analysis.analyzed.get(i)?;
        let ts = a.meta.as_ref()?.capture?;
        let dt = match ts.basis {
            TimeBasis::Local => ts.dt,
            TimeBasis::Utc => (self.utc_to_local)(ts.dt.to_unix()),
        };
        Some(fmt_capture(&dt))
    }

    /// Carpetas con medios y todas sus carpetas superiores hasta la raíz de origen, con la
    /// cantidad de medios directamente o debajo de cada una.
    pub fn folders(&self) -> Vec<SourceFolder> {
        let direct = plan::folders(&self.analysis.analyzed, &self.decisions);
        let mut total: BTreeMap<String, (PathBuf, u64)> = BTreeMap::new();
        for (dir, count, _) in &direct {
            let root = self.sources.iter().find(|s| is_under(dir, s));
            let mut cur: Option<&Path> = Some(dir.as_path());
            while let Some(d) = cur {
                total.entry(d.to_string_lossy().to_lowercase()).or_insert_with(|| (d.to_path_buf(), 0)).1 += count;
                match root {
                    Some(r) if d.to_string_lossy().to_lowercase() == r.to_string_lossy().to_lowercase() => break,
                    Some(_) => cur = d.parent(),
                    None => break,
                }
            }
        }
        total
            .into_values()
            .map(|(p, count)| SourceFolder {
                excluded: self.decisions.excluded_dirs.iter().any(|e| is_under(&p, e)),
                path: p.display().to_string(),
                count,
            })
            .collect()
    }

    pub fn view(&self, bytes_free: u64) -> PlanView {
        PlanView {
            mode: self.mode,
            retention: self.decisions.policy.clone(),
            sources: self.sources.iter().map(|s| s.display().to_string()).collect(),
            summary: self.plan.summary.clone(),
            folders: self.folders(),
            bytes_needed: self.plan.summary.to_import_bytes,
            bytes_free,
            errors: self.analysis.errors.len() as u64,
        }
    }

    fn in_section(section: &str, action: &PlanAction) -> bool {
        use ExclusionReason as R;
        matches!(
            (section, action),
            ("import", PlanAction::Import { category: Category::Dated, .. })
                | ("undated", PlanAction::Import { category: Category::Undated, .. })
                | ("screenshots", PlanAction::Import { category: Category::Screenshot, .. })
                | ("companions", PlanAction::Companion { .. })
                | ("duplicates", PlanAction::Exclude { reason: R::Duplicate | R::AlreadyInLibrary, .. })
                | ("raw_twins", PlanAction::Exclude { reason: R::RawTwin, .. })
                | ("exports", PlanAction::Exclude { reason: R::Export, .. })
                | ("resized", PlanAction::Exclude { reason: R::Resized, .. })
                | (
                    "excluded",
                    PlanAction::Exclude {
                        reason: R::ExcludedFolder | R::NearDuplicateDiscarded | R::RawDiscarded | R::CompanionOfExcluded,
                        ..
                    }
                )
        )
    }

    /// Filas paginadas de una sección de la revisión.
    pub fn rows(&self, section: &str, offset: u64, limit: u64) -> Result<Page<Vec<PlanRow>>, String> {
        if !SECTIONS.contains(&section) {
            return Err(format!("sección desconocida: {section}"));
        }
        let limit = limit.clamp(1, 500);
        if section == "errors" {
            let errs = &self.analysis.errors;
            let rows = errs
                .iter()
                .skip(offset as usize)
                .take(limit as usize)
                .map(|(p, e)| PlanRow {
                    index: -1,
                    source: p.display().to_string(),
                    size: 0,
                    hash: String::new(),
                    kind: None,
                    dest: None,
                    capture: None,
                    date_source: None,
                    reason: None,
                    keeper: None,
                    suggestion: None,
                    error: Some(e.clone()),
                })
                .collect();
            return Ok(Page { total: errs.len() as u64, rows });
        }
        let matching: Vec<_> = self.plan.entries.iter().filter(|e| Self::in_section(section, &e.action)).collect();
        let rows = matching
            .iter()
            .skip(offset as usize)
            .take(limit as usize)
            .map(|e| {
                let a = &self.analysis.analyzed[e.source_index];
                let (dest, capture, date_source, reason, keeper) = match &e.action {
                    PlanAction::Import { dest_rel, date, .. } => (
                        Some(dest_rel.clone()),
                        date.map(|d| fmt_capture(&d.dt)),
                        date.map(|d| d.source),
                        None,
                        None,
                    ),
                    PlanAction::Companion { dest_rel, primary, .. } => (
                        Some(dest_rel.clone()),
                        None,
                        None,
                        None,
                        self.plan.entries.get(*primary).map(|p| p.source.display().to_string()),
                    ),
                    PlanAction::Exclude { reason, keeper, library_item } => (
                        None,
                        self.capture_of(e.source_index),
                        None,
                        Some(*reason),
                        keeper
                            .and_then(|k| self.plan.entries.get(k))
                            .map(|k| k.source.display().to_string())
                            .or_else(|| library_item.map(|id| format!("biblioteca (ítem {id})"))),
                    ),
                };
                let suggestion = match (&e.action, a.file.mtime) {
                    (PlanAction::Import { category: Category::Undated, .. }, Some(m)) => {
                        Some(fmt_capture(&(self.utc_to_local)(m)))
                    }
                    _ => None,
                };
                PlanRow {
                    index: e.source_index as i64,
                    source: e.source.display().to_string(),
                    size: e.size,
                    hash: e.hash.to_hex(),
                    kind: a.media_kind().map(kind_str),
                    dest,
                    capture,
                    date_source,
                    reason,
                    keeper,
                    suggestion,
                    error: a.meta_error.clone(),
                }
            })
            .collect();
        Ok(Page { total: matching.len() as u64, rows })
    }

    pub fn near_groups(&self) -> Vec<NearGroupView> {
        self.plan
            .near_groups
            .iter()
            .map(|g| NearGroupView {
                id: g.id,
                members: g
                    .members
                    .iter()
                    .filter_map(|&i| {
                        let a = self.analysis.analyzed.get(i)?;
                        Some(NearMember {
                            index: i,
                            source: a.file.path.display().to_string(),
                            hash: a.hash.to_hex(),
                            size: a.file.size,
                            width: a.meta.as_ref().and_then(|m| m.width),
                            height: a.meta.as_ref().and_then(|m| m.height),
                            capture: self.capture_of(i),
                            camera: camera(a),
                            discarded: self.decisions.discard_near.contains(&i),
                        })
                    })
                    .collect(),
            })
            .collect()
    }

    /// Fija qué miembros de un grupo de parecidas se descartan (reemplaza la decisión previa
    /// del grupo).
    pub fn set_near_decision(&mut self, group_id: u32, discard: &[usize]) -> Result<(), String> {
        let group = self
            .plan
            .near_groups
            .iter()
            .find(|g| g.id == group_id)
            .or_else(|| self.analysis.near_groups.iter().find(|g| g.id == group_id))
            .ok_or_else(|| format!("no existe el grupo de parecidas {group_id}"))?
            .clone();
        if let Some(bad) = discard.iter().find(|i| !group.members.contains(i)) {
            return Err(format!("el archivo {bad} no pertenece al grupo {group_id}"));
        }
        for m in &group.members {
            self.decisions.discard_near.remove(m);
        }
        self.decisions.discard_near.extend(discard.iter().copied());
        self.replan();
        Ok(())
    }

    /// Familias con al menos un clon, paginadas. Con `reason`, solo las que tienen un clon de
    /// esa clase: así el total y las páginas coinciden con el filtro de la interfaz.
    pub fn families(&self, offset: u64, limit: u64, reason: Option<ExclusionReason>) -> Page<Vec<CloneFamilyView>> {
        let mut all = plan::families(&self.plan, &self.analysis.analyzed, &self.decisions);
        if let Some(r) = reason {
            all.retain(|f| f.members.iter().any(|m| !m.kept && m.reason == Some(r)));
        }
        let limit = limit.clamp(1, 200);
        let rows = all
            .iter()
            .skip(offset as usize)
            .take(limit as usize)
            .map(|f| {
                let mut members = Vec::new();
                if let Some(item) = f.library_item {
                    if !f.members.iter().any(|m| m.master) {
                        members.push(FamilyMemberView {
                            index: -1,
                            source: format!("Biblioteca (ítem {item})"),
                            hash: String::new(),
                            size: 0,
                            width: None,
                            height: None,
                            capture: None,
                            camera: None,
                            software: None,
                            kind: f.members.first().map(|m| m.kind).unwrap_or(acervo_core::model::VersionKind::CameraJpeg),
                            master: true,
                            kept: true,
                            manual: false,
                            reason: None,
                        });
                    }
                }
                for m in &f.members {
                    let a = &self.analysis.analyzed[m.index];
                    members.push(FamilyMemberView {
                        index: m.index as i64,
                        source: a.file.path.display().to_string(),
                        hash: a.hash.to_hex(),
                        size: a.file.size,
                        width: a.meta.as_ref().and_then(|x| x.width),
                        height: a.meta.as_ref().and_then(|x| x.height),
                        capture: self.capture_of(m.index),
                        camera: camera(a),
                        software: a.meta.as_ref().and_then(|x| x.software.clone()),
                        kind: m.kind,
                        master: m.master,
                        kept: m.kept,
                        manual: m.manual,
                        reason: m.reason,
                    });
                }
                CloneFamilyView { id: f.id, members }
            })
            .collect();
        Page { total: all.len() as u64, rows }
    }

    pub fn set_retention(&mut self, policy: RetentionPolicy) -> Result<(), String> {
        if !policy.is_valid() {
            return Err("la política debe ordenar los cuatro tipos de versión sin repetir".into());
        }
        self.decisions.policy = policy;
        self.replan();
        Ok(())
    }

    fn kept_in_plan(&self, index: usize) -> Option<bool> {
        self.plan
            .entries
            .iter()
            .find(|e| e.source_index == index)
            .map(|e| matches!(e.action, PlanAction::Import { .. }))
    }

    /// Decisión manual sobre una versión: `Some(true)` conservar, `Some(false)` clon, `None`
    /// volver a la política. Rechaza dejar una familia sin ninguna versión conservada.
    pub fn set_member_kept(&mut self, index: i64, kept: Option<bool>) -> Result<(), String> {
        if index < 0 || index as usize >= self.analysis.analyzed.len() {
            return Err("esa versión no se puede cambiar (ya está en la biblioteca o no existe)".into());
        }
        let i = index as usize;
        let before = self.decisions.clone();
        self.decisions.force_keep.remove(&i);
        self.decisions.force_clone.remove(&i);
        match kept {
            Some(true) => {
                self.decisions.force_keep.insert(i);
            }
            Some(false) => {
                self.decisions.force_clone.insert(i);
            }
            None => {}
        }
        self.replan();
        if kept == Some(false) && self.kept_in_plan(i) == Some(true) {
            self.decisions = before;
            self.replan();
            return Err("es la única versión que se conserva de esta foto: elige otra antes de quitarla".into());
        }
        Ok(())
    }

    /// Elige a mano el maestro de una familia.
    pub fn set_master(&mut self, family_id: u32, index: i64) -> Result<(), String> {
        let fams = plan::families(&self.plan, &self.analysis.analyzed, &self.decisions);
        let fam = fams.iter().find(|f| f.id == family_id).ok_or_else(|| format!("no existe la familia {family_id}"))?;
        if index < 0 || !fam.members.iter().any(|m| m.index as i64 == index) {
            return Err("ese archivo no es una versión de esta familia".into());
        }
        for m in &fam.members {
            self.decisions.forced_masters.remove(&m.index);
        }
        self.decisions.forced_masters.insert(index as usize);
        self.replan();
        Ok(())
    }

    pub fn set_excluded_dirs(&mut self, dirs: Vec<PathBuf>) {
        self.decisions.excluded_dirs = dirs;
        self.replan();
    }

    /// Hashes de la sesión que pueden pedir miniatura (para validar `acervo://thumb`).
    pub fn file_for_hash(&self) -> HashMap<String, usize> {
        self.analysis.analyzed.iter().enumerate().map(|(i, a)| (a.hash.to_hex(), i)).collect()
    }
}

#[cfg(test)]
mod tests;
