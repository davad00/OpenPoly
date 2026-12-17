# Semantic search run with the real SigLIP 2 model

## Model files

`H:\models\siglip2-b16-384` (from `onnx-community/siglip2-base-patch16-384-ONNX`, not committed):

| File | Bytes |
| --- | --- |
| vision_model.onnx | 372,975,112 |
| text_model.onnx | 1,129,469,657 |
| tokenizer.model | 4,241,003 |
| onnxruntime.dll (1.30.0, from the original app) | 16,468,256 |
| onnxruntime_providers_shared.dll | 27,424 |
| onnxruntime_providers_webgpu.dll | 10,959,648 |

All files load; `ort 2.0.0-rc.10` (`load-dynamic`) works with the 1.30 DLL.

## How to run

```
set OPENPOLY_SEMANTIC_MODEL_DIR=H:\models\siglip2-b16-384
build.cmd test -p openpoly-semantic --release --test real_model -- --ignored --nocapture
```

The test is `crates/openpoly-semantic/tests/real_model.rs`. It writes six
synthetic 256×256 thumbnails, runs them through `OnnxSemantic` (load, `sync`,
background embedding into `semantic.sqlite`), then runs text queries and one
image query. Run the normal unit tests without the variable set:
`missing_model_is_unavailable_with_reason` expects no model.

## Results (release build, CPU)

- Model load: 25.7 s. Embedding 6 images: 28.7 s (includes the first text query running concurrently). Text query: 0.4 to 0.75 s.
- Vectors are 768-d, L2-normalised.

| Query | Top 3 (cosine) | |
| --- | --- | --- |
| a solid red image | red 0.160, blue 0.114, green 0.102 | OK |
| green | green 0.129, blue 0.070, red 0.060 | OK |
| a blue square | blue 0.148, sky 0.131, checker 0.093 | OK |
| a black and white checkerboard pattern | checker 0.183, stripes 0.123, green 0.051 | OK |
| vertical stripes | stripes 0.163, checker 0.072, blue 0.067 | OK |
| a clear blue sky | sky 0.135, blue 0.110, green 0.073 | OK |
| image: red.png re-encoded | red 1.000 | OK |

6/6 text queries ranked the expected image first. No code changes to
`openpoly-semantic` were needed: preprocessing (384×384 bilinear, /255,
mean/std 0.5), tokenizer (lower-case, EOS, pad to 64) and `pooler_output`
extraction already match the model.

## Gaps

- Only synthetic images were tested, not real material thumbnails.
- Model load takes ~25 s on CPU; the app shows `Loading` meanwhile.
- No GPU execution provider is enabled.

## Update: DirectML and in-app download

Sessions now request the DirectML execution provider and fall back to CPU. They also set `intra_threads` to the number of cores. `DirectML.dll` is preloaded from the model folder. Settings ? About has a **Download model** button (`openpoly-semantic/src/download.rs`). It fetches `tokenizer.model`, `vision_model.onnx` and `text_model.onnx` from Hugging Face (`onnx-community/siglip2-base-patch16-384-ONNX`) and ONNX Runtime 1.22.1 DirectML plus DirectML 1.15.4 from NuGet. Each file is written as `.part` and renamed when complete. The download is tested against a local mock server.

The real-model test was rerun with ORT 1.22.1 DirectML on a GTX 1060: 6/6 queries top-1 correct, model load 28.6 s, text queries 0.47�1.0 s. These are the same as the CPU numbers, so the GPU speed-up is **not confirmed**. Registration may be falling back to CPU silently. The test images are still the six synthetic ones, not real thumbnails.

## Update: working DirectML, cached CPU graph, benchmark (phase 3)

The earlier request fell back to CPU silently. Sessions now register `DirectMLExecutionProvider` with `error_on_failure()`, memory pattern off and sequential execution (both required by the DirectML EP). `OPENPOLY_SEMANTIC_DEVICE` = `auto` (default: DirectML, CPU when registration fails), `cpu` or `directml`; `OnnxSemantic::device()` reports what loaded. The CPU path saves the optimised graph to `<model dir>/cache/<name>.<size>-<mtime>.cpu.ort.onnx` (override `OPENPOLY_SEMANTIC_CACHE_DIR`) and reloads it with optimisation off. Indexing decodes thumbnails on a producer thread and runs the vision model 8 images per call.

Benchmark `crates/openpoly-semantic/tests/bench_semantic.rs` (ignored): set `OPENPOLY_SEMANTIC_MODEL_DIR`, `ORT_DYLIB_PATH`, `OPENPOLY_BENCH_IMAGES` and `OPENPOLY_SEMANTIC_DEVICE`, then `build.cmd test -p openpoly-semantic --release --test bench_semantic -- --ignored --nocapture`. Library: 984 real JPEG/PNG files (31 MB, book covers and cached web images, not committed). GTX 1060 6 GB, ORT 1.22.1 DirectML, while five other builds were compiling (CPU about 56% busy):

| Run | Images | Load | Index (all) | Per image | Text query median / max | Image query |
| --- | --- | --- | --- | --- | --- | --- |
| CPU, cached graph | 200 | 81.3 s | 380.9 s | 1904 ms | 235 / 450 ms | 2896 ms |
| DirectML | 200 | 26.2 s | 57.0 s | 285 ms | 30 / 41 ms | 459 ms |
| DirectML | 984 (982 decodable) | 70.7 s | 354.0 s | 360 ms | 72 / 145 ms | 1415 ms |

On the same 200 images DirectML indexes 6.7× faster than the CPU and answers text queries about 8× faster. Gaps: model load still takes 26 s or more (the 1.1 GB text model; the DirectML EP cannot save an optimised graph); no idle-machine CPU numbers; not measured on PBR material thumbnails.

