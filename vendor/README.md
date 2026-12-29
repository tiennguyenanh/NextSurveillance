# Components of others

These files are not in the repository because of their size. `vendor.tar.xz` on the Releases page holds them; unpack it in the root folder. Their licences are in `licenses`.

| Folder | What | Licence |
|---|---|---|
| `mtx` | MediaMTX 1.23.0 | MIT |
| `hls` | hls.js 1.7.5 | Apache-2.0 |
| `ort` | ONNX Runtime 1.32.0 | MIT |
| `gpu` | OpenVINO 2026.5, oneTBB, Intel Compute Runtime 24.35, IGC, gmmlib, ocl-icd, zlib | Apache-2.0, MIT, BSD, zlib and others, see `licenses` |
| `ffmpeg` | FFmpeg 8.1.4, unmodified, with its source; `build.sh` builds it | LGPL-2.1 or later |
| `models` | RF-DETR Nano, YOLOX-Tiny | Apache-2.0 |
| `models/sample.bin` | test picture for the GPU, made from "Đường Trần Duy Hưng, Hà Nội" by Trên Quê Hương Ngày Mới, Wikimedia Commons | CC0 |

To build FFmpeg again, unpack `ffmpeg/ffmpeg-8.1.4.tar.xz` into `ffmpeg/src` and run `ffmpeg/build.sh`.
