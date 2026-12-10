// End-to-end verification of the real app (Acervo exe) driven by CDP, without
// dependencies. Everything happens on a virtual `subst` drive pointing to a temporary folder,
// with APPDATA and LOCALAPPDATA also temporary: it does not touch real folders or profiles.
//
// Usage: node e2e.mjs <exe> <drive X:> <screenshots folder>
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const [exe, drive, shots] = process.argv.slice(2);
mkdirSync(shots, { recursive: true });
const R = `${drive}\\`;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = [];
let failures = 0;
// Text that comes from the app (console errors, exception messages) is kept on one line, so it
// cannot forge extra lines in the report.
// Each run of line breaks becomes a visible " | " marker, then the breaks themselves are removed.
const oneLine = (s) =>
  String(s)
    .replace(/(?:\r\n|[\r\n\u2028\u2029])+/g, " | \n")
    .replace(/\n/g, "");
// Every report line goes through here, so nothing that came from the app can add lines.
const record = (line) => log.push(oneLine(line));
const ok = (cond, msg) => {
  record(`${cond ? "OK   " : "FALLA"} ${msg}`);
  if (!cond) failures++;
};

// SHA-256 of every media file under `dir`. The library's own `.acervo` folder is left out: it is
// the app's live state (SQLite database, WAL, shared memory), and SQLite locks byte ranges of
// those files while the app runs, so reading them races with it and is not what is compared.
function tree(dir) {
  const out = {};
  const walk = (d) => {
    for (const e of readdirSync(d, { withFileTypes: true })) {
      const p = join(d, e.name);
      if (e.isDirectory() && e.name === ".acervo") continue;
      if (e.isDirectory()) walk(p);
      else out[p.slice(dir.length + 1)] = createHash("sha256").update(readFileSync(p)).digest("hex");
    }
  };
  if (existsSync(dir)) walk(dir);
  return out;
}

const env = {
  ...process.env,
  APPDATA: `${R}appdata`,
  LOCALAPPDATA: `${R}localappdata`,
  WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: "--remote-debugging-port=9334",
};
mkdirSync(env.APPDATA, { recursive: true });
mkdirSync(env.LOCALAPPDATA, { recursive: true });
const app = spawn(exe, [], { env, stdio: "ignore" });
// Guard: never leave the app or this process hanging.
setTimeout(() => {
  console.log(log.join("\n"));
  console.log("\ntiempo agotado");
  app.kill();
  process.exit(3);
}, 420_000).unref();

// Opens a socket to `url` and resolves once it is open, or null if it fails or closes first
// (the window can reload while it starts). Every outcome settles the promise.
const openSocket = (url) =>
  new Promise((resolve) => {
    const s = new WebSocket(url);
    s.addEventListener("open", () => resolve(s), { once: true });
    s.addEventListener("error", () => resolve(null), { once: true });
    s.addEventListener("close", () => resolve(null), { once: true });
  });
