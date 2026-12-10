//! Progress of the job in progress outside the window: percentage on the taskbar
//! button and in the title ("42 % · Importando · Acervo"), to see it with the app minimized.
//! Pure logic; `AppState` applies it to the window.

use crate::state::JobProgress;

/// Window title without a job in progress.
pub const APP_TITLE: &str = "Acervo";

/// Weights of the analysis stages, like the interface's `JOB_STAGES` (`src/lib/eta.ts`).
const ANALYZE_STAGES: [(&str, u64); 5] = [("scan", 2), ("analyze", 90), ("dedupe", 4), ("near", 2), ("plan", 2)];

/// Progress 0-1 within the stage: by bytes if reported, otherwise by count.
fn stage_fraction(p: &JobProgress) -> Option<f64> {
    if p.bytes_total > 0 {
        Some((p.bytes_done as f64 / p.bytes_total as f64).clamp(0.0, 1.0))
    } else if p.total > 0 {
        Some((p.done as f64 / p.total as f64).clamp(0.0, 1.0))
    } else {
        None
    }
}

/// Whole global percentage (0-99 while not finished), or `None` if there is no total yet.
pub fn percent(p: &JobProgress) -> Option<u8> {
    let frac = stage_fraction(p);
    let overall = if p.job == "analyze" {
        let idx = ANALYZE_STAGES.iter().position(|(s, _)| *s == p.stage)?;
        let total: u64 = ANALYZE_STAGES.iter().map(|(_, w)| w).sum();
        let before: u64 = ANALYZE_STAGES[..idx].iter().map(|(_, w)| w).sum();
        (before as f64 + ANALYZE_STAGES[idx].1 as f64 * frac.unwrap_or(0.0)) / total as f64
    } else {
        frac?
    };
    Some(((overall * 100.0).floor() as u8).min(99))
}

/// Job verb, like the interface's `jobVerb`.
pub fn verb(p: &JobProgress) -> &'static str {
    match p.job {
        "analyze" => "Analizando",
        "execute" => "Importando",
        "undo" => "Deshaciendo",
        "release" if p.stage == "delete" => "Eliminando clones",
        "release" => "Preparando clones",
        "verify" => "Verificando la biblioteca",
        "adjust" => "Ajustando fechas",
        _ => "Trabajando",
    }
}

/// Window title during the job.
pub fn title(p: &JobProgress) -> String {
    let paused = if p.paused { "En pausa · " } else { "" };
    match percent(p) {
        Some(n) => format!("{n} % · {paused}{} · {APP_TITLE}", verb(p)),
        None => format!("{paused}{} · {APP_TITLE}", verb(p)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(job: &'static str, stage: &'static str, done: u64, total: u64) -> JobProgress {
        JobProgress::new(job, stage, done, total, None)
    }

    #[test]
    fn percent_weights_the_analysis_stages_and_never_reaches_100_before_the_end() {
        assert_eq!(percent(&p("analyze", "scan", 0, 0)), Some(0));
        assert_eq!(percent(&p("analyze", "analyze", 0, 10)), Some(2), "el escaneo ya pesó 2");
        assert_eq!(percent(&p("analyze", "analyze", 5, 10)), Some(47));
        assert_eq!(percent(&p("analyze", "plan", 1, 1)), Some(99));
        assert_eq!(percent(&p("analyze", "otra", 1, 2)), None, "etapa no prevista");
        assert_eq!(percent(&p("execute", "execute", 42, 100)), Some(42));
        assert_eq!(percent(&p("execute", "execute", 100, 100)), Some(99));
        assert_eq!(percent(&p("verify", "verify", 0, 0)), None, "sin total no hay porcentaje");
    }

    #[test]
    fn bytes_drive_the_percentage_when_reported() {
        let mut x = p("execute", "execute", 1, 10);
        x.bytes_done = 750;
        x.bytes_total = 1000;
        assert_eq!(percent(&x), Some(75));
    }

    #[test]
    fn title_shows_percentage_job_and_pause() {
        assert_eq!(title(&p("execute", "execute", 42, 100)), "42 % · Importando · Acervo");
        assert_eq!(title(&p("release", "delete", 1, 4)), "25 % · Eliminando clones · Acervo");
        assert_eq!(title(&p("verify", "verify", 0, 0)), "Verificando la biblioteca · Acervo");
        let mut paused = p("analyze", "analyze", 5, 10);
        paused.paused = true;
        assert_eq!(title(&paused), "47 % · En pausa · Analizando · Acervo");
    }
}
