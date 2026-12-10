//! Faces in videos (ADR-0020): which frames to look at and how to reduce the detections of all
//! of them to one face per person. All of it is pure; frame extraction is done by
//! `Platform::video_frames` and detection by `faces::detect_faces`.

use crate::faces::{self, FoundFace, EMB_SIZE};

/// Target spacing between sampled frames.
pub const FRAME_INTERVAL_MS: u64 = 4_000;
/// Cap on frames per video: the cost of a video is bounded to that of a dozen
/// photos, whatever its duration.
pub const MAX_FRAMES: usize = 12;
/// Fraction of the start and the end that is skipped (fades, camera pointing at the floor).
pub const EDGE_FRACTION: f64 = 0.05;
/// Similarity (cosine) from which two faces of the same video are the same person.
/// It is the general clustering threshold (`faces::CLUSTER_THRESHOLD`): within one
/// video the light and the camera stay the same, so the same person usually exceeds
/// this value by far, and also two faces of the same frame are never merged.
pub const VIDEO_DEDUP_THRESHOLD: f32 = faces::CLUSTER_THRESHOLD;

/// Instants (ms from the start) of the frames to analyze of a video of
/// `duration_ms`. The central stretch (without 5 % at each edge) is split into `n` equal
/// parts, with `n = ceil(stretch / 4 s)` between 1 and [`MAX_FRAMES`], and the center of each
/// part is taken. Without a known duration (or zero) only the first frame is looked at.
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

/// A person within a video: the best of their faces and the average vector of all.
#[derive(Clone, Debug, PartialEq)]
pub struct VideoPerson {
    /// Frame and box of the best-quality face (the crop comes from there).
    pub best: FrameFace,
    /// Normalized centroid of all their faces in the video: more stable than a single
    /// frame against expressions and profiles.
    pub embedding: Vec<f32>,
    /// In how many frames they appeared.
    pub frames: u32,
}

/// Quality of a face to choose the representative: detector score times the shorter
/// side of the box, saturated at the SFace input (larger than 112 px adds nothing).
pub fn quality(f: &FoundFace) -> f32 {
    let side = f.detection.w.min(f.detection.h).max(0.0);
    f.detection.score * (side.min(EMB_SIZE as f32) / EMB_SIZE as f32)
}

struct Group {
    best: FrameFace,
    sum: Vec<f32>,
    frames: Vec<u64>,
}

/// Reduces the faces of all the frames of a video to one per person.
///
/// Leader clustering in descending quality order (ties by instant and
/// position, to be deterministic): each face joins the group with the most similar
/// centroid if it reaches `threshold` and if that group does not already have a face of the same frame
/// (two simultaneous faces are two people); otherwise, it opens a group of its own. The first of each
/// group is, by the order, its best face. The result goes by instant and position.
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
        // Twins: almost equal vectors, but they appear together in the same frame.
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
