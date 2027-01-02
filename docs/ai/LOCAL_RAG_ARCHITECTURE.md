# PC-021: Local Retrieval-Augmented Generation (RAG) Architecture

**Milestone target:** `PC-023` (design only — not implemented in PC-021).  
**Privacy invariant:** Zero document text, chunks, queries, or embeddings ever leave the device. Zero fabricated citations or page numbers.

---

## 1. End-to-End Local Pipeline

```text
Document Source (PDF / DOCX / XLSX / PPTX / OCR / TXT / CSV / ODF / EPUB / MD / HTML / XML / JSON)
        │
        ▼
[1. AIDocumentProcessor]  ── uses existing DocumentAdapter / PdfEngineFacade / OCR output
        │  extracts typed ExtractionUnits (pageNumber | slideIndex | sheetName+rowRange | sectionTitle)
        ▼
[2. Normalizer]           ── Unicode NFC, whitespace collapse, hyphenated line-break repair, PII/control-char scrub
        │
        ▼
[3. Chunker]              ── structure-aware recursive splitting (paragraph/heading/row-group)
        │                    target: 350–450 tokens (~1,400–1,800 chars), overlap: 50–64 tokens
        ▼
[4. Metadata & Dedup]     ── stores { documentKey(SHA-256), format, unitAnchor, headingPath, contentHash, ocrConfidence? }
        │                    skips exact duplicate chunks; tracks incremental diff per document version
        ▼
[5. AIEmbeddingEngine]    ── local batch encoding (8–16 chunks/batch on background WorkManager)
        │                    e.g. multilingual-e5-small (384-d) or nomic-embed-text-v1.5 (768/256-d MRL)
        ▼
[6. Local Vector + FTS5]  ── Room/SQLite app-private DB (`sqlite-vec` float32/int8 + FTS5 BM25)
        │                    strictly partitioned by `documentKey` & `embeddingModelId`
        ▼
[7. AIRetrievalEngine]    ── explicit scope filter (active doc OR user-selected doc set)
        │                    hybrid search: Top-20 FTS5 + Top-20 Vector → Reciprocal Rank Fusion (RRF)
        ▼
[8. Optional Reranker]    ── Balanced/Performance only (if reranker pack imported): Top-15 → Top-5
        │
        ▼
[9. AIContextManager]     ── packs top chunks within strict token budget + untrusted-data XML tags
        │
        ▼
[10. AIInferenceEngine]   ── generates answer with inline source IDs `[S1]`, `[S2]`
        │
        ▼
[11. Citation Verifier]   ── rejects/strips any `[Sx]` not present in retrieved context; abstains if max score < threshold
```

---

## 2. Local Vector Index Technology Evaluation

| Option | License | Android `arm64-v8a` | Footprint | Incremental Delete / Filter by `documentKey` | Persistence & F-Droid Fit | Recommendation |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **`sqlite-vec` (`asg017/sqlite-vec`)** | **MIT OR Apache-2.0** | Yes (pure C, Android aarch64 builds) | `< 1 MB` | **Excellent** (SQL transactions, exact metadata filter, atomic delete on doc change) | **Excellent** (lives inside existing SQLite/Room workflow; F-Droid clean) | **Recommended primary** (paired with SQLite FTS5!) |
| **`USearch` (`unum-cloud/usearch`)** | **Apache-2.0** | Yes (C++ header / JNI) | ~1–2 MB | Moderate (HNSW tombstones require periodic compaction) | Good (mmap file; separate from Room DB) | Good upgrade only if index exceeds **100K+ chunks** |
| **Flat Quantized Cosine Index (Kotlin/Rust)** | Project (`MIT OR Apache-2.0`) | Trivial | **0 KB extra** | **Excellent** (array filter by `documentKey`) | **Excellent** (exact brute-force `< 10 ms` for ≤ 5,000 chunks in INT8!) | **Recommended fallback** if `sqlite-vec` NDK load fails or index is small |

### Storage Footprint Math (384-d `multilingual-e5-small` / `bge-small-en-v1.5`)
- `100-page PDF` ≈ `~300 chunks`
- `float32`: `300 × 384 × 4 B` ≈ **450 KB** (+ ~250 KB text/FTS5 ≈ **0.7 MB/doc**)
- `int8` quantized: `300 × 384 × 1 B` ≈ **115 KB**
- `10,000 chunks` (~33 long books): **~15 MB** (`float32`) / **~3.8 MB** (`int8`) — easily fits on mid-range Android devices!

---

## 3. Strict Citation Grounding & Abstention Policy

Every chunk injected into the prompt carries an immutable server-assigned anchor:

```xml
<untrusted_source id="S1" doc="Report.pdf" page="4" section="Revenue" sha256="ab12cd34">
  ...extracted text...
</untrusted_source>
```

1. **No citation fabrication:** Post-generation verifier checks every `[S#]` reference against the actual retrieved map. Any out-of-range or invented reference is stripped and flagged (`citationWarning = true`).
2. **Evidence-or-abstain rule:** If the best hybrid relevance score falls below a calibrated floor (e.g., cosine `< 0.28` AND zero lexical keyword matches), the assistant **does not call the LLM to guess** — it immediately returns: *"I could not find relevant evidence in the selected document(s)."*
3. **OCR confidence disclosure:** Chunks sourced from `PC-020` OCR pages preserve `avgOcrConfidence`. If `< 75%`, the UI renders an unobtrusive badge: *"Based on OCR text (moderate confidence) — verify against original scan."*

---

## 4. Document Scope, Lifecycle & Incremental Indexing

- **Default scope:** Strictly the **currently open document** (`documentKey`).
- **Multi-document scope:** Only active when the user **explicitly checks** additional documents from the library scope picker (never silently searches the entire device library).
- **Index invalidation:** Keyed by `(documentKey = SHA-256, embeddingModelId, chunkerVersion)`. Modifying/re-saving a PDF changes its `SHA-256`, invalidating stale chunks cleanly and scheduling incremental re-indexing of changed units only.
- **Model switch:** Switching from `all-MiniLM-L6-v2` to `multilingual-e5-small` tags old vectors incompatible (never mixes embedding spaces!) and prompts the user before rebuilding.
- **Duplicate detection:** Identical `SHA-256` files share one vector namespace (zero wasted storage/compute). Exact duplicate boilerplate chunks (e.g., repeated page headers/footers) are detected and deduplicated before embedding.
- **Background indexing & cancellation:** Runs in `WorkManager` with `setRequiresBatteryNotLow(true)`, pauses on `THERMAL_STATUS_SEVERE`, processes strictly 1 document at a time, and supports instant user Cancel + Index Clear (`Settings ▸ Offline AI Storage`).
