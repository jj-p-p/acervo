// Backend en memoria para desarrollar la interfaz en el navegador (`pnpm dev`) sin Tauri.
// Datos deterministas (semilla fija), latencia y progreso simulados. Imita la semántica del
// contrato: orden por fecha con los sin fecha al final, filtros combinados con Y, etc.

import type { Backend } from "./backend.ts";
import type { MediaUrls } from "./media.ts";
import type {
  AdjustPreview,
  EnhanceCaps,
  AppState,
  BatchInfo,
  Category,
  Cluster,
  DateAdjustment,
  DateSource,
  FaceBox,
  FaceRef,
  Facet,
  ImportMode,
  ItemDetail,
  ItemSummary,
  JobProgress,
  LogBatch,
  LogLine,
  MediaKind,
  MediaQuery,
  MonthBucket,
  NearGroupView,
  PlanRow,
  PlanSection,
  PlanView,
  CloneFamily,
  ExclusionReason,
  FamilyMember,
  RetentionPolicy,
  ReleaseCandidate,
  ReleaseClass,
  ReleaseOverview,
  ReleasePending,
  Settings,
  ProxyStatus,
} from "./types.ts";

const mockEnhanceCaps: EnhanceCaps = {
  gpu: "NVIDIA GeForce RTX 5060",
  vendor: "nvidia",
  videoProcessor: true,
  rtxVsr: true,
  intelVsr: false,
  deinterlaceAdaptive: true,
  deinterlace: true,
  denoise: true,
  hevcEncoder: true,
  models: [],
};
import { formatCivil, fromSeconds, parseCivil, shiftText, toSeconds } from "../lib/datetime.ts";
import { fold } from "../lib/view.ts";
import { groupByKeeper } from "../lib/release.ts";
import { filterFamilies } from "../lib/clones.ts";
import { DEFAULT_POLICY, evaluate, isValidPolicy, type VersionCandidate } from "../lib/retention.ts";

// ------------------------------------------------------------------ utilidades

function mulberry32(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/**
 * Bytes acumulados de los primeros `done` de `total` archivos: fotos de ~9 MB y unos pocos
 * videos de ~600 MB repartidos, para que el avance por bytes difiera del avance por cantidad.
 */
function mockBytes(done: number, total: number): number {
  if (total <= 0) return 0;
  const n = Math.round(done);
  const videos = Math.floor((n * n) / total / 25);
  return (n - videos) * 9_000_000 + videos * 600_000_000;
}

const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));
const pick = <T>(rng: () => number, list: readonly T[]): T => list[Math.floor(rng() * list.length)];
const hexOf = (rng: () => number) =>
  Array.from({ length: 32 }, () => Math.floor(rng() * 256).toString(16).padStart(2, "0")).join("");

function hashHue(hash: string, at: number): number {
  return parseInt(hash.slice(at, at + 2), 16) / 255 * 360;
}

/** Paisaje SVG estilizado y determinista a partir del hash. */
function landscapeSvg(hash: string, w: number, h: number, kind: MediaKind | null): string {
  const h1 = Math.round(hashHue(hash, 0));
  const h2 = Math.round(hashHue(hash, 2));
  const sunX = 20 + (parseInt(hash.slice(4, 6), 16) / 255) * 60;
  const ridge = (seed: number, base: number) => {
    const pts: string[] = [`0,${h}`];
    for (let i = 0; i <= 8; i++) {
      const v = parseInt(hash.slice((seed + i * 2) % 60, (seed + i * 2) % 60 + 2), 16) / 255;
      pts.push(`${(i / 8) * w},${h * (base - v * 0.18)}`);
    }
    pts.push(`${w},${h}`);
    return pts.join(" ");
  };
  const badge =
    kind === "video"
      ? `<polygon points="${w / 2 - 14},${h / 2 - 18} ${w / 2 - 14},${h / 2 + 18} ${w / 2 + 18},${h / 2}" fill="rgba(255,255,255,0.85)"/>`
      : "";
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}" viewBox="0 0 ${w} ${h}">` +
    `<defs><linearGradient id="s" x1="0" y1="0" x2="0" y2="1">` +
    `<stop offset="0" stop-color="hsl(${h1},55%,72%)"/><stop offset="1" stop-color="hsl(${(h1 + 30) % 360},60%,88%)"/>` +
    `</linearGradient></defs>` +
    `<rect width="${w}" height="${h}" fill="url(#s)"/>` +
    `<circle cx="${(sunX / 100) * w}" cy="${h * 0.3}" r="${Math.min(w, h) * 0.08}" fill="hsl(${(h1 + 180) % 360},80%,92%)"/>` +
    `<polygon points="${ridge(6, 0.72)}" fill="hsl(${h2},30%,48%)"/>` +
    `<polygon points="${ridge(20, 0.9)}" fill="hsl(${(h2 + 20) % 360},35%,32%)"/>` +
    badge +
    `</svg>`
  );
}

function faceSvg(seed: number): string {
  const tone = [28, 32, 25, 20, 35][seed % 5];
  const light = [78, 66, 55, 42, 72][(seed >> 2) % 5];
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" width="160" height="160" viewBox="0 0 160 160">` +
    `<rect width="160" height="160" fill="hsl(${(seed * 47) % 360},25%,80%)"/>` +
    `<ellipse cx="80" cy="84" rx="44" ry="54" fill="hsl(${tone},45%,${light}%)"/>` +
    `<path d="M36 70 Q80 ${10 + (seed % 20)} 124 70 L124 52 Q80 20 36 52 Z" fill="hsl(${(seed * 13) % 40},35%,${18 + (seed % 30)}%)"/>` +
    `<circle cx="64" cy="82" r="5" fill="#222"/><circle cx="96" cy="82" r="5" fill="#222"/>` +
    `<path d="M64 112 Q80 ${120 + (seed % 6)} 96 112" stroke="#6b2b2b" stroke-width="4" fill="none"/>` +
    `</svg>`
  );
}

