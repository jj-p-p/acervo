//! Video quality enhancement (ADR-0022): what is done to each video (deinterlace,
//! reduce noise, super resolution), what size it comes out at, with which codec and how much space it will take.
//! Pure logic: file reading, the GPU and encoding live in
//! `acervo-win::enhance`, and writing into the library in [`crate::derived`].
//!
//! The enhancement chain is a list of stages ([`Stage`]). Today there are two kinds of stage: the
//! driver's video processor (deinterlacing, noise reduction and scaling, with
//! RTX or Intel super resolution if present) and an ONNX super-resolution model (Windows ML),
//! which has its place in the contract ([`Upscaler::Model`]) but is not offered yet.

use serde::{Deserialize, Serialize};

/// Label of the enhanced version in its name (ADR-0016): `YYYY-MM-DD hh.mm.ss (mejorada).mp4`.
pub const ENHANCED_LABEL: &str = "mejorada";

/// Maximum output box: 4K UHD (long side 3840 and short side 2160).
pub const MAX_LONG: u32 = 3840;
pub const MAX_SHORT: u32 = 2160;

/// Requested output size.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputSize {
    /// Double the display size (capped at 4K).
    Double,
    /// Fill 1920x1080 (1080x1920 if vertical) keeping the aspect ratio.
    Hd1080,
    /// Llenar 3840x2160 (2160x3840 si es vertical).
    Uhd2160,
}

/// Codec of the enhanced version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputCodec {
    /// Plays everywhere (also inside the app without a compatible copy).
    H264,
    /// Takes a third less at equal quality; Windows needs the HEVC extension to play it.
    Hevc,
}

/// Strength of the driver's noise reduction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Denoise {
    Off,
    Low,
    High,
}

/// What the user asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnhanceOptions {
    pub size: OutputSize,
    pub codec: OutputCodec,
    /// Deinterlace if the video is interlaced (tape cameras, AVCHD 1080i).
    pub deinterlace: bool,
    pub denoise: Denoise,
    /// Use the driver's super resolution (RTX or Intel) if available.
    pub super_resolution: bool,
}

impl Default for EnhanceOptions {
    fn default() -> Self {
        Self { size: OutputSize::Hd1080, codec: OutputCodec::H264, deinterlace: true, denoise: Denoise::Low, super_resolution: true }
    }
}

/// How the image is enlarged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Upscaler {
    /// NVIDIA RTX Video Super Resolution (D3D11 video processor extension).
    RtxVsr,
    /// Intel super resolution (VPE extension of the D3D11 video processor).
    IntelVsr,
    /// Scaling by the driver's video processor (high-quality filter, no AI).
    Standard,
    /// ONNX super-resolution model with Windows ML (e.g. Real-ESRGAN
    /// realesr-general-x4v3, factor 4). Reserved place: not offered yet (ADR-0022).
    Model { name: String, factor: u32 },
    /// Not enlarged (the output has the original's display size).
    None,
}

/// A stage of the enhancement chain, in order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Stage {
    /// Driver video processor (D3D11): deinterlaces, reduces noise and scales.
    VideoProcessor { deinterlace: bool, denoise: Denoise, upscaler: Upscaler, width: u32, height: u32 },
    /// ONNX model that multiplies the size by `factor` (reserved place, ADR-0022).
    Model { name: String, factor: u32 },
}

/// GPU vendor, by PCI identifier.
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

/// What this machine can do (probe of `acervo-win::enhance::capabilities`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnhanceCaps {
    /// Name of the GPU in use (empty if there is no video processor).
    pub gpu: String,
    pub vendor: Option<GpuVendor>,
    /// The D3D11 video processor is available (without it nothing can be enhanced).
    pub video_processor: bool,
    /// The driver accepted the RTX super-resolution extension.
    pub rtx_vsr: bool,
    /// The driver accepted the Intel super-resolution extension.
    pub intel_vsr: bool,
    /// Adaptive or motion-compensated deinterlacing (otherwise by line
    /// duplication, "bob").
    pub deinterlace_adaptive: bool,
    /// Deinterlacing of some kind (bob at minimum).
    pub deinterlace: bool,
    /// Driver noise-reduction filter.
    pub denoise: bool,
    /// An HEVC encoder is present (hardware or system).
    pub hevc_encoder: bool,
    /// ONNX super-resolution models available (empty for now, ADR-0022).
    pub models: Vec<String>,
}

/// Interlacing mode of the original according to Media Foundation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Interlace {
    #[default]
    Progressive,
    /// Campos entrelazados, el superior primero.
    TopFirst,
    BottomFirst,
    /// It may carry both interlaced and progressive frames (AVCHD, MPEG-2): each frame decides.
    Mixed,
    Unknown,
}

