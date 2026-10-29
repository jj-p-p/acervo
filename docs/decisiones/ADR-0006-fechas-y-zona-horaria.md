# ADR-0006: resolución de fecha y zona horaria

Estado: aceptada. Fecha: 2026-10-27.

## Decisión

El nombre usa la **hora local de pared del momento de la captura**, la que mostraba la cámara.

| Fuente | Base | Tratamiento |
|---|---|---|
| EXIF `DateTimeOriginal`, si falta `CreateDate` | local | tal cual |
| XML de Sony XAVC S `CreationDate` | local con desfase | se toma la hora de pared |
| AVCHD `.MTS`: bloque MDPM del SEI H.264 | local | tal cual (lo que usa la a6000) |
| `com.apple.quicktime.creationdate` | local con desfase | hora de pared |
| QuickTime/MP4 `mvhd` | UTC desde 1904 | se convierte con las reglas de zona horaria de Windows vigentes en esa fecha |
| AVI `IDIT` | local | tal cual |
| Nombre con fecha y hora | local | tal cual |
| Nombre con fecha + hora de modificación del mismo día | local | hora de modificación convertida a local |
| Nombre con solo fecha, sin modificación del mismo día | local | el día a las 00:00:00 (fuente `file_name_date_only`) |
| Solo hora de modificación | — | no nombra: `Sin fecha/`, queda como sugerencia |

Fechas inválidas (`0000:00:00`, años antes de 1970 o posteriores al reloj del sistema más un
día, campos fuera de rango) se descartan como evidencia. El `mvhd` con valor 0 también.

**Relojes mal configurados**: el usuario puede ajustar la fecha de una selección en la
biblioteca (sumar o restar un desfase, o fijar una fecha a los ítems sin fecha). El ajuste
renombra los archivos con sus compañeros, queda en el diario (se puede deshacer) y se
registra en el `.xmp` (`exif:DateTimeOriginal`) sin tocar el original.

## Enmienda (2026-10-29): nombre con solo fecha

**Contexto.** Los archivos de WhatsApp (`IMG-20201120-WA0015.jpg`, `VID-20220607-WA0058.mp4`)
traen el día en el nombre pero no la hora. Antes solo se usaban si alguna copia tenía la
fecha de modificación del mismo día; las copias de respaldo casi nunca la conservan, así que
terminaban en `Sin fecha/` (125 imágenes y 9 videos en la biblioteca del usuario).

**Decisión.**

- Nuevo nivel después de "nombre con fecha + hora de modificación del mismo día": un nombre
  con una fecha válida sin hora da ese día a las 00:00:00, con la fuente
  `file_name_date_only` ("día del nombre del archivo (sin hora)" en la interfaz). El nivel
  anterior conserva la prioridad: si alguna copia tiene la modificación del mismo día, esa
  da la hora. Entre copias idénticas gana la fecha plausible más antigua, como en los demás
  niveles. La sugerencia por hora de modificación queda igual, como último recurso.
- Las mismas reglas de validez: años fuera de 1970–2100 al leer el nombre
  (`VID_90840331_...`) o posteriores al reloj del sistema más un día (`VID_20310707_...`) no
  son fecha, y el archivo sigue sin fecha.
- Varios ítems del mismo día quedan `AAAA-MM-DD 00.00.00`, `_2`, `_3`… en el orden de su
  nombre original (`WA0015` antes que `WA0016`): el plan ordena los empates por nombre de
  archivo antes que por la ruta completa.

**Arreglo de lo que ya está en la biblioteca.** El ajuste de fecha suma la opción "Usar la
fecha del nombre del archivo" (`DateAdjustment::FromName`). Toma el nombre original guardado
de cada ítem (`items.original_name`) y aplica `dates::from_filename`: fecha y hora si el
nombre las trae (fuente `file_name`), o el día a las 00:00:00 (fuente `file_name_date_only`).
Usa el mismo mecanismo que los demás ajustes: renombre con compañeros y `.xmp`, diario y
deshacer desde el Historial. Los ítems cuyo nombre no trae una fecha válida y plausible se
informan como problema y no se tocan. En una familia de versiones (ADR-0016) manda la fecha
del nombre del maestro y la familia se mueve junta. Los del mismo día reciben los sufijos en
el orden de su nombre original. Un desfase o una fecha fija siguen registrando la fuente
`manual`. Como al importar con la fecha del nombre, el `.xmp` no anota
`exif:DateTimeOriginal`: esa anotación queda reservada a las fechas manuales.

La interfaz muestra una vista previa calculada por el núcleo (`items_adjust_preview`) y, si
la vista está filtrada a "Sin fecha", el diálogo abre con esta opción para aplicarla a todos
de una vez.
