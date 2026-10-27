//! Geocodificación inversa sin conexión (ADR-0011).
//!
//! Los datos vienen de `resources/geo/` (GeoNames `cities15000` y nombres de países en español
//! de CLDR, generados con `scripts/build-geo.py`). Las ciudades se indexan en una rejilla de 1°
//! y la búsqueda recorre solo las celdas que pueden contener una ciudad a menos de
//! [`COUNTRY_RADIUS_KM`], considerando el antimeridiano y el estrechamiento de los meridianos
//! hacia los polos.

use std::collections::HashMap;

/// Radio medio de la Tierra (IUGG), en km.
const EARTH_RADIUS_KM: f64 = 6371.0088;
/// Hasta esta distancia se asigna la ciudad más cercana.
pub const CITY_RADIUS_KM: f64 = 50.0;
/// Hasta esta distancia se asigna al menos el país de la ciudad más cercana.
pub const COUNTRY_RADIUS_KM: f64 = 300.0;
/// Kilómetros por grado de latitud (cota inferior, un poco por debajo del valor real).
const KM_PER_DEG_LAT: f64 = 110.5;

#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    /// `None` si la ciudad más cercana está a más de [`CITY_RADIUS_KM`].
    pub city: Option<String>,
    pub region: Option<String>,
    /// ISO 3166-1 alfa-2.
    pub country_code: String,
    /// Nombre del país en español (o el código si no hay traducción).
    pub country: String,
    /// Distancia a la ciudad más cercana.
    pub distance_km: f64,
}

#[derive(Clone, Debug)]
struct City {
    name: String,
    region: String,
    country_code: String,
    lat: f64,
    lon: f64,
}

#[derive(Clone, Debug)]
pub struct GeoIndex {
    cities: Vec<City>,
    grid: HashMap<(i32, i32), Vec<u32>>,
    countries: HashMap<String, String>,
}

/// Celda de la rejilla de una coordenada válida. La longitud 180 cae en la celda -180.
fn cell_of(lat: f64, lon: f64) -> (i32, i32) {
    let lat_cell = (lat.floor() as i32).clamp(-90, 89);
    (lat_cell, wrap_lon_cell(lon.floor() as i32))
}

/// Lleva un índice de celda de longitud a [-180, 179].
fn wrap_lon_cell(c: i32) -> i32 {
    (c + 180).rem_euclid(360) - 180
}

/// Los rangos cerrados también rechazan NaN e infinitos.
fn valid_coords(lat: f64, lon: f64) -> bool {
    (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon)
}

/// Distancia de círculo máximo entre dos puntos, en km.
pub fn haversine_km(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let dp = (lat2 - lat1).to_radians();
    let dl = (lon2 - lon1).to_radians();
    let a = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_KM * a.sqrt().min(1.0).asin()
}

impl GeoIndex {
    /// Carga los TSV de `resources/geo/`: `cities` con `nombre\tregión\tpaís\tlat\tlon` y
    /// `countries` con `código\tnombre`. Las líneas vacías se ignoran; una línea mal formada es
    /// un error con su número.
    pub fn from_tsv(cities: &str, countries: &str) -> Result<Self, String> {
        let mut country_names = HashMap::new();
        for (i, line) in countries.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let (code, name) = line
                .split_once('\t')
                .ok_or_else(|| format!("countries línea {}: falta el tabulador", i + 1))?;
            country_names.insert(code.trim().to_string(), name.trim().to_string());
        }

