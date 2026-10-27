# ADR-0011: geocodificación inversa sin conexión

Estado: aceptada. Fecha: 2026-10-27.

## Decisión

- Datos: GeoNames `cities15000` (ciudades de más de 15 000 habitantes, CC BY 4.0) reducidos a
  nombre, región, país, latitud y longitud, y nombres de países en español de Unicode CLDR
  (licencia Unicode). Se versionan ya procesados en `resources/geo/` con su atribución y se
  incluyen en el instalador.
- Búsqueda: rejilla de 1° con búsqueda en anillos y distancia haversine. Se asigna la ciudad
  más cercana si está a menos de 50 km; si no, solo el país de la ciudad más cercana dentro de
  300 km; si no, nada.
- Nada sale a internet.
