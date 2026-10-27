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
| Solo hora de modificación | — | no nombra: `Sin fecha/`, queda como sugerencia |

Fechas inválidas (`0000:00:00`, años antes de 1970 o posteriores al reloj del sistema más un
día, campos fuera de rango) se descartan como evidencia. El `mvhd` con valor 0 también.

**Relojes mal configurados**: el usuario puede ajustar la fecha de una selección en la
biblioteca (sumar o restar un desfase, o fijar una fecha a los ítems sin fecha). El ajuste
renombra los archivos con sus compañeros, queda en el diario (se puede deshacer) y se
registra en el `.xmp` (`exif:DateTimeOriginal`) sin tocar el original.
