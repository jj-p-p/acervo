//! Mejorar la calidad de videos (ADR-0022): capacidades del equipo, vista previa de lo que se
//! hará con cada video y el trabajo largo que genera las versiones mejoradas, de a un video,
//! con avance, pausa entre videos, cancelación y registro de actividad. Cada versión entra a
//! la biblioteca como versión de su original (`acervo_core::derived`); los originales nunca
//! se modifican.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use acervo_core::derived::{self, GeneratedMeta};
use acervo_core::enhance::{plan, upscaler_label, EnhanceCaps, EnhanceOptions, EnhancePlan, EnhanceSource, Upscaler};
use acervo_core::execute::{Problem, SPACE_MARGIN};
use acervo_core::library::Library;
use acervo_core::platform::FsOps;
use acervo_win::enhance::{capabilities, enhance, probe_source, EnhanceRunOptions};
use acervo_win::transcode::PROBE_TIMEOUT;
use rusqlite::OptionalExtension;
use serde::Serialize;

use crate::state::{AppState, JobProgress};

type St<'a> = tauri::State<'a, Arc<AppState>>;

/// Videos como máximo por pedido (la vista previa sondea cada uno).
pub const MAX_VIDEOS: usize = 500;

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| format!("el trabajo terminó de forma inesperada: {e}"))?
}

/// Capacidades del equipo, sondeadas una vez por sesión (dependen del controlador).
#[derive(Default)]
pub struct CapsCache(Mutex<Option<EnhanceCaps>>);

impl CapsCache {
    pub fn get(&self) -> EnhanceCaps {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = g.as_ref() {
            return c.clone();
        }
        // Un sondeo fallido (plazo vencido) no se guarda: se reintenta la próxima vez.
        match capabilities() {
            Ok(c) => {
                *g = Some(c.clone());
                c
            }
            Err(_) => EnhanceCaps::default(),
        }
    }
}

/// Lo que se hará con un video (contrato `EnhancePreviewItem`).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewItem {
    pub id: i64,
    pub name: String,
    pub source_bytes: u64,
    pub source: Option<EnhanceSource>,
    pub plan: Option<EnhancePlan>,
    pub error: Option<String>,
}

/// Vista previa de un pedido (contrato `EnhancePreview`).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub caps: EnhanceCaps,
    pub items: Vec<PreviewItem>,
    pub estimated_bytes: u64,
}

/// Un video mejorado (contrato `EnhancedVideo`).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Enhanced {
    pub source_id: i64,
    pub item_id: i64,
    pub rel_path: String,
    pub width: u32,
    pub height: u32,
    /// Escalador usado, legible.
    pub upscaler: String,
    /// La superresolución del fabricante actuó (se midió en un cuadro).
    pub super_resolution_engaged: bool,
}

/// Resultado del trabajo (contrato `EnhanceReport`).
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub batch_id: Option<i64>,
    pub enhanced: Vec<Enhanced>,
    pub problems: Vec<Problem>,
    pub cancelled: bool,
}

