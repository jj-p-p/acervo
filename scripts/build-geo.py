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
import io
import json
import os
import sys
import urllib.request
import zipfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "resources", "geo")
UA = "acervo-build-geo (juanpbarrigaq@gmail.com)"

GEONAMES = "https://download.geonames.org/export/dump/"
CLDR_TAG = "48.0.0"
CLDR_URL = (
    "https://raw.githubusercontent.com/unicode-org/cldr-json/"
    f"{CLDR_TAG}/cldr-json/cldr-localenames-full/main/es/territories.json"
)


def fetch(url):
    req = urllib.request.Request(url, headers={"User-Agent": UA})
    with urllib.request.urlopen(req, timeout=120) as r:
        return r.read()


def clean(s):
    # Ningún campo puede romper el TSV.
    return s.replace("\t", " ").replace("\r", " ").replace("\n", " ").strip()


def main():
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

    with open(os.path.join(OUT, "cities.tsv"), "w", encoding="utf-8", newline="\n") as fh:
        for name, region, cc, lat, lon in rows:
            fh.write(f"{name}\t{region}\t{cc}\t{lat:.4f}\t{lon:.4f}\n")

    terr = json.loads(fetch(CLDR_URL))["main"]["es"]["localeDisplayNames"]["territories"]
    countries = sorted(
        (k, clean(v)) for k, v in terr.items() if len(k) == 2 and k.isalpha() and k.isupper()
    )
    with open(os.path.join(OUT, "countries-es.tsv"), "w", encoding="utf-8", newline="\n") as fh:
        for code, name in countries:
            fh.write(f"{code}\t{name}\n")

    today = datetime.date.today().isoformat()
    with open(os.path.join(OUT, "ATTRIBUTION.md"), "w", encoding="utf-8", newline="\n") as fh:
        fh.write(
            "# Atribución de los datos geográficos\n\n"
            f"Generados con `scripts/build-geo.py` el {today}.\n\n"
            "## GeoNames\n\n"
            "`cities.tsv` deriva de `cities15000.zip` y `admin1CodesASCII.txt` de GeoNames\n"
            "(https://www.geonames.org/), publicados bajo la licencia Creative Commons\n"
            "Attribution 4.0 (https://creativecommons.org/licenses/by/4.0/). Cambios: se\n"
            "conservan solo nombre, región, país y coordenadas redondeadas a 4 decimales.\n\n"
            "## Unicode CLDR\n\n"
            f"`countries-es.tsv` deriva de `cldr-localenames-full` {CLDR_TAG} (nombres de\n"
            "territorios en español), Copyright Unicode, Inc., distribuido bajo la Unicode\n"
            "License v3 (https://www.unicode.org/license.txt).\n"
        )

    print(f"{len(rows)} ciudades, {len(countries)} países en {OUT}")


if __name__ == "__main__":
    sys.exit(main())
