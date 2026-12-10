#!/usr/bin/env python3
"""Release-age cooldown for Cargo, the equivalent of pnpm's minimumReleaseAge.

Cargo has no built-in cooldown, so this script reads the workspace Cargo.lock,
asks crates.io when each locked version was published, and reports every
crate younger than MIN_AGE_DAYS. With --apply it downgrades each offender to
its newest semver-compatible version that is old enough, using
`cargo update -p <name>@<version> --precise <older>`, and repeats until the
lockfile is clean (a downgrade can pull in other versions).

Usage, from the repo root:
    python scripts/cargo-cooldown.py            # report only, exit 1 if any offender
    python scripts/cargo-cooldown.py --apply    # fix the lockfile in place

Only the crates.io API is contacted (read-only, one request per crate,
throttled to about one per second as its usage policy asks). Responses are
cached in target/cargo-cooldown-cache.json so reruns are fast.
Path dependencies (the workspace's own crates) are skipped.
"""

import json
import os
import re
import subprocess
import sys
import time
import urllib.request
from datetime import datetime, timedelta, timezone

MIN_AGE_DAYS = 7
MAX_ROUNDS = 6
USER_AGENT = "acervo-cargo-cooldown (+https://github.com/jj-p-p/acervo)"

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# Acervo workspace root: a single Cargo.lock for all crates.
CRATE_DIR = ROOT
LOCK = os.path.join(CRATE_DIR, "Cargo.lock")
CACHE = os.path.join(ROOT, "target", "cargo-cooldown-cache.json")


def parse_lock(path):
    text = open(path, encoding="utf-8").read()
    out = []
    for block in text.split("[[package]]")[1:]:
        name = re.search(r'^name = "([^"]+)"', block, re.M)
        version = re.search(r'^version = "([^"]+)"', block, re.M)
        source = re.search(r'^source = "([^"]+)"', block, re.M)
        if not name or not version:
            continue
        # No `source` line means a path dependency (our own crate); skip it.
        if not source or "crates.io" not in source.group(1):
            continue
        out.append((name.group(1), version.group(1)))
    return out


def load_cache():
    try:
        return json.load(open(CACHE, encoding="utf-8"))
    except (OSError, ValueError):
        return {}


def save_cache(cache):
    os.makedirs(os.path.dirname(CACHE), exist_ok=True)
    json.dump(cache, open(CACHE, "w", encoding="utf-8"))


def fetch_versions(name, cache):
    """Returns {version: created_at ISO string} for a crate, yanked ones excluded."""
    if name in cache:
        return cache[name]
    url = f"https://crates.io/api/v1/crates/{name}/versions"
    req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    for attempt in range(4):
        try:
            with urllib.request.urlopen(req, timeout=30) as resp:
                data = json.load(resp)
            break
        except Exception as ex:  # network hiccup or 429: back off and retry
            if attempt == 3:
                raise SystemExit(f"crates.io no respondio para {name}: {ex}")
            time.sleep(5 * (attempt + 1))
    versions = {v["num"]: v["created_at"] for v in data["versions"] if not v.get("yanked")}
    cache[name] = versions
    save_cache(cache)
    time.sleep(1.0)
    return versions


def parse_semver(v):
    m = re.match(r"^(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?", v)
    if not m:
        return None
    pre = m.group(4)
    return (int(m.group(1)), int(m.group(2)), int(m.group(3)), pre)


def compatible(a, b):
    """Cargo caret semantics: same major, or same minor when major is 0."""
    if a is None or b is None:
        return False
    if a[0] != b[0]:
        return False
    if a[0] == 0:
        return a[1] == b[1]
    return True


def age_days(created_at, now):
    dt = datetime.fromisoformat(created_at.replace("Z", "+00:00"))
    return (now - dt).total_seconds() / 86400.0


def newest_old_enough(current, versions, now, allow_newer=False):
    """Newest compatible, published (not yanked) version old enough to use. Only older ones
    unless `allow_newer` (a yanked version may have to move up to a fixed release)."""
    cur = parse_semver(current)
    best = None
    for num, created in versions.items():
        sv = parse_semver(num)
        if sv is None or sv[3] is not None:  # skip pre-releases
            continue
        if not compatible(cur, sv) or sv == cur or (sv > cur and not allow_newer):
            continue
        if age_days(created, now) < MIN_AGE_DAYS:
            continue
        if best is None or sv > parse_semver(best):
            best = num
    return best


