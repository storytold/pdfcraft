import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  AlertTriangle,
  Check,
  CheckCircle2,
  Copy,
  Cpu,
  FolderOpen,
  GripVertical,
  Lock,
  Play,
  RotateCw,
  Search,
  ShieldAlert,
  ShieldCheck,
  Square,
  X,
} from 'lucide-react';
import type { StoredDocMeta } from '../types';
import { canActivateModel, type AIInstalledModelRecord } from '../ai/aiModelTypes';
import { loadAiModelState } from '../ai/aiModelStorageBridge';
import {
  ASSISTANT_TASKS,
  runOfflineAssistantTask,
  type AssistantRunResult,
  type AssistantTaskId,
} from '../ai/assistantEngine';
import {
  analyzeSpreadsheetBytes,
  extractDocumentSections,
} from '../ai/documentContextExtractor';
import type { DocumentSection } from '../ai/localRag';
import { compareDocuments } from '../document/documentCompare';
import type { DocumentFormat } from '../document/types';
import { inferFormatFromName } from '../library/localLibrary';
import { loadDocBytes } from '../lib/storage';
import { extractPdfTexts } from '../lib/pdfEngine';
import { formatBytes } from '../theme';

interface OfflineAiPanelProps {
  width: number;
  onWidthChange: (next: number) => void;
  onClose: () => void;
  activeDoc: StoredDocMeta | null;
  allDocs: readonly StoredDocMeta[];
  totalDocs: number;
  onOpenDocuments: () => void;
  onOpenFile: () => void;
  activeModelName?: string | null;
  activeModelMeta?: string | null;
  onOpenModelHub?: () => void;
  onToast?: (msg: string) => void;
  /** Increment to force refreshing installed model list after Model Hub closes. */
  modelRefreshToken?: number;
}

const MIN_WIDTH = 280;
const MAX_WIDTH = 520;

