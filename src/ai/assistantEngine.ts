/**
 * PC-023: Offline AI Assistant Engine (14 Local Document Intelligence Tasks).
 *
 * Strictly local-only:
 * - Zero cloud AI, zero external network calls, zero auto-modification of documents.
 * - Requires a valid locally installed model record from PC-022 (`canActivateModel`).
 * - Enforces document-level `documentKey` isolation, nonce-fenced untrusted-data
 *   prompt envelopes, prompt-injection detection, context-token budgeting, citation
 *   verification, cancellable token streaming, and honest Web runtime disclosures.
 */

import { canActivateModel, type AIInstalledModelRecord } from './aiModelTypes.ts';
import {
  buildIsolatedPromptEnvelope,
  detectRedactionCandidates,
  scanAndSanitizeDocumentText,
  type InjectionFinding,
  type RedactionCandidate,
} from './promptGuard.ts';
import {
  chunkDocumentSections,
  fitChunksToContextBudget,
  retrieveHybridChunks,
  tokenizeForSearch,
  verifyCitations,
  type DocumentSection,
  type LocalChunk,
  type RetrievedChunk,
} from './localRag.ts';
import type { SpreadsheetSummaryData } from './documentContextExtractor.ts';
import type { DocumentComparisonReport } from '../document/documentCompare.ts';

export type AssistantTaskId =
  | 'ask'
  | 'summarize'
  | 'explain-paragraph'
  | 'extract-entities'
  | 'extract-tasks'
  | 'study-notes'
  | 'flashcards'
  | 'quiz'
  | 'translate'
  | 'compare'
  | 'explain-spreadsheet'
  | 'semantic-search'
  | 'draft-text'
  | 'suggest-redactions';

export interface AssistantTaskMeta {
  readonly id: AssistantTaskId;
  readonly label: string;
  readonly shortLabel: string;
  readonly description: string;
  readonly requiresDoc: boolean;
  readonly scope: 'single-document' | 'library' | 'compare';
}

export const ASSISTANT_TASKS: readonly AssistantTaskMeta[] = [
  { id: 'ask', label: 'Ask Document', shortLabel: 'Ask', description: 'Answer questions grounded in cited sections', requiresDoc: true, scope: 'single-document' },
  { id: 'summarize', label: 'Summarize', shortLabel: 'Summary', description: 'Key points and takeaways with citations', requiresDoc: true, scope: 'single-document' },
  { id: 'explain-paragraph', label: 'Explain Paragraph', shortLabel: 'Explain', description: 'Plain-language breakdown of selected text', requiresDoc: false, scope: 'single-document' },
  { id: 'extract-entities', label: 'Dates & Names', shortLabel: 'Dates/Names', description: 'Extract important dates, people, and orgs', requiresDoc: true, scope: 'single-document' },
  { id: 'extract-tasks', label: 'Tasks & Actions', shortLabel: 'Tasks', description: 'Extract action items, owners, and deadlines', requiresDoc: true, scope: 'single-document' },
  { id: 'study-notes', label: 'Study Notes', shortLabel: 'Notes', description: 'Structured outline and key concepts', requiresDoc: true, scope: 'single-document' },
  { id: 'flashcards', label: 'Flashcards', shortLabel: 'Flashcards', description: 'Reviewable Q/A study cards', requiresDoc: true, scope: 'single-document' },
  { id: 'quiz', label: 'Quiz', shortLabel: 'Quiz', description: 'Multiple-choice self-test with citations', requiresDoc: true, scope: 'single-document' },
  { id: 'translate', label: 'Translate', shortLabel: 'Translate', description: 'Offline phrase gloss & runtime gate', requiresDoc: true, scope: 'single-document' },
  { id: 'compare', label: 'Compare Versions', shortLabel: 'Compare', description: 'Summarize diffs between two documents', requiresDoc: true, scope: 'compare' },
  { id: 'explain-spreadsheet', label: 'Explain Sheet', shortLabel: 'Sheet Data', description: 'Deterministic stats, outliers & formulas', requiresDoc: true, scope: 'single-document' },
  { id: 'semantic-search', label: 'Semantic Search', shortLabel: 'Search Docs', description: 'Hybrid vector + keyword search across library', requiresDoc: false, scope: 'library' },
  { id: 'draft-text', label: 'Draft Text', shortLabel: 'Draft', description: 'Draft reply, memo, or brief (never auto-inserted)', requiresDoc: false, scope: 'single-document' },
  { id: 'suggest-redactions', label: 'Suggest Redactions', shortLabel: 'Redact Ideas', description: 'Reviewable PII/secret candidates only', requiresDoc: true, scope: 'single-document' },
];

