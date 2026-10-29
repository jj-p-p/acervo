# ADR-0018: importación en paralelo

Estado: aceptada. Fecha: 2026-10-29. Complementa ADR-0007, ADR-0015 y ADR-0017.

## Contexto

La importación ejecutaba el plan de a un archivo. Medido en el PC del usuario, mover RAW de
Sony (~25 MB) de un disco mecánico (E:) a la biblioteca en otro disco mecánico (F:) avanzaba a
1 archivo por segundo (25 MB/s): 18 horas para 60 000 archivos. Por archivo, mover entre
volúmenes hacía, uno detrás de otro:

1. transacción del diario (operación pendiente; SQLite WAL con `synchronous=FULL`, la base vive
   en F:);
2. `CopyFileExW` + `FlushFileBuffers`;
3. relectura de la copia (`hash_file`) y renombre desde `.acervo-parcial`, `flush_dir`;
4. transacción de cierre, y otra para anotar `remove_source` pendiente;
5. salvaguarda: `flush_file`, `flush_dir`, `hash_file_uncached` de la copia en bloques de
   1 MiB, `files_equal(origen, copia)` (otra lectura completa de la copia y del origen),
   eliminación del origen y otra transacción.

Nada se superponía: mientras F: releía, E: estaba quieto, y cada `fsync` de la base esperaba
al disco. Además, la relectura sin caché en bloques de 1 MiB pierde casi una vuelta del disco
entre bloque y bloque, y la copia se leía dos veces de F: (relectura sin caché y
`files_equal`).

La condición del usuario no cambia: "ten sumo cuidado con eliminar mis fotos".

## Decisión

### Lo que NO cambia (modelo de seguridad)

Ninguna garantía de ADR-0007 y ADR-0015 se debilita. Para cada archivo, igual que antes:

- La operación queda `pending` en el diario antes de tocar el disco y `done` o `failed`
  después, junto con su ítem o compañero en la misma transacción.
- La copia va a `<destino>.acervo-parcial` sin reemplazar nada, se lleva al disco físico
  (`FlushFileBuffers`), se relee y se compara con el hash del análisis antes del renombre.
- El origen solo se elimina por `remove_source_after_copy`, con su `remove_source` pendiente en
  el diario, después de llevar la copia y su carpeta al disco, releer la copia **sin caché**,
  comprobar que su hash es el del diario y que es **idéntica byte a byte** al origen.
- Un compañero solo se importa si su principal se importó; las familias y las versiones se
  asignan antes de empezar, igual que antes.
- `recover` y `undo_batch` no cambian: el `seq` de cada entrada es el mismo que en una
  ejecución de un solo hilo.

### Unidades y hilos

`execute` usa `EXEC_WORKERS = 4` hilos (`execute_with_workers` permite otro número; con 1 es de
a un archivo). El trabajo se reparte en **unidades**: un principal seguido de sus compañeros,
que el mismo hilo procesa después del principal y solo si este se importó. Un compañero cuyo
principal no tiene acción forma una unidad sola y falla con el mensaje de siempre. Los hilos
toman unidades en el orden del plan.

El `seq` del diario se calcula antes de empezar con el orden de siempre (principales y luego
compañeros), así que el diario, deshacer (que recorre por `seq` descendente: compañeros antes
que principales, y dentro de un `seq`, `remove_source` antes que `copy` porque se inserta
después) y la recuperación ven lo mismo que antes. Solo cambian el orden de los
identificadores de fila y el de las líneas del registro.

### Turnos por disco físico

Copiar y releer son las operaciones pesadas. Cada disco físico (`FsOps::device_key`, o la
unidad si no se sabe) tiene turnos: **uno** si es mecánico o desconocido (`is_rotational`),
cuatro si es SSD, igual que los lectores del análisis. Un hilo toma:

