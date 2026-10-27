# Acervo: visión

Fecha: 2026-10-27.

## Problema

Las fotos y videos de años viven repartidos en muchas carpetas del PC: copias de tarjetas
SD, respaldos del teléfono, descargas de WhatsApp, carpetas "fotos viejas". La misma foto
aparece hasta cuatro veces, a veces con otro nombre. Las fotos de la cámara (Sony a6000)
vienen en pareja RAW (`.ARW`) + JPG, y los videos de la cámara se llaman `00001.MTS`,
`00002.MTS`, así que el nombre no dice nada y choca entre tarjetas.

El objetivo de fondo: dejar de tener ~500 GB de fotos repetidas en cada disco duro y
consolidarlo todo, ordenado y buscable, en una sola biblioteca en un solo disco.

## Qué es Acervo

Una aplicación de escritorio para Windows, local y sin conexión, que:

1. **Ordena** todas las fotos y videos en una biblioteca única con carpetas mensuales y
   nombres por fecha y hora de captura: `AAAA/MM/AAAA-MM-DD hh.mm.ss.ext`.
2. **Elimina duplicados con rigor**: dos archivos son el mismo solo si son idénticos byte a
   byte (mismo tamaño, mismo hash BLAKE3 y comparación byte a byte confirmada). Las
   parecidas (reenviadas por WhatsApp, redimensionadas) se muestran lado a lado y decide
   el usuario; nunca se resuelven solas.
3. **Prioriza el RAW**: cuando hay pareja RAW + JPG de la misma toma, se conserva el RAW y el
   JPG queda fuera de la biblioteca (en cuarentena si se movió).
4. **Agrega metadatos** sin tocar los originales: etiquetas, calificación, descripción,
   personas y lugar. Se guardan en una base SQLite de la biblioteca y en un archivo `.xmp`
   pareja de cada foto, legible por Lightroom, darktable o digiKam.
5. **Reconoce caras** en local (Windows ML, GPU si existe): agrupa caras parecidas, el
   usuario nombra cada grupo y luego filtra por persona.
6. **Libera espacio** en los discos de origen cuando el usuario lo pide, en dos pasos con
   doble verificación byte a byte y confirmación explícita (ADR-0014).
7. **Filtra y busca**: por fecha, tipo (foto, RAW, video), cámara, persona, etiqueta,
   lugar, calificación y texto.

## Principios

- **Nada se borra sin pedirlo.** Solo Liberar espacio elimina, y con doble verificación. El modo por defecto copia: los originales quedan intactos. El modo mover
  lleva todo lo que no entra a la biblioteca a una cuarentena dentro de ella. Cada operación
  queda en un diario que permite deshacer la importación completa.
- **Nunca se escribe dentro de un archivo de foto o video.** Los metadatos nuevos van a la
  base y al `.xmp` pareja. Los RAW quedan bit a bit como salieron de la cámara.
- **Nunca se sobrescribe.** Toda copia o movimiento falla si el destino existe, y toda copia
  se verifica releyendo el destino y comparando el hash antes de darla por buena.
- **Plan antes que acción.** Primero se analiza y se arma un plan que el usuario revisa
  (cuántas se importan, cuáles son duplicadas, qué parejas RAW + JPG hay, cuáles no tienen
  fecha). Solo al confirmar se toca el disco.
- **Local primero.** Nada sale del PC: sin telemetría, sin servicios en la nube. La
  geolocalización inversa usa una tabla de ciudades incluida en el instalador.
- **Liviana.** Tauri + Rust + React sin librerías de componentes. La decodificación de
  imágenes (incluidos RAW y HEIC) y la inferencia usan componentes de Windows (WIC y
  Windows ML), no dependencias.

## Alcance de la versión 1

| Incluido | Fuera (por ahora) |
|---|---|
| Importación en modo copiar o mover, con plan revisable | Edición de imágenes (recorte, revelado) |
| Duplicados exactos y revisión de parecidas | Sincronización con la nube o el teléfono |
| Parejas RAW + JPG, compañeros (XML de Sony, THM, AAE, Live Photos) | Escritura de metadatos dentro de los archivos |
| Fechas desde EXIF, contenedor de video, XML de Sony, nombre de archivo | macOS y Linux |
| Carpeta `Sin fecha/` y carpeta `Capturas/` | Reconocimiento de objetos o escenas |
| Biblioteca con cuadrícula, visor, filtros y búsqueda | |
| Etiquetas, calificación, descripción, favoritos | |
| Personas por reconocimiento facial local | |
| Lugar por GPS con geocodificación inversa sin conexión | |
| Ajuste de fecha (desfase de reloj o fecha manual) que renombra | |
| Historial de importaciones y deshacer | |
| Instaladores NSIS y MSI | |

## Usuario

Una persona con decenas de miles de fotos y videos en un PC con Windows 11, cámara Sony
a6000 (ARW + JPG, AVCHD `.MTS` y XAVC S `.MP4`), teléfonos y WhatsApp. Valora la seguridad
de sus archivos por sobre la velocidad.