impl Interlace {
    /// `true` si conviene desentrelazar.
    pub fn may_be_interlaced(self) -> bool {
        !matches!(self, Interlace::Progressive)
    }
}

/// What is known about the original in order to enhance it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnhanceSource {
    /// Encoded size (before rotating).
    pub width: u32,
    pub height: u32,
    pub par_num: u32,
    pub par_den: u32,
    /// Rotation to display it upright (0, 90, 180, 270).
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

/// Plan for a video: what is done and what comes out.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnhancePlan {
    /// Display size of the original (already rotated and with the pixel aspect
    /// ratio applied).
    pub source_width: u32,
    pub source_height: u32,
    pub width: u32,
    pub height: u32,
    pub stages: Vec<Stage>,
    pub upscaler: Upscaler,
    pub deinterlace: bool,
    pub denoise: Denoise,
    pub codec: OutputCodec,
    /// Video bit rate (bits/s).
    pub bitrate: u32,
    pub estimated_bytes: u64,
    /// Explanations for the user (why it is not enlarged, why there is no RTX...).
    pub notes: Vec<String>,
}

fn even(v: f64) -> u32 {
    ((v.round() as u32) / 2 * 2).max(2)
}

/// Display size: the encoded one with the pixel aspect ratio applied (to the
/// width) and rotated. Absurd ratios are ignored.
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

/// Box of an output size, in the video's orientation.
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

/// Output size for a display size `dw`x`dh`: keeps the aspect ratio, even sides,
/// never smaller than the original nor larger than 4K.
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
    // Never shrink: an original larger than the box keeps its size (unless it exceeds
    // 4K, in which case it is reduced to 4K so that the encoder accepts it).
    let cap = (MAX_LONG as f64 / fw.max(fh)).min(MAX_SHORT as f64 / fw.min(fh));
    let scale = scale.max(1.0).min(cap);
    (even(fw * scale), even(fh * scale))
}

/// `true` if the output enlarges on both sides (super resolution only acts when enlarging).
pub fn upscales(src: (u32, u32), dst: (u32, u32)) -> bool {
    dst.0 > src.0 && dst.1 > src.1
}

/// Bit rate of the enhanced version (bits/s): about 0.12 bits per pixel and frame in H.264
/// (1080p30 ≈ 7.5 Mb/s) and two thirds of that in HEVC, between 2 and 40 Mb/s. It is a file to
/// keep: quality takes priority over size, unlike the compatible copy.
pub fn enhance_bitrate(width: u32, height: u32, fps: f64, codec: OutputCodec) -> u32 {
    let fps = if fps.is_finite() && fps > 0.0 { fps.min(60.0) } else { 30.0 };
    let bpp = match codec {
        OutputCodec::H264 => 0.12,
        OutputCodec::Hevc => 0.08,
    };
    (width as f64 * height as f64 * fps * bpp).clamp(2_000_000.0, 40_000_000.0) as u32
}

/// AAC audio of the enhanced version (bits/s).
pub const AUDIO_BITRATE: u32 = 128_000;

/// Estimated file size: video + audio + 1 % container.
pub fn estimate_bytes(bitrate: u32, duration_100ns: u64, has_audio: bool) -> u64 {
    let secs = duration_100ns as f64 / 10_000_000.0;
    let bits = (bitrate as f64 + if has_audio { AUDIO_BITRATE as f64 } else { 0.0 }) * secs;
    (bits / 8.0 * 1.01).round() as u64
}

/// Which scaler to use: the vendor's super resolution if requested, the machine has it and the
/// output enlarges; otherwise, the video processor's scaling.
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


/// Minimum input area (in pixels) at which RTX super resolution acts. Measured on an
/// RTX 5060 with driver 32.0.16.2101: 480x360 (172,800) and 640x352 act; 480x352,
/// 640x240, 352x288 and 320x240 come out identical to common scaling. NVIDIA does not document it.
pub const RTX_VSR_MIN_PIXELS: u64 = 172_800;

/// If the input is too small for RTX super resolution, what size to enlarge it to first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreScale {
    /// The input is already enough.
    NotNeeded,
    /// Enlarge first to this size (same aspect ratio) with common scaling.
    Needed(u32, u32),
    /// Even enlarging first it does not reach the output size with margin.
    Impossible,
}

/// Intermediate size so that RTX super resolution acts on `src` (display
/// size) heading to `dst`: the smallest with at least [`RTX_VSR_MIN_PIXELS`], same
/// aspect ratio and even sides, that is still smaller than `dst` on both sides.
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