- el turno del disco de **origen** mientras lee y escribe la copia (sin vaciarla);
- el turno del disco de la **biblioteca** mientras pasa por la salvaguarda (vaciado,
  relectura sin caché, comparación y eliminación del origen), y mientras renombra y relee en
  modo mover dentro del mismo volumen.

La comparación de la salvaguarda también vuelve a leer el origen, pero sin tomar su turno: ese
origen se acaba de leer para copiarlo y casi siempre sale de la caché del sistema; tomar el
turno del origen ahí detendría la copia siguiente y rompería la tubería. Nunca se espera un
turno teniendo otro ni con la base tomada, así que no hay ciclos. Si origen
y biblioteca están en el mismo disco mecánico, comparten el turno y nunca se superponen.

Con E: y F: mecánicos queda una tubería de dos etapas: mientras un hilo lee el archivo `n+1`
de E:, otro relee el archivo `n` en F:, y los demás escriben en el diario o esperan.

### Diario

Las escrituras del diario son transacciones cortas desde cada hilo; la conexión (un `Mutex`)
nunca se toma durante una operación de disco. El cierre de la copia y la anotación de
`remove_source` pendiente van ahora en **una** transacción (antes eran dos): ambas ocurren
después de la copia verificada y antes de tocar el origen, y si la transacción no llega, la
recuperación ve la copia pendiente como siempre. Así cada archivo movido cuesta tres `fsync`
de la base en vez de cuatro. `synchronous=FULL` no cambia.

### Menos trabajo repetido, misma verificación

- **Copia propia** (`hash::copy_new_file`) en lugar de `CopyFileExW`: abre el destino con
  `CREATE_NEW` (falla de forma atómica si existe, igual que `COPY_FILE_FAIL_IF_EXISTS`),
  reserva el tamaño final (archivo contiguo en un disco mecánico), copia en bloques de 8 MiB
  por la caché del sistema y conserva la fecha de modificación. Como los datos quedan en la
  caché, la relectura previa al renombre (`hash_file`) no vuelve a leer el disco. No hereda el
  atributo de solo lectura, que en una copia de `CopyFileExW` impedía abrirla para llevarla al
  disco (las cámaras lo ponen en las fotos protegidas). Nunca elimina nada: un parcial a medias
  lo limpia `verified_copy` por la salvaguarda, salvo que el parcial ya existiera.
- **`copy_no_replace_unflushed`** (nuevo en `FsOps`, por defecto igual a `copy_no_replace`):
  la importación copia con el turno del origen y llama a `flush_file` después de soltarlo, así
  el disco de origen no espera a que el de destino termine de escribir. El vaciado sigue
  siendo obligatorio antes de verificar.