let ws;
for (let i = 0; i < 120 && !ws; i++) {
  try {
    const list = await (await fetch("http://127.0.0.1:9334/json")).json();
    const page = list.find((t) => t.type === "page");
    if (page) ws = await openSocket(page.webSocketDebuggerUrl);
  } catch {}
  if (!ws) await sleep(500);
}
if (!ws) {
  console.error("no se pudo conectar con la ventana de Acervo");
  app.kill();
  process.exit(2);
}
let id = 0;
const pending = new Map();
const consoleErrors = [];
ws.addEventListener("message", (ev) => {
  const msg = JSON.parse(ev.data);
  if (msg.id && pending.has(msg.id)) {
    pending.get(msg.id).ok(msg);
    pending.delete(msg.id);
  }
  if (msg.method === "Runtime.exceptionThrown") consoleErrors.push(oneLine(msg.params.exceptionDetails.exception?.description ?? "excepción"));
  if (msg.method === "Runtime.consoleAPICalled" && msg.params.type === "error")
    consoleErrors.push(oneLine(msg.params.args.map((a) => a.value ?? a.description).join(" ")));
});
// If the window goes away, every pending call fails instead of waiting forever: an unsettled
// await would end the process with code 13 and no report.
let closed = null;
ws.addEventListener("close", () => {
  closed = new Error("se cerró la conexión con la ventana de Acervo");
  for (const p of pending.values()) p.fail(closed);
  pending.clear();
});
const send = (method, params = {}) => {
  if (closed) return Promise.reject(closed);
  const n = ++id;
  return new Promise((ok, fail) => {
    pending.set(n, { ok, fail });
    ws.send(JSON.stringify({ id: n, method, params }));
  });
};
const evalJs = async (expr) => {
  const r = await send("Runtime.evaluate", { expression: expr, awaitPromise: true, returnByValue: true });
  if (r.result?.exceptionDetails) throw new Error(r.result.exceptionDetails.exception?.description ?? "error");
  return r.result?.result?.value;
};
// Runs `fn` in the page with `args` passed as values through the DevTools protocol: no code is
// assembled from strings, so no value can become code.
const callJs = async (fn, ...args) => {
  const global = await send("Runtime.evaluate", { expression: "globalThis" });
  const objectId = global.result?.result?.objectId;
  const r = await send("Runtime.callFunctionOn", {
    functionDeclaration: fn.toString(),
    objectId,
    arguments: args.map((value) => ({ value })),
    awaitPromise: true,
    returnByValue: true,
  });
  await send("Runtime.releaseObject", { objectId });
  if (r.result?.exceptionDetails) throw new Error(r.result.exceptionDetails.exception?.description ?? "error");
  return r.result?.result?.value;
};
// Calls the real backend through IPC, as the interface does.
const invoke = (cmd, args = {}) =>
  callJs(
    (cmd, args) => window.__TAURI_INTERNALS__.invoke(cmd, args).then((v) => ({ ok: v }), (e) => ({ err: String(e) })),
    cmd,
    args,
  ).then((r) => {
    if (r && "err" in r) throw new Error(`${cmd}: ${r.err}`);
    return r?.ok;
  });
const invokeErr = (cmd, args = {}) => invoke(cmd, args).then(() => null, (e) => String(e));
const shot = async (name) => {
  const r = await send("Page.captureScreenshot", { format: "png" });
  writeFileSync(join(shots, `${name}.png`), Buffer.from(r.result.data, "base64"));
};
const click = async (text, sel = "button, a, [role=tab], summary") => {
  const done = await callJs(
    (sel, text) => {
      const el = [...document.querySelectorAll(sel)].find((e) => e.textContent.trim().includes(text));
      if (!el) return false;
      el.click();
      return true;
    },
    sel,
    text,
  );
  await sleep(900);
  return done;
};
// The CSP does not allow fetch against acervo:// (connect-src without network): it is loaded as an <img>, like
// the interface. "200 image/jpeg WxH" if the image decodes; "404" if it fails.
const fetchStatus = (url) =>
  callJs(
    (url) =>
      new Promise((r) => {
        const i = new Image();
        i.onload = () => r("200 image/jpeg " + i.naturalWidth + "x" + i.naturalHeight);
        i.onerror = () => r("404");
        i.src = url;
      }),
    url,
  );

await send("Runtime.enable");
await send("Page.enable");
await sleep(2000);

