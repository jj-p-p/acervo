# Rendimiento: dónde se fueron las horas de la corrida completa (octubre de 2026)

Análisis de la corrida real del usuario con los registros de actividad
(`%LOCALAPPDATA%\com.kakas.acervo\registros`), una copia de solo lectura de la base de la
biblioteca y la caché del análisis. Ninguna medición se hizo sobre las carpetas del usuario
ni sobre `F:\Acervo`. Las decisiones están en
[ADR-0023](decisiones/ADR-0023-rendimiento.md).

## La corrida

| Tramo | Inicio | Fin | Duración |
|---|---|---|---|
| Análisis (13 carpetas en E, F, G y H; biblioteca en F) | 28-oct 11:33 | 28-oct 15:31 | 3 h 58 min |
| Revisión del plan por el usuario (no es tiempo de Acervo) | 15:31 | 29-oct 02:17 | — |
| Importación en modo mover | 29-oct 02:17 | 29-oct 15:33 | 13 h 15 min |

Equipo: 32 GB de RAM, 20 hilos. Biblioteca en un WD Red Plus de 4 TB (WD40EFZZ, 5400 rpm);
orígenes en discos de 2,5" de 1 TB a 5400 rpm (Toshiba MQ04ABF100, Seagate ST1000LM035, WD
WD10JPVX). C y D son NVMe y no participaron en esta corrida.

**Importante:** las dos corridas usaron código anterior a varias mejoras ya integradas en
`main`. El análisis ya leía cada disco una vez con su propio lector y la caché (ADR-0017),
pero comparaba los duplicados de a uno. La importación empezó a las 02:17 y la importación en
paralelo (ADR-0018) se integró a las 02:49: corrió de a un archivo, con `CopyFileExW`, relectura
con caché, relectura sin caché y comparación byte a byte por separado, y releyendo cada
renombre en el mismo volumen (lo que corrigió ADR-0019).

## Análisis: 3 h 58 min

| Etapa | Duración | Qué la limita |
|---|---|---|
| Escaneo de 141 517 archivos | 1 min | metadatos del sistema de archivos |
| Caché | 41 376 archivos sin releer | — |
| Lectura de 71 165 archivos (1,6 TB) | 2 h 0 min | el disco E |
| Comparación byte a byte de 39 752 copias idénticas | 1 h 57 min | lectura de discos, de a una comparación |
| Fotos parecidas (10 157 grupos) | 9 s | CPU |

Lectura por disco (cada disco con su lector, en paralelo):

