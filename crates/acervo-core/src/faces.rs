//! Face recognition math (ADR-0010): tensor preparation, YuNet decoding,
//! NMS, alignment to the ArcFace template, similarity and clustering. All of it is
//! pure; inference is done by a `FaceEngine` (Windows ML in `acervo-win`).
//!
//! Coordinate convention: OpenCV's, where the integer `x` is the center of pixel `x`.

use std::io;

use crate::model::RgbImage;
use crate::platform::FaceEngine;

/// Side of the fixed input of YuNet `2023mar`.
pub const DET_SIZE: u32 = 640;
/// Side of the SFace input.
pub const EMB_SIZE: u32 = 112;
/// Dimension of the SFace vector.
pub const EMB_DIM: usize = 128;
/// Strides of YuNet's three heads.
pub const STRIDES: [u32; 3] = [8, 16, 32];

/// ArcFace reference points at 112x112 (person's right eye, left eye,
/// nose, right mouth corner, left mouth corner), the same ones used by
/// OpenCV's `FaceRecognizerSF::alignCrop`.
pub const ARCFACE_REF: [[f32; 2]; 5] = [
    [38.2946, 51.6963],
    [73.5318, 51.5014],
    [56.0252, 71.7366],
    [41.5493, 92.3655],
    [70.7299, 92.2041],
];

/// Detection parameters (defaults from ADR-0010).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FaceParams {
    pub score_threshold: f32,
    pub nms_threshold: f32,
    /// Minimum side of the box, in pixels of the original image.
    pub min_size: f32,
    pub max_faces: usize,
}

impl Default for FaceParams {
    fn default() -> Self {
        Self { score_threshold: SCORE_THRESHOLD, nms_threshold: 0.3, min_size: 24.0, max_faces: 64 }
    }
}

/// Minimum YuNet score (ADR-0010, adjusted in ADR-0020: 0.8 missed faces in profile,
/// in low light or small; false detections are discarded from People).
pub const SCORE_THRESHOLD: f32 = 0.75;
/// Side of each tile of the second pass, in pixels of the decoded image.
pub const TILE_SIZE: u32 = 1024;
/// Overlap between tiles: a face up to this size fits whole in some tile.
pub const TILE_OVERLAP: u32 = 160;
/// Detector version. Raising it requeues all photos and videos to search for
/// faces again, keeping the names already set (`Db::replace_faces`).
/// 1: a single pass at 1280 px, threshold 0.8. 2: 2048 px + tiles + threshold 0.75 (ADR-0020).
pub const DETECTOR_VERSION: i64 = 2;

/// Clustering threshold for faces without a person (cosine).
pub const CLUSTER_THRESHOLD: f32 = 0.40;
/// Threshold to assign a face to a person on its own (cosine against the centroid of their confirmed
/// faces). Strict: well above [`SUGGEST_THRESHOLD`] (ADR-0020).
pub const AUTO_ASSIGN_THRESHOLD: f32 = 0.55;
/// Minimum margin over the second most similar person to assign without asking.
pub const AUTO_ASSIGN_MARGIN: f32 = 0.10;
/// Threshold to suggest a face to a person (cosine against their centroid).
pub const SUGGEST_THRESHOLD: f32 = 0.45;

/// How the original image was brought to the 640x640 input: scaled by `scale` and
/// placed at the top-left corner, with black padding below and to the right (same
/// as OpenCV's `FaceDetectorYN` padding).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Letterbox {
    pub scale: f32,
    pub src_w: u32,
    pub src_h: u32,
}

/// Detected face, in pixels of the original image.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Detection {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub landmarks: [[f32; 2]; 5],
    pub score: f32,
}

impl Detection {
    /// Box normalized to 0-1 relative to the image size.
    pub fn normalized(&self, img_w: u32, img_h: u32) -> [f32; 4] {
        let (w, h) = (img_w.max(1) as f32, img_h.max(1) as f32);
        [self.x / w, self.y / h, self.w / w, self.h / h]
    }
}

/// Face found with its vector already normalized.
#[derive(Clone, Debug, PartialEq)]
pub struct FoundFace {
    pub detection: Detection,
    /// Caja normalizada (x, y, w, h) en 0-1.
    pub bbox: [f32; 4],
    /// Puntos normalizados en 0-1.
    pub landmarks: [[f32; 2]; 5],
    pub embedding: Vec<f32>,
}

fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

/// Value of a channel with bilinear interpolation; outside the image it is 0 (constant border,
/// like `warpAffine` by default).
fn sample(img: &RgbImage, x: f32, y: f32, ch: usize) -> f32 {
    let (w, h) = (img.width as i64, img.height as i64);
    let x0 = x.floor();
    let y0 = y.floor();
    let fx = x - x0;
    let fy = y - y0;
    let px = |xi: i64, yi: i64| -> f32 {
        if xi < 0 || yi < 0 || xi >= w || yi >= h {
            0.0
        } else {
            img.data[((yi * w + xi) * 3) as usize + ch] as f32
        }
    };
    let (xi, yi) = (x0 as i64, y0 as i64);
    let top = px(xi, yi) * (1.0 - fx) + px(xi + 1, yi) * fx;
    let bottom = px(xi, yi + 1) * (1.0 - fx) + px(xi + 1, yi + 1) * fx;
    top * (1.0 - fy) + bottom * fy
}

