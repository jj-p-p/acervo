# Mutaciones de src-tauri (pista G1): protocolo, sesión de importación, trabajador y
# configuración. Cada una rompe una garantía y alguna prueba de `acervo-app` debe fallar.
P=src-tauri/src/protocol.rs
S=src-tauri/src/session.rs
W=src-tauri/src/worker.rs
C=src-tauri/src/config.rs
K=src-tauri/src/commands.rs

# --- protocolo: solo identificadores, rangos válidos, caché acotada
run_mutation "hash de miniatura acepta mayúsculas" $P \
  "arg.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))" "arg.bytes().all(|b| b.is_ascii_hexdigit())" "$APP"
run_mutation "hash de miniatura de cualquier largo" $P \
  '"thumb" if arg.len() == 64 &&' '"thumb" if arg.len() > 0 &&' "$APP"
run_mutation "ids cero o negativos aceptados" $P \
  '.filter(|&n| n > 0 && arg.bytes().all(|b| b.is_ascii_digit()))' '.filter(|_| true)' "$APP"
run_mutation "segmentos extra en la ruta aceptados" $P \
  '    if parts.next().is_some() {
        return None;
    }' '' "$APP"
run_mutation "rango que empieza fuera del archivo aceptado" $P \
  '        if start >= len {
            return Err(());
        }' '' "$APP"
run_mutation "rango abierto sin recortar a un bloque" $P \
  '(start + VIDEO_CHUNK - 1).min(len - 1)' 'len - 1' "$APP"
run_mutation "rango invertido aceptado" $P \
  '            if e < start {
                return Err(());
            }' '' "$APP"
run_mutation "rangos múltiples aceptados" $P \
  "    if spec.contains(',') {
        return Err(());
    }" '' "$APP"
run_mutation "caché recortada desde lo más nuevo" $P \
  'entries.sort_by(|a, b| a.modified.cmp(&b.modified)' 'entries.sort_by(|a, b| b.modified.cmp(&a.modified)' "$APP"
run_mutation "caché recorta archivos que no son jpg" $P \
  'let is_jpg = p.extension().and_then(|x| x.to_str()) == Some("jpg");' 'let is_jpg = true;' "$APP"
run_mutation "recorte de cara con NaN" $P \
  'if ![x, y, w, h, margin].iter().all(|v| v.is_finite()) || w <= 0.0 || h <= 0.0 || margin < 0.0 {' 'if false {' "$APP"

# --- sesión de importación
run_mutation "quitar la única versión conservada" $S \
  'if kept == Some(false) && self.kept_in_plan(i) == Some(true) {' 'if false {' "$APP"
run_mutation "decisión de parecidas con archivos ajenos al grupo" $S \
  '        if let Some(bad) = discard.iter().find(|i| !group.members.contains(i)) {' '        if let Some(bad) = discard.iter().find(|_| false) {' "$APP"
run_mutation "decisión de parecidas suma en vez de reemplazar" $S \
  '        for m in &group.members {
            self.decisions.discard_near.remove(m);
        }' '' "$APP"
run_mutation "carpetas suben más allá del origen" $S \
  'Some(r) if d.to_string_lossy().to_lowercase() == r.to_string_lossy().to_lowercase() => break,' 'Some(r) if r.as_os_str().is_empty() => break,' "$APP"
run_mutation "sección de duplicados sin los ya en biblioteca" $S \
  '("duplicates", PlanAction::Exclude { reason: R::Duplicate | R::AlreadyInLibrary, .. })' '("duplicates", PlanAction::Exclude { reason: R::AlreadyInLibrary, .. })' "$APP"
run_mutation "sin sugerencia de fecha para los sin fecha" $S \
  '(PlanAction::Import { category: Category::Undated, .. }, Some(m)) => {' '(PlanAction::Import { category: Category::Screenshot, .. }, Some(m)) => {' "$APP"
run_mutation "política inválida aceptada" $S \
  '        if !policy.is_valid() {
            return Err("la política debe ordenar los cuatro tipos de versión sin repetir".into());
        }' '' "$APP"
run_mutation "maestro fuera de la familia aceptado" $S \
  'if index < 0 || !fam.members.iter().any(|m| m.index as i64 == index) {' 'if index < 0 {' "$APP"

# --- trabajador: caras
run_mutation "caras descartadas se vuelven a agrupar" $W \
  '.filter(|r| r.person_id.is_none() && r.cluster_id.is_none() && !r.dismissed)' '.filter(|r| r.person_id.is_none() && r.cluster_id.is_none())' "$APP"
run_mutation "grupo nuevo reutiliza un id existente" $W \
  'next_id = next_id.max(c + 1);' 'next_id = next_id.max(c);' "$APP"
run_mutation "se sugieren personas rechazadas" $W \
  '.filter(|(p, _)| !rejected(r.id, *p))' '.filter(|_| true)' "$APP"
run_mutation "sugerencia sin umbral" $W \
  '.filter(|(_, s)| *s >= SUGGEST_THRESHOLD)' '.filter(|_| true)' "$APP"

# --- configuración y validación de rutas
run_mutation "recientes duplicados" $C \
  'self.recent_libraries.retain(|p| p.to_lowercase() != key);' '' "$APP"
run_mutation "hilos sin tope" $C \
  'self.import_threads = self.import_threads.clamp(1, 16);' '' "$APP"
run_mutation "rutas con .. aceptadas" $K \
  '|| path.components().any(|c| matches!(c, std::path::Component::ParentDir))' '' "$APP"
