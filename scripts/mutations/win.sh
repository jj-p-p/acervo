# Mutaciones de crates/acervo-win (operaciones de archivo, imagen, video, zona horaria, WinML).
# (MOVEFILE_COPY_ALLOWED agregado no se puede detectar sin escribir en otro disco, y las
# pruebas solo escriben en carpetas temporales: se cubre en la verificación manual.)
run_mutation "copia que reemplaza el destino" crates/acervo-win/src/fs.rs \
  '                COPY_FILE_FAIL_IF_EXISTS,' \
  '                windows::Win32::Storage::FileSystem::COPY_FILE_FLAGS(0),' "$WIN"
run_mutation "renombre que reemplaza el destino" crates/acervo-win/src/fs.rs \
  '                MOVEFILE_WRITE_THROUGH,
            )' \
  '                MOVEFILE_WRITE_THROUGH | windows::Win32::Storage::FileSystem::MOVEFILE_REPLACE_EXISTING,
            )' "$WIN"
run_mutation "remove_file acepta carpetas" crates/acervo-win/src/fs.rs \
  'if !meta.file_type().is_file() ||' 'if false ||' "$WIN"
run_mutation "remove_file acepta enlaces" crates/acervo-win/src/fs.rs \
  'meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0' 'false' "$WIN"
run_mutation "mismo volumen siempre verdadero" crates/acervo-win/src/fs.rs \
  'Ok(volume_id(a)? == volume_id(b)?)' 'Ok(volume_id(a).is_ok() && volume_id(b).is_ok())' "$WIN"
run_mutation "DIB leído de abajo hacia arriba" crates/acervo-win/src/shell.rs \
  'biHeight: -(h as i32),' 'biHeight: h as i32,' "$WIN"
run_mutation "BGRA del Shell sin invertir canales" crates/acervo-win/src/shell.rs \
  'data.extend_from_slice(&[px[2], px[1], px[0]]);' 'data.extend_from_slice(&[px[0], px[1], px[2]]);' "$WIN"
run_mutation "BGR de WIC sin invertir canales" crates/acervo-win/src/wic.rs \
  'data.extend_from_slice(&[p[2], p[1], p[0]]);' 'data.extend_from_slice(&[p[0], p[1], p[2]]);' "$WIN"
run_mutation "orientación 6 girada al revés" crates/acervo-win/src/orient.rs \
  '6 => (h - 1 - y, x),' '6 => (y, w - 1 - x),' "$WIN"
run_mutation "orientación ignorada" crates/acervo-win/src/platform.rs \
  'let o = meta_orientation.unwrap_or(d.orientation);' 'let o = meta_orientation.unwrap_or(1);' "$WIN"
run_mutation "ya girada invertido" crates/acervo-win/src/orient.rs \
  '    (dw > dh) != (decoded.0 > decoded.1)' '    (dw > dh) == (decoded.0 > decoded.1)' "$WIN"
run_mutation "sin mantener vivo el MTA" crates/acervo-win/src/util.rs \
  'let _ = unsafe { CoIncrementMTAUsage() };' '' "$WIN"
run_mutation "zona horaria ignorada" crates/acervo-win/src/tz.rs \
  '        to_dt(&local)' '        DateTime::from_unix(unix)' "$WIN"
run_mutation "salida de SFace equivocada" crates/acervo-win/src/ml.rs \
  '&["fc1"]' '&["fc0"]' "$WIN"
