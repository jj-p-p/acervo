//! Configuración de la aplicación en `%APPDATA%\Acervo\config.json`: bibliotecas recientes y
//! ajustes. Se escribe de forma atómica (temporal + reemplazo del propio archivo).

use std::path::{Path, PathBuf};

use acervo_core::model::RetentionPolicy;
use serde::{Deserialize, Serialize};

/// Máximo de bibliotecas recientes que se recuerdan.
pub const MAX_RECENT: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub retention: RetentionPolicy,
    pub theme: String,
    pub face_device: String,
    pub faces_enabled: bool,
    pub import_threads: u32,
    /// Preparar en segundo plano las copias compatibles de los videos que las necesitan
    /// (ADR-0021). Desactivado por defecto: se preparan al abrir cada video.
    #[serde(default)]
    pub video_proxies_background: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            retention: RetentionPolicy::default(),
            theme: "system".into(),
            face_device: "auto".into(),
            faces_enabled: true,
            import_threads: 4,
            video_proxies_background: false,
        }
    }
}

impl Settings {
    /// Valida y corrige valores fuera de rango que vengan de la interfaz o de un archivo
    /// editado a mano. Devuelve error solo si la política es inválida.
    pub fn sanitized(mut self) -> Result<Self, String> {
        if !self.retention.is_valid() {
            return Err("la política de conservación debe ordenar los cuatro tipos sin repetir".into());
        }
        if !matches!(self.theme.as_str(), "system" | "light" | "dark") {
            self.theme = "system".into();
        }
        if !matches!(self.face_device.as_str(), "auto" | "cpu") {
            self.face_device = "auto".into();
        }
        self.import_threads = self.import_threads.clamp(1, 16);
        Ok(self)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Config {
    pub recent_libraries: Vec<String>,
    pub settings: Settings,
}

impl Config {
    /// Lee la configuración. Un archivo ausente o dañado da la configuración por defecto
    /// (nunca impide abrir la app). El dañado se aparta como `config.json.bad` en vez de
    /// perderse al guardar (ADR-0024).
    pub fn load(path: &Path) -> Self {
        let Ok(text) = std::fs::read_to_string(path) else { return Self::default() };
        let mut cfg: Config = match serde_json::from_str(&text) {
            Ok(c) => c,
            Err(e) => {
                let bad = path.with_extension("json.bad");
                let moved = std::fs::rename(path, &bad);
                crate::crashlog::line(&format!(
                    "configuración dañada ({e}); {}",
                    match moved {
                        Ok(()) => format!("se apartó como {}", bad.display()),
                        Err(m) => format!("no se pudo apartar: {m}"),
                    }
                ));
                Self::default()
            }
        };
        cfg.settings = cfg.settings.clone().sanitized().unwrap_or_default();
        cfg.recent_libraries.truncate(MAX_RECENT);
        cfg
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        {
            let mut f = std::fs::File::create(&tmp)?;
            std::io::Write::write_all(&mut f, &serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?)?;
            // En el disco antes de reemplazar: un corte de luz no deja un archivo vacío.
            f.sync_all()?;
        }
        // Reemplazar es correcto aquí: el archivo es de la app, no del usuario.
        std::fs::rename(&tmp, path)
    }

    /// Pone `path` primero en recientes, sin duplicados (sin distinguir mayúsculas).
    pub fn touch_recent(&mut self, path: &str) {
        let key = path.to_lowercase();
        self.recent_libraries.retain(|p| p.to_lowercase() != key);
        self.recent_libraries.insert(0, path.to_string());
        self.recent_libraries.truncate(MAX_RECENT);
    }
}

/// `%APPDATA%\Acervo\config.json`.
pub fn config_path() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("Acervo").join("config.json")
}

/// `%LOCALAPPDATA%\com.kakas.acervo\registros`: registros de actividad por trabajo, junto
/// al registro de diagnóstico (ADR-0017).
pub fn logs_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("com.kakas.acervo").join("registros")
}

/// `%LOCALAPPDATA%\Acervo\cache`.
pub fn cache_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("Acervo").join("cache")
}

#[cfg(test)]
mod tests {
    use super::*;
    use acervo_core::model::{KeepRule, VersionKind};

    #[test]
    fn missing_or_broken_file_gives_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.json");
        assert_eq!(Config::load(&p), Config::default());
        std::fs::write(&p, b"{ no es json").unwrap();
        assert_eq!(Config::load(&p), Config::default());
        // El dañado no se pierde: queda aparte para revisarlo.
        assert_eq!(std::fs::read(p.with_extension("json.bad")).unwrap(), b"{ no es json");
        assert!(!p.exists());
    }

    #[test]
    fn round_trip_keeps_settings_and_recents() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("sub").join("config.json");
        let mut c = Config::default();
        c.touch_recent(r"D:\Fotos");
        c.settings.retention.camera_jpeg = KeepRule::Always;
        c.settings.theme = "dark".into();
        c.save(&p).unwrap();
        assert_eq!(Config::load(&p), c);
    }

    #[test]
    fn recents_dedupe_ignoring_case_and_are_capped() {
        let mut c = Config::default();
        for i in 0..20 {
            c.touch_recent(&format!(r"D:\Lib{i}"));
        }
        assert_eq!(c.recent_libraries.len(), MAX_RECENT);
        c.touch_recent(r"d:\lib15");
        assert_eq!(c.recent_libraries[0], r"d:\lib15");
        assert_eq!(c.recent_libraries.iter().filter(|p| p.to_lowercase() == r"d:\lib15").count(), 1);
    }

    #[test]
    fn sanitize_rejects_invalid_policy_and_clamps_the_rest() {
        let mut s = Settings::default();
        s.retention.priority = vec![VersionKind::Raw, VersionKind::Raw, VersionKind::Export, VersionKind::Resized];
        assert!(s.clone().sanitized().is_err());
        let s = Settings { theme: "neon".into(), face_device: "tpu".into(), import_threads: 99, ..Settings::default() };
        let s = s.sanitized().unwrap();
        assert_eq!((s.theme.as_str(), s.face_device.as_str(), s.import_threads), ("system", "auto", 16));
        let s = Settings { import_threads: 0, ..Settings::default() }.sanitized().unwrap();
        assert_eq!(s.import_threads, 1);
    }

    #[test]
    fn a_file_with_an_invalid_policy_falls_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.json");
        std::fs::write(&p, r#"{"recentLibraries":["X"],"settings":{"retention":{"priority":["raw"],"raw":"never","cameraJpeg":"never","export":"never","resized":"never","maxExtras":0},"theme":"dark","faceDevice":"auto","facesEnabled":true,"importThreads":4}}"#).unwrap();
        let c = Config::load(&p);
        assert_eq!(c.recent_libraries, vec!["X".to_string()]);
        assert_eq!(c.settings, Settings::default());
    }

    #[test]
    fn a_file_from_before_video_proxies_keeps_its_settings() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.json");
        let mut c = Config::default();
        c.settings.theme = "dark".into();
        c.settings.import_threads = 2;
        let mut v = serde_json::to_value(&c).unwrap();
        v["settings"].as_object_mut().unwrap().remove("videoProxiesBackground");
        std::fs::write(&p, serde_json::to_vec(&v).unwrap()).unwrap();
        let loaded = Config::load(&p);
        assert_eq!((loaded.settings.theme.as_str(), loaded.settings.import_threads), ("dark", 2));
        assert!(!loaded.settings.video_proxies_background);
        let mut on = c.clone();
        on.settings.video_proxies_background = true;
        on.save(&p).unwrap();
        assert!(Config::load(&p).settings.video_proxies_background);
    }
}
