# Prior vetting: interface dependencies (2026-10-27)

Scope: npm packages of the Acervo interface (React + Vite + Tauri). Read-only review before
installing: npm registry (`registry.npmjs.org`: publication date, publisher, provenance
attestations, install scripts, dependencies), OSV (`api.osv.dev/v1/querybatch`) and the earlier
Rayao audit (`<Rayao repo>\docs\seguridad\auditoria-dependencias-2026-09-28.md`), which already
vetted the same families (React 19, Vite 8, Tauri 2 plugins). Reference date for the 7-day
cooldown (ADR-0002): 2026-10-27, that is, published on 2026-10-20 or earlier.

## Verdict per dependency

| Package | Version | Published | License | Publication | Install scripts | Direct dependencies | OSV | Verdict |
|---|---|---|---|---|---|---|---|---|
| `react` | 19.3.1 | 2026-10-14 | MIT | GitHub Actions with provenance | none | none | no advisories | **Accept** |
| `react-dom` | 19.3.1 | 2026-10-14 | MIT | GitHub Actions with provenance | none | `scheduler ^0.28.0` (same team, 2026-09-09) | no advisories | **Accept** |
| `@tauri-apps/api` | 2.12.4 | 2026-10-14 | Apache-2.0 OR MIT | GitHub Actions with provenance | none | none | no advisories | **Accept** |
| `@tauri-apps/plugin-dialog` | 2.8.3 | 2026-10-14 | MIT OR Apache-2.0 | GitHub Actions with provenance | none | `@tauri-apps/api` | no advisories | **Accept** |
| `@tauri-apps/plugin-opener` | 2.7.2 | 2026-10-14 | MIT OR Apache-2.0 | GitHub Actions with provenance | none | `@tauri-apps/api` | no advisories | **Accept** |
| `vite` (dev) | 8.3.4 | 2026-10-08 | MIT | GitHub Actions with provenance | none | `postcss`, `rolldown`, `picomatch`, `tinyglobby`, `lightningcss`; optional `fsevents` (macOS only) | no advisories | **Accept** |
| `@vitejs/plugin-react` (dev) | 6.1.2 | 2026-10-05 | MIT | GitHub Actions with provenance | none | `@rolldown/pluginutils` | no advisories | **Accept** |
| `typescript` (dev) | 6.0.3 | 2026-04-16 | Apache-2.0 | Microsoft (`typescript-bot`) | none | none | no advisories | **Accept** (see note) |
| `@types/react` (dev) | 19.3.0 | 2026-09-09 | MIT | DefinitelyTyped (`types`) | none | `csstype` | no advisories | **Accept** |
| `@types/react-dom` (dev) | 19.3.0 | 2026-09-09 | MIT | DefinitelyTyped (`types`) | none | none | no advisories | **Accept** |
| `@tauri-apps/cli` (dev) | 2.12.3 | 2026-10-14 | Apache-2.0 OR MIT | GitHub Actions with provenance | none; native binary per platform through `optionalDependencies` (`@tauri-apps/cli-win32-x64-msvc`) | none | no advisories | **Accept** |

## Notes

- **TypeScript 6.0.3 and not 7.0.2.** Version 7 is the native compiler (Go) distributed as 20
  per-platform binaries in optional dependencies, without provenance in the registry. Version
  6.0.3 is pure JavaScript, the same one Rayao uses, and covers everything the interface needs.
- **`@tauri-apps/cli` 2.12.3 and not 2.12.4**: 2.12.4 was published on 2026-10-21 and does not
  meet the cooldown.
- **React 19.3.1**: on 2026-10-14 React published 19.3.1, 19.2.9, 19.1.10 and 19.0.9 at the same
  time (security patches on the maintained branches). The newest of the current branch is taken.
- **Vite's transitive native binaries** (`rolldown` and `lightningcss` bring their per-platform
  binary as an optional dependency, without `postinstall`): already vetted in Rayao with
  Vite 8; pnpm 11 blocks any install script anyway (`allowBuilds: {}`).
- What is deliberately not installed: component libraries, router, global state, icons,
  virtualization and testing libraries. All of that is written in the repo (ADR-0001) and the
  tests use `node --test`.

## Installation result

Installation with `pnpm` 11.7.0 under `pnpm-workspace.yaml` (7-day cooldown,
`allowBuilds: {}`): 63 packages in the lockfile, of which 22 installed on Windows x64 (the rest
are binaries for other platforms that pnpm does not download). No install script was executed
or approved. `pnpm audit`: "No known vulnerabilities found". Transitive packages besides those
in the table: `scheduler 0.28.0`, `csstype 3.2.3`, `postcss 8.5.31`, `nanoid 3.3.20`,
`picocolors 1.1.1`, `source-map-js 1.2.2`, `rolldown 1.2.14` (+
`@rolldown/binding-win32-x64-msvc`, `@oxc-project/types`, `@rolldown/pluginutils`),
`lightningcss 1.33.0` (+ `lightningcss-win32-x64-msvc`, `detect-libc`), `tinyglobby 0.2.17`,
`fdir 6.5.0`, `picomatch 4.0.7`, `@tauri-apps/cli-win32-x64-msvc 2.12.3`. All are the same
families vetted in Rayao.
