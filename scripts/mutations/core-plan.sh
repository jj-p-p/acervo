# Mutations of track B: scan, dates, naming, dedupe, phash, plan, pipeline (acervo-core).
P=crates/acervo-core/src/plan.rs
D=crates/acervo-core/src/dates.rs
N=crates/acervo-core/src/naming.rs
DD=crates/acervo-core/src/dedupe.rs
PH=crates/acervo-core/src/phash.rs
S=crates/acervo-core/src/scan.rs
PL=crates/acervo-core/src/pipeline.rs

# --- scan
# Removing `is_symlink` is equivalent on Windows (symlink_metadata of a junction is neither a
# folder nor a file); what would truly follow junctions is reading the metadata following them.
run_mutation "scan sigue enlaces y uniones" $S \
  'let meta = match std::fs::symlink_metadata(&path) {' 'let meta = match std::fs::metadata(&path) {' "$CORE"
run_mutation "scan no omite ocultos" $S \
  'if attrs & (ATTR_HIDDEN | ATTR_SYSTEM) != 0 {' 'if attrs & ATTR_SYSTEM != 0 {' "$CORE"
run_mutation "scan no excluye la biblioteca" $S \
  'excluded.push(lib.clone());' 'let _ = lib;' "$CORE"
run_mutation "is_under ignora límites de componente" $S \
  'p == d || (p.starts_with(&d) && (d.ends_with' 'p == d || p.starts_with(&d) || (p.starts_with(&d) && (d.ends_with' "$CORE"

# --- dates
run_mutation "fecha: EXIF original pierde contra digitalizada" $D \
  'if let Some(d) = pick(DateSource::Exif, exif(TimeOrigin::ExifOriginal, |m| m.capture)) {
        return found(d);
    }' '' "$CORE"
run_mutation "fecha: UTC no se convierte" $D \
  'TimeBasis::Utc => utc_to_local(ts.dt.to_unix()),' 'TimeBasis::Utc => ts.dt,' "$CORE"
run_mutation "fecha: sin límite de futuro" $D \
  't >= 0 && t <= now_unix + 86_400' 't >= 0' "$CORE"
run_mutation "fecha: sin límite de 1970" $D \
  't >= 0 && t <= now_unix + 86_400' 't <= now_unix + 86_400' "$CORE"
run_mutation "fecha: gana la más reciente" $D \
  '.filter(|d| plausible(d, now_unix)).min().map(' '.filter(|d| plausible(d, now_unix)).max().map(' "$CORE"
run_mutation "fecha: nombre+mtime sin exigir el mismo día" $D \
  '.flat_map(|n| mtimes.iter().filter(move |m| n.same_day(m)).copied())' '.flat_map(|n| { let _ = n; mtimes.iter().copied() })' "$CORE"
run_mutation "fecha: solo mtime nombra" $D \
  'DateResolution { date: None, suggestion: mtimes.into_iter().filter(|d| plausible(d, now_unix)).min() }' \
  'match mtimes.into_iter().filter(|d| plausible(d, now_unix)).min() { Some(dt) => found(ResolvedDate { dt, source: DateSource::FileNameAndMtime }), None => DateResolution { date: None, suggestion: None } }' "$CORE"
run_mutation "nombre: AM/PM ignorado" $D \
  '(true, h) => h + 12,' '(true, h) => h,' "$CORE"
run_mutation "nombre: 8 dígitos dentro de un número largo" $D \
  'if (run == 8 || run >= 14) && valid_date(y, m, d) {' 'if valid_date(y, m, d) {' "$CORE"

# --- names
run_mutation "nombre: sin segundos" $N \
  'dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second' 'dt.year, dt.month, dt.day, dt.hour, dt.minute, 0' "$CORE"
run_mutation "nombre: colisión distingue mayúsculas" $N \
  'format!("{dir}/{stem}").to_lowercase()' 'format!("{dir}/{stem}")' "$CORE"
run_mutation "nombre: sufijo empieza en 1" $N \
  'let mut n = 2u32;' 'let mut n = 1u32;' "$CORE"
run_mutation "nombre: jpeg no se normaliza" $N \
  '"jpeg" | "jpe" | "jfif" => "jpg".into(),' '"jpe" | "jfif" => "jpg".into(),' "$CORE"
