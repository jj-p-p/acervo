# ADR-0007: operaciones de archivo seguras, diario y deshacer

Estado: aceptada. Fecha: 2026-10-27.

## Decisión

- **Dos modos.** *Copiar* (por defecto): los originales no se tocan. *Mover*: los originales
  pasan a la biblioteca y lo que no entra va a `.acervo/cuarentena/<lote>/<ruta original>`.
  Acervo **no borra** archivos del usuario en ningún modo; la cuarentena la vacía el usuario
  cuando quiera.
- **Sin reemplazo, nunca.** Copias que abren el destino con `CREATE_NEW` (antes `CopyFileExW` +
  `COPY_FILE_FAIL_IF_EXISTS`; ver ADR-0018), renombres
  con `MoveFileExW` sin `MOVEFILE_REPLACE_EXISTING`. `std::fs::rename` no se usa porque en
  Windows reemplaza el destino.
- **Copia verificada.** Se copia a `destino.acervo-parcial`, se relee y se compara el BLAKE3
  con el del origen; solo si coincide se renombra al nombre final.
- **Mover entre discos** (ADR-0015, que reemplaza la versión anterior de esta regla): copia,
  relectura y comparación byte a byte contra el origen y, solo si coincide, eliminación del
  origen. El maestro se mueve, no se pierde. Mover
  solo existe como renombre dentro del mismo volumen. Si el origen está en otro disco que la
  biblioteca, en modo mover ese archivo se copia con verificación y el original queda donde
  estaba; el informe lo indica. Lo excluido en otro volumen tampoco se mueve a cuarentena.
- **Eliminar** solo se permite sobre archivos que Acervo creó: sus `.acervo-parcial` y, al
  deshacer, sus copias dentro de la biblioteca cuyo hash coincide con el del diario. Una
  salvaguarda rechaza cualquier ruta fuera de la raíz de la biblioteca o que no figure en el
  diario como destino de una copia del propio lote. Sin papelera, sin borrado recursivo.
- **Diario.** Cada operación se escribe en la tabla `ops` como `pendiente` antes de tocar el
  disco y como `hecha` después, en SQLite modo WAL con `synchronous=FULL`.
- **Recuperación.** Al abrir, cada `pendiente` se reconcilia mirando el disco: si el destino
  final existe con el hash esperado se completa; si solo existe el `.acervo-parcial` se
  elimina (es nuestro e incompleto); si no existe nada, se marca `fallida`.
- **Deshacer** un lote (importación o ajuste de fecha) recorre el diario al revés: los
  movimientos vuelven a su ruta original sin reemplazo; las copias se eliminan solo si su
  hash sigue coincidiendo (el original está intacto). Si algo impide revertir una operación
  (el destino original ya existe, el archivo cambió), se informa y se sigue con las demás.
- **Espacio.** Antes de ejecutar se compara el total a escribir por volumen con el espacio
  libre, con un margen de 1 GB.
- **Cancelar** es seguro en cualquier momento: se detiene entre operaciones.

## Consecuencias

- El modo copiar exige el doble de espacio mientras el usuario no limpie los originales.
- Una importación interrumpida queda consistente: lo hecho, hecho; lo pendiente se reconcilia.

## Correcciones tras la revisión independiente (2026-10-27)

- **Deshacer conserva la única copia.** Una copia propia de la biblioteca solo se elimina al
  deshacer si su original (el `src` del diario) existe y es idéntico byte a byte a ella,
  verificado leyendo del disco. Si el usuario borró o cambió el original, o si un origen
  movido desde otro disco no se pudo devolver, la copia se conserva y se informa. La
  salvaguarda vive en `remove_own_file`, el único camino de eliminación de copias.
- **Durabilidad antes de eliminar un origen.** La copia se vacía al disco físico
  (`FlushFileBuffers` tras copiarla), el renombre final se vacía con la carpeta, y antes
  de eliminar el origen la copia se relee sin caché (`FILE_FLAG_NO_BUFFERING`). Si algo de
  esto falla, el origen se conserva. Lo mismo al devolver un origen a su disco al deshacer.
- **Recuperación.** Un `remove_source` pendiente cuyo origen ya no existe solo se da por
  hecho si la copia de la biblioteca está en el disco con el hash del diario; si no, es una
  alerta grave visible y no se toca nada. Las operaciones de un disco desconectado se
  posponen (quedan pendientes) en vez de decidirse a ciegas.
- **Un trabajo a la vez.** Importar, deshacer, preparar o eliminar clones y ajustar fechas
  toman un candado de la biblioteca; un segundo trabajo falla con un mensaje claro. Además,
  deshacer vuelve a comprobar antes de cada operación que ningún lote posterior empezó a usar
  esos archivos, y se detiene si es así.
- **Ajuste de fecha.** Si un renombre no se puede revertir, la base apunta al nombre real del
  archivo y la operación queda hecha (deshacible): ningún ítem queda sin registro.
- **Rutas.** Las rutas Win32 se arman desde las unidades UTF-16 sin conversión con pérdida, y
  el escaneo rechaza con un error claro los nombres que no son Unicode válido.

