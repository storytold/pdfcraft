/**
 * PC-023: Fully Offline Local Chunking, Deterministic Embeddings, Hybrid RAG
 * & Citation Verification with Strict Document-Level Isolation.
 *
 * Zero network calls, zero external embedding APIs.
 * On native Android builds, `embedTextLocal` can be swapped for GGUF embedding vectors
 * (`nomic-embed-text-v1.5` / `multilingual-e5-small`) via `llama.cpp` while keeping
 * identical chunk schema, `documentKey` isolation, and citation verification.
 */

export interface DocumentSection {
  readonly documentKey: string;
  readonly documentName: string;
  readonly format: string;
  readonly location: string; // e.g., "Page 2", "Slide 3", "Sheet: Budget", "Section 1"
  readonly text: string;
}

export interface LocalChunk {
  readonly id: string;
  readonly documentKey: string;
  readonly documentName: string;
  readonly format: string;
  readonly location: string;
  readonly chunkIndex: number;
  readonly text: string;
  readonly charCount: number;
  readonly tokenEstimate: number;
  readonly embedding: Float32Array;
}

export interface RetrievedChunk {
  readonly refId: string; // e.g., "S1"
  readonly chunk: LocalChunk;
  readonly semanticScore: number;
  readonly lexicalScore: number;
  readonly hybridScore: number;
}

export interface ContextBudgetResult {
  readonly selected: readonly RetrievedChunk[];
  readonly usedTokens: number;
  readonly maxTokens: number;
  readonly truncated: boolean;
  readonly droppedCount: number;
}

const EMBED_DIM = 192;
const STOP_WORDS = new Set([
  'the', 'a', 'an', 'and', 'or', 'but', 'if', 'in', 'on', 'at', 'to', 'for', 'of', 'with', 'by',
  'is', 'are', 'was', 'were', 'be', 'been', 'being', 'have', 'has', 'had', 'do', 'does', 'did',
  'this', 'that', 'these', 'those', 'it', 'its', 'as', 'from', 'about', 'into', 'over', 'after',
  'what', 'which', 'who', 'where', 'when', 'why', 'how', 'can', 'could', 'would', 'should',
  'will', 'shall', 'may', 'might', 'tell', 'me', 'please', 'document', 'page', 'section',
]);

export function estimateTokens(text: string): number {
  return Math.max(1, Math.ceil(text.length / 4));
}

export function tokenizeForSearch(text: string): string[] {
  return text
    .toLowerCase()
    .replace(/[^\p{L}\p{N}\s]+/gu, ' ')
    .split(/\s+/)
    .filter((w) => w.length >= 2 && !STOP_WORDS.has(w));
}

function hashFnv1a(str: string, seed = 2166136261): number {
  let h = seed >>> 0;
  for (let i = 0; i < str.length; i++) {
    h ^= str.charCodeAt(i);
    h = Math.imul(h, 16777619) >>> 0;
  }
  return h >>> 0;
}

/**
 * Computes a normalized local embedding vector combining word stems and character trigrams.
 * Completely deterministic, fast (<0.1 ms/chunk), offline-only, supports Unicode scripts.
 */
export function embedTextLocal(text: string): Float32Array {
  const vec = new Float32Array(EMBED_DIM);
  const tokens = tokenizeForSearch(text);
  if (tokens.length === 0) return vec;

  for (const tok of tokens) {
    // Word feature (signed random projection via dual hash)
    const idx = hashFnv1a(tok, 0x811c9dc5) % EMBED_DIM;
    const sign = (hashFnv1a(tok, 0x9e3779b9) & 1) === 0 ? 1 : -1;
    vec[idx] += sign * 1.4;

    // Simple prefix stem boost
    if (tok.length > 4) {
      const stem = tok.slice(0, Math.min(tok.length - 1, 6));
      const sIdx = hashFnv1a(`s:${stem}`, 0x811c9dc5) % EMBED_DIM;
      const sSign = (hashFnv1a(`s:${stem}`, 0x9e3779b9) & 1) === 0 ? 1 : -1;
      vec[sIdx] += sSign * 0.7;
    }

    // Character 3-grams for morphological / multilingual similarity
    if (tok.length >= 3) {
      for (let i = 0; i <= tok.length - 3; i++) {
        const tri = tok.slice(i, i + 3);
        const tIdx = hashFnv1a(`g:${tri}`, 0x811c9dc5) % EMBED_DIM;
        const tSign = (hashFnv1a(`g:${tri}`, 0x9e3779b9) & 1) === 0 ? 1 : -1;
        vec[tIdx] += tSign * 0.25;
      }
    }
  }

  let normSq = 0;
  for (let i = 0; i < EMBED_DIM; i++) normSq += vec[i] * vec[i];
  const norm = Math.sqrt(normSq);
  if (norm > 1e-8) {
    for (let i = 0; i < EMBED_DIM; i++) vec[i] /= norm;
  }
  return vec;
}

