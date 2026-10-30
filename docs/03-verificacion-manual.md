# Acervo: verificación manual

Lo que no cubren las pruebas automáticas (interfaz real, hardware, archivos de cámara reales,
instalador). Cada paso es reproducible. La sección 1 la ejecutó la integración (pista G1) en
una carpeta temporal; las secciones 2 a 6 quedan para el usuario con sus archivos.

## 1. Recorrido automatizado de la app real (hecho)

Cómo repetirlo:

```powershell
pnpm tauri build
powershell -File scripts\e2e\run.ps1 -Exe target\release\Acervo.exe
```

`scripts/e2e/run.ps1` crea una carpeta temporal, la monta como unidad virtual (`subst X:`),
genera los archivos de prueba con `make-fixtures.ps1` (System.Drawing + `exif.py`, solo
biblioteca estándar) y corre `e2e.mjs` con `APPDATA` y `LOCALAPPDATA` temporales: nada toca
carpetas ni perfiles reales. `e2e.mjs` arranca el exe, se conecta a WebView2 por el protocolo
DevTools (`WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9334`), llama a los
comandos reales por IPC como lo hace la interfaz, hace un doble clic real con el ratón para
abrir el visor y guarda capturas de pantalla.

Archivos de prueba: foto Sony con EXIF y una copia idéntica con otro nombre en otra carpeta;
dos fotos distintas del mismo segundo de dos cámaras; un retrato real (dominio público, NASA)
con EXIF y su versión reducida a la mitad sin EXIF; un PNG sin fecha; una captura con fecha en
el nombre; un `.txt`.

**Resultado del 2026-10-27**: 59 comprobaciones, 0 fallas, tanto con
`target\release\Acervo.exe` como con la app **instalada** desde el NSIS (instalación silenciosa
`/S /D=<carpeta temporal>`, luego desinstalación silenciosa: no quedaron ni la carpeta, ni la
entrada de "Agregar o quitar programas", ni el acceso del menú Inicio; la biblioteca de prueba
quedó intacta). Lo verificado:

- Biblioteca: se crea con `.acervo/acervo.db`; no se crea sobre una carpeta con archivos.
- Análisis: 6 medios a importar, 1 duplicado exacto con otro nombre (el de ruta más larga), la
  versión reducida sin EXIF como clon "reescalada" del retrato, 1 sin fecha, 1 captura, el
  `.txt` como "otro archivo"; carpetas y espacio libre; familia de clones.
- Protocolo `acervo://`: miniatura por hash durante la revisión y en la biblioteca, vista previa
  por id, recorte de cara; una ruta con `..` se rechaza.
- Importar copiando: 6 importados sin fallas; los originales quedan bit a bit iguales; nombres
  `2019\03\2019-03-12 18.42.07.jpg`, mismo segundo de dos cámaras `09.00.00.jpg` y
  `09.00.00_2.jpg`, `Capturas\2022\07\...`, `Sin fecha\dibujo.png`; la copia es idéntica al
  original.
- Consultas: 6 resultados, sin fecha al final; facetas de cámara; detalle con cámara,
  calificación y fuente de la fecha.
- Metadatos: etiqueta, calificación y descripción van al `.xmp` pareja y la foto no cambia;
  filtro por etiqueta.
- Caras: el trabajador en segundo plano detecta la cara del retrato en la GPU (RTX 5060); grupo
  sin nombre; asignar nombre crea la persona; filtro por persona; el nombre queda en el `.xmp`.
- Interfaz: biblioteca con miniaturas reales y línea de tiempo, visor (doble clic real) con la
  caja de la cara nombrada y los metadatos, Personas, Historial y Ajustes; sin errores de
  consola.
- Eliminar clones: reparto por clase y disco; preparar aparta 2 clones; deshacer la preparación
  los devuelve; una cantidad mal escrita no elimina nada; con la cantidad exacta elimina 2; los
  7 archivos que no eran clones siguen en su lugar y el maestro está intacto.
- Mover en el mismo disco: 6 importados; el maestro sale del origen; los clones no se tocan;
  deshacer deja el origen bit a bit como estaba y la biblioteca vacía.