const svgUrl = (svg: string) => `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;

// ------------------------------------------------------------------ datos

const CAMERAS = [
  { make: "Sony", model: "ILCE-6000", lens: "E 16-50mm F3.5-5.6 OSS", w: 6000, h: 4000 },
  { make: "Apple", model: "iPhone 12", lens: "iPhone 12 back dual wide camera 4.2mm f/1.6", w: 4032, h: 3024 },
  { make: "samsung", model: "SM-G973F", lens: null, w: 4032, h: 3024 },
] as const;

const PLACES = [
  { city: "Santiago", country: "Chile", lat: -33.4489, lon: -70.6693 },
  { city: "Valparaíso", country: "Chile", lat: -33.0472, lon: -71.6127 },
  { city: "Puerto Varas", country: "Chile", lat: -41.3195, lon: -72.9854 },
  { city: "Madrid", country: "España", lat: 40.4168, lon: -3.7038 },
  { city: "Cusco", country: "Perú", lat: -13.5319, lon: -71.9675 },
  { city: "Buenos Aires", country: "Argentina", lat: -34.6037, lon: -58.3816 },
];

const TAG_NAMES = ["Familia", "Viaje", "Playa", "Cumpleaños", "Navidad", "Montaña", "Comida", "Mascotas", "Año nuevo"];
const PEOPLE = ["Ana", "Tomás", "Abuela Rosa", "Diego", "Carla"];

interface Db {
  items: ItemDetail[];
  tags: { id: number; name: string }[];
  people: { id: number; name: string }[];
  faces: {
    id: number;
    itemId: number;
    personId: number | null;
    cluster: number | null;
    score: number;
    dismissed: boolean;
    rejected: Set<number>;
    frameMs: number | null;
  }[];
  batches: (BatchInfo & { itemIds: number[] })[];
  nextItem: number;
  nextFace: number;
}

function buildDb(): Db {
  const rng = mulberry32(20261027);
  const tags = TAG_NAMES.map((name, i) => ({ id: i + 1, name }));
  const people = PEOPLE.map((name, i) => ({ id: i + 1, name }));
  const db: Db = { items: [], tags, people, faces: [], batches: [], nextItem: 1, nextFace: 1 };
  const start = toSeconds(parseCivil("2015-01-01 00:00:00")!);
  const end = toSeconds(parseCivil("2024-12-31 23:59:59")!);
  for (let i = 0; i < 3000; i++) {
    const r = rng();
    const undated = r < 0.03;
    const screenshot = !undated && r < 0.05;
    const cam = screenshot || rng() < 0.12 ? null : pick(rng, CAMERAS);
    let kind: MediaKind = "image";
    if (cam?.make === "Sony") kind = rng() < 0.55 ? "raw" : rng() < 0.3 ? "video" : "image";
    else if (rng() < 0.08) kind = "video";
    const capture = undated ? null : formatCivil(fromSeconds(Math.floor(start + rng() * (end - start))));
    const portrait = cam !== null && rng() < 0.25;
    const w = screenshot ? 1080 : cam ? (portrait ? cam.h : cam.w) : 1600;
    const h = screenshot ? 2340 : cam ? (portrait ? cam.w : cam.h) : 1200;
    const place = cam && rng() < 0.6 ? pick(rng, PLACES) : null;
    const ext = kind === "raw" ? "arw" : kind === "video" ? (cam?.make === "Sony" ? "mts" : "mp4") : screenshot ? "png" : "jpg";
    const category: Category = undated ? "undated" : screenshot ? "screenshot" : "dated";
    const stem = capture ? capture.replace(/:/g, ".") : `IMG-${1000 + i}`;
    const folder = capture ? `${capture.slice(0, 4)}/${capture.slice(5, 7)}/` : "Sin fecha/";
    const rel = `${category === "screenshot" ? "Capturas/" : ""}${folder}${stem}.${ext}`;
    const original = cam?.make === "Sony"
      ? `E:\\DCIM\\100MSDCF\\DSC0${String(1000 + i).slice(-4)}.${ext.toUpperCase()}`
      : `C:\\Users\\kakas\\Pictures\\Respaldo teléfono\\IMG_${String(i).padStart(4, "0")}.${ext}`;
    const id = db.nextItem++;
    const itemTags = tags.filter(() => rng() < 0.12);
    db.items.push({
      id,
      kind,
      hash: hexOf(rng),
      capture,
      width: w,
      height: h,
      orientation: 1,
      rating: rng() < 0.2 ? 1 + Math.floor(rng() * 5) : 0,
      favorite: rng() < 0.06,
      durationMs: kind === "video" ? Math.floor(4000 + rng() * 240000) : null,
      name: rel.split("/").pop()!,
      relPath: rel,
      absPath: `D:\\Acervo\\${rel.replace(/\//g, "\\")}`,
      format: ext.toUpperCase(),
      size: Math.floor((kind === "raw" ? 24e6 : kind === "video" ? 80e6 : 4e6) * (0.6 + rng() * 0.8)),
      category,
      dateSource: undated ? null : screenshot ? "file_name" : cam ? (kind === "video" ? "video" : "exif") : "file_name_and_mtime",
      make: cam?.make ?? null,
      model: cam?.model ?? null,
      lens: cam?.lens ?? null,
      iso: cam ? pick(rng, [100, 200, 400, 800, 1600, 3200]) : null,
      exposure: cam ? pick(rng, ["1/60", "1/125", "1/250", "1/1000", "1/30"]) : null,
      fNumber: cam ? pick(rng, [1.6, 2.8, 4, 5.6, 8]) : null,
      focalMm: cam ? pick(rng, [4.2, 16, 24, 35, 50]) : null,
      lat: place?.lat ?? null,
      lon: place?.lon ?? null,
      city: place?.city ?? null,
      country: place?.country ?? null,
      description: rng() < 0.03 ? "Atardecer desde el cerro" : "",
      tags: itemTags,
      faces: [],
      companions: kind === "video" && ext === "mp4" && cam?.make === "Sony" ? [{ relPath: rel.replace(/\.mp4$/, ".xml"), kind: "sony_xml" }] : [],
      originalPath: original,
      importedAt: "2026-10-20 10:00:00",
      playable: false,
      familyId: null,
      versionCount: 1,
      versionKind: kind === "raw" ? "raw" : kind === "image" && cam ? "camera_jpeg" : null,
      versions: [],
    });
    // Algunas tomas de la Sony conservan también su JPG como versión (ADR-0016).
    if (kind === "raw" && rng() < 0.3) {
      const jpg = db.items[db.items.length - 1];
      jpg.familyId = id;
      jpg.versionCount = 2;
      db.items.push({
        ...jpg,
        id: db.nextItem++,
        kind: "image",
        hash: hexOf(rng),
        name: jpg.name.replace(/\.arw$/, " (jpg).jpg"),
        relPath: jpg.relPath.replace(/\.arw$/, " (jpg).jpg"),
        absPath: jpg.absPath.replace(/\.arw$/, " (jpg).jpg"),
        format: "JPG",
        size: Math.floor(jpg.size / 3),
        originalPath: jpg.originalPath.replace(/\.ARW$/, ".JPG"),
        versionKind: "camera_jpeg",
        tags: [...jpg.tags],
      });
    }
    if (!screenshot && rng() < 0.3) {
      const n = 1 + Math.floor(rng() * 3);
      for (let k = 0; k < n; k++) {
        const known = rng() < 0.6;
        db.faces.push({
          id: db.nextFace++,
          itemId: id,
          personId: known ? 1 + Math.floor(rng() * people.length) : null,
          cluster: known ? null : 1 + Math.floor(rng() * 14),
          score: 0.85 + rng() * 0.14,
          dismissed: false,
          rejected: new Set(),
          frameMs: kind === "video" ? Math.floor(rng() * 20_000) : null,
        });
      }
    }
  }
  db.batches.push({
    id: 1, kind: "import", mode: "copy", startedAt: "2026-10-20 09:41:12", finishedAt: "2026-10-20 10:02:55",
    state: "done", items: 3000, sources: ["E:\\DCIM", "C:\\Users\\kakas\\Pictures\\Respaldo teléfono"], itemIds: [],
  });
  return db;
}

// ------------------------------------------------------------------ consultas

function compareItems(sort: MediaQuery["sort"]) {
  return (a: ItemDetail, b: ItemDetail): number => {
    if (sort === "added_desc") return b.id - a.id;
    if (a.capture === null || b.capture === null) {
      if (a.capture === b.capture) return a.id - b.id;
      return a.capture === null ? 1 : -1;
    }
    const c = a.capture < b.capture ? -1 : a.capture > b.capture ? 1 : a.id - b.id;
    return sort === "date_asc" ? c : -c;
  };
}

function matches(db: Db, it: ItemDetail, q: MediaQuery): boolean {
  const day = it.capture?.slice(0, 10) ?? null;
  if (q.dateFrom && (day === null || day < q.dateFrom)) return false;
  if (q.dateTo && (day === null || day > q.dateTo)) return false;
  if (q.kinds?.length && !q.kinds.includes(it.kind)) return false;
  if (q.categories?.length && !q.categories.includes(it.category)) return false;
  if (q.cameras?.length && !q.cameras.includes(`${it.make ?? ""} ${it.model ?? ""}`.trim())) return false;
  if (q.tagIds?.length && !q.tagIds.every((t) => it.tags.some((x) => x.id === t))) return false;
  if (q.personIds?.length) {
    const ps = new Set(db.faces.filter((f) => f.itemId === it.id && f.personId !== null).map((f) => f.personId));
    if (!q.personIds.every((p) => ps.has(p))) return false;
  }
  if (q.country && it.country !== q.country) return false;
  if (q.city && it.city !== q.city) return false;
  if (q.minRating && it.rating < q.minRating) return false;
  if (q.favorite && !it.favorite) return false;
  if (q.hasGps && it.lat === null) return false;
  if (q.text) {
    const needle = fold(q.text);
    const names = db.faces
      .filter((f) => f.itemId === it.id && f.personId !== null)
      .map((f) => db.people.find((p) => p.id === f.personId)?.name ?? "");
    const hay = fold([it.name, it.originalPath, it.description, it.city ?? "", it.country ?? "", ...it.tags.map((t) => t.name), ...names].join(" "));
    if (!hay.includes(needle)) return false;
  }
  return true;
}

export function queryItems(db: Db, q: MediaQuery): ItemDetail[] {
  return db.items
    .filter((it) => matches(db, it, q))
    .filter((it) => !q.groupVersions || it.familyId === null || it.familyId === it.id)
    .sort(compareItems(q.sort));
}

function summaryOf(it: ItemDetail): ItemSummary {
  const { id, kind, hash, capture, width, height, orientation, rating, favorite, durationMs, name, familyId, versionCount, versionKind } = it;
  return { id, kind, hash, capture, width, height, orientation, rating, favorite, durationMs, name, familyId, versionCount, versionKind };
}

