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
  'error: format!("el lote {l} empezó a usar archivos de este lote; se detuvo el deshacer"),
            });
            break;' \
  'error: format!("el lote {l} empezó a usar archivos de este lote; se detuvo el deshacer"),
            });
            continue;' "$CORE"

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
