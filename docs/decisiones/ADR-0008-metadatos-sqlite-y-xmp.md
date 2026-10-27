# ADR-0008: metadatos en SQLite y archivo XMP pareja

Estado: aceptada. Fecha: 2026-10-27.

## Contexto

El usuario quiere agregar metadatos (etiquetas, personas, etc.) para ordenar y filtrar, y
prefiere no tocar los RAW: "hacerle una pareja".

## Decisión

- **Fuente de verdad**: `<Biblioteca>/.acervo/acervo.db` (SQLite, WAL). Viaja con la
  biblioteca si se mueve a otro disco.
- **Pareja XMP**: cuando el usuario cambia metadatos de un ítem se escribe `<raíz>.xmp` junto
  al archivo, con `xmp:Rating`, `dc:description`, `dc:subject` (etiquetas),
  `Iptc4xmpExt:PersonInImage` (personas), `exif:DateTimeOriginal` (si se ajustó la fecha) y,
  si hay lugar, `photoshop:City` y `photoshop:Country`. Lightroom, darktable y digiKam lo
  leen. Se escribe de forma atómica (temporal y reemplazo del XMP propio).
- **XMP ajeno**: si el `.xmp` existente no lo escribió Acervo (no lleva
  `acervo:Owner="Acervo"`), **no se toca**; Acervo escribe en `<raíz>.acervo.xmp`. Así no se
  pierden ajustes de revelado de Lightroom.
- **Nunca se escribe dentro** de un archivo de foto o video, de ningún formato.
- Si la base se pierde, los `.xmp` permiten reconstruir etiquetas, calificación, descripción y
  personas (función de reconstrucción en Ajustes).
