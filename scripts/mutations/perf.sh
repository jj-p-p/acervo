# Mutaciones del análisis por disco y de lectura única (pista H1). Ninguna puede colgar las
# pruebas: las que dejarían un lector esperando para siempre (no liberar el presupuesto,
# negar la reserva sin nada reservado) no se incluyen porque el runner no tiene límite de
# tiempo; esas propiedades las cubre `budget_lets_one_oversized_file_through_and_blocks_otherwise`
# de forma directa.
PIPE="cargo test -q -p acervo-core --lib pipeline"
PROG="cargo test -q -p acervo-core --test e2e_progress"
READ_ONCE="cargo test -q -p acervo-win --test read_once"

# --- Lectores por disco
run_mutation "perf: un disco mecánico recibe varios lectores" crates/acervo-core/src/pipeline.rs \
  'pub const HDD_READERS: usize = 1;' 'pub const HDD_READERS: usize = 4;' "$PIPE"
run_mutation "perf: un disco desconocido se trata como SSD" crates/acervo-core/src/pipeline.rs \
  '(key, fs.is_rotational(d).unwrap_or(true))' '(key, fs.is_rotational(d).unwrap_or(false))' "$PIPE"
run_mutation "perf: lectores de SSD y HDD invertidos" crates/acervo-core/src/pipeline.rs \
  'readers: if rotational { HDD_READERS } else { SSD_READERS },' \
  'readers: if rotational { SSD_READERS } else { HDD_READERS },' "$PIPE"
run_mutation "perf: cada disco no se recorre en orden de ruta" crates/acervo-core/src/pipeline.rs \
  'g.files.sort_by_cached_key(|&i| crate::scan::path_key(&work[i].path));' '' "$PIPE"
run_mutation "perf: la identidad del disco se consulta por archivo" crates/acervo-core/src/pipeline.rs \
  '            .entry(dir)' '            .entry(f.path.clone())' "$PIPE"
run_mutation "perf: todos los archivos en un solo grupo" crates/acervo-core/src/pipeline.rs \
  'let key = fs.device_key(d).unwrap_or_else(|| drive_of(d));' 'let key = String::from("uno");' "$PIPE"

# --- Presupuesto de memoria
run_mutation "perf: el presupuesto no limita nada" crates/acervo-core/src/pipeline.rs \
  'if *used == 0 || *used + n <= self.cap {' 'if true {' "$PIPE"
run_mutation "perf: cancelar no destraba una espera del presupuesto" crates/acervo-core/src/pipeline.rs \
  '            if cancel.load(Ordering::Relaxed) {
                return false;
            }
            if *used == 0' '            if *used == 0' "$PIPE"

# --- Lectura única
run_mutation "perf: hasta el umbral se hashea en streaming" crates/acervo-core/src/pipeline.rs \
  '    if size <= READ_ONCE_MAX {
        fs.read_all' '    if size < READ_ONCE_MAX {
        fs.read_all' "$PIPE"
run_mutation "perf: la miniatura se relee por ruta aunque haya búfer" crates/acervo-core/src/pipeline.rs \
  '} else if let Some(b) = &bytes {' '} else if let Some(b) = bytes.as_ref().filter(|_| false) {' "$PIPE"
run_mutation "perf: el hash del búfer se calcula releyendo el archivo" crates/acervo-core/src/pipeline.rs \
  'Payload::Bytes(b) => (crate::hash::hash_bytes(&b), Some(b)),' \
  'Payload::Bytes(b) => (Hash32([0; 32]), Some(b)),' "$PIPE"

# --- Cancelación
run_mutation "perf: los lectores ignoran la cancelación" crates/acervo-core/src/pipeline.rs \
  '                s.spawn(move || loop {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }' '                s.spawn(move || loop {' "$PIPE"

# --- Avance por bytes
run_mutation "perf: el avance del análisis puede retroceder" crates/acervo-core/src/pipeline.rs \
  't.done += 1;' 't.done = item.index as u64 + 1;' "$PIPE"
run_mutation "perf: bytes del análisis sin acumular" crates/acervo-core/src/pipeline.rs \
  't.bytes += size;' 't.bytes = size;' "$PIPE"
run_mutation "perf: el análisis no informa el total de bytes" crates/acervo-core/src/pipeline.rs \
  'let bytes_total: u64 = work.iter().map(|f| f.size).sum();' 'let bytes_total: u64 = 0;' "$PIPE"
run_mutation "perf: execute no acumula bytes" crates/acervo-core/src/execute.rs \
  '        bytes_done += e.size;' '' "$PROG"
run_mutation "perf: deshacer no acumula bytes" crates/acervo-core/src/execute.rs \
  '        bytes_done += op.size;' '' "$PROG"
run_mutation "perf: preparar no informa bytes al terminar" crates/acervo-core/src/release.rs \
  'progress(Progress { stage: "stage", done: total, total, detail: None, bytes_done: bytes_total, bytes_total });' \
  'progress(Progress { stage: "stage", done: total, total, detail: None, bytes_done: 0, bytes_total });' "$PROG"
run_mutation "perf: eliminar no acumula bytes" crates/acervo-core/src/release.rs \
  '        bytes_done += s.size;' '' "$PROG"
run_mutation "perf: el tamaño de las operaciones del diario se pierde" crates/acervo-core/src/execute.rs \
  'size: r.get::<_, Option<i64>>(11)?.unwrap_or(0).max(0) as u64,' 'size: 0,' "$PROG"

# --- Windows: miniatura desde memoria
run_mutation "perf: el RAW no prueba su vista previa primero" crates/acervo-win/src/platform.rs \
  '    if kind == MediaKind::Raw {
        for p in previews {' '    if kind == MediaKind::Video {
        for p in previews {' "$READ_ONCE"
run_mutation "perf: se acepta una vista previa más chica que la miniatura" crates/acervo-win/src/platform.rs \
  'if d.image.width.max(d.image.height) >= max_px {' 'if d.image.width.max(d.image.height) > 0 {' "$READ_ONCE"
run_mutation "perf: la vista previa del RAW no se orienta" crates/acervo-win/src/platform.rs \
  '                if d.image.width.max(d.image.height) >= max_px {
                    return Ok(orient(d));' '                if d.image.width.max(d.image.height) >= max_px {
                    return Ok(d.image);' "$READ_ONCE"
run_mutation "perf: read_all de WinFs no lee el contenido" crates/acervo-win/src/fs.rs \
  '        f.read_to_end(&mut buf)?;' '' "$READ_ONCE"
