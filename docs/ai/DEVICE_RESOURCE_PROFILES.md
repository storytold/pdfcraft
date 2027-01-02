# PC-021: Device Capability Profiling & Resource Management

**Platform baseline:** Android 12+ (`minSdk = 31`, `targetSdk = 36`, `compileSdk = 37`).  
**Design rule:** Never assume all Android devices share the same RAM, CPU ISA, GPU driver, or thermal headroom. Every acceleration backend outside baseline `arm64-v8a` CPU NEON must be runtime-probed and benchmark-gated.

---

## 1. Hardware Capability Probe (`AIResourceMonitor`)

Collected strictly on-device with zero telemetry upload:

| Signal | Android API (API 31+ Safe) | Decision Driven |
| :--- | :--- | :--- |
| **Total & Available RAM** | `ActivityManager.MemoryInfo` (`totalMem`, `availMem`, `lowMemory`, `threshold`) | Tier assignment, model suitability check, pre-load safety gate |
| **Process Memory Pressure** | `ComponentCallbacks2.onTrimMemory(level)` | Unload idle KV cache (`TRIM_MEMORY_UI_HIDDEN`), unload LLM (`TRIM_MEMORY_RUNNING_CRITICAL`) |
| **CPU ABI & ISA Extensions** | `Build.SUPPORTED_ABIS`, `/proc/cpuinfo` flags (`asimddp` / `dotprod`, `i8mm`, `sve2`, `fp16`) | Select `llama.cpp` optimized kernel path; block 1–3 GB LLM `mmap` on 32-bit `armeabi-v7a` |
| **Core Topology (big.LITTLE)** | `/sys/devices/system/cpu/cpu*/cpu_capacity` (fallback: `availableProcessors()`) | Cap inference threads to **performance/prime cores only** (typically 4–6 threads; prevents LITTLE-core thrashing & heat) |
| **GPU / Vulkan / OpenCL** | `PackageManager.FEATURE_VULKAN_HARDWARE_VERSION`, opt-in driver probe inside `:ai` sandbox | Enable experimental GPU offload only if user opts in and driver probe succeeds without crash |
| **NPU Availability** | Runtime SoC check only (no bundled proprietary NPU blobs in F-Droid builds) | Informational display in v1; reserved for optional Play-only backend evaluation |
| **Thermal State** | `PowerManager.addThermalStatusListener` (API 29+) | `MODERATE`: cap threads/tokens; `SEVERE`: pause RAG indexing & warn user; `CRITICAL`/`EMERGENCY`: cancel active generation & unload |
| **Battery State** | `BatteryManager` (`EXTRA_LEVEL`, `EXTRA_STATUS`) | Block automatic background RAG indexing below 20% unless charging; allow explicit foreground user queries with warning |
| **Available Storage** | `StatFs(filesDir.path).availableBytes` | Enforce `≥ 2.2 × modelSize` free during SAF import and minimum `250 MB` floor for RAG index growth |

---

## 2. Resource-Aware Inference Profiles

| Profile | Target Devices | Max Recommended LLM (`Q4_K_M`) | Max Context Cap | Thread Cap | Reranker | Idle Auto-Unload |
| :--- | :--- | :---: | :---: | :---: | :---: | :---: |
| **Low-Resource** | `≤ 4–5 GB` total RAM (or `availMem < 2.2 GB`) | `0.36B–0.6B` (~0.25–0.5 GB) — *larger models warned/blocked* | `1,024–2,048` tokens | `min(2, bigCores)` | Disabled | 60 s idle |
| **Balanced** *(Default)* | `6–7 GB` total RAM (`availMem 2.2–4.0 GB`) | `1B–1.7B` (~0.75–1.3 GB) | `2,048–4,096` tokens | `min(4, bigCores)` | Opt-in (`MiniLM` only) | 180 s idle |
| **Performance** | `8–12 GB+` total RAM (`availMem ≥ 4.0 GB`) | `3B–4B` (~1.9–2.6 GB) | `4,096–8,192` tokens | `min(4..6, bigCores)` | Opt-in (`bge-reranker-v2-m3`) | 300 s idle |

> **Note on `< 4 GB` RAM & `armeabi-v7a`:** 32-bit devices lack sufficient virtual address space for reliable `mmap` of quantized LLMs. PdfCraft disables LLM inference honestly on 32-bit ABIs while keeping lexical search and lightweight document tools working normally.

---

## 3. Process Isolation & Failure Resilience (`:ai` Service)

```text
Main App Process (UI + Rust PDF/Office/Scanner/OCR)
   │  AIDL / Messenger IPC (bounded payload, async cancel)
   ▼
Isolated Service Process (`android:process=":ai"`, stopWithTask=true)
   ├── libpdfcraft_llm.so (llama.cpp)
   ├── Active model mmap + KV cache
   └── Thermal & trim-memory watchdog
```

- **Crash/OOM containment:** If the Android LMK kills `:ai` during heavy inference, the main viewer remains alive with zero lost annotations. UI receives `onServiceDisconnected`, transitions cleanly to *"AI engine stopped due to low memory — tap to retry with shorter context"*, and records zero crash telemetry externally.
- **No indefinite background inference:** Interactive generation runs only while user initiated (stops immediately on Cancel or thermal `CRITICAL`). Background RAG indexing runs strictly via `WorkManager` with battery/charging/thermal constraints.
- **Android 12+ foreground service hygiene:** Avoid keeping `:ai` as a persistent foreground service; only promote when an explicit long-running indexing job runs (honoring Android 13+ `POST_NOTIFICATIONS` and Android 12+ `ForegroundServiceStartNotAllowedException` handling already flagged in `BASELINE.md`).
- **16 KB ELF page alignment:** Compile `libpdfcraft_llm.so` and `sqlite-vec` with NDK `29.0.14206865` 16 KB page-size alignment flags for Android 15/16+ (`targetSdk = 36`).
