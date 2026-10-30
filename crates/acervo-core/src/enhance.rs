//! Mejora de calidad de videos (ADR-0022): qué se le hace a cada video (desentrelazar,
//! reducir ruido, superresolución), a qué tamaño sale, con qué códec y cuánto ocupará.
//! Lógica pura: la lectura del archivo, la GPU y la codificación viven en
//! `acervo-win::enhance`, y la escritura en la biblioteca en [`crate::derived`].
//!
//! La cadena de mejora es una lista de etapas ([`Stage`]). Hoy hay dos clases de etapa: el
//! procesador de video del controlador (desentrelazado, reducción de ruido y escalado, con la
//! superresolución RTX o Intel si está) y un modelo de superresolución por ONNX (Windows ML),
//! que tiene su lugar en el contrato ([`Upscaler::Model`]) pero todavía no se ofrece.

use serde::{Deserialize, Serialize};

/// Etiqueta de la versión mejorada en su nombre (ADR-0016): `AAAA-MM-DD hh.mm.ss (mejorada).mp4`.
pub const ENHANCED_LABEL: &str = "mejorada";

/// Caja máxima de la salida: 4K UHD (lado mayor 3840 y menor 2160).
pub const MAX_LONG: u32 = 3840;
pub const MAX_SHORT: u32 = 2160;

/// Tamaño de salida pedido.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputSize {
    /// El doble del tamaño de presentación (con tope en 4K).
    Double,
    /// Llenar 1920x1080 (1080x1920 si es vertical) conservando la proporción.
    Hd1080,
    /// Llenar 3840x2160 (2160x3840 si es vertical).
    Uhd2160,
}

/// Códec de la versión mejorada.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputCodec {
    /// Se reproduce en todas partes (también dentro de la app sin copia compatible).
    H264,
    /// Ocupa un tercio menos a igual calidad; Windows necesita la extensión HEVC para verlo.
    Hevc,
}

/// Intensidad de la reducción de ruido del controlador.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Denoise {
    Off,
    Low,
    High,
}

/// Lo que pide el usuario.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnhanceOptions {
    pub size: OutputSize,
    pub codec: OutputCodec,
    /// Desentrelazar si el video es entrelazado (cámaras de cinta, AVCHD 1080i).
    pub deinterlace: bool,
    pub denoise: Denoise,
    /// Usar la superresolución del controlador (RTX o Intel) si está disponible.
    pub super_resolution: bool,
}

impl Default for EnhanceOptions {
    fn default() -> Self {
        Self { size: OutputSize::Hd1080, codec: OutputCodec::H264, deinterlace: true, denoise: Denoise::Low, super_resolution: true }
    }
}

/// Cómo se agranda la imagen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Upscaler {
    /// NVIDIA RTX Video Super Resolution (extensión del procesador de video D3D11).
    RtxVsr,
    /// Superresolución de Intel (extensión VPE del procesador de video D3D11).
    IntelVsr,
    /// Escalado del procesador de video del controlador (filtro de alta calidad, sin IA).
    Standard,
    /// Modelo de superresolución por ONNX con Windows ML (p. ej. Real-ESRGAN
    /// realesr-general-x4v3, factor 4). Lugar reservado: todavía no se ofrece (ADR-0022).
    Model { name: String, factor: u32 },
    /// No se agranda (la salida tiene el tamaño de presentación del original).
    None,
}

/// Una etapa de la cadena de mejora, en orden.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Stage {
    /// Procesador de video del controlador (D3D11): desentrelaza, reduce ruido y escala.
    VideoProcessor { deinterlace: bool, denoise: Denoise, upscaler: Upscaler, width: u32, height: u32 },
    /// Modelo ONNX que multiplica el tamaño por `factor` (lugar reservado, ADR-0022).
    Model { name: String, factor: u32 },
}

/// Fabricante de la GPU, por su identificador PCI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuVendor {
    Nvidia,
    Intel,
    Amd,
    Other,
}

pub fn vendor_of(pci_vendor_id: u32) -> GpuVendor {
    match pci_vendor_id {
        0x10DE => GpuVendor::Nvidia,
        0x8086 => GpuVendor::Intel,
        0x1002 | 0x1022 => GpuVendor::Amd,
        _ => GpuVendor::Other,
    }
}

