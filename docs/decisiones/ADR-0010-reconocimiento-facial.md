# ADR-0010: reconocimiento facial local con Windows ML

Estado: aceptada. Fecha: 2026-10-27.

## Decisión

- **Motor**: Windows ML integrado en Windows (`Windows.AI.MachineLearning`) mediante el crate
  `windows`. Usa DirectML sobre la GPU (`DirectXHighPerformance`) y cae a CPU si no hay. No
  agrega dependencias (ni `ort` ni `tract`, que traerían binarios nativos o decenas de crates).
- **Modelos** (OpenCV Zoo): detector YuNet `face_detection_yunet_2023mar.onnx` (MIT, 227 KB,
  entrada fija 1x3x640x640, BGR 0-255) y reconocedor SFace `face_recognition_sface_2021dec.onnx`
  (Apache-2.0, 37 MB, entrada 1x3x112x112 RGB 0-255, vector de 128). SHA-256 fijados en
  `scripts/fetch-models.py`. Prueba de concepto en esta máquina (RTX 5060, i5-14600KF):
  YuNet 2,2 ms en GPU y 3,7 ms en CPU; SFace 1,2 ms en GPU y 10,6 ms en CPU.
- **Proceso**: imagen escalada a 640 px por el lado mayor con relleno, YuNet (puntaje 0,8,
  NMS 0,3), caras de al menos 24 px, alineación por similitud a los 5 puntos de referencia de
  ArcFace, SFace, vector normalizado.
- **Agrupamiento**: similitud coseno. Las caras sin persona se agrupan por líder incremental
  con umbral 0,40. El usuario nombra grupos, los fusiona y quita caras sueltas. Una cara se
  sugiere para una persona si su similitud con el centroide supera 0,45; nunca se confirma
  sola.
- Todo corre en segundo plano, se puede pausar y avanza por lotes.
