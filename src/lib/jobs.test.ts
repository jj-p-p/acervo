import { test } from "node:test";
import assert from "node:assert/strict";
import { cancelCopy, currentFile, jobTooltip, jobVerb, navForJob, needsCancelConfirm, stageStep } from "./jobs.ts";

test("cada trabajo largo se indica en la sección donde vive; los de fondo no", () => {
  assert.equal(navForJob("analyze"), "import");
  assert.equal(navForJob("execute"), "import");
  assert.equal(navForJob("release"), "history");
  assert.equal(navForJob("undo"), "history");
  assert.equal(navForJob("verify"), "settings");
  assert.equal(navForJob("adjust"), "library");
  assert.equal(navForJob("faces"), null);
  assert.equal(navForJob("thumbs"), null);
});

test("el indicador dice qué hace, el porcentaje y el tiempo restante", () => {
  assert.equal(jobTooltip({ job: "execute", stage: "execute" }, 42, "Quedan unas 3 h"), "Importando: 42 % · quedan unas 3 h");
  assert.equal(jobTooltip({ job: "analyze", stage: "scan" }, null, null), "Analizando: …");
  assert.equal(jobTooltip({ job: "release", stage: "delete" }, 7, "En pausa"), "Eliminando clones: 7 % · en pausa");
  assert.equal(jobVerb({ job: "release", stage: "stage" }), "Preparando clones");
});

test("etapa N de M solo en trabajos de varias etapas", () => {
  assert.deepEqual(stageStep({ job: "analyze", stage: "scan" }), { index: 1, count: 5 });
  assert.deepEqual(stageStep({ job: "analyze", stage: "analyze" }), { index: 2, count: 5 });
  assert.deepEqual(stageStep({ job: "analyze", stage: "plan" }), { index: 5, count: 5 });
  assert.equal(stageStep({ job: "execute", stage: "execute" }), null);
  assert.equal(stageStep({ job: "release", stage: "stage" }), null);
  // Etapa no prevista en un trabajo de varias etapas: no se inventa un número.
  assert.equal(stageStep({ job: "analyze", stage: "recover" }), null);
});

test("el archivo en curso se muestra solo por su nombre", () => {
  assert.equal(currentFile("D:\\Fotos\\2019\\IMG_2041.MOV"), "IMG_2041.MOV");
  assert.equal(currentFile("/home/x/a.jpg"), "a.jpg");
  assert.equal(currentFile("\\\\srv\\share\\DSC1.ARW"), "DSC1.ARW");
  assert.equal(currentFile("solo.jpg"), "solo.jpg");
  assert.equal(currentFile("D:\\Fotos\\"), "Fotos");
  assert.equal(currentFile(null), null);
  assert.equal(currentFile("  "), null);
});

test("cancelar pide confirmación recién después de un minuto de trabajo", () => {
  assert.equal(needsCancelConfirm(null), false);
  assert.equal(needsCancelConfirm(0), false);
  assert.equal(needsCancelConfirm(59_999), false);
  assert.equal(needsCancelConfirm(60_000), true);
  assert.equal(needsCancelConfirm(12 * 3600_000), true);
});

test("el diálogo de cancelar explica qué queda hecho según el trabajo", () => {
  assert.equal(cancelCopy({ job: "analyze", stage: "analyze" }).title, "¿Cancelar el análisis?");
  assert.match(cancelCopy({ job: "analyze", stage: "analyze" }).text, /queda guardado/);
  assert.equal(cancelCopy({ job: "execute", stage: "execute" }).title, "¿Cancelar la importación?");
  assert.match(cancelCopy({ job: "execute", stage: "execute" }).text, /verificado en la biblioteca/);
  assert.equal(cancelCopy({ job: "release", stage: "delete" }).title, "¿Cancelar la eliminación?");
  assert.equal(cancelCopy({ job: "release", stage: "stage" }).title, "¿Cancelar la preparación?");
  assert.equal(cancelCopy({ job: "verify", stage: "verify" }).title, "¿Cancelar la verificación?");
});

test("la mejora de videos se indica en la biblioteca y explica qué pasa al cancelar", () => {
  assert.equal(navForJob("enhance"), "library");
  assert.equal(jobVerb({ job: "enhance", stage: "enhance" }), "Mejorando videos");
  assert.match(cancelCopy({ job: "enhance", stage: "enhance" }).text, /sin dejar archivos a medias/);
});
