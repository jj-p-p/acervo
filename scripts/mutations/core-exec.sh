# Mutaciones de la pista C: db, library, execute, adjust, query, xmp y release
# (crates/acervo-core/src). Cada una rompe una garantía y alguna prueba debe fallar.
E=crates/acervo-core/src/execute.rs
L=crates/acervo-core/src/library.rs
D=crates/acervo-core/src/db.rs
F=crates/acervo-core/src/db/faces.rs
Q=crates/acervo-core/src/query.rs
X=crates/acervo-core/src/xmp.rs
A=crates/acervo-core/src/adjust.rs
R=crates/acervo-core/src/release.rs

# --- copia y movimiento verificados
run_mutation "copia sin verificar el hash" $E \
  'if got != hash {' 'if false {' "$CORE"
run_mutation "mover sin verificar el contenido" $E \
  'let ok = fs.hash_file(&dst).map(|h| h == hash).unwrap_or(false);' 'let ok = true;' "$CORE"
run_mutation "mover entre volúmenes como renombre" $E \
  'ImportMode::Move if same_volume(fs, &e.source, &root) => Action::Move,' 'ImportMode::Move => Action::Move,' "$CORE"
run_mutation "nunca elimina el origen al mover entre volúmenes" $E \
  'if action == Action::CrossMove && disk.is_ok() {' 'if false {' "$CORE"
run_mutation "sin margen de espacio" $E \
  'if needed.saturating_add(SPACE_MARGIN) > free {' 'if needed > free {' "$CORE"
run_mutation "compañero sin principal se importa igual" $E \
  'if !item_of_entry.contains_key(primary) {' 'if false {' "$CORE"
run_mutation "cancelar no detiene la importación" $E \
  'if cancel.load(Ordering::SeqCst) {
            report.cancelled = true;
            break;
        }
        let e = &plan.entries[i];' 'let e = &plan.entries[i];' "$CORE"

# --- deshacer y recuperación
run_mutation "deshacer en orden directo" $E \
  "batch_id = ?1 AND state = 'done' ORDER BY seq DESC, id DESC" "batch_id = ?1 AND state = 'done' ORDER BY seq ASC, id ASC" "$CORE"
