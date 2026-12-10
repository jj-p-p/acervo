#!/usr/bin/env python3
"""Descarga los modelos ONNX de reconocimiento facial y verifica su SHA-256 (ADR-0010).

Los modelos no se versionan en git (ADR-0002). Este script los deja en `resources/models/`
(o en la carpeta indicada) solo si el hash coincide con el fijado aquí. Si el archivo ya
existe y su hash coincide, no descarga nada; si existe con otro hash, falla sin tocarlo.

Uso, desde la raíz del repo:
    python -I scripts/fetch-models.py [carpeta]

Código de salida 0 = todos los modelos presentes y verificados.
"""

import hashlib
import os
import sys
import tempfile
import urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DEFAULT_DIR = os.path.join(ROOT, "resources", "models")
UA = "acervo-fetch-models (+https://github.com/jj-p-p/acervo)"
ZOO = "https://media.githubusercontent.com/media/opencv/opencv_zoo/main/models/"

MODELS = [
    (
        "face_detection_yunet_2023mar.onnx",
        ZOO + "face_detection_yunet/face_detection_yunet_2023mar.onnx",
        "8f2383e4dd3cfbb4553ea8718107fc0423210dc964f9f4280604804ed2552fa4",
    ),
    (
        "face_recognition_sface_2021dec.onnx",
        ZOO + "face_recognition_sface/face_recognition_sface_2021dec.onnx",
        "0ba9fbfa01b5270c96627c4ef784da859931e02f04419c829e83484087c34e79",
    ),
]


def sha256_of(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def fetch(name, url, expected, dest_dir):
    final = os.path.join(dest_dir, name)
    if os.path.exists(final):
        got = sha256_of(final)
        if got == expected:
            print(f"ok        {name} (ya estaba)")
            return True
        print(f"ERROR     {name} existe con otro hash ({got}); no se toca", file=sys.stderr)
        return False

    # Downloads to a temporary in the same folder and only renames it if the hash matches.
    fd, tmp = tempfile.mkstemp(prefix=name + ".", suffix=".part", dir=dest_dir)
    try:
        h = hashlib.sha256()
        req = urllib.request.Request(url, headers={"User-Agent": UA})
        with os.fdopen(fd, "wb") as out, urllib.request.urlopen(req, timeout=300) as r:
            for chunk in iter(lambda: r.read(1 << 20), b""):
                h.update(chunk)
                out.write(chunk)
        got = h.hexdigest()
        if got != expected:
            print(f"ERROR     {name}: hash {got}, se esperaba {expected}", file=sys.stderr)
            return False
        os.rename(tmp, final)  # fails if someone created the destination in the meantime
        tmp = None
        print(f"ok        {name} (descargado y verificado)")
        return True
    finally:
        if tmp is not None and os.path.exists(tmp):
            os.remove(tmp)


def main():
    dest_dir = os.path.abspath(sys.argv[1]) if len(sys.argv) > 1 else DEFAULT_DIR
    os.makedirs(dest_dir, exist_ok=True)
    results = [fetch(n, u, h, dest_dir) for n, u, h in MODELS]
    return 0 if all(results) else 1


if __name__ == "__main__":
    sys.exit(main())
