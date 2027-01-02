# PC-021: Model Compatibility & License Matrix

**Policy:** PdfCraft **bundles zero LLM weights** inside the APK/AAB. Every model below is documented strictly as a **user-importable compatibility guide** with verified licensing so users understand legal, storage, and RAM trade-offs before importing via SAF.  
**Verification basis:** Official model cards & Hugging Face repositories checked via web research (`search_web`, 2027-01-02). **File sizes and RAM budgets are estimates from published `Q4_K_M` GGUF specs — verify exact SHA-256 and runtime footprint on target Android devices in PC-022/PC-023.**

---

## 1. Small Language Models (SLMs / LLMs — GGUF Format)

| Model Family | Parameters | Native Context | Est. `Q4_K_M` Size | Est. Min Device RAM | Recommended Use | License | Commercial / Attribution Notes |
| :--- | :---: | :---: | :---: | :---: | :--- | :--- | :--- |
| **`SmolLM2-360M-Instruct`** | 0.36B | 8K | ~0.25 GB | 4 GB (Low-resource) | Fast simple rewrite, short summaries | **Apache-2.0** | Fully permissive |
| **`Qwen3-0.6B`** | 0.6B | 32K (cap 2K–4K on low RAM) | ~0.4–0.5 GB | 4 GB (Low-resource) | Lightweight Q&A, quick extraction | **Apache-2.0** | Fully permissive |
| **`Llama-3.2-1B-Instruct`** | 1.2B | 128K (cap 4K–8K on mobile) | ~0.75–0.85 GB | 6 GB (Balanced) | General summary & Q&A | **Llama 3.2 Community License** | 700M MAU cap; AUP; `"Built with Llama"` notice |
| **`SmolLM2-1.7B-Instruct`** | 1.7B | 8K | ~1.0–1.1 GB | 6 GB (Balanced) | Summaries, grammar, English writing | **Apache-2.0** | Fully permissive |
| **`Qwen3-1.7B`** | 1.7B | 32K (cap 4K–8K on mobile) | ~1.1–1.3 GB | 6 GB (Balanced) | **Recommended default**: multilingual Q&A, extraction, study notes | **Apache-2.0** | Fully permissive |
| **`Gemma 3 1B / 4B`** | 1B / 4B | 32K / 128K | ~0.7–0.8 GB / ~2.5 GB | 6 GB / 8–12 GB | Strong prose & multilingual tasks | **Gemma Terms of Use** | Custom license (not OSI); Prohibited Use Policy applies |
| **`Qwen2.5-3B-Instruct`** | 3B | 32K | ~1.9–2.1 GB | 8 GB (Performance) | Document QA & extraction | **Custom Qwen License** *(note: 3B & 72B are NOT Apache-2.0!)* | Review custom Qwen attribution/commercial stipulations |
| **`Llama-3.2-3B-Instruct`** | 3B | 128K (cap 4K–8K on mobile) | ~1.9–2.1 GB | 8 GB (Performance) | Balanced quality & reasoning | **Llama 3.2 Community License** | 700M MAU cap; AUP; `"Built with Llama"` notice |
| **`Phi-4-mini-instruct`** | 3.8B | 128K (cap 4K–8K on mobile) | ~2.3–2.5 GB | 8–12 GB (Performance) | Reasoning, XLSX formula & structured analysis | **MIT** | Fully permissive |
| **`Qwen3-4B`** | 4B | 32K (cap 4K–8K on mobile) | ~2.4–2.6 GB | 8–12 GB (Performance) | **Recommended flagship**: long doc synthesis, Indic/English | **Apache-2.0** | Fully permissive |

> **F-Droid compliance:** Because users manually import weights into app-private storage (never bundled in the APK), F-Droid accepts the app cleanly while displaying the model's exact license tag in the Model Manager before activation. Prefer **Apache-2.0 / MIT** models (`Qwen3`, `SmolLM2`, `Phi-4-mini`) in the offline compatibility guide.

---

## 2. Local Embedding Models (RAG / Semantic Search)

