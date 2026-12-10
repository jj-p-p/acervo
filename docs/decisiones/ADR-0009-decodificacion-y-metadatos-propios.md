# ADR-0009: decoding with WIC/Shell and an in-house metadata reader

Status: accepted. Date: 2026-10-27.

## Context

Metadata has to be read from "all possible formats" (JPG, PNG, HEIC, RAW from all brands,
MP4, MOV, MTS...) and thumbnails have to be generated, including those of RAW and video.

## Decision

- **Metadata**: an in-house reader (`acervo-meta`), dependency-free, that detects the format
  by signature. It covers TIFF/EXIF (including ARW, SR2, CR2, NEF, NRW, DNG, ORF, RW2, PEF,
  SRW, 3FR, IIQ, ERF, KDC, DCR, MOS, RWL), JPEG, PNG (`eXIf`), WebP, GIF, BMP,
  HEIF/HEIC/AVIF and CR3 (ISO-BMFF), RAF (header + inner JPEG), MP4/MOV/3GP/M4V, AVCHD
  (MDPM), AVI (`IDIT`) and the Sony XML. Formats without readable metadata (MKV, WMV, MPG,
  X3F, CRW...) are imported anyway, with the date from the name or in `Sin fecha/`. The user's
  policy: replicate rather than depend in the core; `kamadak-exif` does not cover CR3, MP4 or
  MTS.
- **Images**: WIC (Windows Imaging Component). It decodes JPEG, PNG, GIF, BMP, TIFF, WebP,
  HEIF and RAW with Microsoft's extensions (installed on the user's machine: Raw Image
  Extension 2.5, HEIF 1.2, WebP 1.2), scales with the native scaler and encodes JPEG. If WIC
  cannot handle a RAW, the embedded JPEG preview found by `acervo-meta` is used.
- **Video**: thumbnail with `IShellItemImageFactory` (Media Foundation). Playback in the
  viewer uses WebView2's `<video>` for MP4/MOV/WebM; whatever cannot be played (MTS, AVI) is
  opened with the system application.
- No `image` crate, no libraw, no ffmpeg.

## Consequences

- If a codec extension is missing on another machine, thumbnails of that format fall back to
  the embedded preview or to an icon.
