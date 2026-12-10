//! Video playback in the viewer (ADR-0021): which formats WebView2's `<video>` plays
//! as is and which need a compatible copy (H.264 + AAC in MP4), the size
//! and bit rate of that copy and its name in the cache. Pure logic: reading the
//! file with Media Foundation lives in `acervo-win::transcode`.

use crate::model::Hash32;

/// Version of the compatible-copy format. Raising it invalidates the previous ones (changes the
/// file name in the cache).
pub const PROXY_VERSION: u32 = 1;

/// Cap of the compatible copies: 1080p (long side 1920 and short side 1080).
pub const PROXY_MAX_LONG: u32 = 1920;
pub const PROXY_MAX_SHORT: u32 = 1080;

/// Video codec according to Media Foundation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VideoCodec {
    H264,
    Hevc,
    Mpeg1,
    Mpeg2,
    /// MPEG-4 parte 2 (DivX, Xvid, MP4V).
    Mpeg4Part2,
    H263,
    Mjpeg,
    /// Windows Media Video y VC-1.
    Wmv,
    Vp8,
    Vp9,
    Av1,
    /// DV from tape cameras.
    Dv,
    /// Other: the FourCC or the GUID, to display it.
    Other(String),
}

/// Audio codec according to Media Foundation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioCodec {
    Aac,
    Mp3,
    /// MPEG-1 layer I/II (MP2, typical of MPG and of some cameras).
    Mpeg,
    Pcm,
    Ac3,
    Eac3,
    Amr,
    Wma,
    Opus,
    Vorbis,
    Flac,
    Alac,
    Other(String),
}

/// What is known about a video after opening it with Media Foundation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VideoProbe {
    pub video: Option<VideoCodec>,
    pub audio: Option<AudioCodec>,
    /// Encoded size (before rotating).
    pub width: u32,
    pub height: u32,
    /// Rotation to display it upright, in degrees clockwise (0, 90, 180, 270).
    pub rotation: u32,
    /// Duration in units of 100 ns (0 if unknown).
    pub duration_100ns: u64,
}

/// Container family by extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Container {
    /// MP4, M4V, MOV, 3GP: ISO BMFF, which Chromium's demuxer reads.
    Mp4,
    WebM,
    /// MTS, AVI, MPG, WMV, MKV, etc.: `<video>` does not open them.
    Other,
}

pub fn container_of(ext: &str) -> Container {
    match ext.to_ascii_lowercase().as_str() {
        "mp4" | "m4v" | "mov" | "3gp" | "3g2" => Container::Mp4,
        "webm" => Container::WebM,
        _ => Container::Other,
    }
}

/// How a video is played in the viewer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Playback {
    /// The original as is. If `<video>` still fails (HEVC without the extension or hardware,
    /// an odd profile), the interface asks for the compatible copy.
    Direct,
    /// The compatible copy is needed; `reason` explains why, for the user.
    Proxy { reason: String },
    /// It can be neither played nor converted (damaged or incomplete file).
    Unsupported { reason: String },
}

fn video_ok_in_mp4(v: &VideoCodec) -> bool {
    // HEVC is tried directly: WebView2 plays it with the HEVC extension and hardware, and if
    // not, the interface falls back to the copy. AV1 and VP9 in MP4 are also read by Chromium.
    matches!(v, VideoCodec::H264 | VideoCodec::Hevc | VideoCodec::Av1 | VideoCodec::Vp9)
}

fn audio_ok_in_mp4(a: &AudioCodec) -> bool {
    matches!(a, AudioCodec::Aac | AudioCodec::Mp3 | AudioCodec::Opus | AudioCodec::Flac)
}

pub fn video_codec_label(v: &VideoCodec) -> String {
    match v {
        VideoCodec::H264 => "H.264".into(),
        VideoCodec::Hevc => "HEVC (H.265)".into(),
        VideoCodec::Mpeg1 => "MPEG-1".into(),
        VideoCodec::Mpeg2 => "MPEG-2".into(),
        VideoCodec::Mpeg4Part2 => "MPEG-4 parte 2".into(),
        VideoCodec::H263 => "H.263".into(),
        VideoCodec::Mjpeg => "Motion JPEG".into(),
        VideoCodec::Wmv => "Windows Media Video".into(),
        VideoCodec::Vp8 => "VP8".into(),
        VideoCodec::Vp9 => "VP9".into(),
        VideoCodec::Av1 => "AV1".into(),
        VideoCodec::Dv => "DV".into(),
        VideoCodec::Other(s) => s.clone(),
    }
}