function facesOf(db: Db, itemId: number): FaceBox[] {
  const list = db.faces.filter((f) => f.itemId === itemId && !f.dismissed);
  return list.map((f, i) => {
    const person = f.personId === null ? null : db.people.find((p) => p.id === f.personId) ?? null;
    return {
      id: f.id,
      x: 0.15 + i * 0.27,
      y: 0.22 + (f.id % 3) * 0.05,
      w: 0.14,
      h: 0.2,
      personId: person?.id ?? null,
      personName: person?.name ?? null,
      suggested: false,
      frameMs: f.frameMs,
    };
  });
}

function countFacet(values: (string | null)[]): Facet[] {
  const m = new Map<string, number>();
  for (const v of values) if (v) m.set(v, (m.get(v) ?? 0) + 1);
  return [...m.entries()].sort((a, b) => b[1] - a[1]).map(([value, count]) => ({ value, label: value, count }));
}

// ------------------------------------------------------------------ importación simulada

interface MockMember {
  base: Omit<FamilyMember, "master" | "kept" | "manual" | "reason">;
  duplicate: boolean;
}

interface MockFamily {
  id: number;
  members: MockMember[];
  forcedMaster: number | null;
  manual: Map<number, boolean>;
}

interface MockPlan {
  view: PlanView;
  base: number;
  folderCounts: Map<string, number>;
  excluded: Set<string>;
  near: NearGroupView[];
  families: MockFamily[];
}

/** Clase de clon de un miembro que no se conserva. */
function cloneReason(m: MockMember): ExclusionReason {
  if (m.duplicate) return "duplicate";
  if (m.base.kind === "export") return "export";
  if (m.base.kind === "resized") return "resized";
  return "raw_twin";
}

/** Vista de una familia aplicando la política y las decisiones manuales (mismo algoritmo que la UI). */
export function familyView(f: MockFamily, policy: RetentionPolicy): CloneFamily {
  const cands: VersionCandidate[] = f.members.map((m) => ({
    index: m.base.index,
    kind: m.base.kind,
    pixels: (m.base.width ?? 0) * (m.base.height ?? 0),
    size: m.base.size,
    path: m.base.source,
    duplicate: m.duplicate,
  }));
  const e = evaluate(policy, cands, f.forcedMaster)!;
  const members: FamilyMember[] = f.members.map((m) => {
    const isMaster = m.base.index === e.master;
    const manual = f.manual.has(m.base.index) && !isMaster && !m.duplicate;
    const kept = isMaster || (manual ? f.manual.get(m.base.index)! : e.kept.includes(m.base.index));
    return { ...m.base, master: isMaster, kept, manual, reason: kept ? null : cloneReason(m) };
  });
  members.sort((a, b) => Number(b.master) - Number(a.master) || Number(b.kept) - Number(a.kept));
  return { id: f.id, members };
}

/** Familias verosímiles: copias idénticas, RAW + JPG, exportaciones y reescaladas (ADR-0015/0016). */
function makeFamilies(src: string, rng: () => number): MockFamily[] {
  const out: MockFamily[] = [];
  let index = 5000;
  const member = (over: Partial<MockMember["base"]>, duplicate = false): MockMember => ({
    duplicate,
    base: {
      index: index++, source: "", hash: hexOf(rng), size: 0, width: null, height: null, capture: null,
      camera: null, software: null, kind: "camera_jpeg", ...over,
    },
  });
  const sony = { camera: "Sony ILCE-6000", software: "ILCE-6000 v3.20" };
  for (let i = 0; i < 48; i++) {
    const kind = i % 4;
    const day = String(1 + (i % 28)).padStart(2, "0");
    const capture = `2018-07-${day} 1${i % 10}:2${i % 10}:3${i % 10}`;
    const n = String(2000 + i);
    const members: MockMember[] = [];
    if (kind === 0) {
      const jpg = member({ source: `${src}\\DCIM\\100MSDCF\\DSC0${n}.JPG`, size: 7_800_000, width: 6000, height: 4000, capture, ...sony });
      members.push(jpg);
      for (let k = 0; k < 1 + (i % 3); k++) {
        members.push(member({ ...jpg.base, index: index++, source: `${src}\\Respaldo ${2019 + k}\\fotos viejas\\${k ? `copia de DSC0${n}` : `DSC0${n}`}.JPG` }, true));
      }
    } else if (kind === 1 || kind === 2) {
      // El ejemplo del usuario: RAW, su JPG, un export del RAW y (a veces) uno del JPG.
      members.push(member({ kind: "raw", source: `${src}\\DCIM\\100MSDCF\\DSC0${n}.ARW`, size: 24_100_000, width: 6000, height: 4000, capture, ...sony }));
      members.push(member({ kind: "camera_jpeg", source: `${src}\\DCIM\\100MSDCF\\DSC0${n}.JPG`, size: 7_600_000, width: 6000, height: 4000, capture, ...sony }));
      if (kind === 2) {
        members.push(member({ kind: "export", source: `${src}\\Exportadas\\Viaje sur\\DSC0${n}-raw.jpg`, size: 3_100_000, width: 3600, height: 2400, capture, camera: sony.camera, software: "Adobe Lightroom Classic 13.1" }));
        members.push(member({ kind: "export", source: `${src}\\Exportadas\\Instagram\\DSC0${n}-jpg.jpg`, size: 1_200_000, width: 2048, height: 1365, capture, camera: sony.camera, software: "Snapseed 2.21" }));
      }
    } else {
      members.push(member({ source: `${src}\\DCIM\\Camera\\IMG_2018070${i % 9}_1${i % 10}2${i % 10}3${i % 10}.jpg`, size: 4_900_000, width: 4032, height: 3024, capture, camera: "Apple iPhone 12", software: "14.4" }));
      members.push(member({ kind: "resized", source: `${src}\\WhatsApp\\Media\\WhatsApp Images\\IMG-20180703-WA00${String(i).padStart(2, "0")}.jpg`, size: 210_000, width: 1600, height: 1200 }));
    }
    out.push({ id: i + 1, members, forcedMaster: null, manual: new Map() });
  }
  return out;
}

function makePlan(sources: string[], mode: ImportMode, retention: RetentionPolicy): MockPlan {
  const rng = mulberry32(sources.join("|").length * 7919 + 13);
  const folderCounts = new Map<string, number>();
  for (const s of sources) {
    for (const sub of ["DCIM\\100MSDCF", "DCIM\\101MSDCF", "PRIVATE\\AVCHD\\BDMV\\STREAM", "WhatsApp\\Media", "Descargas"]) {
      folderCounts.set(`${s.replace(/[\\/]+$/, "")}\\${sub}`, 40 + Math.floor(rng() * 400));
    }
  }
  const near: NearGroupView[] = [1, 2, 3].map((g) => ({
    id: g,
    members: Array.from({ length: 2 + (g % 2) }, (_, k) => ({
      index: g * 10 + k,
      source: `${sources[0]}\\WhatsApp\\Media\\IMG-2019031${g}-WA000${k}.jpg`,
      hash: hexOf(rng),
      size: k === 0 ? 4_812_331 : 212_004 + k * 1000,
      width: k === 0 ? 4032 : 1600,
      height: k === 0 ? 3024 : 1200,
      capture: `2019-03-1${g} 18:42:0${k}`,
      camera: k === 0 ? "Apple iPhone 12" : null,
      discarded: false,
    })),
  }));
  const plan: MockPlan = {
    view: {
      mode,
      retention,
      sources,
      summary: {
        scanned: 0, toImport: 0, toImportBytes: 0, companions: 0, duplicates: 0, alreadyInLibrary: 0,
        rawTwins: 0, rawDiscarded: 0, companionsExcluded: 0, exports: 0, resized: 0, cloneBytes: 0, nearGroups: near.length, nearDiscarded: 0, undated: 0, screenshots: 0, excludedFolder: 0,
        otherFiles: 0, images: 0, raws: 0, videos: 0,
      },
      folders: [],
      bytesNeeded: 0,
      bytesFree: 412 * 1024 ** 3,
      errors: 2,
    },
    base: 0,
    folderCounts,
    excluded: new Set(),
    near,
    families: makeFamilies(sources[0] ?? "C:\\Fotos", rng),
  };
  recompute(plan);
  return plan;
}