/// Lo que puede hacer este equipo (sondeo de `acervo-win::enhance::capabilities`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnhanceCaps {
    /// Nombre de la GPU que se usa (vacío si no hay procesador de video).
    pub gpu: String,
    pub vendor: Option<GpuVendor>,
    /// El procesador de video D3D11 está disponible (sin él no se puede mejorar).
    pub video_processor: bool,
    /// El controlador aceptó la extensión de superresolución RTX.
    pub rtx_vsr: bool,
    /// El controlador aceptó la extensión de superresolución de Intel.
    pub intel_vsr: bool,
    /// Desentrelazado adaptativo o con compensación de movimiento (si no, por duplicación de
    /// líneas, "bob").
    pub deinterlace_adaptive: bool,
    /// Desentrelazado de algún tipo (bob como mínimo).
    pub deinterlace: bool,
    /// Filtro de reducción de ruido del controlador.
    pub denoise: bool,
    /// Hay codificador HEVC (por hardware o del sistema).
    pub hevc_encoder: bool,
    /// Modelos ONNX de superresolución disponibles (vacío por ahora, ADR-0022).
    pub models: Vec<String>,
}

/// Modo de entrelazado del original según Media Foundation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Interlace {
    #[default]
    Progressive,
    /// Campos entrelazados, el superior primero.
    TopFirst,
    BottomFirst,
    /// Puede traer cuadros entrelazados y progresivos (AVCHD, MPEG-2): manda cada cuadro.
    Mixed,
    Unknown,
}

impl Interlace {
    /// `true` si conviene desentrelazar.
    pub fn may_be_interlaced(self) -> bool {
        !matches!(self, Interlace::Progressive)
    }
}

/// Lo que se sabe del original para mejorarlo.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnhanceSource {
    /// Tamaño codificado (antes de rotar).
    pub width: u32,
    pub height: u32,
    pub par_num: u32,
    pub par_den: u32,
    /// Rotación para mostrarlo derecho (0, 90, 180, 270).
    pub rotation: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub interlace: Interlace,
    pub duration_100ns: u64,
    pub has_audio: bool,
}

impl EnhanceSource {
    pub fn fps(&self) -> f64 {
        if self.fps_num > 0 && self.fps_den > 0 {
            self.fps_num as f64 / self.fps_den as f64
        } else {
            30.0
        }
    }
}

/// Plan para un video: qué se hace y qué sale.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnhancePlan {
    /// Tamaño de presentación del original (ya rotado y con la relación de aspecto del
    /// píxel aplicada).
    pub source_width: u32,
    pub source_height: u32,
    pub width: u32,
    pub height: u32,
    pub stages: Vec<Stage>,
    pub upscaler: Upscaler,
    pub deinterlace: bool,
    pub denoise: Denoise,
    pub codec: OutputCodec,
    /// Tasa de bits del video (bits/s).
    pub bitrate: u32,
    pub estimated_bytes: u64,
    /// Explicaciones para el usuario (por qué no se agranda, por qué no hay RTX...).
    pub notes: Vec<String>,
}

fn even(v: f64) -> u32 {
    ((v.round() as u32) / 2 * 2).max(2)
}

/// Tamaño de presentación: el codificado con la relación de aspecto del píxel aplicada (al
/// ancho) y rotado. Relaciones absurdas se ignoran.
pub fn display_size(width: u32, height: u32, par_num: u32, par_den: u32, rotation: u32) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (2, 2);
    }
    let par = if par_num > 0 && par_den > 0 { par_num as f64 / par_den as f64 } else { 1.0 };
    let par = if (0.2..=5.0).contains(&par) { par } else { 1.0 };
    let (w, h) = (even(width as f64 * par), even(height as f64));
    if rotation % 180 == 90 {
        (h, w)
    } else {
        (w, h)
    }
}

/// Caja de un tamaño de salida, en la orientación del video.
fn box_for(size: OutputSize, landscape: bool) -> (u32, u32) {
    let (l, s) = match size {
        OutputSize::Hd1080 => (1920, 1080),
        OutputSize::Uhd2160 | OutputSize::Double => (MAX_LONG, MAX_SHORT),
    };
    if landscape {
        (l, s)
    } else {
        (s, l)
    }
}

