#!/usr/bin/env bash
# Mutation check: shows that the tests are worth something by deliberately breaking the code and
# requiring that some test fail. Each mutation is reverted with `git checkout`, so
# it runs on a clean tree (the script refuses to start if it is not).
#
# The mutations live in scripts/mutations/*.sh, one per area, as calls to
# `run_mutation <label> <file> <original-text> <mutated-text> <test-command>`.
# Available test commands: $META, $CORE, $WIN, $APP, $TS.
#
# Usage (Git Bash, from the root):  bash scripts/mutation-check.sh
#   MUTATION_FILTER=<regex>  runs only the mutations whose label matches.
#   MUTATION_FILES=<glob>    runs only those files from scripts/mutations/.
# Exit code 0 = all detected; 1 = at least one survived.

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