function recompute(p: MockPlan): void {
  let included = 0;
  let excluded = 0;
  for (const [path, count] of p.folderCounts) {
    if ([...p.excluded].some((e) => path.toLowerCase().startsWith(e.toLowerCase()))) excluded += count;
    else included += count;
  }
  const discarded = p.near.reduce((n, g) => n + g.members.filter((m) => m.discarded).length, 0);
  // Las familias de muestra se escalan al tamaño del análisis simulado.
  const views = p.families.map((f) => familyView(f, p.view.retention));
  const clonesBy = (reason: string) => views.reduce((n, f) => n + f.members.filter((m) => !m.kept && m.reason === reason).length, 0);
  const keptVersions = views.reduce((n, f) => n + f.members.filter((m) => m.kept).length, 0);
  const scale = Math.max(1, Math.floor(included / 400));
  const duplicates = Math.floor(included * 0.25) + clonesBy("duplicate") * scale;
  const rawTwins = clonesBy("raw_twin") * scale;
  const exports = clonesBy("export") * scale;
  const resized = clonesBy("resized") * scale;
  const toImport = Math.max(0, included - Math.floor(included * 0.25) - discarded) + keptVersions * scale;
  const s = p.view.summary;
  Object.assign(s, {
    scanned: included + excluded + 57,
    toImport,
    toImportBytes: toImport * 9_400_000,
    companions: Math.floor(toImport * 0.02),
    duplicates: Math.floor(duplicates * 0.8),
    alreadyInLibrary: duplicates - Math.floor(duplicates * 0.8),
    rawTwins,
    rawDiscarded: 0,
    companionsExcluded: 0,
    exports,
    resized,
    cloneBytes: duplicates * 7_800_000 + rawTwins * 7_600_000 + exports * 3_100_000 + resized * 210_000,
    nearDiscarded: discarded,
    undated: Math.floor(toImport * 0.04),
    screenshots: Math.floor(toImport * 0.03),
    excludedFolder: excluded,
    otherFiles: 57,
    raws: Math.floor(toImport * 0.4),
    videos: Math.floor(toImport * 0.08),
  });
  s.images = toImport - s.raws - s.videos;
  p.view.bytesNeeded = p.view.mode === "copy" ? s.toImportBytes : Math.floor(s.toImportBytes * 0.1);
  p.view.folders = [...p.folderCounts.entries()].map(([path, count]) => ({
    path,
    count,
    excluded: [...p.excluded].some((e) => path.toLowerCase().startsWith(e.toLowerCase())),
  }));
}

function sectionCount(v: PlanView, section: PlanSection): number {
  const s = v.summary;
  switch (section) {
    case "import": return s.toImport;
    case "duplicates": return s.duplicates + s.alreadyInLibrary;
    case "raw_twins": return s.rawTwins;
    case "exports": return s.exports;
    case "resized": return s.resized;
    case "undated": return s.undated;
    case "screenshots": return s.screenshots;
    case "companions": return s.companions;
    case "excluded": return s.excludedFolder + s.nearDiscarded;
    case "errors": return v.errors;
  }
}

function planRow(v: PlanView, section: PlanSection, i: number): PlanRow {
  const src = v.sources[0] ?? "C:\\Fotos";
  const day = 1 + (i % 28);
  const capture = `2019-03-${String(day).padStart(2, "0")} 1${i % 10}:${String(i % 60).padStart(2, "0")}:07`;
  const stem = capture.replace(/:/g, ".");
  const base: PlanRow = {
    index: i, source: `${src}\\DCIM\\100MSDCF\\DSC0${1000 + i}.ARW`, size: 24_100_000 + i * 1000,
    hash: (i * 2654435761 >>> 0).toString(16).padStart(8, "0").repeat(8), kind: "raw",
    dest: `2019/03/${stem}.arw`, capture, dateSource: "exif", reason: null, keeper: null, suggestion: null, error: null,
  };
  switch (section) {
    case "import": return base;
    case "duplicates":
      return {
        ...base, source: `${src}\\Respaldo viejo\\copia ${i}\\foto (${i}).jpg`, kind: "image", dest: null,
        reason: i % 5 === 0 ? "already_in_library" : "duplicate", keeper: `${src}\\DCIM\\100MSDCF\\DSC0${1000 + i}.JPG`,
      };
    case "raw_twins":
      return { ...base, source: `${src}\\DCIM\\100MSDCF\\DSC0${1000 + i}.JPG`, kind: "image", dest: null, reason: "raw_twin", keeper: base.source };
    case "exports":
      return { ...base, source: `${src}\\Exportadas\\DSC0${1000 + i}-editada.jpg`, kind: "image", dest: null, size: 3_100_000, reason: "export", keeper: base.source };
    case "resized":
      return { ...base, source: `${src}\\WhatsApp\\Media\\IMG-20190312-WA${String(i).padStart(4, "0")}.jpg`, kind: "image", dest: null, size: 210_000, capture: null, dateSource: null, reason: "resized", keeper: `${src}\\DCIM\\Camera\\IMG_${i}.jpg` };
    case "undated":
      return {
        ...base, source: `${src}\\Descargas\\imagen_${i}.jpg`, kind: "image", dest: `Sin fecha/imagen_${i}.jpg`,
        capture: null, dateSource: null, suggestion: `2021-07-${String(day).padStart(2, "0")} 10:00:00`,
      };
    case "screenshots":
      return { ...base, source: `${src}\\Descargas\\Screenshot_${i}.png`, kind: "image", dest: `Capturas/2019/03/${stem}.png`, dateSource: "file_name" };
    case "companions":
      return { ...base, source: `${src}\\PRIVATE\\M4ROOT\\CLIP\\C${String(i + 1).padStart(4, "0")}M01.XML`, kind: null, dest: `2019/03/${stem}.xml` };
    case "excluded":
      return { ...base, source: `${src}\\Descargas\\otro_${i}.jpg`, kind: "image", dest: null, reason: "excluded_folder" };
    case "errors":
      return { ...base, source: `${src}\\DCIM\\dañada_${i}.jpg`, kind: "image", dest: null, error: "estructura inválida: JPEG truncado" };
  }
}

// ------------------------------------------------------------------ backend