pub fn audio_codec_label(a: &AudioCodec) -> String {
    match a {
        AudioCodec::Aac => "AAC".into(),
        AudioCodec::Mp3 => "MP3".into(),
        AudioCodec::Mpeg => "MPEG audio".into(),
        AudioCodec::Pcm => "PCM".into(),
        AudioCodec::Ac3 => "Dolby Digital (AC-3)".into(),
        AudioCodec::Eac3 => "Dolby Digital Plus".into(),
        AudioCodec::Amr => "AMR".into(),
        AudioCodec::Wma => "Windows Media Audio".into(),
        AudioCodec::Opus => "Opus".into(),
        AudioCodec::Vorbis => "Vorbis".into(),
        AudioCodec::Flac => "FLAC".into(),
        AudioCodec::Alac => "Apple Lossless".into(),
        AudioCodec::Other(s) => s.clone(),
    }
}

/// Decides how to play a video by its extension and what Media Foundation said.
pub fn decide(ext: &str, probe: &VideoProbe) -> Playback {
    let container = container_of(ext);
    if container == Container::WebM {
        return Playback::Direct;
    }
    if container == Container::Other {
        return Playback::Proxy { reason: format!("el formato {} no se reproduce dentro de la app", ext.to_ascii_uppercase()) };
    }
    if let Some(v) = &probe.video {
        if !video_ok_in_mp4(v) {
            return Playback::Proxy { reason: format!("el video está en {}", video_codec_label(v)) };
        }
    }
    if let Some(a) = &probe.audio {
        if !audio_ok_in_mp4(a) {
            return Playback::Proxy { reason: format!("el audio está en {}", audio_codec_label(a)) };
        }
    }
    if probe.video.is_none() && probe.audio.is_none() {
        return Playback::Unsupported { reason: "el archivo no tiene pistas de video ni de audio".into() };
    }
    Playback::Direct
}

/// What to do when Media Foundation could not open the file. `incomplete` = it is an MP4/MOV
/// without the `moov` box (cut copy or recording). An MP4 or WebM that Media Foundation does not
/// understand is tried anyway in `<video>`; the rest has no fix.
pub fn decide_unreadable(ext: &str, incomplete: bool, error: &str) -> Playback {
    if incomplete {
        return Playback::Unsupported {
            reason: "el archivo está incompleto: le falta el índice (caja moov), probablemente una copia o grabación cortada".into(),
        };
    }
    match container_of(ext) {
        Container::Mp4 | Container::WebM => Playback::Direct,
        Container::Other => Playback::Unsupported { reason: format!("Windows no pudo leer el video: {error}") },
    }
}

/// Size of the copy, in the encoded orientation (before rotating): the display
/// size (applying the pixel aspect ratio, e.g. AVCHD 1440x1080 with
/// 4:3 pixels) reduced to fit in 1920x1080 (or 1080x1920 if vertical), without enlarging,
/// with even sides and at least 2.
pub fn proxy_size(width: u32, height: u32, par_num: u32, par_den: u32) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (2, 2);
    }
    let par = if par_num > 0 && par_den > 0 { par_num as f64 / par_den as f64 } else { 1.0 };
    let par = if (0.2..=5.0).contains(&par) { par } else { 1.0 };
    let dw = width as f64 * par;
    let dh = height as f64;
    let (max_w, max_h) = if dw >= dh { (PROXY_MAX_LONG, PROXY_MAX_SHORT) } else { (PROXY_MAX_SHORT, PROXY_MAX_LONG) };
    let scale = (max_w as f64 / dw).min(max_h as f64 / dh).min(1.0);
    let even = |v: f64| ((v.round() as u32) / 2 * 2).max(2);
    (even(dw * scale), even(dh * scale))
}

/// Bit rate of the copy (bits/s): about 0.08 bits per pixel and frame, between 0.5 and 6 Mb/s.
/// It is a preview: disk size takes priority over fidelity.
pub fn proxy_bitrate(width: u32, height: u32, fps: f64) -> u32 {
    let fps = if fps.is_finite() && fps > 0.0 { fps.min(60.0) } else { 30.0 };
    let bps = width as f64 * height as f64 * fps * 0.08;
    bps.clamp(500_000.0, 6_000_000.0) as u32
}

/// Size after applying the rotation (90 and 270 swap width and height).
pub fn rotated_size(width: u32, height: u32, rotation: u32) -> (u32, u32) {
    if rotation % 180 == 90 {
        (height, width)
    } else {
        (width, height)
    }
}