        let mut list = Vec::new();
        let mut grid: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
        for (i, line) in cities.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() != 5 {
                return Err(format!("cities línea {}: se esperaban 5 campos", i + 1));
            }
            let lat: f64 = f[3]
                .trim()
                .parse()
                .map_err(|_| format!("cities línea {}: latitud inválida", i + 1))?;
            let lon: f64 = f[4]
                .trim()
                .parse()
                .map_err(|_| format!("cities línea {}: longitud inválida", i + 1))?;
            if !valid_coords(lat, lon) || f[2].trim().is_empty() {
                return Err(format!("cities línea {}: coordenadas o país fuera de rango", i + 1));
            }
            let id = u32::try_from(list.len()).map_err(|_| "demasiadas ciudades".to_string())?;
            grid.entry(cell_of(lat, lon)).or_default().push(id);
            list.push(City {
                name: f[0].trim().to_string(),
                region: f[1].trim().to_string(),
                country_code: f[2].trim().to_string(),
                lat,
                lon,
            });
        }
        Ok(Self { cities: list, grid, countries: country_names })
    }

    pub fn len(&self) -> usize {
        self.cities.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cities.is_empty()
    }

    /// Lugar de una coordenada GPS. `None` si la coordenada no es válida, si es exactamente
    /// (0, 0) (GPS vacío que escriben algunas cámaras) o si no hay ciudad a menos de
    /// [`COUNTRY_RADIUS_KM`].
    pub fn nearest(&self, lat: f64, lon: f64) -> Option<Place> {
        if !valid_coords(lat, lon) || (lat == 0.0 && lon == 0.0) {
            return None;
        }
        let (best, dist) = self.nearest_city(lat, lon)?;
        if dist > COUNTRY_RADIUS_KM {
            return None;
        }
        let c = &self.cities[best];
        let country = self
            .countries
            .get(&c.country_code)
            .cloned()
            .unwrap_or_else(|| c.country_code.clone());
        let near = dist <= CITY_RADIUS_KM;
        Some(Place {
            city: near.then(|| c.name.clone()),
            region: (near && !c.region.is_empty()).then(|| c.region.clone()),
            country_code: c.country_code.clone(),
            country,
            distance_km: dist,
        })
    }

    /// Ciudad más cercana entre las celdas que pueden estar a menos de `COUNTRY_RADIUS_KM`.
    fn nearest_city(&self, lat: f64, lon: f64) -> Option<(usize, f64)> {
        let dlat = (COUNTRY_RADIUS_KM / KM_PER_DEG_LAT).ceil() as i32 + 1;
        let (clat, clon) = cell_of(lat, lon);
        let lat_lo = (clat - dlat).max(-90);
        let lat_hi = (clat + dlat).min(89);
        // El paralelo más cercano al polo dentro de la ventana manda: ahí un grado de
        // longitud mide menos y hay que abrir más la ventana.
        let max_abs_lat = (lat_lo.abs().max((lat_hi + 1).abs()) as f64).min(90.0);
        let km_per_deg_lon = KM_PER_DEG_LAT * max_abs_lat.to_radians().cos();
        let dlon = if km_per_deg_lon <= COUNTRY_RADIUS_KM / 179.0 {
            180
        } else {
            ((COUNTRY_RADIUS_KM / km_per_deg_lon).ceil() as i32 + 1).min(180)
        };
        // Con dlon = 180 se recorren las 360 celdas; si no, las 2*dlon+1 alrededor.
        let (from, to) = if dlon >= 180 { (-180, 179) } else { (clon - dlon, clon + dlon) };

        let mut best: Option<(usize, f64)> = None;
        for la in lat_lo..=lat_hi {
            for lo in from..=to {
                let Some(ids) = self.grid.get(&(la, wrap_lon_cell(lo))) else {
                    continue;
                };
                for &id in ids {
                    let c = &self.cities[id as usize];
                    let d = haversine_km(lat, lon, c.lat, c.lon);
                    if best.is_none_or(|(_, bd)| d < bd) {
                        best = Some((id as usize, d));
                    }
                }
            }
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COUNTRIES: &str =
        "CL\tChile\nES\tEspaña\nJP\tJapón\nNZ\tNueva Zelanda\nFJ\tFiyi\nAR\tArgentina\nNO\tNoruega\n";
    const CITIES: &str = "\
Santiago\tSantiago Metropolitan\tCL\t-33.4569\t-70.6483
Valparaíso\tValparaíso\tCL\t-33.0393\t-71.6273
Madrid\tMadrid\tES\t40.4165\t-3.7026
Tokio\tTokyo\tJP\t35.6895\t139.6917
Auckland\tAuckland\tNZ\t-36.8485\t174.7633
Labasa\tNorthern\tFJ\t-16.4167\t179.3833
Ushuaia\tTierra del Fuego\tAR\t-54.8000\t-68.3000
Longyearbyen\t\tNO\t78.2232\t15.6267
";

    fn idx() -> GeoIndex {
        GeoIndex::from_tsv(CITIES, COUNTRIES).unwrap()
    }

    #[test]
    fn city_inside_radius() {
        let p = idx().nearest(-33.44, -70.65).unwrap();
        assert_eq!(p.city.as_deref(), Some("Santiago"));
        assert_eq!(p.region.as_deref(), Some("Santiago Metropolitan"));
        assert_eq!(p.country, "Chile");
        assert_eq!(p.country_code, "CL");
        assert!(p.distance_km < 3.0, "{}", p.distance_km);
    }

    #[test]
    fn picks_nearest_not_first_in_cell() {
        // Desde Viña del Mar, Valparaíso (celda vecina) es más cercana que Santiago.
        let p = idx().nearest(-33.02, -71.55).unwrap();
        assert_eq!(p.city.as_deref(), Some("Valparaíso"));
    }

    #[test]
    fn country_only_between_radii() {
        // ~100 km al norte de Madrid: país sí, ciudad no.
        let p = idx().nearest(41.32, -3.70).unwrap();
        assert_eq!(p.city, None);
        assert_eq!(p.region, None);
        assert_eq!(p.country, "España");
        assert!(p.distance_km > CITY_RADIUS_KM && p.distance_km < COUNTRY_RADIUS_KM);
    }

    #[test]
    fn city_in_search_window_but_beyond_country_radius() {
        // ~480 km al sur de Madrid: dentro de la ventana de celdas, fuera de los 300 km.
        assert_eq!(idx().nearest(36.1, -3.70), None);
    }

    #[test]
    fn nothing_in_open_ocean() {
        assert_eq!(idx().nearest(-30.0, -120.0), None);
    }

    #[test]
    fn crosses_the_antimeridian() {
        // Al otro lado del antimeridiano (lon -179.9), Labasa (179.38) está a ~80 km.
        let p = idx().nearest(-16.42, -179.9).unwrap();
        assert_eq!(p.country, "Fiyi");
        assert!(p.distance_km < 150.0, "{}", p.distance_km);
        // Longitud exactamente 180 es válida.
        assert!(idx().nearest(-16.42, 180.0).is_some());
    }

    #[test]
    fn auckland_and_tokyo() {
        assert_eq!(idx().nearest(-36.85, 174.76).unwrap().city.as_deref(), Some("Auckland"));
        assert_eq!(idx().nearest(35.68, 139.76).unwrap().city.as_deref(), Some("Tokio"));
    }

    #[test]
    fn ushuaia_far_south() {
        assert_eq!(idx().nearest(-54.81, -68.32).unwrap().city.as_deref(), Some("Ushuaia"));
    }

    #[test]
    fn near_pole_widens_longitude_window() {
        // A 78° un grado de longitud mide ~23 km: la ciudad está a 4 celdas de longitud.
        let p = idx().nearest(78.3, 19.6).unwrap();
        assert_eq!(p.country, "Noruega");
        assert_eq!(p.city, None, "a ~90 km no se asigna la ciudad");
        let p = idx().nearest(78.3, 23.5).unwrap();
        assert_eq!(p.country, "Noruega", "a ~180 km y 8 celdas de longitud");
        let p = idx().nearest(78.22, 15.63).unwrap();
        assert_eq!(p.city.as_deref(), Some("Longyearbyen"));
        assert_eq!(p.region, None, "región vacía no se informa");
        // En el polo mismo no debe haber pánico.
        assert_eq!(idx().nearest(90.0, 0.0), None);
    }

    #[test]
    fn rejects_invalid_and_null_island() {
        let i = idx();
        assert_eq!(i.nearest(f64::NAN, 1.0), None);
        assert_eq!(i.nearest(1.0, f64::INFINITY), None);
        assert_eq!(i.nearest(91.0, 0.0), None);
        assert_eq!(i.nearest(0.0, 181.0), None);
        assert_eq!(i.nearest(0.0, 0.0), None);
    }

    #[test]
    fn null_island_rule_needs_both_zero() {
        // Una ciudad en el ecuador o en Greenwich sí se resuelve.
        let i = GeoIndex::from_tsv("Eq\t\tZZ\t0.0\t0.1\n", "").unwrap();
        assert!(i.nearest(0.0, 0.1).is_some());
        // Aunque haya una ciudad a 11 km, (0, 0) es GPS vacío.
        assert_eq!(i.nearest(0.0, 0.0), None);
    }

    #[test]
    fn unknown_country_falls_back_to_code() {
        let i = GeoIndex::from_tsv("X\t\tZZ\t10.0\t10.0\n", "").unwrap();
        assert_eq!(i.nearest(10.0, 10.0).unwrap().country, "ZZ");
    }

    #[test]
    fn malformed_lines_are_errors() {
        assert!(GeoIndex::from_tsv("a\tb\tCL\t1.0\n", "").unwrap_err().contains("línea 1"));
        assert!(GeoIndex::from_tsv("a\tb\tCL\tx\t1.0\n", "").is_err());
        assert!(GeoIndex::from_tsv("a\tb\tCL\t95\t1.0\n", "").is_err());
        assert!(GeoIndex::from_tsv("", "CL Chile\n").is_err());
        assert!(GeoIndex::from_tsv("\n\n", "\n").unwrap().is_empty());
    }

    #[test]
    fn haversine_known_distance() {
        // Santiago-Madrid ≈ 10 700 km.
        let d = haversine_km(-33.4569, -70.6483, 40.4165, -3.7026);
        assert!((d - 10_700.0).abs() < 100.0, "{d}");
        assert_eq!(haversine_km(10.0, 10.0, 10.0, 10.0), 0.0);
    }

    #[test]
    fn real_data_files_load_and_resolve() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resources/geo");
        let cities = std::fs::read_to_string(dir.join("cities.tsv")).unwrap();
        let countries = std::fs::read_to_string(dir.join("countries-es.tsv")).unwrap();
        let i = GeoIndex::from_tsv(&cities, &countries).unwrap();
        assert!(i.len() > 20_000);
        let p = i.nearest(-33.4372, -70.6506).unwrap();
        assert_eq!(p.country, "Chile");
        assert!(p.city.is_some());
        let p = i.nearest(40.4168, -3.7038).unwrap();
        assert_eq!(p.city.as_deref(), Some("Madrid"));
        assert_eq!(p.country, "España");
        assert_eq!(i.nearest(35.6762, 139.6503).unwrap().country, "Japón");
    }
}
