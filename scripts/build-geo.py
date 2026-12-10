#!/usr/bin/env python3
"""Genera los datos de geocodificación inversa sin conexión (ADR-0011).

Descarga GeoNames `cities15000.zip` y `admin1CodesASCII.txt` (CC BY 4.0) y los nombres de
territorios en español de Unicode CLDR (versión fija), y escribe:

    resources/geo/cities.tsv        nombre, región, código de país, lat, lon (4 decimales)
    resources/geo/countries-es.tsv  código de país, nombre en español
    resources/geo/ATTRIBUTION.md    atribución y fecha de descarga

Solo biblioteca estándar. Uso, desde la raíz del repo:
    python -I scripts/build-geo.py
"""

import datetime
import hashlib
import io
import json
import os
import sys
import urllib.request
import zipfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "resources", "geo")
UA = "acervo-build-geo (+https://github.com/jj-p-p/acervo)"

GEONAMES = "https://download.geonames.org/export/dump/"
CLDR_TAG = "48.0.0"
CLDR_URL = (
    "https://raw.githubusercontent.com/unicode-org/cldr-json/"
    f"{CLDR_TAG}/cldr-json/cldr-localenames-full/main/es/territories.json"
)
# The CLDR release is fixed by tag, so its input is pinned.
CLDR_SHA256 = "027b9c91d4e923d506b404415648691ef41ebde721aa454cee4d9f7f66b3ea62"
# SHA-256 of the reviewed outputs. GeoNames publishes no version for cities15000.zip, so its input
# cannot be pinned: its output is, and a new download only replaces the file after review.
OUTPUT_SHA256 = {
    "cities.tsv": "758a48815386ae3c99c33d57a433a0ef2e730986aa161f8aff76cdb05f156f2d",
    "countries-es.tsv": "847a2201ff05686366d0757ac08a2d8154780b4ce040fcc9c637c4a64617e229",
}


def fetch(url):
    req = urllib.request.Request(url, headers={"User-Agent": UA})
    with urllib.request.urlopen(req, timeout=120) as r:
        return r.read()


def fetch_pinned(url, sha256):
    """Downloads `url` and refuses it unless its SHA-256 is the pinned one."""
    data = fetch(url)
    got = hashlib.sha256(data).hexdigest()
    if got != sha256:
        raise SystemExit(f"{url}: SHA-256 {got}, se esperaba {sha256}; no se usa")
    return data


def write_reviewed(name, text, accept_new):
    """Writes `name` only if its content is the reviewed one (or `accept_new` is set, after the
    diff against the committed file has been reviewed). Nothing is written otherwise."""
    data = text.encode("utf-8")
    got = hashlib.sha256(data).hexdigest()
    if got != OUTPUT_SHA256[name] and not accept_new:
        raise SystemExit(
            f"{name}: la salida tiene SHA-256 {got}, no el revisado. Revisa el diff con el archivo "
            "guardado en el repositorio y vuelve a ejecutar con --accept-new-data para aceptarla."
        )
    with open(os.path.join(OUT, name), "wb") as fh:
        fh.write(data)


def clean(s):
    # No field can break the TSV.
    return s.replace("\t", " ").replace("\r", " ").replace("\n", " ").strip()


def main():
    accept_new = "--accept-new-data" in sys.argv[1:]
    os.makedirs(OUT, exist_ok=True)

    admin1 = {}
    for line in fetch(GEONAMES + "admin1CodesASCII.txt").decode("utf-8").splitlines():
        parts = line.split("\t")
        if len(parts) >= 2:
            admin1[parts[0]] = clean(parts[1])

    with zipfile.ZipFile(io.BytesIO(fetch(GEONAMES + "cities15000.zip"))) as z:
        raw = z.read("cities15000.txt").decode("utf-8")

    rows = []
    for line in raw.splitlines():
        f = line.split("\t")
        if len(f) < 11:
            continue
        name, lat, lon, cc, a1 = f[1], float(f[4]), float(f[5]), f[8], f[10]
        if not cc:
            continue
        region = admin1.get(f"{cc}.{a1}", "")
        rows.append((clean(name), region, cc, round(lat, 4), round(lon, 4)))
    rows.sort(key=lambda r: (r[2], r[0], r[3], r[4]))

    cities = "".join(f"{name}\t{region}\t{cc}\t{lat:.4f}\t{lon:.4f}\n" for name, region, cc, lat, lon in rows)
    write_reviewed("cities.tsv", cities, accept_new)

    terr = json.loads(fetch_pinned(CLDR_URL, CLDR_SHA256))["main"]["es"]["localeDisplayNames"]["territories"]
    countries = sorted(
        (k, clean(v)) for k, v in terr.items() if len(k) == 2 and k.isalpha() and k.isupper()
    )
    write_reviewed("countries-es.tsv", "".join(f"{code}\t{name}\n" for code, name in countries), accept_new)

    today = datetime.date.today().isoformat()
    with open(os.path.join(OUT, "ATTRIBUTION.md"), "w", encoding="utf-8", newline="\n") as fh:
        fh.write(
            "# Geographic data attribution\n\n"
            f"Generated with `scripts/build-geo.py` on {today}.\n\n"
            "## GeoNames\n\n"
            "`cities.tsv` derives from `cities15000.zip` and `admin1CodesASCII.txt` from GeoNames\n"
            "(https://www.geonames.org/), published under the Creative Commons\n"
            "Attribution 4.0 license (https://creativecommons.org/licenses/by/4.0/). Changes: only\n"
            "name, region, country and coordinates rounded to 4 decimals are kept.\n\n"
            "## Unicode CLDR\n\n"
            f"`countries-es.tsv` derives from `cldr-localenames-full` {CLDR_TAG} (territory names in\n"
            "Spanish), Copyright Unicode, Inc., distributed under the Unicode\n"
            "License v3 (https://www.unicode.org/license.txt).\n"
        )

    print(f"{len(rows)} cities, {len(countries)} countries in {OUT}")


if __name__ == "__main__":
    sys.exit(main())
