# ADR-0017: pausa, caché de análisis y registro de actividad

Estado: aceptada. Fecha: 2026-10-28. Complementa ADR-0007 y ADR-0013.

## Contexto

Analizar unas 95 000 fotos y videos (unos 500 GB en discos mecánicos) lleva horas. Hasta ahora
el análisis, la importación y Eliminar clones solo se podían cancelar, y si la app se cerraba
a mitad del análisis, volver a analizar empezaba de cero: se releía y se volvía a hashear
todo. El usuario quiere poder pausar los trabajos largos (por ejemplo, para usar el disco en
otra cosa), no perder trabajo al cerrar la app y ver qué está haciendo la importación.

## Decisión

### Control del trabajo: cancelar, pausar y registrar

`Cancel` pasa de ser una bandera atómica a `JobControl` (`acervo-core::model`), que conserva
`load`/`store` con el mismo sentido y agrega:

- **Pausa** con `Mutex<bool>` + `Condvar`. Quien trabaja llama a `wait_if_paused()` antes de
  empezar cada archivo; devuelve `false` si se canceló. Cancelar notifica a quien espera, así
  que cancelar en pausa termina enseguida. No hay esperas con tiempo: el aviso se ordena con
  el candado.
- **Registro de actividad**: un destino opcional (`set_log_sink`) al que el núcleo envía líneas
  `info`/`warn`/`error`. Sin destino, las líneas se descartan.

Dónde se respeta la pausa, siempre **entre archivos**:

| Trabajo | Punto de pausa | Lo que termina antes de detenerse |
|---|---|---|
| Escaneo | antes de cada carpeta | nada |
| Análisis | lectores, antes de leer cada archivo; hilos de CPU, antes de procesar cada uno | la lectura en curso de cada lector |
| Importación | antes de cada operación (desde ADR-0018, antes de cada unidad de cada hilo) | la copia o el movimiento en curso, con su verificación y su cierre en el diario |
| Eliminar clones (preparar y eliminar) | antes de cada archivo | el traslado o la eliminación en curso, con su verificación |

La comparación byte a byte de duplicados y el cálculo de parecidas no se pausan: son cortos
frente a la lectura. Deshacer y ajustar fechas tampoco (no tenían cancelación).

En la aplicación, `job_pause` y `job_resume` cambian la pausa del trabajo en curso, la anotan
en el registro y vuelven a emitir el último `job-progress` con `paused: true/false`; todo
avance lleva ese campo. Iniciar un trabajo limpia la pausa. En la interfaz, junto a Cancelar
hay un botón Pausar/Reanudar y el avance dice "En pausa".

### Tiempo restante con pausas

`src/lib/eta.ts` trata un avance con `paused` como pausa explícita: el tiempo restante pasa a
"En pausa", la velocidad no se muestra, el tiempo en pausa no cuenta como trabajo ni como
transcurrido, y al reanudar la velocidad se vuelve a medir desde ese momento. Así una pausa
de una hora no hunde la velocidad ni infla la estimación.

### Caché persistente del análisis

`acervo-core::analysis_cache` guarda en `%LOCALAPPDATA%\Acervo\cache\analisis.db` (junto a
las miniaturas) el resultado de cada archivo analizado: hash, metadatos completos, error de
metadatos, dHash, medidas de la miniatura y si tenía miniatura.

