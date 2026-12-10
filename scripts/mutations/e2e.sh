# Mutations of the full flow (track G2). Each one must be detected by some end-to-end
# test BY ITSELF: the command runs only the e2e suites, not the unit ones.
E2E="cargo test -q -p acervo-core --test e2e_world --test e2e_safety --test e2e_release --test e2e_recover --test e2e_random"
E2E_WIN="cargo test -q -p acervo-win --test e2e_win"

run_mutation "e2e: deshacer recorre el diario en orden directo" crates/acervo-core/src/execute.rs \
  "\"batch_id = ?1 AND state = 'done' ORDER BY seq DESC, id DESC\"" \
  "\"batch_id = ?1 AND state = 'done' ORDER BY seq ASC, id ASC\"" "$E2E"

run_mutation "e2e: la recuperación deja los parciales" crates/acervo-core/src/execute.rs \
  'if fs.exists(&partial_path(lib, &op.dst)) {' 'if false && fs.exists(&partial_path(lib, &op.dst)) {' "$E2E"

run_mutation "e2e: eliminar clones no verifica que el maestro siga igual" crates/acervo-core/src/release.rs \
  'Ok(_) => return Err("lo conservado en la biblioteca cambió".into()),' 'Ok(_) => {}' "$E2E"

run_mutation "e2e: eliminar clones acepta cualquier cantidad confirmada" crates/acervo-core/src/release.rs \
  'if confirm_count != staged.len() as u64 {' 'if confirm_count == u64::MAX {' "$E2E"

# (Rehashing the staged file right before deleting is redundant with `verify`, which already
# compares byte by byte or against the batch hash: mutating it is equivalent.)

run_mutation "e2e: una familia puede quedar sin versiones" crates/acervo-core/src/plan.rs \
  'if force_clone.contains(&content(ci)) && kept.len() > 1 && !lib_anchor {' \
  'if force_clone.contains(&content(ci)) && !lib_anchor {' "$E2E"

run_mutation "e2e: las versiones no quedan unidas en su familia" crates/acervo-core/src/execute.rs   '"UPDATE items SET family_id = ?1, version_kind = ?2, is_master = ?3 WHERE id = ?4"'   '"UPDATE items SET family_id = NULL, version_kind = ?2, is_master = ?3 WHERE id = ?4 AND ?1 IS NOT NULL"' "$E2E"

run_mutation "e2e: el XML de Sony no manda sobre el mvhd" crates/acervo-core/src/dates.rs \
  'let sony: Vec<DateTime> = copies.iter().filter_map(|a| a.sidecar_time).map(|ts| wall_time(&ts, utc_to_local)).collect();' \
  'let sony: Vec<DateTime> = Vec::new();' "$E2E"

run_mutation "e2e: el video de Live Photo no se reconoce" crates/acervo-core/src/plan.rs \
  'pub const LIVE_PHOTO_MAX_SECONDS: i64 = 3;' 'pub const LIVE_PHOTO_MAX_SECONDS: i64 = -1;' "$E2E"

run_mutation "e2e: los sufijos de colisión empiezan en _1" crates/acervo-core/src/naming.rs \
  'let mut n = 2u32;' 'let mut n = 1u32;' "$E2E"

# The scenario's master has an EXIF date: the threshold that applies is the strict one (review,
# finding 6).
run_mutation "e2e: la reescalada exige igualdad exacta de dHash" crates/acervo-core/src/plan.rs \
  'pub const RESIZED_MAX_DISTANCE_DATED_MASTER: u32 = 3;' 'pub const RESIZED_MAX_DISTANCE_DATED_MASTER: u32 = 0;' "$E2E_WIN"

run_mutation "e2e: el gemelo RAW exige igualdad exacta de dHash" crates/acervo-core/src/plan.rs \
  'pub const TWIN_MAX_DISTANCE: u32 = 12;' 'pub const TWIN_MAX_DISTANCE: u32 = 0;' "$E2E_WIN"

run_mutation "e2e: la copia no se verifica antes del renombre final" crates/acervo-core/src/execute.rs \
  '        let got = fs.hash_file(&tmp)?;
        if got != hash {' '        let got = fs.hash_file(&tmp)?;
        if got != hash && got == hash {' "$E2E"