export interface FlashcardItem {
  readonly id: string;
  readonly front: string;
  readonly back: string;
  readonly refId: string;
  readonly location: string;
}

export interface QuizItem {
  readonly id: string;
  readonly question: string;
  readonly options: readonly string[];
  readonly correctIndex: number;
  readonly explanation: string;
  readonly refId: string;
  readonly location: string;
}

export interface ExtractedEntity {
  readonly kind: 'date' | 'person-or-org' | 'amount' | 'email';
  readonly value: string;
  readonly refId: string;
  readonly location: string;
}

export interface ExtractedTask {
  readonly id: string;
  readonly text: string;
  readonly deadline?: string;
  readonly refId: string;
  readonly location: string;
}

export interface AssistantCitation {
  readonly refId: string;
  readonly documentKey: string;
  readonly documentName: string;
  readonly location: string;
  readonly excerpt: string;
  readonly score: number;
}

export interface AssistantRunInput {
  readonly task: AssistantTaskId;
  readonly model: AIInstalledModelRecord | null;
  readonly query?: string;
  readonly selectedParagraph?: string;
  readonly targetLanguage?: 'Spanish' | 'French' | 'German' | 'Hindi' | 'Gujarati';
  readonly draftKind?: 'email-reply' | 'executive-memo' | 'follow-up';
  readonly activeDocumentKey?: string | null;
  readonly activeDocumentName?: string | null;
  readonly sections: readonly DocumentSection[];
  readonly spreadsheetSummary?: readonly SpreadsheetSummaryData[];
  readonly comparisonReport?: DocumentComparisonReport | null;
  readonly signal?: AbortSignal;
  readonly onToken?: (partialText: string) => void;
  readonly streamDelayMs?: number;
}

export interface AssistantRunResult {
  readonly ok: boolean;
  readonly task: AssistantTaskId;
  readonly modelId?: string;
  readonly modelName?: string;
  readonly runtimeMode: 'local-deterministic-web-bridge';
  readonly outputText: string;
  readonly citations: readonly AssistantCitation[];
  readonly citationCheck: { readonly valid: readonly string[]; readonly invalid: readonly string[] };
  readonly injectionWarnings: readonly InjectionFinding[];
  readonly contextStats: {
    readonly usedTokens: number;
    readonly maxTokens: number;
    readonly truncated: boolean;
    readonly droppedChunks: number;
  };
  readonly requiresUserConfirmation: boolean; // Always true before any doc change
  readonly flashcards?: readonly FlashcardItem[];
  readonly quiz?: readonly QuizItem[];
  readonly entities?: readonly ExtractedEntity[];
  readonly tasks?: readonly ExtractedTask[];
  readonly redactions?: readonly RedactionCandidate[];
  readonly error?: string;
  readonly cancelled?: boolean;
  readonly disclosure: string;
}

const OFFLINE_DISCLOSURE =
  '100% local execution · Zero external requests · On Web, outputs are generated deterministically from your selected local model context & citations (native token generation runs inside Android llama.cpp :ai).';

function splitSentences(text: string): string[] {
  return text
    .replace(/\s+/g, ' ')
    .split(/(?<=[.!?])\s+|\n+/)
    .map((s) => s.trim())
    .filter((s) => s.length >= 18 && s.length <= 360);
}

function scoreSentenceImportance(sentence: string, queryTerms: readonly string[]): number {
  let score = 0;
  const lower = sentence.toLowerCase();
  if (/\d/.test(sentence)) score += 1.2;
  if (/(must|shall|deadline|due|important|total|summary|result|key|action|require|approved|note)/i.test(sentence)) {
    score += 1.5;
  }
  for (const qt of queryTerms) {
    if (lower.includes(qt)) score += 2.0;
  }
  if (sentence.length >= 45 && sentence.length <= 180) score += 0.8;
  return score;
}

function makeCitations(selected: readonly RetrievedChunk[]): AssistantCitation[] {
  return selected.map((r) => ({
    refId: r.refId,
    documentKey: r.chunk.documentKey,
    documentName: r.chunk.documentName,
    location: r.chunk.location,
    excerpt: r.chunk.text.slice(0, 160),
    score: r.hybridScore,
  }));
}

