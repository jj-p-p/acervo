# Mutaciones de la lógica de la interfaz (src/lib). Node 24 no ejecuta los .ts con
# `node --test src/`: necesita el patrón explícito, por eso se redefine $TS aquí.
TS='node --test "src/**/*.test.ts"'

# --- datetime.ts
run_mutation "bisiesto ignora la regla de 400" src/lib/datetime.ts \
  '(year % 4 === 0 && year % 100 !== 0) || year % 400 === 0' '(year % 4 === 0 && year % 100 !== 0)' "$TS"
run_mutation "parseCivil acepta el día 0" src/lib/datetime.ts \
  'if (c.day < 1 || c.day > daysInMonth(c.year, c.month)) return null;' 'if (c.day > daysInMonth(c.year, c.month)) return null;' "$TS"
run_mutation "desfase negativo pierde el signo" src/lib/datetime.ts \
  'return o.negative ? -total : total;' 'return total;' "$TS"
run_mutation "fecha fija sin fecha previa no aplica" src/lib/datetime.ts \
  '    return c ? formatCivil(c) : null;
  }
  return capture === null' '    return c && capture !== null ? formatCivil(c) : null;
  }
  return capture === null' "$TS"

# --- format.ts
run_mutation "miles sin separador" src/lib/format.ts \
  's.replace(/\B(?=(\d{3})+(?!\d))/g, ".")' 's' "$TS"
run_mutation "bytes con unidades decimales" src/lib/format.ts \
  'while (v >= 1024 && i < units.length - 1) {
    v /= 1024;' 'while (v >= 1000 && i < units.length - 1) {
    v /= 1000;' "$TS"

# --- filters.ts
run_mutation "rango de fechas invertido no se corrige" src/lib/filters.ts \
  'if (from && to && from > to) [from, to] = [to, from];' '' "$TS"
run_mutation "agrupar versiones no viaja a la consulta" src/lib/filters.ts \
  'if (f.groupVersions) q.groupVersions = true;' '' "$TS"
run_mutation "la consulta comparte el arreglo de etiquetas" src/lib/filters.ts \
  'q.tagIds = [...f.tagIds];' 'q.tagIds = f.tagIds;' "$TS"

# --- grid.ts
run_mutation "sin fecha no se agrega al final" src/lib/grid.ts \
  'push("undated", "Sin fecha", null, null, total - start);' '' "$TS"
run_mutation "meses no se recortan al total" src/lib/grid.ts \
  'const count = Math.min(b.count, total - start);' 'const count = b.count;' "$TS"
run_mutation "filas visibles sin piso" src/lib/grid.ts \
  'const firstRow = Math.max(0, Math.floor((lo - rowsTop) / rowH));' 'const firstRow = Math.floor((lo - rowsTop) / rowH);' "$TS"

# --- selection.ts
run_mutation "Mayús no usa el ancla" src/lib/selection.ts \
  'const lo = Math.min(sel.anchor, ev.index);' 'const lo = ev.index;' "$TS"
run_mutation "modo todo ignora excepciones" src/lib/selection.ts \
  'return sel.all ? !sel.excluded.has(id) : sel.ids.has(id);' 'return sel.all ? true : sel.ids.has(id);' "$TS"

# --- importFlow.ts
run_mutation "mover no exige confirmación" src/lib/importFlow.ts \
  'if (s.mode === "move" && !s.moveConfirmed) return false;' '' "$TS"
run_mutation "espacio sin margen" src/lib/importFlow.ts \
  'plan.bytesNeeded + SPACE_MARGIN <= plan.bytesFree' 'plan.bytesNeeded <= plan.bytesFree' "$TS"
run_mutation "copiar es el modo por defecto" src/lib/importFlow.ts \
  '  mode: "move",
  plan: null,' '  mode: "copy",
  plan: null,' "$TS"
run_mutation "error en el análisis no vuelve a origen" src/lib/importFlow.ts \
  'const back: Step = s.step === "analyzing" ? "select"' 'const back: Step = s.step === "analyzing" ? "review"' "$TS"

# --- release.ts (eliminar clones)
run_mutation "eliminar sin cantidad exacta" src/lib/release.ts \
  'return parseConfirmCount(text) === staged;' 'return parseConfirmCount(text) !== null;' "$TS"
run_mutation "eliminar con cero preparados" src/lib/release.ts \
  'if (!Number.isSafeInteger(staged) || staged <= 0) return false;' 'if (!Number.isSafeInteger(staged)) return false;' "$TS"
run_mutation "confirmación acepta coma de miles" src/lib/release.ts \
  'if (/^\d{1,3}(\.\d{3})+$/.test(t))' 'if (/^\d{1,3}([.,]\d{3})+$/.test(t))' "$TS"
run_mutation "preparar sin revisión obligatoria" src/lib/release.ts \
  'if (pendingReview(o, s).length > 0) return false;' '' "$TS"
run_mutation "originales copiados disponibles en modo mover" src/lib/release.ts \
  'return cls !== "in_library" || mode === "copy";' 'return true;' "$TS"
run_mutation "volumen de red mal recortado" src/lib/release.ts \
  'return `\\\\${unc[1]}\\${unc[2]}\\`;' 'return `\\\\${unc[1]}\\`;' "$TS"

# --- retention.ts (política de conservación)
run_mutation "max_extras ignorado" src/lib/retention.ts \
  'if (p.maxExtras !== null && extras >= p.maxExtras) break;' '' "$TS"
run_mutation "always no cuenta en los extras" src/lib/retention.ts \
  'let extras = kept.length - 1;' 'let extras = 0;' "$TS"
run_mutation "maestro elegido a mano ignorado" src/lib/retention.ts \
  'const master = distinct.find((m) => m.index === forcedMaster) ?? ordered[0];' 'const master = ordered[0];' "$TS"
run_mutation "copias idénticas entran a la evaluación" src/lib/retention.ts \
  'const distinct = members.filter((m) => !m.duplicate);' 'const distinct = members;' "$TS"
run_mutation "calidad prefiere menos píxeles" src/lib/retention.ts \
  'return b.pixels - a.pixels ||' 'return a.pixels - b.pixels ||' "$TS"
run_mutation "desempate por ruta más larga" src/lib/retention.ts \
  'a.path.length - b.path.length' 'b.path.length - a.path.length' "$TS"
run_mutation "ajuste rápido ignora max_extras" src/lib/retention.ts \
  '    a.maxExtras === b.maxExtras
  );' '    true
  );' "$TS"
