# Mutaciones de crates/acervo-core/src/hash.rs
# (El chequeo previo de tamaño en files_equal es solo un atajo: mutarlo es equivalente.)
run_mutation "files_equal ignora la diferencia de contenido" crates/acervo-core/src/hash.rs \
  'if na != nb || ba[..na] != bb[..nb] {' 'if na != nb {' "$CORE"
run_mutation "files_equal compara solo largos de bloque" crates/acervo-core/src/hash.rs \
  'if na != nb || ba[..na] != bb[..nb] {' 'if ba[..na] != bb[..nb] && na == 0 {' "$CORE"
run_mutation "hash_reader descarta el último bloque" crates/acervo-core/src/hash.rs \
  'hasher.update(&buf[..n]);' 'if n == BUF { hasher.update(&buf[..n]); }' "$CORE"
