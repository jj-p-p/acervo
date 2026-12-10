# Mutations of the fixes from the independent review (findings 1 to 11). Each one
# reintroduces the original error and some regression test must fail.
#
# Equivalents that are not included (defense in depth, another safeguard covers the same):
# - skipping the `copy` of a sequence whose `remove_source` could not be reverted: if the source did not
#   come back, it is not intact either and `remove_own_file` already refuses;
# - the `o.companion_id IS NULL` filter of the in_library class: `is_media_path` already discards
#   companions of any class.
# - `FlushFileBuffers` after `CopyFileExW` in WinFs: its effect is only observable with a real
#   power cut (manual verification in docs/03-verificacion-manual.md).

# Finding 1: undo deletes a copy without checking the original.
run_mutation "deshacer no exige el original intacto" crates/acervo-core/src/library.rs \
  'if !original_intact {' 'if false && !original_intact {' "$CORE"

# Finding 2: durability before deleting a source.
run_mutation "la copia se verifica con caché antes de quitar el origen" crates/acervo-core/src/library.rs \
  'if fs.hash_file_uncached(&copy)? != hash {' 'if fs.hash_file(&copy)? != hash {' "$CORE"
run_mutation "no se exige vaciar la carpeta antes de quitar el origen" crates/acervo-core/src/library.rs \
  '.and_then(|()| copy.parent().map_or(Ok(()), |d| fs.flush_dir(d)))' '' "$CORE"
run_mutation "la recuperación da por hecho un remove_source sin copia" crates/acervo-core/src/execute.rs \
  '} else if fs.exists(&dst) && fs.hash_file_uncached(&dst).map(|h| h == op.hash).unwrap_or(false) {' \
  '} else if true {' "$CORE"

# Finding 3: companions and Live Photo.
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

# Finding 4: bursts.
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

# Finding 7: mutual exclusion.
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

# Finding 9: paths without loss.
run_mutation "long_path con conversión con pérdida" crates/acervo-win/src/util.rs \
  'let w: Vec<u16> = abs.as_os_str().encode_wide().collect();' \
  'let w: Vec<u16> = abs.as_os_str().to_string_lossy().encode_utf16().collect();' \
  "cargo test -q -p acervo-win --lib"
run_mutation "el escaneo acepta nombres que no son Unicode" crates/acervo-core/src/scan.rs \
  'if path.to_str().is_none() {' 'if false {' "$CORE"

# Finding 10: staging folders.
run_mutation "el escaneo recorre la preparación de clones" crates/acervo-core/src/scan.rs \
  '"acervo - clones por eliminar",' '"acervo - clones por eliminar (no)",' "$CORE"

# Hallazgo 11: ajuste de fecha.
run_mutation "el ajuste no actualiza la base si no puede revertir" crates/acervo-core/src/adjust.rs \
  'if stuck.contains(&k) {' 'if false {' "$CORE"

# Error A end to end: clones of a master already in the library.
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

# Error B: the new version joins its family with the next label.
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