run_mutation "solo el JPG con prioridad estándar" src/lib/retention.ts \
  'priority: ["camera_jpeg", "export", "raw", "resized"],' 'priority: STD,' "$TS"
run_mutation "mover tipo fuera del rango" src/lib/retention.ts \
  'if (i < 0 || j < 0 || j >= p.priority.length) return p;' 'if (i < 0) return p;' "$TS"

# --- clones.ts
run_mutation "familia vacía permitida" src/lib/clones.ts \
  'return !!m && m.kept && keptCount(f) <= 1;' 'return false;' "$TS"
run_mutation "filtro cuenta versiones conservadas" src/lib/clones.ts \
  'f.members.some((m) => !m.kept && m.reason === reason)' 'f.members.some((m) => m.reason === reason)' "$TS"
run_mutation "copia idéntica como maestro" src/lib/clones.ts \
  'return !!m && !m.master && m.reason !== "duplicate";' 'return !!m && !m.master;' "$TS"
run_mutation "espacio por disco ignora las clases elegidas" src/lib/release.ts \
  'perVolume.filter((v) => set.has(v.class)),' 'perVolume,' "$TS"
run_mutation "cámara repite la marca" src/lib/format.ts \
  'if (!mk || md.toLowerCase().includes(mk.toLowerCase())) return md;' 'if (!mk) return md;' "$TS"
run_mutation "instante sin pasar a hora local" src/lib/format.ts \
  'const d = new Date(utc - offsetMinutes * 60_000);' 'const d = new Date(utc);' "$TS"

