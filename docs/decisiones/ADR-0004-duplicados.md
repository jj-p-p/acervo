# ADR-0004: detección de duplicados

Estado: aceptada. Fecha: 2026-10-27.

## Contexto

Hay fotos repetidas hasta cuatro veces, a veces con otro nombre. El usuario prefiere la
comparación byte a byte como criterio.

## Decisión

- **Duplicado exacto** = mismo tamaño, mismo BLAKE3 de todo el archivo **y** comparación
  byte a byte confirmada contra el primer miembro del grupo. El hash solo agrupa
  candidatos; la decisión la toma la comparación de bytes. Se incluyen los archivos que ya
  están en la biblioteca (reimportar una tarjeta no duplica nada).
- De un grupo se importa una sola copia. La fecha se resuelve con la mejor evidencia de
  todas las copias (por ejemplo, el nombre `IMG-20190312-WA0001` de una copia sirve aunque la
  copia elegida se llame `foto.jpg`). La copia elegida es la de ruta más corta y, a igualdad,
  la primera en orden alfabético (determinista).
- **Parecidas** (no idénticas): dHash de 64 bits sobre la miniatura, distancia de Hamming
  ≤ 6 y proporción de aspecto dentro de un 5 %. Se agrupan con un índice por bloques (8
  bloques de 8 bits, principio del palomar) para no comparar todos contra todos. **Nunca se
  resuelven solas**: se muestran lado a lado con resolución, tamaño y metadatos, y el usuario
  marca cuáles descartar. Sin decisión, se importan todas.
- Los videos solo se deduplican por igualdad exacta.

## Alternativas descartadas

- Solo hash: suficiente en la práctica, pero el usuario pidió la comparación byte a byte y
  su costo solo aplica a los candidatos.
- Resolver parecidas automáticamente: riesgo de perder ráfagas o ediciones.