- **Una sola pasada en la salvaguarda** (`FsOps::check_copy`, `hash::check_copy_uncached`): la
  copia se relee sin caché en bloques alineados de 8 MiB y cada bloque se compara a la vez con
  el mismo tramo del origen, leído de nuevo. Da el hash de la copia leída del disco físico y
  la igualdad byte a byte con el origen, lo mismo que `hash_file_uncached` + `files_equal`,
  sin leer la copia dos veces. El hash se calcula entero aunque haya diferencias, para
  conservar los dos mensajes ("la copia no coincide con el diario" y "el origen no es
  idéntico"). La implementación por defecto del trait sigue siendo la combinación de las dos
  funciones, de modo que los dobles de prueba existentes no cambian.

Se descartó calcular el hash del origen mientras se copia en lugar de releer la copia: la
relectura de la copia antes de darla por buena es una garantía documentada (ADR-0007) y, con
la copia en la caché, cuesta solo CPU.

### Pausa, cancelación, errores y avance

- **Pausa y cancelación entre unidades.** Cada hilo llama a `wait_if_paused` antes de tomar una
  unidad. Lo que está en curso (como mucho una unidad por hilo) termina con su verificación y
  su registro en el diario; ninguna unidad nueva empieza. Esto reemplaza la fila
  "Importación" de la tabla de ADR-0017: antes terminaba un archivo, ahora hasta cuatro
  unidades.
- **Error grave** (la base no responde) o **pánico** en un hilo: los demás no toman otra unidad,
  terminan la suya y `execute` devuelve el error (o el pánico sigue hacia quien llamó). El
  lote queda "en curso" y la recuperación lo cierra al reabrir, como antes.
- **Avance**: lo informa siempre el hilo que llamó, en orden: uno al empezar, uno por archivo
  terminado (con su ruta) y uno al final. `done` y `bytes_done` cuentan archivos terminados y
  nunca retroceden.
- **Informe**: se arma al final en el orden del diario, idéntico al de un solo hilo.
- **Registro de actividad**: las mismas líneas con el mismo sentido, en el orden en que
  terminan; se agrega una línea con los hilos y los discos ("mecánico o desconocido, 1 a la
  vez" o "SSD, 4 a la vez").

## Velocidad esperada

No se pudo medir en el PC del usuario (había una importación real en curso); la estimación es
para E: y F: mecánicos de ~120-150 MB/s y archivos de 25 MB.

- Antes, por archivo y en serie: leer E: + escribir F: + vaciar, relectura sin caché en
  bloques de 1 MiB (~25 bloques con casi una vuelta perdida cada uno), `files_equal` (otra
  lectura de la copia, de F: si ya no estaba en caché, más la del origen) y 4 `fsync` de la
  base más 4 vaciados de archivo o carpeta, todo esperando al anterior: ~1 s.
- Ahora el límite es F:, que por archivo debe escribir 25 MB y releer 25 MB sin caché (las dos
  cosas son obligatorias), más 3 `fsync` de la base. Leer E:, las transacciones de los demás
  hilos y los vaciados se superponen con eso. Con bloques de 8 MiB el disco lee y escribe de
  corrido: ~0,35-0,45 s por archivo.

Es decir, **unas 2 a 3 veces más rápido** entre dos discos mecánicos (de ~18 h a ~6-9 h para
60 000 RAW). El techo lo pone la relectura sin caché del destino, que no se negocia. Copiar sin
mover, o con origen o biblioteca en SSD, gana más (cuatro turnos y sin relectura sin caché en
copia). Conviene medirlo en la próxima importación real: el registro de actividad trae la hora
de cada archivo.

## Consecuencias

- La memoria en vuelo crece a lo sumo a unos 100 MB (búferes de 8 MiB por hilo).
- Sin dependencias nuevas.
- `FsOps` gana dos métodos con implementación por defecto (`copy_no_replace_unflushed`,
  `check_copy`); `WinFs` y `StdFs` usan las versiones de una pasada. `WinFs` ya no usa
  `CopyFileExW`.
- Pruebas (`tests/exec_parallel.rs`, con esperas acotadas y un doble `ParFs` que falla, daña o
  corta por nombre de archivo y no por orden): resultado idéntico con 1 y 4 hilos en copiar,
  mover y mover entre volúmenes, con fallas (informe, ítems, familias, compañeros, diario con
  `seq` y estados, biblioteca y orígenes); compañero después de su principal; una falla no
  afecta a las demás; el origen nunca se elimina si la copia releída del disco difiere;
  cancelar a mitad deja el diario consistente y deshacer devuelve todo bit a bit; un corte a
  mitad se recupera y deshacer devuelve todos los orígenes; el avance no retrocede y sale del
  hilo que llamó; un disco mecánico hace una operación pesada a la vez y un SSD varias.
  `tests/exec_pause.rs` se adaptó a la pausa entre unidades. La copia propia y la verificación
  de una pasada tienen pruebas en `hash.rs` y en `acervo-win/tests/fs_ops.rs`. Las pruebas de
  cortes en cada operación (`e2e_recover.rs`) y de punta a punta corren ahora con cuatro hilos.