try {
  // ------------------------------------------------------------- A: import by copying
  const srcA = [`${R}run1\\origen-a`, `${R}run1\\origen-b`];
  const before = { ...tree(`${R}run1\\origen-a`), ...tree(`${R}run1\\origen-b`) };
  const lib1 = `${R}biblioteca`;
  const info = await invoke("library_create", { path: lib1 });
  ok(info.path.toUpperCase() === lib1.toUpperCase() && info.itemCount === 0, `biblioteca creada en ${info.path}`);
  ok(existsSync(join(lib1, ".acervo", "acervo.db")), "existe .acervo/acervo.db");
  ok((await invokeErr("library_create", { path: lib1 })) !== null, "no se crea una biblioteca sobre una carpeta no vacía");

  const view = await invoke("import_analyze", { sources: srcA, mode: "copy" });
  const s = view.summary;
  record(`resumen: ${JSON.stringify(s)}`);
  ok(s.toImport === 6, `6 medios a importar (hay ${s.toImport})`);
  ok(s.duplicates === 1, "1 duplicado exacto con otro nombre");
  ok(s.resized === 1, "la copia reducida sin EXIF es un clon reescalado");
  ok(s.undated === 1 && s.screenshots === 1, "1 sin fecha y 1 captura");
  ok(s.otherFiles >= 1, "notas.txt cuenta como otro archivo");
  ok(view.folders.length >= 3 && view.bytesFree > 0, "carpetas y espacio libre");
  const fams = await invoke("import_clone_families", { offset: 0, limit: 50 });
  ok(fams.total >= 1 && fams.families.some((f) => f.members.some((m) => m.reason === "resized")), "familia con la reescalada");
  const dups = await invoke("import_plan_rows", { section: "duplicates", offset: 0, limit: 10 });
  ok(dups.total === 1 && dups.rows[0].source.endsWith("copia de la playa.jpg"), "el duplicado es la copia de ruta más larga");
  const thumbStatus = await fetchStatus(`http://acervo.localhost/thumb/${dups.rows[0].hash}`);
  ok(thumbStatus.startsWith("200 image/jpeg"), `miniatura de la sesión por hash (${thumbStatus})`);
  ok((await fetchStatus("http://acervo.localhost/thumb/../../x")).startsWith("404"), "el protocolo rechaza rutas");

  const report = await invoke("import_execute");
  record(`informe: ${JSON.stringify(report)}`);
  ok(report.imported === 6 && report.failed.length === 0, "6 importados sin fallas");
  const after = { ...tree(`${R}run1\\origen-a`), ...tree(`${R}run1\\origen-b`) };
  ok(JSON.stringify(before) === JSON.stringify(after), "modo copiar: los originales quedan bit a bit iguales");
  const libTree = tree(lib1);
  const expected = [
    "2019\\03\\2019-03-12 18.42.07.jpg",
    "2019\\03\\2019-03-13 09.00.00.jpg",
    "2019\\03\\2019-03-13 09.00.00_2.jpg",
    "2021\\05\\2021-05-05 10.00.00.jpg",
    "Capturas\\2022\\07\\2022-07-01 10.00.00.png",
    "Sin fecha\\dibujo.png",
  ];
  for (const e of expected) ok(e in libTree, `en la biblioteca: ${e}`);
  ok(libTree["2019\\03\\2019-03-12 18.42.07.jpg"] === before["DSC00001.JPG"], "la copia es idéntica al original");

  const q = await invoke("media_query", { query: { offset: 0, limit: 100 } });
  ok(q.total === 6, `la consulta devuelve 6 (${q.total})`);
  ok(q.items[q.items.length - 1].capture === null, "los sin fecha van al final");
  const first = q.items.find((i) => i.name.startsWith("2019-03-12"));
  await invoke("items_update", { ids: [first.id], patch: { rating: 4, addTags: ["playa"], description: "Atardecer" } });
  const xmpPath = join(lib1, "2019", "03", "2019-03-12 18.42.07.xmp");
  ok(existsSync(xmpPath) && readFileSync(xmpPath, "utf8").includes("playa"), "el .xmp pareja tiene la etiqueta");
  ok(tree(lib1)["2019\\03\\2019-03-12 18.42.07.jpg"] === before["DSC00001.JPG"], "etiquetar no toca la foto");
  const tags = await invoke("tags_list");
  const playa = tags.find((t) => t.name === "playa");
  const byTag = await invoke("media_query", { query: { tagIds: [playa.id], offset: 0, limit: 10 } });
  ok(byTag.total === 1 && byTag.items[0].id === first.id, "filtrar por etiqueta");
  const det = await invoke("item_detail", { id: first.id });
  ok(det.rating === 4 && det.make === "SONY" && det.dateSource === "exif", "detalle con calificación, cámara y fuente de fecha");
  ok((await fetchStatus(`http://acervo.localhost/preview/${first.id}`)).startsWith("200 image/jpeg"), "vista previa por id");
  ok((await fetchStatus(`http://acervo.localhost/thumb/${first.hash}`)).startsWith("200 image/jpeg"), "miniatura de la biblioteca");
  const facets = await invoke("media_facets");
  ok(facets.cameras.length >= 3, "facetas de cámara");

  // Faces: the worker processes the portrait in the background.
  let fs;
  for (let i = 0; i < 60; i++) {
    fs = await invoke("faces_status");
    if (fs.pending === 0 && fs.done >= 6) break;
    await sleep(1000);
  }
  record(`caras: ${JSON.stringify(fs)}`);
  ok(fs.pending === 0 && fs.faces >= 1 && !fs.error, `se detectaron caras (${fs.faces}) en ${fs.device}`);
  const clusters = await invoke("face_clusters", { offset: 0, limit: 10 });
  ok(clusters.total >= 1, "hay un grupo de caras sin nombre");
  if (clusters.total >= 1) {
    const faceId = clusters.clusters[0].faces[0].id;
    ok((await fetchStatus(`http://acervo.localhost/face/${faceId}`)).startsWith("200 image/jpeg"), "recorte de la cara");
    const pid = await invoke("cluster_assign", { clusterId: clusters.clusters[0].id, personId: null, newName: "Astronauta" });
    const people = await invoke("people_list");
    ok(people.some((p) => p.id === pid && p.name === "Astronauta" && p.faceCount >= 1), "persona creada desde el grupo");
    const byPerson = await invoke("media_query", { query: { personIds: [pid], offset: 0, limit: 10 } });
    ok(byPerson.total >= 1, "filtrar por persona");
    const retratoXmp = join(lib1, "2021", "05", "2021-05-05 10.00.00.xmp");
    ok(existsSync(retratoXmp) && readFileSync(retratoXmp, "utf8").includes("Astronauta"), "la persona queda en el .xmp");
  }

  // Interface: reload and capture screens with the real library.
  await send("Page.reload");
  await sleep(2500);
  await shot("01-biblioteca");
  // The second tile is the portrait (May 2021): the viewer shows the named face.
  // Real double click with the mouse (CDP Input), not a synthetic event.
  const rect = await evalJs(`(() => { const c = document.querySelectorAll('button.tile')[1]; if (!c) return null; const r = c.getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2 }; })()`);
  if (rect) {
    for (const clickCount of [1, 2]) {
      await send("Input.dispatchMouseEvent", { type: "mousePressed", x: rect.x, y: rect.y, button: "left", clickCount });
      await send("Input.dispatchMouseEvent", { type: "mouseReleased", x: rect.x, y: rect.y, button: "left", clickCount });
    }
  }
  await sleep(500);
  const opened = await evalJs(`document.body.innerText.includes("Fecha") || !!document.querySelector('[role=dialog], .viewer')`);
  ok(!!rect && opened, "se abre el visor con doble clic");
  await sleep(2500);
  await shot("02-visor");
  await evalJs(`document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))`);
  await sleep(600);
  await click("Personas");
  await shot("03-personas");
  await click("Historial");
  await shot("04-historial");
  await click("Ajustes");
  await shot("05-ajustes");

  // Delete clones: stage, undo, stage, confirm wrong, confirm right.
  const batches = await invoke("batches_list");
  const imp = batches.find((b) => b.kind === "import");
  const ov = await invoke("release_overview", { importBatchId: imp.id });
  record(`clones: ${JSON.stringify(ov)}`);
  ok(ov.classes.some((c) => c.class === "duplicates" && c.count === 1), "1 duplicado para eliminar");
  ok(ov.classes.some((c) => c.class === "resized" && c.count === 1), "1 reescalada para eliminar");
  ok(ov.perVolume.every((v) => v.class && v.volume.toUpperCase().startsWith(drive.toUpperCase())), "reparto por clase y disco");
  const dupPath = `${R}run1\\origen-a\\viaje\\copia\\copia de la playa.jpg`;
  const st1 = await invoke("release_stage", { importBatchId: imp.id, classes: ["duplicates", "resized"] });
  ok(st1.staged === 2 && !existsSync(dupPath), "preparación: 2 clones apartados");
  // On a `subst` drive, GetVolumePathNameW returns the existing parent folder
  // (X:\run1\), not X:\; on a real disk it is the root. What matters: it stays on the same drive.
  const staged = Object.keys(tree(R)).filter((k) => k.includes("Acervo - clones por eliminar"));
  record(`preparados: ${JSON.stringify(staged)}`);
  ok(staged.length === 2, "los 2 clones están en una carpeta de preparación de la misma unidad");
  const und = await invoke("batch_undo", { id: st1.releaseBatchId });
  ok(und.restored === 2 && existsSync(dupPath), "deshacer la preparación devuelve los clones");
  const st2 = await invoke("release_stage", { importBatchId: imp.id, classes: ["duplicates", "resized"] });
  ok(st2.staged === 2, "preparación de nuevo");
  ok((await invokeErr("release_delete", { releaseBatchId: st2.releaseBatchId, confirmCount: 3 })) !== null, "una cantidad mal escrita no elimina nada");
  const del = await invoke("release_delete", { releaseBatchId: st2.releaseBatchId, confirmCount: 2 });
  ok(del.deleted === 2, "eliminación confirmada: 2 clones");
  const stillThere = tree(`${R}run1`);
  ok(Object.keys(stillThere).length === 7, `los 7 originales que no eran clones siguen en su lugar (${Object.keys(stillThere).length})`);
  ok(JSON.stringify(tree(lib1)["2019\\03\\2019-03-12 18.42.07.jpg"]) === JSON.stringify(before["DSC00001.JPG"]), "el maestro sigue intacto");

  // ------------------------------------------------------------- B: move on the same disk and undo
  const srcB = [`${R}run2\\origen-a`, `${R}run2\\origen-b`];
  const beforeB = tree(`${R}run2`);
  const lib2 = `${R}biblioteca-mover`;
  await invoke("library_create", { path: lib2 });
  const vb = await invoke("import_analyze", { sources: srcB, mode: "move" });
  ok(vb.mode === "move" && vb.summary.toImport === 6, "plan en modo mover");
  const rb = await invoke("import_execute");
  ok(rb.imported === 6 && rb.failed.length === 0, "mover: 6 importados");
  const leftB = tree(`${R}run2`);
  ok(!Object.keys(leftB).some((k) => k.endsWith("DSC00001.JPG")), "el maestro salió del origen");
  ok(Object.keys(leftB).some((k) => k.endsWith("copia de la playa.jpg")), "los clones no se tocan al importar");
  const bb = (await invoke("batches_list")).find((b) => b.kind === "import");
  const ub = await invoke("batch_undo", { id: bb.id });
  ok(ub.problems.length === 0, `deshacer sin problemas (${JSON.stringify(ub.problems)})`);
  ok(JSON.stringify(tree(`${R}run2`)) === JSON.stringify(beforeB), "deshacer deja el origen bit a bit como estaba");
  const q2 = await invoke("media_query", { query: { offset: 0, limit: 10 } });
  ok(q2.total === 0, "la biblioteca queda vacía tras deshacer");

  // Reopen the first library and check that everything is still there.
  const re = await invoke("library_open", { path: lib1 });
  ok(re.itemCount === 6, "reabrir la biblioteca conserva los 6 ítems");
  const st = await invoke("app_state");
  ok(st.recentLibraries.length >= 2, "recientes");
} catch (e) {
  ok(false, `excepción: ${e.stack ?? e}`);
}

ok(consoleErrors.length === 0, `sin errores de consola (${consoleErrors.join(" | ")})`);
writeFileSync(join(shots, "resultado.txt"), log.join("\n") + `\n\nfallas: ${failures}\n`);
console.log(log.join("\n"));
console.log(`\nfallas: ${failures}`);
ws.close();
app.kill();
process.exit(failures ? 1 : 0);
