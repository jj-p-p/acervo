# ADR-0016: version retention policy

Status: accepted. Date: 2026-10-27. Complements ADR-0015.

## Context

A single shot can exist as a RAW, a camera JPG, one or several exports and rescaled versions.
The user wants to decide what to keep: "only the RAW", "the RAW and also the JPG", "1 clone if
there is one", or even "only the JPG". It must be configurable for any need, however specific.

## Decision

### Version types

Within a family (ADR-0015) each member has a type:

| Type | What it is |
|---|---|
| `raw` | RAW |
| `camera_jpeg` | Original camera JPG/HEIC (the RAW's twin, or the original if there is no RAW) |
| `export` | Derived export or edit (same capture and camera) |
| `resized` | Rescaled or recompressed version without EXIF in common |

Byte-for-byte identical copies are not a type: they are never stored twice.

### Policy

```
RetentionPolicy {
  priority:   [raw, camera_jpeg, export, resized]   // order of preference
  rules:      { raw: never|as_extra|always, ... }   // per type
  max_extras: none | N                              // extra versions besides the master
}
```

1. **Master**: the first type in `priority` present in the family (among several of the same
   type: more pixels, then more bytes, then shorter path).
2. **`always`**: all members of that type are kept.
3. **`as_extra`**: they are kept in `priority` order (and by quality within the type) until
   `max_extras` is filled; the `always` ones also count toward the total.
4. **`never`**: it is a clone, unless it is the master.
5. **Invariant**: every family keeps at least one member. No policy can leave a photo without
   any version.

### Quick settings (the interface offers them; all of them are policies)

The names are the Spanish interface labels, with their meaning in parentheses.

| Setting | priority | rules | max_extras |
|---|---|---|---|
| Solo la mejor versión (Only the best version; default) | raw, camera_jpeg, export, resized | all `never` | 0 |
| RAW + JPG de cámara (RAW + camera JPG) | raw, camera_jpeg, export, resized | raw and camera_jpeg `always`, rest `never` | unlimited |
| La mejor + 1 versión si existe (The best + 1 version if any) | raw, camera_jpeg, export, resized | all `as_extra` | 1 |
| Solo el JPG (Only the JPG) | camera_jpeg, export, raw, resized | all `never` | 0 |
| Todas las versiones (solo quitar duplicados exactos) (All versions (only remove exact duplicates)) | raw, camera_jpeg, export, resized | all `always` | unlimited |
| Personalizado (Custom) | whatever the user builds | | |

### Decision levels

- **Global**: the default policy is stored in Settings.
- **Per import**: it can be changed in the plan review and the plan is recomputed.
- **Per family**: in the review, the user can choose the master and check or uncheck any
  version. This takes precedence over the policy.

### Versions in the library

The extra versions that are kept share the master's stem with a readable label:
`2019-03-12 18.42.07.arw`, `2019-03-12 18.42.07 (jpg).jpg`,
`2019-03-12 18.42.07 (export).jpg`, `2019-03-12 18.42.07 (export 2).jpg`,
`2019-03-12 18.42.07 (reducida).jpg` (`reducida` means reduced, i.e. the rescaled version).
Each one has its `.xmp`. In the database they share `family_id`; the grid can group them (one
card with "3 versiones", 3 versions) and the viewer allows switching from one to another.

## Consequences

- The contract changes: `VersionKind`, `KeepRule`, `RetentionPolicy` in `PlanDecisions`; each
  `PlanEntry` knows its family, its type and whether it is the master; the UI receives the
  policy and the versions.
- What a policy leaves as a clone goes to "Eliminar clones" (ADR-0014/0015), with its review.
