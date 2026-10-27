//! dHash y grupos de parecidas (ADR-0004).
//!
//! Las parecidas nunca se resuelven solas: este módulo solo propone grupos para que el
//! usuario los revise.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};

use crate::dedupe::preferred_copy;
use crate::model::{Analyzed, MediaKind, NearGroup, RgbImage};

/// Distancia de Hamming máxima entre dHash para considerar dos imágenes parecidas.
pub const NEAR_MAX_DISTANCE: u32 = 6;
/// Diferencia relativa máxima de proporción de aspecto.
pub const ASPECT_TOLERANCE: f64 = 0.05;
/// Bloques del índice: con distancia ≤ 6 y 8 bloques de 8 bits, al menos 2 bloques son
/// idénticos (palomar), así que basta con buscar candidatos que compartan un bloque.
const BLOCKS: usize = 8;

/// dHash de 64 bits: gris, reducción por promedio de área a 9x8 y comparación de cada píxel
/// con su vecino derecho (bit 1 si el izquierdo es más claro). Bit más significativo = fila
/// 0, columna 0.
pub fn dhash(img: &RgbImage) -> u64 {
    let (w, h) = (img.width as usize, img.height as usize);
    if w == 0 || h == 0 || img.data.len() < w * h * 3 {
        return 0;
    }
    let gray: Vec<f64> = img
        .data
        .chunks_exact(3)
        .take(w * h)
        .map(|p| 0.299 * p[0] as f64 + 0.587 * p[1] as f64 + 0.114 * p[2] as f64)
        .collect();
    let small = area_resize(&gray, w, h, 9, 8);
    let mut bits = 0u64;
    for y in 0..8 {
        for x in 0..8 {
            bits <<= 1;
            if small[y * 9 + x] > small[y * 9 + x + 1] {
                bits |= 1;
            }
        }
    }
    bits
}

/// Reducción por promedio de área con cobertura fraccionaria (sirve también para ampliar).
fn area_resize(src: &[f64], w: usize, h: usize, ow: usize, oh: usize) -> Vec<f64> {
    let sx = w as f64 / ow as f64;
    let sy = h as f64 / oh as f64;
    let mut out = vec![0.0; ow * oh];
    for oy in 0..oh {
        let y0 = oy as f64 * sy;
        let y1 = y0 + sy;
        for ox in 0..ow {
            let x0 = ox as f64 * sx;
            let x1 = x0 + sx;
            let mut sum = 0.0;
            let mut area = 0.0;
            let mut y = y0.floor() as usize;
            while (y as f64) < y1 && y < h {
                let wy = (y1.min(y as f64 + 1.0) - y0.max(y as f64)).max(0.0);
                let mut x = x0.floor() as usize;
                while (x as f64) < x1 && x < w {
                    let wx = (x1.min(x as f64 + 1.0) - x0.max(x as f64)).max(0.0);
                    sum += src[y * w + x] * wx * wy;
                    area += wx * wy;
                    x += 1;
                }
                y += 1;
            }
            out[oy * ow + ox] = if area > 0.0 { sum / area } else { 0.0 };
        }
    }
    out
}

pub fn hamming(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

fn aspect_close(a: (u32, u32), b: (u32, u32)) -> bool {
    if a.0 == 0 || a.1 == 0 || b.0 == 0 || b.1 == 0 {
        return false;
    }
    let ra = a.0 as f64 / a.1 as f64;
    let rb = b.0 as f64 / b.1 as f64;
    (ra - rb).abs() / ra.max(rb) <= ASPECT_TOLERANCE
}

/// Estadística de la búsqueda (para comprobar que no se compara todo contra todo).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NearStats {
    pub candidates: usize,
    pub comparisons: usize,
}

/// Grupos de parecidas entre contenidos distintos. De cada `content_id` participa un solo
/// representante (la copia preferida, el mismo criterio que usa el plan). Los grupos son
/// componentes conexos de la relación "dHash a distancia ≤ 6 y proporción compatible";
/// miembros e ids son deterministas.
pub fn near_groups(analyzed: &[Analyzed]) -> Vec<NearGroup> {
    near_groups_with_stats(analyzed).0
}