/// Tamaño de salida para un tamaño de presentación `dw`x`dh`: conserva la proporción, lados
/// pares, nunca más chico que el original ni más grande que 4K.
pub fn target_size(dw: u32, dh: u32, size: OutputSize) -> (u32, u32) {
    if dw == 0 || dh == 0 {
        return (2, 2);
    }
    let (fw, fh) = (dw as f64, dh as f64);
    let (bw, bh) = box_for(size, dw >= dh);
    let fit = (bw as f64 / fw).min(bh as f64 / fh);
    let scale = match size {
        OutputSize::Double => 2.0f64.min(fit),
        _ => fit,
    };
    // Nunca reducir: un original más grande que la caja queda de su tamaño (salvo que pase
    // de 4K, que se reduce a 4K para que el codificador lo acepte).
    let cap = (MAX_LONG as f64 / fw.max(fh)).min(MAX_SHORT as f64 / fw.min(fh));
    let scale = scale.max(1.0).min(cap);
    (even(fw * scale), even(fh * scale))
}

/// `true` si la salida agranda en ambos lados (la superresolución solo actúa al agrandar).
pub fn upscales(src: (u32, u32), dst: (u32, u32)) -> bool {
    dst.0 > src.0 && dst.1 > src.1
}

/// Tasa de bits de la versión mejorada (bits/s): unos 0,12 bits por píxel y cuadro en H.264
/// (1080p30 ≈ 7,5 Mb/s) y dos tercios de eso en HEVC, entre 2 y 40 Mb/s. Es un archivo para
/// conservar: prima la calidad sobre el tamaño, a diferencia de la copia compatible.
pub fn enhance_bitrate(width: u32, height: u32, fps: f64, codec: OutputCodec) -> u32 {
    let fps = if fps.is_finite() && fps > 0.0 { fps.min(60.0) } else { 30.0 };
    let bpp = match codec {
        OutputCodec::H264 => 0.12,
        OutputCodec::Hevc => 0.08,
    };
    (width as f64 * height as f64 * fps * bpp).clamp(2_000_000.0, 40_000_000.0) as u32
}

/// Audio AAC de la versión mejorada (bits/s).
pub const AUDIO_BITRATE: u32 = 128_000;

/// Tamaño estimado del archivo: video + audio + 1 % de contenedor.
pub fn estimate_bytes(bitrate: u32, duration_100ns: u64, has_audio: bool) -> u64 {
    let secs = duration_100ns as f64 / 10_000_000.0;
    let bits = (bitrate as f64 + if has_audio { AUDIO_BITRATE as f64 } else { 0.0 }) * secs;
    (bits / 8.0 * 1.01).round() as u64
}

/// Qué escalador usar: la superresolución del fabricante si se pidió, el equipo la tiene y la
/// salida agranda; si no, el escalado del procesador de video.
pub fn choose_upscaler(caps: &EnhanceCaps, opts: &EnhanceOptions, src: (u32, u32), dst: (u32, u32)) -> Upscaler {
    if !upscales(src, dst) {
        return Upscaler::None;
    }
    if opts.super_resolution {
        if caps.rtx_vsr {
            return Upscaler::RtxVsr;
        }
        if caps.intel_vsr {
            return Upscaler::IntelVsr;
        }
    }
    Upscaler::Standard
}


/// Área mínima de entrada (en píxeles) con la que la superresolución RTX actúa. Medida en una
/// RTX 5060 con el controlador 32.0.16.2101: 480x360 (172 800) y 640x352 actúan; 480x352,
/// 640x240, 352x288 y 320x240 salen idénticos al escalado común. NVIDIA no lo documenta.
pub const RTX_VSR_MIN_PIXELS: u64 = 172_800;

/// Si la entrada es muy chica para la superresolución RTX, a qué tamaño agrandarla antes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreScale {
    /// La entrada ya alcanza.
    NotNeeded,
    /// Agrandar primero a este tamaño (misma proporción) con el escalado común.
    Needed(u32, u32),
    /// Ni agrandando antes se llega con margen al tamaño de salida.
    Impossible,
}

