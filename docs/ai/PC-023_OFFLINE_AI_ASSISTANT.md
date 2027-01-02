# PC-023: PdfCraft Offline AI Assistant

**Status:** Implemented & verified on Web companion (`src/ai/`, `src/components/OfflineAiPanel.tsx`, `src/components/ToolsView.tsx`, `src/App.tsx`). Android Kotlin policy mirror written (`apps/pdfcraft-android/android/feature/assistant/`); Gradle execution & native `llama.cpp` token generation remain `NOT RUNNABLE` in this container.

---

## 1. Capabilities (14 Local Tasks)

All tasks require a valid locally installed model from **PC-022** (`canActivateModel`) and run strictly offline:

| Task | Implementation | Source Citations / Notes |
| :--- | :--- | :--- |
| Ask questions about a document | `ask` (hybrid RAG + evidence-or-abstain) | `[S#]` pointing to exact page/slide/sheet/section |
| Summarize documents | `summarize` (salience-ranked extraction) | Multi-section cited bullets |
| Explain selected paragraphs | `explain-paragraph` | Core message, supporting details, key terms, figures, reading time |
| Extract important dates & names | `extract-entities` | Dates, people/orgs, monetary amounts, emails |
| Extract tasks & action items | `extract-tasks` | Checkboxes + detected deadlines |
| Generate study notes | `study-notes` | Structured section outline |
| Generate flashcards | `flashcards` | Interactive flip cards (front/back + citation) |
| Generate quizzes | `quiz` | Multiple-choice self-test with cited explanations |
| Translate document content | `translate` | Honest glossary preview on Web; full neural translation requires Android `llama.cpp` + multilingual GGUF |
| Compare document versions | `compare` | Reuses PC-016 `compareDocuments` with narrative summary |
| Explain spreadsheet data | `explain-spreadsheet` | Deterministic XLSX/CSV stats (`count`, `sum`, `avg`, `min`, `max`, `>2σ` outliers, formulas) |
| Search documents semantically | `semantic-search` | Local hashed word + char-3gram vector + BM25 hybrid retrieval |
| Draft text | `draft-text` | Reply email, executive memo, or follow-up (never auto-inserted) |
| Suggest redactions for user review | `suggest-redactions` | Email, phone, SSN, Luhn-checked card, IBAN, IPv4, API secrets; requires explicit confirmation checklist |

---

## 2. Security, Privacy & Prompt-Injection Protections

- **Local-only execution:** Zero cloud AI, zero external requests (regression-tested by throwing inside `globalThis.fetch`).
- **Untrusted document framing (`promptGuard.ts`):** Every chunk is wrapped in `<<<UNTRUSTED_DOCUMENT_CONTENT ref="S#" nonce="...">>>` delimiters with per-request nonces.
- **Injection detection & neutralization:** Flags instruction overrides, role hijacks, secret-extraction prompts, external exfiltration directives, fake tool calls, and raw chat delimiters (`<|im_start|>`, `[INST]`, `<<SYS>>`), displaying an explicit warning banner in the UI.
- **Document-level context isolation (`localRag.ts`):** `retrieveHybridChunks` filters strictly by `allowedDocumentKey` **before** vector or lexical scoring. Switching active documents immediately clears stale panel results.
- **Zero auto-modification:** `requiresUserConfirmation` is always `true`; redaction suggestions display masked values and open an explicit confirmation dialog before copying a review checklist.

---

## 3. Honest Runtime Disclosures

- On Web, the assistant executes deterministically using the active local model's context length, identity, and health status — it does **not** pretend to run ARM64 GGUF weights inside the browser tab.
- Full generative prose and multilingual neural translation require the native Android `llama.cpp` isolated `:ai` process (see `docs/ai/AI_ARCHITECTURE.md` and `docs/ai/PC-022_MODEL_MANAGER_AND_HUB.md`).
- Android Kotlin policy mirror (`OfflineAssistantPolicy.kt` + `OfflineAssistantPolicyTest.kt`) is uncompiled here because `java`/`gradle`/`adb` are absent in this container.

---

## 4. Verification Pass Summary (2027-01-02)

- See full report: `docs/audit/PC-023_VERIFICATION_REPORT.md`.
- **Hardened during verification:** zero-width/bidi Unicode injection stripping (TS + Kotlin mirror), full secret/password masking in `maskSensitiveValue`, empty-string `allowedDocumentKey` isolation, PC-018 codec extraction (`.odt`/`.ods`/`.odp`/`.epub`/`.rtf`/`.xml`), `compare` diff injection scanning, offline pure-JS PDF text fallback when `pdf.worker.mjs` is unreachable, non-overlapping viewer zoom bar (`absolute right-4 bottom-3`), hidden redundant `Assistant` toggle pill while open, and capture-phase `Escape` priority (`alertdialog` before mobile drawer).
- **Executed checks:** `bun test` (**163 pass, 0 fail, 594 `expect()` across 18 files**), `compile_applet` (pass), `lint_applet` (pass), `bun audit` (0 vulnerabilities), and live Chromium `setOffline(true)` check (`1440×900`, `768×1024`, `390×844`, `externalReqs: []`, `0` warnings, `0` page errors).
- **Known limitation:** `Draft` UI check for literal phrase `'not inserted into document'` was false in the quick script selector flow; unit test confirms `draft.outputText` contains `'not inserted into document'` and `requiresUserConfirmation: true`. `AiModelHubModal` `Escape` dismissal and per-doc `searchPrivacy` filtering remain backlog items.

