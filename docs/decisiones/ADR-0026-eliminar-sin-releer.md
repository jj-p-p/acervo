# ADR-0026: el paso 2 de liberar espacio no vuelve a leer los archivos

Estado: aceptada. Fecha: 2026-10-31. Enmienda ADR-0014; aplica la regla de ADR-0019.

## Contexto

En la biblioteca real, preparar 50.443 clones (paso 1) tomó unas 3 horas: cada clon se
compara byte a byte con su maestro (o se calcula el hash de ambos en las versiones), unos
500 GB leídos de los discos de origen y otro tanto de la biblioteca. El paso 2 repetía esa
comparación y además volvía a calcular el hash del clon: el doble de lectura, para confirmar
algo que se acababa de comprobar. El usuario, con razón, lo consideró innecesario.

## Decisión

El paso 1 no cambia: es la comprobación de contenido que protege las fotos.

En el paso 2, justo antes de eliminar cada archivo preparado, se exige sin leer su contenido:

- El clon sigue en la carpeta de preparación del lote (salvaguarda de ruta, igual que antes),
  con el tamaño anotado y sin modificaciones posteriores al inicio de la preparación.
- El maestro sigue en la biblioteca, con el tamaño esperado (el del clon si era idéntico, el
  del ítem en las demás clases) y sin modificaciones posteriores al inicio de la preparación.

Si algo no se cumple, ese archivo no se elimina y se informa, como antes. La referencia de
tiempo es el `started_at` del lote de liberación, que ya está en el diario: sirve también para
las preparaciones hechas antes de este cambio.

## Consecuencias

- Eliminar decenas de miles de archivos pasa de horas a minutos.
- Riesgo aceptado: que un archivo cambie de contenido conservando tamaño y con una fecha de
  modificación anterior a la preparación. Requiere escribir el archivo y luego retroceder su
  fecha a propósito; no ocurre en uso normal. Es el mismo riesgo que ADR-0019 ya acepta al
  mover dentro de un disco.
- Un archivo con fecha de modificación en el futuro (reloj de cámara mal puesto) se deja sin
  eliminar y se informa: se prefiere dejar de más que borrar de más.

## Enmienda (2026-11-01): diario por grupos

Con el contenido ya sin releer, la eliminación siguió en ~13 archivos/s: el disco de la
biblioteca (mecánico) pasaba al 97 % de ocupación con dos confirmaciones forzadas del diario
por archivo, mientras los discos de origen estaban ociosos. Borrar en paralelo por disco no
habría ayudado: todos esperan al mismo diario.

Ahora se elimina en grupos de 200: se comprueba cada archivo del grupo, se anotan todos como
pendientes en una transacción, se eliminan y se confirma el resultado en otra. Si la app se
corta en medio, la recuperación (ADR-0007) resuelve cada pendiente como siempre: si el archivo
sigue en la preparación queda fallido y se puede volver a eliminar; si no está, queda eliminado.
La pausa y la cancelación se atienden mientras se comprueba el grupo, nunca con anotaciones
pendientes a medio eliminar.
