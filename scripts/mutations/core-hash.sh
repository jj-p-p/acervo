# Mutaciones de crates/acervo-core/src/hash.rs
run_mutation "files_equal ignora la diferencia de contenido" crates/acervo-core/src/hash.rs \
  'if na != nb || ba[..na] != bb[..nb] {' 'if na != nb {' "$CORE"
run_mutation "files_equal ignora el tamaño" crates/acervo-core/src/hash.rs \
  'if fa.metadata()?.len() != fb.metadata()?.len() {
        return Ok(false);
    }' '' "$CORE"
run_mutation "hash_reader descarta el último bloque" crates/acervo-core/src/hash.rs \
  'hasher.update(&buf[..n]);' 'if n == BUF { hasher.update(&buf[..n]); }' "$CORE"