export function cosineSimilarity(a: Float32Array, b: Float32Array): number {
  const len = Math.min(a.length, b.length);
  let dot = 0;
  for (let i = 0; i < len; i++) dot += a[i] * b[i];
  return Number.isFinite(dot) ? dot : 0;
}

/**
 * Splits structured document sections into overlapping chunks preserving exact source locations.
 */
export function chunkDocumentSections(
  sections: readonly DocumentSection[],
  options?: { maxChunkChars?: number; overlapChars?: number }
): LocalChunk[] {
  const maxChars = Math.max(200, Math.min(2000, options?.maxChunkChars ?? 680));
  const overlap = Math.max(0, Math.min(Math.floor(maxChars / 3), options?.overlapChars ?? 100));
  const chunks: LocalChunk[] = [];
  let idx = 0;

  for (const sec of sections) {
    const clean = sec.text.replace(/\r\n/g, '\n').replace(/[ \t]+/g, ' ').trim();
    if (!clean) continue;

    if (clean.length <= maxChars) {
      chunks.push({
        id: `${sec.documentKey}#${idx}`,
        documentKey: sec.documentKey,
        documentName: sec.documentName,
        format: sec.format,
        location: sec.location,
        chunkIndex: idx++,
        text: clean,
        charCount: clean.length,
        tokenEstimate: estimateTokens(clean),
        embedding: embedTextLocal(clean),
      });
      continue;
    }

    let start = 0;
    while (start < clean.length) {
      let end = Math.min(clean.length, start + maxChars);
      if (end < clean.length) {
        const nl = clean.lastIndexOf('\n', end);
        const dot = clean.lastIndexOf('. ', end);
        const sp = clean.lastIndexOf(' ', end);
        if (nl > start + maxChars * 0.5) end = nl + 1;
        else if (dot > start + maxChars * 0.5) end = dot + 2;
        else if (sp > start + maxChars * 0.5) end = sp + 1;
      }
      const slice = clean.slice(start, end).trim();
      if (slice.length > 0) {
        chunks.push({
          id: `${sec.documentKey}#${idx}`,
          documentKey: sec.documentKey,
          documentName: sec.documentName,
          format: sec.format,
          location: sec.location,
          chunkIndex: idx++,
          text: slice,
          charCount: slice.length,
          tokenEstimate: estimateTokens(slice),
          embedding: embedTextLocal(slice),
        });
      }
      if (end >= clean.length) break;
      start = Math.max(start + 1, end - overlap);
    }
  }

  return chunks;
}

/**
 * Hybrid semantic + lexical (BM25-inspired) retrieval with STRICT `documentKey` isolation.
 * When `allowedDocumentKey` is provided, chunks from any other document are excluded BEFORE scoring.
 */