/// Tamaño intermedio para que la superresolución RTX actúe sobre `src` (tamaño de
/// presentación) rumbo a `dst`: el menor con al menos [`RTX_VSR_MIN_PIXELS`], misma
/// proporción y lados pares, que siga siendo más chico que `dst` en ambos lados.
pub fn vsr_input_size(src: (u32, u32), dst: (u32, u32)) -> PreScale {
    let area = src.0 as u64 * src.1 as u64;
    if area >= RTX_VSR_MIN_PIXELS {
        return PreScale::NotNeeded;
    }
    if area == 0 {
        return PreScale::Impossible;
    }
    let mut s = (RTX_VSR_MIN_PIXELS as f64 / area as f64).sqrt();
    for _ in 0..64 {
        let (w, h) = (((src.0 as f64 * s).ceil() as u32).div_ceil(2) * 2, ((src.1 as f64 * s).ceil() as u32).div_ceil(2) * 2);
        if w as u64 * h as u64 >= RTX_VSR_MIN_PIXELS {
            return if w < dst.0 && h < dst.1 { PreScale::Needed(w, h) } else { PreScale::Impossible };
        }
        s *= 1.01;
    }
    PreScale::Impossible
}
pub fn upscaler_label(u: &Upscaler) -> String {
    match u {
        Upscaler::RtxVsr => "Superresolución RTX de NVIDIA".into(),
        Upscaler::IntelVsr => "Superresolución de Intel".into(),
        Upscaler::Standard => "Escalado de alta calidad del controlador".into(),
        Upscaler::Model { name, factor } => format!("Modelo {name} (x{factor})"),
        Upscaler::None => "Sin agrandar".into(),
    }
}

/// Arma el plan de un video. `Err` con el motivo si no se puede mejorar en este equipo.
pub fn plan(source: &EnhanceSource, caps: &EnhanceCaps, opts: &EnhanceOptions) -> Result<EnhancePlan, String> {
    if !caps.video_processor {
        return Err("este equipo no tiene un procesador de video D3D11 (hace falta una GPU con controlador de video)".into());
    }
    if source.width == 0 || source.height == 0 {
        return Err("el video no declara un tamaño válido".into());
    }
    let (sw, sh) = display_size(source.width, source.height, source.par_num, source.par_den, source.rotation);
    let (w, h) = target_size(sw, sh, opts.size);
    let upscaler = choose_upscaler(caps, opts, (sw, sh), (w, h));
    let mut notes = Vec::new();
    let interlaced = source.interlace.may_be_interlaced();
    let deinterlace = opts.deinterlace && interlaced && caps.deinterlace;
    if opts.deinterlace && interlaced && !caps.deinterlace {
        notes.push("el controlador no ofrece desentrelazado; el video queda entrelazado".into());
    } else if deinterlace && !caps.deinterlace_adaptive {
        notes.push("el controlador solo desentrelaza duplicando líneas (bob)".into());
    }
    let denoise = if caps.denoise { opts.denoise } else { Denoise::Off };
    if opts.denoise != Denoise::Off && !caps.denoise {
        notes.push("el controlador no ofrece reducción de ruido".into());
    }
    match &upscaler {
        Upscaler::None => notes.push("el video ya tiene ese tamaño o más; no se agranda".into()),
        Upscaler::Standard if opts.super_resolution => notes.push(
            "la superresolución RTX o Intel no está disponible en este equipo; se usa el escalado del controlador".into(),
        ),
        _ => {}
    }
    let mut codec = opts.codec;
    if codec == OutputCodec::Hevc && !caps.hevc_encoder {
        codec = OutputCodec::H264;
        notes.push("no hay codificador HEVC; se usa H.264".into());
    }
    let bitrate = enhance_bitrate(w, h, source.fps(), codec);
    let mut upscaler = upscaler;
    let stages = match (&upscaler, vsr_input_size((sw, sh), (w, h))) {
        (Upscaler::RtxVsr, PreScale::Needed(iw, ih)) => {
            notes.push(format!(
                "el video es más chico que lo mínimo que acepta la superresolución RTX; se agranda primero a {iw}x{ih} con el escalado común"
            ));
            vec![
                Stage::VideoProcessor { deinterlace, denoise, upscaler: Upscaler::Standard, width: iw, height: ih },
                Stage::VideoProcessor { deinterlace: false, denoise: Denoise::Off, upscaler: Upscaler::RtxVsr, width: w, height: h },
            ]
        }
        (Upscaler::RtxVsr, PreScale::Impossible) => {
            notes.push("el video es demasiado chico para la superresolución RTX a este tamaño; se usa el escalado del controlador".into());
            upscaler = Upscaler::Standard;
            vec![Stage::VideoProcessor { deinterlace, denoise, upscaler: Upscaler::Standard, width: w, height: h }]
        }
        _ => vec![Stage::VideoProcessor { deinterlace, denoise, upscaler: upscaler.clone(), width: w, height: h }],
    };
    Ok(EnhancePlan {
        source_width: sw,
        source_height: sh,
        width: w,
        height: h,
        stages,
        upscaler,
        deinterlace,
        denoise,
        codec,
        bitrate,
        estimated_bytes: estimate_bytes(bitrate, source.duration_100ns, source.has_audio),
        notes,
    })
}