- **Clave**: ruta normalizada (`scan::path_key`: absoluta, minúsculas, `\`) más tamaño y fecha
  de modificación. Si cambia cualquiera de las tres, el archivo se relee. Un archivo sin
  fecha de modificación no se guarda.
- **Acierto**: se toma de la caché sin abrir el archivo. Se descarta (y se relee) si la entrada
  no se puede leer o si tenía miniatura y la miniatura ya no está en la caché de miniaturas.
  La fecha del XML de Sony se vuelve a leer siempre (es un archivo aparte y pequeño).
  `content_id` nunca sale de la caché: lo asigna `dedupe` en cada análisis.
- **Escritura incremental**: los resultados se escriben en transacciones de 256 o cada 5 s, en
  modo WAL. Un cierre abrupto pierde como mucho el último lote. Cancelar también guarda lo
  hecho. Los archivos que no se pudieron leer no se guardan: se reintentan.
- **Robustez**: un archivo dañado o con un esquema desconocido se elimina y se crea de nuevo
  (es un archivo propio de la app, solo optimización). Una versión distinta del núcleo o de
  `ANALYSIS_REV` vacía las entradas, para que un cambio en cómo se leen los metadatos o se
  calcula el dHash nunca use datos viejos. Si la caché no se puede abrir, se analiza sin ella.
- **Avance**: los totales de la etapa de análisis cuentan solo lo que se lee; los aciertos se
  informan en el registro. Así el tiempo restante mide trabajo de verdad.
- **Codificación**: los metadatos se guardan como JSON escrito a mano en el núcleo
  (`acervo-meta` no depende de serde, y así sigue). Una prueba recorre todos los formatos,
  orígenes de fecha y campos.

**La caché es solo una optimización del análisis.** No cambia ninguna verificación:

- La importación copia a `.acervo-parcial`, rehashea la copia y la compara con el hash del
  análisis; en el mismo volumen, renombra y rehashea el destino. Si el origen cambió sin
  cambiar tamaño ni fecha (lo único que la caché no ve), la verificación falla y ese archivo
  no se importa (prueba `importing_from_a_cached_analysis_still_verifies_every_copy`).
- Mover entre volúmenes compara byte a byte contra el origen antes de eliminarlo.
- `dedupe` confirma byte a byte todo duplicado, venga el hash de la caché o no.
- Eliminar clones compara byte a byte contra el maestro al preparar y otra vez al eliminar.

Un plan hecho con la caché es idéntico al hecho sin ella (prueba
`plans_with_and_without_the_cache_are_identical`, sobre el mundo realista de las pruebas de
punta a punta).

### Reanudar después de un cierre

- **Análisis**: volver a analizar las mismas carpetas toma de la caché todo lo ya analizado y
  lee solo lo que faltaba o cambió.
- **Importación**: el diario (ADR-0007) ya cubre un cierre a mitad: al abrir la biblioteca, las
  operaciones pendientes se completan o se revierten. Para terminar la importación se vuelve
  a importar desde las mismas carpetas: el análisis sale de la caché y lo ya importado queda
  como "ya en la biblioteca" (comparado byte a byte), así que solo se trae lo que faltaba.
  En modo mover, lo ya movido ya no está en el origen.

### Registro de actividad

Cada trabajo largo (análisis, importación, Eliminar clones) instala un destino de registro
mientras dura:

- **Qué se registra**: inicio con carpetas y modo; discos y lectores; archivos analizados o
  tomados de la caché (estos en una línea resumen); errores con ruta y motivo; duplicados y
  parecidas encontrados; cada archivo copiado o movido y verificado; orígenes quitados o
  conservados; preparados y eliminados; pausa, reanudación y cancelación; resumen final.
  **Nunca** el contenido de un archivo; las rutas sí (todo es local).
- **Archivo**: uno por trabajo en `%LOCALAPPDATA%\com.kakas.acervo\registros\`, junto al
  registro de diagnóstico, con nombre `AAAA-MM-DD HH.MM.SS <trabajo>.log` en hora local. Se
  conservan los últimos 20; la rotación solo toca archivos `.log` de esa carpeta.
- **Interfaz**: el evento `job-log` lleva lotes cada 200 ms. Si en un intervalo se acumulan más
  de 2000 líneas, van las últimas con un aviso de cuántas se omitieron (el archivo tiene
  todas). El panel plegable "Registro" guarda las últimas 2000 líneas, sigue el final salvo
  que el usuario haya subido a leer y tiene el filtro "Solo errores y avisos". El botón
  "Abrir carpeta de registros" llama a `logs_open_folder`, que abre la carpeta desde Rust: la
  interfaz no necesita permisos nuevos.

## Consecuencias

- Pausar nunca deja un archivo a medias: la operación en curso termina con su verificación y
  su registro en el diario.
- Volver a analizar después de cancelar o de cerrar la app cuesta segundos para lo que no
  cambió, en lugar de horas.
- La caché ocupa unos cientos de bytes por archivo (decenas de MB para 100 000 archivos). Las
  entradas de archivos que ya no existen no se limpian; si hiciera falta, se puede borrar el
  archivo sin perder nada.
- Un archivo modificado sin cambiar tamaño ni fecha de modificación se toma de la caché con
  datos viejos; la importación lo detecta y no lo importa. Se aceptó frente a guardar un
  identificador de archivo, que no cambia ese caso.
- Sin dependencias nuevas: `rusqlite` y `serde_json` ya estaban en el núcleo.
- Pruebas: pausa y cancelación del control (`model.rs`), del análisis (`pipeline/io_tests.rs`)
  y de la importación (`tests/exec_pause.rs`), todas con esperas acotadas; caché
  (`analysis_cache/tests.rs`, `tests/e2e_cache.rs`); lotes, tope y rotación del registro
  (`src-tauri/src/activity/tests.rs`); tiempo restante en pausa y registro en la interfaz
  (`eta.test.ts`, `activityLog.test.ts`).

## Trabajos largos visibles fuera de su pantalla (2026-10-29)

- Mientras un trabajo largo reserva `begin_job` (análisis, importación, deshacer, liberar,
  verificar) el equipo no entra en suspensión: el guardián del trabajo llama a
  `SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED)` en el hilo del trabajo y lo
  restablece al soltarse, también si el trabajo entra en pánico (`src-tauri/src/power.rs`).
  Las conversiones de video que el usuario espera en el visor hacen lo mismo. Se usa la
  función de Win32 directamente, sin dependencias nuevas.
- El avance se ve con la ventana minimizada: porcentaje en el botón de la barra de tareas
  (`set_progress_bar`, en pausa con el estado "Paused") y en el título, "42 % · Importando ·
  Acervo" (`src-tauri/src/taskbar.rs`, con los mismos pesos de etapa que la interfaz). Solo se
  toca la ventana cuando cambia lo que se ve, y al terminar vuelve a "Acervo".
- En la interfaz, el trabajo en curso vive fuera de las pantallas (`src/jobStore.ts`): la barra
  lateral muestra el avance junto a la sección del trabajo, "Cambiar de biblioteca" se
  deshabilita mientras corre y Cancelar pide confirmación tras un minuto de trabajo,
  explicando qué queda hecho.
