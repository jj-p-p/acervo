# ADR-0014: liberar espacio en los discos de origen

Estado: aceptada. Fecha: 2026-10-27.

## Contexto

El objetivo de fondo del usuario es dejar de tener ~500 GB de fotos en cada disco y
consolidar todo en una sola biblioteca. Copiar no libera nada, así que en algún momento los
originales tienen que eliminarse. El usuario pidió sumo cuidado y eligió que la app pueda
eliminar con confirmación.

## Decisión

La eliminación existe en un único lugar: la función **Liberar espacio**, explícita, separada
de la importación y en dos pasos.

1. **Preparar** (deshacible). Por cada original de un lote terminado se compara **byte a
   byte en ese momento** contra su copia en la biblioteca. Si coincide, se traslada con un
   renombre en su mismo disco (instantáneo, sin copiar) a
   `<disco>\Acervo - para liberar\<lote>\<clase>\<ruta original>`. Si no coincide o cambió,
   se omite y se informa. Todo queda en el diario y se puede deshacer.
2. **Eliminar definitivamente**. El usuario escribe la cantidad de archivos para confirmar.
   Justo antes de eliminar cada archivo se comprueba que ni él ni su maestro cambiaron desde
   la preparación (tamaño y fecha de modificación; enmendado por ADR-0026, antes se volvía a
   comparar byte a byte). Solo se elimina dentro de la carpeta de preparación de ese lote. Sin papelera
   (500 GB no caben), un archivo a la vez, sin borrado recursivo.

Clases, que el usuario elige por separado:

| Clase | Contenido en la biblioteca | Verificación |
|---|---|---|
| Importados y duplicados exactos | sí, idéntico | byte a byte contra la copia |
| JPG gemelos de un RAW | no (se conservó el RAW) | el RAW sigue en la biblioteca con su hash; revisión lado a lado |
| Parecidas descartadas | no | la conservada sigue en la biblioteca; revisión lado a lado |

Los gemelos y las parecidas nunca se liberan junto con lo demás por defecto: hay que
pedirlo y se muestran lado a lado con lo que se conservó.

## Gemelo RAW + JPG: regla estricta

Puede haber varias fotos distintas llamadas `_DSC0003` (el contador de la cámara se
reinicia). El nombre nunca basta. Un JPG es gemelo de un RAW solo si cumple todo
(ADR-0005, actualizada): misma raíz de nombre, misma fecha EXIF al segundo (y mismo
subsegundo si ambos lo tienen), misma marca y modelo presentes en ambos, mismo número de
serie si ambos lo tienen, `Software` compatible, **y la misma imagen**: distancia de dHash
≤ 12 entre la miniatura del RAW y la del JPG, con la misma proporción de aspecto. Si un JPG
cumple con dos RAW distintos, no se empareja con ninguno. Ante cualquier duda, el JPG se
importa como foto independiente.

## Consecuencias

- La regla "Acervo nunca elimina un original" de ADR-0007 pasa a ser: fuera de Liberar
  espacio, nunca. Dentro, solo tras doble verificación byte a byte y confirmación explícita.
- Liberar espacio en modo copiar reemplaza la necesidad de mover entre discos.

## Correcciones tras la revisión independiente (2026-10-27)

- Los compañeros (`.xmp`, `.aae`, XML, `.thm`, `.srt`, video de Live Photo) nunca son
  candidatos, en ninguna clase: quedan en su lugar.
- Las clases que no son idénticas byte a byte a algo de la biblioteca (`raw_twins`,
  `raw_discarded`, `exports`, `resized`, `near_discarded`) exigen revisión lado a lado;
  `raw_twins` y `raw_discarded` vienen desmarcadas por defecto.
- El escaneo nunca recorre las carpetas `Acervo - clones por eliminar` (ni la antigua
  `Acervo - para liberar`): lo preparado no vuelve a entrar a la biblioteca.


## Ajustes de experiencia (2026-10-29)

- La pantalla se llama "Liberar espacio en los discos de origen" y empieza aclarando que la
  biblioteca no se toca. Las clases se agrupan en "Copias exactas (seguro)", "Versiones
  distintas de la misma foto (revisa antes)" y, solo si se importó copiando, "Originales que
  ya tienen copia en la biblioteca", con estilo de advertencia.
- `in_library` viene desmarcada por defecto: tras importar copiando, eliminar esos originales
  deja como única copia la de la biblioteca, y eso debe elegirse a conciencia.
- Una preparación se puede terminar otro día: `release_pending` (solo lee el diario) informa
  por lote de liberación cuántos archivos siguen preparados sin eliminar y cuántos se
  eliminaron. El Historial muestra "Preparado: N archivos esperando confirmación" y abre el
  paso 2 con el lote y la cantidad; la eliminación sigue exigiendo escribir la cantidad exacta
  y vuelve a verificar cada archivo. Pruebas en `tests/exec_release.rs`.
- La revisión lado a lado muestra 100 maestros por página, "Páginas revisadas: N de M" y
  admite Re Pág / Av Pág; la regla de pasar por todas las páginas se mantiene.
