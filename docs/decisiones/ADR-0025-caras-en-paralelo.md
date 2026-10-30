# ADR-0025: buscar caras en fotos con varios hilos

Estado: aceptada. Fecha: 2026-10-30. Complementa ADR-0010, ADR-0020 y ADR-0024.

## Contexto

Con el detector versión 2 (ADR-0020) la biblioteca entera vuelve a la cola de caras. En la
biblioteca real (60.621 ítems, 30.719 ARW) el trabajador avanzaba a ~1 ítem/s, unas 17 horas,
con la GPU al ~6 %. Medido sobre copias de fotos de esa biblioteca:

| Paso | ARW | JPG | DNG |
|---|---|---|---|
| Decodificar a 2048 px (CPU, WIC) | ~560 ms | 5-90 ms | 70-85 ms |
| Detectar con mosaicos (GPU, DirectML) | ~60 ms | ~60 ms | ~60 ms |
| Reagrupar 22.600 caras (por lote) | ~100 ms | | |

El trabajador hacía todo en fila: la GPU esperaba la decodificación de cada RAW.

Se evaluó detectar sobre la vista previa JPEG incrustada del ARW (1616 px, ~7 ms). En una
de las fotos de prueba no encontró las 2 caras que sí encuentra la decodificación completa;
en esa medición no se corrigió la orientación de la vista previa, así que la causa no quedó
establecida. Se descarta por ahora: la calidad de la detección no se cambia por velocidad
sin medirla.

## Decisión

- Las fotos de cada lote se procesan con varios hilos (`available_parallelism / 4`, entre 2 y
  4). Cada hilo decodifica, detecta y guarda su ítem; el motor de caras ya atiende una
  evaluación a la vez (mutex), así que los hilos solo superponen la decodificación en CPU.
- Los videos siguen de a uno, después de las fotos (ADR-0020).
- El lote sube de 8 a 32 ítems: reagrupar entre lotes cuesta ~0,1 s.
- Pausa, cambio de biblioteca y trabajos sobre archivos se respetan entre ítems, igual que
  antes; un fallo de la base detiene todos los hilos. El estado "en proceso" por ítem
  (ADR-0024) no cambia.

## Consecuencias

- Sobre las mismas copias: 2,7 fotos/s con un hilo, 9,3 con cuatro (×3,4). En la biblioteca
  real se espera una mejora parecida, a confirmar en uso.
- Más uso de CPU mientras se buscan caras; se sigue pudiendo pausar.
- La primera pasada tras actualizar puede escribir miles de `.xmp` (personas asignadas solas,
  ADR-0020): son unos minutos de una sola vez en que el tiempo restante se dispara.