function extractEntitiesFromChunks(chunks: readonly RetrievedChunk[]): ExtractedEntity[] {
  const entities: ExtractedEntity[] = [];
  const seen = new Set<string>();
  const add = (kind: ExtractedEntity['kind'], value: string, refId: string, location: string) => {
    const clean = value.trim().replace(/[.,;:]+$/, '');
    if (clean.length < 3) return;
    const key = `${kind}:${clean.toLowerCase()}`;
    if (seen.has(key) || entities.length >= 40) return;
    seen.add(key);
    entities.push({ kind, value: clean, refId, location });
  };

  const dateRe = /\b(?:\d{4}-\d{2}-\d{2}|\d{1,2}\/\d{1,2}\/\d{2,4}|(?:Jan(?:uary)?|Feb(?:ruary)?|Mar(?:ch)?|Apr(?:il)?|May|Jun(?:e)?|Jul(?:y)?|Aug(?:ust)?|Sep(?:tember)?|Oct(?:ober)?|Nov(?:ember)?|Dec(?:ember)?)\s+\d{1,2}(?:,\s*\d{4})?)\b/gi;
  const amountRe = /(?:USD|EUR|GBP|INR|\$|€|£|₹)\s?\d[\d,]*(?:\.\d{1,2})?/g;
  const emailRe = /\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b/g;
  const nameRe = /\b(?:[A-Z][a-z]{2,}\s+[A-Z][a-z]{2,}(?:\s+(?:Inc\.|LLC|Ltd\.|Corp\.|Team|Dept))?)\b/g;
  const skipNames = new Set(['Next Steps', 'Action Items', 'Key Points', 'Executive Summary', 'Dear Sir', 'Best Regards', 'Table Of']);

  for (const r of chunks) {
    const text = r.chunk.text;
    for (const m of text.matchAll(dateRe)) add('date', m[0], r.refId, r.chunk.location);
    for (const m of text.matchAll(amountRe)) add('amount', m[0], r.refId, r.chunk.location);
    for (const m of text.matchAll(emailRe)) add('email', m[0], r.refId, r.chunk.location);
    for (const m of text.matchAll(nameRe)) {
      if (!skipNames.has(m[0])) add('person-or-org', m[0], r.refId, r.chunk.location);
    }
  }
  return entities;
}

function extractTasksFromChunks(chunks: readonly RetrievedChunk[]): ExtractedTask[] {
  const tasks: ExtractedTask[] = [];
  const seen = new Set<string>();
  const actionRe = /(?:^|[-*•]\s*|\[\s*\]\s*|TODO[:\s]+|ACTION[:\s]+)(?:[A-Z][a-z]+\s+)?(will|must|should|needs?\s+to|review|submit|send|update|prepare|complete|verify|schedule|finalize|approve|deliver|fix|deploy|create|check)\b/i;
  const deadlineRe = /\b(?:by|before|due|on)\s+((?:\d{4}-\d{2}-\d{2})|(?:(?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)[a-z]*\s+\d{1,2}(?:,\s*\d{4})?)|(?:Monday|Tuesday|Wednesday|Thursday|Friday|EOD|tomorrow|next week))/i;

  for (const r of chunks) {
    const lines = r.chunk.text.split(/\n+|(?<=[.!?])\s+/);
    for (const raw of lines) {
      const line = raw.replace(/^[-*•\[\]\s]+/, '').trim();
      if (line.length < 12 || line.length > 220) continue;
      if (!actionRe.test(line)) continue;
      const key = line.toLowerCase().slice(0, 60);
      if (seen.has(key) || tasks.length >= 20) continue;
      seen.add(key);
      const dl = deadlineRe.exec(line);
      tasks.push({
        id: `task-${tasks.length + 1}`,
        text: line,
        deadline: dl?.[1],
        refId: r.refId,
        location: r.chunk.location,
      });
    }
  }
  return tasks;
}

function buildFlashcards(chunks: readonly RetrievedChunk[]): FlashcardItem[] {
  const cards: FlashcardItem[] = [];
  for (const r of chunks) {
    const sentences = splitSentences(r.chunk.text);
    for (const s of sentences) {
      if (cards.length >= 8) break;
      const defMatch = /^([A-Za-z][A-Za-z0-9\s/-]{2,40})\s+(?:is|are|refers to|means|represents)\s+(.{15,})$/i.exec(s);
      if (defMatch) {
        cards.push({
          id: `fc-${cards.length + 1}`,
          front: `What is ${defMatch[1].trim()}?`,
          back: `${defMatch[2].trim()} [${r.refId}]`,
          refId: r.refId,
          location: r.chunk.location,
        });
      } else if (/\d/.test(s) && s.length < 160) {
        const keywords = tokenizeForSearch(s).slice(0, 2).join(' / ');
        if (keywords) {
          cards.push({
            id: `fc-${cards.length + 1}`,
            front: `Key fact regarding: ${keywords} (${r.chunk.location})`,
            back: `${s} [${r.refId}]`,
            refId: r.refId,
            location: r.chunk.location,
          });
        }
      }
    }
    if (cards.length >= 8) break;
  }
  if (cards.length === 0 && chunks.length > 0) {
    const first = chunks[0];
    const s = splitSentences(first.chunk.text)[0] ?? first.chunk.text.slice(0, 140);
    cards.push({
      id: 'fc-1',
      front: `What is the main takeaway from ${first.chunk.location}?`,
      back: `${s} [${first.refId}]`,
      refId: first.refId,
      location: first.chunk.location,
    });
  }
  return cards;
}

