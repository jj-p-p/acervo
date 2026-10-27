"""Inserta un bloque EXIF mínimo (Make, Model, Software, DateTimeOriginal) en un JPEG.

Uso: python -I exif.py <entrada.jpg> <salida.jpg> "AAAA:MM:DD hh:mm:ss" <make> <model> <software>
Solo biblioteca estándar. Reemplaza cualquier APP1 Exif existente.
"""
import struct
import sys


def ifd(entries, next_offset, data_start):
    """entries: lista de (tag, tipo, valor_bytes, count). Devuelve (bytes del IFD, datos extra)."""
    out = struct.pack(">H", len(entries))
    extra = b""
    for tag, typ, val, count in entries:
        if len(val) <= 4:
            out += struct.pack(">HHI", tag, typ, count) + val.ljust(4, b"\0")
        else:
            out += struct.pack(">HHII", tag, typ, count, data_start + len(extra))
            extra += val + (b"\0" if len(val) % 2 else b"")
    out += struct.pack(">I", next_offset)
    return out, extra


def ascii(s):
    b = s.encode("ascii") + b"\0"
    return (b, len(b))


def build_tiff(date, make, model, software):
    # Diseño: cabecera (8) | IFD0 | datos IFD0 | ExifIFD | datos ExifIFD
    n0 = 4
    ifd0_size = 2 + 12 * n0 + 4
    mk, mk_n = ascii(make)
    md, md_n = ascii(model)
    sw, sw_n = ascii(software)
    # Primera pasada para conocer el tamaño de los datos de IFD0.
    tmp, extra0 = ifd([(0x10F, 2, mk, mk_n), (0x110, 2, md, md_n), (0x131, 2, sw, sw_n), (0x8769, 4, b"\0\0\0\0", 1)], 0, 8 + ifd0_size)
    exif_off = 8 + ifd0_size + len(extra0)
    ifd0, extra0 = ifd(
        [(0x10F, 2, mk, mk_n), (0x110, 2, md, md_n), (0x131, 2, sw, sw_n), (0x8769, 4, struct.pack(">I", exif_off), 1)],
        0,
        8 + ifd0_size,
    )
    dt, dt_n = ascii(date)
    exif_size = 2 + 12 * 1 + 4
    exif, extra1 = ifd([(0x9003, 2, dt, dt_n)], 0, exif_off + exif_size)
    return b"MM\0*" + struct.pack(">I", 8) + ifd0 + extra0 + exif + extra1


def main():
    src, dst, date, make, model, software = sys.argv[1:7]
    data = open(src, "rb").read()
    assert data[:2] == b"\xff\xd8", "no es JPEG"
    i = 2
    segments = []
    while i < len(data):
        if data[i] != 0xFF:
            raise SystemExit("estructura inesperada")
        marker = data[i + 1]
        if marker == 0xDA:  # inicio del escaneo: el resto va tal cual
            segments.append(data[i:])
            break
        length = struct.unpack(">H", data[i + 2 : i + 4])[0]
        seg = data[i : i + 2 + length]
        if not (marker == 0xE1 and seg[4:10] == b"Exif\0\0"):
            segments.append(seg)
        i += 2 + length
    payload = b"Exif\0\0" + build_tiff(date, make, model, software)
    app1 = b"\xff\xe1" + struct.pack(">H", len(payload) + 2) + payload
    open(dst, "wb").write(b"\xff\xd8" + app1 + b"".join(segments))


main()