/// Nivel del filtro de reducción de ruido dentro del rango que declara el controlador:
/// `Low` es el valor por defecto del controlador y `High` el punto medio entre ese y el máximo.
pub fn filter_level(min: i32, max: i32, default: i32, d: Denoise) -> Option<i32> {
    if max < min {
        return None;
    }
    let def = default.clamp(min, max);
    match d {
        Denoise::Off => None,
        Denoise::Low => Some(def),
        Denoise::High => Some(def + (max - def + 1) / 2),
    }
}

/// Diferencia media absoluta entre dos planos de luma del mismo tamaño (0..255). Sirve para
/// saber si la superresolución actuó: con ella el cuadro sale distinto del escalado común.
pub fn mean_abs_diff(a: &[u8], b: &[u8]) -> f64 {
    let n = a.len().min(b.len());
    if n == 0 {
        return 0.0;
    }
    let sum: u64 = a[..n].iter().zip(&b[..n]).map(|(x, y)| x.abs_diff(*y) as u64).sum();
    sum as f64 / n as f64
}

/// Umbral de [`mean_abs_diff`] por encima del cual se considera que la superresolución actuó.
/// Dos escalados comunes del mismo cuadro dan 0; la de RTX cambia bordes y texturas.
pub const ENGAGED_DIFF: f64 = 0.05;