| Model | Official Repo | Params | Vector Dims (MRL?) | Est. Quantized Size | Multilingual? | License | Notes |
| :--- | :--- | :---: | :---: | :---: | :---: | :--- | :--- |
| **`bge-small-en-v1.5`** | `BAAI/bge-small-en-v1.5` | 33M | 384 (no) | ~35–65 MB (INT8/Q8) | English only | **MIT** | Strong English quality-per-MB |
| **`all-MiniLM-L6-v2`** | `sentence-transformers/all-MiniLM-L6-v2` | 22M | 384 (no) | ~23–45 MB (INT8/Q8) | English only | **Apache-2.0** | Ultra-fast baseline for low-RAM devices |
| **`multilingual-e5-small`** | `intfloat/multilingual-e5-small` | 118M | 384 (no) | ~60–120 MB (INT8/Q8) | **Yes** (incl. Hindi, Gujarati, 100+ langs) | **MIT** | Best compact choice for multilingual PDFs (`query:` / `passage:` prefixes required!) |
| **`nomic-embed-text-v1.5`** | `nomic-ai/nomic-embed-text-v1.5` | 137M | 768 (**MRL:** 512/256/128/64) | ~130–140 MB (Q4/Q8 GGUF) | Primarily English | **Apache-2.0** | Native GGUF support inside `llama.cpp` |
| **`EmbeddingGemma` (300M)** | `google/embeddinggemma-300m` | 300M | 768 (**MRL:** 512/256/128) | ~150–350 MB | Yes | **Gemma Terms of Use** | Custom terms (not OSI); warn user |
| **`EmbeddingGemma 2` (text backbone)** | Google AI Edge / HF | ~270M text (740M total) | 768 (**MRL:** 512/256/128) | ~191 MB (text Q4) | Yes | **Apache-2.0** | Strong permissive multilingual option once GGUF validated |

**Default recommendation (PC-023):** `multilingual-e5-small` (MIT, 384-d, Indic-capable) or `nomic-embed-text-v1.5` (Apache-2.0, GGUF via `llama.cpp`) so zero extra runtime is required for English + multilingual search.

---

## 3. Local Reranking Models (Optional — Balanced & Performance Tiers Only)

| Model | Official Repo | Architecture | Est. Size | License | Mobile Feasibility |
| :--- | :--- | :--- | :---: | :--- | :--- |
| **`bge-reranker-v2-m3`** | `BAAI/bge-reranker-v2-m3` | Multilingual cross-encoder (scalar score) | ~300–600 MB (Q4/INT8) | **Apache-2.0** | **Optional / Performance tier only** (8 GB+ RAM); too slow for low-end devices |
| **`ms-marco-MiniLM-L-6-v2`** | `cross-encoder/ms-marco-MiniLM-L-6-v2` | Compact English cross-encoder (~22M) | ~23–45 MB (INT8) | **Apache-2.0** | **Feasible on mid-range** for top-15 → top-5 reranking |

**Policy:** Reranking is **off by default** on Low-resource devices and **opt-in** on Balanced/Performance profiles when a reranker pack is explicitly imported.

---

## 4. Model Format Support Policy

| Format | Status in v1 (`PC-022`) | Rationale |
| :--- | :--- | :--- |
| **GGUF (`.gguf`, v2/v3)** | **Supported (Primary)** | Pure data container, safe bounded header parsing, single-file SAF import, native `llama.cpp` format. |
| **`.rten` (upstream OCR)** | **Supported (Existing `crates/ocr`)** | Pure Rust OCR engine already linked in `android-port`. |
| **`.traineddata` (`PC-020`)** | **Supported (Validator ready)** | Tesseract 5 LSTM packs (`eng`, `hin`, `guj`) for native OCR engine. |
| **`.onnx` (Embeddings/Reranker)** | **Deferred (Phase 2)** | Only add if `llama.cpp` GGUF embeddings prove insufficient; avoids extra 25 MB runtime. |
| **`.safetensors`** | **Unsupported on-device** | Safe format, but lacks mobile quantized execution kernels without heavy conversion tooling; convert offline on desktop to GGUF first. |
| **`.pt` / `.pth` / `.pkl` / `.bin` (pickle)** | **Strictly Rejected** | Arbitrary code execution risk via Python pickle deserialization. |
| **Compiled `.so` (MLC)** | **Strictly Rejected** | Violates rule #14 (*Never execute arbitrary imported files*). |

---

## 5. Task-to-Model Suitability Guide

| Capability | Minimum Recommended Tier | Best Fit Models |
| :--- | :--- | :--- |
| Short summary / rewrite / simple extraction | Low-resource (4–6 GB RAM) | `Qwen3-0.6B`, `SmolLM2-360M` |
| Document Q&A (RAG) / study notes / flashcards | Balanced (6–8 GB RAM) | `Qwen3-1.7B`, `Llama-3.2-1B`, `SmolLM2-1.7B` |
| Multi-document compare / XLSX formula reasoning / PPTX outlines | Performance (8–12 GB+ RAM) | `Qwen3-4B`, `Phi-4-mini`, `Llama-3.2-3B` |
| Translation (English ↔ Hindi/Gujarati/European) | Balanced–Performance | `Qwen3-1.7B` / `Qwen3-4B` *(verify real-world Indic fluency before claiming support)* |
| Semantic search (English / Indic) | Any (4 GB+) | `all-MiniLM-L6-v2` (EN), `multilingual-e5-small` (multilingual) |
