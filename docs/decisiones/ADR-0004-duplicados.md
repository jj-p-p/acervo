# ADR-0004: duplicate detection

Status: accepted. Date: 2026-10-27.

## Context

There are photos repeated up to four times, sometimes under another name. The user prefers
byte-by-byte comparison as the criterion.

## Decision

- **Exact duplicate** = same size, same BLAKE3 of the whole file **and** a confirmed
  byte-by-byte comparison against the first member of the group. The hash only groups
  candidates; the decision is made by the byte comparison. Files already in the library are
  included (re-importing a card duplicates nothing).
- From a group, only one copy is imported. The date is resolved with the best evidence from
  all the copies (for example, the name `IMG-20190312-WA0001` of one copy is useful even if
  the chosen copy is called `foto.jpg`). The chosen copy is the one with the shortest path
  and, on a tie, the first in alphabetical order (deterministic).
- **Similar ones** (not identical): 64-bit dHash over the thumbnail, Hamming distance <= 6 and
  aspect ratio within 5 %. They are grouped with a block index (8 blocks of 8 bits,
  pigeonhole principle) to avoid comparing everything against everything. **They are never
  resolved automatically**: they are shown side by side with resolution, size and metadata,
  and the user marks which ones to discard. Without a decision, all of them are imported.
- Videos are deduplicated only by exact equality.

## Discarded alternatives

- Hash only: sufficient in practice, but the user asked for the byte-by-byte comparison and
  its cost applies only to candidates.
- Resolving similar ones automatically: risk of losing bursts or edits.