def one_round(apply, cache, now):
    offenders = []
    for name, version in parse_lock(LOCK):
        versions = fetch_versions(name, cache)
        created = versions.get(version)
        if created is None:
            # Not among the published, non-yanked versions: it was yanked. Cargo keeps using a
            # yanked version that is already in the lockfile, which is exactly why it must not pass.
            target = newest_old_enough(version, versions, now, allow_newer=True)
            offenders.append((name, version, None, target))
            continue
        age = age_days(created, now)
        if age < MIN_AGE_DAYS:
            target = newest_old_enough(version, versions, now)
            offenders.append((name, version, age, target))
    if not offenders:
        return 0
    print(f"  {len(offenders)} crate(s) retirados (yanked) o con menos de {MIN_AGE_DAYS} dias:")
    for name, version, age, target in offenders:
        fix = f"-> {target}" if target else "-> sin version compatible utilizable"
        why = "retirada (yanked)" if age is None else f"{age:.1f} d"
        print(f"    {name}@{version} ({why}) {fix}")
    if not apply:
        return len(offenders)
    stubborn = []
    for name, version, _, target in offenders:
        if not target:
            continue
        cmd = ["cargo", "update", "-p", f"{name}@{version}", "--precise", target]
        r = subprocess.run(cmd, cwd=CRATE_DIR, capture_output=True, text=True)
        if r.returncode != 0:
            stubborn.append((name, version, target))
    if stubborn:
        # Crates that pin each other with exact versions (wasm-bindgen, js-sys,
        # web-sys...) cannot move one at a time: rewrite the whole group in the
        # lockfile and let `cargo fetch` validate the graph and fill the checksums.
        print(f"    {len(stubborn)} crate(s) se bajan en grupo editando el lockfile:")
        for name, version, target in stubborn:
            print(f"      {name} {version} -> {target}")
        original = open(LOCK, encoding="utf-8").read()
        rewrite_lock(stubborn)
        r = subprocess.run(["cargo", "fetch"], cwd=CRATE_DIR, capture_output=True, text=True)
        if r.returncode != 0:
            # The edited lockfile is not a valid graph (an exact pin in a Cargo.toml, for example):
            # put the original back and fail, instead of reporting a lockfile cargo cannot use.
            open(LOCK, "w", encoding="utf-8", newline="\n").write(original)
            print("    cargo fetch rechazo el lockfile editado; se restauro el original:")
            print("      " + "\n      ".join(r.stderr.strip().splitlines()[-6:]))
            sys.exit(1)
    return len(offenders)


def rewrite_lock(changes):
    """Sets new versions for the given crates in Cargo.lock and drops their checksums."""
    text = open(LOCK, encoding="utf-8").read()
    blocks = text.split("[[package]]")
    wanted = {(n, v): t for n, v, t in changes}
    for i in range(1, len(blocks)):
        name = re.search(r'^name = "([^"]+)"', blocks[i], re.M)
        version = re.search(r'^version = "([^"]+)"', blocks[i], re.M)
        if not name or not version:
            continue
        target = wanted.get((name.group(1), version.group(1)))
        if not target:
            continue
        blocks[i] = re.sub(r'^version = "[^"]+"', f'version = "{target}"', blocks[i], count=1, flags=re.M)
        blocks[i] = re.sub(r'^checksum = "[^"]+"\n', "", blocks[i], count=1, flags=re.M)
    open(LOCK, "w", encoding="utf-8", newline="\n").write("[[package]]".join(blocks))


def main():
    apply = "--apply" in sys.argv
    now = datetime.now(timezone.utc)
    cache = load_cache()
    for rnd in range(1, MAX_ROUNDS + 1):
        print(f"ronda {rnd}: revisando {LOCK}")
        remaining = one_round(apply, cache, now)
        if remaining == 0:
            print("Cargo.lock cumple el cooldown.")
            return 0
        if not apply:
            return 1
    print("Quedan crates sin resolver tras varias rondas; revisar a mano.")
    return 1


if __name__ == "__main__":
    sys.exit(main())