fn video_row(lib: &Library, id: i64) -> Result<(String, u64), String> {
    let row: Option<(String, String, i64)> = lib
        .db()
        .conn()
        .query_row("SELECT rel_path, kind, size FROM items WHERE id = ?1 AND pending = 0", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()
        .map_err(|e| e.to_string())?;
    match row {
        Some((rel, kind, size)) if kind == "video" => Ok((rel, size.max(0) as u64)),
        Some(_) => Err("no es un video".into()),
        None => Err("no existe en la biblioteca".into()),
    }
}

fn name_of(rel: &str) -> String {
    rel.rsplit('/').next().unwrap_or(rel).to_string()
}

fn preview_one(lib: &Library, caps: &EnhanceCaps, opts: &EnhanceOptions, id: i64) -> PreviewItem {
    let mut item = PreviewItem { id, name: format!("ítem {id}"), source_bytes: 0, source: None, plan: None, error: None };
    let (rel, size) = match video_row(lib, id) {
        Ok(r) => r,
        Err(e) => {
            item.error = Some(e);
            return item;
        }
    };
    item.name = name_of(&rel);
    item.source_bytes = size;
    match probe_source(&lib.abs(&rel), PROBE_TIMEOUT) {
        Ok(s) => {
            match plan(&s, caps, opts) {
                Ok(p) => item.plan = Some(p),
                Err(e) => item.error = Some(e),
            }
            item.source = Some(s);
        }
        Err(e) => item.error = Some(format!("Windows no pudo leer el video: {e}")),
    }
    item
}

fn dedup(ids: &[i64]) -> Result<Vec<i64>, String> {
    let mut seen = std::collections::HashSet::new();
    let ids: Vec<i64> = ids.iter().copied().filter(|id| seen.insert(*id)).collect();
    if ids.is_empty() {
        return Err("elige al menos un video".into());
    }
    if ids.len() > MAX_VIDEOS {
        return Err(format!("se pueden mejorar hasta {MAX_VIDEOS} videos por vez"));
    }
    Ok(ids)
}

#[tauri::command]
pub async fn video_enhance_caps(state: St<'_>) -> Result<EnhanceCaps, String> {
    let st = state.inner().clone();
    blocking(move || Ok(st.enhance_caps.get())).await
}

#[tauri::command]
pub async fn video_enhance_preview(state: St<'_>, ids: Vec<i64>, options: EnhanceOptions) -> Result<Preview, String> {
    let st = state.inner().clone();
    let lib = state.require_library()?;
    blocking(move || {
        let ids = dedup(&ids)?;
        let caps = st.enhance_caps.get();
        let items: Vec<PreviewItem> = ids.iter().map(|&id| preview_one(&lib, &caps, &options, id)).collect();
        let estimated_bytes = items.iter().filter_map(|i| i.plan.as_ref()).map(|p| p.estimated_bytes).sum();
        Ok(Preview { caps, items, estimated_bytes })
    })
    .await
}

/// Avance total en "bytes de origen": los videos terminados más la fracción del actual.
pub fn overall_bytes(done_bytes: u64, current_size: u64, fraction: f64) -> u64 {
    let f = if fraction.is_finite() { fraction.clamp(0.0, 1.0) } else { 0.0 };
    done_bytes + (current_size as f64 * f) as u64
}

/// Texto del registro para un video mejorado.
pub fn done_line(name: &str, e: &Enhanced, plan: &EnhancePlan) -> String {
    let mut parts = vec![format!("{}x{}", e.width, e.height)];
    if plan.deinterlace {
        parts.push("desentrelazado".into());
    }
    parts.push(e.upscaler.clone());
    let sr = matches!(plan.upscaler, Upscaler::RtxVsr | Upscaler::IntelVsr);
    if sr && !e.super_resolution_engaged {
        parts.push("la superresolución no cambió la imagen".into());
    }
    format!("{name}: listo ({}) → {}", parts.join(", "), name_of(&e.rel_path))
}

#[tauri::command]
pub async fn video_enhance(state: St<'_>, ids: Vec<i64>, options: EnhanceOptions) -> Result<Report, String> {
    let st = state.inner().clone();
    let lib = state.require_library()?;
    blocking(move || {
        let ids = dedup(&ids)?;
        let _job = st.begin_job()?;
        let _log = st.start_log("enhance");
        let caps = st.enhance_caps.get();
        let ctl = st.cancel.clone();
        let mut report = Report::default();
        ctl.info(&format!(
            "Mejorar calidad: {} {} en {}",
            ids.len(),
            if ids.len() == 1 { "video" } else { "videos" },
            if caps.gpu.is_empty() { "un equipo sin GPU de video" } else { &caps.gpu }
        ));
        // Tamaños de los originales, para el avance.
        let sizes: Vec<u64> = ids.iter().map(|&id| video_row(&lib, id).map(|r| r.1).unwrap_or(0)).collect();
        let total_bytes: u64 = sizes.iter().sum();
        let sources: Vec<String> = ids
            .iter()
            .filter_map(|&id| video_row(&lib, id).ok().map(|(rel, _)| lib.abs(&rel).display().to_string()))
            .collect();
        let batch = derived::begin_batch(&lib, &sources).map_err(|e| e.to_string())?;
        report.batch_id = Some(batch);
        let mut done_bytes = 0u64;
        for (k, &id) in ids.iter().enumerate() {
            if !ctl.wait_if_paused() || ctl.is_cancelled() {
                report.cancelled = true;
                break;
            }
            let p = preview_one(&lib, &caps, &options, id);
            let name = p.name.clone();
            st.emit_progress(JobProgress {
                bytes_done: done_bytes,
                bytes_total: total_bytes,
                ..JobProgress::new("enhance", "enhance", k as u64, ids.len() as u64, Some(name.clone()))
            });
            let Some(pl) = p.plan else {
                let error = p.error.unwrap_or_else(|| "no se puede mejorar".into());
                ctl.error(&format!("{name}: {error}"));
                report.problems.push(Problem { path: name, error });
                done_bytes += sizes[k];
                continue;
            };
            ctl.info(&format!(
                "{name}: {}x{} → {}x{} · {}{}",
                pl.source_width,
                pl.source_height,
                pl.width,
                pl.height,
                upscaler_label(&pl.upscaler),
                if pl.deinterlace { " · desentrelazar" } else { "" }
            ));
            for n in &pl.notes {
                ctl.warn(&format!("{name}: {n}"));
            }
            match enhance_one(&st, &lib, batch, id, &pl, sizes[k], done_bytes, total_bytes, k, ids.len()) {
                Ok(e) => {
                    ctl.info(&done_line(&name, &e, &pl));
                    report.enhanced.push(e);
                }
                Err(e) if ctl.is_cancelled() => {
                    ctl.warn(&format!("{name}: cancelado ({e})"));
                    report.cancelled = true;
                    break;
                }
                Err(e) => {
                    ctl.error(&format!("{name}: {e}"));
                    report.problems.push(Problem { path: name, error: e });
                }
            }
            done_bytes += sizes[k];
        }
        derived::finish_batch(&lib, batch).map_err(|e| e.to_string())?;
        st.emit_progress(JobProgress {
            bytes_done: done_bytes,
            bytes_total: total_bytes,
            ..JobProgress::new("enhance", "enhance", report.enhanced.len() as u64 + report.problems.len() as u64, ids.len() as u64, None)
        });
        ctl.info(&format!(
            "Terminado: {} mejorados, {} con problemas{}",
            report.enhanced.len(),
            report.problems.len(),
            if report.cancelled { ", cancelado" } else { "" }
        ));
        Ok(report)
    })
    .await
}

#[allow(clippy::too_many_arguments)]
fn enhance_one(
    st: &Arc<AppState>,
    lib: &Library,
    batch: i64,
    id: i64,
    pl: &EnhancePlan,
    size: u64,
    done_bytes: u64,
    total_bytes: u64,
    k: usize,
    n: usize,
) -> Result<Enhanced, String> {
    let (rel, _) = video_row(lib, id)?;
    let src: PathBuf = lib.abs(&rel);
    // Espacio: lo estimado más el margen de seguridad de la importación.
    if let Ok(free) = st.fs.free_space(lib.root()) {
        if free < pl.estimated_bytes.saturating_add(SPACE_MARGIN) {
            return Err(format!("no hay espacio suficiente en el disco de la biblioteca (se necesitan unos {} MB)", pl.estimated_bytes / 1_000_000 + 1024));
        }
    }
    let res = derived::reserve(lib, &st.fs, batch, id).map_err(|e| e.to_string())?;
    let cancel = Arc::new(AtomicBool::new(false));
    let progress = {
        let (st, cancel, name) = (st.clone(), cancel.clone(), name_of(&rel));
        let last = Mutex::new(-1i64);
        Arc::new(move |f: f64| {
            if st.cancel.is_cancelled() {
                cancel.store(true, Ordering::SeqCst);
            }
            // Un aviso por cada 0,5 % como mucho.
            let step = if f < 0.0 { -1 } else { (f * 200.0) as i64 };
            let mut l = last.lock().unwrap_or_else(|e| e.into_inner());
            if step != *l {
                *l = step;
                let pct = if f < 0.0 { String::new() } else { format!(" · {} %", (f * 100.0) as u32) };
                st.emit_progress(JobProgress {
                    bytes_done: overall_bytes(done_bytes, size, f.max(0.0)),
                    bytes_total: total_bytes,
                    ..JobProgress::new("enhance", "enhance", k as u64, n as u64, Some(format!("{name}{pct}")))
                });
            }
        })
    };
    let r = enhance(&src, &res.partial, pl, EnhanceRunOptions::default(), cancel, progress);
    match r {
        Ok(rep) => {
            let meta = GeneratedMeta { width: rep.width, height: rep.height, duration_ms: rep.duration_100ns / 10_000 };
            let item = derived::commit(lib, &st.fs, &res, meta).map_err(|e| e.to_string())?;
            Ok(Enhanced {
                source_id: id,
                item_id: item,
                rel_path: res.rel.clone(),
                width: rep.width,
                height: rep.height,
                upscaler: upscaler_label(&rep.upscaler),
                super_resolution_engaged: rep.super_resolution_engaged(),
            })
        }
        Err(e) => {
            let _ = derived::abandon(lib, &st.fs, &res, &e.to_string());
            Err(e.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acervo_core::enhance::{Denoise, OutputCodec};

    fn sample_plan(upscaler: Upscaler, deinterlace: bool) -> EnhancePlan {
        EnhancePlan {
            source_width: 640,
            source_height: 480,
            width: 1440,
            height: 1080,
            stages: vec![],
            upscaler,
            deinterlace,
            denoise: Denoise::Low,
            codec: OutputCodec::H264,
            bitrate: 8_000_000,
            estimated_bytes: 1,
            notes: vec![],
        }
    }

    #[test]
    fn overall_progress_adds_the_current_fraction() {
        assert_eq!(overall_bytes(100, 50, 0.5), 125);
        assert_eq!(overall_bytes(100, 50, 2.0), 150);
        assert_eq!(overall_bytes(100, 50, -1.0), 100);
        assert_eq!(overall_bytes(100, 50, f64::NAN), 100);
    }

    #[test]
    fn requests_are_deduplicated_and_bounded() {
        assert_eq!(dedup(&[3, 1, 3]).unwrap(), vec![3, 1]);
        assert!(dedup(&[]).is_err());
        assert!(dedup(&(0..(MAX_VIDEOS as i64 + 1)).collect::<Vec<_>>()).is_err());
    }

    #[test]
    fn log_line_says_what_was_done_and_warns_when_super_resolution_did_nothing() {
        let e = Enhanced {
            source_id: 1,
            item_id: 2,
            rel_path: "2019/01/a (mejorada).mp4".into(),
            width: 1440,
            height: 1080,
            upscaler: "Superresolución RTX de NVIDIA".into(),
            super_resolution_engaged: true,
        };
        let line = done_line("a.mts", &e, &sample_plan(Upscaler::RtxVsr, true));
        assert!(line.contains("1440x1080") && line.contains("desentrelazado") && line.contains("a (mejorada).mp4"), "{line}");
        assert!(!line.contains("no cambió"));
        let idle = Enhanced { super_resolution_engaged: false, ..e.clone() };
        assert!(done_line("a.mts", &idle, &sample_plan(Upscaler::RtxVsr, false)).contains("no cambió"));
        let std = Enhanced { super_resolution_engaged: false, upscaler: "Escalado".into(), ..e };
        assert!(!done_line("a.mts", &std, &sample_plan(Upscaler::Standard, false)).contains("no cambió"));
    }
}
