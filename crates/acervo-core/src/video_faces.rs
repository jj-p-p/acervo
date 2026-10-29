//! Caras en videos (ADR-0020): qué fotogramas mirar y cómo reducir las detecciones de todos
//! ellos a una cara por persona. Todo es puro; la extracción de fotogramas la hace
//! `Platform::video_frames` y la detección `faces::detect_faces`.

use crate::faces::{self, FoundFace, EMB_SIZE};

/// Separación objetivo entre fotogramas muestreados.
pub const FRAME_INTERVAL_MS: u64 = 4_000;
/// Tope de fotogramas por video: el costo de un video queda acotado al de una docena de
/// fotos, sea cual sea su duración.
pub const MAX_FRAMES: usize = 12;
/// Fracción del principio y del final que se salta (fundidos, cámara apuntando al piso).
pub const EDGE_FRACTION: f64 = 0.05;
/// Similitud (coseno) a partir de la cual dos caras del mismo video son la misma persona.
/// Es el umbral de agrupamiento general (`faces::CLUSTER_THRESHOLD`): dentro de un mismo
/// video la luz y la cámara se mantienen, así que la misma persona suele superar de lejos
/// este valor, y además dos caras de un mismo fotograma nunca se unen.
pub const VIDEO_DEDUP_THRESHOLD: f32 = faces::CLUSTER_THRESHOLD;

/// Instantes (ms desde el inicio) de los fotogramas a analizar de un video de
/// `duration_ms`. Se reparte el tramo central (sin el 5 % de cada borde) en `n` partes
/// iguales, con `n = ceil(tramo / 4 s)` entre 1 y [`MAX_FRAMES`], y se toma el centro de cada
/// parte. Sin duración conocida (o cero) se mira solo el primer fotograma.
pub fn frame_times(duration_ms: Option<u64>) -> Vec<u64> {
    let d = match duration_ms {
        Some(d) if d > 0 => d,
        _ => return vec![0],
    };
    let edge = (d as f64 * EDGE_FRACTION).round() as u64;
    let start = edge;
    let span = d.saturating_sub(2 * edge).max(1);
    let n = span.div_ceil(FRAME_INTERVAL_MS).clamp(1, MAX_FRAMES as u64);
    (0..n).map(|i| start + span * (2 * i + 1) / (2 * n)).collect()
}

/// Cara detectada en un fotograma de un video.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameFace {
    /// Instante real del fotograma (ms).
    pub frame_ms: u64,
    pub face: FoundFace,
}

/// Una persona dentro de un video: la mejor de sus caras y el vector promedio de todas.
#[derive(Clone, Debug, PartialEq)]
pub struct VideoPerson {
    /// Fotograma y caja de la cara de mejor calidad (de ahí sale el recorte).
    pub best: FrameFace,
    /// Centroide normalizado de todas sus caras en el video: más estable que un solo
    /// fotograma frente a gestos y perfiles.
    pub embedding: Vec<f32>,
    /// En cuántos fotogramas apareció.
    pub frames: u32,
}

/// Calidad de una cara para elegir la representativa: puntaje del detector por el lado
/// menor de la caja, saturado en la entrada de SFace (más grande que 112 px no aporta).
pub fn quality(f: &FoundFace) -> f32 {
    let side = f.detection.w.min(f.detection.h).max(0.0);
    f.detection.score * (side.min(EMB_SIZE as f32) / EMB_SIZE as f32)
}

struct Group {
    best: FrameFace,
    sum: Vec<f32>,
    frames: Vec<u64>,
}