/// Scales to `dw`x`dh`. When shrinking it averages the source area of each pixel (avoids
/// the aliasing of sampling a large photo); when enlarging it uses bilinear.
pub fn resize(img: &RgbImage, dw: u32, dh: u32) -> RgbImage {
    let dw = dw.max(1);
    let dh = dh.max(1);
    let mut out = vec![0u8; (dw * dh * 3) as usize];
    if img.width == 0 || img.height == 0 {
        return RgbImage { width: dw, height: dh, data: out };
    }
    let sx = img.width as f32 / dw as f32;
    let sy = img.height as f32 / dh as f32;
    for v in 0..dh {
        for u in 0..dw {
            let o = ((v * dw + u) * 3) as usize;
            if sx > 1.0 || sy > 1.0 {
                let x0 = ((u as f32 * sx) as u32).min(img.width - 1);
                let x1 = (((u + 1) as f32 * sx).ceil() as u32).clamp(x0 + 1, img.width);
                let y0 = ((v as f32 * sy) as u32).min(img.height - 1);
                let y1 = (((v + 1) as f32 * sy).ceil() as u32).clamp(y0 + 1, img.height);
                let mut acc = [0u32; 3];
                for y in y0..y1 {
                    for x in x0..x1 {
                        let i = ((y * img.width + x) * 3) as usize;
                        for (c, a) in acc.iter_mut().enumerate() {
                            *a += img.data[i + c] as u32;
                        }
                    }
                }
                let n = (x1 - x0) * (y1 - y0);
                for (c, a) in acc.iter().enumerate() {
                    out[o + c] = ((a + n / 2) / n) as u8;
                }
            } else {
                let x = ((u as f32 + 0.5) * sx - 0.5).clamp(0.0, (img.width - 1) as f32);
                let y = ((v as f32 + 0.5) * sy - 0.5).clamp(0.0, (img.height - 1) as f32);
                for c in 0..3 {
                    out[o + c] = sample(img, x, y, c).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
    RgbImage { width: dw, height: dh, data: out }
}

/// 1x3x640x640 tensor for YuNet: BGR, values 0-255, NCHW, image scaled to a long side of
/// 640 and placed at the top left.
pub fn prepare_detector_input(img: &RgbImage) -> (Vec<f32>, Letterbox) {
    let side = DET_SIZE as usize;
    let longest = img.width.max(img.height).max(1) as f32;
    let scale = DET_SIZE as f32 / longest;
    let dw = ((img.width as f32 * scale).round() as u32).clamp(1, DET_SIZE);
    let dh = ((img.height as f32 * scale).round() as u32).clamp(1, DET_SIZE);
    let scaled = resize(img, dw, dh);
    let mut t = vec![0f32; 3 * side * side];
    let plane = side * side;
    for y in 0..dh as usize {
        for x in 0..dw as usize {
            let i = (y * dw as usize + x) * 3;
            let o = y * side + x;
            // Canal 0 = B, 1 = G, 2 = R.
            t[o] = scaled.data[i + 2] as f32;
            t[plane + o] = scaled.data[i + 1] as f32;
            t[2 * plane + o] = scaled.data[i] as f32;
        }
    }
    (t, Letterbox { scale, src_w: img.width, src_h: img.height })
}

fn iou(a: &Detection, b: &Detection) -> f32 {
    let x1 = a.x.max(b.x);
    let y1 = a.y.max(b.y);
    let x2 = (a.x + a.w).min(b.x + b.w);
    let y2 = (a.y + a.h).min(b.y + b.h);
    let inter = (x2 - x1).max(0.0) * (y2 - y1).max(0.0);
    let union = a.w * a.h + b.w * b.h - inter;
    if union <= 0.0 {
        0.0
    } else {
        inter / union
    }
}

/// Non-maximum suppression: from highest to lowest score, discards those that overlap an already
/// chosen one with IoU greater than `threshold`.
pub fn nms(mut dets: Vec<Detection>, threshold: f32) -> Vec<Detection> {
    dets.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut keep: Vec<Detection> = Vec::new();
    for d in dets {
        if keep.iter().all(|k| iou(k, &d) <= threshold) {
            keep.push(d);
        }
    }
    keep
}

/// Interprets the 12 outputs of YuNet (order of the `FaceEngine::detect` contract) the way
/// OpenCV 4.x's `FaceDetectorYNImpl::postProcess` does
/// (`modules/objdetect/src/face_detect.cpp`), and returns the faces in pixels of the
/// original image after NMS, filtered by minimum size and limited to `max_faces`.
pub fn decode_yunet(outputs: &[Vec<f32>], lb: &Letterbox, p: &FaceParams) -> io::Result<Vec<Detection>> {
    if outputs.len() != 12 {
        return Err(invalid("YuNet debe entregar 12 salidas"));
    }
    if lb.scale <= 0.0 || !lb.scale.is_finite() {
        return Err(invalid("escala inválida"));
    }
    let mut dets = Vec::new();
    for (i, &stride) in STRIDES.iter().enumerate() {
        let cols = (DET_SIZE / stride) as usize;
        let n = cols * cols;
        let cls = &outputs[i];
        let obj = &outputs[i + 3];
        let bbox = &outputs[i + 6];
        let kps = &outputs[i + 9];
        if cls.len() != n || obj.len() != n || bbox.len() != n * 4 || kps.len() != n * 10 {
            return Err(invalid("tamaño de salida de YuNet inesperado"));
        }
        let s = stride as f32;
        for idx in 0..n {
            let r = (idx / cols) as f32;
            let c = (idx % cols) as f32;
            let score = (cls[idx].clamp(0.0, 1.0) * obj[idx].clamp(0.0, 1.0)).sqrt();
            if !score.is_finite() || score < p.score_threshold {
                continue;
            }
            let cx = (c + bbox[idx * 4]) * s;
            let cy = (r + bbox[idx * 4 + 1]) * s;
            let w = bbox[idx * 4 + 2].exp() * s;
            let h = bbox[idx * 4 + 3].exp() * s;
            let mut landmarks = [[0f32; 2]; 5];
            for (k, lm) in landmarks.iter_mut().enumerate() {
                lm[0] = (kps[idx * 10 + 2 * k] + c) * s / lb.scale;
                lm[1] = (kps[idx * 10 + 2 * k + 1] + r) * s / lb.scale;
            }
            let d = Detection {
                x: (cx - w / 2.0) / lb.scale,
                y: (cy - h / 2.0) / lb.scale,
                w: w / lb.scale,
                h: h / lb.scale,
                landmarks,
                score,
            };
            if [d.x, d.y, d.w, d.h].iter().all(|v| v.is_finite()) {
                dets.push(d);
            }
        }
    }
    let (iw, ih) = (lb.src_w as f32, lb.src_h as f32);
    let mut out: Vec<Detection> = nms(dets, p.nms_threshold)
        .into_iter()
        .filter(|d| {
            let (cx, cy) = (d.x + d.w / 2.0, d.y + d.h / 2.0);
            // Center inside the real image (not in the padding) and sufficient size.
            cx >= 0.0 && cy >= 0.0 && cx < iw && cy < ih && d.w.min(d.h) >= p.min_size
        })
        .map(|mut d| {
            // Clips the box to the image.
            let x2 = (d.x + d.w).min(iw);
            let y2 = (d.y + d.h).min(ih);
            d.x = d.x.max(0.0);
            d.y = d.y.max(0.0);
            d.w = x2 - d.x;
            d.h = y2 - d.y;
            d
        })
        .collect();
    out.truncate(p.max_faces);
    Ok(out)
}

/// Similarity (scale, rotation, translation, no reflection) by least squares that takes
/// `src` to `dst`: returns `(a, b, tx, ty)` with `dst ≈ [a -b; b a]·src + t`. It is the closed
/// form of Umeyama restricted to 2D.
pub fn similarity_transform(src: &[[f32; 2]], dst: &[[f32; 2]]) -> Option<(f32, f32, f32, f32)> {
    if src.len() != dst.len() || src.len() < 2 {
        return None;
    }
    let n = src.len() as f64;
    let mean = |p: &[[f32; 2]]| {
        let (mut x, mut y) = (0f64, 0f64);
        for q in p {
            x += q[0] as f64;
            y += q[1] as f64;
        }
        (x / n, y / n)
    };
    let (msx, msy) = mean(src);
    let (mdx, mdy) = mean(dst);
    let (mut num_a, mut num_b, mut den) = (0f64, 0f64, 0f64);
    for (s, d) in src.iter().zip(dst) {
        let (sx, sy) = (s[0] as f64 - msx, s[1] as f64 - msy);
        let (dx, dy) = (d[0] as f64 - mdx, d[1] as f64 - mdy);
        num_a += sx * dx + sy * dy;
        num_b += sx * dy - sy * dx;
        den += sx * sx + sy * sy;
    }
    if den < 1e-9 {
        return None;
    }
    let a = num_a / den;
    let b = num_b / den;
    let tx = mdx - (a * msx - b * msy);
    let ty = mdy - (b * msx + a * msy);
    Some((a as f32, b as f32, tx as f32, ty as f32))
}

/// Aligned 112x112 (RGB) crop from the 5 face points in `img`.
pub fn align_face(img: &RgbImage, landmarks: &[[f32; 2]; 5]) -> Option<RgbImage> {
    let (a, b, tx, ty) = similarity_transform(landmarks, &ARCFACE_REF)?;
    let det = a * a + b * b;
    if det < 1e-12 || !det.is_finite() {
        return None;
    }
    let side = EMB_SIZE;
    let mut data = vec![0u8; (side * side * 3) as usize];
    for v in 0..side {
        for u in 0..side {
            // Inversa: src = M⁻¹ (dst − t), con M⁻¹ = [a b; −b a] / (a² + b²).
            let (dx, dy) = (u as f32 - tx, v as f32 - ty);
            let sx = (a * dx + b * dy) / det;
            let sy = (-b * dx + a * dy) / det;
            let o = ((v * side + u) * 3) as usize;
            for c in 0..3 {
                data[o + c] = sample(img, sx, sy, c).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    Some(RgbImage { width: side, height: side, data })
}

/// 1x3x112x112 tensor for SFace: RGB, values 0-255, NCHW (the model subtracts 127.5
/// internally). OpenCV calls `blobFromImage(aligned, 1, Size(112,112), 0, swapRB=true)`
/// on a BGR, which is equivalent to RGB here.
pub fn prepare_embed_input(aligned: &RgbImage) -> io::Result<Vec<f32>> {
    if aligned.width != EMB_SIZE || aligned.height != EMB_SIZE || aligned.data.len() != (EMB_SIZE * EMB_SIZE * 3) as usize {
        return Err(invalid("el recorte alineado debe ser de 112x112"));
    }
    let plane = (EMB_SIZE * EMB_SIZE) as usize;
    let mut t = vec![0f32; 3 * plane];
    for i in 0..plane {
        for c in 0..3 {
            t[c * plane + i] = aligned.data[i * 3 + c] as f32;
        }
    }
    Ok(t)
}

/// Normaliza a norma 1. Un vector nulo o no finito devuelve `None`.
pub fn normalize(v: &[f32]) -> Option<Vec<f32>> {
    let n: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n <= 1e-12 || !n.is_finite() {
        return None;
    }
    Some(v.iter().map(|x| x / n).collect())
}

/// Cosine similarity. For already-normalized vectors it is the dot product.
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mut dot = 0f32;
    let mut na = 0f32;
    let mut nb = 0f32;
    for (x, y) in a.iter().zip(b) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    if na <= 0.0 || nb <= 0.0 {
        return 0.0;
    }
    dot / (na.sqrt() * nb.sqrt())
}

fn check_image(img: &RgbImage) -> io::Result<()> {
    if img.width == 0 || img.height == 0 || img.data.len() != (img.width * img.height * 3) as usize {
        return Err(invalid("imagen RGB inválida"));
    }
    Ok(())
}

/// Boxes of the faces of `img` in one YuNet pass over the whole image.
fn detect_boxes(img: &RgbImage, engine: &dyn FaceEngine, p: &FaceParams) -> io::Result<Vec<Detection>> {
    let (input, lb) = prepare_detector_input(img);
    let outputs = engine.detect(&input)?;
    decode_yunet(&outputs, &lb, p)
}

/// Detects the faces of `img` in a single pass and computes the vector of each.
pub fn detect_faces(img: &RgbImage, engine: &dyn FaceEngine, p: &FaceParams) -> io::Result<Vec<FoundFace>> {
    check_image(img)?;
    let dets = detect_boxes(img, engine, p)?;
    embed_detections(img, dets, engine)
}

/// Tiles `(x, y, width, height)` of side `tile` that cover an image of `w`x`h` with at
/// least `overlap` pixels of overlap, evenly distributed (the last one touches the edge).
pub fn tile_grid(w: u32, h: u32, tile: u32, overlap: u32) -> Vec<(u32, u32, u32, u32)> {
    let axis = |len: u32| -> Vec<(u32, u32)> {
        if len <= tile || tile <= overlap {
            return vec![(0, len)];
        }
        let n = (len - overlap).div_ceil(tile - overlap).max(2);
        let last = len - tile;
        (0..n).map(|i| ((last as u64 * i as u64 / (n - 1) as u64) as u32, tile)).collect()
    };
    let mut out = Vec::new();
    for (y, th) in axis(h) {
        for (x, tw) in axis(w) {
            out.push((x, y, tw, th));
        }
    }
    out
}

fn crop(img: &RgbImage, x: u32, y: u32, w: u32, h: u32) -> RgbImage {
    let mut data = Vec::with_capacity((w * h * 3) as usize);
    for row in y..y + h {
        let start = ((row * img.width + x) * 3) as usize;
        data.extend_from_slice(&img.data[start..start + (w * 3) as usize]);
    }
    RgbImage { width: w, height: h, data }
}

/// Longer-reach detection (ADR-0020): one pass over the whole image (large
/// faces) and, if the image is considerably larger than a tile, another over overlapping tiles
/// of [`TILE_SIZE`] (small faces, which in the whole pass fall below what YuNet
/// sees). In a tile, faces cut by an interior edge are discarded (another tile or
/// the whole pass sees them complete) and in the end all are merged with NMS.
pub fn detect_faces_tiled(img: &RgbImage, engine: &dyn FaceEngine, p: &FaceParams) -> io::Result<Vec<FoundFace>> {
    check_image(img)?;
    let mut all = detect_boxes(img, engine, p)?;
    if img.width.max(img.height) as f32 > TILE_SIZE as f32 * 1.25 {
        const EDGE: f32 = 2.0;
        for (tx, ty, tw, th) in tile_grid(img.width, img.height, TILE_SIZE, TILE_OVERLAP) {
            let tile = crop(img, tx, ty, tw, th);
            for mut d in detect_boxes(&tile, engine, p)? {
                let cut = (tx > 0 && d.x <= EDGE)
                    || (ty > 0 && d.y <= EDGE)
                    || (tx + tw < img.width && d.x + d.w >= tw as f32 - EDGE)
                    || (ty + th < img.height && d.y + d.h >= th as f32 - EDGE);
                if cut {
                    continue;
                }
                d.x += tx as f32;
                d.y += ty as f32;
                for lm in d.landmarks.iter_mut() {
                    lm[0] += tx as f32;
                    lm[1] += ty as f32;
                }
                all.push(d);
            }
        }
    }
    let mut dets = nms(all, p.nms_threshold);
    dets.truncate(p.max_faces);
    // Stable order from left to right and from top to bottom.
    dets.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    embed_detections(img, dets, engine)
}

/// Computes the vector of each detection (in pixels of `img`).
fn embed_detections(img: &RgbImage, dets: Vec<Detection>, engine: &dyn FaceEngine) -> io::Result<Vec<FoundFace>> {
    let mut found = Vec::with_capacity(dets.len());
    for d in dets {
        let Some(aligned) = align_face(img, &d.landmarks) else { continue };
        let raw = engine.embed(&prepare_embed_input(&aligned)?)?;
        if raw.len() != EMB_DIM {
            return Err(invalid("SFace debe entregar 128 valores"));
        }
        let Some(embedding) = normalize(&raw) else { continue };
        let (w, h) = (img.width as f32, img.height as f32);
        let mut landmarks = d.landmarks;
        for lm in landmarks.iter_mut() {
            lm[0] /= w;
            lm[1] /= h;
        }
        found.push(FoundFace { detection: d, bbox: d.normalized(img.width, img.height), landmarks, embedding });
    }
    Ok(found)
}

/// Vector to bytes (f32 little endian), to store it in the database.
pub fn embedding_to_bytes(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

/// Inverse of [`embedding_to_bytes`]; `None` if the length is not a multiple of 4.
pub fn embedding_from_bytes(b: &[u8]) -> Option<Vec<f32>> {
    if !b.len().is_multiple_of(4) {
        return None;
    }
    Some(b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
}

/// Centroide normalizado de varios vectores.
pub fn centroid(embs: &[&[f32]]) -> Option<Vec<f32>> {
    let first = embs.first()?;
    let mut sum = vec![0f32; first.len()];
    for e in embs {
        if e.len() != sum.len() {
            return None;
        }
        for (s, x) in sum.iter_mut().zip(e.iter()) {
            *s += x;
        }
    }
    normalize(&sum)
}

/// Group of faces without a person during incremental clustering.
#[derive(Clone, Debug, PartialEq)]
pub struct FaceCluster {
    pub id: i64,
    /// Sum of the normalized vectors of its members.
    pub sum: Vec<f32>,
    pub count: u32,
}

impl FaceCluster {
    pub fn centroid(&self) -> Option<Vec<f32>> {
        normalize(&self.sum)
    }
}

/// Incremental leader clustering: each face (in the given order; the caller sorts by
/// id so it is deterministic) goes to the group with the most similar centroid if the similarity
/// reaches `threshold`; otherwise it opens a new group with id `*next_id`. Returns
/// `(face id, group id)`. Faces with a null vector are skipped.
pub fn cluster_incremental(
    clusters: &mut Vec<FaceCluster>,
    faces: &[(i64, Vec<f32>)],
    threshold: f32,
    next_id: &mut i64,
) -> Vec<(i64, i64)> {
    let mut centroids: Vec<Option<Vec<f32>>> = clusters.iter().map(|c| c.centroid()).collect();
    let mut out = Vec::with_capacity(faces.len());
    for (face_id, emb) in faces {
        let Some(e) = normalize(emb) else { continue };
        let mut best: Option<(usize, f32)> = None;
        for (i, c) in centroids.iter().enumerate() {
            if let Some(c) = c {
                let s = cosine(c, &e);
                if s >= threshold && best.is_none_or(|(_, bs)| s > bs) {
                    best = Some((i, s));
                }
            }
        }
        let idx = match best {
            Some((i, _)) => {
                let cl = &mut clusters[i];
                for (s, x) in cl.sum.iter_mut().zip(&e) {
                    *s += x;
                }
                cl.count += 1;
                i
            }
            None => {
                clusters.push(FaceCluster { id: *next_id, sum: e.clone(), count: 1 });
                *next_id += 1;
                centroids.push(None);
                clusters.len() - 1
            }
        };
        centroids[idx] = clusters[idx].centroid();
        out.push((*face_id, clusters[idx].id));
    }
    out
}

/// Candidate faces for a person: those reaching `threshold` against their centroid, from
/// highest to lowest similarity (ties by id).
pub fn suggest(person_centroid: &[f32], candidates: &[(i64, &[f32])], threshold: f32) -> Vec<(i64, f32)> {
    let mut out: Vec<(i64, f32)> = candidates
        .iter()
        .map(|(id, e)| (*id, cosine(person_centroid, e)))
        .filter(|(_, s)| *s >= threshold)
        .collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn img_from_fn(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 3]) -> RgbImage {
        let mut data = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                data.extend_from_slice(&f(x, y));
            }
        }
        RgbImage { width: w, height: h, data }
    }

    /// Empty outputs (all scores 0) with the correct size.
    fn empty_outputs() -> Vec<Vec<f32>> {
        let mut out = Vec::new();
        for per in [1usize, 1, 4, 10] {
            for &s in &STRIDES {
                let n = ((DET_SIZE / s) * (DET_SIZE / s)) as usize;
                out.push(vec![0.0; n * per]);
            }
        }
        out
    }

    fn set_anchor(out: &mut [Vec<f32>], head: usize, idx: usize, cls: f32, obj: f32, bbox: [f32; 4], kps: [f32; 10]) {
        out[head][idx] = cls;
        out[head + 3][idx] = obj;
        out[head + 6][idx * 4..idx * 4 + 4].copy_from_slice(&bbox);
        out[head + 9][idx * 10..idx * 10 + 10].copy_from_slice(&kps);
    }

    #[test]
    fn arcface_template_matches_opencv() {
        // Values of `FaceRecognizerSF::alignCrop` (OpenCV, modules/objdetect/src/face_recognize.cpp):
        // SFace was trained with faces aligned to exactly these points.
        assert_eq!(ARCFACE_REF[0], [38.2946, 51.6963]);
        assert_eq!(ARCFACE_REF[1], [73.5318, 51.5014]);
        assert_eq!(ARCFACE_REF[2], [56.0252, 71.7366]);
        assert_eq!(ARCFACE_REF[3], [41.5493, 92.3655]);
        assert_eq!(ARCFACE_REF[4], [70.7299, 92.2041]);
        assert_eq!((DET_SIZE, EMB_SIZE, EMB_DIM, STRIDES), (640, 112, 128, [8, 16, 32]));
    }

    #[test]
    fn detector_input_is_bgr_nchw_top_left_with_padding() {
        // 2x1: red pixel and blue pixel. Scale 320: width 640, height 320.
        let img = RgbImage { width: 2, height: 1, data: vec![255, 0, 0, 0, 0, 255] };
        let (t, lb) = prepare_detector_input(&img);
        assert_eq!(t.len(), 3 * 640 * 640);
        assert_eq!(lb.scale, 320.0);
        let plane = 640 * 640;
        // Esquina superior izquierda es roja: B=0, G=0, R=255.
        assert_eq!((t[0], t[plane], t[2 * plane]), (0.0, 0.0, 255.0));
        // Esquina superior derecha es azul: B=255.
        assert_eq!((t[639], t[plane + 639], t[2 * plane + 639]), (255.0, 0.0, 0.0));
        // Below row 320 everything is black padding.
        assert_eq!(t[400 * 640 + 5], 0.0);
        assert_eq!(t[2 * plane + 400 * 640 + 5], 0.0);
        // And row 319 is still image.
        assert_eq!(t[2 * plane + 319 * 640], 255.0);
    }

    #[test]
    fn resize_averages_when_shrinking() {
        // Black-and-white 4x4 board reduced to 2x2: each pixel averages 2x2.
        let img = img_from_fn(4, 4, |x, y| if (x + y) % 2 == 0 { [255; 3] } else { [0; 3] });
        let r = resize(&img, 2, 2);
        for v in r.data {
            assert!((126..=129).contains(&v), "{v}");
        }
        // Enlarging a uniform image keeps it uniform.
        let up = resize(&img_from_fn(2, 2, |_, _| [9, 8, 7]), 5, 3);
        assert!(up.data.chunks(3).all(|p| p == [9, 8, 7]));
    }

    #[test]
    fn decode_matches_opencv_formula_and_maps_back() {
        let mut out = empty_outputs();
        // Stride 8, fila 10, columna 20.
        let idx = 10 * 80 + 20;
        let kps = [0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0];
        set_anchor(&mut out, 0, idx, 1.5, 0.81, [0.5, 0.25, 4f32.ln(), 2f32.ln()], kps);
        // Imagen original de 1280x960 → escala 0,5.
        let lb = Letterbox { scale: 0.5, src_w: 1280, src_h: 960 };
        let p = FaceParams { min_size: 1.0, ..Default::default() };
        let d = decode_yunet(&out, &lb, &p).unwrap();
        assert_eq!(d.len(), 1);
        let d = d[0];
        // cls se recorta a 1: score = sqrt(1 * 0,81) = 0,9.
        assert!((d.score - 0.9).abs() < 1e-6);
        // cx = (20 + 0,5) * 8 = 164; w = 4 * 8 = 32 → x1 = 148 → /0,5 = 296.
        assert!((d.x - 296.0).abs() < 1e-3, "{}", d.x);
        // cy = (10 + 0,25) * 8 = 82; h = 2 * 8 = 16 → y1 = 74 → 148.
        assert!((d.y - 148.0).abs() < 1e-3, "{}", d.y);
        assert!((d.w - 64.0).abs() < 1e-3 && (d.h - 32.0).abs() < 1e-3);
        // Punto 0: (0,1 + 20) * 8 / 0,5 = 321,6; (0,2 + 10) * 8 / 0,5 = 163,2.
        assert!((d.landmarks[0][0] - 321.6).abs() < 1e-3);
        assert!((d.landmarks[0][1] - 163.2).abs() < 1e-3);
        assert!((d.landmarks[4][1] - (1.0 + 10.0) * 16.0).abs() < 1e-3);
    }

    #[test]
    fn decode_uses_each_head_stride() {
        let mut out = empty_outputs();
        // Stride 32 (cabeza 2), fila 3, columna 4, sin desplazamiento, w=h=32.
        set_anchor(&mut out, 2, 3 * 20 + 4, 0.9, 0.9, [0.0, 0.0, 0.0, 0.0], [0.0; 10]);
        let lb = Letterbox { scale: 1.0, src_w: 640, src_h: 640 };
        let d = decode_yunet(&out, &lb, &FaceParams::default()).unwrap();
        assert_eq!(d.len(), 1);
        assert!((d[0].x - (4.0 * 32.0 - 16.0)).abs() < 1e-3);
        assert!((d[0].y - (3.0 * 32.0 - 16.0)).abs() < 1e-3);
        assert!((d[0].landmarks[2][0] - 128.0).abs() < 1e-3);
    }

    #[test]
    fn decode_filters_threshold_padding_and_min_size() {
        let mut out = empty_outputs();
        // Debajo del umbral: sqrt(0,7 * 0,7) = 0,7.
        set_anchor(&mut out, 0, 5 * 80 + 5, 0.7, 0.7, [0.0, 0.0, 2.0, 2.0], [0.0; 10]);
        // In the padding: row 70 (y = 560) with an image only 400 high.
        set_anchor(&mut out, 0, 70 * 80 + 5, 0.95, 0.95, [0.0, 0.0, 2.0, 2.0], [0.0; 10]);
        // Demasiado chica: w = h = 8 px.
        set_anchor(&mut out, 0, 10 * 80 + 40, 0.95, 0.95, [0.0, 0.0, 0.0, 0.0], [0.0; 10]);
        // Valid: stride 16, row 10, column 10, w = h = 16·e.
        set_anchor(&mut out, 1, 10 * 40 + 10, 0.95, 0.95, [0.0, 0.0, 1.0, 1.0], [0.0; 10]);
        let lb = Letterbox { scale: 1.0, src_w: 640, src_h: 400 };
        let d = decode_yunet(&out, &lb, &FaceParams::default()).unwrap();
        assert_eq!(d.len(), 1);
        assert!((d[0].x - (160.0 - 16.0 * 1f32.exp() / 2.0)).abs() < 1e-3);
    }

    #[test]
    fn decode_rejects_wrong_shapes() {
        let lb = Letterbox { scale: 1.0, src_w: 10, src_h: 10 };
        assert!(decode_yunet(&empty_outputs()[..11], &lb, &FaceParams::default()).is_err());
        let mut out = empty_outputs();
        out[6].pop();
        assert!(decode_yunet(&out, &lb, &FaceParams::default()).is_err());
    }

    fn det(x: f32, y: f32, w: f32, score: f32) -> Detection {
        Detection { x, y, w, h: w, landmarks: [[0.0; 2]; 5], score }
    }

    #[test]
    fn nms_keeps_best_of_overlapping_and_all_disjoint() {
        let kept = nms(vec![det(0.0, 0.0, 100.0, 0.85), det(5.0, 5.0, 100.0, 0.95), det(300.0, 0.0, 50.0, 0.9)], 0.3);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].score, 0.95);
        assert_eq!(kept[1].score, 0.9);
        // Moderate overlap (IoU ≈ 0.14) below the threshold: both are kept.
        let kept = nms(vec![det(0.0, 0.0, 100.0, 0.9), det(75.0, 0.0, 100.0, 0.8)], 0.3);
        assert_eq!(kept.len(), 2);
        // High overlap (IoU ≈ 0.54): only the best one.
        let kept = nms(vec![det(0.0, 0.0, 100.0, 0.8), det(30.0, 0.0, 100.0, 0.9)], 0.3);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].score, 0.9);
    }

    #[test]
    fn similarity_recovers_known_transform() {
        // dst = s·R(θ)·src + t con s = 0,5, θ = 30°, t = (10, -4).
        let (s, th) = (0.5f32, 30f32.to_radians());
        let (a, b) = (s * th.cos(), s * th.sin());
        let src: Vec<[f32; 2]> = vec![[100.0, 200.0], [180.0, 190.0], [140.0, 240.0], [110.0, 280.0], [175.0, 285.0]];
        let dst: Vec<[f32; 2]> = src.iter().map(|p| [a * p[0] - b * p[1] + 10.0, b * p[0] + a * p[1] - 4.0]).collect();
        let (ra, rb, tx, ty) = similarity_transform(&src, &dst).unwrap();
        assert!((ra - a).abs() < 1e-4 && (rb - b).abs() < 1e-4, "{ra} {rb}");
        assert!((tx - 10.0).abs() < 1e-2 && (ty + 4.0).abs() < 1e-2, "{tx} {ty}");
        assert!(similarity_transform(&[[1.0, 1.0], [1.0, 1.0]], &[[0.0, 0.0], [1.0, 1.0]]).is_none());
    }

    #[test]
    fn align_samples_through_inverse_transform() {
        // Linear gradient: bilinear interpolation is exact on it.
        let img = img_from_fn(400, 400, |x, y| [(x / 2) as u8, (y / 2) as u8, 7]);
        // Face at scale 2, rotated 90° with respect to the template and shifted:
        // image (x, y) = (300 − 2v, 50 + 2u) for the template point (u, v).
        let lm: [[f32; 2]; 5] = std::array::from_fn(|i| {
            let [u, v] = ARCFACE_REF[i];
            [300.0 - 2.0 * v, 50.0 + 2.0 * u]
        });
        let out = align_face(&img, &lm).unwrap();
        assert_eq!((out.width, out.height), (112, 112));
        for &(u, v) in &[(0u32, 0u32), (56, 56), (111, 3), (20, 100)] {
            let (sx, sy) = (300.0 - 2.0 * v as f32, 50.0 + 2.0 * u as f32);
            let o = ((v * 112 + u) * 3) as usize;
            let er = (sx / 2.0).floor();
            assert!((out.data[o] as f32 - er).abs() <= 1.0, "r en ({u},{v}): {} vs {er}", out.data[o]);
            let eg = (sy / 2.0).floor();
            assert!((out.data[o + 1] as f32 - eg).abs() <= 1.0, "g en ({u},{v}): {} vs {eg}", out.data[o + 1]);
            assert_eq!(out.data[o + 2], 7);
        }
    }

    #[test]
    fn align_outside_image_is_black() {
        let img = img_from_fn(50, 50, |_, _| [200; 3]);
        let lm: [[f32; 2]; 5] = std::array::from_fn(|i| [ARCFACE_REF[i][0] + 1000.0, ARCFACE_REF[i][1]]);
        let out = align_face(&img, &lm).unwrap();
        assert!(out.data.iter().all(|&v| v == 0));
    }

    #[test]
    fn embed_input_is_rgb_planar() {
        let mut img = img_from_fn(112, 112, |_, _| [0, 0, 0]);
        img.data[0] = 10;
        img.data[1] = 20;
        img.data[2] = 30;
        let t = prepare_embed_input(&img).unwrap();
        let plane = 112 * 112;
        assert_eq!((t[0], t[plane], t[2 * plane]), (10.0, 20.0, 30.0));
        assert!(prepare_embed_input(&img_from_fn(10, 10, |_, _| [0; 3])).is_err());
    }

    #[test]
    fn cosine_and_normalize() {
        assert!((cosine(&[1.0, 0.0], &[0.0, 1.0])).abs() < 1e-6);
        assert!((cosine(&[2.0, 2.0], &[1.0, 1.0]) - 1.0).abs() < 1e-6);
        assert!((cosine(&[1.0, 0.0], &[-1.0, 0.0]) + 1.0).abs() < 1e-6);
        assert!((cosine(&[3.0, 0.0], &[1.0, 1.0]) - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
        assert_eq!(cosine(&[0.0, 0.0], &[1.0, 0.0]), 0.0);
        let n = normalize(&[3.0, 4.0]).unwrap();
        assert!((n[0] - 0.6).abs() < 1e-6 && (n[1] - 0.8).abs() < 1e-6);
        assert!(normalize(&[0.0, 0.0]).is_none());
        assert!(normalize(&[f32::NAN, 1.0]).is_none());
    }

    #[test]
    fn embedding_bytes_round_trip() {
        let v = vec![0.5f32, -1.25, 3.0e-7];
        let b = embedding_to_bytes(&v);
        assert_eq!(b.len(), 12);
        assert_eq!(&b[..4], &0.5f32.to_le_bytes());
        assert_eq!(embedding_from_bytes(&b).unwrap(), v);
        assert!(embedding_from_bytes(&b[..5]).is_none());
    }

    fn unit(angle_deg: f32) -> Vec<f32> {
        let a = angle_deg.to_radians();
        vec![a.cos(), a.sin()]
    }

    #[test]
    fn clustering_groups_similar_and_splits_far_ones() {
        // cos 10° ≈ 0.98 (same group); cos 40° ≈ 0.77 and cos 80° ≈ 0.17 (other groups).
        let faces = vec![(1, unit(0.0)), (2, unit(80.0)), (3, unit(10.0)), (4, unit(85.0)), (5, unit(40.0))];
        let mut clusters = Vec::new();
        let mut next = 100;
        let a = cluster_incremental(&mut clusters, &faces, 0.9, &mut next);
        assert_eq!(a, vec![(1, 100), (2, 101), (3, 100), (4, 101), (5, 102)]);
        assert_eq!(next, 103);
        assert_eq!(clusters[0].count, 2);
        // Incremental: a new face goes to the most similar existing group.
        let b = cluster_incremental(&mut clusters, &[(6, unit(82.0))], 0.9, &mut next);
        assert_eq!(b, vec![(6, 101)]);
        assert_eq!(clusters[1].count, 3);
        // The threshold is inclusive: exactly at the threshold it gets in.
        let mut cl = vec![FaceCluster { id: 1, sum: unit(0.0), count: 1 }];
        let thr = cosine(&unit(0.0), &unit(25.0));
        assert_eq!(cluster_incremental(&mut cl, &[(7, unit(25.0))], thr, &mut next), vec![(7, 1)]);
    }

    #[test]
    fn clustering_picks_the_most_similar_cluster() {
        let mut clusters = vec![
            FaceCluster { id: 1, sum: unit(0.0), count: 1 },
            FaceCluster { id: 2, sum: unit(30.0), count: 1 },
        ];
        let mut next = 3;
        // At 20°: cos 20° ≈ 0.94 with 1 and cos 10° ≈ 0.98 with 2.
        let a = cluster_incremental(&mut clusters, &[(9, unit(20.0))], 0.5, &mut next);
        assert_eq!(a, vec![(9, 2)]);
        // And the group's centroid is updated: it now points to 25°.
        let c = clusters[1].centroid().unwrap();
        assert!((cosine(&c, &unit(25.0)) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn centroid_and_suggestions() {
        let c = centroid(&[&unit(0.0), &unit(90.0)]).unwrap();
        assert!((c[0] - c[1]).abs() < 1e-6);
        assert!(centroid(&[]).is_none());
        let cands: Vec<(i64, Vec<f32>)> = vec![(1, unit(45.0)), (2, unit(170.0)), (3, unit(60.0)), (4, unit(30.0))];
        let refs: Vec<(i64, &[f32])> = cands.iter().map(|(i, v)| (*i, v.as_slice())).collect();
        let s = suggest(&c, &refs, 0.9);
        let ids: Vec<i64> = s.iter().map(|x| x.0).collect();
        // 45° is exact; 30° and 60° tie (cos 15°) and are ordered by id.
        assert_eq!(ids, vec![1, 3, 4]);
    }

    struct FakeEngine;

    impl FaceEngine for FakeEngine {
        fn detect(&self, input: &[f32]) -> io::Result<Vec<Vec<f32>>> {
            assert_eq!(input.len(), 3 * 640 * 640);
            let mut out = empty_outputs();
            // 64 px face of the tensor centered at (320, 320) (stride 8 anchor, row and
            // column 40), with the template points at scale 0.5 around the center.
            let mut kps = [0f32; 10];
            for k in 0..5 {
                kps[2 * k] = (ARCFACE_REF[k][0] - 56.0) * 0.5 / 8.0;
                kps[2 * k + 1] = (ARCFACE_REF[k][1] - 56.0) * 0.5 / 8.0;
            }
            set_anchor(&mut out, 0, 40 * 80 + 40, 0.99, 0.99, [0.0, 0.0, 8f32.ln(), 8f32.ln()], kps);
            Ok(out)
        }

        fn embed(&self, input: &[f32]) -> io::Result<Vec<f32>> {
            assert_eq!(input.len(), 3 * 112 * 112);
            let mut v = vec![0f32; 128];
            v[0] = 3.0;
            v[1] = 4.0;
            Ok(v)
        }

        fn device(&self) -> String {
            "prueba".into()
        }
    }

    #[test]
    fn tiles_cover_the_image_with_the_requested_overlap() {
        assert_eq!(tile_grid(800, 600, 1024, 160), vec![(0, 0, 800, 600)], "imagen chica: un solo mosaico");
        let g = tile_grid(2048, 1365, 1024, 160);
        assert_eq!(g.len(), 6, "3 columnas x 2 filas: {g:?}");
        let xs: Vec<u32> = g.iter().filter(|t| t.1 == 0).map(|t| t.0).collect();
        assert_eq!(xs, vec![0, 512, 1024]);
        let ys: Vec<u32> = g.iter().filter(|t| t.0 == 0).map(|t| t.1).collect();
        assert_eq!(ys, vec![0, 341]);
        for (w, h) in [(2048u32, 1365u32), (1365, 2048), (4000, 3000), (1300, 1300)] {
            let g = tile_grid(w, h, 1024, 160);
            for &(x, y, tw, th) in &g {
                assert!(x + tw <= w && y + th <= h, "{w}x{h}: {g:?}");
            }
            for px in (0..w).step_by(37) {
                for py in (0..h).step_by(37) {
                    assert!(g.iter().any(|&(x, y, tw, th)| px >= x && px < x + tw && py >= y && py < y + th));
                }
            }
            let mut xs: Vec<u32> = g.iter().map(|t| t.0).collect();
            xs.sort();
            xs.dedup();
            for pair in xs.windows(2) {
                assert!(pair[0] + 1024 >= pair[1] + 160, "solape horizontal en {w}x{h}: {xs:?}");
            }
        }
    }

    /// Engine that "sees" a white square of the tensor only if it measures at least `MIN_SEEN` pixels
    /// of the tensor, like YuNet with small faces.
    struct SquareEngine;
    const MIN_SEEN: usize = 12;

    impl FaceEngine for SquareEngine {
        fn detect(&self, input: &[f32]) -> io::Result<Vec<Vec<f32>>> {
            let side = DET_SIZE as usize;
            let plane = side * side;
            let white = |o: usize| input[o] > 200.0 && input[plane + o] > 200.0 && input[2 * plane + o] > 200.0;
            let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
            for y in 0..side {
                for x in 0..side {
                    if white(y * side + x) {
                        x0 = x0.min(x);
                        y0 = y0.min(y);
                        x1 = x1.max(x);
                        y1 = y1.max(y);
                    }
                }
            }
            let mut out = empty_outputs();
            if x0 == usize::MAX || (x1 - x0 + 1).min(y1 - y0 + 1) < MIN_SEEN {
                return Ok(out);
            }
            let (cx, cy) = ((x0 + x1 + 1) as f32 / 2.0, (y0 + y1 + 1) as f32 / 2.0);
            let w = (x1 - x0 + 1) as f32;
            let (c, r) = ((cx / 8.0).floor(), (cy / 8.0).floor());
            let mut kps = [0f32; 10];
            for k in 0..5 {
                kps[2 * k] = cx / 8.0 - c + (ARCFACE_REF[k][0] - 56.0) / 112.0 * w / 8.0;
                kps[2 * k + 1] = cy / 8.0 - r + (ARCFACE_REF[k][1] - 56.0) / 112.0 * w / 8.0;
            }
            let bbox = [cx / 8.0 - c, cy / 8.0 - r, (w / 8.0).ln(), (w / 8.0).ln()];
            set_anchor(&mut out, 0, r as usize * 80 + c as usize, 0.99, 0.99, bbox, kps);
            Ok(out)
        }

        fn embed(&self, _input: &[f32]) -> io::Result<Vec<f32>> {
            let mut v = vec![0f32; 128];
            v[0] = 1.0;
            Ok(v)
        }

        fn device(&self) -> String {
            "prueba".into()
        }
    }

    fn photo_with_square(w: u32, h: u32, sx: u32, sy: u32, side: u32) -> RgbImage {
        img_from_fn(w, h, |x, y| {
            if x >= sx && x < sx + side && y >= sy && y < sy + side {
                [255, 255, 255]
            } else {
                [40, 60, 80]
            }
        })
    }

    #[test]
    fn small_faces_missed_by_the_whole_image_pass_are_found_in_tiles() {
        // 30 px face in a 2048 photo: in the whole pass it measures 9 px of the tensor.
        let img = photo_with_square(2048, 1365, 1500, 900, 30);
        let p = FaceParams { min_size: 10.0, ..FaceParams::default() };
        assert!(detect_faces(&img, &SquareEngine, &p).unwrap().is_empty(), "una sola pasada no la ve");
        let found = detect_faces_tiled(&img, &SquareEngine, &p).unwrap();
        assert_eq!(found.len(), 1, "la ve un mosaico y no se duplica entre mosaicos solapados");
        let d = found[0].detection;
        assert!((d.x - 1500.0).abs() < 4.0 && (d.y - 900.0).abs() < 4.0, "{d:?}");
        assert!((d.w - 30.0).abs() < 4.0, "{d:?}");
        assert!((found[0].bbox[0] - 1500.0 / 2048.0).abs() < 0.002);
    }

    #[test]
    fn a_big_face_is_reported_once_even_if_tiles_cut_it() {
        // 300 px: larger than the overlap, it crosses the border between tiles.
        let img = photo_with_square(2048, 1365, 900, 500, 300);
        let found = detect_faces_tiled(&img, &SquareEngine, &FaceParams::default()).unwrap();
        assert_eq!(found.len(), 1, "{:?}", found.iter().map(|f| f.detection).collect::<Vec<_>>());
        assert!((found[0].detection.w - 300.0).abs() < 12.0);
    }

    #[test]
    fn small_images_are_not_tiled() {
        let img = photo_with_square(1200, 900, 600, 400, 40);
        let a = detect_faces(&img, &SquareEngine, &FaceParams::default()).unwrap();
        let b = detect_faces_tiled(&img, &SquareEngine, &FaceParams::default()).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn detect_faces_runs_the_full_chain() {
        let img = img_from_fn(1280, 1280, |x, y| [(x % 256) as u8, (y % 256) as u8, 0]);
        let faces = detect_faces(&img, &FakeEngine, &FaceParams::default()).unwrap();
        assert_eq!(faces.len(), 1);
        let f = &faces[0];
        assert!((f.embedding[0] - 0.6).abs() < 1e-6 && (f.embedding[1] - 0.8).abs() < 1e-6);
        // Center at 320 of the tensor = 640 of the image = 0.5 normalized; side 128/1280.
        assert!((f.bbox[0] + f.bbox[2] / 2.0 - 0.5).abs() < 1e-3, "{:?}", f.bbox);
        assert!((f.bbox[2] - 0.1).abs() < 1e-3, "{:?}", f.bbox);
        assert!(f.landmarks.iter().all(|p| p[0] > 0.4 && p[0] < 0.6));
        assert!(detect_faces(&RgbImage { width: 2, height: 2, data: vec![0; 3] }, &FakeEngine, &FaceParams::default()).is_err());
    }
}