/// Builds the plan of a video. `Err` with the reason if it cannot be enhanced on this machine.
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

/// Level of the noise-reduction filter within the range the driver declares:
/// `Low` is the driver's default value and `High` the midpoint between that and the maximum.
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

/// Mean absolute difference between two luma planes of the same size (0..255). Used to
/// know whether super resolution acted: with it the frame comes out different from common scaling.
pub fn mean_abs_diff(a: &[u8], b: &[u8]) -> f64 {
    let n = a.len().min(b.len());
    if n == 0 {
        return 0.0;
    }
    let sum: u64 = a[..n].iter().zip(&b[..n]).map(|(x, y)| x.abs_diff(*y) as u64).sum();
    sum as f64 / n as f64
}

/// Threshold of [`mean_abs_diff`] above which super resolution is considered to have acted.
/// Two common scalings of the same frame give 0; RTX changes edges and textures.
pub const ENGAGED_DIFF: f64 = 0.05;

/// Name (stem) of the enhanced version next to the master's stem: `<stem> (mejorada)`,
/// `<stem> (mejorada 2)`... avoiding occupied stems (lowercase).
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
        // 4:3 SD to 1080p: 1440x1080, not 1920 wide.
        assert_eq!(target_size(640, 480, OutputSize::Hd1080), (1440, 1080));
        assert_eq!(target_size(1024, 576, OutputSize::Hd1080), (1920, 1080));
        assert_eq!(target_size(320, 240, OutputSize::Uhd2160), (2880, 2160));
        // Vertical.
        assert_eq!(target_size(480, 640, OutputSize::Hd1080), (1080, 1440));
        assert_eq!(target_size(1080, 1920, OutputSize::Uhd2160), (2160, 3840));
        // El doble.
        assert_eq!(target_size(640, 480, OutputSize::Double), (1280, 960));
        assert_eq!(target_size(176, 144, OutputSize::Double), (352, 288));
        // Double, capped at 4K.
        assert_eq!(target_size(2560, 1440, OutputSize::Double), (3840, 2160));
    }

    #[test]
    fn target_size_never_shrinks_except_above_4k() {
        assert_eq!(target_size(1920, 1080, OutputSize::Hd1080), (1920, 1080));
        assert_eq!(target_size(2560, 1440, OutputSize::Hd1080), (2560, 1440));
        assert_eq!(target_size(3840, 2160, OutputSize::Double), (3840, 2160));
        assert_eq!(target_size(7680, 4320, OutputSize::Uhd2160), (3840, 2160));
        assert_eq!(target_size(0, 10, OutputSize::Hd1080), (2, 2));
        // Ultra wide: limited by the width.
        assert_eq!(target_size(1000, 250, OutputSize::Hd1080), (1920, 480));
    }

    #[test]
    fn upscaler_choice() {
        let opts = EnhanceOptions::default();
        let c = caps();
        assert_eq!(choose_upscaler(&c, &opts, (640, 480), (1440, 1080)), Upscaler::RtxVsr);
        // Without enlarging there is no super resolution.
        assert_eq!(choose_upscaler(&c, &opts, (1920, 1080), (1920, 1080)), Upscaler::None);
        // Enlarging only one side does not count.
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
        // Progressive: it is not deinterlaced even if requested.
        let p = plan(&src(640, 480), &caps(), &EnhanceOptions::default()).unwrap();
        assert!(!p.deinterlace);
        // No super resolution, nor deinterlacing, nor noise, nor HEVC.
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
        // Already at 1080p: it explains that it is not enlarged.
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
        // Default outside the range: it is clamped.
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
        // At double, 320x240 → 640x480: the intermediate (480x360) fits.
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
        // Intel has no measured minimum: a single stage.
        let intel = EnhanceCaps { rtx_vsr: false, intel_vsr: true, ..caps() };
        assert_eq!(plan(&src(320, 240), &intel, &EnhanceOptions::default()).unwrap().stages.len(), 1);
    }
    #[test]
    fn enhanced_stems_skip_taken_names() {
        let mut taken = std::collections::HashSet::new();
        assert_eq!(enhanced_stem("2019/03/2019-03-12 18.42.07", &taken), "2019/03/2019-03-12 18.42.07 (mejorada)");
        taken.insert("2019/03/2019-03-12 18.42.07 (mejorada)".to_string());
        assert_eq!(enhanced_stem("2019/03/2019-03-12 18.42.07", &taken), "2019/03/2019-03-12 18.42.07 (mejorada 2)");
        // Case-insensitive.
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
