//! Nombres y carpetas de destino dentro de la biblioteca (ADR-0003).

use std::collections::HashSet;

use crate::model::{Category, DateTime, MediaMeta};

/// Extensión de destino: minúsculas, `.jpeg/.jpe/.jfif → .jpg`, `.tif → .tiff`.
pub fn normalize_ext(ext: &str) -> String {
    let e = ext.trim_start_matches('.').to_ascii_lowercase();
    match e.as_str() {
        "jpeg" | "jpe" | "jfif" => "jpg".into(),
        "tif" => "tiff".into(),
        _ => e,
    }
}

/// Raíz de nombre por fecha: `AAAA-MM-DD hh.mm.ss`.
pub fn base_stem(dt: &DateTime) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}.{:02}.{:02}",
        dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second
    )
}

pub const SCREENSHOTS_DIR: &str = "Capturas";
pub const UNDATED_DIR: &str = "Sin fecha";

/// Carpeta relativa (separador `/`) de una categoría. `Dated` y `Screenshot` requieren fecha;
/// sin fecha caen en `Sin fecha`.
pub fn category_dir(category: Category, date: Option<&DateTime>) -> String {
    match (category, date) {
        (Category::Dated, Some(d)) => format!("{:04}/{:02}", d.year, d.month),
        (Category::Screenshot, Some(d)) => format!("{SCREENSHOTS_DIR}/{:04}/{:02}", d.year, d.month),
        _ => UNDATED_DIR.to_string(),
    }
}

const SCREENSHOT_MARKERS: &[&str] = &[
    "screenshot",
    "screen shot",
    "screen_shot",
    "captura de pantalla",
    "captura_de_pantalla",
    "screen recording",
    "screenrecord",
    "screen_recording",
    "grabación de pantalla",
    "grabacion de pantalla",
];

/// Captura de pantalla por nombre o por `UserComment = Screenshot` (iOS).
pub fn is_screenshot(file_name: &str, meta: Option<&MediaMeta>) -> bool {
    let n = file_name.to_lowercase();
    if SCREENSHOT_MARKERS.iter().any(|m| n.contains(m)) {
        return true;
    }
    meta.and_then(|m| m.user_comment.as_deref())
        .map(|c| c.trim().eq_ignore_ascii_case("screenshot"))
        .unwrap_or(false)
}

const RESERVED: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9",
    "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Largo máximo de una raíz saneada, en caracteres.
pub const MAX_STEM_CHARS: usize = 120;