pub fn near_groups_with_stats(analyzed: &[Analyzed]) -> (Vec<NearGroup>, NearStats) {
    // Representante por contenido.
    let mut reps: HashMap<u32, usize> = HashMap::new();
    for (i, a) in analyzed.iter().enumerate() {
        if a.dhash.is_none() || a.thumb_dims.is_none() {
            continue;
        }
        if !matches!(a.media_kind(), Some(MediaKind::Image | MediaKind::Raw)) {
            continue;
        }
        reps.entry(a.content_id)
            .and_modify(|r| {
                if preferred_copy(&a.file.path, &analyzed[*r].file.path) == Ordering::Less {
                    *r = i;
                }
            })
            .or_insert(i);
    }
    let mut cands: Vec<usize> = reps.into_values().collect();
    cands.sort_by(|&x, &y| preferred_copy(&analyzed[x].file.path, &analyzed[y].file.path));
    let mut stats = NearStats { candidates: cands.len(), comparisons: 0 };

    let mut index: HashMap<(usize, u8), Vec<usize>> = HashMap::new();
    for (k, &i) in cands.iter().enumerate() {
        let h = analyzed[i].dhash.unwrap();
        for b in 0..BLOCKS {
            index.entry((b, (h >> (b * 8)) as u8)).or_default().push(k);
        }
    }

    let mut parent: Vec<usize> = (0..cands.len()).collect();
    fn find(p: &mut [usize], x: usize) -> usize {
        let mut r = x;
        while p[r] != r {
            r = p[r];
        }
        let mut c = x;
        while p[c] != r {
            let n = p[c];
            p[c] = r;
            c = n;
        }
        r
    }
    for (k, &i) in cands.iter().enumerate() {
        let a = &analyzed[i];
        let h = a.dhash.unwrap();
        let mut seen: HashSet<usize> = HashSet::new();
        for b in 0..BLOCKS {
            if let Some(list) = index.get(&(b, (h >> (b * 8)) as u8)) {
                for &m in list {
                    if m <= k || !seen.insert(m) {
                        continue;
                    }
                    stats.comparisons += 1;
                    let o = &analyzed[cands[m]];
                    if hamming(h, o.dhash.unwrap()) <= NEAR_MAX_DISTANCE
                        && aspect_close(a.thumb_dims.unwrap(), o.thumb_dims.unwrap())
                    {
                        let (ra, rb) = (find(&mut parent, k), find(&mut parent, m));
                        if ra != rb {
                            parent[ra.max(rb)] = ra.min(rb);
                        }
                    }
                }
            }
        }
    }

    // Componentes de 2 o más, ordenados por su primer miembro (en orden de ruta preferida).
    let mut comps: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for k in 0..cands.len() {
        let r = find(&mut parent, k);
        comps.entry(r).or_default().push(k);
    }
    let mut groups: Vec<Vec<usize>> = comps.into_values().filter(|c| c.len() > 1).collect();
    groups.sort_by_key(|g| g[0]);
    let out = groups
        .into_iter()
        .enumerate()
        .map(|(n, g)| NearGroup { id: n as u32 + 1, members: g.into_iter().map(|k| cands[k]).collect() })
        .collect();
    (out, stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{FileClass, Hash32, SourceFile};
    use std::path::PathBuf;

    fn img(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 3]) -> RgbImage {
        let mut data = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                data.extend_from_slice(&f(x, y));
            }
        }
        RgbImage { width: w, height: h, data }
    }

    #[test]
    fn dhash_of_gradients() {
        // Más claro a la izquierda: todos los bits en 1.
        let left_bright = img(90, 80, |x, _| [255 - (x * 2) as u8; 3]);
        assert_eq!(dhash(&left_bright), u64::MAX);
        let right_bright = img(90, 80, |x, _| [(x * 2) as u8; 3]);
        assert_eq!(dhash(&right_bright), 0);
        assert_eq!(dhash(&RgbImage { width: 0, height: 0, data: vec![] }), 0);
    }

    #[test]
    fn dhash_bit_order_is_row_major_msb_first() {
        // Solo la fila superior tiene gradiente decreciente: los 8 bits más altos en 1.
        let im = img(9, 8, |x, y| if y == 0 { [(200 - x * 10) as u8; 3] } else { [100; 3] });
        assert_eq!(dhash(&im), 0xFF00_0000_0000_0000);
        // Un píxel más claro en la columna 0 de la fila 7: solo el bit 7 (desde la derecha).
        let im = img(9, 8, |x, y| if y == 7 && x == 0 { [200; 3] } else { [100; 3] });
        assert_eq!(dhash(&im), 1 << 7);
    }

    #[test]
    fn dhash_uses_luma_weights_and_is_scale_stable() {
        // Verde puro es más claro que rojo puro en luminancia.
        let im = img(9, 8, |x, _| if x % 2 == 0 { [0, 200, 0] } else { [200, 0, 0] });
        assert_eq!(dhash(&im), 0xAAAA_AAAA_AAAA_AAAA);
        let pattern = |x: u32, y: u32| [((x * 7 + y * 13) % 200) as u8, 50, ((x * y) % 255) as u8];
        let big = img(900, 800, |x, y| pattern(x / 100, y / 100));
        let small = img(90, 80, |x, y| pattern(x / 10, y / 10));
        assert!(hamming(dhash(&big), dhash(&small)) <= 1);
    }

    fn a(path: &str, content: u32, dh: u64, dims: (u32, u32)) -> Analyzed {
        Analyzed {
            file: SourceFile {
                path: PathBuf::from(path),
                size: 1,
                mtime: None,
                ext: "jpg".into(),
                class: FileClass::Media(MediaKind::Image),
            },
            hash: Hash32([0; 32]),
            meta: None,
            meta_error: None,
            sidecar_time: None,
            dhash: Some(dh),
            thumb_dims: Some(dims),
            content_id: content,
        }
    }

    #[test]
    fn groups_by_distance_threshold_and_aspect() {
        let base = 0x0123_4567_89AB_CDEFu64;
        let v = vec![
            a("C:/a.jpg", 1, base, (320, 240)),
            a("C:/b.jpg", 2, base ^ 0b11_1111, (160, 120)), // distancia 6
            a("C:/c.jpg", 3, base ^ 0b111_1111, (320, 240)), // distancia 7 con a, 1 con b
            a("C:/d.jpg", 4, base, (240, 320)), // proporción distinta
            a("C:/e.jpg", 5, !base, (320, 240)),
        ];
        let g = near_groups(&v);
        // a-b (6) y b-c (1): componente conexo a, b, c.
        assert_eq!(g, vec![NearGroup { id: 1, members: vec![0, 1, 2] }]);
        let v2 = vec![a("C:/a.jpg", 1, base, (320, 240)), a("C:/c.jpg", 3, base ^ 0b111_1111, (320, 240))];
        assert!(near_groups(&v2).is_empty());
    }

    #[test]
    fn aspect_tolerance_is_five_percent() {
        assert!(aspect_close((100, 100), (105, 100)));
        assert!(!aspect_close((100, 100), (106, 100)));
        assert!(!aspect_close((0, 100), (100, 100)));
    }

    #[test]
    fn identical_content_is_not_a_near_group_and_uses_preferred_copy() {
        let v = vec![
            a("C:/long/dir/x.jpg", 1, 5, (10, 10)),
            a("C:/x.jpg", 1, 5, (10, 10)),
            a("C:/y.jpg", 2, 5, (10, 10)),
        ];
        let g = near_groups(&v);
        assert_eq!(g, vec![NearGroup { id: 1, members: vec![1, 2] }]);
        let only_dups = vec![a("C:/x.jpg", 1, 5, (10, 10)), a("C:/z.jpg", 1, 5, (10, 10))];
        assert!(near_groups(&only_dups).is_empty());
    }

    #[test]
    fn videos_and_missing_hashes_are_ignored() {
        let mut v = vec![a("C:/a.jpg", 1, 5, (10, 10)), a("C:/b.mp4", 2, 5, (10, 10)), a("C:/c.jpg", 3, 5, (10, 10))];
        v[1].file.class = FileClass::Media(MediaKind::Video);
        v[2].dhash = None;
        assert!(near_groups(&v).is_empty());
    }

    #[test]
    fn does_not_compare_everything_with_everything() {
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        let mut v = Vec::new();
        for i in 0..2000u32 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            v.push(a(&format!("C:/{i:05}.jpg"), i + 1, x, (4, 3)));
        }
        let (_, stats) = near_groups_with_stats(&v);
        assert_eq!(stats.candidates, 2000);
        let all_pairs = 2000 * 1999 / 2;
        assert!(stats.comparisons * 20 < all_pairs, "{} comparaciones", stats.comparisons);
    }

    #[test]
    fn ids_and_members_independent_of_order() {
        let base = 0xFFFF_0000_FFFF_0000u64;
        let mk = |rev: bool| {
            let mut v = vec![
                a("C:/b.jpg", 2, base ^ 1, (4, 3)),
                a("C:/a.jpg", 1, base, (4, 3)),
                a("C:/z1.jpg", 3, !base, (4, 3)),
                a("C:/z0.jpg", 4, !base ^ 2, (4, 3)),
            ];
            if rev {
                v.reverse();
            }
            v
        };
        let paths = |v: &[Analyzed]| -> Vec<Vec<PathBuf>> {
            near_groups(v).iter().map(|g| g.members.iter().map(|&i| v[i].file.path.clone()).collect()).collect()
        };
        assert_eq!(paths(&mk(false)), paths(&mk(true)));
        assert_eq!(paths(&mk(false))[0], vec![PathBuf::from("C:/a.jpg"), PathBuf::from("C:/b.jpg")]);
    }
}