run_mutation "nombre: reservados permitidos" $N \
  'if RESERVED.contains(&head.as_str()) {' 'if false {' "$CORE"

# --- duplicates
run_mutation "dedupe: confía en el hash sin comparar bytes" $DD \
  'match fs.files_equal(rep, &path) {' 'match Ok::<bool, std::io::Error>(true) {' "$CORE"
run_mutation "dedupe: error de lectura une la clase" $DD \
  'Err(e) => result.errors.push((path.clone(), e.to_string())),' 'Err(_) => { joined = Some(*id); break; }' "$CORE"
run_mutation "dedupe: ignora la biblioteca" $DD \
  'groups.entry((f.size, f.hash)).or_default().push(Member::Library(i));' 'let _ = (i, f);' "$CORE"
run_mutation "dedupe: preferencia por ruta más larga" $DD \
  '.cmp(&sb.chars().count())' '.cmp(&sb.chars().count()).reverse()' "$CORE"

# --- look-alikes
run_mutation "phash: umbral 7" $PH 'pub const NEAR_MAX_DISTANCE: u32 = 6;' 'pub const NEAR_MAX_DISTANCE: u32 = 7;' "$CORE"
run_mutation "phash: sin control de proporción" $PH \
  '&& aspect_close(a.thumb_dims.unwrap(), o.thumb_dims.unwrap())' '' "$CORE"
run_mutation "phash: índice de un solo bloque" $PH 'const BLOCKS: usize = 8;' 'const BLOCKS: usize = 1;' "$CORE"
run_mutation "phash: comparación invertida" $PH \
  'if small[y * 9 + x] > small[y * 9 + x + 1] {' 'if small[y * 9 + x] < small[y * 9 + x + 1] {' "$CORE"
run_mutation "phash: luminancia sin pesos" $PH \
  '0.299 * p[0] as f64 + 0.587 * p[1] as f64 + 0.114 * p[2] as f64' '(p[0] as f64 + p[1] as f64 + p[2] as f64) / 3.0' "$CORE"

# --- plan: RAW twins (one per condition)
run_mutation "gemelo: sin exigir la misma raíz" $P \
  'for &mi in masters_by_stem.get(&stem).into_iter().flatten() {' 'for &mi in masters_by_stem.values().flatten() {' "$CORE"
run_mutation "gemelo: sin exigir la misma fecha" $P \
  'if tj != tr {
        return false;
    }' '' "$CORE"
