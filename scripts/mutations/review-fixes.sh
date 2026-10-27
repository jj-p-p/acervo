# Mutaciones de las correcciones de la revisión independiente (hallazgos 1 a 11). Cada una
# reintroduce el error original y alguna prueba de regresión debe fallar.
#
# Equivalentes que no se incluyen (defensa en profundidad, otra salvaguarda cubre lo mismo):
# - saltar el `copy` de una secuencia cuyo `remove_source` no se pudo revertir: si el origen no
#   volvió, tampoco está intacto y `remove_own_file` ya se niega;
# - el filtro `o.companion_id IS NULL` de la clase in_library: `is_media_path` ya descarta los
#   compañeros de cualquier clase.
# - `FlushFileBuffers` tras `CopyFileExW` en WinFs: su efecto solo se observa con un corte de
#   luz real (verificación manual en docs/03-verificacion-manual.md).

# Hallazgo 1: deshacer elimina una copia sin comprobar el original.
run_mutation "deshacer no exige el original intacto" crates/acervo-core/src/library.rs \
  'if !original_intact {' 'if false && !original_intact {' "$CORE"

# Hallazgo 2: durabilidad antes de eliminar un origen.
run_mutation "la copia se verifica con caché antes de quitar el origen" crates/acervo-core/src/library.rs \
  'if fs.hash_file_uncached(&copy)? != hash {' 'if fs.hash_file(&copy)? != hash {' "$CORE"
run_mutation "no se exige vaciar la carpeta antes de quitar el origen" crates/acervo-core/src/library.rs \
  '.and_then(|()| copy.parent().map_or(Ok(()), |d| fs.flush_dir(d)))' '' "$CORE"
run_mutation "la recuperación da por hecho un remove_source sin copia" crates/acervo-core/src/execute.rs \
  '} else if fs.exists(&dst) && fs.hash_file_uncached(&dst).map(|h| h == op.hash).unwrap_or(false) {' \
  '} else if true {' "$CORE"

# Hallazgo 3: compañeros y Live Photo.
run_mutation "el compañero de un clon hereda la clase de clon" crates/acervo-core/src/plan.rs \
  'reason: ExclusionReason::CompanionOfExcluded,' 'reason: ExclusionReason::Duplicate,' "$CORE"
run_mutation "un video sin fecha es Live Photo" crates/acervo-core/src/plan.rs \
  '(Some(a), Some(b)) => (a.dt.to_unix() - b.dt.to_unix()).abs() <= LIVE_PHOTO_MAX_SECONDS,
                    _ => false,' \
  '(Some(a), Some(b)) => (a.dt.to_unix() - b.dt.to_unix()).abs() <= LIVE_PHOTO_MAX_SECONDS,
                    _ => true,' "$CORE"
run_mutation "los compañeros pueden ser candidatos de eliminación" crates/acervo-core/src/release.rs \
  'if !is_media_path(&c.original) {' 'if false {' "$CORE"
run_mutation "gemelos JPG sin revisión obligatoria" src/lib/release.ts \
  '  "raw_twins",
  "raw_discarded",
  "exports",' '  "raw_discarded",
  "exports",' "$TS"
run_mutation "gemelos JPG marcados por defecto" src/lib/release.ts \
  '!OFF_BY_DEFAULT.has(c.class)' 'true' "$TS"

# Hallazgo 4: ráfagas.
run_mutation "un JPG de cámara puede ser exportación del RAW de otra toma" crates/acervo-core/src/plan.rs \
  '    if same_camera_original(c, m) {
        return false;
    }' '' "$CORE"

# Hallazgo 5: RAW descartados.
run_mutation "el RAW descartado se presenta como gemelo JPG" crates/acervo-core/src/plan.rs \
  'VersionKind::Raw => ExclusionReason::RawDiscarded,' 'VersionKind::Raw => ExclusionReason::RawTwin,' "$CORE"
run_mutation "el RAW descartado no es un clon en la revisión de familias" src/lib/clones.ts \
  'export const CLONE_REASONS: CloneReason[] = ["duplicate", "raw_twin", "raw_discarded", "export", "resized"];' \
  'export const CLONE_REASONS: CloneReason[] = ["duplicate", "raw_twin", "export", "resized"];' "$TS"

# Hallazgo 6: reescaladas.
run_mutation "umbral de reescalada laxo con maestro fechado" crates/acervo-core/src/plan.rs \
  '{ RESIZED_MAX_DISTANCE_DATED_MASTER } else' '{ RESIZED_MAX_DISTANCE } else' "$CORE"

