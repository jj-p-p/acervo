# ADR-0019: mover en el mismo volumen sin releer, y Verificar biblioteca

Estado: aceptada. Fecha: 2026-10-29. Complementa ADR-0007, ADR-0017 y ADR-0018.

## Contexto

En modo mover, cuando el origen y la biblioteca están en el mismo volumen, la importación
renombra el archivo (`MoveFileExW` sin reemplazo: en NTFS es instantáneo y no toca los datos)
y después lo releía completo (`hash_file`) para comparar su BLAKE3 con el del análisis,
tomando el turno del disco de la biblioteca. En el disco mecánico del usuario eso rindió 2 a
3 archivos por segundo con RAW de 25 a 50 MB: importar de `F:\Fotoss` a `F:\Acervo` tardó unas
cinco horas, todas de lectura.

Esa relectura no protege la operación: el renombre no copia ni reescribe bytes, y el original
nunca se elimina (sigue siendo el mismo archivo, con otro nombre). Lo único que detecta es que
el archivo haya cambiado entre el análisis y la importación (el usuario lo editó, otro programa
lo reescribió). En ese caso la regla es no importarlo: el plan describe un contenido que ya no
es el que hay.

## Decisión

### Mover en el mismo volumen

- El análisis ya registra, por cada archivo, su tamaño y su fecha de modificación (segundos
  Unix, `SourceFile.mtime`, la misma que usa la caché del análisis de ADR-0017).
- Antes de renombrar se leen tamaño y fecha del origen (`FsOps::file_stamp`, solo metadatos y
  sin seguir enlaces). Si no coinciden con los del análisis, el archivo **no se mueve** y se
  informa el problema de siempre: "el archivo cambió desde el análisis; se dejó en su lugar".
- Si coinciden, se renombra sin reemplazo y se vuelven a leer tamaño y fecha del archivo ya
  movido. El renombre conserva la fecha, así que si difieren es que el archivo cambió en el
  instante entre la comprobación y el renombre: se devuelve a su lugar, igual que antes cuando
  el hash no coincidía.
- Si el análisis no tiene la fecha del archivo (no se pudo leer), se hace lo de antes: renombre
  y relectura completa con el turno del disco de la biblioteca.
- El renombre con comprobación de tamaño y fecha **no toma turno de disco**: solo toca
  metadatos y no compite con las lecturas y escrituras largas de ADR-0018.
- El diario no cambia: operación `move` `pending` antes de tocar el disco y `done` después,
  en la misma transacción que el ítem; deshacer renombra de vuelta; la recuperación tras un
  corte sigue comprobando el hash del archivo movido (es un caso raro y ahí no hay prisa).
- Copiar y mover entre volúmenes no cambian: la copia escribe bytes nuevos y siempre se
  verifica releyéndola, y el original solo se elimina tras compararlo byte a byte con la copia
  releída del disco físico (ADR-0018).

### Qué se pierde y por qué es aceptable

Tamaño y fecha detectan cualquier edición normal: al guardar, los programas cambian la fecha
de modificación y casi siempre el tamaño. No detectan:

- una edición que conserve el tamaño **y** deje la fecha en el mismo segundo (por ejemplo, un
  programa que reescribe el archivo y restaura la fecha original a propósito sin cambiar su
  largo);
- en FAT32 o exFAT, cuya fecha tiene una resolución de 2 segundos, una edición del mismo
  tamaño dentro de esos 2 segundos.

En ambos casos el archivo que entra a la biblioteca es el que el usuario tiene: no se pierde
ni se daña ningún dato, porque el renombre no toca los bytes. Lo único que puede quedar
desactualizado es lo que el análisis leyó de ese archivo (hash, metadatos, miniatura). Para
detectarlo existe Verificar biblioteca.

### Verificar biblioteca

- Trabajo a pedido, desde Historial: relee del disco cada archivo de la biblioteca (ítems y
  compañeros, sin los pendientes de una importación a medias) y compara su BLAKE3 con el de la
  base. Informa los que faltan, los que no coinciden y los que no se pudieron leer.
- **Solo lee**: no modifica, mueve, repara ni elimina nada, ni en el disco ni en la base. El
  usuario decide qué hacer con cada problema.
- Lee de a un archivo, en el orden de las rutas (lectura secuencial, lo mejor para un disco
  mecánico) y sin la caché del sistema (`hash_file_uncached`), para que el resultado refleje
  lo que hay en el disco y no lo que quedó en memoria.
- Tiene avance, pausa y cancelación entre archivos y registro de actividad, como los demás
  trabajos largos (ADR-0017). Mientras corre, ningún trabajo que modifique archivos de la
  biblioteca puede empezar, para que el resultado no se mezcle con una importación en curso.

## Consecuencias

- Importar moviendo dentro del mismo disco pasa de horas de lectura a lo que tarda escribir
  el diario: unas pocas operaciones de metadatos por archivo.
- La garantía principal no cambia: ningún original se elimina en el mismo volumen, ningún
  destino se reemplaza, y todo movimiento queda en el diario y se puede deshacer.
- La comprobación completa del contenido deja de hacerse en cada importación y pasa a estar
  disponible a pedido, para toda la biblioteca y no solo para lo recién importado.
