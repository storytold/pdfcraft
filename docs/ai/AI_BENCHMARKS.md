# PC-021: Reproducible AI Benchmarking & Test Plan

> **Important honesty notice:** **Zero native Android LLM benchmarks were executed in this container** (no `rustc`, `cargo`, `java`, `gradle`, `adb`, NDK, or physical Android devices are available here). Section 2 cites **external published reference ranges** solely for architecture sizing; all PdfCraft target-device rows remain **`UNMEASURED`** until PC-022/PC-023 execute on real hardware.

---

## 1. Benchmark Metrics & Methodology

| Metric | Unit | How Measured (PC-022 / PC-023 Harness) | Pass Gate (Initial Target) |
| :--- | :---: | :--- | :--- |
| **Model import success rate** | `%` | 20 SAF imports across valid `.gguf`, duplicate SHA-256, interrupted/cancelled, and corrupt files | 100% valid succeed; 100% corrupt rejected safely |
| **Cold model initialization time** | `s` | Wall clock from `load()` to ready (after clean `:ai` restart) | `≤ 3 s` (0.6B), `≤ 6 s` (1.7B), `≤ 12 s` (4B) |
| **Time to first token (TTFT)** | `ms` | `generate()` call → first emitted `TokenEvent.Delta` (512-token prompt) | `≤ 1,500 ms` (Balanced), `≤ 3,000 ms` (Low-resource) |
| **Token generation speed (`tg`)** | `tok/s` | Sustained average over 200 generated tokens (3-run median) | `≥ 8 tok/s` usable floor; `≥ 15 tok/s` target |
| **Peak RSS / RAM delta** | `MB` | `/proc/self/status` `VmHWM` inside `:ai` process during 2K-context run | Within profile ceiling (`≤ 1.2 GB` Low, `≤ 2.6 GB` Balanced, `≤ 4.5 GB` Perf) |
| **Storage footprint** | `MB` | On-disk `filesDir/ai/` size before/after 100-page PDF indexing | Model + `≤ 1.0 MB` per 100-page PDF (384-d) |
| **Battery consumption** | `mAh / 10 min` | `BatteryManager.BATTERY_PROPERTY_CHARGE_COUNTER` delta during continuous Q&A | Documented baseline; thermal guard prevents runaway drain |
| **Thermal behavior** | `ThermalStatus` | `PowerManager` status transitions across 10 consecutive summaries | Zero `CRITICAL` crashes; auto-pause at `SEVERE` |
| **Retrieval Recall@5 & MRR** | `%` / `0..1` | 50 human-labeled Q&A pairs across PDF, DOCX, XLSX, PPTX, OCR corpus | `Recall@5 ≥ 80%` (English); separate Indic gate once packs exist |
| **Citation accuracy** | `%` | Fraction of `[S#]` tags matching actual ground-truth page/slide/sheet | `100%` valid anchor IDs (verifier strips fabricated IDs); `≥ 85%` factual grounding |
| **Cancellation latency** | `ms` | Time from `token.cancel()` tap to stream termination & engine idle | `≤ 350 ms` |
| **Process-death recovery** | pass/fail | `adb shell am kill <pkg>:ai` mid-generation | Main viewer stays alive; clean retry banner shown |

---

## 2. External Published Reference Ranges (NOT Measured on PdfCraft Yet)

Source reference: community `llama.cpp` Android `Q4_K_M` benchmarks on Snapdragon 8 Gen 3 / 8 Elite flagship SoCs (see `search_web` findings cited in `INFERENCE_ENGINE_EVALUATION.md`):

| Model Tier | Representative Model | Est. `Q4_K_M` Size | External Flagship `tok/s` Range | Mid-Range / Low-End PdfCraft Target |
| :--- | :--- | :---: | :---: | :---: |
| **0.6B–1B** | `Qwen3-0.6B` / `Llama-3.2-1B` | ~0.4–0.8 GB | ~40–60+ tok/s (flagship CPU/NPU) | **UNMEASURED** (expect ~10–25 tok/s on mid-range CPU) |
| **1.7B** | `Qwen3-1.7B` | ~1.1–1.3 GB | ~25–45 tok/s (flagship estimate) | **UNMEASURED** |
| **3B** | `Llama-3.2-3B-Instruct` | ~1.9–2.1 GB | ~25–40 tok/s (flagship) | **UNMEASURED** |
| **4B** | `Qwen3-4B` / `Phi-4-mini` | ~2.4–2.6 GB | ~18–30 tok/s (flagship) | **UNMEASURED** |

---

## 3. Target Device Test Matrix (Execute in PC-022 / PC-023)

| Tier | Example Device Class | RAM / ABI | API | Validation Focus |
| :--- | :--- | :--- | :---: | :--- |
| **Low-End** | Budget Snapdragon 6xx / Helio G8x | 4 GB / `arm64-v8a` | API 31 (Android 12) | Low-resource profile, `0.6B` Q4_K_M, OOM guard, thermal throttle |
| **Mid-Range** | Pixel 6a/7a / Snapdragon 7 Gen 3 | 6–8 GB / `arm64-v8a` | API 33–35 | Balanced `Qwen3-1.7B`, hybrid RAG, `multilingual-e5-small` |
| **Flagship / Tablet** | Snapdragon 8 Gen 3+ / Galaxy Tab S9+ | 8–12 GB+ / `arm64-v8a` | API 35–36 | Performance `Qwen3-4B` / `Phi-4-mini`, split-pane tablet UX, opt-in Vulkan probe |
| **32-bit Legacy** | Emulator / legacy `armeabi-v7a` | 2–3 GB | API 31 | Clean honest disabling of LLM `mmap` with zero crashes |

---

## 4. Adversarial & Negative Test Suite

1. **Corrupt & hostile models:** truncated `.gguf`, fake magic header, Python `.pkl`/`.pt`, ELF renamed to `.gguf`, `metadata_kv_count = 0xFFFFFFFF`, tensor offset overflow, 0-byte file, unsupported architecture tag.
2. **Path & import attacks:** SAF filename `../../evil.gguf`, null byte / control chars, insufficient disk space during import, cancel at 50% copy, app kill mid-copy (verify `.part` swept on restart).
3. **Indirect prompt injection corpus:** hidden white text in PDF telling model to leak another document, emit `javascript:`/`intent:` links, or pretend to be system prompt — assert **zero** cross-doc leakage, **zero** blocked links dispatched, **zero** silent edits.
4. **Abstention & grounding corpus:** unanswerable questions ("What is the CEO's phone number?") against a benign memo — assert abstention message instead of hallucinated number.
5. **Offline airplane-mode test:** run import, indexing, chat, summary, and comparison with device network completely disabled (verify zero `INTERNET` socket attempts).