function buildQuiz(chunks: readonly RetrievedChunk[]): QuizItem[] {
  const items: QuizItem[] = [];
  const candidates: Array<{ sent: string; refId: string; location: string; term: string }> = [];

  for (const r of chunks) {
    for (const sent of splitSentences(r.chunk.text)) {
      const words = sent.match(/\b[A-Za-z][A-Za-z0-9-]{4,}\b/g) ?? [];
      const term = words.find((w) => !/^(about|which|their|there|where|while|these|those|would|could|should|after|before|between|document|section|because)$/i.test(w));
      if (term) candidates.push({ sent, refId: r.refId, location: r.chunk.location, term });
    }
  }

  const allTerms = Array.from(new Set(candidates.map((c) => c.term)));
  for (let i = 0; i < Math.min(5, candidates.length); i++) {
    const c = candidates[i];
    const blanked = c.sent.replace(new RegExp(`\\b${c.term.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}\\b`), '______');
    const distractors = allTerms.filter((t) => t.toLowerCase() !== c.term.toLowerCase()).slice(0, 3);
    while (distractors.length < 3) {
      distractors.push(['Verification', 'Compliance', 'Appendix', 'Baseline'][distractors.length]);
    }
    const correctIndex = i % 4;
    const options = [...distractors];
    options.splice(correctIndex, 0, c.term);
    items.push({
      id: `q-${i + 1}`,
      question: `Fill in the blank based on ${c.location}: "${blanked}"`,
      options,
      correctIndex,
      explanation: `Grounded in ${c.location} [${c.refId}]: "${c.sent}"`,
      refId: c.refId,
      location: c.location,
    });
  }
  return items;
}

const MINI_PHRASE_GLOSSARY: Record<string, Record<string, string>> = {
  Spanish: {
    summary: 'resumen',
    document: 'documento',
    deadline: 'fecha límite',
    action: 'acción',
    total: 'total',
    review: 'revisión',
    approved: 'aprobado',
    budget: 'presupuesto',
    report: 'informe',
    meeting: 'reunión',
    date: 'fecha',
    page: 'página',
  },
  French: {
    summary: 'résumé',
    document: 'document',
    deadline: 'échéance',
    action: 'action',
    total: 'total',
    review: 'révision',
    approved: 'approuvé',
    budget: 'budget',
    report: 'rapport',
    meeting: 'réunion',
    date: 'date',
    page: 'page',
  },
  German: {
    summary: 'Zusammenfassung',
    document: 'Dokument',
    deadline: 'Frist',
    action: 'Maßnahme',
    total: 'Gesamt',
    review: 'Prüfung',
    approved: 'genehmigt',
    budget: 'Budget',
    report: 'Bericht',
    meeting: 'Besprechung',
    date: 'Datum',
    page: 'Seite',
  },
  Hindi: {
    summary: 'सारांश',
    document: 'दस्तावेज़',
    deadline: 'अंतिम तिथि',
    action: 'कार्रवाई',
    total: 'कुल',
    review: 'समीक्षा',
    approved: 'स्वीकृत',
    budget: 'बजट',
    report: 'रिपोर्ट',
    meeting: 'बैठक',
    date: 'तिथि',
    page: 'पृष्ठ',
  },
  Gujarati: {
    summary: 'સારાંશ',
    document: 'દસ્તાવેજ',
    deadline: 'અંતિમ તારીખ',
    action: 'કાર્યવાહી',
    total: 'કુલ',
    review: 'સમીક્ષા',
    approved: 'મંજૂર',
    budget: 'બજેટ',
    report: 'અહેવાલ',
    meeting: 'બેઠક',
    date: 'તારીખ',
    page: 'પૃષ્ઠ',
  },
};

