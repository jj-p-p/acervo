# Mutaciones de crates/acervo-core/src/geo.rs
run_mutation "radio de ciudad ignorado" crates/acervo-core/src/geo.rs \
  'let near = dist <= CITY_RADIUS_KM;' 'let near = true;' "$CORE"
run_mutation "radio de país ignorado" crates/acervo-core/src/geo.rs \
  'if dist > COUNTRY_RADIUS_KM {
            return None;
        }' '' "$CORE"
run_mutation "antimeridiano sin envolver" crates/acervo-core/src/geo.rs \
  'let Some(ids) = self.grid.get(&(la, wrap_lon_cell(lo))) else {' 'let Some(ids) = self.grid.get(&(la, lo)) else {' "$CORE"
run_mutation "ventana de longitud no se abre hacia el polo" crates/acervo-core/src/geo.rs \
  'let km_per_deg_lon = KM_PER_DEG_LAT * max_abs_lat.to_radians().cos();' 'let km_per_deg_lon = KM_PER_DEG_LAT;' "$CORE"
run_mutation "se queda con la primera ciudad, no la más cercana" crates/acervo-core/src/geo.rs \
  'if best.is_none_or(|(_, bd)| d < bd) {' 'if best.is_none() {' "$CORE"
run_mutation "isla nula aceptada" crates/acervo-core/src/geo.rs \
  'if !valid_coords(lat, lon) || (lat == 0.0 && lon == 0.0) {' 'if !valid_coords(lat, lon) {' "$CORE"
run_mutation "isla nula con o en vez de y" crates/acervo-core/src/geo.rs \
  'if !valid_coords(lat, lon) || (lat == 0.0 && lon == 0.0) {' 'if !valid_coords(lat, lon) || (lat == 0.0 || lon == 0.0) {' "$CORE"
run_mutation "latitud sin validar" crates/acervo-core/src/geo.rs \
  '(-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon)' '(-180.0..=180.0).contains(&lon)' "$CORE"
run_mutation "haversine sin coseno de latitud" crates/acervo-core/src/geo.rs \
  '+ p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);' '+ (dl / 2.0).sin().powi(2);' "$CORE"
run_mutation "región vacía informada" crates/acervo-core/src/geo.rs \
  'region: (near && !c.region.is_empty()).then(|| c.region.clone()),' 'region: near.then(|| c.region.clone()),' "$CORE"
