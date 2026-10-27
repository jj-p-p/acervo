# Mutaciones de crates/acervo-core/src/faces.rs
run_mutation "entrada del detector en RGB en vez de BGR" crates/acervo-core/src/faces.rs \
  't[o] = scaled.data[i + 2] as f32;' 't[o] = scaled.data[i] as f32;' "$CORE"
run_mutation "puntaje sin raíz cuadrada" crates/acervo-core/src/faces.rs \
  '(cls[idx].clamp(0.0, 1.0) * obj[idx].clamp(0.0, 1.0)).sqrt();' '(cls[idx].clamp(0.0, 1.0) * obj[idx].clamp(0.0, 1.0));' "$CORE"
run_mutation "ancho sin exponencial" crates/acervo-core/src/faces.rs \
  'let w = bbox[idx * 4 + 2].exp() * s;' 'let w = bbox[idx * 4 + 2] * s;' "$CORE"
run_mutation "fila tomada como columna" crates/acervo-core/src/faces.rs \
  'let cx = (c + bbox[idx * 4]) * s;' 'let cx = (r + bbox[idx * 4]) * s;' "$CORE"
run_mutation "puntos con fila en vez de columna" crates/acervo-core/src/faces.rs \
  'lm[0] = (kps[idx * 10 + 2 * k] + c) * s / lb.scale;' 'lm[0] = (kps[idx * 10 + 2 * k] + r) * s / lb.scale;' "$CORE"
run_mutation "caja sin volver a la escala original" crates/acervo-core/src/faces.rs \
  'w: w / lb.scale,' 'w,' "$CORE"
run_mutation "NMS que no suprime" crates/acervo-core/src/faces.rs \
  'if keep.iter().all(|k| iou(k, &d) <= threshold) {' 'if keep.iter().all(|k| iou(k, &d) <= 1.0) {' "$CORE"
run_mutation "sin filtro de tamaño mínimo" crates/acervo-core/src/faces.rs \
  'd.w.min(d.h) >= p.min_size' 'd.w.min(d.h) >= 0.0' "$CORE"
run_mutation "detecciones en el relleno" crates/acervo-core/src/faces.rs \
  'cx < iw && cy < ih &&' 'cx < iw &&' "$CORE"
run_mutation "plantilla de ArcFace alterada" crates/acervo-core/src/faces.rs \
  '    [38.2946, 51.6963],' '    [38.2946, 52.6963],' "$CORE"
run_mutation "inversa de la alineación con signo equivocado" crates/acervo-core/src/faces.rs \
  'let sx = (a * dx + b * dy) / det;' 'let sx = (a * dx - b * dy) / det;' "$CORE"
run_mutation "entrada de SFace intercalada" crates/acervo-core/src/faces.rs \
  't[c * plane + i] = aligned.data[i * 3 + c] as f32;' 't[i * 3 + c] = aligned.data[i * 3 + c] as f32;' "$CORE"
run_mutation "normalización sin raíz" crates/acervo-core/src/faces.rs \
  'let n: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();' 'let n: f32 = v.iter().map(|x| x * x).sum::<f32>();' "$CORE"
run_mutation "umbral de agrupamiento exclusivo" crates/acervo-core/src/faces.rs \
  'if s >= threshold && best.is_none_or(|(_, bs)| s > bs) {' 'if s > threshold && best.is_none_or(|(_, bs)| s > bs) {' "$CORE"
run_mutation "agrupamiento toma el primer grupo y no el mejor" crates/acervo-core/src/faces.rs \
  'if s >= threshold && best.is_none_or(|(_, bs)| s > bs) {' 'if s >= threshold && best.is_none() {' "$CORE"
run_mutation "centroide del grupo sin actualizar" crates/acervo-core/src/faces.rs \
  '        centroids[idx] = clusters[idx].centroid();' '' "$CORE"
run_mutation "sugerencias de menor a mayor" crates/acervo-core/src/faces.rs \
  'out.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));' 'out.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));' "$CORE"
