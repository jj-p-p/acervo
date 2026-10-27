#!/usr/bin/env bash
# Mutation check: demuestra que las pruebas valen algo rompiendo el código a propósito y
# exigiendo que alguna prueba falle. Cada mutación se revierte con `git checkout`, así que
# se ejecuta sobre un árbol limpio (el script se niega a empezar si no lo está).
#
# Las mutaciones viven en scripts/mutations/*.sh, una por área, como llamadas a
# `run_mutation <etiqueta> <archivo> <texto-original> <texto-mutado> <comando-de-prueba>`.
# Comandos de prueba disponibles: $META, $CORE, $WIN, $APP, $TS.
#
# Uso (Git Bash, desde la raíz):  bash scripts/mutation-check.sh
#   MUTATION_FILTER=<regex>  ejecuta solo las mutaciones cuya etiqueta coincide.
#   MUTATION_FILES=<glob>    ejecuta solo esos archivos de scripts/mutations/.
# Código de salida 0 = todas detectadas; 1 = al menos una sobrevivió.

set -u
cd "$(dirname "$0")/.."

if ! git diff --quiet; then
  echo "Hay cambios sin commitear; commitea o guarda antes de mutar." >&2
  exit 2
fi

survived=0
caught=0

run_mutation() {
  local label="$1" file="$2" src="$3" dst="$4" cmd="$5"
  if [ -n "${MUTATION_FILTER:-}" ] && ! [[ "$label" =~ $MUTATION_FILTER ]]; then return; fi
  python -I - "$file" "$src" "$dst" <<'PY'
import sys
path, src, dst = sys.argv[1:4]
text = open(path, encoding="utf-8").read()
if src not in text:
    print(f"  objetivo de mutación no encontrado en {path}: {src[:60]}", file=sys.stderr)
    sys.exit(3)
open(path, "w", encoding="utf-8", newline="").write(text.replace(src, dst, 1))
PY
  if [ $? -ne 0 ]; then
    echo "[error   ] $label (objetivo no encontrado)"; survived=$((survived + 1)); git checkout -q -- "$file"; return
  fi
  if bash -c "$cmd" >/dev/null 2>&1; then
    echo "[SURVIVED] $label"; survived=$((survived + 1))
  else
    echo "[caught  ] $label"; caught=$((caught + 1))
  fi
  git checkout -q -- "$file"
}

META="cargo test -q -p acervo-meta"
CORE="cargo test -q -p acervo-core"
WIN="cargo test -q -p acervo-win"
APP="cargo test -q -p acervo-app"
TS="node --test \"src/**/*.test.ts\""

for f in scripts/mutations/${MUTATION_FILES:-*.sh}; do
  [ -f "$f" ] || continue
  echo "== $f"
  # shellcheck disable=SC1090
  source "$f"
done

echo
echo "detectadas: $caught, sobrevivientes: $survived"
[ "$survived" -eq 0 ]
