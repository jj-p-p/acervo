# ADR-0023: menos pasadas y menos esperas al disco en la importación y la comparación

Estado: aceptada. Fecha: 2026-10-29. Complementa ADR-0004, ADR-0007, ADR-0018 y ADR-0019.

## Contexto

La corrida completa del usuario (141 517 archivos, 2 TB en cuatro discos mecánicos, biblioteca
en F) tardó 3 h 58 min de análisis y 13 h 15 min de importación. El detalle, con números de
los registros, está en [rendimiento-2026-10.md](../rendimiento-2026-10.md). Descontado lo que
ya corrigieron ADR-0018 y ADR-0019, quedan tres costos que no protegen nada:

1. **Una relectura de más de cada copia al mover entre volúmenes.** La copia se releía "con
   caché" para comparar su BLAKE3 y, antes de quitar el origen, se releía otra vez sin caché y
   se comparaba byte a byte con el origen. La primera relectura solo lee lo que está en la RAM
   (no comprueba el disco); en un archivo más grande que la caché (los videos de 1 GB o más,
   442 de los 764 GB copiados) lee el disco entero otra vez.
2. **Lecturas por turnos en las comparaciones.** La verificación sin caché leía un bloque de
   la copia (disco F) y después uno del original (disco E): cada disco esperaba al otro. La
   comparación de duplicados del análisis hacía lo mismo con bloques de 1 MiB, que en un mismo
   disco mecánico obligan al cabezal a saltar cada mega.
3. **Esperas al disco que no hacen falta para la recuperación.** Con `synchronous=FULL`, cada
   transacción del diario espera a que el disco F confirme la escritura (unos 33 ms medidos).
   Marcar como hecha una operación que la recuperación vuelve a comprobar en el disco no
   necesita esa espera. Además, el trabajador de lugares, miniaturas y caras leía la biblioteca
   y escribía en su base durante la importación, compitiendo por el mismo cabezal.

## Decisión

### Copia con hash al copiar (mover entre volúmenes)

- `FsOps::copy_no_replace_unflushed_hashed` copia como antes y devuelve el BLAKE3 de los bytes
  que leyó del origen y escribió en la copia (`hash::copy_new_file_hashed`). Por defecto (los
  dobles de prueba) copia y relee con `hash_file`, como antes.
- Al mover entre volúmenes, ese hash reemplaza a la relectura con caché: si no es el del
  análisis (el origen cambió), la copia se rechaza igual que antes y el parcial se elimina.
- La verificación que protege al original **no cambia**: la salvaguarda
  `remove_source_after_copy` lleva la copia y su carpeta al disco, la relee sin caché, exige el
  hash del diario y la compara byte a byte con el origen antes de eliminarlo.
- Al copiar (modo copiar) se mantiene la relectura del destino.
- Consecuencia aceptada: si el disco escribiera mal una copia, ahora se detecta en la
  verificación sin caché (el origen se conserva con el aviso de siempre y la copia queda en la
  biblioteca para que "Verificar biblioteca" la señale) en lugar de en la relectura con caché,
  que de todos modos solo veía la RAM y no habría detectado ese caso.

### Lectura por adelantado en las comparaciones y la copia

- `files_equal`, `check_copy_uncached` y la copia leen el segundo archivo (o el origen, en la
  copia) en un hilo propio, en bloques de 8 MiB, mientras el hilo principal lee, compara,
  hashea o escribe el otro. Con los archivos en discos distintos, los dos discos trabajan a la
  vez; en el mismo disco, los bloques de 8 MiB reducen los saltos del cabezal.
- Tres bloques como máximo por comparación, que se reutilizan (sin reservar memoria en cada
  vuelta). Solo para archivos de más de un bloque; los chicos se comparan como antes.
- La comparación es exactamente la misma: mismos bytes, mismo largo, error si una lectura
  falla (nunca "iguales" sin haber leído).

### Cierres del diario sin esperar al disco

- `Db::relaxed_tx` ejecuta una transacción con `synchronous=NORMAL` y vuelve a `FULL` siempre,
  también si falla. En WAL la base nunca queda inconsistente; un corte puede deshacer esa
  transacción, y la siguiente transacción normal la lleva al disco con ella.
- Se usa solo para marcar `done` una operación que salió bien y que la recuperación sabe
  completar mirando el disco: el renombre en el mismo volumen (`move`), la copia en modo copiar
  (`copy`) y la eliminación del origen (`remove_source`). Si el cierre se pierde, la operación
  queda `pending` y la recuperación la da por hecha al encontrarla completa (la eliminación,
  solo si la copia releída sin caché tiene el hash del diario).
- Siguen esperando al disco: el registro `pending` antes de tocar nada, el cierre de la copia
  al mover entre volúmenes (registra en la misma transacción la eliminación pendiente, que debe
  estar en el disco antes de eliminar) y todos los cierres de fallas.
- Ahorra una espera por archivo: un renombre pasa de dos transacciones con espera a una, y
  una copia entre volúmenes de tres a dos.

### Nada en segundo plano durante un trabajo

- Mientras corre un trabajo (análisis, importación, deshacer, liberar espacio, verificar), el
  trabajador no busca lugares, miniaturas ni caras, y corta un lote de caras en curso. Las
  copias compatibles de videos ya se detenían (ADR-0021). Todo se retoma solo al terminar.

### Medición

- `crates/acervo-core/tests/bench_io.rs`: mediciones `#[ignore]` en carpetas temporales
  (`cargo test --release -p acervo-core --test bench_io -- --ignored --nocapture
  --test-threads 1`): importación entre volúmenes con archivos grandes y chicos, renombres en
  el mismo volumen y comparación byte a byte. Los resultados y el modelo para discos mecánicos
  están en `docs/rendimiento-2026-10.md`.

## Alternativas descartadas

- **Verificar sin caché antes del renombre y no volver a verificar al eliminar el origen.**
  Ahorraría lo mismo, pero obliga a cambiar la salvaguarda que protege los originales y a
  confiar en que nada tocó la copia entre las dos cosas. La salvaguarda queda intacta.
- **No comparar el origen byte a byte (bastaría el BLAKE3 de la copia).** Es la garantía de
  ADR-0007 y se mantiene; en los archivos chicos el origen sale de la caché y en los grandes
  ahora se lee en paralelo con la copia.
- **`synchronous=NORMAL` para todo el diario.** Un corte podría perder el registro de una
  eliminación ya hecha. Se descarta.
- **Escrituras sin caché (`FILE_FLAG_NO_BUFFERING`) en la copia.** Evitarían ensuciar la caché
  con videos grandes, pero obligan a alinear el final del archivo y a un camino distinto para
  la última parte; la ganancia esperada es menor que la de las decisiones de arriba.

## Pendiente (propuestas, no implementadas)

- **Diario por lotes** para archivos chicos: registrar como pendientes varias entradas en una
  transacción y cerrarlas juntas reduciría las 6 a 7 esperas por archivo a unas pocas por
  lote. Cambia la forma del diario y su recuperación; necesita su propio diseño y pruebas de
  corte.
- **Comparación de duplicados en el análisis**: confirma 39 752 copias leyendo 846 GB (casi
  una hora en el disco más cargado). Los clones no se tocan al importar y "Eliminar clones"
  vuelve a comparar byte a byte antes de borrar, así que podría posponerse a ese momento. Es un
  cambio de ADR-0004 y lo decide el usuario.
- **Turnos por disco en la comparación de duplicados** (como en la importación), para que dos
  comparaciones no lean a la vez del mismo disco mecánico.
