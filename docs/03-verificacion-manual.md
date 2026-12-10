# Acervo: manual verification

What the automated tests do not cover (the real interface, hardware, real camera files, the
installer). Each step is reproducible. Section 1 was run by the integration (track G1) in a
temporary folder; sections 2 to 6 are left for the user, with their own files.

The application interface is in Spanish on purpose. Where this document quotes a label or
message from the interface, the Spanish text is kept and its English meaning is given in
parentheses the first time it appears.

## 1. Automated walkthrough of the real app (done)

How to repeat it:

```powershell
pnpm tauri build
powershell -File scripts\e2e\run.ps1 -Exe target\release\Acervo.exe
```

`scripts/e2e/run.ps1` creates a temporary folder, mounts it as a virtual drive (`subst X:`),
generates the test files with `make-fixtures.ps1` (System.Drawing + `exif.py`, standard
library only) and runs `e2e.mjs` with temporary `APPDATA` and `LOCALAPPDATA`: nothing touches
real folders or profiles. `e2e.mjs` starts the exe, connects to WebView2 through the DevTools
protocol (`WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9334`), calls the
real commands over IPC just as the interface does, performs a real mouse double click to open
the viewer and saves screenshots.

Test files: a Sony photo with EXIF and an identical copy with another name in another folder;
two different photos from the same second from two cameras; a real portrait (public domain,
NASA) with EXIF and its half-size version without EXIF; a PNG with no date; a screenshot with
the date in the name; a `.txt`.

**Result of 2026-10-27**: 59 checks, 0 failures, both with `target\release\Acervo.exe` and
with the app **installed** from the NSIS installer (silent install `/S /D=<temporary folder>`,
then silent uninstall: neither the folder, nor the "Add or remove programs" entry, nor the
Start menu shortcut remained; the test library was left intact). What was verified:

- Library: it is created with `.acervo/acervo.db`; it is not created over a folder with files.
- Analysis: 6 media files to import, 1 exact duplicate with another name (the one with the
  longer path), the half-size version without EXIF as a "rescaled" clone of the portrait, 1
  with no date, 1 screenshot, the `.txt` as an "other file"; folders and free space; clone
  family.
- `acervo://` protocol: thumbnail by hash during review and in the library, preview by id,
  face crop; a path with `..` is rejected.
- Import by copying: 6 imported with no failures; the originals remain bit for bit equal;
  names `2019\03\2019-03-12 18.42.07.jpg`, same second from two cameras `09.00.00.jpg` and
  `09.00.00_2.jpg`, `Capturas\2022\07\...`, `Sin fecha\dibujo.png`; the copy is identical to
  the original.
- Queries: 6 results, undated ones at the end; camera facets; detail with camera, rating and
  date source.
- Metadata: tag, rating and description go to the sidecar `.xmp` and the photo does not
  change; filter by tag.
- Faces: the background worker detects the portrait's face on the GPU (RTX 5060); unnamed
  group; assigning a name creates the person; filter by person; the name is stored in the
  `.xmp`.
- Interface: library with real thumbnails and timeline, viewer (real double click) with the
  named face box and the metadata, People, History and Settings; no console errors.
- `Eliminar clones` (Delete clones): split by class and drive; preparing sets aside 2 clones;
  undoing the preparation returns them; a mistyped quantity deletes nothing; with the exact
  quantity it deletes 2; the 7 files that were not clones remain in place and the master is
  intact.
- Move on the same drive: 6 imported; the master leaves the source; the clones are not
  touched; undo leaves the source bit for bit as it was and the library empty.
- Reopening the library keeps the items; recent libraries.