| Disco | Archivos | Datos | Tiempo | Ritmo |
|---|---|---|---|---|
| E (2,5") | 20 282 | 640 GB (491 GB son MP4 grabados de juegos) | 1 h 59 min | 89 MB/s, 2,8 arch/s |
| F (biblioteca, 3,5") | 39 713 | 749 GB (501 GB de ARW) | 1 h 14 min | 167 MB/s, 8,9 arch/s |
| H (2,5") | 11 170 | 234 GB | 35 min | 110 MB/s, 5,2 arch/s |

La lectura del análisis ya está en el límite físico: cada byte se lee una vez, de corrido, y el
disco más lento (E, 640 GB a 89 MB/s) marca las dos horas. Una segunda corrida sobre las mismas
carpetas sale de la caché.

La comparación byte a byte releyó 846 GB (el representante de cada grupo se relee por cada
copia: 1023 GB contando eso; por disco, E 323 GB, H 289 GB, F 274 GB, G 137 GB). Se hizo de a un
par y con bloques de 1 MiB alternando entre los dos archivos: 120 MB/s en total. De esos pares,
25 331 (363 GB) tienen las dos copias en discos distintos y 14 421 (149 GB) en el mismo disco.

## Importación: 13 h 15 min

60 738 archivos, 1,6 TB. Tiempo atribuido a cada línea del registro (las líneas tienen
resolución de un segundo y la corrida era de a un archivo, así que la diferencia entre líneas
es el tiempo de cada paso):

| Origen → biblioteca | Paso | Archivos | Datos | Horas | arch/s | MB/s |
|---|---|---|---|---|---|---|
| F → F | renombre + relectura completa | 36 114 | 837 GB | 3,28 | 3,06 | 71 |
| E → F | copia + relectura con caché | 5 732 | 441 GB | 2,29 | 0,69 | 54 |
| E → F | relectura sin caché + comparación + eliminar origen | 5 731 | 441 GB | 2,21 | 0,72 | 55 |
| H → F | copia + relectura con caché | 12 803 | 302 GB | 2,38 | 1,50 | 35 |
| H → F | verificación + eliminar origen | 12 803 | 302 GB | 2,26 | 1,58 | 37 |
| G → F | copia + relectura con caché | 6 087 | 21 GB | 0,41 | 4,11 | 14 |
| G → F | verificación + eliminar origen | 6 087 | 21 GB | 0,41 | 4,08 | 14 |

Por tipo y tamaño (copias entre volúmenes, solo el paso de copia):

| Tipo | Tamaño | Archivos | Datos | Horas | s/archivo | MB/s |
|---|---|---|---|---|---|---|
| video | 1 GB o más | 101 | 442 GB | 2,07 | 73,6 | 60 |
| video | 100 MB a 1 GB | 569 | 123 GB | 0,79 | 5,0 | 44 |
| RAW | 10 a 100 MB | 4 551 | 112 GB | 0,78 | 0,62 | 40 |
| imagen | 1 a 10 MB | 10 744 | 38 GB | 0,77 | 0,26 | 14 |
| imagen | menos de 1 MB | 6 990 | 2 GB | 0,33 | 0,17 | 2 |

Lo que muestran los números:

- **No hubo atascos.** Las 78 pausas de más de un minuto entre líneas (3,2 h en total) son
  todas videos grandes de `E:\RESP\CLIPS` (hasta 35 GB cada uno): cada uno tardó lo mismo en la
  copia que en la verificación, unos 60 MB/s en cada una.
- **Los videos grandes son la mitad de los bytes.** 101 archivos de 1 GB o más son 442 de los
  764 GB copiados entre volúmenes. Ninguno cabe en la caché del sistema, así que la relectura
  "con caché" de la copia volvía a leer el disco F entero, y la verificación leía primero un
  bloque de F y después uno de E, sin solaparlos: F y E trabajaban por turnos.
- **Las fotos chicas pagan un costo fijo por archivo.** En G y H, 0,25 s por archivo en cada
  paso, cuando los datos solos tardan 0,03 a 0,05 s. Ese costo son las esperas al disco:
  sincronizaciones de datos y carpetas (`FlushFileBuffers`), renombres con escritura directa y
  cada transacción del diario (SQLite en WAL con `synchronous=FULL`: cada cierre espera al disco
  F). Con los RAW renombrados en F se mide limpio: 0,34 s por archivo de 25 MB a 106 MB/s
  de lectura deja unos 0,10 s fijos para tres esperas, unos 33 ms cada una.
- **El trabajador de caras corría a la vez.** La base muestra 60 567 ítems con caras
  procesadas y 22 547 caras: el trabajador en segundo plano leía fotos y videos de F y escribía
  en su base mientras la importación copiaba y verificaba en ese mismo disco.

## Cuánto tardaría hoy (`main` antes de esta pista)

Modelo, no medición: el disco F rinde unos 110 MB/s en lectura y escritura secuencial con el
uso real (lo medido en la corrida), los de 2,5" unos 90 a 100 MB/s, y cada espera al disco F
unos 33 ms.

| Parte | Corrida real | `main` (estimado) | Esta pista (estimado) |
|---|---|---|---|
| F → F, 36 114 renombres | 3,3 h | 1,0 h (3 esperas por archivo) | 0,7 h (2 esperas) |
| Copias entre volúmenes, escritura en F (764 GB) | — | 2,4 h | 2,4 h |
| Relectura con caché de videos grandes (442 GB) | — | 1,1 h | 0 |
| Verificación de videos grandes (442 GB, F y E) | — | 2,4 h (por turnos, 52 MB/s) | 1,2 h (a la vez) |
| Verificación del resto (322 GB, original en caché) | — | 0,8 h | 0,8 h |
| Esperas por archivo en las copias (24 622) | — | 1,8 h (8 por archivo) | 1,6 h (7) |
| **Importación** | **13,2 h** | **unas 9,5 h** | **unas 6,7 h** |
| Análisis: lectura | 2,0 h | 2,0 h | 2,0 h |
| Análisis: comparación de copias | 1,96 h | 1,1 a 1,5 h (8 hilos, bloques de 1 MiB) | cerca de 1,0 h |

Los hilos de ADR-0018 solapan el trabajo de discos distintos, pero aquí casi todo pasa por F
(escribir, releer y el diario), así que el modelo suma los tiempos de F.

## Mediciones en esta máquina (SSD y caché del sistema)

`cargo test --release -p acervo-core --test bench_io -- --ignored --nocapture --test-threads 1`,
en carpetas temporales de C (NVMe). En un SSD con caché no aparecen las esperas de un disco
mecánico; sirve para comparar versiones del código. Medianas de 3 corridas, alternando la
versión base y la nueva (la máquina tiene bastante ruido: hasta 30 % entre corridas).

| Medición | Base (`main`) | Esta pista |
|---|---|---|
| Transacción del diario que espera al disco / sin espera (`relaxed_tx`) | 1,52 ms | 0,04 ms |
| Renombre en el mismo volumen, 2000 × 16 KiB, por archivo | 3,2 / 3,2 / 3,6 / 4,2 ms | 2,5 / 2,0 / 2,6 / 1,9 ms |
| Verificación sin caché contra el original, 4 × 256 MiB | 0,63 / 1,00 / 0,63 s | 0,56 / 0,76 s |
| Comparación byte a byte, 4 × 256 MiB (en caché) | 0,30 / 0,38 s | 0,38 / 0,41 s |
| Mover entre volúmenes, 6 × 160 MiB | 6,6 / 10,1 / 4,9 / 5,4 s | 5,9 / 5,5 / 6,7 / 5,4 s |
| Mover entre volúmenes, 800 × 256 KiB, por archivo | 23 / 20 / 15 / 10 ms | 19 / 13 / 23 / 13 ms |

Lectura: el ahorro de una espera por archivo se ve claro (renombres un 35 % más rápidos aun
en NVMe, donde una espera cuesta 1,5 ms y no 33). Lo que ganan los videos grandes (una pasada
menos por el disco de la biblioteca y lecturas de dos discos a la vez) no aparece en un SSD
con todo en caché: ahí el disco no es el límite y el original nunca se lee del disco. Las
copias de fotos chicas quedan dentro del ruido de esta máquina. Lo que sí se comprueba en las
pruebas (`exec_rendimiento.rs`) es el recuento: al mover entre volúmenes, la copia se relee
una sola vez (la verificación sin caché antes de quitar el origen) en lugar de dos.

## Lo que queda limitado por la física de los discos

- **Leer todo una vez en el análisis** (2 h en esta corrida, marcadas por E a 89 MB/s): el
  BLAKE3 de cada archivo necesita todos sus bytes. La caché evita repetirlo.
- **Escribir cada byte en F y releerlo del disco** antes de quitar un original: 764 GB dos
  veces son unas 3,9 h a 110 MB/s. Es la garantía de ADR-0007 y no se toca.
- **Releer el original para compararlo byte a byte**: en otro disco, ahora en paralelo con la
  relectura de la copia; en los archivos chicos sale de la caché.
- **Una espera al disco por cada paso que debe sobrevivir a un corte** (diario pendiente, datos
  de la copia, nombre final, registro de la eliminación antes de eliminar): unas 6 a 7 por
  archivo copiado. Agruparlas en lotes es la siguiente mejora posible (ver ADR-0023).
