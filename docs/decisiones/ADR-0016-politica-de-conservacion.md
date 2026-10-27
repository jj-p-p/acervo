# ADR-0016: política de conservación de versiones

Estado: aceptada. Fecha: 2026-10-27. Complementa ADR-0015.

## Contexto

Una misma toma puede existir como RAW, JPG de cámara, una o varias exportaciones y versiones
reescaladas. El usuario quiere decidir qué conservar: "solo el RAW", "el RAW y también el
JPG", "1 clon si existe", o incluso "solo el JPG". Debe ser configurable para cualquier
necesidad, por específica que sea.

## Decisión

### Tipos de versión

Dentro de una familia (ADR-0015) cada miembro tiene un tipo:

| Tipo | Qué es |
|---|---|
| `raw` | RAW |
| `camera_jpeg` | JPG/HEIC original de cámara (el gemelo del RAW, o el original si no hay RAW) |
| `export` | exportación o edición derivada (misma captura y cámara) |
| `resized` | versión reescalada o recomprimida sin EXIF en común |

Las copias idénticas byte a byte no son un tipo: nunca se guardan dos veces.

### Política

```
RetentionPolicy {
  priority:   [raw, camera_jpeg, export, resized]   // orden de preferencia
  rules:      { raw: never|as_extra|always, ... }   // por tipo
  max_extras: none | N                              // versiones extra además del maestro
}
```

1. **Maestro**: el primer tipo de `priority` presente en la familia (entre varios del mismo
   tipo: más píxeles, luego más bytes, luego ruta más corta).
2. **`always`**: se conservan todos los miembros de ese tipo.
3. **`as_extra`**: se conservan en orden de `priority` (y de calidad dentro del tipo) hasta
   completar `max_extras`; los `always` también cuentan en el total.
4. **`never`**: es clon, salvo que sea el maestro.
5. **Invariante**: toda familia conserva al menos un miembro. Ninguna política puede dejar una
   foto sin ninguna versión.

### Ajustes rápidos (la interfaz los ofrece; todos son políticas)

| Ajuste | priority | reglas | max_extras |
|---|---|---|---|
| Solo la mejor versión (por defecto) | raw, camera_jpeg, export, resized | todas `never` | 0 |
| RAW + JPG de cámara | raw, camera_jpeg, export, resized | raw y camera_jpeg `always`, resto `never` | sin límite |
| La mejor + 1 versión si existe | raw, camera_jpeg, export, resized | todas `as_extra` | 1 |
| Solo el JPG | camera_jpeg, export, raw, resized | todas `never` | 0 |
| Todas las versiones (solo quitar duplicados exactos) | raw, camera_jpeg, export, resized | todas `always` | sin límite |
| Personalizado | lo que el usuario arme | | |

### Niveles de decisión

- **Global**: la política por defecto se guarda en Ajustes.
- **Por importación**: se puede cambiar en la revisión del plan y el plan se recalcula.
- **Por familia**: en la revisión, el usuario puede elegir el maestro y marcar o desmarcar
  cualquier versión. Esto manda sobre la política.

### Versiones en la biblioteca

Las versiones extra conservadas comparten la raíz del maestro con una etiqueta legible:
`2019-03-12 18.42.07.arw`, `2019-03-12 18.42.07 (jpg).jpg`,
`2019-03-12 18.42.07 (export).jpg`, `2019-03-12 18.42.07 (export 2).jpg`,
`2019-03-12 18.42.07 (reducida).jpg`. Cada una tiene su `.xmp`. En la base comparten
`family_id`; la cuadrícula puede agruparlas (una tarjeta con "3 versiones") y el visor permite
pasar de una a otra.

## Consecuencias

- Cambia el contrato: `VersionKind`, `KeepRule`, `RetentionPolicy` en `PlanDecisions`; cada
  `PlanEntry` sabe su familia, su tipo y si es maestro; la UI recibe la política y las
  versiones.
- Lo que una política deja como clon pasa a "Eliminar clones" (ADR-0014/0015), con su revisión.
