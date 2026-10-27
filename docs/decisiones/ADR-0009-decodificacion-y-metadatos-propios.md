# ADR-0009: decodificación con WIC/Shell y lector de metadatos propio

Estado: aceptada. Fecha: 2026-10-27.

## Contexto

Hay que leer metadatos de "todos los formatos posibles" (JPG, PNG, HEIC, RAW de todas las
marcas, MP4, MOV, MTS…) y generar miniaturas, incluidas las de RAW y video.

## Decisión

- **Metadatos**: lector propio (`acervo-meta`), sin dependencias, que detecta el formato por
  firma. Cubre TIFF/EXIF (incluye ARW, SR2, CR2, NEF, NRW, DNG, ORF, RW2, PEF, SRW, 3FR, IIQ,
  ERF, KDC, DCR, MOS, RWL), JPEG, PNG (`eXIf`), WebP, GIF, BMP, HEIF/HEIC/AVIF y CR3 (ISO-BMFF),
  RAF (encabezado + JPEG interno), MP4/MOV/3GP/M4V, AVCHD (MDPM), AVI (`IDIT`) y el XML de
  Sony. Los formatos sin metadatos legibles (MKV, WMV, MPG, X3F, CRW…) se importan igual, con
  la fecha del nombre o en `Sin fecha/`. Política del usuario: replicar antes que depender en
  el núcleo; `kamadak-exif` no cubre CR3, MP4 ni MTS.
- **Imágenes**: WIC (Windows Imaging Component). Decodifica JPEG, PNG, GIF, BMP, TIFF, WebP,
  HEIF y RAW con las extensiones de Microsoft (instaladas en la máquina del usuario: Raw Image
  Extension 2.5, HEIF 1.2, WebP 1.2), escala con el escalador nativo y codifica JPEG. Si WIC
  no puede con un RAW, se usa la vista previa JPEG incrustada que encontró `acervo-meta`.
- **Video**: miniatura con `IShellItemImageFactory` (Media Foundation). La reproducción en el
  visor usa el `<video>` de WebView2 para MP4/MOV/WebM; lo que no se pueda reproducir (MTS,
  AVI) se abre con la aplicación del sistema.
- Sin crate `image`, sin libraw, sin ffmpeg.

## Consecuencias

- Si falta una extensión de códec en otra máquina, las miniaturas de ese formato caen a la
  vista previa incrustada o a un ícono.
