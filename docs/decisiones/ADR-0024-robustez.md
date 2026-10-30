# ADR-0024: robustez ante trabajos vivos, cierres abruptos y códecs que fallan

Estado: aceptada. Fecha: 2026-10-29. Complementa ADR-0007, ADR-0010, ADR-0017, ADR-0018 y
ADR-0021.

## Contexto

Una auditoría de solo lectura encontró caminos por los que Acervo podía perder el rastro de un
original, congelar la ventana o caerse sin dejar registro:

- Reabrir, crear o cerrar una biblioteca con un trabajo en curso corría la recuperación
  (ADR-0007) sobre ese trabajo vivo: podía dejar un original movido dentro de la biblioteca sin
  su ítem o borrar un `.acervo-parcial` que se estaba escribiendo.
- Las alertas graves de la recuperación (un origen eliminado cuya copia falta o no coincide)
  solo iban a `eprintln!`, que en la versión publicada no se ve.
- Tras un error grave a mitad de una importación se volvía a ofrecer el mismo plan, ya
  parcialmente ejecutado; la sesión de importación tampoco sabía de qué biblioteca era.
- Comandos síncronos (hilo de la ventana) esperaban la base o hacían trabajo pesado.
- Sin tope de tiempo para WIC y el Shell, sin tope de píxeles, un hilo por petición del
  protocolo y pánicos que mataban hilos de fondo en silencio. Una violación de acceso dentro
  de un códec cerraba la app sin rastro y, al reiniciar, volvía a caer con el mismo archivo.

## Decisión

### 1. Una biblioteca, una instancia (núcleo)

`Library` mantiene un bloqueo exclusivo de `.acervo/lock` (`File::try_lock`, que en Windows
es `LockFileEx`) mientras vive. `Library::open` y `Library::create` fallan con
`Error::Locked` si otra instancia lo tiene, antes de abrir la base y de recuperar. En la app,
abrir, crear y cerrar reservan el trabajo (`begin_job`): con uno en curso se niegan con un
mensaje claro. Al abrir se suelta primero la biblioteca actual y se espera hasta 15 s a que el
trabajador o el protocolo suelten la instancia anterior.

### 2. La recuperación se ve

`LibraryInfo` trae el informe de la recuperación (`recovery`) cuando hay alertas o problemas;
la interfaz muestra un diálogo bloqueante con texto breve y la lista (hasta 8; el resto queda
en `registro.log`). Todo lo que la recuperación hizo se anota en `registro.log`.

### 3. Importación interrumpida

Un error grave después de crear el lote devuelve `Error::Interrupted`: antes, con todos los
hilos terminados, se corre la misma recuperación de la apertura para cerrar el lote. La app no
restaura el plan en ese caso (sí cuando el error fue previo a empezar) y la interfaz vuelve al
paso de origen con el error a la vista. La sesión guarda la raíz y la generación de la apertura
de la biblioteca; un plan nunca se ejecuta en otra.

### 4. Nada pesado en el hilo de la ventana

Los comandos de la sesión de importación, `video_status`, `video_cancel`, cerrar biblioteca y
guardar ajustes son asíncronos (`spawn_blocking`). El espacio libre se guarda 30 s. Una prueba
revisa el código y falla si un comando síncrono toca la base, la biblioteca o la sesión. El
protocolo busca los archivos de la revisión por hash con un índice, no recorriendo el análisis.

### 5. Códecs con tope

- WIC y el Shell corren en un hilo propio con tope de 90 s; pasado el tope se abandona el hilo
  y el archivo queda sin miniatura. En el análisis eso implica copiar el contenido leído para
  ese hilo (no puede apuntar a memoria de quien llama si se abandona).
- WIC rechaza imágenes de más de 250 MP antes de decodificarlas enteras (salvo que el códec
  las reduzca por sí mismo); se cae a la vista previa incrustada o al Shell.
- La resolución completa del visor baja a 12000 px de lado; una imagen nativa de más de 64 MB
  no se carga entera para el zoom (se sirve la versión decodificada en caché).

### 6. Cierres abruptos y pánicos

- El trabajador marca `thumb_state`/`faces_state` como "en proceso" (3), confirmado, antes de
  decodificar; al abrir la biblioteca lo que quedó así pasa a fallido. Un códec que rompe la
  memoria no provoca un bucle de caídas en cada arranque.