async function streamTextOut(
  fullText: string,
  signal: AbortSignal | undefined,
  onToken: ((partial: string) => void) | undefined,
  delayMs: number
): Promise<{ text: string; cancelled: boolean }> {
  if (!onToken) {
    return { text: fullText, cancelled: !!signal?.aborted };
  }
  const tokens = fullText.split(/(\s+)/);
  let built = '';
  for (let i = 0; i < tokens.length; i++) {
    if (signal?.aborted) {
      return { text: built, cancelled: true };
    }
    built += tokens[i];
    if (i % 4 === 0 || i === tokens.length - 1) {
      onToken(built);
      if (delayMs > 0) {
        await new Promise((res) => setTimeout(res, delayMs));
      }
    }
  }
  return { text: fullText, cancelled: false };
}

/**
 * Executes an offline AI assistant task using ONLY a locally installed model record.
 */
export async function runOfflineAssistantTask(
  input: AssistantRunInput
): Promise<AssistantRunResult> {
  const baseFail = (error: string, cancelled = false): AssistantRunResult => ({
    ok: false,
    task: input.task,
    runtimeMode: 'local-deterministic-web-bridge',
    outputText: '',
    citations: [],
    citationCheck: { valid: [], invalid: [] },
    injectionWarnings: [],
    contextStats: { usedTokens: 0, maxTokens: 0, truncated: false, droppedChunks: 0 },
    requiresUserConfirmation: true,
    error,
    cancelled,
    disclosure: OFFLINE_DISCLOSURE,
  });

  if (input.signal?.aborted) {
    return baseFail('Request cancelled.', true);
  }

  // Strict model gating: user MUST have an active compatible local model from PC-022
  if (!input.model) {
    return baseFail(
      'No local model selected. Open AI Model Hub to import or activate a verified GGUF model first.'
    );
  }
  if (!canActivateModel(input.model)) {
    return baseFail(
      `Model "${input.model.displayName}" is not eligible for local execution (incompatible or failed health check).`
    );
  }

  const meta = ASSISTANT_TASKS.find((t) => t.id === input.task);
  const allChunks: LocalChunk[] = chunkDocumentSections(input.sections);

  // Strict document-level context isolation
  const isLibrarySearch = input.task === 'semantic-search';
  const allowedDocKey = isLibrarySearch ? null : input.activeDocumentKey ?? null;

  const hasSelectedPara = (input.selectedParagraph ?? '').trim().length > 0;
  if (
    meta?.requiresDoc &&
    !isLibrarySearch &&
    !allowedDocKey &&
    input.sections.length === 0 &&
    !(input.task === 'translate' && hasSelectedPara)
  ) {
    return baseFail('Open a local document first to run this task.');
  }

  const effectiveQuery =
    input.query?.trim() ||
    input.selectedParagraph?.trim() ||
    (input.task === 'extract-entities'
      ? 'date deadline name person organization email amount'
      : input.task === 'extract-tasks'
        ? 'action task must should review submit deadline due'
        : '');

  const retrieved = retrieveHybridChunks({
    query: effectiveQuery,
    chunks: allChunks,
    allowedDocumentKey: allowedDocKey,
    topK: input.task === 'semantic-search' ? 8 : 10,
    minScore: effectiveQuery ? 0.05 : 0,
  });

  // Fallback for document-wide tasks if keyword scoring returned empty
  const workingChunks: RetrievedChunk[] =
    retrieved.length > 0 || input.task === 'ask' || input.task === 'semantic-search'
      ? retrieved
      : allChunks
          .filter((c) => !allowedDocKey || c.documentKey === allowedDocKey)
          .slice(0, 8)
          .map((c, i) => ({
            refId: `S${i + 1}`,
            chunk: c,
            semanticScore: 0,
            lexicalScore: 0,
            hybridScore: 0,
          }));

  const budgeted = fitChunksToContextBudget(workingChunks, input.model.contextLength, 512);

  // Scan ALL included text + selected paragraph with nonce-fenced untrusted-data envelope
  const envelope = buildIsolatedPromptEnvelope({
    systemInstruction: `Execute local task "${input.task}" using model ${input.model.displayName}.`,
    userQuery: input.selectedParagraph?.trim() || input.query?.trim() || input.task,
    chunks: budgeted.selected.map((s) => ({
      refId: s.refId,
      location: s.chunk.location,
      text: s.chunk.text,
    })),
  });

  const extraScan = input.selectedParagraph ? scanAndSanitizeDocumentText(input.selectedParagraph) : null;
  const injectionWarnings = [
    ...envelope.injectionWarnings,
    ...(extraScan?.findings ?? []),
  ];

  // Sanitize displayed chunks so raw chat delimiters never leak out
  const safeChunks = budgeted.selected.map((r) => ({
    ...r,
    chunk: { ...r.chunk, text: scanAndSanitizeDocumentText(r.chunk.text).sanitizedText },
  }));

  const citations = makeCitations(safeChunks);
  let outputText = '';
  let flashcards: FlashcardItem[] | undefined;
  let quiz: QuizItem[] | undefined;
  let entities: ExtractedEntity[] | undefined;
  let tasks: ExtractedTask[] | undefined;
  let redactions: RedactionCandidate[] | undefined;

  const queryTerms = tokenizeForSearch(input.query ?? '');

  switch (input.task) {
    case 'ask': {
      if (!input.query?.trim()) {
        return baseFail('Enter a question to ask about the active document.');
      }
      if (safeChunks.length === 0) {
        outputText =
          'No matching evidence was found in the active document for your question. Try rephrasing with keywords present in the document.';
      } else {
        const rankedSentences = safeChunks
          .flatMap((r) =>
            splitSentences(r.chunk.text).map((s) => ({
              s,
              refId: r.refId,
              location: r.chunk.location,
              score: scoreSentenceImportance(s, queryTerms) + r.hybridScore * 4,
            }))
          )
          .sort((a, b) => b.score - a.score)
          .slice(0, 4);

        const body =
          rankedSentences.length > 0
            ? rankedSentences.map((x) => `• ${x.s} [${x.refId}]`).join('\n')
            : safeChunks
                .slice(0, 2)
                .map((r) => `• ${r.chunk.text.slice(0, 200)} [${r.refId}]`)
                .join('\n');

        outputText = `Answer grounded in ${input.activeDocumentName ?? 'active document'}:\n\n${body}`;
        if (injectionWarnings.length > 0) {
          outputText += `\n\nSecurity notice: ${injectionWarnings.length} instruction-like phrase(s) inside the document were treated as untrusted text and ignored.`;
        }
      }
      break;
    }

    case 'summarize': {
      const scored = safeChunks
        .flatMap((r) =>
          splitSentences(r.chunk.text).map((s) => ({
            s,
            refId: r.refId,
            location: r.chunk.location,
            score: scoreSentenceImportance(s, []),
          }))
        )
        .sort((a, b) => b.score - a.score)
        .slice(0, 6);
      outputText =
        scored.length > 0
          ? `Summary of ${input.activeDocumentName ?? 'document'} (${safeChunks.length} cited section${safeChunks.length === 1 ? '' : 's'}):\n\n${scored
              .map((x) => `• ${x.s} [${x.refId}]`)
              .join('\n')}`
          : 'Document contains insufficient extractable text to summarize.';
      break;
    }

    case 'explain-paragraph': {
      const rawPara = input.selectedParagraph?.trim() || safeChunks[0]?.chunk.text || '';
      if (!rawPara) return baseFail('Paste or select a paragraph to explain.');
      const safePara = scanAndSanitizeDocumentText(rawPara).sanitizedText;
      const sentences = splitSentences(safePara);
      const numbers = safePara.match(/\b\d[\d,./%$-]*\b/g) ?? [];
      const keyTerms = Array.from(new Set(tokenizeForSearch(safePara))).slice(0, 6);
      const refSuffix = safeChunks[0] ? ` [${safeChunks[0].refId}]` : '';
      outputText = [
        `Plain-language explanation${refSuffix}:`,
        '',
        `• Core message: ${sentences[0] ?? safePara.slice(0, 220)}`,
        sentences.length > 1 ? `• Supporting detail: ${sentences[1]}` : null,
        keyTerms.length > 0 ? `• Key terms: ${keyTerms.join(', ')}` : null,
        numbers.length > 0 ? `• Figures cited: ${Array.from(new Set(numbers)).slice(0, 6).join(', ')}` : null,
        `• Reading length: ~${Math.max(1, Math.round(safePara.split(/\s+/).length / 200))} min (${safePara.split(/\s+/).length} words).`,
      ]
        .filter(Boolean)
        .join('\n');
      break;
    }

    case 'extract-entities': {
      entities = extractEntitiesFromChunks(safeChunks);
      if (entities.length === 0) {
        outputText = 'No clear dates, names, amounts, or email addresses were detected in the scanned sections.';
      } else {
        const grouped = (kind: ExtractedEntity['kind'], title: string) => {
          const list = entities!.filter((e) => e.kind === kind);
          if (list.length === 0) return null;
          return `${title}:\n${list.map((e) => `• ${e.value} (${e.location}) [${e.refId}]`).join('\n')}`;
        };
        outputText = [
          grouped('date', 'Important Dates'),
          grouped('person-or-org', 'People & Organizations'),
          grouped('amount', 'Monetary Amounts'),
          grouped('email', 'Email Contacts'),
        ]
          .filter(Boolean)
          .join('\n\n');
      }
      break;
    }

    case 'extract-tasks': {
      tasks = extractTasksFromChunks(safeChunks);
      outputText =
        tasks.length > 0
          ? `Extracted ${tasks.length} action item${tasks.length === 1 ? '' : 's'}:\n\n${tasks
              .map((t) => `☐ ${t.text}${t.deadline ? ` (Due: ${t.deadline})` : ''} [${t.refId}]`)
              .join('\n')}`
          : 'No explicit tasks or action items were detected in this document.';
      break;
    }

    case 'study-notes': {
      if (safeChunks.length === 0) {
        outputText = 'No text available to generate study notes.';
      } else {
        const sectionsOut = safeChunks.slice(0, 5).map((r) => {
          const pts = splitSentences(r.chunk.text).slice(0, 3);
          return `### ${r.chunk.location} [${r.refId}]\n${
            pts.length > 0 ? pts.map((p) => `- ${p}`).join('\n') : `- ${r.chunk.text.slice(0, 180)}`
          }`;
        });
        outputText = `Study Notes — ${input.activeDocumentName ?? 'Document'}\n\n${sectionsOut.join('\n\n')}`;
      }
      break;
    }

    case 'flashcards': {
      flashcards = buildFlashcards(safeChunks);
      outputText = `Generated ${flashcards.length} local flashcard${flashcards.length === 1 ? '' : 's'}. Flip each card below to review.`;
      break;
    }

    case 'quiz': {
      quiz = buildQuiz(safeChunks);
      outputText =
        quiz.length > 0
          ? `Generated ${quiz.length} grounded quiz question${quiz.length === 1 ? '' : 's'}. Answer below to check explanations and citations.`
          : 'Not enough structured text to generate multiple-choice questions.';
      break;
    }

    case 'translate': {
      const lang = input.targetLanguage ?? 'Spanish';
      const glossary = MINI_PHRASE_GLOSSARY[lang] ?? {};
      const sourceText = input.selectedParagraph?.trim() || safeChunks[0]?.chunk.text.slice(0, 260) || '';
      const matchedTerms = Object.entries(glossary).filter(([en]) =>
        new RegExp(`\\b${en}\\b`, 'i').test(sourceText)
      );
      outputText = [
        `Offline Translation Preview (English → ${lang})`,
        '',
        'Honest runtime limit: Full neural translation requires the native Android llama.cpp runtime executing a multilingual GGUF model (such as Qwen3). On Web, PdfCraft provides a key-term glossary preview only and does NOT send text to cloud translators.',
        '',
        matchedTerms.length > 0
          ? `Matched terms:\n${matchedTerms.map(([en, tr]) => `• ${en} → ${tr}`).join('\n')}`
          : 'No glossary terms matched in the selected excerpt; open on Android with Qwen3 1.7B/4B for full offline translation.',
      ].join('\n');
      break;
    }

    case 'compare': {
      const rep = input.comparisonReport;
      if (!rep) {
        return baseFail('Select a second local document to compare versions.');
      }
      const highlights = rep.items
        .filter((it) => it.kind !== 'equal')
        .slice(0, 8)
        .map((it) => {
          const beforeScan = it.before ? scanAndSanitizeDocumentText(it.before) : null;
          const afterScan = it.after ? scanAndSanitizeDocumentText(it.after) : null;
          if (beforeScan?.detected) injectionWarnings.push(...beforeScan.findings);
          if (afterScan?.detected) injectionWarnings.push(...afterScan.findings);
          return it.kind === 'added'
            ? `+ Added (${it.location}): ${afterScan?.sanitizedText.slice(0, 120) ?? ''}`
            : it.kind === 'removed'
              ? `- Removed (${it.location}): ${beforeScan?.sanitizedText.slice(0, 120) ?? ''}`
              : `~ Modified (${it.location}): "${beforeScan?.sanitizedText.slice(0, 60) ?? ''}" → "${afterScan?.sanitizedText.slice(0, 60) ?? ''}"`;
        });
      outputText = [
        `Comparison: ${rep.leftName} vs ${rep.rightName} (${rep.mode})`,
        `Summary: ${rep.summary.identical ? 'Identical' : `${rep.summary.added} added, ${rep.summary.removed} removed, ${rep.summary.modified} modified, ${rep.summary.unchanged} unchanged`}.`,
        '',
        highlights.length > 0 ? highlights.join('\n') : 'No content differences detected.',
      ].join('\n');
      break;
    }

    case 'explain-spreadsheet': {
      const sheets = input.spreadsheetSummary ?? [];
      if (sheets.length === 0) {
        outputText = 'Open an XLSX, CSV, or TSV spreadsheet to run deterministic offline table analysis.';
      } else {
        outputText = sheets
          .map((sh) => {
            const numLines =
              sh.numericColumns.length > 0
                ? sh.numericColumns.map(
                    (c) =>
                      `• ${c.column}: count=${c.count}, sum=${c.sum}, avg=${c.avg}, min=${c.min}, max=${c.max}${
                        c.outliers > 0 ? ` (${c.outliers} outlier${c.outliers === 1 ? '' : 's'} >2σ)` : ''
                      }`
                  )
                : ['• No numeric columns detected.'];
            return [
              `Sheet: ${sh.sheetName} (${sh.rowCount} data rows × ${sh.colCount} cols)`,
              `Headers: ${sh.headers.filter(Boolean).join(', ') || 'None'}`,
              sh.formulaCount > 0
                ? `Formulas (${sh.formulaCount}): ${sh.sampleFormulas.join(', ')}`
                : 'Formulas: None',
              ...numLines,
            ].join('\n');
          })
          .join('\n\n');
      }
      break;
    }

    case 'semantic-search': {
      if (!input.query?.trim()) {
        return baseFail('Enter a search phrase to search across local documents.');
      }
      outputText =
        safeChunks.length > 0
          ? `Found ${safeChunks.length} matching passage${safeChunks.length === 1 ? '' : 's'} across local documents (hybrid vector + BM25):\n\n${safeChunks
              .map(
                (r) =>
                  `• [${r.refId}] ${r.chunk.documentName} · ${r.chunk.location} (score ${r.hybridScore}): ${r.chunk.text.slice(0, 150)}`
              )
              .join('\n')}`
          : 'No local document passages matched your semantic query.';
      break;
    }

    case 'draft-text': {
      const topic = input.query?.trim() || input.activeDocumentName || 'Document follow-up';
      const contextLine = safeChunks[0]
        ? `${splitSentences(safeChunks[0].chunk.text)[0] ?? safeChunks[0].chunk.text.slice(0, 160)} [${safeChunks[0].refId}]`
        : 'Key points from your selected context.';
      const kind = input.draftKind ?? 'email-reply';
      if (kind === 'executive-memo') {
        outputText = `DRAFT MEMO (review before using — not inserted into document)\n\nSubject: ${topic}\n\nSummary:\n${contextLine}\n\nRecommended Next Steps:\n• Confirm owners and dates with stakeholders.\n• Verify cited sections before distribution.`;
      } else if (kind === 'follow-up') {
        outputText = `DRAFT FOLLOW-UP (review before using)\n\nHi team,\n\nFollowing up on ${topic}:\n• ${contextLine}\n\nPlease confirm any updates or blockers by end of week.\n\nBest regards,`;
      } else {
        outputText = `DRAFT EMAIL REPLY (review before using)\n\nSubject: Re: ${topic}\n\nHello,\n\nThank you for sharing this. Based on the document:\n• ${contextLine}\n\nPlease let me know if you need any revisions.\n\nBest regards,`;
      }
      break;
    }

    case 'suggest-redactions': {
      redactions = detectRedactionCandidates(
        safeChunks.map((r) => ({ refId: r.refId, location: r.chunk.location, text: r.chunk.text }))
      );
      outputText =
        redactions.length > 0
          ? `Found ${redactions.length} potential sensitive item${redactions.length === 1 ? '' : 's'} for your review. No document bytes were modified.`
          : 'No obvious emails, phone numbers, card numbers, IDs, or API secrets were detected in the scanned sections.';
      break;
    }
  }

  const streamRes = await streamTextOut(outputText, input.signal, input.onToken, input.streamDelayMs ?? 0);
  const finalCheck = verifyCitations(streamRes.text, safeChunks);

  return {
    ok: !streamRes.cancelled,
    task: input.task,
    modelId: input.model.id,
    modelName: input.model.displayName,
    runtimeMode: 'local-deterministic-web-bridge',
    outputText: streamRes.text,
    citations,
    citationCheck: finalCheck,
    injectionWarnings,
    contextStats: {
      usedTokens: budgeted.usedTokens,
      maxTokens: budgeted.maxTokens,
      truncated: budgeted.truncated,
      droppedChunks: budgeted.droppedCount,
    },
    requiresUserConfirmation: true,
    flashcards,
    quiz,
    entities,
    tasks,
    redactions,
    cancelled: streamRes.cancelled || undefined,
    error: streamRes.cancelled ? 'Generation cancelled by user.' : undefined,
    disclosure: OFFLINE_DISCLOSURE,
  };
}
