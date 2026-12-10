# ADR-0010: local face recognition with Windows ML

Status: accepted. Date: 2026-10-27.

## Decision

- **Engine**: Windows ML built into Windows (`Windows.AI.MachineLearning`) through the
  `windows` crate. It uses DirectML on the GPU (`DirectXHighPerformance`) and falls back to
  CPU if there is none. It adds no dependencies (neither `ort` nor `tract`, which would bring
  native binaries or dozens of crates).
- **Models** (OpenCV Zoo): YuNet detector `face_detection_yunet_2023mar.onnx` (MIT, 227 KB,
  fixed input 1x3x640x640, BGR 0-255) and SFace recognizer
  `face_recognition_sface_2021dec.onnx` (Apache-2.0, 37 MB, input 1x3x112x112 RGB 0-255,
  128-dimensional vector). SHA-256 values pinned in `scripts/fetch-models.py`. Proof of
  concept on this machine (RTX 5060, i5-14600KF): YuNet 2.2 ms on GPU and 3.7 ms on CPU;
  SFace 1.2 ms on GPU and 10.6 ms on CPU.
- **Pipeline**: image scaled to 640 px on the longer side with padding, YuNet (score 0.8, NMS
  0.3), faces of at least 24 px, alignment by similarity to the 5 ArcFace reference points,
  SFace, normalized vector.
- **Clustering**: cosine similarity. Faces without a person are grouped by incremental leader
  with a 0.40 threshold. The user names groups, merges them and removes stray faces. A face
  is suggested for a person if its similarity to the centroid exceeds 0.45; it is never
  confirmed automatically.
- Everything runs in the background, can be paused and advances in batches.