- Reabrir la biblioteca conserva los ítems; recientes.

Observación: en una unidad `subst`, `GetVolumePathNameW` devuelve la carpeta superior
existente (`X:\run1\`) en vez de la raíz, así que la carpeta de preparación de Eliminar clones
quedó en `X:\run1\Acervo - clones por eliminar\`; en un disco real es `D:\Acervo - clones por
eliminar\`. Sigue en la misma unidad, que es lo que exige la seguridad (renombre sin copiar).

No cubierto por el recorrido: el diálogo nativo para elegir carpetas (se reemplazó por la
llamada directa al comando), la pantalla de revisión del plan con datos reales (requiere el
diálogo) y la reproducción de video (no hay videos en los archivos de prueba).

## 2. Archivos reales de la Sony a6000

Copia (no muevas) una muestra de una tarjeta a una carpeta de prueba, por ejemplo
`D:\prueba-acervo\tarjeta`, con: algunos `DSCxxxxx.ARW` con su `DSCxxxxx.JPG`, videos AVCHD
(`PRIVATE\AVCHD\BDMV\STREAM\0000x.MTS`) y, si hay, XAVC S (`PRIVATE\M4ROOT\CLIP\C000x.MP4` con
su `C000xM01.XML`). Crea una biblioteca nueva vacía en `D:\prueba-acervo\biblioteca`.

1. Importar en modo **Copiar** la carpeta `tarjeta`.
2. En la revisión, comprobar:
   - Cada ARW es maestro y su JPG aparece en **Clones** como "JPG gemelo".
   - Los `.MTS` tienen fecha y hora de grabación (no "Sin fecha") y su nombre es
     `AAAA-MM-DD hh.mm.ss.mts`, no `00001`.
   - Los `C000x.MP4` tienen fecha y su XML aparece en **Compañeros**.
   - Las miniaturas de ARW se ven y con la orientación correcta (fotos verticales de pie).
3. Importar. Abrir el Explorador en la biblioteca y comprobar carpetas `AAAA\MM` y nombres.
4. Comparar con el reloj de la cámara: la hora del nombre debe ser la que mostraba la cámara.
5. Abrir un ARW en el visor: vista previa nítida; panel con cámara, lente, ISO, exposición.
6. Abrir un MTS: debe ofrecer "Abrir con la app del sistema" y abrir el reproductor.

## 3. HEIC y videos de teléfono

1. Importar una carpeta con `.HEIC` de iPhone (y sus `.MOV` de Live Photo si los hay).
2. Comprobar miniaturas y orientación; los `.MOV` cortos aparecen como compañeros de su foto.
3. Videos `.MP4` del teléfono: fecha correcta (hora local, no UTC) y reproducción en el visor.

## 4. Mover entre dos discos

Con dos discos distintos (por ejemplo, origen en `E:` y biblioteca en `D:`), con una copia de
prueba, nunca con originales únicos:

1. Importar en modo **Mover**. El informe debe decir "Movidos desde otro disco: N".
2. Comprobar que los originales ya no están en `E:` y que la biblioteca en `D:` los tiene.
3. Historial, **Deshacer** ese lote: los archivos vuelven a `E:` con el mismo contenido.

## 5. Eliminar clones en un disco de origen

1. Tras una importación con duplicados, abrir **Eliminar clones** desde el Historial.
2. Revisar lado a lado las clases que lo exigen y **Preparar**: los clones pasan a
   `<disco>:\Acervo - clones por eliminar\<lote>\...`. Comprobar en el Explorador.
3. **Deshacer** la preparación: vuelven a su lugar. Preparar otra vez.
4. Escribir una cantidad distinta: el botón no se habilita. Escribir la exacta y eliminar.

## 6. Instalador

1. Ejecutar `Acervo_0.1.0_x64-setup.exe` (NSIS, sin permisos de administrador): español,
   imágenes de Acervo, licencia MIT, acceso en el menú Inicio.
2. Abrir Acervo desde el menú Inicio; crear una biblioteca; comprobar que las caras se detectan
   (Ajustes o Personas muestran el dispositivo: GPU o CPU).
3. Desinstalar desde Configuración de Windows: la carpeta de la app desaparece; la biblioteca
   y `%APPDATA%\Acervo` se conservan.
4. Repetir con `Acervo_0.1.0_x64_es-ES.msi` (pide administrador, instala en Archivos de
   programa).

## 7. Reproducción de videos (ADR-0021)

Con una biblioteca de prueba que tenga al menos un MOV H.264, un MOV HEVC de teléfono grabado
en vertical, un MTS de la a6000, un AVI y un MPG:

1. Abrir el MOV H.264 en el visor: se reproduce enseguida, sin aviso de conversión.
2. Abrir el MTS: aparece la miniatura con "Preparando una copia compatible… N %" y el motivo;
   al terminar se reproduce. Cerrar y volver a abrir: se reproduce al instante.
3. Abrir el MOV vertical: se ve derecho (directo o, si el equipo no reproduce HEVC, con la copia).
4. Abrir el AVI y cerrar el visor a mitad de la conversión: en
   `%LOCALAPPDATA%\Acervo\cache\videos` no queda ningún `.tmp` pasados unos segundos.
5. Abrir un MP4 cortado (copiar solo la primera mitad de un MP4 a la biblioteca de prueba):
   el visor dice que el archivo está incompleto y ofrece "Abrir con la app de Windows".
6. Ajustes, activar "Copias de video compatibles en segundo plano": con la app quieta, las
   copias aparecen de a una en la carpeta de la caché; al iniciar una importación se detienen.

## 8. Rendimiento con discos mecánicos (ADR-0023)

Con una biblioteca de prueba en un disco mecánico y una carpeta de prueba (no la biblioteca
real) en otro disco mecánico, con unos cuantos videos de varios GB y algunos cientos de fotos:

1. Importar en modo mover y abrir el Administrador de tareas, pestaña Rendimiento: mientras se
   verifica un video grande, los dos discos deben leer a la vez (antes se turnaban), y el disco
   de la biblioteca no debe volver a leer el video entero entre la copia y la verificación.
2. Con caras activadas y la cola de caras con pendientes, iniciar la importación: el contador
   de caras deja de avanzar mientras dura y se retoma solo al terminar.
3. Comparar el registro de actividad (`registros\*importacion.log`) con el de la corrida de
   octubre (`docs/rendimiento-2026-10.md`): archivos por segundo en las fotos chicas y MB/s en
   los videos grandes.
4. Desconectar la corriente (o forzar el cierre de la app) a mitad de una importación y volver
   a abrir: la recuperación da por hechas las operaciones terminadas, sin alertas.

## 9. Mejorar calidad de videos (ADR-0022)

Con una biblioteca de prueba (nunca la real) que tenga un MTS 1080i, un AVI o MPG de 576i y un
3GP de teléfono de 176x144 o 320x240:

1. En el panel de NVIDIA, "Mejora de video RTX", activar "Superresolución".
2. Abrir el MTS en el visor y elegir "Mejorar calidad": el diálogo dice "Superresolución RTX
   disponible en NVIDIA GeForce RTX 5060" y la vista previa muestra desentrelazar y el tamaño
   de salida. Mejorar: el avance crece, Pausar espera al final del video y Cancelar lo detiene
   sin dejar `.acervo-parcial` en la carpeta.
3. Al terminar, el visor muestra la versión "(mejorada)"; en "Versiones de esta toma" pasar al
   original y comparar: sin peine en los movimientos, menos ruido y bordes más definidos.
4. Seleccionar el AVI y el 3GP en la biblioteca, "Mejorar calidad": se mejoran de a uno; el
   registro dice para cada uno si la superresolución actuó. El 3GP muestra la nota de que se
   agranda primero con el escalado común.
5. Repetir con la superresolución apagada en el panel de NVIDIA: el resultado avisa que la
   superresolución no cambió la imagen.
6. Historial: deshacer el lote "Mejora de videos": las versiones desaparecen y los originales
   siguen iguales (comparar su hash con `certutil -hashfile`).
