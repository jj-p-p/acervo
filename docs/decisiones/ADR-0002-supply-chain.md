# ADR-0002: supply-chain posture

Status: accepted. Date: 2026-10-27.

## Decision

Same policy as Rayao and MiniMnst:

- **pnpm** with `pnpm-workspace.yaml` (`minimumReleaseAge: 10080`, `allowBuilds: {}`) and a
  repo `.npmrc` equal to the user-level one (`min-release-age=7`, `ignore-scripts=true`,
  `save-exact=true`), in case someone uses npm out of habit.
- **Cargo**: `scripts/cargo-cooldown.py` (adapted from Rayao) checks that no version in
  `Cargo.lock` is less than 7 days old; with `--apply` it downgrades those that do not comply.
- **Vet before installing**: each new dependency has a verdict in `docs/seguridad/`. Exact
  versions (`=x.y.z`) in the `Cargo.toml` files for direct dependencies.
- **Minimum of dependencies**: image decoding, inference and file operations use Windows APIs
  through Microsoft's `windows` crate (already present because of Tauri). The metadata reader
  is in-house.
- **Binary resources** (ONNX models) are downloaded with `scripts/fetch-models.py`, which
  verifies the SHA-256 pinned in the script, and are not versioned in git.

## Consequences

A newly published version takes at least seven days before it can come in.