/// Reduce las caras de todos los fotogramas de un video a una por persona.
///
/// Agrupamiento por líder en orden de calidad descendente (a igualdad, por instante y
/// posición, para que sea determinista): cada cara se une al grupo de centroide más
/// parecido si alcanza `threshold` y si ese grupo no tiene ya una cara del mismo fotograma
/// (dos caras simultáneas son dos personas); si no, abre un grupo propio. El primero de cada
/// grupo es, por el orden, su mejor cara. El resultado va por instante y posición.
pub fn dedup(mut found: Vec<FrameFace>, threshold: f32) -> Vec<VideoPerson> {
    found.retain(|f| faces::normalize(&f.face.embedding).is_some());
    found.sort_by(|a, b| {
        quality(&b.face)
            .total_cmp(&quality(&a.face))
            .then(a.frame_ms.cmp(&b.frame_ms))
            .then(a.face.bbox[0].total_cmp(&b.face.bbox[0]))
    });
    let mut groups: Vec<Group> = Vec::new();
    for f in found {
        let Some(e) = faces::normalize(&f.face.embedding) else { continue };
        let mut best: Option<(usize, f32)> = None;
        for (i, g) in groups.iter().enumerate() {
            if g.frames.contains(&f.frame_ms) {
                continue;
            }
            let Some(c) = faces::normalize(&g.sum) else { continue };
            if c.len() != e.len() {
                continue;
            }
            let s = faces::cosine(&c, &e);
            if s >= threshold && best.is_none_or(|(_, bs)| s > bs) {
                best = Some((i, s));
            }
        }
        match best {
            Some((i, _)) => {
                let g = &mut groups[i];
                for (s, x) in g.sum.iter_mut().zip(&e) {
                    *s += x;
                }
                g.frames.push(f.frame_ms);
            }
            None => groups.push(Group { sum: e, frames: vec![f.frame_ms], best: f }),
        }
    }
    let mut out: Vec<VideoPerson> = groups
        .into_iter()
        .filter_map(|g| {
            Some(VideoPerson { embedding: faces::normalize(&g.sum)?, frames: g.frames.len() as u32, best: g.best })
        })
        .collect();
    out.sort_by(|a, b| a.best.frame_ms.cmp(&b.best.frame_ms).then(a.best.face.bbox[0].total_cmp(&b.best.face.bbox[0])));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::faces::Detection;

    #[test]
    fn unknown_or_zero_duration_looks_at_the_first_frame_only() {
        assert_eq!(frame_times(None), vec![0]);
        assert_eq!(frame_times(Some(0)), vec![0]);
    }

    #[test]
    fn short_clip_gets_one_frame_in_the_middle() {
        assert_eq!(frame_times(Some(2_000)), vec![1_000]);
        assert_eq!(frame_times(Some(1)), vec![0], "un video de 1 ms no se sale de su duración");
    }

    #[test]
    fn frames_are_evenly_spread_inside_the_skipped_edges() {
        // 20 s: tramo 1-19 s (18 s) → ceil(18/4) = 5 partes de 3,6 s.
        assert_eq!(frame_times(Some(20_000)), vec![2_800, 6_400, 10_000, 13_600, 17_200]);
        for d in [3_000u64, 9_999, 60_000, 3_600_000] {
            let t = frame_times(Some(d));
            assert!(t.windows(2).all(|w| w[0] < w[1]), "crecientes: {t:?}");
            assert!(*t.first().unwrap() >= d / 20 && *t.last().unwrap() <= d - d / 20, "{d}: {t:?}");
        }
    }

    #[test]
    fn long_videos_are_capped() {
        assert_eq!(frame_times(Some(60_000)).len(), MAX_FRAMES);
        assert_eq!(frame_times(Some(10 * 3_600_000)).len(), MAX_FRAMES);
        assert_eq!(frame_times(Some(40_000)).len(), 9, "36 s de tramo: 9 fotogramas");
    }

    fn face(x: f32, side: f32, score: f32, e: &[f32]) -> FoundFace {
        let detection = Detection { x, y: 10.0, w: side, h: side, landmarks: [[0.0; 2]; 5], score };
        FoundFace { detection, bbox: [x / 1000.0, 0.01, side / 1000.0, side / 1000.0], landmarks: [[0.0; 2]; 5], embedding: e.to_vec() }
    }

    fn at(ms: u64, f: FoundFace) -> FrameFace {
        FrameFace { frame_ms: ms, face: f }
    }

    const ANA: [f32; 3] = [1.0, 0.0, 0.0];
    const ANA2: [f32; 3] = [0.9, 0.3, 0.0];
    const LUIS: [f32; 3] = [0.0, 1.0, 0.0];

    #[test]
    fn one_person_across_frames_becomes_one_face_with_the_best_crop() {
        let got = dedup(
            vec![
                at(1_000, face(10.0, 40.0, 0.9, &ANA)),
                at(5_000, face(20.0, 100.0, 0.95, &ANA2)),
                at(9_000, face(30.0, 60.0, 0.99, &ANA)),
            ],
            VIDEO_DEDUP_THRESHOLD,
        );
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].frames, 3);
        assert_eq!(got[0].best.frame_ms, 5_000, "la cara más grande gana aunque otra tenga mejor puntaje");
        let c = faces::centroid(&[&ANA, &ANA2, &ANA]).unwrap();
        assert!(faces::cosine(&got[0].embedding, &c) > 0.9999, "el vector es el centroide");
    }

    #[test]
    fn different_people_stay_apart_and_come_out_in_time_order() {
        let got = dedup(
            vec![
                at(5_000, face(10.0, 80.0, 0.9, &LUIS)),
                at(1_000, face(10.0, 80.0, 0.9, &ANA)),
                at(9_000, face(10.0, 80.0, 0.8, &LUIS)),
            ],
            VIDEO_DEDUP_THRESHOLD,
        );
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].best.frame_ms, got[0].frames), (1_000, 1));
        assert_eq!((got[1].best.frame_ms, got[1].frames), (5_000, 2));
    }

    #[test]
    fn two_faces_in_the_same_frame_are_never_merged() {
        // Gemelos: vectores casi iguales, pero aparecen juntos en el mismo fotograma.
        let got = dedup(
            vec![at(1_000, face(10.0, 80.0, 0.9, &ANA)), at(1_000, face(500.0, 80.0, 0.9, &ANA2))],
            VIDEO_DEDUP_THRESHOLD,
        );
        assert_eq!(got.len(), 2);
        assert!(got[0].best.face.bbox[0] < got[1].best.face.bbox[0], "ordenadas por posición");
    }

    #[test]
    fn the_threshold_decides_whether_similar_faces_merge() {
        let faces = || vec![at(1_000, face(10.0, 80.0, 0.9, &ANA)), at(2_000, face(10.0, 80.0, 0.9, &ANA2))];
        let sim = faces::cosine(&faces::normalize(&ANA).unwrap(), &faces::normalize(&ANA2).unwrap());
        assert_eq!(dedup(faces(), sim - 0.01).len(), 1);
        assert_eq!(dedup(faces(), sim + 0.01).len(), 2);
    }

    #[test]
    fn null_embeddings_are_dropped_and_empty_input_gives_nothing() {
        assert!(dedup(Vec::new(), VIDEO_DEDUP_THRESHOLD).is_empty());
        let got = dedup(vec![at(0, face(0.0, 80.0, 0.9, &[0.0, 0.0, 0.0]))], VIDEO_DEDUP_THRESHOLD);
        assert!(got.is_empty());
    }

    #[test]
    fn quality_saturates_at_the_embedder_input() {
        assert!(quality(&face(0.0, 50.0, 0.9, &ANA)) < quality(&face(0.0, 100.0, 0.9, &ANA)));
        assert_eq!(quality(&face(0.0, 112.0, 0.9, &ANA)), quality(&face(0.0, 400.0, 0.9, &ANA)));
    }
}