/// Raíz segura para Windows a partir de un nombre original (para `Sin fecha/`): reemplaza
/// caracteres inválidos y de control por `_`, quita puntos y espacios finales, evita nombres
/// reservados y limita el largo.
pub fn sanitize_stem(stem: &str) -> String {
    let mut s: String = stem
        .chars()
        .map(|c| if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') { '_' } else { c })
        .take(MAX_STEM_CHARS)
        .collect();
    while s.ends_with('.') || s.ends_with(' ') {
        s.pop();
    }
    let s = s.trim_start().to_string();
    if s.is_empty() {
        return "sin nombre".into();
    }
    // Windows reserva el nombre aunque lleve extensión (`lpt1.backup`): el sufijo va antes
    // del primer punto.
    let head_len = s.find('.').unwrap_or(s.len());
    let head = s[..head_len].trim_end().to_ascii_lowercase();
    if RESERVED.contains(&head.as_str()) {
        return format!("{}_{}", &s[..head_len], &s[head_len..]);
    }
    s
}

/// Ruta relativa final: `dir/raiz.ext` (sin punto si no hay extensión).
pub fn join_rel(dir: &str, stem: &str, ext: &str) -> String {
    if ext.is_empty() {
        format!("{dir}/{stem}")
    } else {
        format!("{dir}/{stem}.{ext}")
    }
}

fn stem_key(dir: &str, stem: &str) -> String {
    format!("{dir}/{stem}").to_lowercase()
}

/// Reparte raíces únicas por carpeta, sin distinguir mayúsculas, contra las ya tomadas en la
/// biblioteca y en el lote. El orden de llamada define quién se queda con la raíz base: el
/// plan llama en el orden determinista de ADR-0003.
#[derive(Clone, Debug, Default)]
pub struct NameAllocator {
    taken: HashSet<String>,
}

impl NameAllocator {
    /// `taken` son claves `"dir/raiz"` en minúsculas (`LibraryIndex::taken_stems`).
    pub fn new(taken: &HashSet<String>) -> Self {
        Self { taken: taken.iter().map(|k| k.to_lowercase()).collect() }
    }

    /// Devuelve `base` o `base_2`, `base_3`… la primera libre, y la marca como tomada.
    pub fn allocate(&mut self, dir: &str, base: &str) -> String {
        if self.taken.insert(stem_key(dir, base)) {
            return base.to_string();
        }
        let mut n = 2u32;
        loop {
            let candidate = format!("{base}_{n}");
            if self.taken.insert(stem_key(dir, &candidate)) {
                return candidate;
            }
            n += 1;
        }
    }

    pub fn is_taken(&self, dir: &str, stem: &str) -> bool {
        self.taken.contains(&stem_key(dir, stem))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dt(y: i32, mo: u8, d: u8, h: u8, mi: u8, s: u8) -> DateTime {
        DateTime::new(y, mo, d, h, mi, s).unwrap()
    }

    #[test]
    fn extensions_are_normalized() {
        assert_eq!(normalize_ext("JPEG"), "jpg");
        assert_eq!(normalize_ext(".jpe"), "jpg");
        assert_eq!(normalize_ext("JFIF"), "jpg");
        assert_eq!(normalize_ext("TIF"), "tiff");
        assert_eq!(normalize_ext("ARW"), "arw");
        assert_eq!(normalize_ext("MTS"), "mts");
        assert_eq!(normalize_ext(""), "");
    }

    #[test]
    fn stems_and_dirs() {
        let d = dt(2019, 3, 2, 8, 4, 7);
        assert_eq!(base_stem(&d), "2019-03-02 08.04.07");
        assert_eq!(category_dir(Category::Dated, Some(&d)), "2019/03");
        assert_eq!(category_dir(Category::Screenshot, Some(&d)), "Capturas/2019/03");
        assert_eq!(category_dir(Category::Undated, Some(&d)), "Sin fecha");
        assert_eq!(category_dir(Category::Dated, None), "Sin fecha");
        assert_eq!(join_rel("2019/03", "a", "jpg"), "2019/03/a.jpg");
        assert_eq!(join_rel("Sin fecha", "a", ""), "Sin fecha/a");
    }

    #[test]
    fn screenshot_detection() {
        assert!(is_screenshot("Screenshot_20190312-184207.png", None));
        assert!(is_screenshot("Captura de pantalla 2021-07-01 100000.png", None));
        assert!(is_screenshot("Screen Shot 2019-03-12 at 6.42.07 PM.png", None));
        assert!(!is_screenshot("IMG_1234.PNG", None));
        let mut m = MediaMeta::empty(acervo_meta::Format::Png);
        m.user_comment = Some("Screenshot".into());
        assert!(is_screenshot("IMG_1234.PNG", Some(&m)));
        m.user_comment = Some("Vacaciones".into());
        assert!(!is_screenshot("IMG_1234.PNG", Some(&m)));
    }

    #[test]
    fn sanitizes_for_windows() {
        assert_eq!(sanitize_stem("a<b>c:d\"e/f\\g|h?i*j"), "a_b_c_d_e_f_g_h_i_j");
        assert_eq!(sanitize_stem("foto. . "), "foto");
        assert_eq!(sanitize_stem("CON"), "CON_");
        assert_eq!(sanitize_stem("lpt1.backup"), "lpt1_.backup");
        assert_eq!(sanitize_stem("console"), "console");
        assert_eq!(sanitize_stem("..."), "sin nombre");
        assert_eq!(sanitize_stem("a\u{7}b"), "a_b");
        assert_eq!(sanitize_stem(&"á".repeat(500)).chars().count(), MAX_STEM_CHARS);
    }

    #[test]
    fn allocator_adds_suffixes_case_insensitively() {
        let taken: HashSet<String> = ["2019/03/2019-03-12 18.42.07".to_string()].into_iter().collect();
        let mut a = NameAllocator::new(&taken);
        assert_eq!(a.allocate("2019/03", "2019-03-12 18.42.07"), "2019-03-12 18.42.07_2");
        assert_eq!(a.allocate("2019/03", "2019-03-12 18.42.07"), "2019-03-12 18.42.07_3");
        assert_eq!(a.allocate("2019/04", "2019-03-12 18.42.07"), "2019-03-12 18.42.07");
        assert_eq!(a.allocate("Sin fecha", "Foto"), "Foto");
        assert_eq!(a.allocate("sin fecha", "FOTO"), "FOTO_2");
        assert!(a.is_taken("SIN FECHA", "foto_2"));
    }

    #[test]
    fn allocator_skips_a_naturally_taken_suffix() {
        let taken: HashSet<String> = ["d/x".to_string(), "d/x_2".to_string()].into_iter().collect();
        let mut a = NameAllocator::new(&taken);
        assert_eq!(a.allocate("d", "x"), "x_3");
    }
}