export function OfflineAiPanel({
  width,
  onWidthChange,
  onClose,
  activeDoc,
  allDocs,
  totalDocs,
  onOpenDocuments,
  onOpenFile,
  onOpenModelHub,
  onToast,
  modelRefreshToken = 0,
}: OfflineAiPanelProps) {
  const dragStartRef = useRef<{ x: number; w: number } | null>(null);
  const abortRef = useRef<AbortController | null>(null);
  const [isDesktop, setIsDesktop] = useState<boolean>(() =>
    typeof window !== 'undefined' ? window.matchMedia('(min-width: 1024px)').matches : true
  );

  useEffect(() => {
    if (typeof window === 'undefined') return;
    const mq = window.matchMedia('(min-width: 1024px)');
    const onChange = (e: MediaQueryListEvent) => setIsDesktop(e.matches);
    mq.addEventListener('change', onChange);
    return () => mq.removeEventListener('change', onChange);
  }, []);

  const [installedModels, setInstalledModels] = useState<AIInstalledModelRecord[]>([]);
  const [selectedModelId, setSelectedModelId] = useState<string>('');
  const [task, setTask] = useState<AssistantTaskId>('ask');
  const [query, setQuery] = useState('');
  const [paragraphInput, setParagraphInput] = useState('');
  const [targetLanguage, setTargetLanguage] = useState<'Spanish' | 'French' | 'German' | 'Hindi' | 'Gujarati'>('Spanish');
  const [draftKind, setDraftKind] = useState<'email-reply' | 'executive-memo' | 'follow-up'>('email-reply');
  const [compareDocId, setCompareDocId] = useState<string>('');

  const [running, setRunning] = useState(false);
  const [streamText, setStreamText] = useState('');
  const [result, setResult] = useState<AssistantRunResult | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  // Interactive states for flashcards, quiz, and redaction review confirmation
  const [flippedCards, setFlippedCards] = useState<Record<string, boolean>>({});
  const [quizAnswers, setQuizAnswers] = useState<Record<string, number>>({});
  const [checkedRedactions, setCheckedRedactions] = useState<Record<string, boolean>>({});
  const [redactConfirmOpen, setRedactConfirmOpen] = useState(false);
  const [copiedId, setCopiedId] = useState(false);

  // Load locally installed models from PC-022 registry
  useEffect(() => {
    let alive = true;
    loadAiModelState().then((st) => {
      if (!alive) return;
      const usable = st.models.filter((m) => m.category === 'llm');
      setInstalledModels(usable);
      const preferred = usable.find((m) => m.isActive && canActivateModel(m)) ?? usable.find((m) => canActivateModel(m)) ?? usable[0];
      setSelectedModelId((prev) => (prev && usable.some((u) => u.id === prev) ? prev : preferred?.id ?? ''));
    });
    return () => {
      alive = false;
    };
  }, [modelRefreshToken]);

  // Clear stale document-scoped results when active document changes (strict isolation)
  useEffect(() => {
    abortRef.current?.abort();
    setResult(null);
    setStreamText('');
    setErrorMsg(null);
    setFlippedCards({});
    setQuizAnswers({});
    setCheckedRedactions({});
  }, [activeDoc?.id]);

  // Cancel any in-flight stream on unmount
  useEffect(() => {
    return () => {
      abortRef.current?.abort();
    };
  }, []);

  // Keyboard Escape closes redaction confirmation first, then mobile drawer
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return;
      if (redactConfirmOpen) {
        e.stopPropagation();
        setRedactConfirmOpen(false);
        return;
      }
      const mobileNow = typeof window !== 'undefined' && !window.matchMedia('(min-width: 1024px)').matches;
      if (mobileNow) {
        e.stopPropagation();
        abortRef.current?.abort();
        onClose();
      }
    };
    document.addEventListener('keydown', onKey, true);
    return () => document.removeEventListener('keydown', onKey, true);
  }, [redactConfirmOpen, onClose]);

  const selectedModel = useMemo(
    () => installedModels.find((m) => m.id === selectedModelId) ?? null,
    [installedModels, selectedModelId]
  );

  const otherDocs = useMemo(
    () => allDocs.filter((d) => !d.deletedAt && d.id !== activeDoc?.id),
    [allDocs, activeDoc?.id]
  );

  const onPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    e.currentTarget.setPointerCapture(e.pointerId);
    dragStartRef.current = { x: e.clientX, w: width };
  };
  const onPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    if (!dragStartRef.current) return;
    const delta = dragStartRef.current.x - e.clientX;
    onWidthChange(Math.max(MIN_WIDTH, Math.min(MAX_WIDTH, dragStartRef.current.w + delta)));
  };
  const onPointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
    if (dragStartRef.current) {
      e.currentTarget.releasePointerCapture(e.pointerId);
      dragStartRef.current = null;
    }
  };

  const handleRun = async () => {
    if (running) return;
    setErrorMsg(null);
    setResult(null);
    setStreamText('');
    setFlippedCards({});
    setQuizAnswers({});
    setCheckedRedactions({});

    if (!selectedModel) {
      setErrorMsg('Select or import a local GGUF model in AI Model Hub first.');
      return;
    }

    const ctrl = new AbortController();
    abortRef.current = ctrl;
    setRunning(true);

    try {
      let sections: DocumentSection[] = [];
      let spreadsheetSummary = undefined;
      let comparisonReport = null;

      if (task === 'semantic-search') {
        const docsToIndex = allDocs.filter((d) => !d.deletedAt).slice(0, 12);
        for (const doc of docsToIndex) {
          if (ctrl.signal.aborted) break;
          const bytes = await loadDocBytes(doc.id);
          if (!bytes) continue;
          const secs = await extractDocumentSections({
            documentKey: doc.id,
            documentName: doc.name,
            bytes,
            options: { pdfPageExtractor: (b) => extractPdfTexts(b) },
          }).catch(() => []);
          sections.push(...secs);
        }
      } else if (activeDoc) {
        const bytes = await loadDocBytes(activeDoc.id);
        if (bytes) {
          sections = await extractDocumentSections({
            documentKey: activeDoc.id,
            documentName: activeDoc.name,
            bytes,
            options: { pdfPageExtractor: (b) => extractPdfTexts(b) },
          }).catch(() => []);

          if (task === 'explain-spreadsheet') {
            spreadsheetSummary = await analyzeSpreadsheetBytes(activeDoc.name, bytes).catch(() => []);
          }

          if (task === 'compare' && compareDocId) {
            const other = otherDocs.find((d) => d.id === compareDocId);
            const otherBytes = other ? await loadDocBytes(other.id) : null;
            if (other && otherBytes) {
              comparisonReport = await compareDocuments(
                { name: activeDoc.name, format: inferFormatFromName(activeDoc.name) as DocumentFormat, bytes },
                { name: other.name, format: inferFormatFromName(other.name) as DocumentFormat, bytes: otherBytes },
                { pdfTextExtractor: (b) => extractPdfTexts(b) }
              ).catch(() => null);
            }
          }
        }
      }

      const res = await runOfflineAssistantTask({
        task,
        model: selectedModel,
        query,
        selectedParagraph: paragraphInput,
        targetLanguage,
        draftKind,
        activeDocumentKey: activeDoc?.id ?? null,
        activeDocumentName: activeDoc?.name ?? null,
        sections,
        spreadsheetSummary,
        comparisonReport,
        signal: ctrl.signal,
        streamDelayMs: 12,
        onToken: (partial) => setStreamText(partial),
      });

      setResult(res);
      if (!res.ok && res.error) {
        setErrorMsg(res.error);
      }
      if (res.redactions) {
        const initial: Record<string, boolean> = {};
        for (const r of res.redactions) initial[r.id] = true;
        setCheckedRedactions(initial);
      }
    } catch (err) {
      if (!ctrl.signal.aborted) {
        setErrorMsg(err instanceof Error ? err.message : 'Local assistant task failed.');
      }
    } finally {
      setRunning(false);
      abortRef.current = null;
    }
  };

  const handleCopyText = async (text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedId(true);
      onToast?.('Copied draft to clipboard.');
      setTimeout(() => setCopiedId(false), 1800);
    } catch {
      onToast?.('Clipboard unavailable; select text manually.');
    }
  };

  const activeTaskMeta = ASSISTANT_TASKS.find((t) => t.id === task)!;
  const selectedRedactionCount = (result?.redactions ?? []).filter((r) => checkedRedactions[r.id]).length;

  const panelBody = (
    <div className="flex min-w-0 flex-1 flex-col overflow-hidden">
      {/* Header */}
      <div className="flex h-14 shrink-0 items-center justify-between border-b border-[var(--pc-divider)] px-4">
        <div className="min-w-0">
          <h2 className="truncate text-[15px] font-semibold text-[var(--pc-label)]">
            Local AI Assistant
          </h2>
          <p className="truncate text-[11px] text-[var(--pc-text-secondary)]">
            Offline only · Zero external requests
          </p>
        </div>
        <button
          type="button"
          onClick={() => {
            abortRef.current?.abort();
            onClose();
          }}
          aria-label="Close assistant panel"
          className="flex h-9 w-9 shrink-0 items-center justify-center rounded-full text-[var(--pc-icon)] transition-colors hover:bg-[var(--pc-surface-raised)]"
        >
          <X size={18} />
        </button>
      </div>

      {/* Scrollable Body */}
      <div className="flex-1 space-y-4 overflow-y-auto p-3.5">
        {/* Visible Local Model Selector */}
        <div className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface-raised)] p-3">
          <div className="flex items-center justify-between gap-2">
            <label
              htmlFor="pc-local-model-select"
              className="flex items-center gap-1.5 text-[11.5px] font-semibold text-[var(--pc-text-secondary)]"
            >
              <ShieldCheck size={14} className="text-[var(--pc-accent)]" />
              <span>Local Model</span>
            </label>
            {onOpenModelHub && (
              <button
                type="button"
                onClick={onOpenModelHub}
                className="inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[11.5px] font-semibold text-[var(--pc-accent)] hover:bg-[var(--pc-accent-soft)]"
              >
                <Cpu size={12} />
                <span>Model Hub</span>
              </button>
            )}
          </div>

          {installedModels.length === 0 ? (
            <div className="mt-2 space-y-2">
              <p className="text-[12px] leading-snug text-[var(--pc-text-secondary)]">
                No local GGUF model installed yet. Import or download a verified model to run assistant tasks offline.
              </p>
              {onOpenModelHub && (
                <button
                  type="button"
                  onClick={onOpenModelHub}
                  className="flex min-h-[38px] w-full items-center justify-center gap-1.5 rounded-full bg-[var(--pc-accent)] px-3 text-[12.5px] font-semibold text-white hover:opacity-90"
                >
                  <Cpu size={14} />
                  <span>Open AI Model Hub</span>
                </button>
              )}
            </div>
          ) : (
            <div className="mt-1.5">
              <select
                id="pc-local-model-select"
                value={selectedModelId}
                onChange={(e) => setSelectedModelId(e.target.value)}
                className="h-9 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-2.5 text-[12.5px] font-medium text-[var(--pc-text)] outline-none focus:border-[var(--pc-accent)]"
              >
                {installedModels.map((m) => (
                  <option key={m.id} value={m.id}>
                    {m.displayName} ({m.quantization})
                  </option>
                ))}
              </select>
              {selectedModel && (
                <p className="mt-1 text-[11px] text-[var(--pc-text-secondary)]">
                  {selectedModel.architecture} · ctx {selectedModel.contextLength ?? 2048} · SHA-256{' '}
                  {selectedModel.sha256.slice(0, 8)}…
                </p>
              )}
            </div>
          )}
        </div>

        {/* Context Isolation Badge */}
        <div className="flex items-center gap-2 rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 py-2 text-[12px]">
          <Lock size={13} className="shrink-0 text-emerald-600 dark:text-emerald-400" />
          <div className="min-w-0 flex-1">
            {task === 'semantic-search' ? (
              <span className="text-[var(--pc-text)]">
                Scope: <strong>All local docs ({totalDocs})</strong>
              </span>
            ) : activeDoc ? (
              <span className="block truncate text-[var(--pc-text)]" title={activeDoc.name}>
                Isolated to: <strong>{activeDoc.name}</strong> ({activeDoc.pageCount}p ·{' '}
                {formatBytes(activeDoc.size)})
              </span>
            ) : (
              <span className="text-[var(--pc-text-secondary)]">
                No document open · paste text or pick a file
              </span>
            )}
          </div>
        </div>

        {/* 14-Feature Task Picker */}
        <div>
          <p className="mb-1.5 text-[11.5px] font-semibold text-[var(--pc-text-secondary)]">
            Task
          </p>
          <div className="flex flex-wrap gap-1.5" role="group" aria-label="Assistant tasks">
            {ASSISTANT_TASKS.map((t) => {
              const active = t.id === task;
              return (
                <button
                  key={t.id}
                  type="button"
                  aria-pressed={active}
                  title={t.description}
                  onClick={() => {
                    abortRef.current?.abort();
                    setRunning(false);
                    setStreamText('');
                    setTask(t.id);
                    setErrorMsg(null);
                  }}
                  className={`rounded-full px-2.5 py-1 text-[11.5px] font-medium transition-colors ${
                    active
                      ? 'bg-[var(--pc-accent)] text-white'
                      : 'border border-[var(--pc-divider)] bg-[var(--pc-surface)] text-[var(--pc-text-secondary)] hover:bg-[var(--pc-surface-raised)] hover:text-[var(--pc-text)]'
                  }`}
                >
                  {t.shortLabel}
                </button>
              );
            })}
          </div>
        </div>

        {/* Task Inputs */}
        <div className="space-y-2.5">
          {(task === 'ask' || task === 'semantic-search' || task === 'draft-text') && (
            <input
              type="text"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter' && !e.shiftKey) {
                  e.preventDefault();
                  void handleRun();
                }
              }}
              placeholder={
                task === 'semantic-search'
                  ? 'Search across local documents…'
                  : task === 'draft-text'
                    ? 'Draft topic or subject…'
                    : 'Ask a question about this document…'
              }
              aria-label={activeTaskMeta.label}
              className="h-10 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[13px] text-[var(--pc-text)] outline-none focus:border-[var(--pc-accent)]"
            />
          )}

          {(task === 'explain-paragraph' || task === 'translate') && (
            <textarea
              value={paragraphInput}
              onChange={(e) => setParagraphInput(e.target.value)}
              rows={3}
              placeholder="Paste a paragraph to explain or preview-translate…"
              aria-label="Selected paragraph"
              className="w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-2.5 text-[12.5px] text-[var(--pc-text)] outline-none focus:border-[var(--pc-accent)]"
            />
          )}

          {task === 'translate' && (
            <select
              aria-label="Target language"
              value={targetLanguage}
              onChange={(e) => setTargetLanguage(e.target.value as typeof targetLanguage)}
              className="h-9 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[12.5px] text-[var(--pc-text)]"
            >
              <option value="Spanish">Spanish</option>
              <option value="French">French</option>
              <option value="German">German</option>
              <option value="Hindi">Hindi</option>
              <option value="Gujarati">Gujarati</option>
            </select>
          )}

          {task === 'draft-text' && (
            <select
              aria-label="Draft type"
              value={draftKind}
              onChange={(e) => setDraftKind(e.target.value as typeof draftKind)}
              className="h-9 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[12.5px] text-[var(--pc-text)]"
            >
              <option value="email-reply">Email reply</option>
              <option value="executive-memo">Executive memo</option>
              <option value="follow-up">Meeting follow-up</option>
            </select>
          )}

          {task === 'compare' && (
            <select
              aria-label="Compare against document"
              value={compareDocId}
              onChange={(e) => setCompareDocId(e.target.value)}
              className="h-9 w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[12.5px] text-[var(--pc-text)]"
            >
              <option value="">Select second document…</option>
              {otherDocs.map((d) => (
                <option key={d.id} value={d.id}>{d.name}</option>
              ))}
            </select>
          )}

          <div className="flex gap-2">
            <button
              type="button"
              onClick={() => void handleRun()}
              disabled={running || !selectedModel}
              className="flex min-h-[40px] flex-1 items-center justify-center gap-1.5 rounded-full bg-[var(--pc-accent)] px-4 text-[13px] font-semibold text-white transition-opacity hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-45"
            >
              <Play size={14} />
              <span>{running ? 'Running locally…' : `Run ${activeTaskMeta.shortLabel}`}</span>
            </button>
            {running && (
              <button
                type="button"
                onClick={() => abortRef.current?.abort()}
                aria-label="Cancel generation"
                className="inline-flex min-h-[40px] items-center gap-1 rounded-full border border-rose-500/40 px-3.5 text-[12.5px] font-semibold text-rose-600 dark:text-rose-400"
              >
                <Square size={13} />
                <span>Stop</span>
              </button>
            )}
          </div>
        </div>

        {/* Error Alert */}
        {errorMsg && (
          <div
            role="alert"
            className="flex items-start gap-2 rounded-xl border border-rose-500/40 bg-rose-500/10 p-3 text-[12px] text-rose-800 dark:text-rose-200"
          >
            <AlertTriangle size={14} className="mt-0.5 shrink-0" />
            <span>{errorMsg}</span>
          </div>
        )}

        {/* Prompt-Injection Warning */}
        {result && result.injectionWarnings.length > 0 && (
          <div
            role="alert"
            className="flex items-start gap-2 rounded-xl border border-amber-500/40 bg-amber-500/10 p-3 text-[12px] text-amber-900 dark:text-amber-200"
          >
            <ShieldAlert size={15} className="mt-0.5 shrink-0" />
            <div>
              <strong>Prompt injection neutralized ({result.injectionWarnings.length})</strong>
              <p className="mt-0.5 text-[11.5px]">
                Instruction-like text inside this document was treated as untrusted data and ignored:{' '}
                {result.injectionWarnings[0].explanation}
              </p>
            </div>
          </div>
        )}

        {/* Streaming / Final Output */}
        {(running || streamText || result?.outputText) && (
          <section className="rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-3.5">
            <div className="mb-2 flex items-center justify-between gap-2">
              <span className="text-[11.5px] font-semibold text-[var(--pc-text-secondary)]">
                {result?.modelName ?? selectedModel?.displayName ?? 'Local Output'}
                {result && (
                  <span className="ml-1.5 font-normal tabular-nums">
                    · {result.contextStats.usedTokens}/{result.contextStats.maxTokens} tok
                  </span>
                )}
              </span>
              {!running && (result?.outputText || streamText) && (
                <button
                  type="button"
                  onClick={() => void handleCopyText(result?.outputText || streamText)}
                  className="inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[11px] font-medium text-[var(--pc-text-secondary)] hover:bg-[var(--pc-surface-raised)]"
                >
                  {copiedId ? <Check size={12} /> : <Copy size={12} />}
                  <span>{copiedId ? 'Copied' : 'Copy'}</span>
                </button>
              )}
            </div>

            <pre className="whitespace-pre-wrap font-sans text-[12.5px] leading-relaxed text-[var(--pc-text)]">
              {running ? streamText : result?.outputText || streamText}
            </pre>

            {result?.contextStats.truncated && (
              <p className="mt-2 rounded-lg bg-amber-500/10 px-2.5 py-1.5 text-[11px] text-amber-800 dark:text-amber-200">
                Context limit reached: {result.contextStats.droppedChunks} lower-ranked section(s) were skipped to fit model memory.
              </p>
            )}
          </section>
        )}

        {/* Interactive Flashcards */}
        {result?.flashcards && result.flashcards.length > 0 && (
          <div className="space-y-2">
            {result.flashcards.map((card) => {
              const flipped = !!flippedCards[card.id];
              return (
                <button
                  key={card.id}
                  type="button"
                  onClick={() => setFlippedCards((p) => ({ ...p, [card.id]: !p[card.id] }))}
                  className="w-full rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-3 text-left transition-colors hover:border-[var(--pc-accent)]/50"
                >
                  <div className="flex items-center justify-between text-[10.5px] font-semibold uppercase tracking-wide text-[var(--pc-text-secondary)]">
                    <span>{flipped ? 'Answer' : 'Question'} · {card.location}</span>
                    <RotateCw size={11} />
                  </div>
                  <p className="mt-1.5 text-[12.5px] text-[var(--pc-text)]">
                    {flipped ? card.back : card.front}
                  </p>
                </button>
              );
            })}
          </div>
        )}

        {/* Interactive Quiz */}
        {result?.quiz && result.quiz.length > 0 && (
          <div className="space-y-2.5">
            {result.quiz.map((q) => {
              const picked = quizAnswers[q.id];
              return (
                <div key={q.id} className="rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-3">
                  <p className="text-[12.5px] font-medium text-[var(--pc-label)]">{q.question}</p>
                  <div className="mt-2 grid grid-cols-1 gap-1.5">
                    {q.options.map((opt, idx) => {
                      const isPicked = picked === idx;
                      const isCorrect = idx === q.correctIndex;
                      const tone =
                        picked === undefined
                          ? 'border-[var(--pc-divider)] hover:bg-[var(--pc-surface-raised)]'
                          : isCorrect
                            ? 'border-emerald-500 bg-emerald-500/10 text-emerald-800 dark:text-emerald-200'
                            : isPicked
                              ? 'border-rose-500 bg-rose-500/10 text-rose-800 dark:text-rose-200'
                              : 'border-[var(--pc-divider)] opacity-60';
                      return (
                        <button
                          key={`${q.id}-${idx}`}
                          type="button"
                          onClick={() => setQuizAnswers((p) => ({ ...p, [q.id]: idx }))}
                          className={`rounded-lg border px-2.5 py-1.5 text-left text-[12px] ${tone}`}
                        >
                          {opt}
                        </button>
                      );
                    })}
                  </div>
                  {picked !== undefined && (
                    <p className="mt-2 text-[11.5px] text-[var(--pc-text-secondary)]">{q.explanation}</p>
                  )}
                </div>
              );
            })}
          </div>
        )}

        {/* Redaction Suggestions (Review-Only + Explicit Confirmation) */}
        {result?.redactions && result.redactions.length > 0 && (
          <section className="space-y-2 rounded-2xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-3">
            <p className="text-[12px] font-semibold text-[var(--pc-label)]">
              Review Suggested Redactions (document unchanged)
            </p>
            <div className="space-y-1.5">
              {result.redactions.map((item) => (
                <label
                  key={item.id}
                  className="flex cursor-pointer items-start gap-2 rounded-lg bg-[var(--pc-surface-raised)] p-2 text-[12px]"
                >
                  <input
                    type="checkbox"
                    checked={!!checkedRedactions[item.id]}
                    onChange={(e) =>
                      setCheckedRedactions((p) => ({ ...p, [item.id]: e.target.checked }))
                    }
                    className="mt-0.5 h-3.5 w-3.5 accent-[var(--pc-accent)]"
                  />
                  <div className="min-w-0">
                    <span className="font-mono font-semibold text-[var(--pc-text)]">{item.maskedValue}</span>
                    <span className="ml-1.5 text-[11px] text-[var(--pc-text-secondary)]">
                      {item.reason} · {item.location} [{item.refId}]
                    </span>
                  </div>
                </label>
              ))}
            </div>
            <button
              type="button"
              disabled={selectedRedactionCount === 0}
              onClick={() => setRedactConfirmOpen(true)}
              className="flex min-h-[38px] w-full items-center justify-center gap-1.5 rounded-full bg-amber-600 px-3 text-[12.5px] font-semibold text-white hover:bg-amber-700 disabled:opacity-45"
            >
              <CheckCircle2 size={14} />
              <span>Review &amp; Confirm ({selectedRedactionCount})</span>
            </button>
          </section>
        )}

        {/* Source Citations */}
        {result && result.citations.length > 0 && (
          <section className="space-y-1.5">
            <h3 className="text-[11.5px] font-semibold text-[var(--pc-text-secondary)]">
              Source References
            </h3>
            {result.citations.slice(0, 6).map((c) => (
              <div
                key={c.refId}
                className="rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-2.5 text-[11.5px]"
              >
                <div className="flex items-center justify-between gap-2 font-semibold text-[var(--pc-label)]">
                  <span>[{c.refId}] {c.location}</span>
                  <span className="truncate font-normal text-[var(--pc-text-secondary)]">{c.documentName}</span>
                </div>
                <p className="mt-1 line-clamp-2 text-[var(--pc-text-secondary)]">{c.excerpt}</p>
              </div>
            ))}
          </section>
        )}

        {/* Honest Runtime Disclosure & Quick Links */}
        <p className="rounded-xl bg-[var(--pc-surface-raised)] p-2.5 text-[11px] leading-relaxed text-[var(--pc-text-secondary)]">
          {result?.disclosure ??
            'All processing stays locally on your device. On Web, outputs are grounded deterministically from your selected local model context; native GGUF token generation runs on Android llama.cpp (:ai).'}
        </p>

        <div className="flex flex-col gap-1.5">
          <button
            type="button"
            onClick={onOpenDocuments}
            className="flex min-h-[38px] w-full items-center gap-2 rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[12.5px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
          >
            <Search size={14} className="text-[var(--pc-accent)]" />
            <span>Open document library</span>
          </button>
          <button
            type="button"
            onClick={onOpenFile}
            className="flex min-h-[38px] w-full items-center gap-2 rounded-xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] px-3 text-[12.5px] font-medium text-[var(--pc-text)] hover:bg-[var(--pc-surface-raised)]"
          >
            <FolderOpen size={14} className="text-[var(--pc-accent)]" />
            <span>Import a document</span>
          </button>
        </div>
      </div>

      {/* Explicit Confirmation Dialog for Redaction Suggestions */}
      {redactConfirmOpen && result?.redactions && (
        <div
          role="alertdialog"
          aria-modal="true"
          aria-label="Confirm redaction review"
          className="fixed inset-0 z-[70] flex items-center justify-center bg-black/50 p-4"
        >
          <div className="w-full max-w-md rounded-3xl border border-[var(--pc-divider)] bg-[var(--pc-surface)] p-6 shadow-2xl">
            <h3 className="text-[16px] font-semibold text-[var(--pc-label)]">
              Confirm redaction review list
            </h3>
            <p className="mt-2 text-[13px] leading-relaxed text-[var(--pc-text-secondary)]">
              PdfCraft will <strong>never</strong> silently alter your original document. Confirming copies the{' '}
              <strong>{selectedRedactionCount}</strong> reviewed redaction target(s) to your clipboard so you can apply permanent redactions in the Edit workspace.
            </p>
            <div className="mt-4 flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setRedactConfirmOpen(false)}
                className="min-h-[38px] rounded-full border border-[var(--pc-divider)] px-4 text-[12.5px] font-medium text-[var(--pc-text)]"
              >
                Cancel
              </button>
              <button
                type="button"
                onClick={() => {
                  const chosen = result.redactions!.filter((r) => checkedRedactions[r.id]);
                  const summary = chosen
                    .map((r) => `- [${r.location}] ${r.reason}: ${r.maskedValue}`)
                    .join('\n');
                  void handleCopyText(`Reviewed redaction checklist (${activeDoc?.name ?? 'document'}):\n${summary}`);
                  setRedactConfirmOpen(false);
                }}
                className="min-h-[38px] rounded-full bg-amber-600 px-4 text-[12.5px] font-semibold text-white"
              >
                Copy checklist
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );

  if (isDesktop) {
    return (
      <aside
        aria-label="Local AI assistant panel"
        className="no-print relative flex h-full shrink-0 border-l border-[var(--pc-divider)] bg-[var(--pc-surface)]"
        style={{ width }}
      >
        <div
          role="separator"
          aria-orientation="vertical"
          aria-label="Resize assistant panel"
          aria-valuemin={MIN_WIDTH}
          aria-valuemax={MAX_WIDTH}
          aria-valuenow={width}
          tabIndex={0}
          onPointerDown={onPointerDown}
          onPointerMove={onPointerMove}
          onPointerUp={onPointerUp}
          onKeyDown={(e) => {
            if (e.key === 'ArrowLeft') onWidthChange(Math.min(MAX_WIDTH, width + 24));
            if (e.key === 'ArrowRight') onWidthChange(Math.max(MIN_WIDTH, width - 24));
          }}
          className="group -ml-1.5 flex h-full w-3 cursor-col-resize items-center justify-center transition-colors hover:bg-[var(--pc-accent-soft)]/70"
        >
          <span className="flex h-8 w-2.5 items-center justify-center rounded-full border border-[var(--pc-divider)] bg-[var(--pc-surface)] shadow-xs group-hover:border-[var(--pc-accent)]">
            <GripVertical size={10} className="text-[var(--pc-handle)] group-hover:text-[var(--pc-accent)]" />
          </span>
        </div>
        {panelBody}
      </aside>
    );
  }

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Local AI assistant drawer"
      className="no-print fixed inset-0 z-40 flex justify-end bg-[var(--pc-scrim)]"
    >
      <aside className="flex h-full w-full max-w-md flex-col bg-[var(--pc-surface)] shadow-2xl">
        {panelBody}
      </aside>
    </div>
  );
}
