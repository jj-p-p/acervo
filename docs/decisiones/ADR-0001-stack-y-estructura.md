# ADR-0001: stack and code structure

Status: accepted. Date: 2026-10-27.

## Context

A desktop application for Windows 11 that processes tens of thousands of files, with a rich
interface (a grid of thousands of thumbnails, a viewer, filters). The user's preferred stack
is Tauri v2 + Rust + React/Vite/TypeScript, without heavy component libraries.

## Decision

- **Tauri 2 + React 19 + Vite + TypeScript.** Windows only (x64).
- **Cargo workspace** with three crates in addition to `src-tauri`:
  - `acervo-meta`: metadata reading, dependency-free (ADR-0009).
  - `acervo-core`: all the logic, portable and tested with test doubles.
  - `acervo-win`: Windows integration (WIC, Shell, Windows ML, file operations).
- The interface has no business logic: it shows the state that Rust delivers and sends
  intents. What does live in TypeScript (filters, date formatting, grid virtualization) is
  tested with `node --test` without dependencies.
- MIT license.

## Consequences

- The critical logic (plan, execution, undo) is tested end to end in Rust on real temporary
  folders, without the interface.
- Porting to another system would only require reimplementing `acervo-win`.