# --- eta.ts (porcentaje global y tiempo restante)
run_mutation "eta: ignora los bytes y mide por cantidad" src/lib/eta.ts \
  'if (p.bytesTotal > 0) return clamp01(p.bytesDone / p.bytesTotal);' '' "$TS"
run_mutation "eta: no suma el peso de las etapas previas" src/lib/eta.ts \
  'const before = stages.slice(0, idx).reduce((a, s) => a + s.weight, 0);' 'const before = 0;' "$TS"
run_mutation "eta: el avance puede retroceder" src/lib/eta.ts \
  's.progress = Math.max(s.progress, Math.min(overallFraction(p), MAX_UNFINISHED));' 's.progress = Math.min(overallFraction(p), MAX_UNFINISHED);' "$TS"
run_mutation "eta: muestra 100 antes de terminar" src/lib/eta.ts \
  'const percent = s.finished ? 100 : Math.min(99, Math.floor(s.progress * 100));' 'const percent = s.finished ? 100 : Math.round(overallFractionSafe(s) * 100);
  function overallFractionSafe(x: EtaState) { return x.progress >= MAX_UNFINISHED ? 1 : x.progress; }' "$TS"
run_mutation "eta: la pausa cuenta como trabajo" src/lib/eta.ts \
  'if (gap > PAUSE_GAP_MS) {' 'if (false) {' "$TS"
run_mutation "eta: muestrea la velocidad en cada evento" src/lib/eta.ts \
  'if (s.sampleAt !== null && now - s.sampleAt >= RATE_INTERVAL_MS) {' 'if (s.sampleAt !== null && now > s.sampleAt) {' "$TS"
run_mutation "eta: estima sin tiempo mínimo" src/lib/eta.ts \
  'if (s.workedMs < MIN_ELAPSED_MS || s.samples < MIN_SAMPLES) return null;' 'if (s.samples < MIN_SAMPLES) return null;' "$TS"
run_mutation "eta: estima sin muestras suficientes" src/lib/eta.ts \
  'if (s.workedMs < MIN_ELAPSED_MS || s.samples < MIN_SAMPLES) return null;' 'if (s.workedMs < MIN_ELAPSED_MS) return null;' "$TS"
run_mutation "eta: media móvil sin peso temporal" src/lib/eta.ts \
  'const alpha = 1 - Math.exp(-dtMs / TAU_MS);' 'const alpha = 0.5;' "$TS"
run_mutation "eta: el texto salta con cualquier variación" src/lib/eta.ts \
  'Math.abs(rounded - prev) / prev > SHOW_TOLERANCE' 'rounded !== prev' "$TS"
run_mutation "eta: un trabajo nuevo no reinicia" src/lib/eta.ts \
  'if (s.job !== p.job) Object.assign(s, newEta(), { job: p.job });' 'if (s.job === null) s.job = p.job;' "$TS"
run_mutation "eta: tramo de 15 min mal redondeado" src/lib/eta.ts \
  'if (min < 600) return Math.round(min / 15) * 15 * 60;' 'if (min < 600) return Math.round(min) * 60;' "$TS"
run_mutation "eta: un minuto en plural" src/lib/eta.ts \
  'if (h === 0) return m === 1 ? "un minuto" : `unos ${m} min`;' 'if (h === 0) return `unos ${m} min`;' "$TS"
run_mutation "eta: recorte de ruta pierde el nombre del archivo" src/lib/eta.ts \
  'const tail = Math.ceil(keep * 0.6);' 'const tail = 3;' "$TS"
run_mutation "eta: caras con total sin pendientes" src/lib/eta.ts \
  'total: s.done + s.pending,' 'total: s.pending,' "$TS"
run_mutation "eta: velocidad de etapa no se reinicia al cambiar" src/lib/eta.ts \
  '    s.speedAt = null;
    s.filesPerSec = null;' '    s.speedAt = s.speedAt;' "$TS"