run_mutation "deshacer ignora lotes posteriores" $E \
  'if let Some(l) = later_batch(lib, batch)? {
        return Err(' 'if let Some(l) = later_batch(lib, batch)?.filter(|_| false) {
        return Err(' "$CORE"
run_mutation "recuperación da por buena cualquier copia" $E \
  'let complete = fs.exists(&dst) && fs.hash_file(&dst).map(|h| h == op.hash).unwrap_or(false);' 'let complete = fs.exists(&dst);' "$CORE"
run_mutation "recuperación no devuelve un movido alterado" $E \
  'let intact = fs.hash_file(&dst).map(|h| h == op.hash).unwrap_or(false);' 'let intact = true;' "$CORE"
run_mutation "recuperación da por eliminado un origen presente" $E \
  'interrumpida; el origen quedó en su lugar")?;
                report.failed += 1;' 'interrumpida; el origen quedó en su lugar")?;
                report.failed += 0;' "$CORE"
run_mutation "restaurar origen sin verificar la copia de vuelta" $E \
  'if fs.hash_file_uncached(&partial)? != op.hash {' 'if false {' "$CORE"

# --- salvaguardas de eliminación
run_mutation "eliminar copia propia aunque cambió" $L \
  'if actual != expected {' 'if false {' "$CORE"
run_mutation "eliminar sin registro en el diario" $L \
  'if journaled == 0 {' 'if false {' "$CORE"
run_mutation "eliminar fuera de la biblioteca (enlaces)" $L \
  'if !target.starts_with(&root) || target.components().any(|c| c == Component::ParentDir) {' 'if false {' "$CORE"
run_mutation "rutas relativas con .." $L \
  'if parts.iter().any(|p| p.is_empty() || *p == "." || *p == "..") {' 'if parts.iter().any(|p| p.is_empty()) {' "$CORE"
run_mutation "eliminar dentro de .acervo" $L \
  'if rel.to_lowercase().starts_with(&format!("{META_DIR}/")) {' 'if false {' "$CORE"
run_mutation "eliminar origen sin comparar byte a byte" $L \
  'if !fs.files_equal(src, &copy)? {' 'if false {' "$CORE"
run_mutation "eliminar origen sin diario" $L \
  'if pending == 0 || copied == 0 {' 'if false {' "$CORE"
run_mutation "eliminar origen que está en la biblioteca" $L \
  'if std::fs::canonicalize(src)?.starts_with(&root) {' 'if false {' "$CORE"

# --- base de datos
# (Quitar el PRAGMA foreign_keys es equivalente: libsqlite3-sys compila el SQLite empaquetado
# con -DSQLITE_DEFAULT_FOREIGN_KEYS=1. El pragma queda explicito por si esa opcion cambia.)
run_mutation "synchronous NORMAL" $D \
  'conn.pragma_update(None, "synchronous", "FULL")?;' 'conn.pragma_update(None, "synchronous", "NORMAL")?;' "$CORE"
run_mutation "sugerencias ignoran los rechazos" $F \
  'AND (?1 IS NULL OR NOT EXISTS (' 'AND (?1 IS NULL OR 1 OR NOT EXISTS (' "$CORE"
run_mutation "familias no se unen a la biblioteca" $E \
  'out.insert(f.id, fid);' 'let _ = fid;' "$CORE"
run_mutation "todas las versiones como maestro" $E \
  'params![fid, version_str(f.kind), f.master as i64, tx.last_insert_rowid()],' 'params![fid, version_str(f.kind), 1i64, tx.last_insert_rowid()],' "$CORE"

# --- consultas, XMP y ajuste
run_mutation "comodines del usuario sin escapar" $Q \
  "if matches!(c, '%' | '_' | '\\\\') {" 'if false {' "$CORE"
run_mutation "calificación mínima excluyente" $Q \
  'conds.push("items.rating >= ?".into());' 'conds.push("items.rating > ?".into());' "$CORE"
run_mutation "agrupar versiones no agrupa" $Q \
  'if q.group_versions == Some(true) {' 'if false {' "$CORE"
run_mutation "XMP ajeno sobrescrito" $X \
  'Ok(bytes) if !is_owned(&String::from_utf8_lossy(&bytes)) => alt,' 'Ok(_) if false => alt,' "$CORE"
run_mutation "XMP sin escapar <" $X \
  "'<' => out.push_str(\"&lt;\")," "'<' => out.push('<')," "$CORE"
run_mutation "desfase con el signo cambiado" $A \
  'current.to_unix().checked_add(*seconds)' 'current.to_unix().checked_sub(*seconds)' "$CORE"
run_mutation "ajuste no arrastra la familia" $A \
  'queue.extend(family_members(lib, fid)?);' 'let _ = fid;' "$CORE"
run_mutation "nombres ocupados distinguen mayúsculas" $A \
  'if !taken.contains(&first.to_lowercase()) {' 'if !taken.contains(&first) {' "$CORE"

# --- eliminar clones
run_mutation "preparar duplicado distinto byte a byte" $R \
  'Ok(false) => Err("no es idéntico byte a byte a su copia en la biblioteca".into()),' 'Ok(false) => Ok(()),' "$CORE"
run_mutation "maestro cambiado no bloquea" $R \
  'Ok(h) if h == keeper_hash => {}' 'Ok(_) => {}' "$CORE"
run_mutation "confirmación incorrecta elimina" $R \
  'if confirm_count != staged.len() as u64 {' 'if false {' "$CORE"
run_mutation "eliminar sin volver a verificar" $R \
  'let check = if size_ok {' 'let check = if true { Ok(()) } else if size_ok {' "$CORE"
run_mutation "eliminar fuera de la preparación" $R \
  'if !target.starts_with(&root) || target == root || !target.is_file() {' 'if false {' "$CORE"
run_mutation "preparación con otro nombre de carpeta" $R \
  '&& staging.parent().and_then(|p| p.file_name()).map(|n| n == STAGING_DIR).unwrap_or(false);' ';' "$CORE"
run_mutation "originales movidos como candidatos" $R \
  "AND NOT EXISTS (SELECT 1 FROM ops r WHERE r.batch_id = o.batch_id AND r.kind = 'remove_source'" "AND NOT EXISTS (SELECT 1 FROM ops r WHERE r.batch_id = o.batch_id AND r.kind = 'nada'" "$CORE"

# --- integración (pista G1)
run_mutation "línea de tiempo siempre descendente" $Q \
  'let dir = if q.sort.as_deref() == Some("date_asc") { "ASC" } else { "DESC" };' 'let dir = "DESC";' "$CORE"
run_mutation "reparto por disco sin separar clases" $R \
  '*volumes.entry((c.class, v)).or_default() += c.size;' '*volumes.entry((ReleaseClass::InLibrary, v)).or_default() += c.size;' "$CORE"
