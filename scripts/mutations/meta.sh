# Mutaciones de crates/acervo-meta (pista A).
T=crates/acervo-meta/src
run_mutation "TIFF: orden de bytes II leído como big-endian" $T/tiff.rs \
  'b"II" => Endian::Little,' 'b"II" => Endian::Big,' "$META"
run_mutation "EXIF: captura toma CreateDate en vez de DateTimeOriginal" $T/tiff.rs \
  'timestamp(&c.original, &c.sub_original, &c.off_original, TimeOrigin::ExifOriginal)' \
  'timestamp(&c.digitized, &c.sub_digitized, &c.off_digitized, TimeOrigin::ExifOriginal)' "$META"
run_mutation "GPS: referencia sur ignorada" $T/tiff.rs \
  'r.eq_ignore_ascii_case("S")' 'r.eq_ignore_ascii_case("N")' "$META"
run_mutation "GPS: segundos divididos por 60" $T/tiff.rs \
  'Some(d + m / 60.0 + s / 3600.0)' 'Some(d + m / 60.0 + s / 60.0)' "$META"
run_mutation "UserComment UNICODE big-endian leído como little" $T/tiff.rs \
  'Endian::Big => u16::from_be_bytes([p[0], p[1]]),' 'Endian::Big => u16::from_le_bytes([p[0], p[1]]),' "$META"
run_mutation "Vistas previas ordenadas de menor a mayor" $T/tiff.rs \
  'meta.previews.sort_by(|a, b| b.len.cmp(&a.len)' 'meta.previews.sort_by(|a, b| a.len.cmp(&b.len)' "$META"
run_mutation "Vista previa sin validar firma JPEG" $T/tiff.rs \
  'if out.iter().any(|p| p.offset == off) || !is_jpeg_at(t.src, off) {' 'if out.iter().any(|p| p.offset == off) {' "$META"
run_mutation "Validación de día ignora meses cortos y bisiestos" crates/acervo-meta/src/lib.rs \
  'if day == 0 || day > days_in_month(year, month) {' 'if day == 0 || day > 31 {' "$META"
run_mutation "Subsegundos sin completar a milisegundos" $T/dates.rs \
  'while digits.len() < 3 {' 'while digits.len() < 2 {' "$META"
run_mutation "Desfase negativo leído como positivo" $T/dates.rs \
  "b'-' => -1," "b'-' => 1," "$META"
run_mutation "JPEG: DHT confundido con SOF" $T/jpeg.rs \
  '0xc0..=0xcf if !matches!(marker, 0xc4 | 0xc8 | 0xcc)' '0xc0..=0xcf if !matches!(marker, 0xc8 | 0xcc)' "$META"
run_mutation "HEIF: offset del encabezado TIFF sin los 4 bytes iniciales" $T/bmff.rs \
  'let mut start = 4usize.saturating_add(off as usize);' 'let mut start = off as usize;' "$META"
run_mutation "HEIF: se conserva la orientación EXIF (doble rotación)" $T/bmff.rs \
  '    meta.orientation = None;
    Ok(())' '    Ok(())' "$META"
run_mutation "MP4: mvhd sin restar la época 1904" $T/bmff.rs \
  'let unix = c as i64 - EPOCH_1904;' 'let unix = c as i64;' "$META"
run_mutation "MP4: mvhd tratado como hora local" $T/bmff.rs \
  'basis: TimeBasis::Utc,' 'basis: TimeBasis::Local,' "$META"
run_mutation "MP4: creationdate de Apple ignorada" $T/bmff.rs \
  '"com.apple.quicktime.creationdate" => {' '"com.apple.quicktime.creationdatex" => {' "$META"
run_mutation "MTS: BCD sin validar" $T/mts.rs \
  '(hi <= 9 && lo <= 9).then_some(hi * 10 + lo)' 'Some(hi * 10 + lo)' "$META"
run_mutation "MTS: prevención de emulación no se quita" $T/mts.rs \
  'if zeros >= 2 && x == 0x03 {' 'if zeros >= 3 && x == 0x03 {' "$META"
run_mutation "MTS: M2TS de 192 bytes no reconocido" $T/mts.rs \
  '} else if sync(4, 192) {' '} else if sync(4, 188) {' "$META"
run_mutation "MTS: signo de zona ignorado" $T/mts.rs \
  'Some(if tz & 0x20 != 0 { -minutes } else { minutes })' 'Some(minutes)' "$META"
run_mutation "MTS: payload cortado al cruzar paquetes" $T/mts.rs \
  'let payload = &s[start..];' 'let payload = &s[start..187];' "$META"
run_mutation "RAF: ancho y alto invertidos" $T/raf.rs \
  'meta.width = Some(ww as u32);' 'meta.width = Some(hh as u32);' "$META"
run_mutation "Detección: CR2 no reconocido por su firma" $T/detect.rs \
  'if h.get(8..10) == Some(b"CR") ||' 'if false ||' "$META"
run_mutation "Detección: AVIF con marca mif1 tomado como HEIF" $T/detect.rs \
  'if has(&[b"avif", b"avis"]) {' 'if false {' "$META"
run_mutation "XML de Sony: busca cualquier elemento" $T/sony_xml.rs \
  'let tag = find(s.as_bytes(), b"<CreationDate")?;' 'let tag = find(s.as_bytes(), b"<")?;' "$META"
run_mutation "MTS: campo de adaptación no se salta" $T/mts.rs \
  'start += 1 + s[4] as usize;' 'start += 0;' "$META"
