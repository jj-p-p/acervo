# Vetado previo: dependencias de la interfaz — 2026-10-27

Alcance: paquetes npm de la interfaz de Acervo (React + Vite + Tauri). Revisión de solo
lectura antes de instalar: registro npm (`registry.npmjs.org`: fecha de publicación,
publicador, attestations de provenance, scripts de instalación, dependencias), OSV
(`api.osv.dev/v1/querybatch`) y la auditoría previa de Rayao
(`C:\Users\kakas\dev\Rayao\docs\seguridad\auditoria-dependencias-2026-09-28.md`), que ya
vetó las mismas familias (React 19, Vite 8, plugins de Tauri 2). Fecha de referencia para el
cooldown de 7 días (ADR-0002): 2026-10-27, es decir, publicados el 2026-10-20 o antes.

## Veredicto por dependencia

| Paquete | Versión | Publicada | Licencia | Publicación | Scripts de instalación | Dependencias directas | OSV | Veredicto |
|---|---|---|---|---|---|---|---|---|
| `react` | 19.3.1 | 2026-10-14 | MIT | GitHub Actions con provenance | ninguno | ninguna | sin avisos | **Aceptar** |
| `react-dom` | 19.3.1 | 2026-10-14 | MIT | GitHub Actions con provenance | ninguno | `scheduler ^0.28.0` (mismo equipo, 2026-09-09) | sin avisos | **Aceptar** |
| `@tauri-apps/api` | 2.12.4 | 2026-10-14 | Apache-2.0 OR MIT | GitHub Actions con provenance | ninguno | ninguna | sin avisos | **Aceptar** |
| `@tauri-apps/plugin-dialog` | 2.8.3 | 2026-10-14 | MIT OR Apache-2.0 | GitHub Actions con provenance | ninguno | `@tauri-apps/api` | sin avisos | **Aceptar** |
| `@tauri-apps/plugin-opener` | 2.7.2 | 2026-10-14 | MIT OR Apache-2.0 | GitHub Actions con provenance | ninguno | `@tauri-apps/api` | sin avisos | **Aceptar** |
| `vite` (dev) | 8.3.4 | 2026-10-08 | MIT | GitHub Actions con provenance | ninguno | `postcss`, `rolldown`, `picomatch`, `tinyglobby`, `lightningcss`; opcional `fsevents` (solo macOS) | sin avisos | **Aceptar** |
| `@vitejs/plugin-react` (dev) | 6.1.2 | 2026-10-05 | MIT | GitHub Actions con provenance | ninguno | `@rolldown/pluginutils` | sin avisos | **Aceptar** |
| `typescript` (dev) | 6.0.3 | 2026-04-16 | Apache-2.0 | Microsoft (`typescript-bot`) | ninguno | ninguna | sin avisos | **Aceptar** (ver nota) |
| `@types/react` (dev) | 19.3.0 | 2026-09-09 | MIT | DefinitelyTyped (`types`) | ninguno | `csstype` | sin avisos | **Aceptar** |
| `@types/react-dom` (dev) | 19.3.0 | 2026-09-09 | MIT | DefinitelyTyped (`types`) | ninguno | ninguna | sin avisos | **Aceptar** |
| `@tauri-apps/cli` (dev) | 2.12.3 | 2026-10-14 | Apache-2.0 OR MIT | GitHub Actions con provenance | ninguno; binario nativo por plataforma vía `optionalDependencies` (`@tauri-apps/cli-win32-x64-msvc`) | ninguna | sin avisos | **Aceptar** |

## Notas

- **TypeScript 6.0.3 y no 7.0.2.** La 7 es el compilador nativo (Go) distribuido como 20
  binarios por plataforma en dependencias opcionales, sin provenance en el registro. La 6.0.3
  es JavaScript puro, la misma que usa Rayao, y cubre todo lo que necesita la interfaz.
- **`@tauri-apps/cli` 2.12.3 y no 2.12.4**: la 2.12.4 se publicó el 2026-10-21 y no cumple el
  cooldown.
- **React 19.3.1**: el 2026-10-14 React publicó a la vez 19.3.1, 19.2.9, 19.1.10 y 19.0.9
  (parches de seguridad en las ramas mantenidas). Se toma la más nueva de la rama actual.
- **Binarios nativos transitivos de Vite** (`rolldown` y `lightningcss` traen su binario por
  plataforma como dependencia opcional, sin `postinstall`): ya vetados en Rayao con Vite 8;
  pnpm 11 bloquea igual cualquier script de instalación (`allowBuilds: {}`).
- Lo que no se instala a propósito: librerías de componentes, router, estado global, iconos,
  virtualización y pruebas. Todo eso se escribe en el repo (ADR-0001) y las pruebas usan
  `node --test`.

## Resultado de la instalación

Ver el final de este archivo, completado después de `pnpm install`.

Instalación con `pnpm` 11.7.0 bajo `pnpm-workspace.yaml` (cooldown de 7 días, `allowBuilds: {}`):
63 paquetes en el lockfile, de los cuales 22 instalados en Windows x64 (el resto son binarios
de otras plataformas que pnpm no descarga). Ningún script de instalación se ejecutó ni se
aprobó. `pnpm audit`: "No known vulnerabilities found". Transitivos además de los de la tabla:
`scheduler 0.28.0`, `csstype 3.2.3`, `postcss 8.5.31`, `nanoid 3.3.20`, `picocolors 1.1.1`,
`source-map-js 1.2.2`, `rolldown 1.2.14` (+ `@rolldown/binding-win32-x64-msvc`,
`@oxc-project/types`, `@rolldown/pluginutils`), `lightningcss 1.33.0` (+
`lightningcss-win32-x64-msvc`, `detect-libc`), `tinyglobby 0.2.17`, `fdir 6.5.0`,
`picomatch 4.0.7`, `@tauri-apps/cli-win32-x64-msvc 2.12.3`. Todos son las mismas familias
vetadas en Rayao.