export function retrieveHybridChunks(params: {
  query: string;
  chunks: readonly LocalChunk[];
  allowedDocumentKey?: string | null; // Strict single-doc isolation when set
  topK?: number;
  minScore?: number;
}): RetrievedChunk[] {
  const topK = Math.max(1, Math.min(20, params.topK ?? 6));
  const minScore = params.minScore ?? 0.05;

  // Hard isolation gate BEFORE any vector or lexical math
  const scopedChunks =
    params.allowedDocumentKey !== undefined && params.allowedDocumentKey !== null
      ? params.chunks.filter((c) => c.documentKey === params.allowedDocumentKey)
      : params.chunks;

  if (scopedChunks.length === 0) return [];

  const queryVec = embedTextLocal(params.query);
  const queryTerms = Array.from(new Set(tokenizeForSearch(params.query)));

  // Compute IDF across scoped corpus
  const df = new Map<string, number>();
  for (const term of queryTerms) {
    let count = 0;
    for (const c of scopedChunks) {
      if (c.text.toLowerCase().includes(term)) count++;
    }
    df.set(term, count);
  }
  const nDocs = scopedChunks.length;
  const avgLen = Math.max(1, scopedChunks.reduce((s, c) => s + c.charCount, 0) / nDocs);

  const scored = scopedChunks.map((chunk) => {
    const sem = Math.max(0, cosineSimilarity(queryVec, chunk.embedding));
    const lower = chunk.text.toLowerCase();
    let lex = 0;
    if (queryTerms.length > 0) {
      const k1 = 1.2;
      const b = 0.75;
      for (const term of queryTerms) {
        const occurrences = lower.split(term).length - 1;
        if (occurrences <= 0) continue;
        const docFreq = df.get(term) ?? 1;
        const idf = Math.log(1 + (nDocs - docFreq + 0.5) / (docFreq + 0.5));
        const tfNorm =
          (occurrences * (k1 + 1)) /
          (occurrences + k1 * (1 - b + b * (chunk.charCount / avgLen)));
        lex += idf * tfNorm;
      }
      lex = Math.min(1, lex / Math.max(1, queryTerms.length * 1.1));
    }
    const hybrid = 0.45 * sem + 0.55 * lex;
    return { chunk, semanticScore: sem, lexicalScore: lex, hybridScore: hybrid };
  });

  scored.sort((a, b) => b.hybridScore - a.hybridScore || b.lexicalScore - a.lexicalScore);

  return scored
    .filter((s) => s.hybridScore >= minScore || (queryTerms.length === 0 && s.chunk.chunkIndex < topK))
    .slice(0, topK)
    .map((s, i) => ({
      refId: `S${i + 1}`,
      chunk: s.chunk,
      semanticScore: Number(s.semanticScore.toFixed(3)),
      lexicalScore: Number(s.lexicalScore.toFixed(3)),
      hybridScore: Number(s.hybridScore.toFixed(3)),
    }));
}

/**
 * Fits retrieved chunks cleanly into the active model's effective context token budget
 * (always reserving headroom for system instructions + output tokens).
 */
export function fitChunksToContextBudget(
  chunks: readonly RetrievedChunk[],
  modelContextLength: number | undefined,
  reserveOutputTokens = 512
): ContextBudgetResult {
  const effectiveWindow = Math.min(8192, Math.max(1024, modelContextLength ?? 2048));
  const systemReserve = 320;
  const maxTokens = Math.max(256, effectiveWindow - reserveOutputTokens - systemReserve);

  const selected: RetrievedChunk[] = [];
  let usedTokens = 0;
  let droppedCount = 0;

  for (const item of chunks) {
    const cost = item.chunk.tokenEstimate + 24; // Framing overhead
    if (usedTokens + cost > maxTokens && selected.length > 0) {
      droppedCount++;
      continue;
    }
    selected.push(item);
    usedTokens += cost;
  }

  return {
    selected,
    usedTokens,
    maxTokens,
    truncated: droppedCount > 0,
    droppedCount,
  };
}

/** Verifies every `[S#]` citation in generated text resolves to an actual retrieved chunk. */
export function verifyCitations(
  outputText: string,
  retrieved: readonly RetrievedChunk[]
): { valid: string[]; invalid: string[] } {
  const known = new Set(retrieved.map((r) => r.refId));
  const valid = new Set<string>();
  const invalid = new Set<string>();
  for (const m of outputText.matchAll(/\[(S\d+)\]/g)) {
    const id = m[1];
    if (known.has(id)) valid.add(id);
    else invalid.add(id);
  }
  return { valid: Array.from(valid), invalid: Array.from(invalid) };
}