/// Nombre (raíz) de la versión mejorada junto a la raíz del maestro: `<raíz> (mejorada)`,
/// `<raíz> (mejorada 2)`… evitando las raíces ocupadas (en minúsculas).
pub fn enhanced_stem(master_stem: &str, taken: &std::collections::HashSet<String>) -> String {
    (1u32..)
        .map(|n| {
            if n == 1 {
                format!("{master_stem} ({ENHANCED_LABEL})")
            } else {
                format!("{master_stem} ({ENHANCED_LABEL} {n})")
            }
        })
        .find(|s| !taken.contains(&s.to_lowercase()))
        .expect("siempre hay un número libre")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps() -> EnhanceCaps {
        EnhanceCaps {
            gpu: "GPU".into(),
            vendor: Some(GpuVendor::Nvidia),
            video_processor: true,
            rtx_vsr: true,
            intel_vsr: false,
            deinterlace_adaptive: true,
            deinterlace: true,
            denoise: true,
            hevc_encoder: true,
            models: vec![],
        }
    }

    fn src(w: u32, h: u32) -> EnhanceSource {
        EnhanceSource {
            width: w,
            height: h,
            par_num: 1,
            par_den: 1,
            rotation: 0,
            fps_num: 30,
            fps_den: 1,
            interlace: Interlace::Progressive,
            duration_100ns: 600_000_000,
            has_audio: true,
        }
    }

    #[test]
    fn display_size_applies_pixel_aspect_and_rotation() {
        assert_eq!(display_size(720, 576, 16, 15, 0), (768, 576));
        assert_eq!(display_size(720, 576, 64, 45, 0), (1024, 576));
        assert_eq!(display_size(1440, 1080, 4, 3, 0), (1920, 1080));
        assert_eq!(display_size(640, 480, 1, 1, 90), (480, 640));
        assert_eq!(display_size(640, 480, 0, 0, 0), (640, 480));
        assert_eq!(display_size(640, 480, 99, 1, 0), (640, 480));
        assert_eq!(display_size(0, 480, 1, 1, 0), (2, 2));
        let (w, h) = display_size(175, 143, 1, 1, 0);
        assert_eq!((w % 2, h % 2), (0, 0));
    }

    #[test]
    fn target_size_fills_the_box_keeping_aspect() {
        // 4:3 SD a 1080p: 1440x1080, no 1920 de ancho.
        assert_eq!(target_size(640, 480, OutputSize::Hd1080), (1440, 1080));
        assert_eq!(target_size(1024, 576, OutputSize::Hd1080), (1920, 1080));
        assert_eq!(target_size(320, 240, OutputSize::Uhd2160), (2880, 2160));
        // Vertical.
        assert_eq!(target_size(480, 640, OutputSize::Hd1080), (1080, 1440));
        assert_eq!(target_size(1080, 1920, OutputSize::Uhd2160), (2160, 3840));
        // El doble.
        assert_eq!(target_size(640, 480, OutputSize::Double), (1280, 960));
        assert_eq!(target_size(176, 144, OutputSize::Double), (352, 288));
        // El doble con tope en 4K.
        assert_eq!(target_size(2560, 1440, OutputSize::Double), (3840, 2160));
    }

    #[test]
    fn target_size_never_shrinks_except_above_4k() {
        assert_eq!(target_size(1920, 1080, OutputSize::Hd1080), (1920, 1080));
        assert_eq!(target_size(2560, 1440, OutputSize::Hd1080), (2560, 1440));
        assert_eq!(target_size(3840, 2160, OutputSize::Double), (3840, 2160));
        assert_eq!(target_size(7680, 4320, OutputSize::Uhd2160), (3840, 2160));
        assert_eq!(target_size(0, 10, OutputSize::Hd1080), (2, 2));
        // Ultra ancho: lo limita el ancho.
        assert_eq!(target_size(1000, 250, OutputSize::Hd1080), (1920, 480));
    }

    #[test]
    fn upscaler_choice() {
        let opts = EnhanceOptions::default();
        let c = caps();
        assert_eq!(choose_upscaler(&c, &opts, (640, 480), (1440, 1080)), Upscaler::RtxVsr);
        // Sin agrandar no hay superresolución.
        assert_eq!(choose_upscaler(&c, &opts, (1920, 1080), (1920, 1080)), Upscaler::None);
        // Agrandar solo un lado no cuenta.
        assert_eq!(choose_upscaler(&c, &opts, (1920, 1080), (1920, 1200)), Upscaler::None);
        let intel = EnhanceCaps { rtx_vsr: false, intel_vsr: true, ..caps() };
        assert_eq!(choose_upscaler(&intel, &opts, (640, 480), (1440, 1080)), Upscaler::IntelVsr);
        let none = EnhanceCaps { rtx_vsr: false, ..caps() };
        assert_eq!(choose_upscaler(&none, &opts, (640, 480), (1440, 1080)), Upscaler::Standard);
        let off = EnhanceOptions { super_resolution: false, ..opts };
        assert_eq!(choose_upscaler(&c, &off, (640, 480), (1440, 1080)), Upscaler::Standard);
    }

    #[test]
    fn plan_for_an_interlaced_camcorder_video() {
        let s = EnhanceSource { interlace: Interlace::TopFirst, par_num: 16, par_den: 15, ..src(720, 576) };
        let p = plan(&s, &caps(), &EnhanceOptions::default()).unwrap();
        assert_eq!((p.source_width, p.source_height), (768, 576));
        assert_eq!((p.width, p.height), (1440, 1080));
        assert!(p.deinterlace);
        assert_eq!(p.upscaler, Upscaler::RtxVsr);
        assert_eq!(p.denoise, Denoise::Low);
        assert_eq!(p.codec, OutputCodec::H264);
        assert!(p.notes.is_empty(), "{:?}", p.notes);
        assert_eq!(
            p.stages,
            vec![Stage::VideoProcessor { deinterlace: true, denoise: Denoise::Low, upscaler: Upscaler::RtxVsr, width: 1440, height: 1080 }]
        );
        assert_eq!(p.bitrate, enhance_bitrate(1440, 1080, 30.0, OutputCodec::H264));
        assert_eq!(p.estimated_bytes, estimate_bytes(p.bitrate, s.duration_100ns, true));
    }

    #[test]
    fn plan_falls_back_and_explains() {
        // Progresivo: no se desentrelaza aunque se pida.
        let p = plan(&src(640, 480), &caps(), &EnhanceOptions::default()).unwrap();
        assert!(!p.deinterlace);
        // Sin superresolución ni desentrelazado ni ruido ni HEVC.
        let poor = EnhanceCaps {
            rtx_vsr: false,
            deinterlace: false,
            deinterlace_adaptive: false,
            denoise: false,
            hevc_encoder: false,
            ..caps()
        };
        let s = EnhanceSource { interlace: Interlace::Mixed, ..src(640, 480) };
        let opts = EnhanceOptions { codec: OutputCodec::Hevc, ..EnhanceOptions::default() };
        let p = plan(&s, &poor, &opts).unwrap();
        assert!(!p.deinterlace);
        assert_eq!(p.denoise, Denoise::Off);
        assert_eq!(p.upscaler, Upscaler::Standard);
        assert_eq!(p.codec, OutputCodec::H264);
        let text = p.notes.join(" | ");
        for needle in ["desentrelazado", "ruido", "superresolución", "HEVC"] {
            assert!(text.contains(needle), "{needle}: {text}");
        }
        // Solo bob.
        let bob = EnhanceCaps { deinterlace_adaptive: false, ..caps() };
        let p = plan(&s, &bob, &EnhanceOptions::default()).unwrap();
        assert!(p.deinterlace && p.notes.iter().any(|n| n.contains("bob")));
        // Ya en 1080p: se explica que no se agranda.
        let p = plan(&src(1920, 1080), &caps(), &EnhanceOptions::default()).unwrap();
        assert_eq!(p.upscaler, Upscaler::None);
        assert!(p.notes.iter().any(|n| n.contains("no se agranda")));
    }

    #[test]
    fn plan_refuses_without_video_processor_or_size() {
        let none = EnhanceCaps::default();
        assert!(plan(&src(640, 480), &none, &EnhanceOptions::default()).unwrap_err().contains("procesador de video"));
        assert!(plan(&src(0, 0), &caps(), &EnhanceOptions::default()).is_err());
    }

    #[test]
    fn bitrate_and_size_estimate() {
        assert_eq!(enhance_bitrate(1920, 1080, 30.0, OutputCodec::H264), 7_464_960);
        assert!(enhance_bitrate(1920, 1080, 30.0, OutputCodec::Hevc) < 7_464_960);
        assert_eq!(enhance_bitrate(320, 240, 30.0, OutputCodec::H264), 2_000_000);
        assert_eq!(enhance_bitrate(3840, 2160, 60.0, OutputCodec::H264), 40_000_000);
        assert_eq!(enhance_bitrate(1280, 720, f64::NAN, OutputCodec::H264), enhance_bitrate(1280, 720, 30.0, OutputCodec::H264));
        // 10 s a 8 Mb/s sin audio: 10 MB + 1 %.
        assert_eq!(estimate_bytes(8_000_000, 100_000_000, false), 10_100_000);
        assert!(estimate_bytes(8_000_000, 100_000_000, true) > 10_100_000);
        assert_eq!(estimate_bytes(8_000_000, 0, true), 0);
    }

    #[test]
    fn filter_levels() {
        assert_eq!(filter_level(0, 100, 50, Denoise::Off), None);
        assert_eq!(filter_level(0, 100, 50, Denoise::Low), Some(50));
        assert_eq!(filter_level(0, 100, 50, Denoise::High), Some(75));
        assert_eq!(filter_level(0, 64, 0, Denoise::High), Some(32));
        // Por defecto fuera del rango: se acota.
        assert_eq!(filter_level(0, 10, 99, Denoise::Low), Some(10));
        assert_eq!(filter_level(5, 1, 3, Denoise::Low), None);
    }

    #[test]
    fn engagement_metric() {
        assert_eq!(mean_abs_diff(&[1, 2, 3], &[1, 2, 3]), 0.0);
        assert_eq!(mean_abs_diff(&[0, 10], &[10, 0]), 10.0);
        assert_eq!(mean_abs_diff(&[], &[]), 0.0);
        assert!(mean_abs_diff(&[0; 100], &[[0u8; 99].as_slice(), &[10]].concat()) > ENGAGED_DIFF);
    }


    #[test]
    fn small_inputs_are_prescaled_for_rtx() {
        assert_eq!(vsr_input_size((640, 480), (1440, 1080)), PreScale::NotNeeded);
        assert_eq!(vsr_input_size((480, 360), (960, 720)), PreScale::NotNeeded);
        match vsr_input_size((320, 240), (1440, 1080)) {
            PreScale::Needed(w, h) => {
                assert!(w as u64 * h as u64 >= RTX_VSR_MIN_PIXELS);
                assert!(w < 1440 && h < 1080 && w % 2 == 0 && h % 2 == 0);
                assert!((w as f64 / h as f64 - 4.0 / 3.0).abs() < 0.02, "{w}x{h}");
                assert!(w <= 484, "el menor posible: {w}x{h}");
            }
            other => panic!("{other:?}"),
        }
        // Al doble, 320x240 → 640x480: el intermedio (480x360) cabe.
        assert!(matches!(vsr_input_size((320, 240), (640, 480)), PreScale::Needed(..)));
        // 176x144 al doble (352x288): no hay intermedio posible.
        assert_eq!(vsr_input_size((176, 144), (352, 288)), PreScale::Impossible);
        assert_eq!(vsr_input_size((0, 0), (352, 288)), PreScale::Impossible);
    }

    #[test]
    fn plan_prescales_small_videos_and_falls_back_when_impossible() {
        let p = plan(&src(320, 240), &caps(), &EnhanceOptions::default()).unwrap();
        assert_eq!(p.upscaler, Upscaler::RtxVsr);
        assert_eq!(p.stages.len(), 2, "{:?}", p.stages);
        match (&p.stages[0], &p.stages[1]) {
            (
                Stage::VideoProcessor { upscaler: Upscaler::Standard, denoise: Denoise::Low, width: iw, .. },
                Stage::VideoProcessor { upscaler: Upscaler::RtxVsr, deinterlace: false, denoise: Denoise::Off, width: 1440, height: 1080 },
            ) => assert!(*iw < 1440),
            other => panic!("{other:?}"),
        }
        assert!(p.notes.iter().any(|n| n.contains("agranda primero")));
        let opts = EnhanceOptions { size: OutputSize::Double, ..EnhanceOptions::default() };
        let p = plan(&src(176, 144), &caps(), &opts).unwrap();
        assert_eq!(p.upscaler, Upscaler::Standard);
        assert_eq!(p.stages.len(), 1);
        assert!(p.notes.iter().any(|n| n.contains("demasiado chico")));
        // Intel no tiene el mínimo medido: una sola etapa.
        let intel = EnhanceCaps { rtx_vsr: false, intel_vsr: true, ..caps() };
        assert_eq!(plan(&src(320, 240), &intel, &EnhanceOptions::default()).unwrap().stages.len(), 1);
    }
    #[test]
    fn enhanced_stems_skip_taken_names() {
        let mut taken = std::collections::HashSet::new();
        assert_eq!(enhanced_stem("2019/03/2019-03-12 18.42.07", &taken), "2019/03/2019-03-12 18.42.07 (mejorada)");
        taken.insert("2019/03/2019-03-12 18.42.07 (mejorada)".to_string());
        assert_eq!(enhanced_stem("2019/03/2019-03-12 18.42.07", &taken), "2019/03/2019-03-12 18.42.07 (mejorada 2)");
        // Sin distinguir mayúsculas.
        taken.insert("2019/03/2019-03-12 18.42.07 (mejorada 2)".to_string());
        assert_eq!(enhanced_stem("2019/03/2019-03-12 18.42.07", &taken), "2019/03/2019-03-12 18.42.07 (mejorada 3)");
    }

    #[test]
    fn options_deserialize_from_the_ui_shape() {
        let o: EnhanceOptions = serde_json::from_str(
            r#"{"size":"uhd2160","codec":"hevc","deinterlace":false,"denoise":"high","superResolution":true}"#,
        )
        .unwrap();
        assert_eq!(o.size, OutputSize::Uhd2160);
        assert_eq!(o.codec, OutputCodec::Hevc);
        assert_eq!(o.denoise, Denoise::High);
        assert!(!o.deinterlace);
        assert_eq!(serde_json::to_value(Upscaler::RtxVsr).unwrap()["kind"], "rtx_vsr");
    }

    #[test]
    fn vendors() {
        assert_eq!(vendor_of(0x10DE), GpuVendor::Nvidia);
        assert_eq!(vendor_of(0x8086), GpuVendor::Intel);
        assert_eq!(vendor_of(0x1002), GpuVendor::Amd);
        assert_eq!(vendor_of(0x1414), GpuVendor::Other);
    }
}