/// Normalizes any rotation to 0, 90, 180 or 270.
pub fn normalize_rotation(deg: i64) -> u32 {
    let r = deg.rem_euclid(360);
    match r {
        45..=134 => 90,
        135..=224 => 180,
        225..=314 => 270,
        _ => 0,
    }
}

/// Name of the copy in the cache: by content and by format version.
pub fn proxy_file_name(hash: &Hash32) -> String {
    format!("{}-v{PROXY_VERSION}.mp4", hash.to_hex())
}

/// Name of the file with the saved decision.
pub fn decision_file_name(hash: &Hash32) -> String {
    format!("{}.decision", hash.to_hex())
}

/// Serializes the decision for the cache (one line, version included).
pub fn decision_to_text(p: &Playback) -> String {
    let one_line = |s: &str| s.replace(['\r', '\n'], " ");
    match p {
        Playback::Direct => format!("v{PROXY_VERSION}\tdirect\t"),
        Playback::Proxy { reason } => format!("v{PROXY_VERSION}\tproxy\t{}", one_line(reason)),
        Playback::Unsupported { reason } => format!("v{PROXY_VERSION}\tunsupported\t{}", one_line(reason)),
    }
}

/// Reads a saved decision; `None` if the text is from another version or is not understood.
pub fn decision_from_text(s: &str) -> Option<Playback> {
    let mut parts = s.trim_end_matches(['\r', '\n']).splitn(3, '\t');
    if parts.next()? != format!("v{PROXY_VERSION}") {
        return None;
    }
    let mode = parts.next()?;
    let reason = parts.next().unwrap_or("").to_string();
    match mode {
        "direct" => Some(Playback::Direct),
        "proxy" => Some(Playback::Proxy { reason }),
        "unsupported" => Some(Playback::Unsupported { reason }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe(v: Option<VideoCodec>, a: Option<AudioCodec>) -> VideoProbe {
        VideoProbe { video: v, audio: a, width: 1920, height: 1080, rotation: 0, duration_100ns: 10_000_000 }
    }

    #[test]
    fn h264_with_aac_in_mp4_family_plays_directly() {
        let p = probe(Some(VideoCodec::H264), Some(AudioCodec::Aac));
        for ext in ["mp4", "MP4", "m4v", "mov", "MOV", "3gp"] {
            assert_eq!(decide(ext, &p), Playback::Direct, "{ext}");
        }
        assert_eq!(decide("mov", &probe(Some(VideoCodec::H264), None)), Playback::Direct);
        assert_eq!(decide("mp4", &probe(Some(VideoCodec::H264), Some(AudioCodec::Mp3))), Playback::Direct);
    }

    #[test]
    fn hevc_is_tried_directly_and_webm_always() {
        assert_eq!(decide("mov", &probe(Some(VideoCodec::Hevc), Some(AudioCodec::Aac))), Playback::Direct);
        assert_eq!(decide("webm", &probe(Some(VideoCodec::Other("XYZ".into())), None)), Playback::Direct);
    }

    #[test]
    fn other_containers_always_need_a_proxy() {
        let p = probe(Some(VideoCodec::H264), Some(AudioCodec::Ac3));
        for ext in ["mts", "m2ts", "avi", "mpg", "mpeg", "wmv", "mkv", "MTS"] {
            match decide(ext, &p) {
                Playback::Proxy { reason } => assert!(reason.contains(&ext.to_ascii_uppercase()), "{reason}"),
                other => panic!("{ext}: {other:?}"),
            }
        }
    }

    #[test]
    fn unsupported_codecs_inside_mp4_need_a_proxy_with_a_reason() {
        let cases = [
            (probe(Some(VideoCodec::Mpeg4Part2), Some(AudioCodec::Aac)), "MPEG-4 parte 2"),
            (probe(Some(VideoCodec::Mjpeg), Some(AudioCodec::Pcm)), "Motion JPEG"),
            (probe(Some(VideoCodec::H263), Some(AudioCodec::Amr)), "H.263"),
            (probe(Some(VideoCodec::H264), Some(AudioCodec::Pcm)), "PCM"),
            (probe(Some(VideoCodec::H264), Some(AudioCodec::Amr)), "AMR"),
            (probe(Some(VideoCodec::H264), Some(AudioCodec::Alac)), "Apple Lossless"),
        ];
        for (p, needle) in cases {
            match decide("mov", &p) {
                Playback::Proxy { reason } => assert!(reason.contains(needle), "{reason} / {needle}"),
                other => panic!("{p:?}: {other:?}"),
            }
        }
    }

    #[test]
    fn a_file_without_streams_is_unsupported() {
        assert!(matches!(decide("mp4", &probe(None, None)), Playback::Unsupported { .. }));
    }

    #[test]
    fn unreadable_files() {
        assert!(matches!(decide_unreadable("mp4", true, "x"), Playback::Unsupported { reason } if reason.contains("moov")));
        assert_eq!(decide_unreadable("mp4", false, "x"), Playback::Direct);
        assert_eq!(decide_unreadable("webm", false, "x"), Playback::Direct);
        assert!(matches!(decide_unreadable("avi", false, "códec"), Playback::Unsupported { reason } if reason.contains("códec")));
    }

    #[test]
    fn proxy_size_caps_at_1080p_keeps_aspect_and_is_even() {
        assert_eq!(proxy_size(3840, 2160, 1, 1), (1920, 1080));
        assert_eq!(proxy_size(1920, 1080, 1, 1), (1920, 1080));
        // No agranda.
        assert_eq!(proxy_size(640, 480, 1, 1), (640, 480));
        // Vertical: the long side is the height.
        assert_eq!(proxy_size(2160, 3840, 1, 1), (1080, 1920));
        // Anamorphic AVCHD: 1440x1080 with 4:3 pixels looks like 1920x1080.
        assert_eq!(proxy_size(1440, 1080, 4, 3), (1920, 1080));
        // DV PAL 720x576 con 16:15 -> 768x576.
        assert_eq!(proxy_size(720, 576, 16, 15), (768, 576));
        // Lados impares se redondean a pares.
        let (w, h) = proxy_size(321, 241, 1, 1);
        assert_eq!((w % 2, h % 2), (0, 0));
        // Absurd or zero ratio: it is ignored.
        assert_eq!(proxy_size(640, 480, 0, 0), (640, 480));
        assert_eq!(proxy_size(640, 480, 1000, 1), (640, 480));
        assert_eq!(proxy_size(0, 480, 1, 1), (2, 2));
        // Ultra wide limited by the width.
        assert_eq!(proxy_size(4000, 1000, 1, 1), (1920, 480));
    }

    #[test]
    fn bitrate_scales_with_pixels_and_is_clamped() {
        assert_eq!(proxy_bitrate(1920, 1080, 30.0), 4_976_640);
        assert_eq!(proxy_bitrate(160, 120, 30.0), 500_000);
        assert_eq!(proxy_bitrate(1920, 1080, 120.0), 6_000_000);
        assert_eq!(proxy_bitrate(1280, 720, f64::NAN), proxy_bitrate(1280, 720, 30.0));
    }

    #[test]
    fn rotation_helpers() {
        assert_eq!(rotated_size(1920, 1080, 90), (1080, 1920));
        assert_eq!(rotated_size(1920, 1080, 270), (1080, 1920));
        assert_eq!(rotated_size(1920, 1080, 180), (1920, 1080));
        assert_eq!(normalize_rotation(-90), 270);
        assert_eq!(normalize_rotation(450), 90);
        assert_eq!(normalize_rotation(180), 180);
        assert_eq!(normalize_rotation(10), 0);
    }

    #[test]
    fn cache_names_depend_on_content_and_version() {
        let a = Hash32([0xab; 32]);
        let b = Hash32([0xcd; 32]);
        assert_eq!(proxy_file_name(&a), format!("{}-v{PROXY_VERSION}.mp4", "ab".repeat(32)));
        assert_ne!(proxy_file_name(&a), proxy_file_name(&b));
        assert!(decision_file_name(&a).ends_with(".decision"));
    }

    #[test]
    fn decisions_round_trip_and_reject_other_versions() {
        for p in [
            Playback::Direct,
            Playback::Proxy { reason: "el audio está en AC-3".into() },
            Playback::Unsupported { reason: "dañado\ncon salto".into() },
        ] {
            let text = decision_to_text(&p);
            assert!(!text.contains('\n'));
            let back = decision_from_text(&text).unwrap();
            match (&p, &back) {
                (Playback::Unsupported { .. }, Playback::Unsupported { reason }) => assert_eq!(reason, "dañado con salto"),
                _ => assert_eq!(back, p),
            }
        }
        assert_eq!(decision_from_text("v0\tdirect\t"), None);
        assert_eq!(decision_from_text("basura"), None);
        assert_eq!(decision_from_text(&format!("v{PROXY_VERSION}\tquizas\t")), None);
    }
}
