# ADR-0003: estructura de la biblioteca y nombres

Estado: aceptada. Fecha: 2026-10-27.

## Contexto

El usuario pidió nombres por fecha y hora `AAAA/MM/DD hh:mm`. Windows no permite `/` ni `:`
en nombres de archivo. Eligió carpetas mensuales y pidió considerar que dos fotos del mismo
segundo pueden ser distintas (otra cámara). Los videos de la a6000 se llaman `00001.MTS`,
`00002.MTS` y chocan entre tarjetas.

## Decisión

- Ruta: `AAAA/MM/AAAA-MM-DD hh.mm.ss.ext`. Los segundos van siempre.
- Colisión: si la raíz `AAAA-MM-DD hh.mm.ss` ya está tomada en la carpeta (por la biblioteca
  existente o por otro archivo del mismo lote) se agrega `_2`, `_3`… El reparto es
  determinista: subsegundo EXIF, cámara (marca, modelo, serie) y ruta original.
- La unicidad es por raíz, no por nombre completo: así `foto.arw` y su `foto.xmp` nunca
  quedan ambiguos con otra foto `foto.jpg` del mismo segundo. La comparación de raíces no
  distingue mayúsculas (NTFS tampoco).
- Extensión en minúsculas, normalizando `.jpeg/.jpe/.jfif → .jpg` y `.tif → .tiff`.
- Los compañeros (`C0001M01.XML` de Sony, `.THM`, `.AAE`, `.xmp` previos, `.SRT`, video de
  Live Photo) toman la raíz de su medio principal y conservan su extensión en minúsculas.
- Capturas de pantalla (nombre `Screenshot`, `Captura de pantalla`, `Screen Shot`, o
  `UserComment = Screenshot`): `Capturas/AAAA/MM/`.
- Sin fecha confiable: `Sin fecha/<nombre original>` (con sufijo si choca).
- El nombre del video nunca depende de su número (`00001`): solo de la fecha de grabación.

## Consecuencias

- Los nombres ordenan cronológicamente en el Explorador.
- Cambiar la fecha de un ítem (ajuste de fecha, ADR-0006) implica renombrarlo con sus
  compañeros y su `.xmp`.