# Hallazgo 7: exclusión mutua.
run_mutation "el candado de trabajos no excluye" crates/acervo-core/src/library.rs \
  'if let Some(current) = *g {' 'if let Some(current) = None::<&str> {' "$CORE"
run_mutation "deshacer no vuelve a comprobar antes de cada operación" crates/acervo-core/src/execute.rs \
  'if let Some(l) = later_batch(lib, batch)? {
            report.problems.push(Problem {' \
  'if let Some(l) = None::<i64> {
            report.problems.push(Problem {' "$CORE"

# Hallazgo 8: discos desconectados.
run_mutation "la recuperación decide con el disco desconectado" crates/acervo-core/src/execute.rs \
  '.find(|p| !volume_present(p))' '.find(|p| !volume_present(p) && false)' "$CORE"

# Hallazgo 9: rutas sin pérdida.
run_mutation "long_path con conversión con pérdida" crates/acervo-win/src/util.rs \
  'let w: Vec<u16> = abs.as_os_str().encode_wide().collect();' \
  'let w: Vec<u16> = abs.as_os_str().to_string_lossy().encode_utf16().collect();' \
  "cargo test -q -p acervo-win --lib"
run_mutation "el escaneo acepta nombres que no son Unicode" crates/acervo-core/src/scan.rs \
  'if path.to_str().is_none() {' 'if false {' "$CORE"

# Hallazgo 10: carpetas de preparación.
run_mutation "el escaneo recorre la preparación de clones" crates/acervo-core/src/scan.rs \
  '"acervo - clones por eliminar",' '"acervo - clones por eliminar (no)",' "$CORE"

# Hallazgo 11: ajuste de fecha.
run_mutation "el ajuste no actualiza la base si no puede revertir" crates/acervo-core/src/adjust.rs \
  'if stuck.contains(&k) {' 'if false {' "$CORE"

# Error A de punta a punta: clones de un maestro que ya está en la biblioteca.
run_mutation "los ítems de la biblioteca no entran como candidatos" crates/acervo-core/src/plan.rs \
  'cands.push(Cand { rep: n + v, members: vec![n + v], library: Some(*item) });' '' "$CORE"
run_mutation "el índice no lleva la captura EXIF" crates/acervo-core/src/library.rs \
  '.map(|dt| (dt, r.get::<_, Option<i64>>(12).ok().flatten().map(|v| v as u16))),' \
  '.map(|dt| (dt, r.get::<_, Option<i64>>(12).ok().flatten().map(|v| v as u16))).filter(|_| false),' "$CORE"
run_mutation "la importación no guarda la captura EXIF" crates/acervo-core/src/execute.rs \
  'exif.map(|(dt, _)| fmt_capture(&dt)),' 'None::<String>,' "$CORE"
run_mutation "el gemelo se busca por el nombre de la biblioteca y no el de origen" crates/acervo-core/src/plan.rs \
  '    let name = if f.original_name.is_empty() {' '    let name = if true {' "$CORE"
run_mutation "una versión extra de la biblioteca ancla familias" crates/acervo-core/src/plan.rs \
  '|f| f.family_id.is_none() || f.is_master' '|_| true' "$CORE"
run_mutation "las versiones de la biblioteca no ocupan cupo" crates/acervo-core/src/plan.rs \
  'let mut extras = kept.len() - 1 + library_master.map_or(0, lib_extras_of);' 'let mut extras = kept.len() - 1;' "$CORE"

# Error B: la versión nueva se une a su familia con la etiqueta siguiente.
run_mutation "la versión nueva no se nombra con la raíz del maestro de la biblioteca" crates/acervo-core/src/plan.rs \
  'match named.get(&m).or_else(|| lib_name.get(&m)) {' 'match named.get(&m) {' "$CORE"
run_mutation "la versión nueva no lleva el enlace a la familia de la biblioteca" crates/acervo-core/src/plan.rs \
  'library_item: cands[anchor].library,' 'library_item: None,' "$CORE"
run_mutation "execute no une por el enlace de familia" crates/acervo-core/src/execute.rs \
  '            _ => match f.library_item {
                Some(item) => item,
                None => continue,
            },' '            _ => continue,' "$CORE"
run_mutation "la migración v2 no completa la captura EXIF" crates/acervo-core/src/db.rs \
  "UPDATE items SET exif_capture = capture WHERE date_source IN ('exif', 'exif_digitized');" '' "$CORE"