- Un filtro de excepciones no manejadas (`SetUnhandledExceptionFilter`) escribe en
  `registro.log` el código, la dirección y el módulo de una caída nativa antes de que Windows
  cierre la app.
- Pánicos: el trabajador sobrevive a un paso que falla (lo anota, marca fallido lo que estaba
  en proceso y espera, con espera creciente); el análisis convierte un pánico con un archivo en
  un error de ese archivo y devuelve su memoria reservada con un guardián; el protocolo
  siempre responde (500); el registro de actividad y las conversiones de video no mueren por un
  pánico; los comandos síncronos que quedan devuelven error en vez de cerrar la app.
- La versión publicada lleva tablas de líneas (`debug = "line-tables-only"`) para que las trazas
  de `registro.log` digan archivo y línea. El PDB no va en el instalador: este solo lleva lo
  que lista `bundle.resources`.

### 7. Protocolo acotado

Dos grupos fijos de hilos (4 para vistas previas, resolución completa y caras; 8 para
miniaturas y video), como mucho dos decodificaciones grandes a la vez y una sola preparación
por recurso (la segunda petición espera y lo toma de la caché). Toda respuesta de video, sea
cual sea la forma del `Range`, se recorta a un bloque de 4 MB.

### 8. Menos esperas y menos ruido

- El motor de caras se crea fuera del candado que consulta su estado.
- Reagrupar caras carga los rechazos una vez (antes, una consulta por cara y persona) y no
  corre dos veces a la vez.
- Los eventos `job-progress` se limitan a unos 10 por segundo; los cambios de etapa, el final
  de la etapa y la pausa siempre pasan, y al terminar el trabajo se emite el último retenido.
- Los errores que antes se descartaban (miniaturas y caras fallidas con su motivo, reagrupar)
  van a `registro.log`. Una configuración dañada se aparta como `config.json.bad` y al guardar
  se sincroniza al disco antes de reemplazar.

### 9. Interfaz

Cada vista tiene su propio límite de errores; Importar retoma, al montarse de nuevo, el
análisis o la importación en curso o el plan pendiente (`app_state` devuelve `busyJob`, `busy`
y `hasSession`); una promesa rechazada sin atender muestra un aviso.

## Lo que no se hizo

- Marca de "intentando" en la caché del análisis: el análisis no se reintenta solo (lo inicia
  el usuario) y anotar cada archivo antes de leerlo costaría una escritura confirmada por
  archivo. La caída nativa queda en `registro.log` con el módulo culpable.
- Servir la resolución completa por partes: el protocolo de Tauri entrega el cuerpo entero; se
  acota por tamaño.

## Verificación

Automática: bloqueo de la biblioteca y fallido al abrir (`library.rs`), importación
interrumpida sin huérfanos (`tests/exec_import.rs`), pánico por archivo en el análisis
(`pipeline/io_tests.rs`), tope de píxeles (`acervo-win/tests/imaging.rs`), tope de tiempo
(`acervo-win/src/platform.rs`), rangos, grupos de hilos, semáforo y peticiones repetidas
(`protocol.rs`), limitador de avance (`state.rs`), sesión con dueño e índice por hash
(`session/tests.rs`), revisión de comandos síncronos y de las reservas de trabajo
(`commands.rs`), descripción de excepciones nativas (`crashlog.rs`), configuración dañada
(`config.rs`), rechazos de caras (`db/faces.rs`) y, en la interfaz, el aviso de recuperación
y la rehidratación de Importar (`recovery.test.ts`, `importFlow.test.ts`).

`AppState` no se puede crear en una prueba (arrastra la ventana de Tauri y el ejecutable de
pruebas no carga sin el manifiesto de la app), así que el trabajador ante un pánico y la
negativa a cambiar de biblioteca con un trabajo en curso se verifican a mano:

1. Abrir una biblioteca de prueba, empezar un análisis grande y pulsar "Cambiar de
   biblioteca": aparece el aviso de que hay un trabajo en curso y la biblioteca sigue abierta.
2. Con una importación en curso, recargar la ventana y pulsar "Cambiar de biblioteca" otra
   vez: se niega igual (la reserva vive en el backend, no en la pantalla).
3. Durante un análisis, recargar la ventana (Ctrl+R en desarrollo): Importar vuelve a mostrar
   el avance y, al terminar, el plan.