Observation: on a `subst` drive, `GetVolumePathNameW` returns the existing parent folder
(`X:\run1\`) instead of the root, so the staging folder of `Eliminar clones` ended up at
`X:\run1\Acervo - clones por eliminar\` ("Acervo - clones to delete"); on a real drive it is
`D:\Acervo - clones por eliminar\`. It stays on the same drive, which is what safety requires
(rename without copying).

Not covered by the walkthrough: the native dialog for choosing folders (replaced by a direct
call to the command), the plan review screen with real data (it requires the dialog) and video
playback (there are no videos in the test files).

## 2. Real files from the Sony a6000

Copy (do not move) a sample from a card to a test folder, for example
`D:\prueba-acervo\tarjeta`, with: some `DSCxxxxx.ARW` with their `DSCxxxxx.JPG`, AVCHD videos
(`PRIVATE\AVCHD\BDMV\STREAM\0000x.MTS`) and, if there are any, XAVC S
(`PRIVATE\M4ROOT\CLIP\C000x.MP4` with its `C000xM01.XML`). Create a new empty library at
`D:\prueba-acervo\biblioteca`.

1. Import the `tarjeta` folder in **Copiar** (Copy) mode.
2. In the review, check:
   - Each ARW is a master and its JPG appears under **Clones** as "JPG gemelo" (twin JPG).
   - The `.MTS` files have a recording date and time (not "Sin fecha" (No date)) and their
     name is `YYYY-MM-DD hh.mm.ss.mts`, not `00001`.
   - The `C000x.MP4` files have a date and their XML appears under **Compañeros**
     (Companions).
   - The ARW thumbnails are visible and with the correct orientation (vertical photos
     upright).
3. Import. Open Explorer on the library and check the `YYYY\MM` folders and names.
4. Compare with the camera clock: the time in the name must be the one the camera displayed.
5. Open an ARW in the viewer: sharp preview; panel with camera, lens, ISO, exposure.
6. Open an MTS: it must offer "Abrir con la app del sistema" (Open with the system app) and
   open the player.

## 3. HEIC and phone videos

1. Import a folder with iPhone `.HEIC` files (and their Live Photo `.MOV` files, if any).
2. Check thumbnails and orientation; the short `.MOV` files appear as companions of their
   photo.
3. Phone `.MP4` videos: correct date (local time, not UTC) and playback in the viewer.

## 4. Move between two drives

With two different drives (for example, source on `E:` and library on `D:`), with a test copy,
never with sole originals:

1. Import in **Mover** (Move) mode. The report must say "Movidos desde otro disco: N" (Moved
   from another drive: N).
2. Check that the originals are no longer on `E:` and that the library on `D:` has them.
3. History, **Deshacer** (Undo) that batch: the files return to `E:` with the same content.

## 5. Eliminar clones on a source drive

1. After an import with duplicates, open **Eliminar clones** from History.
2. Review side by side the classes that require it and **Preparar** (Prepare): the clones move
   to `<drive>:\Acervo - clones por eliminar\<batch>\...`. Check in Explorer.
3. **Deshacer** the preparation: they return to their place. Prepare again.
4. Type a different quantity: the button is not enabled. Type the exact one and delete.

## 6. Installer

1. Run `Acervo_0.1.0_x64-setup.exe` (NSIS, no administrator permissions): Spanish, Acervo
   images, MIT license, Start menu shortcut.
2. Open Acervo from the Start menu; create a library; check that faces are detected (Settings
   or People show the device: GPU or CPU).
3. Uninstall from Windows Settings: the app folder disappears; the library and
   `%APPDATA%\Acervo` are kept.

## 7. Video playback (ADR-0021)

With a test library that has at least one H.264 MOV, one HEVC MOV recorded vertically on a
phone, one MTS from the a6000, one AVI and one MPG:

1. Open the H.264 MOV in the viewer: it plays right away, with no conversion notice.
2. Open the MTS: the thumbnail appears with "Preparando una copia compatible… N %" (Preparing
   a compatible copy... N %) and the reason; when it finishes it plays. Close and reopen: it
   plays instantly.
3. Open the vertical MOV: it appears upright (directly or, if the machine does not play HEVC,
   with the copy).
4. Open the AVI and close the viewer halfway through the conversion: in
   `%LOCALAPPDATA%\Acervo\cache\videos` no `.tmp` remains after a few seconds.
5. Open a truncated MP4 (copy only the first half of an MP4 into the test library): the
   viewer says the file is incomplete and offers "Abrir con la app de Windows" (Open with the
   Windows app).
6. Settings, enable "Copias de video compatibles en segundo plano" (Compatible video copies
   in the background): with the app idle, the copies appear one at a time in the cache
   folder; when an import starts they stop.

## 8. Performance with mechanical drives (ADR-0023)

With a test library on a mechanical drive and a test folder (not the real library) on another
mechanical drive, with a few multi-GB videos and a few hundred photos:

1. Import in move mode and open Task Manager, Performance tab: while a large video is being
   verified, both drives must read at the same time (before, they took turns), and the
   library drive must not read the whole video again between the copy and the verification.
2. With faces enabled and the face queue with pending items, start the import: the face
   counter stops advancing while it lasts and resumes on its own when it finishes.
3. Compare the activity log (`registros\*importacion.log`) with the one from the October run
   (`docs/rendimiento-2026-10.md`): files per second for small photos and MB/s for large
   videos.
4. Cut the power (or force-close the app) halfway through an import and reopen: recovery marks
   the finished operations as done, with no alerts.

## 9. Video quality enhancement (ADR-0022)

With a test library (never the real one) that has a 1080i MTS, a 576i AVI or MPG and a phone
3GP of 176x144 or 320x240:

1. In the NVIDIA panel, "RTX video enhancement", enable "Super resolution".
2. Open the MTS in the viewer and choose "Mejorar calidad" (Improve quality): the dialog says
   "Superresolución RTX disponible en NVIDIA GeForce RTX 5060" (RTX super-resolution available
   on NVIDIA GeForce RTX 5060) and the preview shows deinterlacing and the output size.
   Improve: the progress grows, `Pausar` (Pause) waits until the end of the video and
   `Cancelar` (Cancel) stops it without leaving `.acervo-parcial` in the folder.
3. When it finishes, the viewer shows the "(mejorada)" (enhanced) version; in "Versiones de
   esta toma" (Versions of this shot) switch to the original and compare: no combing in
   movements, less noise and sharper edges.
4. Select the AVI and the 3GP in the library, "Mejorar calidad": they are enhanced one at a
   time; the log says for each one whether super-resolution acted. The 3GP shows the note that
   it is first enlarged with the common scaling.
5. Repeat with super-resolution turned off in the NVIDIA panel: the result warns that
   super-resolution did not change the image.
6. History: undo the "Mejora de videos" (Video enhancement) batch: the versions disappear and
   the originals stay the same (compare their hash with `certutil -hashfile`).

## Hardware tests before a release

On the development machine (GPU, Media Foundation encoders, Developer Mode on or an
administrator shell), run `cargo test --workspace -- --include-ignored`. Every ignored test must
pass: they fail, never skip, when the hardware is missing. `rtx_super_resolution_acts_from_the_measured_minimum_input`
also needs that no other app (a browser playing video, for example) is using RTX Video Super
Resolution at the same time, because the driver serves one video at a time.