run_mutation "gemelo: sin exigir el mismo subsegundo" $P \
  'if let (Some(a), Some(b)) = (sj, sr) {
        if a != b {' 'if let (Some(a), Some(b)) = (sj, sr) {
        if a != b && false {' "$CORE"
run_mutation "gemelo: marca y modelo opcionales" $P \
  'norm(&mr.model)) else {
        return false;
    };' 'norm(&mr.model)) else {
        return true;
    };' "$CORE"
run_mutation "gemelo: modelo distinto aceptado" $P 'if a != b || c != d {' 'if a != b {' "$CORE"
run_mutation "gemelo: serie distinta aceptada" $P \
  'if let (Some(a), Some(b)) = (norm(&mj.serial), norm(&mr.serial)) {
        if a != b {' 'if let (Some(a), Some(b)) = (norm(&mj.serial), norm(&mr.serial)) {
        if a != b && false {' "$CORE"
run_mutation "gemelo: software distinto aceptado" $P '(Some(sj), Some(sr)) => sj == sr,' '(Some(_), Some(_)) => true,' "$CORE"
run_mutation "gemelo: dHash lejano aceptado" $P 'pub const TWIN_MAX_DISTANCE: u32 = 12;' 'pub const TWIN_MAX_DISTANCE: u32 = 13;' "$CORE"
run_mutation "gemelo: sin dHash aceptado" $P \
  'raw.thumb_dims) else {
        return false;
    };' 'raw.thumb_dims) else {
        return true;
    };' "$CORE"
run_mutation "gemelo: proporción invertida no vale" $P 'ratio_close(rj, rr) || ratio_close(rj, 1.0 / rr)' 'ratio_close(rj, rr)' "$CORE"
run_mutation "gemelo: proporción tolerante" $P 'pub const TWIN_ASPECT_TOLERANCE: f64 = 0.02;' 'pub const TWIN_ASPECT_TOLERANCE: f64 = 0.2;' "$CORE"
run_mutation "familia: coincidencia ambigua se empareja" $P \
  '_ => Some(None),' '_ => Some(Some((matches[0], reason))),' "$CORE"

# --- families and policy (ADR-0015, ADR-0016)
run_mutation "familia: export con dHash 13" $P 'pub const EXPORT_MAX_DISTANCE: u32 = 12;' 'pub const EXPORT_MAX_DISTANCE: u32 = 13;' "$CORE"
run_mutation "familia: reducida con dHash 7" $P 'pub const RESIZED_MAX_DISTANCE: u32 = 6;' 'pub const RESIZED_MAX_DISTANCE: u32 = 7;' "$CORE"
run_mutation "familia: igual resolución cuenta como derivado" $P 'if pc < pm {
            return true;' 'if pc <= pm {
            return true;' "$CORE"
run_mutation "familia: software distinto sin exigir maestro de cámara" $P \
  'if sw_c.is_some() && sw_c != sw_m && camera_like_software(m) {' 'if sw_c.is_some() && sw_c != sw_m {' "$CORE"
run_mutation "familia: falta de cámara no deriva" $P 'if has_camera(m) && !has_camera(c) {' 'if false {' "$CORE"
run_mutation "familia: cualquier cambio de formato deriva" $P \
  'if fc != fm && (m.media_kind() == Some(MediaKind::Raw) || fc == acervo_meta::Format::Jpeg) {' 'if fc != fm {' "$CORE"
run_mutation "familia: formato nunca deriva" $P \
  'if fc != fm && (m.media_kind() == Some(MediaKind::Raw) || fc == acervo_meta::Format::Jpeg) {' 'if false {' "$CORE"
run_mutation "familia: reducida con captura distinta" $P \
  'if exif_capture(c).is_some() && exif_capture(m).is_some() {
        return false;
    }
    let (Some(pc), Some(pm)) = (pixels(c), pixels(m)) else {' 'let (Some(pc), Some(pm)) = (pixels(c), pixels(m)) else {' "$CORE"
run_mutation "familia: reducida de igual resolución" $P 'if pc >= pm {' 'if pc > pm {' "$CORE"
run_mutation "familia: proporción invertida siempre vale" $P \
  'ratio_close(rc, rm) || (allow_inverse && ratio_close(rc, 1.0 / rm))' 'ratio_close(rc, rm) || ratio_close(rc, 1.0 / rm)' "$CORE"
run_mutation "familia: el RAW no ancla" $P 'a.media_kind() != Some(MediaKind::Raw),
        !has_camera(a),' 'false,
        !has_camera(a),' "$CORE"
run_mutation "familia: sin nivel de gemelo" $P 'verdict = decide(&twins, ExclusionReason::RawTwin);' 'verdict = decide(&[], ExclusionReason::RawTwin);' "$CORE"
run_mutation "familia: índice de reducidas de un bloque" $P \
  'for &mi in masters_by_block.get(&(b, (h >> (b * 8)) as u8)).into_iter().flatten() {' \
  'for &mi in masters_by_block.get(&(0, h as u8)).into_iter().flatten() {' "$CORE"
run_mutation "política: always ignorado" $P \
  'if ci != master && policy.rule(k) == KeepRule::Always {' 'if ci != master && false {' "$CORE"
run_mutation "política: max_extras excedido" $P \
  '.is_none_or(|max| (extras as u64) < max as u64)' '.is_none_or(|max| (extras as u64) <= max as u64)' "$CORE"
run_mutation "política: force_clone vacía la familia" $P \
  'if force_clone.contains(&content(ci)) && kept.len() > 1 && !lib_anchor {' 'if force_clone.contains(&content(ci)) && !lib_anchor {' "$CORE"
run_mutation "política: maestro descartado no se reemplaza" $P \
  'if !kept.contains(&master) {
            master =' 'if false {
            master =' "$CORE"
run_mutation "política: force_keep ignorado" $P \
  'if force_keep.contains(&content(ci)) && !kept.contains(&ci) {' 'if false {' "$CORE"
run_mutation "política: maestro elegido ignorado" $P \
  '.find(|&&(ci, _)| forced.contains(&content(ci)))' '.find(|_| false)' "$CORE"
run_mutation "política: prioridad ignorada" $P '            priority_of(k),
            std::cmp::Reverse(pixels(a).unwrap_or(0)),
            std::cmp::Reverse(a.file.size),
            p.chars().count(),
            p.to_lowercase(),
        )
    };' '            0usize,
            std::cmp::Reverse(pixels(a).unwrap_or(0)),
            std::cmp::Reverse(a.file.size),
            p.chars().count(),
            p.to_lowercase(),
        )
    };' "$CORE"
run_mutation "política: RAW descartado como export" $P 'VersionKind::Raw => ExclusionReason::RawDiscarded,' 'VersionKind::Raw => ExclusionReason::Export,' "$CORE"
run_mutation "política: inválida se usa igual" $P 'let policy = if input.decisions.policy.is_valid() {' 'let policy = if true {' "$CORE"
run_mutation "nombres: sin número en la segunda versión" $P \
  'let b = if count == 1 {' 'let b = if true {' "$CORE"
run_mutation "nombres: etiqueta de jpg" $P 'VersionKind::CameraJpeg => "jpg",' 'VersionKind::CameraJpeg => "jpeg",' "$CORE"
run_mutation "familia: parecidas conservan clones" $P \
  '.filter(|&m| m < n && !family_clone(m))' '.filter(|&m| m < n)' "$CORE"
run_mutation "familia: copia del maestro marcada como maestro" $P \
  'master: is_master && matches!(action, PlanAction::Import { .. }),' 'master: is_master,' "$CORE"

# --- plan: the rest
run_mutation "plan: guardián no es la ruta preferida" $P \
  'let k = open[0];' 'let k = *open.last().unwrap();' "$CORE"
run_mutation "plan: ya en biblioteca se importa" $P \
  'if let Some(&item) = input.library_items_by_content.get(content) {' 'if let Some(&item) = None::<&i64> {' "$CORE"
run_mutation "plan: compañero de un excluido queda huérfano en vez de excluido" $P \
  'Final::Exclude { .. } => Final::Exclude {
                        reason: ExclusionReason::CompanionOfExcluded,' \
  'Final::Exclude { .. } => Final::Orphan,
                    #[allow(unreachable_patterns)]
                    Final::Exclude { .. } => Final::Exclude {
                        reason: ExclusionReason::CompanionOfExcluded,' "$CORE"
run_mutation "plan: XML de Sony sin sufijo M01" $P '.strip_suffix("m01")' '.strip_suffix("")' "$CORE"
run_mutation "plan: Live Photo sin límite de tiempo" $P 'pub const LIVE_PHOTO_MAX_SECONDS: i64 = 3;' 'pub const LIVE_PHOTO_MAX_SECONDS: i64 = 100;' "$CORE"
run_mutation "plan: carpetas excluidas ignoradas" $P \
  'if is_media(i) && excluded_dir(i) {' 'if false {' "$CORE"
run_mutation "plan: orden de sufijos sin subsegundo" $P \
  'm.and_then(|m| m.capture).and_then(|t| t.subsec_ms),' 'None::<u16>,' "$CORE"
run_mutation "plan: capturas van a fechadas" $P '(Some(_), true) => Category::Screenshot,' '(Some(_), true) => Category::Dated,' "$CORE"
run_mutation "plan: descartar todas las parecidas" $P \
  'if discarded_content.contains(&c) {
                None' 'if false {
                None' "$CORE"
run_mutation "plan: ignora raíces tomadas en la biblioteca" $P \
  'let mut alloc = NameAllocator::new(&input.library.taken_stems);' 'let mut alloc = NameAllocator::default();' "$CORE"

# --- pipeline
run_mutation "pipeline: regenera miniaturas existentes" $PL 'let img = if out.is_file() {' 'let img = if false {' "$CORE"
run_mutation "pipeline: no confirma duplicados" $PL \
  'match crate::dedupe::confirm(&mut out.analyzed, ctx.library, ctx.library_root, ctx.fs) {' \
  'match Ok::<crate::dedupe::DedupeResult, std::io::Error>(Default::default()) {' "$CORE"