export function createMockBackend(): { backend: Backend; urls: MediaUrls } {
  const db = buildDb();
  let library: AppState["library"] = null;
  let settings: Settings = {
    retention: DEFAULT_POLICY,
    theme: "system",
    faceDevice: "auto",
    facesEnabled: true,
    importThreads: 4,
    videoProxiesBackground: false,
  };
  // Copias compatibles simuladas: avanzan un 20 % por consulta (ADR-0021).
  const proxies = new Map<number, ProxyStatus>();
  let plan: MockPlan | null = null;
  let cancel = false;
  // Pausa del trabajo en curso (ADR-0017): los bucles simulados esperan entre pasos.
  let jobPaused = false;
  let lastProgress: JobProgress | null = null;
  const logListeners = new Set<(b: LogBatch) => void>();
  const log = (job: JobProgress["job"], level: LogLine["level"], text: string) => {
    const batch: LogBatch = { job, lines: [{ t: Date.now(), level, text }] };
    logListeners.forEach((l) => l(batch));
  };
  const waitWhilePaused = async () => {
    while (jobPaused && !cancel) await sleep(100);
  };
  let facesPaused = false;
  let facesPending = 412;
  const listeners = new Set<(p: JobProgress) => void>();
  const releaseStaged = new Map<number, number>();
  const releaseInfo = new Map<number, ReleasePending>();
  const releaseOverview = (importBatchId: number): ReleaseOverview => ({
    importBatchId,
    classes: [
      { class: "duplicates", count: 1840, bytes: 1840 * 7_800_000 },
      { class: "raw_twins", count: 612, bytes: 612 * 7_600_000 },
      { class: "exports", count: 9, bytes: 9 * 3_100_000 },
      { class: "resized", count: 14, bytes: 14 * 210_000 },
      { class: "near_discarded", count: 3, bytes: 3 * 2_300_000 },
      { class: "in_library", count: db.batches.find((b) => b.id === importBatchId)?.mode === "copy" ? 2412 : 0, bytes: 2412 * 8_700_000 },
    ],
    perVolume: [
      { class: "duplicates", volume: "D:\\", bytes: 1200 * 7_800_000 },
      { class: "duplicates", volume: "E:\\", bytes: 640 * 7_800_000 },
      { class: "raw_twins", volume: "D:\\", bytes: 612 * 7_600_000 },
      { class: "exports", volume: "D:\\", bytes: 9 * 3_100_000 },
      { class: "resized", volume: "E:\\", bytes: 14 * 210_000 },
      { class: "near_discarded", volume: "D:\\", bytes: 3 * 2_300_000 },
      { class: "in_library", volume: "D:\\", bytes: 2412 * 8_700_000 },
    ],
  });
  const releaseCandidates = (importBatchId: number, cls: ReleaseClass): ReleaseCandidate[] => {
    const count = releaseOverview(importBatchId).classes.find((c) => c.class === cls)?.count ?? 0;
    const pool = db.items.filter((i) => (cls === "raw_twins" || cls === "exports" ? i.kind === "raw" : i.kind === "image"));
    return Array.from({ length: count }, (_, i) => {
      const keeper = pool[(i * 37) % pool.length];
      const disk = i % 3 === 0 ? "E" : "D";
      const name =
        cls === "raw_twins" ? `DSC0${3000 + i}.JPG`
        : cls === "exports" ? `DSC0${3000 + i}-editada.jpg`
        : cls === "resized" ? `IMG-20190312-WA${String(i).padStart(4, "0")}.jpg`
        : cls === "near_discarded" ? `IMG-2019031${i}-WA0001.jpg`
        : `DSC0${1000 + i}.ARW`;
      return {
        original: `${disk}:\\Fotos\\${cls === "near_discarded" ? "WhatsApp" : "DCIM"}\\${name}`,
        size: cls === "raw_twins" ? 6_100_000 : cls === "near_discarded" ? 2_300_000 : 8_700_000,
        class: cls,
        hash: cls === "in_library" || cls === "duplicates" ? keeper.hash : keeper.hash.split("").reverse().join(""),
        keeperItemId: keeper.id,
        keeperHash: keeper.hash,
      };
    });
  };
  const emit = (p: JobProgress) => {
    const withPause = { ...p, paused: jobPaused };
    lastProgress = withPause;
    listeners.forEach((l) => l(withPause));
  };
  const setPaused = (paused: boolean) => {
    if (jobPaused === paused || !lastProgress) return;
    jobPaused = paused;
    log(lastProgress.job, "info", paused ? "En pausa: el archivo en curso termina y se verifica antes de detenerse" : "Reanudado");
    emit(lastProgress);
  };
  const byId = new Map<number, ItemDetail>();
  const reindex = () => {
    byId.clear();
    for (const it of db.items) byId.set(it.id, it);
  };
  reindex();
  const byHash = () => new Map(db.items.map((it) => [it.hash, it]));
  let hashIndex = byHash();

  setInterval(() => {
    if (!facesPaused && settings.facesEnabled && facesPending > 0) facesPending = Math.max(0, facesPending - 7);
  }, 1000);

  /** Ajuste de fecha del simulador; el real (y su lectura de nombres) está en Rust. */
  const mockAdjust = (
    capture: string | null,
    originalPath: string,
    adj: DateAdjustment,
  ): { date: string | null; source: DateSource; error: string | null } => {
    if (adj.kind === "set") return { date: parseCivil(adj.date) ? adj.date : null, source: "manual", error: "fecha inválida" };
    if (adj.kind === "shift") {
      const date = capture ? shiftText(capture, adj.seconds) : null;
      return { date, source: "manual", error: date ? null : "no tiene fecha; usa una fecha fija" };
    }
    const name = originalPath.split(/[\\/]/).pop() ?? "";
    const m = /(?:^|\D)((?:19|20)\d{2})[-_]?(\d{2})[-_]?(\d{2})(?:[_ -](\d{2})[.-]?(\d{2})[.-]?(\d{2}))?(?!\d)/.exec(name);
    const date = m ? `${m[1]}-${m[2]}-${m[3]} ${m[4] ? `${m[4]}:${m[5]}:${m[6]}` : "00:00:00"}` : null;
    if (!date || !parseCivil(date) || date > "2026-12-31") return { date: null, source: "manual", error: "el nombre original no trae una fecha válida" };
    return { date, source: m![4] ? "file_name" : "file_name_date_only", error: null };
  };

  const get = (id: number) => {
    const it = byId.get(id);
    if (!it) throw new Error(`No existe el ítem ${id}.`);
    return it;
  };
  const libInfo = () => (library ? { ...library, itemCount: db.items.length } : null);

  const clusters = (): Cluster[] => {
    const m = new Map<number, FaceRef[]>();
    for (const f of db.faces) {
      if (f.personId !== null || f.cluster === null || f.dismissed) continue;
      const list = m.get(f.cluster) ?? [];
      list.push({ id: f.id, itemId: f.itemId, score: f.score, frameMs: f.frameMs });
      m.set(f.cluster, list);
    }
    return [...m.entries()].map(([id, faces]) => ({ id, size: faces.length, faces: faces.slice(0, 12) })).sort((a, b) => b.size - a.size);
  };

  const backend: Backend = {
    appState: async () => {
      await sleep(80);
      return { library: libInfo(), recentLibraries: ["D:\\Acervo", "E:\\Respaldo\\Acervo viejo"], version: "0.1.0 (simulado)" };
    },
    libraryOpen: async (path) => {
      await sleep(250);
      if (!path.trim()) throw new Error("Elige una carpeta.");
      library = { path, name: path.split(/[\\/]/).filter(Boolean).pop() ?? path, itemCount: db.items.length };
      return libInfo()!;
    },
    libraryCreate: async (path) => {
      await sleep(250);
      library = { path, name: path.split(/[\\/]/).filter(Boolean).pop() ?? path, itemCount: db.items.length };
      return libInfo()!;
    },
    libraryClose: async () => {
      library = null;
    },
    pickFolder: async (title) => window.prompt(`${title} (ruta)`, "D:\\Acervo") || null,
    pickFolders: async (title) => {
      const r = window.prompt(`${title} (rutas separadas por ;)`, "E:\\;C:\\Users\\kakas\\Pictures");
      return r ? r.split(";").map((s) => s.trim()).filter(Boolean) : [];
    },
    settingsGet: async () => ({ ...settings }),
    settingsSet: async (s) => {
      settings = { ...s };
    },

    mediaQuery: async (q) => {
      await sleep(60);
      const all = queryItems(db, q);
      return { total: all.length, items: all.slice(q.offset, q.offset + q.limit).map(summaryOf) };
    },
    mediaTimeline: async (q) => {
      await sleep(40);
      const out: MonthBucket[] = [];
      for (const it of queryItems(db, q)) {
        if (!it.capture) continue;
        const year = Number(it.capture.slice(0, 4));
        const month = Number(it.capture.slice(5, 7));
        const last = out[out.length - 1];
        if (last && last.year === year && last.month === month) last.count++;
        else out.push({ year, month, count: 1 });
      }
      return out;
    },
    mediaFacets: async () => {
      await sleep(50);
      const personCounts = new Map<number, Set<number>>();
      for (const f of db.faces) if (f.personId !== null) {
        const s = personCounts.get(f.personId) ?? new Set();
        s.add(f.itemId);
        personCounts.set(f.personId, s);
      }
      return {
        cameras: countFacet(db.items.map((i) => (i.make ? `${i.make} ${i.model ?? ""}`.trim() : null))),
        tags: db.tags.map((t) => ({ value: String(t.id), label: t.name, count: db.items.filter((i) => i.tags.some((x) => x.id === t.id)).length })),
        people: db.people.map((p) => ({ value: String(p.id), label: p.name, count: personCounts.get(p.id)?.size ?? 0 })),
        countries: countFacet(db.items.map((i) => i.country)),
        cities: countFacet(db.items.map((i) => i.city)),
        years: countFacet(db.items.map((i) => i.capture?.slice(0, 4) ?? null)).sort((a, b) => (a.value < b.value ? 1 : -1)),
      };
    },
    itemDetail: async (id) => {
      await sleep(40);
      const it = get(id);
      const versions =
        it.familyId === null
          ? [{ id: it.id, kind: it.versionKind, name: it.name, master: true }]
          : db.items
              .filter((x) => x.familyId === it.familyId)
              .map((x) => ({ id: x.id, kind: x.versionKind, name: x.name, master: x.id === x.familyId }));
      return { ...it, faces: facesOf(db, id), tags: [...it.tags], versions };
    },
    itemsUpdate: async (ids, patch) => {
      await sleep(60);
      for (const id of ids) {
        const it = get(id);
        if (patch.rating !== undefined) it.rating = Math.max(0, Math.min(5, patch.rating));
        if (patch.favorite !== undefined) it.favorite = patch.favorite;
        if (patch.description !== undefined) it.description = patch.description;
        if (patch.removeTagIds) it.tags = it.tags.filter((t) => !patch.removeTagIds!.includes(t.id));
        for (const name of patch.addTags ?? []) {
          let tag = db.tags.find((t) => fold(t.name) === fold(name));
          if (!tag) {
            tag = { id: Math.max(0, ...db.tags.map((t) => t.id)) + 1, name };
            db.tags.push(tag);
          }
          if (!it.tags.some((t) => t.id === tag!.id)) it.tags.push(tag);
        }
      }
    },
    itemsAdjustPreview: async (ids, adj: DateAdjustment) =>
      ids.map((id): AdjustPreview => {
        const it = get(id);
        const r = mockAdjust(it.capture, it.originalPath, adj);
        return { id, relPath: it.relPath, current: it.capture, newCapture: r.date, error: r.error };
      }),
    itemsAdjustDate: async (ids, adj: DateAdjustment) => {
      for (let i = 0; i < ids.length; i++) {
        emit({ job: "adjust", stage: "adjust", done: i, total: ids.length, detail: null, bytesDone: 0, bytesTotal: 0 });
        await sleep(5);
      }
      let renamed = 0;
      const problems = [];
      for (const id of ids) {
        const it = get(id);
        const r = mockAdjust(it.capture, it.originalPath, adj);
        if (!r.date) {
          problems.push({ path: it.relPath, error: r.error ?? "no se pudo ajustar" });
          continue;
        }
        it.capture = r.date;
        it.dateSource = r.source;
        if (it.category === "undated") it.category = "dated";
        renamed++;
      }
      const id = db.batches.length + 1;
      db.batches.unshift({ id, kind: "adjust", mode: null, startedAt: "2026-10-27 12:00:00", finishedAt: "2026-10-27 12:00:01", state: "done", items: renamed, sources: [], itemIds: [] });
      return { batchId: id, renamed, problems };
    },
    itemReveal: async () => {},
    itemOpenExternal: async () => {},
    videoPlayback: async (id) => {
      const it = byId.get(id);
      if (!it || it.kind !== "video") throw new Error("no es un video");
      const proxy = proxies.get(id) ?? { state: "none", progress: 0, error: null };
      return it.format === "MTS"
        ? { mode: "proxy", reason: "el formato MTS no se reproduce dentro de la app", proxy }
        : { mode: "direct", reason: null, proxy };
    },
    videoPrepare: async (id) => {
      const cur = proxies.get(id);
      if (cur && (cur.state === "running" || cur.state === "ready")) return cur;
      const s: ProxyStatus = { state: "running", progress: 0, error: null };
      proxies.set(id, s);
      return s;
    },
    videoStatus: async (id) => {
      const cur = proxies.get(id);
      if (!cur) return { state: "none", progress: 0, error: null };
      if (cur.state === "running") {
        const progress = Math.min(1, cur.progress + 0.2);
        // Sin archivo real que reproducir: la simulación termina en error para mostrar ese estado.
        const next: ProxyStatus =
          progress >= 1 ? { state: "failed", progress: 0, error: "no se pudo preparar una copia compatible: simulación" } : { ...cur, progress };
        proxies.set(id, next);
        return next;
      }
      return cur;
    },
    videoCancel: async (id) => {
      proxies.delete(id);
    },
    videoEnhanceCaps: async () => mockEnhanceCaps,
    videoEnhancePreview: async (ids, options) => {
      const items = ids.map((id) => {
        const it = db.items.find((x) => x.id === id);
        if (!it || it.kind !== "video") return { id, name: it?.name ?? `ítem ${id}`, sourceBytes: it?.size ?? 0, source: null, plan: null, error: "no es un video" };
        const [sw, sh] = it.format === "mts" ? [1024, 576] : [640, 480];
        const box = options.size === "uhd2160" ? [3840, 2160] : [1920, 1080];
        const scale = options.size === "double" ? 2 : Math.max(1, Math.min(box[0] / sw, box[1] / sh));
        const [w, h] = [Math.round((sw * scale) / 2) * 2, Math.round((sh * scale) / 2) * 2];
        const secs = (it.durationMs ?? 10_000) / 1000;
        const bitrate = Math.min(40e6, Math.max(2e6, w * h * 30 * (options.codec === "hevc" ? 0.08 : 0.12)));
        return {
          id,
          name: it.name,
          sourceBytes: it.size,
          source: null,
          error: null,
          plan: {
            sourceWidth: sw,
            sourceHeight: sh,
            width: w,
            height: h,
            upscaler: { kind: options.superResolution ? "rtx_vsr" : "standard" } as const,
            deinterlace: options.deinterlace && it.format === "mts",
            denoise: options.denoise,
            codec: options.codec,
            bitrate,
            estimatedBytes: Math.round(((bitrate + 128_000) * secs) / 8),
            notes: [],
          },
        };
      });
      return { caps: mockEnhanceCaps, items, estimatedBytes: items.reduce((s, i) => s + (i.plan?.estimatedBytes ?? 0), 0) };
    },
    videoEnhance: async (ids) => {
      cancel = false;
      jobPaused = false;
      lastProgress = null;
      log("enhance", "info", `Mejorar calidad: ${ids.length} videos en ${mockEnhanceCaps.gpu}`);
      const enhanced = [];
      const problems = [];
      for (let k = 0; k < ids.length; k++) {
        await waitWhilePaused();
        if (cancel) break;
        const it = db.items.find((x) => x.id === ids[k]);
        if (!it || it.kind !== "video") {
          problems.push({ path: it?.name ?? `ítem ${ids[k]}`, error: "no es un video" });
          continue;
        }
        for (let s = 0; s <= 10; s++) {
          emit({ job: "enhance", stage: "enhance", done: k, total: ids.length, detail: `${it.name} · ${s * 10} %`, bytesDone: k * 10 + s, bytesTotal: ids.length * 10 });
          await sleep(60);
        }
        const rel = it.relPath.replace(/\.[^.]+$/, " (mejorada).mp4");
        enhanced.push({ sourceId: it.id, itemId: it.id, relPath: rel, width: 1440, height: 1080, upscaler: "Superresolución RTX de NVIDIA", superResolutionEngaged: true });
        log("enhance", "info", `${it.name}: listo → ${rel.split("/").pop()}`);
      }
      return { batchId: null, enhanced, problems, cancelled: cancel };
    },
    tagsList: async () =>
      db.tags.map((t) => ({ ...t, count: db.items.filter((i) => i.tags.some((x) => x.id === t.id)).length })),
    tagRename: async (id, name) => {
      const t = db.tags.find((x) => x.id === id);
      if (t) t.name = name;
      for (const it of db.items) for (const x of it.tags) if (x.id === id) x.name = name;
    },
    tagDelete: async (id) => {
      db.tags = db.tags.filter((t) => t.id !== id);
      for (const it of db.items) it.tags = it.tags.filter((t) => t.id !== id);
    },

    importAnalyze: async (sources, mode) => {
      cancel = false;
      jobPaused = false;
      lastProgress = null;
      log("analyze", "info", `Inicio del análisis en modo ${mode === "copy" ? "copiar" : "mover"}: ${sources.join("; ")}`);
      const stages = ["scan", "analyze", "dedupe", "near", "plan"] as const;
      const totals = [0, 1840, 640, 1200, 1];
      for (let s = 0; s < stages.length; s++) {
        const total = totals[s];
        const steps = 12;
        for (let k = 0; k <= steps; k++) {
          await waitWhilePaused();
          if (cancel) {
            log("analyze", "warn", "Análisis cancelado. Lo ya analizado queda guardado.");
            throw new Error("Cancelado.");
          }
          if (stages[s] === "analyze") {
            const name = `${sources[0]}\\DCIM\\100MSDCF\\DSC0${1200 + k}.ARW`;
            if (k === 7) log("analyze", "error", `No se pudo leer ${name}: el dispositivo no está listo.`);
            else log("analyze", "info", `Analizado ${name}`);
          }
          emit({
            job: "analyze",
            stage: stages[s],
            done: total === 0 ? k * 37 : Math.round((total * k) / steps),
            total,
            detail: `${sources[0]}\\DCIM\\100MSDCF\\DSC0${1200 + k}.ARW`,
            // Solo el análisis lee archivos completos: mide bytes, con videos repartidos.
            bytesDone: stages[s] === "analyze" ? mockBytes((total * k) / steps, total) : 0,
            bytesTotal: stages[s] === "analyze" ? mockBytes(total, total) : 0,
          });
          await sleep(70);
        }
      }
      plan = makePlan(sources, mode, settings.retention);
      log("analyze", "info", "Análisis terminado: el plan está listo para revisar");
      return plan.view;
    },
    importCancel: async () => {
      cancel = true;
    },
    jobPause: async () => setPaused(true),
    jobResume: async () => setPaused(false),
    logsOpenFolder: async () => {},
    importPlanView: async () => {
      if (!plan) throw new Error("No hay un plan en curso.");
      return plan.view;
    },
    importPlanRows: async (section, offset, limit) => {
      await sleep(60);
      if (!plan) throw new Error("No hay un plan en curso.");
      const total = sectionCount(plan.view, section);
      const rows: PlanRow[] = [];
      for (let i = offset; i < Math.min(total, offset + limit); i++) rows.push(planRow(plan.view, section, i));
      return { total, rows };
    },
    importNearGroups: async () => {
      if (!plan) throw new Error("No hay un plan en curso.");
      return plan.near.map((g) => ({ ...g, members: g.members.map((m) => ({ ...m })) }));
    },
    importSetNearDecision: async (groupId, discard) => {
      if (!plan) throw new Error("No hay un plan en curso.");
      const g = plan.near.find((x) => x.id === groupId);
      if (!g) throw new Error("Grupo desconocido.");
      if (discard.length >= g.members.length) throw new Error("Debes conservar al menos una foto del grupo.");
      for (const m of g.members) m.discarded = discard.includes(m.index);
      recompute(plan);
      return plan.view;
    },
    importCloneFamilies: async (offset, limit, reason) => {
      await sleep(60);
      if (!plan) throw new Error("No hay un plan en curso.");
      const p = plan;
      const all = filterFamilies(
        p.families.map((f) => familyView(f, p.view.retention)).filter((f) => f.members.length > 1),
        reason,
      );
      return { total: all.length, families: all.slice(offset, offset + limit) };
    },
    importSetRetention: async (policy) => {
      if (!plan) throw new Error("No hay un plan en curso.");
      if (!isValidPolicy(policy)) throw new Error("La política no es válida.");
      plan.view.retention = policy;
      recompute(plan);
      return plan.view;
    },
    importSetMemberKept: async (index, kept) => {
      if (!plan) throw new Error("No hay un plan en curso.");
      const f = plan.families.find((x) => x.members.some((m) => m.base.index === index));
      if (!f) throw new Error("Ese archivo no pertenece a ninguna familia.");
      const view = familyView(f, plan.view.retention);
      const member = view.members.find((m) => m.index === index)!;
      if (member.master && kept === false) throw new Error("El maestro siempre se conserva. Elige otro maestro primero.");
      if (member.reason === "duplicate" && kept) throw new Error("Una copia idéntica nunca se guarda dos veces.");
      const next = new Map(f.manual);
      if (kept === null) next.delete(index);
      else next.set(index, kept);
      const trial = familyView({ ...f, manual: next }, plan.view.retention);
      if (!trial.members.some((m) => m.kept)) throw new Error("Cada foto debe conservar al menos una versión.");
      f.manual = next;
      recompute(plan);
      return plan.view;
    },
    importSetMaster: async (familyId, index) => {
      if (!plan) throw new Error("No hay un plan en curso.");
      const f = plan.families.find((x) => x.id === familyId);
      if (!f) throw new Error("Familia desconocida.");
      const m = f.members.find((x) => x.base.index === index);
      if (!m) throw new Error("Ese archivo no pertenece a la familia.");
      if (m.duplicate) throw new Error("Una copia idéntica no puede ser maestro.");
      f.forcedMaster = index;
      f.manual.delete(index);
      recompute(plan);
      return plan.view;
    },
    importSetExcludedDirs: async (dirs) => {
      if (!plan) throw new Error("No hay un plan en curso.");
      plan.excluded = new Set(dirs);
      recompute(plan);
      return plan.view;
    },
    importExecute: async () => {
      if (!plan) throw new Error("No hay un plan en curso.");
      cancel = false;
      jobPaused = false;
      lastProgress = null;
      const total = plan.view.summary.toImport;
      let done = 0;
      log("execute", "info", `Importación: ${total} archivos`);
      while (done < total) {
        await waitWhilePaused();
        if (cancel) break;
        log("execute", "info", `Copiado y verificado: 2019/03/2019-03-12 18.42.${String(done % 60).padStart(2, "0")}.arw`);
        done = Math.min(total, done + Math.max(1, Math.floor(total / 40)));
        emit({ job: "execute", stage: "execute", done, total, detail: `2019/03/2019-03-12 18.42.${String(done % 60).padStart(2, "0")}.arw`, bytesDone: mockBytes(done, total), bytesTotal: mockBytes(total, total) });
        await sleep(60);
      }
      const batchId = db.batches.length + 1;
      const newIds: number[] = [];
      const rng = mulberry32(batchId);
      for (let i = 0; i < Math.min(done, 60); i++) {
        const src = db.items[Math.floor(rng() * db.items.length)];
        const id = db.nextItem++;
        db.items.push({ ...src, id, hash: hexOf(rng), tags: [], rating: 0, favorite: false, importedAt: "2026-10-27 12:00:00" });
        newIds.push(id);
      }
      reindex();
      hashIndex = byHash();
      db.batches.unshift({
        id: batchId, kind: "import", mode: plan.view.mode, startedAt: "2026-10-27 12:00:00", finishedAt: "2026-10-27 12:03:10",
        state: cancel ? "cancelled" : "done", items: done, sources: plan.view.sources, itemIds: newIds,
      });
      const report = {
        batchId, imported: done, companions: plan.view.summary.companions,
        bytes: done * 9_400_000, failed: [{ path: `${plan.view.sources[0]}\\DCIM\\dañada_1.jpg`, error: "No se pudo leer: el dispositivo no está listo." }],
        cancelled: cancel,
        sourcesRemoved: plan.view.mode === "move" ? done : 0,
        sourcesKept: [],
      };
      plan = null;
      return report;
    },
    importDiscard: async () => {
      plan = null;
    },

    batchesList: async () => db.batches.map(({ itemIds: _ignored, ...b }) => ({ ...b })),
    batchUndo: async (id) => {
      const b = db.batches.find((x) => x.id === id);
      if (!b) throw new Error("Lote desconocido.");
      if (b.state === "undone") throw new Error("Ese lote ya se deshizo.");
      for (let k = 0; k <= 10; k++) {
        emit({ job: "undo", stage: "undo", done: k * 10, total: 100, detail: null, bytesDone: 0, bytesTotal: 0 });
        await sleep(50);
      }
      db.items = db.items.filter((i) => !b.itemIds.includes(i.id));
      reindex();
      hashIndex = byHash();
      b.state = "undone";
      return { restored: b.mode === "move" ? b.items : 0, removed: b.mode === "copy" ? b.items : 0, problems: [] };
    },

    releaseOverview: async (importBatchId) => {
      await sleep(120);
      const b = db.batches.find((x) => x.id === importBatchId && x.kind === "import");
      if (!b) throw new Error("Lote de importación desconocido.");
      return releaseOverview(importBatchId);
    },
    releaseGroups: async (importBatchId, cls, offset, limit) => {
      await sleep(80);
      const all = releaseCandidates(importBatchId, cls);
      const groups = groupByKeeper(all, (id) => db.items.find((i) => i.id === id)?.relPath ?? "");
      return { total: groups.length, clones: all.length, groups: groups.slice(offset, offset + limit) };
    },
    releaseStage: async (importBatchId, classes) => {
      const o = releaseOverview(importBatchId);
      const chosen = o.classes.filter((c) => classes.includes(c.class));
      const total = chosen.reduce((n, c) => n + c.count, 0);
      cancel = false;
      jobPaused = false;
      lastProgress = null;
      for (let k = 0; k <= 20; k++) {
        await waitWhilePaused();
        if (cancel) break;
        emit({ job: "release", stage: "stage", done: Math.round((total * k) / 20), total, detail: "D:\\Fotos\\DSC01234.ARW", bytesDone: 0, bytesTotal: 0 });
        await sleep(60);
      }
      const skipped = [{ path: "D:\\Fotos\\viejo\\IMG_0007.JPG", error: "Cambió desde la importación: ya no es idéntico a la copia de la biblioteca." }];
      const releaseBatchId = db.batches.length + 1;
      const staged = total - skipped.length;
      db.batches.unshift({
        id: releaseBatchId, kind: "release", mode: null, startedAt: "2026-10-27 13:00:00", finishedAt: "2026-10-27 13:00:04",
        state: "done", items: staged, sources: [], itemIds: [],
      });
      releaseStaged.set(releaseBatchId, staged);
      const bytes = chosen.reduce((n, c) => n + c.bytes, 0);
      releaseInfo.set(releaseBatchId, { releaseBatchId, importBatchId, staged, stagedBytes: bytes, deleted: 0, deletedBytes: 0 });
      return { releaseBatchId, staged, deleted: 0, bytes, skipped, cancelled: false };
    },
    releaseDelete: async (releaseBatchId, confirmCount) => {
      const staged = releaseStaged.get(releaseBatchId);
      if (staged === undefined) throw new Error("No hay archivos preparados en ese lote.");
      if (confirmCount !== staged) throw new Error("La cantidad escrita no coincide con lo preparado. No se eliminó nada.");
      cancel = false;
      jobPaused = false;
      lastProgress = null;
      for (let k = 0; k <= 20; k++) {
        await waitWhilePaused();
        if (cancel) break;
        emit({ job: "release", stage: "delete", done: Math.round((staged * k) / 20), total: staged, detail: null, bytesDone: 0, bytesTotal: 0 });
        await sleep(60);
      }
      releaseStaged.delete(releaseBatchId);
      const info = releaseInfo.get(releaseBatchId);
      if (info) releaseInfo.set(releaseBatchId, { ...info, staged: 0, stagedBytes: 0, deleted: staged, deletedBytes: info.stagedBytes });
      return { releaseBatchId, staged, deleted: staged, bytes: staged * 8_700_000, skipped: [], cancelled: false };
    },
    releasePending: async () =>
      [...releaseInfo.values()]
        .filter((r) => db.batches.find((b) => b.id === r.releaseBatchId)?.state !== "undone")
        .sort((a, b) => b.releaseBatchId - a.releaseBatchId),

    libraryVerify: async () => {
      // Simulación: todo coincide salvo el primer ítem, cuyo contenido cambió.
      cancel = false;
      jobPaused = false;
      lastProgress = null;
      const items = db.items.slice(0, 200);
      const total = items.length;
      const sizeOf = 8_700_000;
      log("verify", "info", `Verificar biblioteca: ${total} archivos; solo lectura`);
      let checked = 0;
      for (const it of items) {
        await waitWhilePaused();
        if (cancel) break;
        checked++;
        if (checked % 10 === 0 || checked === total) {
          emit({ job: "verify", stage: "verify", done: checked, total, detail: it.relPath, bytesDone: checked * sizeOf, bytesTotal: total * sizeOf });
          await sleep(30);
        }
      }
      const problems =
        checked > 0 && items[0] ? [{ relPath: items[0].relPath, issue: "mismatch" as const, companion: false, detail: null }] : [];
      for (const p of problems) log("verify", "error", `${p.relPath}: su contenido no coincide con el importado`);
      return { total, checked, ok: checked - problems.length, bytes: checked * sizeOf, problems, cancelled: cancel };
    },

    peopleList: async () =>
      db.people.map((p) => {
        const faces = db.faces.filter((f) => f.personId === p.id);
        return { id: p.id, name: p.name, faceCount: faces.length, coverFaceId: faces[0]?.id ?? null };
      }),
    personCreate: async (name) => {
      const n = name.trim();
      if (!n) throw new Error("El nombre no puede estar vacío.");
      if (db.people.some((p) => p.name.toLowerCase() === n.toLowerCase())) throw new Error(`Ya existe una persona llamada ${n}.`);
      const id = Math.max(0, ...db.people.map((p) => p.id)) + 1;
      db.people.push({ id, name: n });
      return id;
    },
    faceClusters: async (offset, limit) => {
      const all = clusters();
      return { total: all.length, clusters: all.slice(offset, offset + limit) };
    },
    clusterAssign: async (clusterId, personId, newName) => {
      let pid = personId;
      if (pid === null) {
        const name = (newName ?? "").trim();
        if (!name) throw new Error("Escribe un nombre.");
        pid = Math.max(0, ...db.people.map((p) => p.id)) + 1;
        db.people.push({ id: pid, name });
      }
      for (const f of db.faces) if (f.cluster === clusterId && f.personId === null) f.personId = pid;
      return pid;
    },
    clusterDismiss: async (clusterId) => {
      for (const f of db.faces) if (f.cluster === clusterId && f.personId === null) f.dismissed = true;
    },
    personRename: async (id, name) => {
      const p = db.people.find((x) => x.id === id);
      if (!p) throw new Error("Persona desconocida.");
      p.name = name.trim();
    },
    personMerge: async (from, into) => {
      if (from === into) return;
      for (const f of db.faces) if (f.personId === from) f.personId = into;
      db.people = db.people.filter((p) => p.id !== from);
    },
    personDelete: async (id) => {
      for (const f of db.faces) if (f.personId === id) f.personId = null;
      db.people = db.people.filter((p) => p.id !== id);
    },
    personFaces: async (id, offset, limit) => {
      const all = db.faces.filter((f) => f.personId === id).map((f) => ({ id: f.id, itemId: f.itemId, score: f.score, frameMs: f.frameMs }));
      return { total: all.length, faces: all.slice(offset, offset + limit) };
    },
    personSuggestions: async (id, limit) =>
      db.faces
        .filter((f) => f.personId === null && !f.dismissed && !f.rejected.has(id) && f.cluster !== null && f.cluster % 5 === id % 5)
        .slice(0, limit)
        .map((f) => ({ id: f.id, itemId: f.itemId, score: f.score, frameMs: f.frameMs })),
    facesAssign: async (faceIds, personId) => {
      for (const f of db.faces) if (faceIds.includes(f.id)) f.personId = personId;
    },
    facesReject: async (faceIds, personId) => {
      for (const f of db.faces) if (faceIds.includes(f.id)) {
        f.rejected.add(personId);
        if (f.personId === personId) f.personId = null;
      }
    },
    facesStatus: async () => ({
      pending: facesPending,
      done: 2588 - facesPending,
      faces: db.faces.length,
      running: settings.facesEnabled && !facesPaused && facesPending > 0,
      paused: facesPaused,
      device: settings.faceDevice === "cpu" ? "CPU" : "GPU: NVIDIA GeForce RTX 5060 (simulado)",
      error: null,
    }),
    facesSetPaused: async (paused) => {
      facesPaused = paused;
    },

    onProgress: async (cb) => {
      listeners.add(cb);
      return () => listeners.delete(cb);
    },
    onLog: async (cb) => {
      logListeners.add(cb);
      return () => logListeners.delete(cb);
    },
  };

  const urls: MediaUrls = {
    thumb: (hash) => {
      const it = hashIndex.get(hash);
      const w = it?.width ?? 400;
      const h = it?.height ?? 300;
      const s = 360 / Math.max(w, h);
      return svgUrl(landscapeSvg(hash, Math.round(w * s), Math.round(h * s), it?.kind ?? null));
    },
    preview: (id) => {
      const it = byId.get(id);
      const w = it?.width ?? 1600;
      const h = it?.height ?? 1200;
      const s = 1600 / Math.max(w, h);
      return svgUrl(landscapeSvg(it?.hash ?? "00".repeat(32), Math.round(w * s), Math.round(h * s), it?.kind ?? null));
    },
    full: (id) => urls.preview(id),
    video: () => "",
    proxy: () => "",
    face: (id) => svgUrl(faceSvg(db.faces.find((f) => f.id === id)?.personId ?? id)),
  };

  return { backend, urls };
}

/** Solo para pruebas: base de datos simulada sin temporizadores. */
export function buildMockDbForTests(): Db {
  return buildDb();
}
